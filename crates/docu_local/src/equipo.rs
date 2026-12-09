//! Analista asignado a la computadora.
//!
//! Cada computadora es de un solo analista, para todas las cuentas del sistema operativo. La asignación se
//! toma del archivo de conexión (`cred-server-remote-….json`, campo `analista` y `postgres.user`) en la primera
//! importación, y después cualquier otro analista que intente usar el equipo recibe un error. Solo un
//! administrador puede reasignarla (ver [`reasignar`]; quien llama comprueba [`es_administrador`]).
//!
//! La asignación vive en la carpeta de máquina, en `<DirMaquina.raiz>/equipo/asignacion.json`:
//! - Linux: `/var/lib/docu_ffacd/equipo`. El paquete la crea con modo `1777` (bit de sticky): la primera cuenta
//!   que la crea es la dueña del archivo y las demás no pueden modificarlo ni borrarlo.
//! - Windows: `%ProgramData%\DocUpload\equipo`, que hereda la ACL "CREATOR OWNER".
//!
//! Si esa carpeta no se puede escribir (AppImage o modo portable sin el paquete), la asignación se guarda en
//! `<RutasPerfil.raiz>/equipo_asignado.json`, del perfil de la cuenta.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::maquina::DirMaquina;
use crate::perfil::RutasPerfil;
use crate::{Error, Resultado};

/// Quién tiene asignada la computadora.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Asignacion {
    /// Usuario de PostgreSQL del analista (`postgres.user` del archivo de conexión).
    pub usuario: String,
    /// Nombre del analista.
    pub analista: String,
    /// Fecha RFC 3339 (UTC) de la asignación.
    pub asignado_at: String,
    /// Cuenta del sistema que hizo la asignación (USER o USERNAME).
    #[serde(default)]
    pub cuenta: String,
}

/// Dónde se guarda la asignación: en la máquina y en el perfil (respaldo).
#[derive(Debug, Clone)]
pub struct LugaresAsignacion {
    pub maquina: PathBuf,
    pub perfil: PathBuf,
}

impl LugaresAsignacion {
    pub fn new(dir: &DirMaquina, rutas: &RutasPerfil) -> Self {
        LugaresAsignacion { maquina: dir.raiz.join("equipo").join("asignacion.json"), perfil: rutas.raiz.join("equipo_asignado.json") }
    }

    /// Los de este equipo y este perfil (carpeta de máquina y datos de la cuenta predeterminadas).
    pub fn predeterminados() -> Self {
        Self::new(&DirMaquina::predeterminada(), &RutasPerfil::predeterminada())
    }
}

/// Lee la asignación: primero la de la máquina; si no existe, la del perfil. Si no hay ninguna, `Ok(None)`.
/// Un archivo que no se puede interpretar es un error (no se asigna sobre él).
pub fn leer(l: &LugaresAsignacion) -> Resultado<Option<Asignacion>> {
    for ruta in [&l.maquina, &l.perfil] {
        if let Some(a) = leer_archivo(ruta)? {
            return Ok(Some(a));
        }
    }
    Ok(None)
}

fn leer_archivo(ruta: &Path) -> Resultado<Option<Asignacion>> {
    let bytes = match std::fs::read(ruta) {
        Ok(b) => b,
        // Sin archivo, o con una carpeta padre que no es carpeta: no hay asignación en ese lugar.
        Err(_) if !ruta.exists() => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|e| Error::otro(format!("asignación del equipo ilegible ({}): {e}", ruta.display())))
}

/// ¿La asignación es de esta persona? Con usuario de PostgreSQL en ambos lados, se comparan los usuarios
/// (sin distinguir mayúsculas ASCII). Si falta alguno, se comparan los nombres normalizados.
pub fn misma_persona(a: &Asignacion, usuario: &str, analista: &str) -> bool {
    let (u, ua) = (usuario.trim(), a.usuario.trim());
    if !u.is_empty() && !ua.is_empty() {
        return u.eq_ignore_ascii_case(ua);
    }
    normalizar_nombre(&a.analista) == normalizar_nombre(analista)
}

/// Recorta, colapsa los espacios internos a uno y pasa a mayúsculas.
fn normalizar_nombre(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_uppercase()
}

/// Mensaje para quien intenta usar una computadora asignada a otro analista.
pub fn mensaje_ajena(a: &Asignacion) -> String {
    format!(
        "Esta computadora está asignada a «{}». Cada computadora es de un solo analista y no se puede prestar.\n\nSi la computadora cambió de dueño, un administrador debe reasignarla con:\ndocu_ffacd --asignar-equipo <archivo de conexión>",
        a.analista
    )
}

/// Comprueba que la computadora sea de este analista; si aún no tiene dueño, la asigna.
pub fn verificar_o_asignar(l: &LugaresAsignacion, usuario: &str, analista: &str) -> Resultado<Asignacion> {
    if let Some(a) = leer(l)? {
        return comprobar(a, usuario, analista);
    }
    let nueva = nueva_asignacion(usuario, analista);
    let bytes = serializar(&nueva)?;
    match crear_nuevo(&l.maquina, &bytes) {
        Ok(()) => {
            log::info!("Computadora asignada a «{}» en {}.", nueva.analista, l.maquina.display());
            Ok(nueva)
        }
        // Otra cuenta la asignó en el mismo momento: se aplican las reglas a lo que quedó.
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => match leer(l)? {
            Some(a) => comprobar(a, usuario, analista),
            None => Err(e.into()),
        },
        Err(e) => {
            log::warn!("No se pudo guardar la asignación en {} ({e}); se guarda en el perfil.", l.maquina.display());
            match crear_nuevo(&l.perfil, &bytes) {
                Ok(()) => {
                    log::info!("Computadora asignada a «{}» en {}.", nueva.analista, l.perfil.display());
                    Ok(nueva)
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => match leer(l)? {
                    Some(a) => comprobar(a, usuario, analista),
                    None => Err(e.into()),
                },
                Err(e) => Err(e.into()),
            }
        }
    }
}

fn comprobar(a: Asignacion, usuario: &str, analista: &str) -> Resultado<Asignacion> {
    if misma_persona(&a, usuario, analista) { Ok(a) } else { Err(Error::otro(mensaje_ajena(&a))) }
}

/// Reasigna la computadora al analista indicado. Solo administradores (lo comprueba quien llama).
/// Escribe el archivo de la máquina de forma atómica y borra el del perfil si existe.
pub fn reasignar(l: &LugaresAsignacion, usuario: &str, analista: &str) -> Resultado<Asignacion> {
    let nueva = nueva_asignacion(usuario, analista);
    escribir_atomico(&l.maquina, &serializar(&nueva)?)?;
    let _ = std::fs::remove_file(&l.perfil);
    log::info!("Computadora reasignada a «{}» en {}.", nueva.analista, l.maquina.display());
    Ok(nueva)
}

fn nueva_asignacion(usuario: &str, analista: &str) -> Asignacion {
    Asignacion {
        usuario: usuario.trim().to_string(),
        analista: analista.trim().to_string(),
        asignado_at: chrono::Utc::now().to_rfc3339(),
        cuenta: std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_default(),
    }
}

fn serializar(a: &Asignacion) -> Resultado<Vec<u8>> {
    serde_json::to_vec_pretty(a).map_err(|e| Error::otro(format!("no se pudo escribir la asignación del equipo: {e}")))
}

/// Crea el archivo solo si no existe (crea su carpeta). Si la escritura falla, no deja un archivo vacío.
fn crear_nuevo(ruta: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(carpeta) = ruta.parent() {
        // En Windows, crear una carpeta donde hay un archivo da AlreadyExists: no debe confundirse con "otra cuenta
        // ya creó la asignación" (eso solo lo indica `create_new`), sino caer al perfil.
        std::fs::create_dir_all(carpeta).map_err(std::io::Error::other)?;
    }
    let mut archivo = std::fs::OpenOptions::new().write(true).create_new(true).open(ruta)?;
    if let Err(e) = archivo.write_all(bytes) {
        drop(archivo);
        let _ = std::fs::remove_file(ruta);
        return Err(e);
    }
    Ok(())
}

/// Reemplaza el archivo por uno nuevo: escribe un temporal en la misma carpeta y lo renombra.
fn escribir_atomico(ruta: &Path, bytes: &[u8]) -> Resultado<()> {
    let carpeta = ruta.parent().ok_or_else(|| Error::otro(format!("ruta sin carpeta: {}", ruta.display())))?;
    std::fs::create_dir_all(carpeta)?;
    let tmp = carpeta.join(format!(".asignacion-{}.tmp", std::process::id()));
    let r = std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, ruta));
    if let Err(e) = r {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

/// ¿El proceso corre como administrador? Unix: root. Windows: token elevado.
#[cfg(unix)]
pub fn es_administrador() -> bool {
    // SAFETY: geteuid no recibe punteros ni tiene precondiciones.
    unsafe { libc::geteuid() == 0 }
}

/// ¿El proceso corre como administrador? Unix: root. Windows: token elevado.
#[cfg(windows)]
pub fn es_administrador() -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: GetCurrentProcess devuelve un pseudo-handle que no se cierra; OpenProcessToken escribe en `token`.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return false;
    }
    let mut elevacion = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut devuelto: u32 = 0;
    // SAFETY: `token` es un handle válido abierto arriba; el búfer tiene el tamaño de TOKEN_ELEVATION.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            (&mut elevacion as *mut TOKEN_ELEVATION).cast(),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut devuelto,
        )
    };
    // SAFETY: cierra el handle que abrió OpenProcessToken, que no se usa después.
    unsafe {
        CloseHandle(token);
    }
    ok != 0 && elevacion.TokenIsElevated != 0
}

/// ¿El proceso corre como administrador? En otros sistemas, no.
#[cfg(not(any(unix, windows)))]
pub fn es_administrador() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lugares(tmp: &Path) -> LugaresAsignacion {
        LugaresAsignacion { maquina: tmp.join("maq/equipo/asignacion.json"), perfil: tmp.join("perfil/equipo_asignado.json") }
    }

    #[test]
    fn primera_asignacion_y_comprobaciones() {
        let tmp = tempfile::tempdir().unwrap();
        let l = lugares(tmp.path());
        let a = verificar_o_asignar(&l, "analista_ana", "Ana").unwrap();
        assert_eq!(a.usuario, "analista_ana");
        assert!(l.maquina.is_file(), "la asignación queda en la máquina");
        assert!(verificar_o_asignar(&l, "ANALISTA_ANA ", "ana").is_ok());
        let err = verificar_o_asignar(&l, "analista_luis", "Luis").unwrap_err().to_string();
        assert!(err.contains('«') && err.contains("Ana"), "{err}");
    }

    #[test]
    fn misma_persona_por_nombre_sin_usuario() {
        let a = Asignacion { usuario: String::new(), analista: "ANA LÓPEZ".into(), asignado_at: String::new(), cuenta: String::new() };
        assert!(misma_persona(&a, "", "  ana   lópez "));
        assert!(!misma_persona(&a, "", "Ana Lopez"), "los acentos cuentan");
    }

    #[test]
    fn cae_al_perfil_si_la_maquina_no_se_puede_escribir() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("bloqueo"), b"x").unwrap();
        let l = LugaresAsignacion { maquina: tmp.path().join("bloqueo/equipo/asignacion.json"), perfil: tmp.path().join("perfil/equipo_asignado.json") };
        verificar_o_asignar(&l, "analista_ana", "Ana").unwrap();
        assert!(!l.maquina.exists());
        assert!(l.perfil.is_file());
        assert_eq!(leer(&l).unwrap().unwrap().analista, "Ana");
    }

    #[test]
    fn reasignar_reemplaza_y_borra_el_perfil() {
        let tmp = tempfile::tempdir().unwrap();
        let l = lugares(tmp.path());
        verificar_o_asignar(&l, "analista_ana", "Ana").unwrap();
        std::fs::create_dir_all(l.perfil.parent().unwrap()).unwrap();
        std::fs::write(&l.perfil, b"{}").unwrap();
        reasignar(&l, "analista_luis", "Luis").unwrap();
        assert!(!l.perfil.exists());
        assert!(verificar_o_asignar(&l, "analista_luis", "Luis").is_ok());
        assert!(verificar_o_asignar(&l, "analista_ana", "Ana").is_err());
    }
}
