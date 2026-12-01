# Assinador de PDF com token A3

Programa para Linux que assina documentos PDF com certificado digital ICP-Brasil A3 em token USB.
Ele fica aberto no computador e atende os pedidos de assinatura feitos pela página web do sistema,
no lugar do Goiás Biométrico.

Estas instruções são para Ubuntu 22.04 ou mais novo e derivados, como Linux Mint e Pop!_OS, em
computadores de 64 bits.

## Instalação

Copie e cole este comando no terminal, sem `sudo`. Ele baixa o assinador da página de versões do
GitHub, instala o driver do token e a entrada no menu de aplicativos, e pede a senha do `sudo` quando
precisar.

```bash
curl -fsSL https://raw.githubusercontent.com/renatormc/gblinux/master/install.sh | bash
```

Depois, retire o token, conecte de novo e abra o **Assinador de PDF** pelo menu. Veja
[Como usar](#como-usar).

Se o terminal disser que o `curl` não foi encontrado, instale-o com `sudo apt install curl`.

Se você tinha a versão antiga, instalada com o `pipx`, o instalador a remove e coloca a nova no lugar.

## Instalação por etapas

Siga estes passos somente se não quiser usar o comando acima.

### 1. Instale as bibliotecas da janela

```bash
sudo apt update
sudo apt install libgl1 libegl1 libxkbcommon0 libxkbcommon-x11-0
```

### 2. Baixe o assinador

Baixe o arquivo `gblinux-x86_64-linux.tar.gz` da
[página de versões](https://github.com/renatormc/gblinux/releases/latest) e instale o programa:

```bash
tar -xzf gblinux-x86_64-linux.tar.gz
mkdir -p ~/.local/bin
install -m 755 gblinux-x86_64-linux/gblinux ~/.local/bin/gblinux
```

Se o comando `gblinux` não for encontrado depois disso, encerre a sessão e entre de novo.

### 3. Instale o driver do token

```bash
gblinux install-drive
```

O comando pede a senha do `sudo`. Depois disso, retire o token e conecte de novo.

Se preferir instalar o driver à mão, veja o
[procedimento manual](https://github.com/renatormc/gblinux/blob/master/DRIVER.md).

### 4. Crie a entrada no menu de aplicativos

```bash
gblinux --instalar-atalho
```

O **Assinador de PDF** vai aparecer no menu de aplicativos. Se não aparecer logo, encerre a sessão e
entre de novo.

## Como usar

1. Conecte o token.
2. Abra o **Assinador de PDF** pelo menu.
3. Deixe a janela aberta e peça a assinatura na página web.
4. Se a janela de senha aparecer, digite a senha do token.

Para encerrar, clique em **Fechar**.

**Cuidado com a senha:** cada senha errada gasta uma tentativa, e o token é bloqueado quando as
tentativas acabam.

## Como testar

Com o assinador aberto, rode em um terminal:

```bash
gblinux testar-assinatura arquivo.pdf
```

O arquivo assinado é salvo na mesma pasta, como `arquivo-assinado.pdf`.

## Problemas comuns

| O que acontece | O que fazer |
|---|---|
| `comando não encontrado` depois de instalar | Encerre a sessão e entre de novo |
| `Token não encontrado` | Confira se o token está conectado e se o driver foi instalado |
| A janela de senha não aparece, ou `Assinador não respondeu` | Feche o assinador, retire o token, conecte de novo e abra o assinador |
| `O assinador já está aberto` | Procure a janela que já está aberta |
| Aviso de porta ocupada | Feche o assinador antigo ou o outro programa que usa as portas 3399 e 4499 |
| A janela não abre e o terminal fala de OpenGL ou EGL | Instale as bibliotecas do passo 1 da instalação por etapas |

## Atualizar

Rode de novo o comando da [instalação](#instalação). Ele sempre traz a versão mais recente.

## Desinstalar

```bash
gblinux --remover-atalho
rm ~/.local/bin/gblinux
```

## Licença

Este programa é software livre, distribuído sob a licença GPL-3.0 ou mais recente. Veja o arquivo
`LICENSE`.
