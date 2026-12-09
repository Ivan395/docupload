//! Ubicación de los archivos de configuración locales de la app.
//!
//! La app ya no se conecta a PostgreSQL (sección 4): la conexión al servidor central vive cifrada en el perfil
//! (`docu_local::config`) y los archivos van a la bóveda cifrada. Esta ruta solo sirve para encontrar la preferencia
//! del analista, que sigue junto al antiguo `db_config.json`.

use std::env;
use std::path::PathBuf;

/// Nombre del antiguo archivo de conexión a PostgreSQL; marca la carpeta de configuración.
pub const DEFAULT_CONFIG_FILENAME: &str = "db_config.json";

/// Resolución de la carpeta de configuración (se conserva el nombre por compatibilidad).
pub struct DbConfig;

impl DbConfig {
    /// Ruta de `db_config.json`. Orden: variable `DB_CONFIG_PATH`; `./db_config.json` si existe (desarrollo);
    /// junto al ejecutable si existe (portable); y, en otro caso, el directorio de configuración por usuario
    /// (`crate::paths::config_dir()`), que se crea si no existe.
    pub fn resolve_config_path() -> PathBuf {
        if let Ok(custom_path) = env::var("DB_CONFIG_PATH") {
            let p = PathBuf::from(custom_path.trim());
            if !p.as_os_str().is_empty() {
                return p;
            }
        }
        let current_dir_file = PathBuf::from(DEFAULT_CONFIG_FILENAME);
        if current_dir_file.exists() {
            return current_dir_file;
        }
        if let Ok(exe_path) = env::current_exe() {
            if let Some(parent) = exe_path.parent() {
                let exe_sibling = parent.join(DEFAULT_CONFIG_FILENAME);
                if exe_sibling.exists() {
                    return exe_sibling;
                }
            }
        }
        let user_dir = crate::paths::config_dir();
        let _ = crate::paths::ensure_dir(&user_dir);
        user_dir.join(DEFAULT_CONFIG_FILENAME)
    }
}

pub fn get_active_config_path() -> PathBuf {
    DbConfig::resolve_config_path()
}
