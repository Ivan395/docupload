#!/bin/sh
# DocUpload: instala lo que el programa necesita fuera de su propio paquete.
#
#   - NordVPN: el servidor central (angelivan395-himalayas.nord) solo se alcanza por Meshnet. Se usa el instalador
#     oficial de NordVPN (repositorio firmado con GPG para apt, dnf/yum y zypper). En Arch, NordVPN solo está en
#     AUR (nordvpn-bin): se instala con paru o yay si existen; si no, se compila con makepkg.
#   - Agrega a las cuentas de usuario del equipo al grupo "nordvpn" (sin él, el usuario no puede usar NordVPN).
#
# Iniciar sesión en NordVPN y unir el equipo al Meshnet lo hace la persona (ver el aviso del final).
#
# Uso, como administrador:
#   /usr/lib/docu_ffacd/instalar-dependencias            instala ahora
#   /usr/lib/docu_ffacd/instalar-dependencias --esperar  reintenta mientras el gestor de paquetes esté ocupado
#                                                        (lo usa docu-ffacd-dependencias.service justo después
#                                                        de instalar el paquete de DocUpload)
# Deja el resultado en /var/lib/docu_ffacd/nordvpn.estado (lo lee la app) y en el journal.
set -u

URL_INSTALADOR="https://downloads.nordcdn.com/apps/linux/install.sh"
ESTADO_DIR=/var/lib/docu_ffacd
ESTADO="$ESTADO_DIR/nordvpn.estado"
INTENTOS=1
[ "${1:-}" = "--esperar" ] && INTENTOS=40   # 40 x 30 s = 20 min

log() {
    echo "$*"
    if command -v logger >/dev/null 2>&1; then logger -t docu-ffacd-dependencias -- "$*" || true; fi
}

estado() {
    mkdir -p "$ESTADO_DIR" 2>/dev/null || true
    printf '%s\n' "$*" > "$ESTADO" 2>/dev/null || true
}

if [ "$(id -u)" -ne 0 ]; then
    echo "Ejecuta este programa como administrador: sudo $0" >&2
    exit 1
fi

# Cuentas de personas: UID de usuario normal y un shell con el que se puede iniciar sesión.
usuarios_del_equipo() {
    getent passwd | awk -F: '$3 >= 1000 && $3 < 60000 && $7 !~ /(nologin|false)$/ { print $1 }'
}

configurar_nordvpn() {
    if command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ]; then
        systemctl enable --now nordvpnd.socket >/dev/null 2>&1 || true
        systemctl enable --now nordvpnd.service >/dev/null 2>&1 || true
    fi
    getent group nordvpn >/dev/null 2>&1 || groupadd -r nordvpn
    for u in $(usuarios_del_equipo); do
        if ! id -nG "$u" | tr ' ' '\n' | grep -qx nordvpn; then
            usermod -aG nordvpn "$u" && log "Cuenta $u agregada al grupo nordvpn (aplica al volver a iniciar sesión)."
        fi
    done
}

hay_escritorio() {
    ls /usr/share/xsessions/*.desktop /usr/share/wayland-sessions/*.desktop >/dev/null 2>&1
}

descargar() {
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL --proto '=https' --tlsv1.2 "$1" -o "$2"
    elif command -v wget >/dev/null 2>&1; then
        wget -q --https-only -O "$2" "$1"
    else
        log "No hay curl ni wget para descargar NordVPN."
        return 1
    fi
}

# Arch: NordVPN está en AUR. Los ayudantes de AUR no corren como root: se usan como la cuenta que pidió la
# instalación (pkexec/sudo) o la primera cuenta del equipo, y solo si pueden instalar sin pedir contraseña.
instalar_arch() {
    cuenta="${SUDO_USER:-}"
    if [ -z "$cuenta" ] && [ -n "${PKEXEC_UID:-}" ]; then cuenta=$(getent passwd "$PKEXEC_UID" | cut -d: -f1); fi
    [ -n "$cuenta" ] || cuenta=$(usuarios_del_equipo | head -n1)
    for ayudante in paru yay; do
        if command -v "$ayudante" >/dev/null 2>&1 && [ -n "$cuenta" ]; then
            log "Instalando nordvpn-bin desde AUR con $ayudante como $cuenta..."
            if runuser -u "$cuenta" -- env SUDO_ASKPASS=/bin/false "$ayudante" -S --needed --noconfirm --sudoflags -n nordvpn-bin; then
                return 0
            fi
        fi
    done
    instalar_arch_makepkg "${cuenta:-nobody}" && return 0
    log "En Arch, NordVPN se instala desde AUR: yay -S nordvpn-bin (o paru -S nordvpn-bin)."
    return 1
}

# Sin ayudante de AUR: makepkg no corre como root, así que el paquete se arma con una cuenta normal en una
# carpeta temporal y root instala sus dependencias (de los repositorios oficiales) y el paquete resultante.
instalar_arch_makepkg() {
    cuenta_aur="$1"
    pacman -S --needed --noconfirm git base-devel >/dev/null || return 1
    dir=$(mktemp -d) || return 1
    chown "$cuenta_aur" "$dir"
    log "Compilando nordvpn-bin desde AUR con makepkg como $cuenta_aur..."
    # $deps va sin comillas a propósito: es una lista de paquetes.
    # shellcheck disable=SC2086
    if runuser -u "$cuenta_aur" -- env HOME="$dir" git clone -q --depth 1 https://aur.archlinux.org/nordvpn-bin.git "$dir/nordvpn-bin" \
        && deps=$(sed -n 's/^[[:space:]]*\(make\)\{0,1\}depends\(_x86_64\)\{0,1\} = \([^<>=]*\).*/\3/p' "$dir/nordvpn-bin/.SRCINFO") \
        && { [ -z "$deps" ] || pacman -S --needed --noconfirm --asdeps $deps >/dev/null; } \
        && (cd "$dir/nordvpn-bin" && runuser -u "$cuenta_aur" -- env HOME="$dir" PKGDEST="$dir/salida" makepkg --noconfirm >/dev/null) \
        && pacman -U --noconfirm "$dir"/salida/nordvpn-bin-*.pkg.tar.* >/dev/null; then
        rm -rf "$dir"
        return 0
    fi
    rm -rf "$dir"
    return 1
}

instalar_con_script_oficial() {
    tmp=$(mktemp)
    trap 'rm -f "$tmp"' EXIT
    descargar "$URL_INSTALADOR" "$tmp" || return 1
    # -n: sin preguntas (pasa -y / --non-interactive al gestor de paquetes).
    sh "$tmp" -n || return 1
    rm -f "$tmp"
    trap - EXIT
    # Interfaz gráfica de NordVPN (opcional; el repositorio ya quedó configurado).
    if hay_escritorio; then
        if command -v apt-get >/dev/null 2>&1; then
            DEBIAN_FRONTEND=noninteractive apt-get install -y nordvpn-gui >/dev/null 2>&1 || true
        elif command -v dnf >/dev/null 2>&1; then
            dnf install -y nordvpn-gui >/dev/null 2>&1 || true
        elif command -v zypper >/dev/null 2>&1; then
            zypper -n install nordvpn-gui >/dev/null 2>&1 || true
        fi
    fi
    return 0
}

if command -v nordvpn >/dev/null 2>&1; then
    configurar_nordvpn
    estado "INSTALADO"
    log "NordVPN ya está instalado."
    exit 0
fi

estado "INSTALANDO"
[ "$INTENTOS" -gt 1 ] && sleep 10   # deja terminar la transacción que instaló DocUpload
i=1
codigo=1
while [ "$i" -le "$INTENTOS" ]; do
    if command -v pacman >/dev/null 2>&1; then
        instalar_arch; codigo=$?
    else
        instalar_con_script_oficial; codigo=$?
    fi
    if [ "$codigo" -eq 0 ] && command -v nordvpn >/dev/null 2>&1; then
        break
    fi
    codigo=1
    if [ "$i" -lt "$INTENTOS" ]; then
        log "No se pudo instalar NordVPN (intento $i de $INTENTOS; ¿gestor de paquetes ocupado o sin internet?). Reintento en 30 s."
        sleep 30
    fi
    i=$((i + 1))
done

if [ "$codigo" -eq 0 ]; then
    configurar_nordvpn
    estado "INSTALADO"
    log "NordVPN instalado. Falta, en cada cuenta: cerrar sesión y volver a entrar, luego"
    log "  nordvpn login   y   nordvpn set meshnet on   (o desde la app de NordVPN)."
    exit 0
fi
estado "FALLO"
log "No se pudo instalar NordVPN. Reintenta con: sudo /usr/lib/docu_ffacd/instalar-dependencias"
exit 1
