//! Sincronización horaria con la app cerrada, para la versión AppImage (Linux).
//!
//! Los paquetes RPM y DEB instalan un temporizador de sistema (`docu-ffacd-sync.timer`) que ejecuta
//! `--sync-once --todos-los-perfiles`. El AppImage no instala nada, así que con la app cerrada no había
//! sincronización. Al abrirse, este módulo registra en `systemd --user` un servicio y un temporizador que
//! ejecutan `docu_ffacd --sync-once` del propio AppImage. El temporizador revisa cada 15 minutos y la app decide
//! si ya toca sincronizar según su intervalo (60 minutos por defecto).
//!
//! Si el equipo tiene el paquete instalado (temporizador de sistema), se retira el registro de usuario para no
//! sincronizar dos veces. Si el binario no viene de un AppImage (desarrollo o paquete), no hace nada.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const SERVICIO: &str = "docu-ffacd-sync.service";
const TEMPORIZADOR: &str = "docu-ffacd-sync.timer";
const TEMPORIZADORES_SISTEMA: [&str; 2] = [
    "/usr/lib/systemd/system/docu-ffacd-sync.timer",
    "/etc/systemd/system/docu-ffacd-sync.timer",
];

/// Qué hizo el registro en esta apertura.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Accion {
    /// Se escribieron o habilitaron los archivos de usuario.
    Registrado,
    /// El paquete instalado trae su propio temporizador; se retiró el de usuario.
    QuitadoPorServicioDelSistema,
    /// Ya estaba al día, o no aplica (desarrollo, paquete sin AppImage).
    NadaQueHacer,
}

/// Registra la sincronización de usuario en un hilo aparte para no retrasar el arranque de la ventana.
pub fn registrar_en_segundo_plano() {
    let _ = std::thread::Builder::new()
        .name("sync-usuario".into())
        .spawn(|| match registrar() {
            Ok(Accion::Registrado) => log::info!("Sincronización de usuario registrada en systemd (AppImage)."),
            Ok(Accion::QuitadoPorServicioDelSistema) => {
                log::info!("Sincronización de usuario retirada: el paquete instalado ya sincroniza por su temporizador.")
            }
            Ok(Accion::NadaQueHacer) => {}
            Err(e) => log::warn!("No se pudo registrar la sincronización de usuario: {e}"),
        });
}

fn registrar() -> Result<Accion, String> {
    let carpeta = carpeta_units_usuario();

    if TEMPORIZADORES_SISTEMA.iter().any(|p| Path::new(p).exists()) {
        let existentes: Vec<PathBuf> = carpeta
            .as_ref()
            .map(|d| vec![d.join(SERVICIO), d.join(TEMPORIZADOR)])
            .unwrap_or_default()
            .into_iter()
            .filter(|p| p.exists())
            .collect();
        if existentes.is_empty() {
            return Ok(Accion::NadaQueHacer);
        }
        systemctl(&["disable", "--now", TEMPORIZADOR])?;
        for p in &existentes {
            fs::remove_file(p).map_err(|e| format!("No se pudo borrar {}: {e}", p.display()))?;
        }
        systemctl(&["daemon-reload"])?;
        return Ok(Accion::QuitadoPorServicioDelSistema);
    }

    let appimage = match std::env::var_os("APPIMAGE") {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => return Ok(Accion::NadaQueHacer),
    };
    if !appimage.exists() {
        return Ok(Accion::NadaQueHacer);
    }

    let carpeta = carpeta.ok_or("no se encontró la carpeta de configuración (XDG_CONFIG_HOME o HOME)")?;
    let cambio_servicio = escribir_si_cambia(&carpeta.join(SERVICIO), &contenido_servicio(&appimage))
        .map_err(|e| format!("No se pudo escribir {SERVICIO}: {e}"))?;
    let cambio_temporizador = escribir_si_cambia(&carpeta.join(TEMPORIZADOR), contenido_temporizador())
        .map_err(|e| format!("No se pudo escribir {TEMPORIZADOR}: {e}"))?;

    let habilitado = systemctl(&["is-enabled", TEMPORIZADOR])
        .map(|salida| salida.trim() == "enabled")
        .unwrap_or(false);
    if !(cambio_servicio || cambio_temporizador || !habilitado) {
        return Ok(Accion::NadaQueHacer);
    }

    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", "--now", TEMPORIZADOR])?;
    Ok(Accion::Registrado)
}

/// Carpeta de las unidades de usuario: `$XDG_CONFIG_HOME/systemd/user` o `$HOME/.config/systemd/user`.
fn carpeta_units_usuario() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".config"))
        })?;
    Some(config.join("systemd").join("user"))
}

/// Ejecuta `systemctl --user` con los argumentos dados. Devuelve la salida estándar o, si falla, la de error.
fn systemctl(args: &[&str]) -> Result<String, String> {
    let salida = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .output()
        .map_err(|e| format!("No se pudo ejecutar systemctl: {e}"))?;
    if salida.status.success() {
        return Ok(String::from_utf8_lossy(&salida.stdout).into_owned());
    }
    let error = String::from_utf8_lossy(&salida.stderr).trim().to_string();
    if error.is_empty() {
        Err(format!("systemctl --user {} terminó con {}", args.join(" "), salida.status))
    } else {
        Err(error)
    }
}

/// Entrecomilla una ruta para `ExecStart` de systemd (escapa `\`, `"` y `%`).
fn entrecomillar(ruta: &Path) -> String {
    let mut salida = String::from("\"");
    for c in ruta.to_string_lossy().chars() {
        match c {
            '\\' => salida.push_str("\\\\"),
            '"' => salida.push_str("\\\""),
            '%' => salida.push_str("%%"),
            otro => salida.push(otro),
        }
    }
    salida.push('"');
    salida
}

/// Contenido del servicio de usuario que ejecuta `--sync-once` del AppImage indicado.
fn contenido_servicio(exe: &Path) -> String {
    format!(
        "# Lo escribe DocUpload (AppImage) al abrirse; se reescribe si el AppImage cambia de lugar.\n\
[Unit]\n\
Description=DocUpload: sincronización con el servidor central (usuario)\n\
Wants=network-online.target\n\
After=network-online.target\n\
\n\
[Service]\n\
Type=oneshot\n\
ExecStart={} --sync-once\n\
Nice=10\n\
IOSchedulingClass=idle\n\
TimeoutStartSec=50min\n",
        entrecomillar(exe)
    )
}

/// Contenido del temporizador de usuario: revisa cada 15 minutos; la app decide según su intervalo.
fn contenido_temporizador() -> &'static str {
    "# Lo escribe DocUpload (AppImage). Revisa cada 15 minutos si ya toca sincronizar: la frecuencia real la decide\n\
# el intervalo de la app (60 minutos por defecto; se cambia con «--intervalo-sync <minutos>»).\n\
[Unit]\n\
Description=DocUpload: revisión de la sincronización con el servidor central (usuario)\n\
\n\
[Timer]\n\
OnCalendar=*:0/15\n\
RandomizedDelaySec=60\n\
# Si el equipo estaba apagado, revisa al encender.\n\
Persistent=true\n\
\n\
[Install]\n\
WantedBy=timers.target\n"
}

/// Escribe `contenido` en `ruta` solo si es distinto de lo que hay en disco. Devuelve `true` si escribió.
fn escribir_si_cambia(ruta: &Path, contenido: &str) -> std::io::Result<bool> {
    if fs::read_to_string(ruta).is_ok_and(|actual| actual == contenido) {
        return Ok(false);
    }
    if let Some(padre) = ruta.parent() {
        fs::create_dir_all(padre)?;
    }
    fs::write(ruta, contenido)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entrecomillar_escapa_espacio_porcentaje_y_comillas() {
        let ruta = Path::new(r##"/home/u/Mi App/doc%u"x\y.AppImage"##);
        assert_eq!(entrecomillar(ruta), r##""/home/u/Mi App/doc%%u\"x\\y.AppImage""##);
    }

    #[test]
    fn servicio_sincroniza_un_perfil_y_no_todos() {
        let contenido = contenido_servicio(Path::new("/opt/DocUpload.AppImage"));
        assert!(contenido.contains("ExecStart=\"/opt/DocUpload.AppImage\" --sync-once\n"));
        assert!(!contenido.contains("--todos-los-perfiles"));
    }

    #[test]
    fn temporizador_revisa_cada_15_minutos_y_al_encender() {
        let contenido = contenido_temporizador();
        assert!(contenido.contains("OnCalendar=*:0/15"));
        assert!(contenido.contains("Persistent=true"));
    }

    #[test]
    fn escribir_si_cambia_solo_escribe_cuando_el_contenido_cambia() {
        let dir = tempfile::tempdir().expect("carpeta temporal");
        let ruta = dir.path().join("x.timer");
        assert!(escribir_si_cambia(&ruta, "uno").unwrap());
        assert!(!escribir_si_cambia(&ruta, "uno").unwrap());
        assert!(escribir_si_cambia(&ruta, "dos").unwrap());
        assert_eq!(fs::read_to_string(&ruta).unwrap(), "dos");
    }
}
