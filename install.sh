#!/usr/bin/env bash
# Instala o Assinador de PDF: programa e entrada no menu de aplicativos.
# O driver do token é instalado à parte: veja DRIVER.md.
# Uso: curl -fsSL https://raw.githubusercontent.com/renatormc/gblinux/master/install.sh | bash
# Para uma versão específica: ... | GBLINUX_VERSAO=v0.2.0 bash
set -euo pipefail

REPOSITORIO="renatormc/gblinux"
PACOTE="gblinux-x86_64-linux"

# Tudo fica em uma função, chamada na última linha: um download interrompido não executa nada.
principal() {
    if [ "$(id -u)" -eq 0 ]; then
        echo "Rode sem sudo: o programa é instalado para o seu usuário e a senha é pedida quando preciso." >&2
        exit 1
    fi
    if ! command -v sudo >/dev/null 2>&1; then
        echo "É preciso ter o sudo para instalar as bibliotecas da janela." >&2
        exit 1
    fi
    if [ "$(uname -m)" != "x86_64" ]; then
        echo "Este instalador só funciona em computadores de 64 bits (x86_64)." >&2
        exit 1
    fi

    echo "==> Instalando as bibliotecas da janela"
    if command -v apt-get >/dev/null 2>&1; then
        sudo apt-get update
        sudo apt-get install -y curl ca-certificates libgl1 libegl1 libxkbcommon0 libxkbcommon-x11-0
    elif command -v dnf >/dev/null 2>&1; then
        sudo dnf install -y curl ca-certificates mesa-libGL mesa-libEGL libxkbcommon libxkbcommon-x11
    elif command -v pacman >/dev/null 2>&1; then
        sudo pacman -S --needed --noconfirm curl ca-certificates libglvnd libxkbcommon libxkbcommon-x11
    else
        echo "Distribuição não reconhecida: este instalador funciona com apt (Ubuntu), dnf (Fedora) e pacman (Arch Linux)." >&2
        exit 1
    fi

    # A versão antiga, em Python, ficava no mesmo lugar e precisa sair antes.
    if command -v pipx >/dev/null 2>&1 && pipx list --short 2>/dev/null | grep -q '^gblinux '; then
        echo "==> Removendo a versão antiga, instalada com o pipx"
        pipx uninstall gblinux
    fi

    echo "==> Baixando o assinador"
    local versao="${GBLINUX_VERSAO:-latest}"
    local base
    if [ "$versao" = "latest" ]; then
        base="https://github.com/$REPOSITORIO/releases/latest/download"
    else
        base="https://github.com/$REPOSITORIO/releases/download/$versao"
    fi
    local temporaria
    temporaria="$(mktemp -d)"
    # Expandido agora: a variável local não existe mais quando o script termina.
    trap "rm -rf '$temporaria'" EXIT
    curl -fSL --progress-bar "$base/$PACOTE.tar.gz" -o "$temporaria/$PACOTE.tar.gz"
    curl -fsSL "$base/$PACOTE.tar.gz.sha256" -o "$temporaria/$PACOTE.tar.gz.sha256"
    (cd "$temporaria" && sha256sum --quiet -c "$PACOTE.tar.gz.sha256")
    tar -xzf "$temporaria/$PACOTE.tar.gz" -C "$temporaria"

    echo "==> Instalando o assinador"
    local destino="$HOME/.local/bin"
    mkdir -p "$destino"
    # Troca com mv: funciona com o programa aberto e não escreve através de um link antigo.
    install -m 755 "$temporaria/$PACOTE/gblinux" "$destino/.gblinux.novo"
    mv -f "$destino/.gblinux.novo" "$destino/gblinux"

    echo "==> Criando a entrada no menu de aplicativos"
    "$destino/gblinux" --instalar-atalho

    echo
    echo "Pronto: $("$destino/gblinux" --version) instalado em $destino/gblinux."
    echo "Se ainda não instalou o driver do token, siga as instruções em"
    echo "https://github.com/renatormc/gblinux/blob/master/DRIVER.md"
    echo "Depois, retire o token, conecte de novo e abra o Assinador de PDF pelo menu de aplicativos."
    case ":$PATH:" in
        *":$destino:"*) ;;
        *) echo "Para usar o comando gblinux no terminal, encerre a sessão e entre de novo." ;;
    esac
}

# Com curl | bash, a entrada padrão é o próprio script: nenhum comando pode consumi-la.
principal </dev/null
