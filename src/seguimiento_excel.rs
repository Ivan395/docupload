//! Lectura, cruce, validación y exportación del Excel «SEGUIMIENTO OBRAS.xlsx».
//!
//! El Excel de la analista es la fuente de verdad: nunca se modifica el archivo original ni se
//! sobrescriben celdas que ya tienen contenido (solo se llenan vacías o con «-»). El libro nuevo
//! contiene tres hojas:
//! 1. `SEGUIMIENTOS`: tabla completa con títulos institucionales, filtro, encabezado fijo,
//!    celdas completadas por la app en azul claro, renglones nuevos en verde claro y fechas
//!    dudosas o mal escritas en ámbar claro (con prioridad sobre el azul y el verde).
//! 2. `RESUMEN`: dos tablas separadas (**CORRECCIÓN PATRONAL** y **SIROC**) con fórmulas `COUNTIF`
//!    vivas y su valor guardado, más tabla por empresa con las mismas columnas.
//! 3. `POR REVISAR`: diferencias entre la app y el Excel, coincidencias ambiguas, prórrogas sin
//!    CORP-03, revisiones `FINALIZADA` sin estado final, fechas dudosas y sugerencias de estado/plazos.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use calamine::{open_workbook_auto, Data, Reader};
use chrono::{Datelike, NaiveDate};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use rust_xlsxwriter::{
    utility::column_number_to_name, Color, ExcelDateTime, Format, FormatAlign, FormatBorder,
    Formula, Workbook, Worksheet,
};
use uuid::Uuid;

use crate::db::local::Client;
use crate::db::prorrateo::decimal_desde_f64;
use crate::db::revisiones::add_business_days;

pub const NUM_COLS: usize = 28;

pub const COL_NO: usize = 0;
pub const COL_EMPRESA: usize = 1;
pub const COL_NOMBRE: usize = 2;
pub const COL_OBRA: usize = 3;
pub const COL_CONTRATO: usize = 4;
pub const COL_CONVENIO: usize = 5;
pub const COL_OC: usize = 6;
pub const COL_DEDUCTIVA: usize = 7;
pub const COL_FOLIO: usize = 8;
pub const COL_INICIO: usize = 9;
pub const COL_TERMINACION: usize = 10;
pub const COL_TENTATIVA_CIERRE: usize = 11;
pub const COL_MONTO: usize = 12;
pub const COL_CORP01: usize = 13;
pub const COL_NOT_ACEPTACION: usize = 14;
pub const COL_CORP03: usize = 15;
pub const COL_CORP02: usize = 16;
pub const COL_MOV_AFIL: usize = 17;
pub const COL_NOT_COMPLEMENTARIA: usize = 18;
pub const COL_COMPLEMENTARIA: usize = 19;
pub const COL_NOT_OFICIO_DIF: usize = 20;
pub const COL_OFICIO_DIF: usize = 21;
pub const COL_ESCRITO_DIF_BASE: usize = 22;
pub const COL_NO_VALIDACION: usize = 23;
pub const COL_ESCRITO_RETOMAR: usize = 24;
pub const COL_STATUS: usize = 25;
pub const COL_OFICIO_CIERRE: usize = 26;
pub const COL_NOTAS: usize = 27;

/// Encabezados canónicos en el orden exacto de la hoja «SEGUIMIENTOS» (columnas A..=AB).
pub const ENCABEZADOS: [&str; NUM_COLS] = [
    "No.",
    "EMPRESA",
    "NOMBRE",
    "OBRA",
    "CONTRATO",
    "CONVENIO",
    "OC",
    "DEDUCTIVA",
    "FOLIO",
    "INICIO",
    "TERMINACION",
    "TENTATIVA CIERRE",
    "MONTO",
    "CORP-01",
    "NOT ACEPTACION",
    "CORP-03",
    "CORP-02",
    "MOV AFIL",
    "NOT COMPLEMENTARIA",
    "COMPLEMENTARIA",
    "NOT OFICIO DE DIF",
    "OFICIO DE DIFERENCIAS",
    "ESCRITO DIFERENCIAS BASE",
    "NO VALIDACION",
    "ESCRITO RETORMAR CORRECCION",
    "STATUS",
    "OFICIO CIERRE POR VALIDACION",
    "NOTAS",
];

const FILA_ENCABEZADOS_0: u32 = 4; // fila 5 en Excel
const FILA_DATOS_INI_0: u32 = 5; // fila 6 en Excel
const FILA_DATOS_INI_1: u32 = 6;
const MAX_FILAS_BUSQUEDA_ENCABEZADO: u32 = 15;

const FORMATO_FECHA: &str = "dd/mm/yyyy";
const FORMATO_MONEDA: &str = "$#,##0.00";
const FORMATO_ENTERO: &str = "#,##0";

const COLOR_AZUL_COMPLETADO: u32 = 0xDBEAFE;
const COLOR_VERDE_NUEVO: u32 = 0xDCFCE7;
const COLOR_AMBAR_DUDOSA: u32 = 0xFEF3C7;
const COLOR_ENCABEZADO: u32 = 0x0F172A;
const COLOR_NAVY: u32 = 0x1E3A8A;
const COLOR_SIROC: u32 = 0x0F766E;
const COLOR_BORDE: u32 = 0xCBD5E1;
const COLOR_SUBTOTAL: u32 = 0xE2E8F0;

/// Valor tipado de una celda del seguimiento. Los importes se guardan siempre en `Decimal`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Celda {
    #[default]
    Vacia,
    Fecha(NaiveDate),
    Numero(Decimal),
    Texto(String),
}

/// Datos de una revisión leídos de la base local (solo lectura).
#[derive(Clone, Debug, Default)]
pub struct RevisionSeguimiento {
    pub id: String,
    pub cliente: String,
    pub nombre: String,
    pub folio: String,
    pub periodo_inicio: Option<NaiveDate>,
    pub periodo_fin: Option<NaiveDate>,
    pub obras: Vec<String>,
    pub obras_inicio: Option<NaiveDate>,
    pub obras_fin: Option<NaiveDate>,
    pub monto_obras: Option<Decimal>,
    pub fecha_entrega_imss: Option<NaiveDate>,
    pub fecha_aprobacion_imss: Option<NaiveDate>,
    pub fecha_entrega_revision: Option<NaiveDate>,
    pub pidio_prorroga: bool,
    pub fecha_aprobacion_prorroga: Option<NaiveDate>,
    pub fase: String,
}

impl RevisionSeguimiento {
    fn inicio_efectivo(&self) -> Option<NaiveDate> {
        self.obras_inicio.or(self.periodo_inicio)
    }

    fn fin_efectivo(&self) -> Option<NaiveDate> {
        self.obras_fin.or(self.periodo_fin)
    }
}

/// Libro Excel de entrada ya interpretado.
#[derive(Clone, Debug, Default)]
pub struct LibroLeido {
    pub hoja: String,
    pub hojas_omitidas: Vec<String>,
    pub tiene_comentarios: bool,
    pub filas: Vec<[Celda; NUM_COLS]>,
    /// Renglones (1-based) con algún dato pero sin EMPRESA, OBRA ni FOLIO que se descartaron al leer.
    pub renglones_descartados: Vec<u32>,
    /// Encabezados de columnas presentes en la hoja que no se reconocieron ni se copiaron.
    pub columnas_no_copiadas: Vec<String>,
}

/// Renglón resultante listo para escribir en «SEGUIMIENTOS».
#[derive(Clone, Debug)]
pub struct FilaSeguimiento {
    pub celdas: [Celda; NUM_COLS],
    pub llenadas: [bool; NUM_COLS],
    pub dudosas: [bool; NUM_COLS],
    pub es_nueva: bool,
    pub renglon_excel: u32,
}

/// Observación registrada en la hoja «POR REVISAR».
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObservacionRevisar {
    pub renglon: u32,
    pub folio: String,
    pub empresa: String,
    pub columna: String,
    pub dice_excel: String,
    pub dice_app: String,
    pub motivo: String,
}

/// Conteo agregado de renglones por categoría de estado, separado en
/// CORRECCIÓN PATRONAL y SIROC.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResumenEstados {
    // CORRECCIÓN PATRONAL
    pub en_proceso: usize,
    pub validadas: usize,
    pub no_validadas: usize,
    pub abandonadas: usize,
    pub suspendidas: usize,
    pub sin_estado: usize,
    // SIROC
    pub activas: usize,
    pub pendientes: usize,
    pub no_aplica: usize,
    pub rechazadas: usize,
    pub canceladas: usize,
    // Estados no reconocidos (solo se muestran si > 0, para cuadrar sin alterar CANCELADAS)
    pub otras: usize,
    pub total: usize,
}

impl ResumenEstados {
    fn sumar(&mut self, cat: CategoriaEstado) {
        match cat {
            CategoriaEstado::EnProceso => self.en_proceso += 1,
            CategoriaEstado::Validada => self.validadas += 1,
            CategoriaEstado::NoValidada => self.no_validadas += 1,
            CategoriaEstado::Abandonada => self.abandonadas += 1,
            CategoriaEstado::Suspendida => self.suspendidas += 1,
            CategoriaEstado::SinEstado => self.sin_estado += 1,
            CategoriaEstado::Activa => self.activas += 1,
            CategoriaEstado::Pendiente => self.pendientes += 1,
            CategoriaEstado::NoAplica => self.no_aplica += 1,
            CategoriaEstado::Rechazada => self.rechazadas += 1,
            CategoriaEstado::Cancelada => self.canceladas += 1,
            CategoriaEstado::Otra => self.otras += 1,
        }
        self.total += 1;
    }

    pub fn total_correccion_patronal(&self) -> usize {
        self.en_proceso
            + self.validadas
            + self.no_validadas
            + self.abandonadas
            + self.suspendidas
            + self.sin_estado
    }

    pub fn total_siroc(&self) -> usize {
        self.activas + self.pendientes + self.no_aplica + self.rechazadas + self.canceladas
    }

    pub fn suma_categorias(&self) -> usize {
        self.total_correccion_patronal() + self.total_siroc() + self.otras
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CategoriaEstado {
    EnProceso,
    Validada,
    NoValidada,
    Abandonada,
    Suspendida,
    SinEstado,
    Activa,
    Pendiente,
    NoAplica,
    Rechazada,
    Cancelada,
    Otra,
}

/// Resultado completo del procesamiento listo para escribir y resumir en pantalla.
#[derive(Clone, Debug)]
pub struct ResultadoSeguimiento {
    pub hoja_origen: Option<String>,
    pub hojas_omitidas: Vec<String>,
    pub comentarios_en_origen: bool,
    pub renglones_leidos: usize,
    pub renglones_descartados: Vec<u32>,
    pub columnas_no_copiadas: Vec<String>,
    pub celdas_completadas: usize,
    pub renglones_agregados: usize,
    pub filas: Vec<FilaSeguimiento>,
    pub por_revisar: Vec<ObservacionRevisar>,
    pub resumen: ResumenEstados,
    pub empresas_resumen: Vec<(String, ResumenEstados)>,
}

impl ResultadoSeguimiento {
    /// Líneas legibles para mostrar en `AppData.seguimiento_resumen`.
    pub fn lineas_resumen_ui(&self) -> Vec<String> {
        let mut lineas = Vec::new();
        match &self.hoja_origen {
            Some(hoja) => {
                lineas.push(format!(
                    "Renglones leídos de «{hoja}»: {}",
                    self.renglones_leidos
                ));
            }
            None => {
                lineas.push("Sin archivo base: se generó solo con datos de la app.".to_string());
            }
        }
        lineas.push(format!(
            "Celdas completadas con datos de la app: {}",
            self.celdas_completadas
        ));
        lineas.push(format!(
            "Renglones nuevos agregados al final: {}",
            self.renglones_agregados
        ));
        lineas.push(format!(
            "Total de renglones en el libro nuevo: {}",
            self.resumen.total
        ));
        lineas.push(format!(
            "Corrección patronal ({}): En proceso: {} · Validadas: {} · No validadas: {} · Abandonadas: {} · Suspendidas por el cliente: {} · Sin estado: {}",
            self.resumen.total_correccion_patronal(),
            self.resumen.en_proceso,
            self.resumen.validadas,
            self.resumen.no_validadas,
            self.resumen.abandonadas,
            self.resumen.suspendidas,
            self.resumen.sin_estado
        ));
        lineas.push(format!(
            "SIROC ({}): Activas: {} · Pendientes: {} · No aplica: {} · Rechazadas: {} · Canceladas: {}",
            self.resumen.total_siroc(),
            self.resumen.activas,
            self.resumen.pendientes,
            self.resumen.no_aplica,
            self.resumen.rechazadas,
            self.resumen.canceladas
        ));
        if self.resumen.otras > 0 {
            lineas.push(format!(
                "Otros estados (no reconocidos): {}",
                self.resumen.otras
            ));
        }
        lineas.push(format!(
            "Observaciones en «POR REVISAR»: {}",
            self.por_revisar.len()
        ));
        if !self.renglones_descartados.is_empty() {
            let total = self.renglones_descartados.len();
            let lista: Vec<String> = self
                .renglones_descartados
                .iter()
                .take(10)
                .map(|r| r.to_string())
                .collect();
            let sufijo = if total > 10 {
                format!(" y {} más", total - 10)
            } else {
                String::new()
            };
            lineas.push(format!(
                "Renglones con datos descartados (sin EMPRESA, OBRA ni FOLIO): {total} (renglones: {}{sufijo}).",
                lista.join(", ")
            ));
        }
        if !self.columnas_no_copiadas.is_empty() {
            lineas.push(format!(
                "Columnas que no se copiaron: {}.",
                self.columnas_no_copiadas.join(", ")
            ));
        }
        if self.hoja_origen.is_some() {
            let mut no_copiado = Vec::new();
            if !self.hojas_omitidas.is_empty() {
                no_copiado.push(format!(
                    "hojas adicionales ({})",
                    self.hojas_omitidas.join(", ")
                ));
            } else {
                no_copiado.push("hojas adicionales si existieran".to_string());
            }
            if self.comentarios_en_origen {
                no_copiado.push("comentarios del Excel original (detectados)".to_string());
            } else {
                no_copiado.push("comentarios del Excel original".to_string());
            }
            lineas.push(format!("No se copia: {}.", no_copiado.join(" y ")));
        }
        lineas
    }
}

// ─── Utilidades de normalización y parseo ────────────────────────────────────

fn es_columna_fecha(col: usize) -> bool {
    matches!(
        col,
        COL_INICIO
            | COL_TERMINACION
            | COL_TENTATIVA_CIERRE
            | COL_CORP01
            | COL_NOT_ACEPTACION
            | COL_CORP03
            | COL_CORP02
            | COL_MOV_AFIL
            | COL_NOT_COMPLEMENTARIA
            | COL_COMPLEMENTARIA
            | COL_NOT_OFICIO_DIF
            | COL_OFICIO_DIF
            | COL_ESCRITO_DIF_BASE
            | COL_NO_VALIDACION
            | COL_ESCRITO_RETOMAR
            | COL_OFICIO_CIERRE
    )
}

fn es_vacia_o_guion(celda: &Celda) -> bool {
    match celda {
        Celda::Vacia => true,
        Celda::Texto(s) => {
            let t = s.trim();
            t.is_empty() || matches!(t, "-" | "—" | "–")
        }
        Celda::Fecha(_) | Celda::Numero(_) => false,
    }
}

fn es_texto_marcador_vacio(s: &str) -> bool {
    let norm = normalizar_encabezado(s);
    matches!(
        norm.as_str(),
        "" | "NA"
            | "N A"
            | "NO APLICA"
            | "S F"
            | "SF"
            | "S N"
            | "SN"
            | "SIN FOLIO"
            | "PENDIENTE"
            | "EN TRAMITE"
    ) || matches!(s.trim(), "-" | "—" | "–")
}

fn texto_celda(celda: &Celda) -> String {
    match celda {
        Celda::Vacia => String::new(),
        Celda::Fecha(d) => d.format("%d/%m/%Y").to_string(),
        Celda::Numero(d) => {
            let norm = d.normalize();
            norm.to_string()
        }
        Celda::Texto(s) => s.trim().to_string(),
    }
}

fn fecha_celda(celda: &Celda) -> Option<NaiveDate> {
    match celda {
        Celda::Fecha(d) => Some(*d),
        _ => None,
    }
}

fn decimal_celda(celda: &Celda) -> Option<Decimal> {
    match celda {
        Celda::Numero(d) => Some(*d),
        Celda::Texto(s) => {
            let t = s.trim();
            if t.is_empty() || es_texto_marcador_vacio(t) {
                return None;
            }
            let limpio: String = t
                .chars()
                .filter(|c| c.is_ascii_digit() || matches!(c, '.' | '-'))
                .collect();
            if limpio.is_empty() || limpio == "-" || limpio == "." {
                return None;
            }
            limpio.parse::<Decimal>().ok()
        }
        Celda::Vacia | Celda::Fecha(_) => None,
    }
}

fn entero_celda(celda: &Celda) -> Option<i64> {
    match celda {
        Celda::Numero(d) => {
            let norm = d.normalize();
            if norm.fract().is_zero() {
                norm.to_i64()
            } else {
                None
            }
        }
        Celda::Texto(s) => s.trim().parse::<i64>().ok(),
        Celda::Vacia | Celda::Fecha(_) => None,
    }
}

fn fmt_fecha(d: NaiveDate) -> String {
    d.format("%d/%m/%Y").to_string()
}

fn fmt_monto(d: Decimal) -> String {
    let r = d.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero);
    format!("${r:.2}")
}

fn normalizar_encabezado(s: &str) -> String {
    let sin_acentos = unidecode::unidecode(s);
    let limpio: String = sin_acentos
        .to_ascii_uppercase()
        .chars()
        .map(|c| match c {
            '.' | '_' | '-' | '/' => ' ',
            c if c.is_ascii_alphanumeric() => c,
            _ => ' ',
        })
        .collect();
    limpio.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn alias_columna(col: usize) -> &'static [&'static str] {
    match col {
        COL_NO => &["NO", "NUM", "NUMERO", "N"],
        COL_EMPRESA => &["EMPRESA", "CLIENTE", "RAZON SOCIAL"],
        COL_NOMBRE => &["NOMBRE", "PROYECTO"],
        COL_OBRA => &["OBRA", "NO OBRA", "NUM OBRA", "REGISTRO DE OBRA", "REG OBRA"],
        COL_CONTRATO => &["CONTRATO", "NO CONTRATO"],
        COL_CONVENIO => &["CONVENIO"],
        COL_OC => &["OC", "ORDEN DE COMPRA"],
        COL_DEDUCTIVA => &["DEDUCTIVA"],
        COL_FOLIO => &["FOLIO", "FOLIO CORRECCION"],
        COL_INICIO => &["INICIO", "FECHA INICIO"],
        COL_TERMINACION => &["TERMINACION", "FECHA TERMINACION", "FIN", "FECHA FIN"],
        COL_TENTATIVA_CIERRE => &["TENTATIVA CIERRE", "TENTATIVA DE CIERRE", "FECHA TENTATIVA CIERRE"],
        COL_MONTO => &["MONTO", "IMPORTE"],
        COL_CORP01 => &["CORP 01", "CORP01"],
        COL_NOT_ACEPTACION => &["NOT ACEPTACION", "NOTIFICACION ACEPTACION", "NOT DE ACEPTACION"],
        COL_CORP03 => &["CORP 03", "CORP03"],
        COL_CORP02 => &["CORP 02", "CORP02"],
        COL_MOV_AFIL => &["MOV AFIL", "MOVIMIENTOS AFILIATORIOS", "MOV AFILIATORIOS"],
        COL_NOT_COMPLEMENTARIA => &["NOT COMPLEMENTARIA", "NOTIFICACION COMPLEMENTARIA"],
        COL_COMPLEMENTARIA => &["COMPLEMENTARIA", "INFO COMPLEMENTARIA"],
        COL_NOT_OFICIO_DIF => &["NOT OFICIO DE DIF", "NOT OFICIO DIF", "NOT OFICIO DE DIFERENCIAS"],
        COL_OFICIO_DIF => &["OFICIO DE DIFERENCIAS", "OFICIO DIFERENCIAS"],
        COL_ESCRITO_DIF_BASE => &["ESCRITO DIFERENCIAS BASE", "ESCRITO DE DIFERENCIAS BASE"],
        COL_NO_VALIDACION => &["NO VALIDACION", "OFICIO NO VALIDACION"],
        COL_ESCRITO_RETOMAR => &["ESCRITO RETORMAR CORRECCION", "ESCRITO RETOMAR CORRECCION"],
        COL_STATUS => &["STATUS", "ESTATUS", "ESTADO"],
        COL_OFICIO_CIERRE => &["OFICIO CIERRE POR VALIDACION", "OFICIO CIERRE VALIDACION", "CIERRE POR VALIDACION"],
        COL_NOTAS => &["NOTAS", "OBSERVACIONES", "COMENTARIOS"],
        _ => &[],
    }
}

fn columna_canonica(nombre_norm: &str) -> Option<usize> {
    if nombre_norm.is_empty() {
        return None;
    }
    (0..NUM_COLS).find(|&col| alias_columna(col).contains(&nombre_norm))
}

fn normalizar_status_clave(s: &str) -> String {
    let sin_acentos = unidecode::unidecode(s);
    let limpio: String = sin_acentos
        .to_ascii_uppercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' })
        .collect();
    limpio.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn es_clave_suspendida(clave: &str) -> bool {
    matches!(
        clave,
        "SUSPENDIDA POR EL CLIENTE"
            | "SUSPENDIDAS POR EL CLIENTE"
            | "SUSPENDIDO POR EL CLIENTE"
            | "SUSPENDIDA"
            | "SUSPENDIDAS"
            | "SUSPENDIDO"
            | "SUSPENDIDOS"
            | "SUSPENDIDA X CLIENTE"
            | "SUSPENDIDAS X CLIENTE"
            | "SUSPENDIDO X CLIENTE"
            | "SUSPENDIDA POR CLIENTE"
            | "SUSPENDIDO POR CLIENTE"
    )
}

fn es_suspendida_por_cliente(celda: &Celda) -> bool {
    let Celda::Texto(s) = celda else {
        return false;
    };
    es_clave_suspendida(&normalizar_status_clave(s))
}

fn clasificar_status(celda: &Celda) -> CategoriaEstado {
    let t = match celda {
        Celda::Vacia => return CategoriaEstado::SinEstado,
        Celda::Texto(s) => s.trim(),
        Celda::Numero(_) | Celda::Fecha(_) => return CategoriaEstado::Otra,
    };
    if t.is_empty() || matches!(t, "-" | "—" | "–") {
        return CategoriaEstado::SinEstado;
    }
    let clave = normalizar_status_clave(t);
    if es_clave_suspendida(&clave) {
        return CategoriaEstado::Suspendida;
    }
    match clave.as_str() {
        "EN REVISION" | "RETOMADA" | "RETOMADAS" => CategoriaEstado::EnProceso,
        "VALIDADA" | "VALIDADAS" => CategoriaEstado::Validada,
        "NO VALIDADA" | "NO VALIDADAS" => CategoriaEstado::NoValidada,
        "ABANDONADA" | "ABANDONADAS" => CategoriaEstado::Abandonada,
        "ACTIVA" | "ACTIVAS" => CategoriaEstado::Activa,
        "PENDIENTE" | "PENDIENTES" => CategoriaEstado::Pendiente,
        "NO APLICA" | "NA" | "N A" => CategoriaEstado::NoAplica,
        "RECHAZADA" | "RECHAZADAS" => CategoriaEstado::Rechazada,
        "CANCELADA" | "CANCELADAS" => CategoriaEstado::Cancelada,
        _ => CategoriaEstado::Otra,
    }
}

fn es_en_revision_o_final_posterior(celda: &Celda) -> bool {
    matches!(
        clasificar_status(celda),
        CategoriaEstado::EnProceso
            | CategoriaEstado::Validada
            | CategoriaEstado::Abandonada
            | CategoriaEstado::NoAplica
            | CategoriaEstado::Rechazada
            | CategoriaEstado::Cancelada
    )
}

fn es_estado_resuelto_para_120(celda: &Celda) -> bool {
    matches!(
        clasificar_status(celda),
        CategoriaEstado::Validada
            | CategoriaEstado::NoValidada
            | CategoriaEstado::Abandonada
            | CategoriaEstado::NoAplica
            | CategoriaEstado::Rechazada
            | CategoriaEstado::Cancelada
    )
}

fn sin_fecha_efectiva(celda: &Celda) -> bool {
    match celda {
        Celda::Vacia => true,
        Celda::Texto(s) => es_texto_marcador_vacio(s),
        Celda::Fecha(_) | Celda::Numero(_) => false,
    }
}

/// Detecta textos en columnas de fecha que parecen una fecha mal escrita o incompleta
/// (p. ej. «31/02/2026», «15/13/2025», «2026-5», «2026-05-», «20260231»).
/// Marcadores como «NA», «-», «PENDIENTE» o notas con palabras no se marcan.
fn parece_fecha_mal_escrita(raw: &str) -> bool {
    let t = raw.trim().trim_end_matches('.');
    if t.is_empty() || es_texto_marcador_vacio(t) {
        return false;
    }
    let compacto: String = t.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = compacto.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    if bytes
        .iter()
        .all(|b| b.is_ascii_digit() || matches!(b, b'/' | b'-' | b'.'))
    {
        let tiene_sep = bytes.iter().any(|b| matches!(b, b'/' | b'-' | b'.'));
        if !tiene_sep {
            return bytes.len() == 8
                && (compacto.starts_with("19") || compacto.starts_with("20"));
        }
        let partes: Vec<&str> = compacto.split(['/', '-', '.']).collect();
        let no_vacias: Vec<&str> = partes.iter().copied().filter(|p| !p.is_empty()).collect();
        if no_vacias.len() < 2 || partes.len() > 3 || no_vacias.len() > 3 {
            return false;
        }
        return no_vacias.iter().all(|p| (1..=4).contains(&p.len()));
    }
    let sin_puntuacion_final =
        compacto.trim_end_matches(|c: char| matches!(c, '?' | '!' | ',' | ';' | ':'));
    if sin_puntuacion_final.len() < compacto.len() {
        return parece_fecha_mal_escrita(sin_puntuacion_final);
    }
    false
}

fn es_cancelada_o_no_aplica(celda: &Celda) -> bool {
    let Celda::Texto(s) = celda else {
        return false;
    };
    matches!(
        normalizar_status_clave(s).as_str(),
        "CANCELADA" | "NO APLICA" | "NA" | "N A"
    )
}

fn base_serial_excel() -> NaiveDate {
    NaiveDate::from_ymd_opt(1899, 12, 30).expect("fecha base válida")
}

fn serial_a_fecha(serial: f64) -> Option<NaiveDate> {
    if !serial.is_finite() || !(20000.0..=80000.0).contains(&serial) {
        return None;
    }
    base_serial_excel().checked_add_signed(chrono::Duration::days(serial.trunc() as i64))
}

fn parse_fecha_texto(s: &str) -> Option<NaiveDate> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(prefijo) = t.get(..10) {
        let resto = &t[10..];
        if (resto.is_empty() || resto.starts_with(' ') || resto.starts_with('T'))
            && prefijo.as_bytes().get(4) == Some(&b'-')
        {
            if let Ok(f) = NaiveDate::parse_from_str(prefijo, "%Y-%m-%d") {
                return Some(f);
            }
        }
    }
    for formato in ["%d/%m/%Y", "%Y-%m-%d", "%d-%m-%Y"] {
        if let Ok(f) = NaiveDate::parse_from_str(t, formato) {
            return Some(f);
        }
    }
    if let Ok(serial) = t.parse::<f64>() {
        if serial.is_finite() {
            return serial_a_fecha(serial);
        }
    }
    None
}

fn es_digitos(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn formatear_folio_partes(subdel: &str, anio: &str, consec: &str) -> Option<String> {
    if !es_digitos(subdel) || subdel.len() > 4 {
        return None;
    }
    if anio.len() != 4 || !es_digitos(anio) {
        return None;
    }
    if !es_digitos(consec) || consec.len() > 4 {
        return None;
    }
    Some(format!("{subdel:0>4}/CCE/{anio}/{consec:0>4}"))
}

/// Normaliza un folio para emparejar:
/// mayúsculas, sin espacios, «CC»→«CCE», consecutivo de 4 dígitos con ceros, sin la «S» final,
/// y tolerando que falte una diagonal (por ejemplo «0503/CCE/20250180s»).
pub fn normalizar_folio(raw: &str) -> Option<String> {
    let compacto: String = raw
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if compacto.is_empty() || es_texto_marcador_vacio(&compacto) {
        return None;
    }
    let sin_s = match compacto.strip_suffix('S') {
        Some(pref) if pref.bytes().last().is_some_and(|b| b.is_ascii_digit()) => pref,
        _ => compacto.as_str(),
    };
    let partes: Vec<&str> = sin_s.split('/').collect();
    match partes.len() {
        4 => {
            let tipo = if partes[1] == "CC" { "CCE" } else { partes[1] };
            if tipo == "CCE" {
                if let Some(norm) = formatear_folio_partes(partes[0], partes[2], partes[3]) {
                    return Some(norm);
                }
            }
        }
        3 => {
            let tipo = if partes[1] == "CC" { "CCE" } else { partes[1] };
            // Caso «0503/CCE/20250180» (falta diagonal entre año y consecutivo)
            if tipo == "CCE" && es_digitos(partes[2]) && (5..=8).contains(&partes[2].len()) {
                let (anio, consec) = partes[2].split_at(4);
                if anio.starts_with("19") || anio.starts_with("20") {
                    if let Some(norm) = formatear_folio_partes(partes[0], anio, consec) {
                        return Some(norm);
                    }
                }
            }
            // Caso «0503/CCE2025/0180» (falta diagonal entre CCE y año)
            let resto_tipo = partes[1]
                .strip_prefix("CCE")
                .or_else(|| partes[1].strip_prefix("CC"));
            if let Some(anio) = resto_tipo {
                if let Some(norm) = formatear_folio_partes(partes[0], anio, partes[2]) {
                    return Some(norm);
                }
            }
            // Caso «0503CCE/2025/0180» (falta diagonal entre subdelegación y CCE)
            let subdel_opt = partes[0]
                .strip_suffix("CCE")
                .or_else(|| partes[0].strip_suffix("CC"));
            if let Some(subdel) = subdel_opt {
                if let Some(norm) = formatear_folio_partes(subdel, partes[1], partes[2]) {
                    return Some(norm);
                }
            }
        }
        _ => {}
    }
    Some(sin_s.replace("/CC/", "/CCE/"))
}

/// Año de 4 dígitos contenido en un folio normalizable.
fn anio_del_folio(raw: &str) -> Option<i32> {
    let norm = normalizar_folio(raw)?;
    let partes: Vec<&str> = norm.split('/').collect();
    if partes.len() == 4 && partes[1] == "CCE" && partes[2].len() == 4 && es_digitos(partes[2]) {
        let anio = partes[2].parse::<i32>().ok()?;
        if (1990..=2100).contains(&anio) {
            return Some(anio);
        }
    }
    None
}

/// Verifica si el folio cumple exactamente el formato `NNNN/CCE/AAAA/NNNNs` (acepta `s` o `S`).
pub fn folio_cumple_formato(raw: &str) -> bool {
    let t = raw.trim();
    let partes: Vec<&str> = t.split('/').collect();
    if partes.len() != 4 {
        return false;
    }
    let p1 = partes[0];
    let p2 = partes[1];
    let p3 = partes[2];
    let p4 = partes[3];
    p1.len() == 4
        && es_digitos(p1)
        && p2 == "CCE"
        && p3.len() == 4
        && es_digitos(p3)
        && p4.len() == 5
        && es_digitos(&p4[..4])
        && matches!(p4.as_bytes()[4], b's' | b'S')
}

fn es_numero_obra(token: &str) -> bool {
    let b = token.as_bytes();
    b.len() == 8 && b[0].is_ascii_alphabetic() && b[1..].iter().all(|x| x.is_ascii_digit())
}

/// Extrae todos los números de obra (una letra seguida de 7 dígitos) presentes en una celda.
/// Tolera múltiples valores separados por coma, espacios, «y» o «Y».
pub fn extraer_obras(raw: &str) -> Vec<String> {
    let mut salida = Vec::new();
    let mut vistos = HashSet::new();
    let mut empujar = |tok: &str| {
        let up = tok.to_ascii_uppercase();
        if es_numero_obra(&up) && vistos.insert(up.clone()) {
            salida.push(up);
        }
    };

    for pieza in raw.split(|c: char| {
        c.is_whitespace() || matches!(c, ',' | ';' | '/' | '|' | '&' | '(' | ')' | '[' | ']')
    }) {
        let t = pieza.trim();
        if t.is_empty() || t.eq_ignore_ascii_case("y") {
            continue;
        }
        if es_numero_obra(t) {
            empujar(t);
            continue;
        }
        // Tolera «A1234567yB7654321» sin espacios alrededor de la «y».
        let bytes = t.as_bytes();
        if bytes.len() >= 17 && (bytes.len() - 8) % 9 == 0 {
            let mut ok = true;
            let mut partes = Vec::new();
            let mut pos = 0usize;
            while pos < bytes.len() {
                if pos > 0 {
                    if !matches!(bytes[pos], b'y' | b'Y') {
                        ok = false;
                        break;
                    }
                    pos += 1;
                }
                let Some(seg) = t.get(pos..pos + 8) else {
                    ok = false;
                    break;
                };
                if !es_numero_obra(seg) {
                    ok = false;
                    break;
                }
                partes.push(seg);
                pos += 8;
            }
            if ok {
                for p in partes {
                    empujar(p);
                }
            }
        }
    }
    salida
}

fn describir_error_calamine(e: impl std::fmt::Display) -> String {
    let raw = e.to_string();
    let low = raw.to_ascii_lowercase();
    if low.contains("password")
        || low.contains("encrypt")
        || low.contains("cfb")
        || low.contains("decrypt")
        || low.contains("protected")
    {
        "El archivo Excel parece estar protegido con contraseña o cifrado. Guarda una copia sin contraseña y vuelve a intentarlo."
            .to_string()
    } else if low.contains("zip")
        || low.contains("corrupt")
        || low.contains("invalid")
        || low.contains("xml")
        || low.contains("eof")
    {
        format!("El archivo Excel está dañado o no tiene un formato válido: {raw}")
    } else {
        format!("No se pudo abrir el archivo Excel: {raw}")
    }
}

fn detectar_comentarios_xlsx(ruta: &Path) -> bool {
    let Ok(archivo) = std::fs::File::open(ruta) else {
        return false;
    };
    let Ok(mut zip) = zip::ZipArchive::new(archivo) else {
        return false;
    };
    for i in 0..zip.len() {
        if let Ok(entry) = zip.by_index_raw(i) {
            let nombre = entry.name().map(|n| n.to_ascii_lowercase()).unwrap_or_default();
            if nombre.starts_with("xl/comments")
                || nombre.starts_with("xl/threadedcomments")
                || nombre.contains("/comments")
            {
                return true;
            }
        }
    }
    false
}

/// Busca la fila de encabezados en las primeras 15 filas y devuelve `(fila_0, mapa_col_canon -> col_abs)`.
fn detectar_encabezados(
    rango: &calamine::Range<Data>,
) -> Option<(u32, HashMap<usize, u32>)> {
    let (r_ini, c_ini) = rango.start()?;
    let (r_fin, c_fin) = rango.end()?;
    let r_limite = r_fin.min(MAX_FILAS_BUSQUEDA_ENCABEZADO.saturating_sub(1));

    for r in r_ini..=r_limite {
        let mut mapa: HashMap<usize, u32> = HashMap::new();
        let mut encontro_status = false;
        let mut col_status = 0u32;

        for c in c_ini..=c_fin {
            let texto = match rango.get_value((r, c)) {
                Some(Data::String(s)) => normalizar_encabezado(s),
                Some(Data::Int(i)) => normalizar_encabezado(&i.to_string()),
                _ => String::new(),
            };
            if texto.is_empty() {
                // Corta antes de un glosario lateral separado por columna vacía tras STATUS/NOTAS.
                if encontro_status && (mapa.contains_key(&COL_NOTAS) || c > col_status + 4) {
                    break;
                }
                continue;
            }
            if texto == "GLOSARIO" {
                break;
            }
            if let Some(canon) = columna_canonica(&texto) {
                mapa.entry(canon).or_insert_with(|| {
                    if canon == COL_STATUS {
                        encontro_status = true;
                        col_status = c;
                    }
                    c
                });
            }
        }

        if mapa.contains_key(&COL_FOLIO)
            && mapa.contains_key(&COL_OBRA)
            && mapa.contains_key(&COL_STATUS)
        {
            return Some((r, mapa));
        }
    }
    None
}

/// Devuelve los encabezados no vacíos de la fila de encabezados que no fueron reconocidos,
/// respetando el mismo corte antes de un glosario lateral que [`detectar_encabezados`].
fn columnas_no_reconocidas(
    rango: &calamine::Range<Data>,
    fila_hdr: u32,
    mapa_cols: &HashMap<usize, u32>,
) -> Vec<String> {
    let (Some((_, c_ini)), Some((_, c_fin))) = (rango.start(), rango.end()) else {
        return Vec::new();
    };
    let reconocidas: HashSet<u32> = mapa_cols.values().copied().collect();
    let col_status = mapa_cols.get(&COL_STATUS).copied();
    let tiene_notas = mapa_cols.contains_key(&COL_NOTAS);
    let mut extras = Vec::new();

    for c in c_ini..=c_fin {
        let raw = match rango.get_value((fila_hdr, c)) {
            Some(Data::String(s)) => s.trim().to_string(),
            Some(Data::Int(i)) => i.to_string(),
            _ => String::new(),
        };
        let norm = normalizar_encabezado(&raw);
        if norm.is_empty() {
            if let Some(cs) = col_status {
                if c > cs && (tiene_notas || c > cs + 4) {
                    break;
                }
            }
            continue;
        }
        if norm == "GLOSARIO" {
            break;
        }
        if !reconocidas.contains(&c) {
            extras.push(raw);
        }
    }
    extras
}

fn convertir_celda_calamine(dato: Option<&Data>, col_canon: usize) -> Celda {
    let Some(d) = dato else {
        return Celda::Vacia;
    };
    match d {
        Data::Empty | Data::Error(_) => Celda::Vacia,
        Data::Bool(b) => Celda::Texto(if *b { "SI".to_string() } else { "NO".to_string() }),
        Data::DateTime(dt) => {
            let serial = dt.as_f64();
            match serial_a_fecha(serial) {
                Some(f) => Celda::Fecha(f),
                None => Celda::Texto(serial.to_string()),
            }
        }
        Data::DateTimeIso(s) => {
            let t = s.trim();
            if t.is_empty() {
                Celda::Vacia
            } else {
                match parse_fecha_texto(t) {
                    Some(f) => Celda::Fecha(f),
                    None => Celda::Texto(t.to_string()),
                }
            }
        }
        Data::DurationIso(s) => {
            let t = s.trim();
            if t.is_empty() {
                Celda::Vacia
            } else {
                Celda::Texto(t.to_string())
            }
        }
        Data::Int(i) => {
            if es_columna_fecha(col_canon) {
                if let Some(f) = serial_a_fecha(*i as f64) {
                    return Celda::Fecha(f);
                }
            }
            Celda::Numero(Decimal::from(*i))
        }
        Data::Float(f) => {
            if !f.is_finite() {
                return Celda::Vacia;
            }
            if es_columna_fecha(col_canon) {
                if let Some(fecha) = serial_a_fecha(*f) {
                    return Celda::Fecha(fecha);
                }
            }
            if f.fract() == 0.0 && f.abs() < 1e15 {
                Celda::Numero(Decimal::from(f.trunc() as i64))
            } else {
                Celda::Numero(decimal_desde_f64(*f).normalize())
            }
        }
        Data::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                return Celda::Vacia;
            }
            if matches!(t, "-" | "—" | "–")
                || matches!(
                    normalizar_encabezado(t).as_str(),
                    "NA" | "N A" | "NO APLICA"
                )
            {
                return Celda::Texto(t.to_string());
            }
            if es_columna_fecha(col_canon) {
                if let Some(fecha) = parse_fecha_texto(t) {
                    return Celda::Fecha(fecha);
                }
            }
            Celda::Texto(t.to_string())
        }
    }
}

fn fila_vacia() -> [Celda; NUM_COLS] {
    std::array::from_fn(|_| Celda::Vacia)
}

// ─── 1. Lectura del Excel actual ─────────────────────────────────────────────

/// Lee la hoja «SEGUIMIENTOS» (o la primera que contenga encabezados FOLIO, OBRA y STATUS).
pub fn leer_seguimiento(ruta: &Path) -> Result<LibroLeido, String> {
    let mut libro = open_workbook_auto(ruta).map_err(describir_error_calamine)?;
    let hojas: Vec<String> = libro.sheet_names().to_vec();
    if hojas.is_empty() {
        return Err("El archivo Excel no contiene hojas.".to_string());
    }

    let mut elegida: Option<(String, u32, HashMap<usize, u32>)> = None;

    if let Some(exacta) = hojas.iter().find(|h| h.as_str() == "SEGUIMIENTOS") {
        let rango = libro
            .worksheet_range(exacta)
            .map_err(|e| format!("No se pudo leer la hoja «{exacta}»: {}", describir_error_calamine(e)))?;
        if let Some((fila_hdr, mapa)) = detectar_encabezados(&rango) {
            elegida = Some((exacta.clone(), fila_hdr, mapa));
        } else {
            return Err(
                "La hoja «SEGUIMIENTOS» no contiene los encabezados esperados (FOLIO, OBRA y STATUS) en las primeras 15 filas."
                    .to_string(),
            );
        }
    } else {
        for nombre in &hojas {
            let Ok(rango) = libro.worksheet_range(nombre) else {
                continue;
            };
            if let Some((fila_hdr, mapa)) = detectar_encabezados(&rango) {
                elegida = Some((nombre.clone(), fila_hdr, mapa));
                break;
            }
        }
    }

    let Some((hoja, fila_hdr, mapa_cols)) = elegida else {
        return Err(
            "El archivo no tiene el formato de seguimiento esperado. Se buscó una hoja llamada «SEGUIMIENTOS» o una con los encabezados FOLIO, OBRA y STATUS."
                .to_string(),
        );
    };

    let hojas_omitidas: Vec<String> = hojas
        .into_iter()
        .filter(|h| h != &hoja)
        .collect();
    let tiene_comentarios = detectar_comentarios_xlsx(ruta);

    let rango = libro
        .worksheet_range(&hoja)
        .map_err(|e| format!("No se pudo leer la hoja «{hoja}»: {}", describir_error_calamine(e)))?;
    let columnas_no_copiadas = columnas_no_reconocidas(&rango, fila_hdr, &mapa_cols);
    let mut filas = Vec::new();
    let mut renglones_descartados = Vec::new();

    if let Some((_, _)) = rango.start() {
        let (r_fin, _) = rango.end().unwrap_or((fila_hdr, 0));
        for r in (fila_hdr + 1)..=r_fin {
            let mut celdas = fila_vacia();
            for (&col_canon, &col_abs) in &mapa_cols {
                celdas[col_canon] = convertir_celda_calamine(rango.get_value((r, col_abs)), col_canon);
            }
            let tiene_empresa = !es_vacia_o_guion(&celdas[COL_EMPRESA]);
            let tiene_obra = !es_vacia_o_guion(&celdas[COL_OBRA]);
            let tiene_folio = !es_vacia_o_guion(&celdas[COL_FOLIO]);
            if tiene_empresa || tiene_obra || tiene_folio {
                filas.push(celdas);
            } else if celdas.iter().any(|c| !es_vacia_o_guion(c)) {
                renglones_descartados.push(r + 1);
            }
        }
    }

    Ok(LibroLeido {
        hoja,
        hojas_omitidas,
        tiene_comentarios,
        filas,
        renglones_descartados,
        columnas_no_copiadas,
    })
}

// ─── 2. Consulta de solo lectura a la base local ─────────────────────────────

fn parse_fecha_bd(s: Option<String>) -> Option<NaiveDate> {
    let t = s?;
    let t = t.trim();
    if t.is_empty() {
        return None;
    }
    NaiveDate::parse_from_str(t.get(..10).unwrap_or(t), "%Y-%m-%d").ok()
}

/// Lee revisiones y resumen de sus obras activas creadas por el usuario (solo lectura).
pub fn cargar_revisiones_app(client: &mut Client) -> Result<Vec<RevisionSeguimiento>, String> {
    let filas_rev = client
        .query(
            "SELECT
                r.id,
                COALESCE(NULLIF(TRIM(c.razon_social), ''), NULLIF(TRIM(c.nombre), ''), 'Sin Cliente'),
                COALESCE(TRIM(r.nombre), ''),
                COALESCE(TRIM(r.folio), ''),
                NULLIF(TRIM(r.periodo_inicio), ''),
                NULLIF(TRIM(r.periodo_fin), ''),
                NULLIF(TRIM(r.fecha_entrega_imss), ''),
                NULLIF(TRIM(r.fecha_aprobacion_imss), ''),
                NULLIF(TRIM(r.fecha_entrega_revision), ''),
                COALESCE(r.pidio_prorroga, 0),
                NULLIF(TRIM(r.fecha_aprobacion_prorroga), ''),
                COALESCE(TRIM(e.nombre), 'INICIADA')
             FROM revisiones r
             LEFT JOIN registros_patronales rp ON rp.id = r.id_registro_patronal
             LEFT JOIN clientes c ON c.id = rp.id_cliente
             LEFT JOIN estatus e ON e.id = r.id_estatus
             ORDER BY r.created_at ASC, r.folio ASC",
            &[],
        )
        .map_err(|e| format!("Error consultando revisiones: {e}"))?;

    let filas_obras = client
        .query(
            "SELECT
                o.id_revision,
                COALESCE(TRIM(o.numero), ''),
                NULLIF(TRIM(o.fecha_inicio), ''),
                NULLIF(TRIM(o.fecha_fin), ''),
                o.monto
             FROM registros_obras o
             WHERE COALESCE(o.creado_usuario, 0) = 1
               AND COALESCE(o.activa, 1) = 1
             ORDER BY o.numero ASC",
            &[],
        )
        .map_err(|e| format!("Error consultando obras activas: {e}"))?;

    #[derive(Default)]
    struct AcumObras {
        numeros: Vec<String>,
        vistos: HashSet<String>,
        inicio_min: Option<NaiveDate>,
        fin_max: Option<NaiveDate>,
        monto_total: Decimal,
        tiene_monto: bool,
    }

    let mut obras_por_rev: HashMap<Uuid, AcumObras> = HashMap::new();
    for r in filas_obras {
        let id_rev: Uuid = r.get(0);
        let numero: String = r.get(1);
        let f_ini = parse_fecha_bd(r.get(2));
        let f_fin = parse_fecha_bd(r.get(3));
        let monto: Option<f64> = r.get(4);

        let acum = obras_por_rev.entry(id_rev).or_default();
        let num_limpio = numero.trim();
        if !num_limpio.is_empty() && acum.vistos.insert(num_limpio.to_ascii_uppercase()) {
            acum.numeros.push(num_limpio.to_string());
        }
        if let Some(d) = f_ini {
            acum.inicio_min = Some(match acum.inicio_min {
                Some(prev) => prev.min(d),
                None => d,
            });
        }
        if let Some(d) = f_fin {
            acum.fin_max = Some(match acum.fin_max {
                Some(prev) => prev.max(d),
                None => d,
            });
        }
        if let Some(m) = monto {
            if m.is_finite() {
                acum.monto_total += decimal_desde_f64(m);
                acum.tiene_monto = true;
            }
        }
    }

    let mut resultado = Vec::with_capacity(filas_rev.len());
    for r in filas_rev {
        let id: Uuid = r.get(0);
        let cliente: String = r.get(1);
        let nombre: String = r.get(2);
        let folio_raw: String = r.get(3);
        let folio = if folio_raw.eq_ignore_ascii_case("S/F") {
            String::new()
        } else {
            folio_raw
        };
        let acum = obras_por_rev.remove(&id).unwrap_or_default();
        let monto_obras = if acum.tiene_monto {
            Some(acum.monto_total.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero))
        } else {
            None
        };

        resultado.push(RevisionSeguimiento {
            id: id.to_string(),
            cliente: cliente.trim().to_string(),
            nombre: nombre.trim().to_string(),
            folio,
            periodo_inicio: parse_fecha_bd(r.get(4)),
            periodo_fin: parse_fecha_bd(r.get(5)),
            obras: acum.numeros,
            obras_inicio: acum.inicio_min,
            obras_fin: acum.fin_max,
            monto_obras,
            fecha_entrega_imss: parse_fecha_bd(r.get(6)),
            fecha_aprobacion_imss: parse_fecha_bd(r.get(7)),
            fecha_entrega_revision: parse_fecha_bd(r.get(8)),
            pidio_prorroga: r.get(9),
            fecha_aprobacion_prorroga: parse_fecha_bd(r.get(10)),
            fase: r.get(11),
        });
    }

    Ok(resultado)
}

// ─── 3, 4 y 6. Cruce, completado y validaciones ──────────────────────────────

fn push_obs(
    lista: &mut Vec<ObservacionRevisar>,
    renglon: u32,
    celdas: &[Celda; NUM_COLS],
    col_nombre: &str,
    dice_excel: impl Into<String>,
    dice_app: impl Into<String>,
    motivo: impl Into<String>,
) {
    lista.push(ObservacionRevisar {
        renglon,
        folio: texto_celda(&celdas[COL_FOLIO]),
        empresa: texto_celda(&celdas[COL_EMPRESA]),
        columna: col_nombre.to_string(),
        dice_excel: dice_excel.into(),
        dice_app: dice_app.into(),
        motivo: motivo.into(),
    });
}

fn llenar_texto_si_vacia(
    fila: &mut FilaSeguimiento,
    col: usize,
    valor_app: &str,
    contador: &mut usize,
) {
    let val = valor_app.trim();
    if !val.is_empty() && es_vacia_o_guion(&fila.celdas[col]) {
        fila.celdas[col] = Celda::Texto(val.to_string());
        fila.llenadas[col] = true;
        *contador += 1;
    }
}

fn llenar_o_comparar_fecha(
    fila: &mut FilaSeguimiento,
    col: usize,
    fecha_app: Option<NaiveDate>,
    contador: &mut usize,
    por_revisar: &mut Vec<ObservacionRevisar>,
) {
    let Some(f_app) = fecha_app else {
        return;
    };
    if es_vacia_o_guion(&fila.celdas[col]) {
        fila.celdas[col] = Celda::Fecha(f_app);
        fila.llenadas[col] = true;
        *contador += 1;
    } else if let Some(f_xl) = fecha_celda(&fila.celdas[col]) {
        if f_xl != f_app {
            push_obs(
                por_revisar,
                fila.renglon_excel,
                &fila.celdas,
                ENCABEZADOS[col],
                fmt_fecha(f_xl),
                fmt_fecha(f_app),
                "La fecha del Excel difiere de la registrada en la app; se conservó el Excel.",
            );
        }
    }
}

fn llenar_o_comparar_monto(
    fila: &mut FilaSeguimiento,
    monto_app: Option<Decimal>,
    contador: &mut usize,
    por_revisar: &mut Vec<ObservacionRevisar>,
) {
    let Some(m_app) = monto_app else {
        return;
    };
    if es_vacia_o_guion(&fila.celdas[COL_MONTO]) {
        fila.celdas[COL_MONTO] = Celda::Numero(m_app);
        fila.llenadas[COL_MONTO] = true;
        *contador += 1;
    } else if let Some(m_xl) = decimal_celda(&fila.celdas[COL_MONTO]) {
        if (m_xl - m_app).abs() > Decimal::new(1, 2) {
            push_obs(
                por_revisar,
                fila.renglon_excel,
                &fila.celdas,
                ENCABEZADOS[COL_MONTO],
                fmt_monto(m_xl),
                fmt_monto(m_app),
                "El monto del Excel difiere del total de obras activas en la app; se conservó el Excel.",
            );
        }
    }
}

fn llenar_o_comparar_obra(
    fila: &mut FilaSeguimiento,
    obras_app: &[String],
    contador: &mut usize,
    por_revisar: &mut Vec<ObservacionRevisar>,
) {
    if obras_app.is_empty() {
        return;
    }
    let app_str = obras_app.join(", ");
    if es_vacia_o_guion(&fila.celdas[COL_OBRA]) {
        fila.celdas[COL_OBRA] = Celda::Texto(app_str);
        fila.llenadas[COL_OBRA] = true;
        *contador += 1;
        return;
    }
    let xl_str = texto_celda(&fila.celdas[COL_OBRA]);
    let set_xl: BTreeSet<String> = extraer_obras(&xl_str).into_iter().collect();
    let set_app: BTreeSet<String> = obras_app
        .iter()
        .flat_map(|o| extraer_obras(o))
        .collect();
    if !set_xl.is_empty() && !set_app.is_empty() && set_xl != set_app {
        push_obs(
            por_revisar,
            fila.renglon_excel,
            &fila.celdas,
            ENCABEZADOS[COL_OBRA],
            xl_str,
            app_str,
            "Los números de obra del Excel difieren de los de la app; se conservó el Excel.",
        );
    }
}

fn verificar_corp03(
    fila: &FilaSeguimiento,
    rev: &RevisionSeguimiento,
    por_revisar: &mut Vec<ObservacionRevisar>,
) {
    if (rev.pidio_prorroga || rev.fecha_aprobacion_prorroga.is_some())
        && es_vacia_o_guion(&fila.celdas[COL_CORP03])
    {
        let detalle_app = match rev.fecha_aprobacion_prorroga {
            Some(f) => format!("Pidió prórroga (aprobada {})", fmt_fecha(f)),
            None => "Pidió prórroga".to_string(),
        };
        push_obs(
            por_revisar,
            fila.renglon_excel,
            &fila.celdas,
            ENCABEZADOS[COL_CORP03],
            texto_celda(&fila.celdas[COL_CORP03]),
            detalle_app,
            "La revisión pidió prórroga pero la app no guarda cuándo se presentó la CORP-03.",
        );
    }
}

fn validar_fechas_y_folio(
    fila: &mut FilaSeguimiento,
    hoy: NaiveDate,
    por_revisar: &mut Vec<ObservacionRevisar>,
) {
    if es_cancelada_o_no_aplica(&fila.celdas[COL_STATUS]) {
        return;
    }

    let inicio = fecha_celda(&fila.celdas[COL_INICIO]);
    let terminacion = fecha_celda(&fila.celdas[COL_TERMINACION]);
    let corp01 = fecha_celda(&fila.celdas[COL_CORP01]);
    let not_aceptacion = fecha_celda(&fila.celdas[COL_NOT_ACEPTACION]);
    let corp03 = fecha_celda(&fila.celdas[COL_CORP03]);
    let corp02 = fecha_celda(&fila.celdas[COL_CORP02]);
    let mov_afil = fecha_celda(&fila.celdas[COL_MOV_AFIL]);
    let not_comp = fecha_celda(&fila.celdas[COL_NOT_COMPLEMENTARIA]);
    let comp = fecha_celda(&fila.celdas[COL_COMPLEMENTARIA]);
    let no_val = fecha_celda(&fila.celdas[COL_NO_VALIDACION]);
    let escrito_retomar = fecha_celda(&fila.celdas[COL_ESCRITO_RETOMAR]);
    let cierre = fecha_celda(&fila.celdas[COL_OFICIO_CIERRE]);

    // 1. TERMINACION antes de INICIO
    if let (Some(i), Some(t)) = (inicio, terminacion) {
        if t < i {
            fila.dudosas[COL_TERMINACION] = true;
            push_obs(
                por_revisar,
                fila.renglon_excel,
                &fila.celdas,
                ENCABEZADOS[COL_TERMINACION],
                fmt_fecha(t),
                format!("INICIO: {}", fmt_fecha(i)),
                "La fecha de TERMINACION es anterior a INICIO.",
            );
        }
    }

    // 2. CORP-02 antes de CORP-01 o de NOT ACEPTACION
    if let Some(c2) = corp02 {
        if let Some(c1) = corp01 {
            if c2 < c1 {
                fila.dudosas[COL_CORP02] = true;
                push_obs(
                    por_revisar,
                    fila.renglon_excel,
                    &fila.celdas,
                    ENCABEZADOS[COL_CORP02],
                    fmt_fecha(c2),
                    format!("CORP-01: {}", fmt_fecha(c1)),
                    "CORP-02 es anterior a CORP-01.",
                );
            }
        }
        if let Some(na) = not_aceptacion {
            if c2 < na {
                fila.dudosas[COL_CORP02] = true;
                push_obs(
                    por_revisar,
                    fila.renglon_excel,
                    &fila.celdas,
                    ENCABEZADOS[COL_CORP02],
                    fmt_fecha(c2),
                    format!("NOT ACEPTACION: {}", fmt_fecha(na)),
                    "CORP-02 es anterior a NOT ACEPTACION.",
                );
            }
        }
    }

    // 3. NOT ACEPTACION antes de CORP-01
    if let (Some(c1), Some(na)) = (corp01, not_aceptacion) {
        if na < c1 {
            fila.dudosas[COL_NOT_ACEPTACION] = true;
            push_obs(
                por_revisar,
                fila.renglon_excel,
                &fila.celdas,
                ENCABEZADOS[COL_NOT_ACEPTACION],
                fmt_fecha(na),
                format!("CORP-01: {}", fmt_fecha(c1)),
                "NOT ACEPTACION es anterior a CORP-01.",
            );
        }
    }

    // 3b. CORP-03 antes de NOT ACEPTACION
    if let (Some(na), Some(c3)) = (not_aceptacion, corp03) {
        if c3 < na {
            fila.dudosas[COL_CORP03] = true;
            push_obs(
                por_revisar,
                fila.renglon_excel,
                &fila.celdas,
                ENCABEZADOS[COL_CORP03],
                fmt_fecha(c3),
                format!("NOT ACEPTACION: {}", fmt_fecha(na)),
                "CORP-03 es anterior a NOT ACEPTACION.",
            );
        }
    }

    // 3c. MOV AFIL antes de CORP-01
    if let (Some(c1), Some(ma)) = (corp01, mov_afil) {
        if ma < c1 {
            fila.dudosas[COL_MOV_AFIL] = true;
            push_obs(
                por_revisar,
                fila.renglon_excel,
                &fila.celdas,
                ENCABEZADOS[COL_MOV_AFIL],
                fmt_fecha(ma),
                format!("CORP-01: {}", fmt_fecha(c1)),
                "MOV AFIL es anterior a CORP-01.",
            );
        }
    }

    // 4. COMPLEMENTARIA antes de NOT COMPLEMENTARIA
    if let (Some(nc), Some(cp)) = (not_comp, comp) {
        if cp < nc {
            fila.dudosas[COL_COMPLEMENTARIA] = true;
            push_obs(
                por_revisar,
                fila.renglon_excel,
                &fila.celdas,
                ENCABEZADOS[COL_COMPLEMENTARIA],
                fmt_fecha(cp),
                format!("NOT COMPLEMENTARIA: {}", fmt_fecha(nc)),
                "COMPLEMENTARIA es anterior a NOT COMPLEMENTARIA.",
            );
        }
    }

    // 4b. NOT COMPLEMENTARIA antes de CORP-02: el IMSS pide complementar lo que ya se entregó
    if let (Some(c2), Some(nc)) = (corp02, not_comp) {
        if nc < c2 {
            fila.dudosas[COL_NOT_COMPLEMENTARIA] = true;
            push_obs(
                por_revisar,
                fila.renglon_excel,
                &fila.celdas,
                ENCABEZADOS[COL_NOT_COMPLEMENTARIA],
                fmt_fecha(nc),
                format!("CORP-02: {}", fmt_fecha(c2)),
                "NOT COMPLEMENTARIA es anterior a CORP-02.",
            );
        }
    }

    // 4c. NO VALIDACION antes de CORP-01
    if let (Some(c1), Some(nv)) = (corp01, no_val) {
        if nv < c1 {
            fila.dudosas[COL_NO_VALIDACION] = true;
            push_obs(
                por_revisar,
                fila.renglon_excel,
                &fila.celdas,
                ENCABEZADOS[COL_NO_VALIDACION],
                fmt_fecha(nv),
                format!("CORP-01: {}", fmt_fecha(c1)),
                "NO VALIDACION es anterior a CORP-01.",
            );
        }
    }

    // 4d. ESCRITO RETOMAR antes de NO VALIDACION
    if let (Some(nv), Some(er)) = (no_val, escrito_retomar) {
        if er < nv {
            fila.dudosas[COL_ESCRITO_RETOMAR] = true;
            push_obs(
                por_revisar,
                fila.renglon_excel,
                &fila.celdas,
                ENCABEZADOS[COL_ESCRITO_RETOMAR],
                fmt_fecha(er),
                format!("NO VALIDACION: {}", fmt_fecha(nv)),
                "ESCRITO RETOMAR es anterior a NO VALIDACION.",
            );
        }
    }

    // 5. Cierre antes de CORP-02 o de COMPLEMENTARIA
    if let Some(ci) = cierre {
        if let Some(c2) = corp02 {
            if ci < c2 {
                fila.dudosas[COL_OFICIO_CIERRE] = true;
                push_obs(
                    por_revisar,
                    fila.renglon_excel,
                    &fila.celdas,
                    ENCABEZADOS[COL_OFICIO_CIERRE],
                    fmt_fecha(ci),
                    format!("CORP-02: {}", fmt_fecha(c2)),
                    "La fecha de cierre es anterior a CORP-02.",
                );
            }
        }
        if let Some(cp) = comp {
            if ci < cp {
                fila.dudosas[COL_OFICIO_CIERRE] = true;
                push_obs(
                    por_revisar,
                    fila.renglon_excel,
                    &fila.celdas,
                    ENCABEZADOS[COL_OFICIO_CIERRE],
                    fmt_fecha(ci),
                    format!("COMPLEMENTARIA: {}", fmt_fecha(cp)),
                    "La fecha de cierre es anterior a COMPLEMENTARIA.",
                );
            }
        }
    }

    // 6. Fechas futuras respecto a hoy (salvo TERMINACION y TENTATIVA CIERRE) y fechas mal escritas
    for col in 0..NUM_COLS {
        if !es_columna_fecha(col) {
            continue;
        }
        match &fila.celdas[col] {
            Celda::Fecha(d) => {
                if col != COL_TERMINACION && col != COL_TENTATIVA_CIERRE && *d > hoy {
                    fila.dudosas[col] = true;
                    push_obs(
                        por_revisar,
                        fila.renglon_excel,
                        &fila.celdas,
                        ENCABEZADOS[col],
                        fmt_fecha(*d),
                        format!("Hoy: {}", fmt_fecha(hoy)),
                        "Fecha futura respecto a hoy.",
                    );
                }
            }
            Celda::Texto(s) => {
                if parse_fecha_texto(s).is_none() && parece_fecha_mal_escrita(s) {
                    fila.dudosas[col] = true;
                    push_obs(
                        por_revisar,
                        fila.renglon_excel,
                        &fila.celdas,
                        ENCABEZADOS[col],
                        s.trim().to_string(),
                        "",
                        "El texto parece una fecha mal escrita o incompleta; verifica el valor.",
                    );
                }
            }
            Celda::Vacia | Celda::Numero(_) => {}
        }
    }

    // 7 y 8. Año del folio distinto a CORP-01/NOT ACEPTACION y formato de folio
    let folio_raw = texto_celda(&fila.celdas[COL_FOLIO]);
    if !folio_raw.is_empty() && !es_texto_marcador_vacio(&folio_raw) {
        if let Some(anio_folio) = anio_del_folio(&folio_raw) {
            if let Some(c1) = corp01 {
                if c1.year() != anio_folio {
                    fila.dudosas[COL_CORP01] = true;
                    push_obs(
                        por_revisar,
                        fila.renglon_excel,
                        &fila.celdas,
                        ENCABEZADOS[COL_CORP01],
                        fmt_fecha(c1),
                        format!("Año folio: {anio_folio}"),
                        "El año del folio es distinto del año de CORP-01.",
                    );
                }
            }
            if let Some(na) = not_aceptacion {
                if na.year() != anio_folio {
                    fila.dudosas[COL_NOT_ACEPTACION] = true;
                    push_obs(
                        por_revisar,
                        fila.renglon_excel,
                        &fila.celdas,
                        ENCABEZADOS[COL_NOT_ACEPTACION],
                        fmt_fecha(na),
                        format!("Año folio: {anio_folio}"),
                        "El año del folio es distinto del año de NOT ACEPTACION.",
                    );
                }
            }
        }
        if !folio_cumple_formato(&folio_raw) {
            push_obs(
                por_revisar,
                fila.renglon_excel,
                &fila.celdas,
                ENCABEZADOS[COL_FOLIO],
                folio_raw,
                "NNNN/CCE/AAAA/NNNNs",
                "El folio no cumple el formato NNNN/CCE/AAAA/NNNNs.",
            );
        }
    }
}

/// Sugerencias de estado y avisos de plazos para «POR REVISAR» (nunca modifican el renglón).
fn evaluar_sugerencias(
    fila: &FilaSeguimiento,
    hoy: NaiveDate,
    inhabiles: Option<&HashSet<NaiveDate>>,
    por_revisar: &mut Vec<ObservacionRevisar>,
) {
    let status = &fila.celdas[COL_STATUS];
    if es_cancelada_o_no_aplica(status) || es_suspendida_por_cliente(status) {
        return;
    }

    // 1. Escrito para retomar con fecha y estado que no es EN REVISION ni uno final posterior.
    if let Some(f_retomar) = fecha_celda(&fila.celdas[COL_ESCRITO_RETOMAR]) {
        if !es_en_revision_o_final_posterior(status) {
            push_obs(
                por_revisar,
                fila.renglon_excel,
                &fila.celdas,
                ENCABEZADOS[COL_STATUS],
                texto_celda(status),
                format!("Escrito retomar: {}", fmt_fecha(f_retomar)),
                "Ya se entregó el escrito para retomar: el estado debería ser EN REVISION",
            );
        }
    }

    // 2. NO VALIDACION sin escrito para retomar y estado NO VALIDADA: 60 días naturales desde el
    // día siguiente a la notificación, solo si faltan 15 días o menos o venció hace 60 días o menos.
    if clasificar_status(status) == CategoriaEstado::NoValidada
        && sin_fecha_efectiva(&fila.celdas[COL_ESCRITO_RETOMAR])
    {
        if let Some(f_no_val) = fecha_celda(&fila.celdas[COL_NO_VALIDACION]) {
            if (2000..2100).contains(&f_no_val.year()) {
                // Día 1 es el día siguiente a la notificación; el día 60 es f_no_val + 60 días naturales.
                if let Some(limite) = f_no_val.checked_add_signed(chrono::Duration::days(60)) {
                    let dias_restantes = (limite - hoy).num_days();
                    if (-60..=15).contains(&dias_restantes) {
                        let motivo = if dias_restantes > 0 {
                            let unidad = if dias_restantes == 1 { "día" } else { "días" };
                            format!(
                                "Sin escrito para retomar: el plazo de 60 días naturales desde el día siguiente a NO VALIDACION vence el {} (faltan {dias_restantes} {unidad}).",
                                fmt_fecha(limite)
                            )
                        } else if dias_restantes == 0 {
                            format!(
                                "Sin escrito para retomar: el plazo de 60 días naturales desde el día siguiente a NO VALIDACION vence hoy ({}).",
                                fmt_fecha(limite)
                            )
                        } else {
                            let vencido = -dias_restantes;
                            let unidad = if vencido == 1 { "día" } else { "días" };
                            format!(
                                "Sin escrito para retomar: el plazo de 60 días naturales desde el día siguiente a NO VALIDACION venció el {} (hace {vencido} {unidad}).",
                                fmt_fecha(limite)
                            )
                        };
                        push_obs(
                            por_revisar,
                            fila.renglon_excel,
                            &fila.celdas,
                            ENCABEZADOS[COL_NO_VALIDACION],
                            fmt_fecha(f_no_val),
                            format!("Límite: {}", fmt_fecha(limite)),
                            motivo,
                        );
                    }
                }
            }
        }
    }

    // 3. Más de 120 días hábiles desde COMPLEMENTARIA (o CORP-02 si no hay) sin cierre ni no validación.
    if !es_estado_resuelto_para_120(status)
        && sin_fecha_efectiva(&fila.celdas[COL_OFICIO_CIERRE])
        && sin_fecha_efectiva(&fila.celdas[COL_NO_VALIDACION])
    {
        let base = fecha_celda(&fila.celdas[COL_COMPLEMENTARIA])
            .map(|f| (COL_COMPLEMENTARIA, f))
            .or_else(|| fecha_celda(&fila.celdas[COL_CORP02]).map(|f| (COL_CORP02, f)));
        if let Some((base_col, f_base)) = base {
            if (2000..2100).contains(&f_base.year()) {
                let limite = add_business_days(f_base, 120, inhabiles);
                if hoy > limite {
                    push_obs(
                        por_revisar,
                        fila.renglon_excel,
                        &fila.celdas,
                        ENCABEZADOS[base_col],
                        fmt_fecha(f_base),
                        format!("120 días hábiles: {}", fmt_fecha(limite)),
                        format!(
                            "Pasaron más de 120 días hábiles desde {} ({}; límite {}) sin OFICIO CIERRE ni NO VALIDACION.",
                            ENCABEZADOS[base_col],
                            fmt_fecha(f_base),
                            fmt_fecha(limite)
                        ),
                    );
                }
            }
        }
    }
}

/// Cruza el Excel leído (opcional) con las revisiones de la app sin modificar el original.
pub fn procesar_seguimiento(
    leido: Option<LibroLeido>,
    revisiones: &[RevisionSeguimiento],
    hoy: NaiveDate,
) -> ResultadoSeguimiento {
    procesar_seguimiento_con_inhabiles(leido, revisiones, hoy, None)
}

/// Igual que [`procesar_seguimiento`], pero recibe días inhábiles del IMSS para calcular
/// el plazo de 120 días hábiles.
pub fn procesar_seguimiento_con_inhabiles(
    leido: Option<LibroLeido>,
    revisiones: &[RevisionSeguimiento],
    hoy: NaiveDate,
    inhabiles: Option<&HashSet<NaiveDate>>,
) -> ResultadoSeguimiento {
    let (
        hoja_origen,
        hojas_omitidas,
        comentarios_en_origen,
        filas_base,
        renglones_descartados,
        columnas_no_copiadas,
    ) = match leido {
        Some(l) => (
            Some(l.hoja),
            l.hojas_omitidas,
            l.tiene_comentarios,
            l.filas,
            l.renglones_descartados,
            l.columnas_no_copiadas,
        ),
        None => (None, Vec::new(), false, Vec::new(), Vec::new(), Vec::new()),
    };
    let renglones_leidos = filas_base.len();

    // Índices de revisiones por folio normalizado y por número de obra.
    let mut por_folio: HashMap<String, Vec<usize>> = HashMap::new();
    let mut por_obra: HashMap<String, Vec<usize>> = HashMap::new();
    for (idx, rev) in revisiones.iter().enumerate() {
        if let Some(fnorm) = normalizar_folio(&rev.folio) {
            por_folio.entry(fnorm).or_default().push(idx);
        }
        let mut obras_vistas = HashSet::new();
        for o in &rev.obras {
            for cod in extraer_obras(o) {
                if obras_vistas.insert(cod.clone()) {
                    por_obra.entry(cod).or_default().push(idx);
                }
            }
        }
    }

    let mut filas = Vec::with_capacity(filas_base.len() + revisiones.len());
    let mut por_revisar = Vec::new();
    let mut emparejadas: HashSet<usize> = HashSet::new();
    let mut ambiguas: HashSet<usize> = HashSet::new();
    let mut folios_vistos_excel: HashMap<String, u32> = HashMap::new();
    let mut celdas_completadas = 0usize;
    let mut max_no = 0i64;

    for (i, celdas_orig) in filas_base.into_iter().enumerate() {
        let renglon_excel = FILA_DATOS_INI_1 + i as u32;
        if let Some(n) = entero_celda(&celdas_orig[COL_NO]) {
            if n > max_no {
                max_no = n;
            }
        }
        let mut fila = FilaSeguimiento {
            celdas: celdas_orig,
            llenadas: [false; NUM_COLS],
            dudosas: [false; NUM_COLS],
            es_nueva: false,
            renglon_excel,
        };

        let folio_norm = normalizar_folio(&texto_celda(&fila.celdas[COL_FOLIO]));
        // Un renglón cancelado puede repetir el folio de la obra que se volvió a registrar.
        if let Some(ref fnorm) = folio_norm.clone().filter(|_| !es_cancelada_o_no_aplica(&fila.celdas[COL_STATUS])) {
            if let Some(&primer_renglon) = folios_vistos_excel.get(fnorm) {
                push_obs(
                    &mut por_revisar,
                    fila.renglon_excel,
                    &fila.celdas,
                    ENCABEZADOS[COL_FOLIO],
                    texto_celda(&fila.celdas[COL_FOLIO]),
                    format!("Primer renglón: {primer_renglon}"),
                    format!(
                        "Folio repetido en el Excel leído; ya apareció en el renglón {primer_renglon}."
                    ),
                );
            } else {
                folios_vistos_excel.insert(fnorm.clone(), fila.renglon_excel);
            }
        }
        let mut rev_match: Option<usize> = None;
        let folio_en_excel = folio_norm.is_some();
        let por_folio_app = folio_norm.as_ref().and_then(|f| por_folio.get(f));

        if let Some(candidatos) = por_folio_app {
            if candidatos.len() == 1 {
                rev_match = Some(candidatos[0]);
            } else if candidatos.len() > 1 {
                let desc = candidatos
                    .iter()
                    .map(|&idx| format!("{} ({})", revisiones[idx].nombre, revisiones[idx].cliente))
                    .collect::<Vec<_>>()
                    .join("; ");
                for &idx in candidatos {
                    ambiguas.insert(idx);
                }
                push_obs(
                    &mut por_revisar,
                    fila.renglon_excel,
                    &fila.celdas,
                    ENCABEZADOS[COL_FOLIO],
                    texto_celda(&fila.celdas[COL_FOLIO]),
                    desc,
                    "Coincidencia ambigua por folio con varias revisiones de la app; no se modificó el renglón.",
                );
            }
        } else {
            let obras_fila = extraer_obras(&texto_celda(&fila.celdas[COL_OBRA]));
            let mut candidatos: BTreeSet<usize> = BTreeSet::new();
            for cod in &obras_fila {
                if let Some(revs) = por_obra.get(cod) {
                    // Con folio en el Excel que la app no conoce, solo puede ser una revisión
                    // que todavía no tiene folio; las de otro folio son revisiones distintas.
                    candidatos.extend(revs.iter().copied().filter(|&idx| {
                        !folio_en_excel || normalizar_folio(&revisiones[idx].folio).is_none()
                    }));
                }
            }
            if candidatos.len() == 1 {
                rev_match = candidatos.into_iter().next();
            } else if candidatos.len() > 1 {
                let desc = candidatos
                    .iter()
                    .map(|&idx| {
                        let r = &revisiones[idx];
                        if r.folio.is_empty() {
                            format!("{} ({})", r.nombre, r.cliente)
                        } else {
                            format!("{} [{}]", r.nombre, r.folio)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                for idx in candidatos {
                    ambiguas.insert(idx);
                }
                push_obs(
                    &mut por_revisar,
                    fila.renglon_excel,
                    &fila.celdas,
                    ENCABEZADOS[COL_OBRA],
                    texto_celda(&fila.celdas[COL_OBRA]),
                    desc,
                    "Coincidencia ambigua por obra con varias revisiones de la app; no se modificó el renglón.",
                );
            }
        }

        if let Some(rev_idx) = rev_match {
            emparejadas.insert(rev_idx);
            let rev = &revisiones[rev_idx];

            // Nunca se cambia STATUS en renglones existentes; solo se llenan vacías o «-».
            llenar_texto_si_vacia(&mut fila, COL_EMPRESA, &rev.cliente, &mut celdas_completadas);
            llenar_texto_si_vacia(&mut fila, COL_NOMBRE, &rev.nombre, &mut celdas_completadas);
            llenar_o_comparar_obra(&mut fila, &rev.obras, &mut celdas_completadas, &mut por_revisar);
            if !rev.folio.is_empty() && !rev.folio.eq_ignore_ascii_case("S/F") {
                llenar_texto_si_vacia(&mut fila, COL_FOLIO, &rev.folio, &mut celdas_completadas);
            }
            llenar_o_comparar_fecha(
                &mut fila,
                COL_INICIO,
                rev.inicio_efectivo(),
                &mut celdas_completadas,
                &mut por_revisar,
            );
            llenar_o_comparar_fecha(
                &mut fila,
                COL_TERMINACION,
                rev.fin_efectivo(),
                &mut celdas_completadas,
                &mut por_revisar,
            );
            llenar_o_comparar_monto(
                &mut fila,
                rev.monto_obras,
                &mut celdas_completadas,
                &mut por_revisar,
            );
            llenar_o_comparar_fecha(
                &mut fila,
                COL_CORP01,
                rev.fecha_entrega_imss,
                &mut celdas_completadas,
                &mut por_revisar,
            );
            llenar_o_comparar_fecha(
                &mut fila,
                COL_NOT_ACEPTACION,
                rev.fecha_aprobacion_imss,
                &mut celdas_completadas,
                &mut por_revisar,
            );
            llenar_o_comparar_fecha(
                &mut fila,
                COL_CORP02,
                rev.fecha_entrega_revision,
                &mut celdas_completadas,
                &mut por_revisar,
            );
            verificar_corp03(&fila, rev, &mut por_revisar);
        }

        validar_fechas_y_folio(&mut fila, hoy, &mut por_revisar);
        evaluar_sugerencias(&fila, hoy, inhabiles, &mut por_revisar);
        filas.push(fila);
    }

    // Revisiones de la app que no estaban en el Excel (ni en conflicto ambiguo): renglón nuevo al final.
    let mut renglones_agregados = 0usize;
    for (idx, rev) in revisiones.iter().enumerate() {
        if emparejadas.contains(&idx) || ambiguas.contains(&idx) {
            continue;
        }
        max_no += 1;
        let renglon_excel = FILA_DATOS_INI_1 + filas.len() as u32;
        let mut celdas = fila_vacia();
        celdas[COL_NO] = Celda::Numero(Decimal::from(max_no));
        if !rev.cliente.trim().is_empty() {
            celdas[COL_EMPRESA] = Celda::Texto(rev.cliente.trim().to_string());
        }
        if !rev.nombre.trim().is_empty() {
            celdas[COL_NOMBRE] = Celda::Texto(rev.nombre.trim().to_string());
        }
        if !rev.obras.is_empty() {
            celdas[COL_OBRA] = Celda::Texto(rev.obras.join(", "));
        }
        if !rev.folio.trim().is_empty() && !rev.folio.eq_ignore_ascii_case("S/F") {
            celdas[COL_FOLIO] = Celda::Texto(rev.folio.trim().to_string());
        }
        if let Some(f) = rev.inicio_efectivo() {
            celdas[COL_INICIO] = Celda::Fecha(f);
        }
        if let Some(f) = rev.fin_efectivo() {
            celdas[COL_TERMINACION] = Celda::Fecha(f);
        }
        if let Some(m) = rev.monto_obras {
            celdas[COL_MONTO] = Celda::Numero(m);
        }
        if let Some(f) = rev.fecha_entrega_imss {
            celdas[COL_CORP01] = Celda::Fecha(f);
        }
        if let Some(f) = rev.fecha_aprobacion_imss {
            celdas[COL_NOT_ACEPTACION] = Celda::Fecha(f);
        }
        if let Some(f) = rev.fecha_entrega_revision {
            celdas[COL_CORP02] = Celda::Fecha(f);
        }

        let fase_norm = normalizar_status_clave(&rev.fase);
        let es_finalizada = fase_norm == "FINALIZADA";
        if es_finalizada {
            // Nunca adivinar si fue VALIDADA, NO VALIDADA o ABANDONADA.
            celdas[COL_STATUS] = Celda::Vacia;
        } else if rev.fecha_entrega_imss.is_none() {
            celdas[COL_STATUS] = Celda::Texto("ACTIVA".to_string());
        } else {
            celdas[COL_STATUS] = Celda::Texto("EN REVISION".to_string());
        }

        let mut fila = FilaSeguimiento {
            celdas,
            llenadas: [false; NUM_COLS],
            dudosas: [false; NUM_COLS],
            es_nueva: true,
            renglon_excel,
        };

        if es_finalizada {
            push_obs(
                &mut por_revisar,
                fila.renglon_excel,
                &fila.celdas,
                ENCABEZADOS[COL_STATUS],
                "",
                "FINALIZADA",
                "La app dice FINALIZADA; escribe si fue VALIDADA, NO VALIDADA o ABANDONADA",
            );
        }
        verificar_corp03(&fila, rev, &mut por_revisar);
        validar_fechas_y_folio(&mut fila, hoy, &mut por_revisar);
        evaluar_sugerencias(&fila, hoy, inhabiles, &mut por_revisar);

        filas.push(fila);
        renglones_agregados += 1;
    }

    // Cálculo de resumen general y por empresa.
    let mut resumen = ResumenEstados::default();
    let mut por_empresa: BTreeMap<String, ResumenEstados> = BTreeMap::new();
    for f in &filas {
        let cat = clasificar_status(&f.celdas[COL_STATUS]);
        resumen.sumar(cat);
        let emp_raw = texto_celda(&f.celdas[COL_EMPRESA]);
        let emp_clave = if emp_raw.is_empty() {
            "(Sin empresa)".to_string()
        } else {
            emp_raw
        };
        por_empresa.entry(emp_clave).or_default().sumar(cat);
    }

    ResultadoSeguimiento {
        hoja_origen,
        hojas_omitidas,
        comentarios_en_origen,
        renglones_leidos,
        renglones_descartados,
        columnas_no_copiadas,
        celdas_completadas,
        renglones_agregados,
        filas,
        por_revisar,
        resumen,
        empresas_resumen: por_empresa.into_iter().collect(),
    }
}

// ─── 5. Escritura del libro Excel nuevo ──────────────────────────────────────

fn err_xl(e: rust_xlsxwriter::XlsxError) -> String {
    e.to_string()
}

fn fecha_excel(fecha: NaiveDate) -> Result<ExcelDateTime, String> {
    let anio = u16::try_from(fecha.year())
        .map_err(|_| format!("Año fuera de rango de Excel: {}", fecha.year()))?;
    ExcelDateTime::from_ymd(anio, fecha.month() as u8, fecha.day() as u8).map_err(err_xl)
}

fn escribir_formula_entero(
    ws: &mut Worksheet,
    row: u32,
    col: u16,
    formula: impl Into<String>,
    resultado: usize,
    fmt: &Format,
) -> Result<(), String> {
    ws.write_formula_with_format(
        row,
        col,
        Formula::new(formula.into()).set_result(resultado.to_string()),
        fmt,
    )
    .map_err(err_xl)?;
    Ok(())
}

fn anchos_seguimientos() -> [f64; NUM_COLS] {
    [
        7.0,  // No.
        28.0, // EMPRESA
        26.0, // NOMBRE
        18.0, // OBRA
        16.0, // CONTRATO
        15.0, // CONVENIO
        12.0, // OC
        12.0, // DEDUCTIVA
        23.0, // FOLIO
        13.0, // INICIO
        13.0, // TERMINACION
        14.0, // TENTATIVA CIERRE
        15.0, // MONTO
        13.0, // CORP-01
        14.0, // NOT ACEPTACION
        13.0, // CORP-03
        13.0, // CORP-02
        13.0, // MOV AFIL
        15.0, // NOT COMPLEMENTARIA
        14.0, // COMPLEMENTARIA
        15.0, // NOT OFICIO DE DIF
        15.0, // OFICIO DE DIFERENCIAS
        16.0, // ESCRITO DIFERENCIAS BASE
        14.0, // NO VALIDACION
        16.0, // ESCRITO RETORMAR CORRECCION
        16.0, // STATUS
        16.0, // OFICIO CIERRE POR VALIDACION
        34.0, // NOTAS
    ]
}

fn escapar_criterio_excel(s: &str) -> String {
    s.replace('"', "\"\"")
}

/// Criterio de empresa para `COUNTIFS`, escapando `~`, `*` y `?` con `SUBSTITUTE` anidado
/// cuando el nombre de la empresa contiene comodines de Excel.
fn criterio_empresa_excel(empresa: &str, fila_1: u32) -> String {
    if empresa == "(Sin empresa)" {
        "\"\"".to_string()
    } else if empresa.contains(['~', '*', '?']) {
        format!(
            "SUBSTITUTE(SUBSTITUTE(SUBSTITUTE($A{fila_1},\"~\",\"~~\"),\"*\",\"~*\"),\"?\",\"~?\")"
        )
    } else {
        format!("$A{fila_1}")
    }
}

/// Construye las etiquetas exactas de cada categoría presentes en los datos para que `COUNTIF`
/// coincida exactamente con la clasificación en Rust (incluyendo acentos o variantes).
fn etiquetas_por_categoria(filas: &[FilaSeguimiento]) -> HashMap<&'static str, Vec<String>> {
    let mut en_proceso: BTreeSet<String> = ["EN REVISION", "EN REVISIÓN", "RETOMADA"]
        .into_iter()
        .map(String::from)
        .collect();
    let mut validadas: BTreeSet<String> = ["VALIDADA", "VALIDADAS"]
        .into_iter()
        .map(String::from)
        .collect();
    let mut no_validadas: BTreeSet<String> = ["NO VALIDADA", "NO VALIDADAS"]
        .into_iter()
        .map(String::from)
        .collect();
    let mut abandonadas: BTreeSet<String> = ["ABANDONADA", "ABANDONADAS"]
        .into_iter()
        .map(String::from)
        .collect();
    let mut suspendidas: BTreeSet<String> = [
        "SUSPENDIDA POR EL CLIENTE",
        "SUSPENDIDA",
        "SUSPENDIDO",
        "SUSPENDIDA X CLIENTE",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    let mut activas: BTreeSet<String> = ["ACTIVA"].into_iter().map(String::from).collect();
    let mut pendientes: BTreeSet<String> = ["PENDIENTE"].into_iter().map(String::from).collect();
    let mut no_aplica: BTreeSet<String> = ["NO APLICA", "NA", "N/A"]
        .into_iter()
        .map(String::from)
        .collect();
    let mut rechazadas: BTreeSet<String> = ["RECHAZADA"].into_iter().map(String::from).collect();
    let mut canceladas: BTreeSet<String> = ["CANCELADA"].into_iter().map(String::from).collect();
    let mut otras: BTreeSet<String> = BTreeSet::new();

    for f in filas {
        let raw = texto_celda(&f.celdas[COL_STATUS]);
        if raw.is_empty() || matches!(raw.as_str(), "-" | "—" | "–") {
            continue;
        }
        let clave = raw.to_uppercase();
        match clasificar_status(&f.celdas[COL_STATUS]) {
            CategoriaEstado::EnProceso => {
                en_proceso.insert(clave);
            }
            CategoriaEstado::Validada => {
                validadas.insert(clave);
            }
            CategoriaEstado::NoValidada => {
                no_validadas.insert(clave);
            }
            CategoriaEstado::Abandonada => {
                abandonadas.insert(clave);
            }
            CategoriaEstado::Suspendida => {
                suspendidas.insert(clave);
            }
            CategoriaEstado::Activa => {
                activas.insert(clave);
            }
            CategoriaEstado::Pendiente => {
                pendientes.insert(clave);
            }
            CategoriaEstado::NoAplica => {
                no_aplica.insert(clave);
            }
            CategoriaEstado::Rechazada => {
                rechazadas.insert(clave);
            }
            CategoriaEstado::Cancelada => {
                canceladas.insert(clave);
            }
            CategoriaEstado::Otra => {
                otras.insert(clave);
            }
            CategoriaEstado::SinEstado => {}
        }
    }

    let mut mapa = HashMap::new();
    mapa.insert("EN_PROCESO", en_proceso.into_iter().collect());
    mapa.insert("VALIDADAS", validadas.into_iter().collect());
    mapa.insert("NO_VALIDADAS", no_validadas.into_iter().collect());
    mapa.insert("ABANDONADAS", abandonadas.into_iter().collect());
    mapa.insert("SUSPENDIDAS", suspendidas.into_iter().collect());
    mapa.insert("ACTIVAS", activas.into_iter().collect());
    mapa.insert("PENDIENTES", pendientes.into_iter().collect());
    mapa.insert("NO_APLICA", no_aplica.into_iter().collect());
    mapa.insert("RECHAZADAS", rechazadas.into_iter().collect());
    mapa.insert("CANCELADAS", canceladas.into_iter().collect());
    mapa.insert("OTRAS", otras.into_iter().collect());
    mapa
}

fn formula_countif_lista(rango: &str, criterios: &[String]) -> String {
    if criterios.is_empty() {
        return "=0".to_string();
    }
    let partes: Vec<String> = criterios
        .iter()
        .map(|c| format!("COUNTIF({rango},\"{}\")", escapar_criterio_excel(c)))
        .collect();
    format!("={}", partes.join("+"))
}

fn formula_countifs_empresa(
    rango_emp: &str,
    criterio_emp: &str,
    rango_status: &str,
    criterios_status: &[String],
) -> String {
    if criterios_status.is_empty() {
        return "=0".to_string();
    }
    let partes: Vec<String> = criterios_status
        .iter()
        .map(|c| {
            format!(
                "COUNTIFS({rango_emp},{criterio_emp},{rango_status},\"{}\")",
                escapar_criterio_excel(c)
            )
        })
        .collect();
    format!("={}", partes.join("+"))
}

fn escribir_hoja_seguimientos(
    ws: &mut Worksheet,
    res: &ResultadoSeguimiento,
) -> Result<(), String> {
    for (col, ancho) in anchos_seguimientos().iter().enumerate() {
        ws.set_column_width(col as u16, *ancho).map_err(err_xl)?;
    }

    let fmt_t1 = Format::new()
        .set_bold()
        .set_font_size(14)
        .set_font_color(Color::RGB(COLOR_NAVY));
    let fmt_t2 = Format::new()
        .set_bold()
        .set_font_size(11)
        .set_font_color(Color::RGB(0x334155));
    let fmt_t3 = Format::new()
        .set_bold()
        .set_font_size(12)
        .set_font_color(Color::RGB(COLOR_NAVY));
    let fmt_hdr = Format::new()
        .set_bold()
        .set_font_size(9.5)
        .set_background_color(Color::RGB(COLOR_ENCABEZADO))
        .set_font_color(Color::RGB(0xFFFFFF))
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap()
        .set_border(FormatBorder::Thin)
        .set_border_color(Color::RGB(0x334155));

    // Títulos exactos solicitados en B2, B3 y B4.
    ws.write_string_with_format(1, 1, "FIRMA FISCAL ACD", &fmt_t1)
        .map_err(err_xl)?;
    ws.write_string_with_format(2, 1, "CORRECCIONES PATRONALES", &fmt_t2)
        .map_err(err_xl)?;
    ws.write_string_with_format(3, 1, "SEGUIMIENTO OBRAS", &fmt_t3)
        .map_err(err_xl)?;

    // Encabezados en fila 5 (índice 4).
    ws.set_row_height(FILA_ENCABEZADOS_0, 32.0).map_err(err_xl)?;
    for (col, nombre) in ENCABEZADOS.iter().enumerate() {
        ws.write_string_with_format(FILA_ENCABEZADOS_0, col as u16, *nombre, &fmt_hdr)
            .map_err(err_xl)?;
    }

    let crear_fmt = |fondo: Option<u32>, num_fmt: Option<&str>, align: FormatAlign, wrap: bool| {
        let mut f = Format::new()
            .set_font_size(9.5)
            .set_align(align)
            .set_align(FormatAlign::VerticalCenter)
            .set_border(FormatBorder::Thin)
            .set_border_color(Color::RGB(COLOR_BORDE));
        if let Some(bg) = fondo {
            f = f.set_background_color(Color::RGB(bg));
        }
        if let Some(nf) = num_fmt {
            f = f.set_num_format(nf);
        }
        if wrap {
            f = f.set_text_wrap();
        }
        f
    };

    let fmt_txt_n = crear_fmt(None, None, FormatAlign::Left, true);
    let fmt_txt_a = crear_fmt(Some(COLOR_AZUL_COMPLETADO), None, FormatAlign::Left, true);
    let fmt_txt_v = crear_fmt(Some(COLOR_VERDE_NUEVO), None, FormatAlign::Left, true);
    let fmt_txt_m = crear_fmt(Some(COLOR_AMBAR_DUDOSA), None, FormatAlign::Left, true);

    let fmt_ctr_n = crear_fmt(None, None, FormatAlign::Center, false);
    let fmt_ctr_a = crear_fmt(Some(COLOR_AZUL_COMPLETADO), None, FormatAlign::Center, false);
    let fmt_ctr_v = crear_fmt(Some(COLOR_VERDE_NUEVO), None, FormatAlign::Center, false);
    let fmt_ctr_m = crear_fmt(Some(COLOR_AMBAR_DUDOSA), None, FormatAlign::Center, false);

    let fmt_fch_n = crear_fmt(None, Some(FORMATO_FECHA), FormatAlign::Center, false);
    let fmt_fch_a = crear_fmt(
        Some(COLOR_AZUL_COMPLETADO),
        Some(FORMATO_FECHA),
        FormatAlign::Center,
        false,
    );
    let fmt_fch_v = crear_fmt(
        Some(COLOR_VERDE_NUEVO),
        Some(FORMATO_FECHA),
        FormatAlign::Center,
        false,
    );
    let fmt_fch_m = crear_fmt(
        Some(COLOR_AMBAR_DUDOSA),
        Some(FORMATO_FECHA),
        FormatAlign::Center,
        false,
    );

    let fmt_mon_n = crear_fmt(None, Some(FORMATO_MONEDA), FormatAlign::Right, false);
    let fmt_mon_a = crear_fmt(
        Some(COLOR_AZUL_COMPLETADO),
        Some(FORMATO_MONEDA),
        FormatAlign::Right,
        false,
    );
    let fmt_mon_v = crear_fmt(
        Some(COLOR_VERDE_NUEVO),
        Some(FORMATO_MONEDA),
        FormatAlign::Right,
        false,
    );
    let fmt_mon_m = crear_fmt(
        Some(COLOR_AMBAR_DUDOSA),
        Some(FORMATO_MONEDA),
        FormatAlign::Right,
        false,
    );

    let fmt_int_n = crear_fmt(None, Some(FORMATO_ENTERO), FormatAlign::Center, false);
    let fmt_int_a = crear_fmt(
        Some(COLOR_AZUL_COMPLETADO),
        Some(FORMATO_ENTERO),
        FormatAlign::Center,
        false,
    );
    let fmt_int_v = crear_fmt(
        Some(COLOR_VERDE_NUEVO),
        Some(FORMATO_ENTERO),
        FormatAlign::Center,
        false,
    );
    let fmt_int_m = crear_fmt(
        Some(COLOR_AMBAR_DUDOSA),
        Some(FORMATO_ENTERO),
        FormatAlign::Center,
        false,
    );

    for (idx, fila) in res.filas.iter().enumerate() {
        let r = FILA_DATOS_INI_0 + idx as u32;
        for col in 0..NUM_COLS {
            // Prioridad: ámbar (fecha dudosa) > verde (renglón nuevo) > azul (completada) > sin fondo.
            let es_ambar = fila.dudosas[col];
            let es_azul = !fila.es_nueva && fila.llenadas[col];
            let es_verde = fila.es_nueva;
            let f_txt = if es_ambar {
                &fmt_txt_m
            } else if es_verde {
                &fmt_txt_v
            } else if es_azul {
                &fmt_txt_a
            } else {
                &fmt_txt_n
            };
            let f_ctr = if es_ambar {
                &fmt_ctr_m
            } else if es_verde {
                &fmt_ctr_v
            } else if es_azul {
                &fmt_ctr_a
            } else {
                &fmt_ctr_n
            };
            let f_fch = if es_ambar {
                &fmt_fch_m
            } else if es_verde {
                &fmt_fch_v
            } else if es_azul {
                &fmt_fch_a
            } else {
                &fmt_fch_n
            };
            let f_mon = if es_ambar {
                &fmt_mon_m
            } else if es_verde {
                &fmt_mon_v
            } else if es_azul {
                &fmt_mon_a
            } else {
                &fmt_mon_n
            };
            let f_int = if es_ambar {
                &fmt_int_m
            } else if es_verde {
                &fmt_int_v
            } else if es_azul {
                &fmt_int_a
            } else {
                &fmt_int_n
            };

            let c = col as u16;
            match &fila.celdas[col] {
                Celda::Vacia => {
                    let fmt = if col == COL_NO {
                        f_int
                    } else if col == COL_MONTO {
                        f_mon
                    } else if es_columna_fecha(col) {
                        f_fch
                    } else if col == COL_STATUS {
                        f_ctr
                    } else {
                        f_txt
                    };
                    ws.write_blank(r, c, fmt).map_err(err_xl)?;
                }
                Celda::Fecha(d) => {
                    let dt = fecha_excel(*d)?;
                    ws.write_datetime_with_format(r, c, &dt, f_fch)
                        .map_err(err_xl)?;
                }
                Celda::Numero(num) => {
                    let val = num.to_f64().unwrap_or(0.0);
                    let fmt = if col == COL_NO { f_int } else { f_mon };
                    ws.write_number_with_format(r, c, val, fmt)
                        .map_err(err_xl)?;
                }
                Celda::Texto(s) => {
                    let fmt = if col == COL_STATUS || es_columna_fecha(col) {
                        f_ctr
                    } else {
                        f_txt
                    };
                    ws.write_string_with_format(r, c, s, fmt).map_err(err_xl)?;
                }
            }
        }
    }

    // Encabezado fijo y autofiltro.
    ws.set_freeze_panes(FILA_DATOS_INI_0, 0).map_err(err_xl)?;
    if !res.filas.is_empty() {
        let ultima_fila = FILA_DATOS_INI_0 + res.filas.len() as u32 - 1;
        ws.autofilter(FILA_ENCABEZADOS_0, 0, ultima_fila, (NUM_COLS - 1) as u16)
            .map_err(err_xl)?;
    }

    // Nota al pie explicando colores y resguardo del original.
    let fila_nota = FILA_DATOS_INI_0 + res.filas.len() as u32 + 1;
    let fmt_nota = Format::new()
        .set_italic()
        .set_font_size(9)
        .set_font_color(Color::RGB(0x475569))
        .set_text_wrap();
    ws.merge_range(
        fila_nota,
        0,
        fila_nota,
        16,
        "Leyenda: fondo azul claro = celda completada con datos de la app (las celdas con contenido original no se modifican). Fondo verde claro = renglón nuevo agregado desde la app. Fondo ámbar claro = fecha dudosa o mal escrita (si la celda también la llenó la app, manda el ámbar). Revisa la hoja «POR REVISAR» para diferencias, prórrogas sin CORP-03, revisiones FINALIZADA, fechas dudosas y sugerencias de estado o plazos.",
        &fmt_nota,
    )
    .map_err(err_xl)?;
    ws.set_row_height(fila_nota, 38.0).map_err(err_xl)?;

    ws.set_landscape();
    ws.set_paper_size(1);
    ws.set_print_fit_to_pages(1, 0);
    ws.set_repeat_rows(0, FILA_ENCABEZADOS_0).map_err(err_xl)?;
    ws.set_margins(0.3, 0.3, 0.4, 0.4, 0.2, 0.2);
    Ok(())
}

fn escribir_hoja_resumen(
    ws: &mut Worksheet,
    res: &ResultadoSeguimiento,
    hoy: NaiveDate,
) -> Result<(), String> {
    let hay_otras = res.resumen.otras > 0;
    let anchos: [f64; 14] = [
        36.0, 13.0, 12.0, 14.0, 14.0, 18.0, 12.0, 11.0, 13.0, 12.0, 13.0, 13.0, 12.0, 12.0,
    ];
    for (c, w) in anchos.iter().enumerate() {
        ws.set_column_width(c as u16, *w).map_err(err_xl)?;
    }

    let fmt_titulo = Format::new()
        .set_bold()
        .set_font_size(14)
        .set_font_color(Color::RGB(COLOR_NAVY));
    let fmt_sub = Format::new()
        .set_font_size(10)
        .set_font_color(Color::RGB(0x475569));
    let fmt_sec = Format::new()
        .set_bold()
        .set_font_size(11)
        .set_font_color(Color::RGB(COLOR_NAVY));
    let fmt_sec_siroc = Format::new()
        .set_bold()
        .set_font_size(11)
        .set_font_color(Color::RGB(COLOR_SIROC));
    let fmt_hdr = Format::new()
        .set_bold()
        .set_font_size(9.5)
        .set_background_color(Color::RGB(COLOR_ENCABEZADO))
        .set_font_color(Color::RGB(0xFFFFFF))
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap()
        .set_border(FormatBorder::Thin);
    let fmt_hdr_cp = Format::new()
        .set_bold()
        .set_font_size(9.5)
        .set_background_color(Color::RGB(COLOR_NAVY))
        .set_font_color(Color::RGB(0xFFFFFF))
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let fmt_hdr_siroc = Format::new()
        .set_bold()
        .set_font_size(9.5)
        .set_background_color(Color::RGB(COLOR_SIROC))
        .set_font_color(Color::RGB(0xFFFFFF))
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let fmt_lbl = Format::new()
        .set_font_size(10)
        .set_border(FormatBorder::Thin)
        .set_border_color(Color::RGB(COLOR_BORDE));
    let fmt_num = Format::new()
        .set_font_size(10)
        .set_num_format(FORMATO_ENTERO)
        .set_align(FormatAlign::Right)
        .set_border(FormatBorder::Thin)
        .set_border_color(Color::RGB(COLOR_BORDE));
    let fmt_tot_lbl = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(Color::RGB(COLOR_SUBTOTAL))
        .set_border(FormatBorder::Thin);
    let fmt_tot_num = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_num_format(FORMATO_ENTERO)
        .set_align(FormatAlign::Right)
        .set_background_color(Color::RGB(COLOR_SUBTOTAL))
        .set_border(FormatBorder::Thin);
    let fmt_grand_lbl = Format::new()
        .set_bold()
        .set_font_size(10.5)
        .set_background_color(Color::RGB(COLOR_ENCABEZADO))
        .set_font_color(Color::RGB(0xFFFFFF))
        .set_border(FormatBorder::Thin);
    let fmt_grand_num = Format::new()
        .set_bold()
        .set_font_size(10.5)
        .set_num_format(FORMATO_ENTERO)
        .set_align(FormatAlign::Right)
        .set_background_color(Color::RGB(COLOR_ENCABEZADO))
        .set_font_color(Color::RGB(0xFFFFFF))
        .set_border(FormatBorder::Thin);

    ws.write_string_with_format(0, 0, "RESUMEN DE SEGUIMIENTO DE OBRAS", &fmt_titulo)
        .map_err(err_xl)?;
    ws.write_string_with_format(
        1,
        0,
        &format!(
            "Generado el {} · Total de renglones: {}",
            fmt_fecha(hoy),
            res.resumen.total
        ),
        &fmt_sub,
    )
    .map_err(err_xl)?;

    let etiquetas = etiquetas_por_categoria(&res.filas);
    let col_emp_letra = column_number_to_name(COL_EMPRESA as u16);
    let col_est_letra = column_number_to_name(COL_STATUS as u16);
    let n_filas = res.filas.len();
    let ultima_1 = if n_filas > 0 {
        FILA_DATOS_INI_1 + n_filas as u32 - 1
    } else {
        FILA_DATOS_INI_1
    };
    let rng_status = format!("SEGUIMIENTOS!${col_est_letra}${FILA_DATOS_INI_1}:${col_est_letra}${ultima_1}");
    let rng_empresa = format!("SEGUIMIENTOS!${col_emp_letra}${FILA_DATOS_INI_1}:${col_emp_letra}${ultima_1}");

    let tiene_raya = res
        .filas
        .iter()
        .any(|f| matches!(texto_celda(&f.celdas[COL_STATUS]).as_str(), "—"));
    let tiene_semiraya = res
        .filas
        .iter()
        .any(|f| matches!(texto_celda(&f.celdas[COL_STATUS]).as_str(), "–"));

    let mut extra_sin_estado_simple = String::new();
    if tiene_raya {
        extra_sin_estado_simple.push_str(&format!("+COUNTIF({rng_status},\"—\")"));
    }
    if tiene_semiraya {
        extra_sin_estado_simple.push_str(&format!("+COUNTIF({rng_status},\"–\")"));
    }

    let frm_cat = |clave: &str| -> String {
        if n_filas == 0 {
            "=0".to_string()
        } else {
            formula_countif_lista(&rng_status, &etiquetas[clave])
        }
    };

    // Tabla 1: CORRECCIÓN PATRONAL (filas 6..11, total en B12)
    ws.write_string_with_format(3, 0, "CORRECCIÓN PATRONAL", &fmt_sec)
        .map_err(err_xl)?;
    ws.set_row_height(4, 24.0).map_err(err_xl)?;
    ws.write_string_with_format(4, 0, "ESTADO", &fmt_hdr_cp)
        .map_err(err_xl)?;
    ws.write_string_with_format(4, 1, "RENGLONES", &fmt_hdr_cp)
        .map_err(err_xl)?;

    let filas_cp: [(&str, String, usize); 6] = [
        (
            "EN PROCESO (EN REVISION + RETOMADA)",
            frm_cat("EN_PROCESO"),
            res.resumen.en_proceso,
        ),
        ("VALIDADAS", frm_cat("VALIDADAS"), res.resumen.validadas),
        (
            "NO VALIDADAS",
            frm_cat("NO_VALIDADAS"),
            res.resumen.no_validadas,
        ),
        (
            "ABANDONADAS",
            frm_cat("ABANDONADAS"),
            res.resumen.abandonadas,
        ),
        (
            "SUSPENDIDAS POR EL CLIENTE",
            frm_cat("SUSPENDIDAS"),
            res.resumen.suspendidas,
        ),
        (
            "SIN ESTADO",
            if n_filas == 0 {
                "=0".to_string()
            } else {
                format!("=COUNTBLANK({rng_status})+COUNTIF({rng_status},\"-\"){extra_sin_estado_simple}")
            },
            res.resumen.sin_estado,
        ),
    ];

    for (i, (etq, formula, valor)) in filas_cp.iter().enumerate() {
        let r = 5 + i as u32;
        ws.write_string_with_format(r, 0, *etq, &fmt_lbl)
            .map_err(err_xl)?;
        escribir_formula_entero(ws, r, 1, formula.clone(), *valor, &fmt_num)?;
    }
    ws.write_string_with_format(11, 0, "TOTAL CORRECCIÓN PATRONAL", &fmt_tot_lbl)
        .map_err(err_xl)?;
    escribir_formula_entero(
        ws,
        11,
        1,
        "=SUM(B6:B11)",
        res.resumen.total_correccion_patronal(),
        &fmt_tot_num,
    )?;

    // Tabla 2: SIROC (filas 16..20, total en B21)
    ws.write_string_with_format(13, 0, "SIROC", &fmt_sec_siroc)
        .map_err(err_xl)?;
    ws.set_row_height(14, 24.0).map_err(err_xl)?;
    ws.write_string_with_format(14, 0, "ESTADO", &fmt_hdr_siroc)
        .map_err(err_xl)?;
    ws.write_string_with_format(14, 1, "RENGLONES", &fmt_hdr_siroc)
        .map_err(err_xl)?;

    let filas_siroc: [(&str, String, usize); 5] = [
        ("ACTIVAS", frm_cat("ACTIVAS"), res.resumen.activas),
        ("PENDIENTES", frm_cat("PENDIENTES"), res.resumen.pendientes),
        ("NO APLICA", frm_cat("NO_APLICA"), res.resumen.no_aplica),
        ("RECHAZADAS", frm_cat("RECHAZADAS"), res.resumen.rechazadas),
        ("CANCELADAS", frm_cat("CANCELADAS"), res.resumen.canceladas),
    ];

    for (i, (etq, formula, valor)) in filas_siroc.iter().enumerate() {
        let r = 15 + i as u32;
        ws.write_string_with_format(r, 0, *etq, &fmt_lbl)
            .map_err(err_xl)?;
        escribir_formula_entero(ws, r, 1, formula.clone(), *valor, &fmt_num)?;
    }
    ws.write_string_with_format(20, 0, "TOTAL SIROC", &fmt_tot_lbl)
        .map_err(err_xl)?;
    escribir_formula_entero(
        ws,
        20,
        1,
        "=SUM(B16:B20)",
        res.resumen.total_siroc(),
        &fmt_tot_num,
    )?;

    // Total general (fila 23 en Excel); si hubiera estados no reconocidos se listan en B22.
    let frm_total_general = if hay_otras {
        ws.write_string_with_format(21, 0, "OTROS ESTADOS (NO RECONOCIDOS)", &fmt_lbl)
            .map_err(err_xl)?;
        escribir_formula_entero(ws, 21, 1, frm_cat("OTRAS"), res.resumen.otras, &fmt_num)?;
        "=B12+B21+B22"
    } else {
        "=B12+B21"
    };
    ws.write_string_with_format(22, 0, "TOTAL GENERAL", &fmt_grand_lbl)
        .map_err(err_xl)?;
    escribir_formula_entero(ws, 22, 1, frm_total_general, res.resumen.total, &fmt_grand_num)?;

    // Tabla 3: Empresa × Estado (mismas columnas de ambas tablas)
    let fila_sec_emp = 24u32;
    ws.write_string_with_format(fila_sec_emp, 0, "DETALLE POR EMPRESA Y ESTADO", &fmt_sec)
        .map_err(err_xl)?;

    let fila_grp_emp = fila_sec_emp + 1;
    ws.set_row_height(fila_grp_emp, 22.0).map_err(err_xl)?;
    ws.write_blank(fila_grp_emp, 0, &fmt_hdr).map_err(err_xl)?;
    ws.merge_range(
        fila_grp_emp,
        1,
        fila_grp_emp,
        6,
        "CORRECCIÓN PATRONAL",
        &fmt_hdr_cp,
    )
    .map_err(err_xl)?;
    ws.merge_range(fila_grp_emp, 7, fila_grp_emp, 11, "SIROC", &fmt_hdr_siroc)
        .map_err(err_xl)?;
    if hay_otras {
        ws.write_string_with_format(fila_grp_emp, 12, "OTROS", &fmt_hdr)
            .map_err(err_xl)?;
        ws.write_blank(fila_grp_emp, 13, &fmt_hdr).map_err(err_xl)?;
    } else {
        ws.write_blank(fila_grp_emp, 12, &fmt_hdr).map_err(err_xl)?;
    }

    let fila_hdr_emp = fila_grp_emp + 1;
    ws.set_row_height(fila_hdr_emp, 34.0).map_err(err_xl)?;
    let mut encabezados_emp: Vec<&str> = vec![
        "EMPRESA",
        "EN PROCESO",
        "VALIDADAS",
        "NO VALIDADAS",
        "ABANDONADAS",
        "SUSPENDIDAS POR EL CLIENTE",
        "SIN ESTADO",
        "ACTIVAS",
        "PENDIENTES",
        "NO APLICA",
        "RECHAZADAS",
        "CANCELADAS",
    ];
    if hay_otras {
        encabezados_emp.push("OTROS");
    }
    encabezados_emp.push("TOTAL");
    let col_tot = (encabezados_emp.len() - 1) as u16;
    let letra_ultimo_dato = column_number_to_name(col_tot - 1);

    for (c, h) in encabezados_emp.iter().enumerate() {
        let fmt = if (1..=6).contains(&c) {
            &fmt_hdr_cp
        } else if (7..=11).contains(&c) {
            &fmt_hdr_siroc
        } else {
            &fmt_hdr
        };
        ws.write_string_with_format(fila_hdr_emp, c as u16, *h, fmt)
            .map_err(err_xl)?;
    }

    let fila_ini_emp = fila_hdr_emp + 1;
    for (i, (empresa, st)) in res.empresas_resumen.iter().enumerate() {
        let r0 = fila_ini_emp + i as u32;
        let r1 = r0 + 1;
        ws.write_string_with_format(r0, 0, empresa, &fmt_lbl)
            .map_err(err_xl)?;
        let crit_emp = criterio_empresa_excel(empresa, r1);
        if n_filas == 0 {
            for c in 1..col_tot {
                escribir_formula_entero(ws, r0, c, "=0", 0, &fmt_num)?;
            }
        } else {
            let cols_cp: [(&str, usize); 5] = [
                ("EN_PROCESO", st.en_proceso),
                ("VALIDADAS", st.validadas),
                ("NO_VALIDADAS", st.no_validadas),
                ("ABANDONADAS", st.abandonadas),
                ("SUSPENDIDAS", st.suspendidas),
            ];
            for (idx_c, (clave, val)) in cols_cp.iter().enumerate() {
                escribir_formula_entero(
                    ws,
                    r0,
                    (1 + idx_c) as u16,
                    formula_countifs_empresa(&rng_empresa, &crit_emp, &rng_status, &etiquetas[clave]),
                    *val,
                    &fmt_num,
                )?;
            }
            let mut frm_sin = format!(
                "=COUNTIFS({rng_empresa},{crit_emp},{rng_status},\"\")+COUNTIFS({rng_empresa},{crit_emp},{rng_status},\"-\")"
            );
            if tiene_raya {
                frm_sin.push_str(&format!(
                    "+COUNTIFS({rng_empresa},{crit_emp},{rng_status},\"—\")"
                ));
            }
            if tiene_semiraya {
                frm_sin.push_str(&format!(
                    "+COUNTIFS({rng_empresa},{crit_emp},{rng_status},\"–\")"
                ));
            }
            escribir_formula_entero(ws, r0, 6, frm_sin, st.sin_estado, &fmt_num)?;

            let cols_siroc: [(&str, usize); 5] = [
                ("ACTIVAS", st.activas),
                ("PENDIENTES", st.pendientes),
                ("NO_APLICA", st.no_aplica),
                ("RECHAZADAS", st.rechazadas),
                ("CANCELADAS", st.canceladas),
            ];
            for (idx_c, (clave, val)) in cols_siroc.iter().enumerate() {
                escribir_formula_entero(
                    ws,
                    r0,
                    (7 + idx_c) as u16,
                    formula_countifs_empresa(&rng_empresa, &crit_emp, &rng_status, &etiquetas[clave]),
                    *val,
                    &fmt_num,
                )?;
            }
            if hay_otras {
                escribir_formula_entero(
                    ws,
                    r0,
                    12,
                    formula_countifs_empresa(&rng_empresa, &crit_emp, &rng_status, &etiquetas["OTRAS"]),
                    st.otras,
                    &fmt_num,
                )?;
            }
        }
        escribir_formula_entero(
            ws,
            r0,
            col_tot,
            format!("=SUM(B{r1}:{letra_ultimo_dato}{r1})"),
            st.total,
            &fmt_tot_num,
        )?;
    }

    let fila_tot_emp = fila_ini_emp + res.empresas_resumen.len() as u32;
    ws.write_string_with_format(fila_tot_emp, 0, "TOTAL", &fmt_tot_lbl)
        .map_err(err_xl)?;
    let mut totales_cols: Vec<usize> = vec![
        res.resumen.en_proceso,
        res.resumen.validadas,
        res.resumen.no_validadas,
        res.resumen.abandonadas,
        res.resumen.suspendidas,
        res.resumen.sin_estado,
        res.resumen.activas,
        res.resumen.pendientes,
        res.resumen.no_aplica,
        res.resumen.rechazadas,
        res.resumen.canceladas,
    ];
    if hay_otras {
        totales_cols.push(res.resumen.otras);
    }
    totales_cols.push(res.resumen.total);

    for (idx, val) in totales_cols.iter().enumerate() {
        let col = (idx + 1) as u16;
        let letra = column_number_to_name(col);
        let frm = if res.empresas_resumen.is_empty() {
            "=0".to_string()
        } else {
            format!("=SUM({letra}{}:{letra}{})", fila_ini_emp + 1, fila_tot_emp)
        };
        escribir_formula_entero(ws, fila_tot_emp, col, frm, *val, &fmt_tot_num)?;
    }

    ws.set_landscape();
    ws.set_paper_size(1);
    ws.set_print_fit_to_pages(1, 0);
    ws.set_margins(0.35, 0.35, 0.4, 0.4, 0.2, 0.2);
    Ok(())
}

fn escribir_hoja_por_revisar(
    ws: &mut Worksheet,
    res: &ResultadoSeguimiento,
) -> Result<(), String> {
    let anchos: [f64; 7] = [10.0, 23.0, 28.0, 24.0, 22.0, 24.0, 52.0];
    for (c, w) in anchos.iter().enumerate() {
        ws.set_column_width(c as u16, *w).map_err(err_xl)?;
    }

    let fmt_hdr = Format::new()
        .set_bold()
        .set_font_size(10)
        .set_background_color(Color::RGB(COLOR_ENCABEZADO))
        .set_font_color(Color::RGB(0xFFFFFF))
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin);
    let fmt_txt = Format::new()
        .set_font_size(9.5)
        .set_align(FormatAlign::Left)
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap()
        .set_border(FormatBorder::Thin)
        .set_border_color(Color::RGB(COLOR_BORDE));
    let fmt_int = Format::new()
        .set_font_size(9.5)
        .set_num_format(FORMATO_ENTERO)
        .set_align(FormatAlign::Center)
        .set_align(FormatAlign::VerticalCenter)
        .set_border(FormatBorder::Thin)
        .set_border_color(Color::RGB(COLOR_BORDE));

    let encabezados = [
        "RENGLON",
        "FOLIO",
        "EMPRESA",
        "COLUMNA",
        "LO QUE DICE",
        "LO DE LA APP",
        "MOTIVO",
    ];
    ws.set_row_height(0, 26.0).map_err(err_xl)?;
    for (c, h) in encabezados.iter().enumerate() {
        ws.write_string_with_format(0, c as u16, *h, &fmt_hdr)
            .map_err(err_xl)?;
    }

    if res.por_revisar.is_empty() {
        ws.merge_range(1, 0, 1, 6, "Sin observaciones por revisar.", &fmt_txt)
            .map_err(err_xl)?;
    } else {
        for (i, obs) in res.por_revisar.iter().enumerate() {
            let r = 1 + i as u32;
            ws.write_number_with_format(r, 0, obs.renglon as f64, &fmt_int)
                .map_err(err_xl)?;
            ws.write_string_with_format(r, 1, &obs.folio, &fmt_txt)
                .map_err(err_xl)?;
            ws.write_string_with_format(r, 2, &obs.empresa, &fmt_txt)
                .map_err(err_xl)?;
            ws.write_string_with_format(r, 3, &obs.columna, &fmt_txt)
                .map_err(err_xl)?;
            ws.write_string_with_format(r, 4, &obs.dice_excel, &fmt_txt)
                .map_err(err_xl)?;
            ws.write_string_with_format(r, 5, &obs.dice_app, &fmt_txt)
                .map_err(err_xl)?;
            ws.write_string_with_format(r, 6, &obs.motivo, &fmt_txt)
                .map_err(err_xl)?;
        }
        ws.autofilter(0, 0, res.por_revisar.len() as u32, 6)
            .map_err(err_xl)?;
    }

    ws.set_freeze_panes(1, 0).map_err(err_xl)?;
    ws.set_landscape();
    ws.set_paper_size(1);
    ws.set_print_fit_to_pages(1, 0);
    ws.set_repeat_rows(0, 0).map_err(err_xl)?;
    ws.set_margins(0.3, 0.3, 0.4, 0.4, 0.2, 0.2);
    Ok(())
}

/// Genera un libro `.xlsx` nuevo con las tres hojas: `SEGUIMIENTOS`, `RESUMEN` y `POR REVISAR`.
pub fn escribir_seguimiento(
    ruta: &Path,
    res: &ResultadoSeguimiento,
    hoy: NaiveDate,
) -> Result<(), String> {
    let mut wb = Workbook::new();

    {
        let ws = wb.add_worksheet();
        ws.set_name("SEGUIMIENTOS").map_err(err_xl)?;
        escribir_hoja_seguimientos(ws, res)?;
    }
    {
        let ws = wb.add_worksheet();
        ws.set_name("RESUMEN").map_err(err_xl)?;
        escribir_hoja_resumen(ws, res, hoy)?;
    }
    {
        let ws = wb.add_worksheet();
        ws.set_name("POR REVISAR").map_err(err_xl)?;
        escribir_hoja_por_revisar(ws, res)?;
    }

    wb.save(ruta)
        .map_err(|e| format!("No se pudo guardar el libro Excel de seguimiento: {e}"))
}

// ─── Pruebas unitarias (datos completamente inventados) ──────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn d(a: i32, m: u32, dia: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(a, m, dia).unwrap()
    }

    fn rev_demo(
        folio: &str,
        empresa: &str,
        nombre: &str,
        obras: &[&str],
        fase: &str,
    ) -> RevisionSeguimiento {
        RevisionSeguimiento {
            id: format!("rev-{folio}-{nombre}"),
            cliente: empresa.to_string(),
            nombre: nombre.to_string(),
            folio: folio.to_string(),
            periodo_inicio: Some(d(2025, 1, 10)),
            periodo_fin: Some(d(2025, 6, 30)),
            obras: obras.iter().map(|s| (*s).to_string()).collect(),
            obras_inicio: Some(d(2025, 1, 10)),
            obras_fin: Some(d(2025, 6, 30)),
            monto_obras: Some(Decimal::new(15000050, 2)), // 150,000.50
            fecha_entrega_imss: Some(d(2025, 2, 1)),
            fecha_aprobacion_imss: Some(d(2025, 2, 20)),
            fecha_entrega_revision: Some(d(2025, 4, 15)),
            pidio_prorroga: false,
            fecha_aprobacion_prorroga: None,
            fase: fase.to_string(),
        }
    }

    fn crear_excel_prueba(ruta: &Path, con_hojas_extra_y_glosario: bool) {
        let mut wb = Workbook::new();
        let ws = wb.add_worksheet();
        ws.set_name("SEGUIMIENTOS").unwrap();
        ws.write_string(1, 1, "FIRMA FISCAL ACD").unwrap();
        ws.write_string(2, 1, "CORRECCIONES PATRONALES").unwrap();
        ws.write_string(3, 1, "SEGUIMIENTO OBRAS").unwrap();

        let fmt_f = Format::new().set_num_format("dd/mm/yyyy");
        for (c, h) in ENCABEZADOS.iter().enumerate() {
            // Simula encabezado con variante "ESCRITO RETOMAR CORRECCION"
            let titulo = if c == COL_ESCRITO_RETOMAR {
                "ESCRITO RETOMAR CORRECCION"
            } else {
                *h
            };
            ws.write_string(4, c as u16, titulo).unwrap();
        }
        if con_hojas_extra_y_glosario {
            ws.write_string(4, 29, "GLOSARIO").unwrap();
            ws.write_string(5, 29, "NOTA INTERNA").unwrap();
            ws.write_string(5, 30, "TEXTO DE GLOSARIO QUE NO DEBE LEERSE")
                .unwrap();
        }

        // Fila 6: match por folio con variante sin diagonal; CORP-02 vacío, NOT ACEPTACION con "-"
        // y CONTRATO / NO APLICA que deben conservarse intactos.
        ws.write_number(5, COL_NO as u16, 1.0).unwrap();
        ws.write_string(5, COL_EMPRESA as u16, "CONSTRUCTORA DEMO ALFA")
            .unwrap();
        ws.write_string(5, COL_NOMBRE as u16, "OBRA NORTE 1").unwrap();
        ws.write_string(5, COL_OBRA as u16, "A1234567").unwrap();
        ws.write_string(5, COL_CONTRATO as u16, "CT-DEMO-01").unwrap();
        ws.write_string(5, COL_CONVENIO as u16, "N/A").unwrap();
        ws.write_string(5, COL_FOLIO as u16, "0503/CC/20250180s")
            .unwrap();
        ws.write_datetime_with_format(5, COL_INICIO as u16, &fecha_excel(d(2025, 1, 10)).unwrap(), &fmt_f)
            .unwrap();
        ws.write_string(5, COL_NOT_ACEPTACION as u16, "-").unwrap();
        ws.write_string(5, COL_STATUS as u16, "VALIDADA").unwrap();
        ws.write_string(5, COL_NOTAS as u16, "NO APLICA").unwrap();

        // Fila 7: fila vacía sin EMPRESA, OBRA ni FOLIO (debe ignorarse).
        ws.write_string(6, COL_NOTAS as u16, "renglón huérfano")
            .unwrap();

        // Fila 8: sin folio, con dos obras separadas por «y».
        ws.write_number(7, COL_NO as u16, 2.0).unwrap();
        ws.write_string(7, COL_EMPRESA as u16, "CONSTRUCTORA DEMO BETA")
            .unwrap();
        ws.write_string(7, COL_OBRA as u16, "B2345678 y C3456789")
            .unwrap();
        ws.write_string(7, COL_STATUS as u16, "ACTIVA").unwrap();

        if con_hojas_extra_y_glosario {
            let ws2 = wb.add_worksheet();
            ws2.set_name("SEGUIMIENTOS (2)").unwrap();
            ws2.write_string(0, 0, "Hoja adicional").unwrap();
            let ws3 = wb.add_worksheet();
            ws3.set_name("CLIENTE DEMO").unwrap();
            ws3.write_string(0, 0, "Otra hoja").unwrap();
        }

        wb.save(ruta).unwrap();
    }

    #[test]
    fn normalizacion_de_folios_y_formato() {
        assert_eq!(
            normalizar_folio("0503/CCE/2025/0180S").as_deref(),
            Some("0503/CCE/2025/0180")
        );
        assert_eq!(
            normalizar_folio(" 0503 / cc / 2025 / 18 s ").as_deref(),
            Some("0503/CCE/2025/0018")
        );
        assert_eq!(
            normalizar_folio("0503/CCE/20250180s").as_deref(),
            Some("0503/CCE/2025/0180")
        );
        assert_eq!(
            normalizar_folio("0503/CC/20250007").as_deref(),
            Some("0503/CCE/2025/0007")
        );
        assert_eq!(normalizar_folio("-"), None);
        assert_eq!(normalizar_folio("N/A"), None);
        assert_eq!(normalizar_folio("S/F"), None);

        assert!(folio_cumple_formato("0503/CCE/2025/0180s"));
        assert!(folio_cumple_formato("0503/CCE/2025/0180S"));
        assert!(!folio_cumple_formato("0503/CC/2025/0180s"));
        assert!(!folio_cumple_formato("0503/CCE/20250180s"));
        assert!(!folio_cumple_formato("0503/CCE/2025/0180"));
    }

    #[test]
    fn extraccion_de_varias_obras() {
        assert_eq!(
            extraer_obras("A1234567, B2345678 y C3456789"),
            vec!["A1234567", "B2345678", "C3456789"]
        );
        assert_eq!(
            extraer_obras("D1111111 Y E2222222"),
            vec!["D1111111", "E2222222"]
        );
        assert_eq!(
            extraer_obras("F3333333yG4444444"),
            vec!["F3333333", "G4444444"]
        );
        assert!(extraer_obras("AB1234567 X12345").is_empty());
    }

    #[test]
    fn lectura_con_hojas_extra_glosario_y_no_pisa_contenido() {
        let dir = tempdir().unwrap();
        let ruta = dir.path().join("seguimiento_base.xlsx");
        crear_excel_prueba(&ruta, true);

        let leido = leer_seguimiento(&ruta).unwrap();
        assert_eq!(leido.hoja, "SEGUIMIENTOS");
        assert_eq!(leido.hojas_omitidas, vec!["SEGUIMIENTOS (2)", "CLIENTE DEMO"]);
        assert_eq!(leido.filas.len(), 2, "Debe ignorar la fila sin EMPRESA/OBRA/FOLIO");
        assert_eq!(texto_celda(&leido.filas[0][COL_CONVENIO]), "N/A");
        assert_eq!(texto_celda(&leido.filas[0][COL_NOT_ACEPTACION]), "-");
        assert_eq!(texto_celda(&leido.filas[0][COL_NOTAS]), "NO APLICA");

        let rev1 = rev_demo(
            "0503/CCE/2025/0180S",
            "OTRA EMPRESA APP",
            "NOMBRE DISTINTO APP",
            &["A1234567"],
            "FINALIZADA",
        );
        let mut rev2 = rev_demo(
            "0503/CCE/2025/0190S",
            "CONSTRUCTORA DEMO BETA",
            "OBRA DOS",
            &["C3456789"],
            "EN REVISIÓN",
        );
        rev2.pidio_prorroga = true;

        let res = procesar_seguimiento(Some(leido), &[rev1, rev2], d(2025, 6, 1));
        assert_eq!(res.renglones_leidos, 2);
        assert_eq!(res.renglones_agregados, 0);

        // No pisa contenido existente (EMPRESA, CONVENIO="N/A", STATUS="VALIDADA", NOTAS="NO APLICA").
        let f1 = &res.filas[0];
        assert_eq!(texto_celda(&f1.celdas[COL_EMPRESA]), "CONSTRUCTORA DEMO ALFA");
        assert_eq!(texto_celda(&f1.celdas[COL_CONVENIO]), "N/A");
        assert_eq!(texto_celda(&f1.celdas[COL_STATUS]), "VALIDADA");
        assert_eq!(texto_celda(&f1.celdas[COL_NOTAS]), "NO APLICA");
        // Sí llena celdas vacías y «-».
        assert_eq!(fecha_celda(&f1.celdas[COL_NOT_ACEPTACION]), Some(d(2025, 2, 20)));
        assert_eq!(fecha_celda(&f1.celdas[COL_CORP02]), Some(d(2025, 4, 15)));
        assert!(f1.llenadas[COL_NOT_ACEPTACION]);
        assert!(f1.llenadas[COL_CORP02]);

        // Emparejó la fila 2 por obra «C3456789» y marcó CORP-03 faltante por prórroga.
        let f2 = &res.filas[1];
        assert_eq!(texto_celda(&f2.celdas[COL_FOLIO]), "0503/CCE/2025/0190S");
        assert!(f2.llenadas[COL_FOLIO]);
        assert_eq!(f2.celdas[COL_CORP03], Celda::Vacia);
        assert!(res
            .por_revisar
            .iter()
            .any(|o| o.columna == "CORP-03" && o.renglon == f2.renglon_excel));
    }

    #[test]
    fn consulta_lee_revision_y_solo_obras_activas_del_usuario() {
        let mut c = crate::db::local::pruebas::conectar();
        let (cli, rp, rev) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        c.execute("INSERT INTO clientes (id, nombre) VALUES ($1, 'CLIENTE DEMO')", &[&cli]).unwrap();
        c.execute(
            "INSERT INTO registros_patronales (id, id_cliente, registro) VALUES ($1, $2, 'A0000000001')",
            &[&rp, &cli],
        )
        .unwrap();
        c.execute(
            "INSERT INTO revisiones (id, id_registro_patronal, nombre, folio, periodo_inicio, periodo_fin, fecha_entrega_imss, pidio_prorroga)
             VALUES ($1, $2, 'OBRA DEMO', 'S/F', '2025-01-01', '2025-06-30', '2025-07-15', 1)",
            &[&rev, &rp],
        )
        .unwrap();
        for (numero, usuario, activa) in [("A1234567", 1, 1), ("B1234567", 0, 1), ("C1234567", 1, 0)] {
            c.execute(
                "INSERT INTO registros_obras (id, id_revision, id_registro_patronal, numero, fecha_inicio, fecha_fin, monto, creado_usuario, activa)
                 VALUES ($1, $2, $3, $4, '2025-02-01', '2025-05-31', 1500.5, $5, $6)",
                &[&Uuid::now_v7(), &rev, &rp, &numero, &usuario, &activa],
            )
            .unwrap();
        }

        let filas = cargar_revisiones_app(&mut c).unwrap();
        assert_eq!(filas.len(), 1);
        let r = &filas[0];
        assert_eq!((r.cliente.as_str(), r.nombre.as_str(), r.folio.as_str()), ("CLIENTE DEMO", "OBRA DEMO", ""));
        assert_eq!(r.obras, vec!["A1234567"]);
        assert_eq!(r.monto_obras, Some(Decimal::new(150050, 2)));
        assert_eq!(r.inicio_efectivo(), Some(d(2025, 2, 1)));
        assert_eq!(r.fecha_entrega_imss, Some(d(2025, 7, 15)));
        assert!(r.pidio_prorroga);
    }

    /// Con `SEGUIMIENTO_ENTRADA` y `SEGUIMIENTO_SALIDA` procesa un libro propio y comprueba que no se
    /// pierda ni cambie ninguna celda con contenido.
    #[test]
    #[ignore = "requiere SEGUIMIENTO_ENTRADA y SEGUIMIENTO_SALIDA"]
    fn libro_externo_conserva_todo() {
        let entrada = std::env::var("SEGUIMIENTO_ENTRADA").expect("SEGUIMIENTO_ENTRADA");
        let salida = std::env::var("SEGUIMIENTO_SALIDA").expect("SEGUIMIENTO_SALIDA");
        let original = leer_seguimiento(Path::new(&entrada)).unwrap();
        let res = procesar_seguimiento(Some(original.clone()), &[], chrono::Local::now().date_naive());
        escribir_seguimiento(Path::new(&salida), &res, chrono::Local::now().date_naive()).unwrap();
        let nuevo = leer_seguimiento(Path::new(&salida)).unwrap();
        assert_eq!(original.filas.len(), nuevo.filas.len());
        for (i, (a, b)) in original.filas.iter().zip(&nuevo.filas).enumerate() {
            for col in 0..NUM_COLS {
                assert_eq!(texto_celda(&a[col]), texto_celda(&b[col]), "renglón {} columna {}", i + 6, ENCABEZADOS[col]);
            }
        }
        println!("renglones {}; resumen {:?}", nuevo.filas.len(), res.resumen);
        for o in &res.por_revisar {
            println!("{} | {} | {} | {} | {}", o.renglon, o.columna, o.dice_excel, o.dice_app, o.motivo);
        }
    }

    #[test]
    fn folio_del_excel_desconocido_cruza_por_obra_solo_con_revision_sin_folio() {
        let dir = tempdir().unwrap();
        let ruta = dir.path().join("seguimiento_base.xlsx");
        crear_excel_prueba(&ruta, false);
        let obra = {
            let l = leer_seguimiento(&ruta).unwrap();
            extraer_obras(&texto_celda(&l.filas[0].clone()[COL_OBRA])).remove(0)
        };

        // La app tiene la obra, pero todavía sin folio: es la misma revisión, no un renglón nuevo.
        let sin_folio = rev_demo("", "DEMO", "SIN FOLIO", &[&obra], "EN REVISIÓN");
        let res = procesar_seguimiento(Some(leer_seguimiento(&ruta).unwrap()), &[sin_folio], d(2025, 6, 1));
        assert_eq!(res.renglones_agregados, 0);

        // Con otro folio es otra revisión de la misma obra: no se mezclan.
        let otro = rev_demo("0503/CCE/2025/0999S", "DEMO", "OTRO FOLIO", &[&obra], "EN REVISIÓN");
        let res = procesar_seguimiento(Some(leer_seguimiento(&ruta).unwrap()), &[otro], d(2025, 6, 1));
        assert_eq!(res.renglones_agregados, 1);
    }

    #[test]
    fn renglon_nuevo_finalizada_sin_adivinar_y_sin_archivo_base() {
        let mut r_activa = rev_demo(
            "0503/CCE/2025/0201S",
            "DEMO NORTE",
            "SIN CORP01",
            &["Z1000001"],
            "INICIADA",
        );
        r_activa.fecha_entrega_imss = None;

        let r_en_rev = rev_demo(
            "0503/CCE/2025/0202S",
            "DEMO NORTE",
            "CON CORP01",
            &["Z1000002"],
            "EN REVISIÓN",
        );

        let r_fin = rev_demo(
            "0503/CCE/2025/0203S",
            "DEMO SUR",
            "TERMINADA",
            &["Z1000003"],
            "FINALIZADA",
        );

        let res = procesar_seguimiento(None, &[r_activa, r_en_rev, r_fin], d(2025, 6, 1));
        assert_eq!(res.renglones_leidos, 0);
        assert_eq!(res.renglones_agregados, 3);
        assert!(res.filas.iter().all(|f| f.es_nueva));
        assert_eq!(texto_celda(&res.filas[0].celdas[COL_STATUS]), "ACTIVA");
        assert_eq!(texto_celda(&res.filas[1].celdas[COL_STATUS]), "EN REVISION");
        assert_eq!(res.filas[2].celdas[COL_STATUS], Celda::Vacia);

        assert!(res.por_revisar.iter().any(|o| {
            o.columna == "STATUS"
                && o.motivo == "La app dice FINALIZADA; escribe si fue VALIDADA, NO VALIDADA o ABANDONADA"
        }));

        // El resumen cuadra exactamente con el total de renglones.
        assert_eq!(res.resumen.en_proceso, 1);
        assert_eq!(res.resumen.activas, 1);
        assert_eq!(res.resumen.sin_estado, 1);
        assert_eq!(res.resumen.total_correccion_patronal(), 2);
        assert_eq!(res.resumen.total_siroc(), 1);
        assert_eq!(res.resumen.suma_categorias(), res.resumen.total);
        assert_eq!(res.resumen.total, 3);
    }

    #[test]
    fn detecta_cada_fecha_dudosa_y_omite_cancelada() {
        let hoy = d(2025, 6, 1);
        let mut fila = fila_vacia();
        fila[COL_EMPRESA] = Celda::Texto("DEMO VALIDACION".into());
        fila[COL_FOLIO] = Celda::Texto("0503/CCE/2024/0001".into()); // sin 's' y año 2024
        fila[COL_INICIO] = Celda::Fecha(d(2025, 5, 10));
        fila[COL_TERMINACION] = Celda::Fecha(d(2025, 5, 1)); // antes de INICIO (pero futura permitida)
        fila[COL_TENTATIVA_CIERRE] = Celda::Fecha(d(2025, 9, 1)); // futura permitida
        fila[COL_CORP01] = Celda::Fecha(d(2025, 5, 5)); // año distinto a 2024
        fila[COL_NOT_ACEPTACION] = Celda::Fecha(d(2025, 5, 4)); // antes de CORP-01 y año != 2024
        fila[COL_CORP02] = Celda::Fecha(d(2025, 5, 2)); // antes de CORP-01 y NOT ACEPTACION
        fila[COL_NOT_COMPLEMENTARIA] = Celda::Fecha(d(2025, 5, 20));
        fila[COL_COMPLEMENTARIA] = Celda::Fecha(d(2025, 5, 15)); // antes de NOT COMPLEMENTARIA
        fila[COL_OFICIO_CIERRE] = Celda::Fecha(d(2025, 5, 1)); // antes de CORP-02
        fila[COL_MOV_AFIL] = Celda::Fecha(d(2025, 7, 1)); // futura no permitida

        let mut cancelada = fila.clone();
        cancelada[COL_STATUS] = Celda::Texto("CANCELADA".into());

        let leido = LibroLeido {
            renglones_descartados: Vec::new(),
            columnas_no_copiadas: Vec::new(),
            hoja: "SEGUIMIENTOS".into(),
            hojas_omitidas: Vec::new(),
            tiene_comentarios: false,
            filas: vec![fila, cancelada],
        };

        let res = procesar_seguimiento(Some(leido), &[], hoy);
        let motivos_f1: Vec<&str> = res
            .por_revisar
            .iter()
            .filter(|o| o.renglon == 6)
            .map(|o| o.motivo.as_str())
            .collect();

        assert!(motivos_f1.iter().any(|m| m.contains("TERMINACION es anterior a INICIO")));
        assert!(motivos_f1.iter().any(|m| m.contains("CORP-02 es anterior a CORP-01")));
        assert!(motivos_f1.iter().any(|m| m.contains("CORP-02 es anterior a NOT ACEPTACION")));
        assert!(motivos_f1.iter().any(|m| m.contains("NOT ACEPTACION es anterior a CORP-01")));
        assert!(motivos_f1.iter().any(|m| m.contains("COMPLEMENTARIA es anterior a NOT COMPLEMENTARIA")));
        assert!(motivos_f1.iter().any(|m| m.contains("cierre es anterior a CORP-02")));
        assert!(motivos_f1.iter().any(|m| m.contains("Fecha futura respecto a hoy")));
        assert!(motivos_f1.iter().any(|m| m.contains("año del folio es distinto del año de CORP-01")));
        assert!(motivos_f1.iter().any(|m| m.contains("año del folio es distinto del año de NOT ACEPTACION")));
        assert!(motivos_f1.iter().any(|m| m.contains("no cumple el formato NNNN/CCE/AAAA/NNNNs")));

        // TENTATIVA CIERRE futura no debe marcarse.
        assert!(!res
            .por_revisar
            .iter()
            .any(|o| o.renglon == 6 && o.columna == "TENTATIVA CIERRE"));
        // Renglón CANCELADA se omite por completo de fechas dudosas/folio.
        assert!(!res.por_revisar.iter().any(|o| o.renglon == 7));
    }

    #[test]
    fn marca_notificacion_complementaria_anterior_a_corp02() {
        let mut fila = fila_vacia();
        fila[COL_EMPRESA] = Celda::Texto("DEMO VALIDACION".into());
        fila[COL_CORP02] = Celda::Fecha(d(2026, 1, 2));
        fila[COL_NOT_COMPLEMENTARIA] = Celda::Fecha(d(2025, 1, 29)); // el año debía ser 2026
        fila[COL_COMPLEMENTARIA] = Celda::Fecha(d(2026, 2, 10));
        let leido = LibroLeido { filas: vec![fila], ..Default::default() };
        let res = procesar_seguimiento(Some(leido), &[], d(2026, 3, 1));
        let motivos: Vec<&str> = res.por_revisar.iter().map(|o| o.motivo.as_str()).collect();
        assert_eq!(motivos, ["NOT COMPLEMENTARIA es anterior a CORP-02."]);
    }

    #[test]
    fn ida_y_vuelta_y_resumen_cuadra_con_formulas() {
        let dir = tempdir().unwrap();
        let ruta_out = dir.path().join("salida_seguimiento.xlsx");
        let hoy = d(2025, 6, 1);

        let r1 = rev_demo("0503/CCE/2025/0011S", "EMPRESA A", "OBRA 1", &["A1111111"], "INICIADA");
        let r2 = rev_demo("0503/CCE/2025/0012S", "EMPRESA B", "OBRA 2", &["B2222222"], "FINALIZADA");
        let res = procesar_seguimiento(None, &[r1, r2], hoy);
        escribir_seguimiento(&ruta_out, &res, hoy).unwrap();

        // Leer lo generado devuelve los mismos renglones.
        let releido = leer_seguimiento(&ruta_out).unwrap();
        assert_eq!(releido.filas.len(), res.filas.len());
        for (orig, rel) in res.filas.iter().zip(releido.filas.iter()) {
            assert_eq!(texto_celda(&orig.celdas[COL_EMPRESA]), texto_celda(&rel[COL_EMPRESA]));
            assert_eq!(texto_celda(&orig.celdas[COL_FOLIO]), texto_celda(&rel[COL_FOLIO]));
            assert_eq!(texto_celda(&orig.celdas[COL_STATUS]), texto_celda(&rel[COL_STATUS]));
            assert_eq!(fecha_celda(&orig.celdas[COL_CORP01]), fecha_celda(&rel[COL_CORP01]));
            assert_eq!(decimal_celda(&orig.celdas[COL_MONTO]), decimal_celda(&rel[COL_MONTO]));
        }

        // Verificar fórmulas vivas y caché en RESUMEN (dos tablas: CORRECCIÓN PATRONAL y SIROC).
        let mut wb = open_workbook_auto(&ruta_out).unwrap();
        let frm = wb.worksheet_formula("RESUMEN").unwrap();
        let vals = wb.worksheet_range("RESUMEN").unwrap();
        let f_en_proc = frm.get_value((5, 1)).cloned().unwrap_or_default();
        assert!(f_en_proc.contains("COUNTIF"), "Se esperaba COUNTIF en RESUMEN!B6: {f_en_proc}");
        let f_activas = frm.get_value((15, 1)).cloned().unwrap_or_default();
        assert!(f_activas.contains("COUNTIF"), "Se esperaba COUNTIF en RESUMEN!B16: {f_activas}");
        let leer_entero = |r: u32, c: u32| -> usize {
            match vals.get_value((r, c)) {
                Some(Data::Float(v)) => *v as usize,
                Some(Data::Int(v)) => *v as usize,
                otro => panic!("Se esperaba entero en RESUMEN!({r},{c}), se obtuvo {otro:?}"),
            }
        };
        // Una EN REVISION y una sin estado (FINALIZADA sin decir cómo terminó); ninguna de SIROC.
        assert_eq!(leer_entero(11, 1), 2, "TOTAL CORRECCIÓN PATRONAL en B12");
        assert_eq!(leer_entero(20, 1), 0, "TOTAL SIROC en B21");
        assert_eq!(leer_entero(22, 1), res.filas.len(), "TOTAL GENERAL en B23");
    }

    /// Lee el color RGB de relleno sólido de una celda (p. ej. "O6") en la hoja 1 de un `.xlsx`.
    fn color_relleno_celda_hoja1(ruta: &Path, ref_celda: &str) -> Option<String> {
        use std::io::Read;

        let archivo = std::fs::File::open(ruta).unwrap();
        let mut zip = zip::ZipArchive::new(archivo).unwrap();

        let mut styles_xml = String::new();
        zip.by_name("xl/styles.xml")
            .unwrap()
            .read_to_string(&mut styles_xml)
            .unwrap();
        let styles_doc = roxmltree::Document::parse(&styles_xml).unwrap();

        let fills: Vec<Option<String>> = styles_doc
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "fills")
            .map(|fills_node| {
                fills_node
                    .children()
                    .filter(|n| n.is_element() && n.tag_name().name() == "fill")
                    .map(|fill_node| {
                        let pf = fill_node
                            .children()
                            .find(|n| n.is_element() && n.tag_name().name() == "patternFill")?;
                        if pf.attribute("patternType") != Some("solid") {
                            return None;
                        }
                        let fg = pf
                            .children()
                            .find(|n| n.is_element() && n.tag_name().name() == "fgColor")?;
                        fg.attribute("rgb").map(|s| s.to_ascii_uppercase())
                    })
                    .collect()
            })
            .unwrap_or_default();

        let xfs_fill_id: Vec<usize> = styles_doc
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "cellXfs")
            .map(|xfs_node| {
                xfs_node
                    .children()
                    .filter(|n| n.is_element() && n.tag_name().name() == "xf")
                    .map(|xf| {
                        xf.attribute("fillId")
                            .and_then(|v| v.parse::<usize>().ok())
                            .unwrap_or(0)
                    })
                    .collect()
            })
            .unwrap_or_default();

        let mut sheet_xml = String::new();
        zip.by_name("xl/worksheets/sheet1.xml")
            .unwrap()
            .read_to_string(&mut sheet_xml)
            .unwrap();
        let sheet_doc = roxmltree::Document::parse(&sheet_xml).unwrap();
        let cell = sheet_doc
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "c" && n.attribute("r") == Some(ref_celda))
            .unwrap_or_else(|| panic!("No se encontró la celda {ref_celda} en sheet1.xml"));
        let style_idx = cell
            .attribute("s")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(0);
        let fill_id = *xfs_fill_id.get(style_idx)?;
        fills.get(fill_id).cloned().flatten()
    }

    fn es_color(actual: &Option<String>, hex6: &str) -> bool {
        actual
            .as_deref()
            .is_some_and(|rgb| rgb.ends_with(&hex6.to_ascii_uppercase()))
    }

    #[test]
    fn resumen_dos_tablas_cuadra_y_empresa_con_mismas_columnas() {
        let dir = tempdir().unwrap();
        let ruta_out = dir.path().join("resumen_dos_tablas.xlsx");
        let hoy = d(2025, 6, 1);

        let estados = [
            ("EMPRESA DEMO UNO", "EN REVISION"),
            ("EMPRESA DEMO UNO", "RETOMADA"),
            ("EMPRESA DEMO UNO", "VALIDADA"),
            ("EMPRESA DEMO UNO", "NO VALIDADA"),
            ("EMPRESA DEMO UNO", "ABANDONADA"),
            ("EMPRESA DEMO UNO", "SUSPENDIDA POR EL CLIENTE"),
            ("EMPRESA DEMO DOS", "SUSPENDIDA"),
            ("EMPRESA DEMO DOS", "suspendido"),
            ("EMPRESA DEMO DOS", "SUSPENDIDA X CLIENTE"),
            ("EMPRESA DEMO DOS", ""),
            ("EMPRESA DEMO DOS", "-"),
            ("EMPRESA DEMO DOS", "ACTIVA"),
            ("EMPRESA DEMO DOS", "PENDIENTE"),
            ("EMPRESA DEMO UNO", "NO APLICA"),
            ("EMPRESA DEMO DOS", "N/A"),
            ("EMPRESA DEMO UNO", "RECHAZADA"),
            ("EMPRESA DEMO DOS", "CANCELADA"),
        ];

        let filas: Vec<[Celda; NUM_COLS]> = estados
            .iter()
            .enumerate()
            .map(|(i, (emp, st))| {
                let mut f = fila_vacia();
                f[COL_NO] = Celda::Numero(Decimal::from((i + 1) as i64));
                f[COL_EMPRESA] = Celda::Texto((*emp).to_string());
                f[COL_STATUS] = if st.is_empty() {
                    Celda::Vacia
                } else {
                    Celda::Texto((*st).to_string())
                };
                f
            })
            .collect();

        let leido = LibroLeido {
            hoja: "SEGUIMIENTOS".into(),
            filas,
            ..Default::default()
        };
        let res = procesar_seguimiento(Some(leido), &[], hoy);

        assert_eq!(res.resumen.en_proceso, 2);
        assert_eq!(res.resumen.validadas, 1);
        assert_eq!(res.resumen.no_validadas, 1);
        assert_eq!(res.resumen.abandonadas, 1);
        assert_eq!(res.resumen.suspendidas, 4);
        assert_eq!(res.resumen.sin_estado, 2);
        assert_eq!(res.resumen.total_correccion_patronal(), 11);

        assert_eq!(res.resumen.activas, 1);
        assert_eq!(res.resumen.pendientes, 1);
        assert_eq!(res.resumen.no_aplica, 2);
        assert_eq!(res.resumen.rechazadas, 1);
        assert_eq!(res.resumen.canceladas, 1);
        assert_eq!(res.resumen.total_siroc(), 6);

        assert_eq!(res.resumen.otras, 0);
        assert_eq!(res.resumen.total, 17);
        assert_eq!(
            res.resumen.total_correccion_patronal() + res.resumen.total_siroc(),
            res.resumen.total
        );
        assert_eq!(res.resumen.suma_categorias(), res.resumen.total);

        let lineas = res.lineas_resumen_ui().join("\n");
        assert!(lineas.contains("Corrección patronal (11)"));
        assert!(lineas.contains("Suspendidas por el cliente: 4"));
        assert!(lineas.contains("SIROC (6)"));
        assert!(lineas.contains("Canceladas: 1"));

        escribir_seguimiento(&ruta_out, &res, hoy).unwrap();
        let mut wb = open_workbook_auto(&ruta_out).unwrap();
        let frm = wb.worksheet_formula("RESUMEN").unwrap();
        let vals = wb.worksheet_range("RESUMEN").unwrap();

        let leer_entero = |r: u32, c: u32| -> usize {
            match vals.get_value((r, c)) {
                Some(Data::Float(v)) => *v as usize,
                Some(Data::Int(v)) => *v as usize,
                otro => panic!("Se esperaba entero en RESUMEN!({r},{c}), se obtuvo {otro:?}"),
            }
        };

        for r in [5u32, 6, 7, 8, 9, 15, 16, 17, 18, 19] {
            let f = frm.get_value((r, 1)).cloned().unwrap_or_default();
            assert!(f.contains("COUNTIF"), "Falta COUNTIF en ({r},1): {f}");
        }
        assert!(frm.get_value((10, 1)).cloned().unwrap_or_default().contains("COUNTBLANK"));
        assert_eq!(frm.get_value((11, 1)).cloned().unwrap_or_default(), "SUM(B6:B11)");
        assert_eq!(frm.get_value((20, 1)).cloned().unwrap_or_default(), "SUM(B16:B20)");
        assert_eq!(frm.get_value((22, 1)).cloned().unwrap_or_default(), "B12+B21");

        assert_eq!(leer_entero(9, 1), 4, "SUSPENDIDAS POR EL CLIENTE");
        assert_eq!(leer_entero(11, 1), 11, "TOTAL CORRECCIÓN PATRONAL");
        assert_eq!(leer_entero(19, 1), 1, "CANCELADAS en SIROC");
        assert_eq!(leer_entero(20, 1), 6, "TOTAL SIROC");
        assert_eq!(leer_entero(22, 1), 17, "TOTAL GENERAL");

        // Encabezados y total de tabla por empresa (fila 27 = índice 26; 2 empresas -> total en índice 29)
        let hdr_emp: Vec<String> = (0..13u32)
            .map(|c| vals.get_value((26, c)).map(|d| d.to_string()).unwrap_or_default())
            .collect();
        assert_eq!(
            hdr_emp,
            vec![
                "EMPRESA",
                "EN PROCESO",
                "VALIDADAS",
                "NO VALIDADAS",
                "ABANDONADAS",
                "SUSPENDIDAS POR EL CLIENTE",
                "SIN ESTADO",
                "ACTIVAS",
                "PENDIENTES",
                "NO APLICA",
                "RECHAZADAS",
                "CANCELADAS",
                "TOTAL",
            ]
        );
        assert_eq!(leer_entero(29, 5), 4, "Total empresa SUSPENDIDAS");
        assert_eq!(leer_entero(29, 11), 1, "Total empresa CANCELADAS");
        assert_eq!(leer_entero(29, 12), 17, "Total empresa GENERAL");
    }

    #[test]
    fn suspendida_no_genera_avisos_de_plazos_ni_cambia_estado() {
        let hoy = d(2026, 12, 1);
        let variantes = [
            "SUSPENDIDA POR EL CLIENTE",
            "SUSPENDIDA",
            "SUSPENDIDO",
            "SUSPENDIDA X CLIENTE",
        ];
        let filas: Vec<[Celda; NUM_COLS]> = variantes
            .iter()
            .enumerate()
            .map(|(i, st)| {
                let mut f = fila_vacia();
                f[COL_EMPRESA] = Celda::Texto("DEMO SUSP".into());
                f[COL_FOLIO] = Celda::Texto(format!("0503/CCE/2025/070{i}S"));
                f[COL_COMPLEMENTARIA] = Celda::Fecha(d(2025, 1, 10)); // > 120 días hábiles
                f[COL_NO_VALIDACION] = Celda::Fecha(d(2026, 10, 15)); // dentro de ventana 60d
                f[COL_ESCRITO_RETOMAR] = Celda::Fecha(d(2026, 10, 20)); // no debe sugerir cambio de estado
                f[COL_STATUS] = Celda::Texto((*st).to_string());
                f
            })
            .collect();

        let rev = rev_demo("0503/CCE/2025/0700S", "DEMO SUSP", "OBRA S", &["S1234567"], "EN REVISIÓN");
        let leido = LibroLeido { filas, ..Default::default() };
        let res = procesar_seguimiento(Some(leido), &[rev], hoy);

        assert_eq!(res.resumen.suspendidas, 4);
        for (i, st) in variantes.iter().enumerate() {
            assert_eq!(texto_celda(&res.filas[i].celdas[COL_STATUS]), *st);
        }
        assert!(
            !res.por_revisar.iter().any(|o| {
                o.motivo.contains("120 días hábiles")
                    || o.motivo.contains("60 días naturales")
                    || o.motivo.contains("debería ser EN REVISION")
            }),
            "No debe emitir avisos de plazos ni sugerencias de estado para SUSPENDIDA: {:?}",
            res.por_revisar
        );
    }

    #[test]
    fn nuevas_comprobaciones_fechas_dudosas_y_textos_mal_escritos() {
        let hoy = d(2026, 12, 1);
        let mut f = fila_vacia();
        f[COL_EMPRESA] = Celda::Texto("DEMO FECHAS".into());
        f[COL_FOLIO] = Celda::Texto("0503/CCE/2025/0800S".into());
        f[COL_CORP01] = Celda::Fecha(d(2025, 5, 10));
        f[COL_NOT_ACEPTACION] = Celda::Fecha(d(2025, 5, 20));
        f[COL_CORP03] = Celda::Fecha(d(2025, 5, 15)); // antes de NOT ACEPTACION
        f[COL_MOV_AFIL] = Celda::Fecha(d(2025, 5, 1)); // antes de CORP-01
        f[COL_COMPLEMENTARIA] = Celda::Fecha(d(2025, 8, 10));
        f[COL_OFICIO_CIERRE] = Celda::Fecha(d(2025, 8, 1)); // antes de COMPLEMENTARIA
        f[COL_NO_VALIDACION] = Celda::Fecha(d(2025, 4, 20)); // antes de CORP-01
        f[COL_ESCRITO_RETOMAR] = Celda::Fecha(d(2025, 4, 10)); // antes de NO VALIDACION
        f[COL_STATUS] = Celda::Texto("EN REVISION".into());

        // Textos que parecen fecha mal escrita vs marcadores válidos.
        let mut f2 = fila_vacia();
        f2[COL_EMPRESA] = Celda::Texto("DEMO TEXTOS".into());
        f2[COL_INICIO] = Celda::Texto("31/02/2026".into());
        f2[COL_TERMINACION] = Celda::Texto("15/13/2025".into());
        f2[COL_CORP01] = Celda::Texto("2026-5".into());
        f2[COL_CORP03] = Celda::Texto("NA".into());
        f2[COL_MOV_AFIL] = Celda::Texto("-".into());
        f2[COL_COMPLEMENTARIA] = Celda::Texto("PENDIENTE".into());
        f2[COL_NOT_COMPLEMENTARIA] = Celda::Texto("N/A".into());
        f2[COL_OFICIO_CIERRE] = Celda::Texto("EN TRAMITE".into());

        let leido = LibroLeido {
            filas: vec![f, f2],
            ..Default::default()
        };
        let res = procesar_seguimiento(Some(leido), &[], hoy);

        let motivos_1: Vec<&str> = res
            .por_revisar
            .iter()
            .filter(|o| o.renglon == 6)
            .map(|o| o.motivo.as_str())
            .collect();
        assert!(motivos_1.iter().any(|m| m.contains("MOV AFIL es anterior a CORP-01")));
        assert!(motivos_1.iter().any(|m| m.contains("CORP-03 es anterior a NOT ACEPTACION")));
        assert!(motivos_1.iter().any(|m| m.contains("NO VALIDACION es anterior a CORP-01")));
        assert!(motivos_1.iter().any(|m| m.contains("ESCRITO RETOMAR es anterior a NO VALIDACION")));
        assert!(motivos_1.iter().any(|m| m.contains("cierre es anterior a COMPLEMENTARIA")));

        assert!(res.filas[0].dudosas[COL_MOV_AFIL]);
        assert!(res.filas[0].dudosas[COL_CORP03]);
        assert!(res.filas[0].dudosas[COL_NO_VALIDACION]);
        assert!(res.filas[0].dudosas[COL_ESCRITO_RETOMAR]);
        assert!(res.filas[0].dudosas[COL_OFICIO_CIERRE]);
        assert!(!res.filas[0].dudosas[COL_CORP01]);

        assert!(res.filas[1].dudosas[COL_INICIO]);
        assert!(res.filas[1].dudosas[COL_TERMINACION]);
        assert!(res.filas[1].dudosas[COL_CORP01]);
        assert!(!res.filas[1].dudosas[COL_CORP03]);
        assert!(!res.filas[1].dudosas[COL_MOV_AFIL]);
        assert!(!res.filas[1].dudosas[COL_COMPLEMENTARIA]);
        assert!(!res.filas[1].dudosas[COL_NOT_COMPLEMENTARIA]);
        assert!(!res.filas[1].dudosas[COL_OFICIO_CIERRE]);
    }

    #[test]
    fn color_ambar_en_celda_correcta_y_gana_a_azul() {
        let dir = tempdir().unwrap();
        let ruta_out = dir.path().join("colores_seguimiento.xlsx");
        let hoy = d(2025, 6, 1);

        let mut f = fila_vacia();
        f[COL_NO] = Celda::Numero(Decimal::from(1));
        f[COL_EMPRESA] = Celda::Texto("DEMO COLOR".into());
        f[COL_FOLIO] = Celda::Texto("0503/CCE/2025/0500S".into());
        f[COL_CORP01] = Celda::Fecha(d(2025, 5, 10));
        // NOT ACEPTACION vacío: la app la llenará con 2025-05-05 (< CORP-01) -> ámbar gana a azul.
        // CORP-02 vacío: la app la llenará con 2025-05-20 (válida) -> azul.
        f[COL_MOV_AFIL] = Celda::Fecha(d(2025, 5, 1)); // < CORP-01 -> ámbar.
        f[COL_COMPLEMENTARIA] = Celda::Texto("31/02/2026".into()); // fecha mala -> ámbar.
        f[COL_STATUS] = Celda::Texto("EN REVISION".into());

        let rev_match = RevisionSeguimiento {
            id: "rev-color-1".into(),
            cliente: "DEMO COLOR".into(),
            nombre: "OBRA COLOR".into(),
            folio: "0503/CCE/2025/0500S".into(),
            obras: vec!["D5000001".into()],
            obras_inicio: Some(d(2025, 1, 10)),
            obras_fin: Some(d(2025, 6, 30)),
            fecha_entrega_imss: Some(d(2025, 5, 10)),
            fecha_aprobacion_imss: Some(d(2025, 5, 5)),
            fecha_entrega_revision: Some(d(2025, 5, 20)),
            fase: "EN REVISIÓN".into(),
            ..Default::default()
        };
        let rev_nueva = RevisionSeguimiento {
            id: "rev-color-2".into(),
            cliente: "DEMO COLOR".into(),
            nombre: "OBRA NUEVA".into(),
            folio: "0503/CCE/2025/0501S".into(),
            obras: vec!["D5000002".into()],
            obras_inicio: Some(d(2025, 1, 10)),
            obras_fin: Some(d(2025, 6, 30)),
            fecha_entrega_imss: Some(d(2025, 5, 12)),
            fecha_aprobacion_imss: Some(d(2025, 5, 18)),
            fecha_entrega_revision: Some(d(2025, 5, 25)),
            fase: "EN REVISIÓN".into(),
            ..Default::default()
        };

        let leido = LibroLeido {
            hoja: "SEGUIMIENTOS".into(),
            filas: vec![f],
            ..Default::default()
        };
        let res = procesar_seguimiento(Some(leido), &[rev_match, rev_nueva], hoy);
        assert!(res.filas[0].llenadas[COL_NOT_ACEPTACION]);
        assert!(res.filas[0].dudosas[COL_NOT_ACEPTACION]);
        assert!(res.filas[0].llenadas[COL_CORP02]);
        assert!(!res.filas[0].dudosas[COL_CORP02]);

        escribir_seguimiento(&ruta_out, &res, hoy).unwrap();

        let ref_celda = |col: usize, row_1: u32| {
            format!("{}{}", column_number_to_name(col as u16), row_1)
        };
        let c_corp01 = color_relleno_celda_hoja1(&ruta_out, &ref_celda(COL_CORP01, 6));
        let c_not_acep = color_relleno_celda_hoja1(&ruta_out, &ref_celda(COL_NOT_ACEPTACION, 6));
        let c_corp02 = color_relleno_celda_hoja1(&ruta_out, &ref_celda(COL_CORP02, 6));
        let c_mov_afil = color_relleno_celda_hoja1(&ruta_out, &ref_celda(COL_MOV_AFIL, 6));
        let c_comp = color_relleno_celda_hoja1(&ruta_out, &ref_celda(COL_COMPLEMENTARIA, 6));
        let c_nueva = color_relleno_celda_hoja1(&ruta_out, &ref_celda(COL_CORP01, 7));

        assert_eq!(c_corp01, None, "CORP-01 normal no debe llevar color");
        assert!(es_color(&c_not_acep, "FEF3C7"), "NOT ACEPTACION debe ser ámbar (gana a azul): {c_not_acep:?}");
        assert!(es_color(&c_corp02, "DBEAFE"), "CORP-02 llenada válida debe ser azul: {c_corp02:?}");
        assert!(es_color(&c_mov_afil, "FEF3C7"), "MOV AFIL dudosa debe ser ámbar: {c_mov_afil:?}");
        assert!(es_color(&c_comp, "FEF3C7"), "COMPLEMENTARIA mal escrita debe ser ámbar: {c_comp:?}");
        assert!(es_color(&c_nueva, "DCFCE7"), "Renglón nuevo debe ser verde: {c_nueva:?}");
    }

    #[test]
    fn sugerencias_retomar_60_dias_y_120_dias_habiles() {
        let f_no_val = d(2026, 1, 1); // límite 60 días naturales = 2026-03-02
        let limite_60 = f_no_val.checked_add_signed(chrono::Duration::days(60)).unwrap();

        let mk_no_val = |folio: &str, retomar: Celda, status: &str| {
            let mut f = fila_vacia();
            f[COL_EMPRESA] = Celda::Texto("DEMO SUG".into());
            f[COL_FOLIO] = Celda::Texto(folio.into());
            f[COL_NO_VALIDACION] = Celda::Fecha(f_no_val);
            f[COL_ESCRITO_RETOMAR] = retomar;
            f[COL_STATUS] = Celda::Texto(status.into());
            f
        };

        // 1. Escrito para retomar con fecha y STATUS = NO VALIDADA -> sugiere EN REVISION sin cambiar estado.
        let r_ret = mk_no_val("0503/CCE/2026/0001S", Celda::Fecha(d(2026, 1, 20)), "NO VALIDADA");
        let r_ret_ok = mk_no_val("0503/CCE/2026/0002S", Celda::Fecha(d(2026, 1, 20)), "EN REVISION");
        let r_ret_fin = mk_no_val("0503/CCE/2026/0003S", Celda::Fecha(d(2026, 1, 20)), "VALIDADA");
        // 2. NO VALIDADA sin escrito para retomar.
        let r_nv = mk_no_val("0503/CCE/2026/0004S", Celda::Vacia, "NO VALIDADA");

        let hoy_en_15 = limite_60 - chrono::Duration::days(15);
        let res_15 = procesar_seguimiento(
            Some(LibroLeido {
                filas: vec![r_ret.clone(), r_ret_ok, r_ret_fin, r_nv.clone()],
                ..Default::default()
            }),
            &[],
            hoy_en_15,
        );
        assert_eq!(texto_celda(&res_15.filas[0].celdas[COL_STATUS]), "NO VALIDADA");
        assert!(res_15.por_revisar.iter().any(|o| {
            o.renglon == 6
                && o.motivo == "Ya se entregó el escrito para retomar: el estado debería ser EN REVISION"
        }));
        assert!(!res_15.por_revisar.iter().any(|o| {
            (o.renglon == 7 || o.renglon == 8) && o.motivo.contains("debería ser EN REVISION")
        }));
        assert!(res_15.por_revisar.iter().any(|o| {
            o.renglon == 9 && o.motivo.contains("60 días naturales") && o.motivo.contains("faltan 15 días")
        }));

        // Ventanas exactas de 60 días naturales: -16 (no), +60 (sí), +61 (no).
        for (hoy, esperado) in [
            (limite_60 - chrono::Duration::days(16), false),
            (limite_60 + chrono::Duration::days(60), true),
            (limite_60 + chrono::Duration::days(61), false),
        ] {
            let r = procesar_seguimiento(
                Some(LibroLeido { filas: vec![r_nv.clone()], ..Default::default() }),
                &[],
                hoy,
            );
            let hay = r.por_revisar.iter().any(|o| o.motivo.contains("60 días naturales"));
            assert_eq!(hay, esperado, "Fallo en ventana 60d para hoy={hoy}");
        }

        // 3. 120 días hábiles desde COMPLEMENTARIA o CORP-02 (respetando días inhábiles).
        let f_base = d(2026, 1, 2);
        let lim_sin_fer = add_business_days(f_base, 120, None);
        let mut inh = HashSet::new();
        inh.insert(d(2026, 1, 5));
        inh.insert(d(2026, 1, 6));
        let lim_con_fer = add_business_days(f_base, 120, Some(&inh));
        assert!(lim_con_fer > lim_sin_fer);

        let mut r_comp = fila_vacia();
        r_comp[COL_EMPRESA] = Celda::Texto("DEMO 120".into());
        r_comp[COL_CORP02] = Celda::Fecha(d(2025, 12, 1));
        r_comp[COL_COMPLEMENTARIA] = Celda::Fecha(f_base);
        r_comp[COL_STATUS] = Celda::Texto("EN REVISION".into());

        let mut r_corp02 = fila_vacia();
        r_corp02[COL_EMPRESA] = Celda::Texto("DEMO 120".into());
        r_corp02[COL_CORP02] = Celda::Fecha(f_base);
        r_corp02[COL_STATUS] = Celda::Texto("EN REVISION".into());

        let mut r_cerrada = r_comp.clone();
        r_cerrada[COL_OFICIO_CIERRE] = Celda::Fecha(d(2026, 4, 1));

        // En lim_con_fer aún no vencen; un día después sí.
        let r_antes = procesar_seguimiento_con_inhabiles(
            Some(LibroLeido {
                filas: vec![r_comp.clone(), r_corp02.clone(), r_cerrada.clone()],
                ..Default::default()
            }),
            &[],
            lim_con_fer,
            Some(&inh),
        );
        assert!(!r_antes.por_revisar.iter().any(|o| o.motivo.contains("120 días hábiles")));

        let r_despues = procesar_seguimiento_con_inhabiles(
            Some(LibroLeido {
                filas: vec![r_comp, r_corp02, r_cerrada],
                ..Default::default()
            }),
            &[],
            lim_con_fer + chrono::Duration::days(1),
            Some(&inh),
        );
        assert!(r_despues.por_revisar.iter().any(|o| {
            o.renglon == 6 && o.columna == "COMPLEMENTARIA" && o.motivo.contains("120 días hábiles")
        }));
        assert!(r_despues.por_revisar.iter().any(|o| {
            o.renglon == 7 && o.columna == "CORP-02" && o.motivo.contains("120 días hábiles")
        }));
        assert!(!r_despues.por_revisar.iter().any(|o| o.renglon == 8 && o.motivo.contains("120 días hábiles")));
    }

    #[test]
    fn ida_y_vuelta_conserva_suspendida_y_texto_fecha_mala() {
        let dir = tempdir().unwrap();
        let ruta_out = dir.path().join("roundtrip_extra.xlsx");
        let hoy = d(2026, 6, 1);

        let mut f = fila_vacia();
        f[COL_NO] = Celda::Numero(Decimal::from(1));
        f[COL_EMPRESA] = Celda::Texto("DEMO RT".into());
        f[COL_FOLIO] = Celda::Texto("0503/CCE/2026/0123S".into());
        f[COL_COMPLEMENTARIA] = Celda::Texto("31/02/2026".into());
        f[COL_STATUS] = Celda::Texto("SUSPENDIDA POR EL CLIENTE".into());

        let res = procesar_seguimiento(
            Some(LibroLeido {
                hoja: "SEGUIMIENTOS".into(),
                filas: vec![f],
                ..Default::default()
            }),
            &[],
            hoy,
        );
        escribir_seguimiento(&ruta_out, &res, hoy).unwrap();

        let rel = leer_seguimiento(&ruta_out).unwrap();
        assert_eq!(rel.filas.len(), 1);
        assert_eq!(texto_celda(&rel.filas[0][COL_COMPLEMENTARIA]), "31/02/2026");
        assert_eq!(texto_celda(&rel.filas[0][COL_STATUS]), "SUSPENDIDA POR EL CLIENTE");
    }

    #[test]
    fn archivo_no_es_de_seguimiento_devuelve_error_claro() {
        let dir = tempdir().unwrap();
        let ruta = dir.path().join("otro_formato.xlsx");
        let mut wb = Workbook::new();
        let ws = wb.add_worksheet();
        ws.set_name("DATOS").unwrap();
        ws.write_string(0, 0, "COLUMNA X").unwrap();
        ws.write_string(0, 1, "COLUMNA Y").unwrap();
        wb.save(&ruta).unwrap();

        let err = leer_seguimiento(&ruta).unwrap_err();
        assert!(
            err.contains("SEGUIMIENTOS") && err.contains("FOLIO"),
            "Error poco claro: {err}"
        );
    }

    #[test]
    fn folio_repetido_avisa_con_primer_renglon_e_ignora_marcadores() {
        let mk_fila = |folio: &str| {
            let mut f = fila_vacia();
            f[COL_EMPRESA] = Celda::Texto("DEMO DUP".into());
            f[COL_FOLIO] = if folio.is_empty() {
                Celda::Vacia
            } else {
                Celda::Texto(folio.into())
            };
            f[COL_STATUS] = Celda::Texto("ACTIVA".into());
            f
        };

        let filas = vec![
            mk_fila("0503/CCE/2025/0100S"), // renglón 6
            mk_fila("0503/CC/2025/0100"),   // renglón 7 -> repetido de 6
            mk_fila(""),                    // renglón 8 -> no cuenta
            mk_fila("NA"),                  // renglón 9 -> no cuenta
            mk_fila("-"),                   // renglón 10 -> no cuenta
            mk_fila("S/N"),                 // renglón 11 -> no cuenta
            mk_fila("S/N"),                 // renglón 12 -> no cuenta
            mk_fila("0503/CCE/2025/0100s"), // renglón 13 -> repetido de 6
        ];
        let res = procesar_seguimiento(
            Some(LibroLeido {
                hoja: "SEGUIMIENTOS".into(),
                filas,
                ..Default::default()
            }),
            &[],
            d(2026, 6, 1),
        );
        assert_eq!(res.filas.len(), 8, "No debe eliminar renglones repetidos");
        let reps: Vec<(u32, &str)> = res
            .por_revisar
            .iter()
            .filter(|o| o.motivo.contains("Folio repetido"))
            .map(|o| (o.renglon, o.motivo.as_str()))
            .collect();
        assert_eq!(reps.len(), 2);
        assert_eq!(reps[0].0, 7);
        assert!(reps[0].1.contains("renglón 6"));
        assert_eq!(reps[1].0, 13);
        assert!(reps[1].1.contains("renglón 6"));
    }

    #[test]
    fn avisa_renglones_descartados_y_columnas_no_copiadas() {
        let dir = tempdir().unwrap();
        let ruta = dir.path().join("extras_y_descartados.xlsx");
        let mut wb = Workbook::new();
        let ws = wb.add_worksheet();
        ws.set_name("SEGUIMIENTOS").unwrap();

        ws.write_string(4, 0, "EMPRESA").unwrap();
        ws.write_string(4, 1, "COLUMNA EXTRA A").unwrap();
        ws.write_string(4, 2, "OBRA").unwrap();
        ws.write_string(4, 3, "FOLIO").unwrap();
        ws.write_string(4, 4, "STATUS").unwrap();
        ws.write_string(4, 5, "COLUMNA EXTRA B").unwrap();
        ws.write_string(4, 6, "NOTAS").unwrap();

        // Renglón 6 (índice 5): válido.
        ws.write_string(5, 0, "DEMO OK").unwrap();
        ws.write_string(5, 4, "ACTIVA").unwrap();

        // 12 renglones (7..=18, índices 6..=17) sin EMPRESA, OBRA ni FOLIO pero con nota.
        for r in 6..18u32 {
            ws.write_string(r, 6, format!("dato suelto {r}")).unwrap();
        }
        wb.save(&ruta).unwrap();

        let leido = leer_seguimiento(&ruta).unwrap();
        assert_eq!(leido.filas.len(), 1);
        assert_eq!(leido.renglones_descartados, (7..=18).collect::<Vec<u32>>());
        assert_eq!(
            leido.columnas_no_copiadas,
            vec!["COLUMNA EXTRA A", "COLUMNA EXTRA B"]
        );

        let res = procesar_seguimiento(Some(leido), &[], d(2026, 6, 1));
        let resumen = res.lineas_resumen_ui().join("\n");
        assert!(resumen.contains("Renglones con datos descartados (sin EMPRESA, OBRA ni FOLIO): 12 (renglones: 7, 8, 9, 10, 11, 12, 13, 14, 15, 16 y 2 más)."), "{resumen}");
        assert!(resumen.contains("Columnas que no se copiaron: COLUMNA EXTRA A, COLUMNA EXTRA B."), "{resumen}");
    }

    #[test]
    fn countifs_empresa_escapa_comodines() {
        assert_eq!(criterio_empresa_excel("(Sin empresa)", 28), "\"\"");
        assert_eq!(criterio_empresa_excel("EMPRESA NORMAL SA", 28), "$A28");
        assert_eq!(
            criterio_empresa_excel("EMPRESA * DEMO? ~1", 28),
            "SUBSTITUTE(SUBSTITUTE(SUBSTITUTE($A28,\"~\",\"~~\"),\"*\",\"~*\"),\"?\",\"~?\")"
        );

        let dir = tempdir().unwrap();
        let ruta = dir.path().join("comodines.xlsx");
        let hoy = d(2026, 6, 1);
        let mut f = fila_vacia();
        f[COL_EMPRESA] = Celda::Texto("DEMO * PRUEBA? ~1".into());
        f[COL_STATUS] = Celda::Texto("ACTIVA".into());
        let res = procesar_seguimiento(
            Some(LibroLeido {
                hoja: "SEGUIMIENTOS".into(),
                filas: vec![f],
                ..Default::default()
            }),
            &[],
            hoy,
        );
        escribir_seguimiento(&ruta, &res, hoy).unwrap();
        let mut wb = open_workbook_auto(&ruta).unwrap();
        let frm = wb.worksheet_formula("RESUMEN").unwrap();
        // Fila 28 (índice 27), columna ACTIVAS (índice 7).
        let f_act = frm.get_value((27, 7)).cloned().unwrap_or_default();
        assert!(
            f_act.contains("SUBSTITUTE(SUBSTITUTE(SUBSTITUTE($A28,\"~\",\"~~\"),\"*\",\"~*\"),\"?\",\"~?\")"),
            "Fórmula sin escape de comodines: {f_act}"
        );
    }
}
