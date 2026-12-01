//! Servidores HTTP das portas 3399 e 4499.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::Value;

use crate::config::{Config, PORTA_DIRETA, PORTA_PAGINA};
use crate::download::baixar;
use crate::erros::{self, ErroAssinatura};
use crate::servico::ServicoAssinatura;
use crate::{maquina, parametros, registro};

/// Malformado, mantido por compatibilidade com a página.
const TIPO_JSON: &str = "application/json, charset=UTF-8";
const TAMANHO_MAXIMO_LINHA: usize = 65536;
const CABECALHOS_MAXIMOS: usize = 100;
/// Leitura de um cliente parado; não limita a duração da assinatura.
const TEMPO_LEITURA: Duration = Duration::from_secs(120);

pub struct Contexto {
    pub config: Config,
    pub servico: Arc<ServicoAssinatura>,
    pub ao_resultado: Box<dyn Fn(&str) + Send + Sync>,
}

#[derive(Debug)]
pub struct PortaOcupada(pub u16);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tipo {
    /// Porta 3399: parâmetros em Base64 na query e PDF por URL ou no corpo.
    Pagina,
    /// Porta 4499: CPF e senha em headers de texto puro, e PDF sempre no corpo.
    Direta,
}

/// Interrompe o tratamento do pedido com uma resposta já definida.
struct Resposta {
    status: u16,
    corpo: String,
    tipo: Option<&'static str>,
}

impl Resposta {
    fn texto(status: u16, corpo: impl Into<String>) -> Self {
        Self {
            status,
            corpo: corpo.into(),
            tipo: None,
        }
    }

    fn json(status: u16, corpo: String) -> Self {
        Self {
            status,
            corpo,
            tipo: Some(TIPO_JSON),
        }
    }

    fn erro_json(status: u16, mensagem: &str) -> Self {
        let texto = serde_json::to_string(mensagem).expect("texto serializável");
        Self::json(
            status,
            format!("{{\"status\":{status}, \"message\": {texto}}}"),
        )
    }
}

enum Falha {
    Resposta(Resposta),
    Assinatura(ErroAssinatura),
}

impl From<Resposta> for Falha {
    fn from(r: Resposta) -> Self {
        Falha::Resposta(r)
    }
}

impl From<ErroAssinatura> for Falha {
    fn from(e: ErroAssinatura) -> Self {
        Falha::Assinatura(e)
    }
}

struct Pedido {
    metodo: String,
    caminho: String,
    query: String,
    versao_11: bool,
    cabecalhos: Vec<(String, Vec<u8>)>,
}

impl Pedido {
    fn cabecalho(&self, nome: &str) -> Option<&[u8]> {
        self.cabecalhos
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(nome))
            .map(|(_, v)| v.as_slice())
    }

    fn cabecalho_texto(&self, nome: &str) -> String {
        self.cabecalho(nome)
            .map(|v| String::from_utf8_lossy(v).into_owned())
            .unwrap_or_default()
    }
}

struct Conexao<'a> {
    leitor: BufReader<TcpStream>,
    contexto: &'a Contexto,
    tipo: Tipo,
}

fn motivo(status: u16) -> &'static str {
    match status {
        100 => "Continue",
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        404 => "Not Found",
        413 => "Request Entity Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        _ => "",
    }
}

fn ler_linha(leitor: &mut BufReader<TcpStream>) -> std::io::Result<Option<Vec<u8>>> {
    let mut linha = Vec::new();
    let lidos = leitor
        .by_ref()
        .take(TAMANHO_MAXIMO_LINHA as u64 + 1)
        .read_until(b'\n', &mut linha)?;
    if lidos > TAMANHO_MAXIMO_LINHA {
        return Ok(None);
    }
    while linha.last().is_some_and(|b| *b == b'\n' || *b == b'\r') {
        linha.pop();
    }
    Ok(Some(linha))
}

impl Conexao<'_> {
    fn escrever(
        &mut self,
        status: u16,
        cabecalhos: &[(&str, String)],
        corpo: &[u8],
    ) -> std::io::Result<()> {
        let mut saida = format!(
            "HTTP/1.1 {status} {}\r\nServer: Assinador\r\n",
            motivo(status)
        )
        .into_bytes();
        for (nome, valor) in cabecalhos {
            saida.extend(format!("{nome}: {valor}\r\n").into_bytes());
        }
        saida.extend_from_slice(b"Access-Control-Allow-Origin: *\r\n\r\n");
        saida.extend_from_slice(corpo);
        let fluxo = self.leitor.get_mut();
        fluxo.write_all(&saida)?;
        fluxo.flush()
    }

    fn responder(&mut self, resposta: &Resposta) -> std::io::Result<()> {
        let mut cabecalhos = Vec::new();
        if let Some(tipo) = resposta.tipo {
            cabecalhos.push(("Content-Type", tipo.to_string()));
        }
        cabecalhos.push(("Content-Length", resposta.corpo.len().to_string()));
        cabecalhos.push(("Connection", "close".to_string()));
        self.escrever(resposta.status, &cabecalhos, resposta.corpo.as_bytes())
    }

    fn ler_pedido(&mut self) -> std::io::Result<Result<Pedido, u16>> {
        let Some(linha) = ler_linha(&mut self.leitor)? else {
            return Ok(Err(414));
        };
        let linha = String::from_utf8_lossy(&linha).into_owned();
        let partes: Vec<&str> = linha.split_whitespace().collect();
        let [metodo, alvo, versao] = partes.as_slice() else {
            return Ok(Err(400));
        };
        if !versao.starts_with("HTTP/1.") {
            return Ok(Err(400));
        }
        let mut cabecalhos = Vec::new();
        loop {
            let Some(linha) = ler_linha(&mut self.leitor)? else {
                return Ok(Err(400));
            };
            if linha.is_empty() {
                break;
            }
            if cabecalhos.len() >= CABECALHOS_MAXIMOS {
                return Ok(Err(400));
            }
            let Some(separador) = linha.iter().position(|b| *b == b':') else {
                return Ok(Err(400));
            };
            let nome = String::from_utf8_lossy(&linha[..separador])
                .trim()
                .to_string();
            let valor = linha[separador + 1..].trim_ascii().to_vec();
            cabecalhos.push((nome, valor));
        }
        let sem_fragmento = alvo.split('#').next().unwrap_or_default();
        let (caminho, query) = sem_fragmento.split_once('?').unwrap_or((sem_fragmento, ""));
        Ok(Ok(Pedido {
            metodo: metodo.to_string(),
            caminho: caminho.to_string(),
            query: query.to_string(),
            versao_11: *versao == "HTTP/1.1",
            cabecalhos,
        }))
    }

    fn ler_corpo(&mut self, pedido: &Pedido) -> Result<Vec<u8>, Falha> {
        let texto = pedido.cabecalho_texto("Content-Length");
        let tamanho: i64 = if texto.trim().is_empty() {
            0
        } else {
            texto
                .trim()
                .parse()
                .map_err(|_| Resposta::texto(400, "Content-Length inválido"))?
        };
        if tamanho < 0 {
            return Err(Resposta::texto(400, "Content-Length inválido").into());
        }
        let tamanho = tamanho as u64;
        if tamanho > self.contexto.config.limite_bytes {
            // Descarta o corpo sem guardá-lo: fechar a conexão com dados pendentes faria o
            // navegador ver um erro de rede em vez desta resposta.
            let _ = std::io::copy(
                &mut self.leitor.by_ref().take(tamanho),
                &mut std::io::sink(),
            );
            return Err(Resposta::texto(413, "O corpo excede o tamanho máximo permitido").into());
        }
        let mut corpo = Vec::new();
        self.leitor
            .by_ref()
            .take(tamanho)
            .read_to_end(&mut corpo)
            .map_err(|_| Resposta::texto(400, "Corpo incompleto"))?;
        Ok(corpo)
    }

    fn atender(&mut self) -> std::io::Result<()> {
        let pedido = match self.ler_pedido()? {
            Ok(pedido) => pedido,
            Err(status) => {
                registro::aviso("http", "Pedido HTTP rejeitado");
                return self.responder(&Resposta::texto(status.min(400), ""));
            }
        };
        let expect = pedido.cabecalho_texto("Expect");
        if pedido.versao_11 && expect.eq_ignore_ascii_case("100-continue") {
            self.leitor
                .get_mut()
                .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        }
        let resultado = match pedido.metodo.as_str() {
            "OPTIONS" => {
                let cabecalhos = [
                    (
                        "Access-Control-Allow-Methods",
                        "POST, GET, OPTIONS".to_string(),
                    ),
                    ("Access-Control-Allow-Headers", "*".to_string()),
                    ("Connection", "close".to_string()),
                ];
                registro::info("http", &format!("OPTIONS {} -> 204", pedido.caminho));
                return self.escrever(204, &cabecalhos, b"");
            }
            "GET" | "POST" => self.despachar(&pedido),
            _ => Err(Falha::Resposta(Resposta::texto(501, ""))),
        };
        let resposta = match resultado {
            Ok(resposta) => resposta,
            Err(Falha::Resposta(resposta)) => {
                self.registrar_resultado(&resposta);
                resposta
            }
            Err(Falha::Assinatura(erro)) => {
                (self.contexto.ao_resultado)(erro.mensagem());
                Resposta::erro_json(400, erro.mensagem())
            }
        };
        // Só o caminho: a query carrega CPF e senha.
        registro::info(
            "http",
            &format!(
                "{} {} -> {}",
                pedido.metodo, pedido.caminho, resposta.status
            ),
        );
        self.responder(&resposta)
    }

    fn registrar_resultado(&self, resposta: &Resposta) {
        if resposta.status == 404 || resposta.status == 501 {
            return;
        }
        let mut mensagem = resposta.corpo.clone();
        if resposta.tipo == Some(TIPO_JSON)
            && let Ok(valor) = serde_json::from_str::<Value>(&resposta.corpo)
            && let Some(texto) = valor["message"].as_str()
        {
            mensagem = texto.to_string();
        }
        (self.contexto.ao_resultado)(&mensagem);
    }

    fn despachar(&mut self, pedido: &Pedido) -> Result<Resposta, Falha> {
        let get = pedido.metodo == "GET";
        match (self.tipo, pedido.caminho.as_str()) {
            (Tipo::Pagina, "/assinarPdf") => self.pagina_assinar_pdf(pedido),
            (Tipo::Pagina, "/assinarPdfs") => self.pagina_assinar_pdfs(pedido),
            (Tipo::Pagina, "/assinadorLoteDisponivel") if get => {
                Ok(Resposta::json(200, r#"{"ativo": true}"#.into()))
            }
            // O original responde 404 quando o Assinador Gov.br não está instalado.
            (Tipo::Pagina, "/assinadorGovBrDisponivel") if get => {
                Ok(Resposta::json(404, r#"{"disponivel": false}"#.into()))
            }
            (Tipo::Pagina, "/dadosDaMaquina") if get => {
                let dados = serde_json::to_string(&maquina::dados()).expect("serializável");
                Ok(Resposta::json(200, dados))
            }
            (Tipo::Direta, "/assinarPdf") if !get => self.direta_assinar_pdf(pedido),
            (Tipo::Direta, "/assinarPdfs") if !get => self.direta_assinar_pdfs(pedido),
            _ => Err(Resposta::texto(404, "").into()),
        }
    }

    fn assinar(
        &self,
        pedido: &Pedido,
        cpf: &str,
        senha: &[u8],
        documentos: Vec<Vec<u8>>,
    ) -> Result<Vec<Vec<u8>>, Falha> {
        let origem = pedido.cabecalho_texto("Origin");
        let assinados = self
            .contexto
            .servico
            .assinar(cpf, senha, documentos, &origem)?;
        let quantidade = assinados.len();
        (self.contexto.ao_resultado)(&if quantidade == 1 {
            "1 documento assinado".to_string()
        } else {
            format!("{quantidade} documentos assinados")
        });
        Ok(assinados)
    }

    fn sucesso_um(assinado: &[u8]) -> Resposta {
        use base64::Engine;
        Resposta::json(
            200,
            base64::engine::general_purpose::STANDARD.encode(assinado),
        )
    }

    fn sucesso_varios(assinados: &[Vec<u8>]) -> Resposta {
        use base64::Engine;
        let lista: Vec<String> = assinados
            .iter()
            .map(|d| base64::engine::general_purpose::STANDARD.encode(d))
            .collect();
        Resposta::json(200, serde_json::to_string(&lista).expect("serializável"))
    }

    fn baixar(&self, url: &str, modelo: &str) -> Result<Vec<u8>, Falha> {
        baixar(url, &self.contexto.config)
            .map_err(|e| Resposta::texto(400, format!("{modelo} -> {e}")).into())
    }

    // ------------------------------------------------------------ porta 3399

    fn pagina_assinar_pdf(&mut self, pedido: &Pedido) -> Result<Resposta, Falha> {
        let valores = parametros::decodificar_query(&pedido.query);
        let documento = if !valores.file_download.is_empty() {
            self.baixar(&valores.file_download, "Não foi possivel baixar o arquivo")?
        } else {
            let corpo = self.ler_corpo(pedido)?;
            let conteudo: Value = if corpo.is_empty() {
                Value::Object(Default::default())
            } else {
                serde_json::from_slice(&corpo)
                    .map_err(|_| Resposta::texto(400, erros::SEM_DOCUMENTO))?
            };
            match conteudo.get("documento").and_then(Value::as_str) {
                Some(valor) if !valor.trim().is_empty() => parametros::decodificar_documento(valor),
                _ => return Err(Resposta::texto(400, erros::SEM_DOCUMENTO).into()),
            }
        };
        let assinados = self.assinar(pedido, &valores.cpf, &valores.senha, vec![documento])?;
        Ok(Self::sucesso_um(&assinados[0]))
    }

    fn pagina_assinar_pdfs(&mut self, pedido: &Pedido) -> Result<Resposta, Falha> {
        let valores = parametros::decodificar_query(&pedido.query);
        let corpo = self.ler_corpo(pedido)?;
        let erro_json =
            |mensagem: &str| Resposta::texto(400, format!("Erro ao processar JSON: {mensagem}"));
        let conteudo: Value = if corpo.trim_ascii().is_empty() {
            Value::Object(Default::default())
        } else {
            serde_json::from_slice(&corpo).map_err(|e| erro_json(&e.to_string()))?
        };
        let Some(objeto) = conteudo.as_object() else {
            return Err(erro_json("o corpo precisa ser um objeto").into());
        };
        let itens = match objeto.get("documentos") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(itens)) => itens.clone(),
            Some(valor) if is_falsy(valor) => Vec::new(),
            Some(_) => return Err(erro_json("documentos precisa ser uma lista").into()),
        };
        if objeto.get("assinarComGovBR") == Some(&Value::Bool(true)) {
            return Err(Resposta::erro_json(500, erros::GOVBR_INDISPONIVEL).into());
        }
        let modelo = "Erro ao processar documento";
        let mut documentos = Vec::new();
        for item in itens {
            let Value::String(item) = item else {
                return Err(Resposta::texto(
                    400,
                    format!("{modelo} -> o item precisa ser um texto"),
                )
                .into());
            };
            if item.is_empty() {
                continue;
            }
            let minusculo = item.to_ascii_lowercase();
            if minusculo.starts_with("http://") || minusculo.starts_with("https://") {
                documentos.push(self.baixar(&item, modelo)?);
            } else if parametros::parece_base64(&item) {
                documentos.push(parametros::decodificar_documento(&item));
            } else {
                return Err(Resposta::texto(
                    400,
                    format!("{modelo} -> o item não é uma URL http(s) nem Base64"),
                )
                .into());
            }
        }
        if documentos.is_empty() {
            return Err(Resposta::texto(400, erros::SEM_DOCUMENTO).into());
        }
        let assinados = self.assinar(pedido, &valores.cpf, &valores.senha, documentos)?;
        Ok(Self::sucesso_varios(&assinados))
    }

    // ------------------------------------------------------------ porta 4499

    fn corpo_json(&mut self, pedido: &Pedido) -> Result<serde_json::Map<String, Value>, Falha> {
        let corpo = self.ler_corpo(pedido)?;
        if corpo.trim_ascii().is_empty() {
            return Ok(Default::default());
        }
        let conteudo: Value = serde_json::from_slice(&corpo)
            .map_err(|e| Resposta::erro_json(400, &format!("Erro ao processar JSON: {e}")))?;
        match conteudo {
            Value::Object(objeto) => Ok(objeto),
            _ => Err(Resposta::erro_json(
                400,
                "Erro ao processar JSON: o corpo precisa ser um objeto",
            )
            .into()),
        }
    }

    /// Bytes do header como chegaram, já que CPF e senha vêm em texto puro.
    fn credencial(pedido: &Pedido, nome: &str) -> Vec<u8> {
        pedido.cabecalho(nome).unwrap_or_default().to_vec()
    }

    fn direta_assinar_pdf(&mut self, pedido: &Pedido) -> Result<Resposta, Falha> {
        let conteudo = self.corpo_json(pedido)?;
        let documento = match conteudo.get("documento").and_then(Value::as_str) {
            Some(valor) if !valor.trim().is_empty() => parametros::decodificar_documento(valor),
            _ => return Err(Resposta::erro_json(400, erros::SEM_DOCUMENTO).into()),
        };
        let cpf = String::from_utf8_lossy(&Self::credencial(pedido, "cpf")).into_owned();
        let assinados = self.assinar(
            pedido,
            &cpf,
            &Self::credencial(pedido, "senha"),
            vec![documento],
        )?;
        Ok(Self::sucesso_um(&assinados[0]))
    }

    fn direta_assinar_pdfs(&mut self, pedido: &Pedido) -> Result<Resposta, Falha> {
        let conteudo = self.corpo_json(pedido)?;
        let itens = match conteudo.get("documentos") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(itens)) => itens.clone(),
            Some(valor) if is_falsy(valor) => Vec::new(),
            Some(_) => {
                return Err(Resposta::erro_json(
                    400,
                    "Erro ao processar JSON: documentos precisa ser uma lista",
                )
                .into());
            }
        };
        let mut documentos = Vec::new();
        for item in itens {
            if item == Value::String(String::new()) {
                continue;
            }
            match item.as_str() {
                Some(texto) if parametros::parece_base64(texto) => {
                    documentos.push(parametros::decodificar_documento(texto));
                }
                _ => {
                    return Err(Resposta::erro_json(
                        400,
                        "Erro ao processar documento -> o item não é Base64",
                    )
                    .into());
                }
            }
        }
        if documentos.is_empty() {
            return Err(Resposta::erro_json(400, erros::SEM_DOCUMENTO).into());
        }
        let cpf = String::from_utf8_lossy(&Self::credencial(pedido, "cpf")).into_owned();
        let assinados =
            self.assinar(pedido, &cpf, &Self::credencial(pedido, "senha"), documentos)?;
        Ok(Self::sucesso_varios(&assinados))
    }
}

/// Valores que o `or []` do Python troca por lista vazia.
fn is_falsy(valor: &Value) -> bool {
    match valor {
        Value::Null => true,
        Value::Bool(b) => !b,
        Value::Number(n) => n.as_f64() == Some(0.0),
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
    }
}

fn atender_conexao(fluxo: TcpStream, contexto: &Contexto, tipo: Tipo) {
    let _ = fluxo.set_read_timeout(Some(TEMPO_LEITURA));
    let mut conexao = Conexao {
        leitor: BufReader::new(fluxo),
        contexto,
        tipo,
    };
    let resultado = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| conexao.atender()));
    match resultado {
        Ok(Ok(())) => {}
        Ok(Err(_)) => registro::info("http", "Conexão encerrada pelo cliente"),
        Err(_) => {
            registro::erro("http", "Erro interno");
            (contexto.ao_resultado)(erros::ERRO_DRIVER);
            let _ = conexao.responder(&Resposta::erro_json(400, erros::ERRO_DRIVER));
        }
    }
    let _ = conexao.leitor.get_ref().shutdown(std::net::Shutdown::Write);
}

/// Escuta somente em 127.0.0.1 e ::1, nunca em todas as interfaces.
pub struct Servidores {
    contexto: Arc<Contexto>,
    portas: [(u16, Tipo); 2],
    enderecos: Vec<SocketAddr>,
    threads: Vec<JoinHandle<()>>,
    parar: Arc<AtomicBool>,
}

impl Servidores {
    pub fn new(contexto: Arc<Contexto>) -> Self {
        Self::com_portas(contexto, PORTA_PAGINA, PORTA_DIRETA)
    }

    pub fn com_portas(contexto: Arc<Contexto>, porta_pagina: u16, porta_direta: u16) -> Self {
        Self {
            contexto,
            portas: [(porta_pagina, Tipo::Pagina), (porta_direta, Tipo::Direta)],
            enderecos: Vec::new(),
            threads: Vec::new(),
            parar: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Endereços abertos, na ordem: página (IPv4, IPv6) e direta (IPv4, IPv6).
    pub fn enderecos(&self) -> &[SocketAddr] {
        &self.enderecos
    }

    /// Abre todas as portas. Falha com `PortaOcupada` sem deixar nenhuma aberta.
    pub fn iniciar(&mut self) -> Result<(), PortaOcupada> {
        let mut abertos = Vec::new();
        for (porta, tipo) in self.portas {
            let ipv4 = TcpListener::bind(("127.0.0.1", porta)).map_err(|_| PortaOcupada(porta))?;
            let porta_real = ipv4.local_addr().map(|e| e.port()).unwrap_or(porta);
            abertos.push((ipv4, tipo));
            match TcpListener::bind((Ipv6Addr::LOCALHOST, porta_real)) {
                Ok(ipv6) => abertos.push((ipv6, tipo)),
                // Máquina sem IPv6 não é erro; porta ocupada, sim.
                Err(erro) if erro.kind() == std::io::ErrorKind::AddrInUse => {
                    return Err(PortaOcupada(porta));
                }
                Err(_) => {
                    registro::info("http", &format!("IPv6 local indisponível na porta {porta}"))
                }
            }
        }
        for (ouvinte, tipo) in abertos {
            self.enderecos
                .push(ouvinte.local_addr().expect("endereço local"));
            let contexto = self.contexto.clone();
            let parar = self.parar.clone();
            self.threads.push(std::thread::spawn(move || {
                for fluxo in ouvinte.incoming() {
                    if parar.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(fluxo) = fluxo else { continue };
                    let contexto = contexto.clone();
                    std::thread::spawn(move || atender_conexao(fluxo, &contexto, tipo));
                }
            }));
        }
        Ok(())
    }

    pub fn parar(&mut self) {
        self.parar.store(true, Ordering::SeqCst);
        // Uma conexão a cada porta desbloqueia o `accept` para que a thread veja o aviso.
        for endereco in &self.enderecos {
            let _ = TcpStream::connect_timeout(endereco, Duration::from_secs(1));
        }
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
        self.enderecos.clear();
    }
}
