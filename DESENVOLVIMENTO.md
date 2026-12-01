# Desenvolvimento do Assinador de PDF

Serviço local com janela, escrito em Rust, que assina PDFs com certificado ICP-Brasil A3 em token, nas
portas 3399 e 4499. Emula o contrato HTTP do Goiás Biométrico.

## Uso

```bash
cargo run                                  # abre a janela e as portas
cargo run -- --instalar-atalho             # cria o atalho no menu de aplicativos, sem root
cargo run -- install-drive                 # instala o driver do token, com sudo (Ubuntu e derivados)
cargo build --release                      # binário em target/release/gblinux
```

Os passos do `install-drive` ficam em `src/driver.rs` e são os mesmos da seção do Ubuntu em `DRIVER.md`. Se mudar um,
mude o outro.

| Variável | Padrão | Função |
|---|---|---|
| `ASSINADOR_PKCS11_LIB` | `/usr/lib/libcastle.so` | Biblioteca PKCS#11 do token |
| `ASSINADOR_CA_BUNDLE` | CAs da Mozilla (embutidas) | Arquivo PEM de CAs para baixar os PDFs por HTTPS |
| `ASSINADOR_LIMITE_BYTES` | 104857600 | Tamanho máximo do corpo e do download |
| `ASSINADOR_TEMPO_LIMITE_S` | 600 | Tempo total de um pedido, incluindo a digitação da senha |

## Endpoints

| Porta | Método | Caminho | Resposta |
|---|---|---|---|
| 3399 | GET, POST | `/assinarPdf` | PDF assinado em Base64; CPF, senha e `fileDownload` em Base64 na query |
| 3399 | GET, POST | `/assinarPdfs` | Lista de PDFs assinados; `documentos` com URLs ou Base64 |
| 3399 | GET | `/assinadorLoteDisponivel` | `{"ativo": true}` |
| 3399 | GET | `/assinadorGovBrDisponivel` | 404 `{"disponivel": false}`, como o original sem o Gov.br instalado |
| 3399 | GET | `/dadosDaMaquina` | IP e MAC reais, `pcnome` `gblinux` e `version` `2.7.0` |
| 4499 | POST | `/assinarPdf`, `/assinarPdfs` | Como acima, com CPF e senha em headers de texto puro |

Todas respondem `OPTIONS` com 204 e enviam `Access-Control-Allow-Origin: *`.

## Testar uma assinatura

Com o programa aberto, em outro terminal, faça as mesmas chamadas HTTP da página web:

```bash
cargo run -- testar-assinatura arquivo.pdf                   # senha na janela do assinador
cargo run -- testar-assinatura arquivo.pdf --cpf 12345678909
cargo run -- testar-assinatura arquivo.pdf --enviar-senha    # digita a senha aqui e a envia no pedido
cargo run -- testar-assinatura https://servidor/arquivo.pdf  # modo fileDownload
```

O resultado é gravado em `arquivo-assinado.pdf` (ou no caminho de `--saida`) e conferido com o `pdfsig`.

## Estrutura

| Módulo (`src/`) | Responsabilidade |
|---|---|
| `aplicacao.rs`, `interface.rs` | Linha de comando, instância única e janela principal (egui) |
| `dialogo.rs` | Diálogos de certificado e senha, cada um em um processo próprio |
| `servidor.rs`, `parametros.rs`, `download.rs`, `maquina.rs` | Contrato HTTP das duas portas |
| `servico.rs` | Fila de pedidos e controle do processo filho (somente SIGTERM) |
| `worker.rs` | Processo filho de cada pedido: seleção do certificado e assinatura |
| `token.rs`, `certificado.rs` | Acesso ao token; só o filho carrega a biblioteca PKCS#11 |
| `pdf/`, `cms.rs` | Revisões incrementais, selo e CMS |
| `atalho.rs`, `driver.rs` | Instalação do atalho no menu e do driver do token |

O mesmo executável faz três papéis: a janela, o processo filho do token (`__gblinux_worker`) e os
diálogos (`__gblinux_dialogo`). Os filhos são abertos por `/proc/self/exe`, então uma atualização do
binário com o programa aberto não os afeta.

## Testes

```bash
sudo apt install softhsm2 poppler-utils   # ou ASSINADOR_TESTE_SOFTHSM=/caminho/libsofthsm2.so
cargo test
```

Os testes usam somente SoftHSM, nunca o token real. Sem SoftHSM, os testes de ponta a ponta
(`tests/e2e_token.rs`) não fazem nada; sem `pdfsig`, as assinaturas não são conferidas por ele. O CI
roda tudo em um container Ubuntu 22.04 com os dois instalados.

Os certificados e chaves de `tests/dados/` são fictícios e servem só aos testes.
`tests/dados/cms_referencia.der` foi gerado pela versão anterior, em Python, e garante que o CMS
continua byte a byte igual.

## Publicar uma versão

1. Mude `version` no `Cargo.toml` e rode `cargo build` para atualizar o `Cargo.lock`.
2. Faça o commit e crie a tag com a mesma versão: `git tag v0.2.0`.
3. Envie o commit e a tag: `git push && git push origin v0.2.0`.

O workflow `release.yml` roda os testes, confere se a tag bate com o `Cargo.toml`, compila em Ubuntu
22.04 e publica `gblinux-x86_64-linux.tar.gz`, o SHA-256 e o `install.sh` no GitHub Releases. O
`install.sh` sempre baixa a versão mais recente.

## Primeiro teste com o token real

A inicialização do driver, o casamento da chave e o mecanismo de assinatura só podem ser confirmados
com o token. **Cada senha errada consome uma tentativa.**

1. Reinsira o token e abra o programa.
2. Peça uma assinatura sem enviar a senha, por exemplo com `gblinux testar-assinatura arquivo.pdf`.
3. Se a janela de senha aparecer, a inicialização do driver e a listagem funcionaram.
4. Digite a senha com cuidado. Uma assinatura válida confirma o casamento da chave e o mecanismo.
