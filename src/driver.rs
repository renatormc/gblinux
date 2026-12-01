//! Instala o driver do token ePass2003, com os mesmos passos manuais de DRIVER.md.

use std::fmt;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use sha2::{Digest, Sha256};

const URL: &str =
    "https://site.solutinet.com.br/drivers/Token/ePass2003/Linux/ePass2003_Castle_20141128.tar.gz";
/// O pacote traz um script que roda como root, então só é aceito este arquivo exato.
const SHA256: &str = "00fbb5756b1b01222fe6825ad7ca43da0b662d1f7e2d06584ea7c3c7be490a23";
const PACOTES: &[&str] = &[
    "pcscd",
    "libpcsclite1",
    "libccid",
    "pcsc-tools",
    "opensc",
    "libnss3-tools",
];
const PASTA_DRIVER: &str = "/usr/lib/ePass2003-Linux-x64";
const BIBLIOTECA: &str = "/usr/lib/libcastle.so";
const VERSAO_BIBLIOTECA: &str = "libcastle.so.1.0.0";

/// Falha na instalação, com uma mensagem pronta para o usuário.
#[derive(Debug)]
pub struct ErroDriver(pub String);

impl fmt::Display for ErroDriver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Ambiente em que os comandos rodam; os testes trocam por uma versão que só registra.
pub trait Sistema {
    fn arquitetura(&self) -> String;
    fn tem_programa(&self, nome: &str) -> bool;
    fn eh_root(&self) -> bool;
    fn baixar(&self, url: &str) -> Result<Vec<u8>, String>;
    fn executar(&self, comando: &[String]) -> Result<(), String>;
}

pub struct SistemaReal;

impl Sistema for SistemaReal {
    fn arquitetura(&self) -> String {
        std::env::consts::ARCH.to_string()
    }

    fn tem_programa(&self, nome: &str) -> bool {
        std::env::var_os("PATH").is_some_and(|caminhos| {
            std::env::split_paths(&caminhos).any(|pasta| pasta.join(nome).is_file())
        })
    }

    fn eh_root(&self) -> bool {
        // SAFETY: geteuid não tem efeitos colaterais.
        unsafe { libc::geteuid() == 0 }
    }

    fn baixar(&self, url: &str) -> Result<Vec<u8>, String> {
        crate::download::baixar_com(
            url,
            None,
            50 * 1024 * 1024,
            Duration::from_secs(30),
            Duration::from_secs(120),
            Duration::from_secs(120),
        )
        .map_err(|e| e.to_string())
    }

    fn executar(&self, comando: &[String]) -> Result<(), String> {
        let estado = Command::new(&comando[0])
            .args(&comando[1..])
            .status()
            .map_err(|e| e.to_string())?;
        if estado.success() {
            Ok(())
        } else {
            Err(estado.to_string())
        }
    }
}

fn hexa(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn executar(sistema: &dyn Sistema, comando: Vec<String>) -> Result<(), ErroDriver> {
    sistema
        .executar(&comando)
        .map_err(|e| ErroDriver(format!("Falha ao executar `{}`: {e}", comando.join(" "))))
}

pub fn instalar_driver(sistema: &dyn Sistema) -> Result<(), ErroDriver> {
    instalar_driver_com(sistema, SHA256)
}

fn instalar_driver_com(sistema: &dyn Sistema, sha256_esperado: &str) -> Result<(), ErroDriver> {
    if sistema.arquitetura() != "x86_64" || !sistema.tem_programa("apt-get") {
        return Err(ErroDriver(
            "Este comando só funciona em Ubuntu e derivados de 64 bits (x86_64). Para outras \
             distribuições, veja https://github.com/renatormc/gblinux/blob/master/DRIVER.md"
                .into(),
        ));
    }
    let root = sistema.eh_root();
    if !root && !sistema.tem_programa("sudo") {
        return Err(ErroDriver(
            "É preciso ter o sudo, ou rodar este comando como root.".into(),
        ));
    }
    let sudo: Vec<String> = if root { vec![] } else { vec!["sudo".into()] };

    // Com uma umask restritiva, os arquivos em /usr/lib ficariam ilegíveis para o usuário comum.
    // SAFETY: umask só altera a máscara deste processo.
    unsafe {
        libc::umask(0o022);
    }
    let temporaria = tempfile::Builder::new()
        .prefix("gblinux-driver-")
        .tempdir()
        .map_err(|e| ErroDriver(format!("Não foi possível criar a pasta temporária: {e}")))?;
    let pasta = temporaria.path();
    let arquivo = pasta.join("driver.tar.gz");
    // O download vem antes de tudo: se falhar, o sistema fica como estava.
    println!("Baixando {URL}");
    let conteudo = sistema
        .baixar(URL)
        .map_err(|e| ErroDriver(format!("Não foi possível baixar o driver: {e}")))?;
    if hexa(&Sha256::digest(&conteudo)) != sha256_esperado {
        return Err(ErroDriver(
            "O arquivo baixado do driver não é o esperado. Nada foi instalado.".into(),
        ));
    }
    std::fs::write(&arquivo, conteudo)
        .map_err(|e| ErroDriver(format!("Não foi possível gravar o driver: {e}")))?;
    let texto = |p: &Path| p.to_string_lossy().into_owned();
    executar(
        sistema,
        vec![
            "tar".into(),
            "-xzf".into(),
            texto(&arquivo),
            "-C".into(),
            texto(pasta),
            "--no-same-owner".into(),
        ],
    )?;

    let extraido = texto(&pasta.join("ePass2003-Castle-20141128"));
    let mut comandos: Vec<Vec<String>> = vec![
        vec!["apt-get".into(), "update".into()],
        ["apt-get", "install", "-y"]
            .iter()
            .chain(PACOTES)
            .map(|s| s.to_string())
            .collect(),
        vec!["rm".into(), "-rf".into(), PASTA_DRIVER.into()],
        vec!["cp".into(), "-rf".into(), extraido, PASTA_DRIVER.into()],
        vec![
            "cp".into(),
            format!("{PASTA_DRIVER}/x86_64/redist/{VERSAO_BIBLIOTECA}"),
            "/usr/lib/".into(),
        ],
        vec![
            "ln".into(),
            "-sf".into(),
            format!("/usr/lib/{VERSAO_BIBLIOTECA}"),
            BIBLIOTECA.into(),
        ],
        vec![
            "sh".into(),
            format!("{PASTA_DRIVER}/x86_64/config/config.sh"),
        ],
        vec![
            "systemctl".into(),
            "enable".into(),
            "--now".into(),
            "pcscd.socket".into(),
        ],
        vec!["systemctl".into(), "restart".into(), "pcscd".into()],
    ];
    for comando in comandos.drain(..) {
        executar(sistema, sudo.iter().cloned().chain(comando).collect())?;
    }
    Ok(())
}

#[cfg(test)]
mod testes {
    use super::*;
    use std::cell::RefCell;

    struct Falso {
        arquitetura: &'static str,
        programas: Vec<&'static str>,
        root: bool,
        conteudo: Result<Vec<u8>, String>,
        falhar_em: Option<&'static str>,
        comandos: RefCell<Vec<Vec<String>>>,
    }

    impl Default for Falso {
        fn default() -> Self {
            Self {
                arquitetura: "x86_64",
                programas: vec!["apt-get", "sudo"],
                root: false,
                conteudo: Ok(b"driver".to_vec()),
                falhar_em: None,
                comandos: RefCell::new(Vec::new()),
            }
        }
    }

    impl Sistema for Falso {
        fn arquitetura(&self) -> String {
            self.arquitetura.into()
        }
        fn tem_programa(&self, nome: &str) -> bool {
            self.programas.contains(&nome)
        }
        fn eh_root(&self) -> bool {
            self.root
        }
        fn baixar(&self, _url: &str) -> Result<Vec<u8>, String> {
            self.conteudo.clone()
        }
        fn executar(&self, comando: &[String]) -> Result<(), String> {
            self.comandos.borrow_mut().push(comando.to_vec());
            match self.falhar_em {
                Some(nome) if comando.iter().any(|a| a == nome) => Err("código 1".into()),
                _ => Ok(()),
            }
        }
    }

    fn hash(falso: &Falso) -> String {
        hexa(&Sha256::digest(falso.conteudo.as_ref().unwrap()))
    }

    fn sem_sudo(comandos: &[Vec<String>]) -> Vec<String> {
        comandos
            .iter()
            .map(|c| {
                c.iter()
                    .skip_while(|a| *a == "sudo")
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect()
    }

    #[test]
    fn segue_o_procedimento_com_sudo() {
        let falso = Falso::default();
        instalar_driver_com(&falso, &hash(&falso)).unwrap();
        let comandos = falso.comandos.borrow();
        assert!(comandos[0][0] == "tar");
        assert!(comandos[1..].iter().all(|c| c[0] == "sudo"));
        let passos = sem_sudo(&comandos[1..]);
        assert_eq!(passos[0], "apt-get update");
        assert!(passos[1].starts_with("apt-get install -y pcscd"));
        assert_eq!(passos[2], "rm -rf /usr/lib/ePass2003-Linux-x64");
        assert!(
            passos[3].starts_with("cp -rf ")
                && passos[3].ends_with(" /usr/lib/ePass2003-Linux-x64")
        );
        assert_eq!(
            passos[5],
            "ln -sf /usr/lib/libcastle.so.1.0.0 /usr/lib/libcastle.so"
        );
        assert_eq!(
            passos[6],
            "sh /usr/lib/ePass2003-Linux-x64/x86_64/config/config.sh"
        );
        assert_eq!(passos.last().unwrap(), "systemctl restart pcscd");
    }

    #[test]
    fn root_nao_usa_sudo() {
        let falso = Falso {
            root: true,
            programas: vec!["apt-get"],
            ..Default::default()
        };
        instalar_driver_com(&falso, &hash(&falso)).unwrap();
        assert!(falso.comandos.borrow().iter().all(|c| c[0] != "sudo"));
    }

    #[test]
    fn comando_que_falha_interrompe() {
        let falso = Falso {
            falhar_em: Some("update"),
            ..Default::default()
        };
        let erro = instalar_driver_com(&falso, &hash(&falso)).unwrap_err();
        assert!(erro.0.contains("sudo apt-get update"));
        assert_eq!(falso.comandos.borrow().len(), 2);
    }

    #[test]
    fn arquivo_diferente_nao_altera_o_sistema() {
        let falso = Falso::default();
        let erro = instalar_driver(&falso).unwrap_err();
        assert!(erro.0.contains("não é o esperado"));
        assert!(falso.comandos.borrow().is_empty());
    }

    #[test]
    fn falha_no_download_nao_altera_o_sistema() {
        let falso = Falso {
            conteudo: Err("sem rede".into()),
            ..Default::default()
        };
        let erro = instalar_driver(&falso).unwrap_err();
        assert!(erro.0.contains("sem rede"));
        assert!(falso.comandos.borrow().is_empty());
    }

    #[test]
    fn sistema_sem_suporte() {
        let falso = Falso {
            arquitetura: "aarch64",
            ..Default::default()
        };
        assert!(instalar_driver(&falso).unwrap_err().0.contains("x86_64"));
        let falso = Falso {
            programas: vec!["sudo"],
            ..Default::default()
        };
        assert!(instalar_driver(&falso).unwrap_err().0.contains("Ubuntu"));
        let falso = Falso {
            programas: vec!["apt-get"],
            ..Default::default()
        };
        assert!(instalar_driver(&falso).unwrap_err().0.contains("sudo"));
    }
}
