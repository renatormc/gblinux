//! Ponto de entrada do programa com janela e da linha de comando.

use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use clap::{Parser, Subcommand};

use crate::config::{self, PORTA_PAGINA};
use crate::dialogo::{self, PerguntasProcesso};
use crate::driver::{self, SistemaReal};
use crate::interface::{self, Estado};
use crate::servico::{ServicoAssinatura, workers_vivos};
use crate::servidor::{Contexto, PortaOcupada, Servidores};
use crate::{atalho, erros, testar, worker};

#[derive(Parser)]
#[command(name = "gblinux", version, about = "Assinador de PDF com token A3")]
struct Linha {
    /// Cria o atalho no menu de aplicativos e sai
    #[arg(long)]
    instalar_atalho: bool,
    /// Remove o atalho do menu de aplicativos e sai
    #[arg(long)]
    remover_atalho: bool,
    #[command(subcommand)]
    comando: Option<Comando>,
}

#[derive(Subcommand)]
enum Comando {
    /// Instala o driver do token no Ubuntu e derivados (pede a senha do sudo) e sai
    InstallDrive,
    /// Assina um PDF pelo assinador aberto, como se o pedido viesse do navegador
    TestarAssinatura {
        /// Caminho de um PDF local, ou URL http(s) a ser baixada
        pdf: String,
        /// CPF sem pontuação (padrão: escolher no token)
        #[arg(long, default_value = "")]
        cpf: String,
        /// Digita a senha aqui e a envia no pedido (padrão: digitar na janela do assinador)
        #[arg(long)]
        enviar_senha: bool,
        /// Arquivo de saída (padrão: <nome>-assinado.pdf)
        #[arg(long)]
        saida: Option<PathBuf>,
        #[arg(long, default_value_t = PORTA_PAGINA, hide = true)]
        porta: u16,
    },
}

/// Garante uma única instância por usuário; a trava some quando o processo termina.
fn travar_instancia() -> Option<File> {
    // SAFETY: getuid não tem efeitos colaterais.
    let uid = unsafe { libc::getuid() };
    let pasta = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let arquivo = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(pasta.join(format!("gblinux-{uid}.lock")))
        .ok()?;
    // SAFETY: o descritor é válido enquanto `arquivo` existir.
    let travado = unsafe { libc::flock(arquivo.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 };
    travado.then_some(arquivo)
}

fn executar_janela() -> i32 {
    let Some(_trava) = travar_instancia() else {
        interface::avisar("O assinador já está aberto.");
        return 1;
    };
    let config = config::carregar();
    let estado = Arc::new(Estado::default());
    let perguntas = Arc::new(PerguntasProcesso::default());
    let servico = Arc::new(ServicoAssinatura::new(
        config.clone(),
        perguntas,
        Box::new({
            let estado = estado.clone();
            move |ocupado| estado.mudar_ocupado(ocupado)
        }),
    ));
    let contexto = Arc::new(Contexto {
        config,
        servico: servico.clone(),
        ao_resultado: Box::new({
            let estado = estado.clone();
            move |mensagem| estado.novo_resultado(mensagem)
        }),
    });
    let mut servidores = Servidores::new(contexto);
    if let Err(PortaOcupada(porta)) = servidores.iniciar() {
        interface::avisar(&format!(
            "A porta {porta} está ocupada: o assinador já está aberto ou outro programa usa a porta."
        ));
        return 1;
    }
    if !workers_vivos().is_empty() {
        // Sobra de uma execução anterior, preso no driver.
        estado.novo_resultado(erros::SEM_RESPOSTA);
    }
    let servidores = Mutex::new(servidores);
    let encerrar: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        servidores.lock().unwrap().parar();
        servico.encerrar();
    });

    if let Ok(mut sinais) = signal_hook::iterator::Signals::new([libc::SIGTERM, libc::SIGINT]) {
        let estado = estado.clone();
        let encerrar = encerrar.clone();
        std::thread::spawn(move || {
            if sinais.forever().next().is_some() {
                estado.encerrar(encerrar);
            }
        });
    }
    if let Err(erro) = interface::mostrar(estado, encerrar.clone()) {
        eprintln!("Não foi possível abrir a janela: {erro}");
        encerrar();
        return 1;
    }
    encerrar();
    0
}

pub fn main() -> i32 {
    let argumentos: Vec<String> = std::env::args().collect();
    // Processos internos, abertos pelo próprio programa.
    match argumentos.get(1).map(String::as_str) {
        Some(worker::ARGUMENTO) => return worker::main(),
        Some(dialogo::ARGUMENTO) => return dialogo::main(),
        _ => {}
    }
    let linha = Linha::parse();
    match linha.comando {
        Some(Comando::InstallDrive) => {
            return match driver::instalar_driver(&SistemaReal) {
                Ok(()) => {
                    println!("Driver instalado. Retire o token e conecte de novo.");
                    0
                }
                Err(erro) => {
                    eprintln!("{erro}");
                    1
                }
            };
        }
        Some(Comando::TestarAssinatura {
            pdf,
            cpf,
            enviar_senha,
            saida,
            porta,
        }) => {
            return testar::executar(&testar::Argumentos {
                pdf,
                cpf,
                enviar_senha,
                saida,
                porta,
            });
        }
        None => {}
    }
    if linha.instalar_atalho {
        return match atalho::instalar_atalho() {
            Ok(caminho) => {
                println!("Atalho criado em {}", caminho.display());
                0
            }
            Err(erro) => {
                eprintln!("Não foi possível criar o atalho: {erro}");
                1
            }
        };
    }
    if linha.remover_atalho {
        atalho::remover_atalho();
        println!("Atalho removido");
        return 0;
    }
    executar_janela()
}
