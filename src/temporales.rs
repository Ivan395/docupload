//! Temporales protegidos (8.4): cuando una biblioteca exige una ruta (`mupdf`, `unrar`, `calamine`, el Excel que
//! se genera antes de guardarlo), el archivo en claro va a `<perfil>/tmp/`, una carpeta solo del usuario
//! (`0700` en Unix) que se vacía al arrancar y al salir. Nada se escribe en la carpeta temporal del sistema ni en
//! `./output`.
//!
//! "Guardar como..." ([`guardar_como`]) es la única salida en claro a propósito: la copia para entregar va a donde
//! el usuario elija.

use std::path::{Path, PathBuf};

/// Carpeta de temporales del perfil (se crea si falta).
pub fn dir() -> PathBuf {
    let d = docu_local::perfil::RutasPerfil::predeterminada().tmp();
    if !d.exists() {
        if let Err(e) = std::fs::create_dir_all(&d) {
            log::warn!("No se pudo crear la carpeta de temporales {}: {e}", d.display());
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700));
    }
    d
}

/// Subcarpeta con nombre dentro de los temporales (se crea si falta).
pub fn subdir(nombre: &str) -> PathBuf {
    let d = dir().join(nombre);
    let _ = std::fs::create_dir_all(&d);
    d
}

/// Carpeta temporal propia, que se borra al soltarla.
pub fn carpeta(prefijo: &str) -> std::io::Result<tempfile::TempDir> {
    tempfile::Builder::new().prefix(prefijo).tempdir_in(dir())
}

/// Archivo temporal propio, que se borra al soltarlo.
pub fn archivo() -> std::io::Result<tempfile::NamedTempFile> {
    tempfile::NamedTempFile::new_in(dir())
}

/// Vacía la carpeta de temporales (al arrancar y al salir). Lo que no se pueda borrar (otro proceso lo tiene
/// abierto) se intenta de nuevo la próxima vez.
pub fn limpiar() {
    let d = docu_local::perfil::RutasPerfil::predeterminada().tmp();
    let Ok(entradas) = std::fs::read_dir(&d) else { return };
    for e in entradas.flatten() {
        let p = e.path();
        let r = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
        if let Err(err) = r {
            log::debug!("No se pudo borrar el temporal {}: {err}", p.display());
        }
    }
}

/// "Guardar como...": pregunta dónde guardar la copia para entregar de `origen` y la copia ahí. Devuelve la ruta
/// elegida, o `None` si el usuario canceló. Debe llamarse desde el hilo de la interfaz (los diálogos de macOS lo
/// exigen).
pub fn guardar_como(origen: &Path, titulo: &str, filtro: (&str, &[&str])) -> Result<Option<PathBuf>, String> {
    let nombre = origen.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let Some(destino) = rfd::FileDialog::new()
        .set_title(titulo)
        .set_file_name(&nombre)
        .add_filter(filtro.0, filtro.1)
        .save_file()
    else {
        return Ok(None);
    };
    std::fs::copy(origen, &destino).map_err(|e| format!("No se pudo guardar en {}: {e}", destino.display()))?;
    Ok(Some(destino))
}

/// Filtro de Excel para [`guardar_como`].
pub const FILTRO_EXCEL: (&str, &[&str]) = ("Libro de Excel (*.xlsx)", &["xlsx"]);
