//! Diagnóstico de integridad (solo lectura) de las tablas de cédulas y reportes de liquidaciones.
//!
//! Se usa antes de la migración de restricciones UNIQUE (Fase 1) para medir el impacto, y después
//! como criterio de aceptación: todos los conteos de duplicados deben quedar en 0.
//! Corre sobre la base local (SQLite) dentro de una transacción de lectura que se deshace al final.

use crate::db::local::Client;

/// Un indicador del diagnóstico: nombre legible y valor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Indicador {
    pub nombre: &'static str,
    pub valor: i64,
}

/// Consultas escalares del diagnóstico. Cada una devuelve un único `bigint`.
const CONSULTAS: &[(&str, &str)] = &[
    ("empleados_total", "SELECT COUNT(*) FROM empleados"),
    (
        "empleados_dup_nss_grupos",
        "SELECT COUNT(*) FROM (SELECT 1 FROM empleados \
         WHERE nss IS NOT NULL AND BTRIM(nss) <> '' \
         GROUP BY id_cliente, BTRIM(nss) HAVING COUNT(*) > 1) g",
    ),
    (
        "empleados_dup_nss_filas_sobrantes",
        "SELECT COALESCE(SUM(c - 1), 0) FROM (SELECT COUNT(*) c FROM empleados \
         WHERE nss IS NOT NULL AND BTRIM(nss) <> '' \
         GROUP BY id_cliente, BTRIM(nss) HAVING COUNT(*) > 1) g",
    ),
    (
        "empleados_dup_curp_grupos",
        "SELECT COUNT(*) FROM (SELECT 1 FROM empleados \
         WHERE curp IS NOT NULL AND BTRIM(curp) <> '' AND BTRIM(curp) <> 'XEXX010101HNEXXXA4' \
         GROUP BY id_cliente, BTRIM(curp) HAVING COUNT(*) > 1) g",
    ),
    (
        "empleados_mismo_nss_distinto_nombre",
        "SELECT COUNT(*) FROM (SELECT 1 FROM empleados \
         WHERE nss IS NOT NULL AND BTRIM(nss) <> '' \
         GROUP BY id_cliente, BTRIM(nss) HAVING COUNT(DISTINCT UPPER(BTRIM(nombre))) > 1) g",
    ),
    ("liquidaciones_total", "SELECT COUNT(*) FROM liquidaciones"),
    (
        "liquidaciones_mes_invalido",
        "SELECT COUNT(*) FROM liquidaciones \
         WHERE mes_periodo_int IS NULL OR mes_periodo_int NOT BETWEEN 1 AND 12",
    ),
    (
        "liquidaciones_dup_grupos",
        "SELECT COUNT(*) FROM (SELECT 1 FROM liquidaciones \
         GROUP BY id_registro_patronal, id_empleado, anio_periodo, mes_periodo_int HAVING COUNT(*) > 1) g",
    ),
    (
        "liquidaciones_dup_filas_sobrantes",
        "SELECT COALESCE(SUM(c - 1), 0) FROM (SELECT COUNT(*) c FROM liquidaciones \
         GROUP BY id_registro_patronal, id_empleado, anio_periodo, mes_periodo_int HAVING COUNT(*) > 1) g",
    ),
    (
        // Duplicados que aparecerán al fusionar empleados por NSS (colisiones post-fusión)
        "liquidaciones_dup_tras_fusion_nss",
        "WITH e AS (SELECT id, FIRST_VALUE(id) OVER (PARTITION BY id_cliente, BTRIM(nss) ORDER BY created_at, id) keep_id \
                    FROM empleados WHERE nss IS NOT NULL AND BTRIM(nss) <> '') \
         SELECT COUNT(*) FROM (SELECT 1 FROM liquidaciones l LEFT JOIN e ON e.id = l.id_empleado \
         GROUP BY l.id_registro_patronal, COALESCE(e.keep_id, l.id_empleado), l.anio_periodo, l.mes_periodo_int \
         HAVING COUNT(*) > 1) g",
    ),
    ("reportes_liquidaciones_total", "SELECT COUNT(*) FROM reportes_liquidaciones"),
    (
        "reportes_liquidaciones_dup_grupos",
        "SELECT COUNT(*) FROM (SELECT 1 FROM reportes_liquidaciones \
         GROUP BY id_revision, id_empleado, anio_periodo, mes_periodo_int HAVING COUNT(*) > 1) g",
    ),
    (
        "reportes_liquidaciones_mes_invalido",
        "SELECT COUNT(*) FROM reportes_liquidaciones \
         WHERE mes_periodo_int IS NULL OR mes_periodo_int NOT BETWEEN 1 AND 12",
    ),
    ("reportes_detalles_total", "SELECT COUNT(*) FROM reportes_detalles_liquidaciones"),
    (
        "reportes_detalles_con_obra",
        "SELECT COUNT(*) FROM reportes_detalles_liquidaciones WHERE id_registro_obra IS NOT NULL",
    ),
    (
        "rvol_total",
        "SELECT COUNT(*) FROM reportes_vinculaciones_obras_liquidaciones",
    ),
    (
        // Vínculos en rvol sin tramo equivalente en rdl: se perderían al convertir rvol en vista
        "rvol_sin_tramo_en_rdl",
        "SELECT COUNT(*) FROM reportes_vinculaciones_obras_liquidaciones rvol \
         WHERE NOT EXISTS (SELECT 1 FROM reportes_detalles_liquidaciones rdl \
                           WHERE rdl.id_reporte_liquidacion = rvol.id_reporte_liquidacion \
                             AND rdl.id_registro_obra = rvol.id_registro_obra)",
    ),
    (
        // Grupos duplicados cuyas liquidaciones tienen exactamente el mismo contenido de detalle
        "liquidaciones_dup_grupos_detalle_identico",
        "WITH firma AS (SELECT l.id, l.id_registro_patronal, l.id_empleado, l.anio_periodo, l.mes_periodo_int, \
                COALESCE((SELECT string_agg(concat_ws('|', BTRIM(d.clave), d.fecha, d.dias, round(d.sdi,2), \
                    round(d.subtotal,2), round(d.cf,2), round(d.gps,2)), ';' \
                    ORDER BY d.fecha NULLS FIRST, BTRIM(d.clave), d.dias) FROM detalles_liquidaciones d \
                    WHERE d.id_liquidacion = l.id), 'SIN_DETALLE') f FROM liquidaciones l) \
         SELECT COUNT(*) FROM (SELECT 1 FROM firma GROUP BY id_registro_patronal, id_empleado, anio_periodo, mes_periodo_int \
         HAVING COUNT(*) > 1 AND COUNT(DISTINCT f) = 1) g",
    ),
    (
        // Liquidaciones duplicadas (no la más antigua del grupo) referenciadas por reportes_liquidaciones
        "liquidaciones_dup_no_primera_con_reporte",
        "WITH r AS (SELECT id, ROW_NUMBER() OVER (PARTITION BY id_registro_patronal, id_empleado, anio_periodo, mes_periodo_int \
                    ORDER BY created_at, id) rn FROM liquidaciones) \
         SELECT COUNT(*) FROM r WHERE rn > 1 AND EXISTS (SELECT 1 FROM reportes_liquidaciones rl WHERE rl.id_liquidacion = r.id)",
    ),
    (
        // Liquidaciones duplicadas (no la más antigua) con vinculaciones de obra propias
        "liquidaciones_dup_no_primera_con_vinculacion",
        "WITH r AS (SELECT id, ROW_NUMBER() OVER (PARTITION BY id_registro_patronal, id_empleado, anio_periodo, mes_periodo_int \
                    ORDER BY created_at, id) rn FROM liquidaciones) \
         SELECT COUNT(*) FROM r WHERE rn > 1 AND EXISTS (SELECT 1 FROM vinculaciones_obras_liquidaciones v WHERE v.id_liquidacion = r.id)",
    ),
    (
        "liquidaciones_dup_distinto_nombre_archivo",
        "SELECT COUNT(*) FROM (SELECT 1 FROM liquidaciones \
         GROUP BY id_registro_patronal, id_empleado, anio_periodo, mes_periodo_int \
         HAVING COUNT(*) > 1 AND COUNT(DISTINCT nombre_archivo) > 1) g",
    ),
    (
        // Regla "gana la más reciente": grupos donde la sobreviviente NO tiene obras pero alguna eliminada sí
        "regla_reciente_grupos_que_pierden_obras",
        "WITH r AS (SELECT l.id, ROW_NUMBER() OVER (PARTITION BY id_registro_patronal, id_empleado, anio_periodo, mes_periodo_int \
                    ORDER BY created_at DESC, id DESC) rn, \
                    COUNT(*) OVER (PARTITION BY id_registro_patronal, id_empleado, anio_periodo, mes_periodo_int) n, \
                    id_registro_patronal, id_empleado, anio_periodo, mes_periodo_int, \
                    EXISTS (SELECT 1 FROM vinculaciones_obras_liquidaciones v WHERE v.id_liquidacion = l.id) tiene_obra \
                    FROM liquidaciones l) \
         SELECT COUNT(*) FROM r k WHERE k.rn = 1 AND k.n > 1 AND NOT k.tiene_obra AND EXISTS ( \
             SELECT 1 FROM r o WHERE o.rn > 1 AND o.tiene_obra AND o.id_registro_patronal = k.id_registro_patronal \
               AND o.id_empleado = k.id_empleado AND o.anio_periodo = k.anio_periodo AND o.mes_periodo_int = k.mes_periodo_int)",
    ),
    (
        // Reportes cuyo id_liquidacion apunta a una liquidación que la regla "más reciente" eliminaría
        "regla_reciente_reportes_a_reapuntar",
        "WITH r AS (SELECT id, ROW_NUMBER() OVER (PARTITION BY id_registro_patronal, id_empleado, anio_periodo, mes_periodo_int \
                    ORDER BY created_at DESC, id DESC) rn FROM liquidaciones) \
         SELECT COUNT(*) FROM reportes_liquidaciones rl JOIN r ON r.id = rl.id_liquidacion WHERE r.rn > 1",
    ),
    (
        "empleados_dup_curp_con_nss_distinto",
        "SELECT COUNT(*) FROM (SELECT 1 FROM empleados \
         WHERE curp IS NOT NULL AND BTRIM(curp) <> '' AND BTRIM(curp) <> 'XEXX010101HNEXXXA4' \
         GROUP BY id_cliente, BTRIM(curp) HAVING COUNT(DISTINCT NULLIF(BTRIM(nss), '')) > 1) g",
    ),
    (
        "fks_hacia_empleados",
        "SELECT COUNT(*) FROM sqlite_master m, pragma_foreign_key_list(m.name) f \
         WHERE m.type = 'table' AND f.\"table\" = 'empleados' AND f.seq = 0",
    ),
    (
        // Datos temporales de pruebas de integración que no debieron quedar (deben ser 0)
        "clientes_prueba_residuales",
        "SELECT COUNT(*) FROM clientes WHERE nombre LIKE 'ZZ PRUEBA%'",
    ),
    (
        "archivos_cedulas_por_estado_staged",
        "SELECT COUNT(*) FROM archivos_cedulas WHERE estado = 'STAGED'",
    ),
    (
        // Tramos con obra y días de obra < días de cédula (deberían estar prorrateados)
        "rdl_tramos_que_requieren_prorrateo",
        "SELECT COUNT(*) FROM reportes_detalles_liquidaciones rdl \
         WHERE rdl.id_registro_obra IS NOT NULL AND COALESCE(rdl.dias, 0) > 0 \
           AND COALESCE(rdl.dias_registro_obra, 0) < rdl.dias AND COALESCE(rdl.subtotal, 0) > 0",
    ),
    (
        // De esos, cuántos tienen el importe COMPLETO de la cédula (prorrateo perdido)
        "rdl_prorrateo_perdido_importe_completo",
        "SELECT COUNT(*) FROM reportes_detalles_liquidaciones rdl \
         JOIN reportes_liquidaciones rl ON rl.id = rdl.id_reporte_liquidacion \
         JOIN detalles_liquidaciones dl ON dl.id_liquidacion = rl.id_liquidacion \
          AND COALESCE(BTRIM(LOWER(dl.clave)),'') = COALESCE(BTRIM(LOWER(rdl.clave)),'') \
          AND dl.fecha IS NOT DISTINCT FROM rdl.fecha \
         WHERE rdl.id_registro_obra IS NOT NULL AND COALESCE(rdl.dias, 0) > 0 \
           AND COALESCE(rdl.dias_registro_obra, 0) < rdl.dias AND COALESCE(rdl.subtotal, 0) > 0 \
           AND ABS(rdl.subtotal - dl.subtotal) < 0.01",
    ),
    (
        // Invariante de dinero: movimientos (reporte, clave, fecha) cuya suma de tramos supera la cédula
        "movimientos_con_cuota_duplicada",
        "SELECT COUNT(*) FROM ( \
            SELECT r.id_reporte_liquidacion, COALESCE(BTRIM(LOWER(r.clave)),'') AS c, r.fecha, SUM(COALESCE(r.subtotal,0)) AS suma, \
                   MAX((SELECT d.subtotal FROM detalles_liquidaciones d WHERE d.id_liquidacion = rl.id_liquidacion \
                        AND COALESCE(BTRIM(LOWER(d.clave)),'') = COALESCE(BTRIM(LOWER(r.clave)),'') AND d.fecha IS NOT DISTINCT FROM r.fecha \
                        ORDER BY d.id LIMIT 1)) AS original \
            FROM reportes_detalles_liquidaciones r \
            JOIN reportes_liquidaciones rl ON rl.id = r.id_reporte_liquidacion AND rl.estado = 'ACTIVO' \
            WHERE EXISTS (SELECT 1 FROM detalles_liquidaciones d WHERE d.id_liquidacion = rl.id_liquidacion \
                AND COALESCE(BTRIM(LOWER(d.clave)),'') = COALESCE(BTRIM(LOWER(r.clave)),'') AND d.fecha IS NOT DISTINCT FROM r.fecha) \
            GROUP BY 1, 2, 3) g WHERE g.suma > COALESCE(g.original,0) + 0.05",
    ),
    (
        // Movimientos con un tramo SIN obra (factor 1) y otro CON obra a la vez (origen típico del doble conteo)
        "movimientos_sin_obra_y_con_obra_mezclados",
        "SELECT COUNT(*) FROM ( \
            SELECT r.id_reporte_liquidacion, COALESCE(BTRIM(LOWER(r.clave)),''), r.fecha \
            FROM reportes_detalles_liquidaciones r \
            JOIN reportes_liquidaciones rl ON rl.id = r.id_reporte_liquidacion AND rl.estado = 'ACTIVO' \
            GROUP BY 1, 2, 3 HAVING MAX(r.id_registro_obra IS NULL) AND MAX(r.id_registro_obra IS NOT NULL)) g",
    ),
    (
        // Registros patronales sin código postal válido (el SUA 2_AFIL lo deja en blanco)
        "registros_patronales_sin_cp_valido",
        "SELECT COUNT(*) FROM registros_patronales WHERE codigo_postal IS NULL OR NOT (BTRIM(codigo_postal) REGEXP '^[0-9]{5}$')",
    ),
    ("registros_patronales_total", "SELECT COUNT(*) FROM registros_patronales"),
    (
        // Obras cuyo registro patronal no coincide con el de su revisión (la migración F5 normaliza solo escrituras nuevas)
        "obras_rp_distinto_al_de_revision",
        "SELECT COUNT(*) FROM registros_obras ro JOIN revisiones r ON r.id = ro.id_revision \
         WHERE ro.id_registro_patronal IS DISTINCT FROM r.id_registro_patronal",
    ),
    (
        // Nóminas ligadas a una revisión que ya no existe (la FK fk_nominas_revision impide nuevas)
        "nominas_revision_inexistente",
        "SELECT COUNT(*) FROM nominas n WHERE n.id_revision IS NOT NULL \
         AND NOT EXISTS (SELECT 1 FROM revisiones r WHERE r.id = n.id_revision)",
    ),
    (
        "obras_fecha_fin_anterior_a_inicio",
        "SELECT COUNT(*) FROM registros_obras WHERE fecha_fin < fecha_inicio",
    ),
];

/// Ejecuta el diagnóstico completo dentro de una transacción de solo lectura.
pub fn diagnosticar(client: &mut Client) -> Result<Vec<Indicador>, String> {
    let mut tx = client
        .build_transaction()
        .read_only(true)
        .start()
        .map_err(|e| format!("No se pudo abrir la transacción de lectura: {}", e))?;
    let mut out = Vec::with_capacity(CONSULTAS.len());
    for (nombre, sql) in CONSULTAS {
        let valor: i64 = tx
            .query_one(*sql, &[])
            .map_err(|e| format!("Diagnóstico '{}' falló: {}", nombre, crate::db::schema::format_pg_error(&e)))?
            .get(0);
        out.push(Indicador { nombre, valor });
    }
    tx.rollback().map_err(|e| format!("Error cerrando la transacción de lectura: {}", e))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Diagnóstico contra la BD configurada. Ignorado por defecto: `cargo test diagnostico_bd -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn diagnostico_bd() {
        let mut client = match crate::db::client::create_client() {
            Ok(c) => c,
            Err(e) => {
                println!("Sin conexión a BD, diagnóstico omitido: {}", e);
                return;
            }
        };
        let indicadores = diagnosticar(&mut client).expect("diagnóstico");
        for i in &indicadores {
            println!("DIAG {:<40} {}", i.nombre, i.valor);
        }
    }

    #[test]
    fn diagnostico_en_base_vacia() {
        let mut c = crate::db::local::pruebas::conectar();
        let indicadores = diagnosticar(&mut c).expect("diagnóstico");
        assert_eq!(indicadores.len(), CONSULTAS.len());
        let fks = indicadores.iter().find(|i| i.nombre == "fks_hacia_empleados").unwrap();
        assert!(fks.valor > 0, "debe haber tablas que apuntan a empleados");
        assert!(indicadores.iter().filter(|i| i.nombre != "fks_hacia_empleados").all(|i| i.valor == 0));
    }

    #[test]
    fn consultas_f5_integridad_estan_registradas() {
        for nombre in [
            "obras_rp_distinto_al_de_revision",
            "nominas_revision_inexistente",
            "obras_fecha_fin_anterior_a_inicio",
        ] {
            assert!(CONSULTAS.iter().any(|(n, _)| *n == nombre), "falta el chequeo {}", nombre);
        }
    }

    #[test]
    fn todas_las_consultas_son_solo_lectura() {
        for (nombre, sql) in CONSULTAS {
            let up = sql.to_uppercase();
            for prohibido in ["INSERT ", "UPDATE ", "DELETE ", "ALTER ", "DROP ", "TRUNCATE ", "CREATE "] {
                assert!(!up.contains(prohibido), "{} contiene {}", nombre, prohibido);
            }
        }
    }
}
