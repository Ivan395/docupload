//! Archivo de conexión al servidor central (`conexion_docu_<analista>.json`).
//!
//! El administrador lo genera por analista con `scripts/servidor/nuevo_analista.sh` y lo entrega por un
//! canal privado: las credenciales nunca viajan dentro del instalador, que es público. Al importarlo se
//! escriben `db_config.json` (PostgreSQL) y `rustfs_config.json` (RustFS) en la carpeta de configuración
//! del usuario, con permisos solo para él.
//!
//! Formas de importarlo:
//! - El instalador de Windows ejecuta `docu_ffacd --importar-conexion <archivo>` como el usuario que instala.
//! - En el primer arranque, si aún no hay `db_config.json`, la app lo busca en las carpetas habituales
//!   (`buscar_archivo_conexion`) y, si no lo encuentra, ofrece seleccionarlo.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::db::config::DbConfig;

/// Valor del campo `formato` que identifica el archivo.
pub const FORMATO: &str = "docupload-conexion";
/// Versión del formato que entiende esta app.
pub const VERSION_FORMATO: u32 = 1;
/// Prefijo del nombre del archivo; se buscan `conexion_docu*.json`.
pub const PREFIJO_ARCHIVO: &str = "conexion_docu";
/// Argumento de línea de comandos que usa el instalador.
pub const ARG_IMPORTAR: &str = "--importar-conexion";

#[derive(Debug, Clone, Deserialize)]
pub struct ArchivoConexion {
    pub formato: String,
    pub version: u32,
    #[serde(default)]
    pub analista: String,
    pub postgres: PostgresConexion,
    pub rustfs: RustfsConexionArchivo,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PostgresConexion {
    pub host: String,
    #[serde(default = "puerto_postgres")]
    pub port: u16,
    pub database: String,
    pub user: String,
    pub password: String,
    #[serde(default = "ssl_mode_predeterminado")]
    pub ssl_mode: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RustfsConexionArchivo {
    pub endpoint: String,
    pub access_key: String,
    pub secret_key: String,
}

fn puerto_postgres() -> u16 {
    5432
}

fn ssl_mode_predeterminado() -> String {
    "disable".to_string()
}

/// Archivos escritos por una importación.
#[derive(Debug, Clone)]
pub struct ResultadoImportacion {
    pub analista: String,
    pub db_config: PathBuf,
    pub rustfs_config: PathBuf,
}

/// Interpreta y valida el contenido de un archivo de conexión.
pub fn leer_archivo_conexion(texto: &str) -> Result<ArchivoConexion, String> {
    let a: ArchivoConexion = serde_json::from_str(texto)
        .map_err(|e| format!("El archivo de conexión no es válido: {}", e))?;
    if a.formato != FORMATO {
        return Err(format!(
            "El archivo no es un archivo de conexión de DocUpload (formato '{}').",
            a.formato
        ));
    }
    if a.version > VERSION_FORMATO {
        return Err(format!(
            "El archivo de conexión es de una versión más nueva ({}). Actualiza la aplicación.",
            a.version
        ));
    }
    let vacios: Vec<&str> = [
        ("postgres.host", a.postgres.host.as_str()),
        ("postgres.database", a.postgres.database.as_str()),
        ("postgres.user", a.postgres.user.as_str()),
        ("postgres.password", a.postgres.password.as_str()),
        ("rustfs.endpoint", a.rustfs.endpoint.as_str()),
        ("rustfs.access_key", a.rustfs.access_key.as_str()),
        ("rustfs.secret_key", a.rustfs.secret_key.as_str()),
    ]
    .into_iter()
    .filter(|(_, v)| v.trim().is_empty())
    .map(|(k, _)| k)
    .collect();
    if !vacios.is_empty() {
        return Err(format!("Faltan datos en el archivo de conexión: {}.", vacios.join(", ")));
    }
    Ok(a)
}

/// Escribe un archivo que solo puede leer el usuario actual (en Windows, `%APPDATA%` ya es privado).
fn escribir_privado(ruta: &Path, contenido: &str) -> Result<(), String> {
    if let Some(padre) = ruta.parent() {
        if !padre.as_os_str().is_empty() {
            fs::create_dir_all(padre)
                .map_err(|e| format!("No se pudo crear la carpeta '{}': {}", padre.display(), e))?;
        }
    }
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(ruta)
            .map_err(|e| format!("No se pudo escribir '{}': {}", ruta.display(), e))?;
        // Si el archivo ya existía, `mode` no aplica: se corrigen los permisos.
        let _ = fs::set_permissions(ruta, fs::Permissions::from_mode(0o600));
        f.write_all(contenido.as_bytes())
            .map_err(|e| format!("No se pudo escribir '{}': {}", ruta.display(), e))?;
    }
    #[cfg(not(unix))]
    {
        fs::write(ruta, contenido)
            .map_err(|e| format!("No se pudo escribir '{}': {}", ruta.display(), e))?;
    }
    Ok(())
}

/// Escribe `db_config.json` y `rustfs_config.json` a partir de un archivo de conexión ya validado.
pub fn aplicar_conexion(a: &ArchivoConexion, ruta_db_config: &Path) -> Result<ResultadoImportacion, String> {
    let db = DbConfig {
        host: a.postgres.host.trim().to_string(),
        port: a.postgres.port,
        database: a.postgres.database.trim().to_string(),
        user: a.postgres.user.trim().to_string(),
        password: a.postgres.password.clone(),
        ssl_mode: a.postgres.ssl_mode.trim().to_string(),
        connection_url: String::new(),
        ssl_verify: false,
    };
    let json_db = serde_json::to_string_pretty(&db)
        .map_err(|e| format!("Error preparando db_config.json: {}", e))?;
    escribir_privado(ruta_db_config, &json_db)?;

    let ruta_rustfs = ruta_db_config
        .parent()
        .map(|p| p.join(crate::rustfs::RUSTFS_CONFIG_FILENAME))
        .unwrap_or_else(|| PathBuf::from(crate::rustfs::RUSTFS_CONFIG_FILENAME));
    let json_rustfs = serde_json::to_string_pretty(&serde_json::json!({
        "endpoint": a.rustfs.endpoint.trim(),
        "access_key": a.rustfs.access_key.trim(),
        "secret_key": a.rustfs.secret_key.trim(),
    }))
    .map_err(|e| format!("Error preparando rustfs_config.json: {}", e))?;
    escribir_privado(&ruta_rustfs, &json_rustfs)?;

    Ok(ResultadoImportacion {
        analista: a.analista.clone(),
        db_config: ruta_db_config.to_path_buf(),
        rustfs_config: ruta_rustfs,
    })
}

/// Importa un archivo de conexión en la carpeta de configuración que usa la app.
pub fn importar_conexion(origen: &Path) -> Result<ResultadoImportacion, String> {
    let texto = fs::read_to_string(origen)
        .map_err(|e| format!("No se pudo leer '{}': {}", origen.display(), e))?;
    let archivo = leer_archivo_conexion(&texto)?;
    let destino = DbConfig::resolve_config_path();
    let r = aplicar_conexion(&archivo, &destino)?;
    log::info!(
        "Archivo de conexión '{}' importado (analista '{}'): {} y {}",
        origen.display(),
        r.analista,
        r.db_config.display(),
        r.rustfs_config.display()
    );
    Ok(r)
}

fn es_nombre_de_conexion(nombre: &str) -> bool {
    let n = nombre.to_lowercase();
    n.starts_with(PREFIJO_ARCHIVO) && n.ends_with(".json")
}

/// Carpetas donde se busca el archivo de conexión en el primer arranque.
fn carpetas_de_busqueda() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(p) = exe.parent() {
            v.push(p.to_path_buf());
        }
    }
    v.push(crate::paths::config_dir());
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|h| !h.is_empty())
        .map(PathBuf::from);
    if let Some(h) = home {
        for sub in ["Downloads", "Descargas", "Desktop", "Escritorio", "Documents", "Documentos"] {
            v.push(h.join(sub));
        }
        v.push(h);
    }
    v
}

/// El archivo `conexion_docu*.json` más reciente en `carpetas`, si hay alguno.
fn buscar_en(carpetas: &[PathBuf]) -> Option<PathBuf> {
    let mut mejor: Option<(std::time::SystemTime, PathBuf)> = None;
    for carpeta in carpetas {
        let Ok(entradas) = fs::read_dir(carpeta) else { continue };
        for e in entradas.flatten() {
            let nombre = e.file_name().to_string_lossy().to_string();
            if !es_nombre_de_conexion(&nombre) {
                continue;
            }
            let Ok(meta) = e.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            let fecha = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            if mejor.as_ref().map_or(true, |(f, _)| fecha > *f) {
                mejor = Some((fecha, e.path()));
            }
        }
    }
    mejor.map(|(_, p)| p)
}

/// Busca el archivo de conexión en las carpetas habituales del usuario.
pub fn buscar_archivo_conexion() -> Option<PathBuf> {
    buscar_en(&carpetas_de_busqueda())
}

/// Modo de línea de comandos: `docu_ffacd --importar-conexion <archivo>`.
/// Devuelve `Some(código de salida)` si se pidió la importación; `None` si la app debe arrancar normal.
pub fn ejecutar_desde_argumentos(args: &[String]) -> Option<i32> {
    let pos = args.iter().position(|a| a == ARG_IMPORTAR)?;
    let Some(ruta) = args.get(pos + 1) else {
        eprintln!("Uso: docu_ffacd {} <archivo conexion_docu_*.json>", ARG_IMPORTAR);
        return Some(2);
    };
    match importar_conexion(Path::new(ruta)) {
        Ok(r) => {
            println!(
                "Conexión configurada para '{}':\n  {}\n  {}",
                r.analista,
                r.db_config.display(),
                r.rustfs_config.display()
            );
            Some(0)
        }
        Err(e) => {
            log::error!("No se pudo importar el archivo de conexión: {}", e);
            eprintln!("{}", e);
            Some(1)
        }
    }
}

/// Primer arranque: si aún no hay `db_config.json`, importa el archivo de conexión que encuentre o
/// pide al usuario seleccionarlo. Si el usuario cancela, la app sigue con la configuración local.
pub fn preparar_conexion_inicial() {
    let destino = DbConfig::resolve_config_path();
    if destino.exists() {
        return;
    }
    if let Some(encontrado) = buscar_archivo_conexion() {
        match importar_conexion(&encontrado) {
            Ok(_) => return,
            Err(e) => log::warn!("No se pudo importar '{}': {}", encontrado.display(), e),
        }
    }

    let quiere = rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Info)
        .set_title("Conexión al servidor")
        .set_description(
            "No se encontró la configuración de conexión al servidor.\n\n\
             Si el administrador te entregó un archivo conexion_docu_….json, selecciónalo ahora.\n\
             Si eliges «No», la aplicación usará el PostgreSQL y el RustFS locales de este equipo.",
        )
        .set_buttons(rfd::MessageButtons::YesNo)
        .show();
    if quiere != rfd::MessageDialogResult::Yes {
        return;
    }
    let Some(ruta) = rfd::FileDialog::new()
        .set_title("Archivo de conexión")
        .add_filter("Archivo de conexión", &["json"])
        .pick_file()
    else {
        return;
    };
    let (nivel, texto) = match importar_conexion(&ruta) {
        Ok(r) => (
            rfd::MessageLevel::Info,
            format!("Conexión configurada para «{}».", r.analista),
        ),
        Err(e) => (rfd::MessageLevel::Error, e),
    };
    rfd::MessageDialog::new()
        .set_level(nivel)
        .set_title("Conexión al servidor")
        .set_description(texto)
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

#[cfg(test)]
mod tests {
    use super::*;

    const EJEMPLO: &str = r#"{
        "formato": "docupload-conexion",
        "version": 1,
        "analista": "ana",
        "postgres": {"host": "servidor", "database": "firma_fiscal_acd", "user": "ana", "password": "pw"},
        "rustfs": {"endpoint": "http://servidor:9000", "access_key": "k", "secret_key": "s"}
    }"#;

    fn carpeta_temporal(nombre: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("docu_conexion_{}_{}", nombre, std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn lee_ejemplo_con_valores_predeterminados() {
        let a = leer_archivo_conexion(EJEMPLO).unwrap();
        assert_eq!(a.postgres.port, 5432);
        assert_eq!(a.postgres.ssl_mode, "disable");
        assert_eq!(a.analista, "ana");
    }

    #[test]
    fn rechaza_formato_version_y_vacios() {
        assert!(leer_archivo_conexion(&EJEMPLO.replace("docupload-conexion", "otro")).is_err());
        assert!(leer_archivo_conexion(&EJEMPLO.replace("\"version\": 1", "\"version\": 9")).is_err());
        let e = leer_archivo_conexion(&EJEMPLO.replace("\"pw\"", "\"  \"")).unwrap_err();
        assert!(e.contains("postgres.password"), "{e}");
        assert!(leer_archivo_conexion("{").is_err());
    }

    #[test]
    fn aplica_y_escribe_ambos_archivos() {
        let d = carpeta_temporal("aplicar");
        let a = leer_archivo_conexion(EJEMPLO).unwrap();
        let r = aplicar_conexion(&a, &d.join("db_config.json")).unwrap();
        let db: DbConfig = serde_json::from_str(&fs::read_to_string(&r.db_config).unwrap()).unwrap();
        assert_eq!((db.host.as_str(), db.user.as_str(), db.password.as_str()), ("servidor", "ana", "pw"));
        let rf: serde_json::Value = serde_json::from_str(&fs::read_to_string(&r.rustfs_config).unwrap()).unwrap();
        assert_eq!(rf["endpoint"], "http://servidor:9000");
        assert_eq!(rf["secret_key"], "s");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for p in [&r.db_config, &r.rustfs_config] {
                assert_eq!(fs::metadata(p).unwrap().permissions().mode() & 0o777, 0o600);
            }
        }
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn busca_el_mas_reciente_y_solo_con_el_prefijo() {
        let d = carpeta_temporal("buscar");
        fs::write(d.join("otro.json"), "{}").unwrap();
        fs::write(d.join("conexion_docu_viejo.json"), "{}").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(d.join("Conexion_Docu_ana.JSON"), "{}").unwrap();
        let encontrado = buscar_en(&[d.clone(), d.join("no_existe")]).unwrap();
        assert_eq!(encontrado.file_name().unwrap(), "Conexion_Docu_ana.JSON");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn argumentos() {
        assert_eq!(ejecutar_desde_argumentos(&["app".into()]), None);
        assert_eq!(ejecutar_desde_argumentos(&["app".into(), ARG_IMPORTAR.into()]), Some(2));
        assert_eq!(
            ejecutar_desde_argumentos(&["app".into(), ARG_IMPORTAR.into(), "/no/existe.json".into()]),
            Some(1)
        );
    }
}
