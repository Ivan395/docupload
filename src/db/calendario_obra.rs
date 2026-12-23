//! Calendario de obra de cada trabajador: qué día del mes trabajó en qué obra.
//!
//! La cédula solo dice cuántos días corresponden a la obra en el mes. Para recortar las semanas de nómina a la
//! obra y para no contar dos veces a un trabajador que pasa de una obra a otra (aunque estén en revisiones
//! distintas del mismo registro patronal) hace falta saber cuáles son esos días. Aquí se colocan: dentro de la
//! vigencia de la obra, con el trabajador activo y sin ocupar días que ya son de otra obra.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{Datelike, NaiveDate};
use uuid::Uuid;

use crate::db::local::GenericClient;
use crate::db::nominas_reporte::{AlcanceNominas, SQL_MES_RL_NOM};
use crate::db::reporte_liquidaciones::{calculate_employee_active_intervals, EmployeeMovement};
use crate::db::schema::format_pg_error;
use crate::db::topes::movimientos_de;

/// Días que un trabajador tiene asignados a una obra en un mes.
#[derive(Debug, Clone)]
pub struct AsignacionObraMes {
    pub id_empleado: Uuid,
    pub id_revision: Uuid,
    pub revision: String,
    pub obra: String,
    pub anio: i32,
    pub mes: u32,
    pub dias: i32,
    pub inicio: Option<NaiveDate>,
    pub fin: Option<NaiveDate>,
    pub movimientos: Vec<EmployeeMovement>,
}

/// Obra en la que estuvo el trabajador un día.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiaDeObra {
    pub id_revision: Uuid,
    pub revision: String,
    pub obra: String,
}

/// Días asignados que no caben: el trabajador ya está en otra obra esos días.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Traslape {
    pub id_empleado: Uuid,
    pub id_revision: Uuid,
    pub obra: String,
    pub anio: i32,
    pub mes: u32,
    pub dias: i32,
}

#[derive(Debug, Clone, Default)]
pub struct CalendarioObra {
    por_empleado: HashMap<Uuid, BTreeMap<NaiveDate, DiaDeObra>>,
    pub traslapes: Vec<Traslape>,
}

/// Primer y último día del mes.
pub fn limites_mes(anio: i32, mes: u32) -> Option<(NaiveDate, NaiveDate)> {
    let ini = NaiveDate::from_ymd_opt(anio, mes, 1)?;
    let sig = if mes == 12 { NaiveDate::from_ymd_opt(anio + 1, 1, 1)? } else { NaiveDate::from_ymd_opt(anio, mes + 1, 1)? };
    Some((ini, sig.pred_opt()?))
}

/// Días del mes en los que la obra está vigente y el trabajador activo.
fn dias_posibles(a: &AsignacionObraMes) -> Vec<NaiveDate> {
    let Some((ini, fin)) = limites_mes(a.anio, a.mes) else { return Vec::new() };
    let activos = calculate_employee_active_intervals(ini, fin, &a.movimientos);
    ini.iter_days()
        .take_while(|d| *d <= fin)
        .filter(|d| a.inicio.is_none_or(|i| *d >= i) && a.fin.is_none_or(|f| *d <= f))
        .filter(|d| activos.iter().any(|(i, f)| d >= i && d <= f))
        .collect()
}

fn mes_siguiente(anio: i32, mes: u32) -> (i32, u32) {
    if mes == 12 { (anio + 1, 1) } else { (anio, mes + 1) }
}

fn mes_anterior(anio: i32, mes: u32) -> (i32, u32) {
    if mes == 1 { (anio - 1, 12) } else { (anio, mes - 1) }
}

impl CalendarioObra {
    /// Coloca los días de cada asignación. En cada mes empieza por la obra con menos holgura (la que solo puede
    /// ir en unos días concretos) para que las demás se acomoden alrededor. Si aun así sobran días posibles, usa
    /// los primeros del mes, salvo que la obra empiece ese mes y siga en el siguiente: entonces, los últimos.
    pub fn colocar(asignaciones: &[AsignacionObraMes]) -> Self {
        let mut cal = Self::default();
        let meses_con_obra: HashSet<(Uuid, &str, i32, u32)> =
            asignaciones.iter().filter(|a| a.dias > 0).map(|a| (a.id_empleado, a.obra.as_str(), a.anio, a.mes)).collect();
        let mut grupos: BTreeMap<(Uuid, i32, u32), Vec<&AsignacionObraMes>> = BTreeMap::new();
        for a in asignaciones.iter().filter(|a| a.dias > 0) {
            grupos.entry((a.id_empleado, a.anio, a.mes)).or_default().push(a);
        }
        for ((emp, anio, mes), mut pendientes) in grupos {
            let ocupados = cal.por_empleado.entry(emp).or_default();
            pendientes.sort_by(|a, b| (a.inicio, &a.obra, a.id_revision).cmp(&(b.inicio, &b.obra, b.id_revision)));
            while !pendientes.is_empty() {
                let (i, libres) = pendientes
                    .iter()
                    .enumerate()
                    .map(|(i, a)| {
                        let libres: Vec<NaiveDate> =
                            dias_posibles(a).into_iter().filter(|d| !ocupados.contains_key(d)).collect();
                        (i, libres)
                    })
                    .min_by_key(|(i, libres)| ((libres.len() as i32 - pendientes[*i].dias).max(0), *i))
                    .expect("hay asignaciones pendientes");
                let a = pendientes.remove(i);
                let n = (a.dias as usize).min(libres.len());
                let (pa, pm) = mes_anterior(anio, mes);
                let (sa, sm) = mes_siguiente(anio, mes);
                let venia = meses_con_obra.contains(&(emp, a.obra.as_str(), pa, pm));
                let sigue = meses_con_obra.contains(&(emp, a.obra.as_str(), sa, sm));
                let elegidos = if sigue && !venia { &libres[libres.len() - n..] } else { &libres[..n] };
                for d in elegidos {
                    ocupados.insert(
                        *d,
                        DiaDeObra { id_revision: a.id_revision, revision: a.revision.clone(), obra: a.obra.clone() },
                    );
                }
                let sobran = a.dias - n as i32;
                if sobran > 0 {
                    cal.traslapes.push(Traslape {
                        id_empleado: emp,
                        id_revision: a.id_revision,
                        obra: a.obra.clone(),
                        anio,
                        mes,
                        dias: sobran,
                    });
                }
            }
        }
        cal
    }

    /// Días del rango en los que el trabajador estuvo en una obra (de la revisión, si se indica).
    pub fn dias_en_obra(&self, emp: Uuid, revision: Option<Uuid>, ini: NaiveDate, fin: NaiveDate) -> Vec<NaiveDate> {
        if ini > fin {
            return Vec::new();
        }
        self.por_empleado
            .get(&emp)
            .map(|m| {
                m.range(ini..=fin)
                    .filter(|(_, o)| revision.is_none_or(|r| o.id_revision == r))
                    .map(|(d, _)| *d)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Días del rango que el trabajador ya tiene en obras de otras revisiones.
    pub fn ocupados_por_otras(&self, emp: Uuid, revision: Uuid, ini: NaiveDate, fin: NaiveDate) -> Vec<(NaiveDate, &DiaDeObra)> {
        if ini > fin {
            return Vec::new();
        }
        self.por_empleado
            .get(&emp)
            .map(|m| m.range(ini..=fin).filter(|(_, o)| o.id_revision != revision).map(|(d, o)| (*d, o)).collect())
            .unwrap_or_default()
    }

    pub fn tiene_empleado(&self, emp: Uuid) -> bool {
        self.por_empleado.get(&emp).is_some_and(|m| !m.is_empty())
    }
}

/// Lee las asignaciones guardadas. Con alcance de revisión trae también las demás revisiones de su registro
/// patronal, para saber qué días ya están ocupados; una obra repetida en varias revisiones cuenta una sola vez.
pub fn cargar_calendario<C: GenericClient>(client: &mut C, alcance: AlcanceNominas) -> Result<CalendarioObra, String> {
    let condicion = match alcance {
        AlcanceNominas::Revision(_) => {
            "rl.id_registro_patronal = (SELECT x.id_registro_patronal FROM revisiones x WHERE x.id = $1)".to_string()
        }
        otro => otro.condicion("rl", "e"),
    };
    let sql = format!(
        "SELECT rl.id, rl.id_empleado, rl.id_revision, COALESCE(NULLIF(TRIM(r.folio), ''), TRIM(r.nombre), ''), \
                rl.anio_periodo, {SQL_MES_RL_NOM}, COALESCE(d.clave, ''), d.fecha, \
                TRIM(COALESCE(ro.numero, '')), COALESCE(d.dias_registro_obra, 0), ro.fecha_inicio, ro.fecha_fin \
         FROM reportes_liquidaciones rl \
         JOIN empleados e ON e.id = rl.id_empleado \
         JOIN revisiones r ON r.id = rl.id_revision \
         JOIN reportes_detalles_liquidaciones d ON d.id_reporte_liquidacion = rl.id \
         LEFT JOIN registros_obras ro ON ro.id = d.id_registro_obra AND ro.activa \
         WHERE rl.estado = 'ACTIVO' AND {condicion} \
         ORDER BY rl.id, d.fecha NULLS FIRST, d.id"
    );
    let filas = client
        .query(sql.as_str(), &[&alcance.param()])
        .map_err(|e| format!("Calendario de obra: {}", format_pg_error(&e)))?;

    struct Reporte {
        base: AsignacionObraMes,
        movimientos: Vec<(String, Option<NaiveDate>)>,
        obras: BTreeMap<String, (i32, Option<NaiveDate>, Option<NaiveDate>)>,
    }
    let mut reportes: BTreeMap<Uuid, Reporte> = BTreeMap::new();
    for f in &filas {
        let Some(mes) = f.get::<_, Option<i32>>(5).and_then(|m| u32::try_from(m).ok()) else { continue };
        let rep = reportes.entry(f.get(0)).or_insert_with(|| Reporte {
            base: AsignacionObraMes {
                id_empleado: f.get(1),
                id_revision: f.get(2),
                revision: f.get::<_, String>(3).trim().to_string(),
                obra: String::new(),
                anio: f.get(4),
                mes,
                dias: 0,
                inicio: None,
                fin: None,
                movimientos: Vec::new(),
            },
            movimientos: Vec::new(),
            obras: BTreeMap::new(),
        });
        rep.movimientos.push((f.get(6), f.get(7)));
        let obra: String = f.get(8);
        if !obra.is_empty() {
            let e = rep.obras.entry(obra).or_insert((0, f.get(10), f.get(11)));
            e.0 += f.get::<_, i32>(9);
        }
    }

    let propia = match alcance {
        AlcanceNominas::Revision(r) => Some(r),
        _ => None,
    };
    let obras_propias: HashSet<String> = reportes
        .values()
        .filter(|r| Some(r.base.id_revision) == propia)
        .flat_map(|r| r.obras.keys().map(|o| o.to_uppercase()))
        .collect();
    let mut vistas: HashSet<(Uuid, i32, u32, String)> = HashSet::new();
    let mut asignaciones = Vec::new();
    for r in reportes.into_values() {
        let pares: Vec<(&str, Option<NaiveDate>)> = r.movimientos.iter().map(|(c, f)| (c.as_str(), *f)).collect();
        let movimientos = movimientos_de(&pares);
        for (obra, (dias, inicio, fin)) in r.obras {
            let clave = obra.to_uppercase();
            let es_propia = Some(r.base.id_revision) == propia;
            if !es_propia
                && (obras_propias.contains(&clave)
                    || !vistas.insert((r.base.id_empleado, r.base.anio, r.base.mes, clave)))
            {
                continue;
            }
            asignaciones.push(AsignacionObraMes { obra, dias, inicio, fin, movimientos: movimientos.clone(), ..r.base.clone() });
        }
    }
    Ok(CalendarioObra::colocar(&asignaciones))
}

/// Reparte los días de un recibo entre los meses que toca (una semana puede empezar en un mes y terminar en otro).
pub fn dias_por_mes(dias: &[NaiveDate]) -> BTreeMap<(i32, u32), f64> {
    let mut m = BTreeMap::new();
    for d in dias {
        *m.entry((d.year(), d.month())).or_insert(0.0) += 1.0;
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(a: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(a, m, d).unwrap()
    }

    fn asig(emp: Uuid, rev: Uuid, obra: &str, mes: u32, dias: i32, ini: NaiveDate, fin: NaiveDate) -> AsignacionObraMes {
        AsignacionObraMes {
            id_empleado: emp,
            id_revision: rev,
            revision: obra.to_string(),
            obra: obra.to_string(),
            anio: 2025,
            mes,
            dias,
            inicio: Some(ini),
            fin: Some(fin),
            movimientos: Vec::new(),
        }
    }

    /// Dos obras seguidas con el mismo personal: una hasta el 13 y la otra del 3 al 17 de noviembre.
    #[test]
    fn dos_obras_traslapadas_no_comparten_dias() {
        let (jp, mg, r1, r2) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(11), Uuid::from_u128(12));
        let (a, b) = ((f(2025, 6, 1), f(2025, 11, 13)), (f(2025, 11, 3), f(2025, 11, 17)));
        let cal = CalendarioObra::colocar(&[
            asig(jp, r1, "OBRA A", 10, 31, a.0, a.1),
            asig(jp, r1, "OBRA A", 11, 13, a.0, a.1),
            asig(jp, r2, "OBRA B", 11, 4, b.0, b.1),
            asig(mg, r1, "OBRA A", 10, 31, a.0, a.1),
            asig(mg, r1, "OBRA A", 11, 2, a.0, a.1),
            asig(mg, r2, "OBRA B", 11, 15, b.0, b.1),
        ]);
        assert!(cal.traslapes.is_empty(), "{:?}", cal.traslapes);
        // Semana del 10 al 16: uno la parte 4 + 3 y el otro la trabaja completa en la segunda obra.
        let (ini, fin) = (f(2025, 11, 10), f(2025, 11, 16));
        assert_eq!(cal.dias_en_obra(jp, Some(r1), ini, fin).len(), 4);
        assert_eq!(cal.dias_en_obra(jp, Some(r2), ini, fin).len(), 3);
        assert_eq!(cal.dias_en_obra(mg, Some(r1), ini, fin).len(), 0);
        assert_eq!(cal.dias_en_obra(mg, Some(r2), ini, fin).len(), 7);
        assert_eq!(cal.ocupados_por_otras(jp, r2, b.0, b.1).len(), 11);
    }

    #[test]
    fn avisa_los_dias_que_ya_estan_en_otra_obra() {
        let (jp, r1, r2) = (Uuid::from_u128(1), Uuid::from_u128(11), Uuid::from_u128(12));
        let cal = CalendarioObra::colocar(&[
            asig(jp, r1, "OBRA A", 11, 13, f(2025, 6, 1), f(2025, 11, 13)),
            asig(jp, r2, "OBRA B", 11, 15, f(2025, 11, 3), f(2025, 11, 17)),
        ]);
        assert_eq!(cal.traslapes.len(), 1);
        assert_eq!(cal.traslapes[0].dias, 11);
    }

    #[test]
    fn semana_entre_dos_meses_se_reparte() {
        let dias: Vec<NaiveDate> = f(2025, 6, 30).iter_days().take(7).collect();
        let m = dias_por_mes(&dias);
        assert_eq!(m[&(2025, 6)], 1.0);
        assert_eq!(m[&(2025, 7)], 6.0);
    }

    #[test]
    fn respeta_la_fecha_de_alta() {
        let (e, r) = (Uuid::from_u128(1), Uuid::from_u128(11));
        let mut a = asig(e, r, "OBRA A", 6, 10, f(2025, 1, 1), f(2025, 12, 31));
        a.movimientos = movimientos_de(&[("alta", Some(f(2025, 6, 21)))]);
        let cal = CalendarioObra::colocar(&[a]);
        assert!(cal.traslapes.is_empty());
        assert_eq!(cal.dias_en_obra(e, None, f(2025, 6, 1), f(2025, 6, 20)).len(), 0);
        assert_eq!(cal.dias_en_obra(e, None, f(2025, 6, 21), f(2025, 6, 30)).len(), 10);
    }
}
