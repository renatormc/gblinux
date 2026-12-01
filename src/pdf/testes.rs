//! PDFs com estruturas variadas, assinados com chave em memória, sem token.

use std::collections::BTreeMap;
use std::process::Command;

use lopdf::{Document, Object};
use rsa::pkcs8::DecodePrivateKey;
use rsa::{Pkcs1v15Sign, PrivateKey};
use sha2::{Digest, Sha256};

use super::escrita::Escritor;
use super::*;
use crate::certificado::Certificado;
use crate::cms;

const NOME: &str = "FULANO SILVA:12345678909";
const FOLHA: &[u8] = include_bytes!("../../tests/dados/folha.der");
const CHAVE: &[u8] = include_bytes!("../../tests/dados/folha.pk8");
const DIGEST_INFO_SHA256: &[u8] = &[
    0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05,
    0x00, 0x04, 0x20,
];

/// PDF mínimo, sem dependência de arquivos externos. `extras` entram no catálogo.
pub fn gerar_pdf(paginas: usize) -> Vec<u8> {
    gerar_pdf_com(paginas, "", &[])
}

fn gerar_pdf_com(paginas: usize, extras_raiz: &str, objetos_extras: &[&str]) -> Vec<u8> {
    let mut objetos = vec![
        format!("<< /Type /Catalog /Pages 2 0 R {extras_raiz}>>"),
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
    objetos.extend(objetos_extras.iter().map(|o| o.to_string()));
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

/// PDF de duas páginas com catálogo e árvore de páginas em um object stream, e xref em stream.
fn gerar_pdf_xref_stream() -> Vec<u8> {
    let catalogo = "<< /Type /Catalog /Pages 2 0 R >>";
    let arvore = "<< /Type /Pages /Count 2 /Kids [3 0 R 5 0 R] >>";
    let cabecalho = format!("1 0 2 {} ", catalogo.len() + 1);
    let conteudo_objstm = format!("{cabecalho}{catalogo}\n{arvore}");
    let mut saida = b"%PDF-1.7\n".to_vec();
    let mut posicoes = BTreeMap::new();
    let mut objeto = |saida: &mut Vec<u8>, numero: u32, corpo: String| {
        posicoes.insert(numero, saida.len());
        saida.extend(format!("{numero} 0 obj\n{corpo}\nendobj\n").into_bytes());
    };
    for (pagina, conteudo) in [(3, 4), (5, 6)] {
        objeto(
            &mut saida,
            pagina,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Contents {conteudo} 0 R >>"
            ),
        );
        let fluxo = "BT /F1 12 Tf 100 700 Td (Pagina) Tj ET";
        objeto(
            &mut saida,
            conteudo,
            format!("<< /Length {} >>\nstream\n{fluxo}\nendstream", fluxo.len()),
        );
    }
    objeto(
        &mut saida,
        7,
        format!(
            "<< /Type /ObjStm /N 2 /First {} /Length {} >>\nstream\n{conteudo_objstm}\nendstream",
            cabecalho.len(),
            conteudo_objstm.len()
        ),
    );
    let inicio = saida.len();
    let mut dados = vec![0u8, 0, 0, 0, 0, 0xff, 0xff];
    for (numero, tipo) in [
        (1u32, 2u8),
        (2, 2),
        (3, 1),
        (4, 1),
        (5, 1),
        (6, 1),
        (7, 1),
        (8, 1),
    ] {
        dados.push(tipo);
        if tipo == 2 {
            dados.extend_from_slice(&7u32.to_be_bytes());
            dados.extend_from_slice(&((numero - 1) as u16).to_be_bytes());
        } else {
            let posicao = if numero == 8 {
                inicio
            } else {
                posicoes[&numero]
            };
            dados.extend_from_slice(&(posicao as u32).to_be_bytes());
            dados.extend_from_slice(&0u16.to_be_bytes());
        }
    }
    saida.extend(
        format!(
            "8 0 obj\n<< /Type /XRef /Size 9 /W [1 4 2] /Root 1 0 R /Length {} >>\nstream\n",
            dados.len()
        )
        .into_bytes(),
    );
    saida.extend(dados);
    saida.extend(format!("\nendstream\nendobj\nstartxref\n{inicio}\n%%EOF\n").into_bytes());
    saida
}

fn assinar_com(dados: &[u8], nome: &str, cadeia: &[&Certificado]) -> Vec<u8> {
    let folha = Certificado::analisar(FOLHA, b"").unwrap();
    let chave = PrivateKey::from_pkcs8_der(CHAVE).unwrap();
    validar(dados).unwrap();
    let reserva = cms::reserva_contents(&folha, cadeia);
    let preparado = preparar(dados, nome, reserva).unwrap();
    let der = cms::montar_cms::<()>(&preparado.digest, &folha, cadeia, |atributos| {
        let entrada = [DIGEST_INFO_SHA256, &Sha256::digest(atributos)].concat();
        Ok(chave
            .sign(Pkcs1v15Sign::new_unprefixed(), &entrada)
            .unwrap())
    })
    .unwrap();
    assert!(der.len() <= reserva);
    let assinado = preparado.embutir(&der).unwrap();
    assert!(assinado.starts_with(dados));
    assinado
}

fn assinar(dados: &[u8]) -> Vec<u8> {
    assinar_com(dados, NOME, &[])
}

/// Confere com o `pdfsig` do poppler, quando instalado.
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

fn ler(dados: &[u8]) -> Document {
    Document::load_mem(dados).unwrap()
}

fn campos(documento: &Document) -> Vec<Object> {
    let raiz = raiz(documento).unwrap();
    let form = dicionario(documento, raiz.get(b"AcroForm").unwrap()).unwrap();
    lista(documento, form.get(b"Fields").unwrap())
        .unwrap()
        .clone()
}

fn anotacoes(documento: &Document, pagina: usize) -> usize {
    let raiz = raiz(documento).unwrap();
    let id = paginas(documento, raiz).unwrap()[pagina];
    let pagina = documento.get_dictionary(id).unwrap();
    lista(documento, pagina.get(b"Annots").unwrap())
        .unwrap()
        .len()
}

#[test]
fn posicoes() {
    let nome = format!("{}:12345678909", "X".repeat(12));
    let p = calcular_posicao(&nome, &[]);
    assert_eq!((p.x1, p.y1, p.x2), (10.0, 65.0, 45.0));
    assert!((p.y2 - 151.4).abs() < 1e-9);
    assert_eq!(p.nome_campo, format!("{nome} - 0"));

    let segunda = calcular_posicao(&nome, &["Y".repeat(28)]);
    assert_eq!((segunda.x1, segunda.x2), (10.0, 45.0));
    assert!((segunda.y1 - 165.8).abs() < 1e-9);
    assert!((segunda.y2 - 252.2).abs() < 1e-9);
    assert_eq!(segunda.nome_campo, format!("{nome} - 1"));

    let quarta = calcular_posicao(
        "A:12345678909",
        &["a".repeat(10), "b".repeat(10), "c".repeat(10)],
    );
    assert_eq!((quarta.x1, quarta.x2, quarta.y1), (35.0, 70.0, 65.0));
}

#[test]
fn mascara() {
    assert_eq!(
        mascarar("FULANO DE TAL:52998224725"),
        "FULANO DE TAL:******24725"
    );
}

#[test]
fn assina_e_valida_com_duas_paginas() {
    let original = gerar_pdf(2);
    let assinado = assinar(&original);
    conferir(&assinado, 1);
    // Para conferir o selo a olho: GBLINUX_AMOSTRA=/tmp/a.pdf cargo test assina_e_valida
    if let Ok(caminho) = std::env::var("GBLINUX_AMOSTRA") {
        std::fs::write(caminho, assinar(&assinado)).unwrap();
    }
    let documento = ler(&assinado);
    let campos = campos(&documento);
    assert_eq!(campos.len(), 1);
    assert_eq!(anotacoes(&documento, 0), 1);
    assert_eq!(anotacoes(&documento, 1), 1);
    let widget = dicionario(&documento, &campos[0]).unwrap();
    assert_eq!(widget.get(b"F").unwrap().as_i64().unwrap(), 132);
    let retangulo: Vec<f32> = widget
        .get(b"Rect")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_float().unwrap())
        .collect();
    assert_eq!(retangulo, vec![10.0, 65.0, 45.0, 65.0 + 24.0 * 3.6]);
    let form = dicionario(
        &documento,
        raiz(&documento).unwrap().get(b"AcroForm").unwrap(),
    )
    .unwrap();
    assert_eq!(form.get(b"SigFlags").unwrap().as_i64().unwrap(), 3);
}

#[test]
fn xref_stream_e_object_stream() {
    let original = gerar_pdf_xref_stream();
    assert_eq!(ler(&original).get_pages().len(), 2);
    let assinado = assinar(&original);
    // As revisões novas também usam stream de referência cruzada.
    assert!(
        !assinado[original.len()..]
            .windows(6)
            .any(|j| j == b"\nxref\n")
    );
    conferir(&assinado, 1);
    assert_eq!(campos(&ler(&assinado)).len(), 1);
}

#[test]
fn formulario_e_anotacoes_existentes() {
    // Lista indireta compartilhada entre /Fields e as anotações da primeira página.
    let original = gerar_pdf_com(
        2,
        "/AcroForm << /Fields 8 0 R >> ",
        &["<< /FT /Tx /T (texto) >>", "[7 0 R]"],
    );
    let original = String::from_utf8(original)
        .unwrap()
        .replace(
            "/MediaBox [0 0 595 842] /Contents 4 0 R",
            "/MediaBox [0 0 595 842] /Contents 4 0 R /Annots 8 0 R",
        )
        .into_bytes();
    let original = gerar_xref_correta(&original);
    let assinado = assinar(&original);
    conferir(&assinado, 1);
    let documento = ler(&assinado);
    assert_eq!(campos(&documento).len(), 2);
    assert_eq!(anotacoes(&documento, 0), 2);
    assert_eq!(anotacoes(&documento, 1), 1);
}

/// Refaz a tabela de referência cruzada depois de uma edição de texto no PDF gerado.
fn gerar_xref_correta(pdf: &[u8]) -> Vec<u8> {
    let texto = String::from_utf8_lossy(pdf);
    let corpo_fim = texto.find("xref\n").unwrap();
    let mut saida = pdf[..corpo_fim].to_vec();
    let mut posicoes = Vec::new();
    let mut numero = 1;
    while let Some(p) = texto[..corpo_fim].find(&format!("\n{numero} 0 obj\n")) {
        posicoes.push(p + 1);
        numero += 1;
    }
    let inicio = saida.len();
    saida.extend(format!("xref\n0 {}\n0000000000 65535 f \n", posicoes.len() + 1).into_bytes());
    for p in &posicoes {
        saida.extend(format!("{p:010} 00000 n \n").into_bytes());
    }
    saida.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{inicio}\n%%EOF\n",
            posicoes.len() + 1
        )
        .into_bytes(),
    );
    saida
}

#[test]
fn fields_repetido_conta_uma_vez() {
    let assinado = assinar(&gerar_pdf(2));
    let documento = ler(&assinado);
    let raiz_doc = raiz(&documento).unwrap();
    let id_form = raiz_doc.get(b"AcroForm").unwrap().as_reference().unwrap();
    let mut form = documento.get_dictionary(id_form).unwrap().clone();
    let primeiro = campos(&documento)[0].clone();
    form.set("Fields", Object::Array(vec![primeiro.clone(), primeiro]));
    let mut escritor = Escritor::novo(&assinado, &documento).unwrap();
    escritor.gravar_revisao(&BTreeMap::from([(
        id_form,
        escrita::em_bytes(&Object::Dictionary(form)),
    )]));
    let repetido = escritor.saida;
    let documento = ler(&repetido);
    assert_eq!(campos(&documento).len(), 2);
    assert_eq!(
        campos_assinados(&documento, raiz(&documento).unwrap()).unwrap(),
        vec![format!("{NOME} - 0")]
    );
}

#[test]
fn quatro_assinaturas_mudam_de_coluna() {
    let mut dados = gerar_pdf(1);
    for _ in 0..4 {
        dados = assinar(&dados);
    }
    conferir(&dados, 4);
    let documento = ler(&dados);
    let quarta = dicionario(&documento, &campos(&documento)[3])
        .unwrap()
        .clone();
    let Object::String(nome, _) = quarta.get(b"T").unwrap() else {
        panic!()
    };
    assert_eq!(texto_pdf(nome), format!("{NOME} - 3"));
    assert_eq!(
        quarta.get(b"Rect").unwrap().as_array().unwrap()[0]
            .as_float()
            .unwrap(),
        35.0
    );
}

#[test]
fn docmdp_sem_alteracao_recusado() {
    let pdf = gerar_pdf_com(
        1,
        "/Perms << /DocMDP 5 0 R >> ",
        &[
            "<< /Reference [<< /TransformMethod /DocMDP /TransformParams << /P 1 /Type /TransformParams >> >>] >>",
        ],
    );
    assert_eq!(validar(&pdf).unwrap_err().mensagem(), PDF_INVALIDO);
    let permitido = String::from_utf8(pdf)
        .unwrap()
        .replace("/P 1 ", "/P 2 ")
        .into_bytes();
    validar(&permitido).unwrap();
}

#[test]
fn criptografado_e_lixo_recusados() {
    let pdf = gerar_pdf_com(
        1,
        "",
        &[
            "<< /Filter /Standard /V 1 /R 2 /O <00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff> /U <00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff> /P -4 >>",
        ],
    );
    let pdf = String::from_utf8(pdf)
        .unwrap()
        .replace(
            "/Root 1 0 R >>",
            "/Root 1 0 R /Encrypt 5 0 R /ID [<00> <00>] >>",
        )
        .into_bytes();
    assert!(validar(&pdf).is_err());
    assert!(validar(b"isto nao e um pdf").is_err());
    assert!(preparar(b"%PDF-1.4\n", NOME, 8192).is_err());
}

#[test]
fn contents_cresce_com_a_cadeia() {
    let folha = Certificado::analisar(FOLHA, b"").unwrap();
    let cadeia = vec![&folha; 12];
    let reserva = cms::reserva_contents(&folha, &cadeia);
    assert!(reserva > cms::TAMANHO_CONTENTS);
    let assinado = assinar_com(&gerar_pdf(1), NOME, &cadeia);
    conferir(&assinado, 1);
}

#[test]
fn nome_com_acentos() {
    let nome = "JOÃO DA CONCEIÇÃO:12345678909";
    let assinado = assinar_com(&gerar_pdf(1), nome, &[]);
    conferir(&assinado, 1);
    let documento = ler(&assinado);
    let campo = dicionario(&documento, &campos(&documento)[0])
        .unwrap()
        .clone();
    let Object::String(bytes, _) = campo.get(b"T").unwrap() else {
        panic!()
    };
    assert_eq!(texto_pdf(bytes), format!("{nome} - 0"));
    let nome_ucs = "李 雷:12345678909";
    let assinado = assinar_com(&gerar_pdf(1), nome_ucs, &[]);
    conferir(&assinado, 1);
}

#[test]
fn data_no_formato_do_pdf() {
    use chrono::FixedOffset;
    let fuso = FixedOffset::west_opt(3 * 3600).unwrap();
    let agora = fuso.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap();
    assert_eq!(data_pdf(&agora), "D:20260102030405-03'00'");
}
