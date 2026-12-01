//! Processo filho: um por pedido, único lugar em que a biblioteca PKCS#11 é carregada.
//!
//! Protocolo: JSON, uma mensagem por linha, em stdin e stdout.
//!
//! ```text
//! pai -> filho  {"cpf": "...", "documentos": ["<b64>", ...], "biblioteca": "..."}
//! filho -> pai  {"tipo": "escolher", "opcoes": ["NOME:CPF", ...]}
//! pai -> filho  {"escolha": "NOME:CPF"} ou {"escolha": null}
//! filho -> pai  {"tipo": "senha", "titular": "NOME:******78901"}
//! pai -> filho  {"senha": "<b64 dos bytes>"} ou {"senha": null}
//! filho -> pai  {"tipo": "resultado", "documentos": ["<b64>", ...]}
//! filho -> pai  {"tipo": "erro", "mensagem": "..."}
//! ```
//!
//! A senha só é enviada depois do pedido do filho, quando PDF e certificado já foram conferidos.

use std::fs::File;
use std::io::{BufRead, Write};
use std::os::fd::FromRawFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use crate::certificado::Certificado;
use crate::erros::{self, ErroAssinatura};
use crate::parametros::cpf_valido;
use crate::token::Token;
use crate::{cms, pdf};

/// Argumento que faz o executável trabalhar como processo filho.
pub const ARGUMENTO: &str = "__gblinux_worker";

#[derive(Debug)]
pub enum Falha {
    Erro(ErroAssinatura),
    /// Fim pedido pelo pai (SIGTERM ou fim da entrada), com o código de saída.
    Encerrar(i32),
}

impl From<ErroAssinatura> for Falha {
    fn from(erro: ErroAssinatura) -> Self {
        Falha::Erro(erro)
    }
}

fn erro(mensagem: impl Into<String>) -> Falha {
    Falha::Erro(ErroAssinatura::new(mensagem))
}

fn agora() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Certificados pessoais dentro da validade. Ainda falta conferir a chave, após o login.
pub fn candidatos(certificados: &[Certificado], momento: i64) -> Vec<Certificado> {
    certificados
        .iter()
        .filter(|c| c.cpf().is_some() && c.modulo.is_some() && c.valido_em(momento))
        .cloned()
        .collect()
}

/// Filtra os certificados pelo CPF pedido, ou pergunta ao usuário, e devolve o CPF escolhido.
pub fn selecionar(
    cpf: &str,
    disponiveis: &[Certificado],
    escolher: &mut dyn FnMut(Vec<String>) -> Result<Option<String>, Falha>,
) -> Result<(String, Vec<Certificado>), Falha> {
    if cpf_valido(cpf) {
        let selecionados: Vec<_> = disponiveis
            .iter()
            .filter(|c| c.cn.contains(cpf))
            .cloned()
            .collect();
        if selecionados.is_empty() {
            return Err(erro(erros::chave_nao_encontrada(cpf)));
        }
        return Ok((cpf.to_string(), selecionados));
    }
    if disponiveis.is_empty() {
        return Err(erro(erros::NENHUM_CERTIFICADO));
    }
    let mut ordenados: Vec<&Certificado> = disponiveis.iter().collect();
    ordenados.sort_by_key(|c| std::cmp::Reverse(c.nao_depois));
    // O certificado mais novo de cada CPF, na ordem de validade.
    let mut por_cpf: Vec<(String, &Certificado)> = Vec::new();
    for certificado in ordenados {
        let cpf = certificado.cpf().unwrap_or_default().to_string();
        if !por_cpf.iter().any(|(c, _)| *c == cpf) {
            por_cpf.push((cpf, certificado));
        }
    }
    let escolhido = if por_cpf.len() == 1 {
        por_cpf[0].0.clone()
    } else {
        let rotulos: Vec<String> = por_cpf.iter().map(|(_, c)| c.cn.clone()).collect();
        let resposta = escolher(rotulos)?;
        match por_cpf
            .iter()
            .find(|(_, c)| Some(&c.cn) == resposta.as_ref())
        {
            Some((cpf, _)) => cpf.clone(),
            None => return Err(erro(erros::CANCELADO)),
        }
    };
    let selecionados = disponiveis
        .iter()
        .filter(|c| c.cpf() == Some(escolhido.as_str()))
        .cloned()
        .collect();
    Ok((escolhido, selecionados))
}

/// Segue os emissores pelo DN, pois o token pode trazer mais de uma geração de ACs.
pub fn montar_cadeia(assinante: &Certificado, certificados: &[Certificado]) -> Vec<Certificado> {
    let mut cadeia: Vec<Certificado> = Vec::new();
    let mut vistos = vec![assinante.der.clone()];
    let mut atual = assinante.clone();
    while !atual.autoassinado() {
        let emissores: Vec<&Certificado> = certificados
            .iter()
            .filter(|c| !vistos.contains(&c.der) && atual.emitido_por(c))
            .collect();
        let Some(primeiro) = emissores.first() else {
            break;
        };
        let emissor = emissores
            .iter()
            .find(|c| {
                atual.identificador_emissor.is_some()
                    && c.identificador_chave == atual.identificador_emissor
            })
            .unwrap_or(primeiro);
        cadeia.push((*emissor).clone());
        vistos.push(emissor.der.clone());
        atual = (*emissor).clone();
    }
    cadeia
}

pub struct Chamadas<'a> {
    pub escolher: &'a mut dyn FnMut(Vec<String>) -> Result<Option<String>, Falha>,
    pub pedir_senha: &'a mut dyn FnMut(String) -> Result<Option<Vec<u8>>, Falha>,
    /// Indica um SIGTERM recebido; conferido entre as chamadas ao driver.
    pub interrompido: &'a dyn Fn() -> bool,
}

pub fn assinar_documentos(
    documentos: &[Vec<u8>],
    cpf: &str,
    biblioteca: &str,
    chamadas: Chamadas<'_>,
) -> Result<Vec<Vec<u8>>, Falha> {
    let conferir = || {
        if (chamadas.interrompido)() {
            Err(Falha::Encerrar(143))
        } else {
            Ok(())
        }
    };
    // O PDF é conferido primeiro: um documento ruim não pode custar uma tentativa de senha.
    for documento in documentos {
        pdf::validar(documento)?;
    }
    let mut token = Token::abrir(biblioteca)?;
    conferir()?;
    let certificados = token.listar_certificados()?;
    conferir()?;
    let (cpf_alvo, selecionados) =
        selecionar(cpf, &candidatos(&certificados, agora()), chamadas.escolher)?;

    let senha = (chamadas.pedir_senha)(pdf::mascarar(&selecionados[0].cn))?;
    let Some(senha) = senha else {
        return Err(erro(erros::CANCELADO));
    };
    if token.senha_impossivel(&senha) {
        return Err(erro(erros::SENHA_INCORRETA));
    }
    let senha = String::from_utf8(senha).map_err(|_| erro(erros::SENHA_INCORRETA))?;
    conferir()?;
    token.login(&senha)?;
    drop(senha);
    conferir()?;

    let mut assinante: Option<(Certificado, _)> = None;
    for certificado in &selecionados {
        if let Some(chave) = token.localizar_chave(certificado)? {
            // O primeiro de maior validade, como o `max` do Python.
            if assinante
                .as_ref()
                .is_none_or(|(a, _)| certificado.nao_depois > a.nao_depois)
            {
                assinante = Some((certificado.clone(), chave));
            }
        }
    }
    let Some((assinante, chave)) = assinante else {
        return Err(erro(erros::chave_nao_encontrada(&cpf_alvo)));
    };
    let cadeia = montar_cadeia(&assinante, &certificados);
    let cadeia: Vec<&Certificado> = cadeia.iter().collect();
    let reserva = cms::reserva_contents(&assinante, &cadeia);
    let mut assinados = Vec::new();
    for documento in documentos {
        conferir()?;
        let preparado = pdf::preparar(documento, &assinante.cn, reserva)?;
        let der = cms::montar_cms(&preparado.digest, &assinante, &cadeia, |dados| {
            token.assinar(chave, &assinante, dados)
        })?;
        assinados.push(preparado.embutir(&der)?);
    }
    Ok(assinados)
}

struct Canal {
    saida: File,
    linhas: mpsc::Receiver<String>,
    interrompido: Arc<AtomicBool>,
}

impl Canal {
    fn enviar(&mut self, mensagem: &Value) {
        let mut linha = serde_json::to_vec(mensagem).expect("JSON serializável");
        linha.push(b'\n');
        let _ = self.saida.write_all(&linha);
        let _ = self.saida.flush();
    }

    /// Espera a próxima mensagem, parando cedo se chegar um SIGTERM.
    fn receber(&self) -> Result<Value, Falha> {
        loop {
            match self.linhas.recv_timeout(Duration::from_millis(100)) {
                Ok(linha) => return serde_json::from_str(&linha).map_err(|_| Falha::Encerrar(1)),
                Err(RecvTimeoutError::Timeout) => {
                    if self.interrompido.load(Ordering::SeqCst) {
                        return Err(Falha::Encerrar(143));
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return Err(Falha::Encerrar(0)),
            }
        }
    }
}

fn atender(canal: &mut Canal) -> Result<Vec<Vec<u8>>, Falha> {
    let pedido = canal.receber()?;
    let documentos = pedido["documentos"]
        .as_array()
        .map(|itens| {
            itens
                .iter()
                .map(|d| {
                    STANDARD
                        .decode(d.as_str().unwrap_or_default())
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let cpf = pedido["cpf"].as_str().unwrap_or_default().to_string();
    let biblioteca = pedido["biblioteca"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let interrompido = canal.interrompido.clone();
    let canal = std::cell::RefCell::new(canal);
    let mut escolher = |opcoes: Vec<String>| {
        let mut canal = canal.borrow_mut();
        canal.enviar(&json!({"tipo": "escolher", "opcoes": opcoes}));
        Ok(canal.receber()?["escolha"].as_str().map(str::to_string))
    };
    let mut pedir_senha = |titular: String| {
        let mut canal = canal.borrow_mut();
        canal.enviar(&json!({"tipo": "senha", "titular": titular}));
        Ok(canal.receber()?["senha"]
            .as_str()
            .map(|s| STANDARD.decode(s).unwrap_or_default()))
    };
    let foi_interrompido = || interrompido.load(Ordering::SeqCst);
    assinar_documentos(
        &documentos,
        &cpf,
        &biblioteca,
        Chamadas {
            escolher: &mut escolher,
            pedir_senha: &mut pedir_senha,
            interrompido: &foi_interrompido,
        },
    )
}

pub fn main() -> i32 {
    // O driver pode escrever em stdout. O protocolo fica em um descritor próprio.
    // SAFETY: dup e dup2 só manipulam descritores deste processo.
    let saida = unsafe {
        let protocolo = libc::dup(1);
        libc::dup2(2, 1);
        File::from_raw_fd(protocolo)
    };
    let interrompido = Arc::new(AtomicBool::new(false));
    let _ = signal_hook::flag::register(signal_hook::consts::SIGTERM, interrompido.clone());
    // SAFETY: ignorar SIGINT não envolve código do processo.
    unsafe {
        libc::signal(libc::SIGINT, libc::SIG_IGN);
    }
    // A leitura fica em outra thread para que um SIGTERM seja atendido mesmo durante a espera.
    let (envio, linhas) = mpsc::channel();
    std::thread::spawn(move || {
        for linha in std::io::stdin().lock().lines() {
            let Ok(linha) = linha else { break };
            if envio.send(linha).is_err() {
                break;
            }
        }
    });
    let mut canal = Canal {
        saida,
        linhas,
        interrompido,
    };
    let resultado = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| atender(&mut canal)));
    match resultado {
        Ok(Ok(documentos)) => {
            let documentos: Vec<String> = documentos.iter().map(|d| STANDARD.encode(d)).collect();
            canal.enviar(&json!({"tipo": "resultado", "documentos": documentos}));
            0
        }
        Ok(Err(Falha::Erro(erro))) => {
            canal.enviar(&json!({"tipo": "erro", "mensagem": erro.mensagem()}));
            0
        }
        Ok(Err(Falha::Encerrar(codigo))) => codigo,
        Err(_) => {
            eprintln!("Erro no worker");
            canal.enviar(&json!({"tipo": "erro", "mensagem": erros::ERRO_DRIVER}));
            0
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    const FOLHA: &[u8] = include_bytes!("../tests/dados/folha.der");
    const CA: &[u8] = include_bytes!("../tests/dados/ca.der");

    fn folha() -> Certificado {
        Certificado::analisar(FOLHA, b"").unwrap()
    }

    fn com_cn(cn: &str, nao_depois: i64) -> Certificado {
        let mut c = folha();
        c.cn = cn.into();
        c.nao_depois = nao_depois;
        c
    }

    fn nunca(_: Vec<String>) -> Result<Option<String>, Falha> {
        panic!("não deveria perguntar")
    }

    #[test]
    fn cpf_informado_filtra() {
        let certificados = [com_cn("A:12345678909", 1), com_cn("B:52998224725", 1)];
        let (cpf, lista) = selecionar("52998224725", &certificados, &mut nunca).unwrap();
        assert_eq!(cpf, "52998224725");
        assert_eq!(lista.len(), 1);
        let Err(Falha::Erro(e)) = selecionar("11144477735", &certificados, &mut nunca) else {
            panic!()
        };
        assert_eq!(e.0, erros::chave_nao_encontrada("11144477735"));
    }

    #[test]
    fn um_cpf_nao_pergunta_e_varios_perguntam() {
        let mesmo = [com_cn("A:12345678909", 1), com_cn("A:12345678909", 2)];
        let (cpf, lista) = selecionar("", &mesmo, &mut nunca).unwrap();
        assert_eq!((cpf.as_str(), lista.len()), ("12345678909", 2));

        let varios = [com_cn("A:12345678909", 1), com_cn("B:52998224725", 5)];
        let mut opcoes_vistas = Vec::new();
        let (cpf, _) = selecionar("", &varios, &mut |opcoes| {
            opcoes_vistas = opcoes;
            Ok(Some("A:12345678909".into()))
        })
        .unwrap();
        assert_eq!(cpf, "12345678909");
        assert_eq!(opcoes_vistas, vec!["B:52998224725", "A:12345678909"]);

        let Err(Falha::Erro(e)) = selecionar("", &varios, &mut |_| Ok(None)) else {
            panic!()
        };
        assert_eq!(e.0, erros::CANCELADO);
        let Err(Falha::Erro(e)) = selecionar("", &[], &mut nunca) else {
            panic!()
        };
        assert_eq!(e.0, erros::NENHUM_CERTIFICADO);
    }

    #[test]
    fn candidatos_exigem_cpf_e_validade() {
        let ca = Certificado::analisar(CA, b"").unwrap();
        let f = folha();
        let lista = candidatos(&[ca, f.clone()], f.nao_antes + 10);
        assert_eq!(lista.len(), 1);
        assert!(candidatos(std::slice::from_ref(&f), f.nao_antes - 10).is_empty());
    }

    #[test]
    fn cadeia_segue_o_emissor() {
        let ca = Certificado::analisar(CA, b"").unwrap();
        let f = folha();
        let outro = com_cn("X:12345678909", 1);
        let cadeia = montar_cadeia(&f, &[outro, f.clone(), ca.clone()]);
        assert_eq!(cadeia.len(), 1);
        assert_eq!(cadeia[0].der, ca.der);
        assert!(montar_cadeia(&ca, &[ca.clone(), f]).is_empty());
    }
}
