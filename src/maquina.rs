//! Dados da máquina para o endpoint `/dadosDaMaquina`: IP e MAC reais da interface principal.

use std::fs;
use std::net::{Ipv4Addr, UdpSocket};
use std::os::fd::AsRawFd;
use std::path::Path;

use serde::Serialize;

pub const NOME_PC: &str = "gblinux";
pub const VERSAO: &str = "2.7.0";

const REDE: &str = "/sys/class/net";

#[derive(Debug, Serialize)]
pub struct DadosMaquina {
    pub ip: String,
    pub macaddress: String,
    pub pcnome: String,
    pub version: String,
}

/// IP da interface usada para a rota padrão. O `connect` em UDP não envia pacotes.
fn ip_principal() -> Ipv4Addr {
    UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect("10.255.255.255:1")?;
            s.local_addr()
        })
        .ok()
        .and_then(|e| match e.ip() {
            std::net::IpAddr::V4(ip) => Some(ip),
            std::net::IpAddr::V6(_) => None,
        })
        .unwrap_or(Ipv4Addr::LOCALHOST)
}

fn ip_da_interface(nome: &str) -> Option<Ipv4Addr> {
    const SIOCGIFADDR: libc::c_ulong = 0x8915;
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    // struct ifreq: nome em 16 bytes, seguido de um sockaddr_in.
    let mut ifreq = [0u8; 40];
    let bytes = nome.as_bytes();
    if bytes.len() >= 16 {
        return None;
    }
    ifreq[..bytes.len()].copy_from_slice(bytes);
    // SAFETY: o buffer tem o tamanho de struct ifreq e vive até o fim da chamada.
    let resultado =
        unsafe { libc::ioctl(socket.as_raw_fd(), SIOCGIFADDR as _, ifreq.as_mut_ptr()) };
    if resultado != 0 {
        return None;
    }
    Some(Ipv4Addr::new(ifreq[20], ifreq[21], ifreq[22], ifreq[23]))
}

fn mac(nome: &str) -> Option<String> {
    let valor = fs::read_to_string(Path::new(REDE).join(nome).join("address")).ok()?;
    let valor = valor.trim();
    if valor.is_empty() || valor == "00:00:00:00:00:00" {
        return None;
    }
    Some(valor.to_uppercase().replace(':', "-"))
}

/// Interfaces físicas (com `device`) primeiro; bridges e virtuais depois.
fn interfaces() -> Vec<String> {
    let Ok(entradas) = fs::read_dir(REDE) else {
        return Vec::new();
    };
    let mut nomes: Vec<String> = entradas
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n != "lo")
        .collect();
    nomes.sort_by_key(|n| (!Path::new(REDE).join(n).join("device").exists(), n.clone()));
    nomes
}

pub fn dados() -> DadosMaquina {
    let ip = ip_principal();
    let nomes = interfaces();
    let macaddress = nomes
        .iter()
        .filter(|n| ip_da_interface(n) == Some(ip))
        .find_map(|n| mac(n))
        // Sem rede: usa o MAC da primeira interface física, como referência estável.
        .or_else(|| nomes.iter().find_map(|n| mac(n)))
        .unwrap_or_default();
    DadosMaquina {
        ip: ip.to_string(),
        macaddress,
        pcnome: NOME_PC.into(),
        version: VERSAO.into(),
    }
}

#[cfg(test)]
mod testes {
    #[test]
    fn formato() {
        let dados = super::dados();
        assert_eq!(dados.pcnome, "gblinux");
        assert_eq!(dados.version, "2.7.0");
        assert!(dados.ip.parse::<std::net::Ipv4Addr>().is_ok());
        assert!(dados.macaddress.is_empty() || dados.macaddress.len() == 17);
        assert!(!dados.macaddress.contains(':'));
    }
}
