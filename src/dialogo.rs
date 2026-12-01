//! Diálogos de certificado e senha, cada um em um processo próprio.
//!
//! Um processo novo abre sempre uma janela nova e à frente, mesmo com a janela principal
//! minimizada. O pai escreve a pergunta em stdin e lê `{"valor": ...}` em stdout; cancelar a
//! pergunta é terminar o processo, que não toca no token.

use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;
use serde::{Deserialize, Serialize};

use crate::servico::{Esgotado, Perguntas};

/// Argumento que faz o executável mostrar um diálogo.
pub const ARGUMENTO: &str = "__gblinux_dialogo";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "tipo", rename_all = "lowercase")]
pub enum Pergunta {
    Certificado {
        opcoes: Vec<String>,
    },
    Senha {
        titular: String,
        origem: String,
        quantidade: usize,
    },
}

#[derive(Debug, Serialize, Deserialize)]
struct Resposta {
    valor: Option<String>,
}

// ---------------------------------------------------------------- lado do pai

/// Abre cada pergunta em um processo do próprio executável.
pub struct PerguntasProcesso {
    programa: Vec<std::ffi::OsString>,
    aberto: Mutex<Option<Arc<Mutex<Child>>>>,
}

impl Default for PerguntasProcesso {
    fn default() -> Self {
        Self {
            programa: vec!["/proc/self/exe".into(), ARGUMENTO.into()],
            aberto: Mutex::new(None),
        }
    }
}

impl PerguntasProcesso {
    pub fn com_programa(programa: Vec<std::ffi::OsString>) -> Self {
        Self {
            programa,
            aberto: Mutex::new(None),
        }
    }

    fn perguntar(&self, pergunta: &Pergunta, tempo: Duration) -> Result<Option<String>, Esgotado> {
        let mut comando = Command::new(&self.programa[0]);
        comando
            .args(&self.programa[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        // SAFETY: prctl é seguro entre fork e exec.
        unsafe {
            comando.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
        let Ok(mut filho) = comando.spawn() else {
            crate::registro::erro("interface", "Não foi possível abrir o diálogo");
            return Ok(None);
        };
        let mut entrada = filho.stdin.take().expect("stdin em pipe");
        let mut saida = filho.stdout.take().expect("stdout em pipe");
        let filho = Arc::new(Mutex::new(filho));
        *self.aberto.lock().unwrap() = Some(filho.clone());

        let mut linha = serde_json::to_vec(pergunta).expect("serializável");
        linha.push(b'\n');
        let _ = entrada.write_all(&linha);
        drop(entrada);
        let (envio, recebimento) = mpsc::channel();
        std::thread::spawn(move || {
            let mut texto = String::new();
            let _ = saida.read_to_string(&mut texto);
            let _ = envio.send(texto);
        });
        let resultado = match recebimento.recv_timeout(tempo) {
            Ok(texto) => Ok(serde_json::from_str::<Resposta>(texto.trim())
                .ok()
                .and_then(|r| r.valor)),
            Err(_) => {
                terminar(&filho);
                Err(Esgotado)
            }
        };
        let _ = filho.lock().unwrap().wait();
        self.aberto.lock().unwrap().take();
        resultado
    }
}

fn terminar(filho: &Mutex<Child>) {
    let mut filho = filho.lock().unwrap();
    if matches!(filho.try_wait(), Ok(None)) {
        // SAFETY: filho ainda não recolhido; o PID não foi reutilizado.
        unsafe {
            libc::kill(filho.id() as libc::pid_t, libc::SIGTERM);
        }
    }
}

impl Perguntas for PerguntasProcesso {
    fn escolher_certificado(
        &self,
        opcoes: &[String],
        tempo: Duration,
    ) -> Result<Option<String>, Esgotado> {
        self.perguntar(
            &Pergunta::Certificado {
                opcoes: opcoes.to_vec(),
            },
            tempo,
        )
    }

    fn pedir_senha(
        &self,
        titular: &str,
        origem: &str,
        quantidade: usize,
        tempo: Duration,
    ) -> Result<Option<String>, Esgotado> {
        let pergunta = Pergunta::Senha {
            titular: titular.into(),
            origem: origem.into(),
            quantidade,
        };
        self.perguntar(&pergunta, tempo)
    }

    fn cancelar_perguntas(&self) {
        if let Some(filho) = self.aberto.lock().unwrap().as_ref() {
            terminar(filho);
        }
    }
}

// ---------------------------------------------------------------- lado do diálogo

pub fn texto_aviso_senha(titular: &str, origem: &str, quantidade: usize) -> String {
    let documentos = if quantidade == 1 {
        "1 documento".to_string()
    } else {
        format!("{quantidade} documentos")
    };
    let pedinte = if origem.is_empty() {
        "Uma página".to_string()
    } else {
        format!("A página {origem}")
    };
    format!("{pedinte} pediu a assinatura de {documentos} com o certificado {titular}.")
}

struct Dialogo {
    pergunta: Pergunta,
    selecionado: usize,
    senha: String,
    valor: Arc<Mutex<Option<String>>>,
    primeiro_quadro: bool,
}

impl Dialogo {
    fn concluir(&mut self, ui: &egui::Ui, valor: Option<String>) {
        *self.valor.lock().unwrap() = valor;
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn certificado(&mut self, ui: &mut egui::Ui, opcoes: &[String]) {
        let mut aceitar = ui.input(|i| i.key_pressed(egui::Key::Enter));
        egui::ScrollArea::vertical()
            .max_height(ui.available_height() - 40.0)
            .show(ui, |ui| {
                for (i, opcao) in opcoes.iter().enumerate() {
                    let resposta = ui.selectable_label(self.selecionado == i, opcao);
                    if resposta.clicked() {
                        self.selecionado = i;
                    }
                    if resposta.double_clicked() {
                        aceitar = true;
                    }
                }
            });
        ui.add_space(6.0);
        if ui.button("Assinar Documento").clicked() {
            aceitar = true;
        }
        if aceitar {
            let valor = opcoes.get(self.selecionado).cloned();
            self.concluir(ui, valor);
        }
    }

    fn senha(&mut self, ui: &mut egui::Ui, aviso: &str) {
        ui.label(aviso);
        ui.add_space(6.0);
        ui.label("Informe a senha do certificado:");
        let campo = ui.add(
            egui::TextEdit::singleline(&mut self.senha)
                .password(true)
                .desired_width(f32::INFINITY),
        );
        if self.primeiro_quadro {
            campo.request_focus();
        }
        let enter = campo.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.add_space(6.0);
        let (mut ok, mut cancelar) = (enter, ui.input(|i| i.key_pressed(egui::Key::Escape)));
        ui.horizontal(|ui| {
            ok |= ui.button("OK").clicked();
            cancelar |= ui.button("Cancelar").clicked();
        });
        if cancelar {
            self.concluir(ui, None);
        } else if ok {
            // Senha vazia mantém a janela aberta.
            if self.senha.is_empty() {
                campo.request_focus();
            } else {
                let senha = std::mem::take(&mut self.senha);
                self.concluir(ui, Some(senha));
            }
        }
    }
}

impl eframe::App for Dialogo {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| match self.pergunta.clone() {
            Pergunta::Certificado { opcoes } => self.certificado(ui, &opcoes),
            Pergunta::Senha {
                titular,
                origem,
                quantidade,
            } => {
                self.senha(ui, &texto_aviso_senha(&titular, &origem, quantidade));
            }
        });
        if self.primeiro_quadro {
            self.primeiro_quadro = false;
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
        }
    }
}

/// Ponto de entrada do processo do diálogo.
pub fn main() -> i32 {
    let mut entrada = String::new();
    let _ = std::io::stdin().read_line(&mut entrada);
    let Ok(pergunta) = serde_json::from_str::<Pergunta>(entrada.trim()) else {
        return 2;
    };
    let (titulo, tamanho) = match &pergunta {
        Pergunta::Certificado { .. } => ("Informe o CPF do token inserido", [460.0, 240.0]),
        Pergunta::Senha { .. } => ("Senha do certificado", [460.0, 170.0]),
    };
    let valor = Arc::new(Mutex::new(None));
    let opcoes = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(titulo)
            .with_app_id("gblinux")
            .with_icon(crate::interface::icone())
            .with_inner_size(tamanho)
            .with_always_on_top(),
        centered: true,
        ..Default::default()
    };
    let dialogo = Dialogo {
        pergunta,
        selecionado: 0,
        senha: String::new(),
        valor: valor.clone(),
        primeiro_quadro: true,
    };
    let resultado = eframe::run_native(titulo, opcoes, Box::new(|_| Ok(Box::new(dialogo))));
    if let Err(erro) = resultado {
        eprintln!("Não foi possível abrir o diálogo: {erro}");
    }
    let resposta = Resposta {
        valor: valor.lock().unwrap().take(),
    };
    let mut saida = std::io::stdout().lock();
    let _ = writeln!(
        saida,
        "{}",
        serde_json::to_string(&resposta).expect("serializável")
    );
    let _ = saida.flush();
    0
}
