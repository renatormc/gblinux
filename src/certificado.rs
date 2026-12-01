//! Campos dos certificados X.509 usados na seleção, na cadeia e no CMS.

use x509_parser::extensions::ParsedExtension;
use x509_parser::prelude::*;
use x509_parser::public_key::PublicKey;

/// Nome distinto normalizado: sem diferença de maiúsculas, espaços repetidos ou tipo de string.
type NomeNormalizado = Vec<Vec<(String, String)>>;

#[derive(Debug, Clone)]
pub struct Certificado {
    pub der: Vec<u8>,
    /// CKA_ID do objeto no token.
    pub id: Vec<u8>,
    pub cn: String,
    pub nao_antes: i64,
    pub nao_depois: i64,
    pub emissor_der: Vec<u8>,
    pub sujeito_der: Vec<u8>,
    emissor_normalizado: NomeNormalizado,
    sujeito_normalizado: NomeNormalizado,
    /// Conteúdo do INTEGER do número de série, como está no certificado.
    pub serial: Vec<u8>,
    /// Módulo RSA sem zeros à esquerda; `None` para chaves que não são RSA.
    pub modulo: Option<Vec<u8>>,
    pub expoente: Vec<u8>,
    pub identificador_emissor: Option<Vec<u8>>,
    pub identificador_chave: Option<Vec<u8>>,
}

pub fn sem_zeros_a_esquerda(bytes: &[u8]) -> &[u8] {
    let inicio = bytes.iter().position(|b| *b != 0).unwrap_or(bytes.len());
    &bytes[inicio..]
}

fn normalizar(nome: &X509Name<'_>) -> NomeNormalizado {
    nome.iter()
        .map(|rdn| {
            let mut atributos: Vec<(String, String)> = rdn
                .iter()
                .map(|atributo| {
                    let valor = match atributo.as_str() {
                        Ok(texto) => texto
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" ")
                            .to_lowercase(),
                        Err(_) => format!("{:?}", atributo.attr_value().data),
                    };
                    (atributo.attr_type().to_id_string(), valor)
                })
                .collect();
            atributos.sort();
            atributos
        })
        .collect()
}

impl Certificado {
    /// Lê um certificado DER; devolve `None` se ele não puder ser analisado.
    pub fn analisar(der: &[u8], id: &[u8]) -> Option<Self> {
        let (_, certificado) = X509Certificate::from_der(der).ok()?;
        let cn = certificado
            .subject()
            .iter_common_name()
            .next()
            .and_then(|c| c.as_str().ok())
            .unwrap_or("")
            .to_string();
        let (modulo, expoente) = match certificado.public_key().parsed() {
            Ok(PublicKey::RSA(rsa)) => (
                Some(sem_zeros_a_esquerda(rsa.modulus).to_vec()),
                sem_zeros_a_esquerda(rsa.exponent).to_vec(),
            ),
            _ => (None, Vec::new()),
        };
        let mut identificador_emissor = None;
        let mut identificador_chave = None;
        for extensao in certificado.iter_extensions() {
            match extensao.parsed_extension() {
                ParsedExtension::AuthorityKeyIdentifier(aki) => {
                    identificador_emissor = aki.key_identifier.as_ref().map(|k| k.0.to_vec());
                }
                ParsedExtension::SubjectKeyIdentifier(ski) => {
                    identificador_chave = Some(ski.0.to_vec());
                }
                _ => {}
            }
        }
        Some(Self {
            der: der.to_vec(),
            id: id.to_vec(),
            cn,
            nao_antes: certificado.validity().not_before.timestamp(),
            nao_depois: certificado.validity().not_after.timestamp(),
            emissor_der: certificado.issuer().as_raw().to_vec(),
            sujeito_der: certificado.subject().as_raw().to_vec(),
            emissor_normalizado: normalizar(certificado.issuer()),
            sujeito_normalizado: normalizar(certificado.subject()),
            serial: certificado.tbs_certificate.raw_serial().to_vec(),
            modulo,
            expoente,
            identificador_emissor,
            identificador_chave,
        })
    }

    /// CPF do CN no padrão ICP-Brasil `NOME:12345678901`.
    pub fn cpf(&self) -> Option<&str> {
        let (nome, cpf) = self.cn.rsplit_once(':')?;
        (!nome.is_empty() && cpf.len() == 11 && cpf.bytes().all(|c| c.is_ascii_digit()))
            .then_some(cpf)
    }

    pub fn valido_em(&self, momento: i64) -> bool {
        self.nao_antes <= momento && momento <= self.nao_depois
    }

    pub fn autoassinado(&self) -> bool {
        self.mesmo_nome(&self.emissor_der, &self.emissor_normalizado, self)
    }

    /// Indica se `outro` é o emissor deste certificado pelo DN.
    pub fn emitido_por(&self, outro: &Certificado) -> bool {
        self.mesmo_nome(&self.emissor_der, &self.emissor_normalizado, outro)
    }

    fn mesmo_nome(&self, der: &[u8], normalizado: &NomeNormalizado, outro: &Certificado) -> bool {
        der == outro.sujeito_der.as_slice() || *normalizado == outro.sujeito_normalizado
    }

    /// Tamanho da assinatura RSA, arredondado para cima: um módulo pode não ter múltiplo de 8 bits.
    pub fn tamanho_chave_bytes(&self) -> usize {
        self.modulo.as_ref().map_or(0, |m| m.len())
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    const FOLHA: &[u8] = include_bytes!("../tests/dados/folha.der");
    const CA: &[u8] = include_bytes!("../tests/dados/ca.der");

    #[test]
    fn campos() {
        let folha = Certificado::analisar(FOLHA, b"\x01").unwrap();
        let ca = Certificado::analisar(CA, b"").unwrap();
        assert_eq!(folha.cn, "FULANO SILVA:12345678909");
        assert_eq!(folha.cpf(), Some("12345678909"));
        assert_eq!(ca.cpf(), None);
        assert_eq!(folha.serial, vec![0x12, 0x34]);
        assert_eq!(folha.tamanho_chave_bytes(), 256);
        assert!(folha.emitido_por(&ca));
        assert!(!ca.emitido_por(&folha));
        assert!(ca.autoassinado());
        assert!(!folha.autoassinado());
        assert!(folha.identificador_emissor.is_some());
        assert_eq!(folha.identificador_emissor, ca.identificador_chave);
        assert!(folha.valido_em(folha.nao_antes + 1));
        assert!(!folha.valido_em(folha.nao_antes - 1));
    }

    #[test]
    fn invalido() {
        assert!(Certificado::analisar(b"lixo", b"").is_none());
    }
}
