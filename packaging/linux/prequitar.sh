#!/bin/sh
# DocUpload: al desinstalar (no al actualizar) se detiene la sincronización. Los datos, perfiles y llaves de
# /var/lib/docu_ffacd se conservan: sin las llaves no se podrían abrir las bases cifradas de cada cuenta.
set -u
# El lector de escaneados se descargó al instalar y se puede volver a descargar.
rm -rf /var/lib/docu_ffacd/lector-ocr
[ -d /run/systemd/system ] || exit 0
systemctl disable --now docu-ffacd-sync.timer >/dev/null 2>&1 || true
systemctl disable docu-ffacd-lector.service >/dev/null 2>&1 || true
systemctl stop docu-ffacd-sync.service docu-ffacd-dependencias.service docu-ffacd-lector.service >/dev/null 2>&1 || true
exit 0
