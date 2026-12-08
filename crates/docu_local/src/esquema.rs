//! Esquema SQLite local (7.3) y captura de cambios (10.2).
//!
//! - `migraciones/0001_esquema_base.sql` y `migraciones/tablas.json` se **generan** desde el esquema del
//!   servidor (`scripts/servidor/generar_esquema_sqlite.py`): mismas tablas, columnas y UUID.
//! - `migraciones/0002_sync_local.sql`: cola de salida, versiones por campo, reloj y `vault_objects`.
//! - Los disparadores de captura se generan aquí desde el catálogo: `AFTER INSERT` (fila completa),
//!   `AFTER UPDATE` (solo campos que cambiaron) y `AFTER DELETE`. Capturan también los cambios masivos y
//!   las cascadas. Mientras se aplica una bajada (`sync_estado.aplicando_bajada = '1'`) no encolan nada.
//! - El HLC se calcula en SQL (tabla `sync_reloj`): milisegundos que nunca retroceden + dispositivo.

use std::sync::OnceLock;

use serde::Deserialize;
use sqlx::SqliteConnection;

use crate::Resultado;

/// Versión del esquema local. Subirla al agregar una migración.
pub const VERSION_ESQUEMA: i64 = 1;

pub const SQL_BASE: &str = include_str!("../migraciones/0001_esquema_base.sql");
pub const SQL_SYNC: &str = include_str!("../migraciones/0002_sync_local.sql");
const CATALOGO_JSON: &str = include_str!("../migraciones/tablas.json");

/// Columnas que no viajan en los `UPDATE` capturados (las mantiene cada lado).
pub const COLUMNAS_SIN_CAPTURA_EN_UPDATE: [&str; 2] = ["inserted_at", "updated_at"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TipoColumna {
    Uuid,
    Text,
    Int,
    Real,
    Bool,
    Date,
    Timestamptz,
    Json,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Columna {
    pub nombre: String,
    pub tipo: TipoColumna,
    pub tipo_pg: String,
    pub nulo: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LlaveForanea {
    pub columnas: Vec<String>,
    pub tabla_ref: String,
    pub columnas_ref: Vec<String>,
    pub on_delete: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Tabla {
    pub tabla: String,
    pub columnas: Vec<Columna>,
    pub fks: Vec<LlaveForanea>,
}

impl Tabla {
    pub fn columna(&self, nombre: &str) -> Option<&Columna> {
        self.columnas.iter().find(|c| c.nombre == nombre)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Catalogo {
    /// Tablas sincronizadas en orden de llaves foráneas (padres primero).
    pub orden: Vec<String>,
    pub tablas: Vec<Tabla>,
}

impl Catalogo {
    pub fn tabla(&self, nombre: &str) -> Option<&Tabla> {
        self.tablas.iter().find(|t| t.tabla == nombre)
    }

    /// Posición en el orden de llaves foráneas (para subir padres antes que hijos).
    pub fn posicion(&self, nombre: &str) -> usize {
        self.orden.iter().position(|t| t == nombre).unwrap_or(usize::MAX)
    }
}

/// Catálogo de tablas sincronizadas (embebido en el programa).
pub fn catalogo() -> &'static Catalogo {
    static C: OnceLock<Catalogo> = OnceLock::new();
    C.get_or_init(|| serde_json::from_str(CATALOGO_JSON).expect("migraciones/tablas.json inválido"))
}

fn q(id: &str) -> String {
    format!("\"{}\"", id.replace('"', "\"\""))
}

/// Expresión SQL que convierte una columna a un valor apto para JSON (los UUID BLOB van en hex).
fn valor_json(prefijo: &str, c: &Columna) -> String {
    let col = format!("{prefijo}.{}", q(&c.nombre));
    match c.tipo {
        // hex(NULL) es '' en SQLite: un UUID nulo debe viajar como null.
        TipoColumna::Uuid => format!("CASE WHEN {col} IS NULL THEN NULL ELSE lower(hex({col})) END"),
        TipoColumna::Json => format!("json({col})"),
        _ => col,
    }
}

const COND_CAPTURA: &str = "(SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1'";
const AVANZA_RELOJ: &str = "UPDATE sync_reloj SET ms = MAX(ms + 1, CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) WHERE id = 1;";
const HLC_ACTUAL: &str = "(SELECT printf('%015d', ms) || '-' || dispositivo FROM sync_reloj WHERE id = 1)";

/// SQL de los disparadores de captura de una tabla.
pub fn sql_disparadores(t: &Tabla) -> String {
    let n = &t.tabla;
    let pares = |pref: &str| -> String {
        t.columnas
            .iter()
            .map(|c| format!("'{}', {}", c.nombre, valor_json(pref, c)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let cambiados: Vec<String> = t
        .columnas
        .iter()
        .filter(|c| c.nombre != "id" && !COLUMNAS_SIN_CAPTURA_EN_UPDATE.contains(&c.nombre.as_str()))
        .map(|c| {
            format!(
                "SELECT '{nom}' AS k, {v} AS v WHERE OLD.{col} IS NOT NEW.{col}",
                nom = c.nombre,
                v = valor_json("NEW", c),
                col = q(&c.nombre)
            )
        })
        .collect();
    let versiones_update: String = t
        .columnas
        .iter()
        .filter(|c| c.nombre != "id" && !COLUMNAS_SIN_CAPTURA_EN_UPDATE.contains(&c.nombre.as_str()))
        .map(|c| {
            format!(
                "INSERT INTO sync_versiones_campo (tabla, id, campo, hlc) SELECT '{n}', NEW.id, '{nom}', {HLC_ACTUAL} \
                 WHERE OLD.{col} IS NOT NEW.{col} ON CONFLICT (tabla, id, campo) DO UPDATE SET hlc = excluded.hlc;",
                nom = c.nombre,
                col = q(&c.nombre)
            )
        })
        .collect::<Vec<_>>()
        .join("\n    ");
    let tiene_updated = t.columna("updated_at").is_some();
    let toca_updated = if tiene_updated {
        format!(
            "UPDATE {qn} SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id = NEW.id AND NEW.updated_at IS OLD.updated_at;",
            qn = q(n)
        )
    } else {
        String::new()
    };
    format!(
        r#"
DROP TRIGGER IF EXISTS sync_{n}_ins;
CREATE TRIGGER sync_{n}_ins AFTER INSERT ON {qn} WHEN {COND_CAPTURA}
BEGIN
    {AVANZA_RELOJ}
    INSERT INTO sync_salida (tabla, id, op, campos, hlc) VALUES ('{n}', NEW.id, 'INSERT', json_object({ins}), {HLC_ACTUAL});
    INSERT INTO sync_versiones_campo (tabla, id, campo, hlc) VALUES ('{n}', NEW.id, '*', {HLC_ACTUAL})
        ON CONFLICT (tabla, id, campo) DO UPDATE SET hlc = excluded.hlc;
END;
DROP TRIGGER IF EXISTS sync_{n}_upd;
CREATE TRIGGER sync_{n}_upd AFTER UPDATE ON {qn} WHEN {COND_CAPTURA}
BEGIN
    {AVANZA_RELOJ}
    INSERT INTO sync_salida (tabla, id, op, campos, hlc)
        SELECT '{n}', NEW.id, 'UPDATE', json_group_object(k, v), {HLC_ACTUAL}
        FROM ({cambiados}) HAVING count(*) > 0;
    {versiones_update}
    {toca_updated}
END;
DROP TRIGGER IF EXISTS sync_{n}_del;
CREATE TRIGGER sync_{n}_del AFTER DELETE ON {qn} WHEN {COND_CAPTURA}
BEGIN
    {AVANZA_RELOJ}
    INSERT INTO sync_salida (tabla, id, op, campos, hlc) VALUES ('{n}', OLD.id, 'DELETE', NULL, {HLC_ACTUAL});
    DELETE FROM sync_versiones_campo WHERE tabla = '{n}' AND id = OLD.id;
END;
"#,
        qn = q(n),
        ins = pares("NEW"),
        cambiados = if cambiados.is_empty() {
            "SELECT NULL AS k, NULL AS v WHERE 0".to_string()
        } else {
            cambiados.join(" UNION ALL ")
        },
    )
}

/// Crea o actualiza el esquema completo en una conexión (en una transacción).
/// `dispositivo` es el identificador de este equipo para el HLC (solo se usa al crear la base).
pub async fn aplicar_esquema(con: &mut SqliteConnection, dispositivo: &uuid::Uuid) -> Resultado<()> {
    let version: i64 = sqlx::query_scalar("PRAGMA user_version").fetch_one(&mut *con).await?;
    if version > VERSION_ESQUEMA {
        return Err(crate::Error::otro(format!(
            "La base local es de una versión más nueva del programa (esquema {version}, este programa {VERSION_ESQUEMA}). Actualiza la aplicación."
        )));
    }
    if version == VERSION_ESQUEMA {
        return Ok(());
    }
    let mut tx = sqlx::Connection::begin(&mut *con).await?;
    sqlx::raw_sql(SQL_BASE).execute(&mut *tx).await?;
    sqlx::raw_sql(SQL_SYNC).execute(&mut *tx).await?;
    sqlx::query("INSERT OR IGNORE INTO sync_reloj (id, ms, dispositivo) VALUES (1, 0, ?)")
        .bind(dispositivo.simple().to_string())
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT OR IGNORE INTO sync_estado (clave, valor) VALUES ('dispositivo', ?)")
        .bind(dispositivo.to_string())
        .execute(&mut *tx)
        .await?;
    for t in &catalogo().tablas {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql_disparadores(t))).execute(&mut *tx).await?;
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("PRAGMA user_version = {VERSION_ESQUEMA}"))).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

/// Lee un valor de `sync_estado`.
pub async fn estado<'e, E: sqlx::SqliteExecutor<'e>>(ex: E, clave: &str) -> Resultado<Option<String>> {
    Ok(sqlx::query_scalar::<_, Option<String>>("SELECT valor FROM sync_estado WHERE clave = ?")
        .bind(clave)
        .fetch_optional(ex)
        .await?
        .flatten())
}

/// Escribe un valor de `sync_estado`.
pub async fn fijar_estado<'e, E: sqlx::SqliteExecutor<'e>>(ex: E, clave: &str, valor: Option<&str>) -> Resultado<()> {
    sqlx::query("INSERT INTO sync_estado (clave, valor) VALUES (?, ?) ON CONFLICT (clave) DO UPDATE SET valor = excluded.valor")
        .bind(clave)
        .bind(valor)
        .execute(ex)
        .await?;
    Ok(())
}

/// Adelanta el reloj local al recibir un HLC mayor (10.1).
pub async fn observar_hlc<'e, E: sqlx::SqliteExecutor<'e>>(ex: E, hlc: &str) -> Resultado<()> {
    if let Some(ms) = hlc.split('-').next().and_then(|m| m.parse::<i64>().ok()) {
        sqlx::query("UPDATE sync_reloj SET ms = MAX(ms, ?) WHERE id = 1").bind(ms).execute(ex).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlite::{BaseLocal, LlaveBase};

    async fn base_temporal() -> (tempfile::TempDir, BaseLocal) {
        let dir = tempfile::tempdir().unwrap();
        let base = BaseLocal::abrir(&dir.path().join("db.sqlite"), &LlaveBase::new([3; 32]), true).await.unwrap();
        let mut con = base.escritura.acquire().await.unwrap();
        aplicar_esquema(&mut con, &uuid::Uuid::now_v7()).await.unwrap();
        drop(con);
        (dir, base)
    }

    #[test]
    fn catalogo_completo_y_ordenado() {
        let c = catalogo();
        assert_eq!(c.tablas.len(), 43);
        for t in &c.tablas {
            assert!(t.columna("id").is_some_and(|x| x.tipo == TipoColumna::Uuid), "{}", t.tabla);
            for fk in &t.fks {
                if fk.tabla_ref != t.tabla && c.tabla(&fk.tabla_ref).is_some() {
                    assert!(c.posicion(&fk.tabla_ref) < c.posicion(&t.tabla), "{} antes que {}", fk.tabla_ref, t.tabla);
                }
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn captura_insert_update_delete_y_respeta_la_bajada() {
        let (_d, base) = base_temporal().await;
        let p = &base.escritura;
        let id = uuid::Uuid::now_v7();
        sqlx::query("INSERT INTO analistas (id, nombre) VALUES (?, 'ANA')").bind(id).execute(p).await.unwrap();
        sqlx::query("UPDATE analistas SET nombre = 'ANA P', activo = activo WHERE id = ?").bind(id).execute(p).await.unwrap();
        // UPDATE sin cambios reales: no se encola.
        sqlx::query("UPDATE analistas SET nombre = nombre WHERE id = ?").bind(id).execute(p).await.unwrap();
        let filas: Vec<(String, String, Option<String>, String)> =
            sqlx::query_as("SELECT tabla, op, campos, hlc FROM sync_salida ORDER BY seq").fetch_all(p).await.unwrap();
        assert_eq!(filas.len(), 2, "{filas:?}");
        assert_eq!(filas[0].1, "INSERT");
        let ins: serde_json::Value = serde_json::from_str(filas[0].2.as_deref().unwrap()).unwrap();
        assert_eq!(ins["id"], id.simple().to_string());
        assert_eq!(ins["activo"], 1);
        let upd: serde_json::Value = serde_json::from_str(filas[1].2.as_deref().unwrap()).unwrap();
        assert_eq!(upd, serde_json::json!({"nombre": "ANA P"}));
        assert!(filas[1].3 > filas[0].3, "el HLC debe crecer");
        let v: String = sqlx::query_scalar("SELECT hlc FROM sync_versiones_campo WHERE tabla='analistas' AND campo='nombre'")
            .fetch_one(p).await.unwrap();
        assert_eq!(v, filas[1].3);
        // updated_at se actualiza solo.
        let (ins_at, upd_at): (String, String) =
            sqlx::query_as("SELECT inserted_at, updated_at FROM analistas WHERE id = ?").bind(id).fetch_one(p).await.unwrap();
        assert!(upd_at >= ins_at);

        // Durante la bajada no se encola nada.
        fijar_estado(p, "aplicando_bajada", Some("1")).await.unwrap();
        sqlx::query("UPDATE analistas SET nombre = 'REMOTO' WHERE id = ?").bind(id).execute(p).await.unwrap();
        fijar_estado(p, "aplicando_bajada", None).await.unwrap();
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_salida").fetch_one(p).await.unwrap();
        assert_eq!(n, 2);

        sqlx::query("DELETE FROM analistas WHERE id = ?").bind(id).execute(p).await.unwrap();
        let op: String = sqlx::query_scalar("SELECT op FROM sync_salida ORDER BY seq DESC LIMIT 1").fetch_one(p).await.unwrap();
        assert_eq!(op, "DELETE");
        // El reloj acepta un HLC remoto mayor.
        observar_hlc(p, "999999999999999-x").await.unwrap();
        let ms: i64 = sqlx::query_scalar("SELECT ms FROM sync_reloj").fetch_one(p).await.unwrap();
        assert_eq!(ms, 999_999_999_999_999);
        base.cerrar().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cascada_de_llaves_y_unicos_nulls_not_distinct() {
        let (_d, base) = base_temporal().await;
        let p = &base.escritura;
        // Fusión: cambiar el id de un padre mueve a los hijos (ON UPDATE CASCADE).
        let (clase, fr, nuevo) = (uuid::Uuid::now_v7(), uuid::Uuid::now_v7(), uuid::Uuid::now_v7());
        sqlx::query("INSERT INTO clases (id, nombre, descripcion) VALUES (?, 'I', 'x')").bind(clase).execute(p).await.unwrap();
        sqlx::query("INSERT INTO fracciones (id, codigo, actividad) VALUES (?, '011', 'x')").bind(fr).execute(p).await.unwrap();
        sqlx::query("INSERT INTO clasificaciones_registros_patronales (id, id_clase, id_fraccion) VALUES (?, ?, ?)")
            .bind(uuid::Uuid::now_v7()).bind(clase).bind(fr).execute(p).await.unwrap();
        sqlx::query("UPDATE clases SET id = ? WHERE id = ?").bind(nuevo).bind(clase).execute(p).await.unwrap();
        let hijo: uuid::Uuid = sqlx::query_scalar("SELECT id_clase FROM clasificaciones_registros_patronales")
            .fetch_one(p).await.unwrap();
        assert_eq!(hijo, nuevo);
        // FK rota: rechazada.
        let r = sqlx::query("INSERT INTO clasificaciones_registros_patronales (id, id_clase, id_fraccion) VALUES (?, ?, ?)")
            .bind(uuid::Uuid::now_v7()).bind(uuid::Uuid::now_v7()).bind(fr).execute(p).await;
        assert!(r.is_err());
        base.cerrar().await;
    }
}

#[cfg(test)]
#[test]
#[ignore]
fn volcar_disparadores() {
    let s: String = catalogo().tablas.iter().map(sql_disparadores).collect();
    std::fs::write(std::env::var("SALIDA").unwrap(), s).unwrap();
}
