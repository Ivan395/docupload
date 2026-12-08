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
        if p.exists() {
            if let Err(e) = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600)) {
                log::warn!("No se pudieron restringir los permisos de '{}': {}", p.display(), e);
            }
        }
    }
    #[cfg(not(unix))]
    let _ = p;
}

/// Escribe un archivo nuevo con permisos `0600` desde el primer byte (Unix), de forma atómica:
/// escribe `<ruta>.tmp`, sincroniza a disco y renombra.
pub fn escribir_privado_atomico(ruta: &Path, contenido: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(padre) = ruta.parent() {
        if !padre.as_os_str().is_empty() {
            std::fs::create_dir_all(padre)?;
        }
    }
    let tmp = ruta.with_extension(format!(
        "{}.tmp",
        ruta.extension().and_then(|e| e.to_str()).unwrap_or("")
    ));
    {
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
    }
    std::fs::rename(&tmp, ruta)?;
    archivo_privado(ruta);
    Ok(())
}
