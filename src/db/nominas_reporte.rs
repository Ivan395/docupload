use chrono::{Datelike, NaiveDate};
use crate::db::local::{Client, GenericClient};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

use crate::db::calendario_obra::{cargar_calendario, dias_por_mes, limites_mes, CalendarioObra};

/// Fila de nómina lista para el reporte, ya cruzada con los días de la cédula
/// del mismo periodo.
#[derive(Debug, Clone, Default)]
pub struct NominaReporteRowDb {
    pub id_nomina: Uuid,
    pub id_empleado: Uuid,

    pub nombre_trabajador: String,
    pub nss: String,
    pub rfc: String,
    pub curp: String,
    pub registro_patronal: String,

    pub periodo_str: String,
    pub anio_periodo: i32,
    pub mes_periodo: String,
    pub fecha_periodo: Option<NaiveDate>,
    pub semana_fiscal: i32,

    // Todas las fechas de pago que reporta el CFDI
    pub fecha_inicial_pago: Option<NaiveDate>,
    pub fecha_final_pago: Option<NaiveDate>,
    pub fecha_pago: Option<NaiveDate>,
    pub fecha_inicio_relacion_laboral: Option<NaiveDate>,
    pub fecha_emision_cfdi: Option<NaiveDate>,
    pub fecha_timbrado: Option<NaiveDate>,

    // Días: nómina vs cédula
    pub num_dias_pagados: f64,
    /// Días de cédula asignados a la obra en TODO el mes del periodo (no de este recibo).
    pub dias_cedula: f64,
    /// Días de este recibo en los que el trabajador estuvo en la obra; `None` si no tiene días asignados.
    pub dias_obra: Option<f64>,
    /// `dias_obra` repartidos por (año, mes): una semana puede tocar dos meses.
    pub dias_obra_por_mes: BTreeMap<(i32, u32), f64>,

    // Percepciones (sin deducciones)
    pub total_sueldos: f64,
    pub total_gravado: f64,
    pub total_exento: f64,
    pub total_percepciones: f64,
    pub percepciones_gravadas: f64,
    pub percepciones_exentas: f64,
    pub num_percepciones: i32,

    pub salario_diario_integrado: f64,
    pub salario_diario_calculado: f64,

    pub tipo_nomina: String,
    pub periodicidad: String,
    pub version_nomina: String,
    pub nombre_archivo: String,
}

impl NominaReporteRowDb {
    /// Días del recibo que se comparan contra la cédula, por mes. Sin calendario de obra, los pagados en su periodo.
    pub fn dias_comparables(&self) -> Vec<((i32, u32), f64)> {
        match self.dias_obra {
            Some(_) => self.dias_obra_por_mes.iter().map(|(k, v)| (*k, *v)).collect(),
            None => vec![((self.anio_periodo, month_num_from_es(&self.mes_periodo)), self.num_dias_pagados)],
        }
    }

    /// Primer y último día del recibo, en orden.
    pub fn rango_pago(&self) -> Option<(NaiveDate, NaiveDate)> {
        let a = self.fecha_inicial_pago.or(self.fecha_pago).or(self.fecha_final_pago)?;
        let b = self.fecha_final_pago.or(self.fecha_pago).or(self.fecha_inicial_pago)?;
        Some((a.min(b), a.max(b)))
    }
}

/// Recorta cada recibo a los días en que el trabajador estuvo en la obra. Un día cubierto por dos recibos del
/// mismo trabajador cuenta una sola vez.
pub fn aplicar_calendario(filas: &mut [NominaReporteRowDb], cal: &CalendarioObra, revision: Option<Uuid>) {
    let mut orden: Vec<usize> = (0..filas.len()).collect();
    orden.sort_by_key(|i| (filas[*i].id_empleado, filas[*i].rango_pago(), filas[*i].id_nomina));
    let mut usados: HashSet<(Uuid, NaiveDate)> = HashSet::new();
    for i in orden {
        let f = &mut filas[i];
        let (Some((ini, fin)), true) = (f.rango_pago(), cal.tiene_empleado(f.id_empleado)) else {
            continue;
        };
        let mut dias = cal.dias_en_obra(f.id_empleado, revision, ini, fin);
        dias.retain(|d| !usados.contains(&(f.id_empleado, *d)));
        dias.truncate(f.num_dias_pagados.max(0.0).ceil() as usize);
        usados.extend(dias.iter().map(|d| (f.id_empleado, *d)));
        f.dias_obra = Some(dias.len() as f64);
        f.dias_obra_por_mes = dias_por_mes(&dias);
    }
}

#[derive(Debug, Clone, Default)]
pub struct NominaReporteSummaryDb {
    pub total_nominas: usize,
    pub total_empleados: usize,
    pub dias_pagados: f64,
    /// Días de los recibos dentro de la obra (los pagados si el trabajador no tiene días asignados).
    pub dias_obra: f64,
    /// Días de cédula, una sola vez por trabajador y mes.
    pub dias_cedula: f64,
    pub total_percepciones: f64,
    pub nominas_sin_cedula: usize,
    /// Totales por mes (clave: "ANIO-MES" ej "2026-04")
    pub totales_por_mes: HashMap<String, MesStats>,
}

#[derive(Debug, Default, Clone)]
pub struct MesStats {
    pub total_nominas: usize,
    pub empleados_unicos: usize,
    pub dias_pagados: f64,
    pub total_percepciones: f64,
    pub dias_cedula: f64,
    pub nominas_sin_cedula: usize,
    /// Empleados y sus días en este mes
    pub empleados: HashMap<Uuid, EmpleadoMesStats>,
}

#[derive(Debug, Default, Clone)]
pub struct EmpleadoMesStats {
    pub nombre: String,
    pub nss: String,
    pub dias_pagados: f64,
    pub total_percepciones: f64,
    pub dias_cedula: f64,
}

/// Nombre del mes en español desde su número (1..=12).
pub fn month_name_es(month: u32) -> &'static str {
    match month {
        1 => "ENERO",
        2 => "FEBRERO",
        3 => "MARZO",
        4 => "ABRIL",
        5 => "MAYO",
        6 => "JUNIO",
        7 => "JULIO",
        8 => "AGOSTO",
        9 => "SEPTIEMBRE",
        10 => "OCTUBRE",
        11 => "NOVIEMBRE",
        12 => "DICIEMBRE",
        _ => "-",
    }
}

/// Nombre del mes en español a partir de una fecha.
pub fn month_name_es_from_date(fecha: NaiveDate) -> &'static str {
    month_name_es(fecha.month())
}

/// Periodo legible (`ABRIL / 2026`).
pub fn periodo_label(fecha: NaiveDate) -> String {
    format!("{} / {}", month_name_es(fecha.month()), fecha.year())
}

/// Semana fiscal ISO-8601 a partir de una fecha.
///
/// El rango real de ISO es 1..=53. El requerimiento menciona 1..=52/54; la
/// semana 54 solo existe en calendarios fiscales de 53 semanas y no en ISO, por
/// lo que el tope documentado es 53.
pub fn semana_fiscal_iso(fecha: NaiveDate) -> i32 {
    fecha.iso_week().week() as i32
}

/// Nombre del mes en español generado en SQL.
///
/// `TO_CHAR(fecha, 'TMMonth')` devuelve el mes en el idioma configurado en
/// PostgreSQL, que puede no ser español; por eso se traduce con un CASE desde
/// el número de mes (`strftime('%m')`).
fn mes_es_sql(fecha_expr: &str) -> String {
    format!(
        r#"
        CASE CAST(strftime('%m', {fecha}) AS INTEGER)
            WHEN 1 THEN 'ENERO'    WHEN 2 THEN 'FEBRERO'  WHEN 3 THEN 'MARZO'
            WHEN 4 THEN 'ABRIL'    WHEN 5 THEN 'MAYO'      WHEN 6 THEN 'JUNIO'
            WHEN 7 THEN 'JULIO'    WHEN 8 THEN 'AGOSTO'    WHEN 9 THEN 'SEPTIEMBRE'
            WHEN 10 THEN 'OCTUBRE' WHEN 11 THEN 'NOVIEMBRE' WHEN 12 THEN 'DICIEMBRE'
        END
        "#,
        fecha = fecha_expr
    )
}

fn row_get_f64(r: &crate::db::local::Row, idx: usize) -> f64 {
    if let Ok(Some(v)) = r.try_get::<_, Option<f64>>(idx) {
        return v;
    }
    if let Ok(Some(v)) = r.try_get::<_, Option<i32>>(idx) {
        return v as f64;
    }
    if let Ok(Some(v)) = r.try_get::<_, Option<i64>>(idx) {
        return v as f64;
    }
    0.0
}

fn row_get_i32(r: &crate::db::local::Row, idx: usize) -> i32 {
    if let Ok(Some(v)) = r.try_get::<_, Option<i32>>(idx) {
        return v;
    }
    if let Ok(Some(v)) = r.try_get::<_, Option<i64>>(idx) {
        return v as i32;
    }
    0
}

fn row_get_str(r: &crate::db::local::Row, idx: usize) -> String {
    if let Ok(Some(v)) = r.try_get::<_, Option<String>>(idx) {
        return v.trim().to_string();
    }
    String::new()
}

fn row_get_date(r: &crate::db::local::Row, idx: usize) -> Option<NaiveDate> {
    if let Ok(Some(v)) = r.try_get::<_, Option<NaiveDate>>(idx) {
        return Some(v);
    }
    if let Ok(Some(v)) = r.try_get::<_, Option<chrono::NaiveDateTime>>(idx) {
        return Some(v.date());
    }
    if let Ok(Some(v)) = r.try_get::<_, Option<chrono::DateTime<chrono::Utc>>>(idx) {
        return Some(v.date_naive());
    }
    None
}

/// Alcance explícito de lectura del reporte de nóminas (sustituye al `$1` polimórfico).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlcanceNominas {
    Revision(Uuid),
    RegistroPatronal(Uuid),
    Cliente(Uuid),
    Todo,
}

impl AlcanceNominas {
    /// Condición SQL sobre una tabla con columnas id_revision e id_registro_patronal (alias `t`)
    /// y empleado `e` (para el cliente). Usa `$1`, que siempre se pasa con `param()`.
    pub(crate) fn condicion(&self, t: &str, e: &str) -> String {
        match self {
            AlcanceNominas::Revision(_) => format!("{t}.id_revision = $1"),
            AlcanceNominas::RegistroPatronal(_) => format!("{t}.id_registro_patronal = $1"),
            AlcanceNominas::Cliente(_) => format!("{e}.id_cliente = $1"),
            AlcanceNominas::Todo => "($1 IS NULL)".to_string(),
        }
    }

    pub(crate) fn param(&self) -> Option<Uuid> {
        match self {
            AlcanceNominas::Revision(u)
            | AlcanceNominas::RegistroPatronal(u)
            | AlcanceNominas::Cliente(u) => Some(*u),
            AlcanceNominas::Todo => None,
        }
    }
}

/// Expresión SQL del mes normalizado (1..12, o NULL si es inválido) para `reportes_liquidaciones rl`.
pub(crate) const SQL_MES_RL_NOM: &str = "CASE WHEN rl.mes_periodo_int BETWEEN 1 AND 12 THEN rl.mes_periodo_int ELSE CASE UPPER(TRIM(REPLACE(REPLACE(COALESCE(rl.mes_periodo, ''), char(13), ''), char(10), ''))) WHEN 'ENERO' THEN 1 WHEN '1' THEN 1 WHEN '01' THEN 1 WHEN 'FEBRERO' THEN 2 WHEN '2' THEN 2 WHEN '02' THEN 2 WHEN 'MARZO' THEN 3 WHEN '3' THEN 3 WHEN '03' THEN 3 WHEN 'ABRIL' THEN 4 WHEN '4' THEN 4 WHEN '04' THEN 4 WHEN 'MAYO' THEN 5 WHEN '5' THEN 5 WHEN '05' THEN 5 WHEN 'JUNIO' THEN 6 WHEN '6' THEN 6 WHEN '06' THEN 6 WHEN 'JULIO' THEN 7 WHEN '7' THEN 7 WHEN '07' THEN 7 WHEN 'AGOSTO' THEN 8 WHEN '8' THEN 8 WHEN '08' THEN 8 WHEN 'SEPTIEMBRE' THEN 9 WHEN 'SETIEMBRE' THEN 9 WHEN '9' THEN 9 WHEN '09' THEN 9 WHEN 'OCTUBRE' THEN 10 WHEN '10' THEN 10 WHEN 'NOVIEMBRE' THEN 11 WHEN '11' THEN 11 WHEN 'DICIEMBRE' THEN 12 WHEN '12' THEN 12 ELSE NULL END END";

/// Carga las nóminas del reporte desde `reportes_nominas`
/// (la copia filtrada de las nóminas procesadas).
///
/// El reporte muestra TODAS las nóminas activas de `reportes_nominas` cuyos
/// periodos de pago traslapan los periodos de vigencia de los Registros de Obra
/// activos creados por el usuario (`registros_obras.creado_usuario = true`),
/// SIN importar si el empleado existe o no en las cédulas de cuotas.
///
/// - "Días Nóm." se calcula de forma INCLUYENTE entre
///   `fecha_inicial_pago` y `fecha_final_pago`.
/// - "Días Céd." se cruza opcionalmente con `LEFT JOIN` desde
///   `reportes_liquidaciones` (ACTIVO) + `reportes_detalles_liquidaciones` /
///   `reportes_vinculaciones_obras_liquidaciones` del mismo empleado, año y mes
///   (0 cuando el empleado no existe en cédulas).
/// - "Dif." = Días Nóm. - Días Céd.
///
/// Orden: año, mes, NSS, nombre y días.
pub fn fetch_nominas_reporte<C: GenericClient>(
    client: &mut C,
    alcance: AlcanceNominas,
) -> Result<Vec<NominaReporteRowDb>, String> {
    let sql = format!(
        r#"
        WITH per AS (
            SELECT rdn.id_reporte_nomina AS id_nomina,
                   SUM(COALESCE(rdn.importe, 0))
                       FILTER (WHERE UPPER(TRIM(t.nombre)) = 'PERCEPCIONES') AS total_percepciones,
                   SUM(COALESCE(rdn.importe_gravado, 0))
                       FILTER (WHERE UPPER(TRIM(t.nombre)) = 'PERCEPCIONES') AS percep_gravado,
                   SUM(COALESCE(rdn.importe_exento, 0))
                       FILTER (WHERE UPPER(TRIM(t.nombre)) = 'PERCEPCIONES') AS percep_exento,
                   COUNT(*) FILTER (WHERE UPPER(TRIM(t.nombre)) = 'PERCEPCIONES') AS num_percepciones
            FROM reportes_detalles_nominas rdn
            JOIN reportes_nominas rn ON rn.id = rdn.id_reporte_nomina
            JOIN empleados e ON e.id = rn.id_empleado
            JOIN conceptos c ON c.id = rdn.id_concepto
            JOIN tipos_conceptos t ON t.id = c.id_tipo_concepto
            WHERE {COND_RN_E}
              AND rn.estado = 'ACTIVO'
            GROUP BY rdn.id_reporte_nomina
        ),
        ced_rl AS (
            SELECT rl.id,
                   rl.id_empleado,
                   rl.anio_periodo AS anio,
                   {MES_INT_RL} AS mes_num,
                   COALESCE(
                       (SELECT SUM(COALESCE(rdl.dias_registro_obra, 0))
                        FROM reportes_detalles_liquidaciones rdl
                        JOIN registros_obras ro ON ro.id = rdl.id_registro_obra AND ro.activa
                        WHERE rdl.id_reporte_liquidacion = rl.id),
                       (SELECT SUM(COALESCE(rv.dias_registro_obra, 0))
                        FROM reportes_vinculaciones_obras_liquidaciones rv
                        JOIN registros_obras ro ON ro.id = rv.id_registro_obra AND ro.activa
                        WHERE rv.id_reporte_liquidacion = rl.id),
                       0
                   ) AS dias_rl
            FROM reportes_liquidaciones rl
            JOIN empleados e ON e.id = rl.id_empleado
            WHERE rl.estado = 'ACTIVO'
              AND {COND_RL_E}
        ),
        ced AS (
            SELECT id_empleado,
                   anio,
                   mes_num,
                   SUM(dias_rl) AS dias_cedula
            FROM ced_rl
            WHERE mes_num IS NOT NULL
            GROUP BY id_empleado, anio, mes_num
        ),
        base AS (
            SELECT
                rn.id AS id_nomina,
                rn.id_empleado,
                TRIM(COALESCE(e.nombre, '')) AS nombre,
                TRIM(COALESCE(e.nss, '')) AS nss,
                TRIM(COALESCE(e.rfc, '')) AS rfc,
                TRIM(COALESCE(e.curp, '')) AS curp,
                TRIM(COALESCE(rp.registro, '')) AS registro_patronal,
                substr(
                    COALESCE(
                        NULLIF(TRIM(rn.fecha_final_pago), ''),
                        NULLIF(TRIM(rn.fecha_pago), ''),
                        NULLIF(TRIM(rn.fecha_inicial_pago), '')
                    ),
                    1,
                    10
                ) AS fecha_periodo,
                rn.fecha_inicial_pago,
                rn.fecha_final_pago,
                rn.fecha_pago,
                ct.fecha_inicio_relacion_laboral,
                date(substr(TRIM(cf.fecha_emision), 1, 10)) AS fecha_emision_cfdi,
                rn.timbre_fecha,
                COALESCE(rn.num_dias_pagados, 0) AS num_dias_pagados,
                COALESCE(rn.total_sueldos, 0) AS total_sueldos,
                COALESCE(rn.total_gravado, 0) AS total_gravado,
                COALESCE(rn.total_exento, 0) AS total_exento,
                COALESCE(per.total_percepciones, 0) AS total_percepciones,
                COALESCE(per.percep_gravado, 0) AS percep_gravado,
                COALESCE(per.percep_exento, 0) AS percep_exento,
                COALESCE(per.num_percepciones, 0) AS num_percepciones,
                COALESCE(rn.salario_diario_integrado, 0) AS sdi,
                COALESCE(rn.salario_diario_calculado, 0) AS sdi_calc,
                TRIM(COALESCE(rn.tipo_nomina, '')) AS tipo_nomina,
                TRIM(COALESCE(rn.version_nomina, '')) AS version_nomina,
                COALESCE(rn.nombre_archivo, '') AS nombre_archivo,
                TRIM(COALESCE(ct.periodicidad_pago, '')) AS periodicidad
            FROM reportes_nominas rn
            JOIN empleados e ON e.id = rn.id_empleado
            LEFT JOIN nominas n ON n.id = rn.id_nomina
            LEFT JOIN revisiones r ON r.id = rn.id_revision
            LEFT JOIN registros_patronales rp ON rp.id = COALESCE(rn.id_registro_patronal, n.id_registro_patronal, r.id_registro_patronal)
            LEFT JOIN cfdis cf ON cf.id = n.id_cfdi
            LEFT JOIN contratos ct ON ct.id_cfdi = n.id_cfdi
            LEFT JOIN per ON per.id_nomina = rn.id
            WHERE {COND_RN_E}
              AND rn.estado = 'ACTIVO'
        )
        SELECT
            b.id_nomina,
            b.id_empleado,
            b.nombre,
            b.nss,
            b.rfc,
            b.curp,
            b.registro_patronal,
            b.fecha_periodo,
            {MES} AS mes_periodo,
            CAST(strftime('%Y', b.fecha_periodo) AS INTEGER) AS anio_periodo,
            b.fecha_inicial_pago,
            b.fecha_final_pago,
            b.fecha_pago,
            b.fecha_inicio_relacion_laboral,
            b.fecha_emision_cfdi,
            b.timbre_fecha,
            b.num_dias_pagados,
            COALESCE(ced.dias_cedula, 0) AS dias_cedula,
            b.total_sueldos,
            b.total_gravado,
            b.total_exento,
            b.total_percepciones,
            b.percep_gravado,
            b.percep_exento,
            b.num_percepciones,
            b.sdi,
            b.sdi_calc,
            b.tipo_nomina,
            b.periodicidad,
            b.version_nomina,
            b.nombre_archivo
        FROM base b
        LEFT JOIN ced
               ON ced.id_empleado = b.id_empleado
              AND ced.anio = CAST(strftime('%Y', b.fecha_periodo) AS INTEGER)
              AND ced.mes_num = CAST(strftime('%m', b.fecha_periodo) AS INTEGER)
        WHERE b.fecha_periodo IS NOT NULL
        ORDER BY CAST(strftime('%Y', b.fecha_periodo) AS INTEGER) ASC,
                 CAST(strftime('%m', b.fecha_periodo) AS INTEGER) ASC,
                 b.nombre ASC,
                 b.nss ASC,
                 b.fecha_inicial_pago ASC,
                 b.fecha_final_pago ASC
        "#,
        MES = mes_es_sql("b.fecha_periodo"),
        MES_INT_RL = SQL_MES_RL_NOM,
        COND_RN_E = alcance.condicion("rn", "e"),
        COND_RL_E = alcance.condicion("rl", "e"),
    );

    let rows = client
        .query(sql.as_str(), &[&alcance.param()])
        .map_err(|e| format!("Error consultando reporte de nóminas: {}", e))?;

    let mut result = Vec::with_capacity(rows.len());
    for r in &rows {
        let fecha_periodo = row_get_date(r, 7);

        result.push(NominaReporteRowDb {
            id_nomina: r.get(0),
            id_empleado: r.get(1),
            nombre_trabajador: row_get_str(r, 2),
            nss: row_get_str(r, 3),
            rfc: row_get_str(r, 4),
            curp: row_get_str(r, 5),
            registro_patronal: row_get_str(r, 6),
            fecha_periodo,
            mes_periodo: row_get_str(r, 8),
            anio_periodo: row_get_i32(r, 9),
            periodo_str: fecha_periodo.map(periodo_label).unwrap_or_default(),
            semana_fiscal: fecha_periodo.map(semana_fiscal_iso).unwrap_or(0),
            fecha_inicial_pago: row_get_date(r, 10),
            fecha_final_pago: row_get_date(r, 11),
            fecha_pago: row_get_date(r, 12),
            fecha_inicio_relacion_laboral: row_get_date(r, 13),
            fecha_emision_cfdi: row_get_date(r, 14),
            fecha_timbrado: row_get_date(r, 15),
            num_dias_pagados: row_get_f64(r, 16),
            dias_cedula: row_get_f64(r, 17),
            dias_obra: None,
            dias_obra_por_mes: BTreeMap::new(),
            total_sueldos: row_get_f64(r, 18),
            total_gravado: row_get_f64(r, 19),
            total_exento: row_get_f64(r, 20),
            total_percepciones: row_get_f64(r, 21),
            percepciones_gravadas: row_get_f64(r, 22),
            percepciones_exentas: row_get_f64(r, 23),
            num_percepciones: row_get_i32(r, 24),
            salario_diario_integrado: row_get_f64(r, 25),
            salario_diario_calculado: row_get_f64(r, 26),
            tipo_nomina: row_get_str(r, 27),
            periodicidad: row_get_str(r, 28),
            version_nomina: row_get_str(r, 29),
            nombre_archivo: row_get_str(r, 30),
        });
    }

    let revision = match alcance {
        AlcanceNominas::Revision(id) => Some(id),
        _ => None,
    };
    let calendario = cargar_calendario(client, alcance)?;
    aplicar_calendario(&mut result, &calendario, revision);
    Ok(result)
}

/// Condición SQL de alcance del reporte de nóminas para la REVISIÓN `$1`:
/// una nómina (alias `a`) pertenece al reporte si y solo si su periodo de pago
/// traslapa la vigencia de al menos un Registro de Obra activo creado por el usuario
/// (`creado_usuario = true AND activa`) de la revisión `$1`, SIN requerir que el
/// empleado exista en las cédulas de cuotas (`reportes_liquidaciones`).
///
/// Manejo de fechas en ISO-8601 (`YYYY-MM-DD`):
/// - `ro.fecha_fin IS NULL` (o vacía) cubre `ro.fecha_inicio`; `ro.fecha_fin < ro.fecha_inicio`
///   se normaliza con `GREATEST`.
/// - Cualquier subconjunto de `(fecha_inicial_pago, fecha_final_pago, fecha_pago)` nulo o
///   invertido se normaliza en `(nom_ini, nom_fin)`.
/// - Sin obras de usuario activas con fecha de inicio NO hay comodín: nada entra en alcance.
/// Usa solo `$1 = id_revision`.
fn sql_nomina_en_alcance(a: &str) -> String {
    let ini_raw = format!(
        "substr(COALESCE(NULLIF(TRIM({a}.fecha_inicial_pago), ''), NULLIF(TRIM({a}.fecha_pago), ''), NULLIF(TRIM({a}.fecha_final_pago), '')), 1, 10)"
    );
    let fin_raw = format!(
        "substr(COALESCE(NULLIF(TRIM({a}.fecha_final_pago), ''), NULLIF(TRIM({a}.fecha_pago), ''), NULLIF(TRIM({a}.fecha_inicial_pago), '')), 1, 10)"
    );
    let nom_ini = format!("CASE WHEN {ini_raw} <= {fin_raw} THEN {ini_raw} ELSE {fin_raw} END");
    let nom_fin = format!("CASE WHEN {ini_raw} <= {fin_raw} THEN {fin_raw} ELSE {ini_raw} END");
    let obra_ini = "substr(TRIM(ro.fecha_inicio), 1, 10)";
    let obra_fin = "GREATEST(substr(COALESCE(NULLIF(TRIM(ro.fecha_fin), ''), TRIM(ro.fecha_inicio)), 1, 10), substr(TRIM(ro.fecha_inicio), 1, 10))";
    format!(
        r#"EXISTS (
            SELECT 1
            FROM registros_obras ro
            WHERE ro.id_revision = $1
              AND COALESCE(ro.creado_usuario, false) = true
              AND ro.activa
              AND NULLIF(TRIM(ro.fecha_inicio), '') IS NOT NULL
              AND ({nom_ini}) IS NOT NULL
              AND ({nom_fin}) IS NOT NULL
              AND ({nom_fin}) >= {obra_ini}
              AND ({nom_ini}) <= {obra_fin}
        )"#
    )
}

/// Condición SQL: la fila de `reportes_nominas` (alias `rn`) pertenece a la revisión `$1`.
fn sql_reporte_nomina_en_target() -> &'static str {
    "(rn.id_revision = $1)"
}

/// INSERT ... SELECT de nóminas maestras del target hacia `reportes_nominas` (solo las que faltan y que
/// están dentro del alcance de las obras de usuario).
fn sql_insert_sync_nominas() -> String {
    format!(
        r#"
        INSERT INTO reportes_nominas (
            id, id_nomina, id_registro_patronal, id_revision, id_empleado, version_nomina,
            tipo_nomina, fecha_pago, fecha_inicial_pago,
            fecha_final_pago, num_dias_pagados, total_sueldos,
            total_gravado, total_exento, total_otras_deducciones,
            total_impuestos_retenidos,
            salario_base_cotizacion_aportacion,
            salario_diario_integrado, salario_diario_calculado,
            salario_base_cotizacion_aportacion_calculado,
            salario_diario_integrado_calculado,
            timbre_version, timbre_numero_cert_sat,
            timbre_rfc_proveedor_cert, timbre_uuid, timbre_fecha,
            nombre_archivo
        )
        SELECT
            uuidv7(), n.id,
            COALESCE(n.id_registro_patronal, $2),
            $1,
            n.id_empleado, n.version_nomina,
            n.tipo_nomina, n.fecha_pago, n.fecha_inicial_pago,
            n.fecha_final_pago,
            CASE
                WHEN NULLIF(TRIM(n.fecha_inicial_pago), '') IS NOT NULL
                     AND NULLIF(TRIM(n.fecha_final_pago), '') IS NOT NULL
                     AND substr(TRIM(n.fecha_final_pago), 1, 10) >= substr(TRIM(n.fecha_inicial_pago), 1, 10)
                    THEN CAST(julianday(substr(TRIM(n.fecha_final_pago), 1, 10)) - julianday(substr(TRIM(n.fecha_inicial_pago), 1, 10)) AS INTEGER) + 1
                ELSE COALESCE(n.num_dias_pagados, 0)
            END,
            n.total_sueldos,
            n.total_gravado, n.total_exento, n.total_otras_deducciones,
            n.total_impuestos_retenidos,
            n.salario_base_cotizacion_aportacion,
            n.salario_diario_integrado, n.salario_diario_calculado,
            n.salario_base_cotizacion_aportacion_calculado,
            n.salario_diario_integrado_calculado,
            n.timbre_version, n.timbre_numero_cert_sat,
            n.timbre_rfc_proveedor_cert, n.timbre_uuid, n.timbre_fecha,
            n.nombre_archivo
        FROM nominas n
        WHERE (n.id_registro_patronal = $2 OR n.id_revision = $1)
        AND NOT EXISTS (
            SELECT 1 FROM reportes_nominas rn WHERE rn.id_nomina = n.id AND rn.id_revision = $1
        )
        AND {alcance}
        ON CONFLICT DO NOTHING
        "#,
        alcance = sql_nomina_en_alcance("n")
    )
}

/// Marca como `FUERA_ALCANCE` las filas del target que ya no están dentro del alcance de las obras
/// de usuario. Nunca toca filas editadas por el usuario ni sintéticas.
fn sql_marcar_fuera_alcance() -> String {
    format!(
        r#"
        UPDATE reportes_nominas AS rn
        SET estado = 'FUERA_ALCANCE'
        WHERE {target}
          AND rn.estado = 'ACTIVO'
          AND rn.editado_usuario = false
          AND rn.sintetica = false
          AND rn.id_nomina IS NOT NULL
          AND NOT {alcance}
        "#,
        target = sql_reporte_nomina_en_target(),
        alcance = sql_nomina_en_alcance("rn")
    )
}

/// Regresa a `ACTIVO` las filas del target que vuelven a estar dentro del alcance de las obras de usuario.
fn sql_marcar_activo() -> String {
    format!(
        r#"
        UPDATE reportes_nominas AS rn
        SET estado = 'ACTIVO'
        WHERE {target}
          AND rn.estado = 'FUERA_ALCANCE'
          AND rn.editado_usuario = false
          AND rn.sintetica = false
          AND rn.id_nomina IS NOT NULL
          AND {alcance}
        "#,
        target = sql_reporte_nomina_en_target(),
        alcance = sql_nomina_en_alcance("rn")
    )
}

/// Resultado de sincronizar el papel de trabajo de nóminas.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncNominasResumen {
    pub insertadas: usize,
    pub a_fuera_alcance: usize,
    pub a_activo: usize,
}

/// Sincroniza (dentro de `tx`) las nóminas del RP de la revisión hacia `reportes_nominas` de ESA revisión.
/// Incremental y NO destructiva: inserta las que faltan, y las que salen del alcance se marcan
/// `FUERA_ALCANCE` (o regresan a `ACTIVO`). Nunca toca filas `editado_usuario` ni `sintetica`.
pub fn sync_reportes_nominas_revision_tx(
    tx: &mut crate::db::local::Transaction<'_>,
    id_revision: Uuid,
) -> Result<SyncNominasResumen, String> {
    let id_rp: Option<Uuid> = tx
        .query_opt(
            "SELECT id_registro_patronal FROM revisiones WHERE id = $1",
            &[&id_revision],
        )
        .map_err(|e| format!("Error consultando la revisión: {}", e))?
        .ok_or_else(|| "La revisión no existe.".to_string())?
        .get(0);

    let insertadas = tx
        .execute(sql_insert_sync_nominas().as_str(), &[&id_revision, &id_rp])
        .map_err(|e| format!("Error sincronizando nóminas a reportes: {}", e))?;

    let sql_detalles = r#"
        INSERT INTO reportes_detalles_nominas (
            id_reporte_nomina, id_concepto, clave, concepto,
            importe_gravado, importe_exento, importe
        )
        SELECT
            rn.id, dn.id_concepto, dn.clave, dn.concepto,
            dn.importe_gravado, dn.importe_exento, dn.importe
        FROM reportes_nominas rn
        JOIN detalles_nominas dn ON dn.id_nomina = rn.id_nomina
        WHERE NOT EXISTS (
            SELECT 1 FROM reportes_detalles_nominas rdn WHERE rdn.id_reporte_nomina = rn.id
        )
        AND rn.id_nomina IS NOT NULL AND rn.sintetica = false
        AND rn.id_revision = $1
    "#;

    tx.execute(sql_detalles, &[&id_revision])
        .map_err(|e| format!("Error copiando detalles de nóminas a reportes: {}", e))?;

    let a_fuera_alcance = tx
        .execute(sql_marcar_fuera_alcance().as_str(), &[&id_revision])
        .map_err(|e| format!("Error marcando nóminas fuera de alcance: {}", e))?;

    let a_activo = tx
        .execute(sql_marcar_activo().as_str(), &[&id_revision])
        .map_err(|e| format!("Error reactivando nóminas en alcance: {}", e))?;

    let resumen = SyncNominasResumen {
        insertadas: insertadas as usize,
        a_fuera_alcance: a_fuera_alcance as usize,
        a_activo: a_activo as usize,
    };

    if resumen != SyncNominasResumen::default() {
        log::info!(
            "Papel de trabajo de nóminas (revisión {}): {} insertadas, {} fuera de alcance, {} reactivadas",
            id_revision,
            resumen.insertadas,
            resumen.a_fuera_alcance,
            resumen.a_activo
        );
    }

    Ok(resumen)
}

/// Igual que `sync_reportes_nominas_revision_tx`, en su propia transacción.
pub fn sync_reportes_nominas_revision(
    client: &mut Client,
    id_revision: Uuid,
) -> Result<SyncNominasResumen, String> {
    let mut tx = client
        .transaction()
        .map_err(|e| format!("Error iniciando sincronización de nóminas: {}", e))?;
    let resumen = sync_reportes_nominas_revision_tx(&mut tx, id_revision)?;
    tx.commit()
        .map_err(|e| format!("Error confirmando sincronización de nóminas: {}", e))?;
    Ok(resumen)
}

/// Sincroniza el papel de trabajo de nóminas de TODAS las revisiones de un registro patronal.
/// Las nóminas pertenecen al registro patronal: cada revisión del RP recibe su parte.
pub fn sync_reportes_nominas_registro_patronal(
    client: &mut Client,
    id_registro_patronal: Uuid,
) -> Result<SyncNominasResumen, String> {
    let ids: Vec<Uuid> = client
        .query(
            "SELECT id FROM revisiones WHERE id_registro_patronal = $1",
            &[&id_registro_patronal],
        )
        .map_err(|e| format!("Error consultando revisiones del registro patronal: {}", e))?
        .iter()
        .map(|row| row.get(0))
        .collect();

    let mut total = SyncNominasResumen::default();
    for id_rev in ids {
        let parcial = sync_reportes_nominas_revision(client, id_rev)?;
        total.insertadas += parcial.insertadas;
        total.a_fuera_alcance += parcial.a_fuera_alcance;
        total.a_activo += parcial.a_activo;
    }
    Ok(total)
}

/// Clave para reconocer el mismo concepto aunque cambien mayúsculas, acentos o espacios.
pub fn clave_concepto(nombre: &str) -> String {
    let sin_acentos: String = nombre
        .chars()
        .map(|c| match c {
            'á' | 'Á' => 'A',
            'é' | 'É' => 'E',
            'í' | 'Í' => 'I',
            'ó' | 'Ó' => 'O',
            'ú' | 'Ú' | 'ü' | 'Ü' => 'U',
            otro => otro,
        })
        .collect();
    sin_acentos.split_whitespace().collect::<Vec<_>>().join(" ").to_uppercase()
}

/// Primera letra en mayúscula, para el encabezado de la columna.
fn capitalizar(nombre: &str) -> String {
    let limpio = nombre.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut letras = limpio.chars();
    letras.next().map(|c| c.to_uppercase().collect::<String>() + letras.as_str()).unwrap_or_default()
}

/// Percepciones de las nóminas del alcance: encabezados (un concepto por columna, sin repetir) y los montos de
/// cada nómina alineados con ellos. Un concepto que aparece en varios renglones del CFDI se suma.
pub fn fetch_percepciones_por_nomina(
    client: &mut Client,
    alcance: AlcanceNominas,
) -> Result<(Vec<String>, HashMap<Uuid, Vec<f64>>), String> {
    let sql = format!(
        "SELECT rn.id, TRIM(rdn.concepto), COALESCE(rdn.importe, 0) \
         FROM reportes_detalles_nominas rdn \
         JOIN reportes_nominas rn ON rn.id = rdn.id_reporte_nomina \
         JOIN empleados e ON e.id = rn.id_empleado \
         JOIN conceptos c ON c.id = rdn.id_concepto \
         JOIN tipos_conceptos t ON t.id = c.id_tipo_concepto \
         WHERE UPPER(TRIM(t.nombre)) = 'PERCEPCIONES' AND TRIM(rdn.concepto) <> '' \
           AND rn.estado = 'ACTIVO' AND {} \
         ORDER BY rdn.concepto",
        alcance.condicion("rn", "e")
    );
    let filas = client
        .query(sql.as_str(), &[&alcance.param()])
        .map_err(|e| format!("Error consultando percepciones por nómina: {}", e))?;
    let renglones: Vec<(Uuid, String, f64)> = filas.iter().map(|r| (r.get(0), r.get(1), r.get(2))).collect();
    Ok(alinear_percepciones(&renglones))
}

fn alinear_percepciones(renglones: &[(Uuid, String, f64)]) -> (Vec<String>, HashMap<Uuid, Vec<f64>>) {
    let mut encabezados: BTreeMap<String, String> = BTreeMap::new();
    for (_, nombre, _) in renglones {
        encabezados.entry(clave_concepto(nombre)).or_insert_with(|| capitalizar(nombre));
    }
    let columna: HashMap<&String, usize> = encabezados.keys().enumerate().map(|(i, k)| (k, i)).collect();
    let mut montos: HashMap<Uuid, Vec<f64>> = HashMap::new();
    for (id, nombre, importe) in renglones {
        if let Some(i) = columna.get(&clave_concepto(nombre)) {
            montos.entry(*id).or_insert_with(|| vec![0.0; encabezados.len()])[*i] += importe;
        }
    }
    (encabezados.into_values().collect(), montos)
}

/// Obtiene las nóminas procesadas (de la tabla `nominas`) para el resumen
/// de la vista de carga. A diferencia de `fetch_nominas_reporte` (que lee de
/// `reportes_nominas` filtradas), no filtra por obra de usuario ni por días
/// asignados: el resumen muestra lo que se cargó aunque todavía no entre al
/// reporte de ninguna revisión.
///
/// `id_registro_patronal`: solo las nóminas de ese registro patronal (las
/// nóminas pertenecen al RP; sus revisiones las comparten). `None` = todas.
pub fn fetch_all_nominas_for_stats<C: GenericClient>(
    client: &mut C,
    id_registro_patronal: Option<Uuid>,
) -> Result<Vec<NominaReporteRowDb>, String> {
    let sql = format!(
        r#"
        WITH per AS (
            SELECT d.id_nomina,
                   SUM(COALESCE(d.importe, 0))
                       FILTER (WHERE UPPER(TRIM(t.nombre)) = 'PERCEPCIONES') AS total_percepciones,
                   SUM(COALESCE(d.importe_gravado, 0))
                       FILTER (WHERE UPPER(TRIM(t.nombre)) = 'PERCEPCIONES') AS percep_gravado,
                   SUM(COALESCE(d.importe_exento, 0))
                       FILTER (WHERE UPPER(TRIM(t.nombre)) = 'PERCEPCIONES') AS percep_exento,
                   COUNT(*) FILTER (WHERE UPPER(TRIM(t.nombre)) = 'PERCEPCIONES') AS num_percepciones
            FROM detalles_nominas d
            JOIN conceptos c ON c.id = d.id_concepto
            JOIN tipos_conceptos t ON t.id = c.id_tipo_concepto
            GROUP BY d.id_nomina
        ),
        base AS (
            SELECT
                n.id AS id_nomina,
                n.id_empleado,
                TRIM(COALESCE(e.nombre, '')) AS nombre,
                TRIM(COALESCE(e.nss, '')) AS nss,
                TRIM(COALESCE(e.rfc, '')) AS rfc,
                TRIM(COALESCE(e.curp, '')) AS curp,
                TRIM(COALESCE(rp.registro, '')) AS registro_patronal,
                COALESCE(n.fecha_final_pago, n.fecha_pago, n.fecha_inicial_pago) AS fecha_periodo,
                n.fecha_inicial_pago,
                n.fecha_final_pago,
                n.fecha_pago,
                ct.fecha_inicio_relacion_laboral,
                date(substr(TRIM(cf.fecha_emision), 1, 10)) AS fecha_emision_cfdi,
                n.timbre_fecha,
                COALESCE(n.num_dias_pagados, 0) AS num_dias_pagados,
                COALESCE(n.total_sueldos, 0) AS total_sueldos,
                COALESCE(n.total_gravado, 0) AS total_gravado,
                COALESCE(n.total_exento, 0) AS total_exento,
                COALESCE(per.total_percepciones, 0) AS total_percepciones,
                COALESCE(per.percep_gravado, 0) AS percep_gravado,
                COALESCE(per.percep_exento, 0) AS percep_exento,
                COALESCE(per.num_percepciones, 0) AS num_percepciones,
                COALESCE(n.salario_diario_integrado, 0) AS sdi,
                COALESCE(n.salario_diario_calculado, 0) AS sdi_calc,
                TRIM(COALESCE(n.tipo_nomina, '')) AS tipo_nomina,
                TRIM(COALESCE(n.version_nomina, '')) AS version_nomina,
                COALESCE(n.nombre_archivo, '') AS nombre_archivo,
                TRIM(COALESCE(ct.periodicidad_pago, '')) AS periodicidad
            FROM nominas n
            JOIN empleados e ON e.id = n.id_empleado
            LEFT JOIN revisiones r ON r.id = n.id_revision
            LEFT JOIN registros_patronales rp ON rp.id = COALESCE(n.id_registro_patronal, r.id_registro_patronal)
            LEFT JOIN cfdis cf ON cf.id = n.id_cfdi
            LEFT JOIN contratos ct ON ct.id_cfdi = n.id_cfdi
            LEFT JOIN per ON per.id_nomina = n.id
            WHERE ($1 IS NULL OR COALESCE(n.id_registro_patronal, r.id_registro_patronal) = $1)
        )
        SELECT
            b.id_nomina,
            b.id_empleado,
            b.nombre,
            b.nss,
            b.rfc,
            b.curp,
            b.registro_patronal,
            b.fecha_periodo,
            {MES} AS mes_periodo,
            CAST(strftime('%Y', b.fecha_periodo) AS INTEGER) AS anio_periodo,
            b.fecha_inicial_pago,
            b.fecha_final_pago,
            b.fecha_pago,
            b.fecha_inicio_relacion_laboral,
            b.fecha_emision_cfdi,
            b.timbre_fecha,
            b.num_dias_pagados,
            0.0 AS dias_cedula,
            b.total_sueldos,
            b.total_gravado,
            b.total_exento,
            b.total_percepciones,
            b.percep_gravado,
            b.percep_exento,
            b.num_percepciones,
            b.sdi,
            b.sdi_calc,
            b.tipo_nomina,
            b.periodicidad,
            b.version_nomina,
            b.nombre_archivo
        FROM base b
        WHERE b.fecha_periodo IS NOT NULL
        ORDER BY b.fecha_periodo DESC, b.nombre ASC
        "#,
        MES = mes_es_sql("b.fecha_periodo")
    );

    let rows = client
        .query(sql.as_str(), &[&id_registro_patronal])
        .map_err(|e| format!("Error consultando nóminas para estadísticas: {}", e))?;

    let mut result = Vec::with_capacity(rows.len());
    for r in &rows {
        let fecha_periodo = row_get_date(r, 7);

        result.push(NominaReporteRowDb {
            id_nomina: r.get(0),
            id_empleado: r.get(1),
            nombre_trabajador: row_get_str(r, 2),
            nss: row_get_str(r, 3),
            rfc: row_get_str(r, 4),
            curp: row_get_str(r, 5),
            registro_patronal: row_get_str(r, 6),
            fecha_periodo,
            mes_periodo: row_get_str(r, 8),
            anio_periodo: row_get_i32(r, 9),
            periodo_str: fecha_periodo.map(periodo_label).unwrap_or_default(),
            semana_fiscal: fecha_periodo.map(semana_fiscal_iso).unwrap_or(0),
            fecha_inicial_pago: row_get_date(r, 10),
            fecha_final_pago: row_get_date(r, 11),
            fecha_pago: row_get_date(r, 12),
            fecha_inicio_relacion_laboral: row_get_date(r, 13),
            fecha_emision_cfdi: row_get_date(r, 14),
            fecha_timbrado: row_get_date(r, 15),
            num_dias_pagados: row_get_f64(r, 16),
            dias_cedula: row_get_f64(r, 17),
            dias_obra: None,
            dias_obra_por_mes: BTreeMap::new(),
            total_sueldos: row_get_f64(r, 18),
            total_gravado: row_get_f64(r, 19),
            total_exento: row_get_f64(r, 20),
            total_percepciones: row_get_f64(r, 21),
            percepciones_gravadas: row_get_f64(r, 22),
            percepciones_exentas: row_get_f64(r, 23),
            num_percepciones: row_get_i32(r, 24),
            salario_diario_integrado: row_get_f64(r, 25),
            salario_diario_calculado: row_get_f64(r, 26),
            tipo_nomina: row_get_str(r, 27),
            periodicidad: row_get_str(r, 28),
            version_nomina: row_get_str(r, 29),
            nombre_archivo: row_get_str(r, 30),
        });
    }

    Ok(result)
}
#[derive(Debug, Clone)]
pub struct NominaPercepcionDb {
    pub clave: String,
    pub concepto: String,
    pub tipo_sat: String,
    pub importe_gravado: f64,
    pub importe_exento: f64,
    pub importe: f64,
}

pub fn fetch_percepciones_nomina(
    client: &mut Client,
    id_reporte_nomina: Uuid,
) -> Result<Vec<NominaPercepcionDb>, String> {
    let rows = client
        .query(
            r#"
            SELECT TRIM(COALESCE(rdn.clave, '')) AS clave,
                   TRIM(COALESCE(rdn.concepto, '')) AS concepto,
                   TRIM(COALESCE(c.tipo, '')) AS tipo_sat,
                   COALESCE(rdn.importe_gravado, 0),
                   COALESCE(rdn.importe_exento, 0),
                   COALESCE(rdn.importe, 0)
            FROM reportes_detalles_nominas rdn
            JOIN conceptos c ON c.id = rdn.id_concepto
            JOIN tipos_conceptos t ON t.id = c.id_tipo_concepto
            WHERE rdn.id_reporte_nomina = $1
              AND UPPER(TRIM(t.nombre)) = 'PERCEPCIONES'
            ORDER BY rdn.clave ASC, rdn.concepto ASC
            "#,
            &[&id_reporte_nomina],
        )
        .map_err(|e| format!("Error consultando percepciones de la nómina: {}", e))?;

    Ok(rows
        .iter()
        .map(|r| NominaPercepcionDb {
            clave: row_get_str(r, 0),
            concepto: row_get_str(r, 1),
            tipo_sat: row_get_str(r, 2),
            importe_gravado: row_get_f64(r, 3),
            importe_exento: row_get_f64(r, 4),
            importe: row_get_f64(r, 5),
        })
        .collect())
}

/// Resumen agregado de las filas ya filtradas, para los KPIs del encabezado.
pub fn summarize_nominas(rows: &[NominaReporteRowDb]) -> NominaReporteSummaryDb {
    let mut empleados: HashSet<Uuid> = HashSet::new();
    // La cédula es del mes completo: con varios recibos en el mes cuenta una sola vez por trabajador.
    let mut meses_contados: HashSet<(Uuid, i32, u32)> = HashSet::new();
    let mut s = NominaReporteSummaryDb {
        total_nominas: rows.len(),
        ..Default::default()
    };
    for r in rows {
        empleados.insert(r.id_empleado);
        let primera_del_mes =
            meses_contados.insert((r.id_empleado, r.anio_periodo, month_num_from_es(&r.mes_periodo)));
        let dias_cedula = if primera_del_mes { r.dias_cedula } else { 0.0 };
        s.dias_pagados += r.num_dias_pagados;
        s.dias_obra += r.dias_obra.unwrap_or(r.num_dias_pagados);
        s.dias_cedula += dias_cedula;
        s.total_percepciones += r.total_percepciones;
        if r.dias_cedula <= 0.0 {
            s.nominas_sin_cedula += 1;
        }

        // Estadísticas por mes
        let fecha_periodo = r.fecha_periodo.unwrap_or(NaiveDate::from_ymd_opt(1970, 1, 1).unwrap());
        let mes_key = format!("{}-{:02}", fecha_periodo.year(), fecha_periodo.month());
        let mes_entry = s.totales_por_mes.entry(mes_key).or_default();
        mes_entry.total_nominas += 1;
        mes_entry.dias_pagados += r.num_dias_pagados;
        mes_entry.dias_cedula += dias_cedula;
        mes_entry.total_percepciones += r.total_percepciones;
        if r.dias_cedula <= 0.0 {
            mes_entry.nominas_sin_cedula += 1;
        }

        let emp_entry = mes_entry.empleados.entry(r.id_empleado).or_insert_with(|| EmpleadoMesStats {
            nombre: r.nombre_trabajador.clone(),
            nss: r.nss.clone(),
            dias_pagados: 0.0,
            total_percepciones: 0.0,
            dias_cedula: 0.0,
        });
        emp_entry.dias_pagados += r.num_dias_pagados;
        emp_entry.total_percepciones += r.total_percepciones;
        emp_entry.dias_cedula += dias_cedula;
    }
    // Contar empleados únicos por mes
    for mes in s.totales_por_mes.values_mut() {
        mes.empleados_unicos = mes.empleados.len();
    }
    s.total_empleados = empleados.len();
    s
}
 
pub fn month_num_from_es(mes: &str) -> u32 {
    mes_reconocido(mes).unwrap_or(1)
}

/// Número de mes por su nombre o su número. `None` si el texto no es un mes, para no tomarlo como enero.
pub fn mes_reconocido(mes: &str) -> Option<u32> {
    let limpio = mes.trim().to_uppercase();
    Some(match limpio.as_str() {
        "ENERO" => 1,
        "FEBRERO" => 2,
        "MARZO" => 3,
        "ABRIL" => 4,
        "MAYO" => 5,
        "JUNIO" => 6,
        "JULIO" => 7,
        "AGOSTO" => 8,
        "SEPTIEMBRE" | "SETIEMBRE" => 9,
        "OCTUBRE" => 10,
        "NOVIEMBRE" => 11,
        "DICIEMBRE" => 12,
        otro => return otro.parse().ok().filter(|m| (1..=12).contains(m)),
    })
}

#[derive(Debug, Clone)]
pub struct RegistroPatronalTotalDb {
    pub registro_patronal: String,
    pub obra_numero: String,
    pub tipo_obra: String,
    pub total_dias_cedula: f64,
}

/// Obtiene el total de días Cédula de cada registro patronal / obra
/// que el usuario creó en la base de datos (creado_usuario = true),
/// no las que se crearon automáticamente desde la cédula.
pub fn fetch_totales_dias_cedula_por_registro_patronal(
    client: &mut Client,
    alcance: AlcanceNominas,
) -> Result<Vec<RegistroPatronalTotalDb>, String> {
    let sql = format!(
        r#"
        SELECT
            TRIM(COALESCE(rp.registro, 'SIN REGISTRO')) AS registro_patronal,
            TRIM(COALESCE(ro.numero, 'SIN NÚMERO')) AS obra_numero,
            TRIM(COALESCE(ro.tipo_obra, '')) AS tipo_obra,
            SUM(COALESCE(rv.dias_registro_obra, 0)) AS total_dias_cedula
        FROM registros_obras ro
        JOIN registros_patronales rp ON rp.id = ro.id_registro_patronal
        LEFT JOIN reportes_vinculaciones_obras_liquidaciones rv ON rv.id_registro_obra = ro.id
        WHERE COALESCE(ro.creado_usuario, false) = true
          AND ro.activa
          AND {COND_RO_RP}
        GROUP BY rp.registro, ro.numero, ro.tipo_obra
        ORDER BY rp.registro ASC, ro.numero ASC
    "#,
        COND_RO_RP = alcance.condicion("ro", "rp")
    );

    let rows = client
        .query(sql.as_str(), &[&alcance.param()])
        .map_err(|e| format!("Error consultando totales de días cédula por registro patronal: {}", e))?;

    Ok(rows
        .iter()
        .map(|r| RegistroPatronalTotalDb {
            registro_patronal: row_get_str(r, 0),
            obra_numero: row_get_str(r, 1),
            tipo_obra: row_get_str(r, 2),
            total_dias_cedula: row_get_f64(r, 3),
        })
        .collect())
}

/// Verifica si un empleado cuenta con registro de BAJA en la cédula de liquidaciones
/// para el periodo especificado.
pub fn check_empleado_tiene_baja_periodo(
    client: &mut Client,
    id_empleado: Uuid,
    mes: &str,
    anio: i32,
) -> Result<bool, String> {
    let row = client
        .query_opt(
            r#"
            SELECT 1
            FROM reportes_liquidaciones rl
            JOIN reportes_detalles_liquidaciones rdl ON rdl.id_reporte_liquidacion = rl.id
            WHERE rl.id_empleado = $1
              AND UPPER(TRIM(rl.mes_periodo)) = UPPER(TRIM($2))
              AND rl.anio_periodo = $3
              AND UPPER(TRIM(rdl.clave)) = 'BAJA'
            LIMIT 1
            "#,
            &[&id_empleado, &mes, &(anio as i16)],
        )
        .map_err(|e| format!("Error verificando baja de empleado: {}", e))?;
    Ok(row.is_some())
}

#[derive(Debug, Clone)]
pub struct NominaConceptoEditableDb {
    pub id_detalle: Uuid,
    pub id_concepto: Uuid,
    pub clave: String,
    pub concepto: String,
    pub importe_original: f64,
    pub importe: f64,
}

/// Carga los conceptos editables de una nómina desde `reportes_detalles_nominas`.
pub fn fetch_conceptos_nomina_detalle(
    client: &mut Client,
    id_reporte_nomina: Uuid,
) -> Result<Vec<NominaConceptoEditableDb>, String> {
    let rows = client
        .query(
            r#"
            SELECT rdn.id, rdn.id_concepto, TRIM(COALESCE(rdn.clave, '')),
                   TRIM(COALESCE(rdn.concepto, '')), COALESCE(rdn.importe, 0)
            FROM reportes_detalles_nominas rdn
            JOIN conceptos c ON c.id = rdn.id_concepto
            JOIN tipos_conceptos t ON t.id = c.id_tipo_concepto
            WHERE rdn.id_reporte_nomina = $1
              AND UPPER(TRIM(t.nombre)) = 'PERCEPCIONES'
            ORDER BY rdn.clave ASC, rdn.concepto ASC
            "#,
            &[&id_reporte_nomina],
        )
        .map_err(|e| format!("Error consultando conceptos editables: {}", e))?;

    Ok(rows
        .iter()
        .map(|r| NominaConceptoEditableDb {
            id_detalle: r.get(0),
            id_concepto: r.get(1),
            clave: row_get_str(r, 2),
            concepto: row_get_str(r, 3),
            importe_original: row_get_f64(r, 4),
            importe: row_get_f64(r, 4),
        })
        .collect())
}

/// Actualiza los días y percepciones de una nómina en `reportes_nominas` y `reportes_detalles_nominas`.
pub fn update_dias_y_conceptos_nomina(
    client: &mut Client,
    id_reporte_nomina: Uuid,
    nuevos_dias: f64,
    conceptos: &[(Uuid, f64)],
) -> Result<(), String> {
    let mut tx = client
        .transaction()
        .map_err(|e| format!("Error iniciando transacción de edición de nómina: {}", e))?;

    let mut total: f64 = 0.0;
    for (id_det, nuevo_imp) in conceptos {
        total += *nuevo_imp;
        tx.execute(
            "UPDATE reportes_detalles_nominas SET importe = $2 WHERE id = $1",
            &[id_det, nuevo_imp],
        )
        .map_err(|e| format!("Error actualizando detalle de percepción {}: {}", id_det, e))?;
    }

    tx.execute(
        r#"
        UPDATE reportes_nominas
        SET num_dias_pagados = $2,
            total_sueldos = $3,
            total_gravado = $3,
            editado_usuario = true
        WHERE id = $1
        "#,
        &[&id_reporte_nomina, &nuevos_dias, &total],
    )
    .map_err(|e| format!("Error actualizando reporte de nómina: {}", e))?;

    tx.commit()
        .map_err(|e| format!("Error confirmando edición de nómina: {}", e))?;

    Ok(())
}

#[derive(Debug, Clone)]
pub struct NominaFaltanteDb {
    pub id_empleado: Uuid,
    pub nombre_trabajador: String,
    pub nss: String,
    pub rfc: String,
    pub mes_periodo: String,
    pub anio_periodo: i32,
    pub dias_cedula: f64,
    pub dias_nomina_actuales: f64,
    pub dias_faltantes: f64,
    /// Primer día sin nómina.
    pub desde: NaiveDate,
    pub clave: String,
    pub is_baja: bool,
    pub id_template_sugerido: Option<Uuid>,
    pub template_label: String,
    pub template_dias: f64,
}

/// Días de la obra que ningún recibo cubre, por trabajador y mes, según los días asignados en las cédulas.
/// `filas` son las nóminas del mismo alcance.
pub fn fetch_nominas_faltantes(
    client: &mut Client,
    alcance: AlcanceNominas,
    filas: &[NominaReporteRowDb],
) -> Result<Vec<NominaFaltanteDb>, String> {
    let revision = match alcance {
        AlcanceNominas::Revision(id) => Some(id),
        _ => None,
    };
    let calendario = cargar_calendario(client, alcance)?;
    let mut rangos: HashMap<Uuid, Vec<(NaiveDate, NaiveDate)>> = HashMap::new();
    for f in filas {
        if let Some(r) = f.rango_pago() {
            rangos.entry(f.id_empleado).or_default().push(r);
        }
    }

    // Un renglón por trabajador y mes; la clave es la de su último movimiento del mes.
    let sql = format!(
        r#"
        SELECT rl.id_empleado, TRIM(COALESCE(e.nombre, '')), TRIM(COALESCE(e.nss, '')), TRIM(COALESCE(e.rfc, '')),
               rl.anio_periodo, {MES} AS mes_num,
               COALESCE(MAX((SELECT NULLIF(TRIM(d.clave), '') FROM reportes_detalles_liquidaciones d
                             WHERE d.id_reporte_liquidacion = rl.id
                             ORDER BY d.fecha DESC NULLS LAST, d.id DESC LIMIT 1)), 'NORMAL')
        FROM reportes_liquidaciones rl
        JOIN empleados e ON e.id = rl.id_empleado
        WHERE rl.estado = 'ACTIVO' AND {COND}
        GROUP BY rl.id_empleado, e.nombre, e.nss, e.rfc, rl.anio_periodo, mes_num
        ORDER BY rl.anio_periodo, mes_num, 2
        "#,
        MES = SQL_MES_RL_NOM,
        COND = alcance.condicion("rl", "e"),
    );
    let rows = client
        .query(sql.as_str(), &[&alcance.param()])
        .map_err(|e| format!("Error consultando nóminas faltantes: {}", e))?;

    let mut result = Vec::with_capacity(rows.len());
    for r in &rows {
        let emp_id: Uuid = r.get(0);
        let anio = row_get_i32(r, 4);
        let mes = u32::try_from(row_get_i32(r, 5)).unwrap_or(0);
        let Some((ini_mes, fin_mes)) = limites_mes(anio, mes) else { continue };
        let en_obra = calendario.dias_en_obra(emp_id, revision, ini_mes, fin_mes);
        let sin_cubrir: Vec<NaiveDate> = en_obra
            .iter()
            .copied()
            .filter(|d| !rangos.get(&emp_id).is_some_and(|v| v.iter().any(|(i, f)| d >= i && d <= f)))
            .collect();
        let Some(desde) = sin_cubrir.first().copied() else { continue };
        let clave = row_get_str(r, 6);
        let is_baja = clave.to_uppercase().contains("BAJA");

        // Buscar plantilla más reciente disponible para este empleado
        let template_row = client.query_opt(
            r#"
            SELECT rn.id, COALESCE(rn.num_dias_pagados, 0),
                   COALESCE(rn.fecha_final_pago, rn.fecha_pago, rn.fecha_inicial_pago)
            FROM reportes_nominas rn
            WHERE rn.id_empleado = $1
              AND rn.estado = 'ACTIVO'
            ORDER BY COALESCE(rn.fecha_final_pago, rn.fecha_pago, rn.fecha_inicial_pago) DESC NULLS LAST
            LIMIT 1
            "#,
            &[&emp_id],
        ).ok().flatten();

        let (tpl_id, tpl_dias, tpl_label) = if let Some(t) = template_row {
            let tid: Uuid = t.get(0);
            let td: f64 = t.get(1);
            let tf: Option<NaiveDate> = t.get(2);
            let lbl = tf.map(|d| format!("{}/{} ({}d)", month_name_es(d.month()), d.year(), td))
                .unwrap_or_else(|| format!("Plantilla ({}d)", td));
            (Some(tid), td, lbl)
        } else {
            (None, 0.0, "Sin plantilla previa".to_string())
        };

        result.push(NominaFaltanteDb {
            id_empleado: emp_id,
            nombre_trabajador: row_get_str(r, 1),
            nss: row_get_str(r, 2),
            rfc: row_get_str(r, 3),
            mes_periodo: month_name_es(mes).to_string(),
            anio_periodo: anio,
            dias_cedula: en_obra.len() as f64,
            dias_nomina_actuales: (en_obra.len() - sin_cubrir.len()) as f64,
            dias_faltantes: sin_cubrir.len() as f64,
            desde,
            clave,
            is_baja,
            id_template_sugerido: tpl_id,
            template_label: tpl_label,
            template_dias: tpl_dias,
        });
    }

    Ok(result)
}

/// Clona una nómina plantilla hacia un nuevo periodo destino aplicando la fórmula
/// proporcional: (Concepto Percepcion / Valor dia original) * dias usuario.
pub fn create_nomina_from_template<C: GenericClient>(
    client: &mut C,
    id_empleado: Uuid,
    id_template: Uuid,
    target_mes: &str,
    target_anio: i32,
    target_dias: f64,
    desde: Option<NaiveDate>,
    conceptos_custom: Option<&[(Uuid, f64)]>,
) -> Result<Uuid, String> {
    let tpl_row = client
        .query_opt(
            r#"
            SELECT rn.id_revision, rn.version_nomina, rn.tipo_nomina,
                   COALESCE(rn.num_dias_pagados, 1.0),
                   COALESCE(rn.salario_base_cotizacion_aportacion, 0),
                   COALESCE(rn.salario_diario_integrado, 0),
                   COALESCE(rn.salario_diario_calculado, 0),
                   rn.nombre_archivo,
                   rn.id_registro_patronal
            FROM reportes_nominas rn
            WHERE rn.id = $1
            LIMIT 1
            "#,
            &[&id_template],
        )
        .map_err(|e| format!("Error consultando nómina plantilla: {}", e))?
        .ok_or_else(|| "No se encontró la nómina plantilla especificada".to_string())?;

    let id_revision: Option<Uuid> = tpl_row.get(0);
    let version_nomina: Option<String> = tpl_row.get(1);
    let tipo_nomina: Option<String> = tpl_row.get(2);
    let dias_plantilla: f64 = tpl_row.get(3);
    let sbc: f64 = tpl_row.get(4);
    let sdi: f64 = tpl_row.get(5);
    let sdi_calc: f64 = tpl_row.get(6);
    let nombre_archivo: Option<String> = tpl_row.get(7);
    let id_registro_patronal: Option<Uuid> = tpl_row.get(8);

    let mes_num = month_num_from_es(target_mes);
    let f_inicio = match desde {
        Some(d) => d,
        None => NaiveDate::from_ymd_opt(target_anio, mes_num, 1)
            .ok_or_else(|| format!("El mes de destino «{target_mes}» no es válido"))?,
    };
    let dias_i64 = (target_dias.round() as i64).max(1);
    let f_fin = f_inicio + chrono::Duration::days(dias_i64 - 1);
    let f_pago = f_fin;

    let new_id = Uuid::now_v7();

    let tpl_detalles = client
        .query(
            r#"
            SELECT rdn.id, rdn.id_concepto, rdn.clave, rdn.concepto,
                   COALESCE(rdn.importe, 0)
            FROM reportes_detalles_nominas rdn
            JOIN conceptos c ON c.id = rdn.id_concepto
            JOIN tipos_conceptos t ON t.id = c.id_tipo_concepto
            WHERE rdn.id_reporte_nomina = $1
              AND UPPER(TRIM(t.nombre)) = 'PERCEPCIONES'
            "#,
            &[&id_template],
        )
        .map_err(|e| format!("Error consultando detalles de la plantilla: {}", e))?;

    let mut total_sueldos: f64 = 0.0;
    let factor = if dias_plantilla > 0.0 { target_dias / dias_plantilla } else { 1.0 };

    let mut detalles_to_insert: Vec<(Uuid, String, String, f64)> = Vec::new();
    for row in &tpl_detalles {
        let id_conc: Uuid = row.get(1);
        let clave = row_get_str(row, 2);
        let conc = row_get_str(row, 3);
        let imp_orig = row_get_f64(row, 4);

        let imp_final = if let Some(custom) = conceptos_custom {
            custom.iter().find(|(cid, _)| *cid == id_conc).map(|(_, v)| *v)
                .unwrap_or_else(|| (imp_orig * factor * 100.0).round() / 100.0)
        } else {
            (imp_orig * factor * 100.0).round() / 100.0
        };

        total_sueldos += imp_final;
        detalles_to_insert.push((id_conc, clave, conc, imp_final));
    }

    client
        .execute(
            r#"
            INSERT INTO reportes_nominas (
                id, id_registro_patronal, id_revision, id_empleado, version_nomina,
                tipo_nomina, fecha_pago, fecha_inicial_pago,
                fecha_final_pago, num_dias_pagados, total_sueldos,
                total_gravado, total_exento, total_otras_deducciones,
                total_impuestos_retenidos,
                salario_base_cotizacion_aportacion,
                salario_diario_integrado, salario_diario_calculado,
                nombre_archivo, sintetica, editado_usuario
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $11, 0.0, 0.0, 0.0, $12, $13, $14, $15, true, true)
            "#,
            &[
                &new_id,
                &id_registro_patronal,
                &id_revision,
                &id_empleado,
                &version_nomina,
                &tipo_nomina,
                &f_pago,
                &f_inicio,
                &f_fin,
                &target_dias,
                &total_sueldos,
                &sbc,
                &sdi,
                &sdi_calc,
                &nombre_archivo,
            ],
        )
        .map_err(|e| format!("Error creando nómina en reportes_nominas: {}", e))?;

    for (id_conc, clave, conc, imp) in detalles_to_insert {
        client
            .execute(
                r#"
                INSERT INTO reportes_detalles_nominas (
                    id, id_reporte_nomina, id_concepto, clave, concepto,
                    importe_gravado, importe_exento, importe
                )
                VALUES (uuidv7(), $1, $2, $3, $4, $5, 0.0, $5)
                "#,
                &[&new_id, &id_conc, &clave, &conc, &imp],
            )
            .map_err(|e| format!("Error insertando detalle de nómina: {}", e))?;
    }

    Ok(new_id)
}

#[derive(Debug, Clone)]
pub struct NominaFaltanteCreateRequest {
    pub id_empleado: Uuid,
    pub id_template: Uuid,
    pub target_mes: String,
    pub target_anio: i32,
    pub target_dias: f64,
    pub desde: Option<NaiveDate>,
}

/// Creación masiva de nóminas faltantes usando plantillas disponibles, todas o ninguna.
pub fn create_bulk_missing_nominas(
    client: &mut Client,
    requests: &[NominaFaltanteCreateRequest],
) -> Result<usize, String> {
    let mut tx = client.transaction().map_err(|e| format!("Creando nóminas faltantes: {e}"))?;
    for req in requests {
        create_nomina_from_template(
            &mut tx,
            req.id_empleado,
            req.id_template,
            &req.target_mes,
            req.target_anio,
            req.target_dias,
            req.desde,
            None,
        )
        .map_err(|e| format!("{} {}: {e}", req.target_mes, req.target_anio))?;
    }
    tx.commit().map_err(|e| format!("Creando nóminas faltantes: {e}"))?;
    Ok(requests.len())
}

 /// Verifica si existen cédulas para una revisión dada.
pub fn check_cedulas_exists(
    client: &mut Client,
    revision_id: Uuid,
) -> Result<bool, String> {
    let row = client.query_opt(
        r#"
        SELECT 1 FROM liquidaciones l
        JOIN revisiones r ON r.id_registro_patronal = l.id_registro_patronal
        WHERE r.id = $1 LIMIT 1
        "#,
        &[&revision_id],
    ).map_err(|e| format!("Error verificando cédulas: {}", e))?;
    Ok(row.is_some())
}

/// Verifica si existen nóminas para una revisión o registro patronal dado.
pub fn check_nominas_exists(
    client: &mut Client,
    target_id: Uuid,
) -> Result<bool, String> {
    let row = client.query_opt(
        r#"
        SELECT 1 FROM nominas n
        WHERE n.id_registro_patronal = $1
           OR n.id_revision = $1
           OR EXISTS (
               SELECT 1 FROM revisiones r
               WHERE r.id = $1 AND (r.id_registro_patronal = n.id_registro_patronal OR r.id = n.id_revision)
           )
           OR EXISTS (
               SELECT 1 FROM registros_patronales rp
               WHERE rp.id_cliente = $1 AND rp.id = n.id_registro_patronal
           )
        LIMIT 1
        "#,
        &[&target_id],
    ).map_err(|e| format!("Error verificando nóminas: {}", e))?;
    Ok(row.is_some())
}

/// Verifica si existen reportes de liquidaciones para una revisión dada.
pub fn check_reportes_liquidaciones_exists(
    client: &mut Client,
    revision_id: Uuid,
) -> Result<bool, String> {
    let row = client.query_opt(
        r#"
        SELECT 1 FROM reportes_liquidaciones rl
        JOIN revisiones r ON r.id_registro_patronal = rl.id_registro_patronal
        WHERE r.id = $1 LIMIT 1
        "#,
        &[&revision_id],
    ).map_err(|e| format!("Error verificando reportes liquidaciones: {}", e))?;
    Ok(row.is_some())
}

/// Verifica si existen registros de obras para una revisión dada.
pub fn check_registros_obras_exists(
    client: &mut Client,
    revision_id: Uuid,
) -> Result<bool, String> {
    let row = client.query_opt(
        "SELECT 1 FROM registros_obras WHERE id_revision = $1 AND activa LIMIT 1",
        &[&revision_id],
    ).map_err(|e| format!("Error verificando registros de obras: {}", e))?;
    Ok(row.is_some())
}

/// Verifica la existencia de datos para todos los módulos de una revisión
/// y actualiza las propiedades en AppData.
pub fn check_all_data_exists(
    client: &mut Client,
    revision_id: Uuid,
) -> Result<(bool, bool, bool, bool), String> {
    let cedulas = check_cedulas_exists(client, revision_id)?;
    let nominas = check_nominas_exists(client, revision_id)?;
    let reportes = check_reportes_liquidaciones_exists(client, revision_id)?;
    let obras = check_registros_obras_exists(client, revision_id)?;
    Ok((cedulas, nominas, reportes, obras))
}

/// Cuántas nóminas hay y por qué podrían no aparecer en el reporte de nóminas de una revisión.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiagnosticoAlcanceNominas {
    /// Nóminas del registro patronal de la revisión (o ligadas a la revisión).
    pub nominas_registro_patronal: i64,
    /// Filas ACTIVO del reporte de nóminas de la revisión.
    pub en_reporte: i64,
    /// Registros de obra creados por el usuario y activos en la revisión.
    pub obras_usuario: i64,
    /// Registros de obra creados por el usuario, activos y con fecha de inicio capturada.
    pub obras_con_fechas: i64,
    /// Tramos con días (> 0) asignados a esas obras (informativo).
    pub tramos_asignados: i64,
}

impl DiagnosticoAlcanceNominas {
    /// Explica al usuario por qué hay nóminas cargadas pero el reporte de nóminas está vacío.
    /// Devuelve `None` si no hay nada que explicar (no hay nóminas o ya aparecen en el reporte).
    pub fn motivo_sin_nominas(&self) -> Option<String> {
        if self.nominas_registro_patronal == 0 || self.en_reporte > 0 {
            return None;
        }
        let n = self.nominas_registro_patronal;
        let texto = if self.obras_usuario == 0 {
            format!(
                "Hay {n} nómina(s) cargadas del registro patronal, pero esta revisión todavía no tiene Registros de Obra creados por ti. Crea la obra en Registros de Obras (F5) con sus fechas de vigencia; entonces las nóminas del periodo aparecerán aquí."
            )
        } else if self.obras_con_fechas == 0 {
            format!(
                "Hay {n} nómina(s) cargadas del registro patronal, pero tus Registros de Obra activos en esta revisión todavía no tienen fecha de inicio capturada. Captura las fechas de vigencia en Registros de Obras (F5) para mostrar las nóminas de esos periodos."
            )
        } else {
            format!(
                "Hay {n} nómina(s) cargadas del registro patronal, pero ninguna coincide con las fechas de vigencia de los Registros de Obra activos de esta revisión."
            )
        };
        Some(texto)
    }
}

/// Diagnostica el alcance de las nóminas de una revisión (una sola consulta).
pub fn diagnosticar_alcance_nominas<C: GenericClient>(
    client: &mut C,
    id_revision: Uuid,
) -> Result<DiagnosticoAlcanceNominas, String> {
    let row = client
        .query_one(
            r#"
            SELECT
              (SELECT COUNT(*) FROM nominas n WHERE n.id_revision = $1
                  OR n.id_registro_patronal = (SELECT r.id_registro_patronal FROM revisiones r WHERE r.id = $1)),
              (SELECT COUNT(*) FROM reportes_nominas rn WHERE rn.id_revision = $1 AND rn.estado = 'ACTIVO'),
              (SELECT COUNT(*) FROM registros_obras ro WHERE ro.id_revision = $1 AND COALESCE(ro.creado_usuario, false) AND ro.activa),
              (SELECT COUNT(*) FROM registros_obras ro WHERE ro.id_revision = $1 AND COALESCE(ro.creado_usuario, false) AND ro.activa AND NULLIF(TRIM(ro.fecha_inicio), '') IS NOT NULL),
              (SELECT COUNT(*) FROM reportes_detalles_liquidaciones d
                  JOIN registros_obras ro ON ro.id = d.id_registro_obra
                  WHERE ro.id_revision = $1 AND COALESCE(ro.creado_usuario, false) AND ro.activa
                    AND COALESCE(d.dias_registro_obra, 0) > 0)
            "#,
            &[&id_revision],
        )
        .map_err(|e| format!("Error diagnosticando el alcance de nóminas: {}", e))?;
    Ok(DiagnosticoAlcanceNominas {
        nominas_registro_patronal: row.get(0),
        en_reporte: row.get(1),
        obras_usuario: row.get(2),
        obras_con_fechas: row.get(3),
        tramos_asignados: row.get(4),
    })
}

/// Exporta el Reporte de Nóminas a un archivo Excel (.xlsx) profesional.
pub fn export_reporte_nominas_to_excel(
    file_path: &std::path::Path,
    rows: &[NominaReporteRowDb],
    percepcion_headers: &[String],
    percepciones_por_nomina: &HashMap<Uuid, Vec<f64>>,
    totales_por_rp: &[RegistroPatronalTotalDb],
    cliente_nombre: &str,
) -> Result<(), String> {
    use rust_xlsxwriter::{Color, Format, FormatAlign, FormatBorder, Workbook};

    let mut workbook = Workbook::new();

    // ─── Estilos y Formatos ───────────────────────────────────────────────
    let title_fmt = Format::new()
        .set_bold()
        .set_font_size(14)
        .set_font_color(Color::RGB(0x1E3A8A));

    let subtitle_fmt = Format::new()
        .set_italic()
        .set_font_size(10)
        .set_font_color(Color::RGB(0x475569));

    let header_fmt = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(Color::RGB(0x1E3A8A))
        .set_font_color(Color::RGB(0xFFFFFF))
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(Color::RGB(0x404040));

    let percep_header_fmt = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(Color::RGB(0x0F766E))
        .set_font_color(Color::RGB(0xFFFFFF))
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(Color::RGB(0x404040));

    let txt_left = Format::new()
        .set_font_size(10)
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(Color::RGB(0xD1D5DB));

    let txt_center = Format::new()
        .set_font_size(10)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(Color::RGB(0xD1D5DB));

    let int_center = Format::new()
        .set_font_size(10)
        .set_num_format("#,##0")
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(Color::RGB(0xD1D5DB));

    let days_fmt = Format::new()
        .set_font_size(10)
        .set_num_format("0.0")
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(Color::RGB(0xD1D5DB));

    let delta_diff_fmt = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_num_format("0.0")
        .set_font_color(Color::RGB(0xC2410C))
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(Color::RGB(0xD1D5DB));

    let curr_fmt = Format::new()
        .set_font_size(10)
        .set_num_format("$#,##0.00;($#,##0.00);\"$ -\"")
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(Color::RGB(0xD1D5DB));

    let tot_lbl_fmt = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(Color::RGB(0xF1F5F9))
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_border_top(FormatBorder::Thin)
        .set_border_bottom(FormatBorder::Double);

    let tot_days_fmt = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(Color::RGB(0xF1F5F9))
        .set_num_format("#,##0.0")
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border_top(FormatBorder::Thin)
        .set_border_bottom(FormatBorder::Double);

    let tot_curr_fmt = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(Color::RGB(0xF1F5F9))
        .set_num_format("$#,##0.00;($#,##0.00);\"$ -\"")
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border_top(FormatBorder::Thin)
        .set_border_bottom(FormatBorder::Double);

    // ─── Hoja 1: Reporte de Nóminas ───────────────────────────────────────
    let ws = workbook.add_worksheet();
    ws.set_name("Reporte de Nóminas").map_err(|e| e.to_string())?;

    let clean_rz = if cliente_nombre.chars().count() > 80 {
        cliente_nombre.chars().take(80).collect::<String>()
    } else {
        cliente_nombre.to_string()
    };
    let clean_header = format!("&L{}&RReporte de Nóminas", clean_rz);
    let clean_footer = "&LRepresentante Legal&RPágina &P de &N";
    ws.set_header(&clean_header);
    ws.set_footer(clean_footer);
    ws.set_header_footer_align_with_page(true);

    ws.write_string_with_format(0, 0, "Reporte de Nóminas", &title_fmt).map_err(|e| e.to_string())?;
    let sub = format!(
        "Empresa / Cliente: {} | Total Nóminas: {} | Fecha de Generación: {}",
        if cliente_nombre.trim().is_empty() { "Todos los Clientes" } else { cliente_nombre.trim() },
        rows.len(),
        chrono::Local::now().format("%d/%m/%Y %H:%M")
    );
    ws.write_string_with_format(1, 0, sub, &subtitle_fmt).map_err(|e| e.to_string())?;

    let base_headers = [
        "#", "Periodo", "Año", "Mes", "Reg. Patronal", "NSS", "RFC", "CURP",
        "Nombre del Trabajador", "Días pagados", "Días en obra", "Días fuera de obra",
        "Sueldos Base", "Percep. Gravadas", "Percep. Exentas", "Total Percepciones",
    ];

    let post_headers = [
        "SDI", "SDI Calculado", "Tipo Nómina", "Periodicidad",
        "Fecha Inicial Pago", "Fecha Final Pago", "Fecha Pago",
        "Inicio Rel. Lab.", "Emisión CFDI", "Archivo",
    ];

    let mut col_idx: u16 = 0;
    for h in &base_headers {
        ws.write_string_with_format(3, col_idx, *h, &header_fmt).map_err(|e| e.to_string())?;
        col_idx += 1;
    }
    for ph in percepcion_headers {
        ws.write_string_with_format(3, col_idx, format!("Percep: {}", ph), &percep_header_fmt).map_err(|e| e.to_string())?;
        col_idx += 1;
    }
    for ph in &post_headers {
        ws.write_string_with_format(3, col_idx, *ph, &header_fmt).map_err(|e| e.to_string())?;
        col_idx += 1;
    }

    let mut tot_dias_nom = 0.0;
    let mut tot_dias_ced = 0.0;
    let mut tot_sueldos = 0.0;
    let mut tot_gravado = 0.0;
    let mut tot_exento = 0.0;
    let mut tot_percepciones = 0.0;
    let mut tot_dynamic_perceps: Vec<f64> = vec![0.0; percepcion_headers.len()];

    let mut row_idx: u32 = 4;
    for (i, r) in rows.iter().enumerate() {
        let en_obra = r.dias_obra.unwrap_or(r.num_dias_pagados);
        let delta = r.num_dias_pagados - en_obra;
        tot_dias_nom += r.num_dias_pagados;
        tot_dias_ced += en_obra;
        tot_sueldos += r.total_sueldos;
        tot_gravado += r.total_gravado;
        tot_exento += r.total_exento;
        tot_percepciones += r.total_percepciones;

        ws.write_number_with_format(row_idx, 0, (i + 1) as f64, &int_center).map_err(|e| e.to_string())?;
        ws.write_string_with_format(row_idx, 1, &r.periodo_str, &txt_center).map_err(|e| e.to_string())?;
        ws.write_number_with_format(row_idx, 2, r.anio_periodo as f64, &int_center).map_err(|e| e.to_string())?;
        ws.write_string_with_format(row_idx, 3, &r.mes_periodo, &txt_center).map_err(|e| e.to_string())?;
        ws.write_string_with_format(row_idx, 4, &r.registro_patronal, &txt_center).map_err(|e| e.to_string())?;
        ws.write_string_with_format(row_idx, 5, &r.nss, &txt_center).map_err(|e| e.to_string())?;
        ws.write_string_with_format(row_idx, 6, &r.rfc, &txt_center).map_err(|e| e.to_string())?;
        ws.write_string_with_format(row_idx, 7, &r.curp, &txt_center).map_err(|e| e.to_string())?;
        ws.write_string_with_format(row_idx, 8, &r.nombre_trabajador, &txt_left).map_err(|e| e.to_string())?;

        ws.write_number_with_format(row_idx, 9, r.num_dias_pagados, &days_fmt).map_err(|e| e.to_string())?;
        ws.write_number_with_format(row_idx, 10, en_obra, &days_fmt).map_err(|e| e.to_string())?;
        let delta_style = if delta.abs() > 0.01 { &delta_diff_fmt } else { &days_fmt };
        ws.write_number_with_format(row_idx, 11, delta, delta_style).map_err(|e| e.to_string())?;

        ws.write_number_with_format(row_idx, 12, r.total_sueldos, &curr_fmt).map_err(|e| e.to_string())?;
        ws.write_number_with_format(row_idx, 13, r.total_gravado, &curr_fmt).map_err(|e| e.to_string())?;
        ws.write_number_with_format(row_idx, 14, r.total_exento, &curr_fmt).map_err(|e| e.to_string())?;
        ws.write_number_with_format(row_idx, 15, r.total_percepciones, &curr_fmt).map_err(|e| e.to_string())?;

        let mut c_dyn: u16 = 16;
        let emp_perceps = percepciones_por_nomina.get(&r.id_nomina);
        for (p_idx, _) in percepcion_headers.iter().enumerate() {
            let val = emp_perceps.and_then(|v| v.get(p_idx)).copied().unwrap_or(0.0);
            tot_dynamic_perceps[p_idx] += val;
            ws.write_number_with_format(row_idx, c_dyn, val, &curr_fmt).map_err(|e| e.to_string())?;
            c_dyn += 1;
        }

        ws.write_number_with_format(row_idx, c_dyn, r.salario_diario_integrado, &curr_fmt).map_err(|e| e.to_string())?;
        ws.write_number_with_format(row_idx, c_dyn + 1, r.salario_diario_calculado, &curr_fmt).map_err(|e| e.to_string())?;
        ws.write_string_with_format(row_idx, c_dyn + 2, &r.tipo_nomina, &txt_center).map_err(|e| e.to_string())?;
        ws.write_string_with_format(row_idx, c_dyn + 3, &r.periodicidad, &txt_center).map_err(|e| e.to_string())?;

        let f_ini = r.fecha_inicial_pago.map(|d| d.format("%d/%m/%Y").to_string()).unwrap_or_default();
        let f_fin = r.fecha_final_pago.map(|d| d.format("%d/%m/%Y").to_string()).unwrap_or_default();
        let f_pag = r.fecha_pago.map(|d| d.format("%d/%m/%Y").to_string()).unwrap_or_default();
        let f_rel = r.fecha_inicio_relacion_laboral.map(|d| d.format("%d/%m/%Y").to_string()).unwrap_or_default();
        let f_emi = r.fecha_emision_cfdi.map(|d| d.format("%d/%m/%Y").to_string()).unwrap_or_default();

        ws.write_string_with_format(row_idx, c_dyn + 4, f_ini, &txt_center).map_err(|e| e.to_string())?;
        ws.write_string_with_format(row_idx, c_dyn + 5, f_fin, &txt_center).map_err(|e| e.to_string())?;
        ws.write_string_with_format(row_idx, c_dyn + 6, f_pag, &txt_center).map_err(|e| e.to_string())?;
        ws.write_string_with_format(row_idx, c_dyn + 7, f_rel, &txt_center).map_err(|e| e.to_string())?;
        ws.write_string_with_format(row_idx, c_dyn + 8, f_emi, &txt_center).map_err(|e| e.to_string())?;
        ws.write_string_with_format(row_idx, c_dyn + 9, &r.nombre_archivo, &txt_left).map_err(|e| e.to_string())?;

        row_idx += 1;
    }

    // Fila de Totales
    for c in 0..9 {
        let label = if c == 0 { "TOTAL GENERAL" } else { "" };
        ws.write_string_with_format(row_idx, c, label, &tot_lbl_fmt).map_err(|e| e.to_string())?;
    }
    ws.write_number_with_format(row_idx, 9, tot_dias_nom, &tot_days_fmt).map_err(|e| e.to_string())?;
    ws.write_number_with_format(row_idx, 10, tot_dias_ced, &tot_days_fmt).map_err(|e| e.to_string())?;
    ws.write_number_with_format(row_idx, 11, tot_dias_nom - tot_dias_ced, &tot_days_fmt).map_err(|e| e.to_string())?;
    ws.write_number_with_format(row_idx, 12, tot_sueldos, &tot_curr_fmt).map_err(|e| e.to_string())?;
    ws.write_number_with_format(row_idx, 13, tot_gravado, &tot_curr_fmt).map_err(|e| e.to_string())?;
    ws.write_number_with_format(row_idx, 14, tot_exento, &tot_curr_fmt).map_err(|e| e.to_string())?;
    ws.write_number_with_format(row_idx, 15, tot_percepciones, &tot_curr_fmt).map_err(|e| e.to_string())?;

    let mut c_tot: u16 = 16;
    for dp_tot in &tot_dynamic_perceps {
        ws.write_number_with_format(row_idx, c_tot, *dp_tot, &tot_curr_fmt).map_err(|e| e.to_string())?;
        c_tot += 1;
    }
    for c in c_tot..(c_tot + 10) {
        ws.write_string_with_format(row_idx, c, "", &tot_lbl_fmt).map_err(|e| e.to_string())?;
    }

    // Anchos de columna
    let _ = ws.set_column_width(0, 6);
    let _ = ws.set_column_width(1, 14);
    let _ = ws.set_column_width(2, 8);
    let _ = ws.set_column_width(3, 12);
    let _ = ws.set_column_width(4, 15);
    let _ = ws.set_column_width(5, 14);
    let _ = ws.set_column_width(6, 15);
    let _ = ws.set_column_width(7, 20);
    let _ = ws.set_column_width(8, 35);
    let _ = ws.set_column_width(9, 12);
    let _ = ws.set_column_width(10, 12);
    let _ = ws.set_column_width(11, 12);
    let _ = ws.set_column_width(12, 14);
    let _ = ws.set_column_width(13, 14);
    let _ = ws.set_column_width(14, 14);
    let _ = ws.set_column_width(15, 16);
    for i in 0..percepcion_headers.len() {
        let _ = ws.set_column_width(16 + i as u16, 16);
    }
    let _ = ws.set_freeze_panes(4, 9);

    // ─── Hoja 2: Resumen por Registro Patronal ────────────────────────────
    if !totales_por_rp.is_empty() {
        let ws2 = workbook.add_worksheet();
        let _ = ws2.set_name("Resumen por Obra");
        ws2.set_header(&clean_header);
        ws2.set_footer(clean_footer);
        ws2.set_header_footer_align_with_page(true);

        let _ = ws2.write_string_with_format(0, 0, "Resumen de Días Cédula por Registro Patronal y Obra", &title_fmt);
        let _ = ws2.write_string_with_format(1, 0, format!("Empresa: {}", if cliente_nombre.is_empty() { "Todos los Clientes" } else { cliente_nombre }), &subtitle_fmt);

        let rp_headers = ["#", "Registro Patronal", "Número de Obra", "Tipo de Obra", "Total Días Cédula"];
        for (c, h) in rp_headers.iter().enumerate() {
            let _ = ws2.write_string_with_format(3, c as u16, *h, &header_fmt);
        }

        let mut r2_idx: u32 = 4;
        let mut sum_dias_rp = 0.0;
        for (i, rp_tot) in totales_por_rp.iter().enumerate() {
            sum_dias_rp += rp_tot.total_dias_cedula;
            let _ = ws2.write_number_with_format(r2_idx, 0, (i + 1) as f64, &int_center);
            let _ = ws2.write_string_with_format(r2_idx, 1, &rp_tot.registro_patronal, &txt_center);
            let _ = ws2.write_string_with_format(r2_idx, 2, &rp_tot.obra_numero, &txt_center);
            let _ = ws2.write_string_with_format(r2_idx, 3, &rp_tot.tipo_obra, &txt_left);
            let _ = ws2.write_number_with_format(r2_idx, 4, rp_tot.total_dias_cedula, &days_fmt);
            r2_idx += 1;
        }

        let _ = ws2.write_string_with_format(r2_idx, 0, "TOTAL GENERAL", &tot_lbl_fmt);
        for c in 1..4 {
            let _ = ws2.write_string_with_format(r2_idx, c, "", &tot_lbl_fmt);
        }
        let _ = ws2.write_number_with_format(r2_idx, 4, sum_dias_rp, &tot_days_fmt);

        let _ = ws2.set_column_width(0, 6);
        let _ = ws2.set_column_width(1, 18);
        let _ = ws2.set_column_width(2, 20);
        let _ = ws2.set_column_width(3, 30);
        let _ = ws2.set_column_width(4, 20);
    }

    workbook.save(file_path).map_err(|e| format!("Error guardando archivo Excel: {}", e))?;
    Ok(())
}

/// Días de cédula (liquidaciones) de un trabajador en un mes, del registro patronal.
#[derive(Debug, Clone, PartialEq)]
pub struct DiasCedulaMes {
    pub id_empleado: Uuid,
    pub nombre: String,
    pub nss: String,
    pub anio: i32,
    pub mes: u32,
    pub dias: f64,
}

/// Días de cédula por trabajador y mes de todas las liquidaciones del registro patronal.
pub fn fetch_dias_cedula_registro_patronal<C: GenericClient>(
    client: &mut C,
    id_registro_patronal: Uuid,
) -> Result<Vec<DiasCedulaMes>, String> {
    let sql = r#"
        SELECT l.id_empleado, TRIM(COALESCE(e.nombre, '')), TRIM(COALESCE(e.nss, '')),
               CAST(l.anio_periodo AS INTEGER),
               CAST(COALESCE(l.mes_periodo_int, CASE UPPER(TRIM(l.mes_periodo))
                    WHEN 'ENERO' THEN 1 WHEN 'FEBRERO' THEN 2 WHEN 'MARZO' THEN 3 WHEN 'ABRIL' THEN 4
                    WHEN 'MAYO' THEN 5 WHEN 'JUNIO' THEN 6 WHEN 'JULIO' THEN 7 WHEN 'AGOSTO' THEN 8
                    WHEN 'SEPTIEMBRE' THEN 9 WHEN 'OCTUBRE' THEN 10 WHEN 'NOVIEMBRE' THEN 11 WHEN 'DICIEMBRE' THEN 12 END) AS INTEGER) AS mes,
               CAST(SUM(COALESCE(dl.dias, 0)) AS REAL)
        FROM liquidaciones l
        JOIN empleados e ON e.id = l.id_empleado
        JOIN detalles_liquidaciones dl ON dl.id_liquidacion = l.id
        WHERE l.id_registro_patronal = $1 AND l.anio_periodo IS NOT NULL
        GROUP BY l.id_empleado, 2, 3, 4, 5
        HAVING mes BETWEEN 1 AND 12
    "#;

    let rows = client
        .query(sql, &[&id_registro_patronal])
        .map_err(|e| format!("Error consultando los días de cédula: {}", e))?;

    Ok(rows
        .iter()
        .map(|r| DiasCedulaMes {
            id_empleado: r.get(0),
            nombre: row_get_str(r, 1),
            nss: row_get_str(r, 2),
            anio: row_get_i32(r, 3),
            mes: row_get_i32(r, 4) as u32,
            dias: row_get_f64(r, 5),
        })
        .collect())
}

/// Periodo revisado (inicio, fin) de la revisión; `None` si falta alguna de las dos fechas o si inicio > fin.
pub fn periodo_revisado<C: GenericClient>(
    client: &mut C,
    id_revision: Uuid,
) -> Result<Option<(NaiveDate, NaiveDate)>, String> {
    let row = client
        .query_opt(
            "SELECT periodo_inicio, periodo_fin FROM revisiones WHERE id = $1",
            &[&id_revision],
        )
        .map_err(|e| format!("Error consultando el periodo de la revisión: {}", e))?;

    let Some(r) = row else {
        return Ok(None);
    };
    let inicio = row_get_date(&r, 0);
    let fin = row_get_date(&r, 1);
    Ok(match (inicio, fin) {
        (Some(i), Some(f)) if i <= f => Some((i, f)),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn fila(emp: Uuid, dias_pag: f64, dias_ced: f64, per: f64) -> NominaReporteRowDb {
        NominaReporteRowDb {
            id_nomina: Uuid::now_v7(),
            id_empleado: emp,
            nombre_trabajador: "TEST".into(),
            nss: String::new(),
            rfc: String::new(),
            curp: String::new(),
            registro_patronal: String::new(),
            periodo_str: "ABRIL / 2026".into(),
            anio_periodo: 2026,
            mes_periodo: "ABRIL".into(),
            fecha_periodo: NaiveDate::from_ymd_opt(2026, 4, 30),
            semana_fiscal: 18,
            fecha_inicial_pago: None,
            fecha_final_pago: None,
            fecha_pago: None,
            fecha_inicio_relacion_laboral: None,
            fecha_emision_cfdi: None,
            fecha_timbrado: None,
            num_dias_pagados: dias_pag,
            dias_cedula: dias_ced,
            dias_obra: None,
            dias_obra_por_mes: BTreeMap::new(),
            total_sueldos: per,
            total_gravado: 0.0,
            total_exento: 0.0,
            total_percepciones: per,
            percepciones_gravadas: 0.0,
            percepciones_exentas: 0.0,
            num_percepciones: 1,
            salario_diario_integrado: 0.0,
            salario_diario_calculado: 0.0,
            tipo_nomina: String::new(),
            periodicidad: String::new(),
            version_nomina: String::new(),
            nombre_archivo: String::new(),
        }
    }

    /// Cinco semanas de junio (la primera empieza en mayo y la última termina en julio) contra una obra del 1 de
    /// junio en adelante: antes sumaba 7 días de mayo y la cédula una vez por recibo.
    #[test]
    fn semanas_se_recortan_a_la_obra_y_la_cedula_cuenta_una_vez() {
        use crate::db::calendario_obra::{AsignacionObraMes, CalendarioObra};
        let (emp, rev) = (Uuid::now_v7(), Uuid::now_v7());
        let dia = |m, d| NaiveDate::from_ymd_opt(2025, m, d).unwrap();
        let asig = |mes, dias| AsignacionObraMes {
            id_empleado: emp,
            id_revision: rev,
            revision: "R".into(),
            obra: "OBRA A".into(),
            anio: 2025,
            mes,
            dias,
            inicio: Some(dia(6, 1)),
            fin: Some(dia(7, 6)),
            movimientos: Vec::new(),
        };
        let cal = CalendarioObra::colocar(&[asig(6, 30), asig(7, 6)]);
        let mut filas: Vec<NominaReporteRowDb> = (0..6)
            .map(|s| {
                let ini = dia(5, 26) + chrono::Duration::days(7 * s);
                let fin = ini + chrono::Duration::days(6);
                let mut f = fila(emp, 7.0, if fin.month() == 6 { 30.0 } else { 6.0 }, 1951.6);
                f.fecha_inicial_pago = Some(ini);
                f.fecha_final_pago = Some(fin);
                f.anio_periodo = 2025;
                f.mes_periodo = month_name_es(fin.month()).to_string();
                f
            })
            .collect();
        aplicar_calendario(&mut filas, &cal, Some(rev));
        assert_eq!(filas[0].dias_obra, Some(1.0));
        assert_eq!(filas[5].dias_obra, Some(7.0));
        assert_eq!(filas[5].dias_obra_por_mes[&(2025, 6)], 1.0);
        let r = summarize_nominas(&filas);
        assert_eq!((r.dias_pagados, r.dias_obra, r.dias_cedula), (42.0, 36.0, 36.0));

        // Un recibo repetido del mismo periodo no suma días.
        let mut repetidas = vec![filas[1].clone(), filas[1].clone()];
        repetidas[1].id_nomina = Uuid::now_v7();
        aplicar_calendario(&mut repetidas, &cal, Some(rev));
        assert_eq!(summarize_nominas(&repetidas).dias_obra, 7.0);
    }

    #[test]
    fn el_mismo_concepto_no_se_repite_en_columnas() {
        let id = Uuid::now_v7();
        let (encabezados, montos) = alinear_percepciones(&[
            (id, "Sueldo".into(), 100.0),
            (id, "sueldo ".into(), 5.0),
            (id, "séptimo  día".into(), 20.0),
            (id, "SEPTIMO DIA".into(), 1.0),
        ]);
        assert_eq!(encabezados.len(), 2);
        assert_eq!(montos[&id].iter().sum::<f64>(), 126.0);
        assert_eq!(encabezados[1], "Sueldo");
    }

    #[test]
    fn test_semana_fiscal_iso_rango_valido() {
        // 2026-04-15 (miércoles) pertenece a la semana ISO 16.
        let s = semana_fiscal_iso(NaiveDate::from_ymd_opt(2026, 4, 15).unwrap());
        assert_eq!(s, 16);
        assert!((1..=53).contains(&s));
    }

    #[test]
    fn test_semana_fiscal_siempre_en_rango() {
        // Ninguna fecha de dos años seguidos puede salirse de 1..=53.
        let mut d = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        for _ in 0..800 {
            let s = semana_fiscal_iso(d);
            assert!((1..=53).contains(&s), "fecha {} semana {}", d, s);
            d += chrono::Duration::days(1);
        }
    }

    #[test]
    fn test_semana_fiscal_crece_con_el_anio() {
        let enero = semana_fiscal_iso(NaiveDate::from_ymd_opt(2026, 1, 5).unwrap());
        let abril = semana_fiscal_iso(NaiveDate::from_ymd_opt(2026, 4, 15).unwrap());
        assert!(abril > enero, "abril({}) debe ser > enero({})", abril, enero);
    }

    #[test]
    fn test_periodo_label_espanol() {
        assert_eq!(
            periodo_label(NaiveDate::from_ymd_opt(2026, 4, 30).unwrap()),
            "ABRIL / 2026"
        );
        assert_eq!(
            periodo_label(NaiveDate::from_ymd_opt(2026, 12, 31).unwrap()),
            "DICIEMBRE / 2026"
        );
    }

    #[test]
    fn test_month_name_es_todos_los_meses() {
        let esperados = [
            "ENERO", "FEBRERO", "MARZO", "ABRIL", "MAYO", "JUNIO", "JULIO", "AGOSTO",
            "SEPTIEMBRE", "OCTUBRE", "NOVIEMBRE", "DICIEMBRE",
        ];
        for (i, esp) in esperados.iter().enumerate() {
            assert_eq!(month_name_es(i as u32 + 1), *esp);
        }
        assert_eq!(month_name_es(0), "-");
        assert_eq!(month_name_es(13), "-");
    }

    #[test]
    fn test_resumen_agrega_dias_y_percepciones() {
        let e1 = Uuid::now_v7();
        let e2 = Uuid::now_v7();
        let rows = vec![
            fila(e1, 30.0, 30.0, 1000.0),
            fila(e1, 15.0, 15.0, 500.0),
            fila(e2, 30.0, 0.0, 900.0),
        ];
        let s = summarize_nominas(&rows);
        assert_eq!(s.total_nominas, 3);
        assert_eq!(s.total_empleados, 2, "dos empleados distintos");
        assert_eq!(s.dias_pagados, 75.0);
        assert_eq!(s.dias_cedula, 30.0, "la cédula del mes cuenta una vez por trabajador");
        assert_eq!(s.total_percepciones, 2400.0);
        assert_eq!(s.nominas_sin_cedula, 1, "solo la fila de e2 lacks cédula");
    }

    #[test]
    fn test_resumen_vacio_no_panea() {
        let s = summarize_nominas(&[]);
        assert_eq!(s.total_nominas, 0);
        assert_eq!(s.total_empleados, 0);
        assert_eq!(s.dias_pagados, 0.0);
        assert_eq!(s.nominas_sin_cedula, 0);
    }

    #[test]
    fn test_mes_es_sql_cubre_todos_los_meses() {
        let sql = mes_es_sql("b.fecha_periodo");
        for m in 1..=12 {
            assert!(
                sql.contains(&format!("WHEN {} THEN", m)),
                "falta el mes {}",
                m
            );
        }
    }

    #[test]
    fn test_total_dias_por_empleado_agrega_por_mes() {
        // Un empleado con 3 meses debe acumular los días de todos.
        let e = Uuid::now_v7();
        let mut acc: HashMap<Uuid, f64> = HashMap::new();
        for d in [30.0f64, 15.0, 30.0] {
            *acc.entry(e).or_default() += d;
        }
        assert_eq!(acc[&e], 75.0);
    }
}
#[cfg(test)]
mod tests_sync_nominas {
    use super::*;

    fn balance(sql: &str) -> i64 {
        sql.matches('(').count() as i64 - sql.matches(')').count() as i64
    }

    #[test]
    fn parentesis_balanceados() {
        assert_eq!(balance(&sql_insert_sync_nominas()), 0);
        assert_eq!(balance(&sql_marcar_fuera_alcance()), 0);
        assert_eq!(balance(&sql_marcar_activo()), 0);
        assert_eq!(balance(&sql_nomina_en_alcance("n")), 0);
        assert_eq!(balance(sql_reporte_nomina_en_target()), 0);
    }

    #[test]
    fn sin_delete() {
        assert!(!sql_insert_sync_nominas().contains("DELETE"));
        assert!(!sql_marcar_fuera_alcance().contains("DELETE"));
        assert!(!sql_marcar_activo().contains("DELETE"));
        assert!(!sql_nomina_en_alcance("n").contains("DELETE"));
        assert!(!sql_reporte_nomina_en_target().contains("DELETE"));
    }

    #[test]
    fn marcar_fuera_alcance_protege_ediciones_y_sinteticas() {
        let sql = sql_marcar_fuera_alcance();
        assert!(sql.contains("editado_usuario = false"));
        assert!(sql.contains("sintetica = false"));
        assert!(sql.contains("NOT EXISTS ("));
    }

    #[test]
    fn insert_sync_es_idempotente() {
        assert!(sql_insert_sync_nominas().contains("ON CONFLICT DO NOTHING"));
    }

    #[test]
    fn alcance_filtra_por_periodo_de_obras_activas_sin_exigir_cedulas() {
        let sql = sql_nomina_en_alcance("n");
        assert!(sql.contains("registros_obras ro"));
        assert!(sql.contains("ro.activa"));
        assert!(sql.contains("COALESCE(ro.creado_usuario, false) = true"));
        assert!(sql.contains("GREATEST("));
        assert!(!sql.contains("reportes_liquidaciones"), "no debe exigir existencia en cédulas");
        assert!(!sql.contains("reportes_detalles_liquidaciones"), "no debe exigir tramos de cédulas");
        assert!(!sql.contains("dias_registro_obra"), "no debe filtrar por días asignados en cédulas");
    }

    #[test]
    fn alcance_no_tiene_comodin_sin_obras() {
        assert!(!sql_nomina_en_alcance("n").contains("NOT EXISTS ("));
    }

    #[test]
    fn insert_sync_limita_a_la_revision() {
        assert!(sql_insert_sync_nominas().contains("rn.id_revision = $1"));
    }

    #[test]
    fn alcance_condicion_por_variante() {
        let rev = Uuid::nil();
        assert_eq!(AlcanceNominas::Revision(rev).condicion("rn", "e"), "rn.id_revision = $1");
        assert_eq!(
            AlcanceNominas::RegistroPatronal(rev).condicion("rn", "e"),
            "rn.id_registro_patronal = $1"
        );
        assert_eq!(AlcanceNominas::Cliente(rev).condicion("rn", "e"), "e.id_cliente = $1");
        assert_eq!(AlcanceNominas::Todo.condicion("rn", "e"), "($1 IS NULL)");
        assert_eq!(AlcanceNominas::Todo.param(), None);
        assert_eq!(AlcanceNominas::Revision(rev).param(), Some(rev));
    }
}

#[cfg(test)]
mod pruebas_diagnostico {
    use super::DiagnosticoAlcanceNominas;

    const PROHIBIDAS: [&str; 9] = [
        "no se puede",
        "error",
        "bloqueado",
        "inválid",
        "invalid",
        "falló",
        "fallo",
        "denegad",
        "rechazad",
    ];

    fn diag(nominas: i64, en_reporte: i64, obras: i64, obras_con_fechas: i64) -> DiagnosticoAlcanceNominas {
        DiagnosticoAlcanceNominas {
            nominas_registro_patronal: nominas,
            en_reporte,
            obras_usuario: obras,
            obras_con_fechas,
            tramos_asignados: 0,
        }
    }

    fn sin_prohibidas(texto: &str) {
        let bajo = texto.to_lowercase();
        for p in PROHIBIDAS {
            assert!(!bajo.contains(p), "el texto contiene `{p}`: {texto}");
        }
    }

    #[test]
    fn sin_nominas_no_hay_motivo() {
        assert_eq!(diag(0, 0, 0, 0).motivo_sin_nominas(), None);
    }

    #[test]
    fn con_filas_en_reporte_no_hay_motivo() {
        assert_eq!(diag(52, 3, 0, 0).motivo_sin_nominas(), None);
    }

    #[test]
    fn sin_obras_de_usuario_explica_que_faltan_obras() {
        let texto = diag(52, 0, 0, 0).motivo_sin_nominas().expect("debe haber motivo");
        assert!(texto.contains("52 nómina(s)"));
        assert!(texto.contains("Registros de Obra"));
        assert!(!texto.contains("días asignados"));
        sin_prohibidas(&texto);
    }

    #[test]
    fn con_obras_sin_fechas_explica_que_faltan_fechas() {
        let texto = diag(52, 0, 2, 0).motivo_sin_nominas().expect("debe haber motivo");
        assert!(texto.contains("52 nómina(s)"));
        assert!(texto.contains("fecha de inicio"));
        assert!(!texto.contains("días asignados"));
        sin_prohibidas(&texto);
    }

    #[test]
    fn con_obras_pero_sin_coincidencia_explica_el_desfase() {
        let texto = diag(52, 0, 2, 2).motivo_sin_nominas().expect("debe haber motivo");
        assert!(texto.contains("52 nómina(s)"));
        assert!(texto.contains("ninguna coincide"));
        assert!(!texto.contains("días asignados"));
        sin_prohibidas(&texto);
    }
}
