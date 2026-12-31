//! Lector del PDF «RESUMEN DE DIFERENCIAS» del SUA y validación de cuotas pagadas por mes.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;

use chrono::{Datelike, NaiveDate};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

use crate::cedulas::pdf_extractor::{TextoExtraido, extraer_en_lote};
use crate::mano_obra::formatear_pesos as pesos;
#[cfg(test)]
use crate::cedulas::pdf_extractor::extraer_en_lote_con_lector;
use crate::db::prorrateo::decimal_desde_f64;
use crate::ocr::{AvanceOcr, ErrorOcr};
#[cfg(test)]
use crate::ocr::LecturaOcr;

/// Exceso máximo aceptable de la base pagada según Guarderías sobre la base omitida.
pub const TOLERANCIA_BASE_PAGADA: Decimal = Decimal::from_parts(1000, 0, 0, false, 2);

fn r2(v: Decimal) -> Decimal {
    v.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
}

/// Importes de una rama (IMSS, RCV o INFONAVIT) tomados de la columna «DIFERENCIAS».
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rama {
    pub cuotas: Decimal,
    pub actualizacion: Decimal,
    pub recargos: Decimal,
}

impl Rama {
    pub fn total(&self) -> Decimal {
        self.cuotas + self.actualizacion + self.recargos
    }

    pub fn tiene_importe(&self) -> bool {
        !self.cuotas.is_zero() || !self.actualizacion.is_zero() || !self.recargos.is_zero()
    }
}

/// Cuotas de diferencias leídas de un archivo PDF «RESUMEN DE DIFERENCIAS» para un mes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CuotaMes {
    pub anio: i32,
    pub mes: u32,
    pub fecha_proceso: Option<NaiveDate>,
    pub rfc: String,
    pub registro: String,
    pub archivo: String,
    pub imss: Rama,
    pub rcv: Rama,
    pub infonavit: Rama,
    pub guarderias: Decimal,
    /// Se leyó con OCR: el SUA no imprime un total que permita comprobar guarderías.
    #[serde(default)]
    pub escaneado: bool,
}

impl CuotaMes {
    fn mismos_datos_que(&self, otro: &Self) -> bool {
        self.anio == otro.anio
            && self.mes == otro.mes
            && self.fecha_proceso == otro.fecha_proceso
            && normalizar_clave(&self.rfc) == normalizar_clave(&otro.rfc)
            && normalizar_clave(&self.registro) == normalizar_clave(&otro.registro)
            && self.imss == otro.imss
            && self.rcv == otro.rcv
            && self.infonavit == otro.infonavit
            && self.guarderias == otro.guarderias
    }
}

/// Resultado de leer un conjunto de archivos PDF de diferencias.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lectura {
    pub meses: Vec<CuotaMes>,
    pub omitidos: Vec<(String, String)>,
    /// Cantidad de archivos válidos que se leyeron desde un escaneo (OCR).
    #[serde(default)]
    pub escaneados: usize,
}

/// Suma total de cuotas de diferencias en todas sus ramas.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TotalesCuotas {
    pub imss: Rama,
    pub rcv: Rama,
    pub infonavit: Rama,
    pub guarderias: Decimal,
    pub gran_total: Decimal,
    pub base_guarderias: Decimal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seccion {
    Ninguna,
    Imss,
    Rcv,
    Infonavit,
}

/// Quita acentos, espacios y signos de puntuación, dejando solo letras ASCII y dígitos en mayúsculas.
fn normalizar_clave(texto: &str) -> String {
    unidecode::unidecode(texto)
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// Normaliza el texto para comparar encabezados con letras espaciadas (p. ej. «S U B   T O T A L»).
fn normalizar_etiqueta(texto: &str) -> String {
    unidecode::unidecode(texto)
        .chars()
        .filter(|c| c.is_ascii_alphabetic())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

fn mes_desde_nombre(nombre: &str) -> Option<u32> {
    let limpio = unidecode::unidecode(nombre)
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    match limpio.as_str() {
        "enero" | "ene" => Some(1),
        "febrero" | "feb" => Some(2),
        "marzo" | "mar" => Some(3),
        "abril" | "abr" => Some(4),
        "mayo" | "may" => Some(5),
        "junio" | "jun" => Some(6),
        "julio" | "jul" => Some(7),
        "agosto" | "ago" => Some(8),
        "septiembre" | "setiembre" | "sept" | "sep" => Some(9),
        "octubre" | "oct" => Some(10),
        "noviembre" | "nov" => Some(11),
        "diciembre" | "dic" => Some(12),
        _ => None,
    }
}

fn nombre_mes_corto(mes: u32) -> &'static str {
    match mes {
        1 => "ene",
        2 => "feb",
        3 => "mar",
        4 => "abr",
        5 => "may",
        6 => "jun",
        7 => "jul",
        8 => "ago",
        9 => "sep",
        10 => "oct",
        11 => "nov",
        12 => "dic",
        _ => "?",
    }
}

/// Extrae el mes y año de la línea «Mes de Proceso: abril - 2026».
fn extraer_mes_anio(texto: &str) -> Option<(i32, u32)> {
    for linea in texto.lines() {
        let sin_acentos = unidecode::unidecode(linea).to_ascii_lowercase();
        if let Some(pos) = sin_acentos.find("mes de proceso:") {
            let resto = sin_acentos[pos + "mes de proceso:".len()..].trim();
            // Formato esperado: "abril - 2026" o "abril 2026" o "abril/2026".
            let partes: Vec<&str> = resto
                .split(|c: char| c == '-' || c == '/' || c.is_whitespace())
                .filter(|p| !p.is_empty())
                .collect();
            if partes.len() >= 2 {
                if let (Some(mes), Ok(anio)) =
                    (mes_desde_nombre(partes[0]), partes[1].parse::<i32>())
                {
                    if (1990..=2100).contains(&anio) {
                        return Some((anio, mes));
                    }
                }
            }
        }
    }
    None
}

/// Extrae la fecha de «Fecha de Proceso: 18/dic./2026» (también acepta mes numérico).
fn extraer_fecha_proceso(texto: &str) -> Option<NaiveDate> {
    for linea in texto.lines() {
        let sin_acentos = unidecode::unidecode(linea).to_ascii_lowercase();
        if let Some(pos) = sin_acentos.find("fecha de proceso:") {
            let resto = sin_acentos[pos + "fecha de proceso:".len()..].trim();
            let token = resto.split_whitespace().next().unwrap_or("");
            let partes: Vec<&str> = token.split('/').filter(|p| !p.is_empty()).collect();
            if partes.len() == 3 {
                let dia = partes[0].parse::<u32>().ok()?;
                let mes = partes[1]
                    .parse::<u32>()
                    .ok()
                    .or_else(|| mes_desde_nombre(partes[1]))?;
                let anio = partes[2].parse::<i32>().ok()?;
                return NaiveDate::from_ymd_opt(anio, mes, dia);
            }
        }
    }
    None
}

fn extraer_valor_tras_etiqueta(texto: &str, etiqueta: &str) -> String {
    let etiq_norm = unidecode::unidecode(etiqueta).to_ascii_lowercase();
    for linea in texto.lines() {
        let sin_acentos = unidecode::unidecode(linea);
        let lower = sin_acentos.to_ascii_lowercase();
        if let Some(pos) = lower.find(&etiq_norm) {
            let resto = sin_acentos[pos + etiq_norm.len()..].trim();
            if let Some(tok) = resto.split_whitespace().next() {
                return normalizar_clave(tok);
            }
        }
    }
    String::new()
}

/// Parsea un importe como `3,558.82`, `$60.10` o `-12.34`.
fn parsear_importe(token: &str) -> Option<Decimal> {
    let limpio = token.trim().trim_start_matches('$').replace(',', "");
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

/// Devuelve el último importe de la línea (siempre corresponde a la columna «DIFERENCIAS»).
fn extraer_ultimo_importe(linea: &str) -> Option<Decimal> {
    for tok in linea.split_whitespace().rev() {
        if let Some(val) = parsear_importe(tok) {
            return Some(val);
        }
    }
    None
}

/// Separa la etiqueta inicial (antes del primer importe numérico) de una línea tabular.
fn etiqueta_antes_de_importes(linea: &str) -> String {
    let mut partes = Vec::new();
    for tok in linea.split_whitespace() {
        if parsear_importe(tok).is_some() {
            break;
        }
        partes.push(tok);
    }
    normalizar_etiqueta(&partes.join(" "))
}

fn verificar_cuadre(nombre: &str, rama: &Rama, impreso: Option<Decimal>) -> Result<(), String> {
    let Some(total_impreso) = impreso else {
        return Ok(());
    };
    let calculado = rama.total();
    let tolerancia = Decimal::new(1, 2); // 0.01
    if (calculado - total_impreso).abs() > tolerancia {
        return Err(format!(
            "La sección {nombre} no cuadra: cuotas + actualización + recargos ({calculado:.2}) \
             no coincide con el total impreso ({total_impreso:.2})."
        ));
    }
    Ok(())
}

/// Lee un PDF «RESUMEN DE DIFERENCIAS» a partir de su texto ya extraído con MuPDF.
#[cfg(test)]
pub fn leer_resumen(texto: &str, archivo: &str) -> Result<CuotaMes, String> {
    leer_resumen_exigiendo_totales(texto, archivo, false)
}

/// Con `exigir_totales` (documentos leídos con OCR) una sección con importes pero sin su total legible es
/// un error: no habría con qué comprobar lo leído.
fn leer_resumen_exigiendo_totales(texto: &str, archivo: &str, exigir_totales: bool) -> Result<CuotaMes, String> {
    let texto_norm = normalizar_etiqueta(texto);
    if !texto_norm.contains("RESUMENDEDIFERENCIAS") {
        return Err(format!(
            "El archivo «{archivo}» no es un «RESUMEN DE DIFERENCIAS» del SUA."
        ));
    }

    let (anio, mes) = extraer_mes_anio(texto).ok_or_else(|| {
        format!("No se encontró el mes y año («Mes de Proceso») en «{archivo}».")
    })?;

    let fecha_proceso = extraer_fecha_proceso(texto);
    let registro = extraer_valor_tras_etiqueta(texto, "Registro Patronal:");
    let rfc = extraer_valor_tras_etiqueta(texto, "RFC:");

    let mut seccion = Seccion::Ninguna;
    let mut imss = Rama::default();
    let mut rcv = Rama::default();
    let mut infonavit = Rama::default();
    let mut guarderias = Decimal::ZERO;

    let mut total_imss: Option<Decimal> = None;
    let mut total_rcv: Option<Decimal> = None;
    let mut total_infonavit: Option<Decimal> = None;
    let mut multas_infonavit = Decimal::ZERO;

    for linea in texto.lines() {
        let etiq_completa = normalizar_etiqueta(linea);
        if etiq_completa.is_empty() {
            continue;
        }
        if etiq_completa.contains("PARAABONOENCUENTADELIMSS") {
            seccion = Seccion::Imss;
            continue;
        }
        if etiq_completa.contains("PARAABONOENCUENTAINDIVIDUAL") {
            seccion = Seccion::Rcv;
            continue;
        }
        if etiq_completa.contains("PARAABONOENCUENTADELINFONAVIT") {
            seccion = Seccion::Infonavit;
            continue;
        }
        if etiq_completa.starts_with("TOTALAPAGAR") {
            seccion = Seccion::Ninguna;
            continue;
        }

        let Some(valor) = extraer_ultimo_importe(linea) else {
            continue;
        };
        let etiq = etiqueta_antes_de_importes(linea);

        match seccion {
            Seccion::Ninguna => {}
            Seccion::Imss => {
                if etiq.starts_with("GUARDERIAS") {
                    guarderias = valor;
                } else if etiq == "SUBTOTAL" {
                    imss.cuotas = valor;
                } else if etiq.starts_with("ACTUALIZACION") {
                    imss.actualizacion = valor;
                } else if etiq.starts_with("RECARGOS") {
                    imss.recargos = valor;
                } else if etiq == "TOTAL" {
                    total_imss = Some(valor);
                }
            }
            Seccion::Rcv => {
                if etiq == "SUBTOTAL" {
                    rcv.cuotas = valor;
                } else if etiq.starts_with("ACTUALIZACION") {
                    rcv.actualizacion = valor;
                } else if etiq.starts_with("RECARGOS") {
                    rcv.recargos = valor;
                } else if etiq == "TOTAL" {
                    total_rcv = Some(valor);
                }
            }
            Seccion::Infonavit => {
                if etiq == "SUBTOTAL" {
                    infonavit.cuotas = valor;
                } else if etiq.starts_with("ACTUALIZACIONDEAPORTACIONESYAMORTIZACIONES")
                    || etiq == "ACTUALIZACION"
                {
                    infonavit.actualizacion = valor;
                } else if etiq.starts_with("RECARGOSDEAPORTACIONESYAMORTIZACIONES")
                    || etiq == "RECARGOS"
                {
                    infonavit.recargos = valor;
                } else if etiq.starts_with("MULTAS") {
                    multas_infonavit = valor;
                } else if etiq == "TOTAL" {
                    total_infonavit = Some(valor);
                }
            }
        }
    }

    if total_imss.is_none() && total_rcv.is_none() && total_infonavit.is_none() {
        return Err(format!(
            "No se encontraron las secciones de totales en «{archivo}»."
        ));
    }

    if exigir_totales {
        for (nombre, rama, total) in
            [("IMSS", &imss, total_imss), ("RCV", &rcv, total_rcv), ("INFONAVIT", &infonavit, total_infonavit)]
        {
            if rama.tiene_importe() && total.is_none() {
                return Err(format!(
                    "Es un escaneo y no se alcanzó a leer el total de {nombre}; sin él no se pueden comprobar los importes."
                ));
            }
        }
    }
    verificar_cuadre("IMSS", &imss, total_imss)?;
    verificar_cuadre("RCV (cuenta individual)", &rcv, total_rcv)?;
    verificar_cuadre("INFONAVIT", &infonavit, total_infonavit.map(|t| t - multas_infonavit))?;

    Ok(CuotaMes {
        anio,
        mes,
        fecha_proceso,
        rfc,
        registro,
        archivo: archivo.to_string(),
        imss,
        rcv,
        infonavit,
        guarderias,
        escaneado: false,
    })
}

/// Carpeta y nombre: el SUA llama igual a los resúmenes de todos los meses y solo la carpeta los distingue.
fn nombre_visible(ruta: &Path) -> String {
    let partes: Vec<_> = ruta.iter().rev().take(2).map(|s| s.to_string_lossy()).collect();
    partes.into_iter().rev().collect::<Vec<_>>().join("/")
}

/// Lee varios archivos PDF, ordena por (año, mes) y resuelve meses repetidos.
///
/// Cuando un mes aparece más de una vez:
/// - Si los datos son idénticos se omite el duplicado con motivo «repetido».
/// - Si difieren, se conserva el de fecha de proceso más reciente (en empate, el primero).
pub fn leer_archivos(rutas: &[PathBuf]) -> Lectura {
    let cancelar = AtomicBool::new(false);
    leer_archivos_con(rutas, &|_| {}, &cancelar)
}

/// Lee varios archivos PDF reportando avance de OCR/descarga y respetando `cancelar`.
pub fn leer_archivos_con(
    rutas: &[PathBuf],
    avance: &dyn Fn(AvanceOcr),
    cancelar: &AtomicBool,
) -> Lectura {
    let error_lector_lote: Mutex<Option<ErrorOcr>> = Mutex::new(None);
    leer_archivos_interno(rutas, &|bytes| extraer_en_lote(bytes, avance, cancelar, &error_lector_lote))
}

#[cfg(test)]
pub(crate) fn leer_archivos_con_lector(
    rutas: &[PathBuf],
    lector: &dyn Fn(&[u8], &[usize], &dyn Fn(AvanceOcr), &AtomicBool) -> Result<LecturaOcr, ErrorOcr>,
    cancelar: &AtomicBool,
) -> Lectura {
    let error_lector_lote: Mutex<Option<ErrorOcr>> = Mutex::new(None);
    leer_archivos_interno(rutas, &|bytes| {
        extraer_en_lote_con_lector(bytes, lector, &|_| {}, cancelar, &error_lector_lote)
    })
}

fn leer_archivos_interno(
    rutas: &[PathBuf],
    extractor: &dyn Fn(&[u8]) -> Result<TextoExtraido, String>,
) -> Lectura {
    let mut por_mes: BTreeMap<(i32, u32), CuotaMes> = BTreeMap::new();
    let mut omitidos: Vec<(String, String)> = Vec::new();
    let mut escaneados: usize = 0;

    for ruta in rutas {
        let etiqueta = nombre_visible(ruta);
        let bytes = match std::fs::read(ruta) {
            Ok(b) => b,
            Err(e) => {
                omitidos.push((etiqueta, format!("No se pudo leer el archivo: {e}")));
                continue;
            }
        };
        let extraido = match extractor(&bytes) {
            Ok(t) => t,
            Err(e) => {
                omitidos.push((etiqueta, format!("No se pudo extraer texto del PDF: {e}")));
                continue;
            }
        };
        let uso_ocr = extraido.paginas_ocr > 0;
        if let Some(motivo) = extraido.error_ocr {
            if !uso_ocr {
                omitidos.push((etiqueta, motivo));
                continue;
            }
        }
        let mut cuota = match leer_resumen_exigiendo_totales(&extraido.texto, &etiqueta, uso_ocr) {
            Ok(c) => c,
            Err(motivo) => {
                omitidos.push((etiqueta, motivo));
                continue;
            }
        };
        cuota.escaneado = uso_ocr;
        if uso_ocr {
            escaneados += 1;
        }

        let clave = (cuota.anio, cuota.mes);
        if let Some(previo) = por_mes.get(&clave) {
            if cuota.mismos_datos_que(previo) {
                omitidos.push((etiqueta, "Repetido: es igual a otro que ya se leyó.".to_string()));
                continue;
            }
            let nuevo_es_mas_reciente = match (cuota.fecha_proceso, previo.fecha_proceso) {
                (Some(n), Some(p)) => n > p,
                (Some(_), None) => true,
                _ => false,
            };
            if nuevo_es_mas_reciente {
                let reemplazado = por_mes.insert(clave, cuota);
                if let Some(viejo) = reemplazado {
                    omitidos.push((
                        viejo.archivo,
                        format!(
                            "Reemplazado por «{etiqueta}» ({} {:04}) con fecha de proceso más reciente.",
                            nombre_mes_corto(clave.1),
                            clave.0
                        ),
                    ));
                }
            } else {
                omitidos.push((
                    etiqueta,
                    format!(
                        "Mes {} {:04} ya cargado desde «{}» con fecha igual o más reciente.",
                        nombre_mes_corto(clave.1),
                        clave.0,
                        previo.archivo
                    ),
                ));
            }
        } else {
            por_mes.insert(clave, cuota);
        }
    }

    Lectura {
        meses: por_mes.into_values().collect(),
        omitidos,
        escaneados,
    }
}

/// Calcula totales acumulados en `Decimal` y la base estimada por Guarderías (`guarderías / 0.01`).
pub fn totales(meses: &[CuotaMes]) -> TotalesCuotas {
    let mut imss = Rama::default();
    let mut rcv = Rama::default();
    let mut infonavit = Rama::default();
    let mut guarderias = Decimal::ZERO;

    for m in meses {
        imss.cuotas += m.imss.cuotas;
        imss.actualizacion += m.imss.actualizacion;
        imss.recargos += m.imss.recargos;

        rcv.cuotas += m.rcv.cuotas;
        rcv.actualizacion += m.rcv.actualizacion;
        rcv.recargos += m.rcv.recargos;

        infonavit.cuotas += m.infonavit.cuotas;
        infonavit.actualizacion += m.infonavit.actualizacion;
        infonavit.recargos += m.infonavit.recargos;

        guarderias += m.guarderias;
    }

    let gran_total = imss.total() + rcv.total() + infonavit.total();
    let tasa = Decimal::new(1, 2); // 0.01
    let base_guarderias = guarderias / tasa;

    TotalesCuotas {
        imss,
        rcv,
        infonavit,
        guarderias,
        gran_total,
        base_guarderias,
    }
}

fn registros_coinciden(a: &str, b: &str) -> bool {
    let ca = normalizar_clave(a);
    let cb = normalizar_clave(b);
    if ca.is_empty() || cb.is_empty() {
        return true;
    }
    if ca == cb {
        return true;
    }
    // El registro puede venir con o sin dígito verificador (10 vs 11 caracteres).
    if (ca.len() == 10 && cb.len() == 11) || (ca.len() == 11 && cb.len() == 10) {
        let len_min = ca.len().min(cb.len());
        return ca[..len_min] == cb[..len_min];
    }
    false
}

fn indice_mes(anio: i32, mes: u32) -> i32 {
    anio * 12 + (mes as i32 - 1)
}

fn anio_mes_de_indice(idx: i32) -> (i32, u32) {
    (idx.div_euclid(12), (idx.rem_euclid(12) + 1) as u32)
}

/// Genera avisos para la analista antes de exportar el papel de cuotas o el CORP-02.
pub fn avisos(
    meses: &[CuotaMes],
    rfc_esperado: &str,
    registro_esperado: &str,
    periodo: Option<(NaiveDate, NaiveDate)>,
    base_omitida: Option<f64>,
) -> Vec<String> {
    let mut salida: Vec<String> = Vec::new();
    let rfc_esp = normalizar_clave(rfc_esperado);
    let reg_esp = normalizar_clave(registro_esperado);

    let mut rfc_distintos: BTreeSet<String> = BTreeSet::new();
    let mut reg_distintos: BTreeSet<String> = BTreeSet::new();
    let mut hay_infonavit = false;
    let mut presentes: BTreeSet<i32> = BTreeSet::new();
    let mut meses_con_guarderias: usize = 0;

    for m in meses {
        presentes.insert(indice_mes(m.anio, m.mes));
        let rfc_m = normalizar_clave(&m.rfc);
        if !rfc_esp.is_empty() && !rfc_m.is_empty() && rfc_m != rfc_esp {
            rfc_distintos.insert(rfc_m);
        }
        if !reg_esp.is_empty() && !m.registro.trim().is_empty() && !registros_coinciden(&m.registro, &reg_esp) {
            reg_distintos.insert(normalizar_clave(&m.registro));
        }
        if m.infonavit.tiene_importe() {
            hay_infonavit = true;
        }
        if !m.guarderias.is_zero() {
            meses_con_guarderias += 1;
        }
    }

    if !rfc_distintos.is_empty() {
        let lista = rfc_distintos.into_iter().collect::<Vec<_>>().join(", ");
        salida.push(format!(
            "El RFC de los archivos ({lista}) no coincide con el de la revisión ({rfc_esp})."
        ));
    }

    if !reg_distintos.is_empty() {
        let lista = reg_distintos.into_iter().collect::<Vec<_>>().join(", ");
        salida.push(format!(
            "El registro patronal de los archivos ({lista}) no coincide con el de la revisión ({reg_esp})."
        ));
    }

    if let Some((ini, fin)) = periodo {
        let i_ini = indice_mes(ini.year(), ini.month());
        let i_fin = indice_mes(fin.year(), fin.month());

        // Meses fuera del periodo (RCV se paga por bimestre: se acepta un mes después del fin).
        let mut fuera: Vec<String> = Vec::new();
        for m in meses {
            let idx = indice_mes(m.anio, m.mes);
            let es_bimestre_rcv =
                idx == i_fin + 1 && !m.imss.tiene_importe() && m.guarderias.is_zero();
            if idx < i_ini || (idx > i_fin && !es_bimestre_rcv) {
                fuera.push(format!("{} {:04}", nombre_mes_corto(m.mes), m.anio));
            }
        }
        if !fuera.is_empty() {
            salida.push(format!(
                "Hay archivos fuera del periodo de la revisión: {}.",
                fuera.join(", ")
            ));
        }

        // Meses dentro del periodo sin archivo (solo informa).
        if !meses.is_empty() && i_ini <= i_fin {
            let mut faltan: Vec<String> = Vec::new();
            for idx in i_ini..=i_fin {
                if !presentes.contains(&idx) {
                    let (a, m) = anio_mes_de_indice(idx);
                    faltan.push(format!("{} {:04}", nombre_mes_corto(m), a));
                }
            }
            if !faltan.is_empty() {
                salida.push(format!(
                    "Meses del periodo sin archivo de diferencias: {}.",
                    faltan.join(", ")
                ));
            }
        }
    }

    let escaneados: Vec<String> = meses
        .iter()
        .filter(|m| m.escaneado)
        .map(|m| format!("{} {:04} (guarderías {:.2})", nombre_mes_corto(m.mes), m.anio, m.guarderias))
        .collect();
    if !escaneados.is_empty() {
        salida.push(format!(
            "Leídos de un escaneo; compara guarderías con el documento: {}.",
            escaneados.join(", ")
        ));
    }

    if hay_infonavit {
        salida.push(
            "Hay importes de INFONAVIT en los archivos; el formato CORP-02 no los incluye."
                .to_string(),
        );
    }

    if let Some(omitida) = base_omitida {
        if meses_con_guarderias > 0 {
            let tot = totales(meses);
            let pagada = r2(tot.base_guarderias);
            let omitida_dec = r2(decimal_desde_f64(omitida));
            let dif = pagada - omitida_dec;
            if dif < Decimal::ZERO {
                let faltan = -dif;
                salida.push(format!(
                    "La base pagada según Guarderías ({}) es menor que la base omitida \
                     ({}): faltan {}. Nunca debe ser menor; corrige los \
                     movimientos y vuelve a generar las diferencias en el SUA.",
                    pesos(pagada), pesos(omitida_dec), pesos(faltan)
                ));
            } else if dif > TOLERANCIA_BASE_PAGADA {
                salida.push(format!(
                    "La base pagada según Guarderías ({}) supera por {} a la base \
                     omitida ({}); lo aceptable es hasta {}.",
                    pesos(pagada), pesos(dif), pesos(omitida_dec), pesos(TOLERANCIA_BASE_PAGADA)
                ));
            }
        }
    }

    salida
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn d(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    fn texto_sintetico_abril() -> &'static str {
        "\
                                           SISTEMA ÚNICO DE AUTODETERMINACIÓN
                                                               RESUMEN DE DIFERENCIAS
                                                                   Mes de Proceso: abril - 2026
                                                                                                                                                                              W300
Folio SUA:                         100001                                                                                                Fecha de Proceso:              18/dic./2026
Registro Patronal:                A00-00000-10-1              RFC:     ABC-010101-AB1            Area Geográfica:              A
Nombre o Razón Social:           EMPRESA DE PRUEBA SA DE CV                                      Delegación IMSS:              COAHUILA 05
Para abono en cuenta del IMSS
      Cuota Fija                                                                          1,000.00                   1,000.00                       0.00                        0.00
      Guarderías y Prestaciones Sociales                                                    200.00                     193.00                       0.00                        7.00
      S U B     T O T A L                                                                 1,200.00                   1,100.00                       0.00                      100.00
      Actualización                                                                            1.50                       0.00                      0.00                        1.50
      Recargos                                                                                10.00                       0.00                      0.00                       10.00
                                      T O T A L                                           1,211.50                   1,100.00                       0.00                      111.50
Para abono en cuenta individual
      Retiro                                                                                500.00                     480.00                       0.00                       20.00
      Cesantía y Vejez                                                                    1,000.00                     960.00                       0.00                       40.00
      S U B     T O T A L                                                                 1,500.00                   1,440.00                       0.00                       60.00
      Actualización                                                                            1.00                       0.00                      0.00                        1.00
      Recargos                                                                                 5.00                       0.00                      0.00                        5.00
                                         T O T A L                                        1,500.00                   1,440.00                       0.00                       66.00
Para abono en cuenta del INFONAVIT
      Aportación Patronal sin crédito                                                          0.00                       0.00                      0.00                        0.00
      S U B     T O T A L                                                                      0.00                       0.00                      0.00                        0.00
      Actualización de Aportaciones y Amortizaciones                                           0.00                       0.00                                                  0.00
      Recargos de Aportaciones y Amortizaciones                                                0.00                       0.00                                                  0.00
      MULTAS                                                                                   0.00                       0.00                                                  0.00
      Fecha de Notificación:
                                         T O T A L                                            $0.00                      $0.00                                                 $0.00
                 T O T A L   A   P A G A R                                               $2,711.50                   $2,540.00                    $0.00                     $177.50
"
    }

    #[test]
    fn leer_resumen_extrae_ultima_columna_y_fechas() {
        let c = leer_resumen(texto_sintetico_abril(), "abril.pdf").unwrap();
        assert_eq!(c.anio, 2026);
        assert_eq!(c.mes, 4);
        assert_eq!(c.fecha_proceso, NaiveDate::from_ymd_opt(2026, 12, 18));
        assert_eq!(c.registro, "A0000000101");
        assert_eq!(c.rfc, "ABC010101AB1");
        assert_eq!(c.imss.cuotas, d("100.00"));
        assert_eq!(c.imss.actualizacion, d("1.50"));
        assert_eq!(c.imss.recargos, d("10.00"));
        assert_eq!(c.imss.total(), d("111.50"));
        assert_eq!(c.rcv.cuotas, d("60.00"));
        assert_eq!(c.rcv.actualizacion, d("1.00"));
        assert_eq!(c.rcv.recargos, d("5.00"));
        assert_eq!(c.guarderias, d("7.00"));
        assert_eq!(c.infonavit.total(), Decimal::ZERO);
    }

    #[test]
    fn leer_resumen_rechaza_documento_ajeno_falta_mes_y_descuadre() {
        assert!(leer_resumen("CEDULA DE DETERMINACION", "otro.pdf").is_err());

        let sin_mes = texto_sintetico_abril().replace("Mes de Proceso: abril - 2026", "");
        assert!(leer_resumen(&sin_mes, "sin_mes.pdf").is_err());

        let descuadrado = texto_sintetico_abril().replace("111.50", "112.50");
        assert!(leer_resumen(&descuadrado, "mal.pdf").is_err());
    }

#[test]
    fn escaneado_exige_totales_y_pide_comparar_guarderias() {
        let sin_total = texto_sintetico_abril().replace("1,100.00                       0.00                      111.50", "");
        let sin_total: String = sin_total
            .lines()
            .filter(|l| !(normalizar_etiqueta(l) == "TOTAL" && l.contains("1,211.50")))
            .map(|l| format!("{l}\n"))
            .collect();
        assert!(leer_resumen(&sin_total, "digital.pdf").is_ok());
        let error = leer_resumen_exigiendo_totales(&sin_total, "escaneo.pdf", true).unwrap_err();
        assert!(error.contains("total de IMSS"), "{error}");

        let mut mes = leer_resumen_exigiendo_totales(texto_sintetico_abril(), "escaneo.pdf", true).unwrap();
        let avisa = |m: &CuotaMes| {
            avisos(std::slice::from_ref(m), "", "", None, None).iter().any(|a| a.contains("guarderías 7.00"))
        };
        assert!(!avisa(&mes));
        mes.escaneado = true;
        assert!(avisa(&mes));
    }

    #[test]
    fn avisos_detecta_rfc_registro_periodo_infonavit_y_base() {
        let m1 = CuotaMes {
            anio: 2025,
            mes: 6,
            fecha_proceso: NaiveDate::from_ymd_opt(2026, 12, 1),
            rfc: "ZZZ010101ZZ1".into(),
            registro: "B0000000999".into(),
            archivo: "jun.pdf".into(),
            imss: Rama {
                cuotas: d("100.00"),
                actualizacion: Decimal::ZERO,
                recargos: Decimal::ZERO,
            },
            rcv: Rama::default(),
            infonavit: Rama {
                cuotas: d("10.00"),
                actualizacion: Decimal::ZERO,
                recargos: Decimal::ZERO,
            },
            guarderias: d("10.00"), // base = 1000.00
            escaneado: false,
        };
        let m_rcv_bim = CuotaMes {
            anio: 2025,
            mes: 8,
            rfc: "ABC010101AB1".into(),
            registro: "A000000010".into(), // sin dígito verificador: debe coincidir
            archivo: "ago.pdf".into(),
            rcv: Rama {
                cuotas: d("50.00"),
                actualizacion: Decimal::ZERO,
                recargos: Decimal::ZERO,
            },
            ..Default::default()
        };
        let periodo = Some((
            NaiveDate::from_ymd_opt(2025, 6, 1).unwrap(),
            NaiveDate::from_ymd_opt(2025, 7, 31).unwrap(),
        ));
        let lista = avisos(
            &[m1, m_rcv_bim],
            "ABC010101AB1",
            "A0000000101",
            periodo,
            Some(989.99),
        );
        assert!(lista.iter().any(|a| a.contains("RFC")));
        assert!(lista.iter().any(|a| a.contains("registro patronal") && a.contains("B0000000999")));
        assert!(!lista.iter().any(|a| a.contains("A000000010,") || a.contains("A000000010)")));
        assert!(!lista.iter().any(|a| a.contains("fuera del periodo")));
        assert!(lista.iter().any(|a| a.contains("sin archivo") && a.contains("jul 2025")));
        assert!(lista.iter().any(|a| a.contains("INFONAVIT")));
        assert!(lista.iter().any(|a| a.contains("Guarderías")));
    }

    #[test]
    fn avisos_tolerancia_base_pagada_en_limites() {
        let m = CuotaMes {
            anio: 2026,
            mes: 5,
            rfc: "ABC010101AB1".into(),
            registro: "A0000000101".into(),
            guarderias: d("10.00"), // base pagada = 1000.00
            ..Default::default()
        };

        // -0.01: avisa que es menor
        let menos = avisos(std::slice::from_ref(&m), "ABC010101AB1", "A0000000101", None, Some(1000.01));
        assert_eq!(
            menos,
            vec![
                "La base pagada según Guarderías ($1,000.00) es menor que la base omitida ($1,000.01): \
                 faltan $0.01. Nunca debe ser menor; corrige los movimientos y vuelve a generar las \
                 diferencias en el SUA."
            ]
        );

        // 0.00: sin aviso
        let igual = avisos(std::slice::from_ref(&m), "ABC010101AB1", "A0000000101", None, Some(1000.00));
        assert!(igual.is_empty());

        // +10.00: sin aviso
        let limite = avisos(std::slice::from_ref(&m), "ABC010101AB1", "A0000000101", None, Some(990.00));
        assert!(limite.is_empty());

        // +10.01: avisa que supera lo aceptable
        let exceso = avisos(&[m], "ABC010101AB1", "A0000000101", None, Some(989.99));
        assert_eq!(
            exceso,
            vec![
                "La base pagada según Guarderías ($1,000.00) supera por $10.01 a la base omitida \
                 ($989.99); lo aceptable es hasta $10.00."
            ]
        );
    }

    #[test]
    #[ignore]
    fn verificar_muestras_reales() {
        let base = std::env::var("CUOTAS_MUESTRAS")
            .expect("Define la variable CUOTAS_MUESTRAS con la carpeta de muestras");
        let casos = [
            ("dif223", ("603.03", "11.36", "71.79"), ("533.60", "9.92", "58.25"), "1287.95"),
            ("dif224", ("1364.23", "57.53", "404.37"), ("1112.35", "46.42", "326.20"), "3311.10"),
            ("dif225", ("80.82", "2.48", "20.19"), ("60.08", "1.67", "14.05"), "179.29"),
        ];
        for (carpeta, imss_esp, rcv_esp, gran_esp) in casos {
            let dir = PathBuf::from(&base).join(carpeta);
            let mut rutas = Vec::new();
            for entry in walkdir::WalkDir::new(&dir).into_iter().filter_map(|e| e.ok()) {
                let p = entry.path();
                if p.file_name().and_then(|s| s.to_str()) == Some("resumen liquidacion dif.pdf") {
                    rutas.push(p.to_path_buf());
                }
            }
            rutas.sort();
            let lectura = leer_archivos(&rutas);
            let tot = totales(&lectura.meses);
            println!(
                "{carpeta}: {} meses, {} omitidos | IMSS={}/{}/{} RCV={}/{}/{} GRAN={}",
                lectura.meses.len(),
                lectura.omitidos.len(),
                tot.imss.cuotas,
                tot.imss.actualizacion,
                tot.imss.recargos,
                tot.rcv.cuotas,
                tot.rcv.actualizacion,
                tot.rcv.recargos,
                tot.gran_total
            );
            assert_eq!(tot.imss.cuotas, d(imss_esp.0), "{carpeta} IMSS cuotas");
            assert_eq!(tot.imss.actualizacion, d(imss_esp.1), "{carpeta} IMSS actualización");
            assert_eq!(tot.imss.recargos, d(imss_esp.2), "{carpeta} IMSS recargos");
            assert_eq!(tot.rcv.cuotas, d(rcv_esp.0), "{carpeta} RCV cuotas");
            assert_eq!(tot.rcv.actualizacion, d(rcv_esp.1), "{carpeta} RCV actualización");
            assert_eq!(tot.rcv.recargos, d(rcv_esp.2), "{carpeta} RCV recargos");
            assert_eq!(tot.gran_total, d(gran_esp), "{carpeta} gran total");
        }
    }

    #[test]
    fn leer_archivos_digital_no_arranca_ocr_y_falta_lector_omite_escaneado() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let tmp = tempfile::tempdir().unwrap();
        let digital = tmp.path().join("digital.pdf");
        let escaneado = tmp.path().join("escaneado.pdf");
        std::fs::write(
            &digital,
            crate::cedulas::pdf_extractor::construir_pdf_prueba(
                None,
                Some("Documento digital sin resumen de diferencias"),
            ),
        )
        .unwrap();
        std::fs::write(
            &escaneado,
            crate::cedulas::pdf_extractor::construir_pdf_prueba(
                Some(mupdf::Rect::new(0.0, 0.0, 595.0, 842.0)),
                None,
            ),
        )
        .unwrap();

        let llamadas = AtomicUsize::new(0);
        let cancelar = AtomicBool::new(false);
        let lector = |_pdf: &[u8], _p: &[usize], _av: &dyn Fn(AvanceOcr), _c: &AtomicBool| {
            llamadas.fetch_add(1, Ordering::Relaxed);
            Err(ErrorOcr::FaltaInstalar)
        };

        let lec_dig = leer_archivos_con_lector(std::slice::from_ref(&digital), &lector, &cancelar);
        assert_eq!(llamadas.load(Ordering::Relaxed), 0);
        assert_eq!(lec_dig.omitidos.len(), 1);

        let lec_mix = leer_archivos_con_lector(&[digital, escaneado], &lector, &cancelar);
        assert_eq!(llamadas.load(Ordering::Relaxed), 1);
        assert_eq!(lec_mix.omitidos.len(), 2);
        assert!(lec_mix
            .omitidos
            .iter()
            .any(|(_, mot)| mot.contains("no está instalado")));
    }
}
