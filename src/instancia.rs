//! Una sola ventana de la app por usuario: un segundo arranque avisa y termina.

use std::fs::{File, OpenOptions};
use std::path::Path;
use std::sync::OnceLock;

static CANDADO: OnceLock<File> = OnceLock::new();

/// Toma el candado de instancia (bloqueo del sistema operativo: se libera solo si el proceso termina o muere).
/// Devuelve `false` si otra ventana de la app ya lo tiene.
/// Si el candado no se puede crear o bloquear por otro motivo, avisa en el log y devuelve `true`
/// para no impedir que la app abra.
pub fn tomar() -> bool {
    let dir = docu_local::perfil::data_dir();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        log::warn!("No se pudo crear el directorio para el candado de instancia: {}", e);
        return true;
    }
    match tomar_en(&dir.join("instancia.lock")) {
        Ok(Some(archivo)) => {
            let _ = CANDADO.set(archivo);
            true
        }
        Ok(None) => false,
        Err(e) => {
            log::warn!("No se pudo usar el candado de instancia: {}", e);
            true
        }
    }
}

/// `Ok(Some(archivo))` si el candado quedó tomado; `Ok(None)` si otra ventana lo tiene;
/// `Err` si el archivo no se pudo abrir o bloquear por otro motivo.
fn tomar_en(ruta: &Path) -> std::io::Result<Option<File>> {
    let archivo = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(ruta)?;
    match archivo.try_lock() {
        Ok(()) => Ok(Some(archivo)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segundo_candado_falla_mientras_el_primero_vive() {
        let ruta = std::env::temp_dir().join(format!(
            "docu_ffacd_instancia_test_{}_{}.lock",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let primero = tomar_en(&ruta).expect("abrir el candado").expect("el primer candado debe tomarse");
        let segundo = tomar_en(&ruta).expect("abrir el candado");
        assert!(segundo.is_none(), "el segundo candado no debe tomarse mientras el primero existe");
        drop(primero);
        let tercero = tomar_en(&ruta).expect("abrir el candado");
        assert!(tercero.is_some(), "tras soltar el primero, el candado debe volver a tomarse");
        drop(tercero);
        let _ = std::fs::remove_file(&ruta);
    }
}
