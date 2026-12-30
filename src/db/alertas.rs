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

/// Campos internos que no aportan información al usuario.
const CAMPOS_TECNICOS: &[&str] = &["id", "created_at", "inserted_at", "updated_at"];

/// Condición SQL (alias `a`) que excluye ruido técnico: fusiones de la tabla `analistas` y
/// conflictos donde `campos` tiene al menos un elemento y todos son técnicos. Un `detalle` nulo o
/// inválido no se excluye. Usa `CASE` anidados porque SQLite no garantiza el orden de un `AND`.
const FILTRO_ALERTAS_VISIBLES: &str = "CASE \
    WHEN json_valid(a.detalle) = 1 THEN \
        CASE \
            WHEN a.tipo = 'FUSION_AUTOMATICA' THEN \
                CASE WHEN json_extract(a.detalle, '$.tabla') = 'analistas' THEN 0 ELSE 1 END \
            WHEN a.tipo = 'CONFLICTO_CAMPO' THEN \
                CASE WHEN json_type(a.detalle, '$.campos') = 'array' THEN \
                    CASE WHEN json_array_length(a.detalle, '$.campos') > 0 THEN \
                        CASE WHEN NOT EXISTS ( \
                            SELECT 1 FROM json_each(a.detalle, '$.campos') AS je \
                             WHERE COALESCE( \
                                 CASE WHEN je.type = 'object' THEN json_extract(je.value, '$.campo') END, \
                                 '' \
                             ) NOT IN ('id', 'created_at', 'inserted_at', 'updated_at') \
                        ) THEN 0 ELSE 1 END \
                    ELSE 1 END \
                ELSE 1 END \
            ELSE 1 \
        END \
    ELSE 1 \
END = 1";

/// Convierte el JSON de `detalle` a texto: una línea de contexto (si hay) y una línea por campo
/// no técnico ("• campo: antes → después", o "• campo: tu valor X; quedó Y" en conflictos).
/// `None` si el JSON es inválido o no tiene nada útil.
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
            if CAMPOS_TECNICOS.contains(&nombre) {
                continue;
            }
            let tuyo = campo.get("tuyo");
            let vigente = campo.get("vigente");
            if tuyo.is_some() || vigente.is_some() {
                lineas.push(format!(
                    "• {nombre}: tu valor {}; quedó {}",
                    texto_valor(tuyo),
                    texto_valor(vigente)
                ));
                continue;
            }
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
    let mut sql = format!(
        "SELECT a.id, a.tipo, a.resumen, a.detalle, au.nombre, rev.nombre, a.id_revision, a.inserted_at, a.leida \
           FROM alertas a \
           LEFT JOIN analistas au ON au.id = a.id_analista_autor \
           LEFT JOIN revisiones rev ON rev.id = a.id_revision \
          WHERE a.id_analista_destino = $1 AND ({FILTRO_ALERTAS_VISIBLES})"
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
    let sql = format!(
        "SELECT COUNT(*) FROM alertas a \
          WHERE a.id_analista_destino = $1 AND a.leida = 0 AND ({FILTRO_ALERTAS_VISIBLES})"
    );
    let fila = c
        .query_one(sql.as_str(), &[&analista])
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

    #[test]
    fn texto_detalle_conflictos_y_campos_tecnicos() {
        let conflicto = r#"{"tabla":"registros_obras","id":"x",
            "campos":[{"campo":"dias","tuyo":30,"vigente":31,"perdio":true}]}"#;
        assert_eq!(
            texto_detalle(conflicto).as_deref(),
            Some("• dias: tu valor 30; quedó 31")
        );

        let vigente_nulo = r#"{"tabla":"registros_obras","id":"x",
            "campos":[{"campo":"nota","tuyo":"texto","vigente":null,"perdio":true}]}"#;
        assert_eq!(
            texto_detalle(vigente_nulo).as_deref(),
            Some("• nota: tu valor texto; quedó (vacío)")
        );

        let solo_tecnicos = r#"{"tabla":"registros_obras","id":"x",
            "campos":[{"campo":"id","tuyo":"1","vigente":"2","perdio":true},
                      {"campo":"created_at","antes":"2025-01-01","despues":"2025-01-02"},
                      {"campo":"inserted_at","tuyo":"2025-01-01","vigente":"2025-01-02","perdio":true},
                      {"campo":"updated_at","antes":"2025-01-01","despues":"2025-01-02"}]}"#;
        assert_eq!(texto_detalle(solo_tecnicos), None);

        let mezcla = r#"{"tabla":"registros_obras","id":"x",
            "campos":[{"campo":"created_at","tuyo":"2025-01-01","vigente":"2025-01-02","perdio":true},
                      {"campo":"updated_at","tuyo":"2025-01-01","vigente":"2025-01-03","perdio":true},
                      {"campo":"dias","tuyo":30,"vigente":31,"perdio":true}]}"#;
        assert_eq!(
            texto_detalle(mezcla).as_deref(),
            Some("• dias: tu valor 30; quedó 31")
        );
    }

    #[test]
    fn listar_y_contar_filtran_ruido_tecnico() {
        let mut c = conectar();
        let a = analista(&mut c, "ANALISTA PRUEBA");

        let insertar = |c: &mut crate::db::local::Client, tipo: &str, resumen: &str, detalle: &str| -> Uuid {
            c.query_one(
                "INSERT INTO alertas (tipo, id_analista_destino, resumen, detalle) \
                 VALUES ($1, $2, $3, $4) RETURNING id",
                &[&tipo, &a, &resumen, &detalle],
            )
            .unwrap()
            .get(0)
        };

        let fusion_analistas = insertar(
            &mut c,
            "FUSION_AUTOMATICA",
            "Fusión analistas",
            r#"{"tabla":"analistas","campos":[{"campo":"nombre","antes":"A","despues":"B"}]}"#,
        );
        let fusion_clientes = insertar(
            &mut c,
            "FUSION_AUTOMATICA",
            "Fusión clientes",
            r#"{"tabla":"clientes","campos":[{"campo":"nombre","antes":"X","despues":"Y"}]}"#,
        );
        let conflicto_solo_tecnico = insertar(
            &mut c,
            "CONFLICTO_CAMPO",
            "Conflicto solo técnico",
            r#"{"tabla":"registros_obras","campos":[{"campo":"created_at","tuyo":"2025-01-01","vigente":"2025-01-02","perdio":true}]}"#,
        );
        let conflicto_mixto = insertar(
            &mut c,
            "CONFLICTO_CAMPO",
            "Conflicto mixto",
            r#"{"tabla":"registros_obras","campos":[{"campo":"created_at","tuyo":"2025-01-01","vigente":"2025-01-02","perdio":true},{"campo":"dias","tuyo":30,"vigente":31,"perdio":true}]}"#,
        );
        let detalle_nulo: Uuid = c
            .query_one(
                "INSERT INTO alertas (tipo, id_analista_destino, resumen) \
                 VALUES ('CONFLICTO_CAMPO', $1, 'Sin detalle') RETURNING id",
                &[&a],
            )
            .unwrap()
            .get(0);
        let detalle_raro = insertar(
            &mut c,
            "CONFLICTO_CAMPO",
            "Detalle con otra forma",
            r#"{"tabla":"registros_obras","campos":"forma inesperada"}"#,
        );
        let cambio_ajeno = insertar(
            &mut c,
            "CAMBIO_AJENO",
            "Cambio ajeno",
            r#"{"tabla":"analistas","campos":[{"campo":"created_at","antes":"1","despues":"2"}]}"#,
        );

        let visibles = listar(&mut *c, a, false, None).unwrap();
        let solo_no_leidas = listar(&mut *c, a, true, None).unwrap();
        let total_no_leidas = contar_no_leidas(&mut *c, a).unwrap();

        assert_eq!(visibles.len(), 5);
        assert_eq!(solo_no_leidas.len(), 5);
        assert_eq!(total_no_leidas, visibles.len() as i64);

        let ids: Vec<Uuid> = visibles.iter().map(|al| al.id).collect();
        assert!(!ids.contains(&fusion_analistas), "fusión de analistas debe ocultarse");
        assert!(!ids.contains(&conflicto_solo_tecnico), "conflicto solo created_at debe ocultarse");
        assert!(ids.contains(&fusion_clientes), "fusión de clientes debe mostrarse");
        assert!(ids.contains(&conflicto_mixto), "conflicto con campo real debe mostrarse");
        assert!(ids.contains(&detalle_nulo), "detalle NULL debe mostrarse");
        assert!(ids.contains(&detalle_raro), "detalle con otra forma debe mostrarse");
        assert!(ids.contains(&cambio_ajeno), "CAMBIO_AJENO debe mostrarse");

        let mixto = visibles.iter().find(|al| al.id == conflicto_mixto).unwrap();
        assert_eq!(mixto.detalle.as_deref(), Some("• dias: tu valor 30; quedó 31"));
        assert!(visibles.iter().find(|al| al.id == detalle_nulo).unwrap().detalle.is_none());
        assert!(visibles.iter().find(|al| al.id == detalle_raro).unwrap().detalle.is_none());
    }
}
