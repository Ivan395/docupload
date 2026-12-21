//! Permisos restrictivos del sistema operativo (5.4): carpetas `0700` y archivos `0600` en Unix.
//! En Windows los datos viven en `%LOCALAPPDATA%`, que ya es privado del usuario; las ACL explícitas
//! las fija el instalador.

use std::path::Path;

/// Deja la carpeta accesible solo para el usuario actual (Unix). No falla: registra el problema.
pub fn carpeta_privada(p: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700)) {
            log::warn!("No se pudieron restringir los permisos de '{}': {}", p.display(), e);
        }
    }
    #[cfg(not(unix))]
    let _ = p;
}

/// Deja el archivo legible solo por el usuario actual (Unix). No falla: registra el problema.
pub fn archivo_privado(p: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if p.exists()
            && let Err(e) = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600)) {
                log::warn!("No se pudieron restringir los permisos de '{}': {}", p.display(), e);
            }
    }
    #[cfg(not(unix))]
    let _ = p;
}

/// Escribe un archivo nuevo con permisos `0600` desde el primer byte (Unix), de forma atómica:
/// escribe un temporal único en la misma carpeta, sincroniza a disco, cierra el handle y renombra.
pub fn escribir_privado_atomico(ruta: &Path, contenido: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(padre) = ruta.parent()
        && !padre.as_os_str().is_empty() {
            std::fs::create_dir_all(padre)?;
        }
    let nombre_base = ruta.file_name().and_then(|n| n.to_str()).unwrap_or("archivo");
    let nombre_tmp = format!(".{}.{}.tmp", nombre_base, uuid::Uuid::now_v7().simple());
    let tmp = match ruta.parent() {
        Some(padre) if !padre.as_os_str().is_empty() => padre.join(nombre_tmp),
        _ => std::path::PathBuf::from(nombre_tmp),
    };
    let escritura = (|| -> std::io::Result<()> {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut f = o.open(&tmp)?;
        f.write_all(contenido)?;
        f.sync_all()?;
        drop(f);
        Ok(())
    })();
    if let Err(e) = escritura {
        let _ = crate::fs_util::eliminar_archivo_seguro(&tmp);
        return Err(e);
    }
    crate::fs_util::renombrar_seguro(&tmp, ruta)?;
    archivo_privado(ruta);
    Ok(())
}
