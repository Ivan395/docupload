//! Resumen de la carga de nóminas: lógica pura, sin base de datos ni interfaz.
//!
//! Cruza las nóminas del registro patronal con los días de cédula (liquidaciones) y con
//! el periodo revisado de la revisión, y produce totales, desgloses por mes y por
//! trabajador, y agrupaciones por tipo de nómina y periodicidad.

use chrono::{Datelike, NaiveDate};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

use crate::db::nominas_reporte::{DiasCedulaMes, NominaReporteRowDb};

/// Periodo revisado (inicio, fin), ambos inclusivos.
pub type Periodo = (NaiveDate, NaiveDate);

/// Totales de un conjunto de nóminas y de días de cédula.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Totales {
    pub nominas: usize,
    pub trabajadores: usize,
    /// Meses distintos (año, mes) con nóminas.
    pub meses: usize,
    pub dias_pagados: f64,
    pub percepciones: f64,
    pub dias_cedula: f64,
    /// dias_pagados / trabajadores (0 si no hay trabajadores).
    pub prom_dias_trabajador: f64,
    /// percepciones / trabajadores (0 si no hay trabajadores).
    pub prom_percepciones_trabajador: f64,
    /// Solo nóminas con SDI > 0; 0.0 si ninguna.
    pub sdi_min: f64,
    pub sdi_prom: f64,
    pub sdi_max: f64,
    pub primer_periodo: Option<NaiveDate>,
    pub ultimo_periodo: Option<NaiveDate>,
    /// Trabajadores únicos con días de cédula (> 0).
    pub trabajadores_en_cedulas: usize,
    /// Trabajadores únicos presentes tanto en nóminas como en cédulas (`dias_cedula > 0`).
    pub trabajadores_en_ambos: usize,
    /// Trabajadores únicos con nóminas que NO están en cédulas (`dias_cedula <= 0`).
    pub trabajadores_solo_nomina: usize,
    /// Trabajadores únicos con días de cédula (> 0) y sin nóminas.
    pub trabajadores_solo_cedula: usize,
    /// Días pagados en nómina correspondientes a trabajadores que coinciden en cédulas.
    pub dias_pagados_en_ambos: f64,
    /// Días pagados en nómina correspondientes a trabajadores que NO están en cédulas.
    pub dias_pagados_solo_nomina: f64,
    /// Percepciones en nómina correspondientes a trabajadores que coinciden en cédulas.
    pub percepciones_en_ambos: f64,
    /// Percepciones en nómina correspondientes a trabajadores que NO están en cédulas.
    pub percepciones_solo_nomina: f64,
}

/// Fila del desglose mensual.
#[derive(Debug, Clone, PartialEq)]
pub struct FilaMes {
    pub anio: i32,
    pub mes: u32,
    /// El mes se cruza con el periodo revisado.
    pub en_revision: bool,
    pub nominas: usize,
    pub trabajadores: usize,
    pub dias_pagados: f64,
    pub percepciones: f64,
    pub dias_cedula: f64,
    /// dias_pagados - dias_cedula.
    pub diferencia_dias: f64,
    /// Trabajadores con nómina ese mes y sin días de cédula (> 0) ese mes.
    pub trabajadores_solo_nomina: usize,
    /// Trabajadores con días de cédula (> 0) ese mes y sin nómina ese mes.
    pub trabajadores_solo_cedula: usize,
}

/// Fila del desglose por trabajador.
#[derive(Debug, Clone, PartialEq)]
pub struct FilaTrabajador {
    pub id_empleado: Uuid,
    pub nombre: String,
    pub nss: String,
    /// Tiene alguna nómina dentro del periodo, o algún mes de cédula que se cruza con él.
    pub en_revision: bool,
    pub nominas: usize,
    pub nominas_en_revision: usize,
    pub primer_periodo: Option<NaiveDate>,
    pub ultimo_periodo: Option<NaiveDate>,
    pub dias_pagados: f64,
    pub percepciones: f64,
    /// Promedio de SDI > 0 de sus nóminas; 0 si ninguno.
    pub sdi_prom: f64,
    pub dias_cedula: f64,
    /// dias_pagados - dias_cedula.
    pub diferencia_dias: f64,
    /// No tiene nóminas pero sí días de cédula.
    pub solo_en_cedula: bool,
    /// Tiene nóminas pero no figura en cédulas (`dias_cedula <= 0.0`).
    pub solo_en_nomina: bool,
}

/// Conteo de nóminas por una etiqueta (tipo o periodicidad).
#[derive(Debug, Clone, PartialEq)]
pub struct Grupo {
    pub etiqueta: String,
    pub nominas: usize,
    pub nominas_en_revision: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResumenCargaNominas {
    pub periodo_revision: Option<Periodo>,
    pub general: Totales,
    pub revision: Totales,
    pub por_mes: Vec<FilaMes>,
    pub por_trabajador: Vec<FilaTrabajador>,
    pub tipos_nomina: Vec<Grupo>,
    pub periodicidades: Vec<Grupo>,
}

/// `true` si la fecha cae dentro del periodo (inicio y fin inclusivos).
pub fn en_periodo(fecha: Option<NaiveDate>, periodo: Option<Periodo>) -> bool {
    match (fecha, periodo) {
        (Some(f), Some((inicio, fin))) => inicio <= f && f <= fin,
        _ => false,
    }
}

/// `true` si el mes (año, mes) se cruza con el periodo, aunque sea solo un día.
pub fn mes_en_periodo(anio: i32, mes: u32, periodo: Option<Periodo>) -> bool {
    let Some((inicio, fin)) = periodo else {
        return false;
    };
    let Some(primer_dia) = NaiveDate::from_ymd_opt(anio, mes, 1) else {
        return false;
    };
    let primer_dia_siguiente = if mes == 12 {
        NaiveDate::from_ymd_opt(anio + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(anio, mes + 1, 1)
    };
    let Some(ultimo_dia) = primer_dia_siguiente.and_then(|d| d.pred_opt()) else {
        return false;
    };
    primer_dia <= fin && ultimo_dia >= inicio
}

/// Nombre legible del tipo de nómina (código CFDI "O" o "E").
pub fn etiqueta_tipo_nomina(codigo: &str) -> String {
    let limpio = codigo.trim();
    match limpio.to_uppercase().as_str() {
        "" => "Sin dato".to_string(),
        "O" => "Ordinaria".to_string(),
        "E" => "Extraordinaria".to_string(),
        _ => limpio.to_string(),
    }
}

/// Nombre legible de la periodicidad (código CFDI "01".."99").
pub fn etiqueta_periodicidad(codigo: &str) -> String {
    let limpio = codigo.trim();
    if limpio.is_empty() {
        return "Sin dato".to_string();
    }
    crate::nominas::utils::normalize_periodicidad(Some(limpio), None)
}

fn promedio(suma: f64, n: usize) -> f64 {
    if n == 0 {
        0.0
    } else {
        suma / n as f64
    }
}

fn mes_de(fecha: NaiveDate) -> (i32, u32) {
    (fecha.year(), fecha.month())
}

/// Totales de un conjunto de nóminas y de días de cédula ya filtrado.
fn totales(nominas: &[&NominaReporteRowDb], cedula: &[&DiasCedulaMes]) -> Totales {
    let trabajadores: HashSet<Uuid> = nominas.iter().map(|n| n.id_empleado).collect();
    let mut cedula_por_empleado: HashMap<Uuid, f64> = HashMap::new();
    for c in cedula {
        *cedula_por_empleado.entry(c.id_empleado).or_insert(0.0) += c.dias;
    }
    let trabajadores_con_cedula: HashSet<Uuid> = cedula_por_empleado
        .into_iter()
        .filter_map(|(id, dias)| if dias > 0.0 { Some(id) } else { None })
        .collect();

    let trabajadores_en_cedulas = trabajadores_con_cedula.len();
    let trabajadores_en_ambos = trabajadores
        .iter()
        .filter(|id| trabajadores_con_cedula.contains(id))
        .count();
    let trabajadores_solo_nomina = trabajadores.len().saturating_sub(trabajadores_en_ambos);
    let trabajadores_solo_cedula = trabajadores_con_cedula
        .iter()
        .filter(|id| !trabajadores.contains(id))
        .count();

    let mut dias_pagados_en_ambos = 0.0;
    let mut dias_pagados_solo_nomina = 0.0;
    let mut percepciones_en_ambos = 0.0;
    let mut percepciones_solo_nomina = 0.0;
    for n in nominas {
        if trabajadores_con_cedula.contains(&n.id_empleado) {
            dias_pagados_en_ambos += n.num_dias_pagados;
            percepciones_en_ambos += n.total_percepciones;
        } else {
            dias_pagados_solo_nomina += n.num_dias_pagados;
            percepciones_solo_nomina += n.total_percepciones;
        }
    }

    let meses: HashSet<(i32, u32)> = nominas
        .iter()
        .filter_map(|n| n.fecha_periodo.map(mes_de))
        .collect();
    let dias_pagados: f64 = nominas.iter().map(|n| n.num_dias_pagados).sum();
    let percepciones: f64 = nominas.iter().map(|n| n.total_percepciones).sum();
    let dias_cedula: f64 = cedula.iter().map(|c| c.dias).sum();

    let sdis: Vec<f64> = nominas
        .iter()
        .map(|n| n.salario_diario_integrado)
        .filter(|s| *s > 0.0)
        .collect();
    let (sdi_min, sdi_prom, sdi_max) = if sdis.is_empty() {
        (0.0, 0.0, 0.0)
    } else {
        let suma: f64 = sdis.iter().sum();
        (
            sdis.iter().copied().fold(f64::INFINITY, f64::min),
            promedio(suma, sdis.len()),
            sdis.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        )
    };

    let n_trabajadores = trabajadores.len();
    Totales {
        nominas: nominas.len(),
        trabajadores: n_trabajadores,
        meses: meses.len(),
        dias_pagados,
        percepciones,
        dias_cedula,
        prom_dias_trabajador: promedio(dias_pagados, n_trabajadores),
        prom_percepciones_trabajador: promedio(percepciones, n_trabajadores),
        sdi_min,
        sdi_prom,
        sdi_max,
        primer_periodo: nominas.iter().filter_map(|n| n.fecha_periodo).min(),
        ultimo_periodo: nominas.iter().filter_map(|n| n.fecha_periodo).max(),
        trabajadores_en_cedulas,
        trabajadores_en_ambos,
        trabajadores_solo_nomina,
        trabajadores_solo_cedula,
        dias_pagados_en_ambos,
        dias_pagados_solo_nomina,
        percepciones_en_ambos,
        percepciones_solo_nomina,
    }
}

#[derive(Default)]
struct AcumuladoMes {
    nominas: usize,
    trabajadores: HashSet<Uuid>,
    dias_pagados: f64,
    percepciones: f64,
    dias_cedula: f64,
}

fn filas_por_mes(
    filas: &[NominaReporteRowDb],
    cedula: &[DiasCedulaMes],
    periodo: Option<Periodo>,
) -> Vec<FilaMes> {
    let mut meses: BTreeMap<(i32, u32), AcumuladoMes> = BTreeMap::new();
    let mut nomina_emp_mes: HashSet<(Uuid, i32, u32)> = HashSet::new();
    for n in filas {
        let Some(fecha) = n.fecha_periodo else {
            continue;
        };
        let (anio, mes) = mes_de(fecha);
        let a = meses.entry((anio, mes)).or_default();
        a.nominas += 1;
        a.trabajadores.insert(n.id_empleado);
        a.dias_pagados += n.num_dias_pagados;
        a.percepciones += n.total_percepciones;
        nomina_emp_mes.insert((n.id_empleado, anio, mes));
    }

    // Varias filas de cédula del mismo (empleado, año, mes) se suman.
    let mut cedula_emp_mes: HashMap<(Uuid, i32, u32), f64> = HashMap::new();
    for c in cedula {
        meses.entry((c.anio, c.mes)).or_default().dias_cedula += c.dias;
        *cedula_emp_mes.entry((c.id_empleado, c.anio, c.mes)).or_insert(0.0) += c.dias;
    }

    let mut solo_cedula_por_mes: HashMap<(i32, u32), usize> = HashMap::new();
    for ((id, anio, mes), dias) in &cedula_emp_mes {
        if *dias > 0.0 && !nomina_emp_mes.contains(&(*id, *anio, *mes)) {
            *solo_cedula_por_mes.entry((*anio, *mes)).or_insert(0) += 1;
        }
    }

    meses
        .into_iter()
        .map(|((anio, mes), a)| {
            let solo_nomina = a
                .trabajadores
                .iter()
                .filter(|id| cedula_emp_mes.get(&(**id, anio, mes)).copied().unwrap_or(0.0) <= 0.0)
                .count();
            FilaMes {
                anio,
                mes,
                en_revision: mes_en_periodo(anio, mes, periodo),
                nominas: a.nominas,
                trabajadores: a.trabajadores.len(),
                dias_pagados: a.dias_pagados,
                percepciones: a.percepciones,
                dias_cedula: a.dias_cedula,
                diferencia_dias: a.dias_pagados - a.dias_cedula,
                trabajadores_solo_nomina: solo_nomina,
                trabajadores_solo_cedula: solo_cedula_por_mes.get(&(anio, mes)).copied().unwrap_or(0),
            }
        })
        .collect()
}

#[derive(Default)]
struct AcumuladoTrabajador {
    nombre: String,
    nss: String,
    en_revision: bool,
    nominas: usize,
    nominas_en_revision: usize,
    primer_periodo: Option<NaiveDate>,
    ultimo_periodo: Option<NaiveDate>,
    dias_pagados: f64,
    percepciones: f64,
    sdi_suma: f64,
    sdi_n: usize,
    dias_cedula: f64,
}

fn filas_por_trabajador(
    filas: &[NominaReporteRowDb],
    cedula: &[DiasCedulaMes],
    periodo: Option<Periodo>,
) -> Vec<FilaTrabajador> {
    let mut trabajadores: HashMap<Uuid, AcumuladoTrabajador> = HashMap::new();

    for n in filas {
        let a = trabajadores.entry(n.id_empleado).or_default();
        if a.nombre.is_empty() {
            a.nombre = n.nombre_trabajador.clone();
        }
        if a.nss.is_empty() {
            a.nss = n.nss.clone();
        }
        a.nominas += 1;
        if en_periodo(n.fecha_periodo, periodo) {
            a.nominas_en_revision += 1;
            a.en_revision = true;
        }
        if let Some(fecha) = n.fecha_periodo {
            a.primer_periodo = Some(a.primer_periodo.map_or(fecha, |p| p.min(fecha)));
            a.ultimo_periodo = Some(a.ultimo_periodo.map_or(fecha, |u| u.max(fecha)));
        }
        a.dias_pagados += n.num_dias_pagados;
        a.percepciones += n.total_percepciones;
        if n.salario_diario_integrado > 0.0 {
            a.sdi_suma += n.salario_diario_integrado;
            a.sdi_n += 1;
        }
    }

    for c in cedula {
        let a = trabajadores.entry(c.id_empleado).or_default();
        if a.nombre.is_empty() {
            a.nombre = c.nombre.clone();
        }
        if a.nss.is_empty() {
            a.nss = c.nss.clone();
        }
        a.dias_cedula += c.dias;
        if mes_en_periodo(c.anio, c.mes, periodo) {
            a.en_revision = true;
        }
    }

    let mut lista: Vec<FilaTrabajador> = trabajadores
        .into_iter()
        .map(|(id, a)| FilaTrabajador {
            id_empleado: id,
            nombre: a.nombre,
            nss: a.nss,
            en_revision: a.en_revision,
            nominas: a.nominas,
            nominas_en_revision: a.nominas_en_revision,
            primer_periodo: a.primer_periodo,
            ultimo_periodo: a.ultimo_periodo,
            dias_pagados: a.dias_pagados,
            percepciones: a.percepciones,
            sdi_prom: promedio(a.sdi_suma, a.sdi_n),
            dias_cedula: a.dias_cedula,
            diferencia_dias: a.dias_pagados - a.dias_cedula,
            solo_en_cedula: a.nominas == 0 && a.dias_cedula > 0.0,
            solo_en_nomina: a.nominas > 0 && a.dias_cedula <= 0.0,
        })
        .collect();
    lista.sort_by(|a, b| a.nombre.cmp(&b.nombre).then_with(|| a.nss.cmp(&b.nss)));
    lista
}

/// Agrupa las nóminas por la etiqueta que devuelve `clave`; orden por cantidad descendente
/// y luego por etiqueta ascendente.
fn agrupar<F: Fn(&NominaReporteRowDb) -> String>(
    nominas: &[&NominaReporteRowDb],
    clave: F,
    periodo: Option<Periodo>,
) -> Vec<Grupo> {
    let mut mapa: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for &n in nominas {
        let entrada = mapa.entry(clave(n)).or_insert((0, 0));
        entrada.0 += 1;
        if en_periodo(n.fecha_periodo, periodo) {
            entrada.1 += 1;
        }
    }
    let mut grupos: Vec<Grupo> = mapa
        .into_iter()
        .map(|(etiqueta, (nominas, en_revision))| Grupo {
            etiqueta,
            nominas,
            nominas_en_revision: en_revision,
        })
        .collect();
    grupos.sort_by(|a, b| b.nominas.cmp(&a.nominas).then_with(|| a.etiqueta.cmp(&b.etiqueta)));
    grupos
}

/// Arma el resumen de la carga: `filas` son todas las nóminas del registro patronal y
/// `cedula` todos sus días de cédula por mes; `periodo` es el periodo revisado, si existe.
pub fn resumir(
    filas: &[NominaReporteRowDb],
    cedula: &[DiasCedulaMes],
    periodo: Option<Periodo>,
) -> ResumenCargaNominas {
    let todas_nominas: Vec<&NominaReporteRowDb> = filas.iter().collect();
    let todas_cedula: Vec<&DiasCedulaMes> = cedula.iter().collect();
    let general = totales(&todas_nominas, &todas_cedula);

    let revision = if periodo.is_some() {
        let nominas_rev: Vec<&NominaReporteRowDb> = filas
            .iter()
            .filter(|n| en_periodo(n.fecha_periodo, periodo))
            .collect();
        let cedula_rev: Vec<&DiasCedulaMes> = cedula
            .iter()
            .filter(|c| mes_en_periodo(c.anio, c.mes, periodo))
            .collect();
        totales(&nominas_rev, &cedula_rev)
    } else {
        Totales::default()
    };

    ResumenCargaNominas {
        periodo_revision: periodo,
        general,
        revision,
        por_mes: filas_por_mes(filas, cedula, periodo),
        por_trabajador: filas_por_trabajador(filas, cedula, periodo),
        tipos_nomina: agrupar(&todas_nominas, |n| etiqueta_tipo_nomina(&n.tipo_nomina), periodo),
        periodicidades: agrupar(&todas_nominas, |n| etiqueta_periodicidad(&n.periodicidad), periodo),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn d(anio: i32, mes: u32, dia: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(anio, mes, dia).expect("fecha de prueba inválida")
    }

    pub(crate) fn nomina(
        emp: Uuid,
        nombre: &str,
        nss: &str,
        fecha: Option<NaiveDate>,
        dias: f64,
        percepciones: f64,
        sdi: f64,
        tipo: &str,
        periodicidad: &str,
    ) -> NominaReporteRowDb {
        NominaReporteRowDb {
            id_nomina: Uuid::nil(),
            id_empleado: emp,
            nombre_trabajador: nombre.to_string(),
            nss: nss.to_string(),
            rfc: String::new(),
            curp: String::new(),
            registro_patronal: String::new(),
            periodo_str: String::new(),
            anio_periodo: fecha.map_or(0, |f| f.year()),
            mes_periodo: String::new(),
            fecha_periodo: fecha,
            semana_fiscal: 0,
            fecha_inicial_pago: None,
            fecha_final_pago: None,
            fecha_pago: None,
            fecha_inicio_relacion_laboral: None,
            fecha_emision_cfdi: None,
            fecha_timbrado: None,
            num_dias_pagados: dias,
            dias_cedula: 0.0,
            dias_obra: None,
            dias_obra_por_mes: Default::default(),
            total_sueldos: 0.0,
            total_gravado: 0.0,
            total_exento: 0.0,
            total_percepciones: percepciones,
            percepciones_gravadas: 0.0,
            percepciones_exentas: 0.0,
            num_percepciones: 0,
            salario_diario_integrado: sdi,
            salario_diario_calculado: 0.0,
            tipo_nomina: tipo.to_string(),
            periodicidad: periodicidad.to_string(),
            version_nomina: String::new(),
            nombre_archivo: String::new(),
        }
    }

    pub(crate) fn cedula(emp: Uuid, nombre: &str, nss: &str, anio: i32, mes: u32, dias: f64) -> DiasCedulaMes {
        DiasCedulaMes {
            id_empleado: emp,
            nombre: nombre.to_string(),
            nss: nss.to_string(),
            anio,
            mes,
            dias,
        }
    }

    fn cerca(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    fn periodo_abr_jun() -> Option<Periodo> {
        Some((d(2026, 4, 1), d(2026, 6, 30)))
    }

    /// Dos trabajadores con nóminas en marzo, abril, junio y julio, más un trabajador solo en cédula.
    fn escenario() -> (Vec<NominaReporteRowDb>, Vec<DiasCedulaMes>) {
        let ana = Uuid::from_u128(1);
        let bea = Uuid::from_u128(2);
        let carlos = Uuid::from_u128(3);
        let filas = vec![
            nomina(ana, "ANA", "A1", Some(d(2026, 3, 15)), 15.0, 1000.0, 300.0, "O", "04"),
            nomina(ana, "ANA", "A1", Some(d(2026, 4, 15)), 15.0, 1000.0, 300.0, "O", "04"),
            nomina(ana, "ANA", "A1", Some(d(2026, 7, 15)), 15.0, 1000.0, 0.0, "O", "04"),
            nomina(bea, "BEA", "B2", Some(d(2026, 4, 30)), 30.0, 2000.0, 500.0, "E", "05"),
            nomina(bea, "BEA", "B2", Some(d(2026, 6, 30)), 30.0, 2000.0, 600.0, "E", "05"),
        ];
        let cedula_rows = vec![
            cedula(ana, "ANA", "A1", 2026, 3, 15.0),
            cedula(ana, "ANA", "A1", 2026, 4, 15.0),
            cedula(bea, "BEA", "B2", 2026, 4, 20.0),
            cedula(carlos, "CARLOS", "C3", 2026, 5, 10.0),
            cedula(carlos, "CARLOS", "C3", 2026, 5, 5.0),
        ];
        (filas, cedula_rows)
    }

    fn fila_mes(resumen: &ResumenCargaNominas, anio: i32, mes: u32) -> &FilaMes {
        resumen
            .por_mes
            .iter()
            .find(|f| f.anio == anio && f.mes == mes)
            .expect("falta el mes en el desglose")
    }

    fn fila_trabajador<'a>(resumen: &'a ResumenCargaNominas, nss: &str) -> &'a FilaTrabajador {
        resumen
            .por_trabajador
            .iter()
            .find(|f| f.nss == nss)
            .expect("falta el trabajador en el desglose")
    }

    #[test]
    fn en_periodo_incluye_los_bordes() {
        let p = periodo_abr_jun();
        assert!(en_periodo(Some(d(2026, 4, 1)), p));
        assert!(en_periodo(Some(d(2026, 6, 30)), p));
        assert!(!en_periodo(Some(d(2026, 3, 31)), p));
        assert!(!en_periodo(Some(d(2026, 7, 1)), p));
        assert!(!en_periodo(None, p));
        assert!(!en_periodo(Some(d(2026, 4, 15)), None));
    }

    #[test]
    fn mes_en_periodo_en_los_bordes() {
        let p = periodo_abr_jun();
        assert!(!mes_en_periodo(2026, 3, p));
        assert!(mes_en_periodo(2026, 4, p));
        assert!(mes_en_periodo(2026, 6, p));
        assert!(!mes_en_periodo(2026, 7, p));
        assert!(!mes_en_periodo(2026, 13, p));
        assert!(!mes_en_periodo(2026, 4, None));

        // Un mes que solo toca un día del periodo sí cuenta.
        let toca_fin = Some((d(2026, 6, 30), d(2026, 7, 10)));
        assert!(mes_en_periodo(2026, 6, toca_fin));
        assert!(mes_en_periodo(2026, 7, toca_fin));
        assert!(!mes_en_periodo(2026, 5, toca_fin));

        let toca_inicio = Some((d(2026, 5, 31), d(2026, 6, 1)));
        assert!(mes_en_periodo(2026, 5, toca_inicio));
        assert!(mes_en_periodo(2026, 6, toca_inicio));
        assert!(!mes_en_periodo(2026, 7, toca_inicio));

        // Cambio de año.
        let fin_de_anio = Some((d(2026, 12, 31), d(2027, 1, 5)));
        assert!(mes_en_periodo(2026, 12, fin_de_anio));
        assert!(mes_en_periodo(2027, 1, fin_de_anio));
        assert!(!mes_en_periodo(2027, 2, fin_de_anio));
    }

    #[test]
    fn resumir_con_periodo_separa_general_y_revision() {
        let (filas, cedula_rows) = escenario();
        let r = resumir(&filas, &cedula_rows, periodo_abr_jun());

        assert_eq!(r.periodo_revision, periodo_abr_jun());

        // General: 5 nóminas, 2 trabajadores, meses 3/4/6/7, cédula 65.
        let g = r.general;
        assert_eq!(g.nominas, 5);
        assert_eq!(g.trabajadores, 2);
        assert_eq!(g.meses, 4);
        assert!(cerca(g.dias_pagados, 105.0));
        assert!(cerca(g.percepciones, 7000.0));
        assert!(cerca(g.dias_cedula, 65.0));
        assert!(cerca(g.prom_dias_trabajador, 52.5));
        assert!(cerca(g.prom_percepciones_trabajador, 3500.0));
        assert!(cerca(g.sdi_min, 300.0));
        assert!(cerca(g.sdi_max, 600.0));
        assert!(cerca(g.sdi_prom, 425.0));
        assert_eq!(g.primer_periodo, Some(d(2026, 3, 15)));
        assert_eq!(g.ultimo_periodo, Some(d(2026, 7, 15)));

        // Revisión: nóminas de abril y junio; cédula de abril, mayo y junio.
        let v = r.revision;
        assert_eq!(v.nominas, 3);
        assert_eq!(v.trabajadores, 2);
        assert_eq!(v.meses, 2);
        assert!(cerca(v.dias_pagados, 75.0));
        assert!(cerca(v.percepciones, 5000.0));
        assert!(cerca(v.dias_cedula, 50.0));
        assert!(cerca(v.prom_dias_trabajador, 37.5));
        assert!(cerca(v.prom_percepciones_trabajador, 2500.0));
        assert!(cerca(v.sdi_min, 300.0));
        assert!(cerca(v.sdi_max, 600.0));
        assert!(cerca(v.sdi_prom, 1400.0 / 3.0));
        assert_eq!(v.primer_periodo, Some(d(2026, 4, 15)));
        assert_eq!(v.ultimo_periodo, Some(d(2026, 6, 30)));
    }

    #[test]
    fn resumir_por_mes_marca_revision_y_diferencias() {
        let (filas, cedula_rows) = escenario();
        let r = resumir(&filas, &cedula_rows, periodo_abr_jun());
        assert_eq!(r.por_mes.len(), 5);

        let meses: Vec<(i32, u32)> = r.por_mes.iter().map(|f| (f.anio, f.mes)).collect();
        assert_eq!(meses, vec![(2026, 3), (2026, 4), (2026, 5), (2026, 6), (2026, 7)]);

        let marzo = fila_mes(&r, 2026, 3);
        assert!(!marzo.en_revision);
        assert_eq!(marzo.nominas, 1);
        assert!(cerca(marzo.diferencia_dias, 0.0));
        assert_eq!(marzo.trabajadores_solo_nomina, 0);
        assert_eq!(marzo.trabajadores_solo_cedula, 0);

        let abril = fila_mes(&r, 2026, 4);
        assert!(abril.en_revision);
        assert_eq!(abril.nominas, 2);
        assert!(cerca(abril.dias_pagados, 45.0));
        assert!(cerca(abril.dias_cedula, 35.0));
        assert!(cerca(abril.diferencia_dias, 10.0));
        assert_eq!(abril.trabajadores_solo_nomina, 0);
        assert_eq!(abril.trabajadores_solo_cedula, 0);

        // Mayo: solo cédula de Carlos (dos filas que se suman a 15 días).
        let mayo = fila_mes(&r, 2026, 5);
        assert!(mayo.en_revision);
        assert_eq!(mayo.nominas, 0);
        assert_eq!(mayo.trabajadores, 0);
        assert!(cerca(mayo.dias_cedula, 15.0));
        assert!(cerca(mayo.diferencia_dias, -15.0));
        assert_eq!(mayo.trabajadores_solo_cedula, 1);
        assert_eq!(mayo.trabajadores_solo_nomina, 0);

        let junio = fila_mes(&r, 2026, 6);
        assert!(junio.en_revision);
        assert!(cerca(junio.diferencia_dias, 30.0));
        assert_eq!(junio.trabajadores_solo_nomina, 1);
        assert_eq!(junio.trabajadores_solo_cedula, 0);

        let julio = fila_mes(&r, 2026, 7);
        assert!(!julio.en_revision);
        assert_eq!(julio.trabajadores_solo_nomina, 1);
    }

    #[test]
    fn resumir_por_trabajador_incluye_solo_cedula() {
        let (filas, cedula_rows) = escenario();
        let r = resumir(&filas, &cedula_rows, periodo_abr_jun());
        assert_eq!(r.por_trabajador.len(), 3);

        let nombres: Vec<&str> = r.por_trabajador.iter().map(|f| f.nombre.as_str()).collect();
        assert_eq!(nombres, vec!["ANA", "BEA", "CARLOS"]);

        let ana = fila_trabajador(&r, "A1");
        assert!(ana.en_revision);
        assert!(!ana.solo_en_cedula);
        assert_eq!(ana.nominas, 3);
        assert_eq!(ana.nominas_en_revision, 1);
        assert_eq!(ana.primer_periodo, Some(d(2026, 3, 15)));
        assert_eq!(ana.ultimo_periodo, Some(d(2026, 7, 15)));
        assert!(cerca(ana.dias_pagados, 45.0));
        assert!(cerca(ana.sdi_prom, 300.0));
        assert!(cerca(ana.dias_cedula, 30.0));
        assert!(cerca(ana.diferencia_dias, 15.0));

        let bea = fila_trabajador(&r, "B2");
        assert!(bea.en_revision);
        assert_eq!(bea.nominas, 2);
        assert_eq!(bea.nominas_en_revision, 2);
        assert!(cerca(bea.sdi_prom, 550.0));
        assert!(cerca(bea.dias_cedula, 20.0));
        assert!(cerca(bea.diferencia_dias, 40.0));

        let carlos = fila_trabajador(&r, "C3");
        assert!(carlos.en_revision);
        assert!(carlos.solo_en_cedula);
        assert_eq!(carlos.nominas, 0);
        assert_eq!(carlos.primer_periodo, None);
        assert!(cerca(carlos.dias_cedula, 15.0));
        assert!(cerca(carlos.diferencia_dias, -15.0));
    }

    #[test]
    fn resumir_agrupa_tipos_y_periodicidades() {
        let (filas, cedula_rows) = escenario();
        let r = resumir(&filas, &cedula_rows, periodo_abr_jun());

        assert_eq!(
            r.tipos_nomina,
            vec![
                Grupo { etiqueta: "Ordinaria".into(), nominas: 3, nominas_en_revision: 1 },
                Grupo { etiqueta: "Extraordinaria".into(), nominas: 2, nominas_en_revision: 2 },
            ]
        );
        assert_eq!(
            r.periodicidades,
            vec![
                Grupo { etiqueta: "Quincenal".into(), nominas: 3, nominas_en_revision: 1 },
                Grupo { etiqueta: "Mensual".into(), nominas: 2, nominas_en_revision: 2 },
            ]
        );
    }

    #[test]
    fn resumir_sin_periodo_no_marca_revision() {
        let (filas, cedula_rows) = escenario();
        let r = resumir(&filas, &cedula_rows, None);

        assert_eq!(r.periodo_revision, None);
        assert_eq!(r.revision, Totales::default());
        assert_eq!(r.general.nominas, 5);
        assert!(r.por_mes.iter().all(|f| !f.en_revision));
        assert!(r.por_trabajador.iter().all(|f| !f.en_revision));
        assert!(r.por_trabajador.iter().all(|f| f.nominas_en_revision == 0));
        assert!(r.tipos_nomina.iter().all(|g| g.nominas_en_revision == 0));
        assert!(r.periodicidades.iter().all(|g| g.nominas_en_revision == 0));
    }

    #[test]
    fn etiquetas_de_tipo_y_periodicidad() {
        assert_eq!(etiqueta_tipo_nomina("O"), "Ordinaria");
        assert_eq!(etiqueta_tipo_nomina("e "), "Extraordinaria");
        assert_eq!(etiqueta_tipo_nomina(""), "Sin dato");
        assert_eq!(etiqueta_tipo_nomina("  "), "Sin dato");
        assert_eq!(etiqueta_tipo_nomina(" X "), "X");

        assert_eq!(etiqueta_periodicidad("02"), "Semanal");
        assert_eq!(etiqueta_periodicidad("04"), "Quincenal");
        assert_eq!(etiqueta_periodicidad(""), "Sin dato");
    }

    #[test]
    fn comparativa_cero_cedulas_con_nominas() {
        let ana = Uuid::from_u128(10);
        let bea = Uuid::from_u128(11);
        let filas = vec![
            nomina(ana, "ANA", "A1", Some(d(2026, 4, 15)), 15.0, 1200.0, 300.0, "O", "04"),
            nomina(bea, "BEA", "B2", Some(d(2026, 4, 30)), 15.0, 1800.0, 400.0, "O", "04"),
        ];
        let r = resumir(&filas, &[], periodo_abr_jun());
        let g = r.general;
        assert_eq!(g.trabajadores, 2);
        assert_eq!(g.trabajadores_en_cedulas, 0);
        assert_eq!(g.trabajadores_en_ambos, 0);
        assert_eq!(g.trabajadores_solo_nomina, 2);
        assert_eq!(g.trabajadores_solo_cedula, 0);
        assert!(cerca(g.dias_pagados_en_ambos, 0.0));
        assert!(cerca(g.dias_pagados_solo_nomina, 30.0));
        assert!(cerca(g.percepciones_en_ambos, 0.0));
        assert!(cerca(g.percepciones_solo_nomina, 3000.0));
        assert!(r.por_trabajador.iter().all(|t| t.solo_en_nomina && !t.solo_en_cedula));
    }

    #[test]
    fn comparativa_cero_nominas_con_cedulas() {
        let ana = Uuid::from_u128(20);
        let bea = Uuid::from_u128(21);
        let cedulas = vec![
            cedula(ana, "ANA", "A1", 2026, 4, 30.0),
            cedula(bea, "BEA", "B2", 2026, 5, 15.0),
        ];
        let r = resumir(&[], &cedulas, periodo_abr_jun());
        let g = r.general;
        assert_eq!(g.trabajadores, 0);
        assert_eq!(g.trabajadores_en_cedulas, 2);
        assert_eq!(g.trabajadores_en_ambos, 0);
        assert_eq!(g.trabajadores_solo_nomina, 0);
        assert_eq!(g.trabajadores_solo_cedula, 2);
        assert!(cerca(g.dias_pagados_en_ambos, 0.0));
        assert!(cerca(g.dias_pagados_solo_nomina, 0.0));
        assert!(cerca(g.percepciones_en_ambos, 0.0));
        assert!(cerca(g.percepciones_solo_nomina, 0.0));
        assert!(r.por_trabajador.iter().all(|t| t.solo_en_cedula && !t.solo_en_nomina));
    }

    #[test]
    fn comparativa_traslape_parcial_general_y_revision() {
        let ana = Uuid::from_u128(30); // en ambos (general y revisión)
        let bea = Uuid::from_u128(31); // solo en nóminas (general y revisión)
        let carlos = Uuid::from_u128(32); // solo en cédulas (general y revisión)
        let diana = Uuid::from_u128(33); // en nómina fuera de revisión, cédula dentro de revisión

        let filas = vec![
            nomina(ana, "ANA", "A1", Some(d(2026, 4, 15)), 15.0, 1000.0, 300.0, "O", "04"),
            nomina(bea, "BEA", "B2", Some(d(2026, 5, 15)), 20.0, 2500.0, 400.0, "O", "04"),
            nomina(diana, "DIANA", "D4", Some(d(2026, 3, 15)), 10.0, 900.0, 300.0, "O", "04"),
        ];
        let cedulas = vec![
            cedula(ana, "ANA", "A1", 2026, 4, 15.0),
            cedula(carlos, "CARLOS", "C3", 2026, 5, 30.0),
            cedula(diana, "DIANA", "D4", 2026, 4, 10.0),
        ];

        let r = resumir(&filas, &cedulas, periodo_abr_jun());

        // General: Ana y Diana en ambos (2), Bea solo nómina (1), Carlos solo cédula (1)
        let g = r.general;
        assert_eq!(g.trabajadores, 3);
        assert_eq!(g.trabajadores_en_cedulas, 3);
        assert_eq!(g.trabajadores_en_ambos, 2);
        assert_eq!(g.trabajadores_solo_nomina, 1);
        assert_eq!(g.trabajadores_solo_cedula, 1);
        assert!(cerca(g.dias_pagados_en_ambos, 25.0));
        assert!(cerca(g.dias_pagados_solo_nomina, 20.0));
        assert!(cerca(g.percepciones_en_ambos, 1900.0));
        assert!(cerca(g.percepciones_solo_nomina, 2500.0));

        // Revisión (Abr-Jun): nóminas = Ana, Bea; cédulas = Ana, Carlos, Diana
        // => en_ambos = 1 (Ana), solo_nomina = 1 (Bea), solo_cedula = 2 (Carlos, Diana)
        let v = r.revision;
        assert_eq!(v.trabajadores, 2);
        assert_eq!(v.trabajadores_en_cedulas, 3);
        assert_eq!(v.trabajadores_en_ambos, 1);
        assert_eq!(v.trabajadores_solo_nomina, 1);
        assert_eq!(v.trabajadores_solo_cedula, 2);
        assert!(cerca(v.dias_pagados_en_ambos, 15.0));
        assert!(cerca(v.dias_pagados_solo_nomina, 20.0));
        assert!(cerca(v.percepciones_en_ambos, 1000.0));
        assert!(cerca(v.percepciones_solo_nomina, 2500.0));

        let f_ana = fila_trabajador(&r, "A1");
        assert!(!f_ana.solo_en_nomina && !f_ana.solo_en_cedula);
        let f_bea = fila_trabajador(&r, "B2");
        assert!(f_bea.solo_en_nomina && !f_bea.solo_en_cedula);
        let f_carlos = fila_trabajador(&r, "C3");
        assert!(!f_carlos.solo_en_nomina && f_carlos.solo_en_cedula);
    }

    #[test]
    fn comparativa_vacio_y_traslape_completo() {
        let vacio = resumir(&[], &[], None);
        assert_eq!(vacio.general, Totales::default());
        assert_eq!(vacio.revision, Totales::default());
        assert!(!vacio.general.prom_dias_trabajador.is_nan());
        assert!(!vacio.general.prom_percepciones_trabajador.is_nan());

        let ana = Uuid::from_u128(40);
        let filas = vec![nomina(ana, "ANA", "A1", Some(d(2026, 4, 15)), 15.0, 1500.0, 300.0, "O", "04")];
        let cedulas = vec![cedula(ana, "ANA", "A1", 2026, 4, 15.0)];
        let r = resumir(&filas, &cedulas, periodo_abr_jun());
        assert_eq!(r.general.trabajadores_en_ambos, 1);
        assert_eq!(r.general.trabajadores_solo_nomina, 0);
        assert_eq!(r.general.trabajadores_solo_cedula, 0);
        assert_eq!(r.revision.trabajadores_en_ambos, 1);
        assert_eq!(r.revision.trabajadores_solo_nomina, 0);
        assert_eq!(r.revision.trabajadores_solo_cedula, 0);
    }
}
