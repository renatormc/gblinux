# Instalação do driver do token

O assinador usa o driver do token ePass 2003 (biblioteca PKCS#11 `/usr/lib/libcastle.so`). O
instalador do assinador não instala o driver: siga as instruções da sua distribuição abaixo.

Depois de instalar o driver, retire o token e conecte de novo.

## Ubuntu e derivados

O próprio assinador instala o driver. O comando pede a senha do `sudo`:

```bash
gblinux install-drive
```

Se preferir fazer à mão, estes são os mesmos passos:

```bash
sudo apt update
sudo apt install -y pcscd libpcsclite1 libccid pcsc-tools opensc libnss3-tools

cd ~/Downloads

# 1. Baixar e extrair o pacote oficial do ePass 2003
curl -O "https://site.solutinet.com.br/drivers/Token/ePass2003/Linux/ePass2003_Castle_20141128.tar.gz"
tar -zxvf ePass2003_Castle_20141128.tar.gz

# 2. Copiar para /usr/lib no formato esperado pelo Assinador Serpro
sudo rm -rf /usr/lib/ePass2003-Linux-x64
sudo cp -rf ~/Downloads/ePass2003-Castle-20141128 /usr/lib/ePass2003-Linux-x64

# 3. Criar atalhos da biblioteca PKCS#11 (libcastle.so.1.0.0) em /usr/lib
sudo cp /usr/lib/ePass2003-Linux-x64/x86_64/redist/libcastle.so.1.0.0 /usr/lib/
sudo ln -sf /usr/lib/libcastle.so.1.0.0 /usr/lib/libcastle.so

# 4. Configurar regras USB (udev) e reiniciar o daemon pcscd
sudo sh /usr/lib/ePass2003-Linux-x64/x86_64/config/config.sh
sudo systemctl enable --now pcscd.socket
sudo systemctl restart pcscd
```

## Fedora

```bash
sudo dnf install -y pcsc-lite pcsc-lite-ccid pcsc-tools opensc nss-tools

cd ~/Downloads

# 1. Baixar, conferir e extrair o pacote oficial do ePass 2003
curl -O "https://site.solutinet.com.br/drivers/Token/ePass2003/Linux/ePass2003_Castle_20141128.tar.gz"
echo "00fbb5756b1b01222fe6825ad7ca43da0b662d1f7e2d06584ea7c3c7be490a23  ePass2003_Castle_20141128.tar.gz" | sha256sum -c
tar -zxvf ePass2003_Castle_20141128.tar.gz

# 2. Instalar a biblioteca PKCS#11 em /usr/lib, onde o assinador a procura
sudo install -m 755 ePass2003-Castle-20141128/x86_64/redist/libcastle.so.1.0.0 /usr/lib/
sudo ln -sf /usr/lib/libcastle.so.1.0.0 /usr/lib/libcastle.so

# 3. Liberar o acesso ao token para o usuário conectado (regra udev)
sudo tee /etc/udev/rules.d/70-epass2003.rules >/dev/null <<'EOF'
SUBSYSTEM=="usb", ATTR{idVendor}=="096e", TAG+="uaccess", MODE="0660"
EOF
sudo udevadm control --reload-rules
sudo udevadm trigger

# 4. Ativar o daemon pcscd
sudo systemctl enable --now pcscd.socket
```

## Arch Linux

O driver está no AUR, no pacote
[`epass2003-sdk-linux`](https://aur.archlinux.org/packages/epass2003-sdk-linux), que instala a
biblioteca em `/usr/lib/libcastle.so` e a regra udev do token. Com um assistente do AUR, como o
`yay` ou o `paru`:

```bash
yay -S epass2003-sdk-linux
```

Sem assistente:

```bash
sudo pacman -S --needed base-devel git
git clone https://aur.archlinux.org/epass2003-sdk-linux.git
cd epass2003-sdk-linux
makepkg -si
```
