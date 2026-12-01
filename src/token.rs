//! Acesso ao token por PKCS#11. Só o processo filho (worker) deve usar este módulo.

use std::path::Path;

use cryptoki::context::{CInitializeArgs, CInitializeFlags, Pkcs11};
use cryptoki::error::{Error, RvError};
use cryptoki::mechanism::Mechanism;
use cryptoki::object::{Attribute, AttributeType, CertificateType, ObjectClass, ObjectHandle};
use cryptoki::session::{Session, UserType};
use cryptoki::slot::Slot;
use cryptoki::types::AuthPin;
use rsa::{BoxedUint, Pkcs1v15Sign, PublicKey};
use sha2::{Digest, Sha256};

use crate::certificado::{Certificado, sem_zeros_a_esquerda};
use crate::erros::{
    ERRO_DRIVER, ErroAssinatura, FALHA_LISTAR, SENHA_BLOQUEADA, SENHA_INCORRETA,
    TOKEN_NAO_ENCONTRADO,
};

/// Prefixo DER do DigestInfo de SHA-256 (RFC 8017, nota 1 da seção 9.2).
pub const DIGEST_INFO_SHA256: &[u8] = &[
    0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05,
    0x00, 0x04, 0x20,
];

pub fn traduzir(erro: &Error, padrao: &str) -> ErroAssinatura {
    let mensagem = match erro {
        Error::Pkcs11(RvError::PinIncorrect | RvError::PinLenRange | RvError::PinInvalid, _) => {
            SENHA_INCORRETA
        }
        Error::Pkcs11(RvError::PinLocked, _) => SENHA_BLOQUEADA,
        Error::Pkcs11(
            RvError::TokenNotPresent | RvError::DeviceRemoved | RvError::DeviceError,
            _,
        ) => TOKEN_NAO_ENCONTRADO,
        _ => padrao,
    };
    ErroAssinatura::new(mensagem)
}

fn driver(erro: Error) -> ErroAssinatura {
    traduzir(&erro, ERRO_DRIVER)
}

/// Uma sessão com o token, do `C_Initialize` ao `C_Finalize`, que acontece no `drop`.
pub struct Token {
    contexto: Option<Pkcs11>,
    sessao: Option<Session>,
    slot: Option<Slot>,
    logado: bool,
}

impl Token {
    pub fn abrir(biblioteca: &str) -> Result<Self, ErroAssinatura> {
        if !Path::new(biblioteca).exists() {
            return Err(ErroAssinatura::new(TOKEN_NAO_ENCONTRADO));
        }
        let contexto = Pkcs11::new(biblioteca).map_err(driver)?;
        if let Err(erro) =
            contexto.initialize(CInitializeArgs::new(CInitializeFlags::OS_LOCKING_OK))
        {
            return Err(driver(erro));
        }
        // A partir daqui, o `drop` do token chama C_Finalize se algo falhar.
        let mut token = Token {
            contexto: Some(contexto),
            sessao: None,
            slot: None,
            logado: false,
        };
        let contexto = token.contexto.as_ref().expect("acabou de ser criado");
        let slots = contexto.get_slots_with_token().map_err(driver)?;
        let Some(slot) = slots.first().copied() else {
            return Err(ErroAssinatura::new(TOKEN_NAO_ENCONTRADO));
        };
        token.slot = Some(slot);
        token.sessao = Some(contexto.open_ro_session(slot).map_err(driver)?);
        Ok(token)
    }

    fn sessao(&self) -> &Session {
        self.sessao.as_ref().expect("sessão aberta em `abrir`")
    }

    pub fn listar_certificados(&self) -> Result<Vec<Certificado>, ErroAssinatura> {
        let falha = |e: Error| traduzir(&e, FALHA_LISTAR);
        let objetos = self
            .sessao()
            .find_objects(&[
                Attribute::Class(ObjectClass::CERTIFICATE),
                Attribute::CertificateType(CertificateType::X_509),
            ])
            .map_err(falha)?;
        let mut certificados = Vec::new();
        for objeto in objetos {
            let atributos = self
                .sessao()
                .get_attributes(objeto, &[AttributeType::Value, AttributeType::Id])
                .map_err(falha)?;
            let mut valor = Vec::new();
            let mut id = Vec::new();
            for atributo in atributos {
                match atributo {
                    Attribute::Value(v) => valor = v,
                    Attribute::Id(v) => id = v,
                    _ => {}
                }
            }
            if let Some(certificado) = Certificado::analisar(&valor, &id) {
                certificados.push(certificado);
            }
        }
        Ok(certificados)
    }

    /// Indica a senha que com certeza falharia, para não gastar uma tentativa.
    pub fn senha_impossivel(&self, senha: &[u8]) -> bool {
        if senha.is_empty() || std::str::from_utf8(senha).is_err() {
            return true;
        }
        let contexto = self.contexto.as_ref().expect("contexto aberto em `abrir`");
        let Some(Ok(info)) = self.slot.map(|slot| contexto.get_token_info(slot)) else {
            return false;
        };
        let (minimo, maximo) = (info.min_pin_length(), info.max_pin_length());
        0 < minimo && minimo <= maximo && !(minimo..=maximo).contains(&senha.len())
    }

    /// Envia a senha uma única vez. Quem chama não deve repetir em caso de falha.
    pub fn login(&mut self, senha: &str) -> Result<(), ErroAssinatura> {
        assert!(!self.logado, "login repetido");
        let pin = AuthPin::from(senha.to_string());
        self.sessao()
            .login(UserType::User, Some(&pin))
            .map_err(driver)?;
        self.logado = true;
        Ok(())
    }

    /// Chave privada do certificado: pelo CKA_ID e, se não houver, pelo módulo RSA.
    pub fn localizar_chave(
        &self,
        certificado: &Certificado,
    ) -> Result<Option<ObjectHandle>, ErroAssinatura> {
        let Some(modulo) = certificado.modulo.as_deref() else {
            return Ok(None);
        };
        let por_id = self
            .sessao()
            .find_objects(&[
                Attribute::Class(ObjectClass::PRIVATE_KEY),
                Attribute::Id(certificado.id.clone()),
            ])
            .map_err(driver)?;
        for chave in por_id {
            if self.modulo_confere(chave, modulo, false) {
                return Ok(Some(chave));
            }
        }
        let todas = self
            .sessao()
            .find_objects(&[Attribute::Class(ObjectClass::PRIVATE_KEY)])
            .map_err(driver)?;
        Ok(todas
            .into_iter()
            .find(|chave| self.modulo_confere(*chave, modulo, true)))
    }

    fn modulo_confere(&self, chave: ObjectHandle, modulo: &[u8], exigir_leitura: bool) -> bool {
        let valor = self
            .sessao()
            .get_attributes(chave, &[AttributeType::Modulus])
            .ok()
            .and_then(|atributos| {
                atributos.into_iter().find_map(|a| match a {
                    Attribute::Modulus(m) if !m.is_empty() => Some(m),
                    _ => None,
                })
            });
        match valor {
            Some(valor) => sem_zeros_a_esquerda(&valor) == modulo,
            None => !exigir_leitura,
        }
    }

    /// RSA PKCS#1 v1.5 com SHA-256, conferida com a chave pública antes de ser usada.
    pub fn assinar(
        &self,
        chave: ObjectHandle,
        certificado: &Certificado,
        dados: &[u8],
    ) -> Result<Vec<u8>, ErroAssinatura> {
        let assinatura = match self.sessao().sign(&Mechanism::Sha256RsaPkcs, chave, dados) {
            Err(Error::Pkcs11(RvError::MechanismInvalid, _)) => {
                let entrada = [DIGEST_INFO_SHA256, &Sha256::digest(dados)].concat();
                self.sessao()
                    .sign(&Mechanism::RsaPkcs, chave, &entrada)
                    .map_err(driver)?
            }
            outro => outro.map_err(driver)?,
        };
        if !verificar(certificado, dados, &assinatura) {
            return Err(ErroAssinatura::new(ERRO_DRIVER));
        }
        Ok(assinatura)
    }
}

/// Confere uma assinatura RSA PKCS#1 v1.5 com SHA-256 usando a chave pública do certificado.
pub fn verificar(certificado: &Certificado, dados: &[u8], assinatura: &[u8]) -> bool {
    let Some(modulo) = certificado.modulo.as_deref() else {
        return false;
    };
    let Ok(publica) = PublicKey::new_with_size_limits(
        BoxedUint::from_be_slice_vartime(modulo),
        BoxedUint::from_be_slice_vartime(&certificado.expoente),
        1024..=16384,
    ) else {
        return false;
    };
    let esperado = [DIGEST_INFO_SHA256, &Sha256::digest(dados)].concat();
    publica
        .verify(Pkcs1v15Sign::new_unprefixed(), &esperado, assinatura)
        .is_ok()
}

impl Drop for Token {
    /// C_Logout, C_CloseSession e C_Finalize, mesmo depois de um erro.
    fn drop(&mut self) {
        if let Some(sessao) = self.sessao.take() {
            if self.logado {
                self.logado = false;
                let _ = sessao.logout();
            }
            let _ = sessao.close();
        }
        if let Some(contexto) = self.contexto.take() {
            let _ = contexto.finalize();
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use cryptoki::context::Function;

    #[test]
    fn traducao_dos_codigos() {
        let casos = [
            (RvError::PinIncorrect, SENHA_INCORRETA),
            (RvError::PinLenRange, SENHA_INCORRETA),
            (RvError::PinInvalid, SENHA_INCORRETA),
            (RvError::PinLocked, SENHA_BLOQUEADA),
            (RvError::TokenNotPresent, TOKEN_NAO_ENCONTRADO),
            (RvError::DeviceRemoved, TOKEN_NAO_ENCONTRADO),
            (RvError::DeviceError, TOKEN_NAO_ENCONTRADO),
            (RvError::GeneralError, ERRO_DRIVER),
        ];
        for (codigo, mensagem) in casos {
            let erro = Error::Pkcs11(codigo, Function::Login);
            assert_eq!(traduzir(&erro, ERRO_DRIVER).mensagem(), mensagem);
        }
    }

    #[test]
    fn biblioteca_ausente() {
        let erro = Token::abrir("/caminho/inexistente.so").err().unwrap();
        assert_eq!(erro.mensagem(), TOKEN_NAO_ENCONTRADO);
    }

    #[test]
    fn verificacao() {
        use rsa::pkcs8::DecodePrivateKey;
        let folha = Certificado::analisar(include_bytes!("../tests/dados/folha.der"), b"").unwrap();
        let chave =
            rsa::PrivateKey::from_pkcs8_der(include_bytes!("../tests/dados/folha.pk8")).unwrap();
        let entrada = [DIGEST_INFO_SHA256, &Sha256::digest(b"dados")].concat();
        let assinatura = chave
            .sign(Pkcs1v15Sign::new_unprefixed(), &entrada)
            .unwrap();
        assert!(verificar(&folha, b"dados", &assinatura));
        assert!(!verificar(&folha, b"outros", &assinatura));
    }
}
