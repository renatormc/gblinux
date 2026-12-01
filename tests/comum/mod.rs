//! Utilitários dos testes de integração.
#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gblinux::config::Config;
use gblinux::servico::{Esgotado, Opcoes, Perguntas, ServicoAssinatura};
use gblinux::servidor::{Contexto, Servidores};

pub const CPF_1: &str = "12345678909";
pub const CPF_2: &str = "52998224725";
pub const NOME_1: &str = "FULANO SILVA:12345678909";
pub const NOME_2: &str = "BELTRANA SOUZA:52998224725";

pub fn b64(dados: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(dados)
}

pub fn de_b64(texto: &str) -> Vec<u8> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(texto.trim())
        .unwrap()
}

/// PDF mínimo, sem dependência de arquivos externos.
pub fn gerar_pdf(paginas: usize) -> Vec<u8> {
    let mut objetos = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!(
            "<< /Type /Pages /Count {paginas} /Kids [{}] >>",
            (0..paginas)
                .map(|i| format!("{} 0 R", 3 + 2 * i))
                .collect::<Vec<_>>()
                .join(" ")
        ),
    ];
    for i in 0..paginas {
        objetos.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Contents {} 0 R >>",
            4 + 2 * i
        ));
        let fluxo = format!("BT /F1 12 Tf 100 700 Td (Pagina {}) Tj ET", i + 1);
        objetos.push(format!(
            "<< /Length {} >>\nstream\n{fluxo}\nendstream",
            fluxo.len()
        ));
    }
    let mut saida = b"%PDF-1.7\n".to_vec();
    let mut posicoes = Vec::new();
    for (numero, objeto) in objetos.iter().enumerate() {
        posicoes.push(saida.len());
        saida.extend(format!("{} 0 obj\n{objeto}\nendobj\n", numero + 1).into_bytes());
    }
    let inicio = saida.len();
    saida.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objetos.len() + 1).into_bytes());
    for p in posicoes {
        saida.extend(format!("{p:010} 00000 n \n").into_bytes());
    }
    saida.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{inicio}\n%%EOF\n",
            objetos.len() + 1
        )
        .into_bytes(),
    );
    saida
}

/// Respostas prontas para os diálogos, com registro do que foi perguntado.
#[derive(Default)]
pub struct PerguntasFalsas {
    pub escolha: Mutex<Option<String>>,
    pub senha: Mutex<Option<String>>,
    pub escolhas_pedidas: Mutex<Vec<Vec<String>>>,
    pub senhas_pedidas: Mutex<Vec<(String, String, usize)>>,
}

impl Perguntas for PerguntasFalsas {
    fn escolher_certificado(
        &self,
        opcoes: &[String],
        _tempo: Duration,
    ) -> Result<Option<String>, Esgotado> {
        self.escolhas_pedidas.lock().unwrap().push(opcoes.to_vec());
        Ok(self.escolha.lock().unwrap().clone())
    }

    fn pedir_senha(
        &self,
        titular: &str,
        origem: &str,
        quantidade: usize,
        _tempo: Duration,
    ) -> Result<Option<String>, Esgotado> {
        self.senhas_pedidas
            .lock()
            .unwrap()
            .push((titular.into(), origem.into(), quantidade));
        Ok(self.senha.lock().unwrap().clone())
    }

    fn cancelar_perguntas(&self) {}
}

pub struct Ambiente {
    pub servidores: Servidores,
    pub servico: Arc<ServicoAssinatura>,
    pub perguntas: Arc<PerguntasFalsas>,
    pub resultados: Arc<Mutex<Vec<String>>>,
    pub pagina: SocketAddr,
    pub direta: SocketAddr,
}

impl Ambiente {
    pub fn novo(config: Config, opcoes: Opcoes) -> Self {
        let perguntas = Arc::new(PerguntasFalsas::default());
        let servico = Arc::new(ServicoAssinatura::com_opcoes(
            config.clone(),
            perguntas.clone(),
            Box::new(|_| {}),
            opcoes,
        ));
        let resultados = Arc::new(Mutex::new(Vec::new()));
        let contexto = Arc::new(Contexto {
            config,
            servico: servico.clone(),
            ao_resultado: Box::new({
                let resultados = resultados.clone();
                move |m| resultados.lock().unwrap().push(m.to_string())
            }),
        });
        let mut servidores = Servidores::com_portas(contexto, 0, 0);
        servidores.iniciar().unwrap();
        let enderecos = servidores.enderecos().to_vec();
        let pagina = enderecos[0];
        let direta = *enderecos
            .iter()
            .find(|e| e.is_ipv4() && *e != &pagina)
            .unwrap();
        Self {
            servidores,
            servico,
            perguntas,
            resultados,
            pagina,
            direta,
        }
    }
}

impl Drop for Ambiente {
    fn drop(&mut self) {
        self.servidores.parar();
        self.servico.encerrar();
    }
}

pub struct RespostaHttp {
    pub status: u16,
    pub cabecalhos: Vec<(String, String)>,
    pub corpo: String,
}

impl RespostaHttp {
    pub fn cabecalho(&self, nome: &str) -> Option<&str> {
        self.cabecalhos
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(nome))
            .map(|(_, v)| v.as_str())
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.corpo).unwrap()
    }

    pub fn mensagem(&self) -> String {
        self.json()["message"].as_str().unwrap().to_string()
    }
}

/// Pedido HTTP/1.1 cru, para controlar exatamente o que é enviado.
pub fn pedir(
    endereco: SocketAddr,
    metodo: &str,
    alvo: &str,
    cabecalhos: &[(&str, &[u8])],
    corpo: &[u8],
) -> RespostaHttp {
    let mut fluxo = TcpStream::connect(endereco).unwrap();
    fluxo
        .set_read_timeout(Some(Duration::from_secs(60)))
        .unwrap();
    let mut pedido = format!("{metodo} {alvo} HTTP/1.1\r\nHost: localhost\r\n").into_bytes();
    for (nome, valor) in cabecalhos {
        pedido.extend_from_slice(nome.as_bytes());
        pedido.extend_from_slice(b": ");
        pedido.extend_from_slice(valor);
        pedido.extend_from_slice(b"\r\n");
    }
    if !corpo.is_empty() || metodo == "POST" {
        pedido.extend(format!("Content-Length: {}\r\n", corpo.len()).into_bytes());
    }
    pedido.extend_from_slice(b"\r\n");
    pedido.extend_from_slice(corpo);
    fluxo.write_all(&pedido).unwrap();
    let mut resposta = Vec::new();
    let _ = fluxo.read_to_end(&mut resposta);
    let texto = String::from_utf8_lossy(&resposta).into_owned();
    let (cabeca, corpo) = texto.split_once("\r\n\r\n").unwrap_or((&texto, ""));
    let mut linhas = cabeca.split("\r\n");
    let status = linhas
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let cabecalhos = linhas
        .filter_map(|l| l.split_once(": "))
        .map(|(n, v)| (n.to_string(), v.to_string()))
        .collect();
    RespostaHttp {
        status,
        cabecalhos,
        corpo: corpo.to_string(),
    }
}

pub fn json_post(endereco: SocketAddr, alvo: &str, corpo: &serde_json::Value) -> RespostaHttp {
    pedir(
        endereco,
        "POST",
        alvo,
        &[
            ("Content-Type", b"application/json"),
            ("Origin", b"http://localhost"),
        ],
        corpo.to_string().as_bytes(),
    )
}
