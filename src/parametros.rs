//! Decodificação da query da porta 3399 e validação do CPF.

use base64::Engine;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};

const BASE64_TOLERANTE: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ParametrosPagina {
    pub cpf: String,
    /// Bytes como vieram: uma senha que não é UTF-8 é recusada sem gastar uma tentativa.
    pub senha: Vec<u8>,
    pub file_download: String,
}

/// Como o `b64decode` do Python: ignora caracteres fora do alfabeto e aceita padding ausente.
/// Um valor impossível de decodificar vira vazio.
pub fn base64_tolerante(valor: &str) -> Vec<u8> {
    let limpo: String = valor
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '+' || *c == '/')
        .collect();
    BASE64_TOLERANTE.decode(limpo).unwrap_or_default()
}

fn hexa(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|d| d as u8)
}

/// Decodifica `%XX` como UTF-8, trocando sequências inválidas, como o `unquote` do Python.
pub fn unquote(texto: &str) -> String {
    let bytes = texto.as_bytes();
    let mut saida = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(a), Some(b)) = (hexa(bytes[i + 1]), hexa(bytes[i + 2]))
        {
            saida.push(a * 16 + b);
            i += 3;
            continue;
        }
        saida.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&saida).into_owned()
}

pub fn unquote_plus(texto: &str) -> String {
    unquote(&texto.replace('+', " "))
}

/// `query` é a parte crua da URL, depois do `?`; pode ser vazia.
pub fn decodificar_query(query: &str) -> ParametrosPagina {
    // unquote, e não unquote_plus: o `+` faz parte do alfabeto Base64.
    let decodificada = unquote(query);
    let mut pares: Vec<(&str, &str)> = Vec::new();
    for par in decodificada.split('&') {
        let (nome, valor) = par.split_once('=').unwrap_or((par, ""));
        if !pares.iter().any(|(n, _)| *n == nome) {
            pares.push((nome, valor));
        }
    }
    let valor = |nome: &str| {
        pares
            .iter()
            .find(|(n, _)| *n == nome)
            .map(|(_, v)| *v)
            .unwrap_or("")
    };
    let texto = |nome: &str| String::from_utf8_lossy(&base64_tolerante(valor(nome))).into_owned();
    ParametrosPagina {
        cpf: unquote_plus(&texto("cpf")),
        // A senha não passa por URL-decode.
        senha: base64_tolerante(valor("senha")),
        file_download: unquote_plus(&texto("fileDownload")),
    }
}

/// Decodifica um PDF em Base64, removendo espaços em branco.
pub fn decodificar_documento(valor: &str) -> Vec<u8> {
    base64_tolerante(valor)
}

pub fn parece_base64(valor: &str) -> bool {
    !valor.is_empty()
        && valor
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"+/=\r\n".contains(&c))
}

pub fn cpf_valido(cpf: &str) -> bool {
    let digitos: Vec<u32> = cpf.chars().filter_map(|c| c.to_digit(10)).collect();
    if cpf.len() != 11 || digitos.len() != 11 || !cpf.is_ascii() {
        return false;
    }
    if digitos.iter().all(|d| *d == digitos[0]) {
        return false;
    }
    for tamanho in [9usize, 10] {
        let soma: u32 = digitos[..tamanho]
            .iter()
            .zip((2..=tamanho as u32 + 1).rev())
            .map(|(d, p)| d * p)
            .sum();
        let resto = 11 - soma % 11;
        let esperado = if resto >= 10 { 0 } else { resto };
        if esperado != digitos[tamanho] {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod testes {
    use super::*;

    fn b64(texto: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(texto)
    }

    #[test]
    fn query_vazia() {
        assert_eq!(decodificar_query(""), ParametrosPagina::default());
    }

    #[test]
    fn decodifica_e_ignora_desconhecidos() {
        let q = format!(
            "nocache=1&cpf={}&senha={}&fileDownload={}",
            b64(b"12345678909"),
            b64(b"abc"),
            b64(b"http://x/a.pdf")
        );
        let p = decodificar_query(&q);
        assert_eq!(p.cpf, "12345678909");
        assert_eq!(p.senha, b"abc");
        assert_eq!(p.file_download, "http://x/a.pdf");
    }

    #[test]
    fn padding_ausente_e_percent_encoded() {
        let sem_padding = b64(b"abcd1").trim_end_matches('=').to_string();
        assert_eq!(
            decodificar_query(&format!("senha={sem_padding}")).senha,
            b"abcd1"
        );
        let codificado = b64(b"abcd1").replace('=', "%3D");
        assert_eq!(
            decodificar_query(&format!("senha={codificado}")).senha,
            b"abcd1"
        );
    }

    #[test]
    fn mais_do_alfabeto_base64_permanece() {
        let valor = b64(b"\xfb\xef\xbe");
        assert!(valor.contains('+'));
        assert_eq!(
            decodificar_query(&format!("senha={valor}")).senha,
            b"\xfb\xef\xbe"
        );
    }

    #[test]
    fn senha_nao_sofre_url_decode_mas_arquivo_sim() {
        let p = decodificar_query(&format!(
            "senha={}&fileDownload={}",
            b64(b"a+b%20c"),
            b64(b"http://x/a+b%20c.pdf")
        ));
        assert_eq!(p.senha, b"a+b%20c");
        assert_eq!(p.file_download, "http://x/a b c.pdf");
    }

    #[test]
    fn cpf() {
        assert!(cpf_valido("12345678909"));
        assert!(cpf_valido("52998224725"));
        assert!(!cpf_valido("12345678900"));
        assert!(!cpf_valido("11111111111"));
        assert!(!cpf_valido("123.456.789-09"));
        assert!(!cpf_valido(""));
    }

    #[test]
    fn regex_base64() {
        assert!(parece_base64("QUJD\r\nREVG=="));
        assert!(!parece_base64("file:///etc/hostname"));
        assert!(!parece_base64("http://x"));
    }
}
