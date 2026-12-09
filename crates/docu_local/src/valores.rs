//! Conversión de valores entre PostgreSQL (JSON de `to_jsonb`) y SQLite, guiada por el catálogo (7.3).
//!
//! | Tipo lógico | SQLite | JSON hacia el servidor |
//! |---|---|---|
//! | uuid | BLOB de 16 bytes | texto canónico con guiones |
//! | bool | INTEGER 0/1 | true/false |
//! | timestamptz | TEXT ISO-8601 UTC con microsegundos (`…Z`) | el mismo texto |
//! | date | TEXT `YYYY-MM-DD` | el mismo texto |
//! | json | TEXT | el JSON |

use serde_json::Value;
use sqlx::sqlite::SqliteArguments;
use sqlx::Arguments;

use crate::esquema::{Columna, Tabla, TipoColumna};
use crate::{Error, Resultado};

/// Valor listo para enlazar en SQLite.
#[derive(Debug, Clone, PartialEq)]
pub enum ValorSql {
    Nulo,
    Blob(Vec<u8>),
    Texto(String),
    Entero(i64),
    Real(f64),
}

impl ValorSql {
    pub fn enlazar(self, args: &mut SqliteArguments) -> Resultado<()> {
        let r = match self {
            ValorSql::Nulo => args.add(Option::<String>::None),
            ValorSql::Blob(b) => args.add(b),
            ValorSql::Texto(t) => args.add(t),
            ValorSql::Entero(i) => args.add(i),
            ValorSql::Real(f) => args.add(f),
        };
        r.map_err(|e| Error::otro(format!("no se pudo enlazar un valor: {e}")))
    }
}

/// Normaliza un instante a UTC con microsegundos.
pub fn normalizar_instante(s: &str) -> String {
    if let Ok(d) = chrono::DateTime::parse_from_rfc3339(s) {
        return d.with_timezone(&chrono::Utc).format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string();
    }
    // Formato de PostgreSQL con espacio en lugar de "T".
    chrono::DateTime::parse_from_rfc3339(&s.replacen(' ', "T", 1))
        .map(|d| d.with_timezone(&chrono::Utc).format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string())
        .unwrap_or_else(|_| s.to_string())
}

/// Valor de PostgreSQL (JSON) → SQLite.
pub fn desde_pg(c: &Columna, v: Option<&Value>) -> Resultado<ValorSql> {
    let v = match v {
        None | Some(Value::Null) => return Ok(ValorSql::Nulo),
        Some(v) => v,
    };
    let texto = || match v {
        Value::String(s) => s.clone(),
        otro => otro.to_string(),
    };
    Ok(match c.tipo {
        TipoColumna::Uuid => {
            let u = uuid::Uuid::parse_str(&texto()).map_err(|e| Error::otro(format!("{}: UUID inválido: {e}", c.nombre)))?;
            ValorSql::Blob(u.as_bytes().to_vec())
        }
        // Igual que el cast bpchar → text de PostgreSQL: se quitan solo los espacios finales del relleno.
        TipoColumna::Text if c.es_caracter_fijo() => ValorSql::Texto(texto().trim_end_matches(' ').to_string()),
        TipoColumna::Text | TipoColumna::Date => ValorSql::Texto(texto()),
        TipoColumna::Timestamptz => ValorSql::Texto(normalizar_instante(&texto())),
        TipoColumna::Int => match v {
            Value::Number(n) => ValorSql::Entero(n.as_i64().ok_or_else(|| Error::otro(format!("{}: entero fuera de rango", c.nombre)))?),
            Value::Bool(b) => ValorSql::Entero(*b as i64),
            _ => ValorSql::Entero(texto().parse().map_err(|_| Error::otro(format!("{}: entero inválido", c.nombre)))?),
        },
        TipoColumna::Real => match v {
            Value::Number(n) => ValorSql::Real(n.as_f64().unwrap_or(0.0)),
            _ => ValorSql::Real(texto().parse().map_err(|_| Error::otro(format!("{}: número inválido", c.nombre)))?),
        },
        TipoColumna::Bool => ValorSql::Entero(match v {
            Value::Bool(b) => *b as i64,
            Value::Number(n) => (n.as_i64().unwrap_or(0) != 0) as i64,
            Value::String(s) => matches!(s.as_str(), "t" | "true" | "1") as i64,
            _ => 0,
        }),
        TipoColumna::Json => ValorSql::Texto(match v {
            Value::String(s) => s.clone(),
            otro => otro.to_string(),
        }),
    })
}

/// Valor capturado por los disparadores locales (uuid en hex, bool 0/1) → JSON para el servidor.
pub fn hacia_pg(c: &Columna, v: &Value) -> Value {
    match (c.tipo, v) {
        (_, Value::Null) => Value::Null,
        (TipoColumna::Uuid, Value::String(s)) if s.is_empty() => Value::Null,
        (TipoColumna::Uuid, Value::String(s)) => uuid::Uuid::parse_str(s)
            .map(|u| Value::String(u.hyphenated().to_string()))
            .unwrap_or_else(|_| v.clone()),
        (TipoColumna::Bool, Value::Number(n)) => Value::Bool(n.as_i64().unwrap_or(0) != 0),
        (TipoColumna::Json, Value::String(s)) => serde_json::from_str(s).unwrap_or_else(|_| v.clone()),
        _ => v.clone(),
    }
}

/// Normaliza el objeto `campos` de una entrada de `sync_salida` para enviarlo al servidor.
pub fn campos_hacia_pg(t: &Tabla, campos: &Value) -> Value {
    match campos {
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, v)| {
                    let nv = t.columna(k).map(|c| hacia_pg(c, v)).unwrap_or_else(|| v.clone());
                    (k.clone(), nv)
                })
                .collect(),
        ),
        otro => otro.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::esquema::catalogo;

    #[test]
    fn convierte_tipos() {
        let t = catalogo().tabla("analistas").unwrap();
        let id = t.columna("id").unwrap();
        let u = uuid::Uuid::now_v7();
        assert_eq!(desde_pg(id, Some(&Value::String(u.to_string()))).unwrap(), ValorSql::Blob(u.as_bytes().to_vec()));
        assert_eq!(hacia_pg(id, &Value::String(u.simple().to_string())), Value::String(u.to_string()));
        let activo = t.columna("activo").unwrap();
        assert_eq!(desde_pg(activo, Some(&Value::Bool(true))).unwrap(), ValorSql::Entero(1));
        assert_eq!(hacia_pg(activo, &serde_json::json!(0)), Value::Bool(false));
        let ins = t.columna("inserted_at").unwrap();
        assert_eq!(
            desde_pg(ins, Some(&Value::String("2026-12-07T16:02:18.5-06:00".into()))).unwrap(),
            ValorSql::Texto("2026-12-07T22:02:18.500000Z".into())
        );
        assert_eq!(desde_pg(ins, None).unwrap(), ValorSql::Nulo);
    }

    #[test]
    fn caracteres_fijos_pierden_el_relleno() {
        let t = catalogo().tabla("clientes").unwrap();
        let rfc = t.columna("rfc").unwrap();
        assert_eq!(desde_pg(rfc, Some(&Value::String("CPR010101AAA ".into()))).unwrap(), ValorSql::Texto("CPR010101AAA".into()));
        // Varchar: el espacio final es un dato y se conserva.
        let nombre = t.columna("nombre").unwrap();
        assert_eq!(desde_pg(nombre, Some(&Value::String("ABC ".into()))).unwrap(), ValorSql::Texto("ABC ".into()));
    }
}
