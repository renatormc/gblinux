//! Mensagens de erro de assinatura. A página depende destes textos; não os corrija.

use std::fmt;

pub const CANCELADO: &str = "ASSINATURA DE DOCUMENTO CANCELADO PELO USUÁRIO";
pub const TOKEN_NAO_ENCONTRADO: &str = "Token não encontrado";
pub const SENHA_INCORRETA: &str = "Senha incorreta para o token";
pub const PDF_INVALIDO: &str = "Documento não pode ser aberto e editado. Verifique se o documento esta protegido de edição ou contem senha e se os dados do TOKEN foram informados corretamente!";
pub const NENHUM_CERTIFICADO: &str =
    "Nenhum certificado valido. Procure o gestor da sua instituição!";
pub const FALHA_LISTAR: &str = "Houve um erro ao listar os dados do Token, verifique se o token ta inserido corretamente e o dados informados";
pub const ERRO_DRIVER: &str =
    "Erro desconhecido, Verifique se foi instalado corretamente os drivers do token";
pub const SENHA_BLOQUEADA: &str = "Token bloqueado por excesso de tentativas de senha.";
pub const SEM_RESPOSTA: &str = "Assinador não respondeu. Reinsira o token e tente novamente.";
pub const GOVBR_INDISPONIVEL: &str = "Assinatura via Gov.br não está disponível nesta versão";
pub const SEM_DOCUMENTO: &str = "Nenhum arquivo para fazer a assinatura!";

pub fn chave_nao_encontrada(cpf: &str) -> String {
    format!(
        "Chave privada do token não encontrada para o CPF [{cpf}]. Verifique se o token está \
         inserido, se a chave privada está correta e se o certicado está valido!"
    )
}

/// Erro que vira a resposta JSON `{"status": 400, "message": ...}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErroAssinatura(pub String);

impl ErroAssinatura {
    pub fn new(mensagem: impl Into<String>) -> Self {
        Self(mensagem.into())
    }

    pub fn mensagem(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ErroAssinatura {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ErroAssinatura {}
