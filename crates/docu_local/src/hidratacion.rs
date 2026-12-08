//! Hidratación inicial de una base nueva con los datos del servidor (D36, 12.2 paso 4).
//!
//! - Una sola transacción `REPEATABLE READ READ ONLY` en el servidor: el cursor (`sync_cursor_inicial`) y todas
//!   las tablas salen de la misma foto. Lo que cambie durante la descarga llega en la primera sincronización.
//! - Las filas se insertan con `aplicando_bajada = 1` (no se encolan) y `defer_foreign_keys` (ciclos).
//! - Se comparan los conteos por tabla con los del servidor en la misma foto.
//! - Los archivos referidos (`archivos_cedulas`, `exportaciones_reportes`) quedan `PENDIENTE_BAJADA`.

use serde_json::Value;
use sqlx::postgres::PgPool;
use sqlx::{Connection, Row, SqliteConnection};
use uuid::Uuid;

use crate::aplicar::{marcar_bajada, upsert_fila};
use crate::esquema::{self, catalogo};
use crate::{Error, Resultado};

const LOTE: i64 = 2000;

/// Avance para la pantalla "Preparando la base local".
#[derive(Debug, Clone)]
pub struct Avance {
    pub tabla: String,
    pub indice: usize,
    pub total_tablas: usize,
    pub filas: u64,
}

#[derive(Debug, Default, Clone)]
pub struct ResumenHidratacion {
    pub filas_por_tabla: Vec<(String, u64)>,
    pub versiones: u64,
    pub archivos_pendientes: u64,
    pub cursor_xid: String,
}

impl ResumenHidratacion {
    pub fn total_filas(&self) -> u64 {
        self.filas_por_tabla.iter().map(|(_, n)| n).sum()
    }
}

fn q(id: &str) -> String {
    format!("\"{}\"", id.replace('"', "\"\""))
}

/// Descarga todo el servidor a la conexión local `con` (base recién creada con el esquema aplicado).
pub async fn hidratar(
    con: &mut SqliteConnection,
    pg: &PgPool,
    progreso: &(dyn Fn(Avance) + Send + Sync),
) -> Resultado<ResumenHidratacion> {
    crate::remoto::verificar_version_servidor(pg).await?;
    let mut tx_pg = pg.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx_pg).await?;
    let cursor: Value = sqlx::query_scalar("SELECT public.sync_cursor_inicial()").fetch_one(&mut *tx_pg).await?;
    let cursor_xid = cursor["cursor_xid"].as_str().unwrap_or("0").to_string();
    let cursor_seq = cursor["cursor_seq"].as_i64().unwrap_or(i64::MAX);

    let mut tx = con.begin().await?;
    sqlx::query("PRAGMA defer_foreign_keys = ON").execute(&mut *tx).await?;
    marcar_bajada(&mut tx, true).await?;
    let mut res = ResumenHidratacion { cursor_xid: cursor_xid.clone(), ..Default::default() };
    let cat = catalogo();
    for (i, nombre) in cat.orden.iter().enumerate() {
        let t = cat.tabla(nombre).unwrap();
        let mut ultimo = Uuid::nil();
        let mut n: u64 = 0;
        loop {
            let filas = sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT t.id, to_jsonb(t) AS fila FROM public.{} t WHERE t.id > $1 ORDER BY t.id LIMIT {LOTE}",
                q(nombre)
            )))
            .bind(ultimo)
            .fetch_all(&mut *tx_pg)
            .await?;
            if filas.is_empty() {
                break;
            }
            for f in &filas {
                let id: Uuid = f.try_get("id")?;
                let fila: Value = f.try_get("fila")?;
                let obj = fila.as_object().ok_or_else(|| Error::otro("fila no es un objeto"))?;
                upsert_fila(&mut tx, t, obj).await?;
                if nombre == "archivos_cedulas" || nombre == "exportaciones_reportes" {
                    if let Some(llave) = obj.get("rustfs_key").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                        let categoria = if nombre == "archivos_cedulas" {
                            crate::boveda::CATEGORIA_CEDULAS
                        } else {
                            crate::boveda::CATEGORIA_ENTREGABLES
                        };
                        let nombre_original = llave.rsplit('/').next().unwrap_or(llave);
                        crate::boveda::registrar_pendiente_bajada(
                            &mut *tx,
                            llave,
                            categoria,
                            obj.get("sha256").and_then(|v| v.as_str()),
                            nombre_original,
                        )
                        .await?;
                        res.archivos_pendientes += 1;
                    }
                }
                ultimo = id;
                n += 1;
            }
            progreso(Avance { tabla: nombre.clone(), indice: i + 1, total_tablas: cat.orden.len(), filas: n });
            if (filas.len() as i64) < LOTE {
                break;
            }
        }
        let en_servidor: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM public.{}", q(nombre))))
            .fetch_one(&mut *tx_pg)
            .await?;
        let en_local: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {}", q(nombre))))
            .fetch_one(&mut *tx)
            .await?;
        if en_servidor != en_local || en_local as u64 != n {
            return Err(Error::otro(format!(
                "La tabla {nombre} no quedó completa: servidor {en_servidor}, local {en_local}."
            )));
        }
        res.filas_por_tabla.push((nombre.clone(), n));
    }

    // Versiones por campo (base del LWW).
    let mut desde: (String, Uuid, String) = (String::new(), Uuid::nil(), String::new());
    loop {
        let filas = sqlx::query(
            "SELECT tabla::text, id, campo::text, hlc::text FROM public.sync_versiones_campo
             WHERE (tabla, id, campo) > ($1, $2, $3) ORDER BY tabla, id, campo LIMIT 5000",
        )
        .bind(&desde.0)
        .bind(desde.1)
        .bind(&desde.2)
        .fetch_all(&mut *tx_pg)
        .await?;
        if filas.is_empty() {
            break;
        }
        let mut max_hlc = String::new();
        for f in &filas {
            let (t, id, c, h): (String, Uuid, String, String) = (f.try_get(0)?, f.try_get(1)?, f.try_get(2)?, f.try_get(3)?);
            if cat.tabla(&t).is_some() {
                crate::aplicar::fijar_version(&mut tx, &t, &id, &c, &h).await?;
                res.versiones += 1;
            }
            if h > max_hlc {
                max_hlc = h.clone();
            }
            desde = (t, id, c);
        }
        esquema::observar_hlc(&mut *tx, &max_hlc).await?;
        if filas.len() < 5000 {
            break;
        }
    }
    tx_pg.rollback().await?;

    esquema::fijar_estado(&mut *tx, "cursor_xid", Some(&cursor_xid)).await?;
    esquema::fijar_estado(&mut *tx, "cursor_seq", Some(&cursor_seq.to_string())).await?;
    esquema::fijar_estado(&mut *tx, "hidratacion", Some("COMPLETA")).await?;
    esquema::fijar_estado(&mut *tx, "hidratada_at", Some(&chrono::Utc::now().to_rfc3339())).await?;
    marcar_bajada(&mut tx, false).await?;
    tx.commit().await?;
    Ok(res)
}
