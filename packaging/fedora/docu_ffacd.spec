%{!?pkgversion: %global pkgversion 0.0.0}

Name:           docu_ffacd
Version:        %{pkgversion}
Release:        1%{?dist}
Summary:        DocuUpload - Procesamiento concurrente de nóminas SAT y cédulas SUA IMSS
License:        MIT OR Apache-2.0
URL:            https://github.com/Ivan395/docupload

Requires:       fontconfig
Requires:       libX11
Requires:       libX11-xcb
Requires:       libxcb
Requires:       libXcursor
Requires:       libXi
Requires:       libXrender
Requires:       libxkbcommon
Requires:       libxkbcommon-x11
Requires:       libwayland-client
Requires:       libwayland-egl
Requires:       libglvnd-egl
Requires:       libglvnd-glx
Requires:       xdg-utils
# Sincronización cada 5 minutos (systemd), cuentas en el grupo nordvpn (shadow-utils) y descarga de NordVPN (curl)
Requires:       systemd
Requires:       shadow-utils
Requires:       curl
Requires:       ca-certificates
Recommends:     xdg-desktop-portal
# Tarjeta gráfica para el lector de escaneados; sin ella usa el procesador
Recommends:     vulkan-loader
Recommends:     mesa-vulkan-drivers
# Llavero del usuario (Secret Service) para la llave de la base local
Recommends:     (gnome-keyring or kf6-kwallet or kf5-kwallet)

%description
DocuUpload Fiscal & Nóminas ACD
Procesamiento concurrente y en paralelo de Nóminas CFDI con validación directa ante el WebService SOAP del SAT y Cédulas de Determinación de Cuotas del SUA IMSS con extracción de amortizaciones Infonavit y reportes en Excel.

%install
mkdir -p %{buildroot}%{_bindir}
mkdir -p %{buildroot}%{_datadir}/applications
mkdir -p %{buildroot}%{_datadir}/icons/hicolor/256x256/apps
mkdir -p %{buildroot}%{_datadir}/icons/hicolor/64x64/apps
mkdir -p %{buildroot}%{_datadir}/icons/hicolor/32x32/apps
mkdir -p %{buildroot}%{_datadir}/icons/hicolor/scalable/apps

install -m 755 %{_sourcedir}/docu_ffacd %{buildroot}%{_bindir}/docu_ffacd
install -m 644 %{_sourcedir}/docu_ffacd.desktop %{buildroot}%{_datadir}/applications/docu_ffacd.desktop
install -m 644 %{_sourcedir}/app_icon_256.png %{buildroot}%{_datadir}/icons/hicolor/256x256/apps/docu_ffacd.png
install -m 644 %{_sourcedir}/app_icon_64.png %{buildroot}%{_datadir}/icons/hicolor/64x64/apps/docu_ffacd.png
install -m 644 %{_sourcedir}/app_icon_32.png %{buildroot}%{_datadir}/icons/hicolor/32x32/apps/docu_ffacd.png
install -m 644 %{_sourcedir}/app_icon.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/docu_ffacd.svg
install -Dm755 %{_sourcedir}/instalar-dependencias.sh %{buildroot}/usr/lib/docu_ffacd/instalar-dependencias
install -Dm755 %{_sourcedir}/postinstalar.sh %{buildroot}/usr/lib/docu_ffacd/postinstalar
install -Dm755 %{_sourcedir}/prequitar.sh %{buildroot}/usr/lib/docu_ffacd/prequitar
install -Dm644 %{_sourcedir}/docu-ffacd-sync.service %{buildroot}/usr/lib/systemd/system/docu-ffacd-sync.service
install -Dm644 %{_sourcedir}/docu-ffacd-sync.timer %{buildroot}/usr/lib/systemd/system/docu-ffacd-sync.timer
install -Dm644 %{_sourcedir}/docu-ffacd-dependencias.service %{buildroot}/usr/lib/systemd/system/docu-ffacd-dependencias.service
install -Dm644 %{_sourcedir}/docu-ffacd-lector.service %{buildroot}/usr/lib/systemd/system/docu-ffacd-lector.service

%files
%{_bindir}/docu_ffacd
%{_datadir}/applications/docu_ffacd.desktop
%{_datadir}/icons/hicolor/256x256/apps/docu_ffacd.png
%{_datadir}/icons/hicolor/64x64/apps/docu_ffacd.png
%{_datadir}/icons/hicolor/32x32/apps/docu_ffacd.png
%{_datadir}/icons/hicolor/scalable/apps/docu_ffacd.svg
/usr/lib/docu_ffacd/
/usr/lib/systemd/system/docu-ffacd-sync.service
/usr/lib/systemd/system/docu-ffacd-sync.timer
/usr/lib/systemd/system/docu-ffacd-dependencias.service
/usr/lib/systemd/system/docu-ffacd-lector.service

%post
/bin/touch --no-create %{_datadir}/icons/hicolor &>/dev/null || :
# Carpetas de máquina, temporizador de sincronización e instalación de NordVPN en segundo plano.
/usr/lib/docu_ffacd/postinstalar || :

%preun
if [ $1 -eq 0 ] ; then
    /usr/lib/docu_ffacd/prequitar || :
fi

%postun
[ -d /run/systemd/system ] && systemctl daemon-reload &>/dev/null || :
if [ $1 -eq 0 ] ; then
    /bin/touch --no-create %{_datadir}/icons/hicolor &>/dev/null || :
    %{_bindir}/gtk-update-icon-cache %{_datadir}/icons/hicolor &>/dev/null || :
    %{_bindir}/update-desktop-database &>/dev/null || :
fi

%changelog
* Wed Dec 09 2026 Firma Fiscal ACD <soporte@firmafiscalacd.com> - 0.6.9-1
- Cada computadora queda asignada al analista de su archivo de conexión (sin selector de analista); las revisiones nuevas son de quien las crea; el dueño comparte la edición sin solicitud y las revisiones sin dueño se pueden asignar.

* Wed Dec 09 2026 Firma Fiscal ACD <soporte@firmafiscalacd.com> - 0.6.8-1
- El AppImage registra un temporizador de systemd del usuario para sincronizar con la app cerrada; menos avisos de consultas lentas en el registro.

* Wed Dec 09 2026 Firma Fiscal ACD <soporte@firmafiscalacd.com> - 0.6.7-1
- La base creada sin servidor se abre aunque todavía no haya archivo de conexión; el aviso muestra el error real; el registro va a la carpeta de datos del usuario (o /var/log/docu_ffacd en el servicio).

* Wed Dec 09 2026 Firma Fiscal ACD <soporte@firmafiscalacd.com> - 0.6.6-1
- Funciona sin el servidor central: crea la base local en el equipo y la integra al servidor cuando vuelve; la ventana ya no se congela al preparar la base; límites de tiempo en la red; una sola ventana por usuario.

* Tue Dec 08 2026 Firma Fiscal ACD <soporte@firmafiscalacd.com> - 0.6.5-1
- Base local SQLite cifrada con sincronización de dos vías al servidor central, bóveda cifrada de archivos, permisos y alertas entre analistas, rehidratación y cambio de contraseña.

* Mon Dec 07 2026 Firma Fiscal ACD <soporte@firmafiscalacd.com> - 0.6.3-1
- Credenciales de PostgreSQL y RustFS fuera del código: se leen de db_config.json, rustfs_config.json o variables de entorno.

* Thu Dec 03 2026 Firma Fiscal ACD <soporte@firmafiscalacd.com> - 0.6.2-1
- Sin cierres inesperados en cargas masivas de nóminas y cédulas; nóminas por Registro Patronal con botón Cargar Nóminas en Revisiones.

* Tue Nov 24 2026 Firma Fiscal ACD <soporte@firmafiscalacd.com> - 0.6.1-1
- Errores por campo en formularios, revisión aprobada por IMSS y carga flexible de cédulas y nóminas con advertencias y detección de empleados duplicados.

* Fri Nov 20 2026 Firma Fiscal ACD <soporte@firmafiscalacd.com> - 0.6.0-1
- Paquetes autosuficientes y actualizador desde GitHub Releases por tipo de instalación.

* Sat Sep 26 2026 Firma Fiscal ACD <soporte@firmafiscalacd.com> - 0.5.0-1
- Versión 0.5.0 con procesamiento concurrente y en paralelo y soporte multiplataforma.
