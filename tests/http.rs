//! Contrato HTTP das duas portas, com um processo filho falso no lugar do token.

mod comum;

use std::sync::Arc;

use comum::*;
use gblinux::config::Config;
use gblinux::erros;
use gblinux::servico::Opcoes;
use serde_json::json;

/// Filho que grava o pedido em `$ARQ`, pede a senha, grava a resposta e devolve "abc".
const FILHO_ECO: &str = r#"read pedido; printf '%s\n' "$pedido" > "$ARQ"
echo '{"tipo":"senha","titular":"FULANO:******78909"}'
read resposta; printf '%s\n' "$resposta" >> "$ARQ"
echo '{"tipo":"resultado","documentos":["YWJj","ZGVm"]}'"#;

fn opcoes(script: &str, arquivo: &std::path::Path) -> Opcoes {
    let script = format!("ARQ='{}'\n{script}", arquivo.display());
    Opcoes {
        programa: vec!["sh".into(), "-c".into(), script.into()],
        procurar_workers: Arc::new(Vec::new),
    }
}

fn ambiente_eco() -> (Ambiente, tempfile::TempDir) {
    let pasta = tempfile::tempdir().unwrap();
    let ambiente = Ambiente::novo(
        Config::default(),
        opcoes(FILHO_ECO, &pasta.path().join("pedido")),
    );
    (ambiente, pasta)
}

fn conversa(pasta: &tempfile::TempDir) -> (serde_json::Value, serde_json::Value) {
    let texto = std::fs::read_to_string(pasta.path().join("pedido")).unwrap();
    let mut linhas = texto.lines();
    let pedido = serde_json::from_str(linhas.next().unwrap()).unwrap();
    let resposta = serde_json::from_str(linhas.next().unwrap()).unwrap();
    (pedido, resposta)
}

#[test]
fn options_e_rotas() {
    let (amb, _pasta) = ambiente_eco();
    for porta in [amb.pagina, amb.direta] {
        let r = pedir(porta, "OPTIONS", "/qualquer", &[], b"");
        assert_eq!(r.status, 204);
        assert_eq!(r.corpo, "");
        assert_eq!(r.cabecalho("Access-Control-Allow-Origin"), Some("*"));
        assert_eq!(
            r.cabecalho("Access-Control-Allow-Methods"),
            Some("POST, GET, OPTIONS")
        );
        assert_eq!(r.cabecalho("Access-Control-Allow-Headers"), Some("*"));
        let r = pedir(porta, "GET", "/naoexiste", &[], b"");
        assert_eq!(r.status, 404);
        assert_eq!(r.cabecalho("Access-Control-Allow-Origin"), Some("*"));
    }
    let r = pedir(amb.pagina, "GET", "/assinadorLoteDisponivel", &[], b"");
    assert_eq!((r.status, r.json()), (200, json!({"ativo": true})));
    let r = pedir(amb.pagina, "GET", "/assinadorGovBrDisponivel", &[], b"");
    assert_eq!((r.status, r.json()), (404, json!({"disponivel": false})));
    let r = pedir(amb.pagina, "GET", "/dadosDaMaquina", &[], b"");
    assert_eq!(r.status, 200);
    assert_eq!(
        r.cabecalho("Content-Type"),
        Some("application/json, charset=UTF-8")
    );
    let dados = r.json();
    assert_eq!(dados["pcnome"], "gblinux");
    assert_eq!(dados["version"], "2.7.0");
    assert!(dados["ip"].is_string() && dados["macaddress"].is_string());
    // A porta direta não tem as rotas da página nem aceita GET.
    assert_eq!(
        pedir(amb.direta, "GET", "/dadosDaMaquina", &[], b"").status,
        404
    );
    assert_eq!(
        pedir(amb.direta, "GET", "/assinarPdf", &[], b"").status,
        404
    );
}

#[test]
fn somente_enderecos_locais() {
    let (amb, _pasta) = ambiente_eco();
    assert!(
        amb.servidores
            .enderecos()
            .iter()
            .all(|e| e.ip().is_loopback())
    );
    let ipv6 = amb.servidores.enderecos().iter().find(|e| e.is_ipv6());
    if let Some(endereco) = ipv6 {
        assert_eq!(
            pedir(*endereco, "GET", "/assinadorLoteDisponivel", &[], b"").status,
            200
        );
    }
}

#[test]
fn erros_sem_documento() {
    let (amb, _pasta) = ambiente_eco();
    let r = pedir(amb.pagina, "POST", "/assinarPdf", &[], b"");
    assert_eq!((r.status, r.corpo.as_str()), (400, erros::SEM_DOCUMENTO));
    let r = pedir(amb.pagina, "GET", "/assinarPdf", &[], b"");
    assert_eq!((r.status, r.corpo.as_str()), (400, erros::SEM_DOCUMENTO));
    let r = pedir(amb.pagina, "GET", "/assinarPdfs", &[], b"");
    assert_eq!((r.status, r.corpo.as_str()), (400, erros::SEM_DOCUMENTO));
    let r = json_post(amb.pagina, "/assinarPdfs", &json!({"documentos": []}));
    assert_eq!((r.status, r.corpo.as_str()), (400, erros::SEM_DOCUMENTO));
    let r = json_post(amb.direta, "/assinarPdf", &json!({}));
    assert_eq!(
        (r.status, r.mensagem().as_str()),
        (400, erros::SEM_DOCUMENTO)
    );
    assert_eq!(r.json()["status"], 400);
    let r = json_post(amb.direta, "/assinarPdfs", &json!({"documentos": [""]}));
    assert_eq!(
        (r.status, r.mensagem().as_str()),
        (400, erros::SEM_DOCUMENTO)
    );
    assert!(
        amb.resultados
            .lock()
            .unwrap()
            .iter()
            .all(|m| m == erros::SEM_DOCUMENTO)
    );
}

#[test]
fn assinar_pdfs_erros() {
    let (amb, _pasta) = ambiente_eco();
    let r = json_post(
        amb.pagina,
        "/assinarPdfs",
        &json!({"assinarComGovBR": true, "documentos": ["QUJD"]}),
    );
    assert_eq!(r.status, 500);
    assert_eq!(
        r.json(),
        json!({"status": 500, "message": erros::GOVBR_INDISPONIVEL})
    );
    let r = json_post(amb.pagina, "/assinarPdfs", &json!({"documentos": "x"}));
    assert_eq!(
        (r.status, r.corpo.as_str()),
        (
            400,
            "Erro ao processar JSON: documentos precisa ser uma lista"
        )
    );
    let r = json_post(amb.pagina, "/assinarPdfs", &json!(["x"]));
    assert_eq!(
        (r.status, r.corpo.as_str()),
        (400, "Erro ao processar JSON: o corpo precisa ser um objeto")
    );
    let r = pedir(amb.pagina, "POST", "/assinarPdfs", &[], b"{nao json");
    assert!(r.status == 400 && r.corpo.starts_with("Erro ao processar JSON: "));
    let r = json_post(
        amb.pagina,
        "/assinarPdfs",
        &json!({"documentos": ["file:///etc/hostname"]}),
    );
    assert_eq!(
        (r.status, r.corpo.as_str()),
        (
            400,
            "Erro ao processar documento -> o item não é uma URL http(s) nem Base64"
        )
    );
    let r = json_post(
        amb.direta,
        "/assinarPdfs",
        &json!({"documentos": ["http://x/a.pdf"]}),
    );
    assert_eq!(
        r.mensagem(),
        "Erro ao processar documento -> o item não é Base64"
    );
    // fileDownload só aceita http(s).
    let r = pedir(
        amb.pagina,
        "GET",
        &format!("/assinarPdf?fileDownload={}", b64(b"file:///etc/hostname")),
        &[],
        b"",
    );
    assert_eq!(r.status, 400);
    assert_eq!(
        r.corpo,
        "Não foi possivel baixar o arquivo -> somente URLs http e https são aceitas"
    );
}

#[test]
fn corpo_acima_do_limite() {
    let pasta = tempfile::tempdir().unwrap();
    let config = Config {
        limite_bytes: 10,
        ..Config::default()
    };
    let amb = Ambiente::novo(config, opcoes(FILHO_ECO, &pasta.path().join("pedido")));
    let r = pedir(amb.pagina, "POST", "/assinarPdf", &[], &[b'x'; 100]);
    assert_eq!(
        (r.status, r.corpo.as_str()),
        (413, "O corpo excede o tamanho máximo permitido")
    );
}

#[test]
fn porta_3399_envia_cpf_e_senha_da_query() {
    let (amb, pasta) = ambiente_eco();
    let alvo = format!(
        "/assinarPdf?nocache=1&cpf={}&senha={}",
        b64(CPF_1.as_bytes()),
        b64(b"s3nh@")
    );
    let r = json_post(amb.pagina, &alvo, &json!({"documento": b64(b"%PDF")}));
    assert_eq!(r.status, 200);
    assert_eq!(
        r.cabecalho("Content-Type"),
        Some("application/json, charset=UTF-8")
    );
    assert_eq!(r.corpo, "YWJj");
    let (pedido, resposta) = conversa(&pasta);
    assert_eq!(pedido["cpf"], CPF_1);
    assert_eq!(pedido["documentos"], json!([b64(b"%PDF")]));
    assert_eq!(de_b64(resposta["senha"].as_str().unwrap()), b"s3nh@");
    // A senha veio na query: a janela não foi aberta.
    assert!(amb.perguntas.senhas_pedidas.lock().unwrap().is_empty());
    assert_eq!(
        amb.resultados.lock().unwrap().last().unwrap(),
        "2 documentos assinados"
    );
}

#[test]
fn porta_3399_lote_e_senha_pela_janela() {
    let (amb, pasta) = ambiente_eco();
    *amb.perguntas.senha.lock().unwrap() = Some("digitada".into());
    let r = json_post(
        amb.pagina,
        "/assinarPdfs",
        &json!({"documentos": [b64(b"um"), "", b64(b"dois")]}),
    );
    assert_eq!((r.status, r.json()), (200, json!(["YWJj", "ZGVm"])));
    let (pedido, resposta) = conversa(&pasta);
    assert_eq!(pedido["documentos"], json!([b64(b"um"), b64(b"dois")]));
    assert_eq!(de_b64(resposta["senha"].as_str().unwrap()), b"digitada");
    let pedidas = amb.perguntas.senhas_pedidas.lock().unwrap();
    assert_eq!(
        *pedidas,
        vec![(
            "FULANO:******78909".to_string(),
            "http://localhost".to_string(),
            2
        )]
    );
}

#[test]
fn senha_cancelada_vai_como_nula() {
    let (amb, pasta) = ambiente_eco();
    let r = json_post(
        amb.pagina,
        "/assinarPdf",
        &json!({"documento": b64(b"%PDF")}),
    );
    assert_eq!(r.status, 200);
    let (_, resposta) = conversa(&pasta);
    assert_eq!(resposta, json!({"senha": null}));
}

#[test]
fn porta_4499_usa_headers_em_texto_puro() {
    let (amb, pasta) = ambiente_eco();
    let corpo = json!({"documento": b64(b"%PDF")}).to_string();
    let senha = "çenha".as_bytes();
    let r = pedir(
        amb.direta,
        "POST",
        "/assinarPdf",
        &[
            ("cpf", CPF_2.as_bytes()),
            ("senha", senha),
            ("Content-Type", b"application/json"),
        ],
        corpo.as_bytes(),
    );
    assert_eq!((r.status, r.corpo.as_str()), (200, "YWJj"));
    let (pedido, resposta) = conversa(&pasta);
    assert_eq!(pedido["cpf"], CPF_2);
    assert_eq!(de_b64(resposta["senha"].as_str().unwrap()), senha);
}

#[test]
fn erro_do_filho_vira_json_400() {
    let pasta = tempfile::tempdir().unwrap();
    let script = r#"read pedido; echo '{"tipo":"erro","mensagem":"Token não encontrado"}'"#;
    let amb = Ambiente::novo(Config::default(), opcoes(script, &pasta.path().join("x")));
    let r = json_post(
        amb.pagina,
        "/assinarPdf",
        &json!({"documento": b64(b"%PDF")}),
    );
    assert_eq!(r.status, 400);
    assert_eq!(
        r.json(),
        json!({"status": 400, "message": erros::TOKEN_NAO_ENCONTRADO})
    );
    assert_eq!(
        amb.resultados.lock().unwrap().last().unwrap(),
        erros::TOKEN_NAO_ENCONTRADO
    );
}

#[test]
fn expect_100_continue() {
    let (amb, _pasta) = ambiente_eco();
    let corpo = json!({"documento": b64(b"%PDF")}).to_string();
    let r = pedir(
        amb.pagina,
        "POST",
        "/assinarPdf",
        &[("Expect", b"100-continue")],
        corpo.as_bytes(),
    );
    // A resposta provisória vem antes da final.
    assert_eq!(r.status, 100);
}
