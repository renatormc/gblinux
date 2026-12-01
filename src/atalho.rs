//! Atalho no menu de aplicativos, instalado na pasta do usuário, sem root.

use std::path::{Path, PathBuf};
use std::process::Command;

const ICONE: &str = include_str!("../assets/gblinux.svg");

fn pasta_dados() -> PathBuf {
    match std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        Some(pasta) => PathBuf::from(pasta),
        None => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"),
    }
}

/// Alguns ambientes só mostram a mudança depois de atualizar o índice do menu.
fn atualizar_menu(pasta: &Path) {
    let _ = Command::new("update-desktop-database").arg(pasta).output();
}

/// Argumento da linha `Exec` de um arquivo .desktop, com as aspas que a especificação pede.
pub fn argumento_exec(caminho: &str) -> String {
    let simples = caminho
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c));
    if simples {
        return caminho.to_string();
    }
    let mut saida = String::from("\"");
    for c in caminho.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            saida.push('\\');
        }
        saida.push(c);
    }
    saida.push('"');
    // `%` tem significado especial na linha Exec.
    saida.replace('%', "%%")
}

pub fn instalar_atalho() -> std::io::Result<PathBuf> {
    let executavel = std::env::current_exe()?;
    instalar_atalho_em(&pasta_dados(), &executavel)
}

pub fn instalar_atalho_em(dados: &Path, executavel: &Path) -> std::io::Result<PathBuf> {
    let icone = dados.join("icons/hicolor/scalable/apps/gblinux.svg");
    std::fs::create_dir_all(icone.parent().expect("caminho com pasta"))?;
    std::fs::write(&icone, ICONE)?;

    let atalho = dados.join("applications/gblinux.desktop");
    let pasta = atalho.parent().expect("caminho com pasta");
    std::fs::create_dir_all(pasta)?;
    let comando = argumento_exec(&executavel.to_string_lossy());
    std::fs::write(
        &atalho,
        format!(
            "[Desktop Entry]\nType=Application\nName=Assinador de PDF\nComment=Assina PDFs com o token A3\n\
             Exec={comando}\nIcon=gblinux\nTerminal=false\nCategories=Office;\nStartupWMClass=gblinux\n"
        ),
    )?;
    atualizar_menu(pasta);
    Ok(atalho)
}

pub fn remover_atalho() {
    remover_atalho_em(&pasta_dados());
}

pub fn remover_atalho_em(dados: &Path) {
    let _ = std::fs::remove_file(dados.join("applications/gblinux.desktop"));
    let _ = std::fs::remove_file(dados.join("icons/hicolor/scalable/apps/gblinux.svg"));
    atualizar_menu(&dados.join("applications"));
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn instala_e_remove() {
        let pasta = tempfile::tempdir().unwrap();
        let atalho =
            instalar_atalho_em(pasta.path(), Path::new("/home/x/.local/bin/gblinux")).unwrap();
        let texto = std::fs::read_to_string(&atalho).unwrap();
        assert!(texto.contains("Exec=/home/x/.local/bin/gblinux\n"));
        assert!(texto.contains("Icon=gblinux\n"));
        assert!(
            pasta
                .path()
                .join("icons/hicolor/scalable/apps/gblinux.svg")
                .exists()
        );
        remover_atalho_em(pasta.path());
        assert!(!atalho.exists());
    }

    #[test]
    fn aspas_no_exec() {
        assert_eq!(argumento_exec("/opt/a b/gblinux"), "\"/opt/a b/gblinux\"");
        assert_eq!(argumento_exec("/opt/$x/g"), "\"/opt/\\$x/g\"");
    }
}
