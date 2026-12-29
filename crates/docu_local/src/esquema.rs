//! Esquema SQLite local (7.3) y captura de cambios (10.2).
//!
//! - `migraciones/0001_esquema_base.sql` y `migraciones/tablas.json` se **generan** desde el esquema del
//!   servidor (`scripts/servidor/generar_esquema_sqlite.py`): mismas tablas, columnas y UUID.
//! - `migraciones/0002_sync_local.sql`: cola de salida, versiones por campo, reloj y `vault_objects`.
//! - `migraciones/0003_reglas_locales.sql`: lo que hacían los disparadores BEFORE de PostgreSQL (7.4).
//! - `migraciones/0005_diccionario.sql`: tabla `diccionario_datos` con la explicación de cada objeto.
//! - `migraciones/0004_permisos_locales.sql`: solo lectura de las revisiones ajenas sin permiso vigente (9.3).
//!
//! Todo el SQL es idempotente: subir [`VERSION_ESQUEMA`] lo reaplica completo en las bases ya creadas.
//! - Los disparadores de captura se generan aquí desde el catálogo: `AFTER INSERT` (fila completa),
//!   `AFTER UPDATE` (solo campos que cambiaron) y `AFTER DELETE`. Capturan también los cambios masivos y
//!   las cascadas. Mientras se aplica una bajada (`sync_estado.aplicando_bajada = '1'`) no encolan nada.
//! - El HLC se calcula en SQL (tabla `sync_reloj`): milisegundos que nunca retroceden + dispositivo.

use std::sync::OnceLock;

use serde::Deserialize;
use sqlx::{Row, SqliteConnection};

use crate::Resultado;

/// Versión del esquema local. Subirla al agregar una migración.
/// - 1: esquema base, sincronización, reglas y disparadores de captura.
/// - 2: permisos locales (solo lectura de revisiones ajenas sin permiso vigente).
/// - 3: las columnas `character(n)` se leen sin el relleno de espacios de PostgreSQL; las bases ya
///   hidratadas se limpian al migrar (sin encolar cambios ni disparar reglas).
/// - 4: las revisiones nuevas sin dueño quedan a nombre del analista en sesión (disparador `dueno_revision_nueva`).
/// - 5: permisos temporales con fecha de inicio/fin, permisos permanentes revocables y referencia opcional a obra
///   (`inicia_at`, `revocado_at`, `id_registro_obra` en `revisiones_permisos` y vista `revisiones_bloqueadas`).
/// - 6: una transferencia aprobada ya no da edición por sí misma (la vista `revisiones_bloqueadas` solo cuenta
///   PERMANENTE y TEMPORAL vigente).
/// - 7: tabla `revisiones_fases` (historial de fases de revisión y dictamen IMSS) y marca `tablas_por_descargar`
///   al migrar bases ya existentes (1..=6) para recuperar filas descartadas antes de conocer la tabla.
/// - 8: columnas de fechas y plazos del trámite en `revisiones` (9) y `registros_obras` (1), más
///   `correccion_espontanea` (`INTEGER`, booleano opcional) en `revisiones`, y marca
///   `columnas_por_descargar` al migrar bases ya existentes (1..=7) para completar valores desde el servidor
///   sin sobrescribir datos locales ni cambios pendientes.
pub const VERSION_ESQUEMA: i64 = 8;

/// Clave de `sync_estado`: arreglo JSON de tablas nuevas que deben descargarse completas del servidor
/// (insertando solo las filas faltantes en local).
pub const CLAVE_TABLAS_POR_DESCARGAR: &str = "tablas_por_descargar";

/// Clave de `sync_estado`: mapa JSON (`tabla -> [columnas]`) de columnas nuevas que deben descargarse
/// del servidor para completar las filas locales que las tengan en NULL sin pisar cambios pendientes.
pub const CLAVE_COLUMNAS_POR_DESCARGAR: &str = "columnas_por_descargar";

/// Columnas de fechas y plazos del trámite agregadas en `revisiones` en el esquema 8.
pub const COLUMNAS_FECHAS_REVISIONES: [&str; 9] = [
    "fecha_notificacion_invitacion",
    "fecha_solicitud_prorroga",
    "fecha_notificacion_complementaria",
    "fecha_entrega_complementaria",
    "fecha_notificacion_diferencias",
    "fecha_respuesta_diferencias",
    "fecha_conclusion_imss",
    "fecha_notificacion_no_validacion",
    "fecha_entrega_retomar",
];

/// Columnas de fechas del trámite agregadas en `registros_obras` en el esquema 8.
pub const COLUMNAS_FECHAS_OBRAS: [&str; 1] = ["fecha_registro_siroc"];

/// Columna booleana opcional de tipo de corrección agregada en `revisiones` en el esquema 8.
/// En SQLite es `INTEGER` (0/1, NULL = no capturado); en el servidor es `boolean`.
pub const COLUMNA_CORRECCION_ESPONTANEA: &str = "correccion_espontanea";

/// Columnas agregadas en la migración a esquema 8 (`tabla`, lista de `(nombre, tipo_sqlite)`).
fn columnas_esquema_8() -> [(&'static str, Vec<(&'static str, &'static str)>); 2] {
    let mut revisiones: Vec<(&'static str, &'static str)> =
        COLUMNAS_FECHAS_REVISIONES.iter().map(|&c| (c, "TEXT")).collect();
    revisiones.push((COLUMNA_CORRECCION_ESPONTANEA, "INTEGER"));
    let obras: Vec<(&'static str, &'static str)> =
        COLUMNAS_FECHAS_OBRAS.iter().map(|&c| (c, "TEXT")).collect();
    [("revisiones", revisiones), ("registros_obras", obras)]
}

pub const SQL_BASE: &str = include_str!("../migraciones/0001_esquema_base.sql");
pub const SQL_SYNC: &str = include_str!("../migraciones/0002_sync_local.sql");
/// Reglas de los disparadores BEFORE de PostgreSQL (mayúsculas, RP de la obra). Van antes que los de captura.
pub const SQL_REGLAS: &str = include_str!("../migraciones/0003_reglas_locales.sql");
/// Solo lectura de las revisiones ajenas sin permiso vigente (9.3). Desde el esquema 2.
pub const SQL_PERMISOS: &str = include_str!("../migraciones/0004_permisos_locales.sql");
/// Explicación de cada tabla, columna, llave, índice y disparador (SQLite no tiene `COMMENT ON`).
pub const SQL_DICCIONARIO: &str = include_str!("../migraciones/0005_diccionario.sql");
const CATALOGO_JSON: &str = include_str!("../migraciones/tablas.json");

/// Columnas que no viajan en los `UPDATE` capturados (las mantiene cada lado).
pub const COLUMNAS_SIN_CAPTURA_EN_UPDATE: [&str; 2] = ["inserted_at", "updated_at"];

/// Valor de `sync_estado.hidratacion` de una base llenada con los datos del servidor central.
pub const HIDRATACION_COMPLETA: &str = "COMPLETA";
/// Valor de `sync_estado.hidratacion` de una base creada sin servidor: al unirse al servidor se vuelve a llenar.
pub const HIDRATACION_LOCAL: &str = "LOCAL";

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

impl Columna {
    /// `true` si PostgreSQL la define como `character(n)` (bpchar, de longitud fija y relleno con espacios).
    pub fn es_caracter_fijo(&self) -> bool {
        self.tipo_pg.starts_with("character(")
    }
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
    if (1..5).contains(&version) {
        // Migración a esquema 5: columnas nuevas en `revisiones_permisos` de forma idempotente,
        // antes de recrear vistas y disparadores, y sin encolar cambios espurios.
        let previo = estado(&mut *tx, "aplicando_bajada").await?;
        fijar_estado(&mut *tx, "aplicando_bajada", Some("1")).await?;
        let filas = sqlx::query("PRAGMA table_info(revisiones_permisos)").fetch_all(&mut *tx).await?;
        let existentes: Vec<String> = filas.iter().filter_map(|f| f.try_get::<String, _>("name").ok()).collect();
        for (col, tipo) in [("inicia_at", "TEXT"), ("revocado_at", "TEXT"), ("id_registro_obra", "BLOB")] {
            if !existentes.iter().any(|c| c == col) {
                sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                    "ALTER TABLE revisiones_permisos ADD COLUMN {col} {tipo}"
                )))
                .execute(&mut *tx)
                .await?;
            }
        }
        fijar_estado(&mut *tx, "aplicando_bajada", previo.as_deref()).await?;
    }
    if (1..=7).contains(&version) {
        // Migración a esquema 8: columnas de fechas y plazos del trámite (TEXT) y
        // `correccion_espontanea` (INTEGER) de forma idempotente, antes de recrear
        // vistas y disparadores, y sin encolar cambios espurios.
        let previo = estado(&mut *tx, "aplicando_bajada").await?;
        fijar_estado(&mut *tx, "aplicando_bajada", Some("1")).await?;
        for (tabla, columnas) in columnas_esquema_8() {
            let filas = sqlx::query(sqlx::AssertSqlSafe(format!("PRAGMA table_info({tabla})")))
                .fetch_all(&mut *tx)
                .await?;
            let existentes: Vec<String> =
                filas.iter().filter_map(|f| f.try_get::<String, _>("name").ok()).collect();
            for (col, tipo) in columnas {
                if !existentes.iter().any(|c| c.as_str() == col) {
                    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                        "ALTER TABLE {tabla} ADD COLUMN {col} {tipo}"
                    )))
                    .execute(&mut *tx)
                    .await?;
                }
            }
        }
        fijar_estado(&mut *tx, "aplicando_bajada", previo.as_deref()).await?;
    }
    sqlx::raw_sql(SQL_REGLAS).execute(&mut *tx).await?;
    sqlx::raw_sql(SQL_PERMISOS).execute(&mut *tx).await?;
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
    sqlx::raw_sql(SQL_DICCIONARIO).execute(&mut *tx).await?;
    if (1..=6).contains(&version) {
        // Un equipo que sincronizó en esquema <= 6 pudo haber descartado cambios de `revisiones_fases` y
        // adelantado su cursor; se deja pendiente su descarga completa (en SQLite no se reconstruye `revisiones`).
        let mut pendientes: Vec<String> = estado(&mut *tx, CLAVE_TABLAS_POR_DESCARGAR)
            .await?
            .and_then(|j| serde_json::from_str(&j).ok())
            .unwrap_or_default();
        if !pendientes.iter().any(|t| t == "revisiones_fases") {
            pendientes.push("revisiones_fases".to_string());
        }
        let json = serde_json::to_string(&pendientes).map_err(|e| crate::Error::otro(e.to_string()))?;
        fijar_estado(&mut *tx, CLAVE_TABLAS_POR_DESCARGAR, Some(&json)).await?;
    }
    if (1..=7).contains(&version) {
        // Un equipo que migra desde esquema <= 7 pudo haber recibido revisiones y obras cuando todavía
        // no existían estas columnas; se marcan para descargar valores no nulos desde el servidor.
        let mut pendientes: std::collections::BTreeMap<String, Vec<String>> =
            estado(&mut *tx, CLAVE_COLUMNAS_POR_DESCARGAR)
                .await?
                .and_then(|j| serde_json::from_str(&j).ok())
                .unwrap_or_default();
        for (tabla, columnas) in columnas_esquema_8() {
            let lista = pendientes.entry(tabla.to_string()).or_default();
            for (col, _) in columnas {
                if !lista.iter().any(|c| c.as_str() == col) {
                    lista.push(col.to_string());
                }
            }
        }
        let json = serde_json::to_string(&pendientes).map_err(|e| crate::Error::otro(e.to_string()))?;
        fijar_estado(&mut *tx, CLAVE_COLUMNAS_POR_DESCARGAR, Some(&json)).await?;
    }
    if version >= 1 {
        // Las bases ya hidratadas guardan los `character(n)` con relleno de PostgreSQL. Se limpian aquí
        // con la captura y las reglas desactivadas: no se encola nada ni se disparan permisos.
        let previo = estado(&mut *tx, "aplicando_bajada").await?;
        fijar_estado(&mut *tx, "aplicando_bajada", Some("1")).await?;
        for t in &catalogo().tablas {
            let n = q(&t.tabla);
            for c in t.columnas.iter().filter(|c| c.es_caracter_fijo()) {
                let col = q(&c.nombre);
                sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                    "UPDATE {n} SET {col} = rtrim({col}, ' ') WHERE {col} LIKE '% '"
                )))
                .execute(&mut *tx)
                .await?;
            }
        }
        fijar_estado(&mut *tx, "aplicando_bajada", previo.as_deref()).await?;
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
        assert_eq!(c.tablas.len(), 44);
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
    async fn reglas_locales_normalizan_y_la_cola_queda_en_orden() {
        let (_d, base) = base_temporal().await;
        let p = &base.escritura;
        // `id` por defecto: UUIDv7 de 16 bytes.
        let id_cliente: uuid::Uuid =
            sqlx::query_scalar("INSERT INTO clientes (nombre, rfc, representante_legal) VALUES ('peña s.a.', 'peñ-850101 ab1', '  josé  ') RETURNING id")
                .fetch_one(p)
                .await
                .unwrap();
        assert_eq!(id_cliente.get_version_num(), 7);
        let (nombre, rfc, rep): (String, String, String) =
            sqlx::query_as("SELECT nombre, rfc, representante_legal FROM clientes WHERE id = ?").bind(id_cliente).fetch_one(p).await.unwrap();
        assert_eq!((nombre.as_str(), rfc.as_str(), rep.as_str()), ("PEÑA S.A.", "PEÑ850101AB1", "JOSÉ"));
        // La cola tiene primero el INSERT y después la corrección.
        let ops: Vec<String> = sqlx::query_scalar("SELECT op FROM sync_salida WHERE tabla = 'clientes' ORDER BY seq").fetch_all(p).await.unwrap();
        assert_eq!(ops, ["INSERT", "UPDATE"]);

        // La obra toma el RP de su revisión.
        let rp_a: uuid::Uuid = sqlx::query_scalar("INSERT INTO registros_patronales (id_cliente, registro) VALUES (?, 'a1-23') RETURNING id")
            .bind(id_cliente).fetch_one(p).await.unwrap();
        let rp_b: uuid::Uuid = sqlx::query_scalar("INSERT INTO registros_patronales (id_cliente, registro) VALUES (?, 'B999') RETURNING id")
            .bind(id_cliente).fetch_one(p).await.unwrap();
        let reg: String = sqlx::query_scalar("SELECT registro FROM registros_patronales WHERE id = ?").bind(rp_a).fetch_one(p).await.unwrap();
        assert_eq!(reg, "A123");
        let rev: uuid::Uuid = sqlx::query_scalar("INSERT INTO revisiones (id_registro_patronal, nombre) VALUES (?, 'rev ñ') RETURNING id")
            .bind(rp_a).fetch_one(p).await.unwrap();
        let obra: uuid::Uuid = sqlx::query_scalar(
            "INSERT INTO registros_obras (id_revision, id_registro_patronal, numero, fecha_inicio, fecha_fin) VALUES (?, ?, 'ob-1', '2026-01-01', '2026-12-31') RETURNING id",
        )
        .bind(rev).bind(rp_b).fetch_one(p).await.unwrap();
        let (rp, numero): (uuid::Uuid, String) =
            sqlx::query_as("SELECT id_registro_patronal, numero FROM registros_obras WHERE id = ?").bind(obra).fetch_one(p).await.unwrap();
        assert_eq!((rp, numero.as_str()), (rp_a, "OB-1"));
        sqlx::query("UPDATE registros_obras SET id_registro_patronal = ? WHERE id = ?").bind(rp_b).bind(obra).execute(p).await.unwrap();
        let rp: uuid::Uuid = sqlx::query_scalar("SELECT id_registro_patronal FROM registros_obras WHERE id = ?").bind(obra).fetch_one(p).await.unwrap();
        assert_eq!(rp, rp_a);

        // Al aplicar una bajada no se toca lo que llega.
        fijar_estado(p, "aplicando_bajada", Some("1")).await.unwrap();
        sqlx::query("UPDATE clientes SET nombre = 'remoto' WHERE id = ?").bind(id_cliente).execute(p).await.unwrap();
        fijar_estado(p, "aplicando_bajada", None).await.unwrap();
        let nombre: String = sqlx::query_scalar("SELECT nombre FROM clientes WHERE id = ?").bind(id_cliente).fetch_one(p).await.unwrap();
        assert_eq!(nombre, "remoto");
        base.cerrar().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn regla_tope_obra_marca_inconsistencias() {
        let (_d, base) = base_temporal().await;
        let p = &base.escritura;
        let uno = |sql: &'static str| sqlx::query_scalar::<_, uuid::Uuid>(sql);
        let cliente = uno("INSERT INTO clientes (nombre) VALUES ('C') RETURNING id").fetch_one(p).await.unwrap();
        let rp = uno("INSERT INTO registros_patronales (id_cliente, registro) VALUES (?, 'R1') RETURNING id")
            .bind(cliente).fetch_one(p).await.unwrap();
        let rev = uno("INSERT INTO revisiones (id_registro_patronal, nombre) VALUES (?, 'REV') RETURNING id")
            .bind(rp).fetch_one(p).await.unwrap();
        let emp = uno("INSERT INTO empleados (id_cliente, nombre) VALUES (?, 'E') RETURNING id")
            .bind(cliente).fetch_one(p).await.unwrap();
        let obra = uno(
            "INSERT INTO registros_obras (id_revision, id_registro_patronal, numero, fecha_inicio, fecha_fin) \
             VALUES (?, ?, 'O1', '2025-01-10', '2025-12-31') RETURNING id",
        )
        .bind(rev).bind(rp).fetch_one(p).await.unwrap();
        let rl = uno(
            "INSERT INTO reportes_liquidaciones (id_revision, id_registro_patronal, id_empleado, mes_periodo, mes_periodo_int, anio_periodo) \
             VALUES (?, ?, ?, 'ENERO', 1, 2025) RETURNING id",
        )
        .bind(rev).bind(rp).bind(emp).fetch_one(p).await.unwrap();
        let tramo = uno(
            "INSERT INTO reportes_detalles_liquidaciones (id_reporte_liquidacion, clave, fecha, dias, id_registro_obra, dias_registro_obra) \
             VALUES (?, 'ALTA', '2025-01-01', 31, ?, 25) RETURNING id",
        )
        .bind(rl).bind(obra).fetch_one(p).await.unwrap();
        let leer = || {
            sqlx::query_as::<_, (bool, Option<String>)>(
                "SELECT tiene_inconsistencia, observacion_validacion FROM reportes_detalles_liquidaciones WHERE id = ?",
            )
            .bind(tramo)
            .fetch_one(p)
        };
        // La obra empieza el 10: 22 días de vigencia en enero.
        assert_eq!(
            leer().await.unwrap(),
            (
                true,
                Some("Días de obra (25) exceden los días que abarca la obra en ENERO/2025 (22 días).".to_string())
            )
        );
        sqlx::query("UPDATE reportes_detalles_liquidaciones SET dias_registro_obra = 22 WHERE id = ?")
            .bind(tramo).execute(p).await.unwrap();
        assert_eq!(leer().await.unwrap(), (false, None));
        base.cerrar().await;
    }

    #[test]
    fn detecta_columnas_de_longitud_fija() {
        let c = catalogo();
        let t = c.tabla("clientes").unwrap();
        assert!(t.columna("rfc").unwrap().es_caracter_fijo());
        assert!(!t.columna("nombre").unwrap().es_caracter_fijo());
        let total = c.tablas.iter().flat_map(|t| &t.columnas).filter(|c| c.es_caracter_fijo()).count();
        assert!(total >= 50, "{total} columnas fijas");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn migracion_3_quita_el_relleno_sin_encolar_nada() {
        let (_d, base) = base_temporal().await;
        let p = &base.escritura;
        fijar_estado(p, "aplicando_bajada", Some("1")).await.unwrap();
        sqlx::query("INSERT INTO clientes (nombre, rfc) VALUES ('X ', 'CPR010101AAA ')").execute(p).await.unwrap();
        fijar_estado(p, "aplicando_bajada", Some("0")).await.unwrap();
        sqlx::query("DELETE FROM sync_salida").execute(p).await.unwrap();
        // Simula una base del esquema 2 ya hidratada.
        sqlx::query("PRAGMA user_version = 2").execute(p).await.unwrap();
        let mut con = p.acquire().await.unwrap();
        aplicar_esquema(&mut con, &uuid::Uuid::now_v7()).await.unwrap();
        drop(con);

        let (nombre, rfc): (String, String) =
            sqlx::query_as("SELECT nombre, rfc FROM clientes").fetch_one(p).await.unwrap();
        assert_eq!(rfc, "CPR010101AAA");
        assert_eq!(nombre, "X ");
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_salida").fetch_one(p).await.unwrap();
        assert_eq!(n, 0);
        assert_eq!(estado(p, "aplicando_bajada").await.unwrap().as_deref(), Some("0"));
        let version: i64 = sqlx::query_scalar("PRAGMA user_version").fetch_one(p).await.unwrap();
        assert_eq!(version, VERSION_ESQUEMA);
        base.cerrar().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn migracion_5_agrega_columnas_permisos_sin_encolar_nada() {
        let (_d, base) = base_temporal().await;
        let p = &base.escritura;
        // Simula una base en esquema 4 cuya tabla `revisiones_permisos` aún no tiene las 3 columnas nuevas.
        sqlx::raw_sql(
            "DROP VIEW IF EXISTS revisiones_bloqueadas;
             DROP TRIGGER IF EXISTS sync_revisiones_permisos_ins;
             DROP TRIGGER IF EXISTS sync_revisiones_permisos_upd;
             DROP TRIGGER IF EXISTS sync_revisiones_permisos_del;
             DROP TABLE revisiones_permisos;
             CREATE TABLE revisiones_permisos (
                 id BLOB PRIMARY KEY NOT NULL,
                 id_revision BLOB NOT NULL,
                 id_analista_dueno BLOB NOT NULL,
                 id_analista_solicitante BLOB NOT NULL,
                 tipo TEXT NOT NULL,
                 estado TEXT NOT NULL DEFAULT 'PENDIENTE',
                 vigencia_horas INTEGER,
                 aprobado_at TEXT,
                 expira_at TEXT,
                 motivo TEXT,
                 inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
                 updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
             );
             PRAGMA user_version = 4;",
        )
        .execute(p)
        .await
        .unwrap();
        sqlx::query("DELETE FROM sync_salida").execute(p).await.unwrap();

        let mut con = p.acquire().await.unwrap();
        aplicar_esquema(&mut con, &uuid::Uuid::now_v7()).await.unwrap();
        drop(con);

        let filas = sqlx::query("PRAGMA table_info(revisiones_permisos)").fetch_all(p).await.unwrap();
        let cols: Vec<String> = filas.iter().map(|f| f.try_get::<String, _>("name").unwrap()).collect();
        for esperada in ["inicia_at", "revocado_at", "id_registro_obra"] {
            assert!(cols.iter().any(|c| c == esperada), "falta columna {esperada} en {cols:?}");
        }
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_salida").fetch_one(p).await.unwrap();
        assert_eq!(n, 0);
        let version: i64 = sqlx::query_scalar("PRAGMA user_version").fetch_one(p).await.unwrap();
        assert_eq!(version, VERSION_ESQUEMA);
        base.cerrar().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn base_nueva_no_deja_tablas_por_descargar() {
        let (_d, base) = base_temporal().await;
        assert_eq!(estado(&base.lectura, CLAVE_TABLAS_POR_DESCARGAR).await.unwrap(), None);
        assert_eq!(estado(&base.lectura, CLAVE_COLUMNAS_POR_DESCARGAR).await.unwrap(), None);
        let version: i64 = sqlx::query_scalar("PRAGMA user_version").fetch_one(&base.lectura).await.unwrap();
        assert_eq!(version, VERSION_ESQUEMA);
        base.cerrar().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn migracion_7_a_8_agrega_columnas_sin_encolar_y_es_idempotente() {
        let (_d, base) = base_temporal().await;
        let p = &base.escritura;
        let cliente: uuid::Uuid = sqlx::query_scalar("INSERT INTO clientes (nombre) VALUES ('CONSTRUCTORA DEMO SA') RETURNING id")
            .fetch_one(p)
            .await
            .unwrap();
        let rp: uuid::Uuid = sqlx::query_scalar("INSERT INTO registros_patronales (id_cliente, registro) VALUES (?, 'Y5812345678') RETURNING id")
            .bind(cliente)
            .fetch_one(p)
            .await
            .unwrap();
        let rev: uuid::Uuid = sqlx::query_scalar("INSERT INTO revisiones (id_registro_patronal, nombre, folio) VALUES (?, 'REV PREVIA', 'FOLIO-7') RETURNING id")
            .bind(rp)
            .fetch_one(p)
            .await
            .unwrap();
        let obra: uuid::Uuid = sqlx::query_scalar(
            "INSERT INTO registros_obras (id_revision, id_registro_patronal, numero, fecha_inicio, fecha_fin) \
             VALUES (?, ?, 'OBRA-7', '2026-01-01', '2026-12-31') RETURNING id",
        )
        .bind(rev)
        .bind(rp)
        .fetch_one(p)
        .await
        .unwrap();

        // Simula una base en esquema 7 sin las 11 columnas nuevas del esquema 8 ni la marca pendiente.
        // SQLite no deja quitar columnas mientras algún disparador no se pueda resolver: se quitan todos.
        let disparadores: Vec<String> = sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'trigger'")
            .fetch_all(p)
            .await
            .unwrap();
        for t in disparadores {
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP TRIGGER {t}"))).execute(p).await.unwrap();
        }
        sqlx::raw_sql(
            "DROP VIEW IF EXISTS revisiones_bloqueadas;
             DELETE FROM sync_estado WHERE clave = 'columnas_por_descargar';",
        )
        .execute(p)
        .await
        .unwrap();
        for col in COLUMNAS_FECHAS_REVISIONES {
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!("ALTER TABLE revisiones DROP COLUMN {col}")))
                .execute(p)
                .await
                .unwrap();
        }
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE revisiones DROP COLUMN {COLUMNA_CORRECCION_ESPONTANEA}"
        )))
        .execute(p)
        .await
        .unwrap();
        for col in COLUMNAS_FECHAS_OBRAS {
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!("ALTER TABLE registros_obras DROP COLUMN {col}")))
                .execute(p)
                .await
                .unwrap();
        }
        sqlx::query("PRAGMA user_version = 7").execute(p).await.unwrap();
        sqlx::query("DELETE FROM sync_salida").execute(p).await.unwrap();

        let mut con = p.acquire().await.unwrap();
        aplicar_esquema(&mut con, &uuid::Uuid::now_v7()).await.unwrap();
        drop(con);

        let cols_rev: Vec<(String, String)> = sqlx::query("PRAGMA table_info(revisiones)")
            .fetch_all(p)
            .await
            .unwrap()
            .iter()
            .map(|f| (f.try_get::<String, _>("name").unwrap(), f.try_get::<String, _>("type").unwrap()))
            .collect();
        for esperada in COLUMNAS_FECHAS_REVISIONES {
            assert!(
                cols_rev.iter().any(|(c, t)| c == esperada && t == "TEXT"),
                "falta columna TEXT {esperada} en revisiones: {cols_rev:?}"
            );
        }
        assert!(
            cols_rev.iter().any(|(c, t)| c == COLUMNA_CORRECCION_ESPONTANEA && t == "INTEGER"),
            "falta columna INTEGER {COLUMNA_CORRECCION_ESPONTANEA} en revisiones: {cols_rev:?}"
        );
        let cols_obra: Vec<(String, String)> = sqlx::query("PRAGMA table_info(registros_obras)")
            .fetch_all(p)
            .await
            .unwrap()
            .iter()
            .map(|f| (f.try_get::<String, _>("name").unwrap(), f.try_get::<String, _>("type").unwrap()))
            .collect();
        for esperada in COLUMNAS_FECHAS_OBRAS {
            assert!(
                cols_obra.iter().any(|(c, t)| c == esperada && t == "TEXT"),
                "falta columna TEXT {esperada} en registros_obras: {cols_obra:?}"
            );
        }

        let (nombre, folio, conclusion, espontanea): (String, String, Option<String>, Option<i64>) =
            sqlx::query_as(
                "SELECT nombre, folio, fecha_conclusion_imss, correccion_espontanea FROM revisiones WHERE id = ?",
            )
            .bind(rev)
            .fetch_one(p)
            .await
            .unwrap();
        assert_eq!(
            (nombre.as_str(), folio.as_str(), conclusion, espontanea),
            ("REV PREVIA", "FOLIO-7", None, None)
        );

        let (numero, inicio, fin, siroc): (String, String, String, Option<String>) =
            sqlx::query_as("SELECT numero, fecha_inicio, fecha_fin, fecha_registro_siroc FROM registros_obras WHERE id = ?")
                .bind(obra)
                .fetch_one(p)
                .await
                .unwrap();
        assert_eq!((numero.as_str(), inicio.as_str(), fin.as_str(), siroc), ("OBRA-7", "2026-01-01", "2026-12-31", None));

        let raw_marca = estado(p, CLAVE_COLUMNAS_POR_DESCARGAR).await.unwrap().expect("debe quedar la marca pendiente");
        let marca: std::collections::BTreeMap<String, Vec<String>> = serde_json::from_str(&raw_marca).unwrap();
        let mut esp_rev: Vec<String> = COLUMNAS_FECHAS_REVISIONES.iter().map(|s| (*s).to_string()).collect();
        esp_rev.push(COLUMNA_CORRECCION_ESPONTANEA.to_string());
        let esp_obra: Vec<String> = COLUMNAS_FECHAS_OBRAS.iter().map(|s| (*s).to_string()).collect();
        assert_eq!(marca.get("revisiones").map(Vec::as_slice), Some(esp_rev.as_slice()));
        assert_eq!(marca.get("registros_obras").map(Vec::as_slice), Some(esp_obra.as_slice()));
        let encolados: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_salida").fetch_one(p).await.unwrap();
        assert_eq!(encolados, 0);
        let version: i64 = sqlx::query_scalar("PRAGMA user_version").fetch_one(p).await.unwrap();
        assert_eq!(version, VERSION_ESQUEMA);

        // Segunda ejecución: no tiene efecto.
        let mut con = p.acquire().await.unwrap();
        aplicar_esquema(&mut con, &uuid::Uuid::now_v7()).await.unwrap();
        drop(con);
        assert_eq!(estado(p, CLAVE_COLUMNAS_POR_DESCARGAR).await.unwrap().as_deref(), Some(raw_marca.as_str()));
        let encolados_2: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_salida").fetch_one(p).await.unwrap();
        assert_eq!(encolados_2, 0);
        let version_2: i64 = sqlx::query_scalar("PRAGMA user_version").fetch_one(p).await.unwrap();
        assert_eq!(version_2, VERSION_ESQUEMA);
        base.cerrar().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn permiso_bloquea_fechas_en_revision_y_obra_ajena() {
        let (_d, base) = base_temporal().await;
        let p = &base.escritura;
        let ana: uuid::Uuid = sqlx::query_scalar("INSERT INTO analistas (nombre) VALUES ('ANA DEMO') RETURNING id")
            .fetch_one(p)
            .await
            .unwrap();
        let beto: uuid::Uuid = sqlx::query_scalar("INSERT INTO analistas (nombre) VALUES ('BETO DEMO') RETURNING id")
            .fetch_one(p)
            .await
            .unwrap();
        fijar_estado(p, "analista_actual", Some(&ana.simple().to_string())).await.unwrap();

        let cliente: uuid::Uuid = sqlx::query_scalar("INSERT INTO clientes (nombre) VALUES ('CLIENTE DEMO SA') RETURNING id")
            .fetch_one(p)
            .await
            .unwrap();
        let rp: uuid::Uuid = sqlx::query_scalar("INSERT INTO registros_patronales (id_cliente, registro) VALUES (?, 'Y5800000001') RETURNING id")
            .bind(cliente)
            .fetch_one(p)
            .await
            .unwrap();
        let rev: uuid::Uuid = sqlx::query_scalar(
            "INSERT INTO revisiones (id_registro_patronal, nombre, id_analista_responsable) VALUES (?, 'REV ANA', ?) RETURNING id",
        )
        .bind(rp)
        .bind(ana)
        .fetch_one(p)
        .await
        .unwrap();
        let obra: uuid::Uuid = sqlx::query_scalar(
            "INSERT INTO registros_obras (id_revision, id_registro_patronal, numero, fecha_inicio, fecha_fin) \
             VALUES (?, ?, 'OBRA-ANA', '2026-01-01', '2026-12-31') RETURNING id",
        )
        .bind(rev)
        .bind(rp)
        .fetch_one(p)
        .await
        .unwrap();

        // Con Beto en sesión (sin permiso): los cambios se bloquean.
        fijar_estado(p, "analista_actual", Some(&beto.simple().to_string())).await.unwrap();
        let err_rev = sqlx::query("UPDATE revisiones SET fecha_conclusion_imss = '2026-05-01' WHERE id = ?")
            .bind(rev)
            .execute(p)
            .await
            .unwrap_err();
        assert!(err_rev.to_string().contains("SOLO_LECTURA"), "error inesperado en revisiones: {err_rev}");
        let err_esp = sqlx::query("UPDATE revisiones SET correccion_espontanea = 0 WHERE id = ?")
            .bind(rev)
            .execute(p)
            .await
            .unwrap_err();
        assert!(err_esp.to_string().contains("SOLO_LECTURA"), "error inesperado en correccion_espontanea: {err_esp}");
        let err_obra = sqlx::query("UPDATE registros_obras SET fecha_registro_siroc = '2026-04-01' WHERE id = ?")
            .bind(obra)
            .execute(p)
            .await
            .unwrap_err();
        assert!(err_obra.to_string().contains("SOLO_LECTURA"), "error inesperado en registros_obras: {err_obra}");

        // Con la dueña en sesión: los cambios se permiten.
        fijar_estado(p, "analista_actual", Some(&ana.simple().to_string())).await.unwrap();
        sqlx::query("UPDATE revisiones SET fecha_conclusion_imss = '2026-05-01', correccion_espontanea = 0 WHERE id = ?")
            .bind(rev)
            .execute(p)
            .await
            .unwrap();
        sqlx::query("UPDATE registros_obras SET fecha_registro_siroc = '2026-04-01' WHERE id = ?")
            .bind(obra)
            .execute(p)
            .await
            .unwrap();
        let (f_rev, esp): (Option<String>, Option<i64>) =
            sqlx::query_as("SELECT fecha_conclusion_imss, correccion_espontanea FROM revisiones WHERE id = ?")
                .bind(rev)
                .fetch_one(p)
                .await
                .unwrap();
        let f_obra: Option<String> = sqlx::query_scalar("SELECT fecha_registro_siroc FROM registros_obras WHERE id = ?")
            .bind(obra)
            .fetch_one(p)
            .await
            .unwrap();
        assert_eq!((f_rev.as_deref(), esp), (Some("2026-05-01"), Some(0)));
        assert_eq!(f_obra.as_deref(), Some("2026-04-01"));
        base.cerrar().await;
    }

    /// Todo objeto de la base (salvo los índices automáticos) está explicado en `diccionario_datos`.
    #[tokio::test(flavor = "multi_thread")]
    async fn diccionario_explica_todos_los_objetos() {
        let (_d, base) = base_temporal().await;
        let sin_explicar: Vec<String> = sqlx::query_scalar(
            "WITH objetos AS (
                 SELECT upper(type) AS tipo, tbl_name AS tabla, name AS nombre FROM sqlite_master WHERE name NOT LIKE 'sqlite_%'
                 UNION ALL
                 SELECT 'COLUMN', m.name, c.name FROM sqlite_master m, pragma_table_info(m.name) c
                  WHERE m.type IN ('table', 'view') AND m.name NOT LIKE 'sqlite_%'
                 UNION ALL
                 SELECT 'FOREIGN KEY', m.name, f.\"from\" FROM sqlite_master m, pragma_foreign_key_list(m.name) f
                  WHERE m.type = 'table'
             )
             SELECT tipo || ' ' || tabla || '.' || nombre FROM objetos o
              WHERE NOT EXISTS (SELECT 1 FROM diccionario_datos d
                                 WHERE d.tipo = o.tipo AND d.tabla = o.tabla AND d.nombre = o.nombre)",
        )
        .fetch_all(&base.lectura)
        .await
        .unwrap();
        assert!(sin_explicar.is_empty(), "sin comentario: regenera con generar_comentarios.py: {sin_explicar:?}");
        base.cerrar().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn migracion_6_a_7_crea_tabla_disparadores_y_pendiente() {
        let (_d, base) = base_temporal().await;
        let p = &base.escritura;
        // Simula una base en esquema 6 que aún no tiene `revisiones_fases` ni sus disparadores.
        sqlx::raw_sql(
            "DROP TRIGGER IF EXISTS permiso_revisiones_fases_ins;
             DROP TRIGGER IF EXISTS permiso_revisiones_fases_upd;
             DROP TRIGGER IF EXISTS permiso_revisiones_fases_del;
             DROP TRIGGER IF EXISTS sync_revisiones_fases_ins;
             DROP TRIGGER IF EXISTS sync_revisiones_fases_upd;
             DROP TRIGGER IF EXISTS sync_revisiones_fases_del;
             DROP TABLE IF EXISTS revisiones_fases;
             DELETE FROM sync_estado WHERE clave = 'tablas_por_descargar';
             PRAGMA user_version = 6;",
        )
        .execute(p)
        .await
        .unwrap();
        sqlx::query("DELETE FROM sync_salida").execute(p).await.unwrap();

        let mut con = p.acquire().await.unwrap();
        aplicar_esquema(&mut con, &uuid::Uuid::now_v7()).await.unwrap();
        drop(con);

        let cols: Vec<String> = sqlx::query("PRAGMA table_info(revisiones_fases)")
            .fetch_all(p)
            .await
            .unwrap()
            .iter()
            .map(|f| f.try_get::<String, _>("name").unwrap())
            .collect();
        for esperada in [
            "id",
            "id_revision",
            "tipo",
            "id_estatus",
            "id_estatus_anterior",
            "movimiento",
            "cambiado_at",
            "id_analista",
            "inserted_at",
            "updated_at",
        ] {
            assert!(cols.iter().any(|c| c == esperada), "falta columna {esperada} en {cols:?}");
        }

        let triggers: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_master WHERE type = 'trigger' AND tbl_name = 'revisiones_fases' ORDER BY name",
        )
        .fetch_all(p)
        .await
        .unwrap();
        for esperado in [
            "permiso_revisiones_fases_del",
            "permiso_revisiones_fases_ins",
            "permiso_revisiones_fases_upd",
            "sync_revisiones_fases_del",
            "sync_revisiones_fases_ins",
            "sync_revisiones_fases_upd",
        ] {
            assert!(triggers.iter().any(|t| t == esperado), "falta trigger {esperado} en {triggers:?}");
        }

        assert_eq!(
            estado(p, CLAVE_TABLAS_POR_DESCARGAR).await.unwrap().as_deref(),
            Some(r#"["revisiones_fases"]"#)
        );
        let encolados: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_salida").fetch_one(p).await.unwrap();
        assert_eq!(encolados, 0);
        let version: i64 = sqlx::query_scalar("PRAGMA user_version").fetch_one(p).await.unwrap();
        assert_eq!(version, VERSION_ESQUEMA);
        base.cerrar().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn revision_nueva_queda_a_nombre_del_analista_en_sesion() {
        let (_d, base) = base_temporal().await;
        let p = &base.escritura;
        let ana: uuid::Uuid = sqlx::query_scalar("INSERT INTO analistas (nombre) VALUES ('Ana') RETURNING id").fetch_one(p).await.unwrap();
        sqlx::query("INSERT INTO sync_estado (clave, valor) VALUES ('analista_actual', ?) ON CONFLICT (clave) DO UPDATE SET valor = excluded.valor")
            .bind(ana.simple().to_string())
            .execute(p)
            .await
            .unwrap();
        let cliente: uuid::Uuid = sqlx::query_scalar("INSERT INTO clientes (nombre) VALUES ('C') RETURNING id").fetch_one(p).await.unwrap();
        let rp: uuid::Uuid = sqlx::query_scalar("INSERT INTO registros_patronales (id_cliente, registro) VALUES (?, 'R1') RETURNING id")
            .bind(cliente)
            .fetch_one(p)
            .await
            .unwrap();
        let rev: uuid::Uuid = sqlx::query_scalar("INSERT INTO revisiones (id_registro_patronal, nombre) VALUES (?, 'REV') RETURNING id")
            .bind(rp)
            .fetch_one(p)
            .await
            .unwrap();
        let (dueno, autora): (Option<uuid::Uuid>, Option<uuid::Uuid>) =
            sqlx::query_as("SELECT id_analista_responsable, created_by FROM revisiones WHERE id = ?").bind(rev).fetch_one(p).await.unwrap();
        assert_eq!((dueno, autora), (Some(ana), Some(ana)));

        // Una bajada del servidor no cambia el dueño que llega.
        fijar_estado(p, "aplicando_bajada", Some("1")).await.unwrap();
        let bajada: uuid::Uuid = sqlx::query_scalar("INSERT INTO revisiones (id_registro_patronal, nombre) VALUES (?, 'BAJADA') RETURNING id")
            .bind(rp)
            .fetch_one(p)
            .await
            .unwrap();
        fijar_estado(p, "aplicando_bajada", None).await.unwrap();
        let dueno: Option<uuid::Uuid> = sqlx::query_scalar("SELECT id_analista_responsable FROM revisiones WHERE id = ?").bind(bajada).fetch_one(p).await.unwrap();
        assert_eq!(dueno, None);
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
