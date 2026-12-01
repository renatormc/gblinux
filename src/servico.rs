//! Fila de assinaturas e controle do processo filho.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use crate::config::Config;
use crate::erros::{self, ErroAssinatura};
use crate::registro;
use crate::worker;

/// PIDs de processos do token ainda vivos, inclusive de uma execução anterior do programa.
pub fn workers_vivos_em(raiz: &Path) -> Vec<u32> {
    let Ok(entradas) = std::fs::read_dir(raiz) else {
        return Vec::new();
    };
    let mut pids = Vec::new();
    for entrada in entradas.flatten() {
        let Ok(pid) = entrada.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let Ok(linha) = std::fs::read(entrada.path().join("cmdline")) else {
            continue;
        };
        if linha.split(|b| *b == 0).nth(1) == Some(worker::ARGUMENTO.as_bytes()) {
            pids.push(pid);
        }
    }
    pids.sort();
    pids
}

pub fn workers_vivos() -> Vec<u32> {
    workers_vivos_em(Path::new("/proc"))
}

/// O tempo limite acabou enquanto o usuário não respondia.
#[derive(Debug)]
pub struct Esgotado;

/// Diálogos com o usuário.
pub trait Perguntas: Send + Sync {
    fn escolher_certificado(
        &self,
        opcoes: &[String],
        tempo: Duration,
    ) -> Result<Option<String>, Esgotado>;
    fn pedir_senha(
        &self,
        titular: &str,
        origem: &str,
        quantidade: usize,
        tempo: Duration,
    ) -> Result<Option<String>, Esgotado>;
    fn cancelar_perguntas(&self);
}

type Procurar = Arc<dyn Fn() -> Vec<u32> + Send + Sync>;

/// Como abrir o processo filho; os testes trocam por programas que simulam o driver.
#[derive(Clone)]
pub struct Opcoes {
    pub programa: Vec<OsString>,
    pub procurar_workers: Procurar,
}

impl Default for Opcoes {
    fn default() -> Self {
        Self {
            // Funciona mesmo se o executável for substituído por uma atualização.
            programa: vec!["/proc/self/exe".into(), worker::ARGUMENTO.into()],
            procurar_workers: Arc::new(workers_vivos),
        }
    }
}

struct Pedido {
    cpf: String,
    senha: Vec<u8>,
    documentos: Vec<Vec<u8>>,
    origem: String,
    prazo: Instant,
}

struct Tarefa {
    pedido: Pedido,
    resposta: mpsc::Sender<Result<Vec<Vec<u8>>, ErroAssinatura>>,
}

enum FalhaConversa {
    TempoEsgotado,
    Erro(ErroAssinatura),
}

struct Interno {
    config: Config,
    opcoes: Opcoes,
    perguntas: Arc<dyn Perguntas>,
    ao_mudar_ocupado: Box<dyn Fn(bool) + Send + Sync>,
    pendentes: Mutex<usize>,
    filho: Mutex<Option<Child>>,
    encerrando: AtomicBool,
}

/// Atende um pedido de cada vez, na ordem de chegada, cada um em um processo filho.
pub struct ServicoAssinatura {
    interno: Arc<Interno>,
    fila: Mutex<Option<mpsc::Sender<Tarefa>>>,
}

impl ServicoAssinatura {
    pub fn new(
        config: Config,
        perguntas: Arc<dyn Perguntas>,
        ao_mudar_ocupado: Box<dyn Fn(bool) + Send + Sync>,
    ) -> Self {
        Self::com_opcoes(config, perguntas, ao_mudar_ocupado, Opcoes::default())
    }

    pub fn com_opcoes(
        config: Config,
        perguntas: Arc<dyn Perguntas>,
        ao_mudar_ocupado: Box<dyn Fn(bool) + Send + Sync>,
        opcoes: Opcoes,
    ) -> Self {
        let interno = Arc::new(Interno {
            config,
            opcoes,
            perguntas,
            ao_mudar_ocupado,
            pendentes: Mutex::new(0),
            filho: Mutex::new(None),
            encerrando: AtomicBool::new(false),
        });
        let (envio, recebimento) = mpsc::channel::<Tarefa>();
        let fila = interno.clone();
        // A thread dura o programa todo: os filhos dela morrem com ela (PR_SET_PDEATHSIG).
        std::thread::Builder::new()
            .name("assinatura".into())
            .spawn(move || {
                for tarefa in recebimento {
                    let resultado = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        fila.executar(&tarefa.pedido)
                    }))
                    .unwrap_or_else(|_| Err(ErroAssinatura::new(erros::ERRO_DRIVER)));
                    let _ = tarefa.resposta.send(resultado);
                }
            })
            .expect("thread da fila");
        Self {
            interno,
            fila: Mutex::new(Some(envio)),
        }
    }

    pub fn ocupado(&self) -> bool {
        *self.interno.pendentes.lock().unwrap() > 0
    }

    /// Bloqueia até o fim do pedido.
    pub fn assinar(
        &self,
        cpf: &str,
        senha: &[u8],
        documentos: Vec<Vec<u8>>,
        origem: &str,
    ) -> Result<Vec<Vec<u8>>, ErroAssinatura> {
        let pedido = Pedido {
            cpf: cpf.into(),
            senha: senha.to_vec(),
            documentos,
            origem: origem.into(),
            prazo: Instant::now() + self.interno.config.tempo_limite,
        };
        self.interno.alterar_pendentes(true);
        let (resposta, recebimento) = mpsc::channel();
        let enviado = self
            .fila
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|fila| fila.send(Tarefa { pedido, resposta }).is_ok());
        let resultado = if enviado {
            recebimento
                .recv()
                .unwrap_or_else(|_| Err(ErroAssinatura::new(erros::CANCELADO)))
        } else {
            Err(ErroAssinatura::new(erros::CANCELADO))
        };
        self.interno.alterar_pendentes(false);
        resultado
    }

    /// Cancela o que está na fila e termina o filho, dando tempo ao driver.
    pub fn encerrar(&self) {
        self.interno.encerrando.store(true, Ordering::SeqCst);
        self.interno.perguntas.cancelar_perguntas();
        self.fila.lock().unwrap().take();
        self.interno.terminar();
    }

    /// PID do filho atual, se ainda houver um.
    pub fn pid_filho(&self) -> Option<u32> {
        let mut filho = self.interno.filho.lock().unwrap();
        let filho = filho.as_mut()?;
        matches!(filho.try_wait(), Ok(None)).then(|| filho.id())
    }
}

impl Interno {
    fn alterar_pendentes(&self, entrou: bool) {
        let (antes, depois) = {
            let mut pendentes = self.pendentes.lock().unwrap();
            let antes = *pendentes > 0;
            if entrou {
                *pendentes += 1;
            } else {
                *pendentes -= 1;
            }
            (antes, *pendentes > 0)
        };
        if antes != depois {
            (self.ao_mudar_ocupado)(depois);
        }
    }

    fn filho_vivo(&self) -> bool {
        let mut filho = self.filho.lock().unwrap();
        filho
            .as_mut()
            .is_some_and(|f| matches!(f.try_wait(), Ok(None)))
    }

    /// Espera o filho terminar; devolve `false` se o tempo acabar antes.
    fn esperar(&self, tempo: Duration) -> bool {
        let limite = Instant::now() + tempo;
        loop {
            if !self.filho_vivo() {
                return true;
            }
            if Instant::now() >= limite {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// SIGTERM, nunca SIGKILL: matar o processo à força pode travar o token.
    fn terminar(&self) -> bool {
        {
            let mut filho = self.filho.lock().unwrap();
            let Some(f) = filho.as_mut() else {
                return true;
            };
            if matches!(f.try_wait(), Ok(None)) {
                // SAFETY: o PID é de um filho ainda não recolhido, então não foi reutilizado.
                unsafe {
                    libc::kill(f.id() as libc::pid_t, libc::SIGTERM);
                }
            }
        }
        if self.esperar(self.config.tempo_encerrar) {
            return true;
        }
        registro::aviso("servico", "Processo do token não terminou após SIGTERM");
        false
    }

    fn executar(&self, pedido: &Pedido) -> Result<Vec<Vec<u8>>, ErroAssinatura> {
        let sem_resposta = || ErroAssinatura::new(erros::SEM_RESPOSTA);
        if self.encerrando.load(Ordering::SeqCst) {
            return Err(ErroAssinatura::new(erros::CANCELADO));
        }
        // Um filho anterior preso no driver ainda segura o token; abrir outro só pioraria.
        if self.filho_vivo() {
            let restante = pedido.prazo.saturating_duration_since(Instant::now());
            if !self.esperar(restante.min(self.config.tempo_encerrar)) {
                return Err(sem_resposta());
            }
        }
        if Instant::now() >= pedido.prazo {
            return Err(sem_resposta());
        }
        self.exigir_token_livre(pedido)?;

        let mut comando = Command::new(&self.opcoes.programa[0]);
        comando
            .args(&self.opcoes.programa[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        // SAFETY: prctl é seguro entre fork e exec; o filho recebe SIGTERM se esta thread morrer.
        unsafe {
            comando.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
        let mut filho = comando.spawn().map_err(|e| {
            registro::erro(
                "servico",
                &format!("Falha ao abrir o processo do token: {e}"),
            );
            ErroAssinatura::new(erros::ERRO_DRIVER)
        })?;
        let entrada = filho.stdin.take().expect("stdin em pipe");
        let saida = filho.stdout.take().expect("stdout em pipe");
        *self.filho.lock().unwrap() = Some(filho);

        match self.conversar(entrada, saida, pedido) {
            Ok(resultado) => {
                // Espera o filho fazer logout e C_Finalize antes de liberar a fila.
                let restante = pedido.prazo.saturating_duration_since(Instant::now());
                if !self.esperar(restante.max(self.config.tempo_encerrar)) {
                    self.terminar();
                }
                Ok(resultado)
            }
            Err(FalhaConversa::TempoEsgotado) => {
                self.perguntas.cancelar_perguntas();
                self.terminar();
                Err(sem_resposta())
            }
            Err(FalhaConversa::Erro(erro)) => {
                self.terminar();
                Err(erro)
            }
        }
    }

    /// Recusa logo o pedido se um processo antigo seguir preso no driver.
    ///
    /// A fila atende um pedido por vez, então qualquer processo vivo aqui é de uma execução
    /// anterior. Um novo ficaria parado no semáforo do driver até o tempo limite. O processo
    /// antigo recebe alguns segundos, pois pode estar apenas terminando de encerrar a sessão.
    fn exigir_token_livre(&self, pedido: &Pedido) -> Result<(), ErroAssinatura> {
        let limite = (Instant::now() + self.config.tempo_encerrar).min(pedido.prazo);
        loop {
            if (self.opcoes.procurar_workers)().is_empty() {
                return Ok(());
            }
            if Instant::now() >= limite {
                registro::aviso("servico", "Processo antigo do token ainda preso");
                return Err(ErroAssinatura::new(erros::SEM_RESPOSTA));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn conversar(
        &self,
        entrada: ChildStdin,
        saida: std::process::ChildStdout,
        pedido: &Pedido,
    ) -> Result<Vec<Vec<u8>>, FalhaConversa> {
        let (envio, mensagens) = mpsc::channel::<Option<Value>>();
        std::thread::spawn(move || {
            for linha in BufReader::new(saida).lines() {
                let Ok(linha) = linha else { break };
                let Ok(valor) = serde_json::from_str(&linha) else {
                    break;
                };
                if envio.send(Some(valor)).is_err() {
                    return;
                }
            }
            let _ = envio.send(None);
        });
        let inicial = json!({
            "cpf": pedido.cpf,
            "biblioteca": self.config.biblioteca_pkcs11,
            "documentos": pedido.documentos.iter().map(|d| STANDARD.encode(d)).collect::<Vec<_>>(),
        });
        // Em outra thread: um filho travado não pode segurar esta com o pipe cheio.
        let (devolver, entrada_devolvida) = mpsc::channel::<ChildStdin>();
        std::thread::spawn(move || {
            let mut entrada = entrada;
            enviar(&mut entrada, &inicial);
            let _ = devolver.send(entrada);
        });
        let mut entrada: Option<ChildStdin> = None;
        let restante = || {
            let valor = pedido.prazo.saturating_duration_since(Instant::now());
            if valor.is_zero() {
                Err(FalhaConversa::TempoEsgotado)
            } else {
                Ok(valor)
            }
        };
        let responder =
            |mensagem: Value, entrada: &mut Option<ChildStdin>| -> Result<(), FalhaConversa> {
                if entrada.is_none() {
                    *entrada = entrada_devolvida.recv_timeout(restante()?).ok();
                }
                if let Some(entrada) = entrada.as_mut() {
                    enviar(entrada, &mensagem);
                }
                Ok(())
            };

        loop {
            let mensagem = match mensagens.recv_timeout(restante()?) {
                Ok(mensagem) => mensagem,
                Err(RecvTimeoutError::Timeout) => return Err(FalhaConversa::TempoEsgotado),
                Err(RecvTimeoutError::Disconnected) => None,
            };
            let Some(mensagem) = mensagem else {
                if self.encerrando.load(Ordering::SeqCst) {
                    return Err(FalhaConversa::Erro(ErroAssinatura::new(erros::CANCELADO)));
                }
                self.esperar(Duration::from_secs(1));
                registro::aviso("servico", "Processo do token terminou sem resposta");
                return Err(FalhaConversa::Erro(ErroAssinatura::new(erros::ERRO_DRIVER)));
            };
            match mensagem["tipo"].as_str() {
                Some("resultado") => {
                    let documentos = mensagem["documentos"]
                        .as_array()
                        .map(|itens| {
                            itens
                                .iter()
                                .map(|d| {
                                    STANDARD
                                        .decode(d.as_str().unwrap_or_default())
                                        .unwrap_or_default()
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    return Ok(documentos);
                }
                Some("erro") => {
                    let texto = mensagem["mensagem"].as_str().unwrap_or(erros::ERRO_DRIVER);
                    return Err(FalhaConversa::Erro(ErroAssinatura::new(texto)));
                }
                Some("escolher") => {
                    let opcoes: Vec<String> = mensagem["opcoes"]
                        .as_array()
                        .map(|o| {
                            o.iter()
                                .filter_map(|v| v.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default();
                    let escolha = self
                        .perguntas
                        .escolher_certificado(&opcoes, restante()?)
                        .map_err(|_| FalhaConversa::TempoEsgotado)?;
                    responder(json!({"escolha": escolha}), &mut entrada)?;
                }
                Some("senha") => {
                    let senha = if pedido.senha.is_empty() {
                        let titular = mensagem["titular"].as_str().unwrap_or_default();
                        self.perguntas
                            .pedir_senha(
                                titular,
                                &pedido.origem,
                                pedido.documentos.len(),
                                restante()?,
                            )
                            .map_err(|_| FalhaConversa::TempoEsgotado)?
                            .map(String::into_bytes)
                            .unwrap_or_default()
                    } else {
                        pedido.senha.clone()
                    };
                    let valor = (!senha.is_empty()).then(|| STANDARD.encode(&senha));
                    responder(json!({"senha": valor}), &mut entrada)?;
                }
                _ => {}
            }
        }
    }
}

fn enviar(entrada: &mut ChildStdin, mensagem: &Value) {
    let mut linha = serde_json::to_vec(mensagem).expect("JSON serializável");
    linha.push(b'\n');
    // Se o filho já terminou, o leitor percebe e trata.
    let _ = entrada.write_all(&linha).and_then(|_| entrada.flush());
}
