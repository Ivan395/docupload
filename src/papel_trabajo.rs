//! Papel de trabajo de la revisión: base de cotización pagada (cédulas), nómina integrada de los días en obra y
//! base de cotización omitida con el salario diario integrado que se propone.
//!
//! - Base pagada = Σ guarderías (GPS) de la obra ÷ 1 %, sin redondear renglón por renglón.
//! - Nómina de la obra = sueldo + séptimo día de los recibos, recortados a los días en obra. En una semana partida
//!   el séptimo día queda en cero y el sueldo es días × salario diario.
//! - Base omitida = nómina de la obra × factor de integración − base pagada + días × (SDI propuesto − SDI cotizado).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{Datelike, NaiveDate};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use uuid::Uuid;

use crate::db::nominas_reporte::{clave_concepto, mes_reconocido, month_name_es, NominaReporteRowDb};
use crate::db::prorrateo::{decimal_desde_f64, factor_prorrateo};
use crate::db::reporte_liquidaciones::ReporteLiquidacionRowDb;
use crate::integracion;
use crate::propuesta_sdi::{self, PropuestaSdi};

/// Factor de integración con prestaciones mínimas de ley en el primer año:
/// 1 + (15 días de aguinaldo + 12 de vacaciones × 25 % de prima) ÷ 365.
pub const FACTOR_INTEGRACION_MINIMO: f64 = 1.04931507;

/// Cuota de guarderías y prestaciones sociales: 1 % del salario base de cotización.
pub const TASA_GUARDERIAS: f64 = 0.01;

/// Renglón de liquidación de la obra: importes completos de la cédula y la proporción de días que le toca.
#[derive(Debug, Clone)]
pub struct LineaLiquidacion {
    pub nss: String,
    pub nombre: String,
    pub rfc: String,
    pub curp: String,
    pub obra: String,
    pub anio: i32,
    pub mes: u32,
    pub clave: String,
    pub fecha: Option<NaiveDate>,
    pub dias_cedula: i32,
    pub dias_obra: i32,
    pub sdi: f64,
    pub lic: f64,
    pub inc: f64,
    pub aus: f64,
    /// Importes de la cédula completa: cf, exc_pat, exc_obr, pd_pat, pd_obr, gmp_pat, gmp_obr, rt, iv_pat, iv_obr, gps.
    pub ramas: [f64; 11],
}

/// Posición de GPS en [`LineaLiquidacion::ramas`].
pub const RAMA_GPS: usize = 10;

/// Recibo de nómina recortado a los días en obra.
#[derive(Debug, Clone)]
pub struct LineaNomina {
    pub archivo: String,
    pub inicio: Option<NaiveDate>,
    pub fin: Option<NaiveDate>,
    pub pago: Option<NaiveDate>,
    pub nombre: String,
    pub nss: String,
    pub salario_diario: f64,
    /// Salario diario integrado de la cédula en el mes del recibo.
    pub sdi: f64,
    /// Salario diario integrado propuesto usado en este renglón (0 si ninguno).
    pub sdi_propuesto: f64,
    /// Propuesta de SDI aplicable a esta persona (propia o general).
    pub propuesta: PropuestaSdi,
    pub dias_pagados: f64,
    pub dias_obra: f64,
    pub sueldo: f64,
    pub septimo_dia: f64,
    /// Demás percepciones del recibo (prima vacacional, ajustes…): se muestran, no entran a la base.
    pub otras: f64,
}

/// Percepción de la nómina que no integra al factor mínimo y se refleja en las hojas A, O y R.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PercepcionNoIntegrada {
    /// Texto del encabezado de la percepción tal como viene en la nómina.
    pub concepto: String,
    /// Renglón oficial de la cédula A al que pertenece (17..=43).
    pub renglon_a: u32,
    pub nss: String,
    pub nombre: String,
    pub anio: i32,
    pub mes: u32,
    /// Importe acumulado en el mes redondeado a centavos.
    pub importe: Decimal,
}

/// Datos por trabajador para la cédula H (integración del salario base por antigüedad).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PersonaH {
    pub nss: String,
    pub nombre: String,
    /// Fecha de inicio de la relación laboral más antigua no nula encontrada en sus recibos.
    pub inicio: Option<NaiveDate>,
    /// Días en la obra acumulados por `(año, mes)`.
    pub dias_por_mes: BTreeMap<(i32, u32), Decimal>,
    /// SDI cotizado de la liquidación por `(año, mes)` (promedio ponderado por días si hay varios tramos).
    pub sdi_por_mes: BTreeMap<(i32, u32), Decimal>,
}

#[derive(Debug, Clone, Default)]
pub struct PapelTrabajo {
    pub liquidaciones: Vec<LineaLiquidacion>,
    pub nominas: Vec<LineaNomina>,
    pub sdi_propuesto: f64,
    pub propuesta_general: PropuestaSdi,
    pub factor_integracion: f64,
    pub dias_cedula: i32,
    pub dias_nomina: f64,
    pub gps: f64,
    pub base_pagada: f64,
    pub nomina_obra: f64,
    pub nomina_integrada: f64,
    pub diferencia_salario: f64,
    pub base_omitida: f64,
    /// Percepciones que no entran a la base.
    pub otras_percepciones: f64,
    /// Percepciones no integradas agrupadas por persona, concepto y mes para las hojas A, O y R.
    pub percepciones_no_integradas: Vec<PercepcionNoIntegrada>,
    /// Etiquetas asignadas dinámicamente a renglones de la hoja A (44, 45, 46 o reutilizados de 17..=31).
    pub etiquetas_a: BTreeMap<u32, String>,
    /// Trabajadores con días en la obra para generar la muestra de hojas H.
    pub personas_h: Vec<PersonaH>,
    /// Base omitida hipotética calculada con el factor por antigüedad de cada persona (si difiere del general).
    pub base_omitida_antiguedad: Option<f64>,
    /// Nombres de trabajadores con recibos sin mes reconocible ni fechas de pago (sus percepciones no salen en hoja O).
    pub recibos_sin_mes: Vec<String>,
    /// Trabajadores agrupados por `(año, mes)` sin salario en la cédula donde se usó el último SDI conocido.
    pub sdi_supuesto: BTreeMap<(i32, u32), BTreeSet<String>>,
}

fn redondear_centavos(v: Decimal) -> Decimal {
    v.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
}

fn dec_limpio(v: f64) -> Decimal {
    decimal_desde_f64(v).normalize()
}

fn clave_nss(nss: &str) -> String {
    let digitos: String = nss.chars().filter(|c| c.is_ascii_digit()).collect();
    if digitos.len() == 11 {
        digitos
    } else {
        nss.trim().to_uppercase()
    }
}

/// UMA diaria vigente en `(anio, mes)`. Entra en vigor el 1 de febrero de cada año
/// (en enero sigue aplicando la del año anterior).
pub fn uma_diaria(anio: i32, mes: u32) -> Option<Decimal> {
    let anio_vigente = if mes == 1 { anio - 1 } else { anio };
    match anio_vigente {
        2024 => Some(Decimal::new(10857, 2)),
        2025 => Some(Decimal::new(11314, 2)),
        2026 => Some(Decimal::new(11731, 2)),
        _ => None,
    }
}

fn es_finiquito(c: &str) -> bool {
    c.contains("FINIQUITO")
        || c.contains("INDEMNIZACION")
        || c.contains("SEPARACION")
        || (c.contains("PRIMA") && c.contains("ANTIGUEDAD"))
}

/// Indica si la percepción queda excluida de las hojas A (renglones 17..=43) y O:
/// sueldo, séptimo día, aguinaldo y prima vacacional (salvo que sean por finiquito).
pub fn es_concepto_excluido(clave: &str) -> bool {
    let c = clave_concepto(clave);
    if c.is_empty() {
        return true;
    }
    if es_finiquito(&c) {
        return false;
    }
    c.contains("SUELDO")
        || c.contains("SEPTIMO")
        || c.contains("AGUINALDO")
        || (c.contains("PRIMA") && c.contains("VACACION"))
}

/// Determina el renglón oficial de la cédula A (17..=43) para una percepción no integrada.
///
/// Devuelve `None` para conceptos excluidos (sueldo, séptimo, aguinaldo y prima vacacional
/// fuera de finiquito) y para conceptos no reconocidos (a los que [`calcular`] asigna un renglón
/// propio: primero 44–46 y luego los libres de 17..=31 de mayor a menor).
pub fn renglon_hoja_a(clave: &str) -> Option<u32> {
    let c = clave_concepto(clave);
    if c.is_empty() {
        return None;
    }
    // Finiquito/indemnización/separación/prima de antigüedad tienen prioridad (incluye
    // aguinaldo y prima vacacional por finiquito).
    if es_finiquito(&c) {
        return Some(30);
    }
    if es_concepto_excluido(&c) {
        return None;
    }
    if c.contains("TIEMPO EXTRA") || c.contains("HORAS EXTRA") || c.contains("HORA EXTRA") {
        Some(17)
    } else if c.contains("FONDO DE AHORRO") || c.contains("FONDO AHORRO") {
        Some(18)
    } else if c.contains("DESPENSA") || c.contains("VALES") {
        Some(19)
    } else if c.contains("BECA") {
        Some(20)
    } else if c.contains("VACACION") {
        Some(22)
    } else if c.contains("ALIMENTACION") || c.contains("COMIDA") {
        Some(23)
    } else if c.contains("HABITACION") {
        Some(24)
    } else if c.contains("PTU") || c.contains("P.T.U") || c.contains("UTILIDAD") {
        Some(25)
    } else if c.contains("CULTURAL") || c.contains("DEPORTIV") {
        Some(26)
    } else if c.contains("FESTIVO") || c.contains("DESCANSO LABORADO") {
        Some(27)
    } else if c.contains("ASISTENCIA") {
        Some(28)
    } else if c.contains("PUNTUALIDAD") {
        Some(29)
    } else if c.contains("SUBSIDIO") || c.contains("ISR AJUSTADO") {
        Some(43)
    } else if c.contains("AJUSTE") || c.contains("REDONDEO") {
        Some(31)
    } else if c.contains("BONO")
        || c.contains("COMPENSACION")
        || c.contains("GRATIFICACION")
        || c.contains("PREMIO")
    {
        Some(21)
    } else {
        None
    }
}

/// Días de cédula y factor de la obra en el renglón, con la misma regla del reporte de liquidaciones.
fn factor_de(l: &ReporteLiquidacionRowDb) -> Decimal {
    factor_prorrateo(true, i32::from(l.dias_cedula), i32::from(l.dias_obra), l.lic, l.inc, l.aus)
}

#[derive(Default)]
struct PersonaHAcum {
    nss: String,
    nombre: String,
    dias_por_mes: BTreeMap<(i32, u32), Decimal>,
    sdi_ponderado: BTreeMap<(i32, u32), Decimal>,
    sdi_dias: BTreeMap<(i32, u32), Decimal>,
}

/// Calcula el papel de trabajo. `encabezados` y `montos` son las percepciones por nómina, alineadas.
pub fn calcular(
    liquidaciones: &[ReporteLiquidacionRowDb],
    nominas: &[NominaReporteRowDb],
    encabezados: &[String],
    montos: &HashMap<Uuid, Vec<f64>>,
    sdi_propuesto: PropuestaSdi,
    sdi_por_persona: &HashMap<String, PropuestaSdi>,
    factor_integracion: f64,
) -> PapelTrabajo {
    let monto_general = match sdi_propuesto {
        PropuestaSdi::Ninguna => 0.0,
        PropuestaSdi::Fijo(v) | PropuestaSdi::Aumento(v) => v.to_f64().unwrap_or(0.0),
    };
    let mut p = PapelTrabajo {
        sdi_propuesto: monto_general,
        propuesta_general: sdi_propuesto,
        factor_integracion,
        ..Default::default()
    };

    let mut gps = Decimal::ZERO;
    let mut sdi_mes: BTreeMap<(Uuid, i32, u32), f64> = BTreeMap::new();
    let mut personas_acum: BTreeMap<Uuid, PersonaHAcum> = BTreeMap::new();
    for l in liquidaciones.iter().filter(|l| l.id_registro_obra.is_some() && l.dias_obra > 0) {
        let (anio, mes) = (i32::from(l.anio_periodo), u32::try_from(l.mes_periodo_int).unwrap_or(0));
        gps += decimal_desde_f64(l.gps_orig) * factor_de(l);
        p.dias_cedula += i32::from(l.dias_obra);
        if l.sdi > 0.0 {
            sdi_mes.insert((l.id_empleado, anio, mes), l.sdi);
        }
        let ent = personas_acum.entry(l.id_empleado).or_default();
        if ent.nss.is_empty() && !l.nss.trim().is_empty() {
            ent.nss = l.nss.trim().to_string();
        }
        if ent.nombre.is_empty() && !l.nombre_trabajador.trim().is_empty() {
            ent.nombre = l.nombre_trabajador.trim().to_string();
        }
        if (1..=12).contains(&mes) {
            let dias_dec = Decimal::from(l.dias_obra);
            *ent.dias_por_mes.entry((anio, mes)).or_insert(Decimal::ZERO) += dias_dec;
            if l.sdi > 0.0 {
                *ent.sdi_ponderado.entry((anio, mes)).or_insert(Decimal::ZERO) +=
                    dec_limpio(l.sdi) * dias_dec;
                *ent.sdi_dias.entry((anio, mes)).or_insert(Decimal::ZERO) += dias_dec;
            }
        }
        p.liquidaciones.push(LineaLiquidacion {
            nss: l.nss.clone(),
            nombre: l.nombre_trabajador.clone(),
            rfc: l.rfc.clone(),
            curp: l.curp.clone(),
            obra: l.obra_numero.clone(),
            anio,
            mes,
            clave: l.clave.clone(),
            fecha: l.fecha,
            dias_cedula: i32::from(l.dias_cedula),
            dias_obra: i32::from(l.dias_obra),
            sdi: l.sdi,
            lic: l.lic,
            inc: l.inc,
            aus: l.aus,
            ramas: [
                l.cf_orig, l.exc_pat_orig, l.exc_obr_orig, l.pd_pat_orig, l.pd_obr_orig, l.gmp_pat_orig,
                l.gmp_obr_orig, l.rt_orig, l.iv_pat_orig, l.iv_obr_orig, l.gps_orig,
            ],
        });
    }
    p.liquidaciones.sort_by(|a, b| (a.anio, a.mes, &a.nombre, a.fecha).cmp(&(b.anio, b.mes, &b.nombre, b.fecha)));
    p.gps = gps.to_f64().unwrap_or(0.0);
    p.base_pagada = p.gps / TASA_GUARDERIAS;

    // Fecha de inicio laboral más antigua no nula por empleado (tomando todos sus recibos).
    let mut inicio_por_emp: HashMap<Uuid, NaiveDate> = HashMap::new();
    for n in nominas {
        if let Some(f_ini) = n.fecha_inicio_relacion_laboral {
            inicio_por_emp
                .entry(n.id_empleado)
                .and_modify(|actual| {
                    if f_ini < *actual {
                        *actual = f_ini;
                    }
                })
                .or_insert(f_ini);
        }
    }

    let columnas = |busca: &str| -> Vec<usize> {
        encabezados.iter().enumerate().filter(|(_, h)| clave_concepto(h).contains(busca)).map(|(i, _)| i).collect()
    };
    let (col_septimo, mut col_sueldo) = (columnas("SEPTIMO"), columnas("SUELDO"));
    col_sueldo.retain(|i| !col_septimo.contains(i));
    let columnas_no_int: Vec<Option<(String, String, Option<u32>)>> = encabezados
        .iter()
        .map(|h| {
            let limpio = h.trim();
            if limpio.is_empty() {
                return None;
            }
            let clave = clave_concepto(limpio);
            if es_concepto_excluido(&clave) {
                return None;
            }
            let renglon = renglon_hoja_a(&clave);
            Some((limpio.to_string(), clave, renglon))
        })
        .collect();
    let mut acum_no_int: BTreeMap<(i32, u32, Uuid, String), (String, Option<u32>, String, String, Decimal)> =
        BTreeMap::new();
    let factor_general_dec =
        decimal_desde_f64(factor_integracion).round_dp_with_strategy(8, RoundingStrategy::MidpointAwayFromZero);
    let mut nomina_integrada_antiguedad = Decimal::ZERO;
    let mut algun_factor_difiere = false;

    for n in nominas {
        let Some(dias_obra) = n.dias_obra.filter(|d| *d > 0.0) else { continue };
        let vacio = Vec::new();
        let m = montos.get(&n.id_nomina).unwrap_or(&vacio);
        let suma = |cols: &[usize]| cols.iter().filter_map(|i| m.get(*i)).sum::<f64>();
        let (mut sueldo, mut septimo_dia) = (suma(&col_sueldo), suma(&col_septimo));
        let otras = m.iter().sum::<f64>() - sueldo - septimo_dia;
        let fecha_recibo = n.fecha_final_pago.or(n.fecha_pago).or(n.fecha_inicial_pago);
        let mes_nom = mes_reconocido(&n.mes_periodo).unwrap_or(0);
        let (anio_recibo, mes_recibo) = if mes_nom != 0 {
            (n.anio_periodo, mes_nom)
        } else if let Some(f_rec) = fecha_recibo {
            (f_rec.year(), f_rec.month())
        } else {
            (n.anio_periodo, 0)
        };
        let pagados = if n.num_dias_pagados > 0.0 { n.num_dias_pagados } else { dias_obra };
        let mut tuvo_no_int = false;
        for (i, info) in columnas_no_int.iter().enumerate() {
            let Some((concepto, clave, renglon_opt)) = info else { continue };
            let Some(&val) = m.get(i) else { continue };
            if val == 0.0 {
                continue;
            }
            let importe = if dias_obra < pagados {
                dec_limpio(val) * dec_limpio(dias_obra) / dec_limpio(pagados)
            } else {
                dec_limpio(val)
            };
            if importe.is_zero() {
                continue;
            }
            let entrada = acum_no_int
                .entry((anio_recibo, mes_recibo, n.id_empleado, clave.clone()))
                .or_insert_with(|| {
                    (
                        concepto.clone(),
                        *renglon_opt,
                        n.nss.clone(),
                        n.nombre_trabajador.clone(),
                        Decimal::ZERO,
                    )
                });
            entrada.4 += importe;
            tuvo_no_int = true;
        }
        if mes_recibo == 0 && tuvo_no_int {
            let quien = if !n.nombre_trabajador.trim().is_empty() {
                n.nombre_trabajador.trim().to_string()
            } else if !n.nss.trim().is_empty() {
                n.nss.trim().to_string()
            } else {
                "trabajador sin nombre".to_string()
            };
            if !p.recibos_sin_mes.contains(&quien) {
                p.recibos_sin_mes.push(quien);
            }
        }
        let salario_diario = (sueldo + septimo_dia) / pagados;
        if dias_obra < pagados {
            sueldo = salario_diario * dias_obra;
            septimo_dia = 0.0;
        }
        // En un reingreso la antigüedad empieza de nuevo: manda la fecha de ingreso del propio recibo.
        let inicio_persona = n
            .fecha_inicio_relacion_laboral
            .or_else(|| inicio_por_emp.get(&n.id_empleado).copied());
        let factor_persona = match (inicio_persona, fecha_recibo) {
            (Some(ini), Some(f_rec)) => integracion::factor_integracion(ini, f_rec),
            (None, Some(f_rec)) => {
                integracion::factor_integracion_desde_dias(integracion::dias_vacaciones(1, f_rec))
            }
            _ => integracion::FACTOR_PRIMER_ANIO,
        };
        if factor_persona != factor_general_dec {
            algun_factor_difiere = true;
        }
        nomina_integrada_antiguedad += dec_limpio(sueldo + septimo_dia) * factor_persona;

        let sdi = match sdi_mes.get(&(n.id_empleado, anio_recibo, mes_recibo)) {
            Some(s) => *s,
            None => match sdi_mes
                .range((n.id_empleado, 0, 0)..=(n.id_empleado, i32::MAX, 12))
                .next_back()
                .map(|(_, s)| *s)
            {
                Some(s) => {
                    if (1..=12).contains(&mes_recibo) {
                        let quien = if !n.nombre_trabajador.trim().is_empty() {
                            n.nombre_trabajador.trim().to_string()
                        } else if !n.nss.trim().is_empty() {
                            n.nss.trim().to_string()
                        } else {
                            "trabajador sin nombre".to_string()
                        };
                        p.sdi_supuesto
                            .entry((anio_recibo, mes_recibo))
                            .or_default()
                            .insert(quien);
                    }
                    s
                }
                None => 0.0,
            },
        };
        let propuesta = propuesta_sdi::de_persona(&n.nss, sdi_propuesto, sdi_por_persona);
        let sdi_renglon = propuesta.para_f64(sdi);
        let sdi_renglon = if sdi_renglon > 0.0 { sdi_renglon } else { 0.0 };
        p.dias_nomina += dias_obra;
        p.nomina_obra += sueldo + septimo_dia;
        p.otras_percepciones += otras;
        if sdi_renglon > 0.0 && sdi > 0.0 {
            p.diferencia_salario += dias_obra * (sdi_renglon - sdi);
        }
        p.nominas.push(LineaNomina {
            archivo: n.nombre_archivo.clone(),
            inicio: n.fecha_inicial_pago,
            fin: n.fecha_final_pago,
            pago: n.fecha_pago,
            nombre: n.nombre_trabajador.clone(),
            nss: n.nss.clone(),
            salario_diario,
            sdi,
            sdi_propuesto: sdi_renglon,
            propuesta,
            dias_pagados: n.num_dias_pagados,
            dias_obra,
            sueldo,
            septimo_dia,
            otras,
        });
    }
    p.nominas.sort_by(|a, b| (a.inicio, &a.nombre).cmp(&(b.inicio, &b.nombre)));

    // Filtrar percepciones no integradas que queden en centavos != 0 y asignar renglón propio
    // a los conceptos no reconocidos: primero 44, 45 y 46; luego 17..=31 libres (de mayor a menor).
    let filtrados: Vec<_> = acum_no_int
        .into_iter()
        .filter_map(|((anio, mes, _id_emp, clave), (concepto, renglon_opt, nss, nombre, importe))| {
            let redondeado = redondear_centavos(importe);
            (!redondeado.is_zero()).then_some((anio, mes, clave, concepto, renglon_opt, nss, nombre, redondeado))
        })
        .collect();

    let mut usados_oficiales: BTreeSet<u32> = BTreeSet::new();
    let mut sin_renglon: BTreeMap<String, String> = BTreeMap::new();
    for (_, _, clave, concepto, renglon_opt, _, _, _) in &filtrados {
        if let Some(r) = renglon_opt {
            usados_oficiales.insert(*r);
        } else {
            sin_renglon.entry(clave.clone()).or_insert_with(|| concepto.clone());
        }
    }

    let mut disponibles: Vec<u32> = vec![44, 45, 46];
    for r in (17..=31u32).rev() {
        if !usados_oficiales.contains(&r) {
            disponibles.push(r);
        }
    }

    let mut asignacion_sin_renglon: HashMap<String, u32> = HashMap::new();
    let mut etiquetas_a: BTreeMap<u32, String> = BTreeMap::new();
    let total_sin = sin_renglon.len();
    let cap = disponibles.len();
    if total_sin <= cap {
        for ((clave, nombre), renglon) in sin_renglon.into_iter().zip(disponibles) {
            asignacion_sin_renglon.insert(clave, renglon);
            etiquetas_a.insert(renglon, nombre.trim().to_uppercase());
        }
    } else if cap > 0 {
        let directos = cap - 1;
        let ultimo = disponibles[cap - 1];
        for (idx, (clave, nombre)) in sin_renglon.into_iter().enumerate() {
            if idx < directos {
                let renglon = disponibles[idx];
                asignacion_sin_renglon.insert(clave, renglon);
                etiquetas_a.insert(renglon, nombre.trim().to_uppercase());
            } else {
                asignacion_sin_renglon.insert(clave, ultimo);
            }
        }
        etiquetas_a.insert(ultimo, "OTRAS PERCEPCIONES".to_string());
    }

    let mut percepciones_no_integradas: Vec<PercepcionNoIntegrada> = filtrados
        .into_iter()
        .map(|(anio, mes, clave, concepto, renglon_opt, nss, nombre, importe)| {
            let renglon_a = renglon_opt
                .unwrap_or_else(|| asignacion_sin_renglon.get(&clave).copied().unwrap_or(44));
            PercepcionNoIntegrada {
                concepto,
                renglon_a,
                nss,
                nombre,
                anio,
                mes,
                importe,
            }
        })
        .collect();
    percepciones_no_integradas.sort_by(|a, b| {
        (a.anio, a.mes, &a.nombre, &a.nss, &a.concepto)
            .cmp(&(b.anio, b.mes, &b.nombre, &b.nss, &b.concepto))
    });
    p.etiquetas_a = etiquetas_a;
    p.percepciones_no_integradas = percepciones_no_integradas;

    // Construir lista de personas para hoja H ordenadas por días en la obra (desc), nombre y NSS.
    let mut personas_h: Vec<PersonaH> = personas_acum
        .into_iter()
        .map(|(id_emp, acum)| {
            let mut sdi_por_mes = BTreeMap::new();
            for (ym, suma_sdi) in acum.sdi_ponderado {
                if let Some(dias) = acum.sdi_dias.get(&ym).copied().filter(|d| *d > Decimal::ZERO) {
                    sdi_por_mes.insert(ym, redondear_centavos(suma_sdi / dias));
                }
            }
            PersonaH {
                nss: acum.nss,
                nombre: acum.nombre,
                inicio: inicio_por_emp.get(&id_emp).copied(),
                dias_por_mes: acum.dias_por_mes,
                sdi_por_mes,
            }
        })
        .collect();
    personas_h.sort_by(|a, b| {
        let da: Decimal = a.dias_por_mes.values().copied().sum();
        let db: Decimal = b.dias_por_mes.values().copied().sum();
        db.cmp(&da)
            .then_with(|| a.nombre.trim().to_uppercase().cmp(&b.nombre.trim().to_uppercase()))
            .then_with(|| a.nss.trim().cmp(b.nss.trim()))
    });
    p.personas_h = personas_h;

    p.nomina_integrada = p.nomina_obra * factor_integracion;
    p.base_omitida = p.nomina_integrada - p.base_pagada + p.diferencia_salario;
    if algun_factor_difiere && !p.nominas.is_empty() {
        let base_ant = nomina_integrada_antiguedad
            - decimal_desde_f64(p.base_pagada)
            + decimal_desde_f64(p.diferencia_salario);
        p.base_omitida_antiguedad = Some(base_ant.to_f64().unwrap_or(0.0));
    }
    p
}

impl PapelTrabajo {
    /// Salario diario integrado con el que la base omitida queda cubierta por completo.
    pub fn sdi_necesario(&self) -> Option<f64> {
        let dias = f64::from(self.dias_cedula);
        (dias > 0.0).then_some(self.base_pagada / dias + self.base_omitida / dias)
    }

    /// Lo que impide confiar en el resultado, en palabras del analista.
    pub fn avisos(&self) -> Vec<String> {
        let mut v = Vec::new();
        if self.liquidaciones.is_empty() {
            v.push("La revisión no tiene días de cédula asignados a una obra.".to_string());
        }
        if self.nominas.is_empty() {
            v.push("No hay nóminas con días en la obra.".to_string());
        }
        let dif = self.dias_nomina - f64::from(self.dias_cedula);
        if !self.liquidaciones.is_empty() && !self.nominas.is_empty() && dif.abs() > 0.01 {
            v.push(format!(
                "Las nóminas cubren {} días y las cédulas {}: revisa los faltantes antes de usar la base omitida.",
                crate::nominas_view_logic::fmt_dias(self.dias_nomina),
                self.dias_cedula
            ));
        }
        if self.nominas.iter().any(|n| n.sueldo + n.septimo_dia <= 0.0) {
            v.push("Hay recibos sin sueldo ni séptimo día.".to_string());
        }
        if self.nominas.iter().any(|n| n.sdi <= 0.0) {
            v.push("Hay recibos de trabajadores sin salario integrado en las cédulas.".to_string());
        }
        let mut por_renglon: BTreeMap<u32, BTreeSet<String>> = BTreeMap::new();
        for item in &self.percepciones_no_integradas {
            let clave = clave_concepto(&item.concepto);
            if !es_concepto_excluido(&clave) && renglon_hoja_a(&clave).is_none() {
                por_renglon.entry(item.renglon_a).or_default().insert(clave);
            }
        }
        let mut no_reconocidos = BTreeSet::new();
        for item in &self.percepciones_no_integradas {
            let clave = clave_concepto(&item.concepto);
            if !es_concepto_excluido(&clave)
                && renglon_hoja_a(&clave).is_none()
                && no_reconocidos.insert(clave)
            {
                let agrupado = por_renglon
                    .get(&item.renglon_a)
                    .is_some_and(|claves| claves.len() > 1);
                if agrupado {
                    v.push(format!(
                        "«{}» no cabe en un renglón propio y se agrupó en el renglón {} («OTRAS PERCEPCIONES») de la hoja A.",
                        item.concepto.trim(),
                        item.renglon_a
                    ));
                } else {
                    v.push(format!(
                        "«{}» se puso en el renglón {} de la hoja A.",
                        item.concepto.trim(),
                        item.renglon_a
                    ));
                }
            }
        }

        // Avisos de fundamento legal faltante en hoja O.
        let mut sin_fundamento_set = BTreeSet::new();
        let mut sin_fundamento: Vec<String> = Vec::new();
        for item in &self.percepciones_no_integradas {
            let clave = clave_concepto(&item.concepto);
            let r_oficial = renglon_hoja_a(&clave).unwrap_or(0);
            if crate::papel_trabajo_ioq::fundamento_lss(r_oficial, &clave).is_none()
                && sin_fundamento_set.insert(clave)
            {
                sin_fundamento.push(item.concepto.trim().to_string());
            }
        }
        if !sin_fundamento.is_empty() {
            v.push(format!(
                "Falta confirmar el fundamento de: {}.",
                sin_fundamento.join(", ")
            ));
        }

        // Avisos de tope para despensa (40 % UMA × días), asistencia y puntualidad (10 % SBC × días cada una).
        let mut liq_por_mes: BTreeMap<(String, i32, u32), (Decimal, Decimal)> = BTreeMap::new();
        for l in &self.liquidaciones {
            if l.dias_obra <= 0 {
                continue;
            }
            let dias = Decimal::from(l.dias_obra);
            let ent = liq_por_mes
                .entry((clave_nss(&l.nss), l.anio, l.mes))
                .or_insert((Decimal::ZERO, Decimal::ZERO));
            ent.0 += dias;
            if l.sdi > 0.0 {
                ent.1 += dec_limpio(l.sdi) * dias;
            }
        }
        let mut despensa_mes: BTreeMap<(String, i32, u32), (String, Decimal)> = BTreeMap::new();
        let mut asistencia_mes: BTreeMap<(String, i32, u32), (String, Decimal)> = BTreeMap::new();
        let mut puntualidad_mes: BTreeMap<(String, i32, u32), (String, Decimal)> = BTreeMap::new();
        for item in &self.percepciones_no_integradas {
            let clave = clave_concepto(&item.concepto);
            let destino = match renglon_hoja_a(&clave) {
                Some(19) => &mut despensa_mes,
                Some(28) => &mut asistencia_mes,
                Some(29) => &mut puntualidad_mes,
                _ => continue,
            };
            let ent = destino
                .entry((clave_nss(&item.nss), item.anio, item.mes))
                .or_insert_with(|| (item.nombre.trim().to_string(), Decimal::ZERO));
            ent.1 += item.importe;
        }
        let mut umas_faltantes: BTreeSet<i32> = BTreeSet::new();
        for ((k_nss, anio, mes), (nombre, importe)) in despensa_mes {
            match uma_diaria(anio, mes) {
                None => {
                    let anio_vigente = if mes == 1 { anio - 1 } else { anio };
                    if umas_faltantes.insert(anio_vigente) {
                        v.push(format!(
                            "Falta la UMA diaria para {anio_vigente}: no se revisó el tope de despensa en {mes:02}/{anio}."
                        ));
                    }
                }
                Some(uma) => {
                    let dias = liq_por_mes.get(&(k_nss, anio, mes)).map(|(d, _)| *d).unwrap_or(Decimal::ZERO);
                    if dias > Decimal::ZERO {
                        let tope = redondear_centavos(uma * Decimal::new(40, 2) * dias);
                        if importe > tope {
                            v.push(format!(
                                "Despensa de {nombre} en {mes:02}/{anio} ({}) rebasa el tope de 40 % de la UMA ({}); lo que pasa del tope sí integra al salario, consulta al contador.",
                                crate::nominas_view_logic::fmt_money(importe.to_f64().unwrap_or(0.0)),
                                crate::nominas_view_logic::fmt_money(tope.to_f64().unwrap_or(0.0))
                            ));
                        }
                    }
                }
            }
        }
        for (etiqueta, mapa) in [
            ("Premio de asistencia", asistencia_mes),
            ("Premio de puntualidad", puntualidad_mes),
        ] {
            for ((k_nss, anio, mes), (nombre, importe)) in mapa {
                let sbc_dias = liq_por_mes.get(&(k_nss, anio, mes)).map(|(_, s)| *s).unwrap_or(Decimal::ZERO);
                if sbc_dias > Decimal::ZERO {
                    let tope = redondear_centavos(sbc_dias * Decimal::new(10, 2));
                    if importe > tope {
                        v.push(format!(
                            "{etiqueta} de {nombre} en {mes:02}/{anio} ({}) rebasa el tope de 10 % del SBC ({}); lo que pasa del tope sí integra al salario, consulta al contador.",
                            crate::nominas_view_logic::fmt_money(importe.to_f64().unwrap_or(0.0)),
                            crate::nominas_view_logic::fmt_money(tope.to_f64().unwrap_or(0.0))
                        ));
                    }
                }
            }
        }

        // Avisos de recibos sin mes reconocible ni fechas de pago.
        let mut sin_mes_vistos = BTreeSet::new();
        for nombre in &self.recibos_sin_mes {
            if sin_mes_vistos.insert(nombre.as_str()) {
                v.push(format!(
                    "El recibo de {nombre} no tiene mes reconocible: sus percepciones no aparecen en la hoja O."
                ));
            }
        }

        // Avisos agrupados por mes cuando se usó el último SDI conocido de la cédula.
        for (&(anio, mes), nombres) in &self.sdi_supuesto {
            if nombres.is_empty() {
                continue;
            }
            let mes_txt = month_name_es(mes);
            let total = nombres.len();
            let lista = if total <= 5 {
                nombres.iter().map(String::as_str).collect::<Vec<_>>().join(", ")
            } else {
                let primeros = nombres
                    .iter()
                    .take(5)
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{primeros} y {} más", total - 5)
            };
            v.push(format!(
                "Sin salario en la cédula de {mes_txt} {anio} para: {lista}; se usó el último conocido."
            ));
        }

        // Avisos por fecha de inicio laboral faltante (hoja H usa el factor del primer año).
        let sin_inicio: Vec<&str> = self
            .personas_h
            .iter()
            .filter(|p| p.inicio.is_none())
            .map(|p| match (p.nombre.trim(), p.nss.trim()) {
                ("", "") => "trabajador sin nombre",
                ("", nss) => nss,
                (nombre, _) => nombre,
            })
            .collect();
        if !sin_inicio.is_empty() {
            const MAX_NOMBRES: usize = 3;
            let mut quienes = sin_inicio.iter().take(MAX_NOMBRES).copied().collect::<Vec<_>>().join(", ");
            if sin_inicio.len() > MAX_NOMBRES {
                quienes.push_str(&format!(" y {} más", sin_inicio.len() - MAX_NOMBRES));
            }
            v.push(format!(
                "Falta la fecha de inicio laboral de {quienes}: la hoja H usa el factor del primer año."
            ));
        }

        // La fórmula del despacho suma el aumento propuesto a lo que la nómina ya rebasa. Con la nómina casi igual a lo
        // pagado da bien; si ya había una diferencia de fondo, el mismo aumento la cubre y se contaría dos veces.
        let sin_propuesta = self.base_omitida - self.diferencia_salario;
        if self.diferencia_salario > 0.0 && sin_propuesta > self.base_pagada * 0.01 {
            v.push(format!(
                "La nómina ya rebasa lo pagado en {} sin contar el salario propuesto; la base omitida suma además {} \
                 del aumento. Revisa que no se cuente dos veces.",
                crate::nominas_view_logic::fmt_money(sin_propuesta),
                crate::nominas_view_logic::fmt_money(self.diferencia_salario),
            ));
        }

        // Aviso cuando la base omitida con factor por antigüedad difiere del factor general.
        if let Some(base_ant) = self.base_omitida_antiguedad {
            v.push(format!(
                "Con el factor por antigüedad la base omitida sería {} (hoy {}); falta confirmar con el contador cuál se usa.",
                crate::nominas_view_logic::fmt_money(base_ant),
                crate::nominas_view_logic::fmt_money(self.base_omitida)
            ));
        }

        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::calendario_obra::{AsignacionObraMes, CalendarioObra};
    use crate::db::nominas_reporte::{aplicar_calendario, month_name_es};
    use chrono::Datelike;

    fn f(a: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(a, m, d).unwrap()
    }

    /// Obra con sus días por trabajador y mes: (trabajador, mes, días de cédula, días de obra).
    struct Caso {
        anio: i32,
        inicio: NaiveDate,
        fin: NaiveDate,
        meses: Vec<(u128, u32, i16, i16)>,
        otras: Vec<AsignacionObraMes>,
        sdi: f64,
        salario: f64,
        gps: fn(i16) -> f64,
        primera_semana: NaiveDate,
        semanas: i64,
        sdi_propuesto: PropuestaSdi,
    }

    fn resolver(c: Caso) -> PapelTrabajo {
        let rev = Uuid::from_u128(900);
        let obra = Uuid::from_u128(901);
        let mut asignaciones = c.otras.clone();
        let mut liquidaciones = Vec::new();
        for (emp, mes, dias_cedula, dias_obra) in &c.meses {
            let emp = Uuid::from_u128(*emp);
            asignaciones.push(AsignacionObraMes {
                id_empleado: emp,
                id_revision: rev,
                revision: "R".into(),
                obra: "OBRA".into(),
                anio: c.anio,
                mes: *mes,
                dias: i32::from(*dias_obra),
                inicio: Some(c.inicio),
                fin: Some(c.fin),
                movimientos: Vec::new(),
            });
            liquidaciones.push(ReporteLiquidacionRowDb {
                id_empleado: emp,
                id_registro_obra: Some(obra),
                anio_periodo: c.anio as i16,
                mes_periodo_int: *mes as i16,
                dias_cedula: *dias_cedula,
                dias_obra: *dias_obra,
                sdi: c.sdi,
                gps_orig: (c.gps)(*dias_cedula),
                ..Default::default()
            });
        }
        let cal = CalendarioObra::colocar(&asignaciones);
        let encabezados = vec!["Prima de vacaciones a tiempo".to_string(), "Sueldo".into(), "Séptimo día".into()];
        let mut montos = HashMap::new();
        let mut nominas = Vec::new();
        for s in 0..c.semanas {
            for emp in [1u128, 2] {
                let ini = c.primera_semana + chrono::Duration::days(7 * s);
                let fin = ini + chrono::Duration::days(6);
                let id = Uuid::now_v7();
                // La prima vacacional de una semana no debe entrar a la base.
                montos.insert(id, vec![if s == 1 { 975.8 } else { 0.0 }, 6.0 * c.salario, c.salario]);
                nominas.push(NominaReporteRowDb {
                    id_nomina: id,
                    id_empleado: Uuid::from_u128(emp),
                    anio_periodo: c.anio,
                    mes_periodo: month_name_es(fin.month()).to_string(),
                    fecha_inicial_pago: Some(ini),
                    fecha_final_pago: Some(fin),
                    fecha_inicio_relacion_laboral: Some(c.inicio),
                    num_dias_pagados: 7.0,
                    ..Default::default()
                });
            }
        }
        aplicar_calendario(&mut nominas, &cal, Some(rev));
        calcular(
            &liquidaciones,
            &nominas,
            &encabezados,
            &montos,
            c.sdi_propuesto,
            &HashMap::new(),
            FACTOR_INTEGRACION_MINIMO,
        )
    }

    fn cerca(a: f64, b: f64) {
        assert!((a - b).abs() < 0.006, "{a} != {b}");
    }

    /// Obra de abril a septiembre con 300 días.
    #[test]
    fn obra_completa_da_la_base_omitida_del_papel_de_la_analista() {
        let mut meses = Vec::new();
        for emp in [1, 2] {
            meses.extend([(emp, 4, 30, 18), (emp, 5, 31, 31), (emp, 6, 30, 30), (emp, 7, 31, 31), (emp, 8, 31, 31), (emp, 9, 30, 9)]);
        }
        let p = resolver(Caso {
            anio: 2026,
            inicio: f(2026, 4, 13),
            fin: f(2026, 9, 9),
            meses,
            otras: Vec::new(),
            sdi: 330.57,
            salario: 315.04,
            gps: |d| if d == 31 { 102.48 } else { 99.17 },
            primera_semana: f(2026, 4, 13),
            semanas: 22,
            sdi_propuesto: PropuestaSdi::Fijo(Decimal::from(350)),
        });
        assert_eq!((p.dias_cedula, p.dias_nomina), (300, 300.0));
        cerca(p.base_pagada, 99_172.60);
        cerca(p.nomina_obra, 94_512.00);
        cerca(p.base_omitida, 5_829.27);
        assert!(p.avisos().is_empty(), "{:?}", p.avisos());
    }

    /// Aviso solo si la nómina ya rebasaba lo pagado antes de proponer salario.
    #[test]
    fn avisa_si_la_diferencia_se_cuenta_dos_veces() {
        let papel = |omitida: f64, diferencia: f64| PapelTrabajo {
            base_pagada: 35_746.0,
            base_omitida: omitida,
            diferencia_salario: diferencia,
            ..Default::default()
        };
        let avisa = |p: PapelTrabajo| p.avisos().iter().any(|a| a.contains("dos veces"));
        assert!(avisa(papel(10_340.82, 5_121.56)));
        assert!(!avisa(papel(5_219.26, 0.0)), "sin salario propuesto no hay doble cuenta");
        assert!(!avisa(papel(5_121.83, 5_121.56)), "nómina casi igual a lo pagado");
    }

    /// La primera obra termina a media semana y un trabajador se fue antes a la segunda.
    #[test]
    fn obras_traslapadas_dan_las_bases_del_papel_de_la_analista() {
        let anterior = (f(2025, 6, 1), f(2025, 11, 13));
        let siguiente = (f(2025, 11, 3), f(2025, 11, 17));
        let otra = |emp: u128, rango: (NaiveDate, NaiveDate), dias| AsignacionObraMes {
            id_empleado: Uuid::from_u128(emp),
            id_revision: Uuid::from_u128(800),
            revision: "OTRA".into(),
            obra: "OTRA".into(),
            anio: 2025,
            mes: 11,
            dias,
            inicio: Some(rango.0),
            fin: Some(rango.1),
            movimientos: Vec::new(),
        };
        let gps: fn(i16) -> f64 = |d| if d == 31 { 90.69 } else { 87.76 };

        let mut meses = Vec::new();
        for emp in [1, 2] {
            meses.extend([(emp, 6, 30, 30), (emp, 7, 31, 31), (emp, 8, 31, 31), (emp, 9, 30, 30), (emp, 10, 31, 31)]);
        }
        meses.extend([(1, 11, 30, 13), (2, 11, 30, 2)]);
        let p = resolver(Caso {
            anio: 2025,
            inicio: anterior.0,
            fin: anterior.1,
            meses,
            otras: vec![otra(1, siguiente, 4), otra(2, siguiente, 15)],
            sdi: 292.54,
            salario: 278.80,
            gps,
            primera_semana: f(2025, 5, 26),
            semanas: 26,
            sdi_propuesto: PropuestaSdi::Fijo(Decimal::from(330)),
        });
        assert_eq!((p.dias_cedula, p.dias_nomina), (321, 321.0));
        cerca(p.base_pagada, 93_906.00);
        cerca(p.nomina_obra, 89_494.80);
        cerca(p.base_omitida, 12_026.90);
        cerca(p.sdi_necesario().unwrap(), 330.007);
        cerca(p.otras_percepciones, 2.0 * 975.8);

        let p = resolver(Caso {
            anio: 2025,
            inicio: siguiente.0,
            fin: siguiente.1,
            meses: vec![(1, 11, 30, 4), (2, 11, 30, 15)],
            otras: vec![otra(1, anterior, 13), otra(2, anterior, 2)],
            sdi: 292.54,
            salario: 278.80,
            gps,
            primera_semana: f(2025, 11, 3),
            semanas: 3,
            sdi_propuesto: PropuestaSdi::Fijo(Decimal::from(330)),
        });
        assert_eq!((p.dias_cedula, p.dias_nomina), (19, 19.0));
        cerca(p.nomina_obra, 5_297.20);
        cerca(p.base_omitida, 712.04);
    }

    #[test]
    fn avisa_cuando_las_nominas_no_cubren_los_dias() {
        let p = resolver(Caso {
            anio: 2025,
            inicio: f(2025, 11, 3),
            fin: f(2025, 11, 17),
            meses: vec![(1, 11, 30, 15)],
            otras: Vec::new(),
            sdi: 292.54,
            salario: 278.80,
            gps: |_| 87.76,
            primera_semana: f(2025, 11, 3),
            semanas: 1,
            sdi_propuesto: PropuestaSdi::Ninguna,
        });
        assert_eq!(p.dias_nomina, 7.0);
        assert!(p.avisos().iter().any(|a| a.contains("7 días") && a.contains("15")));
        assert_eq!(p.diferencia_salario, 0.0);
    }

    #[test]
    fn usa_sdi_por_persona_aunque_el_general_sea_cero() {
        let rev = Uuid::from_u128(910);
        let obra = Uuid::from_u128(911);
        let (e1, e2) = (Uuid::from_u128(101), Uuid::from_u128(102));
        let (nss1, nss2) = ("01000000001", "01000000002");

        let asignaciones = vec![
            AsignacionObraMes {
                id_empleado: e1,
                id_revision: rev,
                revision: "R".into(),
                obra: "OBRA".into(),
                anio: 2026,
                mes: 5,
                dias: 10,
                inicio: Some(f(2026, 5, 1)),
                fin: Some(f(2026, 5, 10)),
                movimientos: Vec::new(),
            },
            AsignacionObraMes {
                id_empleado: e2,
                id_revision: rev,
                revision: "R".into(),
                obra: "OBRA".into(),
                anio: 2026,
                mes: 5,
                dias: 10,
                inicio: Some(f(2026, 5, 1)),
                fin: Some(f(2026, 5, 10)),
                movimientos: Vec::new(),
            },
        ];
        let liquidaciones = vec![
            ReporteLiquidacionRowDb {
                id_empleado: e1,
                nss: nss1.into(),
                id_registro_obra: Some(obra),
                anio_periodo: 2026,
                mes_periodo_int: 5,
                dias_cedula: 31,
                dias_obra: 10,
                sdi: 300.0,
                gps_orig: 93.0,
                ..Default::default()
            },
            ReporteLiquidacionRowDb {
                id_empleado: e2,
                nss: nss2.into(),
                id_registro_obra: Some(obra),
                anio_periodo: 2026,
                mes_periodo_int: 5,
                dias_cedula: 31,
                dias_obra: 10,
                sdi: 300.0,
                gps_orig: 93.0,
                ..Default::default()
            },
        ];
        let cal = CalendarioObra::colocar(&asignaciones);
        let encabezados = vec!["Sueldo".to_string()];
        let (id1, id2) = (Uuid::from_u128(201), Uuid::from_u128(202));
        let mut montos = HashMap::new();
        montos.insert(id1, vec![2800.0]);
        montos.insert(id2, vec![2800.0]);
        let mut nominas = vec![
            NominaReporteRowDb {
                id_nomina: id1,
                id_empleado: e1,
                nss: nss1.into(),
                anio_periodo: 2026,
                mes_periodo: month_name_es(5).to_string(),
                fecha_inicial_pago: Some(f(2026, 5, 1)),
                fecha_final_pago: Some(f(2026, 5, 10)),
                num_dias_pagados: 10.0,
                ..Default::default()
            },
            NominaReporteRowDb {
                id_nomina: id2,
                id_empleado: e2,
                nss: nss2.into(),
                anio_periodo: 2026,
                mes_periodo: month_name_es(5).to_string(),
                fecha_inicial_pago: Some(f(2026, 5, 1)),
                fecha_final_pago: Some(f(2026, 5, 10)),
                num_dias_pagados: 10.0,
                ..Default::default()
            },
        ];
        aplicar_calendario(&mut nominas, &cal, Some(rev));

        // Con SDI general en 0 y solo e1 con SDI propio 340.0
        let propios = HashMap::from([(nss1.to_string(), PropuestaSdi::Fijo(Decimal::from(340)))]);
        let p = calcular(&liquidaciones, &nominas, &encabezados, &montos, PropuestaSdi::Ninguna, &propios, FACTOR_INTEGRACION_MINIMO);
        assert_eq!(p.sdi_propuesto, 0.0);
        assert_eq!(p.propuesta_general, PropuestaSdi::Ninguna);
        cerca(p.diferencia_salario, 10.0 * (340.0 - 300.0));
        let l1 = p.nominas.iter().find(|n| n.nss == nss1).unwrap();
        let l2 = p.nominas.iter().find(|n| n.nss == nss2).unwrap();
        assert_eq!(l1.sdi_propuesto, 340.0);
        assert_eq!(l1.propuesta, PropuestaSdi::Fijo(Decimal::from(340)));
        assert_eq!(l2.sdi_propuesto, 0.0);
        assert_eq!(l2.propuesta, PropuestaSdi::Ninguna);

        // Con SDI general 320.0, e1 usa 340.0 y e2 usa 320.0
        let general = PropuestaSdi::Fijo(Decimal::from(320));
        let p2 = calcular(&liquidaciones, &nominas, &encabezados, &montos, general, &propios, FACTOR_INTEGRACION_MINIMO);
        assert_eq!(p2.sdi_propuesto, 320.0);
        assert_eq!(p2.propuesta_general, general);
        cerca(p2.diferencia_salario, 10.0 * (340.0 - 300.0) + 10.0 * (320.0 - 300.0));
        let l1 = p2.nominas.iter().find(|n| n.nss == nss1).unwrap();
        let l2 = p2.nominas.iter().find(|n| n.nss == nss2).unwrap();
        assert_eq!(l1.sdi_propuesto, 340.0);
        assert_eq!(l2.sdi_propuesto, 320.0);
    }

    #[test]
    fn aumento_general_y_propuestas_propias_por_persona_y_mes() {
        let obra = Uuid::from_u128(915);
        let (e1, e2) = (Uuid::from_u128(111), Uuid::from_u128(112));
        let (nss1, nss2) = ("02000000001", "02000000002");

        let liquidaciones = vec![
            ReporteLiquidacionRowDb {
                id_empleado: e1,
                nss: nss1.into(),
                nombre_trabajador: "SOLIS DEMO UNO".into(),
                id_registro_obra: Some(obra),
                anio_periodo: 2026,
                mes_periodo_int: 6,
                dias_cedula: 30,
                dias_obra: 10,
                sdi: 257.37,
                gps_orig: 77.21,
                ..Default::default()
            },
            ReporteLiquidacionRowDb {
                id_empleado: e1,
                nss: nss1.into(),
                nombre_trabajador: "SOLIS DEMO UNO".into(),
                id_registro_obra: Some(obra),
                anio_periodo: 2026,
                mes_periodo_int: 7,
                dias_cedula: 31,
                dias_obra: 12,
                sdi: 280.00,
                gps_orig: 86.80,
                ..Default::default()
            },
            ReporteLiquidacionRowDb {
                id_empleado: e2,
                nss: nss2.into(),
                nombre_trabajador: "VERA DEMO DOS".into(),
                id_registro_obra: Some(obra),
                anio_periodo: 2026,
                mes_periodo_int: 6,
                dias_cedula: 30,
                dias_obra: 8,
                sdi: 310.00,
                gps_orig: 93.00,
                ..Default::default()
            },
            ReporteLiquidacionRowDb {
                id_empleado: e2,
                nss: nss2.into(),
                nombre_trabajador: "VERA DEMO DOS".into(),
                id_registro_obra: Some(obra),
                anio_periodo: 2026,
                mes_periodo_int: 7,
                dias_cedula: 31,
                dias_obra: 10,
                sdi: 330.00,
                gps_orig: 102.30,
                ..Default::default()
            },
        ];

        let encabezados = vec!["Sueldo".to_string()];
        let (r1, r2, r3, r4) = (
            Uuid::from_u128(211),
            Uuid::from_u128(212),
            Uuid::from_u128(213),
            Uuid::from_u128(214),
        );
        let montos = HashMap::from([
            (r1, vec![2400.0]),
            (r2, vec![3000.0]),
            (r3, vec![2200.0]),
            (r4, vec![2900.0]),
        ]);
        let nominas = vec![
            NominaReporteRowDb {
                id_nomina: r1,
                id_empleado: e1,
                nss: nss1.into(),
                nombre_trabajador: "SOLIS DEMO UNO".into(),
                anio_periodo: 2026,
                mes_periodo: "JUNIO".into(),
                fecha_inicial_pago: Some(f(2026, 6, 1)),
                fecha_final_pago: Some(f(2026, 6, 10)),
                num_dias_pagados: 10.0,
                dias_obra: Some(10.0),
                ..Default::default()
            },
            NominaReporteRowDb {
                id_nomina: r2,
                id_empleado: e1,
                nss: nss1.into(),
                nombre_trabajador: "SOLIS DEMO UNO".into(),
                anio_periodo: 2026,
                mes_periodo: "JULIO".into(),
                fecha_inicial_pago: Some(f(2026, 7, 1)),
                fecha_final_pago: Some(f(2026, 7, 12)),
                num_dias_pagados: 12.0,
                dias_obra: Some(12.0),
                ..Default::default()
            },
            NominaReporteRowDb {
                id_nomina: r3,
                id_empleado: e2,
                nss: nss2.into(),
                nombre_trabajador: "VERA DEMO DOS".into(),
                anio_periodo: 2026,
                mes_periodo: "JUNIO".into(),
                fecha_inicial_pago: Some(f(2026, 6, 1)),
                fecha_final_pago: Some(f(2026, 6, 8)),
                num_dias_pagados: 8.0,
                dias_obra: Some(8.0),
                ..Default::default()
            },
            NominaReporteRowDb {
                id_nomina: r4,
                id_empleado: e2,
                nss: nss2.into(),
                nombre_trabajador: "VERA DEMO DOS".into(),
                anio_periodo: 2026,
                mes_periodo: "JULIO".into(),
                fecha_inicial_pago: Some(f(2026, 7, 1)),
                fecha_final_pago: Some(f(2026, 7, 10)),
                num_dias_pagados: 10.0,
                dias_obra: Some(10.0),
                ..Default::default()
            },
        ];

        // General Aumento(100): diferencia_salario = 100 × (10 + 12 + 8 + 10) = 4,000.00
        let aum_100 = PropuestaSdi::Aumento(Decimal::new(10000, 2));
        let p = calcular(&liquidaciones, &nominas, &encabezados, &montos, aum_100, &HashMap::new(), FACTOR_INTEGRACION_MINIMO);
        assert_eq!(p.propuesta_general, aum_100);
        cerca(p.sdi_propuesto, 100.0);
        cerca(p.diferencia_salario, 4_000.0);
        let e1_jun = p.nominas.iter().find(|n| n.nss == nss1 && n.inicio == Some(f(2026, 6, 1))).unwrap();
        let e1_jul = p.nominas.iter().find(|n| n.nss == nss1 && n.inicio == Some(f(2026, 7, 1))).unwrap();
        let e2_jun = p.nominas.iter().find(|n| n.nss == nss2 && n.inicio == Some(f(2026, 6, 1))).unwrap();
        let e2_jul = p.nominas.iter().find(|n| n.nss == nss2 && n.inicio == Some(f(2026, 7, 1))).unwrap();
        cerca(e1_jun.sdi_propuesto, 357.37);
        cerca(e1_jul.sdi_propuesto, 380.00);
        cerca(e2_jun.sdi_propuesto, 410.00);
        cerca(e2_jul.sdi_propuesto, 430.00);
        assert!(p.nominas.iter().all(|n| n.propuesta == aum_100));

        // Una persona con Fijo(400) propio y otra con Aumento(50) propio
        let fijo_400 = PropuestaSdi::Fijo(Decimal::new(40000, 2));
        let aum_50 = PropuestaSdi::Aumento(Decimal::new(5000, 2));
        let propios = HashMap::from([
            (nss1.to_string(), fijo_400),
            (nss2.to_string(), aum_50),
        ]);
        let p2 = calcular(&liquidaciones, &nominas, &encabezados, &montos, aum_100, &propios, FACTOR_INTEGRACION_MINIMO);
        let dif_esperada =
            10.0 * (400.0 - 257.37) + 12.0 * (400.0 - 280.0) + 18.0 * 50.0;
        cerca(p2.diferencia_salario, dif_esperada);
        let l1_jun = p2.nominas.iter().find(|n| n.nss == nss1 && n.inicio == Some(f(2026, 6, 1))).unwrap();
        let l2_jul = p2.nominas.iter().find(|n| n.nss == nss2 && n.inicio == Some(f(2026, 7, 1))).unwrap();
        assert_eq!(l1_jun.propuesta, fijo_400);
        cerca(l1_jun.sdi_propuesto, 400.0);
        assert_eq!(l2_jul.propuesta, aum_50);
        cerca(l2_jul.sdi_propuesto, 380.0);
    }

    #[test]
    fn renglon_hoja_a_clasifica_conceptos_y_excluye_aguinaldo_y_prima() {
        assert!(es_concepto_excluido("Sueldo"));
        assert!(es_concepto_excluido("Séptimo día"));
        assert!(es_concepto_excluido("Aguinaldo"));
        assert!(es_concepto_excluido("Prima de vacaciones a tiempo"));
        assert!(es_concepto_excluido("Prima vacacional"));
        assert!(!es_concepto_excluido("Vacaciones a tiempo"));
        assert!(!es_concepto_excluido("Aguinaldo por finiquito"));
        assert!(!es_concepto_excluido("Prima vacacional por finiquito"));

        assert_eq!(renglon_hoja_a("Sueldo"), None);
        assert_eq!(renglon_hoja_a("Séptimo día"), None);
        assert_eq!(renglon_hoja_a("Aguinaldo"), None);
        assert_eq!(renglon_hoja_a("Prima de vacaciones a tiempo"), None);
        assert_eq!(renglon_hoja_a("Prima vacacional"), None);
        assert_eq!(renglon_hoja_a("Tiempo extra doble"), Some(17));
        assert_eq!(renglon_hoja_a("Horas extra"), Some(17));
        assert_eq!(renglon_hoja_a("Fondo de ahorro"), Some(18));
        assert_eq!(renglon_hoja_a("Vales de despensa"), Some(19));
        assert_eq!(renglon_hoja_a("Beca escolar"), Some(20));
        assert_eq!(renglon_hoja_a("Vacaciones a tiempo"), Some(22));
        assert_eq!(renglon_hoja_a("Alimentación"), Some(23));
        assert_eq!(renglon_hoja_a("Comida"), Some(23));
        assert_eq!(renglon_hoja_a("Habitación"), Some(24));
        assert_eq!(renglon_hoja_a("PTU"), Some(25));
        assert_eq!(renglon_hoja_a("P.T.U."), Some(25));
        assert_eq!(renglon_hoja_a("Reparto de utilidades"), Some(25));
        assert_eq!(renglon_hoja_a("Gastos culturales"), Some(26));
        assert_eq!(renglon_hoja_a("Apoyo deportivo"), Some(26));
        assert_eq!(renglon_hoja_a("Días festivos"), Some(27));
        assert_eq!(renglon_hoja_a("Descanso laborado"), Some(27));
        assert_eq!(renglon_hoja_a("Premio de asistencia"), Some(28));
        assert_eq!(renglon_hoja_a("Premio de puntualidad"), Some(29));
        assert_eq!(renglon_hoja_a("Finiquito"), Some(30));
        assert_eq!(renglon_hoja_a("Aguinaldo por finiquito"), Some(30));
        assert_eq!(renglon_hoja_a("Prima vacacional por finiquito"), Some(30));
        assert_eq!(renglon_hoja_a("Indemnización"), Some(30));
        assert_eq!(renglon_hoja_a("Separación laboral"), Some(30));
        assert_eq!(renglon_hoja_a("Prima de antigüedad"), Some(30));
        assert_eq!(renglon_hoja_a("Ajuste al neto"), Some(31));
        assert_eq!(renglon_hoja_a("Redondeo"), Some(31));
        assert_eq!(renglon_hoja_a("Bono de productividad"), Some(21));
        assert_eq!(renglon_hoja_a("Compensación"), Some(21));
        assert_eq!(renglon_hoja_a("Gratificación"), Some(21));
        assert_eq!(renglon_hoja_a("Premio especial"), Some(21));
        assert_eq!(renglon_hoja_a("ISR ajustado por subsidio"), Some(43));
        assert_eq!(renglon_hoja_a("Ajuste al subsidio"), Some(43));
        assert_eq!(renglon_hoja_a("Ayuda de transporte"), None);
    }

    #[test]
    fn percepciones_excluyen_prima_incluyen_ajuste_y_agrupan_por_persona_concepto_mes() {
        let obra = Uuid::from_u128(921);
        let (e1, e2) = (Uuid::from_u128(301), Uuid::from_u128(302));
        let liquidaciones = vec![
            ReporteLiquidacionRowDb {
                id_empleado: e1,
                nss: "03000000001".into(),
                nombre_trabajador: "ALFA UNO".into(),
                id_registro_obra: Some(obra),
                anio_periodo: 2026,
                mes_periodo_int: 4,
                dias_cedula: 30,
                dias_obra: 30,
                sdi: 320.0,
                gps_orig: 96.0,
                ..Default::default()
            },
            ReporteLiquidacionRowDb {
                id_empleado: e2,
                nss: "03000000002".into(),
                nombre_trabajador: "BETA DOS".into(),
                id_registro_obra: Some(obra),
                anio_periodo: 2026,
                mes_periodo_int: 5,
                dias_cedula: 31,
                dias_obra: 31,
                sdi: 320.0,
                gps_orig: 99.2,
                ..Default::default()
            },
        ];
        let encabezados = vec![
            "Sueldo".to_string(),
            "Séptimo día".to_string(),
            "Prima de vacaciones a tiempo".to_string(),
            "Ajuste al neto".to_string(),
            "Tiempo extra doble".to_string(),
            "Despensa".to_string(),
            "Vacaciones a tiempo".to_string(),
            "Ayuda de herramienta".to_string(),
        ];
        let (n1, n2, n3) = (Uuid::from_u128(401), Uuid::from_u128(402), Uuid::from_u128(403));
        let mut montos = HashMap::new();
        montos.insert(n1, vec![3000.0, 500.0, 975.80, 1.16, 150.0, 0.0, 0.0, 200.0]);
        montos.insert(n2, vec![3000.0, 500.0, 0.0, 1.00, 0.0, 300.0, 0.0, 0.0]);
        montos.insert(n3, vec![3000.0, 500.0, 0.0, 0.0, 0.0, 0.0, 450.25, 0.0]);
        // Recibo sin días en obra: no debe entrar.
        let n_fuera = Uuid::from_u128(404);
        montos.insert(n_fuera, vec![2000.0, 300.0, 0.0, 99.99, 500.0, 0.0, 0.0, 0.0]);

        let nominas = vec![
            NominaReporteRowDb {
                id_nomina: n1,
                id_empleado: e1,
                nss: "03000000001".into(),
                nombre_trabajador: "ALFA UNO".into(),
                anio_periodo: 2026,
                mes_periodo: "ABRIL".into(),
                num_dias_pagados: 15.0,
                dias_obra: Some(15.0),
                ..Default::default()
            },
            NominaReporteRowDb {
                id_nomina: n2,
                id_empleado: e1,
                nss: "03000000001".into(),
                nombre_trabajador: "ALFA UNO".into(),
                anio_periodo: 2026,
                mes_periodo: "ABRIL".into(),
                num_dias_pagados: 15.0,
                dias_obra: Some(15.0),
                ..Default::default()
            },
            NominaReporteRowDb {
                id_nomina: n3,
                id_empleado: e2,
                nss: "03000000002".into(),
                nombre_trabajador: "BETA DOS".into(),
                anio_periodo: 2026,
                mes_periodo: "MAYO".into(),
                num_dias_pagados: 31.0,
                dias_obra: Some(31.0),
                ..Default::default()
            },
            NominaReporteRowDb {
                id_nomina: n_fuera,
                id_empleado: e2,
                nss: "03000000002".into(),
                nombre_trabajador: "BETA DOS".into(),
                anio_periodo: 2026,
                mes_periodo: "MAYO".into(),
                num_dias_pagados: 7.0,
                dias_obra: Some(0.0),
                ..Default::default()
            },
        ];

        let p = calcular(&liquidaciones, &nominas, &encabezados, &montos, PropuestaSdi::Ninguna, &HashMap::new(), FACTOR_INTEGRACION_MINIMO);
        // Solo sueldo + séptimo día en nómina sin percepciones: misma base omitida.
        let sin_extras = HashMap::from([
            (n1, vec![3000.0, 500.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
            (n2, vec![3000.0, 500.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
            (n3, vec![3000.0, 500.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
            (n_fuera, vec![2000.0, 300.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
        ]);
        let p_sin = calcular(&liquidaciones, &nominas, &encabezados, &sin_extras, PropuestaSdi::Ninguna, &HashMap::new(), FACTOR_INTEGRACION_MINIMO);
        cerca(p.base_omitida, p_sin.base_omitida);

        // Prima de vacaciones no entra en percepciones_no_integradas, pero sí sigue en otras_percepciones.
        assert!(!p.percepciones_no_integradas.iter().any(|x| x.concepto.contains("Prima")));
        cerca(p.otras_percepciones, 975.80 + 2.16 + 150.0 + 300.0 + 450.25 + 200.0);

        // Ajuste al neto de n1 + n2 se acumula en una sola entrada de 2.16 en renglón 31.
        let ajuste = p.percepciones_no_integradas.iter().find(|x| x.concepto == "Ajuste al neto").unwrap();
        assert_eq!(ajuste.renglon_a, 31);
        assert_eq!((ajuste.anio, ajuste.mes), (2026, 4));
        assert_eq!(ajuste.importe, Decimal::new(216, 2));

        let vac = p.percepciones_no_integradas.iter().find(|x| x.concepto == "Vacaciones a tiempo").unwrap();
        assert_eq!(vac.renglon_a, 22);
        assert_eq!((vac.anio, vac.mes), (2026, 5));
        assert_eq!(vac.importe, Decimal::new(45025, 2));

        let desc = p.percepciones_no_integradas.iter().find(|x| x.concepto == "Ayuda de herramienta").unwrap();
        assert_eq!(desc.renglon_a, 44);
        assert_eq!(p.etiquetas_a.get(&44).map(String::as_str), Some("AYUDA DE HERRAMIENTA"));
        assert!(p.avisos().iter().any(|a| a.contains("Ayuda de herramienta") && a.contains("renglón 44")));
        assert!(!p.avisos().iter().any(|a| a.contains("BONOS")));
        assert_eq!(p.percepciones_no_integradas.len(), 5);
    }

    #[test]
    fn prorrateo_de_percepciones_no_integradas_por_dias_en_obra() {
        let obra = Uuid::from_u128(931);
        let emp = Uuid::from_u128(501);
        let n1 = Uuid::from_u128(601);
        let liquidaciones = vec![ReporteLiquidacionRowDb {
            id_empleado: emp,
            nss: "05000000001".into(),
            nombre_trabajador: "GAMA TRES".into(),
            id_registro_obra: Some(obra),
            anio_periodo: 2026,
            mes_periodo_int: 3,
            dias_cedula: 31,
            dias_obra: 3,
            sdi: 320.0,
            gps_orig: 99.2,
            ..Default::default()
        }];
        let encabezados = vec!["Sueldo".to_string(), "Séptimo día".to_string(), "Despensa".to_string()];
        let montos = HashMap::from([(n1, vec![1800.0, 300.0, 700.0])]);
        let nominas = vec![NominaReporteRowDb {
            id_nomina: n1,
            id_empleado: emp,
            nss: "05000000001".into(),
            nombre_trabajador: "GAMA TRES".into(),
            anio_periodo: 2026,
            mes_periodo: "MARZO".into(),
            fecha_inicial_pago: Some(f(2026, 3, 2)),
            fecha_final_pago: Some(f(2026, 3, 8)),
            fecha_inicio_relacion_laboral: Some(f(2026, 1, 1)),
            num_dias_pagados: 7.0,
            dias_obra: Some(3.0),
            ..Default::default()
        }];

        let p = calcular(&liquidaciones, &nominas, &encabezados, &montos, PropuestaSdi::Ninguna, &HashMap::new(), FACTOR_INTEGRACION_MINIMO);
        // otras_percepciones conserva el importe completo del recibo.
        cerca(p.otras_percepciones, 700.0);
        // percepciones_no_integradas se prorratea 3/7 -> 300.00.
        let desp = p.percepciones_no_integradas.iter().find(|x| x.concepto == "Despensa").unwrap();
        assert_eq!(desp.importe, Decimal::new(30000, 2));
    }

    #[test]
    fn asigna_renglon_propio_para_1_3_4_y_20_conceptos_sin_renglon() {
        let obra = Uuid::from_u128(941);
        let emp = Uuid::from_u128(511);
        let n1 = Uuid::from_u128(611);
        let liquidaciones = vec![ReporteLiquidacionRowDb {
            id_empleado: emp,
            nss: "06000000001".into(),
            nombre_trabajador: "DELTA CUATRO".into(),
            id_registro_obra: Some(obra),
            anio_periodo: 2026,
            mes_periodo_int: 4,
            dias_cedula: 30,
            dias_obra: 30,
            sdi: 320.0,
            gps_orig: 96.0,
            ..Default::default()
        }];
        let correr = |extras: Vec<String>| -> PapelTrabajo {
            let mut encabezados = vec!["Sueldo".to_string()];
            let mut vals = vec![9000.0];
            for e in extras {
                encabezados.push(e);
                vals.push(100.0);
            }
            let montos = HashMap::from([(n1, vals)]);
            let nominas = vec![NominaReporteRowDb {
                id_nomina: n1,
                id_empleado: emp,
                nss: "06000000001".into(),
                nombre_trabajador: "DELTA CUATRO".into(),
                anio_periodo: 2026,
                mes_periodo: "ABRIL".into(),
                fecha_final_pago: Some(f(2026, 4, 30)),
                fecha_inicio_relacion_laboral: Some(f(2026, 1, 1)),
                num_dias_pagados: 30.0,
                dias_obra: Some(30.0),
                ..Default::default()
            }];
            calcular(&liquidaciones, &nominas, &encabezados, &montos, PropuestaSdi::Ninguna, &HashMap::new(), FACTOR_INTEGRACION_MINIMO)
        };

        // 1 concepto sin renglón -> 44
        let p1 = correr(vec!["Apoyo especial".into()]);
        assert_eq!(p1.percepciones_no_integradas[0].renglon_a, 44);
        assert_eq!(p1.etiquetas_a.get(&44).map(String::as_str), Some("APOYO ESPECIAL"));

        // 3 conceptos -> 44, 45, 46
        let p3 = correr(vec!["Concepto C".into(), "Concepto A".into(), "Concepto B".into()]);
        assert_eq!(p3.etiquetas_a.get(&44).map(String::as_str), Some("CONCEPTO A"));
        assert_eq!(p3.etiquetas_a.get(&45).map(String::as_str), Some("CONCEPTO B"));
        assert_eq!(p3.etiquetas_a.get(&46).map(String::as_str), Some("CONCEPTO C"));

        // 4 conceptos -> 44, 45, 46, y el mayor libre de 17..=31 (31)
        let p4 = correr(vec!["Zeta".into(), "Alfa".into(), "Beta".into(), "Gamma".into()]);
        assert_eq!(p4.etiquetas_a.get(&44).map(String::as_str), Some("ALFA"));
        assert_eq!(p4.etiquetas_a.get(&45).map(String::as_str), Some("BETA"));
        assert_eq!(p4.etiquetas_a.get(&46).map(String::as_str), Some("GAMMA"));
        assert_eq!(p4.etiquetas_a.get(&31).map(String::as_str), Some("ZETA"));

        // 20 conceptos sin renglón (18 disponibles: 44,45,46 y 31..=17) -> 17 propios + 3 en 17 «OTRAS PERCEPCIONES»
        let veinte: Vec<String> = (1..=20).map(|i| format!("Extra {i:02}")).collect();
        let p20 = correr(veinte);
        assert_eq!(p20.etiquetas_a.len(), 18);
        assert_eq!(p20.etiquetas_a.get(&17).map(String::as_str), Some("OTRAS PERCEPCIONES"));
        let en_17: Vec<_> = p20.percepciones_no_integradas.iter().filter(|x| x.renglon_a == 17).collect();
        assert_eq!(en_17.len(), 3);
        let suma_total: Decimal = p20.percepciones_no_integradas.iter().map(|x| x.importe).sum();
        assert_eq!(suma_total, Decimal::new(200000, 2));
        assert!(p20.avisos().iter().any(|a| a.contains("OTRAS PERCEPCIONES")));
    }

    #[test]
    fn avisos_de_tope_uma_y_sbc_y_aviso_factor_por_antiguedad() {
        assert_eq!(uma_diaria(2024, 1), None);
        assert_eq!(uma_diaria(2024, 2), Some(Decimal::new(10857, 2)));
        assert_eq!(uma_diaria(2025, 1), Some(Decimal::new(10857, 2)));
        assert_eq!(uma_diaria(2025, 2), Some(Decimal::new(11314, 2)));
        assert_eq!(uma_diaria(2026, 1), Some(Decimal::new(11314, 2)));
        assert_eq!(uma_diaria(2026, 2), Some(Decimal::new(11731, 2)));
        assert_eq!(uma_diaria(2027, 2), None);

        let obra = Uuid::from_u128(951);
        let emp = Uuid::from_u128(521);
        let n1 = Uuid::from_u128(621);
        let liquidaciones = vec![ReporteLiquidacionRowDb {
            id_empleado: emp,
            nss: "07000000001".into(),
            nombre_trabajador: "EPSILON CINCO".into(),
            id_registro_obra: Some(obra),
            anio_periodo: 2026,
            mes_periodo_int: 3,
            dias_cedula: 31,
            dias_obra: 10,
            sdi: 300.0,
            gps_orig: 93.0,
            ..Default::default()
        }];
        let encabezados = vec![
            "Sueldo".to_string(),
            "Despensa".to_string(),
            "Premio de asistencia".to_string(),
            "Premio de puntualidad".to_string(),
        ];
        // Topes en 10 días (marzo 2026, UMA 117.31, SBC 300):
        // despensa 40% * 117.31 * 10 = 469.24 -> 500 rebasa
        // asistencia 10% * 300 * 10 = 300.00 -> 350 rebasa
        // puntualidad 10% * 300 * 10 = 300.00 -> 300 NO rebasa
        let montos = HashMap::from([(n1, vec![2788.0, 500.0, 350.0, 300.0])]);
        let nominas = vec![NominaReporteRowDb {
            id_nomina: n1,
            id_empleado: emp,
            nss: "07000000001".into(),
            nombre_trabajador: "EPSILON CINCO".into(),
            anio_periodo: 2026,
            mes_periodo: "MARZO".into(),
            fecha_inicial_pago: Some(f(2026, 3, 1)),
            fecha_final_pago: Some(f(2026, 3, 10)),
            // 1 año cumplido -> factor 1.05068493 distinto al general 1.04931507
            fecha_inicio_relacion_laboral: Some(f(2025, 1, 1)),
            num_dias_pagados: 10.0,
            dias_obra: Some(10.0),
            ..Default::default()
        }];
        let p = calcular(&liquidaciones, &nominas, &encabezados, &montos, PropuestaSdi::Ninguna, &HashMap::new(), FACTOR_INTEGRACION_MINIMO);
        let avisos = p.avisos();
        assert!(avisos.iter().any(|a| a.contains("Despensa") && a.contains("40 % de la UMA") && a.contains("sí integra")), "{avisos:?}");
        assert!(avisos.iter().any(|a| a.contains("Premio de asistencia") && a.contains("10 % del SBC") && a.contains("sí integra")), "{avisos:?}");
        assert!(!avisos.iter().any(|a| a.contains("Premio de puntualidad")), "{avisos:?}");
        assert!(avisos.iter().any(|a| a.contains("Con el factor por antigüedad la base omitida sería")), "{avisos:?}");
        assert!(p.base_omitida_antiguedad.is_some());
        // La base omitida real NO cambia: sigue con el factor general
        cerca(p.nomina_integrada, 2788.0 * FACTOR_INTEGRACION_MINIMO);

        // Año sin UMA (2027-02): avisa que falta la UMA, no del tope
        let mut liq_2027 = liquidaciones.clone();
        liq_2027[0].anio_periodo = 2027;
        liq_2027[0].mes_periodo_int = 2;
        let mut nom_2027 = nominas.clone();
        nom_2027[0].anio_periodo = 2027;
        nom_2027[0].mes_periodo = "FEBRERO".into();
        nom_2027[0].fecha_inicial_pago = Some(f(2027, 2, 1));
        nom_2027[0].fecha_final_pago = Some(f(2027, 2, 10));
        let p_2027 = calcular(&liq_2027, &nom_2027, &encabezados, &montos, PropuestaSdi::Ninguna, &HashMap::new(), FACTOR_INTEGRACION_MINIMO);
        assert!(p_2027.avisos().iter().any(|a| a.contains("Falta la UMA diaria para 2027")));
        assert!(!p_2027.avisos().iter().any(|a| a.contains("40 % de la UMA")));
    }

    #[test]
    fn mes_desde_fechas_y_aviso_recibo_sin_mes() {
        let obra = Uuid::from_u128(961);
        let (e1, e2, e3, e4) = (
            Uuid::from_u128(701),
            Uuid::from_u128(702),
            Uuid::from_u128(703),
            Uuid::from_u128(704),
        );
        let encabezados = vec!["Sueldo".to_string(), "Despensa".to_string()];
        let liquidaciones = vec![
            ReporteLiquidacionRowDb {
                id_empleado: e1,
                nss: "08000000001".into(),
                nombre_trabajador: "UNO DEMO".into(),
                id_registro_obra: Some(obra),
                anio_periodo: 2026,
                mes_periodo_int: 4,
                dias_cedula: 30,
                dias_obra: 10,
                sdi: 300.0,
                gps_orig: 90.0,
                ..Default::default()
            },
            ReporteLiquidacionRowDb {
                id_empleado: e2,
                nss: "08000000002".into(),
                nombre_trabajador: "DOS DEMO".into(),
                id_registro_obra: Some(obra),
                anio_periodo: 2025,
                mes_periodo_int: 12,
                dias_cedula: 31,
                dias_obra: 10,
                sdi: 310.0,
                gps_orig: 96.1,
                ..Default::default()
            },
        ];
        let (n1, n2, n3, n4) = (
            Uuid::from_u128(801),
            Uuid::from_u128(802),
            Uuid::from_u128(803),
            Uuid::from_u128(804),
        );
        let montos = HashMap::from([
            (n1, vec![2800.0, 100.0]),
            (n2, vec![2800.0, 150.0]),
            (n3, vec![2800.0, 200.0]),
            (n4, vec![2800.0, 250.0]),
        ]);
        let nominas = vec![
            // Sin mes_periodo -> toma fecha_final_pago (abril 2026)
            NominaReporteRowDb {
                id_nomina: n1,
                id_empleado: e1,
                nss: "08000000001".into(),
                nombre_trabajador: "UNO DEMO".into(),
                anio_periodo: 2025,
                mes_periodo: "".into(),
                fecha_final_pago: Some(f(2026, 4, 30)),
                fecha_pago: Some(f(2026, 5, 2)),
                fecha_inicial_pago: Some(f(2026, 4, 15)),
                num_dias_pagados: 10.0,
                dias_obra: Some(10.0),
                ..Default::default()
            },
            // Sin mes_periodo ni fecha_final_pago -> toma fecha_pago (diciembre 2025)
            NominaReporteRowDb {
                id_nomina: n2,
                id_empleado: e2,
                nss: "08000000002".into(),
                nombre_trabajador: "DOS DEMO".into(),
                anio_periodo: 2026,
                mes_periodo: "desconocido".into(),
                fecha_final_pago: None,
                fecha_pago: Some(f(2025, 12, 31)),
                fecha_inicial_pago: Some(f(2025, 11, 1)),
                num_dias_pagados: 10.0,
                dias_obra: Some(10.0),
                ..Default::default()
            },
            // Solo fecha_inicial_pago (febrero 2026)
            NominaReporteRowDb {
                id_nomina: n3,
                id_empleado: e3,
                nss: "08000000003".into(),
                nombre_trabajador: "TRES DEMO".into(),
                anio_periodo: 2024,
                mes_periodo: "-".into(),
                fecha_inicial_pago: Some(f(2026, 2, 10)),
                num_dias_pagados: 10.0,
                dias_obra: Some(10.0),
                ..Default::default()
            },
            // Sin mes ni fechas -> sigue contando en percepciones_no_integradas (A y R) y avisa
            NominaReporteRowDb {
                id_nomina: n4,
                id_empleado: e4,
                nss: "08000000004".into(),
                nombre_trabajador: "CUATRO DEMO".into(),
                anio_periodo: 2026,
                mes_periodo: "".into(),
                num_dias_pagados: 10.0,
                dias_obra: Some(10.0),
                ..Default::default()
            },
        ];

        let p = calcular(&liquidaciones, &nominas, &encabezados, &montos, PropuestaSdi::Ninguna, &HashMap::new(), FACTOR_INTEGRACION_MINIMO);
        let de = |nss: &str| p.percepciones_no_integradas.iter().find(|x| x.nss == nss).unwrap();
        assert_eq!((de("08000000001").anio, de("08000000001").mes), (2026, 4));
        assert_eq!((de("08000000002").anio, de("08000000002").mes), (2025, 12));
        assert_eq!((de("08000000003").anio, de("08000000003").mes), (2026, 2));
        assert_eq!(de("08000000004").mes, 0);
        assert_eq!(de("08000000004").importe, Decimal::new(25000, 2));
        assert_eq!(p.recibos_sin_mes, vec!["CUATRO DEMO".to_string()]);
        assert!(p.avisos().contains(&"El recibo de CUATRO DEMO no tiene mes reconocible: sus percepciones no aparecen en la hoja O.".to_string()));
    }

    #[test]
    fn avisa_sdi_supuesto_agrupado_con_maximo_cinco_nombres() {
        let obra = Uuid::from_u128(971);
        let mut liquidaciones = Vec::new();
        let mut nominas = Vec::new();
        let mut montos = HashMap::new();
        let encabezados = vec!["Sueldo".to_string()];

        for i in 1..=7u128 {
            let emp = Uuid::from_u128(900 + i);
            let n_id = Uuid::from_u128(1000 + i);
            let nombre = format!("TRABAJADOR {i:02}");
            let nss = format!("090000000{i:02}");
            // Solo tiene salario en cédula de marzo 2026, no en abril 2026.
            liquidaciones.push(ReporteLiquidacionRowDb {
                id_empleado: emp,
                nss: nss.clone(),
                nombre_trabajador: nombre.clone(),
                id_registro_obra: Some(obra),
                anio_periodo: 2026,
                mes_periodo_int: 3,
                dias_cedula: 31,
                dias_obra: 10,
                sdi: 325.0,
                gps_orig: 100.75,
                ..Default::default()
            });
            montos.insert(n_id, vec![3000.0]);
            nominas.push(NominaReporteRowDb {
                id_nomina: n_id,
                id_empleado: emp,
                nss,
                nombre_trabajador: nombre,
                anio_periodo: 2026,
                mes_periodo: "ABRIL".into(),
                fecha_inicial_pago: Some(f(2026, 4, 1)),
                fecha_final_pago: Some(f(2026, 4, 10)),
                num_dias_pagados: 10.0,
                dias_obra: Some(10.0),
                ..Default::default()
            });
        }

        let p = calcular(&liquidaciones, &nominas, &encabezados, &montos, PropuestaSdi::Fijo(Decimal::from(350)), &HashMap::new(), FACTOR_INTEGRACION_MINIMO);
        assert_eq!(p.sdi_supuesto.get(&(2026, 4)).unwrap().len(), 7);
        // El cálculo usa el último SDI conocido (325.0).
        assert!(p.nominas.iter().all(|n| (n.sdi - 325.0).abs() < 1e-9));
        let avisos = p.avisos();
        assert!(avisos.contains(&"Sin salario en la cédula de ABRIL 2026 para: TRABAJADOR 01, TRABAJADOR 02, TRABAJADOR 03, TRABAJADOR 04, TRABAJADOR 05 y 2 más; se usó el último conocido.".to_string()), "{avisos:?}");
    }
}
