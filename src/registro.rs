//! Log em stderr, no formato `data nível origem: mensagem`. Nunca registre CPF, senha ou query.

fn escrever(nivel: &str, origem: &str, mensagem: &str) {
    let agora = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
    eprintln!("{agora} {nivel} assinador.{origem}: {mensagem}");
}

pub fn info(origem: &str, mensagem: &str) {
    escrever("INFO", origem, mensagem);
}

pub fn aviso(origem: &str, mensagem: &str) {
    escrever("WARNING", origem, mensagem);
}

pub fn erro(origem: &str, mensagem: &str) {
    escrever("ERROR", origem, mensagem);
}
