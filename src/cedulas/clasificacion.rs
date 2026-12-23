//! Clasificación única de los documentos de cuotas (cédulas) antes de cargarlos.
//!
//! La decisión se toma por el contenido del PDF (encabezados, títulos y totales), nunca por el
//! nombre del archivo: en la práctica hay archivos con nombres engañosos (por ejemplo una cédula
//! mensual llamada «oportunobim» o un «resumen» que sí trae trabajadores).

use chrono::NaiveDate;
use std::collections::HashSet;

use crate::cedulas::ema::{is_bimestral_document, is_ema_document};
use crate::cedulas::view_logic::es_texto_insuficiente;

/// Tipo de documento detectado en un PDF de cuotas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TipoDocumentoCedula {
    /// Cédula de Determinación de Cuotas mensual (SUA), oportuna.
    MensualSua,
    /// Propuesta de cédula mensual en formato EMA (EMI-01).
    Ema,
    /// Cédula bimestral (RCV e Infonavit). No es cuota mensual.
    Bimestral,
    /// Resumen de liquidación: totales por concepto, sin renglones de trabajadores.
    ResumenLiquidacion,
    /// Comprobante o formato de pago SIPARE / IMSS-INFONAVIT.
    Sipare,
    /// Cédula de diferencias (renglones C/D/P): diferencias a pagar, no cuotas originales.
    DiferenciasMensual,
    /// Cédula mensual con actualizaciones o recargos mayores que cero.
    Extemporanea,
    /// PDF sin capa de texto (escaneo sin OCR).
    SinTexto,
    /// Cualquier otro documento que no es cédula de cuotas SUA ni EMA.
    Otro,
}

impl TipoDocumentoCedula {
    /// Indica si el documento puede cargarse. Una extemporánea solo se carga si no hay una
    /// oportuna del mismo registro patronal y mes en el mismo lote (ver `motivos_descarte_extemporaneas`).
    pub fn es_cargable(&self) -> bool {
        matches!(self, Self::MensualSua | Self::Ema | Self::Extemporanea)
    }

    /// Categoría corta para listados y estadísticas.
    pub fn categoria(&self) -> &'static str {
        match self {
            Self::MensualSua | Self::Ema => "CUOTAS MENSUALES",
            Self::Extemporanea => "EXTEMPORÁNEA",
            Self::Bimestral => "BIMESTRAL",
            Self::ResumenLiquidacion => "RESUMEN DE LIQUIDACIÓN",
            Self::Sipare => "SIPARE",
            Self::DiferenciasMensual => "DIFERENCIAS",
            Self::SinTexto => "SIN TEXTO OCR",
            Self::Otro => "NO CORRESPONDE A SUA/EMA",
        }
    }

    /// Frase para el analista: qué es el documento y qué pasa con él.
    pub fn motivo(&self) -> &'static str {
        match self {
            Self::MensualSua => "Cédula mensual de cuotas (SUA): se carga.",
            Self::Ema => "Propuesta de cédula mensual (EMA): se carga.",
            Self::Extemporanea => {
                "Cédula extemporánea (trae actualizaciones o recargos): solo se carga si el lote no incluye la oportuna del mismo registro patronal y mes."
            }
            Self::Bimestral => "Cédula bimestral (RCV e Infonavit), no es una cuota mensual: no se carga.",
            Self::ResumenLiquidacion => "Resumen de liquidación: no trae trabajadores ni días, no se carga.",
            Self::Sipare => "Comprobante de pago SIPARE: no es una cédula de cuotas, no se carga.",
            Self::DiferenciasMensual => {
                "Cédula de diferencias (renglones C/D/P): son diferencias a pagar, no cuotas originales; no se carga."
            }
            Self::SinTexto => "El PDF no tiene texto legible (escaneo sin capa de texto): no se carga.",
            Self::Otro => "No corresponde a una cédula de cuotas SUA ni EMA: no se carga.",
        }
    }
}

/// Clasifica el texto extraído de un PDF. Es una función pura: no toca disco ni base de datos.
pub fn clasificar_documento(texto: &str) -> TipoDocumentoCedula {
    if es_texto_insuficiente(texto) {
        return TipoDocumentoCedula::SinTexto;
    }
    let t = normalizar(texto);

    // Las diferencias y los pagos comparten encabezados con las cédulas (p. ej. "aportaciones y
    // amortizaciones"), por eso se revisan antes que la bimestralidad.
    if es_diferencias(&t) {
        return TipoDocumentoCedula::DiferenciasMensual;
    }
    if es_sipare(&t) {
        return TipoDocumentoCedula::Sipare;
    }
    if es_resumen_liquidacion(&t) {
        return TipoDocumentoCedula::ResumenLiquidacion;
    }
    if is_bimestral_document(texto) {
        return TipoDocumentoCedula::Bimestral;
    }
    // EMA antes que SUA: el formato EMA también contiene "cédula de determinación de cuotas".
    if is_ema_document(texto) {
        return TipoDocumentoCedula::Ema;
    }
    if es_cedula_sua_mensual(&t) {
        return if tiene_actualizacion_o_recargos(texto) {
            TipoDocumentoCedula::Extemporanea
        } else {
            TipoDocumentoCedula::MensualSua
        };
    }
    TipoDocumentoCedula::Otro
}

/// Clave de periodo de un documento: registro patronal canónico, mes (1-12) y año.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ClavePeriodo {
    pub rp: String,
    pub mes: u32,
    pub anio: i32,
}

/// Para cada documento del lote devuelve el motivo por el que se descarta, o `None` si se carga.
///
/// Solo se descartan las extemporáneas cuyo registro patronal y mes también tienen una oportuna
/// (MensualSua o Ema) en el mismo lote. Las demás no se tocan aquí.
pub fn motivos_descarte_extemporaneas(lote: &[(TipoDocumentoCedula, Option<ClavePeriodo>)]) -> Vec<Option<String>> {
    let oportunas: HashSet<&ClavePeriodo> = lote
        .iter()
        .filter(|(tipo, _)| matches!(tipo, TipoDocumentoCedula::MensualSua | TipoDocumentoCedula::Ema))
        .filter_map(|(_, clave)| clave.as_ref())
        .collect();

    lote.iter()
        .map(|(tipo, clave)| {
            if *tipo != TipoDocumentoCedula::Extemporanea {
                return None;
            }
            let clave = clave.as_ref()?;
            if oportunas.contains(clave) {
                Some(motivo_extemporanea_descartada(clave.mes, clave.anio))
            } else {
                None
            }
        })
        .collect()
}

/// Motivo con el que se descarta una extemporánea porque ya hay su oportuna en el lote.
pub fn motivo_extemporanea_descartada(mes: u32, anio: i32) -> String {
    format!("Extemporánea: ya se cargó la oportuna de {} {}", nombre_mes(mes), anio)
}

/// Indica si el mes (año, mes) cae fuera de todos los periodos de las obras de las revisiones
/// del registro patronal. Sin periodos conocidos no se puede juzgar y devuelve `false`.
pub fn mes_fuera_de_periodos(anio: i32, mes: u32, periodos: &[(NaiveDate, NaiveDate)]) -> bool {
    if periodos.is_empty() {
        return false;
    }
    let Some(ini_mes) = NaiveDate::from_ymd_opt(anio, mes, 1) else {
        return false;
    };
    let fin_mes = if mes == 12 {
        NaiveDate::from_ymd_opt(anio + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(anio, mes + 1, 1)
    }
    .map(|d| d.pred_opt().unwrap_or(d))
    .unwrap_or(ini_mes);

    !periodos
        .iter()
        .any(|(ini, fin)| *ini <= fin_mes && *fin >= ini_mes)
}

/// Nombre del mes en español, en minúsculas.
pub fn nombre_mes(mes: u32) -> &'static str {
    match mes {
        1 => "enero",
        2 => "febrero",
        3 => "marzo",
        4 => "abril",
        5 => "mayo",
        6 => "junio",
        7 => "julio",
        8 => "agosto",
        9 => "septiembre",
        10 => "octubre",
        11 => "noviembre",
        12 => "diciembre",
        _ => "mes desconocido",
    }
}

fn es_diferencias(t: &str) -> bool {
    t.contains("de diferencias") || t.contains("debio cotizar")
}

fn es_sipare(t: &str) -> bool {
    t.contains("comprobante de pago sipare") || t.contains("formato para pago de cuotas")
}

fn es_resumen_liquidacion(t: &str) -> bool {
    t.contains("resumen de liquidacion") && !t.contains("cedula de determinacion de cuotas")
}

fn es_cedula_sua_mensual(t: &str) -> bool {
    t.contains("cedula de determinacion de cuotas")
        || t.contains("sistema unico de autodeterminacion")
        || t.contains("emision mensual")
        || (t.contains("registro patronal") && t.contains("delegacion imss"))
}

/// Busca en los totales de actualizaciones y recargos algún importe mayor que cero.
/// Solo cuenta números con punto decimal, así un «4 Ramas» no se toma como importe.
fn tiene_actualizacion_o_recargos(texto: &str) -> bool {
    const ETIQUETAS: [&str; 6] = [
        "actualizacion",
        "recargos",
        "total de actualizaciones",
        "total actualizaciones",
        "total de recargos",
        "total recargos",
    ];
    texto.lines().any(|linea| {
        let l = normalizar(linea);
        let l = l.trim_start();
        ETIQUETAS.iter().any(|e| l.starts_with(e))
            && l.split_whitespace().any(|tok| {
                tok.contains('.')
                    && tok
                        .replace(',', "")
                        .trim_matches(|c: char| !(c.is_ascii_digit() || c == '.'))
                        .parse::<f64>()
                        .map(|v| v > 0.0)
                        .unwrap_or(false)
            })
    })
}

/// Minúsculas y sin acentos, para comparar encabezados sin depender de la tipografía del PDF.
fn normalizar(s: &str) -> String {
    s.chars()
        .filter(|c| !('\u{0300}'..='\u{036f}').contains(c) && *c != '\u{feff}')
        .flat_map(|c| c.to_lowercase())
        .map(|c| match c {
            'á' | 'à' | 'ä' | 'â' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            other => other,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Manual: `CEDULAS_DIR=<carpeta> cargo test clasifica_carpeta_real -- --ignored --nocapture`.
    #[test]
    #[ignore = "necesita CEDULAS_DIR con PDF reales"]
    fn clasifica_carpeta_real() {
        let dir = std::env::var("CEDULAS_DIR").expect("CEDULAS_DIR");
        let mut archivos =
            crate::file_dialog::escanear_archivos_por_extension(std::path::Path::new(&dir), &["pdf"]).archivos;
        archivos.sort();
        for a in archivos {
            let tipo = match crate::cedulas::pdf_extractor::extract_with_layout(&a) {
                Ok(t) => format!("{:?}", clasificar_documento(&t)),
                Err(e) => format!("ERROR {e}"),
            };
            println!("{tipo:<22} {}", a.strip_prefix(&dir).unwrap_or(&a).display());
        }
    }

    /// Texto sintético y anonimizado de una cédula mensual oportuna.
    fn cedula_mensual(extra: &str) -> String {
        format!(
            "SISTEMA ÚNICO DE AUTODETERMINACIÓN\n\
             CÉDULA DE DETERMINACIÓN DE CUOTAS\n\
             Período de Proceso: Marzo-2026\n\
             Registro Patronal: A00-00000-00-0  RFC: XXX-000000-XX0\n\
             Nombre o Razón Social: EMPRESA EJEMPLO SA DE CV\n\
             Delegación IMSS: COAHUILA 05\n\
             {extra}\n\
             DETALLE DE TRABAJADORES\n\
             00 00 00 0000 0 TRABAJADOR EJEMPLO UNO\n"
        )
    }

    fn clave(rp: &str, mes: u32, anio: i32) -> Option<ClavePeriodo> {
        Some(ClavePeriodo { rp: rp.to_string(), mes, anio })
    }

    #[test]
    fn texto_corto_es_sin_texto() {
        assert_eq!(clasificar_documento("   "), TipoDocumentoCedula::SinTexto);
        assert!(!TipoDocumentoCedula::SinTexto.es_cargable());
    }

    #[test]
    fn cedula_mensual_oportuna_se_carga() {
        let t = cedula_mensual("Recargos      0.00   0.00\nActualización  0.00   0.00");
        assert_eq!(clasificar_documento(&t), TipoDocumentoCedula::MensualSua);
        assert!(TipoDocumentoCedula::MensualSua.es_cargable());
    }

    #[test]
    fn cedula_con_recargos_es_extemporanea() {
        let t = cedula_mensual("Recargos      10.91   0.00\nTotal de Recargos:  21.82");
        assert_eq!(clasificar_documento(&t), TipoDocumentoCedula::Extemporanea);
    }

    #[test]
    fn numero_de_ramas_no_cuenta_como_recargo() {
        let t = cedula_mensual("Actualización 4 Ramas     0.00");
        assert_eq!(clasificar_documento(&t), TipoDocumentoCedula::MensualSua);
    }

    #[test]
    fn cedula_bimestral_no_se_carga() {
        let t = "SISTEMA ÚNICO DE AUTODETERMINACIÓN\nCÉDULA DE DETERMINACIÓN DE CUOTAS\n\
                 OBRERO-PATRONALES, APORTACIONES Y AMORTIZACIONES\n\
                 Bimestre de Proceso: Abril-2026\nRegistro Patronal: A00-00000-00-0\n\
                 DETALLE DE TRABAJADORES\n00 00 00 0000 0 TRABAJADOR EJEMPLO\n";
        assert_eq!(clasificar_documento(t), TipoDocumentoCedula::Bimestral);
    }

    #[test]
    fn resumen_sin_trabajadores_no_se_carga() {
        let t = "SISTEMA ÚNICO DE AUTODETERMINACIÓN\nRESUMEN DE LIQUIDACIÓN\n\
                 Mes de Proceso: Enero-2026\nRegistro Patronal: A00-00000-00-0\n\
                 Cuota Fija   1,431.00\nRiesgos de Trabajo   1,145.44\n";
        assert_eq!(clasificar_documento(t), TipoDocumentoCedula::ResumenLiquidacion);
    }

    #[test]
    fn diferencias_con_renglones_cdp_no_se_cargan() {
        let t = "SISTEMA ÚNICO DE AUTODETERMINACIÓN\nCÉDULA MENSUAL DE DIFERENCIAS OBRERO-PATRONAL\n\
                 Período de Proceso: abril - 2026\n\
                 00-00-00-0000-0  TRABAJADOR EJEMPLO\nC  30  717.94  0.00\nD  30  717.93  0.00\nP  0  0.00  0.00\n";
        assert_eq!(clasificar_documento(t), TipoDocumentoCedula::DiferenciasMensual);
        assert!(!TipoDocumentoCedula::DiferenciasMensual.es_cargable());
    }

    #[test]
    fn comprobante_sipare_no_se_carga() {
        let t = "Comprobante de Pago SIPARE / IMSS - INFONAVIT\nMedio de Pago: BANCO EJEMPLO\n\
                 Pago: SIPARE IMSS-INFONAVIT\nCuenta Cargo: 0000000000\nTitular de la Cuenta: EMPRESA EJEMPLO\n";
        assert_eq!(clasificar_documento(t), TipoDocumentoCedula::Sipare);
    }

    #[test]
    fn texto_ajeno_es_otro() {
        let t = "Contrato de prestación de servicios entre las partes que se indican en la cláusula primera.";
        assert_eq!(clasificar_documento(t), TipoDocumentoCedula::Otro);
    }

    #[test]
    fn extemporanea_se_descarta_si_hay_oportuna_del_mismo_rp_y_mes() {
        let lote = vec![
            (TipoDocumentoCedula::Extemporanea, clave("A0000000000", 3, 2026)),
            (TipoDocumentoCedula::MensualSua, clave("A0000000000", 3, 2026)),
        ];
        let motivos = motivos_descarte_extemporaneas(&lote);
        assert_eq!(motivos[0].as_deref(), Some("Extemporánea: ya se cargó la oportuna de marzo 2026"));
        assert_eq!(motivos[1], None);
    }

    #[test]
    fn extemporanea_se_carga_sin_oportuna_o_con_otro_mes_o_rp() {
        // Oportuna de otro mes (abril) y extemporánea de otro RP: ninguna coincide con marzo de A0000.
        let lote = vec![
            (TipoDocumentoCedula::Extemporanea, clave("A0000000000", 3, 2026)),
            (TipoDocumentoCedula::MensualSua, clave("A0000000000", 4, 2026)),
            (TipoDocumentoCedula::Extemporanea, clave("A1111111111", 3, 2026)),
        ];
        assert_eq!(motivos_descarte_extemporaneas(&lote), vec![None, None, None]);
    }

    #[test]
    fn extemporanea_sola_se_carga() {
        let lote = vec![(TipoDocumentoCedula::Extemporanea, clave("A0000000000", 5, 2026))];
        assert_eq!(motivos_descarte_extemporaneas(&lote), vec![None]);
    }

    #[test]
    fn mes_fuera_de_periodo_de_obra_se_marca() {
        let periodos = [(
            NaiveDate::from_ymd_opt(2026, 4, 13).unwrap(),
            NaiveDate::from_ymd_opt(2026, 9, 9).unwrap(),
        )];
        assert!(!mes_fuera_de_periodos(2026, 4, &periodos));
        assert!(!mes_fuera_de_periodos(2026, 9, &periodos));
        assert!(mes_fuera_de_periodos(2026, 3, &periodos));
        assert!(mes_fuera_de_periodos(2026, 10, &periodos));
    }

    #[test]
    fn sin_periodos_conocidos_no_se_marca_ningun_mes() {
        assert!(!mes_fuera_de_periodos(2026, 1, &[]));
    }

    #[test]
    fn mes_que_solo_toca_el_periodo_cuenta_como_dentro() {
        // La obra termina el 9 de septiembre: septiembre completo cuenta como dentro del periodo.
        let periodos = [(
            NaiveDate::from_ymd_opt(2026, 6, 1).unwrap(),
            NaiveDate::from_ymd_opt(2026, 9, 9).unwrap(),
        )];
        assert!(!mes_fuera_de_periodos(2026, 9, &periodos));
        assert!(mes_fuera_de_periodos(2026, 10, &periodos));
    }
}
