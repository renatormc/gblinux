//! Tempo limite e encerramento do processo filho, com um filho que simula o driver travado.

mod comum;

use std::sync::Arc;
use std::time::{Duration, Instant};

use comum::PerguntasFalsas;
use gblinux::config::Config;
use gblinux::erros;
use gblinux::servico::{Opcoes, ServicoAssinatura, workers_vivos_em};

fn servico(
    config: Config,
    script: &str,
    procurar: Arc<dyn Fn() -> Vec<u32> + Send + Sync>,
) -> ServicoAssinatura {
    let opcoes = Opcoes {
        programa: vec!["sh".into(), "-c".into(), script.into()],
        procurar_workers: procurar,
    };
    ServicoAssinatura::com_opcoes(
        config,
        Arc::new(PerguntasFalsas::default()),
        Box::new(|_| {}),
        opcoes,
    )
}

fn nenhum() -> Arc<dyn Fn() -> Vec<u32> + Send + Sync> {
    Arc::new(Vec::new)
}

#[test]
fn tempo_limite_usa_sigterm_e_responde() {
    let pasta = tempfile::tempdir().unwrap();
    let sinais = pasta.path().join("sinais");
    let script = format!(
        "trap 'echo TERM >> {}; exit 0' TERM; while :; do sleep 0.05; done",
        sinais.display()
    );
    let config = Config {
        tempo_limite: Duration::from_millis(500),
        ..Config::default()
    };
    let servico = servico(config, &script, nenhum());
    let inicio = Instant::now();
    let erro = servico
        .assinar("", b"", vec![b"x".to_vec()], "")
        .unwrap_err();
    assert_eq!(erro.mensagem(), erros::SEM_RESPOSTA);
    assert!(inicio.elapsed() < Duration::from_secs(10));
    assert_eq!(std::fs::read_to_string(&sinais).unwrap(), "TERM\n");
}

#[test]
fn filho_preso_bloqueia_novo_acesso_ao_token() {
    // Ignora SIGTERM como um driver travado dentro de uma chamada USB.
    let config = Config {
        tempo_limite: Duration::from_millis(300),
        tempo_encerrar: Duration::from_millis(200),
        ..Config::default()
    };
    let servico = servico(config, "trap '' TERM; sleep 3", nenhum());
    assert!(servico.assinar("", b"", vec![b"x".to_vec()], "").is_err());
    let preso = servico.pid_filho().expect("o filho segue vivo");
    let erro = servico
        .assinar("", b"", vec![b"x".to_vec()], "")
        .unwrap_err();
    assert_eq!(erro.mensagem(), erros::SEM_RESPOSTA);
    // Nenhum processo novo foi aberto.
    assert_eq!(servico.pid_filho(), Some(preso));
}

#[test]
fn workers_vivos_le_a_linha_de_comando() {
    let pasta = tempfile::tempdir().unwrap();
    let processo = |pid: &str, argumentos: &[&str]| {
        std::fs::create_dir(pasta.path().join(pid)).unwrap();
        let linha: Vec<u8> = argumentos
            .iter()
            .flat_map(|a| [a.as_bytes(), b"\0"].concat())
            .collect();
        std::fs::write(pasta.path().join(pid).join("cmdline"), linha).unwrap();
    };
    processo("10", &["/proc/self/exe", "__gblinux_worker"]);
    processo("11", &["gblinux"]);
    processo("12", &["pgrep", "-f", "__gblinux_worker"]);
    processo("13", &[]);
    std::fs::create_dir(pasta.path().join("self")).unwrap();
    assert_eq!(workers_vivos_em(pasta.path()), vec![10]);
}

#[test]
fn worker_antigo_preso_recusa_sem_abrir_outro() {
    let pasta = tempfile::tempdir().unwrap();
    let marca = pasta.path().join("aberto");
    let config = Config {
        tempo_encerrar: Duration::from_millis(500),
        ..Config::default()
    };
    let servico = servico(
        config,
        &format!("touch {}", marca.display()),
        Arc::new(|| vec![1]),
    );
    let inicio = Instant::now();
    let erro = servico
        .assinar("", b"", vec![b"x".to_vec()], "")
        .unwrap_err();
    assert_eq!(erro.mensagem(), erros::SEM_RESPOSTA);
    assert!(inicio.elapsed() < Duration::from_secs(5));
    assert!(!marca.exists());
}

#[test]
fn worker_antigo_que_termina_libera_o_pedido() {
    let inicio = Instant::now();
    let procurar = Arc::new(move || {
        if inicio.elapsed() < Duration::from_millis(600) {
            vec![1]
        } else {
            vec![]
        }
    });
    let config = Config {
        tempo_encerrar: Duration::from_secs(10),
        ..Config::default()
    };
    let servico = servico(config, "exit 3", procurar);
    let erro = servico
        .assinar("", b"", vec![b"x".to_vec()], "")
        .unwrap_err();
    // O filho chegou a abrir: o erro é o dele, e não a recusa por token ocupado.
    assert_eq!(erro.mensagem(), erros::ERRO_DRIVER);
}

#[test]
fn encerrar_cancela_pedido_em_andamento_e_os_seguintes() {
    let servico = Arc::new(servico(
        Config::default(),
        "trap 'exit 0' TERM; while :; do sleep 0.05; done",
        nenhum(),
    ));
    let em_andamento = {
        let servico = servico.clone();
        std::thread::spawn(move || servico.assinar("", b"", vec![b"x".to_vec()], ""))
    };
    while servico.pid_filho().is_none() {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(servico.ocupado());
    servico.encerrar();
    let erro = em_andamento.join().unwrap().unwrap_err();
    assert_eq!(erro.mensagem(), erros::CANCELADO);
    let erro = servico
        .assinar("", b"", vec![b"x".to_vec()], "")
        .unwrap_err();
    assert_eq!(erro.mensagem(), erros::CANCELADO);
}
