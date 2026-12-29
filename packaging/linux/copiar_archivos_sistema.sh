#!/usr/bin/env bash
# Copia a la raíz de un paquete (deb, Arch, AppImage) los archivos de sistema de DocUpload:
# ayudantes en /usr/lib/docu_ffacd y unidades de systemd en /usr/lib/systemd/system.
# Uso: copiar_archivos_sistema.sh <raíz del paquete> [--sin-systemd]
set -euo pipefail
D="${1:?falta la raíz del paquete}"
L="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
install -Dm755 "$L/instalar-dependencias.sh" "$D/usr/lib/docu_ffacd/instalar-dependencias"
if [ "${2:-}" != "--sin-systemd" ]; then
    install -Dm755 "$L/postinstalar.sh" "$D/usr/lib/docu_ffacd/postinstalar"
    install -Dm755 "$L/prequitar.sh" "$D/usr/lib/docu_ffacd/prequitar"
    for u in docu-ffacd-sync.service docu-ffacd-sync.timer docu-ffacd-dependencias.service docu-ffacd-lector.service; do
        install -Dm644 "$L/$u" "$D/usr/lib/systemd/system/$u"
    done
fi
