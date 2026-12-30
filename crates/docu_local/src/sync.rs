//! Ciclo de sincronización de dos vías con el servidor central (Fase 6, sección 10.3).
//!
//! Orden de un ciclo:
//! 1. **Subida**: la cola `sync_salida` va en lotes a `sync_aplicar_lote`. Cada resultado se aplica en local:
//!    `fusionado` cambia el id local por el del servidor (9.4); `descartado`/`rechazado`/`parcial` vuelven a
//!    leer la fila del servidor para quedar iguales; `error` se reintenta en el siguiente ciclo (hasta 5 veces).
//! 2. **Bajada**: `sync_cambios_desde` con el cursor `(xid, seq)` guardado; cada cambio se aplica con LWW por
//!    campo ([`crate::aplicar::aplicar_cambio`]) sin volver a encolarse.
//! 3. **Archivos**: se suben los objetos `PENDIENTE_SUBIDA` de la bóveda y se bajan (cifrándolos) los que
//!    están en RustFS y faltan en este equipo.
//!
//! Solo se sale a la red aquí: el resto del programa trabaja con la base y la bóveda locales.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde_json::{json, Map, Value};
use sqlx::postgres::PgPool;
use sqlx::sqlite::SqliteArguments;
use sqlx::types::Json;
use sqlx::{Arguments, Connection, Row, SqliteConnection};
use uuid::Uuid;

use crate::aplicar::{aplicar_cambio, fusionar_local, marcar_bajada, tabla, upsert_fila};
use crate::boveda::Boveda;
use crate::esquema::{self, catalogo};
use crate::fs_util::normalizar_clave_remota;
use crate::remoto::AlmacenObjetos;
use crate::valores::{campos_hacia_pg, desde_pg};
use crate::{BaseLocal, Error, Resultado};

/// Filas de la cola por lote de subida.
const LOTE_SUBIDA: i64 = 500;
/// Cambios por página de bajada.
const LOTE_BAJADA: i32 = 1000;
/// Filas por lote al descargar columnas pendientes.
const LOTE_COLUMNAS: i64 = 2000;
/// Intentos de una entrada con `error` antes de dejarla en `ERROR`.
const MAX_INTENTOS: i64 = 5;

/// Resumen de un ciclo.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ResumenSync {
    pub subidos: u64,
    pub fusionados: u64,
    pub rechazados: u64,
    pub con_error: u64,
    pub bajados: u64,
    pub archivos_subidos: u64,
    pub archivos_bajados: u64,
    pub archivos_con_error: u64,
    /// Archivos de este equipo replicados en la papelera o borrados en RustFS.
    pub archivos_retirados: u64,
    /// Archivos que el otro equipo mandó a la papelera o borró (aquí pasan a la papelera local).
    pub archivos_retirados_remotos: u64,
}

impl ResumenSync {
    pub fn texto(&self) -> String {
        format!(
            "subidos {} (fusionados {}, rechazados {}, con error {}), bajados {}, archivos subidos {}, archivos bajados {}{}",
            self.subidos,
            self.fusionados,
            self.rechazados,
            self.con_error,
            self.bajados,
            self.archivos_subidos,
            self.archivos_bajados,
            if self.archivos_con_error > 0 { format!(", archivos con error {}", self.archivos_con_error) } else { String::new() }
        ) + &if self.archivos_retirados + self.archivos_retirados_remotos > 0 {
            format!(
                ", archivos a la papelera: {} de este equipo, {} del otro",
                self.archivos_retirados, self.archivos_retirados_remotos
            )
        } else {
            String::new()
        }
    }
}

/// Identificador de este equipo (lo crea [`esquema::aplicar_esquema`]).
pub async fn dispositivo(base: &BaseLocal) -> Resultado<Uuid> {
    let d = esquema::estado(&base.lectura, "dispositivo").await?.ok_or_else(|| Error::otro("la base local no tiene dispositivo"))?;
    Uuid::parse_str(&d).map_err(|e| Error::otro(format!("dispositivo inválido: {e}")))
}

/// Ciclo completo: subida, bajada y archivos.
pub async fn sincronizar(
    base: &BaseLocal,
    pg: &PgPool,
    almacen: Arc<dyn AlmacenObjetos>,
    boveda: &Boveda,
) -> Resultado<ResumenSync> {
    crate::remoto::verificar_version_servidor(pg).await?;
    let disp = dispositivo(base).await?;
    let mut r = ResumenSync::default();
    subir(base, pg, &disp, &mut r).await?;
    bajar(base, pg, &disp, &mut r).await?;
    sincronizar_archivos(base, almacen, boveda, &mut r).await?;
    let ahora = chrono::Utc::now().to_rfc3339();
    esquema::fijar_estado(&base.escritura, "ultima_sync", Some(&ahora)).await?;
    Ok(r)
}

/// Sube lo pendiente de este equipo (filas y archivos) sin bajar nada. Para la base creada sin servidor.
pub async fn subir_pendientes(
    base: &BaseLocal,
    pg: &PgPool,
    almacen: Arc<dyn AlmacenObjetos>,
    boveda: &Boveda,
) -> Resultado<ResumenSync> {
    crate::remoto::verificar_version_servidor(pg).await?;
    let disp = dispositivo(base).await?;
    let mut r = ResumenSync::default();
    subir(base, pg, &disp, &mut r).await?;
    sincronizar_archivos(base, almacen, boveda, &mut r).await?;
    Ok(r)
}

/// Solo la base de datos: sube y baja cambios sin tocar los archivos de la bóveda. Para los avisos de permisos.
pub async fn sincronizar_solo_bd(base: &BaseLocal, pg: &PgPool) -> Resultado<ResumenSync> {
    crate::remoto::verificar_version_servidor(pg).await?;
    let disp = dispositivo(base).await?;
    let mut r = ResumenSync::default();
    subir(base, pg, &disp, &mut r).await?;
    bajar(base, pg, &disp, &mut r).await?;
    Ok(r)
}

/// Cambios de este equipo que todavía no llegaron al servidor: filas de la cola de salida sin enviar y archivos
/// de la bóveda pendientes de subir, bajar o borrar.
pub async fn pendientes_locales(base: &BaseLocal) -> Resultado<i64> {
    let salida: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sync_salida WHERE estado <> 'ENVIADO'").fetch_one(&base.lectura).await?;
    let archivos: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM vault_objects WHERE sync_state IN ('PENDIENTE_SUBIDA','PENDIENTE_TRASH','PENDIENTE_BORRADO')",
    )
    .fetch_one(&base.lectura)
    .await?;
    Ok(salida + archivos)
}

// ---------------------------------------------------------------------------
// Subida
// ---------------------------------------------------------------------------

struct Entrada {
    seq: i64,
    tabla: String,
    id: Uuid,
    op: String,
}

async fn subir(base: &BaseLocal, pg: &PgPool, disp: &Uuid, r: &mut ResumenSync) -> Resultado<()> {
    let mut desde: i64 = 0;
    loop {
        let filas = sqlx::query(
            "SELECT seq, tabla, id, op, campos, hlc FROM sync_salida WHERE estado = 'PENDIENTE' AND seq > ? ORDER BY seq LIMIT ?",
        )
        .bind(desde)
        .bind(LOTE_SUBIDA)
        .fetch_all(&base.escritura)
        .await?;
        if filas.is_empty() {
            return Ok(());
        }
        let mut entradas = Vec::with_capacity(filas.len());
        let mut lote = Vec::with_capacity(filas.len());
        for f in &filas {
            let e = Entrada { seq: f.try_get("seq")?, tabla: f.try_get("tabla")?, id: f.try_get("id")?, op: f.try_get("op")? };
            let campos: Option<String> = f.try_get("campos")?;
            let hlc: String = f.try_get("hlc")?;
            let t = tabla(&e.tabla)?;
            let campos = match campos.as_deref().map(serde_json::from_str::<Value>) {
                Some(Ok(v)) => campos_hacia_pg(t, &v),
                Some(Err(err)) => return Err(Error::otro(format!("sync_salida {}: campos inválidos: {err}", e.seq))),
                // Un borrado no lleva campos: se manda un objeto vacío, no `null`. Con el JSON `null` el servidor
                // anterior a 0.6.15 rechazaba todos los borrados («cannot delete from scalar»).
                None => json!({}),
            };
            let campos = limpiar_nulos_insercion(&e.op, campos);
            lote.push(json!({"tabla": e.tabla, "id": e.id.to_string(), "op": e.op, "campos": campos, "hlc": hlc}));
            desde = e.seq;
            entradas.push(e);
        }
        let resp: Value = crate::remoto::con_limite(
            "el envío de cambios al servidor",
            sqlx::query_scalar("SELECT public.sync_aplicar_lote($1, $2)").bind(disp).bind(Json(Value::Array(lote))).fetch_one(pg),
        )
        .await?;
        let resultados = resp["resultados"].as_array().cloned().unwrap_or_default();

        // Filas que hay que volver a leer del servidor (el servidor no aceptó todo lo que mandamos).
        // Red fuera de la transacción local: las filas a releer se calculan con los resultados (sin tocar la base)
        // y se descargan del servidor antes de abrir la escritura local. Si la descarga falla, nada queda a medias.
        let releer = filas_a_releer(&entradas, &resultados);
        let mut por_tabla: std::collections::BTreeMap<String, Vec<Uuid>> = std::collections::BTreeMap::new();
        for (t, id) in releer {
            por_tabla.entry(t).or_default().push(id);
        }
        let mut descargadas = Vec::new();
        for (t, ids) in por_tabla {
            let mut filas = leer_filas_servidor(pg, &t, &ids).await?;
            descargadas.extend(ids.into_iter().map(|id| (t.clone(), id, filas.remove(&id))));
        }
        let mut con = base.escritura.acquire().await?;
        let mut tx = con.begin().await?;
        sqlx::query("PRAGMA defer_foreign_keys = ON").execute(&mut *tx).await?;
        marcar_bajada(&mut tx, true).await?;
        for (pos, e) in entradas.iter().enumerate() {
            let res = resultados.iter().find(|x| x["i"].as_i64() == Some(pos as i64 + 1)).cloned().unwrap_or(Value::Null);
            let estado = res["estado"].as_str().unwrap_or("error");
            let mensaje = res["mensaje"].as_str().map(str::to_string);
            match estado {
                "error" => {
                    r.con_error += 1;
                    log::warn!("sync: el servidor no aplicó {} {} {}: {}", e.op, e.tabla, e.id, mensaje.as_deref().unwrap_or("?"));
                    sqlx::query(
                        "UPDATE sync_salida SET intentos = intentos + 1, ultimo_error = ?,
                             estado = CASE WHEN intentos + 1 >= ? THEN 'ERROR' ELSE 'PENDIENTE' END WHERE seq = ?",
                    )
                    .bind(&mensaje)
                    .bind(MAX_INTENTOS)
                    .bind(e.seq)
                    .execute(&mut *tx)
                    .await?;
                    continue;
                }
                "fusionado" => {
                    r.fusionados += 1;
                    if let Some(srv) = res["id_servidor"].as_str().and_then(|s| Uuid::parse_str(s).ok()) {
                        fusionar_local(&mut tx, tabla(&e.tabla)?, &e.id, &srv).await?;
                    }
                }
                "rechazado" => {
                    r.rechazados += 1;
                    log::warn!("sync: cambio rechazado en {} {}: {}", e.tabla, e.id, mensaje.as_deref().unwrap_or(""));
                }
                "descartado" => {
                    if res["eliminar_local"].as_bool() == Some(true) {
                        sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM {} WHERE id = ?", q(&e.tabla))))
                            .bind(e.id)
                            .execute(&mut *tx)
                            .await?;
                    }
                }
                "parcial" => {}
                _ => {}
            }
            if let Some(v) = res.get("version").filter(|v| !v.is_null()) {
                // exportaciones_reportes: el servidor asignó la siguiente versión libre (9.4.6).
                sqlx::query(sqlx::AssertSqlSafe(format!("UPDATE {} SET version = ? WHERE id = ?", q(&e.tabla))))
                    .bind(v.as_i64())
                    .bind(e.id)
                    .execute(&mut *tx)
                    .await?;
            }
            r.subidos += 1;
            sqlx::query("UPDATE sync_salida SET estado = 'ENVIADO', ultimo_error = ? WHERE seq = ?")
                .bind(&mensaje)
                .bind(e.seq)
                .execute(&mut *tx)
                .await?;
        }
        for (t, id, fila) in &descargadas {
            aplicar_fila_releida(&mut tx, t, id, fila.as_ref()).await?;
        }
        if let Some(h) = resp["hlc_servidor"].as_str() {
            esquema::observar_hlc(&mut *tx, h).await?;
        }
        marcar_bajada(&mut tx, false).await?;
        tx.commit().await?;
        drop(con);
        // Las entradas ya enviadas no hacen falta (la versión de cada campo queda en sync_versiones_campo).
        sqlx::query("DELETE FROM sync_salida WHERE estado = 'ENVIADO' AND seq <= ?").bind(desde).execute(&base.escritura).await?;
    }
}

/// Quita las claves de primer nivel con valor `null` cuando `op` es `INSERT`.
///
/// La captura local de un alta incluye todas las columnas, también las vacías. Si la fila ya existe
/// en el servidor (fusión por clave natural), un `null` con HLC más reciente borraría el dato bueno
/// del servidor (p. ej. `analistas.usuario_pg`). Para filas nuevas el servidor ya ignora los `null`,
/// así que omitirlos es equivalente. Un borrado intencional de campo viaja como `UPDATE` con `null`
/// y no se toca. Tampoco se eliminan `null` anidados dentro de columnas JSON, `false`, `0` ni `""`.
fn limpiar_nulos_insercion(op: &str, mut campos: Value) -> Value {
    if op == "INSERT" && let Some(obj) = campos.as_object_mut() {
        obj.retain(|_, v| !v.is_null());
    }
    campos
}

/// Filas que el servidor no aceptó tal cual o que fusionó con otra existente y hay que releer para dejar la base
/// local igual que el servidor. Una fila `fusionado` se relee siempre con su `id_servidor` (aunque no traiga
/// `campos_descartados`), porque la fila local conserva vacíos que en el servidor sí tienen dato. Se calcula solo
/// con los resultados, antes de abrir la transacción local.
fn filas_a_releer(entradas: &[Entrada], resultados: &[Value]) -> BTreeSet<(String, Uuid)> {
    let nulo = Value::Null;
    let mut releer = BTreeSet::new();
    for (pos, e) in entradas.iter().enumerate() {
        let res = resultados.iter().find(|x| x["i"].as_i64() == Some(pos as i64 + 1)).unwrap_or(&nulo);
        match res["estado"].as_str().unwrap_or("error") {
            "fusionado" => {
                if let Some(srv) = res["id_servidor"].as_str().and_then(|s| Uuid::parse_str(s).ok()) {
                    releer.insert((e.tabla.clone(), srv));
                }
            }
            "rechazado" | "parcial" => {
                releer.insert((e.tabla.clone(), e.id));
            }
            "descartado" if res["eliminar_local"].as_bool() != Some(true) => {
                releer.insert((e.tabla.clone(), e.id));
            }
            _ => {}
        }
    }
    releer
}

/// Lee varias filas de una tabla del servidor en una sola consulta (las que ya no existen no vienen). Hace red: no
/// llamar con una transacción local abierta.
async fn leer_filas_servidor(pg: &PgPool, t: &str, ids: &[Uuid]) -> Resultado<std::collections::HashMap<Uuid, Value>> {
    tabla(t)?;
    let filas: Vec<(Uuid, Value)> = crate::remoto::con_limite(
        "la relectura de filas del servidor",
        sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT t.id, to_jsonb(t) FROM public.{} t WHERE t.id = ANY($1)", q(t))))
            .bind(ids)
            .fetch_all(pg),
    )
    .await?;
    Ok(filas.into_iter().collect())
}

/// Deja la fila local igual a la del servidor (o la borra si en el servidor no existe), sin pisar
/// ediciones locales que sigan pendientes en `sync_salida` (`estado <> 'ENVIADO'`).
///
/// Las entradas del lote actual ya están marcadas `ENVIADO` en esta misma transacción, así que solo
/// se sobreponen las que quedaron pendientes o en error. Si hay un `DELETE` pendiente, no se vuelve
/// a crear la fila. En entradas `INSERT` solo se sobreponen valores no `null` (para no tapar datos
/// del servidor con columnas vacías); en `UPDATE` se sobreponen todos, incluido `null`.
async fn aplicar_fila_releida(con: &mut SqliteConnection, t: &str, id: &Uuid, fila: Option<&Value>) -> Resultado<()> {
    let tb = tabla(t)?;
    match fila.and_then(Value::as_object) {
        Some(obj_srv) => {
            let pendientes: Vec<(String, Option<String>)> = sqlx::query_as(
                "SELECT op, campos FROM sync_salida WHERE tabla = ? AND id = ? AND estado <> 'ENVIADO' ORDER BY seq",
            )
            .bind(t)
            .bind(id)
            .fetch_all(&mut *con)
            .await?;
            if pendientes.iter().any(|(op, _)| op == "DELETE") {
                return Ok(());
            }
            let mut combinado = obj_srv.clone();
            for (op, campos_raw) in pendientes {
                let Some(raw) = campos_raw.as_deref() else { continue };
                let v: Value = match serde_json::from_str(raw) {
                    Ok(v) => v,
                    Err(err) => {
                        log::warn!("sync: campos inválidos en sync_salida al releer {t} {id}: {err}");
                        continue;
                    }
                };
                let Value::Object(campos_pg) = campos_hacia_pg(tb, &v) else { continue };
                let es_insert = op == "INSERT";
                for (k, val) in campos_pg {
                    if k == "id" || (es_insert && val.is_null()) {
                        continue;
                    }
                    combinado.insert(k, val);
                }
            }
            upsert_fila(con, tb, &combinado).await?;
        }
        None => {
            sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM {} WHERE id = ?", q(t)))).bind(id).execute(&mut *con).await?;
        }
    }
    Ok(())
}

fn q(id: &str) -> String {
    format!("\"{}\"", id.replace('"', "\"\""))
}

// ---------------------------------------------------------------------------
// Bajada
// ---------------------------------------------------------------------------

async fn bajar(base: &BaseLocal, pg: &PgPool, disp: &Uuid, r: &mut ResumenSync) -> Resultado<()> {
    let mut cursor_xid = esquema::estado(&base.lectura, "cursor_xid").await?.unwrap_or_else(|| "0".into());
    let mut cursor_seq: i64 = esquema::estado(&base.lectura, "cursor_seq").await?.and_then(|s| s.parse().ok()).unwrap_or(0);
    loop {
        let pagina: Value = crate::remoto::con_limite(
            "la descarga de los cambios del servidor",
            sqlx::query_scalar("SELECT public.sync_cambios_desde($1::text::xid8, $2, $3, $4)")
                .bind(&cursor_xid)
                .bind(cursor_seq)
                .bind(disp)
                .bind(LOTE_BAJADA)
                .fetch_one(pg),
        )
        .await?;
        let cambios = pagina["cambios"].as_array().cloned().unwrap_or_default();
        let mut con = base.escritura.acquire().await?;
        let mut tx = con.begin().await?;
        sqlx::query("PRAGMA defer_foreign_keys = ON").execute(&mut *tx).await?;
        marcar_bajada(&mut tx, true).await?;
        let mut rps: BTreeSet<Uuid> = BTreeSet::new();
        for c in &cambios {
            let nombre = c["tabla"].as_str().unwrap_or("");
            let Some(t) = catalogo().tabla(nombre) else {
                // Tablas que solo viven en el servidor (bitácoras, etc.).
                continue;
            };
            let id = Uuid::parse_str(c["id"].as_str().unwrap_or("")).map_err(|e| Error::otro(format!("cambio sin id: {e}")))?;
            let op = c["op"].as_str().unwrap_or("");
            let hlc = c["hlc"].as_str().unwrap_or("");
            let campos: Option<&Map<String, Value>> = c["campos"].as_object();
            // Cambios hechos directo en el servidor (administración) no traen HLC: cuentan como de este momento.
            let hlc = if hlc.is_empty() { hlc_ahora_servidor() } else { hlc.to_string() };
            if TABLAS_CEDULAS.contains(&nombre) {
                // Antes (la fila aún existe si es un cambio o un borrado) y después (si es nueva).
                rps.extend(rp_de_cambio(&mut tx, nombre, &id, campos).await?);
            }
            aplicar_cambio(&mut tx, t, &id, op, campos, &hlc).await?;
            if TABLAS_CEDULAS.contains(&nombre) {
                rps.extend(rp_de_cambio(&mut tx, nombre, &id, campos).await?);
            }
            registrar_archivo_referido(&mut tx, nombre, op, campos).await?;
            r.bajados += 1;
        }
        cursor_xid = pagina["cursor_xid"].as_str().unwrap_or(&cursor_xid).to_string();
        cursor_seq = pagina["cursor_seq"].as_i64().unwrap_or(cursor_seq);
        if !rps.is_empty() {
            let mut todos: BTreeSet<String> = esquema::estado(&mut *tx, CLAVE_RP_POR_RECALCULAR)
                .await?
                .and_then(|j| serde_json::from_str(&j).ok())
                .unwrap_or_default();
            todos.extend(rps.iter().map(|u| u.to_string()));
            let j = serde_json::to_string(&todos).map_err(|e| Error::otro(e.to_string()))?;
            esquema::fijar_estado(&mut *tx, CLAVE_RP_POR_RECALCULAR, Some(&j)).await?;
        }
        esquema::fijar_estado(&mut *tx, "cursor_xid", Some(&cursor_xid)).await?;
        esquema::fijar_estado(&mut *tx, "cursor_seq", Some(&cursor_seq.to_string())).await?;
        marcar_bajada(&mut tx, false).await?;
        tx.commit().await?;
        if pagina["hay_mas"].as_bool() != Some(true) {
            break;
        }
    }
    // Se ejecuta después del bucle de `bajar` para asegurar que las tablas padre recién creadas en el servidor
    // (como los nuevos estatus `CORP 0x` o revisiones nuevas) ya existan en local antes de validar las FK.
    descargar_tablas_pendientes(base, pg, r).await?;
    descargar_columnas_pendientes(base, pg, r).await?;
    Ok(())
}

/// Descarga completas por lotes las tablas nuevas anotadas en `sync_estado.tablas_por_descargar`
/// (un equipo viejo descartó cambios de tablas que aún no conocía y adelantó su cursor).
/// Solo inserta filas ausentes en local, con `aplicando_bajada = 1`, y limpia el pendiente en la misma transacción.
/// Si el servidor todavía no tiene la tabla, advierte, conserva el pendiente y deja continuar la sincronización.
async fn descargar_tablas_pendientes(base: &BaseLocal, pg: &PgPool, r: &mut ResumenSync) -> Resultado<()> {
    let Some(raw) = esquema::estado(&base.lectura, esquema::CLAVE_TABLAS_POR_DESCARGAR).await? else {
        return Ok(());
    };
    let pendientes: Vec<String> = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => {
            log::warn!("sync: valor inválido en {}: {e}", esquema::CLAVE_TABLAS_POR_DESCARGAR);
            return Ok(());
        }
    };
    if pendientes.is_empty() {
        return Ok(());
    }

    let mut tx_pg =
        crate::remoto::con_limite("abrir la transacción de descarga de tablas pendientes", pg.begin()).await?;
    crate::remoto::con_limite(
        "fijar el aislamiento de descarga de tablas pendientes",
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx_pg),
    )
    .await?;

    let mut con = base.escritura.acquire().await?;
    let mut tx = con.begin().await?;
    sqlx::query("PRAGMA defer_foreign_keys = ON").execute(&mut *tx).await?;
    marcar_bajada(&mut tx, true).await?;

    let mut restantes: Vec<String> = Vec::new();
    let mut bajadas_total: u64 = 0;
    for nombre in pendientes {
        let Some(t) = catalogo().tabla(&nombre) else {
            log::warn!("sync: tabla pendiente '{nombre}' no existe en el catálogo local; se descarta.");
            continue;
        };
        if !crate::hidratacion::existe_tabla_remota(&mut tx_pg, &nombre).await? {
            log::warn!(
                "sync: el servidor aún no tiene la tabla '{nombre}'; se conserva pendiente para la próxima sincronización."
            );
            restantes.push(nombre);
            continue;
        }
        let res = crate::hidratacion::descargar_tabla(
            &mut tx,
            &mut tx_pg,
            t,
            crate::hidratacion::OpcionesDescargaTabla {
                solo_faltantes: true,
                rellenar_fechas: false,
                registrar_archivos: false,
            },
            |_| {},
        )
        .await?;
        bajadas_total += res.aplicadas;
    }

    if restantes.is_empty() {
        esquema::fijar_estado(&mut *tx, esquema::CLAVE_TABLAS_POR_DESCARGAR, None).await?;
    } else {
        let j = serde_json::to_string(&restantes).map_err(|e| Error::otro(e.to_string()))?;
        esquema::fijar_estado(&mut *tx, esquema::CLAVE_TABLAS_POR_DESCARGAR, Some(&j)).await?;
    }

    crate::remoto::con_limite("cerrar la transacción de descarga de tablas pendientes", tx_pg.rollback()).await?;
    marcar_bajada(&mut tx, false).await?;
    tx.commit().await?;
    r.bajados += bajadas_total;
    Ok(())
}

/// Aplica en SQLite los valores del servidor de una fila para las columnas pendientes indicadas.
/// Se decide por columna: solo llena las que estén NULL en local y que no tengan en `sync_salida` ninguna entrada
/// no ENVIADA de la misma tabla e id con `op = 'DELETE'` o cuyo objeto JSON `campos` contenga esa llave (también
/// si su valor es `null`, porque la persona la borró a propósito). `campos` puede ser NULL.
/// El llamador debe activar `aplicando_bajada = 1` para no encolar cambios en `sync_salida`.
async fn aplicar_columnas_pendientes_fila(
    con: &mut SqliteConnection,
    t: &esquema::Tabla,
    cols_validas: &[String],
    id: &Uuid,
    obj: &Map<String, Value>,
) -> Resultado<u64> {
    let hay_delete: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM sync_salida \
          WHERE tabla = ? AND id = ? AND estado <> 'ENVIADO' AND op = 'DELETE')",
    )
    .bind(&t.tabla)
    .bind(id)
    .fetch_one(&mut *con)
    .await?;
    if hay_delete {
        return Ok(0);
    }

    let bloqueadas: BTreeSet<String> = sqlx::query_scalar::<_, String>(
        "SELECT DISTINCT e.key \
           FROM sync_salida s, \
                json_each(CASE \
                    WHEN s.campos IS NOT NULL AND json_valid(s.campos) \
                         THEN CASE WHEN json_type(s.campos) = 'object' THEN s.campos END \
                END) e \
          WHERE s.tabla = ? AND s.id = ? AND s.estado <> 'ENVIADO'",
    )
    .bind(&t.tabla)
    .bind(id)
    .fetch_all(&mut *con)
    .await?
    .into_iter()
    .collect();

    let mut sets: Vec<String> = Vec::new();
    let mut conds: Vec<String> = Vec::new();
    let mut args = SqliteArguments::default();
    for col in cols_validas {
        if bloqueadas.contains(col) {
            continue;
        }
        let Some(val) = obj.get(col).filter(|v| !v.is_null()) else {
            continue;
        };
        let Some(meta) = t.columna(col) else {
            continue;
        };
        let qc = q(col);
        sets.push(format!("{qc} = COALESCE({qc}, ?)"));
        conds.push(format!("{qc} IS NULL"));
        desde_pg(meta, Some(val))?.enlazar(&mut args)?;
    }
    if sets.is_empty() {
        return Ok(0);
    }
    args.add(*id).map_err(|e| Error::otro(e.to_string()))?;
    let sql_upd = format!(
        "UPDATE {} SET {} WHERE id = ? AND ({})",
        q(&t.tabla),
        sets.join(", "),
        conds.join(" OR ")
    );
    let res_upd = sqlx::query_with(sqlx::AssertSqlSafe(sql_upd), args).execute(&mut *con).await?;
    Ok(res_upd.rows_affected())
}

/// Descarga por lotes las columnas nuevas anotadas en `sync_estado.columnas_por_descargar`
/// (un equipo que migra desde un esquema anterior sin esas columnas necesita los valores que ya viven en el servidor).
/// Si el servidor todavía no tiene alguna columna (`pg_attribute`), advierte, conserva la marca y continúa sin error.
/// Actualiza por columna las que estén NULL en local y sin cambio pendiente propio en `sync_salida`,
/// con `aplicando_bajada = 1` (sin encolar nada), y limpia la marca en la misma transacción.
async fn descargar_columnas_pendientes(base: &BaseLocal, pg: &PgPool, r: &mut ResumenSync) -> Resultado<()> {
    let Some(raw) = esquema::estado(&base.lectura, esquema::CLAVE_COLUMNAS_POR_DESCARGAR).await? else {
        return Ok(());
    };
    let pendientes: BTreeMap<String, Vec<String>> = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => {
            log::warn!("sync: valor inválido en {}: {e}", esquema::CLAVE_COLUMNAS_POR_DESCARGAR);
            return Ok(());
        }
    };
    if pendientes.is_empty() {
        return Ok(());
    }

    let mut tx_pg =
        crate::remoto::con_limite("abrir la transacción de descarga de columnas pendientes", pg.begin()).await?;
    crate::remoto::con_limite(
        "fijar el aislamiento de descarga de columnas pendientes",
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx_pg),
    )
    .await?;

    let mut con = base.escritura.acquire().await?;
    let mut tx = con.begin().await?;
    sqlx::query("PRAGMA defer_foreign_keys = ON").execute(&mut *tx).await?;
    marcar_bajada(&mut tx, true).await?;

    let mut restantes: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut bajadas_total: u64 = 0;
    for (nombre_tabla, cols) in pendientes {
        let Some(t) = catalogo().tabla(&nombre_tabla) else {
            log::warn!("sync: tabla pendiente '{nombre_tabla}' no existe en el catálogo local; se descarta.");
            continue;
        };
        let mut cols_validas: Vec<String> = Vec::new();
        for c in cols {
            if t.columna(&c).is_some() {
                if !cols_validas.iter().any(|x| x == &c) {
                    cols_validas.push(c);
                }
            } else {
                log::warn!("sync: columna pendiente '{nombre_tabla}.{c}' no existe en el catálogo local; se descarta.");
            }
        }
        if cols_validas.is_empty() {
            continue;
        }
        if !crate::hidratacion::existe_tabla_remota(&mut tx_pg, &nombre_tabla).await? {
            log::warn!(
                "sync: el servidor aún no tiene la tabla '{nombre_tabla}'; se conservan sus columnas pendientes para la próxima sincronización."
            );
            restantes.insert(nombre_tabla, cols_validas);
            continue;
        }
        let presentes: Vec<String> = crate::remoto::con_limite(
            "revisar las columnas pendientes en el servidor",
            sqlx::query_scalar(
                "SELECT a.attname::text FROM pg_attribute a \
                  WHERE a.attrelid = to_regclass($1) AND a.attnum > 0 AND NOT a.attisdropped",
            )
            .bind(format!("public.{}", q(&nombre_tabla)))
            .fetch_all(&mut *tx_pg),
        )
        .await?;
        let faltantes: Vec<&String> = cols_validas.iter().filter(|c| !presentes.iter().any(|p| p == *c)).collect();
        if !faltantes.is_empty() {
            log::warn!(
                "sync: el servidor aún no tiene las columnas {faltantes:?} en '{nombre_tabla}'; se conservan pendientes para la próxima sincronización."
            );
            restantes.insert(nombre_tabla, cols_validas);
            continue;
        }

        let alguno_no_nulo = cols_validas
            .iter()
            .map(|c| format!("t.{} IS NOT NULL", q(c)))
            .collect::<Vec<_>>()
            .join(" OR ");
        let lista_cols = cols_validas
            .iter()
            .map(|c| format!("'{}'", c.replace('\'', "''")))
            .collect::<Vec<_>>()
            .join(", ");
        let sql_pg = format!(
            "SELECT t.id, \
                    (SELECT jsonb_object_agg(e.key, e.value) \
                       FROM jsonb_each(to_jsonb(t)) e \
                      WHERE e.key IN ({lista_cols})) AS vals \
               FROM public.{} t \
              WHERE t.id > $1 AND ({alguno_no_nulo}) \
              ORDER BY t.id \
              LIMIT {LOTE_COLUMNAS}",
            q(&nombre_tabla)
        );
        let mut ultimo = Uuid::nil();
        loop {
            let filas = crate::remoto::con_limite(
                "la descarga de columnas pendientes",
                sqlx::query(sqlx::AssertSqlSafe(sql_pg.clone())).bind(ultimo).fetch_all(&mut *tx_pg),
            )
            .await?;
            if filas.is_empty() {
                break;
            }
            for f in &filas {
                let id: Uuid = f.try_get("id")?;
                let vals: Value = f.try_get("vals")?;
                ultimo = id;
                let Value::Object(obj) = vals else {
                    return Err(Error::otro("valores de columnas pendientes no son un objeto"));
                };
                bajadas_total += aplicar_columnas_pendientes_fila(&mut tx, t, &cols_validas, &id, &obj).await?;
            }
            if (filas.len() as i64) < LOTE_COLUMNAS {
                break;
            }
        }
    }

    if restantes.is_empty() {
        esquema::fijar_estado(&mut *tx, esquema::CLAVE_COLUMNAS_POR_DESCARGAR, None).await?;
    } else {
        let j = serde_json::to_string(&restantes).map_err(|e| Error::otro(e.to_string()))?;
        esquema::fijar_estado(&mut *tx, esquema::CLAVE_COLUMNAS_POR_DESCARGAR, Some(&j)).await?;
    }

    crate::remoto::con_limite("cerrar la transacción de descarga de columnas pendientes", tx_pg.rollback()).await?;
    marcar_bajada(&mut tx, false).await?;
    tx.commit().await?;
    r.bajados += bajadas_total;
    Ok(())
}

/// `sync_estado`: registros patronales (JSON, arreglo de UUID) cuyas cédulas cambiaron en una bajada. La app
/// recalcula después las revisiones propias o con permiso de esos RP y vacía la lista (9.2).
pub const CLAVE_RP_POR_RECALCULAR: &str = "rp_por_recalcular";

/// Tablas de cédulas cuyo cambio obliga a recalcular los reportes de las revisiones del RP.
const TABLAS_CEDULAS: [&str; 4] = ["liquidaciones", "detalles_liquidaciones", "vinculaciones_obras_liquidaciones", "archivos_cedulas"];

/// Registro patronal de una fila de cédulas (por la fila local o por sus campos), si se puede saber.
async fn rp_de_cambio(
    con: &mut SqliteConnection,
    tabla: &str,
    id: &Uuid,
    campos: Option<&Map<String, Value>>,
) -> Resultado<Option<Uuid>> {
    let uuid_campo = |c: &str| campos.and_then(|m| m.get(c)).and_then(|v| v.as_str()).and_then(|t| Uuid::parse_str(t).ok());
    let (por_fila, liquidacion) = match tabla {
        "liquidaciones" | "archivos_cedulas" => {
            let r: Option<Option<Uuid>> =
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT id_registro_patronal FROM {tabla} WHERE id = ?")))
                    .bind(id)
                    .fetch_optional(&mut *con)
                    .await?;
            (r.flatten().or_else(|| uuid_campo("id_registro_patronal")), None)
        }
        _ => {
            let r: Option<Option<Uuid>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT l.id_registro_patronal FROM {tabla} x JOIN liquidaciones l ON l.id = x.id_liquidacion WHERE x.id = ?"
            )))
            .bind(id)
            .fetch_optional(&mut *con)
            .await?;
            (r.flatten(), uuid_campo("id_liquidacion"))
        }
    };
    if por_fila.is_some() {
        return Ok(por_fila);
    }
    let Some(l) = liquidacion else { return Ok(None) };
    let r: Option<Option<Uuid>> = sqlx::query_scalar("SELECT id_registro_patronal FROM liquidaciones WHERE id = ?")
        .bind(l)
        .fetch_optional(&mut *con)
        .await?;
    Ok(r.flatten())
}

/// HLC para un cambio sin HLC: la hora actual con el dispositivo "todo ceros" (el servidor).
fn hlc_ahora_servidor() -> String {
    format!("{:015}-{}", chrono::Utc::now().timestamp_millis(), "0".repeat(32))
}

/// Una fila nueva de `archivos_cedulas`/`exportaciones_reportes` apunta a un archivo que hay que bajar.
async fn registrar_archivo_referido(
    con: &mut SqliteConnection,
    tabla: &str,
    op: &str,
    campos: Option<&Map<String, Value>>,
) -> Resultado<()> {
    if op == "DELETE" || !(tabla == "archivos_cedulas" || tabla == "exportaciones_reportes") {
        return Ok(());
    }
    let Some(c) = campos else { return Ok(()) };
    let Some(llave_cruda) = c.get("rustfs_key").and_then(Value::as_str).filter(|s| !s.is_empty()) else { return Ok(()) };
    let llave = normalizar_clave_remota(llave_cruda);
    if llave.is_empty() {
        return Ok(());
    }
    let categoria = if tabla == "archivos_cedulas" { crate::boveda::CATEGORIA_CEDULAS } else { crate::boveda::CATEGORIA_ENTREGABLES };
    let nombre = llave.rsplit('/').next().unwrap_or(&llave);
    crate::boveda::registrar_pendiente_bajada(&mut *con, &llave, categoria, c.get("sha256").and_then(Value::as_str), nombre).await
}

// ---------------------------------------------------------------------------
// Archivos (bóveda ↔ RustFS)
// ---------------------------------------------------------------------------

/// Formato UTC de fechas en la base local (`strftime('%Y-%m-%dT%H:%M:%fZ','now')`).
const FORMATO_FECHA_BD: &str = "%Y-%m-%dT%H:%M:%S%.3fZ";

/// Normaliza una fecha RFC 3339 del almacén a UTC con milisegundos (formato de la base).
/// Si falta o no se puede leer, devuelve `None`.
fn normalizar_fecha_remota(cruda: Option<&str>) -> Option<String> {
    let texto = cruda?.trim();
    if texto.is_empty() {
        return None;
    }
    let fecha = chrono::DateTime::parse_from_rfc3339(texto).ok()?;
    Some(fecha.with_timezone(&chrono::Utc).format(FORMATO_FECHA_BD).to_string())
}

/// Prefijos de llaves cuya fecha `inserted_at` debe reflejar la fecha de subida en RustFS.
fn es_documento_o_membrete(llave: &str) -> bool {
    llave.starts_with("DOCUMENTOS/") || llave.starts_with("DOCUMENTOS_CLIENTE/") || llave.starts_with("MEMBRETES/")
}

/// Categoría según la ruta del objeto en RustFS (`<cliente>/<rp>/<revisión>/<categoría>/<archivo>`).
fn categoria_de(llave: &str) -> &'static str {
    let l = llave.to_lowercase();
    if l.starts_with("membretes/") {
        crate::boveda::CATEGORIA_MEMBRETES
    } else if l.starts_with("documentos/") || l.starts_with("documentos_cliente/") {
        crate::boveda::CATEGORIA_DOCUMENTOS
    } else if l.contains("/nominas/") {
        crate::boveda::CATEGORIA_NOMINAS
    } else if l.contains("entregable") || l.contains("/reportes/") {
        crate::boveda::CATEGORIA_ENTREGABLES
    } else {
        crate::boveda::CATEGORIA_CEDULAS
    }
}

pub async fn sincronizar_archivos(
    base: &BaseLocal,
    almacen: Arc<dyn AlmacenObjetos>,
    boveda: &Boveda,
    r: &mut ResumenSync,
) -> Resultado<()> {
    // 0. Papelera y bajas de este equipo, ANTES de subir: si se vuelve a subir un archivo con la misma clave, el
    //    anterior ya está en la papelera de RustFS y no se pisa.
    let a_papelera = sqlx::query(
        "SELECT id, s3_key, trash_s3_key, local_present FROM vault_objects WHERE sync_state = 'PENDIENTE_TRASH'",
    )
    .fetch_all(&base.lectura)
    .await?;
    for f in a_papelera {
        let (id, destino_crudo, origen_crudo, presente): (Uuid, String, Option<String>, bool) =
            (f.try_get(0)?, f.try_get(1)?, f.try_get(2)?, f.try_get(3)?);
        let origen_crudo = origen_crudo.unwrap_or_default();
        let origen = normalizar_clave_remota(&origen_crudo);
        let destino = normalizar_clave_remota(&destino_crudo);
        let a = almacen.clone();
        let (o2, d2) = (origen.clone(), destino.clone());
        let mut res = tokio::task::spawn_blocking(move || {
            if o2.is_empty() || d2.is_empty() {
                Err(Error::otro("sin origen o destino para papelera"))
            } else {
                a.mover(&o2, &d2)
            }
        })
        .await
        .map_err(|e| Error::otro(e.to_string()))?;
        if res.is_err() && presente && !destino.is_empty() {
            // Si mover falló (p. ej. el objeto nunca se subió a RustFS o falló el borrado remoto),
            // subir la copia local a la papelera y exigir que el origen quede eliminado en RustFS
            // antes de marcar SINCRONIZADO (HTTP 404 en borrar se trata como Ok).
            let datos = boveda.leer_bytes(&id)?.to_vec();
            let a = almacen.clone();
            let (o3, d3) = (origen.clone(), destino.clone());
            res = tokio::task::spawn_blocking(move || {
                a.subir(&d3, &datos)?;
                if !o3.is_empty() {
                    a.borrar(&o3)?;
                }
                Ok(())
            })
            .await
            .map_err(|e| Error::otro(e.to_string()))?;
        }
        marcar_archivo(base, &id, res.as_ref().err(), "SINCRONIZADO").await?;
        if res.is_ok() { r.archivos_retirados += 1 } else { r.archivos_con_error += 1 }
    }
    let a_borrar = sqlx::query("SELECT id, s3_key FROM vault_objects WHERE sync_state = 'PENDIENTE_BORRADO'")
        .fetch_all(&base.lectura)
        .await?;
    for f in a_borrar {
        let (id, llave_cruda): (Uuid, String) = (f.try_get(0)?, f.try_get(1)?);
        let llave = normalizar_clave_remota(&llave_cruda);
        let a = almacen.clone();
        let llave_alt = if llave_cruda != llave && !llave_cruda.is_empty() { Some(llave_cruda) } else { None };
        let res = tokio::task::spawn_blocking(move || {
            a.borrar(&llave)?;
            if let Some(alt) = llave_alt {
                let _ = a.borrar(&alt);
            }
            Ok::<(), Error>(())
        })
        .await
        .map_err(|e| Error::otro(e.to_string()))?;
        match res {
            Ok(()) => {
                sqlx::query("DELETE FROM vault_objects WHERE id = ?").bind(id).execute(&base.escritura).await?;
                boveda.eliminar(&id)?;
                r.archivos_retirados += 1;
            }
            Err(e) => {
                marcar_archivo(base, &id, Some(&e), "PENDIENTE_BORRADO").await?;
                r.archivos_con_error += 1;
            }
        }
    }

    // 1. Subir lo nuevo de este equipo (en RustFS van en claro, con la jerarquía de siempre: D5).
    let pendientes = sqlx::query("SELECT id, s3_key FROM vault_objects WHERE sync_state = 'PENDIENTE_SUBIDA' AND estado = 'ACTIVO'")
        .fetch_all(&base.lectura)
        .await?;
    for f in pendientes {
        let (id, llave): (Uuid, String) = (f.try_get(0)?, f.try_get(1)?);
        let llave_norm = normalizar_clave_remota(&llave);
        let datos = boveda.leer_bytes(&id)?;
        let a = almacen.clone();
        let (l2, d2) = (llave_norm, datos.to_vec());
        let res = tokio::task::spawn_blocking(move || a.subir(&l2, &d2)).await.map_err(|e| Error::otro(e.to_string()))?;
        marcar_archivo(base, &id, res.as_ref().err(), "SINCRONIZADO").await?;
        if res.is_ok() { r.archivos_subidos += 1 } else { r.archivos_con_error += 1 }
    }

    // 2. Todo lo que hay en RustFS y aún no está registrado en este equipo queda pendiente de bajar.
    let a = almacen.clone();
    let remotos_crudos = tokio::task::spawn_blocking(move || a.listar_con_fecha()).await.map_err(|e| Error::otro(e.to_string()))??;
    let filas_locales: Vec<(String, Option<String>, String)> =
        sqlx::query_as("SELECT s3_key, trash_s3_key, sync_state FROM vault_objects")
            .fetch_all(&base.lectura)
            .await?;
    let mut conocidos: BTreeSet<String> = BTreeSet::new();
    let mut en_retiro: BTreeSet<String> = BTreeSet::new();
    for (s3_key, trash_key, sync_state) in filas_locales {
        let k_norm = normalizar_clave_remota(&s3_key);
        let retiro = sync_state == "PENDIENTE_TRASH" || sync_state == "PENDIENTE_BORRADO";
        if !k_norm.is_empty() {
            conocidos.insert(k_norm.clone());
            if retiro {
                en_retiro.insert(k_norm);
            }
        }
        if let Some(tk) = trash_key.filter(|s| !s.is_empty()) {
            let tk_norm = normalizar_clave_remota(&tk);
            if !tk_norm.is_empty() {
                conocidos.insert(tk_norm.clone());
                if retiro {
                    en_retiro.insert(tk_norm);
                }
            }
        }
    }
    let mut remotos_map: BTreeMap<String, (String, Option<String>)> = BTreeMap::new();
    for (cruda, fecha_cruda) in remotos_crudos {
        if crate::boveda::llave_ignorada(&cruda) {
            continue;
        }
        let norm = normalizar_clave_remota(&cruda);
        if norm.is_empty() || crate::boveda::llave_ignorada(&norm) {
            continue;
        }
        let fecha_norm = normalizar_fecha_remota(fecha_cruda.as_deref());
        remotos_map
            .entry(norm)
            .and_modify(|(_, f)| {
                if f.is_none() {
                    *f = fecha_norm.clone();
                }
            })
            .or_insert((cruda, fecha_norm));
    }
    let remotos: BTreeSet<String> = remotos_map.keys().cloned().collect();
    for llave in remotos.iter().filter(|k| !conocidos.contains(*k) && !en_retiro.contains(*k)) {
        let nombre = llave.rsplit('/').next().unwrap_or(llave).to_string();
        crate::boveda::registrar_pendiente_bajada(&base.escritura, llave, categoria_de(llave), None, &nombre).await?;
        if let Some(fecha) = remotos_map.get(llave).and_then(|(_, f)| f.as_deref()) {
            sqlx::query("UPDATE vault_objects SET inserted_at = ? WHERE s3_key = ? AND sync_state = 'PENDIENTE_BAJADA'")
                .bind(fecha)
                .bind(llave)
                .execute(&base.escritura)
                .await?;
        }
    }

    // 2a. Reparar `inserted_at` de documentos y membretes ya bajados cuya fecha local es posterior a la subida
    //     en RustFS. En el equipo que subió el archivo `inserted_at` es anterior a la subida y no cambia.
    let candidatos_fecha: Vec<(Uuid, String, String)> = sqlx::query_as(
        "SELECT id, s3_key, inserted_at FROM vault_objects WHERE estado = 'ACTIVO' AND sync_state = 'SINCRONIZADO'",
    )
    .fetch_all(&base.lectura)
    .await?;
    let mut fechas_a_corregir: Vec<(Uuid, String)> = Vec::new();
    for (id, llave, inserted_at) in candidatos_fecha {
        let llave_norm = normalizar_clave_remota(&llave);
        if !es_documento_o_membrete(&llave_norm) {
            continue;
        }
        let Some(fecha_remota) = remotos_map.get(&llave_norm).and_then(|(_, f)| f.as_deref()) else {
            continue;
        };
        let Some(inserted_norm) = normalizar_fecha_remota(Some(&inserted_at)) else {
            continue;
        };
        if inserted_norm.as_str() > fecha_remota {
            fechas_a_corregir.push((id, fecha_remota.to_string()));
        }
    }
    if !fechas_a_corregir.is_empty() {
        let mut con = base.escritura.acquire().await?;
        let mut tx = con.begin().await?;
        for (id, fecha_remota) in fechas_a_corregir {
            sqlx::query("UPDATE vault_objects SET inserted_at = ? WHERE id = ?")
                .bind(fecha_remota)
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
    }

    // 2b. Lo que ya estaba sincronizado y desapareció de RustFS lo retiró el otro equipo: pasa a la papelera local
    //     (no se borra: la copia cifrada se conserva).
    let sincronizados = sqlx::query("SELECT id, s3_key FROM vault_objects WHERE estado = 'ACTIVO' AND sync_state = 'SINCRONIZADO'")
        .fetch_all(&base.lectura)
        .await?;
    for f in sincronizados {
        let (id, llave): (Uuid, String) = (f.try_get(0)?, f.try_get(1)?);
        let llave_norm = normalizar_clave_remota(&llave);
        if remotos.contains(&llave_norm) || crate::boveda::llave_ignorada(&llave_norm) {
            continue;
        }
        let mut destino = crate::boveda::llave_papelera(&llave_norm);
        if conocidos.contains(&destino) {
            destino = format!("{destino}~{}", id.simple());
        }
        sqlx::query(
            "UPDATE vault_objects SET estado = 'TRASH', trash_s3_key = s3_key, s3_key = ?,
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id = ?",
        )
        .bind(&destino)
        .bind(id)
        .execute(&base.escritura)
        .await?;
        r.archivos_retirados_remotos += 1;
    }

    // 2c. Lo que estaba por bajar y ya no está en RustFS (el otro equipo lo retiró antes): no hay nada que bajar.
    let por_bajar_ausentes: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT id, s3_key FROM vault_objects WHERE sync_state = 'PENDIENTE_BAJADA' AND local_present = 0")
            .fetch_all(&base.lectura)
            .await?;
    for (id, llave) in por_bajar_ausentes {
        let llave_norm = normalizar_clave_remota(&llave);
        if !remotos.contains(&llave_norm) {
            sqlx::query("DELETE FROM vault_objects WHERE id = ?").bind(id).execute(&base.escritura).await?;
            r.archivos_retirados_remotos += 1;
        }
    }

    // 3. Bajar y cifrar en la bóveda.
    let por_bajar = sqlx::query("SELECT id, s3_key, sha256 FROM vault_objects WHERE sync_state = 'PENDIENTE_BAJADA'")
        .fetch_all(&base.lectura)
        .await?;
    for f in por_bajar {
        let (id, llave, sha): (Uuid, String, String) = (f.try_get(0)?, f.try_get(1)?, f.try_get(2)?);
        let llave_norm = normalizar_clave_remota(&llave);
        let llave_cruda_remota = remotos_map.get(&llave_norm).map(|(cruda, _)| cruda.clone());
        let a = almacen.clone();
        let l2 = llave_norm.clone();
        let datos = match tokio::task::spawn_blocking(move || {
            match a.bajar(&l2) {
                Ok(d) => Ok(d),
                Err(err) => {
                    if let Some(cruda) = llave_cruda_remota.filter(|c| c != &l2) {
                        a.bajar(&cruda)
                    } else {
                        Err(err)
                    }
                }
            }
        })
        .await
        .map_err(|e| Error::otro(e.to_string()))?
        {
            Ok(d) => d,
            Err(e) => {
                log::warn!("sync: no se pudo bajar '{llave}': {e}");
                marcar_archivo(base, &id, Some(&e), "PENDIENTE_BAJADA").await?;
                r.archivos_con_error += 1;
                continue;
            }
        };
        let g = boveda.guardar_bytes(&id, &datos)?;
        if !sha.is_empty() && !sha.eq_ignore_ascii_case(&g.sha256) {
            log::warn!("sync: '{llave}' en RustFS no coincide con el sha256 registrado; se conserva la versión de RustFS.");
        }
        sqlx::query(
            "UPDATE vault_objects SET sha256 = ?, size_bytes = ?, sync_state = 'SINCRONIZADO', local_present = 1,
                 remote_synced_at = strftime('%Y-%m-%dT%H:%M:%fZ','now'), last_sync_error = NULL,
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id = ?",
        )
        .bind(&g.sha256)
        .bind(g.size_bytes as i64)
        .bind(id)
        .execute(&base.escritura)
        .await?;
        r.archivos_bajados += 1;
    }
    Ok(())
}

async fn marcar_archivo(base: &BaseLocal, id: &Uuid, error: Option<&Error>, estado_ok: &str) -> Resultado<()> {
    match error {
        None => {
            sqlx::query(
                "UPDATE vault_objects SET sync_state = ?, remote_synced_at = strftime('%Y-%m-%dT%H:%M:%fZ','now'),
                     last_sync_error = NULL, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id = ?",
            )
            .bind(estado_ok)
            .bind(id)
            .execute(&base.escritura)
            .await?;
        }
        Some(e) => {
            sqlx::query("UPDATE vault_objects SET sync_attempts = sync_attempts + 1, last_sync_error = ? WHERE id = ?")
                .bind(e.to_string())
                .bind(id)
                .execute(&base.escritura)
                .await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::Llave;
    use crate::inicio::preparar_base_local;
    use crate::perfil::RutasPerfil;
    use crate::remoto::AlmacenMemoria;

    async fn equipo(url: String, dir: &std::path::Path) -> (BaseLocal, PgPool, Boveda) {
        let rutas = RutasPerfil::new(dir);
        let dek = Llave::aleatoria();
        let u = url.clone();
        let conectar = || async move { sqlx::postgres::PgPoolOptions::new().max_connections(2).connect(&u).await.map_err(Error::from) };
        let (base, _) = preparar_base_local(&rutas, &dek, conectar, &|_| {}).await.unwrap();
        let pg = sqlx::postgres::PgPoolOptions::new().max_connections(2).connect(&url).await.unwrap();
        (base, pg, Boveda::new(rutas.boveda(), &dek))
    }

    async fn cliente_por_rfc(base: &BaseLocal, rfc: &str) -> Vec<(Uuid, String)> {
        sqlx::query_as("SELECT id, nombre FROM clientes WHERE upper(trim(rfc)) = ? ORDER BY id")
            .bind(rfc)
            .fetch_all(&base.lectura)
            .await
            .unwrap()
    }

    async fn razon_social(base: &BaseLocal, id: Uuid) -> Option<String> {
        sqlx::query_scalar("SELECT razon_social FROM clientes WHERE id = ?").bind(id).fetch_one(&base.lectura).await.unwrap()
    }

    async fn base_con_esquema(dir: &std::path::Path) -> (BaseLocal, Boveda) {
        let base = BaseLocal::abrir(&dir.join("db"), &crate::sqlite::LlaveBase::new([3; 32]), true).await.unwrap();
        let mut c = base.escritura.acquire().await.unwrap();
        crate::esquema::aplicar_esquema(&mut c, &Uuid::now_v7()).await.unwrap();
        drop(c);
        (base, Boveda::new(dir.join("vault"), &Llave::aleatoria()))
    }

    async fn estado_archivo(base: &BaseLocal, llave: &str) -> Option<(String, String)> {
        sqlx::query_as("SELECT estado, sync_state FROM vault_objects WHERE s3_key = ?")
            .bind(llave)
            .fetch_optional(&base.lectura)
            .await
            .unwrap()
    }

    /// Archivos entre dos equipos con un RustFS en memoria: subida, bajada, papelera, borrado y claves ignoradas.
    #[tokio::test(flavor = "multi_thread")]
    async fn archivos_papelera_y_borrado_entre_equipos() {
        let d = tempfile::tempdir().unwrap();
        let (a, bov_a) = base_con_esquema(&d.path().join("a")).await;
        let (b, bov_b) = base_con_esquema(&d.path().join("b")).await;
        let mem = Arc::new(AlmacenMemoria::default());
        mem.subir("C/RP/R/Nominas/.keep", b"").unwrap();
        mem.subir("C/RP/R/Nominas/Trash/viejo.xml", b"v").unwrap();
        mem.subir("C/RP/R/Cedulas_de_cuotas/.staging_X/s.pdf", b"s").unwrap();
        let almacen: Arc<dyn AlmacenObjetos> = mem.clone();
        let k = "C/RP/R/Nominas/a.xml";
        crate::boveda::registrar_nuevo(&a, &bov_a, k, crate::boveda::CATEGORIA_NOMINAS, "a.xml", &b"<a/>"[..]).await.unwrap();

        let mut r = ResumenSync::default();
        sincronizar_archivos(&a, almacen.clone(), &bov_a, &mut r).await.unwrap();
        assert_eq!((r.archivos_subidos, r.archivos_con_error), (1, 0));
        // B baja solo el archivo real (no .keep, papelera ni staging).
        let mut r = ResumenSync::default();
        sincronizar_archivos(&b, almacen.clone(), &bov_b, &mut r).await.unwrap();
        assert_eq!(r.archivos_bajados, 1);
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM vault_objects").fetch_one(&b.lectura).await.unwrap();
        assert_eq!(n, 1);

        // A lo manda a la papelera: RustFS lo mueve y B lo pasa a su papelera local.
        let papelera = crate::boveda::llave_papelera(k);
        crate::boveda::mover_a_papelera(&a, k, &papelera).await.unwrap();
        let mut r = ResumenSync::default();
        sincronizar_archivos(&a, almacen.clone(), &bov_a, &mut r).await.unwrap();
        assert_eq!(r.archivos_retirados, 1);
        assert!(mem.bajar(k).is_err() && mem.bajar(&papelera).unwrap() == b"<a/>");
        let mut r = ResumenSync::default();
        sincronizar_archivos(&b, almacen.clone(), &bov_b, &mut r).await.unwrap();
        assert_eq!(r.archivos_retirados_remotos, 1);
        assert_eq!(estado_archivo(&b, &papelera).await, Some(("TRASH".into(), "SINCRONIZADO".into())));

        // A la papelera sin haberse subido nunca: se sube la copia local directo a la papelera.
        let k2 = "C/RP/R/Nominas/b.xml";
        crate::boveda::registrar_nuevo(&a, &bov_a, k2, crate::boveda::CATEGORIA_NOMINAS, "b.xml", &b"<b/>"[..]).await.unwrap();
        crate::boveda::mover_a_papelera(&a, k2, &crate::boveda::llave_papelera(k2)).await.unwrap();
        let mut r = ResumenSync::default();
        sincronizar_archivos(&a, almacen.clone(), &bov_a, &mut r).await.unwrap();
        assert_eq!((r.archivos_retirados, r.archivos_subidos), (1, 0));
        assert!(mem.bajar(k2).is_err() && mem.bajar(&crate::boveda::llave_papelera(k2)).unwrap() == b"<b/>");

        // Borrado de algo ya subido: se borra en RustFS y desaparece del índice y de la bóveda.
        let k3 = "C/RP/R/Nominas/c.xml";
        let g = crate::boveda::registrar_nuevo(&a, &bov_a, k3, crate::boveda::CATEGORIA_NOMINAS, "c.xml", &b"<c/>"[..])
            .await
            .unwrap();
        sincronizar_archivos(&a, almacen.clone(), &bov_a, &mut ResumenSync::default()).await.unwrap();
        // B lo registra para bajar, pero A lo borra antes de que B lo baje.
        sqlx::query("UPDATE vault_objects SET estado = 'ELIMINADO', sync_state = 'PENDIENTE_BORRADO' WHERE s3_key = ?")
            .bind(k3)
            .execute(&a.escritura)
            .await
            .unwrap();
        crate::boveda::registrar_pendiente_bajada(&b.escritura, k3, crate::boveda::CATEGORIA_NOMINAS, None, "c.xml").await.unwrap();
        let mut r = ResumenSync::default();
        sincronizar_archivos(&a, almacen.clone(), &bov_a, &mut r).await.unwrap();
        assert_eq!(r.archivos_retirados, 1);
        assert!(mem.bajar(k3).is_err() && estado_archivo(&a, k3).await.is_none() && !bov_a.existe(&g.id));
        let mut r = ResumenSync::default();
        sincronizar_archivos(&b, almacen.clone(), &bov_b, &mut r).await.unwrap();
        assert_eq!((r.archivos_con_error, r.archivos_retirados_remotos), (0, 1));
        assert!(estado_archivo(&b, k3).await.is_none());
        a.cerrar().await;
        b.cerrar().await;
    }

    /// Borrar un objeto localmente (`.enc` ya eliminado y marcado `PENDIENTE_BORRADO`) lo elimina en RustFS,
    /// limpia su fila en `vault_objects` y una sincronización posterior NO lo resucita.
    #[tokio::test(flavor = "multi_thread")]
    async fn pendiente_borrado_no_resucita_tras_resync() {
        let d = tempfile::tempdir().unwrap();
        let (base, bov) = base_con_esquema(&d.path().join("eq")).await;
        let mem = Arc::new(AlmacenMemoria::default());
        let almacen: Arc<dyn AlmacenObjetos> = mem.clone();
        let k = "CLIENTE/RP/REV1/Cedulas_de_cuotas/enero.pdf";
        let g = crate::boveda::registrar_nuevo(&base, &bov, k, crate::boveda::CATEGORIA_CEDULAS, "enero.pdf", &b"%PDF"[..])
            .await
            .unwrap();

        let mut r = ResumenSync::default();
        sincronizar_archivos(&base, almacen.clone(), &bov, &mut r).await.unwrap();
        assert_eq!(r.archivos_subidos, 1);
        assert!(mem.bajar(k).is_ok());

        // Simular borrado definitivo local: se elimina el `.enc` y se marca PENDIENTE_BORRADO.
        bov.eliminar(&g.id).unwrap();
        assert!(!bov.existe(&g.id));
        sqlx::query("UPDATE vault_objects SET estado = 'ELIMINADO', sync_state = 'PENDIENTE_BORRADO', local_present = 0 WHERE id = ?")
            .bind(g.id)
            .execute(&base.escritura)
            .await
            .unwrap();

        let mut r = ResumenSync::default();
        sincronizar_archivos(&base, almacen.clone(), &bov, &mut r).await.unwrap();
        assert_eq!((r.archivos_retirados, r.archivos_con_error, r.archivos_bajados), (1, 0, 0));
        assert!(mem.bajar(k).is_err());
        assert!(estado_archivo(&base, k).await.is_none());

        // Un segundo ciclo no resucita el archivo.
        let mut r2 = ResumenSync::default();
        sincronizar_archivos(&base, almacen.clone(), &bov, &mut r2).await.unwrap();
        assert_eq!((r2.archivos_bajados, r2.archivos_subidos, r2.archivos_con_error), (0, 0, 0));
        assert!(estado_archivo(&base, k).await.is_none());
        base.cerrar().await;
    }

    /// Claves con `\` o acentos en NFD se normalizan a `/` + NFC sin descargas duplicadas.
    #[tokio::test(flavor = "multi_thread")]
    async fn claves_nfd_y_backslash_se_normalizan_sin_duplicar() {
        let d = tempfile::tempdir().unwrap();
        let (base, bov) = base_con_esquema(&d.path().join("eq")).await;
        let mem = Arc::new(AlmacenMemoria::default());
        let almacen: Arc<dyn AlmacenObjetos> = mem.clone();

        // El equipo ya tiene el archivo registrado y sincronizado con clave NFC + `/`.
        let k_nfc = "CLIENTE/RP/REV1/Cedulas_de_cuotas/Cédula_enero.pdf";
        crate::boveda::registrar_nuevo(&base, &bov, k_nfc, crate::boveda::CATEGORIA_CEDULAS, "Cédula_enero.pdf", &b"pdf1"[..])
            .await
            .unwrap();
        let mut r = ResumenSync::default();
        sincronizar_archivos(&base, almacen.clone(), &bov, &mut r).await.unwrap();
        assert_eq!(r.archivos_subidos, 1);

        // En RustFS aparece una variante con `\` y NFD para el mismo archivo, más un archivo nuevo con NFD + `\`.
        let k_variante_nfd = "CLIENTE\\RP\\REV1\\Cedulas_de_cuotas\\Ce\u{0301}dula_enero.pdf";
        mem.subir(k_variante_nfd, b"pdf1").unwrap();
        let k_nuevo_nfd = "CLIENTE\\RP\\REV1\\Nominas\\No\u{0301}mina_feb.xml";
        mem.subir(k_nuevo_nfd, b"<xml/>").unwrap();

        let mut r2 = ResumenSync::default();
        sincronizar_archivos(&base, almacen.clone(), &bov, &mut r2).await.unwrap();
        // Solo baja el archivo verdaderamente nuevo; no duplica el ya sincronizado.
        assert_eq!((r2.archivos_bajados, r2.archivos_con_error), (1, 0));
        let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM vault_objects").fetch_one(&base.lectura).await.unwrap();
        assert_eq!(total, 2);
        let k_nuevo_nfc = "CLIENTE/RP/REV1/Nominas/Nómina_feb.xml";
        assert_eq!(estado_archivo(&base, k_nuevo_nfc).await, Some(("ACTIVO".into(), "SINCRONIZADO".into())));
        base.cerrar().await;
    }

    /// Dos equipos contra un PostgreSQL desechable con `05_funciones_sync.sql` aplicado:
    /// `DOCU_PRUEBA_PG_URL_A=postgres://analista_banana:…@127.0.0.1:55439/firma_fiscal_acd \
    ///  DOCU_PRUEBA_PG_URL_B=postgres://analista_arturo:…@127.0.0.1:55439/firma_fiscal_acd \
    ///  cargo test -p docu_local -- --ignored dos_equipos_convergen --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "requiere DOCU_PRUEBA_PG_URL_A y DOCU_PRUEBA_PG_URL_B"]
    async fn dos_equipos_convergen() {
        let (Ok(url_a), Ok(url_b)) = (std::env::var("DOCU_PRUEBA_PG_URL_A"), std::env::var("DOCU_PRUEBA_PG_URL_B")) else { return };
        let d = tempfile::tempdir().unwrap();
        let (a, pg_a, bov_a) = equipo(url_a, &d.path().join("a")).await;
        let (b, pg_b, bov_b) = equipo(url_b, &d.path().join("b")).await;
        let almacen: Arc<dyn AlmacenObjetos> = Arc::new(AlmacenMemoria::default());
        almacen.subir("CLIENTE/RP/REV/Nominas/ya_en_servidor.xml", b"<xml/>").unwrap();
        // Los archivos que mencionan las filas del servidor también están en "RustFS".
        let referidos: Vec<String> = sqlx::query_scalar("SELECT s3_key FROM vault_objects").fetch_all(&a.lectura).await.unwrap();
        for k in &referidos {
            almacen.subir(k, b"contenido").unwrap();
        }
        // Valores únicos por corrida (el servidor de prueba conserva lo de corridas anteriores). En mayúsculas, como
        // los manda la interfaz: si no, las reglas locales de 0003 encolan su corrección como cambios extra.
        let sufijo = Uuid::now_v7().simple().to_string().to_uppercase();
        let rfc = format!("X{}", &sufijo[sufijo.len() - 12..]).to_uppercase();
        let razon = format!("CAMBIO DE A {sufijo}");
        let ruta_pdf = format!("CLIENTE/RP/REV/Cedulas_de_cuotas/nueva-{sufijo}.pdf");

        // Cliente existente que ambos ven.
        let existente: Uuid = sqlx::query_scalar("SELECT id FROM clientes ORDER BY id LIMIT 1").fetch_one(&a.lectura).await.unwrap();

        // A: alta de un cliente, edición de uno existente y un archivo nuevo en su bóveda.
        let id_a = Uuid::now_v7();
        sqlx::query("INSERT INTO clientes (id, nombre, rfc) VALUES (?, ?, ?)")
            .bind(id_a)
            .bind(format!("PRUEBA SYNC {sufijo}"))
            .bind(&rfc)
            .execute(&a.escritura)
            .await
            .unwrap();
        sqlx::query("UPDATE clientes SET razon_social = ? WHERE id = ?").bind(&razon).bind(existente).execute(&a.escritura).await.unwrap();
        crate::boveda::registrar_nuevo(&a, &bov_a, &ruta_pdf, crate::boveda::CATEGORIA_CEDULAS, "nueva.pdf", &b"%PDF de A"[..])
            .await
            .unwrap();

        // B, sin haber sincronizado: el mismo cliente con otro id y el RFC en minúsculas (debe fusionarse).
        let id_b = Uuid::now_v7();
        sqlx::query("INSERT INTO clientes (id, nombre, rfc) VALUES (?, ?, ?)")
            .bind(id_b)
            .bind(format!("prueba sync b {sufijo}"))
            .bind(rfc.to_lowercase())
            .execute(&b.escritura)
            .await
            .unwrap();

        let cola_a: Vec<(String, String, String)> = sqlx::query_as("SELECT tabla, op, campos FROM sync_salida ORDER BY seq")
            .fetch_all(&a.lectura)
            .await
            .unwrap();
        println!("cola A: {cola_a:?}");
        let ra = sincronizar(&a, &pg_a, almacen.clone(), &bov_a).await.unwrap();
        println!("A: {}", ra.texto());
        let errores: Vec<(String, String, Option<String>)> = sqlx::query_as("SELECT tabla, op, ultimo_error FROM sync_salida WHERE ultimo_error IS NOT NULL")
            .fetch_all(&a.lectura)
            .await
            .unwrap();
        println!("errores A: {errores:?}");
        assert_eq!(ra.subidos, 2);
        assert_eq!(ra.archivos_subidos, 1);
        assert_eq!((ra.con_error, ra.archivos_con_error), (0, 0));
        let rb = sincronizar(&b, &pg_b, almacen.clone(), &bov_b).await.unwrap();
        println!("B: {}", rb.texto());
        let errores: Vec<(String, String, Option<String>)> = sqlx::query_as("SELECT tabla, op, ultimo_error FROM sync_salida WHERE ultimo_error IS NOT NULL")
            .fetch_all(&b.lectura)
            .await
            .unwrap();
        println!("errores B: {errores:?}");
        // El alta de B y la corrección a mayúsculas que encola la regla local (0003) van al mismo cliente: el servidor
        // fusiona las dos con el de A.
        assert_eq!(rb.fusionados, 2, "el alta de B y su corrección se fusionan con la de A");
        assert!(rb.bajados >= 2);
        assert_eq!(rb.archivos_bajados as usize, referidos.len() + 2, "los del servidor, el de A y el suelto de RustFS");
        assert_eq!((rb.con_error, rb.archivos_con_error), (0, 0));
        let ra2 = sincronizar(&a, &pg_a, almacen.clone(), &bov_a).await.unwrap();
        println!("A (2): {}", ra2.texto());

        // Los dos equipos quedan iguales.
        for base in [&a, &b] {
            let c = cliente_por_rfc(base, &rfc).await;
            assert_eq!(c.len(), 1, "un solo cliente con ese RFC");
            assert_eq!(c[0].0, id_a, "gana el id que llegó primero al servidor");
            assert_eq!(razon_social(base, existente).await, Some(razon.clone()));
            let cola: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_salida").fetch_one(&base.lectura).await.unwrap();
            assert_eq!(cola, 0, "nada pendiente de subir");
            let fk: Vec<sqlx::sqlite::SqliteRow> = sqlx::query("PRAGMA foreign_key_check").fetch_all(&base.lectura).await.unwrap();
            assert!(fk.is_empty());
        }
        assert_eq!(cliente_por_rfc(&a, &rfc).await, cliente_por_rfc(&b, &rfc).await);

        // El archivo de A está cifrado en la bóveda de B.
        let obj = crate::boveda::buscar_por_llave(&b, &ruta_pdf).await.unwrap().unwrap();
        assert_eq!(obj.sync_state, "SINCRONIZADO");
        assert_eq!(bov_b.leer_bytes(&obj.id).unwrap().as_slice(), b"%PDF de A");
        let crudo = std::fs::read(bov_b.ruta_objeto(&obj.id)).unwrap();
        assert!(!crudo.windows(4).any(|w| w == b"%PDF"), "en disco va cifrado");

        // Un segundo ciclo sin cambios no mueve nada.
        let rb2 = sincronizar(&b, &pg_b, almacen.clone(), &bov_b).await.unwrap();
        assert_eq!((rb2.subidos, rb2.archivos_bajados, rb2.archivos_subidos), (0, 0, 0), "{}", rb2.texto());

        // Un borrado en A llega al servidor y desaparece en B (antes el servidor rechazaba todos los borrados con
        // «cannot delete from scalar» porque el lote llevaba `"campos": null`).
        sqlx::query("DELETE FROM clientes WHERE id = ?").bind(id_a).execute(&a.escritura).await.unwrap();
        let ra3 = sincronizar(&a, &pg_a, almacen.clone(), &bov_a).await.unwrap();
        assert_eq!((ra3.subidos, ra3.con_error), (1, 0), "{}", ra3.texto());
        let en_servidor: i64 = sqlx::query_scalar("SELECT count(*) FROM public.clientes WHERE id = $1")
            .bind(id_a)
            .fetch_one(&pg_a)
            .await
            .unwrap();
        assert_eq!(en_servidor, 0, "el servidor aplicó el borrado");
        sincronizar(&b, &pg_b, almacen.clone(), &bov_b).await.unwrap();
        assert!(cliente_por_rfc(&b, &rfc).await.is_empty(), "B recibe el borrado");
        // Un equipo con v0.6.14 todavía manda `"campos": null`: el servidor lo acepta (aquí, idempotente).
        let disp_a = dispositivo(&a).await.unwrap();
        let viejo = json!([{"tabla": "clientes", "id": id_a.to_string(), "op": "DELETE", "campos": null,
                            "hlc": format!("{:015}-{}", chrono::Utc::now().timestamp_millis(), disp_a.simple())}]);
        let resp: Value = sqlx::query_scalar("SELECT public.sync_aplicar_lote($1, $2)")
            .bind(disp_a)
            .bind(Json(viejo))
            .fetch_one(&pg_a)
            .await
            .unwrap();
        assert_eq!(resp["resultados"][0]["estado"], "aplicado", "{resp}");
        for base in [a, b] {
            base.cerrar().await;
        }
    }

    /// URLs de las pruebas de permisos entre dos equipos (A y B); `None` si no están definidas.
    fn urls_permisos() -> Option<(String, String)> {
        std::env::var("DOCU_PRUEBA_PG_URL_A").ok().zip(std::env::var("DOCU_PRUEBA_PG_URL_B").ok())
    }

    /// Id del analista `usuario` tal como lo ve la base local `base`.
    async fn id_analista_local(base: &BaseLocal, usuario: &str) -> Uuid {
        sqlx::query_scalar("SELECT id FROM analistas WHERE usuario_pg = ?")
            .bind(usuario)
            .fetch_one(&base.lectura)
            .await
            .unwrap()
    }

    /// Pone a `id` como analista en sesión de la base local (lo que escribe la app al elegirlo).
    async fn poner_sesion(base: &BaseLocal, id: Uuid) {
        sqlx::query("INSERT INTO sync_estado (clave, valor) VALUES ('analista_actual', ?) ON CONFLICT (clave) DO UPDATE SET valor = excluded.valor")
            .bind(id.simple().to_string())
            .execute(&base.escritura)
            .await
            .unwrap();
    }

    /// En la base de A (con `dueno` en sesión): crea un cliente, un RP y una revisión suya, y la sincroniza.
    /// Devuelve el id de la revisión.
    async fn revision_del_dueno(a: &BaseLocal, pg_a: &PgPool, dueno: Uuid) -> Uuid {
        poner_sesion(a, dueno).await;
        let sufijo = Uuid::now_v7().simple().to_string().to_uppercase();
        let id_cliente = Uuid::now_v7();
        sqlx::query("INSERT INTO clientes (id, nombre) VALUES (?, ?)")
            .bind(id_cliente)
            .bind(format!("PRUEBA PERMISO {sufijo}"))
            .execute(&a.escritura)
            .await
            .unwrap();
        let id_rp = Uuid::now_v7();
        sqlx::query("INSERT INTO registros_patronales (id, id_cliente, registro) VALUES (?, ?, ?)")
            .bind(id_rp)
            .bind(id_cliente)
            .bind(format!("R{}", &sufijo[sufijo.len() - 10..]))
            .execute(&a.escritura)
            .await
            .unwrap();
        let id_rev = Uuid::now_v7();
        sqlx::query("INSERT INTO revisiones (id, id_registro_patronal, nombre, id_analista_responsable) VALUES (?, ?, ?, ?)")
            .bind(id_rev)
            .bind(id_rp)
            .bind(format!("REV PERMISO {sufijo}"))
            .bind(dueno)
            .execute(&a.escritura)
            .await
            .unwrap();
        let r = sincronizar_solo_bd(a, pg_a).await.unwrap();
        assert_eq!(r.con_error, 0, "errores al crear la revisión: {}", r.texto());
        id_rev
    }

    /// Inserta en `base` un permiso APROBADO de `rev` y devuelve su id. TEMPORAL lleva 8 h de vigencia; cualquier
    /// otro tipo se inserta tal cual (PERMANENTE, o un tipo falso para las pruebas de falsificación).
    async fn insertar_permiso(base: &BaseLocal, rev: Uuid, dueno: Uuid, solicitante: Uuid, tipo: &str) -> Uuid {
        let id = Uuid::now_v7();
        let temporal = tipo == "TEMPORAL";
        sqlx::query(
            "INSERT INTO revisiones_permisos (id, id_revision, id_analista_dueno, id_analista_solicitante, tipo, estado, vigencia_horas, aprobado_at, expira_at, motivo) \
             VALUES (?, ?, ?, ?, ?, 'APROBADO', ?, strftime('%Y-%m-%dT%H:%M:%fZ','now'), strftime('%Y-%m-%dT%H:%M:%fZ','now', ?), 'Prueba de permisos')",
        )
        .bind(id)
        .bind(rev)
        .bind(dueno)
        .bind(solicitante)
        .bind(tipo)
        .bind(temporal.then_some(8_i64))
        .bind(temporal.then_some("+8 hours"))
        .execute(&base.escritura)
        .await
        .unwrap();
        id
    }

    /// Tipo y estado de un permiso en la base local `base`.
    async fn tipo_y_estado(base: &BaseLocal, id: Uuid) -> (String, String) {
        sqlx::query_as("SELECT tipo, estado FROM revisiones_permisos WHERE id = ?").bind(id).fetch_one(&base.lectura).await.unwrap()
    }

    /// El dueño de una revisión concede permiso sin solicitud (A -> B). El servidor lo acepta y B lo recibe.
    /// Después B se autoaprueba una TRANSFERENCIA sin que A la conceda: el servidor debe rechazarla.
    ///  DOCU_PRUEBA_PG_URL_A=postgres://analista_prueba_a:…@127.0.0.1:55441/firma_fiscal_acd \
    ///  DOCU_PRUEBA_PG_URL_B=postgres://analista_prueba_b:…@127.0.0.1:55441/firma_fiscal_acd \
    ///  cargo test -p docu_local -- --ignored dueno_concede_permiso_sin_solicitud --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "requiere DOCU_PRUEBA_PG_URL_A y DOCU_PRUEBA_PG_URL_B"]
    async fn dueno_concede_permiso_sin_solicitud() {
        let Some((url_a, url_b)) = urls_permisos() else { return };
        let d = tempfile::tempdir().unwrap();
        let (a, pg_a, _bov_a) = equipo(url_a, &d.path().join("a")).await;
        let (b, pg_b, _bov_b) = equipo(url_b, &d.path().join("b")).await;
        let id_a = id_analista_local(&a, "analista_prueba_a").await;
        let id_b = id_analista_local(&b, "analista_prueba_b").await;
        let id_b_en_a = id_analista_local(&a, "analista_prueba_b").await;

        // A es el analista en sesión: crea la revisión que será suya.
        let id_rev = revision_del_dueno(&a, &pg_a, id_a).await;

        // A concede a B un permiso TEMPORAL de 8 horas, sin solicitud previa.
        let id_permiso = insertar_permiso(&a, id_rev, id_a, id_b_en_a, "TEMPORAL").await;
        let ra = sincronizar_solo_bd(&a, &pg_a).await.unwrap();
        println!("A (permiso): {}", ra.texto());
        assert_eq!(ra.con_error, 0, "el servidor debe aceptar el permiso que concede el dueño");

        // B recibe el permiso aprobado.
        poner_sesion(&b, id_b).await;
        let rb = sincronizar_solo_bd(&b, &pg_b).await.unwrap();
        println!("B: {}", rb.texto());
        assert_eq!(tipo_y_estado(&b, id_permiso).await.1, "APROBADO", "B recibe el permiso concedido");

        // B, en su equipo, se autoaprueba una transferencia de la que A no sabe nada: el servidor debe rechazarla.
        insertar_permiso(&b, id_rev, id_a, id_b, "TRANSFERENCIA_PERMANENTE").await;
        let rb2 = sincronizar_solo_bd(&b, &pg_b).await.unwrap();
        println!("B (autoaprobada): {}", rb2.texto());
        assert_eq!(rb2.rechazados, 1, "el servidor debe rechazar la autoaprobación de B: {}", rb2.texto());

        for base in [a, b] {
            base.cerrar().await;
        }
    }

    /// El historial de fases viaja entre equipos; un equipo que venía de la versión anterior (y descartó esas filas
    /// con el cursor ya adelantado) las recupera completas; y quien no es dueño no puede escribir en él.
    /// Usa las mismas variables que `dueno_concede_permiso_sin_solicitud`.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "requiere DOCU_PRUEBA_PG_URL_A y DOCU_PRUEBA_PG_URL_B"]
    async fn fases_viajan_y_se_recuperan_al_actualizar() {
        async fn fases_de(base: &BaseLocal, rev: Uuid) -> i64 {
            sqlx::query_scalar("SELECT count(*) FROM revisiones_fases WHERE id_revision = ?")
                .bind(rev)
                .fetch_one(&base.lectura)
                .await
                .unwrap()
        }
        async fn insertar_fase(base: &BaseLocal, rev: Uuid, estatus: &str, movimiento: &str) {
            sqlx::query(
                "INSERT INTO revisiones_fases (id, id_revision, tipo, id_estatus, movimiento) \
                 VALUES (?, ?, 'REVISION', (SELECT id FROM estatus WHERE nombre = ?), ?)",
            )
            .bind(Uuid::now_v7())
            .bind(rev)
            .bind(estatus)
            .bind(movimiento)
            .execute(&base.escritura)
            .await
            .unwrap();
        }

        let Some((url_a, url_b)) = urls_permisos() else { return };
        let d = tempfile::tempdir().unwrap();
        let (a, pg_a, _bov_a) = equipo(url_a, &d.path().join("a")).await;
        let (b, pg_b, _bov_b) = equipo(url_b, &d.path().join("b")).await;
        let id_a = id_analista_local(&a, "analista_prueba_a").await;
        let id_b = id_analista_local(&b, "analista_prueba_b").await;
        let rev = revision_del_dueno(&a, &pg_a, id_a).await;

        // A registra dos movimientos y B los recibe.
        insertar_fase(&a, rev, "INICIADA", "INICIO").await;
        insertar_fase(&a, rev, "EN REVISIÓN", "AVANCE").await;
        let ra = sincronizar_solo_bd(&a, &pg_a).await.unwrap();
        assert_eq!((ra.con_error, ra.rechazados), (0, 0), "{}", ra.texto());
        poner_sesion(&b, id_b).await;
        sincronizar_solo_bd(&b, &pg_b).await.unwrap();
        assert_eq!(fases_de(&b, rev).await, 2);

        // B como si viniera de la versión anterior: sin las filas, con el cursor adelantado y la descarga pendiente.
        let mut con = b.escritura.acquire().await.unwrap();
        marcar_bajada(&mut con, true).await.unwrap();
        sqlx::query("DELETE FROM revisiones_fases WHERE id_revision = ?").bind(rev).execute(&mut *con).await.unwrap();
        marcar_bajada(&mut con, false).await.unwrap();
        esquema::fijar_estado(&mut *con, esquema::CLAVE_TABLAS_POR_DESCARGAR, Some(r#"["revisiones_fases"]"#))
            .await
            .unwrap();
        drop(con);
        assert_eq!(fases_de(&b, rev).await, 0);
        let rb = sincronizar_solo_bd(&b, &pg_b).await.unwrap();
        assert_eq!((rb.con_error, rb.rechazados), (0, 0), "{}", rb.texto());
        assert_eq!(fases_de(&b, rev).await, 2, "el historial descartado debe recuperarse completo");
        assert_eq!(esquema::estado(&b.lectura, esquema::CLAVE_TABLAS_POR_DESCARGAR).await.unwrap(), None);
        assert_eq!(pendientes_locales(&b).await.unwrap(), 0, "lo descargado no debe volver a subirse");

        // B no es dueño: aunque se salte el bloqueo local (con A en sesión), el servidor rechaza el movimiento.
        poner_sesion(&b, id_a).await;
        insertar_fase(&b, rev, "FINALIZADA", "AVANCE").await;
        poner_sesion(&b, id_b).await;
        let rb = sincronizar_solo_bd(&b, &pg_b).await.unwrap();
        assert_eq!(rb.rechazados, 1, "{}", rb.texto());
        sincronizar_solo_bd(&a, &pg_a).await.unwrap();
        assert_eq!(fases_de(&a, rev).await, 2);

        for base in [a, b] {
            base.cerrar().await;
        }
    }

    /// Las 10 fechas del trámite y `correccion_espontanea` (booleano opcional) viajan entre dos equipos;
    /// un equipo que migra desde un esquema anterior recupera los valores que ya estaban en el servidor
    /// (incluido `false`) sin perder cambios propios pendientes en `sync_salida` (incluido un `false` local).
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "requiere DOCU_PRUEBA_PG_URL_A y DOCU_PRUEBA_PG_URL_B"]
    async fn fechas_tramite_se_comparten_y_se_recuperan_al_migrar() {
        async fn leer_fechas_rev(base: &BaseLocal, rev: Uuid) -> Vec<Option<String>> {
            let cols = esquema::COLUMNAS_FECHAS_REVISIONES.join(", ");
            let fila = sqlx::query(sqlx::AssertSqlSafe(format!("SELECT {cols} FROM revisiones WHERE id = ?")))
                .bind(rev)
                .fetch_one(&base.lectura)
                .await
                .unwrap();
            (0..esquema::COLUMNAS_FECHAS_REVISIONES.len()).map(|i| fila.try_get::<Option<String>, _>(i).unwrap()).collect()
        }
        async fn leer_espontanea_rev(base: &BaseLocal, rev: Uuid) -> Option<bool> {
            sqlx::query_scalar("SELECT correccion_espontanea FROM revisiones WHERE id = ?")
                .bind(rev)
                .fetch_one(&base.lectura)
                .await
                .unwrap()
        }
        async fn leer_siroc_obra(base: &BaseLocal, obra: Uuid) -> Option<String> {
            sqlx::query_scalar("SELECT fecha_registro_siroc FROM registros_obras WHERE id = ?")
                .bind(obra)
                .fetch_one(&base.lectura)
                .await
                .unwrap()
        }

        let Some((url_a, url_b)) = urls_permisos() else { return };
        let d = tempfile::tempdir().unwrap();
        let (a, pg_a, _bov_a) = equipo(url_a, &d.path().join("a")).await;
        let (b, pg_b, _bov_b) = equipo(url_b, &d.path().join("b")).await;
        let id_a = id_analista_local(&a, "analista_prueba_a").await;
        let id_b = id_analista_local(&b, "analista_prueba_b").await;
        let rev = revision_del_dueno(&a, &pg_a, id_a).await;
        let rev_true = revision_del_dueno(&a, &pg_a, id_a).await;
        let rev_pendiente = revision_del_dueno(&a, &pg_a, id_a).await;

        let rp_rev: Uuid = sqlx::query_scalar("SELECT id_registro_patronal FROM revisiones WHERE id = ?")
            .bind(rev)
            .fetch_one(&a.lectura)
            .await
            .unwrap();
        let obra = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO registros_obras (id, id_revision, id_registro_patronal, numero, fecha_inicio, fecha_fin, fecha_registro_siroc) \
             VALUES (?, ?, ?, 'OBRA-PLZ-01', '2026-01-01', '2026-12-31', '2026-01-15')",
        )
        .bind(obra)
        .bind(rev)
        .bind(rp_rev)
        .execute(&a.escritura)
        .await
        .unwrap();

        let esperadas_rev = [
            "2026-02-01",
            "2026-02-10",
            "2026-03-01",
            "2026-03-15",
            "2026-04-01",
            "2026-04-12",
            "2026-05-01",
            "2026-05-10",
            "2026-06-20",
        ];
        sqlx::query(
            "UPDATE revisiones SET \
                 fecha_notificacion_invitacion = ?, \
                 fecha_solicitud_prorroga = ?, \
                 fecha_notificacion_complementaria = ?, \
                 fecha_entrega_complementaria = ?, \
                 fecha_notificacion_diferencias = ?, \
                 fecha_respuesta_diferencias = ?, \
                 fecha_conclusion_imss = ?, \
                 fecha_notificacion_no_validacion = ?, \
                 fecha_entrega_retomar = ?, \
                 correccion_espontanea = 0 \
             WHERE id = ?",
        )
        .bind(esperadas_rev[0])
        .bind(esperadas_rev[1])
        .bind(esperadas_rev[2])
        .bind(esperadas_rev[3])
        .bind(esperadas_rev[4])
        .bind(esperadas_rev[5])
        .bind(esperadas_rev[6])
        .bind(esperadas_rev[7])
        .bind(esperadas_rev[8])
        .bind(rev)
        .execute(&a.escritura)
        .await
        .unwrap();
        sqlx::query("UPDATE revisiones SET correccion_espontanea = 1 WHERE id = ?")
            .bind(rev_true)
            .execute(&a.escritura)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE revisiones SET fecha_conclusion_imss = '2026-07-07', fecha_solicitud_prorroga = '2026-07-01', \
                 fecha_respuesta_diferencias = '2026-07-05', correccion_espontanea = 1 WHERE id = ?",
        )
            .bind(rev_pendiente)
            .execute(&a.escritura)
            .await
            .unwrap();

        let ra = sincronizar_solo_bd(&a, &pg_a).await.unwrap();
        assert_eq!((ra.con_error, ra.rechazados), (0, 0), "{}", ra.texto());

        // B recibe las 11 columnas (incluidos `false` y `true`).
        poner_sesion(&b, id_b).await;
        let rb = sincronizar_solo_bd(&b, &pg_b).await.unwrap();
        assert_eq!((rb.con_error, rb.rechazados), (0, 0), "{}", rb.texto());
        let esperadas_opt: Vec<Option<String>> = esperadas_rev.iter().map(|s| Some((*s).to_string())).collect();
        assert_eq!(leer_fechas_rev(&b, rev).await, esperadas_opt);
        assert_eq!(leer_espontanea_rev(&b, rev).await, Some(false));
        assert_eq!(leer_espontanea_rev(&b, rev_true).await, Some(true));
        assert_eq!(leer_espontanea_rev(&b, rev_pendiente).await, Some(true));
        assert_eq!(leer_siroc_obra(&b, obra).await.as_deref(), Some("2026-01-15"));

        // Simula que B acaba de migrar desde esquema 7: las 11 columnas quedaron NULL en local
        // y `columnas_por_descargar` está puesta; además `rev_pendiente` tiene cambios propios pendientes en `sync_salida`.
        let mut con = b.escritura.acquire().await.unwrap();
        marcar_bajada(&mut con, true).await.unwrap();
        sqlx::query(
            "UPDATE revisiones SET \
                 fecha_notificacion_invitacion = NULL, \
                 fecha_solicitud_prorroga = NULL, \
                 fecha_notificacion_complementaria = NULL, \
                 fecha_entrega_complementaria = NULL, \
                 fecha_notificacion_diferencias = NULL, \
                 fecha_respuesta_diferencias = NULL, \
                 fecha_conclusion_imss = NULL, \
                 fecha_notificacion_no_validacion = NULL, \
                 fecha_entrega_retomar = NULL, \
                 correccion_espontanea = NULL \
             WHERE id IN (?, ?, ?)",
        )
        .bind(rev)
        .bind(rev_true)
        .bind(rev_pendiente)
        .execute(&mut *con)
        .await
        .unwrap();
        sqlx::query("UPDATE registros_obras SET fecha_registro_siroc = NULL WHERE id = ?")
            .bind(obra)
            .execute(&mut *con)
            .await
            .unwrap();
        // Deja `fecha_respuesta_diferencias` con valor antes de borrarla a propósito para que el disparador registre `null`.
        sqlx::query("UPDATE revisiones SET fecha_respuesta_diferencias = '2026-07-05' WHERE id = ?")
            .bind(rev_pendiente)
            .execute(&mut *con)
            .await
            .unwrap();
        let mut cols_rev_marca: Vec<&str> = esquema::COLUMNAS_FECHAS_REVISIONES.to_vec();
        cols_rev_marca.push(esquema::COLUMNA_CORRECCION_ESPONTANEA);
        let marca = json!({
            "revisiones": cols_rev_marca,
            "registros_obras": esquema::COLUMNAS_FECHAS_OBRAS,
        })
        .to_string();
        esquema::fijar_estado(&mut *con, esquema::CLAVE_COLUMNAS_POR_DESCARGAR, Some(&marca))
            .await
            .unwrap();
        marcar_bajada(&mut con, false).await.unwrap();
        drop(con);

        // Cambios propios pendientes en `rev_pendiente`: fecha puesta, fecha borrada a propósito
        // y `correccion_espontanea = false` (no deben sobrescribirse con los valores del servidor).
        poner_sesion(&b, id_a).await;
        sqlx::query(
            "UPDATE revisiones SET fecha_conclusion_imss = '2026-12-15', fecha_respuesta_diferencias = NULL, \
                 correccion_espontanea = 0 WHERE id = ?",
        )
            .bind(rev_pendiente)
            .execute(&b.escritura)
            .await
            .unwrap();
        poner_sesion(&b, id_b).await;

        let mut resumen = ResumenSync::default();
        descargar_columnas_pendientes(&b, &pg_b, &mut resumen).await.unwrap();

        // `rev`, `rev_true` y `obra` recuperan los valores del servidor (incluidos `false` y `true`);
        // `rev_pendiente` conserva los cambios propios (incluido `false`) y el borrado,
        // pero sí recibe la columna sin cambio pendiente (`fecha_solicitud_prorroga`).
        assert_eq!(leer_fechas_rev(&b, rev).await, esperadas_opt);
        assert_eq!(leer_espontanea_rev(&b, rev).await, Some(false));
        assert_eq!(leer_espontanea_rev(&b, rev_true).await, Some(true));
        assert_eq!(leer_siroc_obra(&b, obra).await.as_deref(), Some("2026-01-15"));
        let pendiente_rev: (Option<String>, Option<String>, Option<String>, Option<bool>) = sqlx::query_as(
            "SELECT fecha_conclusion_imss, fecha_solicitud_prorroga, fecha_respuesta_diferencias, correccion_espontanea \
               FROM revisiones WHERE id = ?",
        )
        .bind(rev_pendiente)
        .fetch_one(&b.lectura)
        .await
        .unwrap();
        assert_eq!(
            pendiente_rev,
            (Some("2026-12-15".to_string()), Some("2026-07-01".to_string()), None, Some(false))
        );
        assert_eq!(esquema::estado(&b.lectura, esquema::CLAVE_COLUMNAS_POR_DESCARGAR).await.unwrap(), None);

        // Lo descargado para `rev`, `rev_true` y `obra` no se encoló en `sync_salida`.
        let encolados_recuperadas: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM sync_salida \
              WHERE (tabla = 'revisiones' AND id IN (?, ?)) OR (tabla = 'registros_obras' AND id = ?)",
        )
        .bind(rev)
        .bind(rev_true)
        .bind(obra)
        .fetch_one(&b.lectura)
        .await
        .unwrap();
        assert_eq!(encolados_recuperadas, 0);

        for base in [a, b] {
            base.cerrar().await;
        }
    }

    /// `aplicar_columnas_pendientes_fila` sin PostgreSQL: decide por columna según `sync_salida`
    /// (pendiente en otra columna, en la misma, borrada a propósito con `null`, valor local ya puesto,
    /// `campos` NULL en UPDATE, entrada ya `ENVIADO`, entrada `ERROR`, `op = 'DELETE'`, booleanos
    /// `false`/`true`, `false` local propio pendiente de subir, y sin encolar nada).
    #[tokio::test(flavor = "multi_thread")]
    async fn aplicar_columnas_pendientes_decide_por_columna() {
        let dir = tempfile::tempdir().unwrap();
        let (base, _boveda) = base_con_esquema(dir.path()).await;
        let cliente = Uuid::now_v7();
        let rp = Uuid::now_v7();
        let rev = Uuid::now_v7();
        let rev_borrada = Uuid::now_v7();
        let rev_baja_falso = Uuid::now_v7();
        let rev_baja_verdadero = Uuid::now_v7();
        let rev_local_falso = Uuid::now_v7();

        let mut con = base.escritura.acquire().await.unwrap();
        marcar_bajada(&mut con, true).await.unwrap();
        sqlx::query("INSERT INTO clientes (id, nombre) VALUES (?, 'CLIENTE DEMO PLAZOS')")
            .bind(cliente)
            .execute(&mut *con)
            .await
            .unwrap();
        sqlx::query("INSERT INTO registros_patronales (id, id_cliente, registro) VALUES (?, ?, 'R000000001')")
            .bind(rp)
            .bind(cliente)
            .execute(&mut *con)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO revisiones (id, id_registro_patronal, nombre, fecha_notificacion_invitacion, fecha_respuesta_diferencias) \
             VALUES (?, ?, 'REV DEMO 1', '2026-01-10', '2026-02-20')",
        )
        .bind(rev)
        .bind(rp)
        .execute(&mut *con)
        .await
        .unwrap();
        sqlx::query("INSERT INTO revisiones (id, id_registro_patronal, nombre) VALUES (?, ?, 'REV DEMO 2')")
            .bind(rev_borrada)
            .bind(rp)
            .execute(&mut *con)
            .await
            .unwrap();
        sqlx::query("INSERT INTO revisiones (id, id_registro_patronal, nombre) VALUES (?, ?, 'REV DEMO FALSO')")
            .bind(rev_baja_falso)
            .bind(rp)
            .execute(&mut *con)
            .await
            .unwrap();
        sqlx::query("INSERT INTO revisiones (id, id_registro_patronal, nombre) VALUES (?, ?, 'REV DEMO VERDADERO')")
            .bind(rev_baja_verdadero)
            .bind(rp)
            .execute(&mut *con)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO revisiones (id, id_registro_patronal, nombre, correccion_espontanea) \
             VALUES (?, ?, 'REV DEMO LOCAL FALSO', 0)",
        )
        .bind(rev_local_falso)
        .bind(rp)
        .execute(&mut *con)
        .await
        .unwrap();
        marcar_bajada(&mut con, false).await.unwrap();

        // Cambios propios reales en `rev`: fecha puesta, fecha borrada a propósito (`null` en JSON `campos`)
        // y `correccion_espontanea = false` (`0` en SQLite y en `sync_salida`).
        sqlx::query(
            "UPDATE revisiones SET fecha_conclusion_imss = '2026-12-15', fecha_respuesta_diferencias = NULL, \
                 correccion_espontanea = 0 WHERE id = ?",
        )
            .bind(rev)
            .execute(&mut *con)
            .await
            .unwrap();
        // Entradas adicionales en `sync_salida` para cubrir casos borde sin servidor:
        // - UPDATE con `campos = NULL`: no bloquea otras columnas.
        // - UPDATE ya `ENVIADO` con `null`: no bloquea.
        // - UPDATE en `ERROR` (no `ENVIADO`) con `null`: sí bloquea.
        // - Objeto anidado / texto con el nombre de otra columna: no bloquea porque se inspeccionan llaves JSON de primer nivel.
        // - DELETE pendiente en `rev_borrada`: bloquea toda la fila.
        sqlx::query(
            "INSERT INTO sync_salida (tabla, id, op, campos, hlc, estado) VALUES \
                 ('revisiones', ?, 'UPDATE', NULL, '000000000000001-0', 'PENDIENTE'), \
                 ('revisiones', ?, 'UPDATE', '{\"fecha_notificacion_diferencias\":null}', '000000000000002-0', 'ENVIADO'), \
                 ('revisiones', ?, 'UPDATE', '{\"fecha_notificacion_no_validacion\":null}', '000000000000003-0', 'ERROR'), \
                 ('revisiones', ?, 'UPDATE', '{\"nombre\":\"fecha_solicitud_prorroga\",\"extra\":{\"fecha_entrega_complementaria\":\"x\"}}', '000000000000004-0', 'PENDIENTE'), \
                 ('revisiones', ?, 'DELETE', NULL, '000000000000005-0', 'PENDIENTE')",
        )
        .bind(rev)
        .bind(rev)
        .bind(rev)
        .bind(rev)
        .bind(rev_borrada)
        .execute(&mut *con)
        .await
        .unwrap();

        let en_cola_antes: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_salida").fetch_one(&mut *con).await.unwrap();
        let t = catalogo().tabla("revisiones").unwrap();
        let mut cols: Vec<String> = esquema::COLUMNAS_FECHAS_REVISIONES.iter().map(|s| (*s).to_string()).collect();
        cols.push(esquema::COLUMNA_CORRECCION_ESPONTANEA.to_string());
        let vals = json!({
            "fecha_notificacion_invitacion": "2026-06-01",
            "fecha_solicitud_prorroga": "2026-07-01",
            "fecha_entrega_complementaria": "2026-03-15",
            "fecha_notificacion_diferencias": "2026-04-01",
            "fecha_respuesta_diferencias": "2026-07-05",
            "fecha_conclusion_imss": "2026-07-07",
            "fecha_notificacion_no_validacion": "2026-08-01",
            "correccion_espontanea": true,
        });
        let obj = vals.as_object().unwrap();
        let cols_bool = vec![esquema::COLUMNA_CORRECCION_ESPONTANEA.to_string()];
        let val_falso = json!({ "correccion_espontanea": false });
        let val_verdadero = json!({ "correccion_espontanea": true });

        marcar_bajada(&mut con, true).await.unwrap();
        let afectadas = aplicar_columnas_pendientes_fila(&mut con, t, &cols, &rev, obj).await.unwrap();
        let afectadas_borrada = aplicar_columnas_pendientes_fila(&mut con, t, &cols, &rev_borrada, obj).await.unwrap();
        let afectadas_rep = aplicar_columnas_pendientes_fila(&mut con, t, &cols, &rev, obj).await.unwrap();
        let af_falso = aplicar_columnas_pendientes_fila(&mut con, t, &cols_bool, &rev_baja_falso, val_falso.as_object().unwrap())
            .await
            .unwrap();
        let af_falso_rep = aplicar_columnas_pendientes_fila(&mut con, t, &cols_bool, &rev_baja_falso, val_verdadero.as_object().unwrap())
            .await
            .unwrap();
        let af_verdadero = aplicar_columnas_pendientes_fila(&mut con, t, &cols_bool, &rev_baja_verdadero, val_verdadero.as_object().unwrap())
            .await
            .unwrap();
        let af_local_falso = aplicar_columnas_pendientes_fila(&mut con, t, &cols_bool, &rev_local_falso, val_verdadero.as_object().unwrap())
            .await
            .unwrap();
        marcar_bajada(&mut con, false).await.unwrap();

        assert_eq!(afectadas, 1);
        assert_eq!(afectadas_borrada, 0);
        assert_eq!(afectadas_rep, 0);
        assert_eq!(af_falso, 1);
        assert_eq!(af_falso_rep, 0);
        assert_eq!(af_verdadero, 1);
        assert_eq!(af_local_falso, 0);

        let en_cola_despues: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_salida").fetch_one(&mut *con).await.unwrap();
        assert_eq!(en_cola_despues, en_cola_antes, "no debe encolar renglones nuevos en sync_salida");

        type Texto = Option<String>;
        let leidas: (Texto, Texto, Texto, Texto, Texto, Texto, Texto, Option<bool>) = sqlx::query_as(
            "SELECT fecha_notificacion_invitacion, fecha_solicitud_prorroga, fecha_entrega_complementaria, \
                    fecha_notificacion_diferencias, fecha_respuesta_diferencias, fecha_conclusion_imss, \
                    fecha_notificacion_no_validacion, correccion_espontanea \
               FROM revisiones WHERE id = ?",
        )
        .bind(rev)
        .fetch_one(&mut *con)
        .await
        .unwrap();
        assert_eq!(
            leidas,
            (
                Some("2026-01-10".to_string()), // valor local ya puesto
                Some("2026-07-01".to_string()), // pendiente en otra columna -> se llena
                Some("2026-03-15".to_string()), // UPDATE con campos NULL y llave anidada -> se llena
                Some("2026-04-01".to_string()), // entrada ya ENVIADO -> se llena
                None,                           // borrada a propósito (null pendiente) -> sigue NULL
                Some("2026-12-15".to_string()), // pendiente en la misma columna -> conserva propio
                None,                           // entrada ERROR con null -> sigue NULL
                Some(false),                    // `false` propio pendiente -> no se pisa con `true`
            )
        );
        let borrada_prorroga: Option<String> =
            sqlx::query_scalar("SELECT fecha_solicitud_prorroga FROM revisiones WHERE id = ?")
                .bind(rev_borrada)
                .fetch_one(&mut *con)
                .await
                .unwrap();
        assert_eq!(borrada_prorroga, None, "un DELETE pendiente bloquea toda la fila");
        let leer_esp = |id: Uuid| {
            sqlx::query_scalar::<_, Option<bool>>("SELECT correccion_espontanea FROM revisiones WHERE id = ?").bind(id)
        };
        assert_eq!(leer_esp(rev_baja_falso).fetch_one(&mut *con).await.unwrap(), Some(false));
        assert_eq!(leer_esp(rev_baja_verdadero).fetch_one(&mut *con).await.unwrap(), Some(true));
        assert_eq!(leer_esp(rev_local_falso).fetch_one(&mut *con).await.unwrap(), Some(false));
        assert_eq!(leer_esp(rev_borrada).fetch_one(&mut *con).await.unwrap(), None);

        drop(con);
        base.cerrar().await;
    }

    /// Un solicitante no puede falsificar permisos en el servidor, aunque edite su base local a mano: el servidor
    /// rechaza alargar un TEMPORAL a PERMANENTE, autoaprobarse, mover una revocación, editar una revisión revocada
    /// o robarla cambiando su responsable. Con un PERMANENTE concedido por el dueño, la edición se acepta.
    /// Usa las mismas variables que `dueno_concede_permiso_sin_solicitud`.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "requiere DOCU_PRUEBA_PG_URL_A y DOCU_PRUEBA_PG_URL_B"]
    async fn permisos_no_se_pueden_falsificar() {
        let Some((url_a, url_b)) = urls_permisos() else { return };
        let d = tempfile::tempdir().unwrap();
        let (a, pg_a, _bov_a) = equipo(url_a, &d.path().join("a")).await;
        let (b, pg_b, _bov_b) = equipo(url_b, &d.path().join("b")).await;
        let id_a = id_analista_local(&a, "analista_prueba_a").await;
        let id_b = id_analista_local(&b, "analista_prueba_b").await;
        let id_b_en_a = id_analista_local(&a, "analista_prueba_b").await;
        let id_rev = revision_del_dueno(&a, &pg_a, id_a).await;

        // Base: A concede a B un TEMPORAL de 8 h y B lo recibe.
        let temporal = insertar_permiso(&a, id_rev, id_a, id_b_en_a, "TEMPORAL").await;
        let ra = sincronizar_solo_bd(&a, &pg_a).await.unwrap();
        assert_eq!(ra.con_error, 0, "{}", ra.texto());
        assert_eq!(ra.rechazados, 0, "{}", ra.texto());
        poner_sesion(&b, id_b).await;
        sincronizar_solo_bd(&b, &pg_b).await.unwrap();
        assert_eq!(tipo_y_estado(&b, temporal).await, ("TEMPORAL".to_string(), "APROBADO".to_string()));

        // a) B alarga su TEMPORAL a PERMANENTE en su base local: el servidor lo rechaza y B recupera el TEMPORAL.
        sqlx::query("UPDATE revisiones_permisos SET tipo = 'PERMANENTE', expira_at = NULL WHERE id = ?")
            .bind(temporal)
            .execute(&b.escritura)
            .await
            .unwrap();
        let rb = sincronizar_solo_bd(&b, &pg_b).await.unwrap();
        assert_eq!(rb.rechazados, 1, "{}", rb.texto());
        assert_eq!(tipo_y_estado(&b, temporal).await, ("TEMPORAL".to_string(), "APROBADO".to_string()));

        // b) B se inserta un PERMANENTE aprobado con él mismo como dueño y solicitante: rechazado.
        insertar_permiso(&b, id_rev, id_b, id_b, "PERMANENTE").await;
        let rb = sincronizar_solo_bd(&b, &pg_b).await.unwrap();
        assert_eq!(rb.rechazados, 1, "{}", rb.texto());

        // c) A revoca el TEMPORAL; ambos lo reciben; B intenta mover la fecha de revocación un año después: rechazado.
        sqlx::query(
            "UPDATE revisiones_permisos SET estado = 'REVOCADO', revocado_at = strftime('%Y-%m-%dT%H:%M:%fZ','now'), \
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id = ?",
        )
        .bind(temporal)
        .execute(&a.escritura)
        .await
        .unwrap();
        let ra = sincronizar_solo_bd(&a, &pg_a).await.unwrap();
        assert_eq!(ra.con_error, 0, "{}", ra.texto());
        assert_eq!(ra.rechazados, 0, "{}", ra.texto());
        sincronizar_solo_bd(&b, &pg_b).await.unwrap();
        assert_eq!(tipo_y_estado(&b, temporal).await.1, "REVOCADO");
        sqlx::query("UPDATE revisiones_permisos SET revocado_at = strftime('%Y-%m-%dT%H:%M:%fZ','now','+1 years') WHERE id = ?")
            .bind(temporal)
            .execute(&b.escritura)
            .await
            .unwrap();
        let rb = sincronizar_solo_bd(&b, &pg_b).await.unwrap();
        assert_eq!(rb.rechazados, 1, "{}", rb.texto());

        // d) Tras la revocación, B edita la revisión. Su base local lo bloquea, así que la escritura se hace con A en
        // sesión (A es el dueño y la base lo deja pasar). El servidor, que autentica a B, debe rechazarla.
        poner_sesion(&b, id_a).await;
        sqlx::query("UPDATE revisiones SET nombre = 'EDITADA POR B' WHERE id = ?")
            .bind(id_rev)
            .execute(&b.escritura)
            .await
            .unwrap();
        poner_sesion(&b, id_b).await;
        let rb = sincronizar_solo_bd(&b, &pg_b).await.unwrap();
        assert_eq!(rb.rechazados, 1, "{}", rb.texto());

        // e) A concede un PERMANENTE nuevo a B. Con él, la misma edición de B la acepta el servidor.
        insertar_permiso(&a, id_rev, id_a, id_b_en_a, "PERMANENTE").await;
        let ra = sincronizar_solo_bd(&a, &pg_a).await.unwrap();
        assert_eq!(ra.con_error, 0, "{}", ra.texto());
        sincronizar_solo_bd(&b, &pg_b).await.unwrap();
        sqlx::query("UPDATE revisiones SET nombre = 'EDITADA CON PERMISO' WHERE id = ?")
            .bind(id_rev)
            .execute(&b.escritura)
            .await
            .unwrap();
        let rb = sincronizar_solo_bd(&b, &pg_b).await.unwrap();
        assert_eq!(rb.rechazados, 0, "{}", rb.texto());
        assert_eq!(rb.con_error, 0, "{}", rb.texto());

        // f) Con ese PERMANENTE vigente, B se pone como responsable de la revisión: el servidor lo rechaza y el
        // dueño sigue siendo A.
        sqlx::query("UPDATE revisiones SET id_analista_responsable = ? WHERE id = ?")
            .bind(id_b)
            .bind(id_rev)
            .execute(&b.escritura)
            .await
            .unwrap();
        let rb = sincronizar_solo_bd(&b, &pg_b).await.unwrap();
        assert_eq!(rb.rechazados, 1, "{}", rb.texto());
        let dueno_servidor: Uuid = sqlx::query_scalar("SELECT id_analista_responsable FROM revisiones WHERE id = $1")
            .bind(id_rev)
            .fetch_one(&pg_a)
            .await
            .unwrap();
        assert_eq!(dueno_servidor, id_a, "el dueño en el servidor debe seguir siendo A");

        for base in [a, b] {
            base.cerrar().await;
        }
    }

    /// `rp_de_cambio`: el RP de una liquidación y de su detalle por la fila, y de un detalle ya borrado por sus campos.
    #[tokio::test(flavor = "multi_thread")]
    async fn rp_de_cambio_por_fila_y_por_campos() {
        let dir = tempfile::tempdir().unwrap();
        let (base, _boveda) = base_con_esquema(dir.path()).await;
        let mut con = base.escritura.acquire().await.unwrap();
        let (cliente, rp, emp, liq, det) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        sqlx::query("INSERT INTO clientes (id, nombre) VALUES (?, 'C')").bind(cliente).execute(&mut *con).await.unwrap();
        sqlx::query("INSERT INTO registros_patronales (id, id_cliente, registro) VALUES (?, ?, 'R1')")
            .bind(rp)
            .bind(cliente)
            .execute(&mut *con)
            .await
            .unwrap();
        sqlx::query("INSERT INTO empleados (id, id_cliente, nombre) VALUES (?, ?, 'E')").bind(emp).bind(cliente).execute(&mut *con).await.unwrap();
        sqlx::query("INSERT INTO liquidaciones (id, id_empleado, id_registro_patronal) VALUES (?, ?, ?)")
            .bind(liq)
            .bind(emp)
            .bind(rp)
            .execute(&mut *con)
            .await
            .unwrap();
        sqlx::query("INSERT INTO detalles_liquidaciones (id, id_liquidacion, clave) VALUES (?, ?, 'ALTA')")
            .bind(det)
            .bind(liq)
            .execute(&mut *con)
            .await
            .unwrap();

        assert_eq!(rp_de_cambio(&mut con, "liquidaciones", &liq, None).await.unwrap(), Some(rp));
        assert_eq!(rp_de_cambio(&mut con, "detalles_liquidaciones", &det, None).await.unwrap(), Some(rp));
        let borrado = Uuid::now_v7();
        let campos = json!({ "id_liquidacion": liq.to_string() });
        assert_eq!(rp_de_cambio(&mut con, "detalles_liquidaciones", &borrado, campos.as_object()).await.unwrap(), Some(rp));
        assert_eq!(rp_de_cambio(&mut con, "liquidaciones", &Uuid::now_v7(), None).await.unwrap(), None);
        drop(con);
        base.cerrar().await;
    }

    #[test]
    fn categoria_de_reconoce_membretes_y_documentos_primero() {
        assert_eq!(
            categoria_de("MEMBRETES/00000000-0000-0000-0000-000000000001/20261224000000_abcdef012345.png"),
            crate::boveda::CATEGORIA_MEMBRETES
        );
        assert_eq!(
            categoria_de("membretes/cliente/nominas/encabezado.png"),
            crate::boveda::CATEGORIA_MEMBRETES
        );
        assert_eq!(
            categoria_de("DOCUMENTOS/cliente/acta.pdf"),
            crate::boveda::CATEGORIA_DOCUMENTOS
        );
        assert_eq!(
            categoria_de("documentos_cliente/0001/entregable.pdf"),
            crate::boveda::CATEGORIA_DOCUMENTOS
        );
        assert_eq!(
            categoria_de("CLIENTE/RP/REV/Nominas/a.xml"),
            crate::boveda::CATEGORIA_NOMINAS
        );
        assert_eq!(
            categoria_de("CLIENTE/RP/REV/Reportes/r.xlsx"),
            crate::boveda::CATEGORIA_ENTREGABLES
        );
        assert_eq!(
            categoria_de("CLIENTE/RP/REV/Cedulas_de_cuotas/c.pdf"),
            crate::boveda::CATEGORIA_CEDULAS
        );
    }

    /// Contenido y `last_modified` de un objeto de prueba.
    type ObjetoConFecha = (Vec<u8>, Option<String>);

    /// Almacén en memoria que devuelve `last_modified` por clave (para probar fechas de bajada y reparación).
    #[derive(Default)]
    struct AlmacenConFechas {
        datos: std::sync::Mutex<BTreeMap<String, ObjetoConFecha>>,
    }

    impl AlmacenConFechas {
        fn insertar(&self, llave: &str, bytes: &[u8], fecha: Option<&str>) {
            self.datos.lock().unwrap().insert(llave.into(), (bytes.to_vec(), fecha.map(str::to_string)));
        }
    }

    impl AlmacenObjetos for AlmacenConFechas {
        fn subir(&self, llave: &str, datos: &[u8]) -> Resultado<()> {
            self.datos
                .lock()
                .unwrap()
                .entry(llave.into())
                .and_modify(|(b, _)| *b = datos.to_vec())
                .or_insert((datos.to_vec(), None));
            Ok(())
        }
        fn bajar(&self, llave: &str) -> Resultado<Vec<u8>> {
            self.datos.lock().unwrap().get(llave).map(|(b, _)| b.clone()).ok_or_else(|| Error::otro(format!("no existe '{llave}'")))
        }
        fn mover(&self, de: &str, a: &str) -> Resultado<()> {
            let mut m = self.datos.lock().unwrap();
            let v = m.remove(de).ok_or_else(|| Error::otro(format!("no existe '{de}'")))?;
            m.insert(a.into(), v);
            Ok(())
        }
        fn borrar(&self, llave: &str) -> Resultado<()> {
            self.datos.lock().unwrap().remove(llave);
            Ok(())
        }
        fn listar(&self) -> Resultado<Vec<String>> {
            Ok(self.datos.lock().unwrap().keys().cloned().collect())
        }
        fn listar_con_fecha(&self) -> Resultado<Vec<(String, Option<String>)>> {
            Ok(self.datos.lock().unwrap().iter().map(|(k, (_, f))| (k.clone(), f.clone())).collect())
        }
    }

    async fn insertar_sincronizado(
        base: &BaseLocal,
        boveda: &Boveda,
        llave: &str,
        categoria: &str,
        inserted_at: &str,
        updated_at: &str,
    ) {
        let nombre = llave.rsplit('/').next().unwrap_or(llave);
        let g = crate::boveda::registrar_nuevo(base, boveda, llave, categoria, nombre, &b"demo"[..]).await.unwrap();
        sqlx::query("UPDATE vault_objects SET sync_state = 'SINCRONIZADO', inserted_at = ?, updated_at = ? WHERE id = ?")
            .bind(inserted_at)
            .bind(updated_at)
            .bind(g.id)
            .execute(&base.escritura)
            .await
            .unwrap();
    }

    async fn fechas_archivo(base: &BaseLocal, llave: &str) -> (String, String) {
        sqlx::query_as("SELECT inserted_at, updated_at FROM vault_objects WHERE s3_key = ?")
            .bind(llave)
            .fetch_one(&base.lectura)
            .await
            .unwrap()
    }

    #[test]
    fn normalizar_fecha_remota_convierte_a_utc_con_milisegundos() {
        assert_eq!(normalizar_fecha_remota(Some("2025-12-24T21:43:53.123Z")).as_deref(), Some("2025-12-24T21:43:53.123Z"));
        assert_eq!(normalizar_fecha_remota(Some("2025-12-24T21:43:53Z")).as_deref(), Some("2025-12-24T21:43:53.000Z"));
        assert_eq!(normalizar_fecha_remota(Some("2025-12-24T15:43:53.45-06:00")).as_deref(), Some("2025-12-24T21:43:53.450Z"));
        assert_eq!(normalizar_fecha_remota(Some("2025-12-24T21:43:53.123987Z")).as_deref(), Some("2025-12-24T21:43:53.123Z"));
        assert_eq!(normalizar_fecha_remota(Some("")), None);
        assert_eq!(normalizar_fecha_remota(Some("no-es-fecha")), None);
        assert_eq!(normalizar_fecha_remota(None), None);
    }

    /// Fechas de documentos y membretes recibidos del almacén remoto:
    /// bajada nueva con fecha, reparación de lo ya bajado, equipo que subió sin cambios,
    /// fecha ilegible o `None`, y nóminas sin tocar.
    #[tokio::test(flavor = "multi_thread")]
    async fn fechas_de_documentos_en_bajada_y_reparacion() {
        let d = tempfile::tempdir().unwrap();
        let (base, bov) = base_con_esquema(&d.path().join("eq")).await;
        let mem = Arc::new(AlmacenConFechas::default());
        let almacen: Arc<dyn AlmacenObjetos> = mem.clone();

        // 1. Bajada nueva con fecha RFC 3339 (con zona horaria y sin milisegundos).
        let k_nuevo_doc = "DOCUMENTOS/00000000-0000-0000-0000-000000000001/Solicitud/aaaa1111_solicitud.pdf";
        mem.insertar(k_nuevo_doc, b"pdf-nuevo", Some("2025-03-10T09:15:30.45-06:00"));
        let k_nuevo_mem = "MEMBRETES/00000000-0000-0000-0000-000000000002/20250401120000_bbbb2222cccc.png";
        mem.insertar(k_nuevo_mem, b"png-nuevo", Some("2025-04-01T12:00:00Z"));
        let k_nuevo_invalido = "DOCUMENTOS/00000000-0000-0000-0000-000000000001/Otros/cccc3333_invalido.pdf";
        mem.insertar(k_nuevo_invalido, b"pdf-inv", Some("fecha-invalida"));

        // 2. Reparación de documentos y membretes ya bajados (inserted_at posterior a last_modified).
        let k_reparar_doc = "DOCUMENTOS/00000000-0000-0000-0000-000000000001/Aceptacion/dddd4444_oficio.pdf";
        insertar_sincronizado(
            &base,
            &bov,
            k_reparar_doc,
            crate::boveda::CATEGORIA_DOCUMENTOS,
            "2026-06-01T18:00:00.000Z",
            "2026-06-01T18:05:00.000Z",
        )
        .await;
        mem.insertar(k_reparar_doc, b"demo", Some("2026-01-15T10:20:30.123Z"));

        // Variante con `\` y NFD en el almacén para verificar el cruce por clave normalizada.
        let k_reparar_cli = "DOCUMENTOS_CLIENTE/00000000-0000-0000-0000-000000000003/Poder/eeee5555_Cédula.pdf";
        let k_reparar_cli_nfd = "DOCUMENTOS_CLIENTE\\00000000-0000-0000-0000-000000000003\\Poder\\eeee5555_Ce\u{0301}dula.pdf";
        insertar_sincronizado(
            &base,
            &bov,
            k_reparar_cli,
            crate::boveda::CATEGORIA_DOCUMENTOS,
            "2026-06-02T10:00:00.000Z",
            "2026-06-02T10:05:00.000Z",
        )
        .await;
        mem.insertar(k_reparar_cli_nfd, b"demo", Some("2026-02-20T08:00:00.500Z"));

        let k_reparar_mem = "MEMBRETES/00000000-0000-0000-0000-000000000002/20260301073000_ffff6666aaaa.png";
        insertar_sincronizado(
            &base,
            &bov,
            k_reparar_mem,
            crate::boveda::CATEGORIA_MEMBRETES,
            "2026-06-03T10:00:00.000Z",
            "2026-06-03T10:05:00.000Z",
        )
        .await;
        mem.insertar(k_reparar_mem, b"demo", Some("2026-03-01T07:30:00.000Z"));

        // 3. Equipo que subió el archivo: inserted_at anterior a last_modified -> no cambia.
        let k_subido = "DOCUMENTOS/00000000-0000-0000-0000-000000000001/Entrega/11112222_subido.pdf";
        insertar_sincronizado(
            &base,
            &bov,
            k_subido,
            crate::boveda::CATEGORIA_DOCUMENTOS,
            "2025-01-01T08:00:00.000Z",
            "2025-01-01T08:01:00.000Z",
        )
        .await;
        mem.insertar(k_subido, b"demo", Some("2025-01-01T08:02:00.000Z"));

        // 4. Fecha ilegible o None en el almacén -> se conserva la actual.
        let k_ilegible = "DOCUMENTOS/00000000-0000-0000-0000-000000000001/Prorroga/33334444_ilegible.pdf";
        insertar_sincronizado(
            &base,
            &bov,
            k_ilegible,
            crate::boveda::CATEGORIA_DOCUMENTOS,
            "2026-06-04T10:00:00.000Z",
            "2026-06-04T10:05:00.000Z",
        )
        .await;
        mem.insertar(k_ilegible, b"demo", Some("no-es-una-fecha"));

        let k_sin_fecha = "DOCUMENTOS/00000000-0000-0000-0000-000000000001/Conclusion/55556666_sin_fecha.pdf";
        insertar_sincronizado(
            &base,
            &bov,
            k_sin_fecha,
            crate::boveda::CATEGORIA_DOCUMENTOS,
            "2026-06-05T10:00:00.000Z",
            "2026-06-05T10:05:00.000Z",
        )
        .await;
        mem.insertar(k_sin_fecha, b"demo", None);

        // 5. Clave de nóminas: nunca se toca aunque su fecha local sea posterior.
        let k_nomina = "CLIENTE_DEMO/RP00000000/REV1/Nominas/demo.xml";
        insertar_sincronizado(
            &base,
            &bov,
            k_nomina,
            crate::boveda::CATEGORIA_NOMINAS,
            "2026-06-06T10:00:00.000Z",
            "2026-06-06T10:05:00.000Z",
        )
        .await;
        mem.insertar(k_nomina, b"demo", Some("2024-01-01T00:00:00.000Z"));

        let mut r = ResumenSync::default();
        sincronizar_archivos(&base, almacen, &bov, &mut r).await.unwrap();
        assert_eq!((r.archivos_bajados, r.archivos_con_error), (3, 0));

        // Verificar bajadas nuevas.
        assert_eq!(fechas_archivo(&base, k_nuevo_doc).await.0, "2025-03-10T15:15:30.450Z");
        assert_eq!(fechas_archivo(&base, k_nuevo_mem).await.0, "2025-04-01T12:00:00.000Z");
        let fecha_inv_local = fechas_archivo(&base, k_nuevo_invalido).await.0;
        assert!(chrono::DateTime::parse_from_rfc3339(&fecha_inv_local).is_ok());

        // Verificar reparaciones (updated_at intacto).
        assert_eq!(
            fechas_archivo(&base, k_reparar_doc).await,
            ("2026-01-15T10:20:30.123Z".into(), "2026-06-01T18:05:00.000Z".into())
        );
        assert_eq!(
            fechas_archivo(&base, k_reparar_cli).await,
            ("2026-02-20T08:00:00.500Z".into(), "2026-06-02T10:05:00.000Z".into())
        );
        assert_eq!(
            fechas_archivo(&base, k_reparar_mem).await,
            ("2026-03-01T07:30:00.000Z".into(), "2026-06-03T10:05:00.000Z".into())
        );

        // Verificar equipo que subió (no cambia).
        assert_eq!(
            fechas_archivo(&base, k_subido).await,
            ("2025-01-01T08:00:00.000Z".into(), "2025-01-01T08:01:00.000Z".into())
        );

        // Verificar fecha ilegible y None (se conserva la actual).
        assert_eq!(
            fechas_archivo(&base, k_ilegible).await,
            ("2026-06-04T10:00:00.000Z".into(), "2026-06-04T10:05:00.000Z".into())
        );
        assert_eq!(
            fechas_archivo(&base, k_sin_fecha).await,
            ("2026-06-05T10:00:00.000Z".into(), "2026-06-05T10:05:00.000Z".into())
        );

        // Verificar nóminas (no se toca).
        assert_eq!(
            fechas_archivo(&base, k_nomina).await,
            ("2026-06-06T10:00:00.000Z".into(), "2026-06-06T10:05:00.000Z".into())
        );

        base.cerrar().await;
    }

    #[test]
    fn limpiar_nulos_insercion_solo_quita_nulos_de_primer_nivel_en_insert() {
        let entrada = json!({
            "nombre": "CLIENTE DEMO",
            "razon_social": null,
            "activo": false,
            "intentos": 0,
            "nota": "",
            "detalle": { "campo_vacio": null, "ok": true },
        });
        let ins = limpiar_nulos_insercion("INSERT", entrada);
        assert_eq!(
            ins,
            json!({
                "nombre": "CLIENTE DEMO",
                "activo": false,
                "intentos": 0,
                "nota": "",
                "detalle": { "campo_vacio": null, "ok": true },
            })
        );
        assert!(ins.get("razon_social").is_none());

        let upd = limpiar_nulos_insercion("UPDATE", json!({ "razon_social": null, "nombre": "OTRO" }));
        assert_eq!(upd, json!({ "razon_social": null, "nombre": "OTRO" }));

        let del = limpiar_nulos_insercion("DELETE", json!({ "extra": null }));
        assert_eq!(del, json!({ "extra": null }));
    }

    #[test]
    fn filas_a_releer_incluye_fusionado_sin_campos_descartados() {
        let id_local = Uuid::now_v7();
        let id_srv = Uuid::now_v7();
        let entradas = vec![Entrada {
            seq: 1,
            tabla: "clientes".into(),
            id: id_local,
            op: "INSERT".into(),
        }];
        let resultados = vec![json!({
            "i": 1,
            "estado": "fusionado",
            "id_servidor": id_srv.to_string(),
        })];
        let releer = filas_a_releer(&entradas, &resultados);
        assert_eq!(releer, BTreeSet::from([("clientes".to_string(), id_srv)]));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn aplicar_fila_releida_respeta_cambios_pendientes() {
        let d = tempfile::tempdir().unwrap();
        let (base, _bov) = base_con_esquema(d.path()).await;
        let id_upd = Uuid::now_v7();
        let id_del = Uuid::now_v7();

        let mut con = base.escritura.acquire().await.unwrap();
        marcar_bajada(&mut con, true).await.unwrap();
        sqlx::query("INSERT INTO clientes (id, nombre, razon_social, rfc) VALUES (?, ?, ?, ?)")
            .bind(id_upd)
            .bind("NOMBRE LOCAL")
            .bind("RAZON LOCAL PENDIENTE")
            .bind("XDEMO000001A")
            .execute(&mut *con)
            .await
            .unwrap();
        marcar_bajada(&mut con, false).await.unwrap();

        // Pendiente local: UPDATE de razon_social (PENDIENTE), UPDATE ya ENVIADO de representante_legal,
        // y DELETE pendiente de otra fila que no debe revivirse al releerla del servidor.
        sqlx::query(
            "INSERT INTO sync_salida (tabla, id, op, campos, hlc, estado) VALUES \
                 ('clientes', ?, 'UPDATE', '{\"razon_social\":\"RAZON LOCAL PENDIENTE\"}', '000000000000002-0', 'PENDIENTE'), \
                 ('clientes', ?, 'UPDATE', '{\"representante_legal\":\"REP VIEJO\"}', '000000000000001-0', 'ENVIADO'), \
                 ('clientes', ?, 'DELETE', NULL, '000000000000003-0', 'PENDIENTE')",
        )
        .bind(id_upd)
        .bind(id_upd)
        .bind(id_del)
        .execute(&mut *con)
        .await
        .unwrap();

        let fila_srv_upd = json!({
            "id": id_upd.to_string(),
            "nombre": "NOMBRE SERVIDOR",
            "razon_social": "RAZON SERVIDOR",
            "rfc": "XDEMO000001A",
            "representante_legal": "REP SERVIDOR",
            "inserted_at": "2026-01-01T00:00:00.000000Z",
            "updated_at": "2026-01-01T00:00:00.000000Z",
        });
        let fila_srv_del = json!({
            "id": id_del.to_string(),
            "nombre": "CLIENTE BORRADO LOCAL",
            "rfc": "XDEMO000002B",
            "inserted_at": "2026-01-01T00:00:00.000000Z",
            "updated_at": "2026-01-01T00:00:00.000000Z",
        });

        marcar_bajada(&mut con, true).await.unwrap();
        aplicar_fila_releida(&mut con, "clientes", &id_upd, Some(&fila_srv_upd)).await.unwrap();
        aplicar_fila_releida(&mut con, "clientes", &id_del, Some(&fila_srv_del)).await.unwrap();
        marcar_bajada(&mut con, false).await.unwrap();

        let leida: (String, Option<String>, Option<String>, Option<String>) = sqlx::query_as(
            "SELECT nombre, razon_social, rfc, representante_legal FROM clientes WHERE id = ?",
        )
        .bind(id_upd)
        .fetch_one(&mut *con)
        .await
        .unwrap();
        assert_eq!(
            leida,
            (
                "NOMBRE SERVIDOR".into(),
                Some("RAZON LOCAL PENDIENTE".into()),
                Some("XDEMO000001A".into()),
                Some("REP SERVIDOR".into()),
            )
        );

        let revivida: i64 = sqlx::query_scalar("SELECT count(*) FROM clientes WHERE id = ?")
            .bind(id_del)
            .fetch_one(&mut *con)
            .await
            .unwrap();
        assert_eq!(revivida, 0, "un DELETE pendiente no debe permitir revivir la fila");

        // Extra: un INSERT pendiente con null no pisa el dato del servidor; sí sobrepone los no nulos.
        let id_ins = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO sync_salida (tabla, id, op, campos, hlc, estado) VALUES \
                 ('clientes', ?, 'INSERT', '{\"nombre\":\"ALTA LOCAL\",\"razon_social\":null,\"curp\":\"CURPDEMO0000000001\"}', '000000000000001-0', 'PENDIENTE')",
        )
        .bind(id_ins)
        .execute(&mut *con)
        .await
        .unwrap();
        let fila_srv_ins = json!({
            "id": id_ins.to_string(),
            "nombre": "ALTA SERVIDOR",
            "razon_social": "RAZON BUENA SERVIDOR",
            "rfc": "XDEMO000003C",
            "inserted_at": "2026-01-01T00:00:00.000000Z",
            "updated_at": "2026-01-01T00:00:00.000000Z",
        });
        marcar_bajada(&mut con, true).await.unwrap();
        aplicar_fila_releida(&mut con, "clientes", &id_ins, Some(&fila_srv_ins)).await.unwrap();
        marcar_bajada(&mut con, false).await.unwrap();
        let leida_ins: (String, Option<String>, Option<String>) =
            sqlx::query_as("SELECT nombre, razon_social, curp FROM clientes WHERE id = ?")
                .bind(id_ins)
                .fetch_one(&mut *con)
                .await
                .unwrap();
        assert_eq!(
            leida_ins,
            (
                "ALTA LOCAL".into(),
                Some("RAZON BUENA SERVIDOR".into()),
                Some("CURPDEMO0000000001".into()),
            )
        );

        drop(con);
        base.cerrar().await;
    }

    /// Un alta hecha sin red que se fusiona por clave natural no debe borrar datos existentes del servidor;
    /// un UPDATE intencional a NULL sí debe borrarlos.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "requiere DOCU_PRUEBA_PG_URL_A y DOCU_PRUEBA_PG_URL_B"]
    async fn alta_sin_red_no_borra_datos_del_servidor() {
        let (Ok(url_a), Ok(url_b)) = (std::env::var("DOCU_PRUEBA_PG_URL_A"), std::env::var("DOCU_PRUEBA_PG_URL_B")) else { return };
        let d = tempfile::tempdir().unwrap();
        let (a, pg_a, _bov_a) = equipo(url_a, &d.path().join("a")).await;
        let (b, pg_b, _bov_b) = equipo(url_b, &d.path().join("b")).await;

        let sufijo = Uuid::now_v7().simple().to_string().to_uppercase();
        let rfc = format!("Z{}", &sufijo[sufijo.len() - 12..]).to_uppercase();
        let nombre_a = format!("PRUEBA ALTA A {sufijo}");
        let nombre_b = format!("PRUEBA ALTA B {sufijo}");
        let razon = format!("RAZON SOCIAL A {sufijo}");

        // A crea un cliente con RFC y razón social, y sincroniza.
        let id_a = Uuid::now_v7();
        sqlx::query("INSERT INTO clientes (id, nombre, rfc, razon_social) VALUES (?, ?, ?, ?)")
            .bind(id_a)
            .bind(&nombre_a)
            .bind(&rfc)
            .bind(&razon)
            .execute(&a.escritura)
            .await
            .unwrap();
        let ra = sincronizar_solo_bd(&a, &pg_a).await.unwrap();
        assert_eq!((ra.con_error, ra.rechazados), (0, 0), "{}", ra.texto());

        // B, sin bajar cambios, crea el mismo RFC con otro id y sin razón social, y sincroniza.
        let id_b = Uuid::now_v7();
        sqlx::query("INSERT INTO clientes (id, nombre, rfc) VALUES (?, ?, ?)")
            .bind(id_b)
            .bind(&nombre_b)
            .bind(&rfc)
            .execute(&b.escritura)
            .await
            .unwrap();
        let rb = sincronizar_solo_bd(&b, &pg_b).await.unwrap();
        assert_eq!((rb.con_error, rb.rechazados), (0, 0), "{}", rb.texto());
        assert_eq!(rb.fusionados, 1, "el alta de B debe fusionarse con la de A: {}", rb.texto());

        let razon_srv: Option<String> = sqlx::query_scalar("SELECT razon_social FROM public.clientes WHERE id = $1")
            .bind(id_a)
            .fetch_one(&pg_a)
            .await
            .unwrap();
        assert_eq!(razon_srv, Some(razon.clone()), "la razón social debe seguir en el servidor");

        let clientes_b = cliente_por_rfc(&b, &rfc).await;
        assert_eq!(clientes_b.len(), 1, "un solo cliente con ese RFC en B");
        assert_eq!(clientes_b[0].0, id_a, "gana el id de A");
        assert_eq!(razon_social(&b, id_a).await, Some(razon.clone()), "la razón social debe estar en la base de B");
        let cola_b: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_salida").fetch_one(&b.lectura).await.unwrap();
        assert_eq!(cola_b, 0, "la cola de B debe quedar vacía");

        // B pone razón social NULL con UPDATE, sincroniza, y en el servidor queda NULL.
        sqlx::query("UPDATE clientes SET razon_social = NULL WHERE id = ?")
            .bind(id_a)
            .execute(&b.escritura)
            .await
            .unwrap();
        let rb2 = sincronizar_solo_bd(&b, &pg_b).await.unwrap();
        assert_eq!((rb2.con_error, rb2.rechazados), (0, 0), "{}", rb2.texto());
        let razon_srv_nula: Option<String> = sqlx::query_scalar("SELECT razon_social FROM public.clientes WHERE id = $1")
            .bind(id_a)
            .fetch_one(&pg_a)
            .await
            .unwrap();
        assert_eq!(razon_srv_nula, None, "un UPDATE intencional a NULL sí debe borrar razon_social en el servidor");

        // Analista: enviar un INSERT de analistas con id nuevo, el nombre del analista de A y usuario_pg null
        // pasado por limpiar_nulos_insercion; usuario_pg no debe cambiar en el servidor.
        let (id_analista, nombre_analista, usuario_pg_antes): (Uuid, String, String) = sqlx::query_as(
            "SELECT id, nombre, usuario_pg FROM public.analistas WHERE usuario_pg = current_user",
        )
        .fetch_one(&pg_a)
        .await
        .unwrap();
        let campos_analista = limpiar_nulos_insercion(
            "INSERT",
            json!({
                "nombre": nombre_analista,
                "usuario_pg": null,
            }),
        );
        assert!(campos_analista.get("usuario_pg").is_none());
        let disp_a = dispositivo(&a).await.unwrap();
        let hlc = format!("{:015}-{}", chrono::Utc::now().timestamp_millis(), disp_a.simple());
        let lote = json!([{
            "tabla": "analistas",
            "id": Uuid::now_v7().to_string(),
            "op": "INSERT",
            "campos": campos_analista,
            "hlc": hlc,
        }]);
        let resp: Value = sqlx::query_scalar("SELECT public.sync_aplicar_lote($1, $2)")
            .bind(disp_a)
            .bind(Json(lote))
            .fetch_one(&pg_a)
            .await
            .unwrap();
        assert_eq!(resp["resultados"][0]["estado"].as_str(), Some("fusionado"), "{resp}");
        let usuario_pg_despues: Option<String> = sqlx::query_scalar("SELECT usuario_pg FROM public.analistas WHERE id = $1")
            .bind(id_analista)
            .fetch_one(&pg_a)
            .await
            .unwrap();
        assert_eq!(usuario_pg_despues.as_deref(), Some(usuario_pg_antes.as_str()), "usuario_pg no debe cambiar");

        for base in [a, b] {
            base.cerrar().await;
        }
    }
}
