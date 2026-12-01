//! CMS `SignedData` destacado (adbe.pkcs7.detached), montado em DER.

use crate::certificado::Certificado;

const OID_SIGNED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02];
const OID_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x01];
const OID_SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
const OID_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
const OID_CONTENT_TYPE: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x03];
const OID_MESSAGE_DIGEST: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x04];

pub const TAMANHO_CONTENTS: usize = 8192;

fn tlv(tag: u8, conteudo: &[u8]) -> Vec<u8> {
    let mut saida = vec![tag];
    let tamanho = conteudo.len();
    if tamanho < 0x80 {
        saida.push(tamanho as u8);
    } else {
        let bytes: Vec<u8> = tamanho
            .to_be_bytes()
            .into_iter()
            .skip_while(|b| *b == 0)
            .collect();
        saida.push(0x80 | bytes.len() as u8);
        saida.extend(bytes);
    }
    saida.extend_from_slice(conteudo);
    saida
}

fn sequencia(partes: &[&[u8]]) -> Vec<u8> {
    tlv(0x30, &partes.concat())
}

/// SET OF em DER: elementos em ordem crescente de codificação.
fn conjunto(tag: u8, mut partes: Vec<Vec<u8>>) -> Vec<u8> {
    partes.sort();
    tlv(tag, &partes.concat())
}

fn oid(valor: &[u8]) -> Vec<u8> {
    tlv(0x06, valor)
}

fn algoritmo(identificador: &[u8]) -> Vec<u8> {
    sequencia(&[&oid(identificador), &[0x05, 0x00]])
}

/// Atributos assinados em DER, com a tag SET (0x31): é sobre esta codificação que se assina.
pub fn atributos_assinados(digest: &[u8]) -> Vec<u8> {
    let tipo = sequencia(&[&oid(OID_CONTENT_TYPE), &conjunto(0x31, vec![oid(OID_DATA)])]);
    let resumo = sequencia(&[
        &oid(OID_MESSAGE_DIGEST),
        &conjunto(0x31, vec![tlv(0x04, digest)]),
    ]);
    conjunto(0x31, vec![tipo, resumo])
}

pub fn montar_cms<E>(
    digest: &[u8],
    assinante: &Certificado,
    cadeia: &[&Certificado],
    assinar: impl FnOnce(&[u8]) -> Result<Vec<u8>, E>,
) -> Result<Vec<u8>, E> {
    let atributos = atributos_assinados(digest);
    let assinatura = assinar(&atributos)?;
    let mut atributos_implicitos = atributos;
    atributos_implicitos[0] = 0xa0; // [0] IMPLICIT

    let sha256 = algoritmo(OID_SHA256);
    let info = sequencia(&[
        &[0x02, 0x01, 0x01],
        &sequencia(&[&assinante.emissor_der, &tlv(0x02, &assinante.serial)]),
        &sha256,
        &atributos_implicitos,
        &algoritmo(OID_RSA),
        &tlv(0x04, &assinatura),
    ]);
    let certificados = std::iter::once(assinante)
        .chain(cadeia.iter().copied())
        .map(|c| c.der.clone())
        .collect();
    let dados = sequencia(&[
        &[0x02, 0x01, 0x01],
        &conjunto(0x31, vec![sha256.clone()]),
        &sequencia(&[&oid(OID_DATA)]),
        &conjunto(0xa0, certificados),
        &conjunto(0x31, vec![info]),
    ]);
    Ok(sequencia(&[&oid(OID_SIGNED_DATA), &tlv(0xa0, &dados)]))
}

/// Espaço para o CMS: 8192 bytes, ou mais se a cadeia real exigir.
///
/// A assinatura RSA tem sempre o tamanho da chave e o hash tem 32 bytes. Por isso, montar o CMS
/// com valores vazios desses tamanhos dá o tamanho exato do CMS final.
pub fn reserva_contents(assinante: &Certificado, cadeia: &[&Certificado]) -> usize {
    let tamanho = assinante.tamanho_chave_bytes();
    let modelo = montar_cms::<()>(&[0; 32], assinante, cadeia, |_| Ok(vec![0; tamanho]))
        .expect("a assinatura de teste não falha");
    TAMANHO_CONTENTS.max(modelo.len())
}

#[cfg(test)]
mod testes {
    use super::*;

    const FOLHA: &[u8] = include_bytes!("../tests/dados/folha.der");
    const CA: &[u8] = include_bytes!("../tests/dados/ca.der");
    /// Gerado pela versão em Python (asn1crypto) com as mesmas entradas.
    const REFERENCIA: &[u8] = include_bytes!("../tests/dados/cms_referencia.der");

    #[test]
    fn igual_a_referencia() {
        let folha = Certificado::analisar(FOLHA, b"").unwrap();
        let ca = Certificado::analisar(CA, b"").unwrap();
        let digest: Vec<u8> = (0..32).collect();
        let mut assinado = Vec::new();
        let der = montar_cms::<()>(&digest, &folha, &[&ca], |dados| {
            assinado = dados.to_vec();
            Ok(vec![1; 256])
        })
        .unwrap();
        assert_eq!(assinado, atributos_assinados(&digest));
        assert_eq!(der, REFERENCIA);
    }

    #[test]
    fn reserva_cresce_com_a_cadeia() {
        let folha = Certificado::analisar(FOLHA, b"").unwrap();
        assert_eq!(reserva_contents(&folha, &[]), TAMANHO_CONTENTS);
        let cadeia = vec![&folha; 12];
        assert!(reserva_contents(&folha, &cadeia) > TAMANHO_CONTENTS);
    }
}
