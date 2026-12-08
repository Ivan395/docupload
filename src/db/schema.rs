use crate::db::local::Client;

/// Extrae y formatea el detalle completo de un error de PostgreSQL (`PgDatabaseError`:
/// código SQLSTATE, mensaje real, detalle, sugerencia, tabla, columna, restricción y ubicación),
/// evitando que se oculte detrás de un `"db error"` genérico.
pub fn format_pg_error(err: &crate::db::local::Error) -> String {
    if let Some(db_err) = err.as_db_error() {
        let mut parts = Vec::new();
        parts.push(format!(
            "[{}] {}",
            db_err.code().code(),
            db_err.message()
        ));
        if let Some(detail) = db_err.detail() {
            if !detail.trim().is_empty() {
                parts.push(format!("Detalle: {}", detail.trim()));
            }
        }
        if let Some(hint) = db_err.hint() {
            if !hint.trim().is_empty() {
                parts.push(format!("Sugerencia: {}", hint.trim()));
            }
        }
        if let Some(table) = db_err.table() {
            parts.push(format!("Tabla: {}", table));
        }
        if let Some(column) = db_err.column() {
            parts.push(format!("Columna: {}", column));
        }
        if let Some(constraint) = db_err.constraint() {
            parts.push(format!("Restricción: {}", constraint));
        }
        if let Some(where_) = db_err.where_() {
            if !where_.trim().is_empty() {
                parts.push(format!("Contexto SQL: {}", where_.trim()));
            }
        }
        parts.join(" | ")
    } else {
        format!("{}", err)
    }
}

/// Extrae y formatea el detalle de un error genérico que puede contener un `crate::db::local::Error`.
pub fn format_boxed_pg_error(err: &(dyn std::error::Error + 'static)) -> String {
    if let Some(pg_err) = err.downcast_ref::<crate::db::local::Error>() {
        format_pg_error(pg_err)
    } else {
        format!("{}", err)
    }
}

/// Versión mínima del esquema local que entiende esta versión de la app.
const VERSION_ESQUEMA_MINIMA: i64 = 1;

/// Restricciones de integridad de la Fase 1 que deben existir en la base local como índices únicos.
/// (El CHECK `chk_liquidaciones_mes_periodo_int` no se copia a SQLite: lo valida el servidor, ver 7.3.)
const RESTRICCIONES_FASE1: [&str; 3] = ["uq_empleados_cliente_nss", "uq_liquidaciones_rp_emp_periodo", "uq_rl_rev_emp_periodo"];

/// Verifica la base local y completa los datos derivados (RFC y CURP de empleados).
///
/// El esquema ya no se crea aquí: lo crea `docu_local::esquema` al hidratar la base (D36) y el del servidor se
/// administra con `scripts/servidor`. Una base sin esquema o de una versión más nueva se rechaza.
pub fn ensure_schema(client: &mut Client) -> Result<(), crate::db::local::Error> {
    let version: i64 = client.query_one("PRAGMA user_version", &[])?.get(0);
    if version < VERSION_ESQUEMA_MINIMA {
        return Err(crate::db::local::Error::nuevo(
            "La base local no tiene esquema: se crea al sincronizar con el servidor central por primera vez.",
        ));
    }
    if version > docu_local::esquema::VERSION_ESQUEMA {
        return Err(crate::db::local::Error::nuevo(format!(
            "La base local es de una versión más nueva del programa (esquema {version}). Actualiza la aplicación."
        )));
    }
    backfill_empleados_rfc_sat(client)?;
    backfill_empleados_curp_renapo(client)?;
    match restricciones_fase1_pendientes(client) {
        Ok(p) if !p.is_empty() => log::warn!("Faltan índices de integridad en la base local: {}", p.join(", ")),
        Ok(_) => {}
        Err(e) => log::warn!("No se pudieron revisar los índices de integridad: {}", format_pg_error(&e)),
    }
    log::info!("Esquema de la base local verificado (versión {version}).");
    Ok(())
}

/// Genera y actualiza el RFC oficial del SAT para todos los empleados que lo tengan vacío o incompleto.
/// Trata de generarlo con los datos que se tienen; en caso de no poder, asigna el RFC genérico ("XAXX010101000") aceptado por el SUA.
pub fn backfill_empleados_rfc_sat(client: &mut Client) -> Result<usize, crate::db::local::Error> {
    let emp_rows = client.query(
        "SELECT id, nombre, curp, nss, rfc FROM empleados WHERE (rfc IS NULL OR TRIM(rfc) = '' OR TRIM(rfc) = 'XAXX010101000' OR LENGTH(TRIM(rfc)) < 13)",
        &[],
    )?;

    if emp_rows.is_empty() {
        return Ok(0);
    }

    let mut tx = client.transaction()?;
    let update_stmt = tx.prepare("UPDATE empleados SET rfc = $1 WHERE id = $2")?;
    let fallback_stmt = tx.prepare(
        "UPDATE empleados SET rfc = 'XAXX010101000' WHERE id = $1 AND (rfc IS NULL OR TRIM(rfc) = '' OR LENGTH(TRIM(rfc)) < 13)",
    )?;

    let mut count = 0;
    for r in emp_rows {
        let id: uuid::Uuid = r.get(0);
        let nom: Option<String> = r.get(1);
        let curp: Option<String> = r.get(2);
        let nss: Option<String> = r.get(3);
        let rfc_actual: Option<String> = r.get(4);

        if let Some(ref n) = nom {
            let clean = n.trim();
            if !clean.is_empty() && !clean.eq_ignore_ascii_case("NONE") && clean.chars().any(|c| c.is_alphabetic()) {
                let nuevo_rfc = crate::cedulas::rfc_sat::calcular_rfc_sat(
                    clean,
                    curp.as_deref(),
                    nss.as_deref(),
                );
                let target_rfc = if nuevo_rfc.len() == 13 && nuevo_rfc != "0000000000000" {
                    nuevo_rfc
                } else {
                    "XAXX010101000".to_string()
                };
                if rfc_actual.as_deref() != Some(&target_rfc) {
                    let _ = tx.execute(&update_stmt, &[&target_rfc, &id])?;
                    count += 1;
                }
                continue;
            }
        }
        // En caso de no poder, asegurar que aparezca el RFC genérico aceptado por el SUA
        let _ = tx.execute(&fallback_stmt, &[&id])?;
    }
    tx.commit()?;
    if count > 0 {
        log::info!("Se procesaron {} RFCs para empleados.", count);
    }
    Ok(count)
}

/// Genera y actualiza la CURP oficial de RENAPO para todos los empleados que la tengan vacía o incompleta,
/// sólo si se cuenta con nombre y datos suficientes para determinarla. Si no se puede determinar, la deja en blanco (NULL).
pub fn backfill_empleados_curp_renapo(client: &mut Client) -> Result<usize, crate::db::local::Error> {
    let emp_rows = client.query(
        "SELECT id, nombre, rfc, nss FROM empleados WHERE (curp IS NULL OR TRIM(curp) = '' OR TRIM(curp) = 'XAXX010101000' OR LENGTH(TRIM(curp)) < 18)",
        &[],
    )?;

    if emp_rows.is_empty() {
        return Ok(0);
    }

    let mut tx = client.transaction()?;
    let update_stmt = tx.prepare("UPDATE empleados SET curp = $1 WHERE id = $2")?;
    let fallback_stmt = tx.prepare(
        "UPDATE empleados SET curp = NULL WHERE id = $1 AND (TRIM(curp) = 'XAXX010101000' OR LENGTH(TRIM(curp)) < 18)",
    )?;

    let mut count = 0;
    for r in emp_rows {
        let id: uuid::Uuid = r.get(0);
        let nom: Option<String> = r.get(1);
        let rfc: Option<String> = r.get(2);
        let nss: Option<String> = r.get(3);

        if let Some(ref n) = nom {
            let clean = n.trim();
            if !clean.is_empty() && !clean.eq_ignore_ascii_case("NONE") && clean.chars().any(|c| c.is_alphabetic()) {
                let nueva_curp = crate::cedulas::curp_renapo::calcular_curp_oficial(
                    clean,
                    rfc.as_deref(),
                    nss.as_deref(),
                    None,
                    None,
                );
                if !nueva_curp.is_empty() && crate::cedulas::curp_renapo::validar_curp_formato(&nueva_curp) {
                    let _ = tx.execute(&update_stmt, &[&nueva_curp, &id])?;
                    count += 1;
                    continue;
                }
            }
        }
        // Si no se puede determinar con los datos del empleado, dejar en blanco (NULL)
        let _ = tx.execute(&fallback_stmt, &[&id])?;
    }
    tx.commit()?;
    if count > 0 {
        log::info!("Se actualizaron {} CURPs oficiales de RENAPO para empleados.", count);
    }
    Ok(count)
}

/// Devuelve los nombres de las restricciones de integridad de la Fase 1 que no existen en la base local.
/// Genérica sobre `Client` o `Transaction` para poder verificarse dentro de la depuración.
pub fn restricciones_fase1_pendientes<C: crate::db::local::GenericClient>(
    client: &mut C,
) -> Result<Vec<&'static str>, crate::db::local::Error> {
    let mut pendientes = Vec::new();
    for nombre in RESTRICCIONES_FASE1 {
        let existe: bool = client
            .query_one("SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = $1)", &[&nombre])?
            .get(0);
        if !existe {
            pendientes.push(nombre);
        }
    }
    Ok(pendientes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn esquema_local_verificado_y_con_restricciones() {
        let mut c = crate::db::local::pruebas::conectar();
        ensure_schema(&mut c).expect("ensure_schema");
        assert!(restricciones_fase1_pendientes(&mut *c).unwrap().is_empty());
    }
}
