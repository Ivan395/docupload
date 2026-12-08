#!/bin/sh
# DocUpload: al desinstalar (no al actualizar) se detiene la sincronización. Los datos, perfiles y llaves de
# /var/lib/docu_ffacd se conservan: sin las llaves no se podrían abrir las bases cifradas de cada cuenta.
set -u
[ -d /run/systemd/system ] || exit 0
systemctl disable --now docu-ffacd-sync.timer >/dev/null 2>&1 || true
systemctl stop docu-ffacd-sync.service docu-ffacd-dependencias.service >/dev/null 2>&1 || true
exit 0
