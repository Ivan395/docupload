//! Alertas del servidor para el analista (9.5).
//!
//! Son avisos dirigidos a un analista (por ejemplo, cambios que otro analista hizo en una revisión
//! suya). Se guardan en la base local y se muestran con el contexto legible que trae `detalle`
//! (JSON con el contexto y los campos cambiados; ver `texto_detalle`).

use serde_json::Value;
use uuid::Uuid;

use crate::db::local::GenericClient;
use crate::db::schema::format_pg_error;

/// Alerta lista para mostrarse.
#[derive(Debug, Clone, PartialEq)]
pub struct AlertaInfo {
    pub id: Uuid,
    pub tipo: String,
    pub resumen: String,
    /// Detalle en texto legible (ver `texto_detalle`).
    pub detalle: Option<String>,
    pub autor: Option<String>,
    pub revision: Option<String>,
    pub id_revision: Option<Uuid>,
    pub fecha: String,
    pub leida: bool,
}

/// Convierte el JSON de `detalle` a texto: una línea de contexto (si hay) y una línea por campo
/// ("• campo: antes → después"). `None` si el JSON es inválido o no tiene nada útil.
pub fn texto_detalle(json: &str) -> Option<String> {
    let v: Value = serde_json::from_str(json).ok()?;
    let objeto = v.as_object()?;

    let mut lineas: Vec<String> = Vec::new();
    if let Some(contexto) = objeto.get("contexto").and_then(Value::as_str).map(str::trim) {
        if !contexto.is_empty() {
            lineas.push(contexto.to_string());
        }
    }
    if let Some(campos) = objeto.get("campos").and_then(Value::as_array) {
        for campo in campos {
            let nombre = campo.get("campo").and_then(Value::as_str).unwrap_or("campo");
            let antes = texto_valor(campo.get("antes"));
            let despues = texto_valor(campo.get("despues"));
            let perdio = campo.get("perdio").and_then(Value::as_bool).unwrap_or(false);
            let mut linea = format!("• {nombre}: {antes} → {despues}");
            if perdio {
                linea.push_str(" (se perdió tu valor)");
            }
            lineas.push(linea);
        }
    }
    if lineas.is_empty() {
        None
    } else {
        Some(lineas.join("\n"))
    }
}

/// Valor de un campo para mostrar: nulos y cadenas vacías como "(vacío)".
fn texto_valor(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "(vacío)".to_string(),
        Some(Value::String(s)) if s.trim().is_empty() => "(vacío)".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(otro) => otro.to_string(),
    }
}

/// Alertas del analista, las más recientes primero (máximo 300).
/// `solo_no_leidas` filtra las no leídas; `id_revision` filtra por revisión.
pub fn listar<C: GenericClient>(
    c: &mut C,
    analista: Uuid,
    solo_no_leidas: bool,
    id_revision: Option<Uuid>,
) -> Result<Vec<AlertaInfo>, String> {
    let mut sql = String::from(
        "SELECT a.id, a.tipo, a.resumen, a.detalle, au.nombre, rev.nombre, a.id_revision, a.inserted_at, a.leida \
           FROM alertas a \
           LEFT JOIN analistas au ON au.id = a.id_analista_autor \
           LEFT JOIN revisiones rev ON rev.id = a.id_revision \
          WHERE a.id_analista_destino = $1",
    );
    if solo_no_leidas {
        sql.push_str(" AND a.leida = 0");
    }
    let mut params: Vec<&(dyn crate::db::local::ToSql + Sync)> = vec![&analista];
    if let Some(r) = &id_revision {
        params.push(r);
        sql.push_str(" AND a.id_revision = $2");
    }
    sql.push_str(" ORDER BY a.inserted_at DESC LIMIT 300");

    let filas = c
        .query(sql.as_str(), &params)
        .map_err(|e| format!("listar alertas: {}", format_pg_error(&e)))?;
    Ok(filas
        .iter()
        .map(|r| {
            let detalle: Option<String> = r.get(3);
            AlertaInfo {
                id: r.get(0),
                tipo: r.get(1),
                resumen: r.get(2),
                detalle: detalle.as_deref().and_then(texto_detalle),
                autor: r.get(4),
                revision: r.get(5),
                id_revision: r.get(6),
                fecha: r.get(7),
                leida: r.get(8),
            }
        })
        .collect())
}

/// Número de alertas no leídas del analista.
pub fn contar_no_leidas<C: GenericClient>(c: &mut C, analista: Uuid) -> Result<i64, String> {
    let fila = c
        .query_one(
            "SELECT COUNT(*) FROM alertas WHERE id_analista_destino = $1 AND leida = 0",
            &[&analista],
        )
        .map_err(|e| format!("contar alertas: {}", format_pg_error(&e)))?;
    Ok(fila.get(0))
}

/// Marca una alerta como leída. Falla si la alerta no es del analista.
pub fn marcar_leida<C: GenericClient>(c: &mut C, id: Uuid, analista: Uuid) -> Result<(), String> {
    let n = c
        .execute(
            "UPDATE alertas SET leida = 1, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now') \
              WHERE id = $1 AND id_analista_destino = $2",
            &[&id, &analista],
        )
        .map_err(|e| format!("marcar alerta: {}", format_pg_error(&e)))?;
    if n == 0 {
        return Err("La alerta no existe o no es tuya.".to_string());
    }
    Ok(())
}

/// Marca como leídas las alertas no leídas del analista (de una revisión, si se indica).
/// Devuelve cuántas se marcaron.
pub fn marcar_todas_leidas<C: GenericClient>(
    c: &mut C,
    analista: Uuid,
    id_revision: Option<Uuid>,
) -> Result<u64, String> {
    let mut sql = String::from(
        "UPDATE alertas SET leida = 1, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now') \
          WHERE id_analista_destino = $1 AND leida = 0",
    );
    let mut params: Vec<&(dyn crate::db::local::ToSql + Sync)> = vec![&analista];
    if let Some(r) = &id_revision {
        params.push(r);
        sql.push_str(" AND id_revision = $2");
    }
    c.execute(sql.as_str(), &params)
        .map_err(|e| format!("marcar alertas: {}", format_pg_error(&e)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::local::pruebas::conectar;

    #[test]
    fn texto_detalle_con_contexto_y_campos() {
        let json = r#"{"tabla":"registros_obras","id":"x","contexto":"PEREZ JUAN (NSS 1) - MAYO 2025",
            "campos":[{"campo":"dias","antes":30,"despues":31,"perdio":false},
                      {"campo":"nota","antes":"algo","despues":null,"perdio":true},
                      {"campo":"fecha","antes":"","despues":"2025-01-01","perdio":false}]}"#;
        let t = texto_detalle(json).unwrap();
        let lineas: Vec<&str> = t.lines().collect();
        assert_eq!(lineas[0], "PEREZ JUAN (NSS 1) - MAYO 2025");
        assert_eq!(lineas[1], "• dias: 30 → 31");
        assert_eq!(lineas[2], "• nota: algo → (vacío) (se perdió tu valor)");
        assert_eq!(lineas[3], "• fecha: (vacío) → 2025-01-01");
    }

    #[test]
    fn texto_detalle_sin_nada_util_o_invalido() {
        assert_eq!(texto_detalle("no es json"), None);
        assert_eq!(texto_detalle("null"), None);
        assert_eq!(texto_detalle(r#"{"contexto":"  ","campos":[]}"#), None);
        assert_eq!(texto_detalle("{}"), None);
        assert_eq!(
            texto_detalle(r#"{"campos":[{"campo":"x","antes":null,"despues":null}]}"#).as_deref(),
            Some("• x: (vacío) → (vacío)")
        );
    }

    fn analista(c: &mut crate::db::local::Client, nombre: &str) -> Uuid {
        c.query_one(&format!("INSERT INTO analistas (nombre) VALUES ('{nombre}') RETURNING id"), &[])
            .unwrap()
            .get(0)
    }

    #[test]
    fn listar_contar_y_marcar() {
        let mut c = conectar();
        let a = analista(&mut c, "AL A");
        let b = analista(&mut c, "AL B");
        let cliente: Uuid = c
            .query_one("INSERT INTO clientes (nombre) VALUES ('CL') RETURNING id", &[])
            .unwrap()
            .get(0);
        let rp: Uuid = c
            .query_one("INSERT INTO registros_patronales (id_cliente, registro) VALUES ($1, 'R1') RETURNING id", &[&cliente])
            .unwrap()
            .get(0);
        let rev: Uuid = c
            .query_one(
                "INSERT INTO revisiones (id_registro_patronal, nombre) VALUES ($1, 'REV ALERTAS') RETURNING id",
                &[&rp],
            )
            .unwrap()
            .get(0);
        let detalle = r#"{"contexto":"PEREZ","campos":[{"campo":"dias","antes":1,"despues":2,"perdio":false}]}"#;
        let a1: Uuid = c
            .query_one(
                "INSERT INTO alertas (tipo, id_analista_destino, id_analista_autor, id_revision, resumen, detalle) \
                 VALUES ('CAMBIO', $1, $2, $3, 'Cambiaron un dato', $4) RETURNING id",
                &[&a, &b, &rev, &detalle],
            )
            .unwrap()
            .get(0);
        c.execute(
            "INSERT INTO alertas (tipo, id_analista_destino, resumen) VALUES ('AVISO', $1, 'Otro aviso')",
            &[&a],
        )
        .unwrap();
        c.execute(
            "INSERT INTO alertas (tipo, id_analista_destino, resumen) VALUES ('AVISO', $1, 'Para B')",
            &[&b],
        )
        .unwrap();

        let todas = listar(&mut *c, a, false, None).unwrap();
        assert_eq!(todas.len(), 2);
        let con_rev = todas.iter().find(|x| x.id == a1).unwrap();
        assert_eq!(con_rev.autor.as_deref(), Some("AL B"));
        assert_eq!(con_rev.revision.as_deref(), Some("REV ALERTAS"));
        assert_eq!(con_rev.id_revision, Some(rev));
        assert_eq!(con_rev.detalle.as_deref(), Some("PEREZ\n• dias: 1 → 2"));
        assert!(!con_rev.leida);
        assert_eq!(contar_no_leidas(&mut *c, a).unwrap(), 2);
        assert_eq!(listar(&mut *c, a, false, Some(rev)).unwrap().len(), 1);

        assert!(marcar_leida(&mut *c, a1, b).is_err(), "solo el destino marca como leída");
        marcar_leida(&mut *c, a1, a).unwrap();
        assert_eq!(contar_no_leidas(&mut *c, a).unwrap(), 1);
        assert_eq!(listar(&mut *c, a, true, None).unwrap().len(), 1);
        assert!(listar(&mut *c, a, false, None).unwrap().iter().any(|x| x.id == a1 && x.leida));

        assert_eq!(marcar_todas_leidas(&mut *c, a, None).unwrap(), 1);
        assert_eq!(contar_no_leidas(&mut *c, a).unwrap(), 0);
        assert_eq!(contar_no_leidas(&mut *c, b).unwrap(), 1, "las de B no cambian");
    }
}
