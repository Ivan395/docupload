//! Exportación a Excel (.xlsx) del papel de trabajo de una revisión con fórmulas vivas.
//!
//! Genera un libro de cinco hojas enlazadas entre sí y con el resultado calculado en caché
//! (`Formula::new(..).set_result(..)`) para que los importes se muestren de inmediato aunque
//! el visor no recalcule:
//! 1. `LIQUIDACIONES`: cuotas prorrateadas por rama, totales por mes, resumen y base pagada (GPS ÷ 1 %).
//! 2. `NOMINAS`: recibos recortados a días en obra, SDI propuesto en una sola celda editable y
//!    conciliación con factor de integración en una sola celda editable.
//! 3. `A`: cédula oficial A (Desglose de balanza de comprobación y nóminas), enlazada a `NOMINAS`.
//! 4. `G`: cédula oficial G (C.O.P. pagadas), enlazada por mes a `LIQUIDACIONES`.
//! 5. `R`: cédula oficial R (Determinación de la base de cotización omitida), enlazada a `A` y `G`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use chrono::{Datelike, NaiveDate};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use rust_xlsxwriter::{
    utility::column_number_to_name, Color, ExcelDateTime, Format, FormatAlign, FormatBorder,
    Formula, Workbook, Worksheet,
};

use crate::db::entregables::{formatear_periodo, normalizar_delegacion};
use crate::db::prorrateo::{decimal_desde_f64, dias_efectivos, factor_prorrateo};
use crate::db::reporte_liquidaciones::ReporteFinalHeaderMeta;
use crate::papel_trabajo::{LineaLiquidacion, PapelTrabajo, RAMA_GPS, TASA_GUARDERIAS};
use crate::propuesta_sdi::PropuestaSdi;

pub(crate) const FORMATO_MONEDA: &str = "_-\"$\"* #,##0.00_-;-\"$\"* #,##0.00_-;_-\"$\"* \"-\"??_-;_-@_-";
const FORMATO_NUMERO: &str = "#,##0.00";
const FORMATO_DIAS: &str = "#,##0.##";
const FORMATO_ENTERO: &str = "#,##0";
const FORMATO_FACTOR: &str = "0.00000000";
pub(crate) const FORMATO_FECHA: &str = "dd/mm/yyyy";
pub(crate) const FORMATO_MES_LIQ: &str = "mmm-yy";
const FORMATO_MES_G: &str = "mm/yy";

/// Datos de un mes resumido en `LIQUIDACIONES` para enlazar la cédula `G`.
struct MesLiquidacion {
    anio: i32,
    mes: u32,
    /// Fila 1-based del renglón `TOTAL <MES> <AÑO>` en `LIQUIDACIONES`.
    fila_total_1: u32,
    /// Sumas por rama (11 posiciones: cf, exc_pat, exc_obr, pd_pat, pd_obr, gmp_pat, gmp_obr, rt, iv_pat, iv_obr, gps).
    ramas: [f64; 11],
}

/// Referencias de celdas clave de `LIQUIDACIONES` usadas por `NOMINAS` y `G`.
struct RefsLiquidaciones {
    /// Fila 1-based de `RESUMEN / GRAND TOTAL`.
    fila_grand_total_1: u32,
    /// Fila 1-based de la celda de base pagada (`Z{fila_base_1}`).
    fila_base_1: u32,
    meses: Vec<MesLiquidacion>,
    base_pagada: f64,
    total_dias: f64,
}

/// Referencias de celdas clave de `NOMINAS` usadas por la cédula `A`.
struct RefsNominas {
    /// Fila 1-based del total de nóminas (`TOTAL NOMINAS`).
    fila_total_1: u32,
    /// Fila 1-based de `NOMINAS` (sueldo + séptimo día) en columna J.
    fila_nomina_obra_1: u32,
    /// Fila 1-based de `NOMINA INTEGRADA` en columna J.
    fila_nomina_integrada_1: u32,
    nomina_obra: f64,
    nomina_integrada: f64,
    diferencia_salario: f64,
}

/// Referencias de celdas clave de `G` usadas por la cédula `R`.
struct RefsCedulaG {
    /// Fila 1-based de la celda `BASE` en columna H (`G!H{fila_base_1}`).
    fila_base_1: u32,
    base_pagada: f64,
}

/// Exporta el papel de trabajo completo a un archivo `.xlsx` con cinco hojas y fórmulas vivas (sin las hojas I, O y Q).
#[cfg(test)]
pub fn exportar(
    ruta: &Path,
    meta: &ReporteFinalHeaderMeta,
    periodo: Option<(NaiveDate, NaiveDate)>,
    p: &PapelTrabajo,
) -> Result<(), String> {
    exportar_con_ioq(ruta, meta, periodo, p, None)
}

/// Exporta el papel de trabajo a `.xlsx`; si `ioq` es `Some`, agrega además las hojas `I`, `O`, `Q`
/// y `Q1`–`Q6` después de `R`, omitiendo la leyenda en `I` u `O` según los hallazgos de la nómina.
pub fn exportar_con_ioq(
    ruta: &Path,
    meta: &ReporteFinalHeaderMeta,
    periodo: Option<(NaiveDate, NaiveDate)>,
    p: &PapelTrabajo,
    ioq: Option<&crate::papel_trabajo_ioq::HallazgosIoq>,
) -> Result<(), String> {
    let mut meta_norm = meta.clone();
    meta_norm.delegacion = normalizar_delegacion(&meta.delegacion, &meta.subdelegacion);

    let periodo_resuelto = resolver_periodo(periodo, &meta_norm);
    let periodo_texto = if !meta_norm.periodo_obra.trim().is_empty() {
        meta_norm.periodo_obra.trim().to_string()
    } else if let Some((ini, fin)) = periodo_resuelto {
        formatear_periodo(Some(ini), Some(fin))
    } else {
        String::new()
    };

    let obras_str = texto_obras(&p.liquidaciones);
    let ejercicio = resolver_ejercicio(periodo_resuelto, p);

    let mut workbook = Workbook::new();

    // 1. LIQUIDACIONES
    let refs_liq = {
        let ws = workbook.add_worksheet();
        ws.set_name("LIQUIDACIONES").map_err(|e| e.to_string())?;
        escribir_hoja_liquidaciones(ws, &meta_norm, &periodo_texto, p)?
    };

    // 2. NOMINAS
    let refs_nom = {
        let ws = workbook.add_worksheet();
        ws.set_name("NOMINAS").map_err(|e| e.to_string())?;
        escribir_hoja_nominas(ws, &meta_norm, &periodo_texto, p, &refs_liq)?
    };

    let mapa_a = mapa_renglones_a(p);

    // 3. A
    let total_cedula_a = {
        let ws = workbook.add_worksheet();
        ws.set_name("A").map_err(|e| e.to_string())?;
        escribir_hoja_a(
            ws,
            &meta_norm,
            periodo_resuelto,
            ejercicio,
            &obras_str,
            &refs_nom,
            &mapa_a,
            &p.etiquetas_a,
        )?
    };

    // 4. G
    let refs_g = {
        let ws = workbook.add_worksheet();
        ws.set_name("G").map_err(|e| e.to_string())?;
        escribir_hoja_g(ws, &meta_norm, periodo_resuelto, ejercicio, &obras_str, &refs_liq)?
    };

    // 5. R
    {
        let ws = workbook.add_worksheet();
        ws.set_name("R").map_err(|e| e.to_string())?;
        escribir_hoja_r(
            ws,
            &meta_norm,
            periodo_resuelto,
            ejercicio,
            total_cedula_a,
            &mapa_a,
            &p.etiquetas_a,
            &refs_g,
        )?;
    }

    // 6.. H, H (2), ... (siempre se incluyen para la muestra por antigüedad)
    crate::papel_trabajo_h::agregar_hojas_h(
        &mut workbook,
        p,
        &meta_norm,
        periodo_resuelto,
        ejercicio,
        &obras_str,
    )?;

    // I, O (y continuaciones por año/renglones), Q y Q1–Q6 (solo si la analista activó la casilla)
    if let Some(hallazgos) = ioq {
        crate::papel_trabajo_ioq::agregar_hojas_ioq(
            &mut workbook,
            &meta_norm,
            periodo_resuelto,
            ejercicio,
            &obras_str,
            hallazgos,
            &p.percepciones_no_integradas,
            &p.etiquetas_a,
        )?;
    }

    workbook.save(ruta).map_err(|e| format!("No se pudo guardar el libro Excel: {e}"))
}

// ─── Auxiliares comunes ──────────────────────────────────────────────────────

fn nombre_mes_mayus(mes: u32) -> &'static str {
    match mes {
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
        _ => "PERIODO",
    }
}

/// Formatea un NSS de 11 dígitos como `00-00-00-0000-0`; si no tiene 11 dígitos devuelve el original recortado.
pub(crate) fn formatear_nss(nss: &str) -> String {
    let digitos: String = nss.chars().filter(|c| c.is_ascii_digit()).collect();
    if digitos.len() == 11 {
        format!(
            "{}-{}-{}-{}-{}",
            &digitos[0..2],
            &digitos[2..4],
            &digitos[4..6],
            &digitos[6..10],
            &digitos[10..11]
        )
    } else {
        nss.trim().to_string()
    }
}

fn limpio_f64(v: f64) -> f64 {
    if !v.is_finite() || v.abs() < 1e-12 {
        0.0
    } else {
        v
    }
}

/// Representación limpia de un número para incrustar en una fórmula de Excel sin notación científica.
fn dec_texto(v: f64) -> String {
    let d = decimal_desde_f64(v).normalize();
    if d.is_zero() {
        "0".to_string()
    } else {
        d.to_string()
    }
}

pub(crate) fn fecha_excel(fecha: NaiveDate) -> Result<ExcelDateTime, String> {
    let anio = u16::try_from(fecha.year()).map_err(|_| format!("Año fuera de rango Excel: {}", fecha.year()))?;
    ExcelDateTime::from_ymd(anio, fecha.month() as u8, fecha.day() as u8).map_err(|e| e.to_string())
}

pub(crate) fn fecha_mes_excel(anio: i32, mes: u32) -> Option<ExcelDateTime> {
    let d = NaiveDate::from_ymd_opt(anio, mes, 1)?;
    fecha_excel(d).ok()
}

/// Serial numérico de Excel para una fecha `NaiveDate` (sistema 1900, compatible con Excel y calamine).
pub(crate) fn serial_excel(fecha: NaiveDate) -> f64 {
    let base = NaiveDate::from_ymd_opt(1899, 12, 30).unwrap();
    (fecha - base).num_days() as f64
}

pub(crate) fn escribir_formula_num(
    ws: &mut Worksheet,
    row: u32,
    col: u16,
    formula: impl Into<String>,
    resultado: f64,
    fmt: &Format,
) -> Result<(), String> {
    let val = limpio_f64(resultado);
    ws.write_formula_with_format(row, col, Formula::new(formula.into()).set_result(val.to_string()), fmt)
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) fn escribir_formula_texto(
    ws: &mut Worksheet,
    row: u32,
    col: u16,
    formula: impl Into<String>,
    resultado: &str,
    fmt: &Format,
) -> Result<(), String> {
    ws.write_formula_with_format(row, col, Formula::new(formula.into()).set_result(resultado), fmt)
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn configurar_impresion(
    ws: &mut Worksheet,
    primera_fila_repetida: u32,
    ultima_fila_repetida: u32,
    congelar_debajo_de: Option<u32>,
) -> Result<(), String> {
    ws.set_landscape();
    ws.set_paper_size(1);
    ws.set_print_fit_to_pages(1, 0);
    ws.set_repeat_rows(primera_fila_repetida, ultima_fila_repetida)
        .map_err(|e| e.to_string())?;
    if let Some(fila) = congelar_debajo_de {
        ws.set_freeze_panes(fila + 1, 0).map_err(|e| e.to_string())?;
    }
    ws.set_margins(0.35, 0.35, 0.5, 0.5, 0.25, 0.25);
    Ok(())
}

fn resolver_periodo(
    periodo: Option<(NaiveDate, NaiveDate)>,
    meta: &ReporteFinalHeaderMeta,
) -> Option<(NaiveDate, NaiveDate)> {
    if periodo.is_some() {
        return periodo;
    }
    // Intento de respaldo si el periodo viene en texto "DD/MM/YYYY AL DD/MM/YYYY".
    let partes: Vec<&str> = meta.periodo_obra.split(" AL ").collect();
    if partes.len() == 2 {
        let ini = NaiveDate::parse_from_str(partes[0].trim(), "%d/%m/%Y").ok();
        let fin = NaiveDate::parse_from_str(partes[1].trim(), "%d/%m/%Y").ok();
        if let (Some(i), Some(f)) = (ini, fin) {
            return Some((i, f));
        }
    }
    None
}

fn resolver_ejercicio(periodo: Option<(NaiveDate, NaiveDate)>, p: &PapelTrabajo) -> Option<i32> {
    if let Some((ini, _)) = periodo {
        return Some(ini.year());
    }
    if let Some(l) = p.liquidaciones.first() {
        return Some(l.anio);
    }
    p.nominas
        .iter()
        .find_map(|n| n.inicio.or(n.fin).or(n.pago).map(|d| d.year()))
}

fn texto_obras(liquidaciones: &[LineaLiquidacion]) -> String {
    let obras: BTreeSet<&str> = liquidaciones
        .iter()
        .map(|l| l.obra.trim())
        .filter(|o| !o.is_empty())
        .collect();
    if obras.is_empty() {
        String::new()
    } else {
        format!("REG. OBRA: {}", obras.into_iter().collect::<Vec<_>>().join(", "))
    }
}

pub(crate) fn fmt_titulo_institucional() -> Format {
    Format::new()
        .set_bold()
        .set_font_size(11)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
}

pub(crate) fn fmt_meta_lbl() -> Format {
    Format::new()
        .set_bold()
        .set_font_size(10)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
}

pub(crate) fn fmt_meta_val() -> Format {
    Format::new()
        .set_font_size(10)
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
}

pub(crate) fn fmt_encabezado_tabla() -> Format {
    Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(Color::RGB(0x000000))
        .set_font_color(Color::RGB(0xFFFFFF))
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap()
        .set_border(FormatBorder::Thin)
        .set_border_color(Color::RGB(0x404040))
}

fn fmt_cedula_encabezado() -> Format {
    Format::new()
        .set_bold()
        .set_font_size(9)
        .set_background_color(Color::RGB(0xE2E8F0))
        .set_font_color(Color::RGB(0x0F172A))
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap()
        .set_border(FormatBorder::Thin)
        .set_border_color(Color::RGB(0x64748B))
}

// ─── Hoja 1: LIQUIDACIONES ───────────────────────────────────────────────────

fn escribir_hoja_liquidaciones(
    ws: &mut Worksheet,
    meta: &ReporteFinalHeaderMeta,
    periodo_texto: &str,
    p: &PapelTrabajo,
) -> Result<RefsLiquidaciones, String> {
    let anchos: [f64; 29] = [
        18.0, // A: nss
        30.0, // B: nombre
        16.0, // C: rfc
        21.0, // D: curp
        14.0, // E: clave_ubicacion
        16.0, // F: registro_obras
        10.0, // G: mes
        8.0,  // H: año
        10.0, // I: clave
        12.0, // J: fecha
        8.0,  // K: dias
        12.0, // L: sdi
        8.0,  // M: lic
        8.0,  // N: inc
        8.0,  // O: aus
        13.0, // P: cf
        11.0, // Q: exc_pat
        11.0, // R: exc_obr
        12.0, // S: pd_pat
        12.0, // T: pd_obr
        12.0, // U: gmp_pat
        12.0, // V: gmp_obr
        13.0, // W: rt
        12.0, // X: iv_pat
        12.0, // Y: iv_obr
        12.0, // Z: gps
        14.0, // AA: patronal
        13.0, // AB: obrera
        14.0, // AC: subtotal
    ];
    for (c, w) in anchos.iter().enumerate() {
        ws.set_column_width(c as u16, *w).map_err(|e| e.to_string())?;
    }

    let titulo_fmt = fmt_titulo_institucional();
    let meta_lbl = fmt_meta_lbl();
    let meta_val = fmt_meta_val();
    let hdr_fmt = fmt_encabezado_tabla();

    // Encabezado oficial (filas 1..=5)
    ws.merge_range(0, 0, 0, 28, "INSTITUTO MEXICANO DEL SEGURO SOCIAL", &titulo_fmt)
        .map_err(|e| e.to_string())?;
    ws.merge_range(
        1,
        0,
        1,
        28,
        &format!(
            "ÓRGANO DE OPERACIÓN ADMINISTRATIVA DESCONCENTRADA: {}",
            meta.delegacion.trim().to_uppercase()
        ),
        &titulo_fmt,
    )
    .map_err(|e| e.to_string())?;
    ws.merge_range(
        2,
        0,
        2,
        28,
        &format!("SUBDELEGACIÓN: {}", meta.subdelegacion.trim().to_uppercase()),
        &titulo_fmt,
    )
    .map_err(|e| e.to_string())?;
    ws.merge_range(3, 0, 3, 28, "PAPEL DE TRABAJO", &titulo_fmt)
        .map_err(|e| e.to_string())?;
    ws.merge_range(4, 0, 4, 28, "LIQUIDACIONES", &titulo_fmt)
        .map_err(|e| e.to_string())?;

    // Metadatos (filas 6..=11)
    let metadatos: [(u32, u16, &str, &str); 6] = [
        (5, 6, "NOMBRE DE LA EMPRESA:", meta.cliente_nombre.trim()),
        (6, 8, "REGISTRO PATRONAL:", meta.rp_registro.trim()),
        (7, 8, "RFC:", meta.rfc.trim()),
        (8, 8, "PERIODO DE OBRA:", periodo_texto),
        (9, 6, "NOMBRE DEL PATRÓN O REPRESENTANTE LEGAL:", meta.representante_legal.trim()),
        (10, 8, "FOLIO:", meta.revision_folio.trim()),
    ];
    for (fila, col_ini, etiq, val) in metadatos {
        ws.merge_range(fila, col_ini, fila, 17, etiq, &meta_lbl)
            .map_err(|e| e.to_string())?;
        ws.merge_range(fila, 18, fila, 28, val, &meta_val)
            .map_err(|e| e.to_string())?;
    }

    // Fila 13 (índice 12): las 29 columnas exactas en el orden de la analista
    const FILA_HDR: u32 = 12;
    let encabezados: [&str; 29] = [
        "nss",
        "nombre",
        "rfc",
        "curp",
        "clave_ubicacion",
        "registro_obras",
        "mes",
        "año",
        "clave",
        "fecha",
        "dias",
        "sdi",
        "lic",
        "inc",
        "aus",
        "cf",
        "exc_pat",
        "exc_obr",
        "pd_pat",
        "pd_obr",
        "gmp_pat",
        "gmp_obr",
        "rt",
        "iv_pat",
        "iv_obr",
        "gps",
        "patronal",
        "obrera",
        "subtotal",
    ];
    ws.set_row_height(FILA_HDR, 22.0).map_err(|e| e.to_string())?;
    for (c, h) in encabezados.iter().enumerate() {
        ws.write_string_with_format(FILA_HDR, c as u16, *h, &hdr_fmt)
            .map_err(|e| e.to_string())?;
    }

    let borde = Color::RGB(0xD1D5DB);
    let txt_c = Format::new()
        .set_font_size(10)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let txt_l = Format::new()
        .set_font_size(10)
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let mes_fmt = Format::new()
        .set_font_size(10)
        .set_num_format(FORMATO_MES_LIQ)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let fecha_fmt = Format::new()
        .set_font_size(10)
        .set_num_format(FORMATO_FECHA)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let anio_fmt = Format::new()
        .set_font_size(10)
        .set_num_format("0")
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let int_c = Format::new()
        .set_font_size(10)
        .set_num_format(FORMATO_ENTERO)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let num_r = Format::new()
        .set_font_size(10)
        .set_num_format(FORMATO_DIAS)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let curr_r = Format::new()
        .set_font_size(10)
        .set_num_format(FORMATO_MONEDA)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);

    let sub_bg = Color::RGB(0xBFBFBF);
    let sub_lbl = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(sub_bg)
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_border_top(FormatBorder::Thin)
        .set_border_bottom(FormatBorder::Thin);
    let sub_mes = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(sub_bg)
        .set_num_format(FORMATO_MES_LIQ)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border_top(FormatBorder::Thin)
        .set_border_bottom(FormatBorder::Thin);
    let sub_int = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(sub_bg)
        .set_num_format(FORMATO_ENTERO)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border_top(FormatBorder::Thin)
        .set_border_bottom(FormatBorder::Thin);
    let sub_num = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(sub_bg)
        .set_num_format(FORMATO_DIAS)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border_top(FormatBorder::Thin)
        .set_border_bottom(FormatBorder::Thin);
    let sub_curr = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(sub_bg)
        .set_num_format(FORMATO_MONEDA)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border_top(FormatBorder::Thin)
        .set_border_bottom(FormatBorder::Thin);

    let gt_lbl = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(Color::RGB(0x000000))
        .set_font_color(Color::RGB(0xFFFFFF))
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let gt_int = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(Color::RGB(0x000000))
        .set_font_color(Color::RGB(0xFFFFFF))
        .set_num_format(FORMATO_ENTERO)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let gt_num = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(Color::RGB(0x000000))
        .set_font_color(Color::RGB(0xFFFFFF))
        .set_num_format(FORMATO_DIAS)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let gt_curr = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(Color::RGB(0x000000))
        .set_font_color(Color::RGB(0xFFFFFF))
        .set_num_format(FORMATO_MONEDA)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);

    // Agrupar filas por (año, mes) en orden cronológico
    let mut ordenadas: Vec<&LineaLiquidacion> = p.liquidaciones.iter().collect();
    ordenadas.sort_by(|a, b| (a.anio, a.mes, &a.nombre, a.fecha).cmp(&(b.anio, b.mes, &b.nombre, b.fecha)));

    let mut grupos: Vec<(i32, u32, Vec<&LineaLiquidacion>)> = Vec::new();
    for l in ordenadas {
        if let Some(ultimo) = grupos.last_mut().filter(|g| g.0 == l.anio && g.1 == l.mes) {
            ultimo.2.push(l);
        } else {
            grupos.push((l.anio, l.mes, vec![l]));
        }
    }

    let mut fila = FILA_HDR + 1; // fila 14 (0-indexed 13)
    let mut meses_resumen: Vec<MesLiquidacion> = Vec::new();
    // Acumuladores globales por columna K..=AC (19 columnas: 10..=28)
    let mut gran_total = [0.0f64; 19];

    for (anio, mes, filas_mes) in grupos {
        let fila_ini_mes = fila;
        let mut tot_mes = [0.0f64; 19];

        for l in filas_mes {
            let r1 = fila + 1; // 1-based para fórmulas

            ws.write_string_with_format(fila, 0, formatear_nss(&l.nss), &txt_c)
                .map_err(|e| e.to_string())?;
            ws.write_string_with_format(fila, 1, l.nombre.trim(), &txt_l)
                .map_err(|e| e.to_string())?;
            ws.write_string_with_format(fila, 2, l.rfc.trim(), &txt_c)
                .map_err(|e| e.to_string())?;
            ws.write_string_with_format(fila, 3, l.curp.trim(), &txt_c)
                .map_err(|e| e.to_string())?;
            ws.write_string_with_format(fila, 4, "", &txt_c)
                .map_err(|e| e.to_string())?;
            ws.write_string_with_format(fila, 5, l.obra.trim(), &txt_c)
                .map_err(|e| e.to_string())?;
            if let Some(dt_mes) = fecha_mes_excel(l.anio, l.mes) {
                ws.write_datetime_with_format(fila, 6, &dt_mes, &mes_fmt)
                    .map_err(|e| e.to_string())?;
            } else {
                ws.write_string_with_format(fila, 6, "", &txt_c)
                    .map_err(|e| e.to_string())?;
            }
            ws.write_number_with_format(fila, 7, f64::from(l.anio), &anio_fmt)
                .map_err(|e| e.to_string())?;
            ws.write_string_with_format(fila, 8, l.clave.trim(), &txt_c)
                .map_err(|e| e.to_string())?;
            if let Some(f) = l.fecha {
                let dt = fecha_excel(f)?;
                ws.write_datetime_with_format(fila, 9, &dt, &fecha_fmt)
                    .map_err(|e| e.to_string())?;
            } else {
                ws.write_string_with_format(fila, 9, "", &txt_c)
                    .map_err(|e| e.to_string())?;
            }

            let dias_f = f64::from(l.dias_obra);
            ws.write_number_with_format(fila, 10, dias_f, &int_c)
                .map_err(|e| e.to_string())?;
            ws.write_number_with_format(fila, 11, l.sdi, &curr_r)
                .map_err(|e| e.to_string())?;
            ws.write_number_with_format(fila, 12, l.lic, &num_r)
                .map_err(|e| e.to_string())?;
            ws.write_number_with_format(fila, 13, l.inc, &num_r)
                .map_err(|e| e.to_string())?;
            ws.write_number_with_format(fila, 14, l.aus, &num_r)
                .map_err(|e| e.to_string())?;

            tot_mes[0] += dias_f;
            tot_mes[1] += l.sdi;
            tot_mes[2] += l.lic;
            tot_mes[3] += l.inc;
            tot_mes[4] += l.aus;

            // Prorrateo real con factor_prorrateo (considerando licencias, incapacidades y ausencias)
            let factor = factor_prorrateo(true, l.dias_cedula, l.dias_obra, l.lic, l.inc, l.aus);
            let efectivos = dias_efectivos(l.dias_cedula, l.lic, l.inc, l.aus);
            let dias_num = if l.dias_cedula > 0 && l.dias_obra > 0 {
                l.dias_obra.min(efectivos)
            } else {
                0
            };

            let mut ramas_val = [0.0f64; 11];
            for (idx, orig) in l.ramas.iter().copied().enumerate() {
                let col = 15 + idx as u16;
                let val = (decimal_desde_f64(orig) * factor).to_f64().unwrap_or(0.0);
                ramas_val[idx] = val;
                tot_mes[5 + idx] += val;
                if l.dias_cedula > 0 && dias_num > 0 && orig != 0.0 {
                    let formula = format!("{}*{}/{}", dec_texto(orig), dias_num, l.dias_cedula);
                    escribir_formula_num(ws, fila, col, formula, val, &curr_r)?;
                } else {
                    ws.write_number_with_format(fila, col, 0.0, &curr_r)
                        .map_err(|e| e.to_string())?;
                }
            }

            // patronal = cf(P) + exc_pat(Q) + pd_pat(S) + gmp_pat(U) + rt(W) + iv_pat(X) + gps(Z)
            let patronal = ramas_val[0]
                + ramas_val[1]
                + ramas_val[3]
                + ramas_val[5]
                + ramas_val[7]
                + ramas_val[8]
                + ramas_val[RAMA_GPS];
            // obrera = exc_obr(R) + pd_obr(T) + gmp_obr(V) + iv_obr(Y)
            let obrera = ramas_val[2] + ramas_val[4] + ramas_val[6] + ramas_val[9];
            let subtotal = patronal + obrera;

            escribir_formula_num(
                ws,
                fila,
                26,
                format!("P{r1}+Q{r1}+S{r1}+U{r1}+W{r1}+X{r1}+Z{r1}"),
                patronal,
                &curr_r,
            )?;
            escribir_formula_num(
                ws,
                fila,
                27,
                format!("R{r1}+T{r1}+V{r1}+Y{r1}"),
                obrera,
                &curr_r,
            )?;
            escribir_formula_num(ws, fila, 28, format!("AA{r1}+AB{r1}"), subtotal, &curr_r)?;

            tot_mes[16] += patronal;
            tot_mes[17] += obrera;
            tot_mes[18] += subtotal;

            fila += 1;
        }

        // Fila subtotal del mes: TOTAL <MES> <AÑO>
        let fila_fin_mes = fila - 1;
        let ini_1 = fila_ini_mes + 1;
        let fin_1 = fila_fin_mes + 1;
        ws.write_string_with_format(fila, 0, format!("TOTAL {} {}", nombre_mes_mayus(mes), anio), &sub_lbl)
            .map_err(|e| e.to_string())?;
        for c in 1..=9u16 {
            if c == 6 {
                if let Some(dt_mes) = fecha_mes_excel(anio, mes) {
                    ws.write_datetime_with_format(fila, 6, &dt_mes, &sub_mes)
                        .map_err(|e| e.to_string())?;
                } else {
                    ws.write_string_with_format(fila, 6, "", &sub_lbl)
                        .map_err(|e| e.to_string())?;
                }
            } else {
                ws.write_string_with_format(fila, c, "", &sub_lbl)
                    .map_err(|e| e.to_string())?;
            }
        }
        for i in 0..19usize {
            let col = 10 + i as u16;
            let letra = column_number_to_name(col);
            let fmt = match col {
                10 => &sub_int,
                12..=14 => &sub_num,
                _ => &sub_curr,
            };
            escribir_formula_num(ws, fila, col, format!("SUM({letra}{ini_1}:{letra}{fin_1})"), tot_mes[i], fmt)?;
            gran_total[i] += tot_mes[i];
        }

        let mut ramas_mes = [0.0f64; 11];
        ramas_mes.copy_from_slice(&tot_mes[5..16]);
        meses_resumen.push(MesLiquidacion {
            anio,
            mes,
            fila_total_1: fila + 1,
            ramas: ramas_mes,
        });

        fila += 1;
    }

    // Fila RESUMEN / GRAND TOTAL
    let fila_gt = fila;
    let fila_gt_1 = fila_gt + 1;
    ws.write_string_with_format(fila_gt, 0, "RESUMEN / GRAND TOTAL", &gt_lbl)
        .map_err(|e| e.to_string())?;
    for c in 1..=9u16 {
        ws.write_string_with_format(fila_gt, c, "", &gt_lbl)
            .map_err(|e| e.to_string())?;
    }
    for i in 0..19usize {
        let col = 10 + i as u16;
        let fmt = match col {
            10 => &gt_int,
            12..=14 => &gt_num,
            _ => &gt_curr,
        };
        if meses_resumen.is_empty() {
            ws.write_number_with_format(fila_gt, col, 0.0, fmt)
                .map_err(|e| e.to_string())?;
        } else {
            let letra = column_number_to_name(col);
            let formula = if meses_resumen.len() <= 200 {
                let refs: Vec<String> = meses_resumen
                    .iter()
                    .map(|m| format!("{letra}{}", m.fila_total_1))
                    .collect();
                format!("SUM({})", refs.join(","))
            } else {
                let r_ini = FILA_HDR + 2;
                let r_fin = fila_gt;
                format!("SUMIF($A${r_ini}:$A${r_fin},\"TOTAL*\",{letra}{r_ini}:{letra}{r_fin})")
            };
            escribir_formula_num(ws, fila_gt, col, formula, gran_total[i], fmt)?;
        }
    }

    // Pie: tasa 0.01 y base = total gps / 0.01, más bloque de firma
    let fila_tasa = fila_gt + 4;
    let fila_base = fila_tasa + 1;
    let fila_tasa_1 = fila_tasa + 1;
    let fila_base_1 = fila_base + 1;

    let tasa_fmt = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_num_format("0%")
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let base_fmt = Format::new()
        .set_bold()
        .set_font_size(11)
        .set_background_color(Color::RGB(0xFFFF00))
        .set_num_format(FORMATO_MONEDA)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let firma_linea = Format::new().set_border_top(FormatBorder::Thin);
    let firma_txt = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);

    let base_pagada = gran_total[5 + RAMA_GPS] / TASA_GUARDERIAS;
    ws.write_number_with_format(fila_tasa, 25, TASA_GUARDERIAS, &tasa_fmt)
        .map_err(|e| e.to_string())?;
    escribir_formula_num(
        ws,
        fila_base,
        25,
        format!("Z{fila_gt_1}/Z{fila_tasa_1}"),
        base_pagada,
        &base_fmt,
    )?;

    for c in 0..=6u16 {
        ws.write_string_with_format(fila_tasa, c, "", &firma_linea)
            .map_err(|e| e.to_string())?;
    }
    ws.merge_range(
        fila_base,
        0,
        fila_base,
        6,
        &meta.representante_legal.trim().to_uppercase(),
        &firma_txt,
    )
    .map_err(|e| e.to_string())?;
    ws.merge_range(
        fila_base + 1,
        0,
        fila_base + 1,
        6,
        &format!("APODERADO LEGAL DE LA EMPRESA {}", meta.cliente_nombre.trim().to_uppercase()),
        &firma_txt,
    )
    .map_err(|e| e.to_string())?;

    let _ = ws.autofilter(FILA_HDR, 0, fila_gt, 28);
    configurar_impresion(ws, FILA_HDR, FILA_HDR, Some(FILA_HDR))?;

    Ok(RefsLiquidaciones {
        fila_grand_total_1: fila_gt_1,
        fila_base_1,
        meses: meses_resumen,
        base_pagada,
        total_dias: gran_total[0],
    })
}

// ─── Hoja 2: NOMINAS ─────────────────────────────────────────────────────────

fn escribir_hoja_nominas(
    ws: &mut Worksheet,
    meta: &ReporteFinalHeaderMeta,
    periodo_texto: &str,
    p: &PapelTrabajo,
    refs_liq: &RefsLiquidaciones,
) -> Result<RefsNominas, String> {
    let anchos: [f64; 15] = [
        36.0, // A: NOMBRE_ARCHIVO
        13.0, // B: FECHA INICIAL
        13.0, // C: FECHA FINAL
        13.0, // D: FECHA_PAGO
        30.0, // E: NOMBRE
        18.0, // F: NSS
        14.0, // G: SD_CALCULADO
        13.0, // H: SDI
        9.0,  // I: DIAS
        14.0, // J: SUELDO
        14.0, // K: SEPTIMO DIA
        18.0, // L: OTRAS PERCEPCIONES
        15.0, // M: SDI propuesto
        13.0, // N: DIF
        14.0, // O: SDI X DIF
    ];
    for (c, w) in anchos.iter().enumerate() {
        ws.set_column_width(c as u16, *w).map_err(|e| e.to_string())?;
    }

    let titulo_fmt = fmt_titulo_institucional();
    let meta_lbl = fmt_meta_lbl();
    let meta_val = fmt_meta_val();
    let hdr_fmt = fmt_encabezado_tabla();

    ws.merge_range(0, 0, 0, 14, "INSTITUTO MEXICANO DEL SEGURO SOCIAL", &titulo_fmt)
        .map_err(|e| e.to_string())?;
    ws.merge_range(
        1,
        0,
        1,
        14,
        &format!(
            "ÓRGANO DE OPERACIÓN ADMINISTRATIVA DESCONCENTRADA: {}",
            meta.delegacion.trim().to_uppercase()
        ),
        &titulo_fmt,
    )
    .map_err(|e| e.to_string())?;
    ws.merge_range(
        2,
        0,
        2,
        14,
        &format!("SUBDELEGACIÓN: {}", meta.subdelegacion.trim().to_uppercase()),
        &titulo_fmt,
    )
    .map_err(|e| e.to_string())?;
    ws.merge_range(3, 0, 3, 14, "PAPEL DE TRABAJO", &titulo_fmt)
        .map_err(|e| e.to_string())?;
    ws.merge_range(4, 0, 4, 14, "NOMINAS", &titulo_fmt)
        .map_err(|e| e.to_string())?;

    let metadatos: [(u32, &str, &str); 6] = [
        (5, "NOMBRE DE LA EMPRESA:", meta.cliente_nombre.trim()),
        (6, "REGISTRO PATRONAL:", meta.rp_registro.trim()),
        (7, "RFC:", meta.rfc.trim()),
        (8, "PERIODO DE OBRA:", periodo_texto),
        (9, "NOMBRE DEL PATRÓN O REPRESENTANTE LEGAL:", meta.representante_legal.trim()),
        (10, "FOLIO:", meta.revision_folio.trim()),
    ];
    for (fila, etiq, val) in metadatos {
        ws.merge_range(fila, 5, fila, 8, etiq, &meta_lbl)
            .map_err(|e| e.to_string())?;
        ws.merge_range(fila, 9, fila, 14, val, &meta_val)
            .map_err(|e| e.to_string())?;
    }

    // Celda única editable para el SDI propuesto: M12 (fila 11, col 12)
    let input_lbl = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_font_color(Color::RGB(0x1E3A8A))
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter);
    let input_curr = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(Color::RGB(0xDBEAFE))
        .set_font_color(Color::RGB(0x1E3A8A))
        .set_num_format(FORMATO_MONEDA)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(Color::RGB(0x1E3A8A));
    let input_factor = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(Color::RGB(0xDBEAFE))
        .set_font_color(Color::RGB(0x1E3A8A))
        .set_num_format(FORMATO_FACTOR)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(Color::RGB(0x1E3A8A));

    let etiqueta_m12 = match p.propuesta_general {
        PropuestaSdi::Aumento(_) => "AUMENTO AL SDI:",
        PropuestaSdi::Ninguna | PropuestaSdi::Fijo(_) => "SDI PROPUESTO:",
    };
    ws.write_string_with_format(11, 11, etiqueta_m12, &input_lbl)
        .map_err(|e| e.to_string())?;
    ws.write_number_with_format(11, 12, p.sdi_propuesto, &input_curr)
        .map_err(|e| e.to_string())?;

    // Fila 13 (índice 12): encabezados de tabla
    const FILA_HDR: u32 = 12;
    let encabezados: [&str; 15] = [
        "NOMBRE_ARCHIVO",
        "FECHA INICIAL",
        "FECHA FINAL",
        "FECHA_PAGO",
        "NOMBRE",
        "NSS",
        "SD_CALCULADO",
        "SDI",
        "DIAS",
        "SUELDO",
        "SEPTIMO DIA",
        "OTRAS PERCEPCIONES",
        "SDI propuesto",
        "DIF",
        "SDI X DIF",
    ];
    ws.set_row_height(FILA_HDR, 24.0).map_err(|e| e.to_string())?;
    for (c, h) in encabezados.iter().enumerate() {
        ws.write_string_with_format(FILA_HDR, c as u16, *h, &hdr_fmt)
            .map_err(|e| e.to_string())?;
    }

    let borde = Color::RGB(0xD1D5DB);
    let txt_l = Format::new()
        .set_font_size(10)
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let txt_c = Format::new()
        .set_font_size(10)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let fecha_fmt = Format::new()
        .set_font_size(10)
        .set_num_format(FORMATO_FECHA)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let dias_fmt = Format::new()
        .set_font_size(10)
        .set_num_format(FORMATO_DIAS)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let curr_r = Format::new()
        .set_font_size(10)
        .set_num_format(FORMATO_MONEDA)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);

    let mut fila = FILA_HDR + 1;
    let mut sum_dias = 0.0f64;
    let mut sum_sueldo = 0.0f64;
    let mut sum_septimo = 0.0f64;
    let mut sum_otras = 0.0f64;
    let mut sum_sdi_dif = 0.0f64;

    for n in &p.nominas {
        let r1 = fila + 1;

        ws.write_string_with_format(fila, 0, n.archivo.trim(), &txt_l)
            .map_err(|e| e.to_string())?;
        for (col, f_opt) in [(1u16, n.inicio), (2, n.fin), (3, n.pago)] {
            if let Some(f) = f_opt {
                let dt = fecha_excel(f)?;
                ws.write_datetime_with_format(fila, col, &dt, &fecha_fmt)
                    .map_err(|e| e.to_string())?;
            } else {
                ws.write_string_with_format(fila, col, "", &txt_c)
                    .map_err(|e| e.to_string())?;
            }
        }
        ws.write_string_with_format(fila, 4, n.nombre.trim(), &txt_l)
            .map_err(|e| e.to_string())?;
        ws.write_string_with_format(fila, 5, formatear_nss(&n.nss), &txt_c)
            .map_err(|e| e.to_string())?;
        ws.write_number_with_format(fila, 6, n.salario_diario, &curr_r)
            .map_err(|e| e.to_string())?;
        ws.write_number_with_format(fila, 7, n.sdi, &curr_r)
            .map_err(|e| e.to_string())?;
        ws.write_number_with_format(fila, 8, n.dias_obra, &dias_fmt)
            .map_err(|e| e.to_string())?;

        if n.dias_pagados > 0.0 && n.dias_obra < n.dias_pagados {
            escribir_formula_num(ws, fila, 9, format!("G{r1}*I{r1}"), n.sueldo, &curr_r)?;
        } else {
            ws.write_number_with_format(fila, 9, n.sueldo, &curr_r)
                .map_err(|e| e.to_string())?;
        }
        ws.write_number_with_format(fila, 10, n.septimo_dia, &curr_r)
            .map_err(|e| e.to_string())?;
        ws.write_number_with_format(fila, 11, n.otras, &curr_r)
            .map_err(|e| e.to_string())?;

        let sdi_renglon = n.sdi_propuesto;
        if n.propuesta == p.propuesta_general {
            let formula_m = match p.propuesta_general {
                PropuestaSdi::Aumento(_) => format!("IF(H{r1}>0,H{r1}+$M$12,0)"),
                PropuestaSdi::Ninguna | PropuestaSdi::Fijo(_) => "$M$12".to_string(),
            };
            escribir_formula_num(ws, fila, 12, formula_m, sdi_renglon, &curr_r)?;
        } else {
            match n.propuesta {
                PropuestaSdi::Aumento(a) => {
                    escribir_formula_num(
                        ws,
                        fila,
                        12,
                        format!("IF(H{r1}>0,H{r1}+{a},0)"),
                        sdi_renglon,
                        &curr_r,
                    )?;
                }
                PropuestaSdi::Fijo(_) | PropuestaSdi::Ninguna => {
                    ws.write_number_with_format(fila, 12, sdi_renglon, &input_curr)
                        .map_err(|e| e.to_string())?;
                }
            }
        }
        let dif = if sdi_renglon > 0.0 && n.sdi > 0.0 {
            sdi_renglon - n.sdi
        } else {
            0.0
        };
        escribir_formula_num(
            ws,
            fila,
            13,
            format!("IF(AND(M{r1}>0,H{r1}>0),M{r1}-H{r1},0)"),
            dif,
            &curr_r,
        )?;
        let sdi_x_dif = dif * n.dias_obra;
        escribir_formula_num(ws, fila, 14, format!("N{r1}*I{r1}"), sdi_x_dif, &curr_r)?;

        sum_dias += n.dias_obra;
        sum_sueldo += n.sueldo;
        sum_septimo += n.septimo_dia;
        sum_otras += n.otras;
        sum_sdi_dif += sdi_x_dif;

        fila += 1;
    }

    // Fila de totales
    let fila_tot = fila;
    let fila_tot_1 = fila_tot + 1;
    let tot_bg = Color::RGB(0x92D050);
    let tot_lbl = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(tot_bg)
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let tot_dias = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(tot_bg)
        .set_num_format(FORMATO_DIAS)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let tot_curr = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(tot_bg)
        .set_num_format(FORMATO_MONEDA)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);

    for c in 0..=14u16 {
        ws.write_string_with_format(fila_tot, c, "", &tot_lbl)
            .map_err(|e| e.to_string())?;
    }
    ws.write_string_with_format(fila_tot, 4, "TOTAL NOMINAS", &tot_lbl)
        .map_err(|e| e.to_string())?;

    if p.nominas.is_empty() {
        ws.write_number_with_format(fila_tot, 8, 0.0, &tot_dias).map_err(|e| e.to_string())?;
        ws.write_number_with_format(fila_tot, 9, 0.0, &tot_curr).map_err(|e| e.to_string())?;
        ws.write_number_with_format(fila_tot, 10, 0.0, &tot_curr).map_err(|e| e.to_string())?;
        ws.write_number_with_format(fila_tot, 11, 0.0, &tot_curr).map_err(|e| e.to_string())?;
        ws.write_number_with_format(fila_tot, 14, 0.0, &tot_curr).map_err(|e| e.to_string())?;
    } else {
        let ini_1 = FILA_HDR + 2; // 14
        let fin_1 = fila_tot; // última fila de datos (1-based)
        escribir_formula_num(ws, fila_tot, 8, format!("SUM(I{ini_1}:I{fin_1})"), sum_dias, &tot_dias)?;
        escribir_formula_num(ws, fila_tot, 9, format!("SUM(J{ini_1}:J{fin_1})"), sum_sueldo, &tot_curr)?;
        escribir_formula_num(ws, fila_tot, 10, format!("SUM(K{ini_1}:K{fin_1})"), sum_septimo, &tot_curr)?;
        escribir_formula_num(ws, fila_tot, 11, format!("SUM(L{ini_1}:L{fin_1})"), sum_otras, &tot_curr)?;
        escribir_formula_num(ws, fila_tot, 14, format!("SUM(O{ini_1}:O{fin_1})"), sum_sdi_dif, &tot_curr)?;
    }

    // Conciliación al pie (números en col J, etiquetas en col K..M)
    let r_nom = fila_tot + 2;
    let r_factor = r_nom + 1;
    let r_integrada = r_nom + 2;
    let r_liq = r_nom + 3;
    let r_dif = r_nom + 4;
    let r_omitida = r_nom + 6;
    let r_dif_diaria = r_nom + 8;
    let r_sdi_nec = r_nom + 9;

    let r_nom_1 = r_nom + 1;
    let r_factor_1 = r_factor + 1;
    let r_integrada_1 = r_integrada + 1;
    let r_liq_1 = r_liq + 1;
    let r_dif_1 = r_dif + 1;
    let r_omitida_1 = r_omitida + 1;
    let r_dif_diaria_1 = r_dif_diaria + 1;

    let conc_curr = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_num_format(FORMATO_MONEDA)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let conc_lbl = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter);
    let conc_amarillo_curr = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(Color::RGB(0xFFFF00))
        .set_num_format(FORMATO_MONEDA)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let conc_amarillo_lbl = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(Color::RGB(0xFFFF00))
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let firma_txt = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);

    let nomina_obra = sum_sueldo + sum_septimo;
    let nomina_integrada = nomina_obra * p.factor_integracion;
    let liquidacion = refs_liq.base_pagada;
    let diferencia = nomina_integrada - liquidacion;
    let base_omitida = diferencia + sum_sdi_dif;
    let dif_diaria = if refs_liq.total_dias > 0.0 {
        base_omitida / refs_liq.total_dias
    } else {
        0.0
    };
    let sdi_necesario = if refs_liq.total_dias > 0.0 {
        liquidacion / refs_liq.total_dias + dif_diaria
    } else {
        0.0
    };

    // Nóminas = Sueldo + Séptimo día
    escribir_formula_num(ws, r_nom, 9, format!("J{fila_tot_1}+K{fila_tot_1}"), nomina_obra, &conc_curr)?;
    ws.write_string_with_format(r_nom, 10, "NOMINAS", &conc_lbl)
        .map_err(|e| e.to_string())?;

    // Factor de integración: UNA celda editable (J{r_factor_1})
    ws.write_number_with_format(r_factor, 9, p.factor_integracion, &input_factor)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(r_factor, 10, "FACTOR INTEGRACION", &conc_lbl)
        .map_err(|e| e.to_string())?;

    // Nómina integrada
    escribir_formula_num(
        ws,
        r_integrada,
        9,
        format!("J{r_nom_1}*J{r_factor_1}"),
        nomina_integrada,
        &conc_curr,
    )?;
    ws.write_string_with_format(r_integrada, 10, "NOMINA INTEGRADA", &conc_lbl)
        .map_err(|e| e.to_string())?;

    // Liquidación enlazada a LIQUIDACIONES
    escribir_formula_num(
        ws,
        r_liq,
        9,
        format!("LIQUIDACIONES!$Z${}", refs_liq.fila_base_1),
        liquidacion,
        &conc_curr,
    )?;
    ws.write_string_with_format(r_liq, 10, "LIQUIDACION", &conc_lbl)
        .map_err(|e| e.to_string())?;

    // Diferencia
    escribir_formula_num(
        ws,
        r_dif,
        9,
        format!("J{r_integrada_1}-J{r_liq_1}"),
        diferencia,
        &conc_amarillo_curr,
    )?;
    ws.merge_range(r_dif, 10, r_dif, 12, "DIFERENCIA", &conc_amarillo_lbl)
        .map_err(|e| e.to_string())?;

    // Diferencia en salario (base omitida)
    escribir_formula_num(
        ws,
        r_omitida,
        9,
        format!("J{r_dif_1}+O{fila_tot_1}"),
        base_omitida,
        &conc_amarillo_curr,
    )?;
    ws.merge_range(
        r_omitida,
        10,
        r_omitida,
        12,
        "DIFERENCIA EN SALARIO (BASE OMITIDA)",
        &conc_amarillo_lbl,
    )
    .map_err(|e| e.to_string())?;

    // Diferencia diaria y salario integrado necesario
    let dias_liq_ref = format!("LIQUIDACIONES!$K${}", refs_liq.fila_grand_total_1);
    escribir_formula_num(
        ws,
        r_dif_diaria,
        9,
        format!("IF({dias_liq_ref}>0,J{r_omitida_1}/{dias_liq_ref},0)"),
        dif_diaria,
        &conc_curr,
    )?;
    ws.merge_range(r_dif_diaria, 10, r_dif_diaria, 12, "DIFERENCIA DIARIA", &conc_lbl)
        .map_err(|e| e.to_string())?;

    escribir_formula_num(
        ws,
        r_sdi_nec,
        9,
        format!("IF({dias_liq_ref}>0,J{r_liq_1}/{dias_liq_ref}+J{r_dif_diaria_1},0)"),
        sdi_necesario,
        &conc_curr,
    )?;
    ws.merge_range(
        r_sdi_nec,
        10,
        r_sdi_nec,
        12,
        "SALARIO INTEGRADO NECESARIO",
        &conc_lbl,
    )
    .map_err(|e| e.to_string())?;

    // Bloque de firma
    ws.merge_range(
        r_liq,
        1,
        r_liq,
        4,
        &meta.representante_legal.trim().to_uppercase(),
        &firma_txt,
    )
    .map_err(|e| e.to_string())?;
    ws.merge_range(r_dif, 1, r_dif, 4, "APODERADO LEGAL DE LA EMPRESA", &firma_txt)
        .map_err(|e| e.to_string())?;

    let _ = ws.autofilter(FILA_HDR, 0, fila_tot, 14);
    configurar_impresion(ws, FILA_HDR, FILA_HDR, Some(FILA_HDR))?;

    Ok(RefsNominas {
        fila_total_1: fila_tot_1,
        fila_nomina_obra_1: r_nom_1,
        fila_nomina_integrada_1: r_integrada_1,
        nomina_obra,
        nomina_integrada,
        diferencia_salario: sum_sdi_dif,
    })
}

// ─── Hoja 3: A (Cédula oficial A) ────────────────────────────────────────────

/// Suma en `Decimal` las percepciones no integradas por renglón de la hoja `A` (17..=46, sin 42).
fn mapa_renglones_a(p: &PapelTrabajo) -> BTreeMap<u32, Decimal> {
    let mut mapa = BTreeMap::new();
    for item in &p.percepciones_no_integradas {
        if (17..=46).contains(&item.renglon_a) && item.renglon_a != 42 {
            *mapa.entry(item.renglon_a).or_insert(Decimal::ZERO) += item.importe;
        }
    }
    mapa
}

fn escribir_hoja_a(
    ws: &mut Worksheet,
    meta: &ReporteFinalHeaderMeta,
    periodo: Option<(NaiveDate, NaiveDate)>,
    ejercicio: Option<i32>,
    obras_str: &str,
    refs_nom: &RefsNominas,
    mapa_a: &BTreeMap<u32, Decimal>,
    etiquetas_a: &BTreeMap<u32, String>,
) -> Result<Decimal, String> {
    let anchos: [f64; 9] = [44.0, 15.0, 14.0, 14.0, 16.0, 10.0, 10.0, 15.0, 18.0];
    for (c, w) in anchos.iter().enumerate() {
        ws.set_column_width(c as u16, *w).map_err(|e| e.to_string())?;
    }

    let titulo = fmt_titulo_institucional();
    let letra_cedula = Format::new()
        .set_bold()
        .set_font_size(14)
        .set_align(FormatAlign::Right);
    let lbl_l = Format::new().set_bold().set_font_size(9).set_align(FormatAlign::Left);
    let val_l = Format::new().set_font_size(9).set_align(FormatAlign::Left);
    let fecha_fmt = Format::new()
        .set_font_size(9)
        .set_num_format(FORMATO_FECHA)
        .set_align(FormatAlign::Center);
    let int_c = Format::new().set_font_size(9).set_num_format("0").set_align(FormatAlign::Center);
    let subtitulo = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let hdr = fmt_cedula_encabezado();

    let borde = Color::RGB(0x94A3B8);
    let concepto_fmt = Format::new()
        .set_font_size(9)
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let num_fmt = Format::new()
        .set_font_size(9)
        .set_num_format(FORMATO_NUMERO)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let tot_lbl = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(Color::RGB(0xE2E8F0))
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let tot_num = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(Color::RGB(0xE2E8F0))
        .set_num_format(FORMATO_NUMERO)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let nota_fmt = Format::new()
        .set_font_size(8)
        .set_text_wrap()
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::Top);

    ws.write_string_with_format(0, 8, "A", &letra_cedula)
        .map_err(|e| e.to_string())?;
    ws.merge_range(1, 0, 1, 8, "INSTITUTO MEXICANO DEL SEGURO SOCIAL", &titulo)
        .map_err(|e| e.to_string())?;
    ws.merge_range(
        2,
        0,
        2,
        8,
        &format!(
            "ÓRGANO DE OPERACIÓN ADMINISTRATIVA DESCONCENTRADA: {}",
            meta.delegacion.trim().to_uppercase()
        ),
        &titulo,
    )
    .map_err(|e| e.to_string())?;
    ws.merge_range(
        3,
        0,
        3,
        8,
        &format!("SUBDELEGACIÓN: {}", meta.subdelegacion.trim().to_uppercase()),
        &titulo,
    )
    .map_err(|e| e.to_string())?;
    ws.write_string_with_format(4, 3, obras_str, &lbl_l)
        .map_err(|e| e.to_string())?;

    // Metadatos (filas 6..=9)
    ws.write_string_with_format(5, 0, "NOMBRE O RAZON SOCIAL", &lbl_l)
        .map_err(|e| e.to_string())?;
    ws.merge_range(5, 1, 5, 8, meta.cliente_nombre.trim(), &val_l)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(6, 0, "FOLIO DE CORRECCIÓN:", &lbl_l)
        .map_err(|e| e.to_string())?;
    ws.merge_range(6, 1, 6, 8, meta.revision_folio.trim(), &val_l)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(7, 0, "PERIODO QUE REGULARIZA:", &lbl_l)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(7, 1, "EJERCICIO", &lbl_l)
        .map_err(|e| e.to_string())?;
    if let Some(ej) = ejercicio {
        ws.write_number_with_format(7, 2, f64::from(ej), &int_c)
            .map_err(|e| e.to_string())?;
    }
    ws.write_string_with_format(7, 3, "PERIODO DEL:", &lbl_l)
        .map_err(|e| e.to_string())?;
    if let Some((ini, fin)) = periodo {
        let dt_ini = fecha_excel(ini)?;
        let dt_fin = fecha_excel(fin)?;
        ws.write_datetime_with_format(7, 4, &dt_ini, &fecha_fmt)
            .map_err(|e| e.to_string())?;
        ws.write_string_with_format(7, 5, "AL:", &lbl_l)
            .map_err(|e| e.to_string())?;
        ws.write_datetime_with_format(7, 6, &dt_fin, &fecha_fmt)
            .map_err(|e| e.to_string())?;
    } else {
        ws.write_string_with_format(7, 5, "AL:", &lbl_l)
            .map_err(|e| e.to_string())?;
    }
    ws.write_string_with_format(8, 0, "REGISTRO(S) PATRONAL(ES):", &lbl_l)
        .map_err(|e| e.to_string())?;
    ws.merge_range(8, 1, 8, 8, meta.rp_registro.trim(), &val_l)
        .map_err(|e| e.to_string())?;

    ws.merge_range(10, 0, 10, 8, "DESGLOSE DE BALANZA DE COMPROBACIÓN Y NÓMINAS", &subtitulo)
        .map_err(|e| e.to_string())?;

    // Encabezado de tabla (filas 13..=14, 0-indexed 12..=13)
    ws.merge_range(12, 0, 13, 0, "CONCEPTO", &hdr)
        .map_err(|e| e.to_string())?;
    ws.merge_range(12, 1, 12, 7, "EXPLOSION DE INSUMOS", &hdr)
        .map_err(|e| e.to_string())?;
    ws.merge_range(12, 8, 13, 8, "AUXILIAR DE NÓMINAS TOTAL", &hdr)
        .map_err(|e| e.to_string())?;
    let sub_cols = ["GENERALES", "FABRICACIÓN", "VENTA", "ADMINISTRACIÓN", "", "", "TOTAL"];
    for (i, txt) in sub_cols.iter().enumerate() {
        ws.write_string_with_format(13, 1 + i as u16, *txt, &hdr)
            .map_err(|e| e.to_string())?;
    }

    // Renglones oficiales 15..=46 (0-indexed 14..=45)
    let conceptos: [&str; 32] = [
        "SUELDOS, AGUINALDO Y PRIMA VACAC.",       // 15
        "DIFERENCIA EN SALARIO",                   // 16
        "TIEMPO EXTRA DOBLE",                      // 17
        "FONDO DE AHORRO",                         // 18
        "DESPENSA",                                // 19
        "BECA ESCOLAR",                            // 20
        "BONOS",                                   // 21
        "VACACIONES PAGADAS",                      // 22
        "ALIMENTACION",                            // 23
        "HABITACION",                              // 24
        "PTU",                                     // 25
        "GASTOS CULTURALES Y DEPORTIVOS",          // 26
        "DIAS FESTIVOS",                           // 27
        "PREMIO DE ASISTENCIA",                    // 28
        "PREMIO DE PUNTUALIDAD",                   // 29
        "BONOS, AGUINALDO, ETC. POR FINIQUITO",    // 30
        "AJUSTE POR REDONDEO",                     // 31
        "HONORARIOS PERSONAS FISICAS",             // 32
        "HONORARIOS ASIMILABLES A SALARIOS",       // 33
        "COMISIONISTAS",                           // 34
        "MAQUILAS (PERSONAS MORALES)",             // 35
        "MAQUILAS (PERSONAS FISICAS)",             // 36
        "SERVICIOS ADMINISTRATIVOS",               // 37
        "OUTSOURCING",                             // 38
        "SUBCONTRATISTAS (PERSONAS MORALES)",      // 39
        "SUBCONTRATISTAS (PERSONAS FISICAS)",      // 40
        "EMOLUMENTOS",                             // 41
        "FACTOR INTEGRACION",                      // 42
        "ISR AJUSTADO POR SUBSIDIO",               // 43
        "",                                        // 44
        "",                                        // 45
        "",                                        // 46
    ];

    let factor_importe = refs_nom.nomina_integrada - refs_nom.nomina_obra;
    let mut total_a_dec = decimal_desde_f64(refs_nom.nomina_obra)
        + decimal_desde_f64(refs_nom.diferencia_salario)
        + decimal_desde_f64(factor_importe);

    for (idx, texto) in conceptos.iter().enumerate() {
        let fila = 14 + idx as u32;
        let r1 = fila + 1;
        let etiqueta = etiquetas_a.get(&r1).map(String::as_str).unwrap_or(*texto);
        ws.write_string_with_format(fila, 0, etiqueta, &concepto_fmt)
            .map_err(|e| e.to_string())?;

        let val_b = match r1 {
            15 => {
                escribir_formula_num(
                    ws,
                    fila,
                    1,
                    format!("NOMINAS!J{}", refs_nom.fila_nomina_obra_1),
                    refs_nom.nomina_obra,
                    &num_fmt,
                )?;
                refs_nom.nomina_obra
            }
            16 => {
                escribir_formula_num(
                    ws,
                    fila,
                    1,
                    format!("NOMINAS!O{}", refs_nom.fila_total_1),
                    refs_nom.diferencia_salario,
                    &num_fmt,
                )?;
                refs_nom.diferencia_salario
            }
            42 => {
                escribir_formula_num(
                    ws,
                    fila,
                    1,
                    format!(
                        "NOMINAS!J{}-NOMINAS!J{}",
                        refs_nom.fila_nomina_integrada_1, refs_nom.fila_nomina_obra_1
                    ),
                    factor_importe,
                    &num_fmt,
                )?;
                factor_importe
            }
            17..=46 => {
                let dec = mapa_a.get(&r1).copied().unwrap_or(Decimal::ZERO);
                total_a_dec += dec;
                let val = dec.to_f64().unwrap_or(0.0);
                ws.write_number_with_format(fila, 1, val, &num_fmt)
                    .map_err(|e| e.to_string())?;
                val
            }
            _ => {
                ws.write_number_with_format(fila, 1, 0.0, &num_fmt)
                    .map_err(|e| e.to_string())?;
                0.0
            }
        };

        for c in 2..=6u16 {
            ws.write_number_with_format(fila, c, 0.0, &num_fmt)
                .map_err(|e| e.to_string())?;
        }
        escribir_formula_num(ws, fila, 7, format!("SUM(B{r1}:G{r1})"), val_b, &num_fmt)?;
        escribir_formula_num(ws, fila, 8, format!("H{r1}"), val_b, &num_fmt)?;
    }

    let total_a = total_a_dec.to_f64().unwrap_or(0.0);

    // Fila 47 (0-indexed 46): Total
    ws.write_string_with_format(46, 0, "Total", &tot_lbl)
        .map_err(|e| e.to_string())?;
    for c in 1..=8u16 {
        let letra = column_number_to_name(c);
        let res = if c == 1 || c == 7 || c == 8 { total_a } else { 0.0 };
        escribir_formula_num(ws, 46, c, format!("SUM({letra}15:{letra}46)"), res, &tot_num)?;
    }

    // Fila 48 (0-indexed 47): Nota oficial
    ws.set_row_height(47, 42.0).map_err(|e| e.to_string())?;
    ws.merge_range(
        47,
        0,
        47,
        8,
        "NOTA: CONSIDERE TODOS LOS CONCEPTOS RELATIVOS A SUELDOS Y SALARIOS Y/O PRESTACIONES AL PERSONAL (INTEGRANTES Y NO AL SALARIO BASE DE COTIZACIÓN), ASI COMO HONORARIOS, COMISIONISTAS, MAQUILAS, SUBCONTRATISTAS, SERVICIOS ADMINISTRATIVOS, OUTSOURCING, EMOLUMENTOS, CUENTAS RELATIVAS AL PAGO DE PERSONAS FÍSICAS, ETC. ANEXAR COPIA DE LA BALANZA DE COMPROBACION QUE PERMITA IDENTIFICAR LA NATURALEZA DE LAS CUENTAS.",
        &nota_fmt,
    )
    .map_err(|e| e.to_string())?;

    configurar_impresion(ws, 12, 13, Some(13))?;
    Ok(total_a_dec)
}

// ─── Hoja 4: G (Cédula oficial G — C.O.P. Pagadas) ───────────────────────────

fn escribir_hoja_g(
    ws: &mut Worksheet,
    meta: &ReporteFinalHeaderMeta,
    periodo: Option<(NaiveDate, NaiveDate)>,
    ejercicio: Option<i32>,
    obras_str: &str,
    refs_liq: &RefsLiquidaciones,
) -> Result<RefsCedulaG, String> {
    let anchos: [f64; 12] = [12.0, 14.0, 14.0, 14.0, 14.0, 14.0, 14.0, 15.0, 15.0, 12.0, 15.0, 13.0];
    for (c, w) in anchos.iter().enumerate() {
        ws.set_column_width(c as u16, *w).map_err(|e| e.to_string())?;
    }

    let titulo = fmt_titulo_institucional();
    let letra_cedula = Format::new()
        .set_bold()
        .set_font_size(14)
        .set_align(FormatAlign::Right);
    let lbl_l = Format::new().set_bold().set_font_size(9).set_align(FormatAlign::Left);
    let val_l = Format::new().set_font_size(9).set_align(FormatAlign::Left);
    let fecha_fmt = Format::new()
        .set_font_size(9)
        .set_num_format(FORMATO_FECHA)
        .set_align(FormatAlign::Center);
    let int_c = Format::new().set_font_size(9).set_num_format("0").set_align(FormatAlign::Center);
    let subtitulo = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let hdr = fmt_cedula_encabezado();

    let borde = Color::RGB(0x94A3B8);
    let mes_fmt = Format::new()
        .set_font_size(9)
        .set_num_format(FORMATO_MES_G)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let curr_fmt = Format::new()
        .set_font_size(9)
        .set_num_format(FORMATO_MONEDA)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let tot_lbl = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(Color::RGB(0xE2E8F0))
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let tot_num = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(Color::RGB(0xE2E8F0))
        .set_num_format(FORMATO_NUMERO)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let pct_fmt = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_num_format("0.00%")
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let base_fmt = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(Color::RGB(0xFFFF00))
        .set_num_format(FORMATO_NUMERO)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let nota_fmt = Format::new()
        .set_font_size(8)
        .set_text_wrap()
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::Top);

    ws.write_string_with_format(0, 11, "G", &letra_cedula)
        .map_err(|e| e.to_string())?;
    ws.merge_range(1, 0, 1, 11, "INSTITUTO MEXICANO DEL SEGURO SOCIAL", &titulo)
        .map_err(|e| e.to_string())?;
    ws.merge_range(
        2,
        0,
        2,
        11,
        &format!(
            "ÓRGANO DE OPERACIÓN ADMINISTRATIVA DESCONCENTRADA: {}",
            meta.delegacion.trim().to_uppercase()
        ),
        &titulo,
    )
    .map_err(|e| e.to_string())?;
    ws.merge_range(
        3,
        0,
        3,
        11,
        &format!("SUBDELEGACIÓN: {}", meta.subdelegacion.trim().to_uppercase()),
        &titulo,
    )
    .map_err(|e| e.to_string())?;
    escribir_formula_texto(ws, 4, 5, "A!D5", obras_str, &lbl_l)?;

    // Metadatos enlazados a la cédula A
    ws.merge_range(5, 0, 5, 2, "NOMBRE O RAZON SOCIAL", &lbl_l)
        .map_err(|e| e.to_string())?;
    ws.merge_range(5, 3, 5, 11, "", &val_l).map_err(|e| e.to_string())?;
    escribir_formula_texto(ws, 5, 3, "A!B6", meta.cliente_nombre.trim(), &val_l)?;

    ws.merge_range(6, 0, 6, 2, "FOLIO DE CORRECCIÓN:", &lbl_l)
        .map_err(|e| e.to_string())?;
    ws.merge_range(6, 3, 6, 11, "", &val_l).map_err(|e| e.to_string())?;
    escribir_formula_texto(ws, 6, 3, "A!B7", meta.revision_folio.trim(), &val_l)?;

    ws.merge_range(7, 0, 7, 2, "PERIODO QUE REGULARIZA:", &lbl_l)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(7, 3, "EJERCICIO", &lbl_l)
        .map_err(|e| e.to_string())?;
    if let Some(ej) = ejercicio {
        escribir_formula_num(ws, 7, 4, "A!C8", f64::from(ej), &int_c)?;
    }
    ws.write_string_with_format(7, 6, "PERIODO DEL:", &lbl_l)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(7, 8, "AL:", &lbl_l)
        .map_err(|e| e.to_string())?;
    if let Some((ini, fin)) = periodo {
        escribir_formula_num(ws, 7, 7, "A!E8", serial_excel(ini), &fecha_fmt)?;
        escribir_formula_num(ws, 7, 9, "A!G8", serial_excel(fin), &fecha_fmt)?;
    }

    ws.merge_range(8, 0, 8, 2, "REGISTRO(S) PATRONAL(ES):", &lbl_l)
        .map_err(|e| e.to_string())?;
    ws.merge_range(8, 3, 8, 11, "", &val_l).map_err(|e| e.to_string())?;
    escribir_formula_texto(ws, 8, 3, "A!B9", meta.rp_registro.trim(), &val_l)?;

    ws.merge_range(10, 0, 10, 11, "C.O.P. PAGADAS.", &subtitulo)
        .map_err(|e| e.to_string())?;

    // Encabezado de tabla (filas 13..=14, 0-indexed 12..=13)
    ws.set_row_height(12, 22.0).map_err(|e| e.to_string())?;
    ws.set_row_height(13, 30.0).map_err(|e| e.to_string())?;
    ws.merge_range(12, 0, 13, 0, "MES", &hdr).map_err(|e| e.to_string())?;
    ws.merge_range(12, 1, 12, 4, "ENFERMEDADES Y MATERNIDAD", &hdr)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(13, 1, "CUOTA FIJA", &hdr)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(13, 2, "EXC 3 V S.M.G. D.F.", &hdr)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(13, 3, "PRESTACIONES EN DINERO", &hdr)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(13, 4, "GASTOS MÉDICOS", &hdr)
        .map_err(|e| e.to_string())?;
    ws.merge_range(12, 5, 13, 5, "RIESGOS DE TRABAJO", &hdr)
        .map_err(|e| e.to_string())?;
    ws.merge_range(12, 6, 13, 6, "INVALIDEZ Y VIDA", &hdr)
        .map_err(|e| e.to_string())?;
    ws.merge_range(12, 7, 13, 7, "GUARDERIAS Y PRESTACIONES SOCIALES", &hdr)
        .map_err(|e| e.to_string())?;
    ws.merge_range(12, 8, 13, 8, "TOTAL COP IMSS", &hdr)
        .map_err(|e| e.to_string())?;
    ws.merge_range(12, 9, 13, 9, "RETIRO", &hdr)
        .map_err(|e| e.to_string())?;
    ws.merge_range(12, 10, 13, 10, "CESANTÍA EN EDAD AVANZADA Y VEJEZ", &hdr)
        .map_err(|e| e.to_string())?;
    ws.merge_range(12, 11, 13, 11, "TOTAL RCV", &hdr)
        .map_err(|e| e.to_string())?;

    // Al menos 16 renglones (filas 15..=30 como el formato oficial), crece si hay más de 16 meses
    let num_filas = refs_liq.meses.len().max(16);
    let mut sum_cols = [0.0f64; 11]; // B..=L (indices 0..=10)

    for i in 0..num_filas {
        let fila = 14 + i as u32;
        let r1 = fila + 1;
        if let Some(m) = refs_liq.meses.get(i) {
            let rt = m.fila_total_1;
            if let Some(fecha_m) = NaiveDate::from_ymd_opt(m.anio, m.mes, 1) {
                escribir_formula_num(ws, fila, 0, format!("LIQUIDACIONES!G{rt}"), serial_excel(fecha_m), &mes_fmt)?;
            } else {
                ws.write_string_with_format(fila, 0, "", &mes_fmt)
                    .map_err(|e| e.to_string())?;
            }

            let cf = m.ramas[0];
            let exc = m.ramas[1] + m.ramas[2];
            let pd = m.ramas[3] + m.ramas[4];
            let gmp = m.ramas[5] + m.ramas[6];
            let rt_val = m.ramas[7];
            let iv = m.ramas[8] + m.ramas[9];
            let gps = m.ramas[RAMA_GPS];
            let cop = cf + exc + pd + gmp + rt_val + iv + gps;

            escribir_formula_num(ws, fila, 1, format!("LIQUIDACIONES!P{rt}"), cf, &curr_fmt)?;
            escribir_formula_num(
                ws,
                fila,
                2,
                format!("LIQUIDACIONES!Q{rt}+LIQUIDACIONES!R{rt}"),
                exc,
                &curr_fmt,
            )?;
            escribir_formula_num(
                ws,
                fila,
                3,
                format!("LIQUIDACIONES!S{rt}+LIQUIDACIONES!T{rt}"),
                pd,
                &curr_fmt,
            )?;
            escribir_formula_num(
                ws,
                fila,
                4,
                format!("LIQUIDACIONES!U{rt}+LIQUIDACIONES!V{rt}"),
                gmp,
                &curr_fmt,
            )?;
            escribir_formula_num(ws, fila, 5, format!("LIQUIDACIONES!W{rt}"), rt_val, &curr_fmt)?;
            escribir_formula_num(
                ws,
                fila,
                6,
                format!("LIQUIDACIONES!X{rt}+LIQUIDACIONES!Y{rt}"),
                iv,
                &curr_fmt,
            )?;
            escribir_formula_num(ws, fila, 7, format!("LIQUIDACIONES!Z{rt}"), gps, &curr_fmt)?;
            escribir_formula_num(ws, fila, 8, format!("SUM(B{r1}:H{r1})"), cop, &curr_fmt)?;
            ws.write_number_with_format(fila, 9, 0.0, &curr_fmt)
                .map_err(|e| e.to_string())?;
            ws.write_number_with_format(fila, 10, 0.0, &curr_fmt)
                .map_err(|e| e.to_string())?;
            escribir_formula_num(ws, fila, 11, format!("SUM(J{r1}:K{r1})"), 0.0, &curr_fmt)?;

            sum_cols[0] += cf;
            sum_cols[1] += exc;
            sum_cols[2] += pd;
            sum_cols[3] += gmp;
            sum_cols[4] += rt_val;
            sum_cols[5] += iv;
            sum_cols[6] += gps;
            sum_cols[7] += cop;
        } else {
            ws.write_string_with_format(fila, 0, "", &mes_fmt)
                .map_err(|e| e.to_string())?;
            for c in 1..=7u16 {
                ws.write_number_with_format(fila, c, 0.0, &curr_fmt)
                    .map_err(|e| e.to_string())?;
            }
            escribir_formula_num(ws, fila, 8, format!("SUM(B{r1}:H{r1})"), 0.0, &curr_fmt)?;
            ws.write_number_with_format(fila, 9, 0.0, &curr_fmt)
                .map_err(|e| e.to_string())?;
            ws.write_number_with_format(fila, 10, 0.0, &curr_fmt)
                .map_err(|e| e.to_string())?;
            escribir_formula_num(ws, fila, 11, format!("SUM(J{r1}:K{r1})"), 0.0, &curr_fmt)?;
        }
    }

    let fila_fin_1 = 14 + num_filas as u32; // p. ej. 30
    let fila_tot = fila_fin_1; // 0-indexed 30 -> fila 31
    let fila_fac = fila_tot + 1; // fila 32
    let fila_base = fila_tot + 2; // fila 33

    let fila_tot_1 = fila_tot + 1;
    let fila_fac_1 = fila_fac + 1;
    let fila_base_1 = fila_base + 1;

    ws.write_string_with_format(fila_tot, 0, "TOTAL C.O.P.", &tot_lbl)
        .map_err(|e| e.to_string())?;
    for c in 1..=11u16 {
        let letra = column_number_to_name(c);
        escribir_formula_num(
            ws,
            fila_tot,
            c,
            format!("SUM({letra}15:{letra}{fila_fin_1})"),
            sum_cols[(c - 1) as usize],
            &tot_num,
        )?;
    }

    let base_pagada = sum_cols[6] / TASA_GUARDERIAS;
    ws.write_string_with_format(fila_fac, 0, "FACTOR", &lbl_l)
        .map_err(|e| e.to_string())?;
    ws.write_number_with_format(fila_fac, 7, TASA_GUARDERIAS, &pct_fmt)
        .map_err(|e| e.to_string())?;

    ws.write_string_with_format(fila_base, 0, "BASE", &lbl_l)
        .map_err(|e| e.to_string())?;
    escribir_formula_num(
        ws,
        fila_base,
        7,
        format!("H{fila_tot_1}/H{fila_fac_1}"),
        base_pagada,
        &base_fmt,
    )?;

    ws.set_row_height(fila_base + 1, 30.0).map_err(|e| e.to_string())?;
    ws.merge_range(
        fila_base + 1,
        0,
        fila_base + 1,
        11,
        "NOTA: PARA DETERMINAR LA BASE DE COTIZACION, DIVIDA EL TOTAL C.O.P. DE LA RAMA DE SEGURO DE GUARDERIAS ENTRE EL FACTOR DEL 1%. ASIMISMO, ANEXAR COPIA DEL RESUMEN DE LIQUIDACIÓN Y COMPROBANTE DE PAGO MENSUAL Y BIMESTRAL DEBIDAMENTE SELLADOS (POR EJERCICIO).",
        &nota_fmt,
    )
    .map_err(|e| e.to_string())?;
    ws.write_string_with_format(fila_base + 3, 11, "DIR_CORRECCION_05", &val_l)
        .map_err(|e| e.to_string())?;

    configurar_impresion(ws, 12, 13, Some(13))?;

    Ok(RefsCedulaG { fila_base_1, base_pagada })
}

// ─── Hoja 5: R (Cédula oficial R — Determinación de la base omitida) ─────────

fn escribir_hoja_r(
    ws: &mut Worksheet,
    meta: &ReporteFinalHeaderMeta,
    periodo: Option<(NaiveDate, NaiveDate)>,
    ejercicio: Option<i32>,
    total_cedula_a: Decimal,
    mapa_a: &BTreeMap<u32, Decimal>,
    etiquetas_a: &BTreeMap<u32, String>,
    refs_g: &RefsCedulaG,
) -> Result<(), String> {
    let anchos: [f64; 9] = [3.0, 3.0, 42.0, 14.0, 12.0, 14.0, 14.0, 16.0, 16.0];
    for (c, w) in anchos.iter().enumerate() {
        ws.set_column_width(c as u16, *w).map_err(|e| e.to_string())?;
    }

    let titulo = fmt_titulo_institucional();
    let letra_cedula = Format::new()
        .set_bold()
        .set_font_size(14)
        .set_align(FormatAlign::Right);
    let lbl_l = Format::new().set_bold().set_font_size(9).set_align(FormatAlign::Left);
    let val_l = Format::new().set_font_size(9).set_align(FormatAlign::Left);
    let fecha_fmt = Format::new()
        .set_font_size(9)
        .set_num_format(FORMATO_FECHA)
        .set_align(FormatAlign::Center);
    let int_c = Format::new().set_font_size(9).set_num_format("0").set_align(FormatAlign::Center);
    let subtitulo = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let hdr = fmt_cedula_encabezado();

    let borde = Color::RGB(0x94A3B8);
    let concepto_fmt = Format::new()
        .set_font_size(9)
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap()
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let concepto_bold = Format::new()
        .set_bold()
        .set_font_size(9)
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let num_fmt = Format::new()
        .set_font_size(9)
        .set_num_format(FORMATO_NUMERO)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let num_bold = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_num_format(FORMATO_NUMERO)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let omitida_fmt = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(Color::RGB(0xFFFF00))
        .set_num_format(FORMATO_NUMERO)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let firma_txt = Format::new()
        .set_bold()
        .set_font_size(9)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);

    ws.write_string_with_format(0, 8, "R", &letra_cedula)
        .map_err(|e| e.to_string())?;
    ws.merge_range(1, 2, 1, 8, "INSTITUTO MEXICANO DEL SEGURO SOCIAL", &titulo)
        .map_err(|e| e.to_string())?;
    ws.merge_range(
        2,
        2,
        2,
        8,
        &format!(
            "ÓRGANO DE OPERACIÓN ADMINISTRATIVA DESCONCENTRADA: {}",
            meta.delegacion.trim().to_uppercase()
        ),
        &titulo,
    )
    .map_err(|e| e.to_string())?;
    ws.merge_range(
        3,
        2,
        3,
        8,
        &format!("SUBDELEGACIÓN: {}", meta.subdelegacion.trim().to_uppercase()),
        &titulo,
    )
    .map_err(|e| e.to_string())?;

    // Metadatos enlazados a la cédula A
    ws.write_string_with_format(5, 2, "NOMBRE O RAZON SOCIAL", &lbl_l)
        .map_err(|e| e.to_string())?;
    ws.merge_range(5, 3, 5, 8, "", &val_l).map_err(|e| e.to_string())?;
    escribir_formula_texto(ws, 5, 3, "A!B6", meta.cliente_nombre.trim(), &val_l)?;

    ws.write_string_with_format(6, 2, "FOLIO DE CORRECCIÓN:", &lbl_l)
        .map_err(|e| e.to_string())?;
    ws.merge_range(6, 3, 6, 8, "", &val_l).map_err(|e| e.to_string())?;
    escribir_formula_texto(ws, 6, 3, "A!B7", meta.revision_folio.trim(), &val_l)?;

    ws.write_string_with_format(7, 2, "PERIODO QUE REGULARIZA:", &lbl_l)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(7, 3, "EJERCICIO", &lbl_l)
        .map_err(|e| e.to_string())?;
    if let Some(ej) = ejercicio {
        escribir_formula_num(ws, 7, 4, "A!C8", f64::from(ej), &int_c)?;
    }
    ws.write_string_with_format(7, 5, "PERIODO DEL:", &lbl_l)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(7, 7, "AL:", &lbl_l)
        .map_err(|e| e.to_string())?;
    if let Some((ini, fin)) = periodo {
        escribir_formula_num(ws, 7, 6, "A!E8", serial_excel(ini), &fecha_fmt)?;
        escribir_formula_num(ws, 7, 8, "A!G8", serial_excel(fin), &fecha_fmt)?;
    }

    ws.write_string_with_format(8, 2, "REGISTRO(S) PATRONAL(ES):", &lbl_l)
        .map_err(|e| e.to_string())?;
    ws.merge_range(8, 3, 8, 8, "", &val_l).map_err(|e| e.to_string())?;
    escribir_formula_texto(ws, 8, 3, "A!B9", meta.rp_registro.trim(), &val_l)?;

    ws.merge_range(10, 2, 10, 8, "DETERMINACION DE LA BASE DE COTIZACIÓN OMITIDA", &subtitulo)
        .map_err(|e| e.to_string())?;

    // Encabezado de tabla (fila 12, 0-indexed 11)
    ws.merge_range(11, 2, 11, 6, "CONCEPTO", &hdr)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(11, 7, "IMPORTE", &hdr)
        .map_err(|e| e.to_string())?;
    ws.merge_range(11, 8, 13, 8, "IMPORTE", &hdr)
        .map_err(|e| e.to_string())?;

    // Filas 13..=15: Base mayor
    let total_a_f64 = total_cedula_a.to_f64().unwrap_or(0.0);
    let base_mayor_dec = total_cedula_a.max(Decimal::ZERO);
    let base_mayor_f64 = base_mayor_dec.to_f64().unwrap_or(0.0);

    ws.merge_range(
        12,
        2,
        12,
        6,
        "SUELDOS Y SALARIOS REGISTRADOS EN BALANZA DE COMPROBACIÓN O AUXILIAR DE NÓMINA",
        &concepto_fmt,
    )
    .map_err(|e| e.to_string())?;
    escribir_formula_num(ws, 12, 7, "A!I47", total_a_f64, &num_fmt)?;

    ws.merge_range(
        13,
        2,
        13,
        6,
        "SUELDOS Y SALARIOS MANIFESTADOS EN LA DECLARACIÓN ANUAL DE ISR",
        &concepto_fmt,
    )
    .map_err(|e| e.to_string())?;
    ws.write_number_with_format(13, 7, 0.0, &num_fmt)
        .map_err(|e| e.to_string())?;

    ws.merge_range(14, 2, 14, 7, "BASE MAYOR", &concepto_bold)
        .map_err(|e| e.to_string())?;
    escribir_formula_num(ws, 14, 8, "IF(H14>H13,H14,H13)", base_mayor_f64, &num_bold)?;

    // Filas 17..=18: MAS
    ws.merge_range(16, 2, 16, 7, "MAS", &concepto_bold)
        .map_err(|e| e.to_string())?;
    escribir_formula_num(ws, 16, 8, "H18", 0.0, &num_fmt)?;

    ws.merge_range(
        17,
        2,
        17,
        6,
        "VARIABLES DEL 6o. BIMESTRE DEL EJERCICIO INMEDIATO ANTERIOR",
        &concepto_fmt,
    )
    .map_err(|e| e.to_string())?;
    ws.write_number_with_format(17, 7, 0.0, &num_fmt)
        .map_err(|e| e.to_string())?;

    // Filas 22..=40: MENOS
    ws.merge_range(
        22,
        2,
        22,
        6,
        "VARIABLES DEL 6o. BIMESTRE DEL EJERCICIO O DEL ULTIMO BIMESTRE DEL PERIODO ADICIONAL",
        &concepto_fmt,
    )
    .map_err(|e| e.to_string())?;
    ws.write_number_with_format(22, 7, 0.0, &num_fmt)
        .map_err(|e| e.to_string())?;

    let menos_enlaces: [(u32, &str, &str, u32); 17] = [
        (23, "TIEMPO EXTRA DOBLE", "A!I17", 17),
        (24, "FONDO DE AHORRO", "A!I18", 18),
        (25, "DESPENSA", "A!I19", 19),
        (26, "BECA ESCOLAR", "A!I20", 20),
        (27, "BONOS", "A!I21", 21),
        (28, "VACACIONES PAGADAS", "A!I22", 22),
        (29, "ALIMENTACION", "A!I23", 23),
        (30, "HABITACION", "A!I24", 24),
        (31, "PTU", "A!I25", 25),
        (32, "GASTOS CULTURALES Y DEPORTIVOS", "A!I26", 26),
        (33, "DIAS FESTIVOS", "A!I27", 27),
        (34, "PREMIO DE ASISTENCIA", "A!I28", 28),
        (35, "PREMIO DE PUNTUALIDAD", "A!I29", 29),
        (36, "BONOS, AGUINALDO, ETC. POR FINIQUITO", "A!I30", 30),
        (37, "AJUSTE POR REDONDEO", "A!I31", 31),
        (38, "ISR AJUSTADO POR SUBSIDIO", "A!I43", 43),
        (39, "HONORARIOS ASIMILABLES A SALARIOS", "A!I33", 33),
    ];
    let mut total_menos_dec = Decimal::ZERO;
    for (fila, etiq, ref_a, r_a) in menos_enlaces {
        let etiqueta = etiquetas_a.get(&r_a).map(String::as_str).unwrap_or(etiq);
        let val_dec = mapa_a.get(&r_a).copied().unwrap_or(Decimal::ZERO);
        total_menos_dec += val_dec;
        ws.merge_range(fila, 2, fila, 6, etiqueta, &concepto_fmt)
            .map_err(|e| e.to_string())?;
        escribir_formula_num(ws, fila, 7, ref_a, val_dec.to_f64().unwrap_or(0.0), &num_fmt)?;
    }

    // Renglones adicionales 44, 45 y 46 de la hoja A (conceptos no reconocidos con renglón propio).
    let extras: Vec<u32> = [44u32, 45, 46]
        .into_iter()
        .filter(|r| etiquetas_a.contains_key(r) || mapa_a.get(r).is_some_and(|v| !v.is_zero()))
        .collect();
    for (idx, r_a) in extras.iter().copied().enumerate() {
        let fila = 40 + idx as u32;
        let etiqueta = etiquetas_a
            .get(&r_a)
            .map(String::as_str)
            .unwrap_or("OTRAS PERCEPCIONES");
        let val_dec = mapa_a.get(&r_a).copied().unwrap_or(Decimal::ZERO);
        total_menos_dec += val_dec;
        ws.merge_range(fila, 2, fila, 6, etiqueta, &concepto_fmt)
            .map_err(|e| e.to_string())?;
        escribir_formula_num(
            ws,
            fila,
            7,
            format!("A!I{r_a}"),
            val_dec.to_f64().unwrap_or(0.0),
            &num_fmt,
        )?;
    }

    let desp = extras.len() as u32;
    let fin_menos_1 = 40 + desp;

    ws.merge_range(21, 2, 21, 7, "MENOS", &concepto_bold)
        .map_err(|e| e.to_string())?;
    escribir_formula_num(
        ws,
        21,
        8,
        format!("SUM(H23:H{fin_menos_1})"),
        total_menos_dec.to_f64().unwrap_or(0.0),
        &num_fmt,
    )?;

    let base_auto_dec = base_mayor_dec - total_menos_dec;
    let base_omitida_dec = base_auto_dec - decimal_desde_f64(refs_g.base_pagada);
    let base_auto = base_auto_dec.to_f64().unwrap_or(0.0);
    let base_omitida = base_omitida_dec.to_f64().unwrap_or(0.0);

    let r_auto = 41 + desp;
    let r_pag = 43 + desp;
    let r_omi = 45 + desp;
    let r_det_hdr = 47 + desp;
    let r_det_val = 48 + desp;
    let r_auto_1 = r_auto + 1;
    let r_pag_1 = r_pag + 1;
    let r_omi_1 = r_omi + 1;
    let r_det_val_1 = r_det_val + 1;

    // Fila 42 (+desp): BASE DE COTIZACION AUTODETERMINADA
    ws.merge_range(r_auto, 2, r_auto, 7, "IGUAL A: BASE DE COTIZACION AUTODETERMINADA", &concepto_bold)
        .map_err(|e| e.to_string())?;
    escribir_formula_num(ws, r_auto, 8, "I15+I17-I22", base_auto, &num_bold)?;

    // Fila 44 (+desp): MENOS: BASE DE COTIZACION PAGADA
    ws.merge_range(r_pag, 2, r_pag, 7, "MENOS: BASE DE COTIZACION PAGADA", &concepto_bold)
        .map_err(|e| e.to_string())?;
    escribir_formula_num(
        ws,
        r_pag,
        8,
        format!("G!H{}", refs_g.fila_base_1),
        refs_g.base_pagada,
        &num_bold,
    )?;

    // Fila 46 (+desp): IGUAL A: BASE DE COTIZACION OMITIDA
    ws.merge_range(r_omi, 2, r_omi, 7, "IGUAL A: BASE DE COTIZACION OMITIDA", &concepto_bold)
        .map_err(|e| e.to_string())?;
    escribir_formula_num(
        ws,
        r_omi,
        8,
        format!("I{r_auto_1}-I{r_pag_1}"),
        base_omitida,
        &omitida_fmt,
    )?;

    // Filas 48..=49 (+desp): Conceptos que integran la base omitida
    ws.merge_range(
        r_det_hdr,
        2,
        r_det_hdr,
        6,
        "CONCEPTOS QUE INTEGRAN LA BASE DE COTIZACIÓN OMITIDA:",
        &concepto_bold,
    )
    .map_err(|e| e.to_string())?;
    ws.write_string_with_format(r_det_hdr, 7, "IMPORTE", &hdr)
        .map_err(|e| e.to_string())?;
    escribir_formula_num(ws, r_det_hdr, 8, format!("H{r_det_val_1}"), base_omitida, &num_bold)?;

    ws.merge_range(
        r_det_val,
        2,
        r_det_val,
        6,
        "SE DETERMINO LA DIFERENCIA DEL SALARIO PAGADO DIFERENTE",
        &concepto_fmt,
    )
    .map_err(|e| e.to_string())?;
    escribir_formula_num(ws, r_det_val, 7, format!("I{r_omi_1}"), base_omitida, &num_fmt)?;

    // Filas 53..=56 (+desp): Nota, firma y pie oficial
    ws.merge_range(
        52 + desp,
        2,
        52 + desp,
        5,
        "ANEXAR COPIA DE LA DECLARACIÓN ANUAL DE ISR (POR EJERCICIO)",
        &val_l,
    )
    .map_err(|e| e.to_string())?;
    ws.merge_range(
        52 + desp,
        6,
        52 + desp,
        8,
        &meta.representante_legal.trim().to_uppercase(),
        &firma_txt,
    )
    .map_err(|e| e.to_string())?;
    ws.merge_range(
        53 + desp,
        6,
        53 + desp,
        8,
        "NOMBRE Y FIRMA DEL PATRON O REPRESENTANTE LEGAL",
        &firma_txt,
    )
    .map_err(|e| e.to_string())?;
    ws.write_string_with_format(55 + desp, 8, "DIR_CORRECCION_05", &val_l)
        .map_err(|e| e.to_string())?;

    configurar_impresion(ws, 11, 11, Some(11))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::papel_trabajo::{LineaNomina, FACTOR_INTEGRACION_MINIMO};
    use calamine::{open_workbook, Data, Reader, Xlsx};

    fn fecha(a: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(a, m, d).unwrap()
    }

    fn dato_f64(rango: &calamine::Range<Data>, fila_1: u32, col_0: u32) -> f64 {
        match rango.get_value((fila_1 - 1, col_0)) {
            Some(Data::Float(v)) => *v,
            Some(Data::Int(v)) => *v as f64,
            otro => panic!("Se esperaba número en fila {fila_1} col {col_0}, se obtuvo {otro:?}"),
        }
    }

    fn dato_str(rango: &calamine::Range<Data>, fila_1: u32, col_0: u32) -> String {
        match rango.get_value((fila_1 - 1, col_0)) {
            Some(Data::String(s)) => s.clone(),
            otro => panic!("Se esperaba texto en fila {fila_1} col {col_0}, se obtuvo {otro:?}"),
        }
    }

    fn formula_str(rango: &calamine::Range<String>, fila_1: u32, col_0: u32) -> String {
        rango
            .get_value((fila_1 - 1, col_0))
            .cloned()
            .unwrap_or_default()
    }

    fn cerca(a: f64, b: f64) {
        assert!((a - b).abs() < 0.01, "{a} != {b}");
    }

    fn papel_inventado() -> (ReporteFinalHeaderMeta, (NaiveDate, NaiveDate), PapelTrabajo) {
        let meta = ReporteFinalHeaderMeta {
            delegacion: "SALTILLO".to_string(),
            subdelegacion: "SALTILLO".to_string(),
            cliente_nombre: "CONSTRUCTORA PRUEBA SA DE CV".to_string(),
            rp_registro: "X0011223344".to_string(),
            rfc: "XAXX010101000".to_string(),
            periodo_obra: "01/06/2025 AL 15/07/2025".to_string(),
            representante_legal: "REPRESENTANTE DEMO".to_string(),
            revision_folio: "0000/PRU/2025/0001".to_string(),
        };
        let periodo = (fecha(2025, 6, 1), fecha(2025, 7, 15));

        // Dos meses: junio completo (30/30) y julio parcial (15/31) con 1 día de ausencia en un trabajador
        let l1 = LineaLiquidacion {
            nss: "01234567890".to_string(),
            nombre: "TRABAJADOR PRUEBA UNO".to_string(),
            rfc: "XAXX010101001".to_string(),
            curp: "XAXX010101HDF00001".to_string(),
            obra: "OBRA-001".to_string(),
            anio: 2025,
            mes: 6,
            clave: "ALTA".to_string(),
            fecha: Some(fecha(2025, 6, 1)),
            dias_cedula: 30,
            dias_obra: 30,
            sdi: 300.0,
            lic: 0.0,
            inc: 0.0,
            aus: 0.0,
            ramas: [600.0, 10.0, 4.0, 60.0, 20.0, 90.0, 30.0, 450.0, 150.0, 50.0, 90.0],
        };
        // En julio: dias_cedula=31, dias_obra=15, sin incidencias => factor = 15/31
        let l2 = LineaLiquidacion {
            nss: "01234567890".to_string(),
            nombre: "TRABAJADOR PRUEBA UNO".to_string(),
            rfc: "XAXX010101001".to_string(),
            curp: "XAXX010101HDF00001".to_string(),
            obra: "OBRA-001".to_string(),
            anio: 2025,
            mes: 7,
            clave: String::new(),
            fecha: None,
            dias_cedula: 31,
            dias_obra: 15,
            sdi: 300.0,
            lic: 0.0,
            inc: 0.0,
            aus: 0.0,
            ramas: [620.0, 0.0, 0.0, 62.0, 21.0, 93.0, 31.0, 465.0, 155.0, 52.0, 93.0],
        };
        // En julio segundo trabajador con 2 ausencias: dias_cedula=31, aus=2 => efectivos=29, dias_obra=30 => num=29
        let l3 = LineaLiquidacion {
            nss: "98765432109".to_string(),
            nombre: "TRABAJADOR PRUEBA DOS".to_string(),
            rfc: "XAXX010101002".to_string(),
            curp: "XAXX010101HDF00002".to_string(),
            obra: "OBRA-001".to_string(),
            anio: 2025,
            mes: 7,
            clave: String::new(),
            fecha: None,
            dias_cedula: 31,
            dias_obra: 30,
            sdi: 300.0,
            lic: 0.0,
            inc: 0.0,
            aus: 2.0,
            ramas: [620.0, 0.0, 0.0, 62.0, 21.0, 93.0, 31.0, 465.0, 155.0, 52.0, 93.0],
        };

        let n1 = LineaNomina {
            archivo: "recibo_demo_1.xml".to_string(),
            inicio: Some(fecha(2025, 6, 1)),
            fin: Some(fecha(2025, 6, 30)),
            pago: Some(fecha(2025, 6, 30)),
            nombre: "TRABAJADOR PRUEBA UNO".to_string(),
            nss: "01234567890".to_string(),
            salario_diario: 280.0,
            sdi: 300.0,
            sdi_propuesto: 330.0,
            propuesta: PropuestaSdi::Fijo(Decimal::from(330)),
            dias_pagados: 30.0,
            dias_obra: 30.0,
            sueldo: 7200.0,
            septimo_dia: 1200.0,
            otras: 500.0,
        };
        let n2 = LineaNomina {
            archivo: "recibo_demo_2.xml".to_string(),
            inicio: Some(fecha(2025, 7, 1)),
            fin: Some(fecha(2025, 7, 31)),
            pago: Some(fecha(2025, 7, 31)),
            nombre: "TRABAJADOR PRUEBA UNO".to_string(),
            nss: "01234567890".to_string(),
            salario_diario: 280.0,
            sdi: 300.0,
            sdi_propuesto: 330.0,
            propuesta: PropuestaSdi::Fijo(Decimal::from(330)),
            dias_pagados: 31.0,
            dias_obra: 15.0,
            sueldo: 4200.0,
            septimo_dia: 0.0,
            otras: 0.0,
        };

        // GPS: 90 * 30/30 + 93 * 15/31 + 93 * 29/31 = 90 + 45 + 87 = 222.0 => base_pagada = 22200.0
        let gps = 90.0 + 45.0 + 87.0;
        let base_pagada = gps / TASA_GUARDERIAS;
        let nomina_obra = (7200.0 + 1200.0) + 4200.0; // 12600.0
        let factor = FACTOR_INTEGRACION_MINIMO;
        let nomina_integrada = nomina_obra * factor;
        let sdi_propuesto = 330.0;
        let diferencia_salario = (30.0 + 15.0) * (330.0 - 300.0); // 1350.0
        let base_omitida = nomina_integrada - base_pagada + diferencia_salario;

        let papel = PapelTrabajo {
            liquidaciones: vec![l1, l2, l3],
            nominas: vec![n1, n2],
            sdi_propuesto,
            propuesta_general: PropuestaSdi::Fijo(Decimal::from(330)),
            factor_integracion: factor,
            dias_cedula: 75,
            dias_nomina: 45.0,
            gps,
            base_pagada,
            nomina_obra,
            nomina_integrada,
            diferencia_salario,
            base_omitida,
            otras_percepciones: 500.0,
            percepciones_no_integradas: Vec::new(),
            etiquetas_a: BTreeMap::new(),
            personas_h: Vec::new(),
            base_omitida_antiguedad: None,
            recibos_sin_mes: Vec::new(),
            sdi_supuesto: BTreeMap::new(),
        };
        (meta, periodo, papel)
    }

    #[test]
    fn papel_trabajo_excel_genera_cinco_hojas_con_formulas_y_totales() {
        let (meta, periodo, papel) = papel_inventado();
        let dir = tempfile::tempdir().unwrap();
        let ruta = dir.path().join("papel_trabajo_prueba.xlsx");

        exportar(&ruta, &meta, Some(periodo), &papel).expect("La exportación debe completarse");

        let mut wb: Xlsx<_> = open_workbook(&ruta).expect("Debe abrirse con calamine");
        assert_eq!(wb.sheet_names(), vec!["LIQUIDACIONES", "NOMINAS", "A", "G", "R"]);

        // 1. Verificar LIQUIDACIONES
        let liq_val = wb.worksheet_range("LIQUIDACIONES").unwrap();
        let liq_frm = wb.worksheet_formula("LIQUIDACIONES").unwrap();

        // Delegación normalizada a COAHUILA (D3)
        assert!(dato_str(&liq_val, 2, 0).contains("COAHUILA"));
        assert!(dato_str(&liq_val, 3, 0).contains("SALTILLO"));
        // Encabezado de 29 columnas en fila 13
        assert_eq!(dato_str(&liq_val, 13, 0), "nss");
        assert_eq!(dato_str(&liq_val, 13, 25), "gps");
        assert_eq!(dato_str(&liq_val, 13, 28), "subtotal");

        // NSS con formato 00-00-00-0000-0 (preserva cero inicial)
        assert_eq!(dato_str(&liq_val, 14, 0), "01-23-45-6789-0");
        // Mes y fecha como fechas de Excel (DateTime), no texto
        assert!(matches!(liq_val.get_value((13, 6)), Some(Data::DateTime(_))));
        assert!(matches!(liq_val.get_value((13, 9)), Some(Data::DateTime(_))));

        // Fila 14: junio 30/30; fila 15: TOTAL JUNIO 2025; fila 16: julio 15/31; fila 17: julio 29/31 (con 2 ausencias);
        // fila 18: TOTAL JULIO 2025; fila 19: RESUMEN / GRAND TOTAL
        assert_eq!(formula_str(&liq_frm, 14, 15), "600*30/30");
        assert_eq!(formula_str(&liq_frm, 14, 26), "P14+Q14+S14+U14+W14+X14+Z14");
        assert_eq!(formula_str(&liq_frm, 14, 27), "R14+T14+V14+Y14");
        assert_eq!(formula_str(&liq_frm, 14, 28), "AA14+AB14");
        assert_eq!(dato_str(&liq_val, 15, 0), "TOTAL JUNIO 2025");
        assert_eq!(formula_str(&liq_frm, 15, 25), "SUM(Z14:Z14)");

        // En julio se ordena alfabéticamente por nombre:
        // fila 16: TRABAJADOR PRUEBA DOS (2 ausencias -> efectivos 29/31),
        // fila 17: TRABAJADOR PRUEBA UNO (parcial 15/31)
        assert_eq!(formula_str(&liq_frm, 16, 25), "93*29/31");
        cerca(dato_f64(&liq_val, 16, 25), 87.0);
        assert_eq!(formula_str(&liq_frm, 17, 25), "93*15/31");
        cerca(dato_f64(&liq_val, 17, 25), 45.0);

        assert_eq!(dato_str(&liq_val, 18, 0), "TOTAL JULIO 2025");
        assert_eq!(dato_str(&liq_val, 19, 0), "RESUMEN / GRAND TOTAL");
        assert_eq!(formula_str(&liq_frm, 19, 25), "SUM(Z15,Z18)");
        cerca(dato_f64(&liq_val, 19, 10), 75.0); // días totales
        cerca(dato_f64(&liq_val, 19, 25), 222.0); // total GPS

        // Pie de LIQUIDACIONES: tasa 0.01 en fila 23 (19+4) y base = Z19/Z23 en fila 24
        cerca(dato_f64(&liq_val, 23, 25), 0.01);
        assert_eq!(formula_str(&liq_frm, 24, 25), "Z19/Z23");
        cerca(dato_f64(&liq_val, 24, 25), 22_200.0);

        // 2. Verificar NOMINAS
        let nom_val = wb.worksheet_range("NOMINAS").unwrap();
        let nom_frm = wb.worksheet_formula("NOMINAS").unwrap();

        // Celda única editable M12 para SDI propuesto
        cerca(dato_f64(&nom_val, 12, 12), 330.0);
        assert_eq!(dato_str(&nom_val, 13, 0), "NOMBRE_ARCHIVO");
        assert_eq!(dato_str(&nom_val, 13, 14), "SDI X DIF");

        // Filas 14 y 15 apuntan a $M$12
        assert_eq!(formula_str(&nom_frm, 14, 12), "$M$12");
        assert_eq!(formula_str(&nom_frm, 15, 12), "$M$12");
        assert_eq!(formula_str(&nom_frm, 14, 13), "IF(AND(M14>0,H14>0),M14-H14,0)");
        assert_eq!(formula_str(&nom_frm, 14, 14), "N14*I14");
        // Fila 15 (semana partida 15 < 31): sueldo = G15*I15
        assert_eq!(formula_str(&nom_frm, 15, 9), "G15*I15");
        // Fechas como Excel DateTime
        assert!(matches!(nom_val.get_value((13, 1)), Some(Data::DateTime(_))));

        // Fila 16: TOTAL NOMINAS
        assert_eq!(dato_str(&nom_val, 16, 4), "TOTAL NOMINAS");
        cerca(dato_f64(&nom_val, 16, 8), 45.0);
        cerca(dato_f64(&nom_val, 16, 14), 1350.0);

        // Conciliación: filas 18..=27
        assert_eq!(formula_str(&nom_frm, 18, 9), "J16+K16");
        cerca(dato_f64(&nom_val, 18, 9), 12_600.0);
        cerca(dato_f64(&nom_val, 19, 9), FACTOR_INTEGRACION_MINIMO); // celda única factor
        assert_eq!(formula_str(&nom_frm, 20, 9), "J18*J19");
        cerca(dato_f64(&nom_val, 20, 9), papel.nomina_integrada);
        assert_eq!(formula_str(&nom_frm, 21, 9), "LIQUIDACIONES!$Z$24");
        cerca(dato_f64(&nom_val, 21, 9), 22_200.0);
        assert_eq!(formula_str(&nom_frm, 22, 9), "J20-J21");
        assert_eq!(formula_str(&nom_frm, 24, 9), "J22+O16");
        cerca(dato_f64(&nom_val, 24, 9), papel.base_omitida);
        cerca(dato_f64(&nom_val, 27, 9), papel.sdi_necesario().unwrap());

        // 3. Verificar A
        let a_val = wb.worksheet_range("A").unwrap();
        let a_frm = wb.worksheet_formula("A").unwrap();
        assert_eq!(formula_str(&a_frm, 15, 1), "NOMINAS!J18");
        assert_eq!(formula_str(&a_frm, 16, 1), "NOMINAS!O16");
        assert_eq!(formula_str(&a_frm, 42, 1), "NOMINAS!J20-NOMINAS!J18");
        assert_eq!(formula_str(&a_frm, 47, 8), "SUM(I15:I46)");
        cerca(dato_f64(&a_val, 47, 8), papel.nomina_integrada + papel.diferencia_salario);
        // Concepto sin dato en 0
        cerca(dato_f64(&a_val, 17, 1), 0.0);

        // 4. Verificar G
        let g_val = wb.worksheet_range("G").unwrap();
        let g_frm = wb.worksheet_formula("G").unwrap();
        // Junio en fila 15 apunta a LIQUIDACIONES fila 15
        assert_eq!(formula_str(&g_frm, 15, 1), "LIQUIDACIONES!P15");
        assert_eq!(formula_str(&g_frm, 15, 2), "LIQUIDACIONES!Q15+LIQUIDACIONES!R15");
        assert_eq!(formula_str(&g_frm, 15, 3), "LIQUIDACIONES!S15+LIQUIDACIONES!T15");
        assert_eq!(formula_str(&g_frm, 15, 4), "LIQUIDACIONES!U15+LIQUIDACIONES!V15");
        assert_eq!(formula_str(&g_frm, 15, 5), "LIQUIDACIONES!W15");
        assert_eq!(formula_str(&g_frm, 15, 6), "LIQUIDACIONES!X15+LIQUIDACIONES!Y15");
        assert_eq!(formula_str(&g_frm, 15, 7), "LIQUIDACIONES!Z15");
        assert_eq!(formula_str(&g_frm, 33, 7), "H31/H32");
        cerca(dato_f64(&g_val, 33, 7), 22_200.0);

        // 5. Verificar R
        let r_val = wb.worksheet_range("R").unwrap();
        let r_frm = wb.worksheet_formula("R").unwrap();
        assert_eq!(formula_str(&r_frm, 13, 7), "A!I47");
        assert_eq!(formula_str(&r_frm, 15, 8), "IF(H14>H13,H14,H13)");
        assert_eq!(formula_str(&r_frm, 44, 8), "G!H33");
        assert_eq!(formula_str(&r_frm, 46, 8), "I42-I44");
        cerca(dato_f64(&r_val, 44, 8), 22_200.0);
        cerca(dato_f64(&r_val, 46, 8), papel.base_omitida);

        // 6. Verificar impresión en XML del libro (horizontal, 1 página de ancho, encabezados repetidos)
        let archivo = std::fs::File::open(&ruta).unwrap();
        let mut zip = zip::ZipArchive::new(archivo).unwrap();
        let mut wb_xml = String::new();
        std::io::Read::read_to_string(&mut zip.by_name("xl/workbook.xml").unwrap(), &mut wb_xml)
            .unwrap();
        assert!(
            wb_xml.contains("_xlnm.Print_Titles"),
            "El libro debe definir encabezados repetidos de impresión"
        );
        for hoja_idx in 1..=5 {
            let mut ws_xml = String::new();
            std::io::Read::read_to_string(
                &mut zip.by_name(&format!("xl/worksheets/sheet{hoja_idx}.xml")).unwrap(),
                &mut ws_xml,
            )
            .unwrap();
            assert!(
                ws_xml.contains("orientation=\"landscape\""),
                "Hoja {hoja_idx} debe ser horizontal"
            );
            assert!(
                ws_xml.contains("fitToPage=\"1\"") && ws_xml.contains("fitToHeight=\"0\""),
                "Hoja {hoja_idx} debe ajustar a 1 página de ancho"
            );
        }
    }

    #[test]
    fn papel_trabajo_excel_vacio_genera_cinco_hojas_en_cero() {
        let meta = ReporteFinalHeaderMeta {
            delegacion: "TORREON".to_string(),
            subdelegacion: "TORREON".to_string(),
            cliente_nombre: "EMPRESA VACIA PRUEBA".to_string(),
            rp_registro: "X0000000000".to_string(),
            rfc: "XAXX010101000".to_string(),
            periodo_obra: String::new(),
            representante_legal: "REPRESENTANTE DEMO".to_string(),
            revision_folio: "0000/PRU/2025/0002".to_string(),
        };
        let papel = PapelTrabajo {
            factor_integracion: FACTOR_INTEGRACION_MINIMO,
            ..Default::default()
        };
        let dir = tempfile::tempdir().unwrap();
        let ruta = dir.path().join("papel_trabajo_vacio.xlsx");

        exportar(&ruta, &meta, None, &papel).expect("Debe exportar aunque no haya filas");
        let mut wb: Xlsx<_> = open_workbook(&ruta).expect("Debe abrirse con calamine");
        assert_eq!(wb.sheet_names(), vec!["LIQUIDACIONES", "NOMINAS", "A", "G", "R"]);
        let r_val = wb.worksheet_range("R").unwrap();
        cerca(dato_f64(&r_val, 44, 8), 0.0);
        cerca(dato_f64(&r_val, 46, 8), 0.0);
    }

    #[test]
    fn percepciones_en_a_y_r_no_cambian_base_omitida() {
        use crate::papel_trabajo::PercepcionNoIntegrada;
        let (meta, periodo, papel_sin) = papel_inventado();
        let mut papel_con = papel_sin.clone();
        papel_con.percepciones_no_integradas = vec![
            PercepcionNoIntegrada {
                concepto: "Ajuste al neto".to_string(),
                renglon_a: 31,
                nss: "01234567890".to_string(),
                nombre: "TRABAJADOR PRUEBA UNO".to_string(),
                anio: 2025,
                mes: 6,
                importe: Decimal::new(216, 2),
            },
            PercepcionNoIntegrada {
                concepto: "Tiempo extra doble".to_string(),
                renglon_a: 17,
                nss: "01234567890".to_string(),
                nombre: "TRABAJADOR PRUEBA UNO".to_string(),
                anio: 2025,
                mes: 6,
                importe: Decimal::new(35050, 2),
            },
            PercepcionNoIntegrada {
                concepto: "Despensa".to_string(),
                renglon_a: 19,
                nss: "01234567890".to_string(),
                nombre: "TRABAJADOR PRUEBA UNO".to_string(),
                anio: 2025,
                mes: 7,
                importe: Decimal::new(40000, 2),
            },
            PercepcionNoIntegrada {
                concepto: "Vacaciones a tiempo".to_string(),
                renglon_a: 22,
                nss: "01234567890".to_string(),
                nombre: "TRABAJADOR PRUEBA UNO".to_string(),
                anio: 2025,
                mes: 7,
                importe: Decimal::new(62075, 2),
            },
            PercepcionNoIntegrada {
                concepto: "ISR ajustado por subsidio".to_string(),
                renglon_a: 43,
                nss: "01234567890".to_string(),
                nombre: "TRABAJADOR PRUEBA UNO".to_string(),
                anio: 2025,
                mes: 6,
                importe: Decimal::new(12500, 2),
            },
        ];
        let suma_extra = 2.16 + 350.50 + 400.00 + 620.75 + 125.00;
        let total_sin = papel_sin.nomina_integrada + papel_sin.diferencia_salario;

        let dir = tempfile::tempdir().unwrap();
        let ruta_sin = dir.path().join("sin_perc.xlsx");
        let ruta_con = dir.path().join("con_perc.xlsx");
        exportar(&ruta_sin, &meta, Some(periodo), &papel_sin).unwrap();
        // También valida que con la casilla de IOQ apagada (5 hojas), A y R se comportan igual.
        exportar(&ruta_con, &meta, Some(periodo), &papel_con).unwrap();

        let mut wb_sin: Xlsx<_> = open_workbook(&ruta_sin).unwrap();
        let mut wb_con: Xlsx<_> = open_workbook(&ruta_con).unwrap();
        assert_eq!(wb_con.sheet_names(), vec!["LIQUIDACIONES", "NOMINAS", "A", "G", "R"]);

        let a_val = wb_con.worksheet_range("A").unwrap();
        cerca(dato_f64(&a_val, 17, 1), 350.50);
        cerca(dato_f64(&a_val, 19, 1), 400.00);
        cerca(dato_f64(&a_val, 22, 1), 620.75);
        cerca(dato_f64(&a_val, 31, 1), 2.16);
        cerca(dato_f64(&a_val, 43, 1), 125.00);
        cerca(dato_f64(&a_val, 47, 8), total_sin + suma_extra);

        let r_sin = wb_sin.worksheet_range("R").unwrap();
        let r_con = wb_con.worksheet_range("R").unwrap();
        let r_frm = wb_con.worksheet_formula("R").unwrap();
        cerca(dato_f64(&r_con, 13, 7), total_sin + suma_extra);
        cerca(dato_f64(&r_con, 15, 8), total_sin + suma_extra);
        cerca(dato_f64(&r_con, 24, 7), 350.50);
        cerca(dato_f64(&r_con, 26, 7), 400.00);
        cerca(dato_f64(&r_con, 29, 7), 620.75);
        assert_eq!(formula_str(&r_frm, 29, 7), "A!I22");
        cerca(dato_f64(&r_con, 38, 7), 2.16);
        assert_eq!(formula_str(&r_frm, 38, 7), "A!I31");
        cerca(dato_f64(&r_con, 39, 7), 125.00);
        assert_eq!(formula_str(&r_frm, 39, 7), "A!I43");
        cerca(dato_f64(&r_con, 22, 8), suma_extra);
        cerca(dato_f64(&r_con, 42, 8), total_sin);
        cerca(dato_f64(&r_con, 44, 8), dato_f64(&r_sin, 44, 8));
        cerca(dato_f64(&r_con, 46, 8), dato_f64(&r_sin, 46, 8));
    }

    #[test]
    fn renglones_propios_y_overflow_igualan_a_o_y_r() {
        use crate::db::nominas_reporte::NominaReporteRowDb;
        use crate::db::reporte_liquidaciones::ReporteLiquidacionRowDb;
        use crate::papel_trabajo;
        use crate::papel_trabajo_ioq::detectar_hallazgos_ioq;
        use std::collections::HashMap;
        use uuid::Uuid;

        let (meta, _periodo, _) = papel_inventado();
        let periodo = (fecha(2026, 4, 1), fecha(2026, 4, 30));
        let emp = Uuid::from_u128(701);
        let obra = Uuid::from_u128(702);
        let n1 = Uuid::from_u128(703);

        let liquidaciones = vec![ReporteLiquidacionRowDb {
            id_empleado: emp,
            nss: "04112233445".into(),
            nombre_trabajador: "TRABAJADOR INTEGRAL".into(),
            id_registro_obra: Some(obra),
            anio_periodo: 2026,
            mes_periodo_int: 4,
            dias_cedula: 30,
            dias_obra: 30,
            sdi: 292.93,
            gps_orig: 87.88,
            ..Default::default()
        }];
        let mut encabezados = vec!["Sueldo".to_string(), "Despensa".to_string()];
        let mut vals = vec![8364.0, 200.0];
        for i in 1..=20 {
            encabezados.push(format!("Concepto propio {i:02}"));
            vals.push(50.0);
        }
        let montos = HashMap::from([(n1, vals)]);
        let nominas = vec![NominaReporteRowDb {
            id_nomina: n1,
            id_empleado: emp,
            nss: "04112233445".into(),
            nombre_trabajador: "TRABAJADOR INTEGRAL".into(),
            anio_periodo: 2026,
            mes_periodo: "ABRIL".into(),
            fecha_inicial_pago: Some(fecha(2026, 4, 1)),
            fecha_final_pago: Some(fecha(2026, 4, 30)),
            fecha_inicio_relacion_laboral: Some(fecha(2025, 1, 1)),
            num_dias_pagados: 30.0,
            dias_obra: Some(30.0),
            ..Default::default()
        }];
        let papel = papel_trabajo::calcular(
            &liquidaciones,
            &nominas,
            &encabezados,
            &montos,
            PropuestaSdi::Ninguna,
            &HashMap::new(),
            FACTOR_INTEGRACION_MINIMO,
        );
        let hallazgos = detectar_hallazgos_ioq(&encabezados, &montos);
        let dir = tempfile::tempdir().unwrap();
        let ruta = dir.path().join("igualdad_a_o_r.xlsx");
        exportar_con_ioq(&ruta, &meta, Some(periodo), &papel, Some(&hallazgos)).unwrap();

        let mut wb: Xlsx<_> = open_workbook(&ruta).unwrap();
        assert!(wb.sheet_names().contains(&"H".to_string()));

        // Suma de percepciones en A (17..=46 sin 42)
        let a_val = wb.worksheet_range("A").unwrap();
        let mut total_a_perc = 0.0;
        for r1 in 17..=46u32 {
            if r1 == 42 {
                continue;
            }
            total_a_perc += dato_f64(&a_val, r1, 8);
        }
        // Renglón 44 ocupado por Concepto propio 01, renglón 17 por OTRAS PERCEPCIONES (4 conceptos agrupados)
        assert_eq!(dato_str(&a_val, 44, 0), "CONCEPTO PROPIO 01");
        assert_eq!(dato_str(&a_val, 17, 0), "OTRAS PERCEPCIONES");

        // Total en O (P38)
        let o_val = wb.worksheet_range("O").unwrap();
        let total_o = dato_f64(&o_val, 38, 15);

        // Total restado en R (I22) con 3 renglones extra (44, 45, 46) -> desp = 3
        let r_val = wb.worksheet_range("R").unwrap();
        let r_frm = wb.worksheet_formula("R").unwrap();
        let total_r = dato_f64(&r_val, 22, 8);
        assert_eq!(formula_str(&r_frm, 22, 8), "SUM(H23:H43)");
        assert_eq!(formula_str(&r_frm, 41, 7), "A!I44");
        assert_eq!(formula_str(&r_frm, 42, 7), "A!I45");
        assert_eq!(formula_str(&r_frm, 43, 7), "A!I46");
        assert_eq!(dato_str(&r_val, 41, 2), "CONCEPTO PROPIO 01");
        assert_eq!(formula_str(&r_frm, 49, 8), "I45-I47");

        // Igualdad exacta A = O = R = 200 + 20 * 50 = 1200.00
        cerca(total_a_perc, 1200.0);
        cerca(total_o, 1200.0);
        cerca(total_r, 1200.0);
        cerca(dato_f64(&r_val, 49, 8), papel.base_omitida);
    }

    #[test]
    fn nominas_excel_con_aumento_general_y_propuestas_propias() {
        let (meta, periodo, mut papel) = papel_inventado();
        let aum_100 = PropuestaSdi::Aumento(Decimal::new(10000, 2));
        let aum_50 = PropuestaSdi::Aumento(Decimal::new(5000, 2));
        let fijo_400 = PropuestaSdi::Fijo(Decimal::new(40000, 2));

        papel.propuesta_general = aum_100;
        papel.sdi_propuesto = 100.0;
        papel.nominas[0].sdi = 257.37;
        papel.nominas[0].sdi_propuesto = 357.37;
        papel.nominas[0].propuesta = aum_100;
        papel.nominas[1].sdi = 280.0;
        papel.nominas[1].sdi_propuesto = 330.0;
        papel.nominas[1].propuesta = aum_50;
        papel.nominas.push(LineaNomina {
            archivo: "recibo_demo_3.xml".to_string(),
            inicio: Some(fecha(2025, 7, 1)),
            fin: Some(fecha(2025, 7, 10)),
            pago: Some(fecha(2025, 7, 10)),
            nombre: "TRABAJADOR PRUEBA TRES".to_string(),
            nss: "03456789012".to_string(),
            salario_diario: 280.0,
            sdi: 290.0,
            sdi_propuesto: 400.0,
            propuesta: fijo_400,
            dias_pagados: 10.0,
            dias_obra: 10.0,
            sueldo: 2800.0,
            septimo_dia: 0.0,
            otras: 0.0,
        });

        let dir = tempfile::tempdir().unwrap();
        let ruta = dir.path().join("nominas_aumento.xlsx");
        exportar(&ruta, &meta, Some(periodo), &papel).expect("La exportación debe completarse");

        let mut wb: Xlsx<_> = open_workbook(&ruta).expect("Debe abrirse con calamine");
        let nom_val = wb.worksheet_range("NOMINAS").unwrap();
        let nom_frm = wb.worksheet_formula("NOMINAS").unwrap();

        assert_eq!(dato_str(&nom_val, 12, 11), "AUMENTO AL SDI:");
        cerca(dato_f64(&nom_val, 12, 12), 100.0);

        // Fila 14: misma propuesta general Aumento(100)
        assert_eq!(formula_str(&nom_frm, 14, 12), "IF(H14>0,H14+$M$12,0)");
        cerca(dato_f64(&nom_val, 14, 12), 357.37);

        // Fila 15: propia Aumento(50.00)
        assert_eq!(formula_str(&nom_frm, 15, 12), "IF(H15>0,H15+50.00,0)");
        cerca(dato_f64(&nom_val, 15, 12), 330.0);

        // Fila 16: propia Fijo(400.00) como número editable (sin fórmula)
        assert_eq!(formula_str(&nom_frm, 16, 12), "");
        cerca(dato_f64(&nom_val, 16, 12), 400.0);
    }
}
