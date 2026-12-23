//! Regla canónica de prorrateo de cuotas IMSS por obra ("regla de tres").
//!
//! La regla se aplica en Rust (`rust_decimal`), también al recalcular los tramos guardados
//! ([`recalcular_prorrateo_tx`]): redondeo "mitad lejos de cero" sobre importes de 2 decimales.
//! La conversión f64 -> Decimal replica `float8::numeric` de PostgreSQL (15 dígitos significativos).

use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};

/// Importes de un tramo (cédula). Los 11 ramas y `subtotal` se usan como entrada;
/// `patronal` y `obrera` se recalculan como suma de ramas ya redondeadas.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ImportesTramo {
    pub cf: f64,
    pub exc_pat: f64,
    pub exc_obr: f64,
    pub pd_pat: f64,
    pub pd_obr: f64,
    pub gmp_pat: f64,
    pub gmp_obr: f64,
    pub rt: f64,
    pub iv_pat: f64,
    pub iv_obr: f64,
    pub gps: f64,
    pub patronal: f64,
    pub obrera: f64,
    pub subtotal: f64,
}

/// Convierte un f64 a Decimal igual que `float8::numeric` de PostgreSQL (15 dígitos significativos).
/// Valores no finitos (NaN/inf) se toman como 0 con aviso en log.
pub fn decimal_desde_f64(v: f64) -> Decimal {
    if !v.is_finite() {
        log::warn!("prorrateo: valor no finito ({v}) tratado como 0");
        return Decimal::ZERO;
    }
    match Decimal::from_scientific(&format!("{:.14e}", v)) {
        Ok(d) => d,
        Err(e) => {
            log::warn!("prorrateo: no se pudo convertir {v} a Decimal ({e}); se usa 0");
            Decimal::ZERO
        }
    }
}

/// Días efectivos de cédula: `max(0, round_half_away(dias_cedula - (lic + inc + aus)))`.
pub fn dias_efectivos(dias_cedula: i32, lic: f64, inc: f64, aus: f64) -> i32 {
    let incidencias = decimal_desde_f64(lic) + decimal_desde_f64(inc) + decimal_desde_f64(aus);
    (Decimal::from(dias_cedula) - incidencias)
        .round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero)
        .max(Decimal::ZERO)
        .to_i32()
        .unwrap_or(0)
}

/// Factor de prorrateo del tramo.
/// - Sin obra: 1 (importe completo).
/// - Con obra y `dias_cedula <= 0` o `dias_obra <= 0`: 0.
/// - Con obra: `min(dias_obra, dias_efectivos) / dias_cedula`, sin redondear.
pub fn factor_prorrateo(
    tiene_obra: bool,
    dias_cedula: i32,
    dias_obra: i32,
    lic: f64,
    inc: f64,
    aus: f64,
) -> Decimal {
    if !tiene_obra {
        return Decimal::ONE;
    }
    if dias_cedula <= 0 || dias_obra <= 0 {
        return Decimal::ZERO;
    }
    let efectivos = dias_efectivos(dias_cedula, lic, inc, aus);
    let dias_obra_limitados = dias_obra.min(efectivos);
    Decimal::from(dias_obra_limitados) / Decimal::from(dias_cedula)
}

fn redondear_2(v: Decimal) -> Decimal {
    v.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
}

fn a_f64(v: Decimal) -> f64 {
    v.to_f64().unwrap_or(0.0)
}

/// Aplica el factor a un importe original y redondea a 2 decimales.
fn prorratear_rama(original: f64, factor: Decimal) -> Decimal {
    redondear_2(decimal_desde_f64(original) * factor)
}

/// Reparte los centavos que se pierden o sobran al redondear rama por rama, para que patronal + obrera sea igual
/// al subtotal prorrateado. Los reciben las ramas cuyo redondeo se alejó más del valor exacto. Si en la cédula las
/// ramas no suman el subtotal (falta un dato) no se ajusta nada.
fn repartir_centavos(ramas: &mut [Decimal; 11], exactas: &[Decimal; 11], subtotal: Decimal) {
    let centavo = Decimal::new(1, 2);
    let exacto: Decimal = exactas.iter().sum();
    if subtotal.is_zero() || (exacto - subtotal).abs() > centavo {
        return;
    }
    let mut falta = subtotal - ramas.iter().sum::<Decimal>();
    let paso = if falta.is_sign_negative() { -centavo } else { centavo };
    let mut orden: Vec<usize> = (0..ramas.len()).filter(|i| !exactas[*i].is_zero()).collect();
    orden.sort_by_key(|i| std::cmp::Reverse((exactas[*i] - ramas[*i]) * paso));
    for i in orden {
        if falta.is_zero() {
            break;
        }
        ramas[i] += paso;
        falta -= paso;
    }
}

/// Prorratea todos los importes de un tramo con el factor dado.
/// Cada rama se redondea individualmente y los centavos de redondeo se reparten para que `patronal` + `obrera`
/// (sumas de las ramas) coincida con el `subtotal`.
pub fn prorratear(originales: &ImportesTramo, factor: Decimal) -> ImportesTramo {
    let exactas: [Decimal; 11] = [
        originales.cf,
        originales.exc_pat,
        originales.exc_obr,
        originales.pd_pat,
        originales.pd_obr,
        originales.gmp_pat,
        originales.gmp_obr,
        originales.rt,
        originales.iv_pat,
        originales.iv_obr,
        originales.gps,
    ]
    .map(|v| decimal_desde_f64(v) * factor);
    let mut ramas = exactas.map(redondear_2);
    let subtotal = prorratear_rama(originales.subtotal, factor);
    if factor != Decimal::ONE {
        repartir_centavos(&mut ramas, &exactas, subtotal);
    }
    let [cf, exc_pat, exc_obr, pd_pat, pd_obr, gmp_pat, gmp_obr, rt, iv_pat, iv_obr, gps] = ramas;

    let patronal = cf + exc_pat + pd_pat + gmp_pat + rt + iv_pat + gps;
    let obrera = exc_obr + pd_obr + gmp_obr + iv_obr;

    ImportesTramo {
        cf: a_f64(cf),
        exc_pat: a_f64(exc_pat),
        exc_obr: a_f64(exc_obr),
        pd_pat: a_f64(pd_pat),
        pd_obr: a_f64(pd_obr),
        gmp_pat: a_f64(gmp_pat),
        gmp_obr: a_f64(gmp_obr),
        rt: a_f64(rt),
        iv_pat: a_f64(iv_pat),
        iv_obr: a_f64(iv_obr),
        gps: a_f64(gps),
        patronal: a_f64(patronal),
        obrera: a_f64(obrera),
        subtotal: a_f64(subtotal),
    }
}

/// Tramos a recalcular de los reportes `$1` (arreglo de ids) con los importes de su renglón de cédula: el
/// primero (por id) con la misma clave y fecha. Los tramos sin renglón de cédula no se modifican.
pub const SQL_TRAMOS_A_PRORRATEAR: &str = r#"
SELECT r2.id,
       r2.id_registro_obra IS NOT NULL,
       COALESCE(r2.dias, 0), COALESCE(r2.dias_registro_obra, 0),
       COALESCE(r2.lic, 0), COALESCE(r2.inc, 0), COALESCE(r2.aus, 0),
       COALESCE(d.cf, 0), COALESCE(d.exc_pat, 0), COALESCE(d.exc_obr, 0), COALESCE(d.pd_pat, 0), COALESCE(d.pd_obr, 0),
       COALESCE(d.gmp_pat, 0), COALESCE(d.gmp_obr, 0), COALESCE(d.rt, 0), COALESCE(d.iv_pat, 0), COALESCE(d.iv_obr, 0),
       COALESCE(d.gps, 0), COALESCE(d.subtotal, 0),
       COALESCE(r2.cf, 0), COALESCE(r2.exc_pat, 0), COALESCE(r2.exc_obr, 0), COALESCE(r2.pd_pat, 0), COALESCE(r2.pd_obr, 0),
       COALESCE(r2.gmp_pat, 0), COALESCE(r2.gmp_obr, 0), COALESCE(r2.rt, 0), COALESCE(r2.iv_pat, 0), COALESCE(r2.iv_obr, 0),
       COALESCE(r2.gps, 0), COALESCE(r2.patronal, 0), COALESCE(r2.obrera, 0), COALESCE(r2.subtotal, 0)
FROM reportes_detalles_liquidaciones r2
JOIN reportes_liquidaciones rl ON rl.id = r2.id_reporte_liquidacion
JOIN detalles_liquidaciones d ON d.id = (
    SELECT x.id
    FROM detalles_liquidaciones x
    WHERE x.id_liquidacion = rl.id_liquidacion
      AND COALESCE(BTRIM(LOWER(x.clave)), '') = COALESCE(BTRIM(LOWER(r2.clave)), '')
      AND x.fecha IS NOT DISTINCT FROM r2.fecha
    ORDER BY x.id
    LIMIT 1)
WHERE r2.id_reporte_liquidacion IN (SELECT unhex(replace(value, '-', '')) FROM json_each($1))
"#;

/// Se agrega a [`SQL_TRAMOS_A_PRORRATEAR`]: solo filas con obra cuyo `patronal + obrera` difiere de `subtotal` en
/// 0.01–0.05 (filtro holgado; la verificación exacta se hace en `Decimal`).
const SQL_SOLO_DESCUADRE_CENTAVOS: &str = " AND r2.id_registro_obra IS NOT NULL
  AND ABS(COALESCE(r2.patronal, 0) + COALESCE(r2.obrera, 0) - COALESCE(r2.subtotal, 0)) BETWEEN 0.005 AND 0.055";

const SQL_GUARDAR_PRORRATEO: &str = "UPDATE reportes_detalles_liquidaciones SET \
    cf = $2, exc_pat = $3, exc_obr = $4, pd_pat = $5, pd_obr = $6, gmp_pat = $7, gmp_obr = $8, rt = $9, \
    iv_pat = $10, iv_obr = $11, gps = $12, patronal = $13, obrera = $14, subtotal = $15 \
    WHERE id = $1";

fn importes_iguales(a: &ImportesTramo, b: &ImportesTramo) -> bool {
    let par = [
        (a.cf, b.cf),
        (a.exc_pat, b.exc_pat),
        (a.exc_obr, b.exc_obr),
        (a.pd_pat, b.pd_pat),
        (a.pd_obr, b.pd_obr),
        (a.gmp_pat, b.gmp_pat),
        (a.gmp_obr, b.gmp_obr),
        (a.rt, b.rt),
        (a.iv_pat, b.iv_pat),
        (a.iv_obr, b.iv_obr),
        (a.gps, b.gps),
        (a.patronal, b.patronal),
        (a.obrera, b.obrera),
        (a.subtotal, b.subtotal),
    ];
    par.into_iter().all(|(x, y)| decimal_desde_f64(x) == decimal_desde_f64(y))
}

fn ejecutar_prorrateo_filas<C: crate::db::local::GenericClient>(
    c: &mut C,
    sql: &str,
    ids_reportes: &[uuid::Uuid],
    solo_descuadre_centavos: bool,
) -> Result<u64, String> {
    if ids_reportes.is_empty() {
        return Ok(0);
    }
    let filas = c
        .query(sql, &[&ids_reportes])
        .map_err(|e| crate::db::schema::format_pg_error(&e))?;
    if filas.is_empty() {
        return Ok(0);
    }
    let un_centavo = Decimal::new(1, 2);
    let cinco_centavos = Decimal::new(5, 2);
    let mut pendientes: Vec<(uuid::Uuid, ImportesTramo)> = Vec::new();
    for f in filas {
        let id: uuid::Uuid = f.get(0);
        let actual = ImportesTramo {
            cf: f.get(19),
            exc_pat: f.get(20),
            exc_obr: f.get(21),
            pd_pat: f.get(22),
            pd_obr: f.get(23),
            gmp_pat: f.get(24),
            gmp_obr: f.get(25),
            rt: f.get(26),
            iv_pat: f.get(27),
            iv_obr: f.get(28),
            gps: f.get(29),
            patronal: f.get(30),
            obrera: f.get(31),
            subtotal: f.get(32),
        };
        if solo_descuadre_centavos {
            let diff = (decimal_desde_f64(actual.patronal) + decimal_desde_f64(actual.obrera)
                - decimal_desde_f64(actual.subtotal))
            .abs();
            if diff < un_centavo || diff > cinco_centavos {
                continue;
            }
        }
        let factor = factor_prorrateo(f.get(1), f.get(2), f.get(3), f.get(4), f.get(5), f.get(6));
        let original = ImportesTramo {
            cf: f.get(7),
            exc_pat: f.get(8),
            exc_obr: f.get(9),
            pd_pat: f.get(10),
            pd_obr: f.get(11),
            gmp_pat: f.get(12),
            gmp_obr: f.get(13),
            rt: f.get(14),
            iv_pat: f.get(15),
            iv_obr: f.get(16),
            gps: f.get(17),
            patronal: 0.0,
            obrera: 0.0,
            subtotal: f.get(18),
        };
        let p = prorratear(&original, factor);
        if !importes_iguales(&actual, &p) {
            pendientes.push((id, p));
        }
    }
    if pendientes.is_empty() {
        return Ok(0);
    }
    let guardar = c.prepare(SQL_GUARDAR_PRORRATEO).map_err(|e| crate::db::schema::format_pg_error(&e))?;
    let mut n = 0;
    for (id, p) in pendientes {
        n += c
            .execute(
                &guardar,
                &[
                    &id, &p.cf, &p.exc_pat, &p.exc_obr, &p.pd_pat, &p.pd_obr, &p.gmp_pat, &p.gmp_obr, &p.rt, &p.iv_pat,
                    &p.iv_obr, &p.gps, &p.patronal, &p.obrera, &p.subtotal,
                ],
            )
            .map_err(|e| crate::db::schema::format_pg_error(&e))?;
    }
    Ok(n)
}

/// Recalcula en la transacción/cliente dado los importes prorrateados de los reportes indicados, con la regla
/// en Rust ([`factor_prorrateo`] y [`prorratear`], redondeo decimal exacto: en SQLite los importes son `REAL`).
/// Omite escribir renglones cuyos importes ya coinciden. Devuelve el número de renglones actualizados.
pub fn recalcular_prorrateo_tx<C: crate::db::local::GenericClient>(
    c: &mut C,
    ids_reportes: &[uuid::Uuid],
) -> Result<u64, String> {
    ejecutar_prorrateo_filas(c, SQL_TRAMOS_A_PRORRATEAR, ids_reportes, false)
}

/// Recalcula únicamente filas con obra y renglón de cédula cuyo `patronal + obrera` difiere de `subtotal`
/// entre 0.01 y 0.05 (datos guardados antes de `repartir_centavos`). Si nada cambia, hace cero escrituras.
pub fn corregir_centavos_tx<C: crate::db::local::GenericClient>(
    c: &mut C,
    ids_reportes: &[uuid::Uuid],
) -> Result<u64, String> {
    let sql = format!("{SQL_TRAMOS_A_PRORRATEAR}{SQL_SOLO_DESCUADRE_CENTAVOS}");
    ejecutar_prorrateo_filas(c, &sql, ids_reportes, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).expect("decimal válido")
    }

    fn tramo_base() -> ImportesTramo {
        ImportesTramo {
            cf: 100.0,
            exc_pat: 10.0,
            exc_obr: 5.0,
            pd_pat: 2.0,
            pd_obr: 1.0,
            gmp_pat: 3.0,
            gmp_obr: 0.5,
            rt: 4.0,
            iv_pat: 6.0,
            iv_obr: 2.0,
            gps: 7.0,
            patronal: 0.0,
            obrera: 0.0,
            subtotal: 1000.0,
        }
    }

    #[test]
    fn sin_obra_factor_uno_e_importes_iguales() {
        let f = factor_prorrateo(false, 30, 0, 0.0, 0.0, 0.0);
        assert_eq!(f, Decimal::ONE);
        let r = prorratear(&tramo_base(), f);
        assert_eq!(r.cf, 100.0);
        assert_eq!(r.subtotal, 1000.0);
        assert_eq!(r.patronal, 132.0);
        assert_eq!(r.obrera, 8.5);
    }

    #[test]
    fn obra_con_cero_dias_todo_cero() {
        let f = factor_prorrateo(true, 30, 0, 0.0, 0.0, 0.0);
        assert_eq!(f, Decimal::ZERO);
        let r = prorratear(&tramo_base(), f);
        assert_eq!(r, ImportesTramo::default());
    }

    #[test]
    fn dias_cedula_cero_con_obra_es_factor_cero_sin_panico() {
        let f = factor_prorrateo(true, 0, 5, 0.0, 0.0, 0.0);
        assert_eq!(f, Decimal::ZERO);
    }

    #[test]
    fn quince_de_treinta_es_mitad_exacta() {
        let f = factor_prorrateo(true, 30, 15, 0.0, 0.0, 0.0);
        let r = prorratear(&tramo_base(), f);
        assert_eq!(r.cf, 50.0);
    }

    #[test]
    fn un_tercio_redondea_a_dos_decimales() {
        let f = factor_prorrateo(true, 3, 1, 0.0, 0.0, 0.0);
        let mut t = tramo_base();
        t.cf = 100.0;
        t.subtotal = 1000.0;
        let r = prorratear(&t, f);
        assert_eq!(r.cf, 33.33);
        assert_eq!(r.subtotal, 333.33);
    }

    #[test]
    fn redondeo_mitad_lejos_de_cero() {
        // 0.01 * 0.5 = 0.005 -> 0.01
        let t = ImportesTramo { cf: 0.01, ..Default::default() };
        let r = prorratear(&t, dec("0.5"));
        assert_eq!(r.cf, 0.01);
        // -0.01 * 0.5 = -0.005 -> -0.01
        let t_neg = ImportesTramo { cf: -0.01, ..Default::default() };
        let r_neg = prorratear(&t_neg, dec("0.5"));
        assert_eq!(r_neg.cf, -0.01);
    }

    #[test]
    fn conversion_f64_replica_float8_numeric() {
        assert_eq!(decimal_desde_f64(1.005).normalize().to_string(), "1.005");
        assert_eq!(decimal_desde_f64(0.1 + 0.2).normalize().to_string(), "0.3");
        assert_eq!(decimal_desde_f64(0.0), Decimal::ZERO);
        assert_eq!(decimal_desde_f64(-2.5), dec("-2.5"));
    }

    #[test]
    fn conversion_no_finitos_son_cero() {
        assert_eq!(decimal_desde_f64(f64::NAN), Decimal::ZERO);
        assert_eq!(decimal_desde_f64(f64::INFINITY), Decimal::ZERO);
        assert_eq!(decimal_desde_f64(f64::NEG_INFINITY), Decimal::ZERO);
    }

    #[test]
    fn incidencias_reducen_dias_efectivos() {
        // 30 - 2.4 = 27.6 -> 28 días efectivos
        assert_eq!(dias_efectivos(30, 2.4, 0.0, 0.0), 28);
        let f = factor_prorrateo(true, 30, 30, 2.4, 0.0, 0.0);
        assert_eq!(f, Decimal::from(28) / Decimal::from(30));
    }

    #[test]
    fn dias_obra_mayor_que_efectivos_se_limita() {
        let f = factor_prorrateo(true, 30, 30, 2.4, 0.0, 0.0);
        let f_limitado = factor_prorrateo(true, 30, 28, 2.4, 0.0, 0.0);
        assert_eq!(f, f_limitado);
    }

    #[test]
    fn dias_efectivos_nunca_negativos() {
        assert_eq!(dias_efectivos(10, 20.0, 0.0, 0.0), 0);
        let f = factor_prorrateo(true, 10, 5, 20.0, 0.0, 0.0);
        assert_eq!(f, Decimal::ZERO);
    }

    #[test]
    fn patronal_y_obrera_son_suma_de_ramas_redondeadas() {
        // Cada rama 0.03 * 0.5 = 0.015 -> 0.02; suma patronal = 0.04 (no 0.03)
        let t = ImportesTramo { cf: 0.03, gps: 0.03, exc_obr: 0.03, ..Default::default() };
        let r = prorratear(&t, dec("0.5"));
        assert_eq!(r.patronal, 0.04);
        assert_eq!(r.obrera, 0.02);
    }

    /// Cédula de 30 días con 4 de obra: redondeando rama por rama, patronal + obrera pasaba del subtotal.
    #[test]
    fn patronal_mas_obrera_es_igual_al_subtotal() {
        let cedula = ImportesTramo {
            cf: 692.42,
            pd_pat: 61.43,
            pd_obr: 21.94,
            gmp_pat: 92.15,
            gmp_obr: 32.91,
            rt: 490.48,
            iv_pat: 153.58,
            iv_obr: 54.85,
            gps: 87.76,
            subtotal: 1687.52,
            ..Default::default()
        };
        for dias in 1..30 {
            let r = prorratear(&cedula, factor_prorrateo(true, 30, dias, 0.0, 0.0, 0.0));
            let suma = decimal_desde_f64(r.patronal) + decimal_desde_f64(r.obrera);
            assert_eq!(suma, decimal_desde_f64(r.subtotal), "{dias} días");
            let exacto = 692.42 * f64::from(dias) / 30.0;
            assert!((r.cf - exacto).abs() < 0.0151, "{dias} días: {} vs {exacto}", r.cf);
        }
    }

    #[test]
    fn recalcula_tramos_guardados_con_la_regla_en_rust() {
        let mut c = crate::db::local::pruebas::conectar();
        let mut tx = c.transaction().unwrap();
        let cliente: uuid::Uuid = tx.query_one("INSERT INTO clientes (nombre) VALUES ('C') RETURNING id", &[]).unwrap().get(0);
        let rp: uuid::Uuid = tx
            .query_one("INSERT INTO registros_patronales (id_cliente, registro) VALUES ($1, 'R1') RETURNING id", &[&cliente])
            .unwrap()
            .get(0);
        let rev: uuid::Uuid = tx
            .query_one("INSERT INTO revisiones (id_registro_patronal, nombre) VALUES ($1, 'REV') RETURNING id", &[&rp])
            .unwrap()
            .get(0);
        let emp: uuid::Uuid = tx
            .query_one("INSERT INTO empleados (id_cliente, nombre, nss) VALUES ($1, 'E', '1') RETURNING id", &[&cliente])
            .unwrap()
            .get(0);
        let obra: uuid::Uuid = tx
            .query_one(
                "INSERT INTO registros_obras (id_revision, id_registro_patronal, numero, fecha_inicio, fecha_fin) \
                 VALUES ($1, $2, 'O1', '2025-01-01', '2025-12-31') RETURNING id",
                &[&rev, &rp],
            )
            .unwrap()
            .get(0);
        let liq: uuid::Uuid = tx
            .query_one(
                "INSERT INTO liquidaciones (id_registro_patronal, id_empleado, mes_periodo, mes_periodo_int, anio_periodo) \
                 VALUES ($1, $2, 'ENERO', 1, 2025) RETURNING id",
                &[&rp, &emp],
            )
            .unwrap()
            .get(0);
        tx.execute(
            "INSERT INTO detalles_liquidaciones (id_liquidacion, clave, fecha, dias, cf, subtotal) VALUES ($1, 'ALTA', '2025-01-01', 31, 100.0, 1000.0)",
            &[&liq],
        )
        .unwrap();
        let rl: uuid::Uuid = tx
            .query_one(
                "INSERT INTO reportes_liquidaciones (id_liquidacion, id_registro_patronal, id_revision, id_empleado, mes_periodo, mes_periodo_int, anio_periodo) \
                 VALUES ($1, $2, $3, $4, 'ENERO', 1, 2025) RETURNING id",
                &[&liq, &rp, &rev, &emp],
            )
            .unwrap()
            .get(0);
        tx.execute(
            "INSERT INTO reportes_detalles_liquidaciones (id_reporte_liquidacion, clave, fecha, dias, id_registro_obra, dias_registro_obra, cf, subtotal) \
             VALUES ($1, 'alta ', '2025-01-01', 31, $2, 10, 0, 0)",
            &[&rl, &obra],
        )
        .unwrap();
        assert_eq!(recalcular_prorrateo_tx(&mut tx, &[rl]).unwrap(), 1);
        let f = tx.query_one("SELECT cf, subtotal, patronal FROM reportes_detalles_liquidaciones WHERE id_reporte_liquidacion = $1", &[&rl]).unwrap();
        // 10/31: 32.258… → 32.26 y 322.580… → 322.58 (la división entera daría 0).
        assert_eq!(f.get::<_, f64>(0), 32.26);
        assert_eq!(f.get::<_, f64>(1), 322.58);
        assert_eq!(f.get::<_, f64>(2), 32.26);
    }

    #[test]
    fn corrige_centavos_viejos_una_vez_y_no_toca_correctas() {
        let mut c = crate::db::local::pruebas::conectar();
        let mut tx = c.transaction().unwrap();
        let cliente: uuid::Uuid = tx
            .query_one("INSERT INTO clientes (nombre) VALUES ('EMPRESA DE PRUEBA SA DE CV') RETURNING id", &[])
            .unwrap()
            .get(0);
        let rp: uuid::Uuid = tx
            .query_one("INSERT INTO registros_patronales (id_cliente, registro) VALUES ($1, 'A0000000101') RETURNING id", &[&cliente])
            .unwrap()
            .get(0);
        let rev: uuid::Uuid = tx
            .query_one("INSERT INTO revisiones (id_registro_patronal, nombre) VALUES ($1, 'REV') RETURNING id", &[&rp])
            .unwrap()
            .get(0);
        let emp: uuid::Uuid = tx
            .query_one("INSERT INTO empleados (id_cliente, nombre, nss) VALUES ($1, 'TRABAJADOR PRUEBA', '00000000001') RETURNING id", &[&cliente])
            .unwrap()
            .get(0);
        let obra: uuid::Uuid = tx
            .query_one(
                "INSERT INTO registros_obras (id_revision, id_registro_patronal, numero, fecha_inicio, fecha_fin) \
                 VALUES ($1, $2, 'O1', '2025-01-01', '2025-12-31') RETURNING id",
                &[&rev, &rp],
            )
            .unwrap()
            .get(0);
        let liq: uuid::Uuid = tx
            .query_one(
                "INSERT INTO liquidaciones (id_registro_patronal, id_empleado, mes_periodo, mes_periodo_int, anio_periodo) \
                 VALUES ($1, $2, 'ENERO', 1, 2025) RETURNING id",
                &[&rp, &emp],
            )
            .unwrap()
            .get(0);
        // Cédula con 30 días cuyo prorrateo a 4 días genera ajuste de centavos en repartir_centavos.
        tx.execute(
            "INSERT INTO detalles_liquidaciones (id_liquidacion, clave, fecha, dias, cf, pd_pat, pd_obr, gmp_pat, gmp_obr, rt, iv_pat, iv_obr, gps, subtotal) \
             VALUES ($1, 'ALTA', '2025-01-01', 30, 692.42, 61.43, 21.94, 92.15, 32.91, 490.48, 153.58, 54.85, 87.76, 1687.52)",
            &[&liq],
        )
        .unwrap();
        // Otra cédula ya cuadrada (10/30 exacto).
        tx.execute(
            "INSERT INTO detalles_liquidaciones (id_liquidacion, clave, fecha, dias, cf, subtotal) \
             VALUES ($1, 'MOD', '2025-01-15', 30, 300.0, 300.0)",
            &[&liq],
        )
        .unwrap();
        let rl: uuid::Uuid = tx
            .query_one(
                "INSERT INTO reportes_liquidaciones (id_liquidacion, id_registro_patronal, id_revision, id_empleado, mes_periodo, mes_periodo_int, anio_periodo) \
                 VALUES ($1, $2, $3, $4, 'ENERO', 1, 2025) RETURNING id",
                &[&liq, &rp, &rev, &emp],
            )
            .unwrap()
            .get(0);
        let esperado = prorratear(
            &ImportesTramo {
                cf: 692.42, pd_pat: 61.43, pd_obr: 21.94, gmp_pat: 92.15, gmp_obr: 32.91,
                rt: 490.48, iv_pat: 153.58, iv_obr: 54.85, gps: 87.76, subtotal: 1687.52,
                ..Default::default()
            },
            factor_prorrateo(true, 30, 4, 0.0, 0.0, 0.0),
        );
        // Fila vieja: misma subtotal, pero patronal con -0.01 de diferencia.
        let r_vieja: uuid::Uuid = tx
            .query_one(
                "INSERT INTO reportes_detalles_liquidaciones \
                 (id_reporte_liquidacion, clave, fecha, dias, id_registro_obra, dias_registro_obra, patronal, obrera, subtotal) \
                 VALUES ($1, 'ALTA', '2025-01-01', 30, $2, 4, $3, $4, $5) RETURNING id",
                &[&rl, &obra, &(esperado.patronal - 0.01), &esperado.obrera, &esperado.subtotal],
            )
            .unwrap()
            .get(0);
        // Fila correcta: patronal + obrera == subtotal.
        let r_ok: uuid::Uuid = tx
            .query_one(
                "INSERT INTO reportes_detalles_liquidaciones \
                 (id_reporte_liquidacion, clave, fecha, dias, id_registro_obra, dias_registro_obra, cf, patronal, obrera, subtotal) \
                 VALUES ($1, 'MOD', '2025-01-15', 30, $2, 10, 100.0, 100.0, 0.0, 100.0) RETURNING id",
                &[&rl, &obra],
            )
            .unwrap()
            .get(0);

        // Primera pasada: corrige SOLO la fila vieja.
        assert_eq!(corregir_centavos_tx(&mut tx, &[rl]).unwrap(), 1);
        let f_vieja = tx
            .query_one("SELECT patronal, obrera, subtotal, dias_registro_obra FROM reportes_detalles_liquidaciones WHERE id = $1", &[&r_vieja])
            .unwrap();
        let suma = decimal_desde_f64(f_vieja.get(0)) + decimal_desde_f64(f_vieja.get(1));
        assert_eq!(suma, decimal_desde_f64(f_vieja.get(2)));
        assert_eq!(f_vieja.get::<_, i32>(3), 4);

        let f_ok = tx
            .query_one("SELECT cf, patronal, obrera, subtotal FROM reportes_detalles_liquidaciones WHERE id = $1", &[&r_ok])
            .unwrap();
        assert_eq!(f_ok.get::<_, f64>(0), 100.0);
        assert_eq!(f_ok.get::<_, f64>(1), 100.0);
        assert_eq!(f_ok.get::<_, f64>(2), 0.0);
        assert_eq!(f_ok.get::<_, f64>(3), 100.0);

        // Segunda pasada: cero escrituras.
        assert_eq!(corregir_centavos_tx(&mut tx, &[rl]).unwrap(), 0);
    }
}
