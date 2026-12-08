#!/bin/sh
# DocUpload (macOS): instala NordVPN, necesario para llegar al servidor central por Meshnet.
# Lo ejecuta una sola vez el LaunchDaemon com.docuffacd.dependencias que deja el .pkg de DocUpload (como root).
# Reintenta mientras otra instalación esté en curso o no haya internet, y al terminar se da de baja.
# A mano: sudo "/Library/Application Support/DocUpload/instalar-dependencias"
set -u
URL="https://downloads.nordcdn.com/apps/macos/generic/NordVPN-OpenVPN/latest/NordVPN.pkg"
SOPORTE="/Library/Application Support/DocUpload"
ESTADO="$SOPORTE/nordvpn.estado"
PLIST=/Library/LaunchDaemons/com.docuffacd.dependencias.plist
log() { echo "$(date '+%Y-%m-%d %H:%M:%S') $*"; }

terminar() {
    printf '%s\n' "$1" > "$ESTADO" 2>/dev/null || true
    if [ -f "$PLIST" ]; then
        rm -f "$PLIST"
        launchctl bootout system/com.docuffacd.dependencias >/dev/null 2>&1 &
    fi
    exit "$2"
}

[ -d /Applications/NordVPN.app ] && { log "NordVPN ya está instalado."; terminar INSTALADO 0; }
printf 'INSTALANDO\n' > "$ESTADO" 2>/dev/null || true
sleep 20   # deja terminar la instalación de DocUpload
tmp=$(mktemp -d)
i=1
while [ "$i" -le 40 ]; do
    if curl -fsSL --proto '=https' --tlsv1.2 "$URL" -o "$tmp/NordVPN.pkg"; then
        firma=$(pkgutil --check-signature "$tmp/NordVPN.pkg" 2>&1)
        if printf '%s' "$firma" | grep -q "signed by a developer certificate issued by Apple" \
           && printf '%s' "$firma" | grep -qi "nord"; then
            if installer -pkg "$tmp/NordVPN.pkg" -target / && [ -d /Applications/NordVPN.app ]; then
                rm -rf "$tmp"
                log "NordVPN instalado. Falta abrirlo, iniciar sesión y activar Meshnet."
                terminar INSTALADO 0
            fi
        else
            log "El paquete de NordVPN descargado no tiene una firma válida de Nord; no se instala."
            rm -rf "$tmp"
            terminar FIRMA_INVALIDA 1
        fi
    fi
    log "No se pudo instalar NordVPN (intento $i de 40; ¿otra instalación en curso o sin internet?). Reintento en 30 s."
    sleep 30
    i=$((i + 1))
done
rm -rf "$tmp"
terminar FALLO 1
