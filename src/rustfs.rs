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

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use uuid::Uuid;

use docu_local::boveda::{Boveda, CATEGORIA_CEDULAS, CATEGORIA_ENTREGABLES, CATEGORIA_NOMINAS};
use docu_local::fs_util::{
    eliminar_archivo_seguro, normalizar_clave_remota, normalizar_nfc, normalizar_nombre_busqueda,
    renombrar_seguro, unir_ruta_relativa,
};

use crate::cedulas::view_logic::{inspect_cedula_file, CedulaFileCardInfo};
use crate::db::local::GenericClient;

#[derive(Debug, Clone)]
pub struct RustfsFileInfo {
    pub key: String,
    pub filename: String,
    pub size: u64,
}

/// Sanitiza un componente de ruta (nombre de cliente, registro patronal o revisión)
pub fn sanitize_path_component(input: &str) -> String {
    let nfc = normalizar_nfc(input);
    let trimmed = nfc.trim();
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
    let normalized = normalizar_nfc(input).replace('\\', "/");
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
    let lower = normalizar_clave_remota(key).to_lowercase();
    lower.starts_with("trash/") || lower.contains("/trash/")
}

pub fn is_staging_key(key: &str) -> bool {
    let lower = normalizar_clave_remota(key).to_lowercase();
    lower.starts_with(".staging_") || lower.contains("/.staging_")
}

/// Normaliza un prefijo de búsqueda conservando la barra final `/` cuando venía presente.
fn normalizar_prefijo(prefijo: &str) -> String {
    let norm = normalizar_clave_remota(prefijo);
    if norm.is_empty() {
        norm
    } else if prefijo.ends_with('/') || prefijo.ends_with('\\') {
        format!("{norm}/")
    } else {
        norm
    }
}

/// Inserta `/Trash/` después del segmento que coincida (insensible a mayúsculas/NFC) con `subfolder`.
fn reemplazar_subcarpeta_a_trash(clave: &str, subfolder: &str) -> String {
    let norm = normalizar_clave_remota(clave);
    let objetivo = normalizar_nombre_busqueda(subfolder);
    let segs: Vec<&str> = norm.split('/').collect();
    if let Some(pos) = segs.iter().position(|s| normalizar_nombre_busqueda(s) == objetivo) {
        let mut out = Vec::with_capacity(segs.len() + 1);
        out.extend_from_slice(&segs[..=pos]);
        out.push("Trash");
        out.extend_from_slice(&segs[pos + 1..]);
        out.join("/")
    } else {
        docu_local::boveda::llave_papelera(&norm)
    }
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
    let clave_norm = normalizar_clave_remota(clave);
    let clave = clave_norm.as_str();
    if es_clave_sin_contexto(clave) {
        return Err(format!(
            "No se guardó '{}': falta el cliente y el registro patronal. Entra desde un registro patronal o una revisión.",
            nombre_de(clave)
        ));
    }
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
    if let Some(viejo) = anterior
        && viejo != id
    {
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
    let clave_norm = normalizar_clave_remota(clave);
    let clave = clave_norm.as_str();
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
    let prefijo_norm = normalizar_prefijo(prefijo);
    let prefijo = prefijo_norm.as_str();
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
            let key_raw: String = f.get(0);
            let key = normalizar_clave_remota(&key_raw);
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
    let clave_norm = normalizar_clave_remota(clave);
    let destino_norm = normalizar_clave_remota(destino);
    let clave = clave_norm.as_str();
    let destino = destino_norm.as_str();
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
    let staging_norm = normalizar_clave_remota(staging);
    let final_norm = normalizar_clave_remota(final_);
    let staging = staging_norm.as_str();
    let final_ = final_norm.as_str();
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
             trash_s3_key = NULL, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id = $1",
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
    let clave_norm = normalizar_clave_remota(clave);
    let clave = clave_norm.as_str();
    Ok(c
        .query_opt("SELECT 1 FROM vault_objects WHERE s3_key = $1 AND estado IN ('ACTIVO', 'STAGED')", &[&clave])
        .map_err(err_bd)?
        .is_some())
}

/// Descarta `clave`: si nunca llegó al servidor se borra aquí; si ya está en RustFS se marca para borrarla allá.
pub fn descartar_objeto<C: GenericClient>(c: &mut C, b: &Boveda, clave: &str) -> Result<(), String> {
    let clave_norm = normalizar_clave_remota(clave);
    let clave = clave_norm.as_str();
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

/// Elimina definitivamente todos los objetos de la bóveda para `(cliente, rp)` y `categoria` (p. ej.
/// `"Cedulas_de_cuotas"` o `"Nominas"`), abarcando TODAS las revisiones y `"GENERAL"` (insensible a
/// mayúsculas/minúsculas y forma Unicode NFC). Borra el `.enc` local inmediatamente y marca cada fila
/// `ELIMINADO` + `PENDIENTE_BORRADO` para limpiar RustFS en la siguiente sincronización.
pub fn eliminar_objetos_rp_categoria_en<C: GenericClient>(
    c: &mut C,
    b: &Boveda,
    cliente: &str,
    rp: &str,
    categoria: &str,
) -> Result<usize, String> {
    let seg_cliente = normalizar_nombre_busqueda(&sanitize_path_component(cliente));
    let seg_rp = normalizar_nombre_busqueda(&sanitize_path_component(rp));
    let seg_cat = normalizar_nombre_busqueda(&sanitize_path_component(categoria));

    let filas = c
        .query(
            "SELECT id, s3_key FROM vault_objects WHERE estado <> 'ELIMINADO'",
            &[],
        )
        .map_err(err_bd)?;

    let mut eliminados = 0usize;
    for fila in filas {
        let id: Uuid = fila.get(0);
        let s3_key: String = fila.get(1);
        let clave_norm = normalizar_clave_remota(&s3_key);
        if clave_norm.is_empty() || is_trash_key(&clave_norm) {
            continue;
        }
        let segs: Vec<&str> = clave_norm.split('/').collect();
        if segs.len() < 4 {
            continue;
        }
        if normalizar_nombre_busqueda(segs[0]) == seg_cliente
            && normalizar_nombre_busqueda(segs[1]) == seg_rp
            && normalizar_nombre_busqueda(segs[3]) == seg_cat
        {
            b.eliminar(&id)
                .map_err(|e| format!("No se pudo eliminar el archivo local cifrado {id}: {e}"))?;
            c.execute(
                "UPDATE vault_objects
                    SET estado = 'ELIMINADO',
                        sync_state = 'PENDIENTE_BORRADO',
                        local_present = 0,
                        updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now')
                  WHERE id = $1",
                &[&id],
            )
            .map_err(err_bd)?;
            eliminados += 1;
        }
    }

    Ok(eliminados)
}

/// ¿La clave es de un archivo sin cliente ni registro patronal (`GENERAL/GENERAL/...`)? Esos archivos no pertenecen
/// a nadie: no se guardan y los que existen se borran ([`limpiar_archivos_sin_contexto`]).
pub fn es_clave_sin_contexto(clave: &str) -> bool {
    let norm = normalizar_clave_remota(clave);
    let mut segs = norm.split('/');
    matches!((segs.next(), segs.next()), (Some(a), Some(b)) if a.eq_ignore_ascii_case("GENERAL") && b.eq_ignore_ascii_case("GENERAL"))
}

/// Borra de este equipo los archivos sin cliente ni registro patronal (`GENERAL/GENERAL/...`, también en la
/// papelera): quita el `.enc` y deja la fila en `PENDIENTE_BORRADO`, así la sincronización los borra de RustFS.
pub fn limpiar_archivos_sin_contexto_en<C: GenericClient>(c: &mut C, b: &Boveda) -> Result<usize, String> {
    let filas = c
        .query(
            "SELECT id, s3_key, COALESCE(trash_s3_key, '') FROM vault_objects WHERE estado <> 'ELIMINADO'",
            &[],
        )
        .map_err(err_bd)?;
    let mut n = 0usize;
    for f in filas {
        let id: Uuid = f.get(0);
        let clave: String = f.get(1);
        let original: String = f.get(2);
        if !es_clave_sin_contexto(&clave) && !es_clave_sin_contexto(&original) {
            continue;
        }
        b.eliminar(&id).map_err(|e| format!("No se pudo eliminar el archivo local cifrado {id}: {e}"))?;
        c.execute(
            "UPDATE vault_objects SET estado = 'ELIMINADO', sync_state = 'PENDIENTE_BORRADO', local_present = 0,
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now')
              WHERE id = $1",
            &[&id],
        )
        .map_err(err_bd)?;
        n += 1;
    }
    Ok(n)
}

/// [`limpiar_archivos_sin_contexto_en`] con la base y la bóveda de la app; avisa a la sincronización.
pub fn limpiar_archivos_sin_contexto() -> Result<usize, String> {
    let n = con_boveda(|c, b| limpiar_archivos_sin_contexto_en(c, b))?;
    if n > 0 {
        log::info!("Se borraron {n} archivos sin cliente ni registro patronal (GENERAL/GENERAL/...); se quitarán de RustFS.");
        crate::sync_local::notificar_cambios_locales();
    }
    Ok(n)
}

/// Elimina definitivamente un objeto por su clave: borra el `.enc` local de inmediato y marca la fila
/// en `vault_objects` como `ELIMINADO` / `PENDIENTE_BORRADO` / `local_present = 0`.
pub fn eliminar_objeto_definitivo_en<C: GenericClient>(
    c: &mut C,
    b: &Boveda,
    llave: &str,
) -> Result<bool, String> {
    let llave_norm = normalizar_clave_remota(llave);
    let llave_busq = llave_norm.as_str();
    let fila = c
        .query_opt(
            "SELECT id FROM vault_objects WHERE s3_key = $1 AND estado <> 'ELIMINADO'",
            &[&llave_busq],
        )
        .map_err(err_bd)?;
    let Some(f) = fila else {
        return Ok(false);
    };
    let id: Uuid = f.get(0);
    b.eliminar(&id)
        .map_err(|e| format!("No se pudo eliminar el archivo local cifrado {id}: {e}"))?;
    c.execute(
        "UPDATE vault_objects
            SET estado = 'ELIMINADO',
                sync_state = 'PENDIENTE_BORRADO',
                local_present = 0,
                updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now')
          WHERE id = $1",
        &[&id],
    )
    .map_err(err_bd)?;
    Ok(true)
}

/// Borra los objetos `STAGED` bajo `prefijo` (rollback de una carga). Devuelve cuántos.
fn descartar_staging<C: GenericClient>(c: &mut C, b: &Boveda, prefijo: &str) -> Result<usize, String> {
    let prefijo_norm = normalizar_prefijo(prefijo);
    let prefijo = prefijo_norm.as_str();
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

pub(crate) fn con_boveda<T>(f: impl FnOnce(&mut crate::db::local::PooledClient, &Boveda) -> Result<T, String>) -> Result<T, String> {
    let b = crate::db::client::boveda()?;
    let mut c = crate::db::client::create_client().map_err(|e| format!("No se pudo abrir la base local: {e}"))?;
    f(&mut c, &b.boveda)
}

/// Conexión a RustFS para bajar en el momento un archivo que aún no está en este equipo.
pub(crate) fn almacen_remoto() -> Result<Box<dyn docu_local::remoto::AlmacenObjetos>, String> {
    let b = crate::db::client::boveda()?;
    let cfg = docu_local::config::leer_config_remota_perfil(&b.rutas, &b.dek)
        .map_err(|e| format!("No se pudo leer la conexión al servidor: {e}"))?;
    let a = docu_local::remoto::AlmacenS3::new(&cfg).map_err(|e| format!("No se pudo conectar a RustFS: {e}"))?;
    Ok(Box::new(a))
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
    if n == 0 {
        log::debug!("Rollback de staging en la bóveda ({staging}): 0 archivos descartados.");
    } else {
        log::warn!("Rollback de staging en la bóveda ({staging}): {n} archivos descartados.");
    }
    Ok(n)
}

/// Lista los archivos de la subcarpeta (recursivo, sin papelera ni staging).
pub fn list_rustfs_files(cliente: &str, rp: &str, revision: &str, subfolder: &str) -> Result<Vec<RustfsFileInfo>, String> {
    let prefijo = format!("{}{}/", prefijo_revision(cliente, rp, revision), subfolder);
    con_boveda(|c, _| listar_objetos(c, &prefijo))
}

/// Elimina definitivamente todos los archivos de `(cliente, rp)` y `categoria` (p. ej. `"Cedulas_de_cuotas"` o
/// `"Nominas"`) en todas las revisiones y `"GENERAL"`, limpiando inmediatamente los `.enc` locales y encolando
/// el borrado en RustFS.
pub fn eliminar_objetos_rp_categoria(cliente: &str, rp: &str, categoria: &str) -> Result<usize, String> {
    let n = con_boveda(|c, b| eliminar_objetos_rp_categoria_en(c, b, cliente, rp, categoria))?;
    if n > 0 {
        log::info!(
            "Eliminados {n} objeto(s) locales y encolados para borrado remoto ({cliente}/{rp}/*/{categoria})"
        );
        crate::sync_local::notificar_cambios_locales();
    }
    Ok(n)
}

/// Elimina definitivamente un objeto por su clave (borra `.enc` local y marca `PENDIENTE_BORRADO`).
pub fn eliminar_objeto_definitivo(llave: &str) -> Result<bool, String> {
    let eliminado = con_boveda(|c, b| eliminar_objeto_definitivo_en(c, b, llave))?;
    if eliminado {
        log::info!("Objeto eliminado localmente y encolado para borrado remoto: {llave}");
        crate::sync_local::notificar_cambios_locales();
    }
    Ok(eliminado)
}

/// Manda un archivo a la papelera de su subcarpeta: `.../<Subcarpeta>/Trash/<archivo>`. Si no está en la ruta
/// esperada, se busca por nombre dentro de la subcarpeta de la revisión.
pub fn move_file_to_trash(cliente: &str, rp: &str, revision: &str, subfolder: &str, filename: &str) -> Result<String, String> {
    let carpeta = format!("{}{}/", prefijo_revision(cliente, rp, revision), subfolder);
    let esperada = normalizar_clave_remota(&format!("{carpeta}{}", sanitize_path_component(filename)));
    con_boveda(|c, _| {
        let clave = if existe_objeto(c, &esperada)? {
            esperada.clone()
        } else {
            let limpio_busq = normalizar_nombre_busqueda(&sanitize_path_component(filename));
            let orig_busq = normalizar_nombre_busqueda(filename);
            listar_objetos(c, &carpeta)?
                .into_iter()
                .find(|f| {
                    let k_busq = normalizar_nombre_busqueda(&f.key);
                    k_busq.ends_with(&limpio_busq) || k_busq.ends_with(&orig_busq)
                })
                .map(|f| f.key)
                .ok_or_else(|| format!("No se encontró el archivo '{filename}' en {carpeta}"))?
        };
        let destino = reemplazar_subcarpeta_a_trash(&clave, subfolder);
        a_papelera(c, &clave, &destino)?;
        log::info!("Archivo a la papelera: {clave} -> {destino}");
        Ok(destino)
    })
}

/// Manda a la papelera todos los archivos de una subcarpeta, conservando su estructura interna.
pub fn move_all_files_to_trash(cliente: &str, rp: &str, revision: &str, subfolder: &str) -> Result<usize, String> {
    let prefijo = format!("{}{}/", prefijo_revision(cliente, rp, revision), subfolder);
    con_boveda(|c, _| prefijo_a_papelera(c, &prefijo, |k| reemplazar_subcarpeta_a_trash(k, subfolder)))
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

    if renombrar_seguro(src, &dst).is_err() {
        if src.is_file() {
            fs::copy(src, &dst).map_err(|e| {
                format!("Error copiando archivo hacia Trash ({} -> {}): {}", src.display(), dst.display(), e)
            })?;
            eliminar_archivo_seguro(src).map_err(|e| {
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
        let local_path = unir_ruta_relativa(&cedulas_cache, &f.filename);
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
    fn archivos_sin_cliente_ni_rp_no_se_guardan_y_se_limpian() {
        let mut c = conectar();
        let (_d, b) = boveda_temporal();
        assert!(es_clave_sin_contexto("GENERAL/GENERAL/GENERAL/Nominas/a.xml"));
        assert!(es_clave_sin_contexto("\\general\\General\\x.pdf"));
        assert!(!es_clave_sin_contexto("GENERAL/A123/GENERAL/Nominas/a.xml"));
        assert!(!es_clave_sin_contexto("CLIENTE/Y5410204108/GENERAL/Nominas/a.xml"));
        let e = guardar_objeto(&mut *c, &b, "GENERAL/GENERAL/GENERAL/Nominas/a.xml", CATEGORIA_NOMINAS, "ACTIVO", &b"x"[..]);
        assert!(e.unwrap_err().contains("falta el cliente"));

        // Filas que ya existían (de versiones anteriores): se borran, con su copia cifrada, y quedan para RustFS.
        let huerfana = Uuid::now_v7();
        let g = b.guardar(&huerfana, &b"x"[..]).unwrap();
        c.execute(
            "INSERT INTO vault_objects (id, s3_key, categoria, sha256, size_bytes, nombre_original, estado, sync_state)
             VALUES ($1, 'GENERAL/GENERAL/GENERAL/Nominas/a.xml', 'Nominas', $2, 1, 'a.xml', 'ACTIVO', 'SINCRONIZADO')",
            &[&huerfana, &g.sha256],
        )
        .unwrap();
        let buena = "CLIENTE/Y5410204108/GENERAL/Nominas/a.xml";
        guardar_objeto(&mut *c, &b, buena, CATEGORIA_NOMINAS, "ACTIVO", &b"y"[..]).unwrap();
        assert_eq!(limpiar_archivos_sin_contexto_en(&mut *c, &b).unwrap(), 1);
        assert!(!b.existe(&huerfana));
        let (estado, sync): (String, String) = {
            let f = c.query_one("SELECT estado, sync_state FROM vault_objects WHERE id = $1", &[&huerfana]).unwrap();
            (f.get(0), f.get(1))
        };
        assert_eq!((estado.as_str(), sync.as_str()), ("ELIMINADO", "PENDIENTE_BORRADO"));
        assert!(existe_objeto(&mut *c, buena).unwrap(), "lo que sí tiene cliente y registro patronal no se toca");
        assert_eq!(limpiar_archivos_sin_contexto_en(&mut *c, &b).unwrap(), 0, "idempotente");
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

    #[test]
    fn eliminar_objetos_rp_categoria_limpia_revisiones_general_y_permite_resubir() {
        let mut c = conectar();
        let (_d, b) = boveda_temporal();

        // Claves con acentos NFD/NFC, mayúsculas/minúsculas variadas, revisión específica y GENERAL.
        let k_rev = "EMPRESA N\u{00d3}MINA/RP123/REV 1/Cedulas_de_cuotas/enero.pdf";
        let k_gen = "Empresa No\u{0301}mina/rp123/GENERAL/cedulas_de_cuotas/2025/febrero.pdf";
        let k_nom = "EMPRESA NÓMINA/RP123/REV 1/Nominas/pago.xml";
        let k_trash = "EMPRESA NÓMINA/RP123/REV 1/Cedulas_de_cuotas/Trash/viejo.pdf";

        let g1 = guardar_objeto(&mut *c, &b, k_rev, CATEGORIA_CEDULAS, "ACTIVO", &b"pdf-ene"[..]).unwrap();
        let g2 = guardar_objeto(&mut *c, &b, k_gen, CATEGORIA_CEDULAS, "ACTIVO", &b"pdf-feb"[..]).unwrap();
        let g3 = guardar_objeto(&mut *c, &b, k_nom, CATEGORIA_NOMINAS, "ACTIVO", &b"<xml/>"[..]).unwrap();
        let g4 = guardar_objeto(&mut *c, &b, k_trash, CATEGORIA_CEDULAS, "TRASH", &b"old"[..]).unwrap();

        assert!(b.existe(&g1.id) && b.existe(&g2.id) && b.existe(&g3.id) && b.existe(&g4.id));

        // Limpiar solo Cedulas_de_cuotas para (EMPRESA NÓMINA, RP123) usando NFD en cliente.
        let n = eliminar_objetos_rp_categoria_en(&mut *c, &b, "Empresa No\u{0301}mina", "RP123", "Cedulas_de_cuotas").unwrap();
        assert_eq!(n, 2);

        // Los `.enc` de las cédulas desaparecieron; Nóminas y Trash siguen intactos.
        assert!(!b.existe(&g1.id));
        assert!(!b.existe(&g2.id));
        assert!(b.existe(&g3.id));
        assert!(b.existe(&g4.id));

        // `listar_objetos` ya no devuelve las cédulas eliminadas.
        assert!(listar_objetos(&mut *c, "EMPRESA NÓMINA/RP123/REV 1/Cedulas_de_cuotas/").unwrap().is_empty());
        assert!(listar_objetos(&mut *c, "Empresa Nómina/rp123/GENERAL/cedulas_de_cuotas/").unwrap().is_empty());
        assert_eq!(listar_objetos(&mut *c, "EMPRESA NÓMINA/RP123/REV 1/Nominas/").unwrap().len(), 1);

        // Filas marcadas ELIMINADO + PENDIENTE_BORRADO + local_present = 0.
        let f = c
            .query_one("SELECT estado, sync_state, local_present FROM vault_objects WHERE id = $1", &[&g1.id])
            .unwrap();
        assert_eq!(
            (f.get::<_, String>(0), f.get::<_, String>(1), f.get::<_, bool>(2)),
            ("ELIMINADO".into(), "PENDIENTE_BORRADO".into(), false)
        );

        // Resubir exactamente la misma clave debe funcionar limpiamente (ON CONFLICT resetea a ACTIVO/PENDIENTE_SUBIDA).
        let g1_nuevo = guardar_objeto(&mut *c, &b, k_rev, CATEGORIA_CEDULAS, "ACTIVO", &b"pdf-ene-v2"[..]).unwrap();
        assert!(b.existe(&g1_nuevo.id));
        assert_eq!(leer_objeto(&mut *c, &b, k_rev, &sin_remoto).unwrap(), b"pdf-ene-v2");
        assert_eq!(listar_objetos(&mut *c, "EMPRESA NÓMINA/RP123/REV 1/Cedulas_de_cuotas/").unwrap().len(), 1);

        // `eliminar_objeto_definitivo_en` también limpia `.enc` y marca PENDIENTE_BORRADO.
        assert!(eliminar_objeto_definitivo_en(&mut *c, &b, k_rev).unwrap());
        assert!(!b.existe(&g1_nuevo.id));
        assert!(!existe_objeto(&mut *c, k_rev).unwrap());
    }

    // ── Herramientas de investigación sobre los datos reales del perfil ──

    #[test]
    #[ignore]
    // Diagnóstico de la base real: correr explícitamente con --ignored y DOCU_PRUEBA_BASE_REAL=1 (sin ella usa la base temporal)
    fn test_diagnose_unlinked_pdfs() {
        let key = "NORTEÑA DE PRUEBA/A0000101101/REVISION 1_2024/Cedulas_de_cuotas/septiembre 24.pdf";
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
