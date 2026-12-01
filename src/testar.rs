//! Pede uma assinatura ao programa aberto, fazendo as mesmas chamadas HTTP da página web.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

const ORIGEM: &str = "http://localhost";
/// Um pouco acima dos 600 s do assinador, para receber o erro dele.
const TEMPO_LIMITE: Duration = Duration::from_secs(610);

pub struct Argumentos {
    pub pdf: String,
    pub cpf: String,
    pub enviar_senha: bool,
    pub saida: Option<PathBuf>,
    pub porta: u16,
}

fn eh_url(texto: &str) -> bool {
    let minusculo = texto.to_ascii_lowercase();
    minusculo.starts_with("http://") || minusculo.starts_with("https://")
}

/// Lê uma linha do terminal sem mostrar o que é digitado.
fn ler_senha(pergunta: &str) -> String {
    eprint!("{pergunta}");
    let _ = std::io::stderr().flush();
    let Ok(terminal) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
    else {
        return String::new();
    };
    use std::os::fd::AsRawFd;
    let fd = terminal.as_raw_fd();
    // SAFETY: termios é preenchida por tcgetattr antes de ser usada.
    let original = unsafe {
        let mut atual: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(fd, &mut atual) != 0 {
            None
        } else {
            let original = atual;
            atual.c_lflag &= !libc::ECHO;
            libc::tcsetattr(fd, libc::TCSANOW, &atual);
            Some(original)
        }
    };
    let mut linha = String::new();
    let _ = std::io::BufReader::new(&terminal).read_line(&mut linha);
    if let Some(original) = original {
        // SAFETY: restaura a configuração lida acima.
        unsafe {
            libc::tcsetattr(fd, libc::TCSANOW, &original);
        }
    }
    eprintln!();
    linha.trim_end_matches(['\n', '\r']).to_string()
}

fn mensagem_de_erro(corpo: &str) -> String {
    serde_json::from_str::<Value>(corpo)
        .ok()
        .and_then(|v| v["message"].as_str().map(str::to_string))
        .unwrap_or_else(|| corpo.to_string())
}

fn caminho_saida(args: &Argumentos) -> PathBuf {
    if let Some(saida) = &args.saida {
        return saida.clone();
    }
    if eh_url(&args.pdf) {
        let caminho = args.pdf.split(['?', '#']).next().unwrap_or_default();
        let nome = Path::new(caminho.rsplit('/').next().unwrap_or_default())
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "documento".into());
        return PathBuf::from(format!("{nome}-assinado.pdf"));
    }
    let origem = Path::new(&args.pdf);
    let nome = origem.file_stem().unwrap_or_default().to_string_lossy();
    origem.with_file_name(format!("{nome}-assinado.pdf"))
}

enum Falha {
    Conexao,
    TempoEsgotado,
    Outra(String),
}

fn pedir(args: &Argumentos, senha: &str) -> Result<(u16, String), Falha> {
    let agente = ureq::Agent::config_builder()
        // O pedido é local e não deve passar por proxy.
        .proxy(None)
        .http_status_as_error(false)
        .timeout_global(Some(TEMPO_LIMITE))
        .build()
        .new_agent();
    let base = format!("http://localhost:{}/assinarPdf", args.porta);
    let agora = chrono::Utc::now().timestamp_millis();
    let mut query = vec![format!("nocache={agora}")];
    if !args.cpf.is_empty() {
        query.push(format!("cpf={}", STANDARD.encode(&args.cpf)));
    }
    if !senha.is_empty() {
        query.push(format!("senha={}", STANDARD.encode(senha)));
    }
    let converter = |erro: ureq::Error| match erro {
        ureq::Error::Timeout(_) => Falha::TempoEsgotado,
        ureq::Error::Io(_) | ureq::Error::ConnectionFailed | ureq::Error::HostNotFound => {
            Falha::Conexao
        }
        outro => Falha::Outra(outro.to_string()),
    };
    let mut resposta = if eh_url(&args.pdf) {
        query.push(format!("fileDownload={}", STANDARD.encode(&args.pdf)));
        println!("GET /assinarPdf com fileDownload={}", args.pdf);
        agente
            .get(format!("{base}?{}", query.join("&")))
            .header("Origin", ORIGEM)
            .call()
            .map_err(converter)?
    } else {
        let conteudo = std::fs::read(&args.pdf).map_err(|e| Falha::Outra(e.to_string()))?;
        // JSON em outra origem faz o navegador enviar antes uma consulta OPTIONS.
        let previa = agente
            .options(&base)
            .header("Origin", ORIGEM)
            .header("Access-Control-Request-Method", "POST")
            .header("Access-Control-Request-Headers", "content-type")
            .call()
            .map_err(converter)?;
        println!("OPTIONS /assinarPdf -> {}", previa.status().as_u16());
        println!("POST /assinarPdf com documento de {} bytes", conteudo.len());
        let corpo = json!({"documento": STANDARD.encode(&conteudo)}).to_string();
        agente
            .post(format!("{base}?{}", query.join("&")))
            .header("Origin", ORIGEM)
            .header("Content-Type", "application/json")
            .send(corpo)
            .map_err(converter)?
    };
    let status = resposta.status().as_u16();
    let corpo = resposta
        .body_mut()
        .with_config()
        .limit(1024 * 1024 * 1024)
        .read_to_string()
        .map_err(converter)?;
    Ok((status, corpo))
}

pub fn executar(args: &Argumentos) -> i32 {
    let url = eh_url(&args.pdf);
    if !url && !Path::new(&args.pdf).is_file() {
        eprintln!("Arquivo não encontrado: {}", args.pdf);
        return 2;
    }
    let senha = if args.enviar_senha {
        ler_senha("Senha do token (uma tentativa): ")
    } else {
        String::new()
    };
    if senha.is_empty() {
        println!("Se o assinador pedir, digite a senha na janela dele.");
    }
    let (status, corpo) = match pedir(args, &senha) {
        Ok(resposta) => resposta,
        Err(Falha::Conexao) => {
            eprintln!(
                "Não foi possível conectar à porta {}. Abra o programa com: gblinux",
                args.porta
            );
            return 1;
        }
        Err(Falha::TempoEsgotado) => {
            eprintln!("O assinador não respondeu no tempo limite.");
            return 1;
        }
        Err(Falha::Outra(erro)) => {
            eprintln!("Erro: {erro}");
            return 1;
        }
    };
    if status != 200 {
        eprintln!("Erro {status}: {}", mensagem_de_erro(&corpo));
        return 1;
    }
    let Ok(assinado) = STANDARD.decode(corpo.trim()) else {
        eprintln!("Erro: a resposta não é Base64.");
        return 1;
    };
    let saida = caminho_saida(args);
    if let Err(erro) = std::fs::write(&saida, &assinado) {
        eprintln!("Não foi possível gravar {}: {erro}", saida.display());
        return 1;
    }
    println!("Assinado: {} ({} bytes)", saida.display(), assinado.len());
    if !url && !assinado.starts_with(&std::fs::read(&args.pdf).unwrap_or_default()) {
        eprintln!("Erro: o PDF original não foi preservado como prefixo do assinado.");
        return 1;
    }
    match Command::new("pdfsig").arg(&saida).output() {
        Ok(verificacao) => {
            let texto = String::from_utf8_lossy(&verificacao.stdout);
            println!("{}", texto.trim_end());
            if !texto.contains("Signature is Valid") {
                eprintln!("Erro: o pdfsig não confirmou a assinatura.");
                return 1;
            }
        }
        Err(_) => println!("pdfsig não encontrado; a assinatura não foi conferida."),
    }
    0
}

#[cfg(test)]
mod testes {
    use super::*;

    fn args(pdf: &str) -> Argumentos {
        Argumentos {
            pdf: pdf.into(),
            cpf: String::new(),
            enviar_senha: false,
            saida: None,
            porta: 1,
        }
    }

    #[test]
    fn nomes_de_saida() {
        assert_eq!(
            caminho_saida(&args("/tmp/a.pdf")),
            PathBuf::from("/tmp/a-assinado.pdf")
        );
        assert_eq!(
            caminho_saida(&args("https://x/doc.pdf?v=1")),
            PathBuf::from("doc-assinado.pdf")
        );
        assert_eq!(
            caminho_saida(&args("https://x/")),
            PathBuf::from("documento-assinado.pdf")
        );
    }

    #[test]
    fn sem_programa_aberto() {
        let pasta = tempfile::tempdir().unwrap();
        let arquivo = pasta.path().join("a.pdf");
        std::fs::write(&arquivo, b"%PDF").unwrap();
        // Porta 1 não tem servidor: a conexão é recusada.
        assert_eq!(executar(&args(arquivo.to_str().unwrap())), 1);
        assert_eq!(executar(&args("/caminho/inexistente.pdf")), 2);
    }
}
