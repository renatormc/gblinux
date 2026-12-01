//! Download dos PDFs: somente http e https, com tempo limite e tamanho máximo.

use std::fmt;
use std::time::Duration;

use ureq::tls::{PemItem, RootCerts, TlsConfig};

use crate::config::Config;

#[derive(Debug)]
pub struct FalhaDownload(pub String);

impl fmt::Display for FalhaDownload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn eh_http(url: &str) -> bool {
    let minusculo = url.to_ascii_lowercase();
    minusculo.starts_with("http://") || minusculo.starts_with("https://")
}

fn tls(arquivo_cas: Option<&str>) -> Result<TlsConfig, FalhaDownload> {
    let Some(caminho) = arquivo_cas else {
        return Ok(TlsConfig::default());
    };
    let conteudo = std::fs::read(caminho)
        .map_err(|e| FalhaDownload(format!("não foi possível ler {caminho}: {e}")))?;
    let certificados: Vec<_> = ureq::tls::parse_pem(&conteudo)
        .filter_map(|item| match item {
            Ok(PemItem::Certificate(c)) => Some(c.to_owned()),
            _ => None,
        })
        .collect();
    if certificados.is_empty() {
        return Err(FalhaDownload(format!("nenhum certificado em {caminho}")));
    }
    Ok(TlsConfig::builder()
        .root_certs(RootCerts::new_with_certs(&certificados))
        .build())
}

/// Baixa `url` com os tempos e o limite de `config`. Redirecionamentos só seguem para http(s).
pub fn baixar(url: &str, config: &Config) -> Result<Vec<u8>, FalhaDownload> {
    baixar_com(
        url,
        config.arquivo_cas.as_deref(),
        config.limite_bytes,
        config.tempo_conectar,
        config.tempo_ler,
        config.tempo_limite,
    )
}

pub fn baixar_com(
    url: &str,
    arquivo_cas: Option<&str>,
    limite_bytes: u64,
    tempo_conectar: Duration,
    tempo_ler: Duration,
    tempo_total: Duration,
) -> Result<Vec<u8>, FalhaDownload> {
    if !eh_http(url) {
        return Err(FalhaDownload(
            "somente URLs http e https são aceitas".into(),
        ));
    }
    let agente = ureq::Agent::config_builder()
        .tls_config(tls(arquivo_cas)?)
        .timeout_connect(Some(tempo_conectar))
        .timeout_recv_response(Some(tempo_ler))
        .timeout_recv_body(Some(tempo_total))
        .max_redirects(30)
        .build()
        .new_agent();
    let mut resposta = agente
        .get(url)
        .call()
        .map_err(|e| FalhaDownload(e.to_string()))?;
    resposta
        .body_mut()
        .with_config()
        .limit(limite_bytes)
        .read_to_vec()
        .map_err(|e| match e {
            ureq::Error::BodyExceedsLimit(_) => {
                FalhaDownload("o arquivo excede o tamanho máximo permitido".into())
            }
            outro => FalhaDownload(outro.to_string()),
        })
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn recusa_esquemas_que_nao_sao_http() {
        let config = Config::default();
        for url in ["file:///etc/hostname", "ftp://x/a.pdf", "/etc/passwd"] {
            let erro = baixar(url, &config).unwrap_err();
            assert_eq!(erro.0, "somente URLs http e https são aceitas");
        }
    }
}
