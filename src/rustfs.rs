//! Archivos de la app (cédulas, nóminas y entregables) en la **bóveda local cifrada** (sección 8).
//!
//! Los nombres de las funciones conservan "rustfs" por compatibilidad con el resto de la app, pero desde aquí ya
//! no se escribe en RustFS: los archivos se cifran en `<perfil>/vault/` y se registran en `vault_objects` con su
//! clave de siempre (`<Cliente>/<RP>/<Revisión>/<Subcarpeta>/<archivo>`). La sincronización
//! (`docu_local::sync`) sube lo nuevo, replica la papelera y los borrados, y baja lo que subió el otro equipo.
//!
//! - Staging de una carga: objetos en estado `STAGED` con la clave `.staging_<lote>/`; no se suben hasta que se
//!   promueven (`ACTIVO`).
//! - Papelera: `s3_key` pasa a la ubicación `Trash` y `trash_s3_key` guarda la anterior (ver
//!   `docu_local::boveda::SQL_A_PAPELERA`).
//! - Un archivo que subió el otro equipo y aún no se baja (`PENDIENTE_BAJADA`) se baja en el momento al leerlo.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use uuid::Uuid;

use docu_local::boveda::{Boveda, CATEGORIA_CEDULAS, CATEGORIA_ENTREGABLES, CATEGORIA_NOMINAS};

use crate::cedulas::business::Business;
use crate::cedulas::view_logic::{inspect_cedula_file, CedulaFileCardInfo};
use crate::db::client::DbPool;
use crate::db::local::GenericClient;

#[derive(Debug, Clone)]
pub struct RustfsFileInfo {
    pub key: String,
    pub filename: String,
    pub size: u64,
}

/// Sanitiza un componente de ruta (nombre de cliente, registro patronal o revisión)
pub fn sanitize_path_component(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return "GENERAL".to_string();
    }
    let cleaned: String = trimmed
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            other => other,
        })
        .collect();
    let res = cleaned.trim().trim_matches('.').trim();
    if res.is_empty() {
        "GENERAL".to_string()
    } else {
        res.to_string()
    }
}

/// Sanitiza una ruta relativa preservando subdirectorios (/), pero sanitizando cada componente
pub fn sanitize_relative_path(input: &str) -> String {
    let normalized = input.replace('\\', "/");
    let parts: Vec<String> = normalized
        .split('/')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && *s != "." && *s != "..")
        .map(sanitize_path_component)
        .collect();
    if parts.is_empty() {
        return "documento.pdf".to_string();
    }
    parts.join("/")
}

pub fn is_trash_key(key: &str) -> bool {
    let lower = key.to_lowercase();
    lower.starts_with("trash/") || lower.contains("/trash/")
}

pub fn is_staging_key(key: &str) -> bool {
    let lower = key.to_lowercase();
    lower.starts_with(".staging_") || lower.contains("/.staging_")
}

/// Prefijo `<Cliente>/<RP>/<Revisión>/` con los componentes sanitizados.
fn prefijo_revision(cliente: &str, rp: &str, revision: &str) -> String {
    format!(
        "{}/{}/{}/",
        sanitize_path_component(cliente),
        sanitize_path_component(rp),
        sanitize_path_component(revision)
    )
}

/// Categoría de `vault_objects` según la subcarpeta.
fn categoria_de(subcarpeta: &str) -> &'static str {
    let s = subcarpeta.to_lowercase();
    if s.contains("nomina") {
        CATEGORIA_NOMINAS
    } else if s.contains("entregable") || s.contains("reporte") {
        CATEGORIA_ENTREGABLES
    } else {
        CATEGORIA_CEDULAS
    }
}

fn nombre_de(clave: &str) -> &str {
    clave.rsplit('/').next().unwrap_or(clave)
}

fn err_bd(e: crate::db::local::Error) -> String {
    crate::db::schema::format_pg_error(&e)
}

// ---------------------------------------------------------------------------------------------------------------
// Núcleo: índice `vault_objects` + bytes cifrados. Recibe la conexión y la bóveda para poder probarse aparte.
// ---------------------------------------------------------------------------------------------------------------

/// Cifra `datos` en la bóveda y lo registra con `clave` (reemplaza el contenido si la clave ya existía).
/// `estado` es `ACTIVO` (se sube en la siguiente sincronización) o `STAGED` (no se sube hasta promoverlo).
pub fn guardar_objeto<C: GenericClient, R: Read>(
    c: &mut C,
    b: &Boveda,
    clave: &str,
    categoria: &str,
    estado: &str,
    datos: R,
) -> Result<docu_local::boveda::ObjetoGuardado, String> {
    let anterior: Option<Uuid> = c
        .query_opt("SELECT id FROM vault_objects WHERE s3_key = $1", &[&clave])
        .map_err(err_bd)?
        .map(|f| f.get(0));
    let id = Uuid::now_v7();
    let g = b.guardar(&id, datos).map_err(|e| format!("No se pudo cifrar '{clave}' en la bóveda: {e}"))?;
    let r = c.execute(
        "INSERT INTO vault_objects (id, s3_key, categoria, sha256, size_bytes, nombre_original, estado, sync_state)
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'PENDIENTE_SUBIDA')
         ON CONFLICT (s3_key) DO UPDATE SET id = excluded.id, categoria = excluded.categoria, sha256 = excluded.sha256,
             size_bytes = excluded.size_bytes, nombre_original = excluded.nombre_original, estado = excluded.estado,
             trash_s3_key = NULL, sync_state = 'PENDIENTE_SUBIDA', sync_attempts = 0, last_sync_error = NULL,
             local_present = 1, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now')",
        &[&id, &clave, &categoria, &g.sha256, &(g.size_bytes as i64), &nombre_de(clave), &estado],
    );
    if let Err(e) = r {
        let _ = b.eliminar(&id);
        return Err(format!("No se pudo registrar '{clave}' en la bóveda: {}", err_bd(e)));
    }
    if let Some(viejo) = anterior {
        let _ = b.eliminar(&viejo);
    }
    Ok(g)
}

/// Lee el contenido de `clave`. Si el archivo lo subió el otro equipo y aún no está aquí, lo baja con `remoto`.
pub fn leer_objeto<C: GenericClient>(
    c: &mut C,
    b: &Boveda,
    clave: &str,
    remoto: &dyn Fn() -> Result<Box<dyn docu_local::remoto::AlmacenObjetos>, String>,
) -> Result<Vec<u8>, String> {
    let fila = c
        .query_opt(
            "SELECT id, local_present FROM vault_objects WHERE s3_key = $1 AND estado IN ('ACTIVO', 'STAGED', 'TRASH')",
            &[&clave],
        )
        .map_err(err_bd)?
        .ok_or_else(|| format!("No se encontró el archivo '{clave}' en este equipo."))?;
    let (id, presente): (Uuid, bool) = (fila.get(0), fila.get(1));
    if presente {
        let datos = b.leer_bytes(&id).map_err(|e| format!("No se pudo descifrar '{clave}': {e}"))?;
        return Ok(datos.to_vec());
    }
    let sin_bajar = |e: String| format!("El archivo '{clave}' aún no está en este equipo y no se pudo bajar del servidor: {e}");
    let almacen = remoto().map_err(sin_bajar)?;
    let datos = almacen.bajar(clave).map_err(|e| sin_bajar(e.to_string()))?;
    let g = b.guardar_bytes(&id, &datos).map_err(|e| format!("No se pudo cifrar '{clave}': {e}"))?;
    c.execute(
        "UPDATE vault_objects SET sha256 = $2, size_bytes = $3, sync_state = 'SINCRONIZADO', local_present = 1,
             remote_synced_at = strftime('%Y-%m-%dT%H:%M:%fZ','now'), last_sync_error = NULL,
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id = $1",
        &[&id, &g.sha256, &(g.size_bytes as i64)],
    )
    .map_err(err_bd)?;
    Ok(datos)
}

/// Archivos activos bajo `prefijo` (sin papelera, staging ni `.keep`).
pub fn listar_objetos<C: GenericClient>(c: &mut C, prefijo: &str) -> Result<Vec<RustfsFileInfo>, String> {
    let filas = c
        .query(
            "SELECT s3_key, size_bytes FROM vault_objects
              WHERE estado = 'ACTIVO' AND substr(s3_key, 1, length($1)) = $1 ORDER BY s3_key",
            &[&prefijo],
        )
        .map_err(err_bd)?;
    Ok(filas
        .into_iter()
        .filter_map(|f| {
            let key: String = f.get(0);
            if docu_local::boveda::llave_ignorada(&key) {
                return None;
            }
            let size: i64 = f.get(1);
            let filename = key.strip_prefix(prefijo).unwrap_or(&key).to_string();
            Some(RustfsFileInfo { key, filename, size: size.max(0) as u64 })
        })
        .collect())
}

/// Manda `clave` a la papelera en `destino`. Devuelve si había un archivo activo con esa clave.
pub fn a_papelera<C: GenericClient>(c: &mut C, clave: &str, destino: &str) -> Result<bool, String> {
    // Si ya hay algo en ese lugar de la papelera (se borró antes otro con el mismo nombre), se distingue.
    let ocupado = c
        .query_opt("SELECT 1 FROM vault_objects WHERE s3_key = $1", &[&destino])
        .map_err(err_bd)?
        .is_some();
    let destino = if ocupado { format!("{destino}~{}", Uuid::now_v7().simple()) } else { destino.to_string() };
    let n = c
        .execute(
            "UPDATE vault_objects SET estado = 'TRASH', trash_s3_key = s3_key, s3_key = $1,
                 sync_state = 'PENDIENTE_TRASH', updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now')
              WHERE s3_key = $2 AND estado = 'ACTIVO'",
            &[&destino, &clave],
        )
        .map_err(err_bd)?;
    Ok(n > 0)
}

/// Manda a la papelera los archivos activos bajo `prefijo`; `destino` da la ubicación de cada uno.
fn prefijo_a_papelera<C: GenericClient>(c: &mut C, prefijo: &str, destino: impl Fn(&str) -> String) -> Result<usize, String> {
    let mut n = 0;
    for f in listar_objetos(c, prefijo)? {
        if a_papelera(c, &f.key, &destino(&f.key))? {
            n += 1;
        }
    }
    Ok(n)
}

/// Promueve un objeto `STAGED` a su clave final. Idempotente: si el staging ya no está pero el final sí, `Ok`.
pub fn promover_objeto<C: GenericClient>(c: &mut C, b: &Boveda, staging: &str, final_: &str) -> Result<(), String> {
    let id: Option<Uuid> = c
        .query_opt("SELECT id FROM vault_objects WHERE s3_key = $1 AND estado = 'STAGED'", &[&staging])
        .map_err(err_bd)?
        .map(|f| f.get(0));
    let Some(id) = id else {
        return if existe_objeto(c, final_)? {
            Ok(())
        } else {
            Err(format!("No se puede promover: ni staging ({staging}) ni final ({final_}) existen"))
        };
    };
    // Un archivo previo con la misma clave final se reemplaza (su copia cifrada se borra al terminar).
    let previo: Option<Uuid> = c
        .query_opt("SELECT id FROM vault_objects WHERE s3_key = $1", &[&final_])
        .map_err(err_bd)?
        .map(|f| f.get(0));
    if let Some(p) = previo {
        c.execute("DELETE FROM vault_objects WHERE id = $1", &[&p]).map_err(err_bd)?;
    }
    c.execute(
        "UPDATE vault_objects SET s3_key = $2, nombre_original = $3, estado = 'ACTIVO', sync_state = 'PENDIENTE_SUBIDA',
             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id = $1",
        &[&id, &final_, &nombre_de(final_)],
    )
    .map_err(err_bd)?;
    if let Some(p) = previo {
        let _ = b.eliminar(&p);
    }
    Ok(())
}

/// Indica si hay un archivo activo (o en staging) con esa clave.
pub fn existe_objeto<C: GenericClient>(c: &mut C, clave: &str) -> Result<bool, String> {
    Ok(c
        .query_opt("SELECT 1 FROM vault_objects WHERE s3_key = $1 AND estado IN ('ACTIVO', 'STAGED')", &[&clave])
        .map_err(err_bd)?
        .is_some())
}

/// Descarta `clave`: si nunca llegó al servidor se borra aquí; si ya está en RustFS se marca para borrarla allá.
pub fn descartar_objeto<C: GenericClient>(c: &mut C, b: &Boveda, clave: &str) -> Result<(), String> {
    let fila = c
        .query_opt("SELECT id, estado, remote_synced_at IS NULL FROM vault_objects WHERE s3_key = $1", &[&clave])
        .map_err(err_bd)?;
    let Some(f) = fila else { return Ok(()) };
    let (id, estado, nunca_subido): (Uuid, String, bool) = (f.get(0), f.get(1), f.get(2));
    if estado == "STAGED" || nunca_subido {
        c.execute("DELETE FROM vault_objects WHERE id = $1", &[&id]).map_err(err_bd)?;
        let _ = b.eliminar(&id);
    } else {
        c.execute(
            "UPDATE vault_objects SET estado = 'ELIMINADO', sync_state = 'PENDIENTE_BORRADO',
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id = $1",
            &[&id],
        )
        .map_err(err_bd)?;
    }
    Ok(())
}

/// Borra los objetos `STAGED` bajo `prefijo` (rollback de una carga). Devuelve cuántos.
fn descartar_staging<C: GenericClient>(c: &mut C, b: &Boveda, prefijo: &str) -> Result<usize, String> {
    let filas = c
        .query(
            "SELECT id FROM vault_objects WHERE estado = 'STAGED' AND substr(s3_key, 1, length($1)) = $1",
            &[&prefijo],
        )
        .map_err(err_bd)?;
    let ids: Vec<Uuid> = filas.iter().map(|f| f.get(0)).collect();
    for id in &ids {
        c.execute("DELETE FROM vault_objects WHERE id = $1", &[id]).map_err(err_bd)?;
        let _ = b.eliminar(id);
    }
    Ok(ids.len())
}

// ---------------------------------------------------------------------------------------------------------------
// Interfaz de la app (misma firma de siempre), con la base y la bóveda del perfil.
// ---------------------------------------------------------------------------------------------------------------

fn con_boveda<T>(f: impl FnOnce(&mut crate::db::local::PooledClient, &Boveda) -> Result<T, String>) -> Result<T, String> {
    let b = crate::db::client::boveda()?;
    let mut c = crate::db::client::create_client().map_err(|e| format!("No se pudo abrir la base local: {e}"))?;
    f(&mut c, &b.boveda)
}

/// Conexión a RustFS para bajar en el momento un archivo que aún no está en este equipo.
fn almacen_remoto() -> Result<Box<dyn docu_local::remoto::AlmacenObjetos>, String> {
    let b = crate::db::client::boveda()?;
    let cfg = docu_local::config::leer_config_remota_perfil(&b.rutas, &b.dek)
        .map_err(|e| format!("No se pudo leer la conexión al servidor: {e}"))?;
    let a = docu_local::remoto::AlmacenS3::new(&cfg).map_err(|e| format!("No se pudo conectar a RustFS: {e}"))?;
    Ok(Box::new(a))
}

/// La bóveda no necesita bucket: solo comprueba que esté disponible.
pub fn ensure_bucket_exists() -> Result<(), String> {
    crate::db::client::boveda().map(|_| ())
}

/// En la bóveda no hay carpetas que crear: las claves llevan la jerarquía completa.
pub fn ensure_revision_structure(_cliente: &str, _rp: &str, _revision: &str) -> Result<(), String> {
    Ok(())
}

pub fn upload_file_to_rustfs(
    cliente: &str,
    rp: &str,
    revision: &str,
    subfolder: &str, // "Cedulas_de_cuotas", "Nominas" o "Entregables"
    rel_path: &str,
    data: &[u8],
) -> Result<String, String> {
    let clave = format!("{}{}/{}", prefijo_revision(cliente, rp, revision), subfolder, sanitize_relative_path(rel_path));
    con_boveda(|c, b| guardar_objeto(c, b, &clave, categoria_de(subfolder), "ACTIVO", data))?;
    log::info!("Archivo guardado en la bóveda: {clave}");
    Ok(clave)
}

/// Guarda un archivo desde disco en la bóveda (cifra en flujo, sin cargarlo completo en memoria).
pub fn upload_path_to_rustfs(
    cliente: &str,
    rp: &str,
    revision: &str,
    subfolder: &str,
    rel_path: &str,
    local_path: &Path,
) -> Result<String, String> {
    let clave = format!("{}{}/{}", prefijo_revision(cliente, rp, revision), subfolder, sanitize_relative_path(rel_path));
    let archivo = fs::File::open(local_path).map_err(|e| format!("Error abriendo {}: {e}", local_path.display()))?;
    con_boveda(|c, b| guardar_objeto(c, b, &clave, categoria_de(subfolder), "ACTIVO", std::io::BufReader::new(archivo)))?;
    log::info!("Archivo guardado en la bóveda: {clave}");
    Ok(clave)
}

/// Prepara un archivo en staging (`.staging_<lote>/`) hasta que la transacción de la base confirme la carga.
pub fn upload_staging_file_to_rustfs(
    cliente: &str,
    rp: &str,
    revision: &str,
    subfolder: &str,
    batch_id: &str,
    rel_path: &str,
    data: &[u8],
) -> Result<String, String> {
    let clave = format!(
        "{}{}/.staging_{}/{}",
        prefijo_revision(cliente, rp, revision),
        subfolder,
        sanitize_path_component(batch_id),
        sanitize_relative_path(rel_path)
    );
    con_boveda(|c, b| guardar_objeto(c, b, &clave, categoria_de(subfolder), "STAGED", data))?;
    Ok(clave)
}

/// Promueve todos los archivos de `.staging_<lote>/` a su ubicación definitiva.
pub fn commit_staging_files_in_rustfs(
    cliente: &str,
    rp: &str,
    revision: &str,
    subfolder: &str,
    batch_id: &str,
) -> Result<usize, String> {
    let base = format!("{}{}/", prefijo_revision(cliente, rp, revision), subfolder);
    let staging = format!("{base}.staging_{}/", sanitize_path_component(batch_id));
    con_boveda(|c, b| {
        let filas = c
            .query(
                "SELECT s3_key FROM vault_objects WHERE estado = 'STAGED' AND substr(s3_key, 1, length($1)) = $1",
                &[&staging],
            )
            .map_err(err_bd)?;
        let claves: Vec<String> = filas.iter().map(|f| f.get(0)).collect();
        for clave in &claves {
            let rel = clave.strip_prefix(&staging).unwrap_or(clave);
            promover_objeto(c, b, clave, &format!("{base}{rel}"))?;
        }
        Ok(claves.len())
    })
}

/// Descarta los archivos de `.staging_<lote>/` (error en la base o en la carga).
pub fn rollback_staging_files_in_rustfs(
    cliente: &str,
    rp: &str,
    revision: &str,
    subfolder: &str,
    batch_id: &str,
) -> Result<usize, String> {
    let staging =
        format!("{}{}/.staging_{}/", prefijo_revision(cliente, rp, revision), subfolder, sanitize_path_component(batch_id));
    let n = con_boveda(|c, b| descartar_staging(c, b, &staging))?;
    log::warn!("Rollback de staging en la bóveda ({staging}): {n} archivos descartados.");
    Ok(n)
}

/// Lista los archivos de la subcarpeta (recursivo, sin papelera ni staging).
pub fn list_rustfs_files(cliente: &str, rp: &str, revision: &str, subfolder: &str) -> Result<Vec<RustfsFileInfo>, String> {
    let prefijo = format!("{}{}/", prefijo_revision(cliente, rp, revision), subfolder);
    con_boveda(|c, _| listar_objetos(c, &prefijo))
}

/// Manda un archivo a la papelera de su subcarpeta: `.../<Subcarpeta>/Trash/<archivo>`. Si no está en la ruta
/// esperada, se busca por nombre dentro de la subcarpeta de la revisión.
pub fn move_file_to_trash(cliente: &str, rp: &str, revision: &str, subfolder: &str, filename: &str) -> Result<String, String> {
    let carpeta = format!("{}{}/", prefijo_revision(cliente, rp, revision), subfolder);
    let esperada = format!("{carpeta}{}", sanitize_path_component(filename));
    con_boveda(|c, _| {
        let clave = if existe_objeto(c, &esperada)? {
            esperada.clone()
        } else {
            let limpio = sanitize_path_component(filename);
            listar_objetos(c, &carpeta)?
                .into_iter()
                .find(|f| f.key.ends_with(&limpio) || f.key.ends_with(filename))
                .map(|f| f.key)
                .ok_or_else(|| format!("No se encontró el archivo '{filename}' en {carpeta}"))?
        };
        let destino = clave.replacen(&format!("/{subfolder}/"), &format!("/{subfolder}/Trash/"), 1);
        a_papelera(c, &clave, &destino)?;
        log::info!("Archivo a la papelera: {clave} -> {destino}");
        Ok(destino)
    })
}

/// Manda a la papelera todos los archivos de una subcarpeta, conservando su estructura interna.
pub fn move_all_files_to_trash(cliente: &str, rp: &str, revision: &str, subfolder: &str) -> Result<usize, String> {
    let prefijo = format!("{}{}/", prefijo_revision(cliente, rp, revision), subfolder);
    con_boveda(|c, _| {
        prefijo_a_papelera(c, &prefijo, |k| k.replacen(&format!("/{subfolder}/"), &format!("/{subfolder}/Trash/"), 1))
    })
}

/// Cliente completo a la papelera: `<Cliente>/... -> Trash/<Cliente>/...`.
pub fn move_client_to_trash(cliente: &str) -> Result<usize, String> {
    let prefijo = format!("{}/", sanitize_path_component(cliente));
    con_boveda(|c, _| prefijo_a_papelera(c, &prefijo, |k| format!("Trash/{k}")))
}

/// Registro patronal a la papelera del cliente: `<Cliente>/<RP>/... -> <Cliente>/Trash/<RP>/...`.
pub fn move_rp_to_trash(cliente: &str, rp: &str) -> Result<usize, String> {
    let cl = sanitize_path_component(cliente);
    let prefijo = format!("{cl}/{}/", sanitize_path_component(rp));
    con_boveda(|c, _| {
        prefijo_a_papelera(c, &prefijo, |k| format!("{cl}/Trash/{}", k.strip_prefix(&format!("{cl}/")).unwrap_or(k)))
    })
}

/// Revisión a la papelera de su RP: `<Cliente>/<RP>/<Revisión>/... -> <Cliente>/<RP>/Trash/<Revisión>/...`.
pub fn move_revision_to_trash(cliente: &str, rp: &str, revision: &str) -> Result<usize, String> {
    let base = format!("{}/{}/", sanitize_path_component(cliente), sanitize_path_component(rp));
    let prefijo = prefijo_revision(cliente, rp, revision);
    con_boveda(|c, _| prefijo_a_papelera(c, &prefijo, |k| format!("{base}Trash/{}", k.strip_prefix(&base).unwrap_or(k))))
}

/// Alcance de eliminación segura hacia la papelera (`Trash`).
#[derive(Debug, Clone)]
pub enum TrashScope<'a> {
    /// Todo el cliente a `Trash/<Nombre_Empresa>/`
    Cliente { cliente: &'a str },
    /// El registro patronal a `<Nombre_Empresa>/Trash/<Registro_Patronal>/`
    RegistroPatronal { cliente: &'a str, rp: &'a str },
    /// La revisión a `<Nombre_Empresa>/<Registro_Patronal>/Trash/<Nombre_Revision>/`
    Revision { cliente: &'a str, rp: &'a str, revision: &'a str },
    /// Todas las cédulas de una revisión a `.../Cedulas_de_cuotas/Trash/`
    CedulasRevision { cliente: &'a str, rp: &'a str, revision: &'a str },
    /// Un archivo de una categoría (p. ej. `"Cedulas_de_cuotas"`) a su `Trash/`
    ArchivoCategoria { cliente: &'a str, rp: &'a str, revision: &'a str, categoria: &'a str, filename: &'a str },
}

/// Punto de entrada unificado para borrado seguro: ningún archivo se destruye, se manda a su papelera.
pub fn move_to_trash(scope: TrashScope<'_>) -> Result<usize, String> {
    match scope {
        TrashScope::Cliente { cliente } => move_client_to_trash(cliente),
        TrashScope::RegistroPatronal { cliente, rp } => move_rp_to_trash(cliente, rp),
        TrashScope::Revision { cliente, rp, revision } => move_revision_to_trash(cliente, rp, revision),
        TrashScope::CedulasRevision { cliente, rp, revision } => {
            move_all_files_to_trash(cliente, rp, revision, "Cedulas_de_cuotas")
        }
        TrashScope::ArchivoCategoria { cliente, rp, revision, categoria, filename } => {
            move_file_to_trash(cliente, rp, revision, categoria, filename).map(|_| 1)
        }
    }
}

/// Mueve de forma segura y multiplataforma (`std::path::PathBuf`) un archivo o directorio local
/// hacia su carpeta `Trash` destino, creándola si no existe (`fs::create_dir_all`) y aplicando
/// `fs::rename` con fallback de copia + borrado cuando origen y destino están en distintos volúmenes.
pub fn move_local_path_to_trash(src: &Path, trash_dir: &Path) -> Result<PathBuf, String> {
    if !src.exists() {
        return Err(format!("La ruta de origen no existe: {}", src.display()));
    }
    fs::create_dir_all(trash_dir)
        .map_err(|e| format!("No se pudo crear el directorio Trash ({}): {}", trash_dir.display(), e))?;

    let file_name = src
        .file_name()
        .ok_or_else(|| format!("Nombre de archivo o carpeta inválido: {}", src.display()))?;
    let dst = trash_dir.join(file_name);

    if fs::rename(src, &dst).is_err() {
        if src.is_file() {
            fs::copy(src, &dst).map_err(|e| {
                format!("Error copiando archivo hacia Trash ({} -> {}): {}", src.display(), dst.display(), e)
            })?;
            fs::remove_file(src).map_err(|e| {
                format!("Error removiendo archivo original tras copia a Trash ({}): {}", src.display(), e)
            })?;
        } else {
            return Err(format!("No se pudo mover el directorio hacia Trash ({} -> {})", src.display(), dst.display()));
        }
    }

    Ok(dst)
}

/// Contenido de un archivo por su clave (descifrado; lo baja del servidor si aún no está en este equipo).
pub fn download_rustfs_file(key: &str) -> Result<Vec<u8>, String> {
    con_boveda(|c, b| leer_objeto(c, b, key, &almacen_remoto))
}

/// Descifra las cédulas de la revisión en `cache_dir` (dentro de los temporales protegidos del perfil, ver
/// [`crate::temporales`]) y genera sus `CedulaFileCardInfo` para restaurar la vista de archivos analizados.
pub fn sync_and_load_cedulas_view_files(
    cliente: &str,
    rp: &str,
    revision: &str,
    cache_dir: &Path,
) -> Result<Vec<CedulaFileCardInfo>, String> {
    let files = list_rustfs_files(cliente, rp, revision, "Cedulas_de_cuotas")?;
    if files.is_empty() {
        return Ok(Vec::new());
    }

    let cedulas_cache = cache_dir.join("cedulas_de_cuotas");
    let _ = fs::create_dir_all(&cedulas_cache);

    let mut cards = Vec::new();
    for f in files {
        let local_path = cedulas_cache.join(&f.filename);
        if let Some(parent) = local_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let vigente = f.size > 0 && fs::metadata(&local_path).map(|m| m.len() == f.size).unwrap_or(false);
        if !vigente {
            match download_rustfs_file(&f.key) {
                Ok(bytes) => {
                    if let Err(e) = fs::write(&local_path, bytes) {
                        log::error!("Error escribiendo el temporal de {}: {}", f.filename, e);
                        continue;
                    }
                }
                Err(e) => {
                    log::error!("Error leyendo {} de la bóveda: {}", f.key, e);
                    continue;
                }
            }
        }

        if local_path.exists() {
            let mut card = inspect_cedula_file(&local_path);
            card.id = local_path.to_string_lossy().to_string();
            card.filename = Path::new(&f.filename)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or(f.filename.clone());
            cards.push(card);
        }
    }

    Ok(cards)
}

/// Antes creaba la jerarquía de carpetas en RustFS; en la bóveda no hace falta.
pub fn ensure_all_existing_structures_in_rustfs(_pool: &DbPool) {}

/// Claves de todas las cédulas PDF activas de la bóveda (para las herramientas de reconciliación).
fn claves_cedulas_activas() -> Result<Vec<String>, String> {
    con_boveda(|c, _| {
        let filas = c
            .query(
                "SELECT s3_key FROM vault_objects WHERE estado = 'ACTIVO' AND categoria = $1 ORDER BY s3_key",
                &[&CATEGORIA_CEDULAS],
            )
            .map_err(err_bd)?;
        Ok(filas
            .iter()
            .map(|f| f.get::<_, String>(0))
            .filter(|k| !docu_local::boveda::llave_ignorada(k) && k.to_lowercase().ends_with(".pdf"))
            .collect())
    })
}


#[derive(Debug, Default, Clone)]
pub struct ReconcileStats {
    pub total_files_inspected: usize,
    pub files_parsed: usize,
    pub employees_matched: usize,
    pub liquidaciones_matched: usize,
    pub vinculaciones_upserted: usize,
    pub fake_vinculaciones_removed: usize,
    pub revisions_synced: usize,
}

/// Reconcilia y repara todas las vinculaciones de liquidaciones (tablas maestras y tablas de reportes)
/// basándose 100% en los archivos originales de cédulas guardados en la bóveda cifrada.
pub fn reconcile_all_liquidaciones_vinculaciones_from_rustfs(
    client: &mut crate::db::local::Client,
) -> Result<ReconcileStats, String> {
    let mut stats = ReconcileStats::default();
    let patterns = std::sync::Arc::new(
        crate::cedulas::regex_expressions::initialize_patterns()
            .map_err(|e| format!("Error inicializando patrones regex: {}", e))?,
    );

    let mut cedula_keys = claves_cedulas_activas()?;
    cedula_keys.sort();
    stats.total_files_inspected = cedula_keys.len();
    log::info!("Reconciliando {} cédulas PDF de la bóveda...", cedula_keys.len());

    // Los PDF se descifran en memoria uno a uno; no se escriben en disco.
    let bov = crate::db::client::boveda()?;

    let rp_rows = client
        .query(
            "SELECT id, id_cliente, UPPER(TRIM(registro)) FROM registros_patronales",
            &[],
        )
        .map_err(|e| format!("Error consultando registros patronales: {}", e))?;
    let mut rp_map: HashMap<String, (Uuid, Uuid)> = HashMap::new();
    for r in rp_rows {
        let id_rp: Uuid = r.get(0);
        let id_cl: Uuid = r.get(1);
        let reg: String = r.get(2);
        let clean = crate::validation::clean_alphanumeric_input(&reg);
        rp_map.insert(clean, (id_rp, id_cl));
    }

    // Solo las revisiones editables en este equipo (las del otro analista sin permiso se reparan en su equipo).
    let rev_rows = client
        .query(
            "SELECT r.id FROM revisiones r WHERE NOT EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = r.id)",
            &[],
        )
        .map_err(|e| format!("Error consultando revisiones: {}", e))?;
    let all_revisions: Vec<Uuid> = rev_rows.iter().map(|r| r.get(0)).collect();

    let mut tx = client
        .transaction()
        .map_err(|e| format!("Error iniciando transacción de reconciliación: {}", e))?;

    for key in &cedula_keys {
        // Se lee con la misma transacción: otra conexión no podría escribir mientras ésta está abierta.
        let bytes = match leer_objeto(&mut tx, &bov.boveda, key, &almacen_remoto) {
            Ok(b) => b,
            Err(e) => {
                log::warn!("No se pudo descargar {}: {}", key, e);
                continue;
            }
        };

        let raw_text = match crate::cedulas::pdf_extractor::extract_with_layout_bytes(&bytes) {
            Ok(t) => t,
            Err(e) => {
                log::debug!("Error extrayendo layout de {}: {}", key, e);
                continue;
            }
        };

        if crate::cedulas::ema::is_bimestral_document(&raw_text) {
            continue;
        }

        let text_lower = raw_text.to_lowercase();
        let is_cedula = text_lower.contains("cédula de determinación de cuotas")
            || text_lower.contains("cedula de determinacion de cuotas")
            || text_lower.contains("sistema único de autodeterminación")
            || text_lower.contains("sistema unico de autodeterminacion")
            || (text_lower.contains("propuesta de cédula") && text_lower.contains("cuotas"))
            || (text_lower.contains("propuesta de cedula") && text_lower.contains("cuotas"));
        if !is_cedula {
            continue;
        }

        let cleaned = crate::cedulas::pdf_extractor::clean_text(&text_lower, &patterns);
        let mut biz = Business::new();
        biz.extract_from_page(&cleaned, &patterns);

        let detected_rp = biz.registro_patronal.as_deref().or_else(|| {
            let parts: Vec<&str> = key.split('/').collect();
            if parts.len() >= 2 {
                Some(parts[1])
            } else {
                None
            }
        });

        let (id_rp, id_cliente) = match detected_rp
            .and_then(|r| rp_map.get(&crate::validation::clean_alphanumeric_input(r)))
        {
            Some(pair) => *pair,
            None => continue,
        };

        let emps = crate::cedulas::processor::get_employee_data(&cleaned, &patterns);
        if emps.is_empty() {
            continue;
        }

        let emp_mes = emps.iter().find_map(|e| e.mes_periodo.as_deref());
        let emp_anio = emps.iter().find_map(|e| e.anio_periodo.as_deref());

        let mes_str = emp_mes.or_else(|| {
            let key_up = key.to_uppercase();
            for m in &[
                "ENERO", "FEBRERO", "MARZO", "ABRIL", "MAYO", "JUNIO", "JULIO", "AGOSTO",
                "SEPTIEMBRE", "OCTUBRE", "NOVIEMBRE", "DICIEMBRE",
            ] {
                if key_up.contains(m) {
                    return Some(*m);
                }
            }
            None
        });
        let anio_val: Option<i16> = emp_anio
            .and_then(|a| a.trim().parse::<i16>().ok())
            .or_else(|| {
                for y in 2015..=2030 {
                    if key.contains(&y.to_string()) {
                        return Some(y as i16);
                    }
                }
                None
            });

        let (mes_norm, anio_norm) = match (mes_str, anio_val) {
            (Some(m), Some(a)) => (crate::db::cedulas::normalize_mes_periodo(Some(m)), a),
            _ => continue,
        };
        let mes_int = crate::cedulas::business::mes_to_periodo_int(&mes_norm);
        stats.files_parsed += 1;

        let rev_name_from_key = {
            let parts: Vec<&str> = key.split('/').collect();
            if parts.len() >= 3 {
                parts[2]
            } else {
                ""
            }
        };

        let rev_row = tx
            .query_opt(
                "SELECT id FROM revisiones WHERE id_registro_patronal = $1 AND UPPER(TRIM(nombre)) = UPPER(TRIM($2)) LIMIT 1",
                &[&id_rp, &rev_name_from_key],
            )
            .ok()
            .flatten();

        let id_revision: Uuid = match rev_row {
            Some(r) => r.get(0),
            None => {
                let fallback_rev = tx
                    .query_opt(
                        "SELECT id FROM revisiones WHERE id_registro_patronal = $1 ORDER BY created_at DESC LIMIT 1",
                        &[&id_rp],
                    )
                    .ok()
                    .flatten();
                match fallback_rev {
                    Some(r) => r.get(0),
                    None => continue,
                }
            }
        };

        for emp in &emps {
            let clean_nss = emp
                .no_seguro_social
                .as_deref()
                .map(crate::validation::clean_alphanumeric_input);
            let clean_rfc = emp
                .rfc
                .as_deref()
                .map(crate::validation::clean_alphanumeric_input);
            let clean_curp = emp
                .curp
                .as_deref()
                .map(crate::validation::clean_alphanumeric_input);
            let emp_nombre = emp.nombre.as_deref().unwrap_or("").trim().to_uppercase();

            let emp_row = tx
                .query_opt(
                    r#"
                    SELECT id FROM empleados
                    WHERE id_cliente = $1
                      AND (
                          ($2 IS NOT NULL AND nss = $2)
                          OR ($3 IS NOT NULL AND rfc = $3)
                          OR ($4 IS NOT NULL AND curp = $4)
                          OR ($5 != '' AND TRIM(UPPER(nombre)) = $5)
                      )
                    ORDER BY (nss = $2) DESC, (rfc = $3) DESC, (curp = $4) DESC
                    LIMIT 1
                    "#,
                    &[&id_cliente, &clean_nss, &clean_rfc, &clean_curp, &emp_nombre],
                )
                .ok()
                .flatten();

            let id_empleado: Uuid = match emp_row {
                Some(r) => r.get(0),
                None => continue,
            };
            stats.employees_matched += 1;

            let file_name = key.split('/').last().unwrap_or(&key).to_string();
            let liq_row = tx
                .query_opt(
                    r#"
                    SELECT id FROM liquidaciones
                    WHERE id_registro_patronal = $1
                      AND id_empleado = $2
                      AND anio_periodo = $3
                      AND (mes_periodo_int = $4 OR UPPER(TRIM(mes_periodo)) = UPPER(TRIM($5)))
                      AND (nombre_archivo = $6 OR nombre_archivo IS NULL)
                    ORDER BY (nombre_archivo = $6) DESC, created_at ASC
                    LIMIT 1
                    "#,
                    &[&id_rp, &id_empleado, &anio_norm, &mes_int, &mes_norm, &file_name],
                )
                .ok()
                .flatten();

            let id_liquidacion: Uuid = match liq_row {
                Some(r) => r.get(0),
                None => continue,
            };
            stats.liquidaciones_matched += 1;

            let mut obras_consolidadas: BTreeMap<String, i16> = BTreeMap::new();
            for ro in &emp.registro_obras {
                let clean_ro = crate::validation::clean_alphanumeric_input(&ro.registro_obra);
                if !clean_ro.is_empty()
                    && (crate::validation::validate_registro_obra(&clean_ro).is_ok()
                        || clean_ro.starts_with('C')
                        || clean_ro.starts_with('A'))
                {
                    match crate::db::cedulas::dias_obra_validos(ro.dias_registro_obra) {
                        Some(d) => {
                            let acc = obras_consolidadas.entry(clean_ro).or_insert(0);
                            *acc = crate::db::cedulas::sumar_dias_obra(*acc, d);
                        }
                        None => log::warn!(
                            "Días de obra fuera de rango ({}) para obra {} del trabajador NSS {}: vinculación descartada",
                            ro.dias_registro_obra,
                            clean_ro,
                            emp.no_seguro_social.as_deref().unwrap_or("N/D")
                        ),
                    }
                }
            }

            // Limpiamos vinculaciones previas de esta liquidación para garantizar coincidencia exacta con el PDF
            let del_cnt = tx
                .execute(
                    "DELETE FROM vinculaciones_obras_liquidaciones WHERE id_liquidacion = $1",
                    &[&id_liquidacion],
                )
                .unwrap_or(0);
            if obras_consolidadas.is_empty() && del_cnt > 0 {
                stats.fake_vinculaciones_removed += del_cnt as usize;
            }

            for (num_obra, total_dias) in obras_consolidadas {
                // total_dias ya es >= 1: solo se acumulan valores válidos
                let clamped_dias = total_dias.min(31);
                let m_num = mes_int as i32;
                let y_val = anio_norm as i32;
                let valid_m = if (1..=12).contains(&m_num) { m_num as u32 } else { 1u32 };
                let fecha_inicio = chrono::NaiveDate::from_ymd_opt(y_val, valid_m, 1)
                    .unwrap_or_else(|| chrono::NaiveDate::from_ymd_opt(2020, 1, 1).unwrap());
                let last_day = match valid_m {
                    1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
                    4 | 6 | 9 | 11 => 30,
                    2 => {
                        if (y_val % 4 == 0 && y_val % 100 != 0) || (y_val % 400 == 0) {
                            29
                        } else {
                            28
                        }
                    }
                    _ => 30,
                };
                let fecha_fin = chrono::NaiveDate::from_ymd_opt(y_val, valid_m, last_day)
                    .unwrap_or(fecha_inicio);

                let obra_row = tx
                    .query_one(
                        r#"
                        INSERT INTO registros_obras (
                            id, id_revision, id_registro_patronal, numero, tipo_obra, fecha_inicio, fecha_fin, creado_usuario
                        ) VALUES (
                            uuidv7(), $1, $2, $3, 'REGISTRO DE OBRA CÉDULA', $4, $5, false
                        )
                        ON CONFLICT (id_revision, numero) DO UPDATE SET fecha_inicio = CASE
                                WHEN COALESCE(registros_obras.creado_usuario, false) THEN registros_obras.fecha_inicio
                                ELSE LEAST(registros_obras.fecha_inicio, EXCLUDED.fecha_inicio)
                            END,
                            fecha_fin = CASE
                                WHEN COALESCE(registros_obras.creado_usuario, false) THEN registros_obras.fecha_fin
                                ELSE GREATEST(registros_obras.fecha_fin, EXCLUDED.fecha_fin)
                            END
                        RETURNING id
                        "#,
                        &[&id_revision, &id_rp, &num_obra, &fecha_inicio, &fecha_fin],
                    )
                    .map_err(|e| format!("Error upserting registro_obra: {}", e))?;

                let id_registro_obra: Uuid = obra_row.get(0);
                let id_v = Uuid::now_v7();
                tx.execute(
                    r#"
                    INSERT INTO vinculaciones_obras_liquidaciones (
                        id, id_registro_obra, id_liquidacion, dias_registro_obra
                    ) VALUES ($1, $2, $3, $4)
                    "#,
                    &[&id_v, &id_registro_obra, &id_liquidacion, &clamped_dias],
                )
                .map_err(|e| format!("Error insertando vinculacion: {}", e))?;
                stats.vinculaciones_upserted += 1;
            }
        }
    }

    // Limpieza de vinculaciones con 30 días que fueron generadas artificialmente desde clave_ubicación
    let cleanup_ghosts = tx
        .execute(
            r#"
            DELETE FROM vinculaciones_obras_liquidaciones AS vol
            WHERE vol.dias_registro_obra = 30
              AND EXISTS (
                  SELECT 1 FROM liquidaciones l
                  JOIN empleados e ON e.id = l.id_empleado
                  JOIN registros_obras ro ON ro.id = vol.id_registro_obra
                  WHERE l.id = vol.id_liquidacion
                    AND TRIM(UPPER(ro.numero)) = LEFT(TRIM(UPPER(e.clave_ubicacion)), 15)
                    AND COALESCE(ro.creado_usuario, false) = false
                    AND NOT EXISTS (
                        SELECT 1 FROM detalles_liquidaciones dl
                        WHERE dl.id_liquidacion = l.id AND dl.dias = 30
                    )
              )
            "#,
            &[],
        )
        .unwrap_or(0);
    stats.fake_vinculaciones_removed += cleanup_ghosts as usize;

    // Sincronizar todas las revisiones existentes para refrescar sus tablas de reportes
    for rev_id in all_revisions {
        match crate::db::reporte_liquidaciones::sync_reportes_liquidaciones_for_revision_tx(
            &mut tx, rev_id,
        ) {
            Ok(_) => stats.revisions_synced += 1,
            Err(e) => log::warn!("Error sincronizando reporte de revision {}: {}", rev_id, e),
        }
    }

    tx.commit()
        .map_err(|e| format!("Error haciendo commit de reconciliacion: {}", e))?;

    log::info!("Reconciliación completada con éxito: {:?}", stats);
    Ok(stats)
}

#[derive(Debug, Default)]
pub struct ClaveCleaningStats {
    pub bimestral_liquidaciones_removed: usize,
    pub bimestral_detalles_removed: usize,
    pub bimestral_reportes_detalles_removed: usize,
    pub detalles_normalized_baja: usize,
    pub detalles_normalized_reing: usize,
    pub detalles_normalized_alta: usize,
    pub detalles_normalized_ms: usize,
    pub detalles_cleaned_null: usize,
    pub reportes_cleaned_null: usize,
    pub revisions_resynced: usize,
}

pub fn clean_and_repair_detalles_liquidaciones_database(
    client: &mut crate::db::local::Client,
) -> Result<ClaveCleaningStats, String> {
    let mut stats = ClaveCleaningStats::default();

    // 1. Nombres de las cédulas bimestrales de la bóveda
    let bov = crate::db::client::boveda()?;
    let mut bimestral_fnames: Vec<String> = Vec::new();
    for key in claves_cedulas_activas()? {
        let data = match leer_objeto(client, &bov.boveda, &key, &almacen_remoto) {
            Ok(d) => d,
            Err(e) => {
                log::warn!("No se pudo leer {key}: {e}");
                continue;
            }
        };
        if let Ok(raw_text) = crate::cedulas::pdf_extractor::extract_with_layout_bytes(&data) {
            if crate::cedulas::ema::is_bimestral_document(&raw_text) {
                if let Some(fname) = Path::new(&key).file_name().and_then(|n| n.to_str()) {
                    bimestral_fnames.push(fname.to_string());
                }
            }
        }
    }

    let mut tx = client.transaction().map_err(|e| format!("Error iniciando tx: {}", e))?;

    // 2. Buscar liquidaciones bimestrales en public.liquidaciones (por nombre de archivo de RustFS o por dias > 31)
    let bimestral_rows = tx.query(
        r#"
        SELECT DISTINCT l.id
        FROM liquidaciones l
        LEFT JOIN detalles_liquidaciones dl ON dl.id_liquidacion = l.id
        WHERE l.nombre_archivo IN (SELECT value FROM json_each($1))
           OR dl.dias > 31
        "#,
        &[&bimestral_fnames],
    ).map_err(|e| format!("Error buscando liquidaciones bimestrales: {}", e))?;

    let bimestral_ids: Vec<Uuid> = bimestral_rows.iter().map(|r| r.get(0)).collect();
    if !bimestral_ids.is_empty() {
        let r_del = tx.execute(
            r#"
            DELETE FROM reportes_detalles_liquidaciones
            WHERE id_reporte_liquidacion IN (
                SELECT id FROM reportes_liquidaciones WHERE id_liquidacion IN (SELECT unhex(replace(value, '-', '')) FROM json_each($1))
            )
            "#,
            &[&bimestral_ids],
        ).unwrap_or(0);
        stats.bimestral_reportes_detalles_removed = r_del as usize;

        tx.execute(
            "DELETE FROM reportes_liquidaciones WHERE id_liquidacion IN (SELECT unhex(replace(value, '-', '')) FROM json_each($1))",
            &[&bimestral_ids],
        ).map_err(|e| format!("Error eliminando reportes_liquidaciones bimestrales: {}", e))?;

        tx.execute(
            "DELETE FROM vinculaciones_obras_liquidaciones WHERE id_liquidacion IN (SELECT unhex(replace(value, '-', '')) FROM json_each($1))",
            &[&bimestral_ids],
        ).map_err(|e| format!("Error eliminando vinculaciones bimestrales: {}", e))?;

        let d_del = tx.execute(
            "DELETE FROM detalles_liquidaciones WHERE id_liquidacion IN (SELECT unhex(replace(value, '-', '')) FROM json_each($1))",
            &[&bimestral_ids],
        ).unwrap_or(0);
        stats.bimestral_detalles_removed = d_del as usize;

        let l_del = tx.execute(
            "DELETE FROM liquidaciones WHERE id IN (SELECT unhex(replace(value, '-', '')) FROM json_each($1))",
            &[&bimestral_ids],
        ).unwrap_or(0);
        stats.bimestral_liquidaciones_removed = l_del as usize;
    }

    // 3. Normalizar claves aceptadas
    let n_baja = tx.execute("UPDATE detalles_liquidaciones SET clave = 'baja' WHERE TRIM(UPPER(clave)) IN ('B', 'BAJA')", &[]).unwrap_or(0);
    tx.execute("UPDATE reportes_detalles_liquidaciones SET clave = 'baja' WHERE TRIM(UPPER(clave)) IN ('B', 'BAJA')", &[]).unwrap_or(0);
    stats.detalles_normalized_baja = n_baja as usize;

    let n_reing = tx.execute("UPDATE detalles_liquidaciones SET clave = 'reing' WHERE TRIM(UPPER(clave)) IN ('R', 'REIN', 'REING', 'REINGRESO')", &[]).unwrap_or(0);
    tx.execute("UPDATE reportes_detalles_liquidaciones SET clave = 'reing' WHERE TRIM(UPPER(clave)) IN ('R', 'REIN', 'REING', 'REINGRESO')", &[]).unwrap_or(0);
    stats.detalles_normalized_reing = n_reing as usize;

    let n_alta = tx.execute("UPDATE detalles_liquidaciones SET clave = 'alta' WHERE TRIM(UPPER(clave)) IN ('A', 'ALTA')", &[]).unwrap_or(0);
    tx.execute("UPDATE reportes_detalles_liquidaciones SET clave = 'alta' WHERE TRIM(UPPER(clave)) IN ('A', 'ALTA')", &[]).unwrap_or(0);
    stats.detalles_normalized_alta = n_alta as usize;

    let n_ms = tx.execute("UPDATE detalles_liquidaciones SET clave = 'm/s' WHERE LOWER(TRIM(clave)) IN ('ms', 'm/s', 'm.s', 'ism', 'mod', 'mod.sal')", &[]).unwrap_or(0);
    tx.execute("UPDATE reportes_detalles_liquidaciones SET clave = 'm/s' WHERE LOWER(TRIM(clave)) IN ('ms', 'm/s', 'm.s', 'ism', 'mod', 'mod.sal')", &[]).unwrap_or(0);
    stats.detalles_normalized_ms = n_ms as usize;

    tx.execute("UPDATE detalles_liquidaciones SET clave = 'inc' WHERE LOWER(TRIM(clave)) IN ('inc', 'incap', 'incapacidad')", &[]).unwrap_or(0);
    tx.execute("UPDATE reportes_detalles_liquidaciones SET clave = 'inc' WHERE LOWER(TRIM(clave)) IN ('inc', 'incap', 'incapacidad')", &[]).unwrap_or(0);
    tx.execute("UPDATE detalles_liquidaciones SET clave = 'aus' WHERE LOWER(TRIM(clave)) IN ('aus', 'ausentismo')", &[]).unwrap_or(0);
    tx.execute("UPDATE reportes_detalles_liquidaciones SET clave = 'aus' WHERE LOWER(TRIM(clave)) IN ('aus', 'ausentismo')", &[]).unwrap_or(0);

    // 4. Limpiar claves corruptas (fechas, salarios, enteros, o cualquier valor fuera de catálogo) poniéndolos en NULL
    let c_dl = tx.execute(
        r#"
        UPDATE detalles_liquidaciones
        SET clave = NULL,
            fecha = CASE WHEN LOWER(TRIM(clave)) NOT IN ('alta', 'baja', 'reing', 'rein', 'ms', 'm/s', 'inc', 'aus') THEN NULL ELSE fecha END
        WHERE clave IS NOT NULL AND LOWER(TRIM(clave)) NOT IN ('alta', 'baja', 'reing', 'rein', 'ms', 'm/s', 'inc', 'aus')
        "#,
        &[],
    ).unwrap_or(0);
    stats.detalles_cleaned_null = c_dl as usize;

    let c_rdl = tx.execute(
        r#"
        UPDATE reportes_detalles_liquidaciones
        SET clave = NULL,
            fecha = CASE WHEN LOWER(TRIM(clave)) NOT IN ('alta', 'baja', 'reing', 'rein', 'ms', 'm/s', 'inc', 'aus') THEN NULL ELSE fecha END
        WHERE clave IS NOT NULL AND LOWER(TRIM(clave)) NOT IN ('alta', 'baja', 'reing', 'rein', 'ms', 'm/s', 'inc', 'aus')
        "#,
        &[],
    ).unwrap_or(0);
    stats.reportes_cleaned_null = c_rdl as usize;

    // 5. Consultar todas las revisiones existentes antes del commit
    let all_rev_rows = tx.query("SELECT id FROM revisiones", &[])
        .map_err(|e| format!("Error consultando revisiones: {}", e))?;
    let all_rev_ids: Vec<Uuid> = all_rev_rows.into_iter().map(|r| r.get(0)).collect();

    tx.commit().map_err(|e| format!("Error en commit: {}", e))?;

    // 6. Sincronizar reportes para todas las revisiones existentes
    for rev_id in all_rev_ids {
        match crate::db::reporte_liquidaciones::revertir_reporte_liquidaciones_a_originales(
            client, rev_id,
        ) {
            Ok(_) => stats.revisions_resynced += 1,
            Err(e) => {
                log::warn!("Aviso en reversion de revision {}: {}", rev_id, e);
            }
        }
    }

    log::info!("Limpieza de base de datos de claves completada: {:?}", stats);
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::local::pruebas::conectar;
    use docu_local::crypto::Llave;

    fn boveda_temporal() -> (tempfile::TempDir, Boveda) {
        let dir = tempfile::tempdir().unwrap();
        let b = Boveda::new(dir.path().join("vault"), &Llave::aleatoria());
        (dir, b)
    }

    fn sin_remoto() -> Result<Box<dyn docu_local::remoto::AlmacenObjetos>, String> {
        Err("sin servidor en la prueba".into())
    }

    #[test]
    fn guardar_listar_leer_y_reemplazar() {
        let mut c = conectar();
        let (_d, b) = boveda_temporal();
        let pre = prefijo_revision("CLIENTE / X", "A123", "REV 1");
        assert_eq!(pre, "CLIENTE _ X/A123/REV 1/");
        let k1 = format!("{pre}Cedulas_de_cuotas/2025/enero.pdf");
        guardar_objeto(&mut *c, &b, &k1, CATEGORIA_CEDULAS, "ACTIVO", &b"pdf-1"[..]).unwrap();
        guardar_objeto(&mut *c, &b, &format!("{pre}Nominas/a.xml"), CATEGORIA_NOMINAS, "ACTIVO", &b"x"[..]).unwrap();
        let l = listar_objetos(&mut *c, &format!("{pre}Cedulas_de_cuotas/")).unwrap();
        assert_eq!(l.len(), 1);
        assert_eq!((l[0].filename.as_str(), l[0].size), ("2025/enero.pdf", 5));
        assert_eq!(leer_objeto(&mut *c, &b, &k1, &sin_remoto).unwrap(), b"pdf-1");
        // Misma clave: se reemplaza el contenido y la copia cifrada anterior se borra.
        let id1: Uuid = c.query_one("SELECT id FROM vault_objects WHERE s3_key = $1", &[&k1]).unwrap().get(0);
        guardar_objeto(&mut *c, &b, &k1, CATEGORIA_CEDULAS, "ACTIVO", &b"pdf-2"[..]).unwrap();
        assert!(!b.existe(&id1));
        assert_eq!(leer_objeto(&mut *c, &b, &k1, &sin_remoto).unwrap(), b"pdf-2");
        let (estado, sync): (String, String) = {
            let f = c.query_one("SELECT estado, sync_state FROM vault_objects WHERE s3_key = $1", &[&k1]).unwrap();
            (f.get(0), f.get(1))
        };
        assert_eq!((estado.as_str(), sync.as_str()), ("ACTIVO", "PENDIENTE_SUBIDA"));
    }

    #[test]
    fn staging_se_promueve_o_se_descarta() {
        let mut c = conectar();
        let (_d, b) = boveda_temporal();
        let st = "C/RP/R/Cedulas_de_cuotas/.staging_L1/a.pdf";
        let fin = "C/RP/R/Cedulas_de_cuotas/a.pdf";
        guardar_objeto(&mut *c, &b, st, CATEGORIA_CEDULAS, "STAGED", &b"a"[..]).unwrap();
        // Lo que está en staging no se lista ni se sube.
        assert!(listar_objetos(&mut *c, "C/RP/R/Cedulas_de_cuotas/").unwrap().is_empty());
        promover_objeto(&mut *c, &b, st, fin).unwrap();
        assert!(existe_objeto(&mut *c, fin).unwrap() && !existe_objeto(&mut *c, st).unwrap());
        promover_objeto(&mut *c, &b, st, fin).unwrap(); // idempotente
        assert_eq!(listar_objetos(&mut *c, "C/RP/R/Cedulas_de_cuotas/").unwrap().len(), 1);

        let st2 = "C/RP/R/Cedulas_de_cuotas/.staging_L2/b.pdf";
        let g = guardar_objeto(&mut *c, &b, st2, CATEGORIA_CEDULAS, "STAGED", &b"b"[..]).unwrap();
        let id: Uuid = c.query_one("SELECT id FROM vault_objects WHERE s3_key = $1", &[&st2]).unwrap().get(0);
        assert_eq!(g.size_bytes, 1);
        assert_eq!(descartar_staging(&mut *c, &b, "C/RP/R/Cedulas_de_cuotas/.staging_L2/").unwrap(), 1);
        assert!(!existe_objeto(&mut *c, st2).unwrap() && !b.existe(&id));
    }

    #[test]
    fn papelera_libera_la_clave_y_descartar_respeta_lo_subido() {
        let mut c = conectar();
        let (_d, b) = boveda_temporal();
        let k = "C/RP/R/Nominas/a.xml";
        let papelera = "C/RP/R/Nominas/Trash/a.xml";
        guardar_objeto(&mut *c, &b, k, CATEGORIA_NOMINAS, "ACTIVO", &b"1"[..]).unwrap();
        assert!(a_papelera(&mut *c, k, papelera).unwrap());
        assert!(!a_papelera(&mut *c, k, papelera).unwrap());
        // La clave original queda libre; un segundo archivo a la papelera no pisa al primero.
        guardar_objeto(&mut *c, &b, k, CATEGORIA_NOMINAS, "ACTIVO", &b"2"[..]).unwrap();
        assert!(a_papelera(&mut *c, k, papelera).unwrap());
        let n: i64 = c
            .query_one("SELECT COUNT(*) FROM vault_objects WHERE estado = 'TRASH' AND sync_state = 'PENDIENTE_TRASH' AND trash_s3_key = $1", &[&k])
            .unwrap()
            .get(0);
        assert_eq!(n, 2);
        // En la papelera se puede seguir leyendo (p. ej. para restaurar).
        assert_eq!(leer_objeto(&mut *c, &b, papelera, &sin_remoto).unwrap(), b"1");

        // Descartar: lo que nunca se subió se borra aquí; lo ya subido se marca para borrarlo en el servidor.
        guardar_objeto(&mut *c, &b, "C/x.pdf", CATEGORIA_CEDULAS, "ACTIVO", &b"x"[..]).unwrap();
        descartar_objeto(&mut *c, &b, "C/x.pdf").unwrap();
        assert!(c.query_opt("SELECT 1 FROM vault_objects WHERE s3_key = 'C/x.pdf'", &[]).unwrap().is_none());
        guardar_objeto(&mut *c, &b, "C/y.pdf", CATEGORIA_CEDULAS, "ACTIVO", &b"y"[..]).unwrap();
        c.execute(
            "UPDATE vault_objects SET sync_state = 'SINCRONIZADO', remote_synced_at = '2026-01-01T00:00:00Z' WHERE s3_key = 'C/y.pdf'",
            &[],
        )
        .unwrap();
        descartar_objeto(&mut *c, &b, "C/y.pdf").unwrap();
        let f = c.query_one("SELECT estado, sync_state FROM vault_objects WHERE s3_key = 'C/y.pdf'", &[]).unwrap();
        assert_eq!((f.get::<_, String>(0), f.get::<_, String>(1)), ("ELIMINADO".into(), "PENDIENTE_BORRADO".into()));
    }

    #[test]
    fn pendiente_de_bajada_se_baja_al_leerlo() {
        let mut c = conectar();
        let (_d, b) = boveda_temporal();
        let k = "C/RP/R/Cedulas_de_cuotas/remoto.pdf";
        c.execute(
            "INSERT INTO vault_objects (id, s3_key, categoria, sha256, size_bytes, nombre_original, estado, sync_state, local_present)
             VALUES ($1, $2, $3, '', 0, 'remoto.pdf', 'ACTIVO', 'PENDIENTE_BAJADA', 0)",
            &[&Uuid::now_v7(), &k, &CATEGORIA_CEDULAS],
        )
        .unwrap();
        assert!(leer_objeto(&mut *c, &b, k, &sin_remoto).unwrap_err().contains("no se pudo bajar"));
        let remoto = || -> Result<Box<dyn docu_local::remoto::AlmacenObjetos>, String> {
            let m = docu_local::remoto::AlmacenMemoria::default();
            m.0.lock().unwrap().insert("C/RP/R/Cedulas_de_cuotas/remoto.pdf".into(), b"del otro equipo".to_vec());
            Ok(Box::new(m))
        };
        assert_eq!(leer_objeto(&mut *c, &b, k, &remoto).unwrap(), b"del otro equipo");
        // Ya quedó cifrado aquí: la segunda lectura no necesita el servidor.
        assert_eq!(leer_objeto(&mut *c, &b, k, &sin_remoto).unwrap(), b"del otro equipo");
        let f = c.query_one("SELECT sync_state, size_bytes FROM vault_objects WHERE s3_key = $1", &[&k]).unwrap();
        assert_eq!((f.get::<_, String>(0), f.get::<_, i64>(1)), ("SINCRONIZADO".into(), 15));
    }

    #[test]
    fn rutas_sanitizadas_y_categorias() {
        assert_eq!(sanitize_relative_path("../a\\b:c/./d.pdf"), "a/b_c/d.pdf");
        assert_eq!(sanitize_path_component("  "), "GENERAL");
        assert!(is_trash_key("C/Trash/x") && is_staging_key("C/RP/R/Nominas/.staging_1/a"));
        assert_eq!(categoria_de("Nominas"), CATEGORIA_NOMINAS);
        assert_eq!(categoria_de("Entregables"), CATEGORIA_ENTREGABLES);
        assert_eq!(categoria_de("Cedulas_de_cuotas"), CATEGORIA_CEDULAS);
    }

    // ── Herramientas de investigación sobre los datos reales del perfil ──

    #[test]
    #[ignore]
    // Usa la base y la bóveda del perfil de este equipo: ejecutar solo explícitamente con --ignored
    fn test_reconcile_and_verify_database() {
        let mut client = match crate::db::client::create_client() {
            Ok(c) => c,
            Err(e) => {
                println!("Cannot connect to DB: {}", e);
                return;
            }
        };

        let stats = reconcile_all_liquidaciones_vinculaciones_from_rustfs(&mut client)
            .expect("Reconcile should succeed");
        println!("\n=== RECONCILE RESULTS ===");
        println!("{:?}", stats);

        // Verificar que reportes_vinculaciones_obras_liquidaciones ahora tiene registros
        let rep_vinc_count: i64 = client
            .query_one(
                "SELECT COUNT(*) FROM reportes_vinculaciones_obras_liquidaciones",
                &[],
            )
            .unwrap()
            .get(0);
        println!("Total vinculaciones en reportes: {}", rep_vinc_count);
        assert!(
            rep_vinc_count > 0,
            "Debe haber vinculaciones en las tablas de reportes"
        );

        println!("\n=== INSPECTING ALMANZA MARTINEZ LIQUIDACIONES ===");
        for r in client.query(
            "SELECT l.id, l.nombre_archivo, l.mes_periodo, l.anio_periodo,
                    (SELECT COUNT(*) FROM vinculaciones_obras_liquidaciones vol WHERE vol.id_liquidacion = l.id) as vinc_cnt
             FROM liquidaciones l
             JOIN empleados e ON e.id = l.id_empleado
             WHERE e.nombre LIKE '%ALMANZA MARTINEZ%'
             ORDER BY l.anio_periodo, l.mes_periodo_int",
            &[],
        ).unwrap() {
            let lid: uuid::Uuid = r.get(0);
            let arch: Option<String> = r.get(1);
            let mes: Option<String> = r.get(2);
            let anio: Option<i16> = r.get(3);
            let v_cnt: i64 = r.get(4);
            println!("ALMANZA LIQ: id={}, arch={:?}, mes={:?}, anio={:?}, vincs={}", lid, arch, mes, anio, v_cnt);
        }

        // Verificar ALMANZA MARTINEZ en marzo 2024 o abril 2025: debe tener sus 2 obras intactas
        let almanza_vincs: Vec<(String, i16)> = client
            .query(
                "SELECT DISTINCT TRIM(UPPER(ro.numero)), vol.dias_registro_obra
                 FROM empleados e
                 JOIN liquidaciones l ON l.id_empleado = e.id
                 JOIN vinculaciones_obras_liquidaciones vol ON vol.id_liquidacion = l.id
                 JOIN registros_obras ro ON ro.id = vol.id_registro_obra
                 WHERE e.nombre LIKE '%ALMANZA MARTINEZ%' AND (
                     (l.mes_periodo LIKE '%MARZO%' AND l.anio_periodo = 2024)
                     OR (l.mes_periodo LIKE '%ABRIL%' AND l.anio_periodo = 2025)
                 )
                 ORDER BY TRIM(UPPER(ro.numero))",
                &[],
            )
            .unwrap()
            .into_iter()
            .map(|r| (r.get::<_, String>(0).trim().to_string(), r.get(1)))
            .collect();

        println!(
            "ALMANZA MARTINEZ vinculaciones únicas: {:?}",
            almanza_vincs
        );
        assert!(
            almanza_vincs.len() >= 2,
            "Debe tener al menos 2 vinculaciones de obra distintas"
        );

        // Verificar que los datos en reportes_detalles_liquidaciones no fueron prorrateados (iguales a detalles_liquidaciones)
        let mismatches: Vec<(String, Option<String>, Option<chrono::NaiveDate>, Option<f64>, Option<f64>)> = client
            .query(
                "SELECT e.nombre, rdl.clave, rdl.fecha, rdl.subtotal, dl.subtotal
                 FROM reportes_detalles_liquidaciones rdl
                 JOIN reportes_liquidaciones rl ON rl.id = rdl.id_reporte_liquidacion
                 JOIN empleados e ON e.id = rl.id_empleado
                 JOIN detalles_liquidaciones dl ON dl.id_liquidacion = rl.id_liquidacion
                      AND (dl.clave = rdl.clave OR (dl.clave IS NULL AND rdl.clave IS NULL))
                      AND (dl.fecha = rdl.fecha OR (dl.fecha IS NULL AND rdl.fecha IS NULL))
                 WHERE rdl.id_registro_obra IS NOT NULL
                   AND LOWER(TRIM(COALESCE(rdl.clave, ''))) != 'baja'
                   AND COALESCE(dl.subtotal, 0) > 0
                   AND ABS(COALESCE(rdl.subtotal, 0) - COALESCE(dl.subtotal, 0)) > 0.01
                 LIMIT 5",
                &[],
            )
            .unwrap_or_default()
            .into_iter()
            .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4)))
            .collect();
        if !mismatches.is_empty() {
            println!("Sample mismatches (rdl vs dl): {:?}", mismatches);
        }

        let unprorated_match: bool = mismatches.is_empty();

        println!(
            "Reportes detalles coinciden 100% con detalles originales: {}",
            unprorated_match
        );
        assert!(
            unprorated_match,
            "Los datos de reportes_detalles_liquidaciones deben venir tal cual como vienen en los PDFs sin prorrateo"
        );
    }

    #[test]
    #[ignore]
    // Usa la base y la bóveda del perfil de este equipo: ejecutar solo explícitamente con --ignored
    fn test_clean_and_verify_detalles_liquidaciones_database() {
        let mut client = match crate::db::client::create_client() {
            Ok(c) => c,
            Err(e) => {
                println!("Cannot connect to DB: {}", e);
                return;
            }
        };

        println!("\n=== EJECUTANDO LIMPIEZA Y REPARACION DE BASE DE DATOS ===");
        let stats = clean_and_repair_detalles_liquidaciones_database(&mut client)
            .expect("clean_and_repair_detalles_liquidaciones_database falló");
        println!("Stats de limpieza: {:#?}", stats);

        println!("\n=== VERIFICANDO CLAVES EN DETALLES_LIQUIDACIONES ===");
        let rows = client
            .query(
                "SELECT clave, COUNT(*) as cnt
                 FROM detalles_liquidaciones
                 GROUP BY clave
                 ORDER BY cnt DESC",
                &[],
            )
            .unwrap();
        for r in &rows {
            let clave: Option<String> = r.get(0);
            let cnt: i64 = r.get(1);
            println!("CLEAN DL CLAVE: {:?} -> count: {}", clave, cnt);
        }

        println!("\n=== VERIFICANDO CLAVES EN REPORTES_DETALLES_LIQUIDACIONES ===");
        let r_rows = client
            .query(
                "SELECT clave, COUNT(*) as cnt
                 FROM reportes_detalles_liquidaciones
                 GROUP BY clave
                 ORDER BY cnt DESC",
                &[],
            )
            .unwrap();
        for r in &r_rows {
            let clave: Option<String> = r.get(0);
            let cnt: i64 = r.get(1);
            println!("CLEAN RDL CLAVE: {:?} -> count: {}", clave, cnt);
        }

        // Verificaciones formales
        let bad_dl_count: i64 = client
            .query_one(
                "SELECT COUNT(*) FROM detalles_liquidaciones
                 WHERE clave IS NOT NULL
                   AND LOWER(TRIM(clave)) NOT IN ('alta', 'baja', 'reing', 'rein', 'ms', 'm/s', 'inc', 'aus')",
                &[],
            )
            .unwrap()
            .get(0);
        assert_eq!(
            bad_dl_count, 0,
            "No deben existir claves inválidas en detalles_liquidaciones"
        );

        let bad_rdl_count: i64 = client
            .query_one(
                "SELECT COUNT(*) FROM reportes_detalles_liquidaciones
                 WHERE clave IS NOT NULL
                   AND LOWER(TRIM(clave)) NOT IN ('alta', 'baja', 'reing', 'rein', 'ms', 'm/s', 'inc', 'aus')",
                &[],
            )
            .unwrap()
            .get(0);
        assert_eq!(
            bad_rdl_count, 0,
            "No deben existir claves inválidas en reportes_detalles_liquidaciones"
        );

        let b_dl_count: i64 = client
            .query_one(
                "SELECT COUNT(*) FROM detalles_liquidaciones WHERE TRIM(UPPER(clave)) = 'B'",
                &[],
            )
            .unwrap()
            .get(0);
        assert_eq!(b_dl_count, 0, "No debe existir clave 'B' sin normalizar en detalles_liquidaciones");

        let b_rdl_count: i64 = client
            .query_one(
                "SELECT COUNT(*) FROM reportes_detalles_liquidaciones WHERE TRIM(UPPER(clave)) = 'B'",
                &[],
            )
            .unwrap()
            .get(0);
        assert_eq!(b_rdl_count, 0, "No debe existir clave 'B' sin normalizar en reportes_detalles_liquidaciones");

        let specific_bad_count: i64 = client
            .query_one(
                "SELECT COUNT(*) FROM detalles_liquidaciones
                 WHERE TRIM(clave) IN ('218.00', '217.67', '220.00', '09/08/2023', '31/07/2023', '24/07/2023', '61', '62')",
                &[],
            )
            .unwrap()
            .get(0);
        assert_eq!(specific_bad_count, 0, "No deben existir fechas o números en clave");

        let bimestral_gt31: i64 = client
            .query_one(
                "SELECT COUNT(*) FROM detalles_liquidaciones WHERE dias > 31",
                &[],
            )
            .unwrap()
            .get(0);
        assert_eq!(bimestral_gt31, 0, "No deben quedar registros con dias > 31 de cédulas bimestrales en liquidaciones");

        println!("\n¡Todas las verificaciones de limpieza de base de datos pasaron exitosamente!");
    }

    #[test]
    #[ignore]
    // Usa la base y la bóveda del perfil de este equipo: ejecutar solo explícitamente con --ignored
    fn test_comprehensive_vinculaciones_comparison_rustfs_vs_db() {
        let mut client = match crate::db::client::create_client() {
            Ok(c) => c,
            Err(e) => {
                println!("Cannot connect to DB: {}", e);
                return;
            }
        };

        let patterns = crate::cedulas::regex_expressions::initialize_patterns().unwrap();
        let mut cedula_keys = claves_cedulas_activas().unwrap();
        cedula_keys.sort();

        let rp_rows = client
            .query(
                "SELECT id, id_cliente, UPPER(TRIM(registro)) FROM registros_patronales",
                &[],
            )
            .unwrap();
        let mut rp_map: HashMap<String, (Uuid, Uuid)> = HashMap::new();
        for r in rp_rows {
            let id_rp: Uuid = r.get(0);
            let id_cl: Uuid = r.get(1);
            let reg: String = r.get(2);
            let clean = crate::validation::clean_alphanumeric_input(&reg);
            rp_map.insert(clean, (id_rp, id_cl));
        }

        println!("Comparando {} archivos de RustFS contra la base de datos...", cedula_keys.len());

        let mut total_pdfs = 0;
        let mut bimestral_skipped = 0;
        let mut monthly_processed = 0;
        let mut total_emp_checked = 0;
        let mut matched_emp_count = 0;
        let missing_liq_in_db = 0;
        let mut missing_vinc_in_db = 0;
        let mut extra_vinc_in_db = 0;
        let mut days_mismatches = 0;
        let missing_liq_samples: Vec<String> = Vec::new();
        let mut missing_vinc_samples: Vec<String> = Vec::new();
        let mut days_mismatch_samples: Vec<String> = Vec::new();
        let mut extra_vinc_samples: Vec<String> = Vec::new();

        for key in &cedula_keys {
            total_pdfs += 1;
            let bytes = match download_rustfs_file(key) {
                Ok(b) => b,
                Err(_) => continue,
            };

            let mut tmp = tempfile::NamedTempFile::new().unwrap();
            let _ = std::io::Write::write_all(&mut tmp, &bytes);

            let raw_text = match crate::cedulas::pdf_extractor::extract_with_layout(tmp.path()) {
                Ok(t) => t,
                Err(_) => continue,
            };

            if crate::cedulas::ema::is_bimestral_document(&raw_text) {
                bimestral_skipped += 1;
                continue;
            }

            let text_lower = raw_text.to_lowercase();
            let cleaned = crate::cedulas::pdf_extractor::clean_text(&text_lower, &patterns);
            let mut biz = Business::new();
            biz.extract_from_page(&cleaned, &patterns);

            let detected_rp = biz.registro_patronal.as_deref().or_else(|| {
                let parts: Vec<&str> = key.split('/').collect();
                if parts.len() >= 2 {
                    Some(parts[1])
                } else {
                    None
                }
            });

            let (id_rp, id_cliente) = match detected_rp
                .and_then(|r| rp_map.get(&crate::validation::clean_alphanumeric_input(r)))
            {
                Some(pair) => *pair,
                None => continue,
            };

            let emps = crate::cedulas::processor::get_employee_data(&cleaned, &patterns);
            if emps.is_empty() {
                continue;
            }

            let emp_mes = emps.iter().find_map(|e| e.mes_periodo.as_deref());
            let emp_anio = emps.iter().find_map(|e| e.anio_periodo.as_deref());
            let mes_str = emp_mes.or_else(|| {
                let key_up = key.to_uppercase();
                for m in &[
                    "ENERO", "FEBRERO", "MARZO", "ABRIL", "MAYO", "JUNIO", "JULIO", "AGOSTO",
                    "SEPTIEMBRE", "OCTUBRE", "NOVIEMBRE", "DICIEMBRE",
                ] {
                    if key_up.contains(m) {
                        return Some(*m);
                    }
                }
                None
            });
            let anio_val: Option<i16> = emp_anio
                .and_then(|a| a.trim().parse::<i16>().ok())
                .or_else(|| {
                    for y in 2015..=2030 {
                        if key.contains(&y.to_string()) {
                            return Some(y as i16);
                        }
                    }
                    None
                });

            let (mes_norm, anio_norm) = match (mes_str, anio_val) {
                (Some(m), Some(a)) => (crate::db::cedulas::normalize_mes_periodo(Some(m)), a),
                _ => continue,
            };
            let mes_int = crate::cedulas::business::mes_to_periodo_int(&mes_norm);
            monthly_processed += 1;

            for emp in &emps {
                total_emp_checked += 1;
                let clean_nss = emp
                    .no_seguro_social
                    .as_deref()
                    .map(crate::validation::clean_alphanumeric_input);
                let clean_rfc = emp
                    .rfc
                    .as_deref()
                    .map(crate::validation::clean_alphanumeric_input);
                let clean_curp = emp
                    .curp
                    .as_deref()
                    .map(crate::validation::clean_alphanumeric_input);
                let emp_nombre = emp.nombre.as_deref().unwrap_or("").trim().to_uppercase();

                let emp_row = client
                    .query_opt(
                        r#"
                        SELECT id FROM empleados
                        WHERE id_cliente = $1
                          AND (
                              ($2 IS NOT NULL AND nss = $2)
                              OR ($3 IS NOT NULL AND rfc = $3)
                              OR ($4 IS NOT NULL AND curp = $4)
                              OR ($5 != '' AND TRIM(UPPER(nombre)) = $5)
                          )
                        ORDER BY (nss = $2) DESC, (rfc = $3) DESC, (curp = $4) DESC
                        LIMIT 1
                        "#,
                        &[&id_cliente, &clean_nss, &clean_rfc, &clean_curp, &emp_nombre],
                    )
                    .ok()
                    .flatten();

                let id_empleado: Uuid = match emp_row {
                    Some(r) => r.get(0),
                    None => continue,
                };
                matched_emp_count += 1;

                let file_name = key.split('/').last().unwrap_or(key).to_string();
                let liq_row = client
                    .query_opt(
                        r#"
                        SELECT id FROM liquidaciones
                        WHERE id_registro_patronal = $1
                          AND id_empleado = $2
                          AND anio_periodo = $3
                          AND (mes_periodo_int = $4 OR UPPER(TRIM(mes_periodo)) = UPPER(TRIM($5)))
                          AND (nombre_archivo = $6 OR nombre_archivo IS NULL)
                        ORDER BY (nombre_archivo = $6) DESC, created_at ASC
                        LIMIT 1
                        "#,
                        &[&id_rp, &id_empleado, &anio_norm, &mes_int, &mes_norm, &file_name],
                    )
                    .ok()
                    .flatten();

                let id_liquidacion: Uuid = match liq_row {
                    Some(r) => r.get(0),
                    None => {
                        // Si este empleado no tiene liquidación asociada a este archivo específico (porque provino de otro archivo del mismo periodo), no es un error
                        continue;
                    }
                };

                // Obras consolidadas del PDF
                let mut pdf_obras: BTreeMap<String, i16> = BTreeMap::new();
                for ro in &emp.registro_obras {
                    let clean_ro = crate::validation::clean_alphanumeric_input(&ro.registro_obra);
                    if !clean_ro.is_empty()
                        && (crate::validation::validate_registro_obra(&clean_ro).is_ok()
                            || clean_ro.starts_with('C')
                            || clean_ro.starts_with('A'))
                    {
                        match crate::db::cedulas::dias_obra_validos(ro.dias_registro_obra) {
                            Some(d) => {
                                let acc = pdf_obras.entry(clean_ro).or_insert(0);
                                *acc = crate::db::cedulas::sumar_dias_obra(*acc, d);
                            }
                            None => log::warn!(
                                "Días de obra fuera de rango ({}) para obra {} del trabajador NSS {}: vinculación descartada",
                                ro.dias_registro_obra,
                                clean_ro,
                                emp.no_seguro_social.as_deref().unwrap_or("N/D")
                            ),
                        }
                    }
                }

                // Obras registradas en public.vinculaciones_obras_liquidaciones
                let db_vincs: Vec<(String, i16)> = client
                    .query(
                        r#"
                        SELECT TRIM(UPPER(ro.numero)), vol.dias_registro_obra
                        FROM vinculaciones_obras_liquidaciones vol
                        JOIN registros_obras ro ON ro.id = vol.id_registro_obra
                        WHERE vol.id_liquidacion = $1
                        "#,
                        &[&id_liquidacion],
                    )
                    .unwrap_or_default()
                    .into_iter()
                    .map(|r| (r.get::<_, String>(0).trim().to_uppercase(), r.get(1)))
                    .collect();

                let mut db_obras: BTreeMap<String, i16> = BTreeMap::new();
                for (num, dias) in db_vincs {
                    *db_obras.entry(num).or_insert(0) += dias;
                }

                // Comparar PDF vs DB
                for (p_num, p_dias) in &pdf_obras {
                    match db_obras.get(p_num) {
                        None => {
                            missing_vinc_in_db += 1;
                            if missing_vinc_samples.len() < 5 {
                                missing_vinc_samples.push(format!(
                                    "Obra en PDF ausente en BD: emp='{}', mes={}-{}, obra='{}', dias_pdf={}, archivo='{}'",
                                    emp_nombre, mes_norm, anio_norm, p_num, p_dias, key
                                ));
                            }
                        }
                        Some(&d_dias) => {
                            if d_dias != *p_dias {
                                days_mismatches += 1;
                                if days_mismatch_samples.len() < 5 {
                                    days_mismatch_samples.push(format!(
                                        "Días distintos: emp='{}', mes={}-{}, obra='{}', dias_pdf={}, dias_db={}",
                                        emp_nombre, mes_norm, anio_norm, p_num, p_dias, d_dias
                                    ));
                                }
                            }
                        }
                    }
                }

                for (d_num, d_dias) in &db_obras {
                    if !pdf_obras.contains_key(d_num) {
                        extra_vinc_in_db += 1;
                        if extra_vinc_samples.len() < 5 {
                            extra_vinc_samples.push(format!(
                                "Obra extra en BD no en PDF: emp='{}', mes={}-{}, obra='{}', dias_db={}, archivo='{}'",
                                emp_nombre, mes_norm, anio_norm, d_num, d_dias, key
                            ));
                        }
                    }
                }
            }
        }

        println!("\n=== RESUMEN DE COMPARACION RUSTFS VS POSTGRESQL ===");
        println!("Total PDFs en RustFS: {}", total_pdfs);
        println!("Bimestrales ignorados: {}", bimestral_skipped);
        println!("Mensuales procesados: {}", monthly_processed);
        println!("Total registros de empleado evaluados: {}", total_emp_checked);
        println!("Empleados emparejados con la BD: {}", matched_emp_count);
        println!("Liquidaciones ausentes en BD: {}", missing_liq_in_db);
        println!("Vinculaciones del PDF ausentes en BD: {}", missing_vinc_in_db);
        println!("Vinculaciones extra en BD (no en PDF): {}", extra_vinc_in_db);
        println!("Discrepancias en días de vinculación: {}", days_mismatches);

        if !missing_liq_samples.is_empty() {
            println!("\nMuestras de Liquidaciones ausentes en BD:");
            for s in &missing_liq_samples { println!(" - {}", s); }
        }
        if !missing_vinc_samples.is_empty() {
            println!("\nMuestras de Vinculaciones de PDF ausentes en BD:");
            for s in &missing_vinc_samples { println!(" - {}", s); }
        }
        if !days_mismatch_samples.is_empty() {
            println!("\nMuestras de Días distintos (PDF vs BD):");
            for s in &days_mismatch_samples { println!(" - {}", s); }
        }
        if !extra_vinc_samples.is_empty() {
            println!("\nMuestras de Obras extra en BD (no en PDF):");
            for s in &extra_vinc_samples { println!(" - {}", s); }
        }
    }

    #[test]
    #[ignore]
    // Usa la base y la bóveda del perfil de este equipo: ejecutar solo explícitamente con --ignored
    fn test_diagnose_unlinked_pdfs() {
        let key = "INDUSTRIAS EJEMPLO DEL NORTE/Z9900001100/REVISION 1_2024/Cedulas_de_cuotas/septiembre 24.pdf";
        let b = download_rustfs_file(key).unwrap();
        let mut tmp = tempfile::NamedTempFile::new().unwrap();
        let _ = std::io::Write::write_all(&mut tmp, &b);
        let text = crate::cedulas::pdf_extractor::extract_with_layout(tmp.path()).unwrap_or_default();
        let patterns = crate::cedulas::regex_expressions::initialize_patterns().unwrap();
        let cleaned = crate::cedulas::pdf_extractor::clean_text(&text, &patterns);
        println!("Cleaned length: {}", cleaned.len());
        let lines: Vec<&str> = cleaned.lines().collect();
        println!("Total lines: {}", lines.len());
        for (i, l) in lines.iter().enumerate().take(60) {
            println!("{:02}: {}", i, l);
        }
        let re_emp = &patterns.employee_data_per_employee;
        let matches: Vec<_> = re_emp.find_iter(&cleaned).collect();
        println!("employee_data_per_employee match count: {}", matches.len());
    }
}
