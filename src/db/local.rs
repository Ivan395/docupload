//! Acceso síncrono a la base local cifrada (SQLite + SQLCipher, crate `docu_local`) con la misma forma que el
//! cliente `postgres` que usaba la app: `DbPool::get()`, `Client`, `Transaction`, `Row::get`, `ToSql`,
//! `GenericClient`. Así el puerto de `src/db` (Fase 4) cambia el SQL y casi nada del código Rust.
//!
//! - Cada llamada bloquea el hilo con el runtime global de `docu_local` (sección 7.2). **Nunca desde el hilo
//!   de Slint.**
//! - Parámetros `$1`, `$2`… como en PostgreSQL (sqlx-sqlite los acepta).
//! - Tipos: UUID ↔ `BLOB` de 16 bytes, fechas ↔ `TEXT` ISO-8601, `bool` ↔ `INTEGER`, numéricos ↔ `REAL`.
//!   Un arreglo (`Vec<T>`, `&[T]`) viaja como texto JSON: en SQL se usa `IN (SELECT value FROM json_each($n))`
//!   (o [`en_uuids`] para UUID).
//! - `transaction()` abre `BEGIN IMMEDIATE` (la espera por otro escritor ocurre al empezar, no a la mitad); una
//!   transacción dentro de otra es un `SAVEPOINT`. Al soltarse sin `commit()` se deshace.

use std::fmt;
use std::sync::Arc;

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use docu_local::sqlx::{self, Arguments, Column as _, Row as _, TypeInfo, ValueRef};
use docu_local::sqlx::pool::PoolConnection;
use docu_local::sqlx::sqlite::{Sqlite, SqliteArguments, SqliteConnection, SqlitePool, SqliteRow, SqliteValueRef};
use uuid::Uuid;

fn bloquear<F: std::future::Future>(f: F) -> F::Output {
    docu_local::runtime::bloquear(f)
}

/// Formato de los instantes en la base local (el mismo que usa la sincronización).
pub const FORMATO_INSTANTE: &str = "%Y-%m-%dT%H:%M:%S%.6fZ";

// ---------------------------------------------------------------------------------------------------------------
// Errores
// ---------------------------------------------------------------------------------------------------------------

/// Código SQLSTATE equivalente al de PostgreSQL, para que el código existente siga distinguiendo los casos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqlState(&'static str);

impl SqlState {
    pub const UNIQUE_VIOLATION: SqlState = SqlState("23505");
    pub const FOREIGN_KEY_VIOLATION: SqlState = SqlState("23503");
    pub const NOT_NULL_VIOLATION: SqlState = SqlState("23502");
    pub const CHECK_VIOLATION: SqlState = SqlState("23514");
    pub const RAISE_EXCEPTION: SqlState = SqlState("P0001");
    pub const T_R_SERIALIZATION_FAILURE: SqlState = SqlState("40001");
    pub const LOCK_NOT_AVAILABLE: SqlState = SqlState("55P03");
    pub const OTRO: SqlState = SqlState("XX000");

    pub fn code(&self) -> &str {
        self.0
    }
}

/// Error de la base con los datos que la app mostraba de PostgreSQL.
#[derive(Debug, Clone)]
pub struct DbError {
    code: SqlState,
    message: String,
    constraint: Option<String>,
}

impl DbError {
    pub fn code(&self) -> &SqlState {
        &self.code
    }
    pub fn message(&self) -> &str {
        &self.message
    }
    pub fn constraint(&self) -> Option<&str> {
        self.constraint.as_deref()
    }
    pub fn detail(&self) -> Option<&str> {
        None
    }
    pub fn hint(&self) -> Option<&str> {
        None
    }
    pub fn table(&self) -> Option<&str> {
        None
    }
    pub fn column(&self) -> Option<&str> {
        None
    }
    pub fn where_(&self) -> Option<&str> {
        None
    }
}

#[derive(Debug, Clone)]
pub struct Error {
    mensaje: String,
    db: Option<DbError>,
}

impl Error {
    pub fn nuevo(m: impl Into<String>) -> Self {
        Error { mensaje: m.into(), db: None }
    }
    pub fn as_db_error(&self) -> Option<&DbError> {
        self.db.as_ref()
    }
    pub fn code(&self) -> Option<&SqlState> {
        self.db.as_ref().map(|d| &d.code)
    }
    /// En SQLite la conexión no se cae como la de red: siempre `false`.
    pub fn is_closed(&self) -> bool {
        false
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.mensaje)
    }
}

impl std::error::Error for Error {}

impl From<sqlx::Error> for Error {
    fn from(e: sqlx::Error) -> Self {
        let mensaje = e.to_string();
        let db = e.as_database_error().map(|d| {
            let ext = d.code().map(|c| c.into_owned()).unwrap_or_default();
            let msg = d.message().to_string();
            // Códigos extendidos de SQLite: https://www.sqlite.org/rescode.html
            let code = match ext.as_str() {
                "2067" | "1555" => SqlState::UNIQUE_VIOLATION,
                "787" => SqlState::FOREIGN_KEY_VIOLATION,
                "1299" => SqlState::NOT_NULL_VIOLATION,
                "275" => SqlState::CHECK_VIOLATION,
                // RAISE(ABORT, …) de un disparador: SQLITE_CONSTRAINT_TRIGGER
                "1811" => SqlState::RAISE_EXCEPTION,
                "5" | "261" | "517" => SqlState::LOCK_NOT_AVAILABLE,
                _ => SqlState::OTRO,
            };
            // "UNIQUE constraint failed: tabla.col1, tabla.col2"
            let constraint = msg.split_once("constraint failed: ").map(|(_, r)| r.trim().to_string());
            DbError { code, message: msg, constraint }
        });
        Error { mensaje, db }
    }
}

impl From<docu_local::Error> for Error {
    fn from(e: docu_local::Error) -> Self {
        match e {
            docu_local::Error::Sql(e) => e.into(),
            otro => Error::nuevo(otro.to_string()),
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Valores
// ---------------------------------------------------------------------------------------------------------------

/// Valor de SQLite.
#[derive(Debug, Clone, PartialEq)]
pub enum Valor {
    Nulo,
    Entero(i64),
    Real(f64),
    Texto(String),
    Blob(Vec<u8>),
}

impl Valor {
    fn tipo(&self) -> &'static str {
        match self {
            Valor::Nulo => "NULL",
            Valor::Entero(_) => "INTEGER",
            Valor::Real(_) => "REAL",
            Valor::Texto(_) => "TEXT",
            Valor::Blob(_) => "BLOB",
        }
    }

    fn agregar(self, args: &mut SqliteArguments) -> Result<(), Error> {
        let r = match self {
            Valor::Nulo => args.add(Option::<i64>::None),
            Valor::Entero(i) => args.add(i),
            Valor::Real(f) => args.add(f),
            Valor::Texto(t) => args.add(t),
            Valor::Blob(b) => args.add(b),
        };
        r.map_err(|e| Error::nuevo(format!("no se pudo enlazar un parámetro: {e}")))
    }

    fn desde_ref(v: SqliteValueRef<'_>) -> Result<Valor, Error> {
        use docu_local::sqlx::Decode;
        if v.is_null() {
            return Ok(Valor::Nulo);
        }
        let tipo = v.type_info().name().to_ascii_uppercase();
        let err = |e: sqlx::error::BoxDynError| Error::nuevo(format!("valor ilegible ({tipo}): {e}"));
        Ok(match tipo.as_str() {
            "INTEGER" | "BOOLEAN" | "INT" | "INT8" | "BIGINT" => Valor::Entero(<i64 as Decode<Sqlite>>::decode(v).map_err(err)?),
            "REAL" | "FLOAT" | "DOUBLE" | "NUMERIC" => Valor::Real(<f64 as Decode<Sqlite>>::decode(v).map_err(err)?),
            "BLOB" => Valor::Blob(<Vec<u8> as Decode<Sqlite>>::decode(v).map_err(err)?),
            _ => Valor::Texto(<String as Decode<Sqlite>>::decode(v).map_err(err)?),
        })
    }

    /// Valor dentro de un arreglo JSON (parámetro arreglo).
    fn a_json(&self) -> serde_json::Value {
        match self {
            Valor::Nulo => serde_json::Value::Null,
            Valor::Entero(i) => serde_json::json!(i),
            Valor::Real(f) => serde_json::json!(f),
            Valor::Texto(t) => serde_json::Value::String(t.clone()),
            Valor::Blob(b) => match Uuid::from_slice(b) {
                Ok(u) => serde_json::Value::String(u.to_string()),
                Err(_) => serde_json::Value::String(b.iter().map(|x| format!("{x:02x}")).collect()),
            },
        }
    }

    fn desde_json(v: &serde_json::Value) -> Valor {
        match v {
            serde_json::Value::Null => Valor::Nulo,
            serde_json::Value::Bool(b) => Valor::Entero(*b as i64),
            serde_json::Value::Number(n) => match n.as_i64() {
                Some(i) => Valor::Entero(i),
                None => Valor::Real(n.as_f64().unwrap_or(0.0)),
            },
            serde_json::Value::String(s) => Valor::Texto(s.clone()),
            otro => Valor::Texto(otro.to_string()),
        }
    }
}

/// Parámetro de una consulta (equivale a `postgres::types::ToSql`).
pub trait ToSql: fmt::Debug {
    fn valor(&self) -> Valor;
}

impl<T: ToSql + ?Sized> ToSql for &T {
    fn valor(&self) -> Valor {
        (**self).valor()
    }
}
impl<T: ToSql + ?Sized> ToSql for Box<T> {
    fn valor(&self) -> Valor {
        (**self).valor()
    }
}
impl<T: ToSql + ?Sized> ToSql for Arc<T> {
    fn valor(&self) -> Valor {
        (**self).valor()
    }
}
impl<T: ToSql> ToSql for Option<T> {
    fn valor(&self) -> Valor {
        match self {
            Some(v) => v.valor(),
            None => Valor::Nulo,
        }
    }
}
impl ToSql for str {
    fn valor(&self) -> Valor {
        Valor::Texto(self.to_string())
    }
}
impl ToSql for String {
    fn valor(&self) -> Valor {
        Valor::Texto(self.clone())
    }
}
impl ToSql for std::borrow::Cow<'_, str> {
    fn valor(&self) -> Valor {
        Valor::Texto(self.to_string())
    }
}
macro_rules! entero {
    ($($t:ty),*) => {$(
        impl ToSql for $t {
            fn valor(&self) -> Valor {
                Valor::Entero(*self as i64)
            }
        }
    )*};
}
entero!(i8, i16, i32, i64, u8, u16, u32, usize);
impl ToSql for f32 {
    fn valor(&self) -> Valor {
        Valor::Real(*self as f64)
    }
}
impl ToSql for f64 {
    fn valor(&self) -> Valor {
        Valor::Real(*self)
    }
}
impl ToSql for bool {
    fn valor(&self) -> Valor {
        Valor::Entero(*self as i64)
    }
}
impl ToSql for Uuid {
    fn valor(&self) -> Valor {
        Valor::Blob(self.as_bytes().to_vec())
    }
}
impl ToSql for NaiveDate {
    fn valor(&self) -> Valor {
        Valor::Texto(self.format("%Y-%m-%d").to_string())
    }
}
impl ToSql for NaiveDateTime {
    fn valor(&self) -> Valor {
        Valor::Texto(self.and_utc().format(FORMATO_INSTANTE).to_string())
    }
}
impl<Tz: chrono::TimeZone> ToSql for DateTime<Tz>
where
    Tz::Offset: fmt::Debug,
{
    fn valor(&self) -> Valor {
        Valor::Texto(self.with_timezone(&Utc).format(FORMATO_INSTANTE).to_string())
    }
}
impl ToSql for serde_json::Value {
    fn valor(&self) -> Valor {
        Valor::Texto(self.to_string())
    }
}
impl ToSql for rust_decimal::Decimal {
    fn valor(&self) -> Valor {
        use rust_decimal::prelude::ToPrimitive;
        Valor::Real(self.to_f64().unwrap_or(0.0))
    }
}
impl<T: ToSql> ToSql for [T] {
    fn valor(&self) -> Valor {
        Valor::Texto(serde_json::Value::Array(self.iter().map(|v| v.valor().a_json()).collect()).to_string())
    }
}
impl<T: ToSql> ToSql for Vec<T> {
    fn valor(&self) -> Valor {
        self.as_slice().valor()
    }
}
impl ToSql for Valor {
    fn valor(&self) -> Valor {
        self.clone()
    }
}

/// `columna IN (…)` para un parámetro arreglo de UUID (`$n` es un `Vec<Uuid>`/`&[Uuid]`).
pub fn en_uuids(columna: &str, n: usize) -> String {
    format!("{columna} IN (SELECT unhex(replace(value, '-', '')) FROM json_each(${n}))")
}

/// Expresión SQL que da el texto canónico (con guiones, minúsculas) de una columna UUID guardada como BLOB.
pub fn uuid_texto(columna: &str) -> String {
    format!(
        "lower(substr(hex({c}),1,8)||'-'||substr(hex({c}),9,4)||'-'||substr(hex({c}),13,4)||'-'||substr(hex({c}),17,4)||'-'||substr(hex({c}),21,12))",
        c = columna
    )
}

// ---------------------------------------------------------------------------------------------------------------
// Filas
// ---------------------------------------------------------------------------------------------------------------

/// Conversión desde un valor de SQLite (equivale a `postgres::types::FromSql`).
pub trait FromSql: Sized {
    fn desde(v: Valor) -> Result<Self, String>;
}

impl<T: FromSql> FromSql for Option<T> {
    fn desde(v: Valor) -> Result<Self, String> {
        match v {
            Valor::Nulo => Ok(None),
            otro => T::desde(otro).map(Some),
        }
    }
}

fn nulo<T>() -> Result<T, String> {
    Err("es NULL y el tipo no es Option".into())
}

impl FromSql for String {
    fn desde(v: Valor) -> Result<Self, String> {
        match v {
            Valor::Texto(t) => Ok(t),
            Valor::Entero(i) => Ok(i.to_string()),
            Valor::Real(f) => Ok(f.to_string()),
            Valor::Blob(b) => match Uuid::from_slice(&b) {
                Ok(u) => Ok(u.to_string()),
                Err(_) => String::from_utf8(b).map_err(|e| e.to_string()),
            },
            Valor::Nulo => nulo(),
        }
    }
}

macro_rules! entero_desde {
    ($($t:ty),*) => {$(
        impl FromSql for $t {
            fn desde(v: Valor) -> Result<Self, String> {
                match v {
                    #[allow(unreachable_code)]
                    Valor::Entero(i) => <$t>::try_from(i).map_err(|e| e.to_string()),
                    Valor::Real(f) => Ok(f as $t),
                    Valor::Texto(t) => t.trim().parse::<$t>().map_err(|e| format!("'{t}': {e}")),
                    Valor::Nulo => nulo(),
                    Valor::Blob(_) => Err("BLOB no es un entero".into()),
                }
            }
        }
    )*};
}
entero_desde!(i8, i16, i32, i64, u8, u16, u32, usize);

impl FromSql for f64 {
    fn desde(v: Valor) -> Result<Self, String> {
        match v {
            Valor::Real(f) => Ok(f),
            Valor::Entero(i) => Ok(i as f64),
            Valor::Texto(t) => t.trim().parse::<f64>().map_err(|e| format!("'{t}': {e}")),
            Valor::Nulo => nulo(),
            Valor::Blob(_) => Err("BLOB no es un número".into()),
        }
    }
}
impl FromSql for f32 {
    fn desde(v: Valor) -> Result<Self, String> {
        f64::desde(v).map(|f| f as f32)
    }
}
impl FromSql for bool {
    fn desde(v: Valor) -> Result<Self, String> {
        match v {
            Valor::Entero(i) => Ok(i != 0),
            Valor::Real(f) => Ok(f != 0.0),
            Valor::Texto(t) => match t.trim().to_ascii_lowercase().as_str() {
                "1" | "t" | "true" => Ok(true),
                "0" | "f" | "false" => Ok(false),
                _ => Err(format!("'{t}' no es booleano")),
            },
            Valor::Nulo => nulo(),
            Valor::Blob(_) => Err("BLOB no es booleano".into()),
        }
    }
}
impl FromSql for Uuid {
    fn desde(v: Valor) -> Result<Self, String> {
        match v {
            Valor::Blob(b) => Uuid::from_slice(&b).map_err(|e| e.to_string()),
            Valor::Texto(t) => Uuid::parse_str(t.trim()).map_err(|e| format!("'{t}': {e}")),
            Valor::Nulo => nulo(),
            otro => Err(format!("{} no es un UUID", otro.tipo())),
        }
    }
}
impl FromSql for NaiveDate {
    fn desde(v: Valor) -> Result<Self, String> {
        match v {
            Valor::Texto(t) => {
                let t = t.trim();
                NaiveDate::parse_from_str(t.get(..10).unwrap_or(t), "%Y-%m-%d").map_err(|e| format!("'{t}': {e}"))
            }
            Valor::Nulo => nulo(),
            otro => Err(format!("{} no es una fecha", otro.tipo())),
        }
    }
}
fn instante(t: &str) -> Result<DateTime<Utc>, String> {
    let t = t.trim();
    if let Ok(d) = DateTime::parse_from_rfc3339(t) {
        return Ok(d.with_timezone(&Utc));
    }
    for f in ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f%#z"] {
        if let Ok(d) = NaiveDateTime::parse_from_str(t.trim_end_matches('Z'), f) {
            return Ok(d.and_utc());
        }
    }
    if let Ok(d) = NaiveDate::parse_from_str(t, "%Y-%m-%d") {
        return Ok(d.and_hms_opt(0, 0, 0).expect("medianoche").and_utc());
    }
    Err(format!("'{t}' no es un instante"))
}
impl FromSql for DateTime<Utc> {
    fn desde(v: Valor) -> Result<Self, String> {
        match v {
            Valor::Texto(t) => instante(&t),
            Valor::Nulo => nulo(),
            otro => Err(format!("{} no es un instante", otro.tipo())),
        }
    }
}
impl FromSql for DateTime<chrono::Local> {
    fn desde(v: Valor) -> Result<Self, String> {
        DateTime::<Utc>::desde(v).map(|d| d.with_timezone(&chrono::Local))
    }
}
impl FromSql for DateTime<chrono::FixedOffset> {
    fn desde(v: Valor) -> Result<Self, String> {
        DateTime::<Utc>::desde(v).map(|d| d.fixed_offset())
    }
}
impl FromSql for NaiveDateTime {
    fn desde(v: Valor) -> Result<Self, String> {
        DateTime::<Utc>::desde(v).map(|d| d.naive_utc())
    }
}
impl FromSql for serde_json::Value {
    fn desde(v: Valor) -> Result<Self, String> {
        match v {
            Valor::Texto(t) => serde_json::from_str(&t).map_err(|e| e.to_string()),
            Valor::Entero(i) => Ok(serde_json::json!(i)),
            Valor::Real(f) => Ok(serde_json::json!(f)),
            Valor::Nulo => nulo(),
            Valor::Blob(_) => Err("BLOB no es JSON".into()),
        }
    }
}
impl FromSql for rust_decimal::Decimal {
    fn desde(v: Valor) -> Result<Self, String> {
        use rust_decimal::prelude::FromPrimitive;
        match v {
            Valor::Real(f) => rust_decimal::Decimal::from_f64(f).ok_or_else(|| format!("{f} no cabe en Decimal")),
            Valor::Entero(i) => Ok(rust_decimal::Decimal::from(i)),
            Valor::Texto(t) => t.trim().parse().map_err(|e| format!("'{t}': {e}")),
            Valor::Nulo => nulo(),
            Valor::Blob(_) => Err("BLOB no es un número".into()),
        }
    }
}
/// Arreglos: la consulta los arma con `json_group_array(...)`.
impl<T: FromSql> FromSql for Vec<T> {
    fn desde(v: Valor) -> Result<Self, String> {
        match v {
            Valor::Texto(t) => {
                let arr: Vec<serde_json::Value> = serde_json::from_str(&t).map_err(|e| format!("arreglo JSON: {e}"))?;
                arr.iter().map(|x| T::desde(Valor::desde_json(x))).collect()
            }
            Valor::Nulo => nulo(),
            otro => Err(format!("{} no es un arreglo JSON", otro.tipo())),
        }
    }
}

/// Índice de columna: posición o nombre.
pub trait RowIndex: fmt::Display {
    fn posicion(&self, fila: &SqliteRow) -> Option<usize>;
}
impl RowIndex for usize {
    fn posicion(&self, fila: &SqliteRow) -> Option<usize> {
        (*self < fila.len()).then_some(*self)
    }
}
impl RowIndex for str {
    fn posicion(&self, fila: &SqliteRow) -> Option<usize> {
        fila.columns().iter().position(|c| c.name() == self)
    }
}
impl RowIndex for String {
    fn posicion(&self, fila: &SqliteRow) -> Option<usize> {
        self.as_str().posicion(fila)
    }
}
impl<T: RowIndex + ?Sized> RowIndex for &T {
    fn posicion(&self, fila: &SqliteRow) -> Option<usize> {
        (**self).posicion(fila)
    }
}

/// Columna de un resultado.
#[derive(Debug, Clone)]
pub struct Columna {
    nombre: String,
}
impl Columna {
    pub fn name(&self) -> &str {
        &self.nombre
    }
}

/// Fila de un resultado (equivale a `postgres::Row`).
pub struct Row(SqliteRow);

impl fmt::Debug for Row {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.0.columns().iter().map(|c| c.name())).finish()
    }
}

impl Row {
    /// Valor convertido; entra en pánico si la columna no existe o el tipo no corresponde (como `postgres`).
    #[track_caller]
    pub fn get<I: RowIndex, T: FromSql>(&self, idx: I) -> T {
        match self.try_get(&idx) {
            Ok(v) => v,
            Err(e) => panic!("error leyendo la columna `{idx}`: {e}"),
        }
    }

    pub fn try_get<I: RowIndex, T: FromSql>(&self, idx: I) -> Result<T, Error> {
        let pos = idx.posicion(&self.0).ok_or_else(|| Error::nuevo(format!("la columna `{idx}` no existe")))?;
        let crudo = self.0.try_get_raw(pos).map_err(Error::from)?;
        let v = Valor::desde_ref(crudo)?;
        T::desde(v).map_err(|e| Error::nuevo(format!("columna `{idx}`: {e}")))
    }

    /// Valor sin convertir.
    pub fn valor(&self, pos: usize) -> Result<Valor, Error> {
        Valor::desde_ref(self.0.try_get_raw(pos).map_err(Error::from)?)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn columns(&self) -> Vec<Columna> {
        self.0.columns().iter().map(|c| Columna { nombre: c.name().to_string() }).collect()
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Sentencias y ejecución
// ---------------------------------------------------------------------------------------------------------------

/// Sentencia "preparada" (sqlx ya guarda las sentencias preparadas por conexión: solo se conserva el texto).
#[derive(Debug, Clone)]
pub struct Statement(Arc<str>);

/// Lo que acepta `query`/`execute`: texto o [`Statement`].
pub trait ToStatement {
    fn sql(&self) -> &str;
}
impl ToStatement for str {
    fn sql(&self) -> &str {
        self
    }
}
impl ToStatement for String {
    fn sql(&self) -> &str {
        self
    }
}
impl ToStatement for Statement {
    fn sql(&self) -> &str {
        &self.0
    }
}

type Params<'a> = &'a [&'a (dyn ToSql + Sync)];

fn argumentos(params: Params<'_>) -> Result<SqliteArguments, Error> {
    let mut args = SqliteArguments::default();
    for p in params {
        p.valor().agregar(&mut args)?;
    }
    Ok(args)
}

fn con_contexto(e: sqlx::Error, sql: &str) -> Error {
    let mut err = Error::from(e);
    let corto: String = sql.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(300).collect();
    err.mensaje = format!("{} [SQL: {corto}]", err.mensaje);
    err
}

fn ejecutar_query(con: &mut SqliteConnection, sql: &str, params: Params<'_>) -> Result<Vec<Row>, Error> {
    let args = argumentos(params)?;
    bloquear(sqlx::query_with(sqlx::AssertSqlSafe(sql.to_string()), args).fetch_all(&mut *con))
        .map(|v| v.into_iter().map(Row).collect())
        .map_err(|e| con_contexto(e, sql))
}

fn ejecutar_execute(con: &mut SqliteConnection, sql: &str, params: Params<'_>) -> Result<u64, Error> {
    let args = argumentos(params)?;
    bloquear(sqlx::query_with(sqlx::AssertSqlSafe(sql.to_string()), args).execute(&mut *con))
        .map(|r| r.rows_affected())
        .map_err(|e| con_contexto(e, sql))
}

fn ejecutar_lote(con: &mut SqliteConnection, sql: &str) -> Result<(), Error> {
    bloquear(sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_string())).execute(&mut *con)).map(|_| ()).map_err(|e| con_contexto(e, sql))
}

fn una(mut filas: Vec<Row>) -> Result<Row, Error> {
    match filas.len() {
        1 => Ok(filas.pop().expect("una fila")),
        0 => Err(Error::nuevo("la consulta no devolvió filas")),
        n => Err(Error::nuevo(format!("la consulta devolvió {n} filas y se esperaba una"))),
    }
}

fn a_lo_sumo_una(mut filas: Vec<Row>) -> Result<Option<Row>, Error> {
    match filas.len() {
        0 => Ok(None),
        1 => Ok(filas.pop()),
        n => Err(Error::nuevo(format!("la consulta devolvió {n} filas y se esperaba a lo sumo una"))),
    }
}

/// Métodos comunes de [`Client`] y [`Transaction`] (como `postgres::GenericClient`).
pub trait GenericClient {
    #[doc(hidden)]
    fn conexion(&mut self) -> &mut SqliteConnection;
    #[doc(hidden)]
    fn nivel(&self) -> u32;
    #[doc(hidden)]
    fn cliente(&mut self) -> &mut Client;

    fn query<S: ToStatement + ?Sized>(&mut self, s: &S, params: Params<'_>) -> Result<Vec<Row>, Error> {
        ejecutar_query(self.conexion(), s.sql(), params)
    }
    fn query_one<S: ToStatement + ?Sized>(&mut self, s: &S, params: Params<'_>) -> Result<Row, Error> {
        una(self.query(s, params)?)
    }
    fn query_opt<S: ToStatement + ?Sized>(&mut self, s: &S, params: Params<'_>) -> Result<Option<Row>, Error> {
        a_lo_sumo_una(self.query(s, params)?)
    }
    fn execute<S: ToStatement + ?Sized>(&mut self, s: &S, params: Params<'_>) -> Result<u64, Error> {
        ejecutar_execute(self.conexion(), s.sql(), params)
    }
    fn batch_execute(&mut self, sql: &str) -> Result<(), Error> {
        ejecutar_lote(self.conexion(), sql)
    }
    fn prepare(&mut self, sql: &str) -> Result<Statement, Error> {
        Ok(Statement(Arc::from(sql)))
    }
    fn transaction(&mut self) -> Result<Transaction<'_>, Error> {
        let nivel = self.nivel();
        Transaction::empezar(self.cliente(), nivel)
    }
}

/// Inserta como métodos propios los de [`GenericClient`], para no tener que importar el trait (igual que `postgres`).
macro_rules! metodos_propios {
    ($t:ty) => {
        impl $t {
            pub fn query<S: ToStatement + ?Sized>(&mut self, s: &S, params: Params<'_>) -> Result<Vec<Row>, Error> {
                GenericClient::query(self, s, params)
            }
            pub fn query_one<S: ToStatement + ?Sized>(&mut self, s: &S, params: Params<'_>) -> Result<Row, Error> {
                GenericClient::query_one(self, s, params)
            }
            pub fn query_opt<S: ToStatement + ?Sized>(&mut self, s: &S, params: Params<'_>) -> Result<Option<Row>, Error> {
                GenericClient::query_opt(self, s, params)
            }
            pub fn execute<S: ToStatement + ?Sized>(&mut self, s: &S, params: Params<'_>) -> Result<u64, Error> {
                GenericClient::execute(self, s, params)
            }
            pub fn batch_execute(&mut self, sql: &str) -> Result<(), Error> {
                GenericClient::batch_execute(self, sql)
            }
            pub fn prepare(&mut self, sql: &str) -> Result<Statement, Error> {
                GenericClient::prepare(self, sql)
            }
            pub fn transaction(&mut self) -> Result<Transaction<'_>, Error> {
                GenericClient::transaction(self)
            }
            /// `SAVEPOINT` con nombre (como `postgres::Transaction::savepoint`).
            pub fn savepoint<N: AsRef<str>>(&mut self, _nombre: N) -> Result<Transaction<'_>, Error> {
                GenericClient::transaction(self)
            }
            pub fn build_transaction(&mut self) -> TransactionBuilder<'_> {
                TransactionBuilder { cliente: GenericClient::cliente(self), lectura: false }
            }
        }
    };
}

/// Conexión de la app a la base local (equivale a `postgres::Client`).
pub struct Client {
    con: std::mem::ManuallyDrop<PoolConnection<Sqlite>>,
    /// Transacciones abiertas (0 = modo automático).
    abiertas: u32,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Client(sqlite)")
    }
}

impl GenericClient for Client {
    fn conexion(&mut self) -> &mut SqliteConnection {
        &mut self.con
    }
    fn nivel(&self) -> u32 {
        self.abiertas
    }
    fn cliente(&mut self) -> &mut Client {
        self
    }
}
metodos_propios!(Client);

impl Client {
    pub fn is_closed(&self) -> bool {
        false
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // Devolver la conexión al pool lanza una tarea de Tokio: el hilo de la app no está dentro del runtime.
        let _guardia = docu_local::runtime::rt().enter();
        // SAFETY: `con` no se vuelve a usar después de soltarla.
        unsafe { std::mem::ManuallyDrop::drop(&mut self.con) };
    }
}

/// Transacción (equivale a `postgres::Transaction`). Se deshace al soltarse sin [`Transaction::commit`].
pub struct Transaction<'a> {
    cliente: &'a mut Client,
    /// Profundidad: 1 = transacción, >1 = savepoint.
    profundidad: u32,
    terminada: bool,
}

impl fmt::Debug for Transaction<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Transaction(nivel {})", self.profundidad)
    }
}

impl<'a> Transaction<'a> {
    fn empezar(cliente: &'a mut Client, nivel_actual: u32) -> Result<Self, Error> {
        Self::empezar_con(cliente, nivel_actual, false)
    }

    /// `lectura`: `BEGIN` diferido (no toma el candado de escritura; da una foto estable para leer).
    fn empezar_con(cliente: &'a mut Client, nivel_actual: u32, lectura: bool) -> Result<Self, Error> {
        let profundidad = nivel_actual + 1;
        let sql = match (profundidad, lectura) {
            (1, true) => "BEGIN".to_string(),
            (1, false) => "BEGIN IMMEDIATE".to_string(),
            _ => format!("SAVEPOINT sp{profundidad}"),
        };
        ejecutar_lote(&mut cliente.con, &sql)?;
        cliente.abiertas = profundidad;
        Ok(Transaction { cliente, profundidad, terminada: false })
    }

    pub fn commit(mut self) -> Result<(), Error> {
        self.terminada = true;
        let sql = if self.profundidad == 1 { "COMMIT".to_string() } else { format!("RELEASE sp{}", self.profundidad) };
        let r = ejecutar_lote(&mut self.cliente.con, &sql);
        if r.is_err() && self.profundidad == 1 {
            let _ = ejecutar_lote(&mut self.cliente.con, "ROLLBACK");
        }
        self.cliente.abiertas = self.profundidad - 1;
        r
    }

    pub fn rollback(mut self) -> Result<(), Error> {
        self.terminada = true;
        self.deshacer()
    }

    fn deshacer(&mut self) -> Result<(), Error> {
        let sql = if self.profundidad == 1 {
            "ROLLBACK".to_string()
        } else {
            format!("ROLLBACK TO sp{p}; RELEASE sp{p}", p = self.profundidad)
        };
        let r = ejecutar_lote(&mut self.cliente.con, &sql);
        self.cliente.abiertas = self.profundidad - 1;
        r
    }
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        if !self.terminada {
            if let Err(e) = self.deshacer() {
                log::warn!("No se pudo deshacer la transacción: {e}");
            }
        }
    }
}

impl GenericClient for Transaction<'_> {
    fn conexion(&mut self) -> &mut SqliteConnection {
        &mut self.cliente.con
    }
    fn nivel(&self) -> u32 {
        self.profundidad
    }
    fn cliente(&mut self) -> &mut Client {
        self.cliente
    }
}
metodos_propios!(Transaction<'_>);

/// `build_transaction()`: en SQLite toda transacción es serializable. `read_only(true)` abre un `BEGIN` diferido
/// (no espera al escritor); las demás opciones se aceptan y se ignoran.
pub struct TransactionBuilder<'a> {
    cliente: &'a mut Client,
    lectura: bool,
}

/// Nivel de aislamiento (se acepta por compatibilidad; SQLite siempre es serializable).
#[derive(Debug, Clone, Copy)]
pub enum IsolationLevel {
    ReadUncommitted,
    ReadCommitted,
    RepeatableRead,
    Serializable,
}

impl<'a> TransactionBuilder<'a> {
    pub fn isolation_level(self, _nivel: IsolationLevel) -> Self {
        self
    }
    pub fn read_only(mut self, solo_lectura: bool) -> Self {
        self.lectura = solo_lectura;
        self
    }
    pub fn deferrable(self, _diferible: bool) -> Self {
        self
    }
    pub fn start(self) -> Result<Transaction<'a>, Error> {
        let nivel = self.cliente.abiertas;
        Transaction::empezar_con(self.cliente, nivel, self.lectura)
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Pool
// ---------------------------------------------------------------------------------------------------------------

/// Mensaje de error mientras la base local de este equipo todavía no está abierta.
pub const BASE_NO_LISTA: &str = "La base local de este equipo todavía no está lista.";

/// Asa compartida del pool de la base local (equivale al pool `r2d2` de PostgreSQL).
///
/// Los clones comparten el mismo pool interno. Puede nacer vacía ([`DbPool::pendiente`]) y llenarse o cambiar
/// después con [`DbPool::reemplazar_por`]: así los callbacks que capturaron el asa al arrancar ven la base en
/// cuanto se abre.
#[derive(Clone, Debug)]
pub struct DbPool {
    interno: Arc<std::sync::RwLock<Option<SqlitePool>>>,
    max: Arc<std::sync::atomic::AtomicU32>,
}

/// Conexión tomada del pool: se usa como `Client` y vuelve al pool al soltarse.
pub struct PooledClient(Client);

impl std::ops::Deref for PooledClient {
    type Target = Client;
    fn deref(&self) -> &Client {
        &self.0
    }
}
impl std::ops::DerefMut for PooledClient {
    fn deref_mut(&mut self) -> &mut Client {
        &mut self.0
    }
}

impl GenericClient for PooledClient {
    fn conexion(&mut self) -> &mut SqliteConnection {
        self.0.conexion()
    }
    fn nivel(&self) -> u32 {
        self.0.nivel()
    }
    fn cliente(&mut self) -> &mut Client {
        &mut self.0
    }
}

/// Envuelve una conexión tomada del pool; si volvió a mitad de una transacción (pánico en un hilo), la deshace.
fn envolver_conexion(con: PoolConnection<Sqlite>) -> PooledClient {
    let mut cliente = Client { con: std::mem::ManuallyDrop::new(con), abiertas: 0 };
    // Una conexión que volvió al pool a mitad de una transacción (pánico en un hilo) no debe arrastrarla.
    let en_transaccion = bloquear(docu_local::sqlite::en_transaccion(&mut cliente.con));
    if en_transaccion {
        let _ = ejecutar_lote(&mut cliente.con, "ROLLBACK");
    }
    PooledClient(cliente)
}

impl DbPool {
    /// Asa sin base todavía: [`DbPool::get`] devuelve error y [`DbPool::try_get`] devuelve `None` hasta que se
    /// llene con [`DbPool::reemplazar_por`].
    pub fn pendiente() -> Self {
        DbPool {
            interno: Arc::new(std::sync::RwLock::new(None)),
            max: Arc::new(std::sync::atomic::AtomicU32::new(0)),
        }
    }

    pub fn desde(pool: SqlitePool, max: u32) -> Self {
        DbPool {
            interno: Arc::new(std::sync::RwLock::new(Some(pool))),
            max: Arc::new(std::sync::atomic::AtomicU32::new(max)),
        }
    }

    /// Clon del pool interno, o error si la base todavía no está abierta. Suelta el candado antes de esperar.
    fn pool_actual(&self) -> Result<SqlitePool, Error> {
        self.interno.read().ok().and_then(|g| g.clone()).ok_or_else(|| Error::nuevo(BASE_NO_LISTA))
    }

    /// ¿El asa tiene ya una base abierta?
    pub fn esta_abierta(&self) -> bool {
        self.interno.read().map(|g| g.is_some()).unwrap_or(false)
    }

    /// Copia el pool y el tamaño de `otro` dentro de esta asa (todos sus clones ven el cambio). Si `otro` no
    /// está abierto, esta asa queda sin base.
    pub fn reemplazar_por(&self, otro: &DbPool) {
        let pool = otro.interno.read().ok().and_then(|g| g.clone());
        let max = otro.max_size();
        if let Ok(mut g) = self.interno.write() {
            *g = pool;
        }
        self.max.store(max, std::sync::atomic::Ordering::SeqCst);
    }

    /// Abre la base local cifrada del perfil. Si la base es de un esquema anterior (p. ej. sin los disparadores
    /// de permisos), lo actualiza antes de usarla.
    pub fn abrir(ruta: &std::path::Path, llave: &docu_local::sqlite::LlaveBase, conexiones: u32) -> Result<Self, Error> {
        let pool = bloquear(docu_local::sqlite::pool_app(ruta, llave, conexiones))?;
        let p = pool.clone();
        bloquear(async move {
            let mut con = p.acquire().await.map_err(|e| Error::nuevo(e.to_string()))?;
            let disp = docu_local::esquema::estado(&mut *con, "dispositivo")
                .await
                .map_err(|e| Error::nuevo(e.to_string()))?
                .and_then(|d| Uuid::parse_str(&d).ok())
                .unwrap_or_else(Uuid::now_v7);
            docu_local::esquema::aplicar_esquema(&mut con, &disp)
                .await
                .map_err(|e| Error::nuevo(format!("No se pudo actualizar el esquema de la base local: {e}")))
        })?;
        Ok(DbPool::desde(pool, conexiones))
    }

    /// Conexión del pool; espera si todas están ocupadas. Error si la base todavía no está abierta.
    pub fn get(&self) -> Result<PooledClient, Error> {
        let pool = self.pool_actual()?;
        let con = bloquear(pool.acquire())?;
        Ok(envolver_conexion(con))
    }

    /// Como [`DbPool::get`], pero sin esperar: `None` si no hay conexión libre o la base no está abierta.
    pub fn try_get(&self) -> Option<PooledClient> {
        let pool = self.pool_actual().ok()?;
        let con = pool.try_acquire()?;
        Some(envolver_conexion(con))
    }

    pub fn max_size(&self) -> u32 {
        self.max.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Clon del pool de `sqlx`, si la base está abierta.
    pub fn sqlx(&self) -> Option<SqlitePool> {
        self.interno.read().ok().and_then(|g| g.clone())
    }

    /// Cierra el pool y espera a que se suelten las conexiones (máximo `espera`). Deja el asa sin base.
    ///
    /// Necesario antes de terminar el proceso: si no, un hilo de `sqlx` puede cerrar una conexión mientras el
    /// proceso ya está liberando OpenSSL y SQLCipher, y el programa termina con SIGSEGV.
    pub fn cerrar(&self, espera: std::time::Duration) {
        let pool = self.interno.write().ok().and_then(|mut g| g.take());
        if let Some(pool) = pool {
            let _ = bloquear(async move { tokio::time::timeout(espera, pool.close()).await });
        }
    }
}

#[cfg(test)]
pub mod pruebas {
    //! Base local temporal con el esquema completo, para las pruebas de `src/db`.
    use super::*;

    /// Carpeta de la base temporal: al soltarse cierra el pool (ver [`DbPool::cerrar`]) y borra la carpeta.
    pub struct Temporal {
        pool: DbPool,
        _dir: tempfile::TempDir,
    }

    impl Drop for Temporal {
        fn drop(&mut self) {
            self.pool.cerrar(std::time::Duration::from_secs(5));
        }
    }

    /// Conexión a una base temporal propia; la base se cierra y se borra al soltarla.
    pub struct ClientePrueba {
        cliente: PooledClient,
        _t: Temporal,
    }

    impl std::ops::Deref for ClientePrueba {
        type Target = Client;
        fn deref(&self) -> &Client {
            &self.cliente
        }
    }
    impl std::ops::DerefMut for ClientePrueba {
        fn deref_mut(&mut self) -> &mut Client {
            &mut self.cliente
        }
    }

    /// Conexión a una base temporal vacía con el esquema completo (reemplaza al `create_client()` de las pruebas
    /// que antes corrían contra PostgreSQL).
    pub fn conectar() -> ClientePrueba {
        let (t, pool) = base_temporal();
        let cliente = pool.get().expect("conexión de prueba");
        ClientePrueba { cliente, _t: t }
    }

    /// Base cifrada temporal con el esquema de `docu_local` (sin datos). Uso: `let (_t, pool) = base_temporal();`
    /// (en ese orden, para que el pool se cierre después de soltar las conexiones de la prueba).
    pub fn base_temporal() -> (Temporal, DbPool) {
        let dir = tempfile::tempdir().expect("tempdir");
        let ruta = dir.path().join("docupload.db");
        let llave = docu_local::sqlite::LlaveBase::new([7; 32]);
        crear_base_vacia(&ruta, &llave);
        let pool = DbPool::abrir(&ruta, &llave, 4).expect("pool");
        (Temporal { pool: pool.clone(), _dir: dir }, pool)
    }

    /// Crea en `ruta` una base cifrada con el esquema de `docu_local` y sin datos.
    pub fn crear_base_vacia(ruta: &std::path::Path, llave: &docu_local::sqlite::LlaveBase) {
        bloquear(async {
            let base = docu_local::BaseLocal::abrir(ruta, llave, true).await.expect("abrir base");
            let mut con = base.escritura.acquire().await.expect("conexión");
            docu_local::esquema::aplicar_esquema(&mut con, &Uuid::now_v7()).await.expect("esquema");
            drop(con);
            base.cerrar().await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::pruebas::base_temporal;
    use super::*;

    #[test]
    fn asa_pendiente_sin_base() {
        let pool = DbPool::pendiente();
        assert!(!pool.esta_abierta());
        assert!(pool.sqlx().is_none());
        let e = pool.get().err().expect("sin base debe fallar");
        assert_eq!(e.to_string(), BASE_NO_LISTA);
        assert!(pool.try_get().is_none());
    }

    #[test]
    fn asa_clonada_antes_de_abrir_ve_la_base() {
        let pendiente = DbPool::pendiente();
        let capturada = pendiente.clone();
        let (_t, abierto) = base_temporal();
        pendiente.reemplazar_por(&abierto);
        assert!(capturada.esta_abierta());
        assert_eq!(capturada.max_size(), abierto.max_size());
        let mut c = capturada.get().expect("conexión tras reemplazar");
        let n: i64 = c.query_one("SELECT 1", &[]).unwrap().get(0);
        assert_eq!(n, 1);
        // Una conexión devuelta vuelve al pool en segundo plano: se da un plazo en vez de exigirla al instante.
        drop(c);
        let limite = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while capturada.try_get().is_none() {
            assert!(std::time::Instant::now() < limite, "la conexión devuelta no volvió al pool");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn tipos_ida_y_vuelta() {
        let (_d, pool) = base_temporal();
        let mut c = pool.get().unwrap();
        let id = Uuid::now_v7();
        let fecha = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
        let ahora = Utc::now();
        let f = c
            .query_one(
                "SELECT $1 AS id, $2 AS fecha, $3 AS ahora, $4 AS b, $5 AS n, $6 AS t, $7 AS nada, $8 AS j",
                &[&id, &fecha, &ahora, &true, &3.5f64, &"ñandú", &Option::<i32>::None, &serde_json::json!({"a": 1})],
            )
            .unwrap();
        assert_eq!(f.get::<_, Uuid>("id"), id);
        assert_eq!(f.get::<_, NaiveDate>(1), fecha);
        assert_eq!(f.get::<_, DateTime<Utc>>("ahora").timestamp_micros(), ahora.timestamp_micros());
        assert!(f.get::<_, bool>("b"));
        assert_eq!(f.get::<_, f64>("n"), 3.5);
        assert_eq!(f.get::<_, String>("t"), "ñandú");
        assert_eq!(f.get::<_, Option<i32>>("nada"), None);
        assert!(f.try_get::<_, i32>("nada").is_err());
        assert_eq!(f.get::<_, serde_json::Value>("j")["a"], 1);
        assert!(f.try_get::<_, String>("no_existe").is_err());
    }

    #[test]
    fn arreglos_y_uuid_en_texto() {
        let (_d, pool) = base_temporal();
        let mut c = pool.get().unwrap();
        let ids: Vec<Uuid> = (0..3).map(|_| Uuid::now_v7()).collect();
        for (i, id) in ids.iter().enumerate() {
            c.execute("INSERT INTO clases (id, nombre, descripcion) VALUES ($1, $2, 'x')", &[id, &format!("C{i}")])
                .unwrap();
        }
        let sql = format!("SELECT count(*) FROM clases WHERE {}", en_uuids("id", 1));
        let n: i64 = c.query_one(sql.as_str(), &[&&ids[..2]]).unwrap().get(0);
        assert_eq!(n, 2);
        let nombres: Vec<String> = c
            .query_one("SELECT json_group_array(nombre ORDER BY nombre) FROM clases WHERE nombre IN (SELECT value FROM json_each($1))", &[&vec!["C0", "C2"]])
            .unwrap()
            .get(0);
        assert_eq!(nombres, ["C0", "C2"]);
        let t: String = c.query_one(&format!("SELECT {} FROM clases WHERE id = $1", uuid_texto("id")), &[&ids[0]]).unwrap().get(0);
        assert_eq!(t, ids[0].to_string());
    }

    #[test]
    fn transacciones_y_savepoints() {
        let (_d, pool) = base_temporal();
        let mut c = pool.get().unwrap();
        let ins = "INSERT INTO clases (id, nombre, descripcion) VALUES ($1, $2, 'x')";
        {
            let mut tx = c.transaction().unwrap();
            tx.execute(ins, &[&Uuid::now_v7(), &"A"]).unwrap();
            {
                let mut sp = tx.transaction().unwrap();
                sp.execute(ins, &[&Uuid::now_v7(), &"B"]).unwrap();
                // sin commit: se deshace solo B
            }
            tx.commit().unwrap();
        }
        {
            let mut tx = c.transaction().unwrap();
            tx.execute(ins, &[&Uuid::now_v7(), &"C"]).unwrap();
            // sin commit: se deshace C
        }
        let nombres: Vec<String> = c.query("SELECT nombre FROM clases ORDER BY nombre", &[]).unwrap().iter().map(|f| f.get(0)).collect();
        assert_eq!(nombres, ["A"]);
        // Otra conexión ve lo confirmado.
        let mut c2 = pool.get().unwrap();
        assert_eq!(c2.query("SELECT 1 FROM clases", &[]).unwrap().len(), 1);
    }

    #[test]
    fn errores_con_codigo_sqlstate() {
        let (_d, pool) = base_temporal();
        let mut c = pool.get().unwrap();
        let ins = "INSERT INTO clases (id, nombre, descripcion) VALUES ($1, $2, 'x')";
        c.execute(ins, &[&Uuid::now_v7(), &"A"]).unwrap();
        let e = c.execute(ins, &[&Uuid::now_v7(), &"A"]).unwrap_err();
        assert_eq!(e.code(), Some(&SqlState::UNIQUE_VIOLATION), "{e}");
        assert!(e.as_db_error().unwrap().constraint().unwrap().contains("clases.nombre"));
        let e = c
            .execute(
                "INSERT INTO clasificaciones_registros_patronales (id, id_clase, id_fraccion) VALUES ($1, $2, $3)",
                &[&Uuid::now_v7(), &Uuid::now_v7(), &Uuid::now_v7()],
            )
            .unwrap_err();
        assert_eq!(e.code(), Some(&SqlState::FOREIGN_KEY_VIOLATION), "{e}");
    }

    #[test]
    fn funciones_de_sqlite_disponibles() {
        let (_d, pool) = base_temporal();
        let mut c = pool.get().unwrap();
        let f = c
            .query_one(
                "SELECT sqlite_version(), string_agg(x, ',') , hex(unhex('0a0b')), 'ABC' REGEXP '(?i)^ab', max(1, 5), \
                 count(*) FILTER (WHERE x > 'a') FROM (SELECT 'a' AS x UNION ALL SELECT 'b')",
                &[],
            )
            .unwrap();
        let version: String = f.get(0);
        eprintln!("SQLite {version}");
        assert_eq!(f.get::<_, String>(1), "a,b");
        assert_eq!(f.get::<_, String>(2), "0A0B");
        assert!(f.get::<_, bool>(3));
        assert_eq!(f.get::<_, i64>(4), 5);
        assert_eq!(f.get::<_, i64>(5), 1);
        // Las escrituras de la app quedan en la cola de sincronización (disparadores de captura).
        c.execute("INSERT INTO clases (id, nombre, descripcion) VALUES ($1, 'Z', 'x')", &[&Uuid::now_v7()]).unwrap();
        let n: i64 = c.query_one("SELECT count(*) FROM sync_salida WHERE tabla = 'clases'", &[]).unwrap().get(0);
        assert_eq!(n, 1);
    }

    /// Lo que hace la aplicación con los datos (ver, crear, editar, eliminar) queda en el archivo cifrado: sobrevive
    /// a cerrar y reabrir la base, y cada cambio queda en la cola de salida hacia el servidor central.
    #[test]
    fn crud_de_clientes_persiste_al_reabrir_y_se_encola_para_el_servidor() {
        use crate::db::catalogos::{create_cliente, delete_cliente, fetch_clientes, update_cliente};

        let dir = tempfile::tempdir().expect("tempdir");
        let ruta = dir.path().join("docupload.db");
        let llave = docu_local::sqlite::LlaveBase::new([9; 32]);
        bloquear(async {
            let base = docu_local::BaseLocal::abrir(&ruta, &llave, true).await.expect("abrir base");
            let mut con = base.escritura.acquire().await.expect("conexión");
            docu_local::esquema::aplicar_esquema(&mut con, &Uuid::now_v7()).await.expect("esquema");
            drop(con);
            base.cerrar().await;
        });
        let reabrir = || DbPool::abrir(&ruta, &llave, 2).expect("reabrir la base");
        let pendientes = |c: &mut Client, op: &str| -> i64 {
            c.query_one(
                "SELECT COUNT(*) FROM sync_salida WHERE tabla = 'clientes' AND op = $1 AND estado = 'PENDIENTE'",
                &[&op],
            )
            .unwrap()
            .get(0)
        };

        // Crear.
        let pool = reabrir();
        let creado = {
            let mut c = pool.get().unwrap();
            create_cliente(&mut c, "Constructora Prueba", "CDC980512AB3", "Constructora Prueba SA de CV", "Juan Pérez", "", "", "")
                .expect("crear cliente")
        };
        pool.cerrar(std::time::Duration::from_secs(5));

        // Ver tras reabrir y editar.
        let pool = reabrir();
        {
            let mut c = pool.get().unwrap();
            let lista = fetch_clientes(&mut c).expect("listar clientes");
            let visto = lista.iter().find(|x| x.id == creado.id).expect("el cliente creado sigue tras reabrir");
            assert_eq!(visto.nombre, "CONSTRUCTORA PRUEBA");
            assert_eq!(pendientes(&mut c, "INSERT"), 1, "el alta queda pendiente de subir");
            update_cliente(
                &mut c,
                &creado.id,
                "Constructora Prueba Editada",
                "Constructora Prueba SA de CV",
                "María López",
                "CDC980512AB3",
                "",
                "",
                "",
            )
            .expect("editar cliente");
        }
        pool.cerrar(std::time::Duration::from_secs(5));

        // La edición sobrevive a reabrir; eliminar.
        let pool = reabrir();
        {
            let mut c = pool.get().unwrap();
            let lista = fetch_clientes(&mut c).expect("listar clientes");
            let visto = lista.iter().find(|x| x.id == creado.id).expect("el cliente editado sigue tras reabrir");
            assert_eq!(visto.nombre, "CONSTRUCTORA PRUEBA EDITADA");
            assert!(pendientes(&mut c, "UPDATE") >= 1, "la edición queda pendiente de subir");
            delete_cliente(&mut c, &creado.id).expect("eliminar cliente");
        }
        pool.cerrar(std::time::Duration::from_secs(5));

        // La baja sobrevive a reabrir y también se encola.
        let pool = reabrir();
        {
            let mut c = pool.get().unwrap();
            let lista = fetch_clientes(&mut c).expect("listar clientes");
            assert!(lista.iter().all(|x| x.id != creado.id), "el cliente eliminado ya no aparece");
            assert_eq!(pendientes(&mut c, "DELETE"), 1, "la baja queda pendiente de subir");
        }
        pool.cerrar(std::time::Duration::from_secs(5));
    }
}
