#!/bin/sh
# DocUpload: pasos de sistema al instalar o actualizar el paquete (.deb postinst, .rpm %post, Arch post_install).
# Se ejecuta como root. No usa el gestor de paquetes (está bloqueado durante la instalación): NordVPN lo instala
# docu-ffacd-dependencias.service en segundo plano, en cuanto termina la transacción.
set -u

# Carpetas de máquina (análisis 5.2, 5.3 y 6):
#   /etc/docu_ffacd                   configuración de máquina (remote_config.enc)
#   /var/lib/docu_ffacd/llaves        llaves de cada perfil para el servicio de sincronización: solo root
#   /var/lib/docu_ffacd/perfiles      cada cuenta registra aquí su perfil (<uid>.json). 1733: cualquiera crea su
#                                     archivo, nadie lista ni borra los de otros
#   /var/lib/docu_ffacd/equipo        analista asignado a la computadora; 1777: la primera cuenta crea asignacion.json
#                                     y las demás no pueden cambiarlo
install -d -m 0755 /etc/docu_ffacd
install -d -m 0755 /var/lib/docu_ffacd
install -d -m 0700 /var/lib/docu_ffacd/llaves
install -d -m 1733 /var/lib/docu_ffacd/perfiles
install -d -m 1777 /var/lib/docu_ffacd/equipo

# Llave de máquina (5.2): la privada en llaves/ (con systemd-creds si se puede), la pública en maquina.pub. Con ella
# cada cuenta sella la llave de su perfil al abrir la app y el servicio lo sincroniza sin sesión iniciada.
# Si falla aquí (chroot sin systemd), la crea el servicio en su primera ejecución.
/usr/bin/docu_ffacd --preparar-maquina >/dev/null 2>&1 || true

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi

# La app guarda la llave de sus datos en el llavero del escritorio (Secret Service). GNOME y KDE ya lo traen.
if ! ls /usr/share/dbus-1/services/ 2>/dev/null | grep -qiE 'secret|kwallet'; then
    echo "DocUpload: este equipo no tiene llavero del sistema y la app lo necesita."
    echo "           Instala el paquete gnome-keyring y vuelve a iniciar sesión."
fi

# Sin systemd en marcha (contenedores, chroot de instalación) no se activa nada.
[ -d /run/systemd/system ] || exit 0

systemctl daemon-reload || true
systemctl enable --now docu-ffacd-sync.timer || true

# Lector de documentos escaneados (175 MB, para todas las cuentas). Queda activado para reintentar al encender
# si ahora no hay internet; cuando ya está descargado el servicio no hace nada.
if [ "${DOCU_SIN_LECTOR:-0}" != "1" ] && [ ! -e /var/lib/docu_ffacd/lector-ocr/1/manifiesto.json ]; then
    systemctl enable docu-ffacd-lector.service >/dev/null 2>&1 || true
    systemctl start --no-block docu-ffacd-lector.service || true
    echo "DocUpload: el lector de documentos escaneados se descarga en segundo plano."
    echo "           Avance: journalctl -u docu-ffacd-lector -f"
fi

if ! command -v nordvpn >/dev/null 2>&1 && [ "${DOCU_SIN_NORDVPN:-0}" != "1" ]; then
    systemctl start --no-block docu-ffacd-dependencias.service || true
    echo "DocUpload: NordVPN se instalará en segundo plano en cuanto termine esta instalación."
    echo "           Avance: journalctl -u docu-ffacd-dependencias -f"
fi
exit 0
