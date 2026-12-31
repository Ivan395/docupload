//! Hojas complementarias oficiales del IMSS para el papel de trabajo: `I`, `O`, `Q` y `Q1`–`Q6`.
//!
//! Son declaraciones de «sin movimientos» (excedentes de salarios topados y finiquitos,
//! partidas no integrantes al SBC y pagos a personas físicas). Solo se incluyen cuando la
//! analista marca explícitamente la casilla en la ventana del papel de trabajo.
//!
//! Además inspecciona los encabezados de percepciones de la nómina cargada (los mismos que
//! alimentan la hoja `NOMINAS`) para omitir automáticamente la leyenda «NO SE MANEJA…» en la
//! hoja `I` o en la hoja `O` cuando existen conceptos con importe que lo ameriten.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::NaiveDate;
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use rust_xlsxwriter::{
    utility::column_number_to_name, Color, Format, FormatAlign, FormatBorder, Workbook, Worksheet,
};
use uuid::Uuid;

use crate::db::nominas_reporte::clave_concepto;
use crate::db::prorrateo::decimal_desde_f64;
use crate::db::reporte_liquidaciones::ReporteFinalHeaderMeta;
use crate::papel_trabajo::{es_concepto_excluido, renglon_hoja_a, PercepcionNoIntegrada};
use crate::papel_trabajo_excel::{
    escribir_formula_num, escribir_formula_texto, formatear_nss, serial_excel, FORMATO_FECHA,
};

const FORMATO_IMPORTE: &str = "#,##0.00";
const CODIGO_FORMATO: &str = "DIR_CORRECCION_05";
const PIE_BUZON: &str = "Buzón IMSS. Todo más fácil y ágil. ¡Actívalo! Ingresa a www.imss.gob.mx | Llama al 800 623 23 opción 5, luego opción 5";
const PIE_UNIDAD: &str = "(Dirección y teléfonos de la Unidad Administrativa que emite el Oficio)";

const LEYENDA_HOJA_I: &str = "NO MANEJA EXCEDENTES DE SALARIOS TOPADOS Y FINIQUITOS";
const LEYENDA_HOJA_O: &str = "NO SE MANEJAN PARTIDAS DE NOMINA NO INTEGRABLES AL SALARIO";
const LEYENDA_HOJA_Q: &str = "NO SE MANEJAN PAGOS A PERSONAS FISICAS";

const PALABRAS_HOJA_I: [&str; 4] = [
    "FINIQUITO",
    "INDEMNIZACION",
    "SEPARACION",
    "PRIMA DE ANTIGUEDAD",
];

const MESES_O: [&str; 12] = [
    "ENERO", "FEBRERO", "MARZO", "ABRIL", "MAYO", "JUNIO", "JULIO", "AGOSTO", "SEPT", "OCTUBRE",
    "NOVIEMB", "DICIEMB",
];

const MESES_Q: [&str; 12] = [
    "ENERO",
    "FEBRERO",
    "MARZO",
    "ABRIL",
    "MAYO",
    "JUNIO",
    "JULIO",
    "AGOSTO",
    "SEPTIEMBRE",
    "OCTUBRE",
    "NOVIEMBRE",
    "DICIEMBRE",
];

/// Configuración tabular de cada hoja anexa `Q1`–`Q6`.
struct HojaQDetalle {
    nombre: &'static str,
    rubro: &'static str,
    leyenda: &'static str,
    /// Renglón inicial y final (0-indexed) del área combinada de la leyenda en columnas `C:P`.
    fila_leyenda_ini: u32,
    fila_leyenda_fin: u32,
    /// Alto aplicado a los renglones de la leyenda.
    alto_leyenda: f64,
    /// Indica si la leyenda lleva ajuste de texto (`text_wrap`).
    leyenda_ajusta: bool,
    /// Alto de la fila 35 (`ANEXAR: ...`).
    alto_fila_35: f64,
}

const HOJAS_Q_DETALLE: [HojaQDetalle; 6] = [
    HojaQDetalle {
        nombre: "Q1",
        rubro: "Honorarios",
        leyenda: "NO SE MANEJAN PAGOS POR HONORARIOS",
        fila_leyenda_ini: 18, // C19:P19
        fila_leyenda_fin: 18,
        alto_leyenda: 36.6,
        leyenda_ajusta: false,
        alto_fila_35: 27.0,
    },
    HojaQDetalle {
        nombre: "Q2",
        rubro: "Honorarios asimilados a salarios",
        leyenda: "NO SE MANEJAN PAGOS POR HONORARIOS ASIMILADOS A SALARIOS",
        fila_leyenda_ini: 17, // C18:P20
        fila_leyenda_fin: 19,
        alto_leyenda: 36.0,
        leyenda_ajusta: true,
        alto_fila_35: 25.5,
    },
    HojaQDetalle {
        nombre: "Q3",
        rubro: "Prestadores de servicio",
        leyenda: "NO SE MANEJAN PRESTADORES DE SERVICIOS",
        fila_leyenda_ini: 18, // C19:P19
        fila_leyenda_fin: 18,
        alto_leyenda: 36.6,
        leyenda_ajusta: false,
        alto_fila_35: 26.2,
    },
    HojaQDetalle {
        nombre: "Q4",
        rubro: "Maquileros",
        leyenda: "NO SE MANEJAN MAQUILEROS",
        fila_leyenda_ini: 18, // C19:P19
        fila_leyenda_fin: 18,
        alto_leyenda: 36.6,
        leyenda_ajusta: false,
        alto_fila_35: 30.8,
    },
    HojaQDetalle {
        nombre: "Q5",
        rubro: "Subcontratistas",
        leyenda: "NO SE MANEJAN SUBCONTRATISTAS",
        fila_leyenda_ini: 18, // C19:P19
        fila_leyenda_fin: 18,
        alto_leyenda: 36.6,
        leyenda_ajusta: false,
        alto_fila_35: 25.5,
    },
    HojaQDetalle {
        nombre: "Q6",
        rubro: "Otros, que se consideran no integrables a la base de cotización",
        leyenda: "NO SE MANEJAN OTROS QUE SE CONSIDEREN NO INTEGRABLES A LA BASE DE COTIZACIÓN",
        fila_leyenda_ini: 18, // C19:P22
        fila_leyenda_fin: 21,
        alto_leyenda: 15.0,
        leyenda_ajusta: true,
        alto_fila_35: 27.8,
    },
];

/// Máximo de renglones de conceptos por hoja `O` (filas 17..=37).
pub const MAX_RENGLONES_HOJA_O: usize = 21;

/// Fundamento legal en el artículo 27 de la LSS para la columna `FUNDAMENTO` de la hoja `O`.
///
/// Revisa primero palabras clave de la fracción I (`HERRAMIENTA`, `UNIFORME`, `ROPA DE TRABAJO`)
/// y después el renglón oficial de la cédula A. Devuelve `None` cuando el concepto no tiene
/// fracción directa en el artículo 27 y debe confirmarse con el contador.
pub fn fundamento_lss(renglon: u32, clave: &str) -> Option<&'static str> {
    let c = clave_concepto(clave);
    if c.contains("HERRAMIENTA") || c.contains("UNIFORME") || c.contains("ROPA DE TRABAJO") {
        return Some("ART. 27 FRACC. I LSS");
    }
    match renglon {
        17 => Some("ART. 27 FRACC. IX LSS"),
        18 => Some("ART. 27 FRACC. II LSS"),
        19 => Some("ART. 27 FRACC. VI LSS"),
        23 | 24 => Some("ART. 27 FRACC. V LSS"),
        25 => Some("ART. 27 FRACC. IV LSS"),
        28 | 29 => Some("ART. 27 FRACC. VII LSS"),
        _ => None,
    }
}

/// Un renglón agregado de la hoja `O` (una persona y concepto dentro de un ejercicio).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RenglonHojaO {
    pub etiqueta: String,
    pub fundamento: Option<&'static str>,
    pub meses: [Decimal; 12],
    pub total: Decimal,
}

/// Contenido ya separado por ejercicio y paginado para una hoja `O`, `O (2)`, etc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlanHojaO {
    pub nombre_hoja: String,
    pub ejercicio: i32,
    pub trabajador_encabezado: String,
    pub nss_encabezado: Option<String>,
    pub renglones: Vec<RenglonHojaO>,
    pub totales_mes: [Decimal; 12],
    pub total_hoja: Decimal,
}

fn clave_persona(nss: &str, nombre: &str) -> String {
    let digitos: String = nss.chars().filter(|c| c.is_ascii_digit()).collect();
    if digitos.len() == 11 {
        format!("N:{digitos}")
    } else {
        let limpio = nss.trim();
        if !limpio.is_empty() {
            format!("N:{}", limpio.to_uppercase())
        } else {
            format!("P:{}", clave_concepto(nombre))
        }
    }
}

/// Agrupa las percepciones no integradas por ejercicio y las pagina de 21 en 21 renglones,
/// usando `etiquetas_a` para los conceptos que recibieron un renglón propio o «OTRAS PERCEPCIONES».
pub(crate) fn planificar_hojas_o_con_etiquetas(
    percepciones: &[PercepcionNoIntegrada],
    etiquetas_a: &BTreeMap<u32, String>,
) -> Vec<PlanHojaO> {
    if percepciones.is_empty() {
        return Vec::new();
    }

    let mut por_anio: BTreeMap<i32, Vec<&PercepcionNoIntegrada>> = BTreeMap::new();
    for p in percepciones {
        por_anio.entry(p.anio).or_default().push(p);
    }

    let mut planes = Vec::new();
    let mut num_hoja = 0usize;

    for (anio, items) in por_anio {
        let mut personas: BTreeMap<String, (String, String)> = BTreeMap::new();
        for item in &items {
            personas
                .entry(clave_persona(&item.nss, &item.nombre))
                .or_insert_with(|| (item.nombre.trim().to_uppercase(), item.nss.trim().to_string()));
        }

        let una_persona = personas.len() == 1;
        let (trabajador_encabezado, nss_encabezado) = if una_persona {
            let (nom, nss) = personas.values().next().unwrap();
            (nom.clone(), (!nss.is_empty()).then(|| formatear_nss(nss)))
        } else {
            ("VARIOS TRABAJADORES".to_string(), None)
        };
        let mut conteo_nombres: HashMap<String, usize> = HashMap::new();
        if !una_persona {
            for (nom, _) in personas.values() {
                *conteo_nombres.entry(clave_concepto(nom)).or_insert(0) += 1;
            }
        }

        let mut agrupado: BTreeMap<
            (String, String),
            (String, String, String, Option<Option<&'static str>>, [Decimal; 12]),
        > = BTreeMap::new();
        for item in &items {
            let clave_orig = clave_concepto(&item.concepto);
            let renglon_oficial = renglon_hoja_a(&clave_orig);
            let nombre_conc = if renglon_oficial.is_none() {
                etiquetas_a
                    .get(&item.renglon_a)
                    .cloned()
                    .unwrap_or_else(|| item.concepto.trim().to_uppercase())
            } else {
                item.concepto.trim().to_uppercase()
            };
            let k_conc = clave_concepto(&nombre_conc);
            let k_pers = clave_persona(&item.nss, &item.nombre);
            let fund_item = fundamento_lss(renglon_oficial.unwrap_or(0), &clave_orig);
            let entrada = agrupado.entry((k_conc, k_pers)).or_insert_with(|| {
                (
                    nombre_conc,
                    item.nombre.trim().to_uppercase(),
                    item.nss.trim().to_string(),
                    None,
                    [Decimal::ZERO; 12],
                )
            });
            entrada.3 = match entrada.3 {
                None => Some(fund_item),
                Some(prev) if prev == fund_item => Some(prev),
                Some(_) => Some(None),
            };
            if (1..=12).contains(&item.mes) {
                entrada.4[(item.mes - 1) as usize] += item.importe;
            }
        }

        let mut renglones: Vec<RenglonHojaO> = agrupado
            .into_values()
            .filter_map(|(conc, nom, nss, fund_opt, meses)| {
                if meses.iter().all(|m| m.is_zero()) {
                    return None;
                }
                let etiqueta = if una_persona {
                    conc
                } else if conteo_nombres.get(&clave_concepto(&nom)).copied().unwrap_or(0) > 1
                    && !nss.is_empty()
                {
                    format!("{conc} — {nom} ({})", formatear_nss(&nss))
                } else {
                    format!("{conc} — {nom}")
                };
                let total = meses.iter().copied().sum();
                Some(RenglonHojaO {
                    etiqueta,
                    fundamento: fund_opt.flatten(),
                    meses,
                    total,
                })
            })
            .collect();
        renglones.sort_by(|a, b| a.etiqueta.cmp(&b.etiqueta));

        for bloque in renglones.chunks(MAX_RENGLONES_HOJA_O) {
            num_hoja += 1;
            let nombre_hoja = if num_hoja == 1 {
                "O".to_string()
            } else {
                format!("O ({num_hoja})")
            };
            let mut totales_mes = [Decimal::ZERO; 12];
            let mut total_hoja = Decimal::ZERO;
            for r in bloque {
                for m in 0..12 {
                    totales_mes[m] += r.meses[m];
                }
                total_hoja += r.total;
            }
            planes.push(PlanHojaO {
                nombre_hoja,
                ejercicio: anio,
                trabajador_encabezado: trabajador_encabezado.clone(),
                nss_encabezado: nss_encabezado.clone(),
                renglones: bloque.to_vec(),
                totales_mes,
                total_hoja,
            });
        }
    }

    planes
}

/// Avisos cuando la hoja `O` se divide por ejercicio o por rebasar los 21 renglones.
pub fn avisos_hojas_o(percepciones: &[PercepcionNoIntegrada]) -> Vec<String> {
    let planes = planificar_hojas_o_con_etiquetas(percepciones, &BTreeMap::new());
    if planes.len() <= 1 {
        return Vec::new();
    }
    let anios: BTreeSet<i32> = planes.iter().map(|p| p.ejercicio).collect();
    let nombres: Vec<&str> = planes.iter().map(|p| p.nombre_hoja.as_str()).collect();
    let total_general: Decimal = planes.iter().map(|p| p.total_hoja).sum();
    let total_str = crate::nominas_view_logic::fmt_money(total_general.to_f64().unwrap_or(0.0));
    let mut por_anio: BTreeMap<i32, usize> = BTreeMap::new();
    for p in &planes {
        *por_anio.entry(p.ejercicio).or_insert(0) += 1;
    }
    let hay_exceso = por_anio.values().any(|&c| c > 1);
    let motivo = match (anios.len() > 1, hay_exceso) {
        (true, true) => "por ejercicio y por rebasar 21 renglones",
        (true, false) => "por ejercicio",
        (false, true) => "porque rebasa 21 renglones",
        (false, false) => "en varias hojas",
    };
    vec![format!(
        "Hoja O dividida en {} hojas ({}) {}; total general: {}.",
        planes.len(),
        nombres.join(", "),
        motivo,
        total_str
    )]
}

/// Conceptos encontrados en la nómina cargada que impiden declarar «sin movimientos» en `I` u `O`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HallazgosIoq {
    /// Percepciones no integradas con importe que se cargan en la hoja `O` (excluye sueldo, séptimo, aguinaldo y prima vacacional fuera de finiquito).
    pub conceptos_hoja_o: Vec<String>,
    /// Percepciones con importe de finiquito, indemnización, separación o prima de antigüedad (omiten leyenda en hoja `I`).
    pub conceptos_hoja_i: Vec<String>,
}

impl HallazgosIoq {
    /// `true` cuando la hoja `I` debe quedar en blanco para llenarla manualmente.
    pub fn omitir_leyenda_i(&self) -> bool {
        !self.conceptos_hoja_i.is_empty()
    }

    /// `true` cuando la hoja `O` no debe llevar la leyenda de «sin movimientos».
    pub fn omitir_leyenda_o(&self) -> bool {
        !self.conceptos_hoja_o.is_empty()
    }

    /// Mensajes claros para la ventana del papel de trabajo.
    pub fn avisos(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !self.conceptos_hoja_o.is_empty() {
            let sin_fundamento: Vec<&str> = self
                .conceptos_hoja_o
                .iter()
                .map(String::as_str)
                .filter(|c| {
                    let r = renglon_hoja_a(c).unwrap_or(0);
                    fundamento_lss(r, c).is_none()
                })
                .collect();
            if sin_fundamento.is_empty() {
                out.push(format!(
                    "Hoja O llenada con: {} (fundamento Art. 27 LSS asignado).",
                    self.conceptos_hoja_o.join(", ")
                ));
            } else {
                out.push(format!(
                    "Hoja O llenada con: {}. Falta confirmar el fundamento de: {}.",
                    self.conceptos_hoja_o.join(", "),
                    sin_fundamento.join(", ")
                ));
            }
        }
        if !self.conceptos_hoja_i.is_empty() {
            out.push(format!(
                "Hoja I sin leyenda (queda en blanco para llenarla) porque la nómina incluye: {}.",
                self.conceptos_hoja_i.join(", ")
            ));
        }
        out
    }
}

/// Analiza los encabezados y montos de percepciones que llegan a la hoja `NOMINAS`.
///
/// Acumula en `Decimal` el importe absoluto por concepto para detectar cualquier concepto con
/// movimiento distinto de cero (incluso si dos recibos se compensaran entre sí).
pub fn detectar_hallazgos_ioq(
    encabezados: &[String],
    montos: &HashMap<Uuid, Vec<f64>>,
) -> HallazgosIoq {
    let mut hallazgos = HallazgosIoq::default();
    if encabezados.is_empty() || montos.is_empty() {
        return hallazgos;
    }

    let mut sumas_abs = vec![Decimal::ZERO; encabezados.len()];
    for valores in montos.values() {
        for (i, val) in valores.iter().enumerate() {
            if let Some(acum) = sumas_abs.get_mut(i) {
                *acum += decimal_desde_f64(*val).abs();
            }
        }
    }

    for (i, encabezado) in encabezados.iter().enumerate() {
        if sumas_abs[i] <= Decimal::ZERO {
            continue;
        }
        let limpio = encabezado.trim();
        if limpio.is_empty() {
            continue;
        }
        let clave = clave_concepto(limpio);

        if !es_concepto_excluido(&clave) {
            hallazgos.conceptos_hoja_o.push(limpio.to_string());
        }

        if PALABRAS_HOJA_I.iter().any(|p| clave.contains(p)) {
            hallazgos.conceptos_hoja_i.push(limpio.to_string());
        }
    }

    hallazgos
}

/// Agrega las hojas `I`, `O` (y continuaciones `O (2)`, …), `Q` y `Q1`–`Q6` después de `H`.
pub(crate) fn agregar_hojas_ioq(
    workbook: &mut Workbook,
    meta: &ReporteFinalHeaderMeta,
    periodo: Option<(NaiveDate, NaiveDate)>,
    ejercicio: Option<i32>,
    obras_str: &str,
    hallazgos: &HallazgosIoq,
    percepciones: &[PercepcionNoIntegrada],
    etiquetas_a: &BTreeMap<u32, String>,
) -> Result<(), String> {
    // 6. I
    {
        let ws = workbook.add_worksheet();
        ws.set_name("I").map_err(|e| e.to_string())?;
        escribir_hoja_i(ws, meta, periodo, ejercicio, obras_str, hallazgos.omitir_leyenda_i())?;
    }

    // 7. O (y O (2), O (3)… si rebasa 21 renglones o cruza de año)
    let planes_o = planificar_hojas_o_con_etiquetas(percepciones, etiquetas_a);
    if planes_o.is_empty() {
        let ws = workbook.add_worksheet();
        ws.set_name("O").map_err(|e| e.to_string())?;
        escribir_hoja_o(
            ws,
            meta,
            periodo,
            ejercicio,
            obras_str,
            hallazgos.omitir_leyenda_o(),
            None,
        )?;
    } else {
        for plan in &planes_o {
            let ws = workbook.add_worksheet();
            ws.set_name(&plan.nombre_hoja).map_err(|e| e.to_string())?;
            escribir_hoja_o(ws, meta, periodo, ejercicio, obras_str, true, Some(plan))?;
        }
    }

    // 8. Q
    {
        let ws = workbook.add_worksheet();
        ws.set_name("Q").map_err(|e| e.to_string())?;
        escribir_hoja_q(ws, meta, periodo, ejercicio, obras_str)?;
    }

    // 9..=14. Q1..Q6
    for detalle in &HOJAS_Q_DETALLE {
        let ws = workbook.add_worksheet();
        ws.set_name(detalle.nombre).map_err(|e| e.to_string())?;
        escribir_hoja_q_detalle(ws, meta, periodo, ejercicio, obras_str, detalle)?;
    }

    Ok(())
}

// ─── Auxiliares de formato e impresión ───────────────────────────────────────

fn configurar_impresion_ioq(
    ws: &mut Worksheet,
    area: (u32, u16, u32, u16),
) -> Result<(), String> {
    ws.set_landscape();
    ws.set_paper_size(1);
    ws.set_print_fit_to_pages(1, 1);
    ws.set_margins(0.35, 0.35, 0.5, 0.5, 0.25, 0.25);
    ws.set_print_area(area.0, area.1, area.2, area.3)
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn fmt_base(fuente: &str, tam: f64) -> Format {
    Format::new().set_font_name(fuente).set_font_size(tam)
}

fn fmt_pie_buzon() -> Format {
    fmt_base("Montserrat", 5.0)
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
}

fn fmt_pie_unidad() -> Format {
    fmt_base("Montserrat", 6.0)
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
}

fn fmt_codigo_formato() -> Format {
    fmt_base("Calibri", 11.0)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
}

fn color_borde_tabla() -> Color {
    Color::RGB(0x94A3B8)
}

fn fmt_celda_borde(fuente: &str, tam: f64) -> Format {
    fmt_base(fuente, tam)
        .set_border(FormatBorder::Thin)
        .set_border_color(color_borde_tabla())
}

fn texto_delegacion(meta: &ReporteFinalHeaderMeta) -> String {
    format!(
        "ÓRGANO DE OPERACIÓN ADMINISTRATIVA DESCONCENTRADA: {}",
        meta.delegacion.trim().to_uppercase()
    )
}

fn texto_subdelegacion(meta: &ReporteFinalHeaderMeta) -> String {
    format!("SUBDELEGACIÓN: {}", meta.subdelegacion.trim().to_uppercase())
}

// ─── Hoja I: Excedentes de salarios topados y finiquitos ─────────────────────

fn escribir_hoja_i(
    ws: &mut Worksheet,
    meta: &ReporteFinalHeaderMeta,
    periodo: Option<(NaiveDate, NaiveDate)>,
    ejercicio: Option<i32>,
    obras_str: &str,
    omitir_leyenda: bool,
) -> Result<(), String> {
    let anchos: [f64; 16] = [
        31.1, // A
        9.9,  // B
        9.0,  // C
        9.0,  // D (sin ancho explícito en diseño)
        8.1,  // E
        8.9,  // F
        10.0, // G
        9.3,  // H
        9.7,  // I
        9.4,  // J
        8.4,  // K
        8.6,  // L
        8.9,  // M
        9.9,  // N
        10.0, // O (sin ancho explícito en diseño)
        10.5, // P (sin ancho explícito en diseño)
    ];
    for (c, w) in anchos.iter().enumerate() {
        ws.set_column_width(c as u16, *w).map_err(|e| e.to_string())?;
    }

    for r in 0..39u32 {
        let alto = match r + 1 {
            1 => 21.6,
            13 | 14 | 17 | 34 | 37 => 15.0,
            23 => 36.6,
            _ => 14.4,
        };
        ws.set_row_height(r, alto).map_err(|e| e.to_string())?;
    }

    let letra_fmt = fmt_base("Arial", 16.0)
        .set_bold()
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter);
    let titulo_fmt = fmt_base("Arial", 11.0)
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let obra_fmt = fmt_base("Calibri", 11.0);
    let lbl_11 = fmt_base("Arial", 11.0);
    let lbl_11_l = fmt_base("Arial", 11.0).set_align(FormatAlign::Left);
    let val_11_b_l = fmt_base("Arial", 11.0).set_bold().set_align(FormatAlign::Left);
    let lbl_cal_11 = fmt_base("Calibri", 11.0);
    let val_cal_11_b = fmt_base("Calibri", 11.0).set_bold().set_num_format("0");
    let lbl_10_l = fmt_base("Arial", 10.0).set_align(FormatAlign::Left);
    let lbl_10_c = fmt_base("Arial", 10.0).set_align(FormatAlign::Center);
    let fecha_fmt = fmt_base("Arial", 10.0)
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_num_format(FORMATO_FECHA);
    let subtitulo_fmt = fmt_base("Arial", 9.0)
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let hdr_7 = fmt_celda_borde("Arial", 7.0)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let hdr_7_wrap = hdr_7.clone().set_text_wrap();
    let hdr_7_b = fmt_celda_borde("Arial", 7.0)
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let celda_grid = fmt_celda_borde("Arial", 8.0).set_num_format(FORMATO_IMPORTE);
    let celda_nombre = fmt_celda_borde("Arial", 8.0).set_align(FormatAlign::Left);
    let leyenda_fmt = fmt_celda_borde("Calibri", 28.0)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let total_lbl = fmt_celda_borde("Arial", 10.0)
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let nota_lbl = fmt_base("Arial", 10.0).set_bold();
    let nota_7_l = fmt_base("Arial", 7.0).set_align(FormatAlign::Left);
    let nota_7_b_l = fmt_base("Arial", 7.0).set_bold().set_align(FormatAlign::Left);
    let pie_buzon = fmt_pie_buzon();
    let pie_unidad = fmt_pie_unidad();
    let codigo_fmt = fmt_codigo_formato();

    // Encabezado oficial
    ws.write_string_with_format(0, 15, "I", &letra_fmt)
        .map_err(|e| e.to_string())?;
    ws.merge_range(1, 0, 1, 15, "INSTITUTO MEXICANO DEL SEGURO SOCIAL", &titulo_fmt)
        .map_err(|e| e.to_string())?;
    ws.merge_range(2, 0, 2, 15, &texto_delegacion(meta), &titulo_fmt)
        .map_err(|e| e.to_string())?;
    ws.merge_range(3, 0, 3, 15, &texto_subdelegacion(meta), &titulo_fmt)
        .map_err(|e| e.to_string())?;
    escribir_formula_texto(ws, 4, 5, "A!D5", obras_str, &obra_fmt)?;

    // Metadatos enlazados a la hoja A
    ws.write_string_with_format(5, 0, "NOMBRE O RAZON SOCIAL ", &lbl_11_l)
        .map_err(|e| e.to_string())?;
    ws.merge_range(5, 1, 5, 15, "", &val_11_b_l)
        .map_err(|e| e.to_string())?;
    escribir_formula_texto(ws, 5, 1, "A!B6", meta.cliente_nombre.trim(), &val_11_b_l)?;

    ws.write_string_with_format(6, 0, "FOLIO DE CORRECCIÓN", &lbl_11)
        .map_err(|e| e.to_string())?;
    ws.merge_range(6, 1, 6, 15, "", &val_11_b_l)
        .map_err(|e| e.to_string())?;
    escribir_formula_texto(ws, 6, 1, "A!B7", meta.revision_folio.trim(), &val_11_b_l)?;

    ws.write_string_with_format(7, 0, "PERIODO QUE REGULARIZA:", &lbl_11)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(7, 2, "EJERCICIO", &lbl_cal_11)
        .map_err(|e| e.to_string())?;
    if let Some(ej) = ejercicio {
        escribir_formula_num(ws, 7, 4, "A!C8", f64::from(ej), &val_cal_11_b)?;
    }

    ws.write_string_with_format(8, 0, "PERIODO DEL:", &lbl_10_l)
        .map_err(|e| e.to_string())?;
    ws.merge_range(8, 2, 8, 3, "", &fecha_fmt)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(8, 5, "AL:", &lbl_10_c)
        .map_err(|e| e.to_string())?;
    ws.merge_range(8, 6, 8, 7, "", &fecha_fmt)
        .map_err(|e| e.to_string())?;
    if let Some((ini, fin)) = periodo {
        escribir_formula_num(ws, 8, 2, "A!E8", serial_excel(ini), &fecha_fmt)?;
        escribir_formula_num(ws, 8, 6, "A!G8", serial_excel(fin), &fecha_fmt)?;
    }

    ws.write_string_with_format(9, 0, "REGISTRO(S) PATRONAL(ES):", &lbl_11)
        .map_err(|e| e.to_string())?;
    ws.merge_range(9, 1, 9, 15, "", &val_11_b_l)
        .map_err(|e| e.to_string())?;
    escribir_formula_texto(ws, 9, 1, "A!B9", meta.rp_registro.trim(), &val_11_b_l)?;

    ws.merge_range(10, 0, 10, 15, "", &lbl_11)
        .map_err(|e| e.to_string())?;
    ws.merge_range(
        11,
        0,
        11,
        15,
        "EXCEDENTES DE SALARIOS TOPADOS Y FINIQUITOS",
        &subtitulo_fmt,
    )
    .map_err(|e| e.to_string())?;

    // Encabezados de tabla (filas 14..=17, 0-indexed 13..=16)
    ws.merge_range(13, 0, 16, 0, "NOMBRE ", &hdr_7_wrap)
        .map_err(|e| e.to_string())?;
    ws.merge_range(
        13,
        1,
        13,
        5,
        "PERCEPCIONES INTEGRABLES AL SALARIO BASE DE COTIZACIÓN",
        &hdr_7_wrap,
    )
    .map_err(|e| e.to_string())?;
    ws.merge_range(
        13,
        6,
        13,
        12,
        "PERCEPCIONES NO INTEGRABLES AL SALARIO BASE DE COTIZACIÓN",
        &hdr_7,
    )
    .map_err(|e| e.to_string())?;
    ws.merge_range(13, 13, 13, 15, "TOTAL ", &hdr_7)
        .map_err(|e| e.to_string())?;

    // Rellenar bordes en filas 15..=17 antes de escribir textos
    for r in 14..=16u32 {
        for c in 1..=15u16 {
            ws.write_blank(r, c, &hdr_7).map_err(|e| e.to_string())?;
        }
    }

    // Fila 15 (0-indexed 14)
    let fila_15: [(u16, &str, bool); 13] = [
        (1, "SUELDO", true),
        (2, "AGUINALDO", true),
        (3, "PRIMA ", true),
        (5, "TOTAL", true),
        (6, "FONDO DE", false),
        (7, "DESPENSA", false),
        (8, "PREMIO DE", false),
        (9, "PREMIO DE", false),
        (10, "P.T.U.", false),
        (12, "TOTAL", false),
        (13, "PERCEPCION", false),
        (14, "PERCEPCION", false),
        (15, "EXCEDENTES", false),
    ];
    for (col, txt, ajusta) in fila_15 {
        let fmt = if ajusta { &hdr_7_wrap } else { &hdr_7 };
        ws.write_string_with_format(14, col, txt, fmt)
            .map_err(|e| e.to_string())?;
    }

    // Fila 16 (0-indexed 15)
    let fila_16: [(u16, &str, bool); 7] = [
        (3, "VACACIONAL", true),
        (6, "AHORRO", false),
        (8, "PUNTUALIDAD", false),
        (9, "ASISTENCIA", false),
        (13, "DEL PERIODO", false),
        (14, "EXENTA", false),
        (15, "Y FINIQUITOS ", false),
    ];
    for (col, txt, ajusta) in fila_16 {
        let fmt = if ajusta { &hdr_7_wrap } else { &hdr_7 };
        ws.write_string_with_format(15, col, txt, fmt)
            .map_err(|e| e.to_string())?;
    }

    // Fila 17 (0-indexed 16)
    let fila_17: [(u16, &str, &str); 5] = [
        (5, "A", "_(* #,##0.00_);_(* \\(#,##0.00\\);_(* \\-??_);_(@_)"),
        (12, "B", FORMATO_IMPORTE),
        (13, "C = A+B", FORMATO_IMPORTE),
        (14, "D=25 VSMGDF+B", FORMATO_IMPORTE),
        (15, "C-D", FORMATO_IMPORTE),
    ];
    for (col, txt, num_fmt) in fila_17 {
        let fmt = hdr_7_b.clone().set_num_format(num_fmt);
        ws.write_string_with_format(16, col, txt, &fmt)
            .map_err(|e| e.to_string())?;
    }

    // Cuadrícula de captura (filas 18..=33, 0-indexed 17..=32)
    for r in 17..=32u32 {
        ws.write_blank(r, 0, &celda_nombre).map_err(|e| e.to_string())?;
        if r == 22 && !omitir_leyenda {
            ws.merge_range(22, 1, 22, 15, LEYENDA_HOJA_I, &leyenda_fmt)
                .map_err(|e| e.to_string())?;
        } else {
            for c in 1..=15u16 {
                ws.write_blank(r, c, &celda_grid).map_err(|e| e.to_string())?;
            }
        }
    }

    // Fila 34 (0-indexed 33): Total
    ws.write_string_with_format(33, 0, "Total", &total_lbl)
        .map_err(|e| e.to_string())?;
    for c in 1..=15u16 {
        ws.write_blank(33, c, &celda_grid).map_err(|e| e.to_string())?;
    }

    // Notas y pie oficial
    ws.write_string_with_format(34, 0, "NOTA:", &nota_lbl)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(
        35,
        0,
        "CAPTURE EL PERSONAL CON SALARIO TOPADO DE ACUERDO A LAS PERCEPCIONES INTEGRABLES AL SALARIO BASE DE COTIZACIÓN.",
        &nota_7_l,
    )
    .map_err(|e| e.to_string())?;
    ws.write_string_with_format(
        36,
        0,
        "ANEXAR COPIA DE LOS RECIBOS DE FINIQUITO Y RELACIONAR A TODOS LOS TRABAJADORES CON FINIQUITO (POR EJERCICIO Y PERIODO ADICIONAL)",
        &nota_7_b_l,
    )
    .map_err(|e| e.to_string())?;
    ws.merge_range(37, 0, 37, 15, PIE_BUZON, &pie_buzon)
        .map_err(|e| e.to_string())?;
    ws.merge_range(38, 0, 38, 13, PIE_UNIDAD, &pie_unidad)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(38, 15, CODIGO_FORMATO, &codigo_fmt)
        .map_err(|e| e.to_string())?;

    configurar_impresion_ioq(ws, (0, 0, 38, 15))
}

// ─── Hoja O: Análisis de partidas no integrantes al SBC ──────────────────────

fn escribir_hoja_o(
    ws: &mut Worksheet,
    meta: &ReporteFinalHeaderMeta,
    periodo: Option<(NaiveDate, NaiveDate)>,
    ejercicio: Option<i32>,
    obras_str: &str,
    omitir_leyenda: bool,
    plan: Option<&PlanHojaO>,
) -> Result<(), String> {
    // Columnas A..=P exclusivamente; no se escribe nada ni se fija ancho en Q..=T.
    let anchos: [f64; 16] = [
        20.1, // A
        21.1, // B
        28.3, // C
        10.1, // D
        10.4, // E
        9.3,  // F
        9.6,  // G
        10.0, // H
        8.4,  // I
        9.4,  // J
        9.6,  // K
        9.7,  // L
        10.9, // M
        10.0, // N
        10.3, // O
        13.1, // P (TOTAL)
    ];
    for (c, w) in anchos.iter().enumerate() {
        ws.set_column_width(c as u16, *w).map_err(|e| e.to_string())?;
    }

    for r in 0..44u32 {
        let alto = match r + 1 {
            1 => 18.0,
            12 | 15 | 16 | 21 | 35 | 37 | 38 => 15.0,
            13 => 27.0,
            39 => 9.8,
            41 => 15.8,
            42 => 34.5,
            _ => 14.4,
        };
        ws.set_row_height(r, alto).map_err(|e| e.to_string())?;
    }

    let letra_fmt = fmt_base("Arial", 14.0)
        .set_bold()
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter);
    let titulo_fmt = fmt_base("Arial", 11.0)
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let lbl_11 = fmt_base("Arial", 11.0);
    let lbl_11_l = fmt_base("Arial", 11.0).set_align(FormatAlign::Left);
    let val_11_b_l = fmt_base("Arial", 11.0).set_bold().set_align(FormatAlign::Left);
    let val_10_b_l = fmt_base("Arial", 10.0).set_bold().set_align(FormatAlign::Left);
    let lbl_10_l = fmt_base("Arial", 10.0).set_align(FormatAlign::Left);
    let lbl_10_c = fmt_base("Arial", 10.0).set_align(FormatAlign::Center);
    let ej_fmt = fmt_base("Arial", 10.0)
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_num_format("0");
    let fecha_fmt = fmt_base("Arial", 10.0)
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_num_format(FORMATO_FECHA);
    let subtitulo_fmt = fmt_base("Arial", 11.0)
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let hdr_trab = fmt_celda_borde("Arial", 10.0)
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap();
    let gris = Color::RGB(0xC0C0C0);
    let hdr_gris_l = fmt_celda_borde("Arial", 10.0).set_background_color(gris);
    let hdr_gris_c = fmt_celda_borde("Arial", 10.0)
        .set_background_color(gris)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let hdr_mes_l = fmt_celda_borde("Arial", 10.0)
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter);
    let hdr_mes_c = fmt_celda_borde("Arial", 10.0)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let celda_txt = fmt_celda_borde("Arial", 10.0).set_align(FormatAlign::Left);
    let celda_num = fmt_celda_borde("Arial", 10.0).set_num_format(FORMATO_IMPORTE);
    let sum_fila_fmt = fmt_celda_borde("Calibri", 11.0).set_num_format(FORMATO_IMPORTE);
    let sum_total_p_fmt = fmt_celda_borde("Calibri", 11.0)
        .set_bold()
        .set_num_format(FORMATO_IMPORTE);
    let total_lbl = fmt_celda_borde("Arial", 10.0)
        .set_bold()
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter);
    let total_num = fmt_celda_borde("Arial", 10.0)
        .set_bold()
        .set_num_format(FORMATO_IMPORTE);
    let leyenda_fmt = fmt_celda_borde("Arial", 22.0)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap();
    let nota_fmt = fmt_base("Arial", 7.0)
        .set_bold()
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap();
    let pie_buzon = fmt_pie_buzon();
    let pie_unidad = fmt_pie_unidad();
    let codigo_fmt = fmt_codigo_formato();

    // Encabezado oficial
    let etiqueta_hoja = plan.map(|pl| pl.nombre_hoja.as_str()).unwrap_or("O");
    ws.write_string_with_format(0, 14, etiqueta_hoja, &letra_fmt)
        .map_err(|e| e.to_string())?;
    ws.merge_range(1, 0, 1, 14, "INSTITUTO MEXICANO DEL SEGURO SOCIAL", &titulo_fmt)
        .map_err(|e| e.to_string())?;
    ws.merge_range(2, 0, 2, 14, &texto_delegacion(meta), &titulo_fmt)
        .map_err(|e| e.to_string())?;
    ws.merge_range(3, 0, 3, 14, &texto_subdelegacion(meta), &titulo_fmt)
        .map_err(|e| e.to_string())?;

    // Metadatos enlazados a la hoja A
    ws.write_string_with_format(4, 0, "NOMBRE O RAZON SOCIAL ", &lbl_11_l)
        .map_err(|e| e.to_string())?;
    ws.merge_range(4, 2, 4, 13, "", &val_11_b_l)
        .map_err(|e| e.to_string())?;
    escribir_formula_texto(ws, 4, 2, "A!B6", meta.cliente_nombre.trim(), &val_11_b_l)?;

    ws.write_string_with_format(5, 0, "FOLIO DE CORRECCIÓN", &lbl_11)
        .map_err(|e| e.to_string())?;
    ws.merge_range(5, 2, 5, 13, "", &val_11_b_l)
        .map_err(|e| e.to_string())?;
    escribir_formula_texto(ws, 5, 2, "A!B7", meta.revision_folio.trim(), &val_11_b_l)?;

    ws.write_string_with_format(6, 0, "PERIODO QUE REGULARIZA:", &lbl_11)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(6, 2, "EJERCICIO", &lbl_10_c)
        .map_err(|e| e.to_string())?;
    ws.merge_range(6, 3, 6, 4, "", &lbl_10_c)
        .map_err(|e| e.to_string())?;
    let ej_hoja = plan.map(|pl| pl.ejercicio).or(ejercicio);
    if let Some(ej) = ej_hoja {
        if ejercicio == Some(ej) {
            escribir_formula_num(ws, 6, 5, "A!C8", f64::from(ej), &ej_fmt)?;
        } else {
            ws.write_number_with_format(6, 5, f64::from(ej), &ej_fmt)
                .map_err(|e| e.to_string())?;
        }
    }

    ws.write_string_with_format(7, 0, "PERIODO DEL:", &lbl_10_l)
        .map_err(|e| e.to_string())?;
    ws.merge_range(7, 2, 7, 3, "", &fecha_fmt)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(7, 5, "AL:", &lbl_10_c)
        .map_err(|e| e.to_string())?;
    ws.merge_range(7, 7, 7, 8, "", &fecha_fmt)
        .map_err(|e| e.to_string())?;
    if let Some((ini, fin)) = periodo {
        escribir_formula_num(ws, 7, 2, "A!E8", serial_excel(ini), &fecha_fmt)?;
        escribir_formula_num(ws, 7, 7, "A!G8", serial_excel(fin), &fecha_fmt)?;
    }

    ws.write_string_with_format(8, 0, "REGISTRO(S) PATRONAL(ES):", &lbl_11)
        .map_err(|e| e.to_string())?;
    ws.merge_range(8, 2, 8, 13, "", &val_10_b_l)
        .map_err(|e| e.to_string())?;
    escribir_formula_texto(ws, 8, 2, "A!B9", meta.rp_registro.trim(), &val_10_b_l)?;

    ws.merge_range(9, 0, 9, 14, "", &lbl_10_l)
        .map_err(|e| e.to_string())?;
    escribir_formula_texto(ws, 9, 0, "A!D5", obras_str, &lbl_10_l)?;

    ws.merge_range(
        10,
        0,
        10,
        14,
        "ANALISIS DE PARTIDAS NO INTEGRANTES AL SBC",
        &subtitulo_fmt,
    )
    .map_err(|e| e.to_string())?;

    // Fila 13 (0-indexed 12)
    ws.merge_range(12, 0, 12, 1, "NOMBRE DEL TRABAJADOR", &hdr_trab)
        .map_err(|e| e.to_string())?;
    if let Some(pl) = plan {
        ws.merge_range(12, 2, 12, 8, &pl.trabajador_encabezado, &hdr_trab)
            .map_err(|e| e.to_string())?;
    } else {
        for c in 2..=8u16 {
            ws.write_blank(12, c, &hdr_trab).map_err(|e| e.to_string())?;
        }
    }
    ws.merge_range(12, 9, 12, 10, "NSS", &hdr_trab)
        .map_err(|e| e.to_string())?;
    let nss_hdr = plan
        .and_then(|pl| pl.nss_encabezado.as_deref())
        .unwrap_or("");
    ws.merge_range(12, 11, 12, 13, nss_hdr, &hdr_trab)
        .map_err(|e| e.to_string())?;
    ws.write_blank(12, 14, &hdr_trab).map_err(|e| e.to_string())?;

    // Fila 14 (0-indexed 13)
    ws.write_string_with_format(13, 0, "FECHA DE INGRESO", &hdr_gris_l)
        .map_err(|e| e.to_string())?;
    ws.write_blank(13, 1, &hdr_gris_l).map_err(|e| e.to_string())?;
    ws.write_blank(13, 2, &hdr_gris_l).map_err(|e| e.to_string())?;
    ws.merge_range(13, 3, 13, 4, "ANTIGÜEDAD", &hdr_gris_c)
        .map_err(|e| e.to_string())?;
    ws.merge_range(13, 5, 13, 6, "", &hdr_gris_c)
        .map_err(|e| e.to_string())?;
    ws.merge_range(13, 7, 13, 8, "DEPARTAMENTO", &hdr_gris_c)
        .map_err(|e| e.to_string())?;
    ws.merge_range(13, 9, 13, 10, "", &hdr_gris_c)
        .map_err(|e| e.to_string())?;
    ws.merge_range(13, 11, 13, 12, "CATEGORIA", &hdr_gris_c)
        .map_err(|e| e.to_string())?;
    ws.merge_range(13, 13, 13, 14, "", &hdr_gris_c)
        .map_err(|e| e.to_string())?;

    // Fila 15 (0-indexed 14): encabezados de meses + columna P TOTAL
    ws.merge_range(14, 0, 14, 1, "PERCEPCIONES NO INTEGRADAS AL SBC", &hdr_mes_l)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(14, 2, "FUNDAMENTO", &hdr_mes_c)
        .map_err(|e| e.to_string())?;
    for (i, mes) in MESES_O.iter().enumerate() {
        ws.write_string_with_format(14, 3 + i as u16, *mes, &hdr_mes_c)
            .map_err(|e| e.to_string())?;
    }
    ws.write_string_with_format(14, 15, "TOTAL", &hdr_mes_c)
        .map_err(|e| e.to_string())?;

    // Fila 16 (0-indexed 15)
    ws.merge_range(15, 0, 15, 1, "", &celda_txt)
        .map_err(|e| e.to_string())?;
    for c in 2..=15u16 {
        ws.write_blank(15, c, &celda_num).map_err(|e| e.to_string())?;
    }

    // Filas 17..=37 (0-indexed 16..=36): renglones de captura y suma D..O en columna P.
    let sin_leyenda = omitir_leyenda || plan.is_some();
    let celda_etq = celda_txt.clone().set_text_wrap();
    let celda_fund = fmt_celda_borde("Arial", 9.0)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap();
    for r in 16..=36u32 {
        let r1 = r + 1;
        let idx_renglon = (r - 16) as usize;
        if let Some(renglon) = plan.and_then(|pl| pl.renglones.get(idx_renglon)) {
            if renglon.etiqueta.chars().count() > 38 {
                ws.set_row_height(r, 24.0).map_err(|e| e.to_string())?;
            }
            ws.merge_range(r, 0, r, 1, &renglon.etiqueta, &celda_etq)
                .map_err(|e| e.to_string())?;
            if let Some(fund) = renglon.fundamento {
                ws.write_string_with_format(r, 2, fund, &celda_fund)
                    .map_err(|e| e.to_string())?;
            } else {
                ws.write_blank(r, 2, &celda_txt).map_err(|e| e.to_string())?;
            }
            for mes_idx in 0..12usize {
                let col = 3 + mes_idx as u16;
                let monto = renglon.meses[mes_idx];
                if monto.is_zero() {
                    ws.write_blank(r, col, &celda_num).map_err(|e| e.to_string())?;
                } else {
                    ws.write_number_with_format(
                        r,
                        col,
                        monto.to_f64().unwrap_or(0.0),
                        &celda_num,
                    )
                    .map_err(|e| e.to_string())?;
                }
            }
            escribir_formula_num(
                ws,
                r,
                15,
                format!("SUM(D{r1}:O{r1})"),
                renglon.total.to_f64().unwrap_or(0.0),
                &sum_fila_fmt,
            )?;
        } else {
            if r == 19 && !sin_leyenda {
                ws.merge_range(19, 0, 21, 14, LEYENDA_HOJA_O, &leyenda_fmt)
                    .map_err(|e| e.to_string())?;
            } else if !((r == 20 || r == 21) && !sin_leyenda) {
                ws.merge_range(r, 0, r, 1, "", &celda_txt)
                    .map_err(|e| e.to_string())?;
                ws.write_blank(r, 2, &celda_txt).map_err(|e| e.to_string())?;
                for c in 3..=14u16 {
                    ws.write_blank(r, c, &celda_num).map_err(|e| e.to_string())?;
                }
            }
            escribir_formula_num(ws, r, 15, format!("SUM(D{r1}:O{r1})"), 0.0, &sum_fila_fmt)?;
        }
    }

    // Fila 38 (0-indexed 37): TOTAL
    ws.merge_range(37, 0, 37, 1, "TOTAL", &total_lbl)
        .map_err(|e| e.to_string())?;
    ws.write_blank(37, 2, &total_lbl).map_err(|e| e.to_string())?;
    for c in 3..=14u16 {
        let letra = column_number_to_name(c);
        let tot_mes = plan
            .map(|pl| pl.totales_mes[(c - 3) as usize].to_f64().unwrap_or(0.0))
            .unwrap_or(0.0);
        escribir_formula_num(
            ws,
            37,
            c,
            format!("SUM({letra}17:{letra}37)"),
            tot_mes,
            &total_num,
        )?;
    }
    let total_hoja = plan
        .map(|pl| pl.total_hoja.to_f64().unwrap_or(0.0))
        .unwrap_or(0.0);
    escribir_formula_num(ws, 37, 15, "SUM(P17:P37)", total_hoja, &sum_total_p_fmt)?;

    // Filas de espaciado, nota y pie oficial
    for r in 38..=40u32 {
        ws.merge_range(r, 0, r, 14, "", &lbl_10_l)
            .map_err(|e| e.to_string())?;
    }
    ws.merge_range(
        41,
        0,
        41,
        14,
        "NOTA: ESTA CÉDULA SE REALIZARÁ POR EL TOTAL DE TRABAJADORES QUE RECIBAN PERCEPCIONES NO INTEGRADAS AL SBC, SE DEBERAN AGREGAR LOS DOCUMENTOS QUE PERMITAN VALIDAR QUE LAS PRESTACIONES NO SON INTEGRANTES DEL S.B.C., ENTRE ELLOS LOS SIGUIENTES: CONTRATOS DE TRABAJO INDIVIDUALES Y/O COLECTIVOS, POLITICAS DE ASISTENCIA Y PUNTUALIDAD, TARJETAS DE CHECADO, POLITICAS DE FONDO DE AHORRO, POLITICAS DE COMEDOR, Y CUALQUIER OTRO DOCUMENTO QUE ACREDITE QUE ESTA EN LOS SUPUESTOS DE EXENCION ESTABLECIDOS POR LA LEY O POR LOS ACUERDOS DEL CONSEJO TECNICO.",
        &nota_fmt,
    )
    .map_err(|e| e.to_string())?;
    ws.merge_range(42, 0, 42, 14, PIE_BUZON, &pie_buzon)
        .map_err(|e| e.to_string())?;
    ws.merge_range(43, 0, 43, 12, PIE_UNIDAD, &pie_unidad)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(43, 14, CODIGO_FORMATO, &codigo_fmt)
        .map_err(|e| e.to_string())?;

    // Área de impresión incluye columna P para que la columna TOTAL no se corte.
    configurar_impresion_ioq(ws, (0, 0, 43, 15))
}

// ─── Encabezado común de las hojas Q y Q1–Q6 ─────────────────────────────────

fn escribir_encabezado_q(
    ws: &mut Worksheet,
    nombre_hoja: &str,
    meta: &ReporteFinalHeaderMeta,
    periodo: Option<(NaiveDate, NaiveDate)>,
    ejercicio: Option<i32>,
    obras_str: &str,
) -> Result<(), String> {
    let letra_fmt = fmt_base("Arial", 20.0)
        .set_bold()
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter);
    let titulo_fmt = fmt_base("Arial", 12.0)
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let obra_fmt = fmt_base("Arial", 12.0).set_align(FormatAlign::Center);
    let lbl_11 = fmt_base("Arial", 11.0);
    let lbl_11_l = fmt_base("Arial", 11.0).set_align(FormatAlign::Left);
    let val_11_b_l = fmt_base("Arial", 11.0).set_bold().set_align(FormatAlign::Left);
    let val_cal_11_b_l = fmt_base("Calibri", 11.0).set_bold().set_align(FormatAlign::Left);
    let val_cal_11_b_c = fmt_base("Calibri", 11.0)
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_num_format("0");
    let lbl_10_l = fmt_base("Arial", 10.0).set_align(FormatAlign::Left);
    let lbl_10_c = fmt_base("Arial", 10.0).set_align(FormatAlign::Center);
    let fecha_fmt = fmt_base("Arial", 10.0)
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_num_format(FORMATO_FECHA);
    let subtitulo_fmt = fmt_base("Arial", 10.0)
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);

    ws.write_string_with_format(0, 16, nombre_hoja, &letra_fmt)
        .map_err(|e| e.to_string())?;
    ws.merge_range(1, 1, 1, 16, "INSTITUTO MEXICANO DEL SEGURO SOCIAL", &titulo_fmt)
        .map_err(|e| e.to_string())?;
    ws.merge_range(2, 1, 2, 16, &texto_delegacion(meta), &titulo_fmt)
        .map_err(|e| e.to_string())?;
    ws.merge_range(3, 1, 3, 16, &texto_subdelegacion(meta), &titulo_fmt)
        .map_err(|e| e.to_string())?;
    escribir_formula_texto(ws, 4, 5, "A!D5", obras_str, &obra_fmt)?;

    ws.write_string_with_format(5, 1, "NOMBRE O RAZON SOCIAL ", &lbl_11_l)
        .map_err(|e| e.to_string())?;
    ws.merge_range(5, 2, 5, 16, "", &val_11_b_l)
        .map_err(|e| e.to_string())?;
    escribir_formula_texto(ws, 5, 2, "A!B6", meta.cliente_nombre.trim(), &val_11_b_l)?;

    ws.write_string_with_format(6, 1, "FOLIO DE CORRECCIÓN:", &lbl_11_l)
        .map_err(|e| e.to_string())?;
    ws.merge_range(6, 2, 6, 16, "", &val_11_b_l)
        .map_err(|e| e.to_string())?;
    escribir_formula_texto(ws, 6, 2, "A!B7", meta.revision_folio.trim(), &val_11_b_l)?;

    ws.write_string_with_format(7, 1, "PERIODO QUE REGULARIZA:", &lbl_11)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(7, 3, "EJERCICIO", &lbl_10_l)
        .map_err(|e| e.to_string())?;
    ws.merge_range(7, 5, 7, 6, "", &val_cal_11_b_c)
        .map_err(|e| e.to_string())?;
    if let Some(ej) = ejercicio {
        escribir_formula_num(ws, 7, 5, "A!C8", f64::from(ej), &val_cal_11_b_c)?;
    }
    ws.write_string_with_format(7, 8, "PERIODO DEL:", &lbl_10_c)
        .map_err(|e| e.to_string())?;
    ws.merge_range(7, 10, 7, 11, "", &fecha_fmt)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(7, 12, "AL:", &lbl_10_c)
        .map_err(|e| e.to_string())?;
    ws.merge_range(7, 13, 7, 14, "", &fecha_fmt)
        .map_err(|e| e.to_string())?;
    if let Some((ini, fin)) = periodo {
        escribir_formula_num(ws, 7, 10, "A!E8", serial_excel(ini), &fecha_fmt)?;
        escribir_formula_num(ws, 7, 13, "A!G8", serial_excel(fin), &fecha_fmt)?;
    }

    ws.write_string_with_format(8, 1, "REGISTRO(S) PATRONAL(ES):", &lbl_11)
        .map_err(|e| e.to_string())?;
    ws.merge_range(8, 2, 8, 16, "", &val_cal_11_b_l)
        .map_err(|e| e.to_string())?;
    escribir_formula_texto(ws, 8, 2, "A!B9", meta.rp_registro.trim(), &val_cal_11_b_l)?;

    ws.merge_range(9, 1, 9, 16, "", &lbl_11)
        .map_err(|e| e.to_string())?;
    ws.merge_range(10, 1, 10, 16, "RESUMEN DE PAGO A PERSONAS FISICAS", &subtitulo_fmt)
        .map_err(|e| e.to_string())?;

    Ok(())
}

// ─── Hoja Q: Resumen de pago a personas físicas ──────────────────────────────

fn escribir_hoja_q(
    ws: &mut Worksheet,
    meta: &ReporteFinalHeaderMeta,
    periodo: Option<(NaiveDate, NaiveDate)>,
    ejercicio: Option<i32>,
    obras_str: &str,
) -> Result<(), String> {
    let anchos: [f64; 17] = [
        11.4, 30.6, 16.1, 9.7, 8.7, 8.0, 6.9, 8.0, 7.3, 8.0, 7.4, 7.5, 10.1, 8.6, 9.6, 9.1, 8.6,
    ];
    for (c, w) in anchos.iter().enumerate() {
        ws.set_column_width(c as u16, *w).map_err(|e| e.to_string())?;
    }

    for r in 0..36u32 {
        let alto = match r + 1 {
            1 => 25.2,
            2..=5 => 15.6,
            11 | 12 | 32 | 35 => 15.0,
            13 => 13.2,
            14 => 12.0,
            19 => 36.6,
            34 => 10.8,
            _ => 14.4,
        };
        ws.set_row_height(r, alto).map_err(|e| e.to_string())?;
    }

    escribir_encabezado_q(ws, "Q", meta, periodo, ejercicio, obras_str)?;

    let hdr_importes = fmt_celda_borde("Arial", 10.0)
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let hdr_7 = fmt_celda_borde("Arial", 7.0)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap();
    let celda_grid = fmt_celda_borde("Calibri", 8.0).set_num_format(FORMATO_IMPORTE);
    let leyenda_fmt = fmt_celda_borde("Calibri", 28.0)
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let tot_lbl = fmt_celda_borde("Calibri", 11.0)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let tot_num = fmt_celda_borde("Calibri", 8.0).set_num_format(FORMATO_IMPORTE);
    let nota_8_b = fmt_base("Arial", 8.0).set_bold().set_align(FormatAlign::Left);
    let nota_8 = fmt_base("Arial", 8.0);
    let pie_buzon = fmt_pie_buzon();
    let pie_unidad = fmt_pie_unidad();
    let codigo_fmt = fmt_codigo_formato();

    ws.merge_range(12, 4, 12, 16, "IMPORTES", &hdr_importes)
        .map_err(|e| e.to_string())?;
    ws.merge_range(13, 1, 13, 3, "NOMBRE DEL RUBRO", &hdr_7)
        .map_err(|e| e.to_string())?;
    for (i, mes) in MESES_Q.iter().enumerate() {
        ws.write_string_with_format(13, 4 + i as u16, *mes, &hdr_7)
            .map_err(|e| e.to_string())?;
    }
    ws.write_string_with_format(13, 16, "TOTAL", &hdr_7)
        .map_err(|e| e.to_string())?;

    // Cuadrícula (filas 15..=31, 0-indexed 14..=30)
    for r in 14..=30u32 {
        if r == 18 {
            ws.write_blank(r, 1, &celda_grid).map_err(|e| e.to_string())?;
            ws.merge_range(18, 2, 18, 15, LEYENDA_HOJA_Q, &leyenda_fmt)
                .map_err(|e| e.to_string())?;
            ws.write_blank(r, 16, &celda_grid).map_err(|e| e.to_string())?;
        } else if r == 30 {
            ws.merge_range(30, 1, 30, 3, "", &celda_grid)
                .map_err(|e| e.to_string())?;
            for c in 4..=16u16 {
                ws.write_blank(r, c, &celda_grid).map_err(|e| e.to_string())?;
            }
        } else {
            for c in 1..=16u16 {
                ws.write_blank(r, c, &celda_grid).map_err(|e| e.to_string())?;
            }
        }
    }

    // Fila 32 (0-indexed 31): TOTALES
    ws.merge_range(31, 1, 31, 3, "TOTALES", &tot_lbl)
        .map_err(|e| e.to_string())?;
    for c in 4..=15u16 {
        let letra = column_number_to_name(c);
        escribir_formula_num(ws, 31, c, format!("SUM({letra}15:{letra}31)"), 0.0, &tot_num)?;
    }
    escribir_formula_num(ws, 31, 16, "SUM(E32:P32)", 0.0, &tot_num)?;

    // Notas y pie oficial
    ws.write_string_with_format(
        32,
        1,
        "NOTA: ESTA CÉDULA RESUME EL PAGO REALIZADO A PERSONAS FISICAS QUE NO SON CONSIDERADAS EN LA BASE DE COTIZACIÓN. LOS DATOS SE OBTIENEN DE LAS CÉDULAS ANEXAS (Q1, Q2, Q3, Q4, Q5, Q6,…)",
        &nota_8_b,
    )
    .map_err(|e| e.to_string())?;
    ws.write_string_with_format(
        33,
        1,
        "ESTA CÉDULA DEBERÁ REALIZARSE POR CADA EJERCICIO Y POR PERIODO ADICIONAL. ",
        &nota_8,
    )
    .map_err(|e| e.to_string())?;
    ws.merge_range(34, 1, 34, 16, PIE_BUZON, &pie_buzon)
        .map_err(|e| e.to_string())?;
    ws.merge_range(35, 1, 35, 13, PIE_UNIDAD, &pie_unidad)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(35, 16, CODIGO_FORMATO, &codigo_fmt)
        .map_err(|e| e.to_string())?;

    configurar_impresion_ioq(ws, (0, 1, 35, 16))
}

// ─── Hojas Q1–Q6: Detalle por rubro (una sola función compartida) ────────────

fn escribir_hoja_q_detalle(
    ws: &mut Worksheet,
    meta: &ReporteFinalHeaderMeta,
    periodo: Option<(NaiveDate, NaiveDate)>,
    ejercicio: Option<i32>,
    obras_str: &str,
    detalle: &HojaQDetalle,
) -> Result<(), String> {
    let anchos: [f64; 17] = [
        11.4, 30.6, 16.1, 9.7, 8.7, 8.0, 6.9, 8.0, 6.5, 6.3, 6.5, 7.5, 10.1, 8.6, 9.6, 9.1, 8.6,
    ];
    for (c, w) in anchos.iter().enumerate() {
        ws.set_column_width(c as u16, *w).map_err(|e| e.to_string())?;
    }

    for r in 0..37u32 {
        let alto = if r >= detalle.fila_leyenda_ini && r <= detalle.fila_leyenda_fin {
            detalle.alto_leyenda
        } else {
            match r + 1 {
                1 => 30.0,
                2..=5 => 15.6,
                11 | 12 | 33 | 36 => 15.0,
                13 => 13.2,
                14 => 12.0,
                35 => detalle.alto_fila_35,
                _ => 14.4,
            }
        };
        ws.set_row_height(r, alto).map_err(|e| e.to_string())?;
    }

    escribir_encabezado_q(ws, detalle.nombre, meta, periodo, ejercicio, obras_str)?;

    let rubro_lbl = fmt_base("Arial", 10.0)
        .set_bold()
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter);
    let rubro_val = fmt_base("Arial", 10.0)
        .set_bold()
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter);
    let hdr_importes = fmt_celda_borde("Arial", 10.0)
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let hdr_7 = fmt_celda_borde("Arial", 7.0)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap();
    let celda_grid = fmt_celda_borde("Calibri", 8.0).set_num_format(FORMATO_IMPORTE);
    let mut leyenda_fmt = fmt_celda_borde("Calibri", 28.0)
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    if detalle.leyenda_ajusta {
        leyenda_fmt = leyenda_fmt.set_text_wrap();
    }
    let tot_lbl = fmt_celda_borde("Calibri", 11.0)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter);
    let nota_8_b = fmt_base("Arial", 8.0).set_bold().set_align(FormatAlign::Left);
    let nota_8_b_wrap = nota_8_b.clone().set_text_wrap();
    let pie_buzon = fmt_pie_buzon();
    let pie_unidad = fmt_pie_unidad();
    let codigo_fmt = fmt_codigo_formato();

    ws.write_string_with_format(11, 5, "Detalle del rubro:", &rubro_lbl)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(11, 6, detalle.rubro, &rubro_val)
        .map_err(|e| e.to_string())?;

    ws.merge_range(12, 4, 12, 16, "IMPORTES", &hdr_importes)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(13, 1, "NOMBRE", &hdr_7)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(13, 2, "ACTIVIDAD", &hdr_7)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(13, 3, "RFC", &hdr_7)
        .map_err(|e| e.to_string())?;
    for (i, mes) in MESES_Q.iter().enumerate() {
        ws.write_string_with_format(13, 4 + i as u16, *mes, &hdr_7)
            .map_err(|e| e.to_string())?;
    }
    ws.write_string_with_format(13, 16, "TOTAL", &hdr_7)
        .map_err(|e| e.to_string())?;

    // Cuadrícula (filas 15..=32, 0-indexed 14..=31)
    for r in 14..=31u32 {
        if r == detalle.fila_leyenda_ini {
            ws.write_blank(r, 1, &celda_grid).map_err(|e| e.to_string())?;
            ws.merge_range(
                detalle.fila_leyenda_ini,
                2,
                detalle.fila_leyenda_fin,
                15,
                detalle.leyenda,
                &leyenda_fmt,
            )
            .map_err(|e| e.to_string())?;
            ws.write_blank(r, 16, &celda_grid).map_err(|e| e.to_string())?;
        } else if r > detalle.fila_leyenda_ini && r <= detalle.fila_leyenda_fin {
            ws.write_blank(r, 1, &celda_grid).map_err(|e| e.to_string())?;
            ws.write_blank(r, 16, &celda_grid).map_err(|e| e.to_string())?;
        } else {
            for c in 1..=16u16 {
                ws.write_blank(r, c, &celda_grid).map_err(|e| e.to_string())?;
            }
        }
    }

    // Fila 33 (0-indexed 32): TOTALES
    ws.write_string_with_format(32, 1, "TOTALES", &tot_lbl)
        .map_err(|e| e.to_string())?;
    for c in 2..=16u16 {
        ws.write_blank(32, c, &celda_grid).map_err(|e| e.to_string())?;
    }

    // Notas y pie oficial
    ws.write_string_with_format(
        33,
        1,
        "NOTA: DEBERÁ RELACIONAR EL 100% DE LAS PERSONAS FISICAS QUE INTEGRAN EL RUBRO. ESTA CÉDULA DEBERÁ REALIZARSE POR CADA EJERCICIO Y POR PERIODO ADICIONAL. ",
        &nota_8_b,
    )
    .map_err(|e| e.to_string())?;
    ws.merge_range(
        34,
        1,
        34,
        16,
        "ANEXAR: LA DOCUMENTACIÓN QUE SUSTENTE LOS PAGOS REALIZADOS A LAS PERSONAS CONTENIDAS EN ESTA CÉDULA, ENTRE ELLOS: CONTRATOS, CONSTANCIAS DE RETENCIONES, AUXILIARES CONTABLES, \nRECIBOS O COMPROBANTES FISCALES (CUANDO MENOS DE TRES MESES), Y DEMÁS INFORMACIÓN QUE CONSIDERE NECESARIA.",
        &nota_8_b_wrap,
    )
    .map_err(|e| e.to_string())?;
    ws.merge_range(35, 1, 35, 16, PIE_BUZON, &pie_buzon)
        .map_err(|e| e.to_string())?;
    ws.merge_range(36, 1, 36, 13, PIE_UNIDAD, &pie_unidad)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(36, 16, CODIGO_FORMATO, &codigo_fmt)
        .map_err(|e| e.to_string())?;

    configurar_impresion_ioq(ws, (0, 1, 36, 16))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::papel_trabajo::{LineaLiquidacion, LineaNomina, PapelTrabajo, FACTOR_INTEGRACION_MINIMO, TASA_GUARDERIAS};
    use crate::papel_trabajo_excel::{exportar, exportar_con_ioq};
    use calamine::{open_workbook, Data, Reader, Xlsx};
    use std::io::Read;

    fn fecha(a: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(a, m, d).unwrap()
    }

    fn datos_demo() -> (ReporteFinalHeaderMeta, (NaiveDate, NaiveDate), PapelTrabajo) {
        let meta = ReporteFinalHeaderMeta {
            delegacion: "JALISCO".to_string(),
            subdelegacion: "GUADALAJARA".to_string(),
            cliente_nombre: "OBRAS DEMO NORTE SA DE CV".to_string(),
            rp_registro: "Z9911223344".to_string(),
            rfc: "ODN010101000".to_string(),
            periodo_obra: "01/03/2026 AL 30/04/2026".to_string(),
            representante_legal: "REPRESENTANTE DEMO".to_string(),
            revision_folio: "0000/JAL/2026/0099".to_string(),
        };
        let periodo = (fecha(2026, 3, 1), fecha(2026, 4, 30));
        let liq = LineaLiquidacion {
            nss: "02345678901".to_string(),
            nombre: "TRABAJADOR PRUEBA".to_string(),
            rfc: "TPRU010101001".to_string(),
            curp: "TPRU010101HJC00001".to_string(),
            obra: "OBRA-JAL-01".to_string(),
            anio: 2026,
            mes: 3,
            clave: "ALTA".to_string(),
            fecha: Some(fecha(2026, 3, 1)),
            dias_cedula: 31,
            dias_obra: 31,
            sdi: 320.0,
            lic: 0.0,
            inc: 0.0,
            aus: 0.0,
            ramas: [620.0, 0.0, 0.0, 62.0, 21.0, 93.0, 31.0, 465.0, 155.0, 52.0, 99.2],
        };
        let nom = LineaNomina {
            archivo: "recibo_jal_1.xml".to_string(),
            inicio: Some(fecha(2026, 3, 1)),
            fin: Some(fecha(2026, 3, 31)),
            pago: Some(fecha(2026, 3, 31)),
            nombre: "TRABAJADOR PRUEBA".to_string(),
            nss: "02345678901".to_string(),
            salario_diario: 300.0,
            sdi: 320.0,
            sdi_propuesto: 0.0,
            propuesta: crate::propuesta_sdi::PropuestaSdi::Ninguna,
            dias_pagados: 31.0,
            dias_obra: 31.0,
            sueldo: 8000.0,
            septimo_dia: 1300.0,
            otras: 0.0,
        };
        let gps = 99.2;
        let base_pagada = gps / TASA_GUARDERIAS;
        let nomina_obra = 9300.0;
        let nomina_integrada = nomina_obra * FACTOR_INTEGRACION_MINIMO;
        let papel = PapelTrabajo {
            liquidaciones: vec![liq],
            nominas: vec![nom],
            sdi_propuesto: 0.0,
            propuesta_general: crate::propuesta_sdi::PropuestaSdi::Ninguna,
            factor_integracion: FACTOR_INTEGRACION_MINIMO,
            dias_cedula: 31,
            dias_nomina: 31.0,
            gps,
            base_pagada,
            nomina_obra,
            nomina_integrada,
            diferencia_salario: 0.0,
            base_omitida: nomina_integrada - base_pagada,
            otras_percepciones: 0.0,
            percepciones_no_integradas: Vec::new(),
            etiquetas_a: BTreeMap::new(),
            personas_h: Vec::new(),
            base_omitida_antiguedad: None,
            recibos_sin_mes: Vec::new(),
            sdi_supuesto: BTreeMap::new(),
        };
        (meta, periodo, papel)
    }

    fn texto_celda(rango: &calamine::Range<Data>, fila_1: u32, col_0: u32) -> String {
        match rango.get_value((fila_1 - 1, col_0)) {
            Some(Data::String(s)) => s.clone(),
            Some(Data::Empty) | None => String::new(),
            otro => panic!("Se esperaba texto o vacío en ({fila_1}, {col_0}), se obtuvo {otro:?}"),
        }
    }

    fn formula_celda(rango: &calamine::Range<String>, fila_1: u32, col_0: u32) -> String {
        rango
            .get_value((fila_1 - 1, col_0))
            .cloned()
            .unwrap_or_default()
    }

    fn sin_errores_en_libro(wb: &mut Xlsx<std::io::BufReader<std::fs::File>>) {
        let errores_formula = ["#REF!", "#NAME?", "#VALUE!", "#DIV/0!", "#N/A", "#NUM!", "#NULL!"];
        for nombre in wb.sheet_names().clone() {
            let val = wb.worksheet_range(&nombre).expect("Debe leer valores");
            if let (Some((r0, c0)), Some((r1, c1))) = (val.start(), val.end()) {
                for r in r0..=r1 {
                    for c in c0..=c1 {
                        if let Some(d) = val.get_value((r, c)) {
                            assert!(
                                !matches!(d, Data::Error(_)),
                                "Hoja {nombre} celda ({}, {}) tiene error {d:?}",
                                r + 1,
                                c
                            );
                        }
                    }
                }
            }
            let frm = wb.worksheet_formula(&nombre).expect("Debe leer fórmulas");
            if let (Some((r0, c0)), Some((r1, c1))) = (frm.start(), frm.end()) {
                for r in r0..=r1 {
                    for c in c0..=c1 {
                        if let Some(f) = frm.get_value((r, c)) {
                            let mayus = f.to_uppercase();
                            for err in errores_formula {
                                assert!(
                                    !mayus.contains(err),
                                    "Hoja {nombre} celda ({}, {}) contiene {err} en fórmula {f}",
                                    r + 1,
                                    c
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn detectar_hallazgos_ignora_sueldo_septimo_y_ceros() {
        let encabezados = vec![
            "Sueldo".to_string(),
            "Séptimo día".to_string(),
            "Despensa".to_string(),
            "Prima de antigüedad".to_string(),
            "Indemnización".to_string(),
        ];
        let mut montos = HashMap::new();
        montos.insert(Uuid::from_u128(1), vec![5000.0, 800.0, 0.0, 1500.0, -200.0]);
        montos.insert(Uuid::from_u128(2), vec![5000.0, 800.0, 0.0, 0.0, 200.0]);

        let h = detectar_hallazgos_ioq(&encabezados, &montos);
        assert!(h.omitir_leyenda_o());
        assert!(h.omitir_leyenda_i());
        assert_eq!(h.conceptos_hoja_o, vec!["Prima de antigüedad", "Indemnización"]);
        assert_eq!(h.conceptos_hoja_i, vec!["Prima de antigüedad", "Indemnización"]);
        assert_eq!(h.avisos().len(), 2);
    }

    #[test]
    fn detectar_hallazgos_solo_sueldo_y_septimo_no_omite_leyendas() {
        let encabezados = vec!["Sueldos y salarios".to_string(), "Septimo dia".to_string()];
        let mut montos = HashMap::new();
        montos.insert(Uuid::from_u128(10), vec![4000.0, 600.0]);

        let h = detectar_hallazgos_ioq(&encabezados, &montos);
        assert!(!h.omitir_leyenda_o());
        assert!(!h.omitir_leyenda_i());
        assert!(h.avisos().is_empty());
    }

    #[test]
    fn detectar_hallazgos_finiquito_y_separacion_en_mayusculas_sin_acentos() {
        let encabezados = vec!["finiquito de obra".to_string(), "Separación laboral".to_string()];
        let mut montos = HashMap::new();
        montos.insert(Uuid::from_u128(20), vec![100.0, 50.0]);

        let h = detectar_hallazgos_ioq(&encabezados, &montos);
        assert!(h.omitir_leyenda_i());
        assert!(h.omitir_leyenda_o());
        assert_eq!(h.conceptos_hoja_i.len(), 2);
    }

    #[test]
    fn casilla_apagada_mantiene_cinco_hojas_y_encendida_genera_catorce_en_orden() {
        let (meta, periodo, papel) = datos_demo();
        let dir = tempfile::tempdir().unwrap();

        let ruta_sin = dir.path().join("sin_ioq.xlsx");
        exportar(&ruta_sin, &meta, Some(periodo), &papel).expect("Exportación base");
        let wb_sin: Xlsx<_> = open_workbook(&ruta_sin).expect("Abrir libro sin IOQ");
        assert_eq!(wb_sin.sheet_names(), vec!["LIQUIDACIONES", "NOMINAS", "A", "G", "R"]);

        let ruta_con = std::env::var_os("IOQ_SALIDA").map_or(dir.path().to_path_buf(), std::path::PathBuf::from).join("con_ioq.xlsx");
        let limpio = HallazgosIoq::default();
        exportar_con_ioq(&ruta_con, &meta, Some(periodo), &papel, Some(&limpio))
            .expect("Exportación con IOQ");
        let mut wb: Xlsx<_> = open_workbook(&ruta_con).expect("Abrir libro con IOQ");
        assert_eq!(
            wb.sheet_names(),
            vec!["LIQUIDACIONES", "NOMINAS", "A", "G", "R", "I", "O", "Q", "Q1", "Q2", "Q3", "Q4", "Q5", "Q6"]
        );

        // Encabezados dinámicos (nada de Saltillo o Coahuila) y fórmulas hacia A con caché.
        for hoja in ["I", "O", "Q", "Q1", "Q2", "Q3", "Q4", "Q5", "Q6"] {
            let val = wb.worksheet_range(hoja).unwrap();
            let frm = wb.worksheet_formula(hoja).unwrap();
            let col_hdr = if hoja == "I" || hoja == "O" { 0 } else { 1 };
            let del = texto_celda(&val, 3, col_hdr);
            let sub = texto_celda(&val, 4, col_hdr);
            assert!(del.contains("JALISCO") && !del.contains("COAHUILA"), "Hoja {hoja}: {del}");
            assert!(sub.contains("GUADALAJARA") && !sub.contains("SALTILLO"), "Hoja {hoja}: {sub}");

            let (fila_rs, col_rs) = if hoja == "O" { (5, 2) } else if hoja == "I" { (6, 1) } else { (6, 2) };
            assert_eq!(formula_celda(&frm, fila_rs, col_rs), "A!B6", "Hoja {hoja} razón social");
            assert_eq!(texto_celda(&val, fila_rs, col_rs), "OBRAS DEMO NORTE SA DE CV");
        }

        // Verificar hoja O: Q:T vacías, P17:P37 suman D:O y P38 suma P17:P37.
        let o_val = wb.worksheet_range("O").unwrap();
        let o_frm = wb.worksheet_formula("O").unwrap();
        if let (Some((r0, _)), Some((r1, c1))) = (o_val.start(), o_val.end()) {
            for r in r0..=r1 {
                for c in 16..=c1.max(19) {
                    if let Some(d) = o_val.get_value((r, c)) {
                        assert!(matches!(d, Data::Empty), "O celda ({}, {}) no debe tener valor: {d:?}", r + 1, c);
                    }
                }
            }
        }
        for r1 in 17..=37u32 {
            assert_eq!(formula_celda(&o_frm, r1, 15), format!("SUM(D{r1}:O{r1})"));
        }
        assert_eq!(formula_celda(&o_frm, 38, 15), "SUM(P17:P37)");

        // Leyendas presentes cuando no hay percepciones distintas ni finiquitos.
        let i_val = wb.worksheet_range("I").unwrap();
        assert_eq!(texto_celda(&i_val, 23, 1), LEYENDA_HOJA_I);
        assert_eq!(texto_celda(&o_val, 20, 0), LEYENDA_HOJA_O);
        let q_val = wb.worksheet_range("Q").unwrap();
        assert_eq!(texto_celda(&q_val, 19, 2), LEYENDA_HOJA_Q);
        for d in &HOJAS_Q_DETALLE {
            let v = wb.worksheet_range(d.nombre).unwrap();
            assert_eq!(texto_celda(&v, 12, 6), d.rubro);
            assert_eq!(texto_celda(&v, d.fila_leyenda_ini + 1, 2), d.leyenda);
        }

        // Sin errores en ninguna fórmula o celda.
        sin_errores_en_libro(&mut wb);

        // Impresión horizontal, papel carta, ajuste a una página y márgenes como A/G/R.
        let archivo = std::fs::File::open(&ruta_con).unwrap();
        let mut zip = zip::ZipArchive::new(archivo).unwrap();
        let mut wb_xml = String::new();
        zip.by_name("xl/workbook.xml").unwrap().read_to_string(&mut wb_xml).unwrap();
        assert!(wb_xml.contains("_xlnm.Print_Area"));
        for idx in 6..=14 {
            let mut ws_xml = String::new();
            zip.by_name(&format!("xl/worksheets/sheet{idx}.xml"))
                .unwrap()
                .read_to_string(&mut ws_xml)
                .unwrap();
            assert!(ws_xml.contains("orientation=\"landscape\""), "sheet{idx} debe ser horizontal");
            assert!(ws_xml.contains("fitToPage=\"1\""), "sheet{idx} debe ajustar a una página");
            assert!(
                ws_xml.contains("left=\"0.35\"") && ws_xml.contains("right=\"0.35\""),
                "sheet{idx} debe usar márgenes de A/G/R"
            );
        }
    }

    #[test]
    fn omite_leyendas_en_i_y_o_segun_conceptos_de_nomina() {
        let (meta, periodo, papel) = datos_demo();
        let dir = tempfile::tempdir().unwrap();
        let ruta = dir.path().join("ioq_omitidas.xlsx");

        let encabezados = vec![
            "Sueldo".to_string(),
            "Séptimo día".to_string(),
            "Premio de asistencia".to_string(),
            "Finiquito".to_string(),
        ];
        let mut montos = HashMap::new();
        montos.insert(Uuid::from_u128(99), vec![8000.0, 1300.0, 400.0, 2500.0]);
        let hallazgos = detectar_hallazgos_ioq(&encabezados, &montos);

        exportar_con_ioq(&ruta, &meta, Some(periodo), &papel, Some(&hallazgos)).unwrap();
        let mut wb: Xlsx<_> = open_workbook(&ruta).unwrap();

        let i_val = wb.worksheet_range("I").unwrap();
        let o_val = wb.worksheet_range("O").unwrap();
        assert_eq!(texto_celda(&i_val, 23, 1), "");
        assert_eq!(texto_celda(&o_val, 20, 0), "");
        sin_errores_en_libro(&mut wb);
    }

    fn num_celda(rango: &calamine::Range<Data>, fila_1: u32, col_0: u32) -> f64 {
        match rango.get_value((fila_1 - 1, col_0)) {
            Some(Data::Float(v)) => *v,
            Some(Data::Int(v)) => *v as f64,
            otro => panic!("Se esperaba número en ({fila_1}, {col_0}), se obtuvo {otro:?}"),
        }
    }

    #[test]
    fn detectar_hallazgos_excluye_aguinaldo_y_prima_vacacional_de_o() {
        let encabezados = vec![
            "Sueldo".to_string(),
            "Aguinaldo".to_string(),
            "Prima de vacaciones a tiempo".to_string(),
            "Prima vacacional".to_string(),
            "Vacaciones a tiempo".to_string(),
            "Ajuste al neto".to_string(),
            "Aguinaldo por finiquito".to_string(),
        ];
        let mut montos = HashMap::new();
        montos.insert(
            Uuid::from_u128(55),
            vec![5000.0, 1200.0, 975.80, 300.0, 450.0, 2.16, 1500.0],
        );
        let h = detectar_hallazgos_ioq(&encabezados, &montos);
        assert_eq!(
            h.conceptos_hoja_o,
            vec!["Vacaciones a tiempo", "Ajuste al neto", "Aguinaldo por finiquito"]
        );
        assert_eq!(h.conceptos_hoja_i, vec!["Aguinaldo por finiquito"]);
        let avisos = h.avisos();
        assert!(avisos[0].contains("Hoja O llenada con:"));
        assert!(avisos[0].contains("Falta confirmar el fundamento de:"));
        assert!(!avisos[0].contains("queda en blanco"));
        assert!(avisos[1].contains("Hoja I sin leyenda"));
    }

    #[test]
    fn hoja_o_una_persona_y_varias_personas_cuadran_con_a_y_r() {
        let (meta, periodo, mut papel) = datos_demo();
        let dir = tempfile::tempdir().unwrap();

        // Una sola persona: Ajuste al neto 2.16 en marzo
        papel.percepciones_no_integradas = vec![PercepcionNoIntegrada {
            concepto: "Ajuste al neto".to_string(),
            renglon_a: 31,
            nss: "02345678901".to_string(),
            nombre: "TRABAJADOR PRUEBA".to_string(),
            anio: 2026,
            mes: 3,
            importe: Decimal::new(216, 2),
        }];
        let ruta_una = dir.path().join("o_una_persona.xlsx");
        let h_una = HallazgosIoq {
            conceptos_hoja_o: vec!["Ajuste al neto".to_string()],
            conceptos_hoja_i: Vec::new(),
        };
        exportar_con_ioq(&ruta_una, &meta, Some(periodo), &papel, Some(&h_una)).unwrap();
        let mut wb_una: Xlsx<_> = open_workbook(&ruta_una).unwrap();
        let o_val = wb_una.worksheet_range("O").unwrap();
        assert_eq!(texto_celda(&o_val, 13, 2), "TRABAJADOR PRUEBA");
        assert_eq!(texto_celda(&o_val, 13, 11), "02-34-56-7890-1");
        assert_eq!(texto_celda(&o_val, 17, 0), "AJUSTE AL NETO");
        assert_eq!(texto_celda(&o_val, 17, 2), ""); // FUNDAMENTO en blanco
        assert!((num_celda(&o_val, 17, 5) - 2.16).abs() < 0.005); // marzo = col F (5)
        assert!((num_celda(&o_val, 17, 15) - 2.16).abs() < 0.005);
        assert!((num_celda(&o_val, 38, 15) - 2.16).abs() < 0.005);
        assert!(!texto_celda(&o_val, 20, 0).contains("NO SE MANEJAN"));
        let a_val = wb_una.worksheet_range("A").unwrap();
        let r_val = wb_una.worksheet_range("R").unwrap();
        assert!((num_celda(&a_val, 31, 8) - 2.16).abs() < 0.005);
        assert!((num_celda(&r_val, 46, 8) - papel.base_omitida).abs() < 0.01);
        sin_errores_en_libro(&mut wb_una);

        // Varias personas en dos meses: tiempo extra, despensa y vacaciones
        papel.percepciones_no_integradas = vec![
            PercepcionNoIntegrada {
                concepto: "Tiempo extra doble".to_string(),
                renglon_a: 17,
                nss: "02345678901".to_string(),
                nombre: "TRABAJADOR ALFA".to_string(),
                anio: 2026,
                mes: 3,
                importe: Decimal::new(15050, 2),
            },
            PercepcionNoIntegrada {
                concepto: "Despensa".to_string(),
                renglon_a: 19,
                nss: "02345678901".to_string(),
                nombre: "TRABAJADOR ALFA".to_string(),
                anio: 2026,
                mes: 4,
                importe: Decimal::new(30000, 2),
            },
            PercepcionNoIntegrada {
                concepto: "Vacaciones a tiempo".to_string(),
                renglon_a: 22,
                nss: "09876543210".to_string(),
                nombre: "TRABAJADOR BETA".to_string(),
                anio: 2026,
                mes: 4,
                importe: Decimal::new(62075, 2),
            },
        ];
        let ruta_varios = dir.path().join("o_varios.xlsx");
        exportar_con_ioq(&ruta_varios, &meta, Some(periodo), &papel, Some(&h_una)).unwrap();
        let mut wb_v: Xlsx<_> = open_workbook(&ruta_varios).unwrap();
        let o_v = wb_v.worksheet_range("O").unwrap();
        assert_eq!(texto_celda(&o_v, 13, 2), "VARIOS TRABAJADORES");
        assert_eq!(texto_celda(&o_v, 13, 11), "");
        assert_eq!(texto_celda(&o_v, 17, 0), "DESPENSA — TRABAJADOR ALFA");
        assert_eq!(texto_celda(&o_v, 17, 2), "ART. 27 FRACC. VI LSS");
        assert_eq!(texto_celda(&o_v, 18, 0), "TIEMPO EXTRA DOBLE — TRABAJADOR ALFA");
        assert_eq!(texto_celda(&o_v, 18, 2), "ART. 27 FRACC. IX LSS");
        assert_eq!(texto_celda(&o_v, 19, 0), "VACACIONES A TIEMPO — TRABAJADOR BETA");
        assert_eq!(texto_celda(&o_v, 19, 2), "");
        assert!((num_celda(&o_v, 38, 5) - 150.50).abs() < 0.005);
        assert!((num_celda(&o_v, 38, 6) - 920.75).abs() < 0.005);
        let total_o = num_celda(&o_v, 38, 15);
        let a_v = wb_v.worksheet_range("A").unwrap();
        let mut suma_a = 0.0;
        for r1 in 17..=41u32 {
            suma_a += num_celda(&a_v, r1, 8);
        }
        suma_a += num_celda(&a_v, 43, 8);
        assert!((total_o - suma_a).abs() < 0.005, "O={total_o} != A={suma_a}");
        sin_errores_en_libro(&mut wb_v);
    }

    #[test]
    fn hoja_o_pagina_mas_de_21_renglones_y_separa_cruce_de_anio() {
        let (meta, _periodo, mut papel) = datos_demo();
        let dir = tempfile::tempdir().unwrap();

        // 25 renglones en el mismo ejercicio => O (21) y O (2) (4)
        papel.percepciones_no_integradas = (0..25)
            .map(|i| PercepcionNoIntegrada {
                concepto: format!("Bono {:02}", i + 1),
                renglon_a: 21,
                nss: "02345678901".to_string(),
                nombre: "TRABAJADOR PRUEBA".to_string(),
                anio: 2026,
                mes: 3,
                importe: Decimal::new(10000, 2),
            })
            .collect();
        let avisos = avisos_hojas_o(&papel.percepciones_no_integradas);
        assert_eq!(avisos.len(), 1);
        assert!(avisos[0].contains("O (2)") && avisos[0].contains("2,500.00"), "{avisos:?}");

        let ruta_pag = dir.path().join("o_paginada.xlsx");
        let h = HallazgosIoq::default();
        exportar_con_ioq(&ruta_pag, &meta, Some((fecha(2026, 3, 1), fecha(2026, 3, 31))), &papel, Some(&h)).unwrap();
        let mut wb_pag: Xlsx<_> = open_workbook(&ruta_pag).unwrap();
        assert!(wb_pag.sheet_names().contains(&"O".to_string()));
        assert!(wb_pag.sheet_names().contains(&"O (2)".to_string()));
        let o1 = wb_pag.worksheet_range("O").unwrap();
        let o2 = wb_pag.worksheet_range("O (2)").unwrap();
        assert!((num_celda(&o1, 38, 15) - 2100.0).abs() < 0.005);
        assert!((num_celda(&o2, 38, 15) - 400.0).abs() < 0.005);
        sin_errores_en_libro(&mut wb_pag);

        // Cruce de año: 2025 y 2026 => hojas separadas con ejercicio propio en F7
        papel.percepciones_no_integradas = vec![
            PercepcionNoIntegrada {
                concepto: "Despensa".to_string(),
                renglon_a: 19,
                nss: "02345678901".to_string(),
                nombre: "TRABAJADOR PRUEBA".to_string(),
                anio: 2025,
                mes: 12,
                importe: Decimal::new(25000, 2),
            },
            PercepcionNoIntegrada {
                concepto: "Despensa".to_string(),
                renglon_a: 19,
                nss: "02345678901".to_string(),
                nombre: "TRABAJADOR PRUEBA".to_string(),
                anio: 2026,
                mes: 1,
                importe: Decimal::new(25000, 2),
            },
        ];
        let ruta_cruce = dir.path().join("o_cruce_anio.xlsx");
        exportar_con_ioq(&ruta_cruce, &meta, Some((fecha(2025, 12, 1), fecha(2026, 1, 31))), &papel, Some(&h)).unwrap();
        let mut wb_c: Xlsx<_> = open_workbook(&ruta_cruce).unwrap();
        let o_2025 = wb_c.worksheet_range("O").unwrap();
        let o_2026 = wb_c.worksheet_range("O (2)").unwrap();
        assert_eq!(num_celda(&o_2025, 7, 5) as i32, 2025);
        assert_eq!(num_celda(&o_2026, 7, 5) as i32, 2026);
        assert!((num_celda(&o_2025, 38, 15) + num_celda(&o_2026, 38, 15) - 500.0).abs() < 0.005);
        let a_c = wb_c.worksheet_range("A").unwrap();
        assert!((num_celda(&a_c, 19, 8) - 500.0).abs() < 0.005);
        sin_errores_en_libro(&mut wb_c);
    }

    #[test]
    fn fundamento_lss_devuelve_fraccion_del_articulo_27_o_none() {
        assert_eq!(fundamento_lss(17, "Tiempo extra doble"), Some("ART. 27 FRACC. IX LSS"));
        assert_eq!(fundamento_lss(18, "Fondo de ahorro"), Some("ART. 27 FRACC. II LSS"));
        assert_eq!(fundamento_lss(19, "Vales de despensa"), Some("ART. 27 FRACC. VI LSS"));
        assert_eq!(fundamento_lss(23, "Alimentación"), Some("ART. 27 FRACC. V LSS"));
        assert_eq!(fundamento_lss(24, "Habitación"), Some("ART. 27 FRACC. V LSS"));
        assert_eq!(fundamento_lss(25, "PTU"), Some("ART. 27 FRACC. IV LSS"));
        assert_eq!(fundamento_lss(28, "Premio de asistencia"), Some("ART. 27 FRACC. VII LSS"));
        assert_eq!(fundamento_lss(29, "Premio de puntualidad"), Some("ART. 27 FRACC. VII LSS"));
        assert_eq!(fundamento_lss(44, "Ayuda de herramienta"), Some("ART. 27 FRACC. I LSS"));
        assert_eq!(fundamento_lss(19, "Uniforme de obra"), Some("ART. 27 FRACC. I LSS"));
        assert_eq!(fundamento_lss(0, "Ropa de trabajo"), Some("ART. 27 FRACC. I LSS"));

        assert_eq!(fundamento_lss(20, "Beca escolar"), None);
        assert_eq!(fundamento_lss(21, "Bono"), None);
        assert_eq!(fundamento_lss(22, "Vacaciones a tiempo"), None);
        assert_eq!(fundamento_lss(26, "Gastos culturales"), None);
        assert_eq!(fundamento_lss(27, "Día festivo"), None);
        assert_eq!(fundamento_lss(30, "Finiquito"), None);
        assert_eq!(fundamento_lss(31, "Ajuste al neto"), None);
        assert_eq!(fundamento_lss(43, "Subsidio"), None);
        assert_eq!(fundamento_lss(44, "Apoyo diverso"), None);
    }

    #[test]
    fn hoja_o_agrega_nss_solo_cuando_dos_trabajadores_comparten_nombre() {
        let items = vec![
            PercepcionNoIntegrada {
                concepto: "Despensa".to_string(),
                renglon_a: 19,
                nss: "01111111111".to_string(),
                nombre: "JUAN PEREZ DEMO".to_string(),
                anio: 2026,
                mes: 4,
                importe: Decimal::new(20000, 2),
            },
            PercepcionNoIntegrada {
                concepto: "Despensa".to_string(),
                renglon_a: 19,
                nss: "02222222222".to_string(),
                nombre: "JUAN PÉREZ DEMO".to_string(),
                anio: 2026,
                mes: 4,
                importe: Decimal::new(25000, 2),
            },
            PercepcionNoIntegrada {
                concepto: "Despensa".to_string(),
                renglon_a: 19,
                nss: "03333333333".to_string(),
                nombre: "ANA LÓPEZ DEMO".to_string(),
                anio: 2026,
                mes: 4,
                importe: Decimal::new(30000, 2),
            },
        ];
        let planes = planificar_hojas_o_con_etiquetas(&items, &BTreeMap::new());
        assert_eq!(planes.len(), 1);
        assert_eq!(planes[0].trabajador_encabezado, "VARIOS TRABAJADORES");
        let etiquetas: Vec<&str> = planes[0].renglones.iter().map(|r| r.etiqueta.as_str()).collect();
        assert_eq!(
            etiquetas,
            vec![
                "DESPENSA — ANA LÓPEZ DEMO",
                "DESPENSA — JUAN PEREZ DEMO (01-11-11-1111-1)",
                "DESPENSA — JUAN PÉREZ DEMO (02-22-22-2222-2)",
            ]
        );
    }
}
