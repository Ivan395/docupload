//! Aplicar en la base local filas y cambios que vienen del servidor (hidratación, bajada y reconciliación).
//!
//! Todo se hace con `sync_estado.aplicando_bajada = '1'`: los disparadores de captura no los vuelven a encolar.
//! LWW por campo (10.3, paso 7): un campo remoto se aplica si su HLC es mayor que la versión local del campo
//! (o de la fila, `'*'`).

use serde_json::{Map, Value};
use sqlx::sqlite::SqliteArguments;
use sqlx::{Arguments, SqliteConnection};
use uuid::Uuid;

use crate::esquema::{self, catalogo, Tabla};
use crate::valores::desde_pg;
use crate::{Error, Resultado};

fn q(id: &str) -> String {
    format!("\"{}\"", id.replace('"', "\"\""))
}

pub async fn marcar_bajada(con: &mut SqliteConnection, activa: bool) -> Resultado<()> {
    esquema::fijar_estado(&mut *con, "aplicando_bajada", if activa { Some("1") } else { None }).await
}

pub fn tabla(nombre: &str) -> Resultado<&'static Tabla> {
    catalogo().tabla(nombre).ok_or_else(|| Error::otro(format!("tabla desconocida para la sincronización: {nombre}")))
}

/// Inserta o reemplaza la fila completa (las columnas que no vengan quedan NULL).
pub async fn upsert_fila(con: &mut SqliteConnection, t: &Tabla, fila: &Map<String, Value>) -> Resultado<()> {
    let cols: Vec<&str> = t.columnas.iter().map(|c| c.nombre.as_str()).collect();
    let mut args = SqliteArguments::default();
    for c in &t.columnas {
        desde_pg(c, fila.get(&c.nombre))?.enlazar(&mut args)?;
    }
    let sql = format!(
        "INSERT INTO {} ({}) VALUES ({}) ON CONFLICT (id) DO UPDATE SET {}",
        q(&t.tabla),
        cols.iter().map(|c| q(c)).collect::<Vec<_>>().join(", "),
        vec!["?"; cols.len()].join(", "),
        cols.iter().filter(|c| **c != "id").map(|c| format!("{0} = excluded.{0}", q(c))).collect::<Vec<_>>().join(", ")
    );
    sqlx::query_with(sqlx::AssertSqlSafe(sql), args).execute(&mut *con).await?;
    Ok(())
}

/// Versión local de un campo (o de la fila).
pub async fn version_local(con: &mut SqliteConnection, t: &str, id: &Uuid, campo: &str) -> Resultado<String> {
    let v: Option<String> = sqlx::query_scalar(
        "SELECT COALESCE((SELECT hlc FROM sync_versiones_campo WHERE tabla = ?1 AND id = ?2 AND campo = ?3),
                         (SELECT hlc FROM sync_versiones_campo WHERE tabla = ?1 AND id = ?2 AND campo = '*'))",
    )
    .bind(t)
    .bind(id)
    .bind(campo)
    .fetch_one(&mut *con)
    .await?;
    Ok(v.unwrap_or_default())
}

pub async fn fijar_version(con: &mut SqliteConnection, t: &str, id: &Uuid, campo: &str, hlc: &str) -> Resultado<()> {
    sqlx::query(
        "INSERT INTO sync_versiones_campo (tabla, id, campo, hlc) VALUES (?, ?, ?, ?)
         ON CONFLICT (tabla, id, campo) DO UPDATE SET hlc = excluded.hlc",
    )
    .bind(t)
    .bind(id)
    .bind(campo)
    .bind(hlc)
    .execute(&mut *con)
    .await?;
    Ok(())
}

pub async fn existe(con: &mut SqliteConnection, t: &str, id: &Uuid) -> Resultado<bool> {
    let n: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {} WHERE id = ?", q(t))))
        .bind(id)
        .fetch_one(&mut *con)
        .await?;
    Ok(n > 0)
}

/// Resultado de aplicar un cambio remoto.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Aplicado {
    pub campos_aplicados: usize,
    pub campos_ignorados: usize,
    pub borrada: bool,
    pub insertada: bool,
}

/// Aplica un cambio bajado del servidor (`op`, `campos`, `hlc`) con LWW por campo.
pub async fn aplicar_cambio(
    con: &mut SqliteConnection,
    t: &Tabla,
    id: &Uuid,
    op: &str,
    campos: Option<&Map<String, Value>>,
    hlc: &str,
) -> Resultado<Aplicado> {
    let mut r = Aplicado::default();
    match op {
        "DELETE" => {
            if let Some(nuevo) = campos.and_then(|c| c.get("fusionado_en")).and_then(|v| v.as_str()) {
                // El servidor fusionó esta fila en otra: se mueven los hijos y se quita la local.
                let nuevo = Uuid::parse_str(nuevo).map_err(|e| Error::otro(e.to_string()))?;
                fusionar_local(con, t, id, &nuevo).await?;
                r.borrada = true;
                return Ok(r);
            }
            let max: Option<String> = sqlx::query_scalar("SELECT max(hlc) FROM sync_versiones_campo WHERE tabla = ? AND id = ?")
                .bind(&t.tabla)
                .bind(id)
                .fetch_one(&mut *con)
                .await?;
            if max.as_deref().unwrap_or("") < hlc {
                sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM {} WHERE id = ?", q(&t.tabla))))
                    .bind(id)
                    .execute(&mut *con)
                    .await?;
                sqlx::query("DELETE FROM sync_versiones_campo WHERE tabla = ? AND id = ?")
                    .bind(&t.tabla)
                    .bind(id)
                    .execute(&mut *con)
                    .await?;
                r.borrada = true;
            }
        }
        _ => {
            let campos = campos.ok_or_else(|| Error::otro("cambio sin campos"))?;
            if op == "INSERT" && !existe(con, &t.tabla, id).await? {
                let mut fila = campos.clone();
                fila.insert("id".into(), Value::String(id.to_string()));
                upsert_fila(con, t, &fila).await?;
                fijar_version(con, &t.tabla, id, "*", hlc).await?;
                r.insertada = true;
                return Ok(r);
            }
            // UPDATE (o INSERT de una fila que ya existe): campo por campo.
            let mut sets = Vec::new();
            let mut args = SqliteArguments::default();
            for (k, v) in campos {
                let Some(c) = t.columna(k) else { continue };
                if k == "id" {
                    continue;
                }
                let gana = k == "updated_at" || k == "inserted_at" || version_local(con, &t.tabla, id, k).await?.as_str() < hlc;
                if gana {
                    sets.push(format!("{} = ?", q(k)));
                    desde_pg(c, Some(v))?.enlazar(&mut args)?;
                    if k != "updated_at" && k != "inserted_at" {
                        fijar_version(con, &t.tabla, id, k, hlc).await?;
                        r.campos_aplicados += 1;
                    }
                } else {
                    r.campos_ignorados += 1;
                }
            }
            if !sets.is_empty() {
                args.add(*id).map_err(|e| Error::otro(e.to_string()))?;
                sqlx::query_with(
                    sqlx::AssertSqlSafe(format!("UPDATE {} SET {} WHERE id = ?", q(&t.tabla), sets.join(", "))),
                    args,
                )
                .execute(&mut *con)
                .await?;
            }
        }
    }
    esquema::observar_hlc(&mut *con, hlc).await?;
    Ok(r)
}

/// Fusión local (9.4, paso 3): la fila `local` pasa a ser `servidor`.
/// - Si `servidor` no existe en local: se cambia el id (ON UPDATE CASCADE mueve a los hijos).
/// - Si ya existe: se mueven los hijos (los que chocarían por un índice único se quedan con la versión del
///   servidor) y se borra la fila local.
///
/// También se reescriben las entradas pendientes de la cola de salida.
pub async fn fusionar_local(con: &mut SqliteConnection, t: &Tabla, local: &Uuid, servidor: &Uuid) -> Resultado<()> {
    if local == servidor {
        return Ok(());
    }
    if !existe(con, &t.tabla, servidor).await? {
        sqlx::query(sqlx::AssertSqlSafe(format!("UPDATE {} SET id = ? WHERE id = ?", q(&t.tabla))))
            .bind(servidor)
            .bind(local)
            .execute(&mut *con)
            .await?;
    } else {
        for hija in &catalogo().tablas {
            for fk in hija.fks.iter().filter(|f| f.tabla_ref == t.tabla && f.columnas.len() == 1) {
                let col = q(&fk.columnas[0]);
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "UPDATE OR IGNORE {} SET {col} = ? WHERE {col} = ?",
                    q(&hija.tabla)
                )))
                .bind(servidor)
                .bind(local)
                .execute(&mut *con)
                .await?;
            }
        }
        sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM {} WHERE id = ?", q(&t.tabla))))
            .bind(local)
            .execute(&mut *con)
            .await?;
    }
    sqlx::query("UPDATE sync_versiones_campo SET id = ? WHERE tabla = ? AND id = ? AND NOT EXISTS
                 (SELECT 1 FROM sync_versiones_campo v WHERE v.tabla = sync_versiones_campo.tabla AND v.id = ? AND v.campo = sync_versiones_campo.campo)")
        .bind(servidor)
        .bind(&t.tabla)
        .bind(local)
        .bind(servidor)
        .execute(&mut *con)
        .await?;
    sqlx::query("DELETE FROM sync_versiones_campo WHERE tabla = ? AND id = ?").bind(&t.tabla).bind(local).execute(&mut *con).await?;
    // Cola de salida: id propio y referencias dentro de `campos` (los UUID van en hex).
    sqlx::query("UPDATE sync_salida SET id = ? WHERE tabla = ? AND id = ? AND estado <> 'ENVIADO'")
        .bind(servidor)
        .bind(&t.tabla)
        .bind(local)
        .execute(&mut *con)
        .await?;
    sqlx::query("UPDATE sync_salida SET campos = replace(campos, ?, ?) WHERE estado <> 'ENVIADO' AND instr(campos, ?) > 0")
        .bind(local.simple().to_string())
        .bind(servidor.simple().to_string())
        .bind(local.simple().to_string())
        .execute(&mut *con)
        .await?;
    // UUID dentro de columnas JSON (reportes_cambios.antes/despues, respaldo_depuracion.datos, …).
    for tj in &catalogo().tablas {
        for c in tj.columnas.iter().filter(|c| c.tipo == esquema::TipoColumna::Json) {
            let col = q(&c.nombre);
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE {} SET {col} = replace({col}, ?1, ?2) WHERE instr({col}, ?1) > 0",
                q(&tj.tabla)
            )))
            .bind(local.hyphenated().to_string())
            .bind(servidor.hyphenated().to_string())
            .execute(&mut *con)
            .await?;
        }
    }
    Ok(())
}
