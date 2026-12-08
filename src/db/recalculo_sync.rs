//! Recálculo de reportes tras bajar cédulas del otro equipo (9.2).
//!
//! La bajada de una sincronización anota en `sync_estado` los registros patronales cuyas cédulas cambiaron
//! ([`docu_local::sync::CLAVE_RP_POR_RECALCULAR`]). Cada equipo recalcula solo las revisiones propias o con
//! permiso vigente (las que no aparecen en `revisiones_bloqueadas`); las del otro analista se recalculan en
//! su equipo, porque ahí sí pueden escribirse.

use uuid::Uuid;

use crate::db::local::Client;
use crate::db::reporte_liquidaciones::sync_reportes_liquidaciones_for_revision;

/// Recalcula los reportes de las revisiones editables de los registros patronales pendientes.
///
/// La lista se lee y se borra en una transacción (lo que la sincronización agregue después se conserva).
/// Devuelve cuántas revisiones se recalcularon; las que fallan se registran y no detienen el resto.
pub fn recalcular_rp_pendientes(c: &mut Client) -> Result<usize, String> {
    let pendientes = leer_y_vaciar_pendientes(c)?;
    let mut recalculadas = 0;
    for rp in pendientes {
        let revisiones: Vec<Uuid> = c
            .query(
                "SELECT r.id FROM revisiones r WHERE r.id_registro_patronal = $1 \
                 AND NOT EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = r.id)",
                &[&rp],
            )
            .map_err(|e| format!("Recálculo: {}", crate::db::schema::format_pg_error(&e)))?
            .iter()
            .map(|f| f.get(0))
            .collect();
        for rev in revisiones {
            match sync_reportes_liquidaciones_for_revision(c, rev) {
                Ok(_) => recalculadas += 1,
                Err(e) => log::warn!("No se pudo recalcular la revisión {rev} tras la sincronización: {e}"),
            }
        }
    }
    Ok(recalculadas)
}

/// Lee los RP pendientes y borra la clave, en una sola transacción. Los UUID inválidos se ignoran.
fn leer_y_vaciar_pendientes(c: &mut Client) -> Result<Vec<Uuid>, String> {
    let clave = docu_local::sync::CLAVE_RP_POR_RECALCULAR;
    let mut tx = c.transaction().map_err(|e| format!("Recálculo: {}", crate::db::schema::format_pg_error(&e)))?;
    let valor: Option<String> = tx
        .query_opt("SELECT valor FROM sync_estado WHERE clave = $1", &[&clave])
        .map_err(|e| format!("Recálculo: {}", crate::db::schema::format_pg_error(&e)))?
        .and_then(|f| f.get::<_, Option<String>>(0));
    tx.execute("DELETE FROM sync_estado WHERE clave = $1", &[&clave])
        .map_err(|e| format!("Recálculo: {}", crate::db::schema::format_pg_error(&e)))?;
    tx.commit().map_err(|e| format!("Recálculo: {}", crate::db::schema::format_pg_error(&e)))?;

    let Some(json) = valor else { return Ok(Vec::new()) };
    let textos: Vec<String> = serde_json::from_str(&json).map_err(|e| format!("Recálculo: lista de registros patronales inválida: {e}"))?;
    Ok(textos.iter().filter_map(|t| Uuid::parse_str(t).ok()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::local::pruebas;
    use crate::db::permisos::registrar_analista_en_base;

    /// Cliente, registro patronal y dos revisiones: una del analista `a` y otra de `b`.
    fn datos(c: &mut Client) -> (Uuid, Uuid, Uuid, Uuid, Uuid) {
        let a: Uuid = c.query_one("INSERT INTO analistas (nombre) VALUES ('A') RETURNING id", &[]).unwrap().get(0);
        let b: Uuid = c.query_one("INSERT INTO analistas (nombre) VALUES ('B') RETURNING id", &[]).unwrap().get(0);
        let cliente: Uuid = c.query_one("INSERT INTO clientes (nombre) VALUES ('C') RETURNING id", &[]).unwrap().get(0);
        let rp: Uuid = c
            .query_one("INSERT INTO registros_patronales (id_cliente, registro) VALUES ($1, 'R1') RETURNING id", &[&cliente])
            .unwrap()
            .get(0);
        let rev_a: Uuid = c
            .query_one(
                "INSERT INTO revisiones (id_registro_patronal, nombre, id_analista_responsable) VALUES ($1, 'REV A', $2) RETURNING id",
                &[&rp, &a],
            )
            .unwrap()
            .get(0);
        let rev_b: Uuid = c
            .query_one(
                "INSERT INTO revisiones (id_registro_patronal, nombre, id_analista_responsable) VALUES ($1, 'REV B', $2) RETURNING id",
                &[&rp, &b],
            )
            .unwrap()
            .get(0);
        (a, rp, rev_a, rev_b, b)
    }

    fn poner_clave(c: &mut Client, valor: &str) {
        c.execute(
            "INSERT INTO sync_estado (clave, valor) VALUES ($1, $2) ON CONFLICT (clave) DO UPDATE SET valor = excluded.valor",
            &[&docu_local::sync::CLAVE_RP_POR_RECALCULAR, &valor],
        )
        .unwrap();
    }

    fn clave_existe(c: &mut Client) -> bool {
        c.query_opt("SELECT 1 FROM sync_estado WHERE clave = $1", &[&docu_local::sync::CLAVE_RP_POR_RECALCULAR])
            .unwrap()
            .is_some()
    }

    #[test]
    fn sin_clave_devuelve_cero() {
        let mut c = pruebas::conectar();
        assert_eq!(recalcular_rp_pendientes(&mut c).unwrap(), 0);
        assert!(!clave_existe(&mut c));
    }

    #[test]
    fn recalcula_solo_las_revisiones_editables_y_vacia_la_clave() {
        let mut c = pruebas::conectar();
        let (a, rp, _rev_a, _rev_b, _b) = datos(&mut c);
        registrar_analista_en_base(&mut *c, Some(a)).unwrap();
        poner_clave(&mut *c, &format!("[\"no-es-un-uuid\", \"{rp}\"]"));
        assert_eq!(recalcular_rp_pendientes(&mut *c).unwrap(), 1);
        assert!(!clave_existe(&mut *c));
        assert_eq!(recalcular_rp_pendientes(&mut *c).unwrap(), 0);
    }

    #[test]
    fn solo_uuid_invalidos_no_recalcula_nada() {
        let mut c = pruebas::conectar();
        let (a, _rp, _rev_a, _rev_b, _b) = datos(&mut c);
        registrar_analista_en_base(&mut *c, Some(a)).unwrap();
        poner_clave(&mut *c, "[\"basura\", \"123\"]");
        assert_eq!(recalcular_rp_pendientes(&mut *c).unwrap(), 0);
        assert!(!clave_existe(&mut *c));
    }
}
