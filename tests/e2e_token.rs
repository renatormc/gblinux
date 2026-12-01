//! Programa completo com um token SoftHSM e certificados ICP-Brasil fictícios.
//!
//! A biblioteca é procurada em `ASSINADOR_TESTE_SOFTHSM` e nos caminhos usuais do pacote
//! `softhsm2`. Sem ela, os testes não fazem nada. Nada aqui toca o token real.

mod comum;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard};

use comum::*;
use cryptoki::context::{CInitializeArgs, CInitializeFlags, Pkcs11};
use cryptoki::object::{Attribute, CertificateType, ObjectClass};
use cryptoki::session::UserType;
use cryptoki::types::AuthPin;
use gblinux::certificado::Certificado;
use gblinux::config::Config;
use gblinux::erros;
use gblinux::servico::Opcoes;
use serde_json::json;

const SENHA: &str = "12345678";
const FOLHA: &[u8] = include_bytes!("dados/folha.der");
const FOLHA_CHAVE: &[u8] = include_bytes!("dados/folha.pk8");
const FOLHA2: &[u8] = include_bytes!("dados/folha2.der");
const FOLHA2_CHAVE: &[u8] = include_bytes!("dados/folha2.pk8");
const CA: &[u8] = include_bytes!("dados/ca.der");

/// O SoftHSM é configurado por variável de ambiente; um teste por vez.
static EXCLUSIVO: Mutex<()> = Mutex::new(());

fn softhsm() -> Option<PathBuf> {
    let candidatas = [
        std::env::var("ASSINADOR_TESTE_SOFTHSM").unwrap_or_default(),
        "/usr/lib/softhsm/libsofthsm2.so".into(),
        "/usr/lib/x86_64-linux-gnu/softhsm/libsofthsm2.so".into(),
        "/usr/lib64/pkcs11/libsofthsm2.so".into(),
        "/usr/lib/pkcs11/libsofthsm2.so".into(),
    ];
    candidatas
        .into_iter()
        .filter(|c| !c.is_empty())
        .map(PathBuf::from)
        .find(|c| c.exists())
}

struct Token {
    _pasta: tempfile::TempDir,
    _exclusivo: MutexGuard<'static, ()>,
    biblioteca: PathBuf,
}

fn pem(der: &[u8]) -> String {
    let base = b64(der);
    let linhas: Vec<&str> = base
        .as_bytes()
        .chunks(64)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect();
    format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        linhas.join("\n")
    )
}

/// Token novo com as identidades pedidas (certificado, chave, CKA_ID) e o certificado da AC.
fn token(identidades: &[(&[u8], &[u8], u8)]) -> Option<Token> {
    let biblioteca = softhsm()?;
    let exclusivo = EXCLUSIVO.lock().unwrap_or_else(|e| e.into_inner());
    let pasta = tempfile::tempdir().unwrap();
    std::fs::create_dir(pasta.path().join("tokens")).unwrap();
    let conf = pasta.path().join("softhsm2.conf");
    std::fs::write(
        &conf,
        format!(
            "directories.tokendir = {}/tokens\nobjectstore.backend = file\nlog.level = ERROR\n",
            pasta.path().display()
        ),
    )
    .unwrap();
    // SAFETY: os testes deste arquivo rodam um de cada vez (EXCLUSIVO).
    unsafe { std::env::set_var("SOFTHSM2_CONF", &conf) };
    let executar = |argumentos: &[&str]| {
        let saida = Command::new("softhsm2-util")
            .args(argumentos)
            .output()
            .expect("softhsm2-util");
        assert!(
            saida.status.success(),
            "{}",
            String::from_utf8_lossy(&saida.stderr)
        );
    };
    executar(&[
        "--init-token",
        "--free",
        "--label",
        "teste",
        "--pin",
        SENHA,
        "--so-pin",
        "87654321",
    ]);
    for (i, (_, chave, id)) in identidades.iter().enumerate() {
        let arquivo = pasta.path().join(format!("chave{i}.pem"));
        std::fs::write(&arquivo, pem(chave)).unwrap();
        let id = format!("{id:02x}");
        executar(&[
            "--import",
            arquivo.to_str().unwrap(),
            "--token",
            "teste",
            "--label",
            "chave",
            "--id",
            &id,
            "--pin",
            SENHA,
        ]);
    }
    let contexto = Pkcs11::new(&biblioteca).unwrap();
    contexto
        .initialize(CInitializeArgs::new(CInitializeFlags::OS_LOCKING_OK))
        .unwrap();
    let slot = contexto.get_slots_with_token().unwrap()[0];
    {
        let sessao = contexto.open_rw_session(slot).unwrap();
        sessao
            .login(UserType::User, Some(&AuthPin::from(SENHA.to_string())))
            .unwrap();
        let certificados = identidades
            .iter()
            .map(|(der, _, id)| (*der, vec![*id]))
            .chain([(CA, vec![])]);
        for (der, id) in certificados {
            let certificado = Certificado::analisar(der, &id).unwrap();
            sessao
                .create_object(&[
                    Attribute::Class(ObjectClass::CERTIFICATE),
                    Attribute::CertificateType(CertificateType::X_509),
                    Attribute::Token(true),
                    Attribute::Value(der.to_vec()),
                    Attribute::Id(id),
                    Attribute::Label(b"certificado".to_vec()),
                    Attribute::Subject(certificado.sujeito_der.clone()),
                ])
                .unwrap();
        }
        sessao.logout().unwrap();
    }
    contexto.finalize().unwrap();
    Some(Token {
        _pasta: pasta,
        _exclusivo: exclusivo,
        biblioteca,
    })
}

fn ambiente(token: &Token) -> Ambiente {
    let config = Config {
        biblioteca_pkcs11: token.biblioteca.to_string_lossy().into_owned(),
        ..Config::default()
    };
    let opcoes = Opcoes {
        programa: vec![
            env!("CARGO_BIN_EXE_gblinux").into(),
            gblinux::worker::ARGUMENTO.into(),
        ],
        procurar_workers: Arc::new(Vec::new),
    };
    Ambiente::novo(config, opcoes)
}

fn url(cpf: &str, senha: &str) -> String {
    let mut alvo = "/assinarPdf?nocache=1".to_string();
    if !cpf.is_empty() {
        alvo += &format!("&cpf={}", b64(cpf.as_bytes()));
    }
    if !senha.is_empty() {
        alvo += &format!("&senha={}", b64(senha.as_bytes()));
    }
    alvo
}

fn conferir(dados: &[u8], quantidade: usize) {
    let Ok(_) = Command::new("pdfsig").arg("-v").output() else {
        eprintln!("pdfsig ausente; assinatura não conferida");
        return;
    };
    let arquivo = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(arquivo.path(), dados).unwrap();
    let saida = Command::new("pdfsig").arg(arquivo.path()).output().unwrap();
    let texto = String::from_utf8_lossy(&saida.stdout);
    assert_eq!(
        texto.matches("Signature is Valid").count(),
        quantidade,
        "{texto}"
    );
}

fn contem(dados: &[u8], trecho: &str) -> bool {
    dados.windows(trecho.len()).any(|j| j == trecho.as_bytes())
}

macro_rules! token_ou_pula {
    ($identidades:expr) => {
        match token($identidades) {
            Some(token) => token,
            None => {
                eprintln!("SoftHSM ausente; teste ignorado");
                return;
            }
        }
    };
}

#[test]
fn assina_e_valida() {
    let token = token_ou_pula!(&[(FOLHA, FOLHA_CHAVE, 1)]);
    let amb = ambiente(&token);
    let original = gerar_pdf(2);
    let r = json_post(
        amb.pagina,
        &url("", SENHA),
        &json!({"documento": b64(&original)}),
    );
    assert_eq!(r.status, 200, "{}", r.corpo);
    let assinado = de_b64(&r.corpo);
    assert!(assinado.starts_with(&original));
    conferir(&assinado, 1);
    assert!(contem(&assinado, &format!("{NOME_1} - 0")));
    // Um único CPF no token: nada é perguntado.
    assert!(amb.perguntas.escolhas_pedidas.lock().unwrap().is_empty());
    // Assinar de novo o PDF já assinado acrescenta uma segunda assinatura.
    let r = json_post(
        amb.pagina,
        &url(CPF_1, SENHA),
        &json!({"documento": b64(&assinado)}),
    );
    let duas = de_b64(&r.corpo);
    conferir(&duas, 2);
    assert!(contem(&duas, &format!("{NOME_1} - 1")));
}

#[test]
fn escolha_de_certificado_e_lote() {
    let token = token_ou_pula!(&[(FOLHA, FOLHA_CHAVE, 1), (FOLHA2, FOLHA2_CHAVE, 2)]);
    let amb = ambiente(&token);
    *amb.perguntas.escolha.lock().unwrap() = Some(NOME_2.into());
    *amb.perguntas.senha.lock().unwrap() = Some(SENHA.into());
    let documentos = [b64(&gerar_pdf(1)), b64(&gerar_pdf(3))];
    let r = json_post(
        amb.pagina,
        "/assinarPdfs",
        &json!({"documentos": documentos}),
    );
    assert_eq!(r.status, 200, "{}", r.corpo);
    let lista = r.json();
    assert_eq!(lista.as_array().unwrap().len(), 2);
    for item in lista.as_array().unwrap() {
        let assinado = de_b64(item.as_str().unwrap());
        conferir(&assinado, 1);
        assert!(contem(&assinado, &format!("{NOME_2} - 0")));
    }
    let escolhas = amb.perguntas.escolhas_pedidas.lock().unwrap().clone();
    assert_eq!(escolhas.len(), 1);
    let mut opcoes = escolhas[0].clone();
    opcoes.sort();
    assert_eq!(opcoes, vec![NOME_2.to_string(), NOME_1.to_string()]);
    // A senha é pedida uma única vez para o lote.
    let senhas = amb.perguntas.senhas_pedidas.lock().unwrap().clone();
    assert_eq!(
        senhas,
        vec![(
            "BELTRANA SOUZA:******24725".into(),
            "http://localhost".into(),
            2
        )]
    );

    // Com o CPF informado, não há escolha.
    let r = json_post(
        amb.pagina,
        &url(CPF_1, SENHA),
        &json!({"documento": documentos[0]}),
    );
    assert_eq!(r.status, 200);
    assert_eq!(amb.perguntas.escolhas_pedidas.lock().unwrap().len(), 1);
}

#[test]
fn erros_de_senha_certificado_e_cancelamento() {
    let token = token_ou_pula!(&[(FOLHA, FOLHA_CHAVE, 1), (FOLHA2, FOLHA2_CHAVE, 2)]);
    let amb = ambiente(&token);
    let documento = json!({"documento": b64(&gerar_pdf(1))});
    let mensagem = |alvo: &str| {
        let r = json_post(amb.pagina, alvo, &documento);
        assert_eq!(r.status, 400, "{}", r.corpo);
        r.mensagem()
    };
    assert_eq!(mensagem(&url(CPF_1, "errada1")), erros::SENHA_INCORRETA);
    // Mais curta que o mínimo do token: recusada sem chegar a ele.
    assert_eq!(mensagem(&url(CPF_1, "12")), erros::SENHA_INCORRETA);
    assert_eq!(
        mensagem(&url("11144477735", SENHA)),
        erros::chave_nao_encontrada("11144477735")
    );
    // Escolha cancelada e senha cancelada.
    assert_eq!(mensagem(&url("", SENHA)), erros::CANCELADO);
    assert_eq!(mensagem(&url(CPF_1, "")), erros::CANCELADO);
    // PDF inválido não chega a pedir a senha.
    let senhas_antes = amb.perguntas.senhas_pedidas.lock().unwrap().len();
    let r = json_post(
        amb.pagina,
        &url(CPF_1, ""),
        &json!({"documento": b64(b"isto nao e pdf")}),
    );
    assert_eq!(r.mensagem(), erros::PDF_INVALIDO);
    assert_eq!(
        amb.perguntas.senhas_pedidas.lock().unwrap().len(),
        senhas_antes
    );
    // Depois de tudo isso, a senha certa ainda funciona.
    let r = json_post(amb.pagina, &url(CPF_1, SENHA), &documento);
    assert_eq!(r.status, 200, "{}", r.corpo);
}

#[test]
fn biblioteca_ausente() {
    let token = token_ou_pula!(&[(FOLHA, FOLHA_CHAVE, 1)]);
    let amb_config = Config {
        biblioteca_pkcs11: "/caminho/inexistente.so".into(),
        ..Config::default()
    };
    let opcoes = Opcoes {
        programa: vec![
            env!("CARGO_BIN_EXE_gblinux").into(),
            gblinux::worker::ARGUMENTO.into(),
        ],
        procurar_workers: Arc::new(Vec::new),
    };
    let amb = Ambiente::novo(amb_config, opcoes);
    let r = json_post(
        amb.pagina,
        &url(CPF_1, SENHA),
        &json!({"documento": b64(&gerar_pdf(1))}),
    );
    assert_eq!(r.mensagem(), erros::TOKEN_NAO_ENCONTRADO);
    drop(token);
}

#[test]
fn comando_testar_assinatura() {
    let token = token_ou_pula!(&[(FOLHA, FOLHA_CHAVE, 1)]);
    let amb = ambiente(&token);
    let pasta = tempfile::tempdir().unwrap();
    let arquivo = pasta.path().join("doc.pdf");
    std::fs::write(&arquivo, gerar_pdf(1)).unwrap();
    *amb.perguntas.senha.lock().unwrap() = Some(SENHA.into());
    let saida = Command::new(env!("CARGO_BIN_EXE_gblinux"))
        .args([
            "testar-assinatura",
            arquivo.to_str().unwrap(),
            "--porta",
            &amb.pagina.port().to_string(),
        ])
        .output()
        .unwrap();
    let texto = String::from_utf8_lossy(&saida.stdout);
    assert!(
        saida.status.success() || !Path::new("/usr/bin/pdfsig").exists(),
        "{texto}\n{}",
        String::from_utf8_lossy(&saida.stderr)
    );
    assert!(pasta.path().join("doc-assinado.pdf").exists(), "{texto}");
}
