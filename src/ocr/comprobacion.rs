//! Comprobación posterior de datos leídos mediante OCR en cédulas IMSS.
//!
//! Solo se ejecuta sobre documentos que pasaron por el lector de escaneados.
//! Nunca modifica ni corrige ningún valor leído: únicamente reporta dudas para
//! que la persona decida si continúa con el archivo o lo quita.

use std::collections::{BTreeMap, HashSet};
use std::str::FromStr;

use chrono::Datelike;
use rust_decimal::Decimal;

use crate::cedulas::business::{month_to_num, Business};
use crate::cedulas::curp_renapo::calcular_digito_verificador_curp;
use crate::cedulas::employees::{DataEmployee, Employee};
use crate::cedulas::rfc_sat::aviso_rfc;
use crate::db::equivalencias_nss::normalizar_nss_alterno;
use crate::db::prorrateo::decimal_desde_f64;
use crate::ocr::protocolo::{LetraOcr, PaginaOcr};
use crate::validation::{clean_alphanumeric_input, is_generic_sat_identifier, validate_curp};

/// Confianza mínima por letra aceptada sin duda dentro de un dato que se guarda.
pub const UMBRAL_CONFIANZA_LETRA: f32 = 0.80;
/// Tolerancia de un centavo para cuadres de importes en `Decimal`.
pub const TOLERANCIA_CENTAVO: Decimal = Decimal::from_parts(1, 0, 0, false, 2);

/// Tolerancia al sumar los conceptos de un renglón, cada uno redondeado por separado.
pub const TOLERANCIA_CONCEPTOS: Decimal = Decimal::from_parts(3, 0, 0, false, 2);

/// Duda detectada al validar un dato proveniente de OCR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DudaOcr {
    pub trabajador: String,
    pub campo: String,
    pub valor_leido: String,
    pub motivo: String,
}

/// Totales impresos opcionales extraídos del pie de una cédula SUA escaneada.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TotalesImpresos {
    pub total_cotizantes: Option<usize>,
    pub dias: Option<Decimal>,
    pub cf: Option<Decimal>,
    pub exc_pat: Option<Decimal>,
    pub exc_obr: Option<Decimal>,
    pub pd_pat: Option<Decimal>,
    pub pd_obr: Option<Decimal>,
    pub gmp_pat: Option<Decimal>,
    pub gmp_obr: Option<Decimal>,
    pub rt: Option<Decimal>,
    pub iv_pat: Option<Decimal>,
    pub iv_obr: Option<Decimal>,
    pub gps: Option<Decimal>,
    pub patronal: Option<Decimal>,
    pub obrera: Option<Decimal>,
    pub subtotal: Option<Decimal>,
}

fn dec_dos_dec(v: f64) -> Decimal {
    decimal_desde_f64(v).round_dp(2)
}

fn normalizar_texto(s: &str) -> String {
    unidecode::unidecode(s).to_ascii_lowercase()
}

pub fn descripcion_trabajador(emp: &Employee) -> String {
    let nombre = emp
        .nombre
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("(sin nombre)");
    match emp.no_seguro_social.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(nss) => format!("{nombre} · NSS {nss}"),
        None => nombre.to_string(),
    }
}

fn parsear_decimal_impreso(tok: &str) -> Option<Decimal> {
    let limpio = tok
        .trim()
        .trim_start_matches('$')
        .trim_end_matches([',', ';', ':'])
        .replace(',', "");
    if limpio.is_empty() {
        return None;
    }
    let cuerpo = limpio.strip_prefix('-').unwrap_or(&limpio);
    if !cuerpo.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    if !cuerpo.contains('.') {
        return None;
    }
    Decimal::from_str(&limpio).ok()
}

fn parsear_entero_impreso(tok: &str) -> Option<usize> {
    let limpio = tok
        .trim()
        .trim_end_matches([',', '.', ';', ':'])
        .replace(',', "");
    if limpio.is_empty() || !limpio.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    limpio.parse::<usize>().ok()
}

/// Totales del pie de la cédula del SUA: dos renglones seguidos, sin etiqueta y con las columnas
/// intercaladas. El primero trae días, C.F., Exc. Obr., P.D. Obr., G.M.P. Obr., I.V. Pat., G.P.S. y
/// Obrera; el segundo, Exc. Pat., P.D. Pat., G.M.P. Pat., R.T., I.V. Obr., Patronal y Subtotal.
fn totales_en_dos_renglones(texto_ocr: &str) -> Option<TotalesImpresos> {
    let renglones: Vec<Vec<&str>> = texto_ocr
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>())
        .filter(|l| !l.is_empty())
        .collect();
    renglones.windows(2).rev().find_map(|par| {
        let (a, b) = (&par[0], &par[1]);
        if a.len() != 8 || b.len() != 7 {
            return None;
        }
        let dias = parsear_entero_impreso(a[0])?;
        let a = a[1..].iter().map(|t| parsear_decimal_impreso(t)).collect::<Option<Vec<_>>>()?;
        let b = b.iter().map(|t| parsear_decimal_impreso(t)).collect::<Option<Vec<_>>>()?;
        Some(TotalesImpresos {
            total_cotizantes: None,
            dias: Some(Decimal::from(dias)),
            cf: Some(a[0]),
            exc_obr: Some(a[1]),
            pd_obr: Some(a[2]),
            gmp_obr: Some(a[3]),
            iv_pat: Some(a[4]),
            gps: Some(a[5]),
            obrera: Some(a[6]),
            exc_pat: Some(b[0]),
            pd_pat: Some(b[1]),
            gmp_pat: Some(b[2]),
            rt: Some(b[3]),
            iv_obr: Some(b[4]),
            patronal: Some(b[5]),
            subtotal: Some(b[6]),
        })
    })
}

/// Extrae «Total de Cotizantes» y los totales de columnas si aparecen impresos en el texto OCR.
pub fn extraer_totales_impresos(texto_ocr: &str) -> TotalesImpresos {
    let mut totales = totales_en_dos_renglones(texto_ocr).unwrap_or_default();
    let del_pie = totales.subtotal.is_some();

    for linea in texto_ocr.lines() {
        let norm = normalizar_texto(linea);
        if norm.trim().is_empty() {
            continue;
        }

        if let Some(pos) = norm.find("total de cotizantes") {
            let resto = norm[pos + "total de cotizantes".len()..].trim_start_matches([':', ' ', '\t']);
            if let Some(n) = resto.split_whitespace().find_map(parsear_entero_impreso) {
                totales.total_cotizantes = Some(n);
            }
            continue;
        }

        if del_pie {
            continue;
        }

        // Líneas etiquetadas opcionales de totales por columna (cuando aparecen en el pie).
        let ultimo_dec = norm
            .split_whitespace()
            .rev()
            .find_map(parsear_decimal_impreso);

        if norm.contains("total dias") || norm.starts_with("dias cotizados") {
            if let Some(tok) = norm.split_whitespace().next_back() {
                if let Some(d) = parsear_decimal_impreso(tok)
                    .or_else(|| parsear_entero_impreso(tok).map(Decimal::from))
                {
                    totales.dias = Some(d);
                }
            }
            continue;
        }

        if norm.contains("cuota fija") && totales.cf.is_none() && norm.contains("total") {
            totales.cf = ultimo_dec;
            continue;
        }
        if norm.contains("riesgos de trabajo") && norm.contains("total") {
            totales.rt = ultimo_dec;
            continue;
        }
        if norm.contains("guarderias") && norm.contains("total") {
            totales.gps = ultimo_dec;
            continue;
        }
        if norm.contains("total patronal") {
            totales.patronal = ultimo_dec;
            continue;
        }
        if norm.contains("total obrera") || norm.contains("total obrero") {
            totales.obrera = ultimo_dec;
            continue;
        }
        if (norm.contains("total a pagar") || norm.contains("total subtotal") || norm.starts_with("subtotal:"))
            && totales.subtotal.is_none()
        {
            totales.subtotal = ultimo_dec;
            continue;
        }

        // Renglón tabular compacto «Totales: <días> <cf> <exc_pat> <exc_obr> <pd_pat> <pd_obr> <gmp_pat> <gmp_obr> <rt> <iv_pat> <iv_obr> <gps> <patronal> <obrera> <subtotal>»
        let recortada = norm.trim();
        if recortada.starts_with("totales") || recortada.starts_with("total ") {
            let mut numeros_dec: Vec<Decimal> = Vec::new();
            let tokens: Vec<&str> = recortada.split_whitespace().collect();
            let inicio = if tokens.first().is_some_and(|t| t.starts_with("total")) {
                1
            } else {
                0
            };
            let mut primer_dias: Option<Decimal> = None;
            for (idx, tok) in tokens[inicio..].iter().enumerate() {
                if let Some(d) = parsear_decimal_impreso(tok) {
                    numeros_dec.push(d);
                } else if idx == 0 && primer_dias.is_none() {
                    if let Some(n) = parsear_entero_impreso(tok) {
                        primer_dias = Some(Decimal::from(n));
                    }
                }
            }
            if numeros_dec.len() == 15 {
                totales.dias = Some(numeros_dec[0]);
                totales.cf = Some(numeros_dec[1]);
                totales.exc_pat = Some(numeros_dec[2]);
                totales.exc_obr = Some(numeros_dec[3]);
                totales.pd_pat = Some(numeros_dec[4]);
                totales.pd_obr = Some(numeros_dec[5]);
                totales.gmp_pat = Some(numeros_dec[6]);
                totales.gmp_obr = Some(numeros_dec[7]);
                totales.rt = Some(numeros_dec[8]);
                totales.iv_pat = Some(numeros_dec[9]);
                totales.iv_obr = Some(numeros_dec[10]);
                totales.gps = Some(numeros_dec[11]);
                totales.patronal = Some(numeros_dec[12]);
                totales.obrera = Some(numeros_dec[13]);
                totales.subtotal = Some(numeros_dec[14]);
            } else if numeros_dec.len() == 14 && primer_dias.is_some() {
                totales.dias = primer_dias;
                totales.cf = Some(numeros_dec[0]);
                totales.exc_pat = Some(numeros_dec[1]);
                totales.exc_obr = Some(numeros_dec[2]);
                totales.pd_pat = Some(numeros_dec[3]);
                totales.pd_obr = Some(numeros_dec[4]);
                totales.gmp_pat = Some(numeros_dec[5]);
                totales.gmp_obr = Some(numeros_dec[6]);
                totales.rt = Some(numeros_dec[7]);
                totales.iv_pat = Some(numeros_dec[8]);
                totales.iv_obr = Some(numeros_dec[9]);
                totales.gps = Some(numeros_dec[10]);
                totales.patronal = Some(numeros_dec[11]);
                totales.obrera = Some(numeros_dec[12]);
                totales.subtotal = Some(numeros_dec[13]);
            } else if numeros_dec.len() == 3 {
                // Resumen simple: patronal, obrera, subtotal
                totales.patronal = totales.patronal.or(Some(numeros_dec[0]));
                totales.obrera = totales.obrera.or(Some(numeros_dec[1]));
                totales.subtotal = totales.subtotal.or(Some(numeros_dec[2]));
            }
        }
    }

    totales
}

fn validar_nss_dv(trabajador: &str, nss: &str, dudas: &mut Vec<DudaOcr>) {
    let trimmed = nss.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Err(motivo) = normalizar_nss_alterno(trimmed) {
        dudas.push(DudaOcr {
            trabajador: trabajador.to_string(),
            campo: "NSS".to_string(),
            valor_leido: trimmed.to_string(),
            motivo: motivo.replace("NSS alterno", "NSS"),
        });
    }
}

fn validar_curp_dv(trabajador: &str, curp: &str, dudas: &mut Vec<DudaOcr>) {
    let limpio = clean_alphanumeric_input(curp);
    if limpio.is_empty() || is_generic_sat_identifier(&limpio) {
        return;
    }
    if let Err(motivo) = validate_curp(&limpio) {
        dudas.push(DudaOcr {
            trabajador: trabajador.to_string(),
            campo: "CURP".to_string(),
            valor_leido: limpio,
            motivo,
        });
        return;
    }
    let chars: Vec<char> = limpio.chars().collect();
    if chars.len() == 18 {
        let esperado = calcular_digito_verificador_curp(&limpio[..17]);
        if chars[17] != esperado {
            dudas.push(DudaOcr {
                trabajador: trabajador.to_string(),
                campo: "CURP".to_string(),
                valor_leido: limpio,
                motivo: format!(
                    "Dígito verificador de CURP incorrecto: se leyó '{}', pero corresponde '{esperado}'.",
                    chars[17]
                ),
            });
        }
    }
}

fn validar_rfc_dv(trabajador: &str, campo: &str, rfc: &str, dudas: &mut Vec<DudaOcr>) {
    let limpio = clean_alphanumeric_input(rfc);
    if limpio.is_empty() || is_generic_sat_identifier(&limpio) {
        return;
    }
    // Ni un RFC de relleno del SUA (XXXX-010101-…) ni uno de 10 posiciones (sin homoclave) es duda.
    if limpio.starts_with("XXXX010101") || limpio.chars().count() == 10 {
        return;
    }
    if let Some(motivo) = aviso_rfc(&limpio) {
        dudas.push(DudaOcr {
            trabajador: trabajador.to_string(),
            campo: campo.to_string(),
            valor_leido: limpio,
            motivo,
        });
    }
}

fn periodo_de_detalle(emp: &Employee, d: &DataEmployee) -> Option<(i32, u32)> {
    let mes_str = d.mes_periodo.as_deref().or(emp.mes_periodo.as_deref())?;
    let anio_str = d.anio_periodo.as_deref().or(emp.anio_periodo.as_deref())?;
    let mes = month_to_num(mes_str);
    let anio = anio_str.trim().parse::<i32>().ok()?;
    if (1..=12).contains(&mes) {
        Some((anio, mes))
    } else {
        None
    }
}

/// Un dato que no se alcanzó a leer también es una duda: sin esto se cargaría incompleto y en silencio.
fn comprobar_datos_faltantes(biz: &Business, dudas: &mut Vec<DudaOcr>) {
    let vacio = |v: &Option<String>| v.as_deref().is_none_or(|t| t.trim().is_empty());
    let mut falta = |trabajador: &str, campo: &str, motivo: String| {
        dudas.push(DudaOcr {
            trabajador: trabajador.to_string(),
            campo: campo.to_string(),
            valor_leido: "(no se leyó)".to_string(),
            motivo,
        });
    };
    for (campo, valor) in [("Registro Patronal", &biz.registro_patronal), ("RFC del patrón", &biz.rfc)] {
        if vacio(valor) {
            falta("Datos del patrón", campo, "No se alcanzó a leer.".to_string());
        }
    }
    for emp in &biz.employees {
        let trabajador = descripcion_trabajador(emp);
        if vacio(&emp.no_seguro_social) {
            falta(&trabajador, "NSS", "No se alcanzó a leer.".to_string());
        }
        if emp.data_employee.is_empty() {
            falta(&trabajador, "Importes", "No se alcanzó a leer ningún renglón de este trabajador.".to_string());
        }
        for d in &emp.data_employee {
            let columnas = [
                ("días", d.dias), ("SDI", d.sdi), ("C.F.", d.cf), ("Exc. Pat.", d.exc_pat), ("Exc. Obr.", d.exc_obr),
                ("P.D. Pat.", d.pd_pat), ("P.D. Obr.", d.pd_obr), ("G.M.P. Pat.", d.gmp_pat), ("G.M.P. Obr.", d.gmp_obr),
                ("R.T.", d.rt), ("I.V. Pat.", d.iv_pat), ("I.V. Obr.", d.iv_obr), ("G.P.S.", d.gps),
                ("Patronal", d.patronal), ("Obrera", d.obrera), ("Subtotal", d.subtotal),
            ];
            let faltan: Vec<&str> = columnas.iter().filter(|c| c.1.is_none()).map(|c| c.0).collect();
            // El SUA imprime la baja en su propio renglón, solo con la fecha. Si traía importes que no se
            // leyeron, se nota en los totales del pie.
            let baja_sin_importes = faltan.len() == columnas.len() && d.clave.as_deref() == Some("baja");
            if !faltan.is_empty() && !baja_sin_importes {
                falta(
                    &trabajador,
                    "Importes",
                    format!("Falta un dato en el renglón y los demás pueden haberse recorrido: {}.", faltan.join(", ")),
                );
            }
        }
    }
}

fn comprobar_renglon(emp: &Employee, trabajador: &str, d: &DataEmployee, dudas: &mut Vec<DudaOcr>) {
    // 1. patronal + obrera = subtotal con tolerancia de $0.01 en Decimal.
    if let (Some(pat), Some(obr), Some(sub)) = (d.patronal, d.obrera, d.subtotal) {
        let pat_d = dec_dos_dec(pat);
        let obr_d = dec_dos_dec(obr);
        let sub_d = dec_dos_dec(sub);
        let suma = pat_d + obr_d;
        if (suma - sub_d).abs() > TOLERANCIA_CENTAVO {
            dudas.push(DudaOcr {
                trabajador: trabajador.to_string(),
                campo: "Subtotal".to_string(),
                valor_leido: format!("{sub_d:.2}"),
                motivo: format!(
                    "Patronal ({pat_d:.2}) + obrera ({obr_d:.2}) = {suma:.2}, distinto del subtotal leído ({sub_d:.2})."
                ),
            });
        }
    }

    // Los conceptos también deben dar el patronal y la obrera: así se nota un importe mal leído aunque
    // el subtotal cuadre.
    for (campo, total, conceptos) in [
        ("Patronal", d.patronal, &[d.cf, d.exc_pat, d.pd_pat, d.gmp_pat, d.rt, d.iv_pat, d.gps][..]),
        ("Obrera", d.obrera, &[d.exc_obr, d.pd_obr, d.gmp_obr, d.iv_obr][..]),
    ] {
        let (Some(total), Some(valores)) = (total, conceptos.iter().copied().collect::<Option<Vec<f64>>>())
        else {
            continue;
        };
        let suma: Decimal = valores.into_iter().map(dec_dos_dec).sum();
        let total = dec_dos_dec(total);
        if (suma - total).abs() > TOLERANCIA_CONCEPTOS {
            dudas.push(DudaOcr {
                trabajador: trabajador.to_string(),
                campo: campo.to_string(),
                valor_leido: format!("{total:.2}"),
                motivo: format!("Los conceptos del renglón suman {suma:.2}, distinto de lo leído ({total:.2})."),
            });
        }
    }

    // 2. Fecha dentro del periodo.
    if let Some(fecha) = d.fecha {
        if let Some((anio, mes)) = periodo_de_detalle(emp, d) {
            if fecha.year() != anio || fecha.month() != mes {
                dudas.push(DudaOcr {
                    trabajador: trabajador.to_string(),
                    campo: "Fecha".to_string(),
                    valor_leido: fecha.format("%d/%m/%Y").to_string(),
                    motivo: format!(
                        "La fecha {} queda fuera del periodo {:02}/{anio}.",
                        fecha.format("%d/%m/%Y"),
                        mes
                    ),
                });
            }
        }
    }

    // 3. Días entre 0 y 31.
    if let Some(dias) = d.dias {
        if !dias.is_finite() || dias < 0.0 || dias > 31.0 {
            dudas.push(DudaOcr {
                trabajador: trabajador.to_string(),
                campo: "Días".to_string(),
                valor_leido: format!("{dias}"),
                motivo: "Los días cotizados deben estar entre 0 y 31.".to_string(),
            });
        }
    }

    // 4. SDI mayor que cero.
    if let Some(sdi) = d.sdi {
        if !sdi.is_finite() || sdi <= 0.0 {
            dudas.push(DudaOcr {
                trabajador: trabajador.to_string(),
                campo: "SDI".to_string(),
                valor_leido: format!("{sdi:.2}"),
                motivo: "El SDI debe ser mayor que cero.".to_string(),
            });
        }
    }
}

fn comparar_total(
    campo: &str,
    calculado: Decimal,
    impreso: Option<Decimal>,
    dudas: &mut Vec<DudaOcr>,
) {
    let Some(esp) = impreso else {
        return;
    };
    let calc_r = calculado.round_dp(2);
    let esp_r = esp.round_dp(2);
    if (calc_r - esp_r).abs() > TOLERANCIA_CENTAVO {
        dudas.push(DudaOcr {
            trabajador: "Totales del documento".to_string(),
            campo: campo.to_string(),
            valor_leido: format!("{esp_r:.2}"),
            motivo: format!(
                "La suma de renglones ({calc_r:.2}) no coincide con el total impreso ({esp_r:.2})."
            ),
        });
    }
}

fn comprobar_totales(
    biz: &Business,
    totales: &TotalesImpresos,
    dudas: &mut Vec<DudaOcr>,
) {
    if let Some(esp_cot) = totales.total_cotizantes {
        let leidos = biz.employees.len();
        if leidos != esp_cot {
            dudas.push(DudaOcr {
                trabajador: "Totales del documento".to_string(),
                campo: "Total de Cotizantes".to_string(),
                valor_leido: esp_cot.to_string(),
                motivo: format!(
                    "Se leyeron {leidos} trabajador(es), pero el total de cotizantes impreso indica {esp_cot}."
                ),
            });
        }
    }

    let mut sum_dias = Decimal::ZERO;
    let mut sum_cf = Decimal::ZERO;
    let mut sum_exc_pat = Decimal::ZERO;
    let mut sum_exc_obr = Decimal::ZERO;
    let mut sum_pd_pat = Decimal::ZERO;
    let mut sum_pd_obr = Decimal::ZERO;
    let mut sum_gmp_pat = Decimal::ZERO;
    let mut sum_gmp_obr = Decimal::ZERO;
    let mut sum_rt = Decimal::ZERO;
    let mut sum_iv_pat = Decimal::ZERO;
    let mut sum_iv_obr = Decimal::ZERO;
    let mut sum_gps = Decimal::ZERO;
    let mut sum_patronal = Decimal::ZERO;
    let mut sum_obrera = Decimal::ZERO;
    let mut sum_subtotal = Decimal::ZERO;

    for emp in &biz.employees {
        for d in &emp.data_employee {
            if let Some(v) = d.dias {
                sum_dias += decimal_desde_f64(v);
            }
            if let Some(v) = d.cf {
                sum_cf += dec_dos_dec(v);
            }
            if let Some(v) = d.exc_pat {
                sum_exc_pat += dec_dos_dec(v);
            }
            if let Some(v) = d.exc_obr {
                sum_exc_obr += dec_dos_dec(v);
            }
            if let Some(v) = d.pd_pat {
                sum_pd_pat += dec_dos_dec(v);
            }
            if let Some(v) = d.pd_obr {
                sum_pd_obr += dec_dos_dec(v);
            }
            if let Some(v) = d.gmp_pat {
                sum_gmp_pat += dec_dos_dec(v);
            }
            if let Some(v) = d.gmp_obr {
                sum_gmp_obr += dec_dos_dec(v);
            }
            if let Some(v) = d.rt {
                sum_rt += dec_dos_dec(v);
            }
            if let Some(v) = d.iv_pat {
                sum_iv_pat += dec_dos_dec(v);
            }
            if let Some(v) = d.iv_obr {
                sum_iv_obr += dec_dos_dec(v);
            }
            if let Some(v) = d.gps {
                sum_gps += dec_dos_dec(v);
            }
            if let Some(v) = d.patronal {
                sum_patronal += dec_dos_dec(v);
            }
            if let Some(v) = d.obrera {
                sum_obrera += dec_dos_dec(v);
            }
            if let Some(v) = d.subtotal {
                sum_subtotal += dec_dos_dec(v);
            }
        }
    }

    comparar_total("Total de Días", sum_dias, totales.dias, dudas);
    comparar_total("Cuota Fija", sum_cf, totales.cf, dudas);
    comparar_total("Excedente Patronal", sum_exc_pat, totales.exc_pat, dudas);
    comparar_total("Excedente Obrera", sum_exc_obr, totales.exc_obr, dudas);
    comparar_total("Prestaciones en Dinero Patronal", sum_pd_pat, totales.pd_pat, dudas);
    comparar_total("Prestaciones en Dinero Obrera", sum_pd_obr, totales.pd_obr, dudas);
    comparar_total("Gastos Médicos Patronal", sum_gmp_pat, totales.gmp_pat, dudas);
    comparar_total("Gastos Médicos Obrera", sum_gmp_obr, totales.gmp_obr, dudas);
    comparar_total("Riesgos de Trabajo", sum_rt, totales.rt, dudas);
    comparar_total("Invalidez y Vida Patronal", sum_iv_pat, totales.iv_pat, dudas);
    comparar_total("Invalidez y Vida Obrera", sum_iv_obr, totales.iv_obr, dudas);
    comparar_total("Guarderías y Prestaciones Sociales", sum_gps, totales.gps, dudas);
    comparar_total("Total Patronal", sum_patronal, totales.patronal, dudas);
    comparar_total("Total Obrera", sum_obrera, totales.obrera, dudas);
    comparar_total("Total Subtotal", sum_subtotal, totales.subtotal, dudas);
}

/// Caja de texto reconstruida preservando la confianza de cada carácter normalizado.
struct CajaNormalizada {
    texto: String,
    confianzas: Vec<f32>,
}

fn construir_cajas_normalizadas(paginas: &[PaginaOcr]) -> Vec<CajaNormalizada> {
    let mut salida = Vec::new();
    for pagina in paginas {
        let mut por_caja: BTreeMap<usize, Vec<&LetraOcr>> = BTreeMap::new();
        for l in &pagina.letras {
            if !l.texto.is_empty() {
                por_caja.entry(l.caja).or_default().push(l);
            }
        }
        for mut grupo in por_caja.into_values() {
            grupo.sort_by(|a, b| a.x0.total_cmp(&b.x0));
            let mut texto = String::new();
            let mut confianzas = Vec::new();
            for l in grupo {
                for ch in l.texto.chars() {
                    if ch.is_alphanumeric() || ch == '.' || ch == '/' {
                        texto.push(ch.to_ascii_uppercase());
                        confianzas.push(l.confianza);
                    }
                }
            }
            if !texto.is_empty() {
                salida.push(CajaNormalizada { texto, confianzas });
            }
        }
    }
    salida
}

fn normalizar_para_confianza(valor: &str) -> String {
    valor
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '.' || *c == '/')
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

fn confianza_minima_de_valor(
    cajas: &[CajaNormalizada],
    valor: &str,
    coincidencia_exacta: bool,
) -> Option<f32> {
    let aguja = normalizar_para_confianza(valor);
    if aguja.is_empty() {
        return None;
    }
    let aguja_len = aguja.chars().count();
    let mut mejor_min: Option<f32> = None;

    for caja in cajas {
        if coincidencia_exacta {
            if caja.texto != aguja {
                continue;
            }
            let min_c = caja
                .confianzas
                .iter()
                .copied()
                .filter(|c| c.is_finite())
                .fold(f32::INFINITY, f32::min);
            if min_c.is_finite() {
                mejor_min = Some(mejor_min.map_or(min_c, |m| m.min(min_c)));
            }
            continue;
        }

        if let Some(byte_pos) = caja.texto.find(&aguja) {
            let char_inicio = caja.texto[..byte_pos].chars().count();
            let char_fin = (char_inicio + aguja_len).min(caja.confianzas.len());
            if char_fin <= char_inicio {
                continue;
            }
            let min_c = caja.confianzas[char_inicio..char_fin]
                .iter()
                .copied()
                .filter(|c| c.is_finite())
                .fold(f32::INFINITY, f32::min);
            if min_c.is_finite() {
                mejor_min = Some(mejor_min.map_or(min_c, |m| m.min(min_c)));
            }
        }
    }

    mejor_min
}

fn comprobar_campo_confianza(
    cajas: &[CajaNormalizada],
    vistos: &mut HashSet<(String, String, String)>,
    trabajador: &str,
    campo: &str,
    valor: &str,
    coincidencia_exacta: bool,
    dudas: &mut Vec<DudaOcr>,
) {
    if valor.trim().is_empty() {
        return;
    }
    if let Some(conf_min) = confianza_minima_de_valor(cajas, valor, coincidencia_exacta) {
        if conf_min < UMBRAL_CONFIANZA_LETRA {
            let clave = (trabajador.to_string(), campo.to_string(), valor.to_string());
            if vistos.insert(clave) {
                dudas.push(DudaOcr {
                    trabajador: trabajador.to_string(),
                    campo: campo.to_string(),
                    valor_leido: valor.to_string(),
                    motivo: format!(
                        "El lector no está seguro de este dato (confianza {:.0}%).",
                        (conf_min * 100.0).max(0.0)
                    ),
                });
            }
        }
    }
}

fn comprobar_confianzas_business(
    biz: &Business,
    paginas: &[PaginaOcr],
    dudas: &mut Vec<DudaOcr>,
) {
    if paginas.is_empty() {
        return;
    }
    let cajas = construir_cajas_normalizadas(paginas);
    if cajas.is_empty() {
        return;
    }
    let mut vistos = HashSet::new();

    if let Some(ref rp) = biz.registro_patronal {
        comprobar_campo_confianza(&cajas, &mut vistos, "Datos del patrón", "Registro Patronal", rp, false, dudas);
    }
    if let Some(ref rfc) = biz.rfc {
        comprobar_campo_confianza(&cajas, &mut vistos, "Datos del patrón", "RFC del patrón", rfc, false, dudas);
    }
    if let Some(ref razon) = biz.razon_social {
        comprobar_campo_confianza(&cajas, &mut vistos, "Datos del patrón", "Razón social", razon, false, dudas);
    }

    for emp in &biz.employees {
        let trabajador = descripcion_trabajador(emp);
        if let Some(ref nss) = emp.no_seguro_social {
            comprobar_campo_confianza(&cajas, &mut vistos, &trabajador, "NSS", nss, false, dudas);
        }
        if let Some(ref rfc) = emp.rfc {
            comprobar_campo_confianza(&cajas, &mut vistos, &trabajador, "RFC", rfc, false, dudas);
        }
        if let Some(ref curp) = emp.curp {
            comprobar_campo_confianza(&cajas, &mut vistos, &trabajador, "CURP", curp, false, dudas);
        }
        if let Some(ref nombre) = emp.nombre {
            comprobar_campo_confianza(&cajas, &mut vistos, &trabajador, "Nombre", nombre, false, dudas);
        }
        for d in &emp.data_employee {
            if let Some(fecha) = d.fecha {
                let s = fecha.format("%d/%m/%Y").to_string();
                comprobar_campo_confianza(&cajas, &mut vistos, &trabajador, "Fecha", &s, true, dudas);
            }
            if let Some(dias) = d.dias {
                let s = if (dias - dias.round()).abs() < 1e-6 {
                    format!("{}", dias.round() as i64)
                } else {
                    format!("{dias:.2}")
                };
                comprobar_campo_confianza(&cajas, &mut vistos, &trabajador, "Días", &s, true, dudas);
            }
            for (campo, val) in [
                ("SDI", d.sdi),
                ("Cuota Fija", d.cf),
                ("Excedente Patronal", d.exc_pat),
                ("Excedente Obrera", d.exc_obr),
                ("Prestaciones en Dinero Patronal", d.pd_pat),
                ("Prestaciones en Dinero Obrera", d.pd_obr),
                ("Gastos Médicos Patronal", d.gmp_pat),
                ("Gastos Médicos Obrera", d.gmp_obr),
                ("Riesgos de Trabajo", d.rt),
                ("Invalidez y Vida Patronal", d.iv_pat),
                ("Invalidez y Vida Obrera", d.iv_obr),
                ("Guarderías", d.gps),
                ("Patronal", d.patronal),
                ("Obrera", d.obrera),
                ("Subtotal", d.subtotal),
            ] {
                if let Some(v) = val {
                    let s = format!("{v:.2}");
                    comprobar_campo_confianza(&cajas, &mut vistos, &trabajador, campo, &s, true, dudas);
                }
            }
        }
    }
}

/// Comprueba los importes de una cédula digital. Un PDF editado o vuelto a guardar puede traer un renglón
/// desalineado que se parte en dos y recorre los importes; sin esto se cargaría mal y en silencio.
pub fn comprobar_importes_digital(biz: &Business, texto: &str) -> Vec<DudaOcr> {
    let mut dudas = Vec::new();
    if crate::cedulas::ema::is_ema_document(texto) {
        return dudas;
    }
    comprobar_datos_faltantes(biz, &mut dudas);
    dudas.retain(|d| d.campo == "Importes");
    for emp in &biz.employees {
        let trabajador = descripcion_trabajador(emp);
        for d in &emp.data_employee {
            comprobar_renglon(emp, &trabajador, d, &mut dudas);
        }
    }
    if normalizar_texto(texto).matches("total de cotizantes").count() <= 1 {
        comprobar_totales(biz, &extraer_totales_impresos(texto), &mut dudas);
    }
    dudas
}

/// Comprueba los datos de una cédula que vino de OCR.
/// No modifica ningún valor; devuelve únicamente la lista de dudas encontradas.
pub fn comprobar_cedula_ocr(
    biz: &Business,
    texto_ocr: &str,
    paginas_letras: &[PaginaOcr],
) -> Vec<DudaOcr> {
    let mut dudas = Vec::new();
    // La propuesta EMA trae otras columnas y otro pie: ahí no se exige lo que solo imprime el SUA.
    let es_sua = !crate::cedulas::ema::is_ema_document(texto_ocr);

    if es_sua {
        comprobar_datos_faltantes(biz, &mut dudas);
    }
    if let Some(ref rfc_patron) = biz.rfc {
        validar_rfc_dv("Datos del patrón", "RFC del patrón", rfc_patron, &mut dudas);
    }

    for emp in &biz.employees {
        let trabajador = descripcion_trabajador(emp);
        if let Some(ref nss) = emp.no_seguro_social {
            validar_nss_dv(&trabajador, nss, &mut dudas);
        }
        if let Some(ref curp) = emp.curp {
            validar_curp_dv(&trabajador, curp, &mut dudas);
        }
        if let Some(ref rfc) = emp.rfc {
            validar_rfc_dv(&trabajador, "RFC", rfc, &mut dudas);
        }
        for d in &emp.data_employee {
            comprobar_renglon(emp, &trabajador, d, &mut dudas);
        }
    }

    // Con varias cédulas en un mismo PDF no se sabe qué total corresponde a cuál.
    if normalizar_texto(texto_ocr).matches("total de cotizantes").count() <= 1 {
        let totales = extraer_totales_impresos(texto_ocr);
        comprobar_totales(biz, &totales, &mut dudas);
        if es_sua && (totales.subtotal.is_none() || totales.total_cotizantes.is_none()) {
            dudas.push(DudaOcr {
                trabajador: "Totales del documento".to_string(),
                campo: "Totales".to_string(),
                valor_leido: "(no se leyó)".to_string(),
                motivo: format!(
                    "No se alcanzaron a leer los totales del pie, así que no se pudo comprobar que estén todos los trabajadores ni sus importes. Se leyeron {}.",
                    biz.employees.len()
                ),
            });
        }
    }
    comprobar_confianzas_business(biz, paginas_letras, &mut dudas);

    dudas
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    // Datos completamente sintéticos y válidos.
    const NSS_VALIDO: &str = "12345678903";
    const NSS_INVALIDO: &str = "12345678901";
    const CURP_VALIDA: &str = "SAMT840512HCLLNM00";
    const CURP_DV_MALO: &str = "SAMT840512HCLLNM09";
    const RFC_VALIDO: &str = "XAXX010101000";

    fn empleado_base() -> Employee {
        Employee {
            no_seguro_social: Some(NSS_VALIDO.to_string()),
            nombre: Some("PRUEBA UNO EJEMPLO".to_string()),
            rfc: Some(RFC_VALIDO.to_string()),
            curp: Some(CURP_VALIDA.to_string()),
            mes_periodo: Some("MARZO".to_string()),
            anio_periodo: Some("2026".to_string()),
            data_employee: vec![DataEmployee {
                mes_periodo: Some("MARZO".to_string()),
                anio_periodo: Some("2026".to_string()),
                fecha: NaiveDate::from_ymd_opt(2026, 3, 15),
                dias: Some(30.0),
                sdi: Some(350.00),
                inc: Some(0.0),
                aus: Some(0.0),
                cf: Some(100.00),
                exc_pat: Some(0.0),
                exc_obr: Some(0.0),
                pd_pat: Some(10.00),
                pd_obr: Some(10.00),
                gmp_pat: Some(15.00),
                gmp_obr: Some(15.00),
                rt: Some(50.00),
                iv_pat: Some(15.00),
                iv_obr: Some(25.00),
                gps: Some(10.00),
                patronal: Some(200.00),
                obrera: Some(50.00),
                subtotal: Some(250.00),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn negocio() -> Business {
        let mut biz = Business::new();
        biz.registro_patronal = Some("A0000000101".to_string());
        biz.rfc = Some("XAXX010101000".to_string());
        biz
    }

    /// Dudas de los datos, sin la de «no se leyeron los totales» (estas pruebas no traen el pie).
    fn sin_totales(biz: &Business) -> Vec<DudaOcr> {
        comprobar_cedula_ocr(biz, "", &[]).into_iter().filter(|d| d.campo != "Totales").collect()
    }

    fn letras_de(caja: usize, texto: &str, confianza: f32) -> Vec<LetraOcr> {
        texto
            .chars()
            .enumerate()
            .map(|(i, ch)| LetraOcr {
                texto: ch.to_string(),
                x0: i as f32 * 5.0,
                x1: (i + 1) as f32 * 5.0,
                linea_base: 10.0,
                confianza,
                caja,
                alto: 8.0,
            })
            .collect()
    }

    #[test]
    fn cedula_correcta_no_genera_dudas() {
        let mut biz = negocio();
        biz.rfc = Some("XAXX010101000".to_string());
        biz.employees.push(empleado_base());

        let texto = "Total de Cotizantes: 1\nTotal Dias: 30\nTotal Patronal: 200.00\nTotal Obrera: 50.00\nSubtotal: 250.00\n";
        let pag = PaginaOcr {
            indice: 0,
            ancho_pt: 612.0,
            alto_pt: 792.0,
            letras: [
                letras_de(0, NSS_VALIDO, 0.99),
                letras_de(1, "250.00", 0.95),
            ]
            .concat(),
        };

        let dudas = comprobar_cedula_ocr(&biz, texto, &[pag]);
        assert!(dudas.is_empty(), "no debía haber dudas: {dudas:?}");
    }

    #[test]
    fn rfc_generico_y_de_10_posiciones_no_son_duda() {
        let mut biz = negocio();
        let mut emp = empleado_base();
        emp.rfc = Some("PRUE800101".to_string()); // 10 posiciones
        biz.rfc = Some("XEXX010101000".to_string());
        biz.employees.push(emp);

        let dudas = sin_totales(&biz);
        assert!(dudas.is_empty(), "no debía marcar RFC genérico o de 10: {dudas:?}");
    }

    #[test]
    fn detecta_dv_invalido_en_nss_curp_y_rfc() {
        let mut biz = negocio();
        let mut emp = empleado_base();
        emp.no_seguro_social = Some(NSS_INVALIDO.to_string());
        emp.curp = Some(CURP_DV_MALO.to_string());
        emp.rfc = Some("SAMT840512ZZ8".to_string());
        biz.employees.push(emp);

        let dudas = comprobar_cedula_ocr(&biz, "", &[]);
        assert!(dudas.iter().any(|d| d.campo == "NSS"));
        assert!(dudas.iter().any(|d| d.campo == "CURP"));
        assert!(dudas.iter().any(|d| d.campo == "RFC"));
    }

    #[test]
    fn la_baja_sin_importes_no_es_duda_pero_un_renglon_partido_si() {
        let mut emp = empleado_base();
        emp.data_employee.push(DataEmployee {
            clave: Some("baja".to_string()),
            fecha: NaiveDate::from_ymd_opt(2026, 3, 20),
            mes_periodo: Some("MARZO".to_string()),
            anio_periodo: Some("2026".to_string()),
            ..Default::default()
        });
        let mut biz = negocio();
        biz.employees.push(emp);
        assert!(sin_totales(&biz).is_empty());
        assert!(comprobar_importes_digital(&biz, "").is_empty());

        // Un alta sin importes sí se avisa: el SUA siempre los imprime.
        biz.employees[0].data_employee[1].clave = Some("alta".to_string());
        assert_eq!(comprobar_importes_digital(&biz, "").len(), 1);

        // Renglón partido en dos: los importes se recorren y faltan los últimos.
        biz.employees[0].data_employee.truncate(1);
        let d = &mut biz.employees[0].data_employee[0];
        (d.gps, d.patronal, d.obrera, d.subtotal) = (None, None, None, None);
        let dudas = comprobar_importes_digital(&biz, "");
        assert_eq!(dudas.len(), 1);
        assert!(dudas[0].motivo.contains("G.P.S., Patronal, Obrera, Subtotal"));
    }

    #[test]
    fn detecta_descuadre_renglon_en_decimal_con_tolerancia_un_centavo() {
        let mut biz = negocio();
        let mut emp = empleado_base();
        // Diferencia exacta de $0.01 -> aceptable
        emp.data_employee[0].subtotal = Some(250.01);
        biz.employees.push(emp);
        assert!(sin_totales(&biz).is_empty());

        // Diferencia de $0.02 -> duda
        biz.employees[0].data_employee[0].subtotal = Some(250.02);
        let dudas = comprobar_cedula_ocr(&biz, "", &[]);
        assert!(dudas.iter().any(|d| d.campo == "Subtotal"));
    }

    #[test]
    fn detecta_totales_impresos_y_total_cotizantes() {
        let mut biz = negocio();
        biz.employees.push(empleado_base());

        let texto = "Total de Cotizantes: 2\nTotal Dias: 31\nTotal Patronal: 210.00\nTotal Obrera: 50.00\nSubtotal: 260.00\n";
        let dudas = comprobar_cedula_ocr(&biz, texto, &[]);
        assert!(dudas.iter().any(|d| d.campo == "Total de Cotizantes"));
        assert!(dudas.iter().any(|d| d.campo == "Total de Días"));
        assert!(dudas.iter().any(|d| d.campo == "Total Patronal"));
        assert!(dudas.iter().any(|d| d.campo == "Total Subtotal"));
    }

/// Pie real del SUA, con importes inventados: dos renglones intercalados y sin etiqueta.
    #[test]
    fn compara_los_totales_en_dos_renglones_del_sua() {
        let mut biz = negocio();
        let mut emp = empleado_base();
        emp.data_employee[0] = DataEmployee {
            fecha: None,
            cf: Some(100.00),
            exc_pat: Some(0.0),
            exc_obr: Some(0.0),
            pd_pat: Some(10.00),
            pd_obr: Some(4.00),
            gmp_pat: Some(15.00),
            gmp_obr: Some(5.00),
            rt: Some(80.00),
            iv_pat: Some(25.00),
            iv_obr: Some(9.00),
            gps: Some(14.00),
            patronal: Some(244.00),
            obrera: Some(18.00),
            subtotal: Some(262.00),
            ..emp.data_employee[0].clone()
        };
        biz.employees.push(emp);
        let pie = "   30   100.00   0.00   4.00   5.00   25.00   14.00   18.00\n\n  0.00  10.00  15.00  80.00  9.00  244.00  262.00\n expuestos al riesgo 30 Total de Cotizantes: 1 Total a pagar: 262.00\n";
        let dudas = comprobar_cedula_ocr(&biz, pie, &[]);
        assert!(dudas.is_empty(), "{dudas:?}");

        // Un dígito mal leído en riesgos de trabajo se nota en el renglón y en el total.
        biz.employees[0].data_employee[0].rt = Some(86.00);
        let campos: Vec<String> = comprobar_cedula_ocr(&biz, pie, &[]).into_iter().map(|d| d.campo).collect();
        assert_eq!(campos, ["Patronal", "Riesgos de Trabajo"]);
    }

        #[test]
    fn lo_que_no_se_leyo_tambien_es_duda() {
        let mut biz = negocio();
        biz.registro_patronal = None;
        let mut sin_renglon = empleado_base();
        sin_renglon.data_employee.clear();
        let mut recorrido = empleado_base();
        recorrido.data_employee[0].iv_obr = None;
        biz.employees.extend([sin_renglon, recorrido]);
        let dudas = comprobar_cedula_ocr(&biz, "", &[]);
        assert!(dudas.iter().any(|d| d.campo == "Registro Patronal"));
        assert_eq!(dudas.iter().filter(|d| d.campo == "Importes").count(), 2);
        assert!(dudas.iter().any(|d| d.motivo.contains("I.V. Obr.")));
        assert!(dudas.iter().any(|d| d.campo == "Totales"));
    }

    #[test]
    fn detecta_fecha_fuera_de_periodo_dias_invalidos_y_sdi_cero() {
        let mut biz = negocio();
        let mut emp = empleado_base();
        emp.data_employee[0].fecha = NaiveDate::from_ymd_opt(2026, 4, 1);
        emp.data_employee[0].dias = Some(32.0);
        emp.data_employee[0].sdi = Some(0.0);
        biz.employees.push(emp);

        let dudas = comprobar_cedula_ocr(&biz, "", &[]);
        assert!(dudas.iter().any(|d| d.campo == "Fecha"));
        assert!(dudas.iter().any(|d| d.campo == "Días"));
        assert!(dudas.iter().any(|d| d.campo == "SDI"));
    }

    #[test]
    fn detecta_letra_con_confianza_baja_en_dato_guardado() {
        let mut biz = negocio();
        biz.employees.push(empleado_base());

        let mut letras = letras_de(0, "1234567890", 0.99);
        letras.push(LetraOcr {
            texto: "3".to_string(),
            x0: 50.0,
            x1: 55.0,
            linea_base: 10.0,
            confianza: 0.72,
            caja: 0,
            alto: 8.0,
        });
        let pag = PaginaOcr {
            indice: 0,
            ancho_pt: 612.0,
            alto_pt: 792.0,
            letras,
        };

        let dudas = comprobar_cedula_ocr(&biz, "", &[pag]);
        assert!(dudas.iter().any(|d| d.campo == "NSS" && d.motivo.contains("72%")));
    }
}
