//! Temporales protegidos (8.4): cuando una biblioteca exige una ruta (`mupdf`, `unrar`, `calamine`, el Excel que
//! se genera antes de guardarlo), el archivo en claro va a `<perfil>/tmp/`, una carpeta solo del usuario
//! (`0700` en Unix). Solo la instancia principal de la aplicación la vacía mediante [`limpiar`] al arrancar (ya
//! tomado el candado de instancia única) y al salir; ni los ciclos de sincronización ni `--sync-once` tocan esta
//! carpeta. Nada se escribe en la carpeta temporal del sistema ni en `./output`.
//!
//! "Guardar como..." ([`guardar_como`]) es la única salida en claro a propósito: lee el temporal a memoria antes
//! de abrir el diálogo (para no depender de que el archivo siga en `tmp/` mientras el usuario elige destino) y
//! luego escribe los bytes en la ruta elegida.

use std::path::{Path, PathBuf};

use crate::file_dialog::{self, DialogResult, FiltroArchivo};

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

/// Vacía la carpeta de temporales (solo al arrancar la instancia principal y al salir). Lo que no se pueda borrar
/// (otro proceso lo tiene abierto) se intenta de nuevo la próxima vez.
pub fn limpiar() {
    docu_local::perfil::RutasPerfil::predeterminada().vaciar_tmp();
}

/// Lee el archivo generado a memoria antes de abrir el diálogo, para que la escritura en el destino no dependa
/// de que `origen` siga existiendo mientras el usuario elige dónde guardar.
fn leer_origen(origen: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(origen)
        .map_err(|e| format!("No se pudo leer el archivo generado ({}): {e}", origen.display()))
}

/// Escribe los bytes ya leídos en el destino elegido por el usuario.
fn escribir_destino(destino: &Path, contenido: &[u8]) -> Result<(), String> {
    std::fs::write(destino, contenido)
        .map_err(|e| format!("No se pudo guardar en el destino ({}): {e}", destino.display()))
}

/// Flujo completo de "Guardar como..." sin diálogo gráfico, para poder probarlo en pruebas unitarias.
fn guardar_como_con_selector<F>(origen: &Path, elegir_destino: F) -> Result<Option<PathBuf>, String>
where
    F: FnOnce(&str) -> DialogResult<PathBuf>,
{
    let contenido = leer_origen(origen)?;
    let nombre = origen
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let destino = match elegir_destino(&nombre) {
        DialogResult::Seleccionado(ruta) => ruta,
        DialogResult::Cancelado => return Ok(None),
        DialogResult::Error(msg) => return Err(msg),
    };
    escribir_destino(&destino, &contenido)?;
    Ok(Some(destino))
}

/// "Guardar como...": lee `origen` a memoria antes de abrir el diálogo, pregunta dónde guardar la copia para
/// entregar y escribe esos bytes en el destino. Devuelve la ruta elegida, o `None` si el usuario canceló. Debe
/// llamarse desde el hilo de la interfaz (los diálogos de macOS lo exigen).
pub fn guardar_como(origen: &Path, titulo: &str, filtro: (&str, &[&str])) -> Result<Option<PathBuf>, String> {
    let filtros = [FiltroArchivo {
        nombre: filtro.0,
        extensiones: filtro.1,
    }];
    guardar_como_con_selector(origen, |nombre| {
        file_dialog::save_file(titulo, nombre, None, &filtros)
    })
}

/// Filtro de Excel para [`guardar_como`].
pub const FILTRO_EXCEL: (&str, &[&str]) = ("Libro de Excel (*.xlsx)", &["xlsx"]);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guardar_como_escribe_destino_y_sugiere_nombre() {
        let dir = tempfile::tempdir().unwrap();
        let origen = dir.path().join("v1_reporte.xlsx");
        let destino = dir.path().join("entregado.xlsx");
        std::fs::write(&origen, b"bytes-excel").unwrap();

        let mut nombre_sugerido = String::new();
        let res = guardar_como_con_selector(&origen, |nombre| {
            nombre_sugerido = nombre.to_string();
            DialogResult::Seleccionado(destino.clone())
        });

        assert_eq!(nombre_sugerido, "v1_reporte.xlsx");
        assert_eq!(res.unwrap(), Some(destino.clone()));
        assert_eq!(std::fs::read(&destino).unwrap(), b"bytes-excel");
    }

    #[test]
    fn guardar_como_funciona_si_origen_se_borra_entre_lectura_y_escritura() {
        let dir = tempfile::tempdir().unwrap();
        let origen = dir.path().join("v2_reporte.xlsx");
        let destino = dir.path().join("copia_final.xlsx");
        std::fs::write(&origen, b"contenido-entregable").unwrap();

        let origen_a_borrar = origen.clone();
        let res = guardar_como_con_selector(&origen, |_| {
            // Simula que el temporal desaparece mientras el diálogo está abierto.
            std::fs::remove_file(&origen_a_borrar).unwrap();
            assert!(!origen_a_borrar.exists());
            DialogResult::Seleccionado(destino.clone())
        });

        assert_eq!(res.unwrap(), Some(destino.clone()));
        assert_eq!(std::fs::read(&destino).unwrap(), b"contenido-entregable");
    }

    #[test]
    fn guardar_como_cancelado_devuelve_none() {
        let dir = tempfile::tempdir().unwrap();
        let origen = dir.path().join("v1.xlsx");
        std::fs::write(&origen, b"datos").unwrap();

        let res = guardar_como_con_selector(&origen, |_| DialogResult::Cancelado);

        assert_eq!(res.unwrap(), None);
    }

    #[test]
    fn guardar_como_propaga_error_del_selector() {
        let dir = tempfile::tempdir().unwrap();
        let origen = dir.path().join("v1.xlsx");
        std::fs::write(&origen, b"datos").unwrap();

        let err = guardar_como_con_selector(&origen, |_| {
            DialogResult::Error("falló el selector".to_string())
        })
        .unwrap_err();

        assert_eq!(err, "falló el selector");
    }

    #[test]
    fn guardar_como_falla_si_no_se_puede_leer_origen_sin_abrir_dialogo() {
        let dir = tempfile::tempdir().unwrap();
        let origen = dir.path().join("inexistente.xlsx");
        let mut dialogo_abierto = false;

        let err = guardar_como_con_selector(&origen, |_| {
            dialogo_abierto = true;
            DialogResult::Seleccionado(dir.path().join("salida.xlsx"))
        })
        .unwrap_err();

        assert!(!dialogo_abierto);
        assert!(err.contains("No se pudo leer el archivo generado"), "error: {err}");
        assert!(err.contains(&origen.display().to_string()), "error: {err}");
    }

    #[test]
    fn guardar_como_falla_en_destino_con_error_del_destino() {
        let dir = tempfile::tempdir().unwrap();
        let origen = dir.path().join("v1.xlsx");
        std::fs::write(&origen, b"datos").unwrap();
        let destino_invalido = dir.path().join("carpeta_inexistente").join("salida.xlsx");

        let err = guardar_como_con_selector(&origen, |_| {
            DialogResult::Seleccionado(destino_invalido.clone())
        })
        .unwrap_err();

        assert!(err.contains("destino"), "error: {err}");
        assert!(err.contains(&destino_invalido.display().to_string()), "error: {err}");
    }
}
