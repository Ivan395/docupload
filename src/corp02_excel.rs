//! Exportación a Excel (.xlsx) del papel de trabajo de cuotas de diferencias y formato CORP-02.
//!
//! Genera un libro de dos hojas:
//! 1. `CUOTAS`: papel de trabajo de cuotas de diferencias pagadas, con fórmulas `SUM`, subtotales,
//!    gran total y base estimada por Guarderías (`=total/1%`).
//! 2. `CORP-02`: réplica del formato oficial del IMSS en hoja carta vertical (una página),
//!    rejilla de 46 columnas iguales con celdas combinadas, casillas de un carácter y fórmulas
//!    enlazadas a los totales de `CUOTAS` (sin incluir INFONAVIT).

use std::path::Path;

use chrono::Datelike;
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use rust_xlsxwriter::{
    utility::column_number_to_name, Color, Format, FormatAlign, FormatBorder, Image, Workbook,
    Worksheet,
};

use crate::corp02::DatosCorp02;
use crate::cuotas_diferencias::{totales, CuotaMes};
use crate::db::entregables::formatear_periodo;
use crate::db::reporte_liquidaciones::ReporteFinalHeaderMeta;
use crate::papel_trabajo_excel::{
    escribir_formula_num, fecha_mes_excel, fmt_encabezado_tabla, fmt_meta_lbl, fmt_meta_val,
    fmt_titulo_institucional, FORMATO_MES_LIQ, FORMATO_MONEDA,
};

const LOGO_IMSS_BYTES: &[u8] = include_bytes!("../ui/assets/imss_corp02.jpeg");
const NUM_COLS_CORP: u16 = 46;
const FORMATO_MONEDA_CORP: &str = "$#,##0.00";

/// Exporta el libro `.xlsx` con las hojas `CUOTAS` y `CORP-02`.
pub fn exportar(
    ruta: &Path,
    datos: &DatosCorp02,
    meta: &ReporteFinalHeaderMeta,
    meses: &[CuotaMes],
    base_omitida: Option<f64>,
) -> Result<(), String> {
    exportar_con_avisos(ruta, datos, meta, meses, base_omitida).map(|_| ())
}

/// Exporta el libro `.xlsx` con las hojas `CUOTAS` y `CORP-02` y devuelve los avisos de
/// campos que rebasaron las casillas disponibles y fueron recortados.
pub fn exportar_con_avisos(
    ruta: &Path,
    datos: &DatosCorp02,
    meta: &ReporteFinalHeaderMeta,
    meses: &[CuotaMes],
    base_omitida: Option<f64>,
) -> Result<Vec<String>, String> {
    let mut workbook = Workbook::new();

    let fila_total_1 = {
        let ws = workbook.add_worksheet();
        ws.set_name("CUOTAS").map_err(|e| e.to_string())?;
        escribir_hoja_cuotas(ws, datos, meta, meses, base_omitida)?
    };

    let avisos = {
        let ws = workbook.add_worksheet();
        ws.set_name("CORP-02").map_err(|e| e.to_string())?;
        escribir_hoja_corp02(ws, datos, meta, meses, fila_total_1)?
    };

    workbook
        .save(ruta)
        .map_err(|e| format!("No se pudo guardar el libro Excel CORP-02: {e}"))?;

    Ok(avisos)
}

fn valor_o_respaldo<'a>(primario: &'a str, respaldo: &'a str) -> &'a str {
    let p = primario.trim();
    if !p.is_empty() { p } else { respaldo.trim() }
}

fn dec_f64(v: Decimal) -> f64 {
    v.to_f64().unwrap_or(0.0)
}

fn limpio_alfanum(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

fn err_xl(e: rust_xlsxwriter::XlsxError) -> String {
    e.to_string()
}

// ─── Hoja 1: CUOTAS ──────────────────────────────────────────────────────────

fn escribir_hoja_cuotas(
    ws: &mut Worksheet,
    datos: &DatosCorp02,
    meta: &ReporteFinalHeaderMeta,
    meses: &[CuotaMes],
    base_omitida: Option<f64>,
) -> Result<u32, String> {
    let anchos: [f64; 15] = [
        11.0, // A: MES
        13.5, // B: CUOTAS IMSS
        14.5, // C: ACTUALIZACIÓN
        13.0, // D: RECARGOS
        14.0, // E: TOTAL IMSS
        13.5, // F: RCV
        14.5, // G: ACTUALIZACIÓN
        13.0, // H: RECARGOS
        14.0, // I: TOTAL RCV
        13.5, // J: INFONAVIT
        14.5, // K: ACTUALIZACIÓN
        13.0, // L: RECARGOS
        14.0, // M: TOTAL INFONAVIT
        14.5, // N: GRAN TOTAL
        14.5, // O: GUARDERÍAS
    ];
    for (c, w) in anchos.iter().enumerate() {
        ws.set_column_width(c as u16, *w).map_err(err_xl)?;
    }

    let titulo_fmt = fmt_titulo_institucional();
    let meta_lbl = fmt_meta_lbl();
    let meta_val = fmt_meta_val();
    let hdr_fmt = fmt_encabezado_tabla();

    let empresa = valor_o_respaldo(&datos.razon_social, &meta.cliente_nombre);
    let registro = valor_o_respaldo(&datos.registro, &meta.rp_registro);
    let rfc = valor_o_respaldo(&datos.rfc, &meta.rfc);
    let representante = valor_o_respaldo(&datos.representante, &meta.representante_legal);
    let folio = valor_o_respaldo(&datos.folio, &meta.revision_folio);
    let periodo = if datos.periodo_inicio.is_some() || datos.periodo_fin.is_some() {
        formatear_periodo(datos.periodo_inicio, datos.periodo_fin)
    } else {
        meta.periodo_obra.trim().to_string()
    };

    ws.merge_range(0, 0, 0, 14, "PAPEL DE TRABAJO", &titulo_fmt)
        .map_err(err_xl)?;
    ws.merge_range(1, 0, 1, 14, "CUOTAS DE DIFERENCIAS PAGADAS", &titulo_fmt)
        .map_err(err_xl)?;

    let metadatos: [(u32, &str, &str); 6] = [
        (2, "NOMBRE DE LA EMPRESA:", empresa),
        (3, "REGISTRO PATRONAL:", registro),
        (4, "RFC:", rfc),
        (5, "PERIODO DE OBRA:", &periodo),
        (6, "NOMBRE DEL PATRÓN O REPRESENTANTE LEGAL:", representante),
        (7, "FOLIO DE CORRECCIÓN:", folio),
    ];
    for (fila, etiq, val) in metadatos {
        ws.merge_range(fila, 0, fila, 4, etiq, &meta_lbl)
            .map_err(err_xl)?;
        ws.merge_range(fila, 5, fila, 13, val, &meta_val)
            .map_err(err_xl)?;
    }

    // Fila 10 (índice 9): encabezados
    let encabezados: [&str; 15] = [
        "MES",
        "CUOTAS",
        "ACTUALIZACIÓN",
        "RECARGOS",
        "TOTAL",
        "RCV",
        "ACTUALIZACIÓN",
        "RECARGOS",
        "TOTAL",
        "INFONAVIT",
        "ACTUALIZACIÓN",
        "RECARGOS",
        "TOTAL",
        "GRAN TOTAL",
        "GUARDERÍAS",
    ];
    ws.set_row_height(9, 24.0).map_err(err_xl)?;
    for (c, titulo) in encabezados.iter().enumerate() {
        ws.write_string_with_format(9, c as u16, *titulo, &hdr_fmt)
            .map_err(err_xl)?;
    }

    let fmt_mes = Format::new()
        .set_num_format(FORMATO_MES_LIQ)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let fmt_num = Format::new()
        .set_num_format(FORMATO_MONEDA)
        .set_border(FormatBorder::Thin);
    let fmt_sub = Format::new()
        .set_bold()
        .set_num_format(FORMATO_MONEDA)
        .set_background_color(Color::RGB(0xBFBFBF))
        .set_border(FormatBorder::Thin);
    let fmt_gran = Format::new()
        .set_bold()
        .set_num_format(FORMATO_MONEDA)
        .set_background_color(Color::RGB(0xB9CDE5))
        .set_border(FormatBorder::Thin);

    let fila_ini_0: u32 = 10; // fila 11 en Excel
    for (i, m) in meses.iter().enumerate() {
        let r0 = fila_ini_0 + i as u32;
        let r1 = r0 + 1;
        if let Some(dt) = fecha_mes_excel(m.anio, m.mes) {
            ws.write_datetime_with_format(r0, 0, &dt, &fmt_mes)
                .map_err(err_xl)?;
        } else {
            ws.write_string_with_format(r0, 0, &format!("{:04}-{:02}", m.anio, m.mes), &fmt_mes)
                .map_err(err_xl)?;
        }

        ws.write_number_with_format(r0, 1, dec_f64(m.imss.cuotas), &fmt_num)
            .map_err(err_xl)?;
        ws.write_number_with_format(r0, 2, dec_f64(m.imss.actualizacion), &fmt_num)
            .map_err(err_xl)?;
        ws.write_number_with_format(r0, 3, dec_f64(m.imss.recargos), &fmt_num)
            .map_err(err_xl)?;
        escribir_formula_num(
            ws,
            r0,
            4,
            format!("=B{r1}+C{r1}+D{r1}"),
            dec_f64(m.imss.total()),
            &fmt_sub,
        )?;

        ws.write_number_with_format(r0, 5, dec_f64(m.rcv.cuotas), &fmt_num)
            .map_err(err_xl)?;
        ws.write_number_with_format(r0, 6, dec_f64(m.rcv.actualizacion), &fmt_num)
            .map_err(err_xl)?;
        ws.write_number_with_format(r0, 7, dec_f64(m.rcv.recargos), &fmt_num)
            .map_err(err_xl)?;
        escribir_formula_num(
            ws,
            r0,
            8,
            format!("=F{r1}+G{r1}+H{r1}"),
            dec_f64(m.rcv.total()),
            &fmt_sub,
        )?;

        ws.write_number_with_format(r0, 9, dec_f64(m.infonavit.cuotas), &fmt_num)
            .map_err(err_xl)?;
        ws.write_number_with_format(r0, 10, dec_f64(m.infonavit.actualizacion), &fmt_num)
            .map_err(err_xl)?;
        ws.write_number_with_format(r0, 11, dec_f64(m.infonavit.recargos), &fmt_num)
            .map_err(err_xl)?;
        escribir_formula_num(
            ws,
            r0,
            12,
            format!("=J{r1}+K{r1}+L{r1}"),
            dec_f64(m.infonavit.total()),
            &fmt_sub,
        )?;

        let gran_mes = m.imss.total() + m.rcv.total() + m.infonavit.total();
        escribir_formula_num(
            ws,
            r0,
            13,
            format!("=E{r1}+I{r1}+M{r1}"),
            dec_f64(gran_mes),
            &fmt_gran,
        )?;

        ws.write_number_with_format(r0, 14, dec_f64(m.guarderias), &fmt_num)
            .map_err(err_xl)?;
    }

    let tot = totales(meses);
    let fila_tot_0 = fila_ini_0 + meses.len() as u32;
    let fila_tot_1 = fila_tot_0 + 1;

    let fmt_tot_lbl = Format::new()
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_border(FormatBorder::Thin);
    let fmt_tot_num = Format::new()
        .set_bold()
        .set_num_format(FORMATO_MONEDA)
        .set_border(FormatBorder::Thin);
    let fmt_tot_sub = fmt_sub.clone().set_bold();
    let fmt_tot_gran = fmt_gran.clone().set_bold();

    ws.write_string_with_format(fila_tot_0, 0, "TOTAL", &fmt_tot_lbl)
        .map_err(err_xl)?;

    let valores_totales: [Decimal; 14] = [
        tot.imss.cuotas,
        tot.imss.actualizacion,
        tot.imss.recargos,
        tot.imss.total(),
        tot.rcv.cuotas,
        tot.rcv.actualizacion,
        tot.rcv.recargos,
        tot.rcv.total(),
        tot.infonavit.cuotas,
        tot.infonavit.actualizacion,
        tot.infonavit.recargos,
        tot.infonavit.total(),
        tot.gran_total,
        tot.guarderias,
    ];

    for (idx, val) in valores_totales.iter().enumerate() {
        let col = (idx + 1) as u16;
        let col_letra = column_number_to_name(col);
        let fmt = match col {
            4 | 8 | 12 => &fmt_tot_sub,
            13 => &fmt_tot_gran,
            _ => &fmt_tot_num,
        };
        let formula = if meses.is_empty() {
            "=0".to_string()
        } else {
            format!("=SUM({col_letra}11:{col_letra}{})", fila_tot_0)
        };
        escribir_formula_num(ws, fila_tot_0, col, formula, dec_f64(*val), fmt)?;
    }

    // Bloque de base estimada por Guarderías debajo de la columna O
    let fmt_base_lbl = Format::new()
        .set_bold()
        .set_font_size(9)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter);
    let fmt_base_amarillo = Format::new()
        .set_bold()
        .set_num_format(FORMATO_MONEDA)
        .set_background_color(Color::RGB(0xFFFF00))
        .set_border(FormatBorder::Thin);
    let fmt_base_num = Format::new()
        .set_num_format(FORMATO_MONEDA)
        .set_border(FormatBorder::Thin);

    let fila_base_0 = fila_tot_0 + 1;
    let fila_base_1 = fila_base_0 + 1;
    ws.merge_range(
        fila_base_0,
        11,
        fila_base_0,
        13,
        "BASE GUARDERÍAS (÷ 1%):",
        &fmt_base_lbl,
    )
    .map_err(err_xl)?;
    escribir_formula_num(
        ws,
        fila_base_0,
        14,
        format!("=O{fila_tot_1}/1%"),
        dec_f64(tot.base_guarderias),
        &fmt_base_amarillo,
    )?;

    let mut ultima_fila_guard = fila_base_0;
    if let Some(omitida) = base_omitida {
        let fila_om_0 = fila_base_0 + 1;
        let fila_om_1 = fila_om_0 + 1;
        ws.merge_range(fila_om_0, 11, fila_om_0, 13, "BASE OMITIDA:", &fmt_base_lbl)
            .map_err(err_xl)?;
        ws.write_number_with_format(fila_om_0, 14, omitida, &fmt_base_num)
            .map_err(err_xl)?;

        let fila_dif_0 = fila_om_0 + 1;
        let om_dec = crate::db::prorrateo::decimal_desde_f64(omitida);
        let dif = (tot.base_guarderias - om_dec).round_dp(2);
        ws.merge_range(fila_dif_0, 11, fila_dif_0, 13, "DIFERENCIA:", &fmt_base_lbl)
            .map_err(err_xl)?;
        escribir_formula_num(
            ws,
            fila_dif_0,
            14,
            format!("=O{fila_base_1}-O{fila_om_1}"),
            dec_f64(dif),
            &fmt_base_num,
        )?;
        ultima_fila_guard = fila_dif_0;
    }

    // Firma del representante y nota
    let fila_firma_0 = ultima_fila_guard + 2;
    let fmt_firma_nom = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border_top(FormatBorder::Medium);
    let fmt_firma_pie = Format::new()
        .set_bold()
        .set_font_size(9)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap();
    let fmt_nota = Format::new()
        .set_bold()
        .set_font_size(9)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap();

    ws.merge_range(fila_firma_0, 1, fila_firma_0, 3, representante, &fmt_firma_nom)
        .map_err(err_xl)?;
    let pie = if empresa.is_empty() {
        "PATRÓN O REPRESENTANTE LEGAL".to_string()
    } else {
        format!("PATRÓN O REPRESENTANTE LEGAL DE {empresa}")
    };
    ws.set_row_height(fila_firma_0 + 1, 28.0).map_err(err_xl)?;
    ws.merge_range(fila_firma_0 + 1, 0, fila_firma_0 + 1, 4, &pie, &fmt_firma_pie)
        .map_err(err_xl)?;

    ws.merge_range(
        fila_firma_0 + 1,
        6,
        fila_firma_0 + 2,
        13,
        "SOLO SE DETERMINARON LAS DIFERENCIAS DE LOS MESES ANTERIORES; EL RESTO QUEDA EN CERO",
        &fmt_nota,
    )
    .map_err(err_xl)?;

    ws.set_landscape();
    ws.set_paper_size(1);
    ws.set_print_fit_to_pages(1, 0);
    ws.set_margins(0.35, 0.35, 0.5, 0.5, 0.25, 0.25);

    Ok(fila_tot_1)
}

// ─── Hoja 2: CORP-02 ─────────────────────────────────────────────────────────

/// Las alturas se midieron para el contenido; el factor reparte la hoja carta completa, como el formato impreso.
const FACTOR_ALTO: f64 = 1.3;

fn alto(ws: &mut Worksheet, fila: u32, puntos: f64) -> Result<(), String> {
    ws.set_row_height(fila, puntos * FACTOR_ALTO).map_err(err_xl)?;
    Ok(())
}

fn fmt_caja_char(ultima: bool, primera: bool, abajo: bool) -> Format {
    let mut f = Format::new()
        .set_font_size(9)
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    if primera {
        f = f.set_border_left(FormatBorder::Thin);
    }
    if ultima {
        f = f.set_border_right(FormatBorder::Thin);
    }
    if abajo {
        f = f.set_border_bottom(FormatBorder::Thin);
    }
    f
}

fn escribir_casillas(
    ws: &mut Worksheet,
    fila: u32,
    col_ini: u16,
    cantidad: usize,
    texto: &str,
    alinear_derecha: bool,
    campo: &str,
    avisos: &mut Vec<String>,
) -> Result<(), String> {
    let chars: Vec<char> = texto.chars().collect();
    if chars.len() > cantidad {
        let palabra = if cantidad == 1 { "casilla" } else { "casillas" };
        avisos.push(format!(
            "{campo}: {} caracteres en {cantidad} {palabra}",
            chars.len()
        ));
    }
    let offset = if alinear_derecha && chars.len() < cantidad {
        cantidad - chars.len()
    } else {
        0
    };
    for i in 0..cantidad {
        let fmt = fmt_caja_char(true, true, true);
        let ch = if i >= offset && (i - offset) < chars.len() {
            chars[i - offset].to_string()
        } else {
            String::new()
        };
        ws.write_string_with_format(fila, col_ini + i as u16, &ch, &fmt)
            .map_err(err_xl)?;
    }
    Ok(())
}

fn escribir_fecha_casillas(
    ws: &mut Worksheet,
    fila: u32,
    col_dia: u16,
    fecha: Option<chrono::NaiveDate>,
    campo: &str,
    avisos: &mut Vec<String>,
) -> Result<(), String> {
    let (d, m, a) = match fecha {
        Some(f) => (
            format!("{:02}", f.day()),
            format!("{:02}", f.month()),
            format!("{:04}", f.year()),
        ),
        None => (String::new(), String::new(), String::new()),
    };
    // DD (2), espacio (1), MM (2), espacio (1), AAAA (4)
    escribir_casillas(ws, fila, col_dia, 2, &d, true, &format!("{campo} (día)"), avisos)?;
    escribir_casillas(ws, fila, col_dia + 3, 2, &m, true, &format!("{campo} (mes)"), avisos)?;
    escribir_casillas(ws, fila, col_dia + 6, 4, &a, true, &format!("{campo} (año)"), avisos)?;
    Ok(())
}

fn escribir_etiqueta_fecha(
    ws: &mut Worksheet,
    fila: u32,
    col_dia: u16,
    fmt: &Format,
) -> Result<(), String> {
    ws.merge_range(fila, col_dia, fila, col_dia + 1, "DÍA", fmt)
        .map_err(err_xl)?;
    ws.merge_range(fila, col_dia + 3, fila, col_dia + 4, "MES", fmt)
        .map_err(err_xl)?;
    ws.merge_range(fila, col_dia + 6, fila, col_dia + 9, "AÑO", fmt)
        .map_err(err_xl)?;
    Ok(())
}

/// Altura de fila suficiente para mostrar texto envuelto en un ancho dado en caracteres.
fn altura_para_texto(texto: &str, ancho_chars: usize, altura_linea: f64, minimo: f64) -> f64 {
    if ancho_chars == 0 {
        return minimo;
    }
    let mut lineas = 0usize;
    for parte in texto.split('\n') {
        let len = parte.trim().chars().count().max(1);
        lineas += len.div_ceil(ancho_chars);
    }
    (lineas as f64 * altura_linea).max(minimo)
}

fn escribir_hoja_corp02(
    ws: &mut Worksheet,
    datos: &DatosCorp02,
    meta: &ReporteFinalHeaderMeta,
    meses: &[CuotaMes],
    fila_total_cuotas_1: u32,
) -> Result<Vec<String>, String> {
    let mut avisos = Vec::new();
    ws.set_screen_gridlines(false);
    ws.set_print_gridlines(false);
    ws.set_portrait();
    ws.set_paper_size(1);
    ws.set_print_fit_to_pages(1, 1);
    ws.set_margins(0.2, 0.2, 0.2, 0.2, 0.1, 0.1);

    for c in 0..NUM_COLS_CORP {
        ws.set_column_width(c, 2.3).map_err(err_xl)?;
    }

    let tot = totales(meses);
    let multa_imss = datos.multa_imss;
    let multa_rcv = datos.multa_rcv;
    let total_imss_corp = tot.imss.total() + multa_imss;
    let total_rcv_corp = tot.rcv.total() + multa_rcv;
    let sum_multas = multa_imss + multa_rcv;

    let subdelegacion = valor_o_respaldo(&datos.subdelegacion, &meta.subdelegacion).to_uppercase();
    let razon = valor_o_respaldo(&datos.razon_social, &meta.cliente_nombre).to_uppercase();
    let folio = valor_o_respaldo(&datos.folio, &meta.revision_folio);
    let registro = limpio_alfanum(valor_o_respaldo(&datos.registro, &meta.rp_registro));
    let curp = limpio_alfanum(&datos.curp);
    let rfc = limpio_alfanum(valor_o_respaldo(&datos.rfc, &meta.rfc));
    let representante =
        valor_o_respaldo(&datos.representante, &meta.representante_legal).to_uppercase();

    // Formatos reutilizables del CORP-02
    let fmt_inst_bold = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let fmt_inst_sub = Format::new()
        .set_font_size(7.5)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let fmt_corp_box = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let fmt_lbl = Format::new()
        .set_font_size(5.5)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::Top)
        .set_text_wrap();
    let fmt_lbl_bold = Format::new()
        .set_bold()
        .set_font_size(6.5)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap();
    let fmt_lbl_izq = Format::new()
        .set_bold()
        .set_font_size(6.5)
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap();
    let fmt_val_linea = Format::new()
        .set_font_size(8.5)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap()
        .set_border_bottom(FormatBorder::Thin);
    let fmt_gris_uso = Format::new()
        .set_bold()
        .set_font_size(5)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap()
        .set_background_color(Color::RGB(0xD9D9D9))
        .set_border(FormatBorder::Thin);
    let fmt_cop_lbl = Format::new()
        .set_indent(1)
        .set_font_size(6)
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap()
        .set_border(FormatBorder::Thin);
    let fmt_cop_lbl_tot = fmt_cop_lbl.clone().set_indent(0).set_bold().set_align(FormatAlign::Center);
    let fmt_cop_val = Format::new()
        .set_indent(1)
        .set_font_size(8)
        .set_num_format(FORMATO_MONEDA_CORP)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let fmt_cop_val_tot = fmt_cop_val.clone().set_bold();
    let fmt_seccion_hdr = Format::new()
        .set_font_size(6.5)
        .set_bold()
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border_top(FormatBorder::Medium)
        .set_border_left(FormatBorder::Medium)
        .set_border_right(FormatBorder::Medium);
    let fmt_doc_txt = Format::new()
        .set_font_size(6.5)
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap()
        .set_border(FormatBorder::Thin);
    let fmt_doc_num = Format::new()
        .set_bold()
        .set_font_size(7)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let fmt_circulo = Format::new()
        .set_bold()
        .set_font_size(9)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let fmt_vertical = Format::new()
        .set_font_size(5.5)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap()
        .set_rotation(-90)
        .set_border(FormatBorder::Thin);
    let fmt_obs = Format::new()
        .set_font_size(7.5)
        .set_border(FormatBorder::Thin);
    let fmt_protesta = Format::new()
        .set_font_size(6)
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap()
        .set_border(FormatBorder::Thin);
    let fmt_imss_box = Format::new()
        .set_font_size(6)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::Top)
        .set_border(FormatBorder::Thin);

    // ── Bloque 1: Encabezado institucional (filas 0..=6) ──
    alto(ws, 0, 14.0)?;
    alto(ws, 1, 11.0)?;
    alto(ws, 2, 11.0)?;
    alto(ws, 3, 11.0)?;
    alto(ws, 4, 14.0)?;
    alto(ws, 5, 16.0)?;
    alto(ws, 6, 15.0)?;

    // Logotipo IMSS embebido
    let logo = Image::new_from_buffer(LOGO_IMSS_BYTES)
        .map_err(|e| format!("No se pudo cargar el logotipo IMSS: {e}"))?
        .set_scale_to_size(68, 86, true);
    ws.insert_image_with_offset(0, 0, &logo, 4, 2)
        .map_err(err_xl)?;

    ws.merge_range(0, 6, 0, 34, "INSTITUTO MEXICANO DEL SEGURO SOCIAL", &fmt_inst_bold)
        .map_err(err_xl)?;
    ws.merge_range(1, 6, 1, 34, "DIRECCIÓN DE INCORPORACIÓN Y RECAUDACIÓN", &fmt_inst_sub)
        .map_err(err_xl)?;
    ws.merge_range(2, 6, 2, 34, "UNIDAD DE FISCALIZACIÓN Y COBRANZA", &fmt_inst_sub)
        .map_err(err_xl)?;
    ws.merge_range(3, 6, 3, 34, "COORDINACIÓN DE CORRECCIÓN Y DICTAMEN", &fmt_inst_sub)
        .map_err(err_xl)?;

    ws.merge_range(1, 36, 2, 44, "CORP-02", &fmt_corp_box)
        .map_err(err_xl)?;

    ws.merge_range(4, 6, 4, 34, "PRESENTACIÓN DE LA CORRECCIÓN PATRONAL", &fmt_inst_bold)
        .map_err(err_xl)?;
    ws.merge_range(
        4,
        36,
        5,
        44,
        "PARA USO EXCLUSIVO DEL I.M.S.S.\nNO. DE PRESENTACIÓN",
        &fmt_gris_uso,
    )
    .map_err(err_xl)?;

    ws.merge_range(5, 0, 5, 13, "UNIDAD ADMINISTRATIVA (SUBDELEGACIÓN)", &fmt_lbl_izq)
        .map_err(err_xl)?;
    ws.merge_range(5, 14, 5, 33, &subdelegacion, &fmt_val_linea)
        .map_err(err_xl)?;

    escribir_casillas(ws, 6, 36, 9, "", false, "No. de presentación", &mut avisos)?;

    // ── Bloque 2: Razón social, folio, registro, CURP, RFC (filas 8..=12) ──
    alto(ws, 7, 6.0)?;
    alto(ws, 8, altura_para_texto(&razon, 58, 12.0, 18.0))?;
    alto(ws, 9, 10.0)?;
    alto(ws, 10, 15.0)?;
    alto(ws, 11, 10.0)?;

    ws.merge_range(8, 0, 8, 30, &razon, &fmt_val_linea)
        .map_err(err_xl)?;
    ws.merge_range(8, 32, 8, 45, folio, &fmt_val_linea)
        .map_err(err_xl)?;
    ws.merge_range(9, 0, 9, 30, "NOMBRE, DENOMINACIÓN O RAZÓN SOCIAL", &fmt_lbl)
        .map_err(err_xl)?;
    ws.merge_range(9, 32, 9, 45, "FOLIO DE CORRECCIÓN", &fmt_lbl)
        .map_err(err_xl)?;

    // Registro patronal: 10 caracteres + gap + dígito verificador
    let reg_len = registro.chars().count();
    if reg_len > 11 {
        avisos.push(format!(
            "Registro patronal: {reg_len} caracteres en 11 casillas"
        ));
    }
    let reg_base: String = registro.chars().take(10).collect();
    let reg_dv: String = registro.chars().nth(10).map(|c| c.to_string()).unwrap_or_default();
    escribir_casillas(ws, 10, 0, 10, &reg_base, false, "Registro patronal", &mut avisos)?;
    escribir_casillas(
        ws,
        10,
        11,
        1,
        &reg_dv,
        false,
        "Dígito verificador del registro patronal",
        &mut avisos,
    )?;
    // CURP: 18 casillas
    escribir_casillas(ws, 10, 13, 18, &curp, false, "CURP", &mut avisos)?;
    // RFC: 10 casillas + gap + 3 homoclave (moral 12 deja casilla 10 vacía)
    let rfc_chars: Vec<char> = rfc.chars().collect();
    if rfc_chars.len() > 13 {
        avisos.push(format!(
            "RFC: {} caracteres en 13 casillas",
            rfc_chars.len()
        ));
    }
    let (rfc_base, rfc_homo): (String, String) = if rfc_chars.len() == 12 {
        (
            rfc_chars[..9].iter().collect(),
            rfc_chars[9..12].iter().collect(),
        )
    } else if rfc_chars.len() >= 13 {
        (
            rfc_chars[..10].iter().collect(),
            rfc_chars[10..13].iter().collect(),
        )
    } else {
        (rfc.clone(), String::new())
    };
    escribir_casillas(ws, 10, 32, 10, &rfc_base, false, "RFC", &mut avisos)?;
    escribir_casillas(ws, 10, 43, 3, &rfc_homo, false, "RFC (homoclave)", &mut avisos)?;

    ws.merge_range(11, 0, 11, 9, "NÚMERO DE REGISTRO PATRONAL", &fmt_lbl)
        .map_err(err_xl)?;
    ws.merge_range(11, 10, 11, 12, "DÍG. VER.", &fmt_lbl)
        .map_err(err_xl)?;
    ws.merge_range(11, 13, 11, 30, "CLAVE ÚNICA DE REGISTRO DE POBLACIÓN", &fmt_lbl)
        .map_err(err_xl)?;
    ws.merge_range(11, 32, 11, 45, "REGISTRO FEDERAL DE CONTRIBUYENTES", &fmt_lbl)
        .map_err(err_xl)?;

    // ── Bloque 3: Domicilio fiscal (filas 13..=20) ──
    alto(ws, 12, 6.0)?;
    ws.merge_range(13, 0, 13, 45, "DOMICILIO FISCAL", &fmt_seccion_hdr)
        .map_err(err_xl)?;
    alto(ws, 13, 12.0)?;

    let f_calle = datos.fiscal.calle.trim().to_uppercase();
    let f_ext = datos.fiscal.num_ext.trim().to_uppercase();
    let f_int = datos.fiscal.num_int.trim().to_uppercase();
    let f_col = datos.fiscal.colonia.trim().to_uppercase();
    let f_mun = datos.fiscal.municipio.trim().to_uppercase();
    let f_loc = datos.fiscal.localidad.trim().to_uppercase();
    let f_ent = datos.fiscal.entidad.trim().to_uppercase();
    let f_cp = datos.fiscal.cp.trim().to_uppercase();

    let h_f1 = altura_para_texto(&f_calle, 36, 11.0, 17.0)
        .max(altura_para_texto(&f_col, 28, 11.0, 17.0))
        .max(altura_para_texto(&f_ext, 10, 11.0, 17.0))
        .max(altura_para_texto(&f_int, 10, 11.0, 17.0));
    alto(ws, 14, h_f1)?;
    alto(ws, 15, 10.0)?;

    ws.merge_range(14, 0, 14, 18, &f_calle, &fmt_val_linea)
        .map_err(err_xl)?;
    ws.merge_range(14, 20, 14, 24, &f_ext, &fmt_val_linea)
        .map_err(err_xl)?;
    ws.merge_range(14, 26, 14, 30, &f_int, &fmt_val_linea)
        .map_err(err_xl)?;
    ws.merge_range(14, 32, 14, 45, &f_col, &fmt_val_linea)
        .map_err(err_xl)?;
    ws.merge_range(15, 0, 15, 18, "CALLE", &fmt_lbl).map_err(err_xl)?;
    ws.merge_range(15, 20, 15, 24, "NÚMERO EXTERIOR", &fmt_lbl)
        .map_err(err_xl)?;
    ws.merge_range(15, 26, 15, 30, "NÚMERO INTERIOR", &fmt_lbl)
        .map_err(err_xl)?;
    ws.merge_range(15, 32, 15, 45, "COLONIA", &fmt_lbl)
        .map_err(err_xl)?;

    let h_f2 = altura_para_texto(&f_mun, 26, 11.0, 17.0)
        .max(altura_para_texto(&f_loc, 20, 11.0, 17.0))
        .max(altura_para_texto(&f_ent, 24, 11.0, 17.0));
    alto(ws, 16, h_f2)?;
    alto(ws, 17, 10.0)?;

    ws.merge_range(16, 0, 16, 14, &f_mun, &fmt_val_linea)
        .map_err(err_xl)?;
    ws.merge_range(16, 16, 16, 26, &f_loc, &fmt_val_linea)
        .map_err(err_xl)?;
    ws.merge_range(16, 28, 16, 39, &f_ent, &fmt_val_linea)
        .map_err(err_xl)?;
    ws.merge_range(16, 41, 16, 45, &f_cp, &fmt_val_linea)
        .map_err(err_xl)?;
    ws.merge_range(17, 0, 17, 14, "MUNICIPIO O DELEGACIÓN EN EL D.F.", &fmt_lbl)
        .map_err(err_xl)?;
    ws.merge_range(17, 16, 17, 26, "LOCALIDAD", &fmt_lbl)
        .map_err(err_xl)?;
    ws.merge_range(17, 28, 17, 39, "ENTIDAD FEDERATIVA", &fmt_lbl)
        .map_err(err_xl)?;
    ws.merge_range(17, 41, 17, 45, "CÓDIGO POSTAL", &fmt_lbl)
        .map_err(err_xl)?;

    alto(ws, 18, 16.0)?;
    alto(ws, 19, 10.0)?;
    ws.merge_range(18, 0, 18, 20, datos.telefono.trim(), &fmt_val_linea)
        .map_err(err_xl)?;
    ws.merge_range(18, 23, 18, 45, datos.correo.trim(), &fmt_val_linea)
        .map_err(err_xl)?;
    ws.merge_range(19, 0, 19, 20, "TELÉFONO", &fmt_lbl)
        .map_err(err_xl)?;
    ws.merge_range(19, 23, 19, 45, "CORREO ELECTRÓNICO", &fmt_lbl)
        .map_err(err_xl)?;

    // ── Bloque 4: Corrección / Periodo / Trabajadores (filas 21..=26) ──
    alto(ws, 20, 6.0)?;
    alto(ws, 21, 16.0)?;
    alto(ws, 22, 9.0)?;
    alto(ws, 23, 16.0)?;
    alto(ws, 24, 9.0)?;
    alto(ws, 25, 16.0)?;

    ws.merge_range(21, 0, 21, 4, "CORRECCIÓN:", &fmt_lbl_izq)
        .map_err(err_xl)?;
    ws.write_string_with_format(21, 5, if datos.espontanea { "X" } else { "" }, &fmt_circulo)
        .map_err(err_xl)?;
    ws.merge_range(21, 6, 21, 10, "ESPONTÁNEA", &fmt_lbl_izq)
        .map_err(err_xl)?;
    ws.merge_range(
        21,
        11,
        21,
        16,
        "NOTIFICACIÓN DE\nLA AUTORIZACIÓN",
        &fmt_lbl_bold,
    )
    .map_err(err_xl)?;
    escribir_fecha_casillas(ws, 21, 17, None, "Notificación de la autorización", &mut avisos)?;
    escribir_etiqueta_fecha(ws, 22, 17, &fmt_lbl)?;

    ws.write_string_with_format(
        21,
        28,
        if !datos.espontanea { "X" } else { "" },
        &fmt_circulo,
    )
    .map_err(err_xl)?;
    ws.merge_range(21, 29, 21, 32, "POR\nINVITACIÓN", &fmt_lbl_izq)
        .map_err(err_xl)?;
    ws.merge_range(21, 33, 21, 35, "FECHA DE\nACEPTACIÓN", &fmt_lbl_bold)
        .map_err(err_xl)?;
    escribir_fecha_casillas(ws, 21, 36, None, "Fecha de aceptación", &mut avisos)?;
    escribir_etiqueta_fecha(ws, 22, 36, &fmt_lbl)?;

    ws.merge_range(
        23,
        0,
        23,
        10,
        "EJERCICIO O PERIODO REGULARIZADO",
        &fmt_lbl_izq,
    )
    .map_err(err_xl)?;
    escribir_fecha_casillas(ws, 23, 11, datos.periodo_inicio, "Inicio del periodo", &mut avisos)?;
    escribir_etiqueta_fecha(ws, 24, 11, &fmt_lbl)?;
    ws.merge_range(23, 21, 23, 22, "AL", &fmt_lbl_bold)
        .map_err(err_xl)?;
    escribir_fecha_casillas(ws, 23, 23, datos.periodo_fin, "Fin del periodo", &mut avisos)?;
    escribir_etiqueta_fecha(ws, 24, 23, &fmt_lbl)?;
    ws.merge_range(23, 33, 23, 35, "PRÓRROGA", &fmt_lbl_bold)
        .map_err(err_xl)?;
    escribir_fecha_casillas(ws, 23, 36, None, "Prórroga", &mut avisos)?;
    escribir_etiqueta_fecha(ws, 24, 36, &fmt_lbl)?;

    ws.merge_range(
        25,
        0,
        25,
        14,
        "NÚMERO DE TRABAJADORES REGULARIZADOS",
        &fmt_lbl_izq,
    )
    .map_err(err_xl)?;
    let trab_txt = if datos.trabajadores == 0 {
        String::new()
    } else {
        format!("{:02}", datos.trabajadores)
    };
    escribir_casillas(ws, 25, 16, 8, &trab_txt, true, "Número de trabajadores", &mut avisos)?;

    // ── Bloque 5: Total de C.O.P. pagadas (filas 27..=30) ──
    // Sin INFONAVIT: únicamente IMSS y R.C.V., enlazados a la hoja CUOTAS.
    alto(ws, 26, 6.0)?;
    alto(ws, 27, 13.0)?;
    alto(ws, 28, 17.0)?;
    alto(ws, 29, 17.0)?;
    alto(ws, 30, 17.0)?;

    ws.merge_range(
        27,
        0,
        27,
        45,
        "TOTAL DE C.O.P. PAGADAS EN LA CORRECCIÓN",
        &fmt_seccion_hdr,
    )
    .map_err(err_xl)?;

    // 5 pares: [lbl 0..=3, val 4..=8], [9..=12, 13..=17], [18..=21, 22..=26], [27..=30, 31..=35], [36..=39, 40..=45]
    let t = fila_total_cuotas_1;

    // Fila 28 (Excel 29): CUOTAS IMSS
    ws.merge_range(28, 0, 28, 3, "CUOTAS IMSS", &fmt_cop_lbl)
        .map_err(err_xl)?;
    ws.merge_range(28, 4, 28, 8, "", &fmt_cop_val).map_err(err_xl)?;
    escribir_formula_num(ws, 28, 4, format!("=CUOTAS!B{t}"), dec_f64(tot.imss.cuotas), &fmt_cop_val)?;

    ws.merge_range(28, 9, 28, 12, "ACTUALIZACIÓN", &fmt_cop_lbl)
        .map_err(err_xl)?;
    ws.merge_range(28, 13, 28, 17, "", &fmt_cop_val).map_err(err_xl)?;
    escribir_formula_num(
        ws,
        28,
        13,
        format!("=CUOTAS!C{t}"),
        dec_f64(tot.imss.actualizacion),
        &fmt_cop_val,
    )?;

    ws.merge_range(28, 18, 28, 21, "RECARGOS", &fmt_cop_lbl)
        .map_err(err_xl)?;
    ws.merge_range(28, 22, 28, 26, "", &fmt_cop_val).map_err(err_xl)?;
    escribir_formula_num(
        ws,
        28,
        22,
        format!("=CUOTAS!D{t}"),
        dec_f64(tot.imss.recargos),
        &fmt_cop_val,
    )?;

    ws.merge_range(28, 27, 28, 30, "MULTA", &fmt_cop_lbl)
        .map_err(err_xl)?;
    ws.merge_range(28, 31, 28, 35, "", &fmt_cop_val).map_err(err_xl)?;
    ws.write_number_with_format(28, 31, dec_f64(multa_imss), &fmt_cop_val)
        .map_err(err_xl)?;

    ws.merge_range(28, 36, 28, 39, "TOTAL", &fmt_cop_lbl)
        .map_err(err_xl)?;
    ws.merge_range(28, 40, 28, 45, "", &fmt_cop_val).map_err(err_xl)?;
    escribir_formula_num(
        ws,
        28,
        40,
        "=E29+N29+W29+AF29",
        dec_f64(total_imss_corp),
        &fmt_cop_val,
    )?;

    // Fila 29 (Excel 30): R.C.V.
    ws.merge_range(29, 0, 29, 3, "R.C.V.", &fmt_cop_lbl)
        .map_err(err_xl)?;
    ws.merge_range(29, 4, 29, 8, "", &fmt_cop_val).map_err(err_xl)?;
    escribir_formula_num(ws, 29, 4, format!("=CUOTAS!F{t}"), dec_f64(tot.rcv.cuotas), &fmt_cop_val)?;

    ws.merge_range(29, 9, 29, 12, "ACTUALIZACIÓN", &fmt_cop_lbl)
        .map_err(err_xl)?;
    ws.merge_range(29, 13, 29, 17, "", &fmt_cop_val).map_err(err_xl)?;
    escribir_formula_num(
        ws,
        29,
        13,
        format!("=CUOTAS!G{t}"),
        dec_f64(tot.rcv.actualizacion),
        &fmt_cop_val,
    )?;

    ws.merge_range(29, 18, 29, 21, "RECARGOS", &fmt_cop_lbl)
        .map_err(err_xl)?;
    ws.merge_range(29, 22, 29, 26, "", &fmt_cop_val).map_err(err_xl)?;
    escribir_formula_num(
        ws,
        29,
        22,
        format!("=CUOTAS!H{t}"),
        dec_f64(tot.rcv.recargos),
        &fmt_cop_val,
    )?;

    ws.merge_range(29, 27, 29, 30, "MULTA", &fmt_cop_lbl)
        .map_err(err_xl)?;
    ws.merge_range(29, 31, 29, 35, "", &fmt_cop_val).map_err(err_xl)?;
    ws.write_number_with_format(29, 31, dec_f64(multa_rcv), &fmt_cop_val)
        .map_err(err_xl)?;

    ws.merge_range(29, 36, 29, 39, "TOTAL", &fmt_cop_lbl)
        .map_err(err_xl)?;
    ws.merge_range(29, 40, 29, 45, "", &fmt_cop_val).map_err(err_xl)?;
    escribir_formula_num(
        ws,
        29,
        40,
        "=E30+N30+W30+AF30",
        dec_f64(total_rcv_corp),
        &fmt_cop_val,
    )?;

    // Fila 30 (Excel 31): TOTALES Y GRAN TOTAL (solo IMSS + R.C.V.)
    let sum_cuotas = tot.imss.cuotas + tot.rcv.cuotas;
    let sum_act = tot.imss.actualizacion + tot.rcv.actualizacion;
    let sum_rec = tot.imss.recargos + tot.rcv.recargos;
    let gran_corp = total_imss_corp + total_rcv_corp;

    ws.merge_range(30, 0, 30, 3, "TOTAL", &fmt_cop_lbl_tot)
        .map_err(err_xl)?;
    ws.merge_range(30, 4, 30, 8, "", &fmt_cop_val_tot).map_err(err_xl)?;
    escribir_formula_num(ws, 30, 4, "=E29+E30", dec_f64(sum_cuotas), &fmt_cop_val_tot)?;

    ws.merge_range(30, 9, 30, 12, "TOTAL", &fmt_cop_lbl_tot)
        .map_err(err_xl)?;
    ws.merge_range(30, 13, 30, 17, "", &fmt_cop_val_tot).map_err(err_xl)?;
    escribir_formula_num(ws, 30, 13, "=N29+N30", dec_f64(sum_act), &fmt_cop_val_tot)?;

    ws.merge_range(30, 18, 30, 21, "TOTAL", &fmt_cop_lbl_tot)
        .map_err(err_xl)?;
    ws.merge_range(30, 22, 30, 26, "", &fmt_cop_val_tot).map_err(err_xl)?;
    escribir_formula_num(ws, 30, 22, "=W29+W30", dec_f64(sum_rec), &fmt_cop_val_tot)?;

    ws.merge_range(30, 27, 30, 30, "TOTAL", &fmt_cop_lbl_tot)
        .map_err(err_xl)?;
    ws.merge_range(30, 31, 30, 35, "", &fmt_cop_val_tot).map_err(err_xl)?;
    escribir_formula_num(ws, 30, 31, "=AF29+AF30", dec_f64(sum_multas), &fmt_cop_val_tot)?;

    ws.merge_range(30, 36, 30, 39, "GRAN TOTAL", &fmt_cop_lbl_tot)
        .map_err(err_xl)?;
    ws.merge_range(30, 40, 30, 45, "", &fmt_cop_val_tot).map_err(err_xl)?;
    escribir_formula_num(ws, 30, 40, "=AO29+AO30", dec_f64(gran_corp), &fmt_cop_val_tot)?;

    // ── Bloque 6: Domicilio del centro de trabajo (filas 32..=37) ──
    alto(ws, 31, 6.0)?;
    ws.merge_range(32, 0, 32, 45, "DOMICILIO DEL CENTRO DE TRABAJO", &fmt_seccion_hdr)
        .map_err(err_xl)?;
    alto(ws, 32, 12.0)?;

    let c_calle = datos.centro.calle.trim().to_uppercase();
    let c_ext = datos.centro.num_ext.trim().to_uppercase();
    let c_int = datos.centro.num_int.trim().to_uppercase();
    let c_col = datos.centro.colonia.trim().to_uppercase();
    let c_mun = datos.centro.municipio.trim().to_uppercase();
    let c_loc = datos.centro.localidad.trim().to_uppercase();
    let c_ent = datos.centro.entidad.trim().to_uppercase();
    let c_cp = datos.centro.cp.trim().to_uppercase();

    let h_c1 = altura_para_texto(&c_calle, 36, 11.0, 22.0)
        .max(altura_para_texto(&c_col, 28, 11.0, 22.0))
        .max(altura_para_texto(&c_ext, 10, 11.0, 22.0))
        .max(altura_para_texto(&c_int, 10, 11.0, 22.0));
    alto(ws, 33, h_c1)?;
    alto(ws, 34, 10.0)?;

    ws.merge_range(33, 0, 33, 18, &c_calle, &fmt_val_linea)
        .map_err(err_xl)?;
    ws.merge_range(33, 20, 33, 24, &c_ext, &fmt_val_linea)
        .map_err(err_xl)?;
    ws.merge_range(33, 26, 33, 30, &c_int, &fmt_val_linea)
        .map_err(err_xl)?;
    ws.merge_range(33, 32, 33, 45, &c_col, &fmt_val_linea)
        .map_err(err_xl)?;
    ws.merge_range(34, 0, 34, 18, "CALLE", &fmt_lbl).map_err(err_xl)?;
    ws.merge_range(34, 20, 34, 24, "NÚMERO EXTERIOR", &fmt_lbl)
        .map_err(err_xl)?;
    ws.merge_range(34, 26, 34, 30, "NÚMERO INTERIOR", &fmt_lbl)
        .map_err(err_xl)?;
    ws.merge_range(34, 32, 34, 45, "COLONIA", &fmt_lbl)
        .map_err(err_xl)?;

    let h_c2 = altura_para_texto(&c_mun, 26, 11.0, 18.0)
        .max(altura_para_texto(&c_loc, 20, 11.0, 18.0))
        .max(altura_para_texto(&c_ent, 24, 11.0, 18.0));
    alto(ws, 35, h_c2)?;
    alto(ws, 36, 10.0)?;

    ws.merge_range(35, 0, 35, 14, &c_mun, &fmt_val_linea)
        .map_err(err_xl)?;
    ws.merge_range(35, 16, 35, 26, &c_loc, &fmt_val_linea)
        .map_err(err_xl)?;
    ws.merge_range(35, 28, 35, 39, &c_ent, &fmt_val_linea)
        .map_err(err_xl)?;
    ws.merge_range(35, 41, 35, 45, &c_cp, &fmt_val_linea)
        .map_err(err_xl)?;
    ws.merge_range(36, 0, 36, 14, "MUNICIPIO O DELEGACIÓN EN EL D.F.", &fmt_lbl)
        .map_err(err_xl)?;
    ws.merge_range(36, 16, 36, 26, "LOCALIDAD", &fmt_lbl)
        .map_err(err_xl)?;
    ws.merge_range(36, 28, 36, 39, "ENTIDAD FEDERATIVA", &fmt_lbl)
        .map_err(err_xl)?;
    ws.merge_range(36, 41, 36, 45, "CÓDIGO POSTAL", &fmt_lbl)
        .map_err(err_xl)?;

    // ── Bloque 7: Documentación que presenta y Observaciones (filas 38..=45) ──
    alto(ws, 37, 6.0)?;
    ws.merge_range(38, 0, 38, 45, "DOCUMENTACIÓN QUE PRESENTA", &fmt_seccion_hdr)
        .map_err(err_xl)?;
    alto(ws, 38, 12.0)?;

    let docs = [
        "COMPROBANTE DE PAGO O DEL TRÁMITE DEL PAGO DIFERIDO O EN PARCIALIDADES DE LAS DIFERENCIAS AUTODETERMINADAS",
        "COMPROBANTE DE LA PRESENTACIÓN DE LOS AVISOS AFILIATORIOS, DERIVADOS DE LA CORRECCIÓN",
        "DOCUMENTACIÓN QUE SUSTENTA LA CORRECCIÓN",
    ];
    for (i, texto) in docs.iter().enumerate() {
        let r = 39 + i as u32;
        alto(ws, r, 20.0)?;
        ws.merge_range(r, 0, r, 1, &format!("{}.", i + 1), &fmt_doc_num)
            .map_err(err_xl)?;
        ws.merge_range(r, 2, r, 41, *texto, &fmt_doc_txt)
            .map_err(err_xl)?;
        ws.merge_range(r, 42, r, 43, "○", &fmt_circulo)
            .map_err(err_xl)?;
    }
    ws.merge_range(
        39,
        44,
        41,
        45,
        "PARA USO EXCLUSIVO DEL IMSS",
        &fmt_vertical,
    )
    .map_err(err_xl)?;

    alto(ws, 42, 12.0)?;
    ws.merge_range(42, 0, 42, 45, "OBSERVACIONES", &fmt_seccion_hdr)
        .map_err(err_xl)?;
    let obs = datos.observaciones.trim();
    if obs.is_empty() {
        for r in 43..=45 {
            alto(ws, r, 14.0)?;
            ws.merge_range(r, 0, r, 45, "", &fmt_obs).map_err(err_xl)?;
        }
    } else {
        let fmt_obs_texto = fmt_obs
            .clone()
            .set_align(FormatAlign::Left)
            .set_align(FormatAlign::Top)
            .set_text_wrap();
        // Excel guarda el alto en pasos de 0.75 puntos y redondea: se sube al paso siguiente para no cortar texto.
        let alto_obs = altura_para_texto(obs, 90, 11.0, 42.0);
        let alto_fila = (alto_obs / 3.0 * FACTOR_ALTO / 0.75).ceil() * 0.75 / FACTOR_ALTO;
        for r in 43..=45 {
            alto(ws, r, alto_fila)?;
        }
        ws.merge_range(43, 0, 45, 45, "", &fmt_obs_texto)
            .map_err(err_xl)?;
        // Escribir como cadena explícita evita que un texto que inicie con «=» se interprete como fórmula.
        ws.write_string_with_format(43, 0, obs, &fmt_obs_texto)
            .map_err(err_xl)?;
    }

    // ── Bloque 8: Manifiesto bajo protesta, firma, lugar/fecha y recuadro IMSS (filas 47..=53) ──
    alto(ws, 46, 6.0)?;
    alto(ws, 47, 38.0)?;
    alto(ws, 48, 22.0)?;
    alto(ws, 49, 14.0)?;
    alto(ws, 50, 10.0)?;
    alto(ws, 51, 16.0)?;
    alto(ws, 52, 10.0)?;
    alto(ws, 53, 12.0)?;

    ws.merge_range(
        47,
        0,
        47,
        33,
        "MANIFIESTO BAJO PROTESTA DE DECIR VERDAD QUE LA INFORMACIÓN Y DOCUMENTACIÓN PRESENTADA \
         EN ESTA CORRECCIÓN ES CIERTA, DETERMINÁNDOSE CON ESTRICTO APEGO A LA LEY DEL SEGURO \
         SOCIAL Y SUS REGLAMENTOS, LA QUE SE PRESENTA ANTE EL IMSS, EN LOS TÉRMINOS DEL ARTÍCULO \
         180 DEL REGLAMENTO DE LA LEY DEL SEGURO SOCIAL EN MATERIA DE AFILIACIÓN, CLASIFICACIÓN \
         DE EMPRESAS, RECAUDACIÓN Y FISCALIZACIÓN",
        &fmt_protesta,
    )
    .map_err(err_xl)?;

    // Espacio para firma y nombre
    ws.merge_range(48, 0, 48, 33, "", &Format::new().set_border_left(FormatBorder::Thin).set_border_right(FormatBorder::Thin))
        .map_err(err_xl)?;
    ws.merge_range(49, 0, 49, 33, &representante, &fmt_val_linea.clone().set_border_left(FormatBorder::Thin).set_border_right(FormatBorder::Thin))
        .map_err(err_xl)?;
    ws.merge_range(
        50,
        0,
        50,
        33,
        "NOMBRE Y FIRMA DEL PATRÓN O REPRESENTANTE LEGAL",
        &fmt_lbl.clone().set_border_left(FormatBorder::Thin).set_border_right(FormatBorder::Thin),
    )
    .map_err(err_xl)?;

    let lugar = datos.lugar.trim().to_uppercase();
    ws.merge_range(
        51,
        0,
        51,
        19,
        &lugar,
        &fmt_val_linea.clone().set_border_left(FormatBorder::Thin),
    )
    .map_err(err_xl)?;
    ws.merge_range(
        52,
        0,
        52,
        19,
        "LUGAR",
        &fmt_lbl.clone().set_border_left(FormatBorder::Thin).set_border_bottom(FormatBorder::Thin),
    )
    .map_err(err_xl)?;

    let (dia_s, mes_s, anio_s) = match datos.fecha {
        Some(f) => (
            format!("{:02}", f.day()),
            format!("{:02}", f.month()),
            format!("{:04}", f.year()),
        ),
        None => (String::new(), String::new(), String::new()),
    };
    ws.merge_range(51, 21, 51, 23, &dia_s, &fmt_val_linea)
        .map_err(err_xl)?;
    ws.merge_range(51, 25, 51, 27, &mes_s, &fmt_val_linea)
        .map_err(err_xl)?;
    ws.merge_range(
        51,
        29,
        51,
        33,
        &anio_s,
        &fmt_val_linea.clone().set_border_right(FormatBorder::Thin),
    )
    .map_err(err_xl)?;
    let fmt_lbl_b = fmt_lbl.clone().set_border_bottom(FormatBorder::Thin);
    ws.write_blank(52, 20, &fmt_lbl_b).map_err(err_xl)?;
    ws.merge_range(52, 21, 52, 23, "DÍA", &fmt_lbl_b)
        .map_err(err_xl)?;
    ws.write_blank(52, 24, &fmt_lbl_b).map_err(err_xl)?;
    ws.merge_range(52, 25, 52, 27, "MES", &fmt_lbl_b)
        .map_err(err_xl)?;
    ws.write_blank(52, 28, &fmt_lbl_b).map_err(err_xl)?;
    ws.merge_range(
        52,
        29,
        52,
        33,
        "AÑO",
        &fmt_lbl_b.clone().set_border_right(FormatBorder::Thin),
    )
    .map_err(err_xl)?;

    // Recuadro derecho exclusivo del IMSS
    ws.merge_range(47, 34, 52, 45, "PARA USO EXCLUSIVO DEL IMSS", &fmt_imss_box)
        .map_err(err_xl)?;

    ws.merge_range(
        53,
        0,
        53,
        33,
        "ANTES DE LLENAR VER INSTRUCTIVO",
        &fmt_lbl_izq.clone().set_font_size(5.5),
    )
    .map_err(err_xl)?;
    ws.merge_range(53, 34, 53, 45, "SE PRESENTA POR", &fmt_lbl.clone().set_font_size(5.5))
        .map_err(err_xl)?;

    Ok(avisos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::corp02::Domicilio;
    use crate::cuotas_diferencias::Rama;
    use calamine::{open_workbook, Data, Reader, Xlsx};
    use chrono::NaiveDate;

    fn d_num(v: &str) -> Decimal {
        v.parse::<Decimal>().unwrap()
    }

    fn dato_f64(rango: &calamine::Range<Data>, fila_1: u32, col_0: u32) -> f64 {
        match rango.get_value((fila_1 - 1, col_0)) {
            Some(Data::Float(v)) => *v,
            Some(Data::Int(v)) => *v as f64,
            otro => panic!("Se esperaba número en fila {fila_1} col {col_0}, se obtuvo {otro:?}"),
        }
    }

    fn formula_str(rango: &calamine::Range<String>, fila_1: u32, col_0: u32) -> String {
        rango
            .get_value((fila_1 - 1, col_0))
            .cloned()
            .unwrap_or_default()
    }

    fn sin_errores(rango: &calamine::Range<Data>, hoja: &str) {
        for (r, fila) in rango.rows().enumerate() {
            for (c, celda) in fila.iter().enumerate() {
                if let Data::Error(e) = celda {
                    panic!("Error de fórmula en hoja {hoja} ({}, {}): {e:?}", r + 1, c + 1);
                }
            }
        }
    }

    #[test]
    fn exportar_cuotas_y_corp02_formulas_y_valores() {
        // Con CORP02_SALIDA=<carpeta> el libro se conserva para revisarlo a la vista
        let dir = tempfile::tempdir().unwrap();
        let carpeta = std::env::var_os("CORP02_SALIDA").map_or(dir.path().to_path_buf(), Into::into);
        let ruta = carpeta.join("cuotas_corp02.xlsx");

        let meta = ReporteFinalHeaderMeta {
            delegacion: "COAHUILA".into(),
            subdelegacion: "SALTILLO".into(),
            cliente_nombre: "EMPRESA DE PRUEBA SA DE CV".into(),
            rp_registro: "A0000000101".into(),
            rfc: "ABC010101AB1".into(),
            periodo_obra: "01/06/2025 AL 31/07/2025".into(),
            representante_legal: "REPRESENTANTE DE PRUEBA".into(),
            revision_folio: "0000/CCE/2026/0001".into(),
        };
        let datos = DatosCorp02 {
            subdelegacion: "SALTILLO".into(),
            razon_social: "EMPRESA DE PRUEBA SA DE CV".into(),
            folio: "0000/CCE/2026/0001".into(),
            registro: "A0000000101".into(),
            curp: String::new(),
            rfc: "ABC010101AB1".into(),
            fiscal: Domicilio {
                calle: "CALLE PRUEBA".into(),
                num_ext: "126".into(),
                num_int: String::new(),
                colonia: "CENTRO".into(),
                municipio: "SALTILLO".into(),
                localidad: "SALTILLO".into(),
                entidad: "COAHUILA".into(),
                cp: "25000".into(),
            },
            telefono: "8440000000".into(),
            correo: "correo@ejemplo.com".into(),
            espontanea: true,
            periodo_inicio: NaiveDate::from_ymd_opt(2025, 6, 1),
            periodo_fin: NaiveDate::from_ymd_opt(2025, 7, 31),
            trabajadores: 2,
            centro: Domicilio {
                calle: "AVENIDA INDUSTRIAL".into(),
                num_ext: "100".into(),
                num_int: "2".into(),
                colonia: "ZONA INDUSTRIAL".into(),
                municipio: "RAMOS ARIZPE".into(),
                localidad: "RAMOS ARIZPE".into(),
                entidad: "COAHUILA".into(),
                cp: "25900".into(),
            },
            representante: "REPRESENTANTE DE PRUEBA".into(),
            lugar: "SALTILLO, COAHUILA".into(),
            fecha: NaiveDate::from_ymd_opt(2026, 12, 7),
            ..Default::default()
        };
        let meses = vec![
            CuotaMes {
                anio: 2025,
                mes: 6,
                fecha_proceso: NaiveDate::from_ymd_opt(2026, 12, 1),
                rfc: "ABC010101AB1".into(),
                registro: "A0000000101".into(),
                archivo: "jun.pdf".into(),
                imss: Rama {
                    cuotas: d_num("100.00"),
                    actualizacion: d_num("5.00"),
                    recargos: d_num("10.00"),
                },
                rcv: Rama {
                    cuotas: d_num("80.00"),
                    actualizacion: d_num("4.00"),
                    recargos: d_num("8.00"),
                },
                infonavit: Rama {
                    cuotas: d_num("20.00"),
                    actualizacion: d_num("1.00"),
                    recargos: d_num("2.00"),
                },
                guarderias: d_num("10.00"),
                escaneado: false,
            },
            CuotaMes {
                anio: 2025,
                mes: 7,
                fecha_proceso: NaiveDate::from_ymd_opt(2026, 12, 1),
                rfc: "ABC010101AB1".into(),
                registro: "A0000000101".into(),
                archivo: "jul.pdf".into(),
                imss: Rama {
                    cuotas: d_num("50.00"),
                    actualizacion: d_num("2.50"),
                    recargos: d_num("5.00"),
                },
                rcv: Rama::default(),
                infonavit: Rama::default(),
                guarderias: d_num("5.00"),
                escaneado: false,
            },
        ];
        exportar(&ruta, &datos, &meta, &meses, Some(1501.00)).unwrap();

        let mut wb: Xlsx<_> = open_workbook(&ruta).expect("Debe abrirse con calamine");
        assert_eq!(wb.sheet_names(), vec!["CUOTAS", "CORP-02"]);

        let c_data = wb.worksheet_range("CUOTAS").unwrap();
        let c_form = wb.worksheet_formula("CUOTAS").unwrap();
        sin_errores(&c_data, "CUOTAS");

        // Fila 13 = TOTAL (11=jun, 12=jul)
        assert_eq!(formula_str(&c_form, 11, 4), "B11+C11+D11");
        assert_eq!(formula_str(&c_form, 13, 1), "SUM(B11:B12)");
        assert!((dato_f64(&c_data, 13, 1) - 150.0).abs() < 0.001);
        assert!((dato_f64(&c_data, 13, 4) - 172.5).abs() < 0.001);
        assert!((dato_f64(&c_data, 13, 8) - 92.0).abs() < 0.001);
        assert!((dato_f64(&c_data, 13, 12) - 23.0).abs() < 0.001);
        assert!((dato_f64(&c_data, 13, 13) - 287.5).abs() < 0.001);
        assert!((dato_f64(&c_data, 13, 14) - 15.0).abs() < 0.001);
        assert_eq!(formula_str(&c_form, 14, 14), "O13/1%");
        assert!((dato_f64(&c_data, 14, 14) - 1500.0).abs() < 0.001);
        assert!((dato_f64(&c_data, 15, 14) - 1501.0).abs() < 0.001);
        assert_eq!(formula_str(&c_form, 16, 14), "O14-O15");
        assert!((dato_f64(&c_data, 16, 14) - (-1.0)).abs() < 0.001);

        let k_data = wb.worksheet_range("CORP-02").unwrap();
        let k_form = wb.worksheet_formula("CORP-02").unwrap();
        sin_errores(&k_data, "CORP-02");

        // En CORP-02 NO entra INFONAVIT: 172.50 + 92.00 = 264.50
        assert_eq!(formula_str(&k_form, 29, 4), "CUOTAS!B13");
        assert_eq!(formula_str(&k_form, 30, 4), "CUOTAS!F13");
        assert_eq!(formula_str(&k_form, 31, 40), "AO29+AO30");
        assert!((dato_f64(&k_data, 29, 31) - 0.0).abs() < 0.001);
        assert!((dato_f64(&k_data, 30, 31) - 0.0).abs() < 0.001);
        assert!((dato_f64(&k_data, 31, 31) - 0.0).abs() < 0.001);
        assert!((dato_f64(&k_data, 29, 40) - 172.5).abs() < 0.001);
        assert!((dato_f64(&k_data, 30, 40) - 92.0).abs() < 0.001);
        assert!((dato_f64(&k_data, 31, 40) - 264.5).abs() < 0.001);

        // Sin observaciones, las filas 43..=45 (Excel 44..=46) quedan separadas como antes.
        let sheet2_xml = leer_parte_xlsx(&ruta, "xl/worksheets/sheet2.xml");
        assert!(sheet2_xml.contains(r#"ref="A44:AT44""#));
        assert!(sheet2_xml.contains(r#"ref="A45:AT45""#));
        assert!(sheet2_xml.contains(r#"ref="A46:AT46""#));
        assert!(!sheet2_xml.contains(r#"ref="A44:AT46""#));
    }

    fn leer_parte_xlsx(ruta: &Path, parte: &str) -> String {
        use std::io::Read;
        let archivo = std::fs::File::open(ruta).unwrap();
        let mut zip = zip::ZipArchive::new(archivo).unwrap();
        let mut xml = String::new();
        zip.by_name(parte).unwrap().read_to_string(&mut xml).unwrap();
        xml
    }

    #[test]
    fn exportar_corp02_con_multa_y_observaciones_como_cadena() {
        let dir = tempfile::tempdir().unwrap();
        let ruta = dir.path().join("corp02_multa_obs.xlsx");

        let meta = ReporteFinalHeaderMeta {
            delegacion: "COAHUILA".into(),
            subdelegacion: "SALTILLO".into(),
            cliente_nombre: "EMPRESA DE PRUEBA SA DE CV".into(),
            rp_registro: "A0000000101".into(),
            rfc: "ABC010101AB1".into(),
            periodo_obra: "01/06/2025 AL 30/06/2025".into(),
            representante_legal: "REPRESENTANTE DE PRUEBA".into(),
            revision_folio: "0000/CCE/2026/0002".into(),
        };
        let prefijo = "=SUM(A1:A2) ";
        let obs = format!("{prefijo}{}", "x".repeat(300 - prefijo.chars().count()));
        assert_eq!(obs.chars().count(), 300);

        let datos = DatosCorp02 {
            subdelegacion: "SALTILLO".into(),
            razon_social: "EMPRESA DE PRUEBA SA DE CV".into(),
            folio: "0000/CCE/2026/0002".into(),
            registro: "A0000000101".into(),
            rfc: "ABC010101AB1".into(),
            multa_imss: d_num("1250.50"),
            multa_rcv: d_num("340.25"),
            observaciones: obs.clone(),
            ..Default::default()
        };
        let meses = vec![CuotaMes {
            anio: 2025,
            mes: 6,
            fecha_proceso: NaiveDate::from_ymd_opt(2026, 12, 1),
            rfc: "ABC010101AB1".into(),
            registro: "A0000000101".into(),
            archivo: "jun.pdf".into(),
            imss: Rama {
                cuotas: d_num("100.00"),
                actualizacion: d_num("5.00"),
                recargos: d_num("10.00"),
            },
            rcv: Rama {
                cuotas: d_num("80.00"),
                actualizacion: d_num("4.00"),
                recargos: d_num("8.00"),
            },
            guarderias: d_num("10.00"),
            ..Default::default()
        }];

        exportar(&ruta, &datos, &meta, &meses, None).unwrap();
        // Para revisar el impreso a la vista: DOCU_MUESTRAS=<carpeta>.
        if let Ok(carpeta) = std::env::var("DOCU_MUESTRAS") {
            let texto = "SE ANEXA COMPROBANTE DE PAGO DE LAS DIFERENCIAS DETERMINADAS Y RELACIÓN DE TRABAJADORES. ".repeat(4);
            let muestra = DatosCorp02 { observaciones: texto.chars().take(300).collect(), ..datos.clone() };
            exportar(&Path::new(&carpeta).join("corp02_multa_obs.xlsx"), &muestra, &meta, &meses, None).unwrap();
        }

        let mut wb: Xlsx<_> = open_workbook(&ruta).expect("Debe abrirse con calamine");
        let k_data = wb.worksheet_range("CORP-02").unwrap();
        let k_form = wb.worksheet_formula("CORP-02").unwrap();
        sin_errores(&k_data, "CORP-02");

        // Multas en AF29 y AF30, y valores guardados junto a las fórmulas actualizados.
        assert!((dato_f64(&k_data, 29, 31) - 1250.50).abs() < 0.001);
        assert!((dato_f64(&k_data, 30, 31) - 340.25).abs() < 0.001);
        assert_eq!(formula_str(&k_form, 31, 31), "AF29+AF30");
        assert!((dato_f64(&k_data, 31, 31) - 1590.75).abs() < 0.001);
        assert!((dato_f64(&k_data, 29, 40) - 1365.50).abs() < 0.001);
        assert!((dato_f64(&k_data, 30, 40) - 432.25).abs() < 0.001);
        assert!((dato_f64(&k_data, 31, 40) - 1797.75).abs() < 0.001);

        // Observaciones leídas como texto literal (sin evaluar «=SUM(...)»).
        assert_eq!(k_data.get_value((43, 0)), Some(&Data::String(obs)));

        let sheet2_xml = leer_parte_xlsx(&ruta, "xl/worksheets/sheet2.xml");
        let styles_xml = leer_parte_xlsx(&ruta, "xl/styles.xml");
        let doc = roxmltree::Document::parse(&sheet2_xml).unwrap();
        let estilos = roxmltree::Document::parse(&styles_xml).unwrap();

        assert!(
            doc.descendants()
                .any(|n| n.has_tag_name("mergeCell") && n.attribute("ref") == Some("A44:AT46")),
            "las filas 44 a 46 deben combinarse en A44:AT46"
        );

        let page_setup_pr = doc.descendants().find(|n| n.has_tag_name("pageSetUpPr")).unwrap();
        assert_eq!(page_setup_pr.attribute("fitToPage"), Some("1"));
        let page_setup = doc.descendants().find(|n| n.has_tag_name("pageSetup")).unwrap();
        assert_eq!(page_setup.attribute("orientation"), Some("portrait"));
        assert!(matches!(page_setup.attribute("fitToWidth"), None | Some("1")));
        assert!(matches!(page_setup.attribute("fitToHeight"), None | Some("1")));

        let alto_total_obs: f64 = [44, 45, 46]
            .into_iter()
            .map(|r| {
                doc.descendants()
                    .find(|n| n.has_tag_name("row") && n.attribute("r") == Some(&r.to_string()))
                    .unwrap()
                    .attribute("ht")
                    .unwrap()
                    .parse::<f64>()
                    .unwrap()
            })
            .sum();
        assert!(
            alto_total_obs >= 44.0 * FACTOR_ALTO - 0.1,
            "alto insuficiente para 300 caracteres: {alto_total_obs}"
        );

        let celda_a44 = doc
            .descendants()
            .find(|n| n.has_tag_name("c") && n.attribute("r") == Some("A44"))
            .unwrap();
        assert!(
            !celda_a44.children().any(|n| n.has_tag_name("f")),
            "A44 no debe contener una fórmula"
        );
        assert!(matches!(celda_a44.attribute("t"), Some("s" | "str" | "inlineStr")));

        let s_idx: usize = celda_a44.attribute("s").unwrap().parse().unwrap();
        let cell_xfs = estilos.descendants().find(|n| n.has_tag_name("cellXfs")).unwrap();
        let xf = cell_xfs
            .children()
            .filter(|n| n.has_tag_name("xf"))
            .nth(s_idx)
            .unwrap();
        let align = xf.children().find(|n| n.has_tag_name("alignment")).unwrap();
        assert_eq!(align.attribute("horizontal"), Some("left"));
        assert_eq!(align.attribute("vertical"), Some("top"));
        assert_eq!(align.attribute("wrapText"), Some("1"));
    }

    #[test]
    fn exportar_con_avisos_reporta_campos_que_rebasan_casillas_y_genera_archivo() {
        let dir = tempfile::tempdir().unwrap();
        let ruta_ok = dir.path().join("corp02_ok.xlsx");
        let meta = ReporteFinalHeaderMeta {
            delegacion: "COAHUILA".into(),
            subdelegacion: "SALTILLO".into(),
            cliente_nombre: "EMPRESA PRUEBA SA DE CV".into(),
            rp_registro: "A0000000101".into(),
            rfc: "CPR010101AB4".into(),
            periodo_obra: "01/06/2025 AL 31/07/2025".into(),
            representante_legal: "REPRESENTANTE PRUEBA".into(),
            revision_folio: "0000/CCE/2026/0001".into(),
        };
        let datos_ok = DatosCorp02 {
            subdelegacion: "SALTILLO".into(),
            razon_social: "EMPRESA PRUEBA SA DE CV".into(),
            folio: "0000/CCE/2026/0001".into(),
            registro: "A0000000101".into(),
            curp: "PEGL800101HCOXPR01".into(),
            rfc: "CPR010101AB4".into(),
            trabajadores: 2,
            ..Default::default()
        };
        let avisos_ok = exportar_con_avisos(&ruta_ok, &datos_ok, &meta, &[], None).unwrap();
        assert!(avisos_ok.is_empty(), "sin desbordes no debe avisar: {avisos_ok:?}");
        assert!(ruta_ok.exists());

        let ruta_largo = dir.path().join("corp02_largo.xlsx");
        let datos_largo = DatosCorp02 {
            registro: "A00000001019".into(),
            curp: "PEGL800101HCOXPR019".into(),
            rfc: "PEGL800101AB89".into(),
            trabajadores: 123_456_789,
            ..datos_ok
        };
        let avisos_largo = exportar_con_avisos(&ruta_largo, &datos_largo, &meta, &[], None).unwrap();
        assert!(ruta_largo.exists(), "el archivo debe seguir generándose");
        assert!(avisos_largo.contains(&"Registro patronal: 12 caracteres en 11 casillas".to_string()));
        assert!(avisos_largo.contains(&"CURP: 19 caracteres en 18 casillas".to_string()));
        assert!(avisos_largo.contains(&"RFC: 14 caracteres en 13 casillas".to_string()));
        assert!(avisos_largo.contains(&"Número de trabajadores: 9 caracteres en 8 casillas".to_string()));
    }
}
