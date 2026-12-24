//! Papel de trabajo de la revisión: base de cotización pagada (cédulas), nómina integrada de los días en obra y
//! base de cotización omitida con el salario diario integrado que se propone.
//!
//! - Base pagada = Σ guarderías (GPS) de la obra ÷ 1 %, sin redondear renglón por renglón.
//! - Nómina de la obra = sueldo + séptimo día de los recibos, recortados a los días en obra. En una semana partida
//!   el séptimo día queda en cero y el sueldo es días × salario diario.
//! - Base omitida = nómina de la obra × factor de integración − base pagada + días × (SDI propuesto − SDI cotizado).

use std::collections::{BTreeMap, HashMap};

use chrono::NaiveDate;
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use uuid::Uuid;

use crate::db::nominas_reporte::{clave_concepto, month_num_from_es, NominaReporteRowDb};
use crate::db::prorrateo::{decimal_desde_f64, factor_prorrateo};
use crate::db::reporte_liquidaciones::ReporteLiquidacionRowDb;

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
    pub dias_pagados: f64,
    pub dias_obra: f64,
    pub sueldo: f64,
    pub septimo_dia: f64,
    /// Demás percepciones del recibo (prima vacacional, ajustes…): se muestran, no entran a la base.
    pub otras: f64,
}

#[derive(Debug, Clone, Default)]
pub struct PapelTrabajo {
    pub liquidaciones: Vec<LineaLiquidacion>,
    pub nominas: Vec<LineaNomina>,
    pub sdi_propuesto: f64,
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
}

/// Días de cédula y factor de la obra en el renglón, con la misma regla del reporte de liquidaciones.
fn factor_de(l: &ReporteLiquidacionRowDb) -> Decimal {
    factor_prorrateo(true, i32::from(l.dias_cedula), i32::from(l.dias_obra), l.lic, l.inc, l.aus)
}

/// Devuelve el SDI propuesto aplicable al NSS: el propio si existe y es > 0; si no, el general.
fn sdi_propuesto_de(nss: &str, general: f64, por_persona: &HashMap<String, f64>) -> f64 {
    let propio = por_persona.get(nss.trim()).copied().or_else(|| {
        let digitos: String = nss.chars().filter(|c| c.is_ascii_digit()).collect();
        (digitos.len() == 11)
            .then_some(digitos)
            .and_then(|d| por_persona.get(&d).copied())
    });
    propio.filter(|v| v.is_finite() && *v > 0.0).unwrap_or(general)
}

/// Calcula el papel de trabajo. `encabezados` y `montos` son las percepciones por nómina, alineadas.
pub fn calcular(
    liquidaciones: &[ReporteLiquidacionRowDb],
    nominas: &[NominaReporteRowDb],
    encabezados: &[String],
    montos: &HashMap<Uuid, Vec<f64>>,
    sdi_propuesto: f64,
    sdi_por_persona: &HashMap<String, f64>,
    factor_integracion: f64,
) -> PapelTrabajo {
    let mut p = PapelTrabajo { sdi_propuesto, factor_integracion, ..Default::default() };

    let mut gps = Decimal::ZERO;
    let mut sdi_mes: BTreeMap<(Uuid, i32, u32), f64> = BTreeMap::new();
    for l in liquidaciones.iter().filter(|l| l.id_registro_obra.is_some() && l.dias_obra > 0) {
        let (anio, mes) = (i32::from(l.anio_periodo), u32::try_from(l.mes_periodo_int).unwrap_or(0));
        gps += decimal_desde_f64(l.gps_orig) * factor_de(l);
        p.dias_cedula += i32::from(l.dias_obra);
        if l.sdi > 0.0 {
            sdi_mes.insert((l.id_empleado, anio, mes), l.sdi);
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

    let columnas = |busca: &str| -> Vec<usize> {
        encabezados.iter().enumerate().filter(|(_, h)| clave_concepto(h).contains(busca)).map(|(i, _)| i).collect()
    };
    let (col_septimo, mut col_sueldo) = (columnas("SEPTIMO"), columnas("SUELDO"));
    col_sueldo.retain(|i| !col_septimo.contains(i));

    for n in nominas {
        let Some(dias_obra) = n.dias_obra.filter(|d| *d > 0.0) else { continue };
        let vacio = Vec::new();
        let m = montos.get(&n.id_nomina).unwrap_or(&vacio);
        let suma = |cols: &[usize]| cols.iter().filter_map(|i| m.get(*i)).sum::<f64>();
        let (mut sueldo, mut septimo_dia) = (suma(&col_sueldo), suma(&col_septimo));
        let otras = m.iter().sum::<f64>() - sueldo - septimo_dia;
        let pagados = if n.num_dias_pagados > 0.0 { n.num_dias_pagados } else { dias_obra };
        let salario_diario = (sueldo + septimo_dia) / pagados;
        if dias_obra < pagados {
            sueldo = salario_diario * dias_obra;
            septimo_dia = 0.0;
        }
        let sdi = sdi_mes
            .get(&(n.id_empleado, n.anio_periodo, month_num_from_es(&n.mes_periodo)))
            .or_else(|| sdi_mes.range((n.id_empleado, 0, 0)..=(n.id_empleado, i32::MAX, 12)).next_back().map(|(_, s)| s))
            .copied()
            .unwrap_or(0.0);
        let sdi_renglon = sdi_propuesto_de(&n.nss, sdi_propuesto, sdi_por_persona);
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
            dias_pagados: n.num_dias_pagados,
            dias_obra,
            sueldo,
            septimo_dia,
            otras,
        });
    }
    p.nominas.sort_by(|a, b| (a.inicio, &a.nombre).cmp(&(b.inicio, &b.nombre)));
    p.nomina_integrada = p.nomina_obra * factor_integracion;
    p.base_omitida = p.nomina_integrada - p.base_pagada + p.diferencia_salario;
    p
}

impl PapelTrabajo {
    /// Salario diario integrado con el que la base omitida queda cubierta por completo.
    pub fn sdi_necesario(&self) -> Option<f64> {
        let dias = f64::from(self.dias_cedula);
        (dias > 0.0).then(|| self.base_pagada / dias + self.base_omitida / dias)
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
        sdi_propuesto: f64,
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
            sdi_propuesto: 350.0,
        });
        assert_eq!((p.dias_cedula, p.dias_nomina), (300, 300.0));
        cerca(p.base_pagada, 99_172.60);
        cerca(p.nomina_obra, 94_512.00);
        cerca(p.base_omitida, 5_829.27);
        assert!(p.avisos().is_empty(), "{:?}", p.avisos());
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
            sdi_propuesto: 330.0,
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
            sdi_propuesto: 330.0,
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
            sdi_propuesto: 0.0,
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
        let propios = HashMap::from([(nss1.to_string(), 340.0)]);
        let p = calcular(&liquidaciones, &nominas, &encabezados, &montos, 0.0, &propios, FACTOR_INTEGRACION_MINIMO);
        assert_eq!(p.sdi_propuesto, 0.0);
        cerca(p.diferencia_salario, 10.0 * (340.0 - 300.0));
        let l1 = p.nominas.iter().find(|n| n.nss == nss1).unwrap();
        let l2 = p.nominas.iter().find(|n| n.nss == nss2).unwrap();
        assert_eq!(l1.sdi_propuesto, 340.0);
        assert_eq!(l2.sdi_propuesto, 0.0);

        // Con SDI general 320.0, e1 usa 340.0 y e2 usa 320.0
        let p2 = calcular(&liquidaciones, &nominas, &encabezados, &montos, 320.0, &propios, FACTOR_INTEGRACION_MINIMO);
        assert_eq!(p2.sdi_propuesto, 320.0);
        cerca(p2.diferencia_salario, 10.0 * (340.0 - 300.0) + 10.0 * (320.0 - 300.0));
        let l1 = p2.nominas.iter().find(|n| n.nss == nss1).unwrap();
        let l2 = p2.nominas.iter().find(|n| n.nss == nss2).unwrap();
        assert_eq!(l1.sdi_propuesto, 340.0);
        assert_eq!(l2.sdi_propuesto, 320.0);
    }
}
