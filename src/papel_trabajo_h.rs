//! Cédula oficial `H` del papel de trabajo: integración del salario base de cotización por antigüedad.
//!
//! Genera una hoja por trabajador de la muestra (`H`, `H (2)`, `H (3)`…) y, si la obra cruza de año,
//! una hoja por trabajador y ejercicio:
//! - Tamaño de muestra: `min(total, max(10, techo(10 % × total)))`; con menos de 10 trabajadores se
//!   incluyen todos.
//! - Orden de selección: primero quienes tienen más días en la obra; empate por nombre y NSS.
//! - Columnas `A:B` conceptos, `C..=N` meses enero..diciembre, `O` total / notas.

use std::collections::BTreeSet;

use chrono::{Datelike, NaiveDate};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use rust_xlsxwriter::{
    utility::column_number_to_name, Color, Format, FormatAlign, FormatBorder, Workbook, Worksheet,
};

use crate::db::reporte_liquidaciones::ReporteFinalHeaderMeta;
use crate::integracion;
use crate::papel_trabajo::{PapelTrabajo, PersonaH};
use crate::papel_trabajo_excel::{
    escribir_formula_num, escribir_formula_texto, fecha_excel, fmt_titulo_institucional,
    formatear_nss, serial_excel, FORMATO_FECHA,
};

const CODIGO_FORMATO: &str = "DIR_CORRECCION_05";
const FORMATO_IMPORTE: &str = "#,##0.00";
const FORMATO_FACTOR: &str = "0.00000000";

const MESES_H: [&str; 12] = [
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

/// Tamaño de la muestra para la cédula `H`: `min(total, max(10, techo(10 % × total)))`.
pub fn tamano_muestra(total: usize) -> usize {
    if total == 0 {
        return 0;
    }
    let diez_por_ciento = (total + 9) / 10;
    total.min(10.max(diez_por_ciento))
}

/// Selecciona la muestra ordenada por días en la obra (desc), nombre y NSS.
pub fn seleccionar_muestra(personas: &[PersonaH]) -> Vec<&PersonaH> {
    let mut ordenadas: Vec<&PersonaH> = personas.iter().collect();
    ordenadas.sort_by(|a, b| {
        let dias_a: Decimal = a.dias_por_mes.values().copied().sum();
        let dias_b: Decimal = b.dias_por_mes.values().copied().sum();
        dias_b
            .cmp(&dias_a)
            .then_with(|| a.nombre.trim().to_uppercase().cmp(&b.nombre.trim().to_uppercase()))
            .then_with(|| a.nss.trim().cmp(b.nss.trim()))
    });
    ordenadas.truncate(tamano_muestra(ordenadas.len()));
    ordenadas
}

fn ultimo_dia_mes(anio: i32, mes: u32) -> NaiveDate {
    let (next_y, next_m) = if mes == 12 { (anio + 1, 1) } else { (anio, mes + 1) };
    NaiveDate::from_ymd_opt(next_y, next_m, 1)
        .and_then(|d| d.pred_opt())
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(anio, mes, 28).unwrap())
}

fn redondear_centavos(v: Decimal) -> Decimal {
    v.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
}

/// Agrega las hojas `H`, `H (2)`, … al libro de Excel después de `R`.
pub(crate) fn agregar_hojas_h(
    workbook: &mut Workbook,
    p: &PapelTrabajo,
    meta: &ReporteFinalHeaderMeta,
    periodo: Option<(NaiveDate, NaiveDate)>,
    ejercicio: Option<i32>,
    obras_str: &str,
) -> Result<(), String> {
    let total_trabajadores = p.personas_h.len();
    if total_trabajadores == 0 {
        return Ok(());
    }
    let muestra = seleccionar_muestra(&p.personas_h);
    let muestra_n = muestra.len();
    let mut num_hoja = 0usize;

    for persona in muestra {
        let anios: BTreeSet<i32> = persona
            .dias_por_mes
            .iter()
            .filter_map(|((anio, mes), dias)| {
                ((1..=12).contains(mes) && *dias > Decimal::ZERO).then_some(*anio)
            })
            .collect();
        for anio in anios {
            num_hoja += 1;
            let nombre_hoja = if num_hoja == 1 {
                "H".to_string()
            } else {
                format!("H ({num_hoja})")
            };
            let ws = workbook.add_worksheet();
            ws.set_name(&nombre_hoja).map_err(|e| e.to_string())?;
            escribir_hoja_h(
                ws,
                &nombre_hoja,
                meta,
                periodo,
                ejercicio,
                obras_str,
                persona,
                anio,
                muestra_n,
                total_trabajadores,
            )?;
        }
    }

    Ok(())
}

fn escribir_hoja_h(
    ws: &mut Worksheet,
    nombre_hoja: &str,
    meta: &ReporteFinalHeaderMeta,
    periodo: Option<(NaiveDate, NaiveDate)>,
    ejercicio_global: Option<i32>,
    obras_str: &str,
    persona: &PersonaH,
    anio: i32,
    muestra_n: usize,
    total_trabajadores: usize,
) -> Result<(), String> {
    // Columnas A..=B conceptos, C..=N meses ene..dic, O total / notas.
    let anchos: [f64; 15] = [
        20.0, 18.0, // A, B
        12.0, 12.0, 12.0, 12.0, 12.0, 12.0, 12.0, 12.0, 12.0, 12.0, 12.0, 12.0, // C..=N
        16.0, // O
    ];
    for (c, w) in anchos.iter().enumerate() {
        ws.set_column_width(c as u16, *w).map_err(|e| e.to_string())?;
    }

    let titulo = fmt_titulo_institucional();
    let letra_cedula = Format::new()
        .set_bold()
        .set_font_size(14)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter);
    let lbl_l = Format::new().set_bold().set_font_size(9).set_align(FormatAlign::Left);
    let val_b_l = Format::new().set_bold().set_font_size(9).set_align(FormatAlign::Left);
    let fecha_fmt = Format::new()
        .set_font_size(9)
        .set_num_format(FORMATO_FECHA)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let int_c = Format::new()
        .set_font_size(9)
        .set_num_format("0")
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);
    let subtitulo = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter);

    let borde = Color::RGB(0x94A3B8);
    let gris = Color::RGB(0xE2E8F0);
    let hdr_fmt = Format::new()
        .set_bold()
        .set_font_size(8)
        .set_background_color(gris)
        .set_font_color(Color::RGB(0x0F172A))
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap()
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let info_lbl = Format::new()
        .set_bold()
        .set_font_size(9)
        .set_background_color(gris)
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let info_val = Format::new()
        .set_bold()
        .set_font_size(9)
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let info_fecha = fecha_fmt
        .clone()
        .set_bold()
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let info_dias = Format::new()
        .set_bold()
        .set_font_size(9)
        .set_num_format("#,##0.##")
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let concepto_fmt = Format::new()
        .set_font_size(9)
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let concepto_bold = Format::new()
        .set_bold()
        .set_font_size(9)
        .set_background_color(gris)
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let num_fmt = Format::new()
        .set_font_size(9)
        .set_num_format(FORMATO_IMPORTE)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let num_bold = Format::new()
        .set_bold()
        .set_font_size(9)
        .set_background_color(gris)
        .set_num_format(FORMATO_IMPORTE)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let dias_vac_fmt = Format::new()
        .set_font_size(9)
        .set_num_format("0")
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let factor_fmt = Format::new()
        .set_font_size(9)
        .set_num_format(FORMATO_FACTOR)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let dif_fmt = Format::new()
        .set_bold()
        .set_font_size(9)
        .set_background_color(Color::RGB(0xFFFF00))
        .set_num_format(FORMATO_IMPORTE)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(borde);
    let nota_fmt = Format::new()
        .set_font_size(8)
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap();
    let codigo_fmt = Format::new()
        .set_font_size(9)
        .set_align(FormatAlign::Right)
        .set_align(FormatAlign::VerticalCenter);

    // Encabezado institucional (filas 1..=9)
    ws.write_string_with_format(0, 14, nombre_hoja, &letra_cedula)
        .map_err(|e| e.to_string())?;
    ws.merge_range(1, 0, 1, 14, "INSTITUTO MEXICANO DEL SEGURO SOCIAL", &titulo)
        .map_err(|e| e.to_string())?;
    ws.merge_range(
        2,
        0,
        2,
        14,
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
        14,
        &format!("SUBDELEGACIÓN: {}", meta.subdelegacion.trim().to_uppercase()),
        &titulo,
    )
    .map_err(|e| e.to_string())?;
    escribir_formula_texto(ws, 4, 4, "A!D5", obras_str, &lbl_l)?;

    ws.merge_range(5, 0, 5, 1, "NOMBRE O RAZON SOCIAL", &lbl_l)
        .map_err(|e| e.to_string())?;
    ws.merge_range(5, 2, 5, 14, "", &val_b_l).map_err(|e| e.to_string())?;
    escribir_formula_texto(ws, 5, 2, "A!B6", meta.cliente_nombre.trim(), &val_b_l)?;

    ws.merge_range(6, 0, 6, 1, "FOLIO DE CORRECCIÓN:", &lbl_l)
        .map_err(|e| e.to_string())?;
    ws.merge_range(6, 2, 6, 14, "", &val_b_l).map_err(|e| e.to_string())?;
    escribir_formula_texto(ws, 6, 2, "A!B7", meta.revision_folio.trim(), &val_b_l)?;

    ws.merge_range(7, 0, 7, 1, "PERIODO QUE REGULARIZA:", &lbl_l)
        .map_err(|e| e.to_string())?;
    ws.write_string_with_format(7, 2, "EJERCICIO", &lbl_l)
        .map_err(|e| e.to_string())?;
    if ejercicio_global == Some(anio) {
        escribir_formula_num(ws, 7, 3, "A!C8", f64::from(anio), &int_c)?;
    } else {
        ws.write_number_with_format(7, 3, f64::from(anio), &int_c)
            .map_err(|e| e.to_string())?;
    }
    ws.write_string_with_format(7, 5, "PERIODO DEL:", &lbl_l)
        .map_err(|e| e.to_string())?;
    ws.merge_range(7, 6, 7, 7, "", &fecha_fmt).map_err(|e| e.to_string())?;
    ws.write_string_with_format(7, 8, "AL:", &lbl_l)
        .map_err(|e| e.to_string())?;
    ws.merge_range(7, 9, 7, 10, "", &fecha_fmt).map_err(|e| e.to_string())?;
    if let Some((ini, fin)) = periodo {
        escribir_formula_num(ws, 7, 6, "A!E8", serial_excel(ini), &fecha_fmt)?;
        escribir_formula_num(ws, 7, 9, "A!G8", serial_excel(fin), &fecha_fmt)?;
    }

    ws.merge_range(8, 0, 8, 1, "REGISTRO(S) PATRONAL(ES):", &lbl_l)
        .map_err(|e| e.to_string())?;
    ws.merge_range(8, 2, 8, 14, "", &val_b_l).map_err(|e| e.to_string())?;
    escribir_formula_texto(ws, 8, 2, "A!B9", meta.rp_registro.trim(), &val_b_l)?;

    ws.merge_range(10, 0, 10, 14, "INTEGRACIÓN DEL SALARIO BASE DE COTIZACIÓN", &subtitulo)
        .map_err(|e| e.to_string())?;

    // Fila 13 (índice 12): nombre y NSS
    ws.merge_range(12, 0, 12, 1, "NOMBRE DEL TRABAJADOR", &info_lbl)
        .map_err(|e| e.to_string())?;
    ws.merge_range(12, 2, 12, 8, persona.nombre.trim(), &info_val)
        .map_err(|e| e.to_string())?;
    ws.merge_range(12, 9, 12, 10, "NSS", &info_lbl)
        .map_err(|e| e.to_string())?;
    ws.merge_range(12, 11, 12, 14, &formatear_nss(&persona.nss), &info_val)
        .map_err(|e| e.to_string())?;

    // Fila 14 (índice 13): fecha de ingreso y antigüedad (años cumplidos al fin de la obra en ese año)
    let fin_anio = NaiveDate::from_ymd_opt(anio, 12, 31).unwrap();
    let fin_obra_en_anio = periodo
        .map(|(_, fin)| fin.min(fin_anio))
        .unwrap_or_else(|| {
            persona
                .dias_por_mes
                .keys()
                .filter(|(a, _)| *a == anio)
                .map(|(_, m)| ultimo_dia_mes(anio, *m))
                .max()
                .unwrap_or(fin_anio)
        });
    let dias_en_anio: Decimal = persona
        .dias_por_mes
        .iter()
        .filter_map(|((a, _), d)| (*a == anio).then_some(*d))
        .sum();

    ws.merge_range(13, 0, 13, 1, "FECHA DE INGRESO", &info_lbl)
        .map_err(|e| e.to_string())?;
    if let Some(ini) = persona.inicio {
        let dt_ini = fecha_excel(ini)?;
        ws.merge_range(13, 2, 13, 4, "", &info_fecha)
            .map_err(|e| e.to_string())?;
        ws.write_datetime_with_format(13, 2, &dt_ini, &info_fecha)
            .map_err(|e| e.to_string())?;
    } else {
        ws.merge_range(13, 2, 13, 4, "", &info_val)
            .map_err(|e| e.to_string())?;
    }
    ws.merge_range(13, 5, 13, 6, "ANTIGÜEDAD", &info_lbl)
        .map_err(|e| e.to_string())?;
    let antiguedad_txt = match persona.inicio {
        Some(ini) => {
            let anios = integracion::anios_cumplidos(ini, fin_obra_en_anio);
            if anios == 1 {
                "1 año".to_string()
            } else {
                format!("{anios} años")
            }
        }
        None => "SIN FECHA (1ER AÑO)".to_string(),
    };
    ws.merge_range(13, 7, 13, 9, &antiguedad_txt, &info_val)
        .map_err(|e| e.to_string())?;
    ws.merge_range(13, 10, 13, 12, &format!("DÍAS EN OBRA ({anio})"), &info_lbl)
        .map_err(|e| e.to_string())?;
    ws.merge_range(13, 13, 13, 14, "", &info_dias)
        .map_err(|e| e.to_string())?;
    ws.write_number_with_format(13, 13, dias_en_anio.to_f64().unwrap_or(0.0), &info_dias)
        .map_err(|e| e.to_string())?;

    // Fila 15 (índice 14): encabezados de meses
    ws.set_row_height(14, 22.0).map_err(|e| e.to_string())?;
    ws.merge_range(14, 0, 14, 1, "CONCEPTO", &hdr_fmt)
        .map_err(|e| e.to_string())?;
    for (idx, mes) in MESES_H.iter().enumerate() {
        ws.write_string_with_format(14, 2 + idx as u16, *mes, &hdr_fmt)
            .map_err(|e| e.to_string())?;
    }
    ws.write_string_with_format(14, 14, "NOTAS / PROM.", &hdr_fmt)
        .map_err(|e| e.to_string())?;

    // Etiquetas de filas 16..=42 (0-indexed 15..=41)
    let etiquetas_fijas: [(u32, &str, bool); 9] = [
        (15, "CUOTA DIARIA", false),
        (16, "AGUINALDO (15 DÍAS)", false),
        (17, "PRIMA VACACIONAL (25%)", false),
        (18, "OTRA PRESTACIÓN FIJA", false),
        (19, "OTRA PRESTACIÓN FIJA", false),
        (20, "OTRA PRESTACIÓN FIJA", false),
        (21, "DÍAS DE VACACIONES", false),
        (22, "FACTOR DE INTEGRACIÓN", false),
        (23, "SUMA (1)", true),
    ];
    for (r, etiq, negrita) in etiquetas_fijas {
        let fmt = if negrita { &concepto_bold } else { &concepto_fmt };
        ws.merge_range(r, 0, r, 1, etiq, fmt).map_err(|e| e.to_string())?;
        ws.write_blank(r, 14, if negrita { &num_bold } else { &num_fmt })
            .map_err(|e| e.to_string())?;
    }

    // Fila 25 (índice 24): encabezado de variables bimestrales
    ws.merge_range(24, 0, 24, 14, "PERCEPCIONES VARIABLES (BIMESTRALES)", &hdr_fmt)
        .map_err(|e| e.to_string())?;

    // Filas 26..=37 (índices 25..=36): vacías para captura manual de variables
    for r in 25..=36u32 {
        ws.merge_range(r, 0, r, 1, "", &concepto_fmt)
            .map_err(|e| e.to_string())?;
        for c in 2..=14u16 {
            ws.write_blank(r, c, &num_fmt).map_err(|e| e.to_string())?;
        }
    }

    // Filas 38, 39, 41, 42
    ws.merge_range(37, 0, 37, 1, "SUMA (2) VARIABLES", &concepto_bold)
        .map_err(|e| e.to_string())?;
    ws.write_blank(37, 14, &num_bold).map_err(|e| e.to_string())?;

    ws.merge_range(38, 0, 38, 1, "DEBIÓ COTIZAR", &concepto_bold)
        .map_err(|e| e.to_string())?;
    ws.write_blank(38, 14, &num_bold).map_err(|e| e.to_string())?;

    ws.merge_range(40, 0, 40, 1, "COTIZÓ (SDI CÉDULA)", &concepto_bold)
        .map_err(|e| e.to_string())?;
    ws.write_blank(40, 14, &num_bold).map_err(|e| e.to_string())?;

    ws.merge_range(41, 0, 41, 1, "DIFERENCIA", &concepto_bold)
        .map_err(|e| e.to_string())?;
    ws.write_blank(41, 14, &dif_fmt).map_err(|e| e.to_string())?;

    // Datos y fórmulas por mes (enero..diciembre en C..=N)
    let mut meses_activos = 0usize;
    let mut sum_sdi = Decimal::ZERO;
    let mut sum_debio = Decimal::ZERO;

    for mes in 1..=12u32 {
        let col = 2 + (mes - 1) as u16;
        let letra = column_number_to_name(col);
        let activo = persona
            .dias_por_mes
            .get(&(anio, mes))
            .copied()
            .is_some_and(|d| d > Decimal::ZERO);

        if !activo {
            for r in 15..=23u32 {
                ws.write_blank(r, col, &num_fmt).map_err(|e| e.to_string())?;
            }
            for r in [37u32, 38, 40] {
                ws.write_blank(r, col, &num_fmt).map_err(|e| e.to_string())?;
            }
            ws.write_blank(41, col, &dif_fmt).map_err(|e| e.to_string())?;
            continue;
        }

        meses_activos += 1;
        let fin_mes = ultimo_dia_mes(anio, mes);
        let fecha_ref = match periodo {
            Some((_, fin)) if fin.year() == anio && fin.month() == mes => fin_mes.min(fin),
            _ => fin_mes,
        };
        let dias_vac = match persona.inicio {
            Some(ini) => integracion::dias_vacaciones(integracion::anio_en_curso(ini, fecha_ref), fecha_ref),
            None => integracion::dias_vacaciones(1, fecha_ref),
        };
        let factor_dec = integracion::factor_integracion_desde_dias(dias_vac);
        let sdi_cot = persona
            .sdi_por_mes
            .get(&(anio, mes))
            .copied()
            .unwrap_or(Decimal::ZERO);
        let cuota = if !factor_dec.is_zero() {
            sdi_cot / factor_dec
        } else {
            Decimal::ZERO
        };
        let aguinaldo = cuota / Decimal::from(365) * Decimal::from(15);
        let prima_vac = cuota / Decimal::from(365) * Decimal::from(dias_vac) * Decimal::new(25, 2);
        let suma1 = cuota + aguinaldo + prima_vac;
        let dif = redondear_centavos(suma1 - sdi_cot);

        sum_sdi += sdi_cot;
        sum_debio += suma1;

        // Fila 16: CUOTA DIARIA = SDI cotizado / factor del mes
        escribir_formula_num(
            ws,
            15,
            col,
            format!("{letra}41/{letra}23"),
            cuota.to_f64().unwrap_or(0.0),
            &num_fmt,
        )?;
        // Fila 17: AGUINALDO = cuota / 365 * 15
        escribir_formula_num(
            ws,
            16,
            col,
            format!("{letra}16/365*15"),
            aguinaldo.to_f64().unwrap_or(0.0),
            &num_fmt,
        )?;
        // Fila 18: PRIMA VACACIONAL = cuota / 365 * diasVac * 25%
        escribir_formula_num(
            ws,
            17,
            col,
            format!("{letra}16/365*{letra}22*0.25"),
            prima_vac.to_f64().unwrap_or(0.0),
            &num_fmt,
        )?;
        // Filas 19..=21: vacías para otras prestaciones fijas
        for r in 18..=20u32 {
            ws.write_blank(r, col, &num_fmt).map_err(|e| e.to_string())?;
        }
        // Fila 22: DÍAS DE VACACIONES
        ws.write_number_with_format(21, col, dias_vac as f64, &dias_vac_fmt)
            .map_err(|e| e.to_string())?;
        // Fila 23: FACTOR DE INTEGRACIÓN (fórmula viva con 8 decimales en caché)
        escribir_formula_num(
            ws,
            22,
            col,
            format!("1+(15+{letra}22*0.25)/365"),
            factor_dec.to_f64().unwrap_or(1.0),
            &factor_fmt,
        )?;
        // Fila 24: SUMA (1) = SUM(16:21) — excluye 22 (días vac) y 23 (factor)
        escribir_formula_num(
            ws,
            23,
            col,
            format!("SUM({letra}16:{letra}21)"),
            suma1.to_f64().unwrap_or(0.0),
            &num_bold,
        )?;
        // Fila 38: SUMA (2) VARIABLES = SUM(26:37)
        escribir_formula_num(
            ws,
            37,
            col,
            format!("SUM({letra}26:{letra}37)"),
            0.0,
            &num_bold,
        )?;
        // Fila 39: DEBIÓ COTIZAR = SUMA (1) + SUMA (2)
        escribir_formula_num(
            ws,
            38,
            col,
            format!("{letra}24+{letra}38"),
            suma1.to_f64().unwrap_or(0.0),
            &num_bold,
        )?;
        // Fila 41: COTIZÓ = SDI de la cédula
        ws.write_number_with_format(40, col, sdi_cot.to_f64().unwrap_or(0.0), &num_bold)
            .map_err(|e| e.to_string())?;
        // Fila 42: DIFERENCIA redondeada a centavos
        escribir_formula_num(
            ws,
            41,
            col,
            format!("ROUND({letra}39-{letra}41,2)"),
            dif.to_f64().unwrap_or(0.0),
            &dif_fmt,
        )?;
    }

    // Columna O: promedios informativos de los meses activos
    if meses_activos > 0 {
        let divisor = Decimal::from(meses_activos as i64);
        let prom_debio = redondear_centavos(sum_debio / divisor);
        let prom_sdi = redondear_centavos(sum_sdi / divisor);
        let prom_dif = redondear_centavos(prom_debio - prom_sdi);
        escribir_formula_num(
            ws,
            38,
            14,
            "IFERROR(AVERAGE(C39:N39),0)",
            prom_debio.to_f64().unwrap_or(0.0),
            &num_bold,
        )?;
        escribir_formula_num(
            ws,
            40,
            14,
            "IFERROR(AVERAGE(C41:N41),0)",
            prom_sdi.to_f64().unwrap_or(0.0),
            &num_bold,
        )?;
        escribir_formula_num(
            ws,
            41,
            14,
            "ROUND(O39-O41,2)",
            prom_dif.to_f64().unwrap_or(0.0),
            &dif_fmt,
        )?;
    }

    // Filas 44..=46: notas sobre la muestra y destino de las diferencias
    ws.set_row_height(43, 18.0).map_err(|e| e.to_string())?;
    ws.set_row_height(44, 18.0).map_err(|e| e.to_string())?;
    ws.set_row_height(45, 18.0).map_err(|e| e.to_string())?;
    ws.merge_range(
        43,
        0,
        43,
        14,
        &format!(
            "Muestra de {muestra_n} de {total_trabajadores} trabajadores: 10 personas o el 10 %, lo que sea mayor."
        ),
        &nota_fmt,
    )
    .map_err(|e| e.to_string())?;
    ws.merge_range(
        44,
        0,
        44,
        14,
        "Criterio de selección: primero quien tiene más días en la obra; empate por nombre y NSS.",
        &nota_fmt,
    )
    .map_err(|e| e.to_string())?;
    ws.merge_range(
        45,
        0,
        45,
        14,
        "Las diferencias determinadas se reflejan en las cédulas A y R.",
        &nota_fmt,
    )
    .map_err(|e| e.to_string())?;

    // Fila 48, columna O: código del formato institucional
    ws.write_string_with_format(47, 14, CODIGO_FORMATO, &codigo_fmt)
        .map_err(|e| e.to_string())?;

    // Impresión horizontal en una sola página
    ws.set_landscape();
    ws.set_paper_size(1);
    ws.set_print_fit_to_pages(1, 1);
    ws.set_margins(0.35, 0.35, 0.5, 0.5, 0.25, 0.25);
    ws.set_print_area(0, 0, 47, 14).map_err(|e| e.to_string())?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::papel_trabajo::FACTOR_INTEGRACION_MINIMO;
    use crate::papel_trabajo_excel::exportar_con_ioq;
    use calamine::{open_workbook, Data, Reader, Xlsx};
    use std::collections::BTreeMap;

    fn fecha(a: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(a, m, d).unwrap()
    }

    fn meta_demo() -> ReporteFinalHeaderMeta {
        ReporteFinalHeaderMeta {
            delegacion: "COAHUILA".to_string(),
            subdelegacion: "SALTILLO".to_string(),
            cliente_nombre: "OBRAS PRUEBA H SA DE CV".to_string(),
            rp_registro: "Y0011223344".to_string(),
            rfc: "OPH010101000".to_string(),
            periodo_obra: "01/11/2025 AL 31/01/2026".to_string(),
            representante_legal: "REPRESENTANTE PRUEBA".to_string(),
            revision_folio: "0000/PRU/2026/0010".to_string(),
        }
    }

    fn num(r: &calamine::Range<Data>, fila_1: u32, col_0: u32) -> f64 {
        match r.get_value((fila_1 - 1, col_0)) {
            Some(Data::Float(v)) => *v,
            Some(Data::Int(v)) => *v as f64,
            otro => panic!("Se esperaba número en ({fila_1}, {col_0}), se obtuvo {otro:?}"),
        }
    }

    fn txt(r: &calamine::Range<Data>, fila_1: u32, col_0: u32) -> String {
        match r.get_value((fila_1 - 1, col_0)) {
            Some(Data::String(s)) => s.clone(),
            Some(Data::Empty) | None => String::new(),
            otro => panic!("Se esperaba texto en ({fila_1}, {col_0}), se obtuvo {otro:?}"),
        }
    }

    fn frm(r: &calamine::Range<String>, fila_1: u32, col_0: u32) -> String {
        r.get_value((fila_1 - 1, col_0)).cloned().unwrap_or_default()
    }

    #[test]
    fn tamano_de_muestra_por_umbrales() {
        assert_eq!(tamano_muestra(0), 0);
        assert_eq!(tamano_muestra(3), 3);
        assert_eq!(tamano_muestra(9), 9);
        assert_eq!(tamano_muestra(10), 10);
        assert_eq!(tamano_muestra(11), 10);
        assert_eq!(tamano_muestra(100), 10);
        assert_eq!(tamano_muestra(101), 11);
        assert_eq!(tamano_muestra(150), 15);
    }

    #[test]
    fn seleccion_prioriza_mas_dias_y_desempata_por_nombre_y_nss() {
        let p = |nss: &str, nombre: &str, dias: i64| PersonaH {
            nss: nss.into(),
            nombre: nombre.into(),
            inicio: Some(fecha(2025, 1, 1)),
            dias_por_mes: BTreeMap::from([((2026, 3), Decimal::from(dias))]),
            sdi_por_mes: BTreeMap::from([((2026, 3), Decimal::new(30000, 2))]),
        };
        let personas = vec![
            p("02000000002", "BETA", 20),
            p("01000000009", "ALFA", 20),
            p("01000000001", "ALFA", 20),
            p("03000000003", "GAMMA", 30),
        ];
        let muestra = seleccionar_muestra(&personas);
        let nss: Vec<&str> = muestra.iter().map(|x| x.nss.as_str()).collect();
        assert_eq!(nss, vec!["03000000003", "01000000001", "01000000009", "02000000002"]);
    }

    #[test]
    fn hoja_h_leida_con_calamine_diferencia_cero_dos_anios_y_sin_fecha_inicio() {
        let p1 = PersonaH {
            nss: "01112223334".to_string(),
            nombre: "ALFA UNO".to_string(),
            inicio: Some(fecha(2024, 5, 1)),
            dias_por_mes: BTreeMap::from([
                ((2025, 11), Decimal::from(30)),
                ((2025, 12), Decimal::from(31)),
                ((2026, 1), Decimal::from(31)),
            ]),
            sdi_por_mes: BTreeMap::from([
                ((2025, 11), Decimal::new(29293, 2)),
                ((2025, 12), Decimal::new(29293, 2)),
                ((2026, 1), Decimal::new(29293, 2)),
            ]),
        };
        let p2 = PersonaH {
            nss: "02223334445".to_string(),
            nombre: "BETA SIN FECHA".to_string(),
            inicio: None,
            dias_por_mes: BTreeMap::from([((2025, 12), Decimal::from(15))]),
            sdi_por_mes: BTreeMap::from([((2025, 12), Decimal::new(29255, 2))]),
        };

        let papel = PapelTrabajo {
            factor_integracion: FACTOR_INTEGRACION_MINIMO,
            personas_h: vec![p1, p2],
            ..Default::default()
        };
        let dir = tempfile::tempdir().unwrap();
        let ruta = dir.path().join("papel_con_h.xlsx");
        let periodo = (fecha(2025, 11, 1), fecha(2026, 1, 31));
        exportar_con_ioq(&ruta, &meta_demo(), Some(periodo), &papel, None).unwrap();

        let mut wb: Xlsx<_> = open_workbook(&ruta).unwrap();
        // p1 cruza 2025 y 2026 -> H y H (2); p2 en 2025 -> H (3)
        assert_eq!(wb.sheet_names(), vec!["LIQUIDACIONES", "NOMINAS", "A", "G", "R", "H", "H (2)", "H (3)"]);

        // Hoja H (p1, año 2025: solo nov y dic activos, ene en blanco)
        let h1_val = wb.worksheet_range("H").unwrap();
        let h1_frm = wb.worksheet_formula("H").unwrap();
        assert_eq!(txt(&h1_val, 13, 2), "ALFA UNO");
        assert_eq!(txt(&h1_val, 13, 11), "01-11-22-2333-4");
        assert_eq!(txt(&h1_val, 14, 7), "1 año");
        assert_eq!(txt(&h1_val, 48, 14), "DIR_CORRECCION_05");
        assert!(txt(&h1_val, 44, 0).contains("Muestra de 2 de 2 trabajadores"));

        // Enero (col C = 2) debe estar vacío
        assert_eq!(txt(&h1_val, 16, 2), "");
        assert_eq!(txt(&h1_val, 41, 2), "");

        // Noviembre (col M = 12): 1 año cumplido -> 14 días vac, factor 1.05068493, dif 0.00
        assert!((num(&h1_val, 22, 12) - 14.0).abs() < 0.001);
        assert!((num(&h1_val, 23, 12) - 1.05068493).abs() < 1e-7);
        assert_eq!(frm(&h1_frm, 24, 12), "SUM(M16:M21)");
        assert_eq!(frm(&h1_frm, 16, 12), "M41/M23");
        assert_eq!(frm(&h1_frm, 17, 12), "M16/365*15");
        assert_eq!(frm(&h1_frm, 18, 12), "M16/365*M22*0.25");
        assert_eq!(frm(&h1_frm, 42, 12), "ROUND(M39-M41,2)");
        assert!((num(&h1_val, 42, 12)).abs() < 0.005);

        // Hoja H (2) (p1, año 2026: solo enero activo)
        let h2_val = wb.worksheet_range("H (2)").unwrap();
        assert_eq!(num(&h2_val, 8, 3) as i32, 2026);
        assert!((num(&h2_val, 41, 2) - 292.93).abs() < 0.005);
        assert!((num(&h2_val, 42, 2)).abs() < 0.005);
        assert_eq!(txt(&h2_val, 41, 3), "");

        // Hoja H (3) (p2 sin fecha de ingreso: factor del primer año 12 días, sin fecha inventada)
        let h3_val = wb.worksheet_range("H (3)").unwrap();
        assert_eq!(txt(&h3_val, 13, 2), "BETA SIN FECHA");
        assert_eq!(txt(&h3_val, 14, 2), "");
        assert!(txt(&h3_val, 14, 7).contains("SIN FECHA"));
        assert!((num(&h3_val, 22, 13) - 12.0).abs() < 0.001);
        assert!((num(&h3_val, 23, 13) - 1.04931507).abs() < 1e-7);
        assert!((num(&h3_val, 42, 13)).abs() < 0.005);
    }
}
