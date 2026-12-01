//! Janela principal.

use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use eframe::egui;

const FABRICANTE_TOKEN: &str = "096e";

/// Lê o sysfs, sem tocar no driver: consultas periódicas a ele podem travar.
pub fn token_conectado(raiz: &Path) -> bool {
    let Ok(dispositivos) = std::fs::read_dir(raiz) else {
        return false;
    };
    dispositivos.flatten().any(|d| {
        std::fs::read_to_string(d.path().join("idVendor"))
            .is_ok_and(|v| v.trim() == FABRICANTE_TOKEN)
    })
}

#[derive(Default)]
struct Painel {
    ocupado: bool,
    resultado: Option<String>,
    encerrando: bool,
    confirmar_fechamento: bool,
}

/// Estado compartilhado entre a janela e as threads que atendem os pedidos.
#[derive(Default)]
pub struct Estado {
    painel: Mutex<Painel>,
    contexto: OnceLock<egui::Context>,
}

impl Estado {
    fn redesenhar(&self) {
        if let Some(contexto) = self.contexto.get() {
            contexto.request_repaint();
        }
    }

    pub fn mudar_ocupado(&self, ocupado: bool) {
        self.painel.lock().unwrap().ocupado = ocupado;
        self.redesenhar();
    }

    pub fn novo_resultado(&self, mensagem: &str) {
        let hora = chrono::Local::now().format("%H:%M:%S");
        self.painel.lock().unwrap().resultado = Some(format!("{hora} — {mensagem}"));
        self.redesenhar();
    }

    /// Fecha portas e processos fora da interface e encerra o programa em seguida.
    pub fn encerrar(&self, encerrar: Arc<dyn Fn() + Send + Sync>) {
        {
            let mut painel = self.painel.lock().unwrap();
            if painel.encerrando {
                return;
            }
            painel.encerrando = true;
            painel.confirmar_fechamento = false;
        }
        self.redesenhar();
        std::thread::spawn(move || {
            encerrar();
            std::process::exit(0);
        });
    }
}

struct Janela {
    estado: Arc<Estado>,
    encerrar: Arc<dyn Fn() + Send + Sync>,
    token: bool,
    ultima_consulta: Instant,
}

impl Janela {
    fn pedir_fechamento(&self) {
        let ocupado = {
            let mut painel = self.estado.painel.lock().unwrap();
            if painel.encerrando {
                return;
            }
            if painel.ocupado {
                painel.confirmar_fechamento = true;
            }
            painel.ocupado
        };
        if !ocupado {
            self.estado.encerrar(self.encerrar.clone());
        }
    }
}

impl eframe::App for Janela {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.viewport().close_requested()) {
            // A janela fica aberta até os processos terminarem.
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.pedir_fechamento();
        }
        if self.ultima_consulta.elapsed() >= Duration::from_secs(2) {
            self.token = token_conectado(Path::new("/sys/bus/usb/devices"));
            self.ultima_consulta = Instant::now();
        }
        let (estado, resultado, encerrando, confirmar) = {
            let painel = self.estado.painel.lock().unwrap();
            let estado = if painel.encerrando {
                "Encerrando…"
            } else if painel.ocupado {
                "Assinando…"
            } else {
                "Pronto para assinar"
            };
            (
                estado,
                painel
                    .resultado
                    .clone()
                    .unwrap_or_else(|| "Nenhum pedido atendido".into()),
                painel.encerrando,
                painel.confirmar_fechamento,
            )
        };
        egui::CentralPanel::default().show(ui, |ui| {
            ui.label(egui::RichText::new(estado).strong());
            ui.label(if self.token {
                "Token conectado"
            } else {
                "Token não conectado"
            });
            ui.add(egui::Label::new(resultado).wrap());
            ui.add_space(8.0);
            if confirmar {
                ui.label("Há uma assinatura em andamento. Deseja cancelar e fechar o assinador?");
                ui.horizontal(|ui| {
                    if ui.button("Sim").clicked() {
                        self.estado.encerrar(self.encerrar.clone());
                    }
                    if ui.button("Não").clicked() {
                        self.estado.painel.lock().unwrap().confirmar_fechamento = false;
                    }
                });
            } else if ui
                .add_enabled(!encerrando, egui::Button::new("Fechar"))
                .clicked()
            {
                self.pedir_fechamento();
            }
        });
        ctx.request_repaint_after(Duration::from_secs(1));
    }
}

/// Ícone das janelas: o mesmo do atalho, já rasterizado em 64×64 RGBA.
pub fn icone() -> egui::IconData {
    egui::IconData {
        rgba: include_bytes!("../assets/icone-64.rgba").to_vec(),
        width: 64,
        height: 64,
    }
}

fn opcoes(titulo: &str, tamanho: [f32; 2]) -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(titulo)
            .with_app_id("gblinux")
            .with_icon(icone())
            .with_inner_size(tamanho),
        ..Default::default()
    }
}

/// Mostra a janela principal até o programa ser encerrado.
pub fn mostrar(estado: Arc<Estado>, encerrar: Arc<dyn Fn() + Send + Sync>) -> Result<(), String> {
    let janela = Janela {
        estado: estado.clone(),
        encerrar,
        token: token_conectado(Path::new("/sys/bus/usb/devices")),
        ultima_consulta: Instant::now(),
    };
    eframe::run_native(
        "Assinador de PDF",
        opcoes("Assinador de PDF", [380.0, 170.0]),
        Box::new(move |criacao| {
            let _ = estado.contexto.set(criacao.egui_ctx.clone());
            Ok(Box::new(janela))
        }),
    )
    .map_err(|e| e.to_string())
}

/// Mensagem de erro em uma janela simples, além do terminal.
pub fn avisar(mensagem: &str) {
    eprintln!("{mensagem}");
    let texto = mensagem.to_string();
    let _ = eframe::run_ui_native(
        "Assinador de PDF",
        opcoes("Assinador de PDF", [380.0, 120.0]),
        move |ui, _| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.add(egui::Label::new(&texto).wrap());
                ui.add_space(8.0);
                if ui.button("OK").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
        },
    );
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn token_conectado_le_sysfs() {
        let pasta = tempfile::tempdir().unwrap();
        assert!(!token_conectado(pasta.path()));
        std::fs::create_dir(pasta.path().join("1-1")).unwrap();
        std::fs::write(pasta.path().join("1-1/idVendor"), "1d6b\n").unwrap();
        assert!(!token_conectado(pasta.path()));
        std::fs::create_dir(pasta.path().join("1-2")).unwrap();
        std::fs::write(pasta.path().join("1-2/idVendor"), "096e\n").unwrap();
        assert!(token_conectado(pasta.path()));
        assert!(!token_conectado(Path::new("/caminho/inexistente")));
    }
}
