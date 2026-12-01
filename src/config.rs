//! Configuração lida do ambiente.

use std::time::Duration;

pub const PORTA_PAGINA: u16 = 3399;
pub const PORTA_DIRETA: u16 = 4499;

#[derive(Debug, Clone)]
pub struct Config {
    pub biblioteca_pkcs11: String,
    pub arquivo_cas: Option<String>,
    pub limite_bytes: u64,
    pub tempo_limite: Duration,
    pub tempo_conectar: Duration,
    pub tempo_ler: Duration,
    /// Tempo que o driver recebe para terminar depois de um SIGTERM.
    pub tempo_encerrar: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            biblioteca_pkcs11: "/usr/lib/libcastle.so".into(),
            arquivo_cas: None,
            limite_bytes: 100 * 1024 * 1024,
            tempo_limite: Duration::from_secs(600),
            tempo_conectar: Duration::from_secs(30),
            tempo_ler: Duration::from_secs(120),
            tempo_encerrar: Duration::from_secs(15),
        }
    }
}

fn texto(nome: &str) -> Option<String> {
    std::env::var(nome).ok().filter(|v| !v.trim().is_empty())
}

fn inteiro(nome: &str) -> Option<u64> {
    texto(nome).and_then(|v| v.trim().parse().ok())
}

pub fn carregar() -> Config {
    let padrao = Config::default();
    Config {
        biblioteca_pkcs11: texto("ASSINADOR_PKCS11_LIB").unwrap_or(padrao.biblioteca_pkcs11),
        arquivo_cas: texto("ASSINADOR_CA_BUNDLE"),
        limite_bytes: inteiro("ASSINADOR_LIMITE_BYTES").unwrap_or(padrao.limite_bytes),
        tempo_limite: inteiro("ASSINADOR_TEMPO_LIMITE_S")
            .map(Duration::from_secs)
            .unwrap_or(padrao.tempo_limite),
        ..padrao
    }
}
