//! Cálculo y generación de archivos de modificación de salario (tipo 07) ASC y DESC.
//!
//! - **ASC**: sube el salario diario integrado (SDI) el primer día que la persona entra a la obra.
//! - **DESC**: regresa el SDI al cotizado de la cédula al día siguiente de salir de la obra.
//!
//! Módulo de lógica pura: no toca base de datos ni interfaz. Todos los importes se manejan con
//! [`Decimal`] a dos decimales (`MidpointAwayFromZero`).

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{Datelike, NaiveDate};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use uuid::Uuid;

use crate::db::calendario_obra::{limites_mes, CalendarioObra};
pub use crate::db::corp02_datos::NombrePartido;
use crate::db::prorrateo::decimal_desde_f64;
use crate::db::reporte_liquidaciones::{MovementKind, ReporteLiquidacionRowDb};
use crate::db::topes::movimientos_de;
use crate::papel_trabajo::PapelTrabajo;
use crate::sua_export::{clean_ascii_sua, parse_mexican_name, sanitize_nss, sanitize_rp};

const MOTIVO_AJUSTE: &str = "Ajuste para cuadrar la base.";

/// Datos de entrada de una persona para calcular sus movimientos de salario.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trabajador {
    pub nss: String,
    pub nombre: NombrePartido,
    /// Días en obra de ESTA revisión, ordenados y sin repetir.
    pub dias: Vec<NaiveDate>,
    /// SDI cotizado por `(año, mes)` proveniente de las cédulas.
    pub sdi_mes: BTreeMap<(i32, u32), Decimal>,
    pub sdi_propuesto: Decimal,
    pub bajas: Vec<NaiveDate>,
    /// Altas o reingresos.
    pub altas: Vec<NaiveDate>,
    /// Días ocupados por obras de otras revisiones y su descripción («obra X de la revisión Y»).
    pub otras: Vec<(NaiveDate, String)>,
}

/// Sentido del movimiento de modificación de salario.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tipo {
    Asc,
    Desc,
}

impl Tipo {
    fn etiqueta(self) -> &'static str {
        match self {
            Tipo::Asc => "ASC",
            Tipo::Desc => "DESC",
        }
    }
}

/// Movimiento tipo 07 propuesto (o agregado por ajuste de cuadre).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Movimiento {
    pub nss: String,
    pub tipo: Tipo,
    pub fecha: NaiveDate,
    pub sdi: Decimal,
    pub motivo: String,
    pub incluido: bool,
    /// Clave estable con formato `nss|ASC|AAAA-MM-DD` o `nss|DESC|AAAA-MM-DD`.
    pub clave: String,
    /// `true` cuando el renglón lleva el ajuste para cuadrar la base.
    pub es_ajuste: bool,
}

/// Resultado completo del cálculo de movimientos ASC y DESC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resultado {
    pub movimientos: Vec<Movimiento>,
    pub base_objetivo: Decimal,
    pub base_resultante: Decimal,
    /// `base_objetivo - base_resultante`. Con ajuste válido queda exactamente en `0.00`.
    pub diferencia: Decimal,
    /// `(nss, fecha, sdi)` del ajuste aplicado para cuadrar la base.
    pub ajuste: Option<(String, NaiveDate, Decimal)>,
    pub avisos: Vec<String>,
}

/// Redondea a 2 decimales con estrategia mitad lejos de cero.
fn r2(v: Decimal) -> Decimal {
    v.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
}

fn crear_clave(nss: &str, tipo: Tipo, fecha: NaiveDate) -> String {
    format!("{nss}|{}|{}", tipo.etiqueta(), fecha.format("%Y-%m-%d"))
}

fn fmt_fecha(d: NaiveDate) -> String {
    d.format("%d/%m/%Y").to_string()
}

fn nombre_legible(n: &NombrePartido) -> String {
    [n.paterno.trim(), n.materno.trim(), n.nombres.trim()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn nss_11_digitos(nss: &str) -> Option<String> {
    let digitos: String = nss.chars().filter(|c| c.is_ascii_digit()).collect();
    (digitos.len() == 11).then_some(digitos)
}

/// Agrupa fechas ordenadas y sin repetir en tramos consecutivos `(inicio, fin)`.
fn agrupar_tramos(dias: &[NaiveDate]) -> Vec<(NaiveDate, NaiveDate)> {
    let mut tramos = Vec::new();
    let mut iter = dias.iter().copied();
    let Some(mut ini) = iter.next() else {
        return tramos;
    };
    let mut fin = ini;
    for d in iter {
        if fin.succ_opt() == Some(d) {
            fin = d;
        } else {
            tramos.push((ini, fin));
            ini = d;
            fin = d;
        }
    }
    tramos.push((ini, fin));
    tramos
}

/// SDI cotizado del mes de `fecha`; si no hay dato, el mes anterior más cercano, y si no, el siguiente.
fn sdi_cotizado_en(sdi_mes: &BTreeMap<(i32, u32), Decimal>, fecha: NaiveDate) -> Option<Decimal> {
    let clave = (fecha.year(), fecha.month());
    sdi_mes
        .get(&clave)
        .filter(|v| **v > Decimal::ZERO)
        .or_else(|| sdi_mes.range(..clave).rfind(|(_, v)| **v > Decimal::ZERO).map(|(_, v)| v))
        .or_else(|| sdi_mes.range(clave..).find(|(_, v)| **v > Decimal::ZERO).map(|(_, v)| v))
        .copied()
}

/// Calcula la base generada por los días en obra con el salario realmente vigente cada día.
fn calcular_base_resultante(
    elegibles: &[(&Trabajador, Vec<NaiveDate>)],
    movimientos: &[Movimiento],
) -> Decimal {
    let mut por_nss: HashMap<&str, Vec<(NaiveDate, Tipo, Decimal)>> = HashMap::new();
    for m in movimientos.iter().filter(|m| m.incluido) {
        por_nss.entry(m.nss.as_str()).or_default().push((m.fecha, m.tipo, m.sdi));
    }
    for lista in por_nss.values_mut() {
        lista.sort_by_key(|(f, t, _)| (*f, *t));
    }

    let mut total = Decimal::ZERO;
    for (t, dias) in elegibles {
        let movs = por_nss.get(t.nss.as_str()).map(Vec::as_slice).unwrap_or(&[]);
        for &d in dias {
            let Some(cot) = t.sdi_mes.get(&(d.year(), d.month())).filter(|v| **v > Decimal::ZERO) else {
                continue;
            };
            let cot = r2(*cot);
            let vigente = movs
                .iter()
                .rev()
                .find(|(fm, _, _)| *fm <= d)
                .map(|(_, _, sdi)| r2(*sdi))
                .unwrap_or(cot);
            total += vigente - cot;
        }
    }
    r2(total)
}

/// `true` si el movimiento es un ajuste creado como ASC propio (no el único ASC de un tramo de un día).
pub fn es_ajuste_propio(trabajadores: &[Trabajador], m: &Movimiento) -> bool {
    if !m.es_ajuste || m.tipo != Tipo::Asc {
        return false;
    }
    let Some(prev) = m.fecha.pred_opt() else {
        return false;
    };
    trabajadores
        .iter()
        .any(|t| t.nss == m.nss && t.dias.contains(&m.fecha) && t.dias.contains(&prev))
}

/// Quita de `cambios` las claves en `false` que bloquean el ajuste automático de cuadre.
/// Devuelve cuántas claves se borraron.
pub fn desbloquear_ajuste(trabajadores: &[Trabajador], cambios: &mut BTreeMap<String, bool>) -> usize {
    let mut quitadas = 0usize;
    for t in trabajadores {
        let Some(ultimo) = t.dias.iter().max().copied() else {
            continue;
        };
        // Solo los tramos de más de un día pueden tener un ASC propio de ajuste en `ultimo`.
        let Some(prev) = ultimo.pred_opt() else {
            continue;
        };
        if !t.dias.contains(&prev) {
            continue;
        }
        let clave_aj = crear_clave(&t.nss, Tipo::Asc, ultimo);
        if cambios.get(&clave_aj) == Some(&false) {
            cambios.remove(&clave_aj);
            quitadas += 1;
        }
    }
    quitadas
}

/// Calcula los movimientos ASC y DESC, la base resultante y el ajuste opcional de cuadre.
pub fn calcular(
    trabajadores: &[Trabajador],
    base_objetivo: Decimal,
    ajustar: bool,
    cambios: &BTreeMap<String, bool>,
) -> Resultado {
    let objetivo = r2(base_objetivo);
    let mut movimientos: Vec<Movimiento> = Vec::new();
    let mut avisos: Vec<String> = Vec::new();
    let mut elegibles: Vec<(&Trabajador, Vec<NaiveDate>)> = Vec::new();
    let mut pares_tramo: Vec<(String, NaiveDate, String, NaiveDate, String)> = Vec::new();
    let nombres_por_nss: HashMap<&str, &NombrePartido> =
        trabajadores.iter().map(|t| (t.nss.as_str(), &t.nombre)).collect();

    for t in trabajadores {
        let mut dias = t.dias.clone();
        dias.sort();
        dias.dedup();
        if dias.is_empty() {
            continue;
        }
        let nom = nombre_legible(&t.nombre);
        let sdi_prop = r2(t.sdi_propuesto);

        // Regla (e): sin SDI propuesto
        if sdi_prop <= Decimal::ZERO {
            avisos.push(format!("{nom}: sin SDI propuesto, no se generan movimientos."));
            continue;
        }

        // Regla (f): revisar meses sin SDI cotizado
        let meses_dias: BTreeSet<(i32, u32)> = dias.iter().map(|d| (d.year(), d.month())).collect();
        let mut cotizados_meses: Vec<((i32, u32), Decimal)> = Vec::new();
        for &(anio, mes) in &meses_dias {
            match t.sdi_mes.get(&(anio, mes)).filter(|v| **v > Decimal::ZERO) {
                Some(cot) => cotizados_meses.push(((anio, mes), r2(*cot))),
                None => avisos.push(format!(
                    "{nom}: sin SDI cotizado en {mes:02}/{anio}; esos días no suman a la base."
                )),
            }
        }

        let hay_algun_sdi = t.sdi_mes.values().any(|v| *v > Decimal::ZERO);
        if !hay_algun_sdi {
            avisos.push(format!("{nom}: no tiene SDI cotizado en ningún mes, no se generan movimientos."));
            continue;
        }

        // Regla (e): comparar SDI propuesto contra el cotizado de sus meses
        if !cotizados_meses.is_empty() {
            let menores_o_iguales: Vec<(i32, u32)> = cotizados_meses
                .iter()
                .filter(|(_, cot)| sdi_prop <= *cot)
                .map(|(ym, _)| *ym)
                .collect();
            if menores_o_iguales.len() == cotizados_meses.len() {
                avisos.push(format!(
                    "{nom}: el SDI propuesto ({sdi_prop:.2}) es menor o igual al cotizado en todos sus meses; no se generan movimientos."
                ));
                continue;
            }
            if !menores_o_iguales.is_empty() {
                let lista = menores_o_iguales
                    .iter()
                    .map(|(a, m)| format!("{m:02}/{a}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                avisos.push(format!(
                    "{nom}: el SDI propuesto ({sdi_prop:.2}) es menor o igual al cotizado en {lista}."
                ));
            }
        }

        elegibles.push((t, dias.clone()));

        // Regla (a): tramos consecutivos → ASC al inicio, DESC al día siguiente del fin
        for (ini, fin) in agrupar_tramos(&dias) {
            // Regla (d): ASC el mismo día de alta o reingreso
            if t.altas.contains(&ini) {
                avisos.push(format!(
                    "{nom}: el ascenso del {} coincide con un alta o reingreso; el salario puede ir en ese movimiento.",
                    fmt_fecha(ini)
                ));
            }
            let clave_asc = crear_clave(&t.nss, Tipo::Asc, ini);
            movimientos.push(Movimiento {
                nss: t.nss.clone(),
                tipo: Tipo::Asc,
                fecha: ini,
                sdi: sdi_prop,
                motivo: String::new(),
                incluido: true,
                clave: clave_asc.clone(),
                es_ajuste: false,
            });

            if let Some(fecha_desc) = fin.succ_opt() {
                if let Some(sdi_regreso) = sdi_cotizado_en(&t.sdi_mes, fecha_desc).map(r2) {
                    let mut incluido = true;
                    let mut motivo = String::new();

                    // Regla (c): baja en el último día del tramo o en el siguiente
                    if let Some(&fecha_baja) = t.bajas.iter().find(|&&b| b == fin || b == fecha_desc) {
                        incluido = false;
                        motivo = format!("Causó baja el {}.", fmt_fecha(fecha_baja));
                    } else if let Some((_, desc_otra)) = t.otras.iter().find(|(f, _)| *f == fecha_desc) {
                        // Regla (b): ya está en otra obra el día del DESC
                        incluido = false;
                        motivo = format!(
                            "El {} empieza en {}: ese movimiento sustituye al regreso.",
                            fmt_fecha(fecha_desc),
                            desc_otra
                        );
                    }

                    let clave_desc = crear_clave(&t.nss, Tipo::Desc, fecha_desc);
                    pares_tramo.push((clave_asc, ini, clave_desc.clone(), fecha_desc, nom.clone()));
                    movimientos.push(Movimiento {
                        nss: t.nss.clone(),
                        tipo: Tipo::Desc,
                        fecha: fecha_desc,
                        sdi: sdi_regreso,
                        motivo,
                        incluido,
                        clave: clave_desc,
                        es_ajuste: false,
                    });
                }
            }
        }
    }

    // Regla (i): aplicar cambios del usuario antes del cálculo de ajuste
    for m in &mut movimientos {
        if let Some(&inc) = cambios.get(&m.clave) {
            m.incluido = inc;
            if m.tipo == Tipo::Desc && !inc {
                let nom = nombres_por_nss
                    .get(m.nss.as_str())
                    .map(|n| nombre_legible(n))
                    .unwrap_or_else(|| m.nss.clone());
                avisos.push(format!(
                    "{nom}: se quitó el descenso del {}; el salario sigue alto después de la obra.",
                    fmt_fecha(m.fecha)
                ));
            }
        }
    }

    // Aviso si se quitó el ASC de un tramo pero su DESC sigue marcado
    for (clave_asc, fecha_asc, clave_desc, fecha_desc, nom) in &pares_tramo {
        let asc_inc = movimientos
            .iter()
            .find(|m| &m.clave == clave_asc)
            .is_some_and(|m| m.incluido);
        let desc_inc = movimientos
            .iter()
            .find(|m| &m.clave == clave_desc)
            .is_some_and(|m| m.incluido);
        if !asc_inc && desc_inc {
            avisos.push(format!(
                "{nom}: se quitó el ascenso del {} pero su descenso del {} sigue marcado.",
                fmt_fecha(*fecha_asc),
                fmt_fecha(*fecha_desc)
            ));
        }
    }

    let mut base_resultante = calcular_base_resultante(&elegibles, &movimientos);
    let mut diferencia = r2(objetivo - base_resultante);
    let mut ajuste: Option<(String, NaiveDate, Decimal)> = None;

    // Regla (h): ajuste al último día en obra de una sola persona para cuadrar al centavo
    if ajustar && diferencia != Decimal::ZERO {
        let mut incluidos_por_nss: HashMap<&str, Vec<(NaiveDate, Tipo, Decimal)>> = HashMap::new();
        for m in movimientos.iter().filter(|m| m.incluido) {
            incluidos_por_nss.entry(m.nss.as_str()).or_default().push((m.fecha, m.tipo, m.sdi));
        }
        for lista in incluidos_por_nss.values_mut() {
            lista.sort_by_key(|(f, t, _)| (*f, *t));
        }

        // Elegir candidato: último día más tardío; empate: paterno, materno, nombres, nss
        let candidato = elegibles
            .iter()
            .filter_map(|(t, dias)| {
                let ultimo = *dias.last()?;
                let cot_ultimo = t.sdi_mes.get(&(ultimo.year(), ultimo.month())).filter(|v| **v > Decimal::ZERO)?;
                let sdi_prop = r2(t.sdi_propuesto);
                let movs = incluidos_por_nss.get(t.nss.as_str()).map(Vec::as_slice).unwrap_or(&[]);
                let vigente = movs
                    .iter()
                    .rev()
                    .find(|(fm, _, _)| *fm <= ultimo)
                    .map(|(_, _, sdi)| r2(*sdi))
                    .unwrap_or_else(|| r2(*cot_ultimo));
                if vigente != sdi_prop {
                    return None;
                }
                Some((t, ultimo, r2(*cot_ultimo)))
            })
            .min_by(|(ta, ua, _), (tb, ub, _)| {
                (
                    Reverse(*ua),
                    &ta.nombre.paterno,
                    &ta.nombre.materno,
                    &ta.nombre.nombres,
                    &ta.nss,
                )
                    .cmp(&(
                        Reverse(*ub),
                        &tb.nombre.paterno,
                        &tb.nombre.materno,
                        &tb.nombre.nombres,
                        &tb.nss,
                    ))
            });

        if let Some((t, ultimo, cot_ultimo)) = candidato {
            let clave_aj = crear_clave(&t.nss, Tipo::Asc, ultimo);
            // Regla (i): si el usuario quitó el propio ajuste, no se vuelve a poner
            if cambios.get(&clave_aj) != Some(&false) {
                let sdi_prop = r2(t.sdi_propuesto);
                let sdi_ajustado = r2(sdi_prop + diferencia);
                let limite_20 = sdi_prop * Decimal::new(20, 2);
                let nom = nombre_legible(&t.nombre);

                if sdi_ajustado <= cot_ultimo || diferencia.abs() > limite_20 {
                    let mut dias_totales = 0u64;
                    let mut suma_cot = Decimal::ZERO;
                    for (te, dias) in &elegibles {
                        for d in dias {
                            if let Some(c) = te.sdi_mes.get(&(d.year(), d.month())).filter(|v| **v > Decimal::ZERO) {
                                dias_totales += 1;
                                suma_cot += r2(*c);
                            }
                        }
                    }
                    let detalle_nec = if dias_totales > 0 {
                        let sdi_nec = r2((suma_cot + objetivo) / Decimal::from(dias_totales));
                        format!(" SDI necesario por persona: {sdi_nec:.2}.")
                    } else {
                        String::new()
                    };
                    avisos.push(format!(
                        "{nom}: no se pudo ajustar la base (diferencia {diferencia:.2}, SDI resultante {sdi_ajustado:.2}, cotizado {cot_ultimo:.2}).{detalle_nec}"
                    ));
                } else {
                    if let Some(existente) = movimientos
                        .iter_mut()
                        .find(|m| m.nss == t.nss && m.tipo == Tipo::Asc && m.fecha == ultimo)
                    {
                        existente.sdi = sdi_ajustado;
                        existente.motivo = MOTIVO_AJUSTE.to_string();
                        existente.incluido = true;
                        existente.es_ajuste = true;
                    } else {
                        movimientos.push(Movimiento {
                            nss: t.nss.clone(),
                            tipo: Tipo::Asc,
                            fecha: ultimo,
                            sdi: sdi_ajustado,
                            motivo: MOTIVO_AJUSTE.to_string(),
                            incluido: true,
                            clave: clave_aj,
                            es_ajuste: true,
                        });
                    }
                    ajuste = Some((t.nss.clone(), ultimo, sdi_ajustado));
                    base_resultante = calcular_base_resultante(&elegibles, &movimientos);
                    diferencia = r2(objetivo - base_resultante);
                }
            }
        }
    }

    // Regla (j): orden por fecha, paterno, materno, nombres (y desempate estable por nss y tipo)
    movimientos.sort_by(|a, b| {
        let na = nombres_por_nss.get(a.nss.as_str());
        let nb = nombres_por_nss.get(b.nss.as_str());
        (
            a.fecha,
            na.map(|n| n.paterno.as_str()).unwrap_or(""),
            na.map(|n| n.materno.as_str()).unwrap_or(""),
            na.map(|n| n.nombres.as_str()).unwrap_or(""),
            a.nss.as_str(),
            a.tipo,
        )
            .cmp(&(
                b.fecha,
                nb.map(|n| n.paterno.as_str()).unwrap_or(""),
                nb.map(|n| n.materno.as_str()).unwrap_or(""),
                nb.map(|n| n.nombres.as_str()).unwrap_or(""),
                b.nss.as_str(),
                b.tipo,
            ))
    });

    Resultado {
        movimientos,
        base_objetivo: objetivo,
        base_resultante,
        diferencia,
        ajuste,
        avisos,
    }
}

/// Base objetivo a partir del papel de trabajo (ya incluye los SDI por persona).
pub fn base_objetivo(p: &PapelTrabajo) -> Decimal {
    r2(decimal_desde_f64(p.base_omitida))
}

/// Formatea un renglón de modificación de salario (168 caracteres ASCII + CRLF).
pub fn renglon(
    registro: &str,
    guia: &str,
    t: &Trabajador,
    m: &Movimiento,
) -> Result<String, String> {
    let nom = nombre_legible(&t.nombre);
    let nom_err = if nom.is_empty() { t.nss.trim() } else { nom.as_str() };

    let rp_limpio: String = registro.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    if rp_limpio.len() != 11 {
        return Err(format!(
            "El registro patronal «{}» debe tener 11 caracteres.",
            registro.trim()
        ));
    }
    let rp = sanitize_rp(&rp_limpio);

    let Some(nss_limpio) = nss_11_digitos(&t.nss) else {
        return Err(format!(
            "{nom_err}: el NSS «{}» debe tener exactamente 11 dígitos.",
            t.nss.trim()
        ));
    };
    let nss = sanitize_nss(&nss_limpio);

    let guia_limpia = guia.trim();
    if guia_limpia.len() != 5 || !guia_limpia.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!(
            "La guía «{guia_limpia}» debe tener exactamente 5 dígitos."
        ));
    }

    let paterno = clean_ascii_sua(&t.nombre.paterno).trim().to_string();
    let materno = clean_ascii_sua(&t.nombre.materno).trim().to_string();
    let nombres = clean_ascii_sua(&t.nombre.nombres).trim().to_string();

    if paterno.is_empty() {
        return Err(format!("{nom_err}: falta el apellido paterno."));
    }
    if nombres.is_empty() {
        return Err(format!("{nom_err}: faltan los nombres."));
    }
    if paterno.len() > 27 {
        return Err(format!(
            "{nom_err}: el apellido paterno «{paterno}» supera 27 caracteres."
        ));
    }
    if materno.len() > 27 {
        return Err(format!(
            "{nom_err}: el apellido materno «{materno}» supera 27 caracteres."
        ));
    }
    if nombres.len() > 27 {
        return Err(format!(
            "{nom_err}: el campo nombres «{nombres}» supera 27 caracteres."
        ));
    }

    let sdi_r2 = r2(m.sdi);
    let Some(centavos) = (sdi_r2 * Decimal::from(100)).to_i64() else {
        return Err(format!("{nom_err}: el SDI {sdi_r2} no es válido."));
    };
    if !(0..=999_999).contains(&centavos) {
        return Err(format!(
            "{nom_err}: el SDI {sdi_r2:.2} no cabe en 6 dígitos (en centavos)."
        ));
    }

    let linea = format!(
        "{rp}{nss}{paterno:<27}{materno:<27}{nombres:<27}{centavos:06}000000000{fecha}     07{guia_limpia}{curp:29}9\r\n",
        fecha = m.fecha.format("%d%m%Y"),
        curp = ""
    );
    debug_assert_eq!(linea.len(), 170);
    Ok(linea)
}

/// Renglón de cifras de control al final del archivo (168 caracteres ASCII + CRLF).
pub fn cifras_control(n: usize, guia: &str) -> String {
    let g: String = format!("{:<5}", guia.trim()).chars().take(5).collect();
    let linea = format!(
        "{asteriscos}{sp1:43}{n:06}{sp2:71}{g}{sp3:29}9\r\n",
        asteriscos = "*************",
        sp1 = "",
        sp2 = "",
        sp3 = "",
    );
    debug_assert_eq!(linea.len(), 170);
    linea
}

/// Genera el contenido del archivo ASC o DESC; devuelve `Ok(None)` si no hay movimientos incluidos.
pub fn archivo(
    tipo: Tipo,
    registro: &str,
    guia: &str,
    trabajadores: &[Trabajador],
    movimientos: &[Movimiento],
) -> Result<Option<String>, String> {
    let incluidos: Vec<&Movimiento> = movimientos
        .iter()
        .filter(|m| m.tipo == tipo && m.incluido)
        .collect();
    if incluidos.is_empty() {
        return Ok(None);
    }

    let por_nss: HashMap<&str, &Trabajador> =
        trabajadores.iter().map(|t| (t.nss.as_str(), t)).collect();

    let mut out = String::with_capacity((incluidos.len() + 1) * 170);
    for m in &incluidos {
        let Some(t) = por_nss.get(m.nss.as_str()) else {
            return Err(format!(
                "No se encontraron los datos del trabajador con NSS «{}».",
                m.nss
            ));
        };
        out.push_str(&renglon(registro, guia, t, m)?);
    }
    out.push_str(&cifras_control(incluidos.len(), guia));
    Ok(Some(out))
}

/// Guía sugerida a partir del código de subdelegación (dos dígitos + `405`).
pub fn guia_sugerida(codigo_subdelegacion: &str) -> String {
    let s = codigo_subdelegacion.trim();
    if s.is_empty() || s.len() > 2 || !s.chars().all(|c| c.is_ascii_digit()) {
        return String::new();
    }
    format!("{s:0>2}405")
}

/// Nombre sugerido sin extensión: «MODIFICACION ASC 123» o «MODIFICACION ASC» si el folio no tiene dígitos.
pub fn nombre_archivo(tipo: Tipo, folio: &str) -> String {
    let prefijo = match tipo {
        Tipo::Asc => "MODIFICACION ASC",
        Tipo::Desc => "MODIFICACION DESC",
    };
    let ultimo = folio.trim().rsplit('/').next().unwrap_or("");
    let digitos: String = ultimo.chars().filter(|c| c.is_ascii_digit()).collect();
    let sin_ceros = digitos.trim_start_matches('0');
    if sin_ceros.is_empty() {
        prefijo.to_string()
    } else {
        format!("{prefijo} {sin_ceros}")
    }
}

/// Arma los trabajadores de entrada a partir de liquidaciones, calendario de obra y datos guardados.
pub fn trabajadores(
    liquidaciones: &[ReporteLiquidacionRowDb],
    cal: &CalendarioObra,
    id_revision: Uuid,
    sdi_general: f64,
    sdi_por_persona: &HashMap<String, f64>,
    nombres_guardados: &BTreeMap<String, NombrePartido>,
) -> Vec<Trabajador> {
    struct Acumulado<'a> {
        nss: String,
        nombre_completo: String,
        sdi_mes: BTreeMap<(i32, u32), Decimal>,
        mes_min: Option<(i32, u32)>,
        mes_max: Option<(i32, u32)>,
        claves_fechas: Vec<(&'a str, Option<NaiveDate>)>,
    }

    let mut por_emp: BTreeMap<Uuid, Acumulado<'_>> = BTreeMap::new();
    for l in liquidaciones {
        let acc = por_emp.entry(l.id_empleado).or_insert_with(|| Acumulado {
            nss: l.nss.trim().to_string(),
            nombre_completo: l.nombre_trabajador.trim().to_string(),
            sdi_mes: BTreeMap::new(),
            mes_min: None,
            mes_max: None,
            claves_fechas: Vec::new(),
        });
        if acc.nss.is_empty() && !l.nss.trim().is_empty() {
            acc.nss = l.nss.trim().to_string();
        }
        if acc.nombre_completo.is_empty() && !l.nombre_trabajador.trim().is_empty() {
            acc.nombre_completo = l.nombre_trabajador.trim().to_string();
        }
        // Altas y bajas salen de TODOS los renglones de la persona (incluidos los de 0 días)
        acc.claves_fechas.push((l.clave.as_str(), l.fecha));

        if l.id_registro_obra.is_some() && l.dias_obra > 0 {
            let ym = (i32::from(l.anio_periodo), u32::try_from(l.mes_periodo_int).unwrap_or(0));
            if (1..=12).contains(&ym.1) {
                acc.mes_min = Some(acc.mes_min.map_or(ym, |m| m.min(ym)));
                acc.mes_max = Some(acc.mes_max.map_or(ym, |m| m.max(ym)));
                if l.sdi > 0.0 {
                    acc.sdi_mes.insert(ym, r2(decimal_desde_f64(l.sdi)));
                }
            }
        }
    }

    let mut resultado = Vec::new();
    for (emp, acc) in por_emp {
        let (Some((a_ini, m_ini)), Some((a_fin, m_fin))) = (acc.mes_min, acc.mes_max) else {
            continue;
        };
        let (Some((rango_ini, _)), Some((_, rango_fin))) =
            (limites_mes(a_ini, m_ini), limites_mes(a_fin, m_fin))
        else {
            continue;
        };
        let dias = cal.dias_en_obra(emp, Some(id_revision), rango_ini, rango_fin);
        if dias.is_empty() {
            continue;
        }
        let primero = dias[0];
        let ultimo = *dias.last().expect("dias no vacío");
        let fin_otras = ultimo.succ_opt().unwrap_or(ultimo);
        let otras = cal
            .ocupados_por_otras(emp, id_revision, primero, fin_otras)
            .into_iter()
            .map(|(f, o)| (f, format!("obra {} de la revisión {}", o.obra, o.revision)))
            .collect();

        let movs = movimientos_de(&acc.claves_fechas);
        let mut bajas = Vec::new();
        let mut altas = Vec::new();
        for mv in movs {
            match mv.kind {
                MovementKind::Baja => bajas.push(mv.fecha),
                MovementKind::Alta => altas.push(mv.fecha),
            }
        }

        let clave_nss = nss_11_digitos(&acc.nss);
        let sdi_prop_f64 = sdi_por_persona
            .get(&acc.nss)
            .or_else(|| clave_nss.as_ref().and_then(|k| sdi_por_persona.get(k)))
            .copied()
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(sdi_general);
        let sdi_propuesto = if sdi_prop_f64.is_finite() && sdi_prop_f64 > 0.0 {
            r2(decimal_desde_f64(sdi_prop_f64))
        } else {
            Decimal::ZERO
        };

        let nombre = nombres_guardados
            .get(&acc.nss)
            .or_else(|| clave_nss.as_ref().and_then(|k| nombres_guardados.get(k)))
            .cloned()
            .unwrap_or_else(|| {
                let (paterno, materno, nombres) = parse_mexican_name(&acc.nombre_completo);
                NombrePartido { paterno, materno, nombres }
            });

        resultado.push(Trabajador {
            nss: acc.nss,
            nombre,
            dias,
            sdi_mes: acc.sdi_mes,
            sdi_propuesto,
            bajas,
            altas,
            otras,
        });
    }

    resultado.sort_by(|a, b| {
        (&a.nombre.paterno, &a.nombre.materno, &a.nombre.nombres, &a.nss).cmp(&(
            &b.nombre.paterno,
            &b.nombre.materno,
            &b.nombre.nombres,
            &b.nss,
        ))
    });
    resultado
}

/// Detecta nombres con apellidos compuestos dudosos (más de 4 palabras o prefijos DE/DEL/LA/LOS/SAN/SANTA).
pub fn avisos_de_nombres(trabajadores: &[Trabajador]) -> Vec<String> {
    let mut avisos = Vec::new();
    for t in trabajadores {
        let completo = nombre_legible(&t.nombre);
        let limpio = clean_ascii_sua(&completo);
        let palabras: Vec<&str> = limpio.split_whitespace().collect();
        let tiene_prefijo = palabras
            .iter()
            .any(|w| matches!(*w, "DE" | "DEL" | "LA" | "LOS" | "SAN" | "SANTA"));
        if palabras.len() > 4 || tiene_prefijo {
            avisos.push(format!(
                "Revisa la separación del nombre de «{completo}» (paterno: {}, materno: {}, nombres: {}).",
                t.nombre.paterno, t.nombre.materno, t.nombre.nombres
            ));
        }
        let tiene_enie = [
            t.nombre.paterno.as_str(),
            t.nombre.materno.as_str(),
            t.nombre.nombres.as_str(),
        ]
        .iter()
        .any(|campo| campo.chars().any(|c| matches!(c, '/' | 'Ñ' | 'ñ')));
        if tiene_enie {
            avisos.push(format!(
                "El nombre de «{completo}» lleva Ñ: en el archivo se escribe «/», como en el SUA. Confirma que el IMSS lo reciba así."
            ));
        }
    }
    avisos
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::calendario_obra::AsignacionObraMes;
    use std::str::FromStr;

    fn f(a: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(a, m, d).unwrap()
    }

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    fn nom(p: &str, m: &str, n: &str) -> NombrePartido {
        NombrePartido {
            paterno: p.into(),
            materno: m.into(),
            nombres: n.into(),
        }
    }

    fn rango(ini: NaiveDate, fin: NaiveDate) -> Vec<NaiveDate> {
        ini.iter_days().take_while(|d| *d <= fin).collect()
    }

    fn base_trab(nss: &str, nombre: NombrePartido, dias: Vec<NaiveDate>) -> Trabajador {
        Trabajador {
            nss: nss.into(),
            nombre,
            dias,
            sdi_mes: BTreeMap::from([((2026, 5), dec("300.00"))]),
            sdi_propuesto: dec("350.00"),
            bajas: Vec::new(),
            altas: Vec::new(),
            otras: Vec::new(),
        }
    }

    // Regla (a): agrupa días consecutivos; ASC el primer día y DESC el siguiente al último con fallback de mes
    #[test]
    fn regla_a_tramos_y_sdi_cotizado_cercano() {
        let mut dias = rango(f(2026, 5, 1), f(2026, 5, 5));
        dias.extend(rango(f(2026, 5, 10), f(2026, 5, 12)));
        let mut t = base_trab("01000000001", nom("PEREZ", "LOPEZ", "ANA"), dias);
        // Sin junio en sdi_mes: el DESC del 13/05 usa mayo (mes exacto). Probamos también tramo que termina 31/05.
        t.dias.extend(rango(f(2026, 5, 29), f(2026, 5, 31)));
        t.sdi_mes.insert((2026, 4), dec("290.00"));
        t.sdi_mes.insert((2026, 5), dec("300.00"));

        let res = calcular(&[t], dec("550.00"), false, &BTreeMap::new());
        assert_eq!(res.movimientos.len(), 6);
        assert_eq!(res.movimientos[0].fecha, f(2026, 5, 1));
        assert_eq!(res.movimientos[0].tipo, Tipo::Asc);
        assert_eq!(res.movimientos[0].sdi, dec("350.00"));
        assert_eq!(res.movimientos[1].fecha, f(2026, 5, 6));
        assert_eq!(res.movimientos[1].tipo, Tipo::Desc);
        assert_eq!(res.movimientos[1].sdi, dec("300.00"));
        assert_eq!(res.movimientos[5].fecha, f(2026, 6, 1));
        assert_eq!(res.movimientos[5].tipo, Tipo::Desc);
        // Sin dato en junio, toma mayo (anterior más cercano)
        assert_eq!(res.movimientos[5].sdi, dec("300.00"));
        assert_eq!(res.base_resultante, dec("550.00"));

        // Sin mes exacto ni anterior: toma el siguiente más cercano
        let t2 = Trabajador {
            sdi_mes: BTreeMap::from([((2026, 6), dec("310.00"))]),
            dias: rango(f(2026, 5, 1), f(2026, 5, 3)),
            ..base_trab("01000000002", nom("RUIZ", "DIAZ", "LUIS"), Vec::new())
        };
        assert_eq!(sdi_cotizado_en(&t2.sdi_mes, f(2026, 5, 4)), Some(dec("310.00")));
    }

    // Regla (b): si el día del DESC empieza otra obra, se propone excluido con motivo
    #[test]
    fn regla_b_otra_obra_excluye_desc() {
        let mut t = base_trab("01000000001", nom("GOMEZ", "SOTO", "MARIO"), rango(f(2026, 5, 1), f(2026, 5, 10)));
        t.otras.push((f(2026, 5, 11), "obra B-99 de la revisión R-02".into()));

        let res = calcular(&[t], dec("500.00"), false, &BTreeMap::new());
        let desc = res.movimientos.iter().find(|m| m.tipo == Tipo::Desc).unwrap();
        assert!(!desc.incluido);
        assert_eq!(
            desc.motivo,
            "El 11/05/2026 empieza en obra B-99 de la revisión R-02: ese movimiento sustituye al regreso."
        );
    }

    // Regla (c): baja en el último día o al día siguiente excluye el DESC
    #[test]
    fn regla_c_baja_excluye_desc() {
        let mut t1 = base_trab("01000000001", nom("LUNA", "CRUZ", "ELENA"), rango(f(2026, 5, 1), f(2026, 5, 10)));
        t1.bajas.push(f(2026, 5, 10));
        let mut t2 = base_trab("01000000002", nom("VEGA", "MORA", "OMAR"), rango(f(2026, 5, 1), f(2026, 5, 10)));
        t2.bajas.push(f(2026, 5, 11));

        let res = calcular(&[t1, t2], dec("1000.00"), false, &BTreeMap::new());
        let d1 = res.movimientos.iter().find(|m| m.nss == "01000000001" && m.tipo == Tipo::Desc).unwrap();
        let d2 = res.movimientos.iter().find(|m| m.nss == "01000000002" && m.tipo == Tipo::Desc).unwrap();
        assert!(!d1.incluido);
        assert_eq!(d1.motivo, "Causó baja el 10/05/2026.");
        assert!(!d2.incluido);
        assert_eq!(d2.motivo, "Causó baja el 11/05/2026.");
    }

    // Regla (d): ASC el mismo día de un alta o reingreso genera aviso
    #[test]
    fn regla_d_avisa_asc_en_dia_de_alta() {
        let mut t = base_trab("01000000001", nom("SALAS", "NUNEZ", "CARLA"), rango(f(2026, 5, 4), f(2026, 5, 8)));
        t.altas.push(f(2026, 5, 4));

        let res = calcular(&[t], dec("250.00"), false, &BTreeMap::new());
        assert_eq!(res.movimientos.len(), 2);
        assert!(res.avisos.iter().any(|a| a.contains("SALAS NUNEZ CARLA") && a.contains("04/05/2026")));
    }

    // Regla (e): sin SDI propuesto o <= al cotizado en todos/algunos meses
    #[test]
    fn regla_e_sdi_propuesto_insuficiente() {
        let mut sin_sdi = base_trab("01000000001", nom("UNO", "PRUEBA", "A"), rango(f(2026, 5, 1), f(2026, 5, 3)));
        sin_sdi.sdi_propuesto = Decimal::ZERO;

        let mut todos_menores = base_trab("01000000002", nom("DOS", "PRUEBA", "B"), rango(f(2026, 5, 1), f(2026, 5, 3)));
        todos_menores.sdi_propuesto = dec("300.00");

        let mut solo_uno = base_trab(
            "01000000003",
            nom("TRES", "PRUEBA", "C"),
            rango(f(2026, 5, 30), f(2026, 6, 2)),
        );
        solo_uno.sdi_mes.insert((2026, 6), dec("360.00"));

        let res = calcular(&[sin_sdi, todos_menores, solo_uno], dec("0.00"), false, &BTreeMap::new());
        assert!(res.movimientos.iter().all(|m| m.nss == "01000000003"));
        assert!(res.avisos.iter().any(|a| a.contains("UNO PRUEBA A")));
        assert!(res.avisos.iter().any(|a| a.contains("DOS PRUEBA B")));
        assert!(res.avisos.iter().any(|a| a.contains("TRES PRUEBA C") && a.contains("06/2026")));
    }

    // Regla (f): mes sin SDI cotizado avisa y no suma a la base
    #[test]
    fn regla_f_mes_sin_cotizado_avisa_y_no_suma() {
        let t = base_trab(
            "01000000001",
            nom("TORRES", "GIL", "IVON"),
            rango(f(2026, 5, 30), f(2026, 6, 2)),
        );
        let res = calcular(&[t], dec("100.00"), false, &BTreeMap::new());
        // Solo mayo (30 y 31): 2 * (350 - 300) = 100.00; junio no suma
        assert_eq!(res.base_resultante, dec("100.00"));
        assert_eq!(res.diferencia, dec("0.00"));
        assert!(res.avisos.iter().any(|a| a.contains("06/2026")));
    }

    // Regla (g) y (h): 300 días de dos personas a $350.00 que dejan 27 centavos cortos → último día 350.27
    #[test]
    fn regla_g_h_cuadre_exacto_300_dias_27_centavos() {
        let mut sdi_mes = BTreeMap::new();
        for m in 4..=9 {
            sdi_mes.insert((2026, m), dec("331.57"));
        }
        let dias = rango(f(2026, 4, 13), f(2026, 9, 9)); // 150 días exactos
        assert_eq!(dias.len(), 150);

        let t1 = Trabajador {
            nss: "01000000001".into(),
            nombre: nom("ALVAREZ", "LEON", "SOFIA"),
            dias: dias.clone(),
            sdi_mes: sdi_mes.clone(),
            sdi_propuesto: dec("350.00"),
            bajas: Vec::new(),
            altas: Vec::new(),
            otras: Vec::new(),
        };
        let t2 = Trabajador {
            nss: "01000000002".into(),
            nombre: nom("BENITEZ", "ROJAS", "DIEGO"),
            dias,
            sdi_mes,
            sdi_propuesto: dec("350.00"),
            bajas: Vec::new(),
            altas: Vec::new(),
            otras: Vec::new(),
        };

        // 300 * (350.00 - 331.57) = 5529.00; objetivo = 5529.27 → diferencia = +0.27
        let res = calcular(&[t2, t1], dec("5529.27"), true, &BTreeMap::new());
        assert_eq!(res.base_resultante, dec("5529.27"));
        assert_eq!(res.diferencia, dec("0.00"));
        // Empate en último día (09/09/2026): gana ALVAREZ por orden alfabético
        assert_eq!(res.ajuste, Some(("01000000001".into(), f(2026, 9, 9), dec("350.27"))));
        let aj = res
            .movimientos
            .iter()
            .find(|m| m.nss == "01000000001" && m.fecha == f(2026, 9, 9))
            .unwrap();
        assert_eq!(aj.tipo, Tipo::Asc);
        assert_eq!(aj.sdi, dec("350.27"));
        assert_eq!(aj.motivo, "Ajuste para cuadrar la base.");
    }

    // Regla (h): diferencia negativa baja el SDI del último día
    #[test]
    fn regla_h_diferencia_negativa() {
        let t = base_trab("01000000001", nom("CANO", "REY", "PAULA"), rango(f(2026, 5, 1), f(2026, 5, 10)));
        // Sin ajuste: 10 * 50 = 500.00; objetivo = 499.45 → diferencia = -0.55 → último día 349.45
        let res = calcular(&[t], dec("499.45"), true, &BTreeMap::new());
        assert_eq!(res.base_resultante, dec("499.45"));
        assert_eq!(res.diferencia, dec("0.00"));
        assert_eq!(res.ajuste, Some(("01000000001".into(), f(2026, 5, 10), dec("349.45"))));
    }

    // Regla (h): no ajusta si rebasa 20% o queda <= cotizado
    #[test]
    fn regla_h_limites_no_ajusta_y_avisa() {
        let t = base_trab("01000000001", nom("MATA", "SOLIS", "RAUL"), rango(f(2026, 5, 1), f(2026, 5, 10)));
        // 20% de 350 = 70; diferencia = +80 → no ajusta
        let res = calcular(std::slice::from_ref(&t), dec("580.00"), true, &BTreeMap::new());
        assert!(res.ajuste.is_none());
        assert_eq!(res.diferencia, dec("80.00"));
        assert!(res.avisos.iter().any(|a| a.contains("SDI necesario por persona")));

        // SDI ajustado quedaría <= cotizado (350 - 50 = 300 <= 300)
        let res2 = calcular(&[t], dec("450.00"), true, &BTreeMap::new());
        assert!(res2.ajuste.is_none());
        assert_eq!(res2.diferencia, dec("-50.00"));
        assert!(res2.avisos.iter().any(|a| a.contains("no se pudo ajustar")));
    }

    // Regla (h): tramo de un solo día actualiza el ASC existente sin duplicarlo
    #[test]
    fn regla_h_tramo_de_un_dia_no_duplica_asc() {
        let t = base_trab("01000000001", nom("PARRA", "MENDOZA", "EVA"), vec![f(2026, 5, 7)]);
        // 1 * 50 = 50; objetivo = 50.35 → diferencia +0.35 → ASC único en 350.35
        let res = calcular(&[t], dec("50.35"), true, &BTreeMap::new());
        let ascs: Vec<&Movimiento> = res.movimientos.iter().filter(|m| m.tipo == Tipo::Asc).collect();
        assert_eq!(ascs.len(), 1);
        assert_eq!(ascs[0].fecha, f(2026, 5, 7));
        assert_eq!(ascs[0].sdi, dec("350.35"));
        assert_eq!(ascs[0].motivo, "Ajuste para cuadrar la base.");
        assert_eq!(res.diferencia, dec("0.00"));
    }

    // Regla (i): quitar un DESC avisa que el salario sigue alto; quitar el ajuste impide volver a ponerlo
    #[test]
    fn regla_i_quitar_desc_y_quitar_ajuste() {
        let mut dias = rango(f(2026, 5, 1), f(2026, 5, 5));
        dias.extend(rango(f(2026, 5, 10), f(2026, 5, 12)));
        let t = base_trab("01000000001", nom("FLORES", "ORTIZ", "HUGO"), dias);

        let mut cambios = BTreeMap::new();
        cambios.insert("01000000001|DESC|2026-05-06".into(), false);
        let res = calcular(std::slice::from_ref(&t), dec("400.00"), false, &cambios);
        assert!(res.avisos.iter().any(|a| a.contains("sigue alto")));
        let desc = res.movimientos.iter().find(|m| m.clave == "01000000001|DESC|2026-05-06").unwrap();
        assert!(!desc.incluido);

        // Si el usuario quita el ajuste del último día, no se vuelve a agregar
        let mut cambios_aj = BTreeMap::new();
        cambios_aj.insert("01000000001|ASC|2026-05-12".into(), false);
        let res_aj = calcular(&[t], dec("400.25"), true, &cambios_aj);
        assert!(res_aj.ajuste.is_none());
        assert_eq!(res_aj.diferencia, dec("0.25"));
    }

    // Regla (j): orden por fecha, paterno, materno, nombres
    #[test]
    fn regla_j_ordena_por_fecha_y_nombre() {
        let t1 = base_trab("01000000001", nom("ZAPATA", "ALBA", "LUIS"), rango(f(2026, 5, 1), f(2026, 5, 2)));
        let t2 = base_trab("01000000002", nom("ACOSTA", "VEGA", "ANA"), rango(f(2026, 5, 1), f(2026, 5, 2)));
        let t3 = base_trab("01000000003", nom("ACOSTA", "LEON", "MARIA"), rango(f(2026, 5, 1), f(2026, 5, 2)));

        let res = calcular(&[t1, t2, t3], dec("300.00"), false, &BTreeMap::new());
        let orden_asc: Vec<&str> = res
            .movimientos
            .iter()
            .filter(|m| m.tipo == Tipo::Asc)
            .map(|m| m.nss.as_str())
            .collect();
        assert_eq!(orden_asc, vec!["01000000003", "01000000002", "01000000001"]);
        assert_eq!(res.movimientos[0].fecha, f(2026, 5, 1));
        assert_eq!(res.movimientos[3].fecha, f(2026, 5, 3));
    }

    // Cambio de obra consecutivo entre dos revisiones (13 -> 14)
    #[test]
    fn cambio_obra_consecutivo_entre_revisiones() {
        let emp = Uuid::from_u128(1);
        let (r1, r2) = (Uuid::from_u128(10), Uuid::from_u128(20));
        let cal = CalendarioObra::colocar(&[
            AsignacionObraMes {
                id_empleado: emp,
                id_revision: r1,
                revision: "R-01".into(),
                obra: "OBRA-1".into(),
                anio: 2025,
                mes: 11,
                dias: 13,
                inicio: Some(f(2025, 11, 1)),
                fin: Some(f(2025, 11, 13)),
                movimientos: Vec::new(),
            },
            AsignacionObraMes {
                id_empleado: emp,
                id_revision: r2,
                revision: "R-02".into(),
                obra: "OBRA-2".into(),
                anio: 2025,
                mes: 11,
                dias: 4,
                inicio: Some(f(2025, 11, 14)),
                fin: Some(f(2025, 11, 17)),
                movimientos: Vec::new(),
            },
        ]);

        let liqs = vec![
            ReporteLiquidacionRowDb {
                id_empleado: emp,
                id_registro_obra: Some(Uuid::from_u128(100)),
                nss: "01000000001".into(),
                nombre_trabajador: "MARTINEZ PEÑA JOSE".into(),
                anio_periodo: 2025,
                mes_periodo_int: 11,
                dias_obra: 13,
                sdi: 292.54,
                ..Default::default()
            },
            // Renglón de 0 días con baja para verificar que también se lee
            ReporteLiquidacionRowDb {
                id_empleado: emp,
                id_registro_obra: None,
                nss: "01000000001".into(),
                nombre_trabajador: "MARTINEZ PEÑA JOSE".into(),
                clave: "BAJA".into(),
                fecha: Some(f(2025, 11, 20)),
                ..Default::default()
            },
        ];
        let trabs = trabajadores(&liqs, &cal, r1, 330.0, &HashMap::new(), &BTreeMap::new());
        assert_eq!(trabs.len(), 1);
        assert_eq!(trabs[0].bajas, vec![f(2025, 11, 20)]);
        assert_eq!(trabs[0].otras[0].0, f(2025, 11, 14));
        assert_eq!(trabs[0].otras[0].1, "obra OBRA-2 de la revisión R-02");

        let res = calcular(&trabs, dec("486.98"), false, &BTreeMap::new());
        let desc = res.movimientos.iter().find(|m| m.tipo == Tipo::Desc).unwrap();
        assert!(!desc.incluido);
        assert_eq!(desc.fecha, f(2025, 11, 14));
        assert!(desc.motivo.contains("obra OBRA-2 de la revisión R-02"));
    }

    // SDI por persona tomado desde `trabajadores(...)`
    #[test]
    fn trabajadores_aplica_sdi_por_persona() {
        let emp = Uuid::from_u128(5);
        let rev = Uuid::from_u128(50);
        let cal = CalendarioObra::colocar(&[AsignacionObraMes {
            id_empleado: emp,
            id_revision: rev,
            revision: "R".into(),
            obra: "O".into(),
            anio: 2026,
            mes: 5,
            dias: 5,
            inicio: Some(f(2026, 5, 1)),
            fin: Some(f(2026, 5, 5)),
            movimientos: Vec::new(),
        }]);
        let liqs = vec![ReporteLiquidacionRowDb {
            id_empleado: emp,
            id_registro_obra: Some(Uuid::from_u128(500)),
            nss: "01000000009".into(),
            nombre_trabajador: "SOTO DIAZ MARCOS".into(),
            anio_periodo: 2026,
            mes_periodo_int: 5,
            dias_obra: 5,
            sdi: 300.0,
            ..Default::default()
        }];
        let propios = HashMap::from([("01000000009".to_string(), 375.25)]);
        let trabs = trabajadores(&liqs, &cal, rev, 350.0, &propios, &BTreeMap::new());
        assert_eq!(trabs[0].sdi_propuesto, dec("375.25"));
    }

    // Formato byte a byte de un renglón y de las cifras de control
    #[test]
    fn formato_byte_a_byte_renglon_y_cifras_control() {
        let t = base_trab(
            "01234567890",
            nom("PEÑA", "GÓMEZ", "JOSÉ"),
            rango(f(2026, 4, 13), f(2026, 4, 15)),
        );
        let m = Movimiento {
            nss: "01234567890".into(),
            tipo: Tipo::Asc,
            fecha: f(2026, 4, 13),
            sdi: dec("350.00"),
            motivo: String::new(),
            incluido: true,
            clave: "01234567890|ASC|2026-04-13".into(),
            es_ajuste: false,
        };

        let linea = renglon("A1234567890", "03405", &t, &m).unwrap();
        let esperado = concat!(
            "A1234567890",                  // 1-11
            "01234567890",                  // 12-22
            "PE/A                       ",  // 23-49 (27)
            "GOMEZ                      ",  // 50-76 (27)
            "JOSE                       ",  // 77-103 (27)
            "035000",                       // 104-109
            "0000000",                      // 110-116
            "0",                            // 117
            "0",                            // 118
            "13042026",                     // 119-126
            "     ",                        // 127-131 (5)
            "07",                           // 132-133
            "03405",                        // 134-138
            "                             ",// 139-167 (29)
            "9",                            // 168
            "\r\n"                          // CRLF
        );
        assert_eq!(linea.len(), 170);
        assert_eq!(linea, esperado);

        let cc = cifras_control(2, "03405");
        let cc_esperado = format!(
            "{}{}{}{}{}{}{}\r\n",
            "*************",
            " ".repeat(43),
            "000002",
            " ".repeat(71),
            "03405",
            " ".repeat(29),
            "9"
        );
        assert_eq!(cc.len(), 170);
        assert_eq!(cc, cc_esperado);

        assert_eq!(archivo(Tipo::Desc, "A1234567890", "03405", std::slice::from_ref(&t), std::slice::from_ref(&m)).unwrap(), None);
        let contenido = archivo(Tipo::Asc, "A1234567890", "03405", &[t], &[m]).unwrap().unwrap();
        assert_eq!(contenido.len(), 170 * 2);
        assert!(contenido.ends_with("\r\n"));
        assert_eq!(contenido.split("\r\n").count(), 3); // 2 líneas + cadena vacía final
    }

    #[test]
    fn errores_de_formato_en_espanol_y_helpers() {
        let t = base_trab("01234567890", nom("PEREZ", "", "LUIS"), vec![f(2026, 4, 1)]);
        let m = Movimiento {
            nss: "01234567890".into(),
            tipo: Tipo::Asc,
            fecha: f(2026, 4, 1),
            sdi: dec("350.00"),
            motivo: String::new(),
            incluido: true,
            clave: "k".into(),
            es_ajuste: false,
        };
        let err_rp = renglon("CORTO", "03405", &t, &m).unwrap_err();
        assert!(err_rp.contains("registro patronal"));
        assert!(!err_rp.contains("PEREZ LUIS"));
        let err_guia = renglon("A1234567890", "123", &t, &m).unwrap_err();
        assert!(err_guia.contains("guía"));
        assert!(!err_guia.contains("PEREZ LUIS"));

        let mut t_nss = t.clone();
        t_nss.nss = "123".into();
        assert!(renglon("A1234567890", "03405", &t_nss, &m).unwrap_err().contains("NSS"));

        let mut t_pat = t.clone();
        t_pat.nombre.paterno.clear();
        assert!(renglon("A1234567890", "03405", &t_pat, &m).unwrap_err().contains("paterno"));

        let mut t_nom = t.clone();
        t_nom.nombre.nombres.clear();
        assert!(renglon("A1234567890", "03405", &t_nom, &m).unwrap_err().contains("nombres"));

        let mut t_largo = t.clone();
        t_largo.nombre.paterno = "A".repeat(28);
        assert!(renglon("A1234567890", "03405", &t_largo, &m).unwrap_err().contains("27"));

        let mut m_grande = m.clone();
        m_grande.sdi = dec("10000.00");
        assert!(renglon("A1234567890", "03405", &t, &m_grande).unwrap_err().contains("6 dígitos"));

        assert_eq!(guia_sugerida("3"), "03405");
        assert_eq!(guia_sugerida("12"), "12405");
        assert_eq!(guia_sugerida(""), "");
        assert_eq!(guia_sugerida("AB"), "");

        assert_eq!(nombre_archivo(Tipo::Asc, "0000/CCE/2026/0123S"), "MODIFICACION ASC 123");
        assert_eq!(nombre_archivo(Tipo::Desc, "0000/CCE/2026/0007"), "MODIFICACION DESC 7");
        assert_eq!(nombre_archivo(Tipo::Asc, "SIN-DIGITOS"), "MODIFICACION ASC");

        let t_comp = base_trab("01000000001", nom("DE LA CRUZ", "PEREZ", "JOSE"), vec![f(2026, 4, 1)]);
        assert_eq!(avisos_de_nombres(&[t, t_comp]).len(), 1);
    }

    // C4: marca es_ajuste, distingue ASC propio de tramo de un día y desbloquea al reactivar ajuste
    #[test]
    fn c4_es_ajuste_propio_y_desbloqueo() {
        let t_varios = base_trab(
            "01000000001",
            nom("CANO", "SOLIS", "MARTA"),
            rango(f(2026, 5, 1), f(2026, 5, 5)),
        );
        let res_v = calcular(std::slice::from_ref(&t_varios), dec("250.20"), true, &BTreeMap::new());
        let aj_v = res_v
            .movimientos
            .iter()
            .find(|m| m.es_ajuste)
            .expect("debe existir ajuste");
        assert!(es_ajuste_propio(std::slice::from_ref(&t_varios), aj_v));
        assert!(res_v.movimientos.iter().filter(|m| !m.es_ajuste).count() == 2);

        // Si había una clave bloqueando el ajuste de un tramo de varios días, se borra
        let mut cambios = BTreeMap::from([
            (aj_v.clave.clone(), false),
            ("01000000001|DESC|2026-05-06".into(), false),
        ]);
        let quitadas = desbloquear_ajuste(std::slice::from_ref(&t_varios), &mut cambios);
        assert_eq!(quitadas, 1);
        assert!(!cambios.contains_key(&aj_v.clave));
        assert_eq!(cambios.get("01000000001|DESC|2026-05-06"), Some(&false));

        // En tramo de un día, el ASC único lleva es_ajuste = true pero NO es ajuste propio
        let t_uno = base_trab("01000000002", nom("PARRA", "LUNA", "EVA"), vec![f(2026, 5, 7)]);
        let res_u = calcular(std::slice::from_ref(&t_uno), dec("50.35"), true, &BTreeMap::new());
        let aj_u = res_u.movimientos.iter().find(|m| m.es_ajuste).unwrap();
        assert!(!es_ajuste_propio(std::slice::from_ref(&t_uno), aj_u));

        // No borra el desmarcado manual del ASC único de un tramo de un día
        let mut cambios_u = BTreeMap::from([(aj_u.clave.clone(), false)]);
        assert_eq!(desbloquear_ajuste(&[t_uno], &mut cambios_u), 0);
        assert_eq!(cambios_u.get(&aj_u.clave), Some(&false));
    }

    // C5: aviso cuando se quita un ASC pero su DESC sigue marcado
    #[test]
    fn c5_aviso_asc_quitado_con_desc_marcado() {
        let t = base_trab(
            "01000000001",
            nom("RIVAS", "LEON", "PACO"),
            rango(f(2026, 5, 1), f(2026, 5, 5)),
        );
        let cambios = BTreeMap::from([("01000000001|ASC|2026-05-01".into(), false)]);
        let res = calcular(std::slice::from_ref(&t), dec("250.00"), false, &cambios);
        assert!(res.avisos.contains(&
            "RIVAS LEON PACO: se quitó el ascenso del 01/05/2026 pero su descenso del 06/05/2026 sigue marcado."
                .to_string()
        ));

        // Si también se quita el DESC, ya no sale ese aviso
        let cambios_ambos = BTreeMap::from([
            ("01000000001|ASC|2026-05-01".into(), false),
            ("01000000001|DESC|2026-05-06".into(), false),
        ]);
        let res_ambos = calcular(&[t], dec("250.00"), false, &cambios_ambos);
        assert!(!res_ambos.avisos.iter().any(|a| a.contains("pero su descenso")));
    }

    // C6: aviso por Ñ o "/" en cualquier campo del nombre
    #[test]
    fn c6_aviso_enie_y_diagonal_en_nombres() {
        let t_enie = base_trab("01000000001", nom("PEÑA", "GOMEZ", "JOSE"), vec![f(2026, 5, 1)]);
        let t_diag = base_trab("01000000002", nom("RUIZ", "MU/OZ", "ANA"), vec![f(2026, 5, 1)]);
        let t_min = base_trab("01000000003", nom("LOPEZ", "PAZ", "iñigo"), vec![f(2026, 5, 1)]);
        let t_ok = base_trab("01000000004", nom("PEREZ", "SOTO", "LUIS"), vec![f(2026, 5, 1)]);

        let av = avisos_de_nombres(&[t_enie, t_diag, t_min, t_ok]);
        assert_eq!(av.len(), 3);
        assert_eq!(
            av[0],
            "El nombre de «PEÑA GOMEZ JOSE» lleva Ñ: en el archivo se escribe «/», como en el SUA. Confirma que el IMSS lo reciba así."
        );
        assert_eq!(
            av[1],
            "El nombre de «RUIZ MU/OZ ANA» lleva Ñ: en el archivo se escribe «/», como en el SUA. Confirma que el IMSS lo reciba así."
        );
        assert_eq!(
            av[2],
            "El nombre de «LOPEZ PAZ iñigo» lleva Ñ: en el archivo se escribe «/», como en el SUA. Confirma que el IMSS lo reciba así."
        );
    }
}
