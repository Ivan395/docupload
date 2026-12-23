//! Bitácora de ediciones del Reporte de Liquidaciones.
//!
//! Cada acción del analista se registra como un lote: al abrirlo se guarda una foto JSON
//! "antes" por reporte afectado y al cerrarlo se recalcula el prorrateo canónico, se marca
//! `editado_usuario` y se guarda la foto "despues". Todas las operaciones usan el cliente
//! recibido, por lo que se ejecutan dentro de la transacción del llamador.

use std::collections::HashMap;

use crate::db::local::GenericClient;
use uuid::Uuid;

use crate::db::analistas;
use crate::db::prorrateo::recalcular_prorrateo_tx;
use crate::db::schema::format_pg_error;

/// Acciones registradas en la bitácora.
pub const ACCION_DIAS: &str = "DIAS";
pub const ACCION_VINCULAR: &str = "VINCULAR";
pub const ACCION_DESVINCULAR: &str = "DESVINCULAR";
pub const ACCION_ASIGNAR_LOTE: &str = "ASIGNAR_LOTE";
pub const ACCION_REVERTIR: &str = "REVERTIR";
pub const ACCION_DESHACER: &str = "DESHACER";
pub const ACCION_DESACTIVAR_OBRA: &str = "DESACTIVAR_OBRA";

/// Nombre de la acción para el analista (los códigos de arriba solo se guardan en la bitácora).
pub fn nombre_accion(accion: &str) -> &str {
    match accion.trim() {
        ACCION_DIAS => "cambio de días",
        ACCION_VINCULAR => "obra agregada",
        ACCION_DESVINCULAR => "obra quitada",
        ACCION_ASIGNAR_LOTE => "asignación de obras",
        ACCION_REVERTIR => "regreso al original",
        ACCION_DESHACER => "cambio deshecho",
        ACCION_DESACTIVAR_OBRA => "obra desactivada",
        otra => otra,
    }
}

/// Reactiva las obras que el lote desactivó (`registros_obras.activa`). Deshacer una desactivación
/// debe devolver la obra al catálogo activo.
const SQL_REACTIVAR_OBRAS_DEL_LOTE: &str = "UPDATE registros_obras SET activa = true, desactivada_at = NULL \
    WHERE id IN (SELECT id_registro_obra FROM reportes_cambios \
    WHERE lote_id = $1 AND id_registro_obra IS NOT NULL)";

/// Longitud máxima de la columna `reportes_cambios.accion` (varchar(30)).
const LONGITUD_MAX_ACCION: usize = 30;

/// Regeneración de la tabla legada `reportes_vinculaciones_obras_liquidaciones` (rvol).
/// rdl (`reportes_detalles_liquidaciones`) es la fuente de verdad; rvol es un reflejo derivado
/// que se reconstruye agrupando los tramos por obra al cerrar cada edición.
const SQL_RVOL_DELETE: &str = "DELETE FROM reportes_vinculaciones_obras_liquidaciones \
    WHERE id_reporte_liquidacion IN (SELECT unhex(replace(value, '-', '')) FROM json_each($1))";

const SQL_RVOL_INSERT: &str = "INSERT INTO reportes_vinculaciones_obras_liquidaciones \
    (id_registro_obra, id_reporte_liquidacion, dias_registro_obra) \
    SELECT d.id_registro_obra, d.id_reporte_liquidacion, \
           LEAST(SUM(COALESCE(d.dias_registro_obra, 0)), 31) \
    FROM reportes_detalles_liquidaciones d \
    WHERE d.id_reporte_liquidacion IN (SELECT unhex(replace(value, '-', '')) FROM json_each($1)) AND d.id_registro_obra IS NOT NULL \
    GROUP BY d.id_registro_obra, d.id_reporte_liquidacion";

/// Restaura los tramos de un reporte (`$1` = id del reporte, `$2` = foto "antes" en texto JSON).
/// Los importes base se toman de `detalles_liquidaciones` (cédula) por clave y fecha; el prorrateo
/// lo recalcula después `cerrar_edicion`.
const SQL_RESTAURAR_TRAMOS: &str = "INSERT INTO reportes_detalles_liquidaciones (\
    id, id_reporte_liquidacion, clave, fecha, dias, sdi, lic, inc, aus, cf, exc_pat, exc_obr, \
    pd_pat, pd_obr, gmp_pat, gmp_obr, rt, iv_pat, iv_obr, gps, patronal, obrera, subtotal, \
    id_registro_obra, dias_registro_obra) \
    SELECT unhex(replace(t.value ->> 'id', '-', '')), $1, NULLIF(t.value ->> 'clave', ''), t.value ->> 'fecha', \
           t.value ->> 'dias', dl.sdi, dl.lic, dl.inc, dl.aus, dl.cf, dl.exc_pat, dl.exc_obr, \
           dl.pd_pat, dl.pd_obr, dl.gmp_pat, dl.gmp_obr, dl.rt, dl.iv_pat, dl.iv_obr, dl.gps, \
           dl.patronal, dl.obrera, dl.subtotal, \
           unhex(replace(t.value ->> 'id_registro_obra', '-', '')), t.value ->> 'dias_registro_obra' \
    FROM json_each(CASE json_type($2, '$.tramos') WHEN 'text' THEN $2 ->> '$.tramos' ELSE $2 -> '$.tramos' END) t \
    JOIN reportes_liquidaciones rl ON rl.id = $1 \
    LEFT JOIN detalles_liquidaciones dl ON dl.id = (\
        SELECT x.id FROM detalles_liquidaciones x \
        WHERE x.id_liquidacion = rl.id_liquidacion \
          AND COALESCE(BTRIM(LOWER(x.clave)), '') = COALESCE(BTRIM(LOWER(t.value ->> 'clave')), '') \
          AND x.fecha IS NOT DISTINCT FROM (t.value ->> 'fecha') \
        ORDER BY x.id LIMIT 1)";

/// Restaura `editado_usuario` y `cedula_actualizada` desde la foto "antes" del lote `$1`
/// (en las fotos de PostgreSQL son `true`/`false`; `->>` de SQLite los da como 1/0).
const SQL_RESTAURAR_MARCAS: &str = "UPDATE reportes_liquidaciones AS rl \
    SET editado_usuario = COALESCE((rc.antes -> '$.reporte' ->> '$.editado_usuario'), rl.editado_usuario), \
        cedula_actualizada = COALESCE((rc.antes -> '$.reporte' ->> '$.cedula_actualizada'), rl.cedula_actualizada) \
    FROM reportes_cambios rc \
    WHERE rc.lote_id = $1 AND rc.id_reporte_liquidacion = rl.id";

/// Subconsulta JSON que describe un reporte (`rl`) con sus tramos, incluyendo obra y días
/// de registro de obra. El arreglo de tramos va envuelto en `json(...)`: en SQLite el resultado de una subconsulta
/// pierde el subtipo JSON y `json_object` lo guardaría como texto (las fotos anteriores a la 0.6.11 lo tienen así;
/// por eso `SQL_RESTAURAR_TRAMOS` y `topes::SQL_ASIGNADOS_ANTES` aceptan las dos formas).
/// Se usa como expresión correlacionada sobre `reportes_liquidaciones rl`.
/// Los UUID van como texto canónico y los booleanos como `true`/`false`, igual que las fotos que se
/// guardaron en PostgreSQL (7.3).
const SQL_FOTO_REPORTE: &str = "json_object(\
    'reporte', json_object(\
        'id', lower(substr(hex(rl.id),1,8)||'-'||substr(hex(rl.id),9,4)||'-'||substr(hex(rl.id),13,4)||'-'||substr(hex(rl.id),17,4)||'-'||substr(hex(rl.id),21,12)), \
        'estado', rl.estado, \
        'editado_usuario', json(CASE WHEN rl.editado_usuario THEN 'true' ELSE 'false' END), \
        'cedula_actualizada', json(CASE WHEN rl.cedula_actualizada THEN 'true' ELSE 'false' END)\
    ), \
    'tramos', json(COALESCE((\
        SELECT json_group_array(json_object(\
            'id', lower(substr(hex(d.id),1,8)||'-'||substr(hex(d.id),9,4)||'-'||substr(hex(d.id),13,4)||'-'||substr(hex(d.id),17,4)||'-'||substr(hex(d.id),21,12)), \
            'clave', d.clave, \
            'fecha', d.fecha, \
            'dias', d.dias, \
            'id_registro_obra', CASE WHEN d.id_registro_obra IS NULL THEN NULL ELSE lower(substr(hex(d.id_registro_obra),1,8)||'-'||substr(hex(d.id_registro_obra),9,4)||'-'||substr(hex(d.id_registro_obra),13,4)||'-'||substr(hex(d.id_registro_obra),17,4)||'-'||substr(hex(d.id_registro_obra),21,12)) END, \
            'dias_registro_obra', d.dias_registro_obra, \
            'subtotal', d.subtotal\
        ) ORDER BY d.fecha NULLS FIRST, d.id) \
        FROM reportes_detalles_liquidaciones d \
        WHERE d.id_reporte_liquidacion = rl.id\
    ), '[]'))\
)";

/// Valida que la acción quepa en la columna `accion`.
fn validar_accion(accion: &str) -> Result<(), String> {
    if accion.chars().count() > LONGITUD_MAX_ACCION {
        return Err(format!(
            "Acción de bitácora '{}' excede {} caracteres",
            accion, LONGITUD_MAX_ACCION
        ));
    }
    Ok(())
}

/// Ids de reportes (padres) de un conjunto de tramos de reportes_detalles_liquidaciones.
pub fn reportes_de_tramos<C: GenericClient>(
    c: &mut C,
    ids_tramos: &[Uuid],
) -> Result<Vec<Uuid>, String> {
    let filas = c
        .query(
            "SELECT DISTINCT id_reporte_liquidacion FROM reportes_detalles_liquidaciones WHERE id IN (SELECT unhex(replace(value, '-', '')) FROM json_each($1))",
            &[&ids_tramos],
        )
        .map_err(|e| format!("reportes_de_tramos: {}", format_pg_error(&e)))?;
    Ok(filas.iter().map(|r| r.get(0)).collect())
}

/// Abre un lote: inserta una fila por reporte con `antes` = foto actual. Devuelve el lote_id.
pub fn iniciar_edicion<C: GenericClient>(
    c: &mut C,
    accion: &str,
    ids_reportes: &[Uuid],
) -> Result<Uuid, String> {
    validar_accion(accion)?;
    let lote = Uuid::now_v7();
    if ids_reportes.is_empty() {
        return Ok(lote);
    }
    // Bloquea los reportes del lote: serializa ediciones concurrentes sobre los mismos reportes.
    let actuales: Vec<(Uuid, i32)> = c
        .query(
            "SELECT id, version FROM reportes_liquidaciones WHERE id IN (SELECT unhex(replace(value, '-', '')) FROM json_each($1))",
            &[&ids_reportes],
        )
        .map_err(|e| format!("iniciar_edicion (bloqueo de reportes): {}", format_pg_error(&e)))?
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    // Bloqueo optimista: DESHACER no verifica versiones (sí bloquea).
    if accion != ACCION_DESHACER {
        let esperadas: HashMap<Uuid, i32> = ids_reportes
            .iter()
            .filter_map(|id| analistas::version_esperada(*id).map(|v| (*id, v)))
            .collect();
        let en_conflicto = analistas::conflictos(&esperadas, &actuales);
        if !en_conflicto.is_empty() {
            return Err(format!(
                "Otro analista modificó {} empleado-mes de este cambio después de que los cargaste. Recarga el reporte e inténtalo de nuevo.",
                en_conflicto.len()
            ));
        }
    }
    let nombre_analista = analistas::nombre_analista_actual();
    let id_analista = analistas::id_analista_actual();
    // El WHERE sobre reportes_liquidaciones produce una sola fila por reporte aunque el id se repita.
    // usuario: nombre del analista de la sesión (en la base local no hay usuario de conexión).
    let sql = format!(
        "INSERT INTO reportes_cambios (id_revision, id_reporte_liquidacion, lote_id, accion, antes, usuario, id_analista) \
         SELECT rl.id_revision, rl.id, $1, $2, {}, COALESCE(LEFT(NULLIF($4, ''), 100), 'SIN ANALISTA'), $5 \
         FROM reportes_liquidaciones rl \
         WHERE rl.id IN (SELECT unhex(replace(value, '-', '')) FROM json_each($3))",
        SQL_FOTO_REPORTE
    );
    c.execute(
        sql.as_str(),
        &[&lote, &accion, &ids_reportes, &nombre_analista, &id_analista],
    )
    .map_err(|e| format!("iniciar_edicion ({}): {}", accion, format_pg_error(&e)))?;
    Ok(lote)
}

/// Cierra el lote: recalcula el prorrateo canónico de esos reportes, completa `despues` con la foto
/// final y aplica `marcar_editado` a editado_usuario (true para ediciones; false para REVERTIR, que
/// además pone cedula_actualizada = false). Devuelve el número de reportes afectados.
pub fn cerrar_edicion<C: GenericClient>(
    c: &mut C,
    lote_id: Uuid,
    marcar_editado: bool,
) -> Result<u64, String> {
    let filas = c
        .query(
            "SELECT DISTINCT id_reporte_liquidacion FROM reportes_cambios \
             WHERE lote_id = $1 AND id_reporte_liquidacion IS NOT NULL",
            &[&lote_id],
        )
        .map_err(|e| format!("cerrar_edicion (consulta de reportes): {}", format_pg_error(&e)))?;
    if filas.is_empty() {
        return Ok(0);
    }
    let ids: Vec<Uuid> = filas.iter().map(|r| r.get(0)).collect();

    crate::db::topes::validar_topes_lote(c, lote_id)?;
    recalcular_prorrateo_tx(c, &ids).map_err(|e| format!("cerrar_edicion (prorrateo): {}", e))?;

    c.execute(
        "UPDATE reportes_liquidaciones \
         SET editado_usuario = $2, \
             cedula_actualizada = CASE WHEN $2 THEN cedula_actualizada ELSE false END \
         WHERE id IN (SELECT unhex(replace(value, '-', '')) FROM json_each($1))",
        &[&ids, &marcar_editado],
    )
    .map_err(|e| format!("cerrar_edicion (marcas de edición): {}", format_pg_error(&e)))?;

    // rdl es la fuente de verdad; rvol es un reflejo derivado que se regenera desde los tramos.
    c.execute(SQL_RVOL_DELETE, &[&ids])
        .map_err(|e| format!("cerrar_edicion (rvol borrar): {}", format_pg_error(&e)))?;
    c.execute(SQL_RVOL_INSERT, &[&ids])
        .map_err(|e| format!("cerrar_edicion (rvol regenerar): {}", format_pg_error(&e)))?;

    registrar_foto_despues(c, lote_id)?;

    // Cada cierre de edición avanza la versión de los reportes y actualiza el registro de esta instancia.
    let pares: Vec<(Uuid, i32)> = c
        .query(
            "UPDATE reportes_liquidaciones SET version = version + 1 \
             WHERE id IN (SELECT unhex(replace(value, '-', '')) FROM json_each($1)) RETURNING id, version",
            &[&ids],
        )
        .map_err(|e| format!("cerrar_edicion (versiones): {}", format_pg_error(&e)))?
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    analistas::registrar_versiones(&pares);

    Ok(ids.len() as u64)
}

/// Completa la columna `despues` de todas las filas del lote con la foto actual de cada reporte.
fn registrar_foto_despues<C: GenericClient>(c: &mut C, lote_id: Uuid) -> Result<(), String> {
    let sql_despues = format!(
        "UPDATE reportes_cambios AS rc SET despues = {} \
         FROM reportes_liquidaciones rl \
         WHERE rc.lote_id = $1 AND rl.id = rc.id_reporte_liquidacion",
        SQL_FOTO_REPORTE
    );
    c.execute(sql_despues.as_str(), &[&lote_id])
        .map_err(|e| format!("registrar foto despues: {}", format_pg_error(&e)))?;
    Ok(())
}

/// Deshace un lote restaurando la foto "antes" de sus reportes, dentro del cliente recibido
/// (normalmente una transacción). Abre un lote `DESHACER` propio, reinserta los tramos de la foto,
/// recalcula el prorrateo y restaura las marcas. Devuelve el número de reportes restaurados.
///
/// Rechaza el lote si algún reporte fue reconstruido (`id_reporte_liquidacion` NULL por borrado).
pub fn deshacer_lote_tx<C: GenericClient>(c: &mut C, lote_id: Uuid) -> Result<u64, String> {
    const MSG_NO_DESHACIBLE: &str =
        "Este cambio no se puede deshacer automáticamente: el reporte fue reconstruido";

    if lote_tiene_cambios_posteriores_de_otro(c, lote_id)? {
        return Err("No se puede deshacer: otro analista modificó después esos empleado-mes.".to_string());
    }

    let filas = c
        .query(
            "SELECT id_reporte_liquidacion, antes FROM reportes_cambios \
             WHERE lote_id = $1 ORDER BY created_at, id",
            &[&lote_id],
        )
        .map_err(|e| format!("deshacer_lote (consulta del lote): {}", format_pg_error(&e)))?;
    if filas.is_empty() {
        return Ok(0);
    }

    let mut fotos: Vec<(Uuid, String)> = Vec::with_capacity(filas.len());
    for fila in &filas {
        let id_reporte: Option<Uuid> = fila.get(0);
        let Some(id_reporte) = id_reporte else {
            return Err(MSG_NO_DESHACIBLE.to_string());
        };
        let antes: Option<String> = fila.get(1);
        let antes = antes.ok_or_else(|| "deshacer_lote: el lote no tiene foto 'antes'".to_string())?;
        fotos.push((id_reporte, antes));
    }
    let ids: Vec<Uuid> = fotos.iter().map(|(id, _)| *id).collect();

    c.execute(SQL_REACTIVAR_OBRAS_DEL_LOTE, &[&lote_id])
        .map_err(|e| format!("deshacer_lote (reactivar obra): {}", format_pg_error(&e)))?;

    let lote_nuevo = iniciar_edicion(c, ACCION_DESHACER, &ids)?;

    for (id_reporte, antes) in &fotos {
        c.execute(
            "DELETE FROM reportes_detalles_liquidaciones WHERE id_reporte_liquidacion = $1",
            &[id_reporte],
        )
        .map_err(|e| format!("deshacer_lote (borrar tramos): {}", format_pg_error(&e)))?;
        c.execute(SQL_RESTAURAR_TRAMOS, &[id_reporte, antes])
            .map_err(|e| format!("deshacer_lote (restaurar tramos): {}", format_pg_error(&e)))?;
    }

    // cerrar_edicion fuerza editado_usuario = true; por eso las marcas originales se reaplican después.
    cerrar_edicion(c, lote_nuevo, true)?;
    c.execute(SQL_RESTAURAR_MARCAS, &[&lote_id])
        .map_err(|e| format!("deshacer_lote (restaurar marcas): {}", format_pg_error(&e)))?;
    registrar_foto_despues(c, lote_nuevo)?;
    // Pila de deshacer: el lote original queda marcado para que el siguiente "Deshacer" retroceda un paso más
    c.execute(
        "UPDATE reportes_cambios SET deshecho_por = $2 WHERE lote_id = $1",
        &[&lote_id, &lote_nuevo],
    )
    .map_err(|e| format!("deshacer_lote (marcar lote deshecho): {}", format_pg_error(&e)))?;

    Ok(ids.len() as u64)
}

/// Igual que `deshacer_lote_tx`, pero abre y confirma su propia transacción.
pub fn deshacer_lote(client: &mut crate::db::local::Client, lote_id: Uuid) -> Result<u64, String> {
    let mut tx = client
        .transaction()
        .map_err(|e| format!("deshacer_lote (inicio): {}", format_pg_error(&e)))?;
    let restaurados = deshacer_lote_tx(&mut tx, lote_id)?;
    tx.commit()
        .map_err(|e| format!("deshacer_lote (commit): {}", format_pg_error(&e)))?;
    Ok(restaurados)
}

/// Devuelve el lote más reciente de la revisión que no sea de acción `DESHACER`, con su acción.
/// Si hay analista en la sesión, considera solo los lotes de ese analista (FIX-08).
pub fn ultimo_lote_revision(
    client: &mut crate::db::local::Client,
    id_revision: Uuid,
) -> Result<Option<(Uuid, String)>, String> {
    let fila = match analistas::id_analista_actual() {
        Some(id_analista) => client.query_opt(
            "SELECT lote_id, MIN(accion) FROM reportes_cambios \
             WHERE id_revision = $1 AND accion <> $2 AND deshecho_por IS NULL AND id_analista = $3 \
             GROUP BY lote_id ORDER BY MAX(created_at) DESC LIMIT 1",
            &[&id_revision, &ACCION_DESHACER, &id_analista],
        ),
        None => client.query_opt(
            "SELECT lote_id, MIN(accion) FROM reportes_cambios \
             WHERE id_revision = $1 AND accion <> $2 AND deshecho_por IS NULL \
             GROUP BY lote_id ORDER BY MAX(created_at) DESC LIMIT 1",
            &[&id_revision, &ACCION_DESHACER],
        ),
    }
    .map_err(|e| format!("ultimo_lote_revision: {}", format_pg_error(&e)))?;
    Ok(fila.map(|r| (r.get(0), r.get(1))))
}

/// SQL: existe un reporte del lote que aparece en un lote posterior, no deshecho, de OTRO analista.
const SQL_CAMBIOS_POSTERIORES_DE_OTRO: &str = "SELECT EXISTS (\
    SELECT 1 FROM reportes_cambios r \
    JOIN reportes_cambios p \
      ON p.id_reporte_liquidacion = r.id_reporte_liquidacion \
     AND p.lote_id <> r.lote_id \
     AND p.created_at > r.created_at \
    WHERE r.lote_id = $1 \
      AND r.id_reporte_liquidacion IS NOT NULL \
      AND p.deshecho_por IS NULL \
      AND p.id_analista IS DISTINCT FROM r.id_analista)";

/// true si algún reporte del lote fue modificado después por otro analista (no deshecho).
/// Un lote así no puede deshacerse sin pisar el trabajo de ese analista (FIX-08).
pub fn lote_tiene_cambios_posteriores_de_otro<C: GenericClient>(
    c: &mut C,
    lote_id: Uuid,
) -> Result<bool, String> {
    let fila = c
        .query_one(SQL_CAMBIOS_POSTERIORES_DE_OTRO, &[&lote_id])
        .map_err(|e| format!("lote_tiene_cambios_posteriores_de_otro: {}", format_pg_error(&e)))?;
    Ok(fila.get(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitacora_foto_incluye_obra_y_dias_por_tramo() {
        assert!(SQL_FOTO_REPORTE.contains("tramos"));
        assert!(SQL_FOTO_REPORTE.contains("id_registro_obra"));
        assert!(SQL_FOTO_REPORTE.contains("dias_registro_obra"));
    }

    #[test]
    fn bitacora_sql_de_concurrencia_y_autoria_presente() {
        const CODIGO: &str = include_str!("bitacora_reportes.rs");
        assert!(CODIGO.contains("WHERE id IN (SELECT unhex(replace(value, '-', '')) FROM json_each($1))"));
        assert!(CODIGO.contains("SET version = version + 1"));
        assert!(CODIGO.contains("COALESCE(LEFT(NULLIF($4, ''), 100), 'SIN ANALISTA')"));
        assert!(CODIGO.contains("id_analista) \\"));
        assert!(SQL_CAMBIOS_POSTERIORES_DE_OTRO.contains("p.deshecho_por IS NULL"));
        assert!(SQL_CAMBIOS_POSTERIORES_DE_OTRO.contains("p.id_analista IS DISTINCT FROM r.id_analista"));
        assert!(SQL_CAMBIOS_POSTERIORES_DE_OTRO.contains("p.lote_id <> r.lote_id"));
    }

    #[test]
    fn bitacora_acciones_caben_en_varchar_30() {
        for accion in [
            ACCION_DIAS,
            ACCION_VINCULAR,
            ACCION_DESVINCULAR,
            ACCION_ASIGNAR_LOTE,
            ACCION_REVERTIR,
            ACCION_DESHACER,
            ACCION_DESACTIVAR_OBRA,
        ] {
            assert!(validar_accion(accion).is_ok(), "acción fuera de límite: {}", accion);
        }
        assert!(validar_accion(&"X".repeat(31)).is_err());
    }

    #[test]
    fn rvol_se_regenera_agrupando_por_obra() {
        assert!(SQL_RVOL_DELETE.contains("reportes_vinculaciones_obras_liquidaciones"));
        assert!(SQL_RVOL_DELETE.contains("id_reporte_liquidacion IN (SELECT unhex(replace(value, '-', '')) FROM json_each($1))"));
        assert!(SQL_RVOL_INSERT.contains("GROUP BY d.id_registro_obra, d.id_reporte_liquidacion"));
        assert!(SQL_RVOL_INSERT.contains("LEAST(SUM(COALESCE(d.dias_registro_obra, 0)), 31)"));
        assert!(SQL_RVOL_INSERT.contains("d.id_registro_obra IS NOT NULL"));
    }

    #[test]
    fn deshacer_reactiva_obras_desactivadas_por_el_lote() {
        assert!(SQL_REACTIVAR_OBRAS_DEL_LOTE.contains("activa = true"));
        assert!(SQL_REACTIVAR_OBRAS_DEL_LOTE.contains("lote_id = $1"));
    }

    #[test]
    fn deshacer_restaura_desde_tramos_de_la_foto() {
        assert!(SQL_RESTAURAR_TRAMOS.contains("json_type($2, '$.tramos')"));
        assert!(SQL_RESTAURAR_TRAMOS.contains("dl.subtotal"));
        assert!(SQL_RESTAURAR_TRAMOS.contains("t.value ->> 'id_registro_obra'"));
        assert!(SQL_RESTAURAR_MARCAS.contains("'$.reporte' ->> '$.editado_usuario'"));
        assert!(SQL_RESTAURAR_MARCAS.contains("'$.reporte' ->> '$.cedula_actualizada'"));
    }

    /// Prueba de integración con BD (no se ejecuta por defecto). Usa ROLLBACK: no deja cambios.
    #[test]
    #[ignore]
    fn bitacora_deshacer_lote_tx_bd() {
        let mut client = match crate::db::client::create_client() {
            Ok(c) => c,
            Err(_) => return,
        };
        let lote: Option<Uuid> = client
            .query(
                "SELECT lote_id FROM reportes_cambios \
                 WHERE id_reporte_liquidacion IS NOT NULL LIMIT 1",
                &[],
            )
            .expect("Consulta de lotes")
            .first()
            .map(|r| r.get(0));
        let Some(lote) = lote else {
            return;
        };
        let mut tx = client.transaction().expect("No se pudo iniciar la transacción");
        let restaurados = deshacer_lote_tx(&mut tx, lote).expect("deshacer_lote_tx");
        assert!(restaurados >= 1);
        tx.rollback().expect("rollback de la prueba");
    }

    /// Prueba de solo lectura con BD (no se ejecuta por defecto).
    #[test]
    #[ignore]
    fn bitacora_ultimo_lote_revision_bd() {
        let mut client = match crate::db::client::create_client() {
            Ok(c) => c,
            Err(_) => return,
        };
        let revision: Option<Uuid> = client
            .query("SELECT id_revision FROM reportes_cambios LIMIT 1", &[])
            .expect("Consulta de revisiones")
            .first()
            .map(|r| r.get(0));
        let Some(revision) = revision else {
            return;
        };
        let ultimo = ultimo_lote_revision(&mut client, revision).expect("ultimo_lote_revision");
        if let Some((_, accion)) = ultimo {
            assert_ne!(accion, ACCION_DESHACER);
        }
    }

    /// ADVERTENCIA: esta prueba abre una transacción y la CONFIRMA (commit) en la BD configurada
    /// (producción). Usa un lote inexistente, por lo que no debería escribir filas; ejecutar solo
    /// explícitamente con --ignored.
    #[test]
    #[ignore]
    fn bitacora_deshacer_lote_publico_lote_inexistente_bd() {
        let mut client = match crate::db::client::create_client() {
            Ok(c) => c,
            Err(_) => return,
        };
        let restaurados = deshacer_lote(&mut client, Uuid::nil()).expect("deshacer_lote");
        assert_eq!(restaurados, 0);
    }

    /// Prueba de integración con BD (no se ejecuta por defecto).
    #[test]
    #[ignore]
    fn bitacora_ciclo_bd() {
        let mut client = match crate::db::client::create_client() {
            Ok(c) => c,
            Err(_) => return,
        };
        let mut tx = client.transaction().expect("No se pudo iniciar la transacción");

        let id_reporte: Option<Uuid> = tx
            .query("SELECT id FROM reportes_liquidaciones LIMIT 1", &[])
            .expect("Consulta de reportes")
            .first()
            .map(|r| r.get(0));
        let Some(id_reporte) = id_reporte else {
            return;
        };

        let lote = iniciar_edicion(&mut tx, ACCION_DIAS, &[id_reporte]).expect("iniciar_edicion");
        let afectados = cerrar_edicion(&mut tx, lote, true).expect("cerrar_edicion");
        assert_eq!(afectados, 1);

        let fila = tx
            .query_one(
                "SELECT rc.antes IS NOT NULL, rc.despues IS NOT NULL, rl.editado_usuario \
                 FROM reportes_cambios rc \
                 JOIN reportes_liquidaciones rl ON rl.id = rc.id_reporte_liquidacion \
                 WHERE rc.lote_id = $1",
                &[&lote],
            )
            .expect("Consulta de bitácora");
        let tiene_antes: bool = fila.get(0);
        let tiene_despues: bool = fila.get(1);
        let editado: bool = fila.get(2);
        assert!(tiene_antes, "antes debe existir");
        assert!(tiene_despues, "despues debe existir");
        assert!(editado, "editado_usuario debe ser true");

        tx.rollback().expect("rollback de la prueba");
    }
}
