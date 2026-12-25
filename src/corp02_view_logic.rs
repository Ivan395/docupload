//! Lógica de interfaz del modal «Cuotas y CORP-02» (vista de Nóminas).
//!
//! Lee en segundo plano los PDF «RESUMEN DE DIFERENCIAS» del SUA, compara la base por
//! Guarderías contra la base omitida del papel de trabajo (con el SDI recordado),
//! recuerda lo capturado en `sync_estado` (solo local) y exporta Excel y Word.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use chrono::{Datelike, NaiveDate};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use uuid::Uuid;

use crate::corp02::{self, DatosCorp02, Domicilio};
use crate::corp02_escrito;
use crate::corp02_excel;
use crate::cuotas_diferencias::{self, CuotaMes};
use crate::db::corp02_datos::{self, Corp02RegistroGuardado, Corp02RevisionGuardada, DespachoContacto};
use crate::db::entregables::{fetch_reporte_header_y_periodo, formatear_periodo};
use crate::db::nominas_reporte::{
    fetch_nominas_reporte, fetch_percepciones_por_nomina, sync_reportes_nominas_revision,
    AlcanceNominas,
};
use crate::db::prorrateo::decimal_desde_f64;
use crate::db::reporte_liquidaciones::{fetch_reporte_liquidaciones, ReporteFinalHeaderMeta};
use crate::db::DbPool;
use crate::file_dialog::{self, DialogResult, FiltroArchivo};
use crate::form_errors::{self, ErroresFormulario};
use crate::nominas_view_logic::fmt_money;
use crate::operacion_ui::ejecutar_con_avance;
use crate::papel_trabajo::{self, FACTOR_INTEGRACION_MINIMO};
use crate::papel_trabajo_view_logic::{
    parsear_factor_integracion, parsear_sdi_por_persona, parsear_sdi_propuesto,
};
use crate::temporales;
use crate::{AppData, AppLogic, Corp02MesFila, MainWindow};

/// Aviso bajo la base omitida cuando falta el SDI propuesto con el que se calcula.
const NOTA_SIN_SDI: &str = "Captura el SDI propuesto en «Papel de trabajo» para calcularla";
const FILTRO_WORD: (&str, &[&str]) = ("Documento de Word (*.docx)", &["docx"]);
const FILTROS_PDF: [FiltroArchivo<'static>; 1] = [FiltroArchivo {
    nombre: "Archivos PDF (*.pdf)",
    extensiones: &["pdf"],
}];

#[derive(Clone, Debug, Default)]
struct ObraUbicacion {
    etiqueta: String,
    ubicacion: String,
}

#[derive(Default)]
struct Corp02SessionState {
    id_revision: Option<Uuid>,
    id_registro_patronal: Option<Uuid>,
    id_cliente: Option<Uuid>,
    meta: ReporteFinalHeaderMeta,
    periodo: Option<(NaiveDate, NaiveDate)>,
    curp: String,
    fiscal_propuesto: Domicilio,
    centro_propuesto: Domicilio,
    obras: Vec<ObraUbicacion>,
    cuotas: Vec<CuotaMes>,
    omitidos: Vec<(String, String)>,
    trabajadores_auto: u32,
    base_omitida: Option<f64>,
    sdi_nota: String,
    despacho_contacto: DespachoContacto,
}

struct DatosAperturaDb {
    id_revision: Uuid,
    id_registro_patronal: Option<Uuid>,
    id_cliente: Option<Uuid>,
    tiene_membrete: bool,
    meta: ReporteFinalHeaderMeta,
    periodo: Option<(NaiveDate, NaiveDate)>,
    curp: String,
    rp_domicilio: String,
    rp_cp: String,
    rp_entidad: String,
    obras: Vec<ObraUbicacion>,
    trabajadores_auto: u32,
    base_omitida: Option<f64>,
    sdi_nota: String,
    reg_guardado: Option<Corp02RegistroGuardado>,
    rev_guardado: Option<Corp02RevisionGuardada>,
    despacho_guardado: Option<DespachoContacto>,
    otros_registros: Vec<Corp02RegistroGuardado>,
}

pub(crate) fn propuesta_fiscal(rp_domicilio: &str, rp_cp: &str, rp_entidad: &str) -> Domicilio {
    corp02::partir_domicilio(rp_domicilio, rp_cp, "", rp_entidad)
}

pub(crate) fn propuesta_centro(primera_obra_ubicacion: &str) -> Domicilio {
    if !primera_obra_ubicacion.trim().is_empty() {
        corp02::partir_domicilio(primera_obra_ubicacion, "", "", "")
    } else {
        Domicilio::default()
    }
}

pub(crate) fn domicilio_si_difiere(actual: &Domicilio, propuesta: &Domicilio) -> Domicilio {
    let eq = |a: &str, b: &str| a.trim().to_uppercase() == b.trim().to_uppercase();
    if eq(&actual.calle, &propuesta.calle)
        && eq(&actual.num_ext, &propuesta.num_ext)
        && eq(&actual.num_int, &propuesta.num_int)
        && eq(&actual.colonia, &propuesta.colonia)
        && eq(&actual.municipio, &propuesta.municipio)
        && eq(&actual.localidad, &propuesta.localidad)
        && eq(&actual.entidad, &propuesta.entidad)
        && eq(&actual.cp, &propuesta.cp)
    {
        Domicilio::default()
    } else {
        actual.clone()
    }
}

fn fmt_dec(v: Decimal) -> String {
    fmt_money(v.to_f64().unwrap_or(0.0))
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

pub(crate) fn formatear_fecha_dmy(fecha: Option<NaiveDate>) -> String {
    fecha
        .map(|f| format!("{:02}/{:02}/{:04}", f.day(), f.month(), f.year()))
        .unwrap_or_default()
}

pub(crate) fn parsear_fecha_dmy(texto: &str) -> Option<NaiveDate> {
    let t = texto.trim();
    if t.is_empty() {
        return None;
    }
    NaiveDate::parse_from_str(t, "%d/%m/%Y")
        .ok()
        .or_else(|| NaiveDate::parse_from_str(t, "%Y-%m-%d").ok())
}

pub(crate) fn limpiar_folio_archivo(folio: &str) -> String {
    let limpio: String = folio
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let recortado = limpio.trim_matches('_');
    if recortado.is_empty() {
        "Revision".to_string()
    } else {
        recortado.to_string()
    }
}

pub(crate) fn construir_subtitulo(meta: &ReporteFinalHeaderMeta) -> String {
    let mut partes = Vec::new();
    if !meta.cliente_nombre.trim().is_empty() {
        partes.push(meta.cliente_nombre.trim());
    }
    if !meta.revision_folio.trim().is_empty() {
        partes.push(meta.revision_folio.trim());
    }
    if !meta.periodo_obra.trim().is_empty() {
        partes.push(meta.periodo_obra.trim());
    }
    partes.join(" · ")
}

/// Construye las filas de la tabla mensual del paso 1 (incluye el renglón TOTAL al final).
fn construir_filas_meses(cuotas: &[CuotaMes]) -> Vec<Corp02MesFila> {
    if cuotas.is_empty() {
        return Vec::new();
    }
    let mut filas: Vec<Corp02MesFila> = cuotas
        .iter()
        .map(|m| {
            let gran = m.imss.total() + m.rcv.total() + m.infonavit.total();
            Corp02MesFila {
                mes: format!("{}-{:02}", nombre_mes_corto(m.mes), m.anio % 100).into(),
                imss_cuotas: fmt_dec(m.imss.cuotas).into(),
                imss_act: fmt_dec(m.imss.actualizacion).into(),
                imss_rec: fmt_dec(m.imss.recargos).into(),
                imss_total: fmt_dec(m.imss.total()).into(),
                rcv_cuotas: fmt_dec(m.rcv.cuotas).into(),
                rcv_act: fmt_dec(m.rcv.actualizacion).into(),
                rcv_rec: fmt_dec(m.rcv.recargos).into(),
                rcv_total: fmt_dec(m.rcv.total()).into(),
                gran_total: fmt_dec(gran).into(),
                es_total: false,
            }
        })
        .collect();

    let tot = cuotas_diferencias::totales(cuotas);
    filas.push(Corp02MesFila {
        mes: "TOTAL".into(),
        imss_cuotas: fmt_dec(tot.imss.cuotas).into(),
        imss_act: fmt_dec(tot.imss.actualizacion).into(),
        imss_rec: fmt_dec(tot.imss.recargos).into(),
        imss_total: fmt_dec(tot.imss.total()).into(),
        rcv_cuotas: fmt_dec(tot.rcv.cuotas).into(),
        rcv_act: fmt_dec(tot.rcv.actualizacion).into(),
        rcv_rec: fmt_dec(tot.rcv.recargos).into(),
        rcv_total: fmt_dec(tot.rcv.total()).into(),
        gran_total: fmt_dec(tot.gran_total).into(),
        es_total: true,
    });
    filas
}

/// Arma los datos iniciales del formulario priorizando lo guardado localmente y cayendo al catálogo.
fn armar_datos_iniciales(
    meta: &ReporteFinalHeaderMeta,
    periodo: Option<(NaiveDate, NaiveDate)>,
    curp: &str,
    rp_domicilio: &str,
    rp_cp: &str,
    rp_entidad: &str,
    primera_obra_ubicacion: &str,
    trabajadores_auto: u32,
    hoy: NaiveDate,
    reg_guardado: Option<&Corp02RegistroGuardado>,
    rev_guardado: Option<&Corp02RevisionGuardada>,
) -> DatosCorp02 {
    let fiscal = match reg_guardado {
        Some(g) if !g.fiscal.calle.trim().is_empty() => g.fiscal.clone(),
        _ => propuesta_fiscal(rp_domicilio, rp_cp, rp_entidad),
    };

    let centro = match rev_guardado {
        Some(g) if !g.centro.calle.trim().is_empty() => g.centro.clone(),
        _ => propuesta_centro(primera_obra_ubicacion),
    };

    let trabajadores = match rev_guardado {
        Some(g) if g.trabajadores > 0 => g.trabajadores,
        _ => trabajadores_auto,
    };

    DatosCorp02 {
        subdelegacion: meta.subdelegacion.trim().to_string(),
        razon_social: meta.cliente_nombre.trim().to_string(),
        folio: meta.revision_folio.trim().to_string(),
        registro: meta.rp_registro.trim().to_string(),
        curp: curp.trim().to_string(),
        rfc: meta.rfc.trim().to_string(),
        fiscal,
        telefono: reg_guardado
            .map(|g| g.telefono.trim().to_string())
            .unwrap_or_default(),
        correo: reg_guardado
            .map(|g| g.correo.trim().to_string())
            .unwrap_or_default(),
        espontanea: rev_guardado.map(|g| g.espontanea).unwrap_or(true),
        periodo_inicio: periodo.map(|(i, _)| i),
        periodo_fin: periodo.map(|(_, f)| f),
        trabajadores,
        centro,
        representante: meta.representante_legal.trim().to_string(),
        lugar: reg_guardado
            .map(|g| g.lugar.trim().to_string())
            .unwrap_or_default(),
        fecha: rev_guardado.and_then(|g| g.fecha).or(Some(hoy)),
    }
}

fn leer_datos_de_ui(win: &MainWindow, st: &Corp02SessionState) -> DatosCorp02 {
    let d = win.global::<AppData>();
    let trabajadores = d
        .get_corp02_trabajadores()
        .trim()
        .parse::<u32>()
        .unwrap_or(0);
    DatosCorp02 {
        subdelegacion: st.meta.subdelegacion.trim().to_string(),
        razon_social: st.meta.cliente_nombre.trim().to_string(),
        folio: st.meta.revision_folio.trim().to_string(),
        registro: st.meta.rp_registro.trim().to_string(),
        curp: st.curp.trim().to_string(),
        rfc: st.meta.rfc.trim().to_string(),
        fiscal: Domicilio {
            calle: d.get_corp02_fiscal_calle().to_string(),
            num_ext: d.get_corp02_fiscal_num_ext().to_string(),
            num_int: d.get_corp02_fiscal_num_int().to_string(),
            colonia: d.get_corp02_fiscal_colonia().to_string(),
            municipio: d.get_corp02_fiscal_municipio().to_string(),
            localidad: d.get_corp02_fiscal_localidad().to_string(),
            entidad: d.get_corp02_fiscal_entidad().to_string(),
            cp: d.get_corp02_fiscal_cp().to_string(),
        },
        telefono: d.get_corp02_telefono().to_string(),
        correo: d.get_corp02_correo().to_string(),
        espontanea: d.get_corp02_espontanea(),
        periodo_inicio: st.periodo.map(|(i, _)| i),
        periodo_fin: st.periodo.map(|(_, f)| f),
        trabajadores,
        centro: Domicilio {
            calle: d.get_corp02_centro_calle().to_string(),
            num_ext: d.get_corp02_centro_num_ext().to_string(),
            num_int: d.get_corp02_centro_num_int().to_string(),
            colonia: d.get_corp02_centro_colonia().to_string(),
            municipio: d.get_corp02_centro_municipio().to_string(),
            localidad: d.get_corp02_centro_localidad().to_string(),
            entidad: d.get_corp02_centro_entidad().to_string(),
            cp: d.get_corp02_centro_cp().to_string(),
        },
        representante: st.meta.representante_legal.trim().to_string(),
        lugar: d.get_corp02_lugar().to_string(),
        fecha: parsear_fecha_dmy(&d.get_corp02_fecha()),
    }
}

/// Forma mínima de un correo: algo antes de una sola «@» y un dominio con punto, sin espacios.
pub(crate) fn correo_valido(texto: &str) -> bool {
    let t = texto.trim();
    let Some((usuario, dominio)) = t.split_once('@') else { return false };
    !usuario.is_empty()
        && !t.contains(char::is_whitespace)
        && !dominio.contains('@')
        && dominio.contains('.')
        && dominio.split('.').all(|parte| !parte.is_empty())
}

/// Código postal obligatorio y de cinco dígitos.
pub(crate) fn exigir_cp(e: &mut ErroresFormulario, campo: &str, valor: &str, etiqueta: &str) {
    let v = valor.trim();
    if e.requerido(campo, valor, etiqueta) && !(v.len() == 5 && v.bytes().all(|b| b.is_ascii_digit())) {
        e.agregar(campo, "El código postal lleva 5 dígitos.");
    }
}

fn validar_campos(datos: &DatosCorp02, trabajadores_txt: &str, fecha_txt: &str, incluir_centro: bool) -> ErroresFormulario {
    let mut e = ErroresFormulario::new();
    e.requerido("corp02_fiscal_calle", &datos.fiscal.calle, "La calle del domicilio fiscal");
    e.requerido("corp02_fiscal_colonia", &datos.fiscal.colonia, "La colonia del domicilio fiscal");
    e.requerido("corp02_fiscal_municipio", &datos.fiscal.municipio, "El municipio del domicilio fiscal");
    e.requerido("corp02_fiscal_entidad", &datos.fiscal.entidad, "La entidad del domicilio fiscal");
    exigir_cp(&mut e, "corp02_fiscal_cp", &datos.fiscal.cp, "El código postal del domicilio fiscal");
    e.requerido("corp02_lugar", &datos.lugar, "El lugar");

    if fecha_txt.trim().is_empty() {
        e.agregar("corp02_fecha", "La fecha es obligatoria.");
    } else if datos.fecha.is_none() {
        e.agregar("corp02_fecha", "Formato de fecha inválido (usa DD/MM/AAAA).");
    }

    if incluir_centro {
        e.requerido("corp02_telefono", &datos.telefono, "El teléfono");
        if e.requerido("corp02_correo", &datos.correo, "El correo electrónico") && !correo_valido(&datos.correo) {
            e.agregar("corp02_correo", "Escribe un correo válido, por ejemplo nombre@empresa.com.");
        }
        match trabajadores_txt.trim().parse::<u32>() {
            Ok(n) if n > 0 => {}
            _ => e.agregar(
                "corp02_trabajadores",
                "Indica un número entero mayor a cero de trabajadores regularizados.",
            ),
        }
        e.requerido("corp02_centro_calle", &datos.centro.calle, "La calle del centro de trabajo");
        e.requerido("corp02_centro_colonia", &datos.centro.colonia, "La colonia del centro de trabajo");
        e.requerido("corp02_centro_municipio", &datos.centro.municipio, "El municipio del centro de trabajo");
        e.requerido("corp02_centro_entidad", &datos.centro.entidad, "La entidad del centro de trabajo");
        exigir_cp(&mut e, "corp02_centro_cp", &datos.centro.cp, "El código postal del centro de trabajo");
    }

    e
}

fn publicar_paso1_ui(win: &MainWindow, st: &Corp02SessionState, reset_omitidos: bool) {
    let d = win.global::<AppData>();
    let filas = construir_filas_meses(&st.cuotas);
    d.set_corp02_meses(ModelRc::new(VecModel::from(filas)));

    let tot = cuotas_diferencias::totales(&st.cuotas);
    d.set_corp02_base_guarderias_str(fmt_dec(tot.base_guarderias).into());

    if let Some(omitida) = st.base_omitida {
        d.set_corp02_base_omitida_str(fmt_money(omitida).into());
        let dif = (tot.base_guarderias - decimal_desde_f64(omitida)).round_dp(2);
        d.set_corp02_diferencia_base_str(fmt_dec(dif).into());
    } else {
        d.set_corp02_base_omitida_str("—".into());
        d.set_corp02_diferencia_base_str("—".into());
    }
    d.set_corp02_sdi_nota(st.sdi_nota.as_str().into());

    let avisos: Vec<SharedString> = cuotas_diferencias::avisos(
        &st.cuotas,
        &st.meta.rfc,
        &st.meta.rp_registro,
        st.periodo,
        st.base_omitida,
    )
    .into_iter()
    .map(Into::into)
    .collect();
    d.set_corp02_avisos(ModelRc::new(VecModel::from(avisos)));

    let omitidos: Vec<SharedString> = st
        .omitidos
        .iter()
        .map(|(arch, mot)| format!("{arch}: {mot}").into())
        .collect();
    d.set_corp02_omitidos(ModelRc::new(VecModel::from(omitidos)));
    if reset_omitidos {
        d.set_corp02_omitidos_expandidos(false);
    }
}

fn publicar_datos_ui(win: &MainWindow, datos: &DatosCorp02, meta: &ReporteFinalHeaderMeta, periodo: Option<(NaiveDate, NaiveDate)>) {
    let d = win.global::<AppData>();
    d.set_corp02_razon_social(datos.razon_social.as_str().into());
    d.set_corp02_folio(datos.folio.as_str().into());
    d.set_corp02_registro(datos.registro.as_str().into());
    d.set_corp02_rfc(datos.rfc.as_str().into());
    d.set_corp02_curp(datos.curp.as_str().into());
    d.set_corp02_subdelegacion(datos.subdelegacion.as_str().into());
    let periodo_txt = if !meta.periodo_obra.trim().is_empty() {
        meta.periodo_obra.trim().to_string()
    } else if let Some((i, f)) = periodo {
        formatear_periodo(Some(i), Some(f))
    } else {
        String::new()
    };
    d.set_corp02_periodo(periodo_txt.into());
    d.set_corp02_representante(datos.representante.as_str().into());

    d.set_corp02_fiscal_calle(datos.fiscal.calle.as_str().into());
    d.set_corp02_fiscal_num_ext(datos.fiscal.num_ext.as_str().into());
    d.set_corp02_fiscal_num_int(datos.fiscal.num_int.as_str().into());
    d.set_corp02_fiscal_colonia(datos.fiscal.colonia.as_str().into());
    d.set_corp02_fiscal_municipio(datos.fiscal.municipio.as_str().into());
    d.set_corp02_fiscal_localidad(datos.fiscal.localidad.as_str().into());
    d.set_corp02_fiscal_entidad(datos.fiscal.entidad.as_str().into());
    d.set_corp02_fiscal_cp(datos.fiscal.cp.as_str().into());

    d.set_corp02_telefono(datos.telefono.as_str().into());
    d.set_corp02_correo(datos.correo.as_str().into());
    d.set_corp02_espontanea(datos.espontanea);
    d.set_corp02_trabajadores(datos.trabajadores.to_string().into());

    d.set_corp02_centro_calle(datos.centro.calle.as_str().into());
    d.set_corp02_centro_num_ext(datos.centro.num_ext.as_str().into());
    d.set_corp02_centro_num_int(datos.centro.num_int.as_str().into());
    d.set_corp02_centro_colonia(datos.centro.colonia.as_str().into());
    d.set_corp02_centro_municipio(datos.centro.municipio.as_str().into());
    d.set_corp02_centro_localidad(datos.centro.localidad.as_str().into());
    d.set_corp02_centro_entidad(datos.centro.entidad.as_str().into());
    d.set_corp02_centro_cp(datos.centro.cp.as_str().into());

    d.set_corp02_lugar(datos.lugar.as_str().into());
    d.set_corp02_fecha(formatear_fecha_dmy(datos.fecha).into());
}

fn recordar_en(
    client: &mut crate::db::local::Client,
    st: &Corp02SessionState,
    datos: &DatosCorp02,
    hoy: NaiveDate,
) {
    if let Some(rp) = st.id_registro_patronal {
        let reg = Corp02RegistroGuardado {
            fiscal: domicilio_si_difiere(&datos.fiscal, &st.fiscal_propuesto),
            telefono: datos.telefono.trim().to_string(),
            correo: datos.correo.trim().to_string(),
            lugar: datos.lugar.trim().to_string(),
        };
        if let Err(e) = corp02_datos::guardar_registro(client, rp, &reg) {
            log::warn!("CORP-02: no se pudo recordar datos del registro patronal: {e}");
        }
    }
    // Si aún no hay contacto del despacho guardado, se recuerda el primero que se capture.
    let capturado = DespachoContacto {
        telefono: datos.telefono.trim().to_string(),
        correo: datos.correo.trim().to_string(),
    };
    if !capturado.esta_vacio() {
        let actual = corp02_datos::leer_despacho_contacto(client).ok().flatten();
        if actual.map(|c| c.esta_vacio()).unwrap_or(true) {
            if let Err(e) = corp02_datos::guardar_despacho_contacto(client, &capturado) {
                log::warn!("CORP-02: no se pudo recordar el contacto del despacho: {e}");
            }
        }
    }
    if let Some(rev) = st.id_revision {
        let guardado = Corp02RevisionGuardada {
            centro: domicilio_si_difiere(&datos.centro, &st.centro_propuesto),
            trabajadores: if datos.trabajadores == st.trabajadores_auto { 0 } else { datos.trabajadores },
            espontanea: datos.espontanea,
            cuotas: st.cuotas.clone(),
            fecha: datos.fecha.filter(|f| *f != hoy),
        };
        if let Err(e) = corp02_datos::guardar_revision(client, rev, &guardado) {
            log::warn!("CORP-02: no se pudo recordar datos de la revisión: {e}");
        }
    }
}

/// Recuerda en este equipo lo capturado. La fecha del día, el conteo automático y los domicilios sin editar no se
/// guardan: se vuelven a proponer al abrir, para que el formato no salga con datos viejos.
fn recordar(pool: &Option<Arc<DbPool>>, st: &Corp02SessionState, datos: &DatosCorp02) {
    let Some(pool) = pool else { return };
    let Ok(mut client) = pool.get() else {
        log::warn!("CORP-02: sin conexión para recordar datos locales.");
        return;
    };
    recordar_en(&mut client, st, datos, chrono::Local::now().date_naive());
}

/// Lee en segundo plano los PDF que entrega `buscar` (con los avisos de la búsqueda) y publica el paso 1. Si ninguno
/// sirve, conserva los meses que ya estaban cargados y muestra por qué se omitieron.
fn leer_y_publicar_pdfs<F>(win: &MainWindow, pool: &Option<Arc<DbPool>>, sess: &Arc<Mutex<Corp02SessionState>>, buscar: F)
where
    F: FnOnce() -> (Vec<PathBuf>, Vec<(String, String)>) + Send + 'static,
{
    let sess_w = sess.clone();
    let pool_w = pool.clone();
    ejecutar_con_avance(
        win,
        "Leyendo diferencias del SUA",
        "Buscando los resúmenes de diferencias en los PDF…",
        move || -> Result<cuotas_diferencias::Lectura, String> {
            let (rutas, avisos) = buscar();
            let mut lectura = cuotas_diferencias::leer_archivos(&rutas);
            lectura.omitidos.extend(avisos);
            Ok(lectura)
        },
        move |win, resultado| match resultado {
            Ok(lectura) => {
                let n = lectura.meses.len();
                let Ok(mut st) = sess_w.lock() else { return };
                st.omitidos = lectura.omitidos;
                if n > 0 {
                    st.cuotas = lectura.meses;
                    // Quita el aviso «Faltan las diferencias pagadas» de un intento anterior.
                    form_errors::limpiar(win);
                    recordar(&pool_w, &st, &leer_datos_de_ui(win, &st));
                }
                publicar_paso1_ui(win, &st, true);
                let mensaje = match n {
                    0 => "No se encontró ningún «Resumen de diferencias» del SUA en lo que elegiste.".to_string(),
                    1 => "Se cargó 1 mes de diferencias.".to_string(),
                    _ => format!("Se cargaron {n} meses de diferencias."),
                };
                crate::show_toast_message(win, &mensaje);
            }
            Err(e) => {
                log::error!("CORP-02: error leyendo PDFs: {e}");
                form_errors::mostrar_error_general(win, "No se pudieron leer los PDF", &e);
            }
        },
    );
}

/// Falta algo que no se corrige en este formato: dice qué y dónde. Devuelve `true` si se puede continuar.
fn catalogo_completo(win: &MainWindow, datos: &DatosCorp02) -> bool {
    let faltan = datos.faltantes_catalogo();
    if faltan.is_empty() {
        return true;
    }
    form_errors::mostrar_error_general(
        win,
        "Faltan datos del cliente o de la revisión",
        &format!("Captura en Clientes, Registros patronales o Revisiones: {}.", faltan.join(", ")),
    );
    false
}

/// Conecta los callbacks del modal «Cuotas y CORP-02».
pub fn wire_corp02_callbacks(main_window: &MainWindow, db_pool: Option<Arc<DbPool>>) {
    let session = Arc::new(Mutex::new(Corp02SessionState::default()));
    let app_logic = main_window.global::<AppLogic>();

    // Abrir modal
    let ui_weak_open = main_window.as_weak();
    let pool_open = db_pool.clone();
    let sess_open = session.clone();
    app_logic.on_corp02_abrir(move || {
        let Some(win) = ui_weak_open.upgrade() else { return };
        let rev_str = win.global::<AppData>().get_selected_revision_id().to_string();
        let Ok(id_rev) = Uuid::parse_str(rev_str.trim()) else {
            crate::show_toast_message(&win, "Selecciona una revisión para abrir Cuotas y CORP-02.");
            return;
        };
        let Some(pool) = pool_open.clone() else {
            crate::show_toast_message(&win, "Sin conexión con la base de datos.");
            return;
        };

        let sess = sess_open.clone();
        ejecutar_con_avance(
            &win,
            "Cargando Cuotas y CORP-02",
            "Consultando datos de la revisión y valores recordados…",
            move || -> Result<DatosAperturaDb, String> {
                let mut client = pool
                    .get()
                    .map_err(|e| format!("Error de conexión a la base de datos: {e}"))?;

                let (meta, periodo) = fetch_reporte_header_y_periodo(&mut client, id_rev)?;

                let fila_cat = client
                    .query_opt(
                        "SELECT r.id_registro_patronal, COALESCE(rp.domicilio, ''), \
                         COALESCE(rp.codigo_postal, ''), COALESCE(rp.entidad, ''), \
                         COALESCE(c.curp, ''), rp.id_cliente \
                         FROM revisiones r \
                         LEFT JOIN registros_patronales rp ON rp.id = r.id_registro_patronal \
                         LEFT JOIN clientes c ON c.id = rp.id_cliente \
                         WHERE r.id = $1",
                        &[&id_rev],
                    )
                    .map_err(|e| crate::db::schema::format_pg_error(&e))?;

                let (id_registro_patronal, rp_domicilio, rp_cp, rp_entidad, curp, id_cliente) = match fila_cat {
                    Some(f) => (
                        f.get::<_, Option<Uuid>>(0),
                        f.get::<_, String>(1),
                        f.get::<_, String>(2),
                        f.get::<_, String>(3),
                        f.get::<_, String>(4),
                        f.get::<_, Option<Uuid>>(5),
                    ),
                    None => (None, String::new(), String::new(), String::new(), String::new(), None),
                };

                let tiene_membrete = match id_cliente {
                    Some(id) => match crate::membrete::existe(id) {
                        Ok(v) => v,
                        Err(e) => {
                            log::warn!("CORP-02: no se pudo verificar membrete del cliente {id}: {e}");
                            false
                        }
                    },
                    None => false,
                };

                let filas_obras = client
                    .query(
                        "SELECT COALESCE(numero, ''), COALESCE(tipo_obra, ''), COALESCE(ubicacion, '') \
                         FROM registros_obras \
                         WHERE id_revision = $1 AND creado_usuario = 1 AND activa = 1 \
                         ORDER BY numero",
                        &[&id_rev],
                    )
                    .map_err(|e| crate::db::schema::format_pg_error(&e))?;

                let obras: Vec<ObraUbicacion> = filas_obras
                    .into_iter()
                    .map(|f| {
                        let numero: String = f.get(0);
                        let tipo: String = f.get(1);
                        let ubicacion: String = f.get(2);
                        let etiqueta = if numero.trim().is_empty() {
                            ubicacion.trim().to_string()
                        } else if tipo.trim().is_empty() {
                            numero.trim().to_string()
                        } else {
                            format!("{} · {}", numero.trim(), tipo.trim())
                        };
                        ObraUbicacion { etiqueta, ubicacion }
                    })
                    .collect();

                // Sincroniza nóminas si se puede (tolerando modo solo lectura) para calcular base omitida.
                if let Err(e) = sync_reportes_nominas_revision(&mut client, id_rev) {
                    if !e.contains("SOLO_LECTURA") {
                        log::warn!("CORP-02: no se pudo sincronizar nóminas: {e}");
                    }
                }

                let liquidaciones = fetch_reporte_liquidaciones(&mut client, id_rev).unwrap_or_default();
                let trabajadores_auto = liquidaciones
                    .iter()
                    .filter(|l| l.obra_creado_usuario && l.dias_obra > 0)
                    .map(|l| l.id_empleado)
                    .collect::<HashSet<_>>()
                    .len() as u32;

                let sdi_guardado = corp02_datos::leer_papel_sdi(&mut client, id_rev).ok().flatten();
                let (sdi_val, sdi_por_persona, factor_val, sdi_nota) = match &sdi_guardado {
                    Some(g) => {
                        let sdi = parsear_sdi_propuesto(&g.sdi_input).unwrap_or(0.0);
                        let propios = parsear_sdi_por_persona(&g.sdi_por_persona);
                        let fac = parsear_factor_integracion(&g.factor_input)
                            .unwrap_or(FACTOR_INTEGRACION_MINIMO);
                        let nota = if sdi > 0.0 {
                            format!("Con SDI recordado: {}", fmt_money(sdi))
                        } else if !propios.is_empty() {
                            "Con SDI propuesto por persona".to_string()
                        } else {
                            "Sin aumento de SDI propuesto".to_string()
                        };
                        (sdi, propios, fac, nota)
                    }
                    None => (0.0, HashMap::new(), FACTOR_INTEGRACION_MINIMO, NOTA_SIN_SDI.to_string()),
                };

                // Sin papel de trabajo capturado la base saldría casi en cero y parecería un resultado válido.
                let base_omitida = if liquidaciones.is_empty() || sdi_guardado.is_none() {
                    None
                } else {
                    let alcance = AlcanceNominas::Revision(id_rev);
                    let nominas = fetch_nominas_reporte(&mut client, alcance).unwrap_or_default();
                    let (headers, montos): (Vec<String>, HashMap<Uuid, Vec<f64>>) =
                        fetch_percepciones_por_nomina(&mut client, alcance).unwrap_or_default();
                    let p = papel_trabajo::calcular(
                        &liquidaciones,
                        &nominas,
                        &headers,
                        &montos,
                        sdi_val,
                        &sdi_por_persona,
                        factor_val,
                    );
                    Some(p.base_omitida)
                };

                let reg_guardado = id_registro_patronal
                    .and_then(|rp| corp02_datos::leer_registro(&mut client, rp).ok().flatten());
                let rev_guardado = corp02_datos::leer_revision(&mut client, id_rev).ok().flatten();
                let despacho_guardado = corp02_datos::leer_despacho_contacto(&mut client).ok().flatten();
                let clave_actual = id_registro_patronal.map(|rp| format!("corp02_registro:{rp}"));
                let otros_registros: Vec<Corp02RegistroGuardado> = corp02_datos::leer_todos_los_registros(&mut client)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|(clave, _)| clave_actual.as_deref() != Some(clave.as_str()))
                    .map(|(_, reg)| reg)
                    .collect();

                Ok(DatosAperturaDb {
                    id_revision: id_rev,
                    id_registro_patronal,
                    id_cliente,
                    tiene_membrete,
                    meta,
                    periodo,
                    curp,
                    rp_domicilio,
                    rp_cp,
                    rp_entidad,
                    obras,
                    trabajadores_auto,
                    base_omitida,
                    sdi_nota,
                    reg_guardado,
                    rev_guardado,
                    despacho_guardado,
                    otros_registros,
                })
            },
            move |win, resultado| match resultado {
                Ok(datos_db) => {
                    let hoy = chrono::Local::now().date_naive();
                    let primera_ubi = datos_db
                        .obras
                        .first()
                        .map(|o| o.ubicacion.as_str())
                        .unwrap_or("");
                    let mut datos_init = armar_datos_iniciales(
                        &datos_db.meta,
                        datos_db.periodo,
                        &datos_db.curp,
                        &datos_db.rp_domicilio,
                        &datos_db.rp_cp,
                        &datos_db.rp_entidad,
                        primera_ubi,
                        datos_db.trabajadores_auto,
                        hoy,
                        datos_db.reg_guardado.as_ref(),
                        datos_db.rev_guardado.as_ref(),
                    );
                    let contacto = corp02_datos::resolver_contacto(
                        datos_db.reg_guardado.as_ref(),
                        datos_db.despacho_guardado.as_ref(),
                        &datos_db.otros_registros,
                    );
                    datos_init.telefono = contacto.telefono;
                    datos_init.correo = contacto.correo;
                    let despacho_actual = datos_db
                        .despacho_guardado
                        .unwrap_or_default()
                        .recortado();
                    let cuotas_init = datos_db
                        .rev_guardado
                        .as_ref()
                        .map(|g| g.cuotas.clone())
                        .unwrap_or_default();
                    let obras_opciones: Vec<SharedString> = datos_db
                        .obras
                        .iter()
                        .map(|o| o.etiqueta.as_str().into())
                        .collect();
                    let subtitulo = construir_subtitulo(&datos_db.meta);

                    let fiscal_prop = propuesta_fiscal(&datos_db.rp_domicilio, &datos_db.rp_cp, &datos_db.rp_entidad);
                    let centro_prop = propuesta_centro(primera_ubi);

                    let Ok(mut st) = sess.lock() else { return };
                    st.id_revision = Some(datos_db.id_revision);
                    st.id_registro_patronal = datos_db.id_registro_patronal;
                    st.id_cliente = datos_db.id_cliente;
                    st.meta = datos_db.meta;
                    st.periodo = datos_db.periodo;
                    st.curp = datos_db.curp;
                    st.fiscal_propuesto = fiscal_prop;
                    st.centro_propuesto = centro_prop;
                    st.obras = datos_db.obras;
                    st.cuotas = cuotas_init;
                    st.omitidos.clear();
                    st.trabajadores_auto = datos_db.trabajadores_auto;
                    st.base_omitida = datos_db.base_omitida;
                    st.sdi_nota = datos_db.sdi_nota;
                    st.despacho_contacto = despacho_actual.clone();

                    form_errors::limpiar(win);
                    let d = win.global::<AppData>();
                    d.set_corp02_subtitulo(subtitulo.into());
                    d.set_corp02_paso(0);
                    d.set_corp02_obras_opciones(ModelRc::new(VecModel::from(obras_opciones)));
                    d.set_corp02_obra_idx(0);
                    d.set_corp02_despacho_telefono(despacho_actual.telefono.into());
                    d.set_corp02_despacho_correo(despacho_actual.correo.into());
                    d.set_corp02_tiene_membrete(datos_db.tiene_membrete);
                    d.set_corp02_usar_membrete(true);
                    publicar_paso1_ui(win, &st, true);
                    publicar_datos_ui(win, &datos_init, &st.meta, st.periodo);
                    d.set_corp02_mostrar(true);
                }
                Err(e) => {
                    log::error!("CORP-02: error al abrir: {e}");
                    crate::show_toast_message(win, &format!("No se pudo abrir Cuotas y CORP-02: {e}"));
                }
            },
        );
    });

    // Usar teléfono y correo actuales como contacto predeterminado del despacho en todos los registros.
    let ui_weak_ct = main_window.as_weak();
    let pool_ct = db_pool.clone();
    let sess_ct = session.clone();
    app_logic.on_corp02_usar_contacto_en_todos(move || {
        let Some(win) = ui_weak_ct.upgrade() else { return };
        let d = win.global::<AppData>();
        let contacto = DespachoContacto {
            telefono: d.get_corp02_telefono().trim().to_string(),
            correo: d.get_corp02_correo().trim().to_string(),
        };
        let mut errores = ErroresFormulario::new();
        errores.requerido("corp02_telefono", &contacto.telefono, "El teléfono");
        if errores.requerido("corp02_correo", &contacto.correo, "El correo electrónico")
            && !correo_valido(&contacto.correo)
        {
            errores.agregar(
                "corp02_correo",
                "Escribe un correo válido, por ejemplo nombre@empresa.com.",
            );
        }
        if !errores.is_empty() {
            form_errors::mostrar_errores(&win, &errores);
            return;
        }
        form_errors::limpiar(&win);

        let Some(pool) = pool_ct.clone() else {
            crate::show_toast_message(&win, "Sin conexión con la base de datos.");
            return;
        };
        let sess_w = sess_ct.clone();
        ejecutar_con_avance(
            &win,
            "Guardando contacto del despacho",
            "Actualizando el teléfono y correo predeterminados…",
            move || -> Result<usize, String> {
                let mut client = pool
                    .get()
                    .map_err(|e| format!("Error de conexión a la base de datos: {e}"))?;
                corp02_datos::aplicar_contacto_despacho_en_todos(&mut client, &contacto)
            },
            move |win, resultado| match resultado {
                Ok(limpiados) => {
                    let d = win.global::<AppData>();
                    let tel = d.get_corp02_telefono().trim().to_string();
                    let cor = d.get_corp02_correo().trim().to_string();
                    if let Ok(mut st) = sess_w.lock() {
                        st.despacho_contacto = DespachoContacto {
                            telefono: tel.clone(),
                            correo: cor.clone(),
                        };
                    }
                    d.set_corp02_telefono(tel.clone().into());
                    d.set_corp02_correo(cor.clone().into());
                    d.set_corp02_despacho_telefono(tel.into());
                    d.set_corp02_despacho_correo(cor.into());
                    let msg = if limpiados == 0 {
                        "Contacto del despacho guardado para todos los registros.".to_string()
                    } else {
                        format!(
                            "Contacto del despacho actualizado (se quitó el valor propio en {limpiados} registro(s))."
                        )
                    };
                    crate::show_toast_message(win, &msg);
                }
                Err(e) => {
                    form_errors::mostrar_error_general(
                        win,
                        "No se pudo actualizar el contacto del despacho",
                        &e,
                    );
                }
            },
        );
    });

    // Cerrar modal (recuerda todo lo capturado sin bloquear)
    let ui_weak_close = main_window.as_weak();
    let pool_close = db_pool.clone();
    let sess_close = session.clone();
    app_logic.on_corp02_cerrar(move || {
        let Some(win) = ui_weak_close.upgrade() else { return };
        if let Ok(st) = sess_close.lock() {
            recordar(&pool_close, &st, &leer_datos_de_ui(&win, &st));
        }
        form_errors::limpiar(&win);
        win.global::<AppData>().set_corp02_mostrar(false);
    });

    // Elegir carpeta (busca PDF en subcarpetas dentro del hilo de trabajo)
    let ui_weak_dir = main_window.as_weak();
    let pool_dir = db_pool.clone();
    let sess_dir = session.clone();
    app_logic.on_corp02_elegir_carpeta(move || {
        let Some(win) = ui_weak_dir.upgrade() else { return };
        match file_dialog::pick_folder("Elegir carpeta con resúmenes de diferencias (PDF)") {
            DialogResult::Seleccionado(dir) => {
                leer_y_publicar_pdfs(&win, &pool_dir, &sess_dir, move || {
                    let escaneo = file_dialog::escanear_archivos_por_extension(&dir, &["pdf"]);
                    let sin_acceso = escaneo.directorios_sin_acceso;
                    let avisos = (sin_acceso > 0)
                        .then(|| (dir.display().to_string(), format!("No se pudo entrar a {sin_acceso} de sus carpetas.")))
                        .into_iter()
                        .collect();
                    (escaneo.archivos, avisos)
                });
            }
            DialogResult::Cancelado => {}
            DialogResult::Error(e) => {
                crate::show_toast_message(&win, &format!("No se pudo abrir la carpeta: {e}"));
            }
        }
    });

    // Elegir archivos PDF
    let ui_weak_files = main_window.as_weak();
    let pool_files = db_pool.clone();
    let sess_files = session.clone();
    app_logic.on_corp02_elegir_archivos(move || {
        let Some(win) = ui_weak_files.upgrade() else { return };
        match file_dialog::pick_files("Elegir resúmenes de diferencias (PDF)", &FILTROS_PDF) {
            DialogResult::Seleccionado(rutas) => {
                if !rutas.is_empty() {
                    leer_y_publicar_pdfs(&win, &pool_files, &sess_files, move || (rutas, Vec::new()));
                }
            }
            DialogResult::Cancelado => {}
            DialogResult::Error(e) => {
                crate::show_toast_message(&win, &format!("No se pudieron seleccionar los archivos: {e}"));
            }
        }
    });

    // Selector de obra para poblar centro de trabajo
    let ui_weak_obra = main_window.as_weak();
    let sess_obra = session.clone();
    app_logic.on_corp02_seleccionar_obra(move |idx| {
        let Some(win) = ui_weak_obra.upgrade() else { return };
        let ubicacion = {
            let Ok(st) = sess_obra.lock() else { return };
            let i = idx.max(0) as usize;
            st.obras.get(i).map(|o| o.ubicacion.clone())
        };
        if let Some(ubi) = ubicacion {
            let dom = corp02::partir_domicilio(&ubi, "", "", "");
            let d = win.global::<AppData>();
            d.set_corp02_centro_calle(dom.calle.into());
            d.set_corp02_centro_num_ext(dom.num_ext.into());
            d.set_corp02_centro_num_int(dom.num_int.into());
            d.set_corp02_centro_colonia(dom.colonia.into());
            d.set_corp02_centro_municipio(dom.municipio.into());
            d.set_corp02_centro_localidad(dom.localidad.into());
            d.set_corp02_centro_entidad(dom.entidad.into());
            d.set_corp02_centro_cp(dom.cp.into());
            for campo in [
                "corp02_centro_calle",
                "corp02_centro_colonia",
                "corp02_centro_municipio",
                "corp02_centro_entidad",
                "corp02_centro_cp",
            ] {
                win.global::<AppLogic>().invoke_limpiar_error_campo(campo.into());
            }
        }
    });

    // Exportar Excel (CUOTAS + CORP-02)
    let ui_weak_xls = main_window.as_weak();
    let pool_xls = db_pool.clone();
    let sess_xls = session.clone();
    app_logic.on_corp02_exportar_excel(move || {
        let Some(win) = ui_weak_xls.upgrade() else { return };
        let (datos, meta, meses, base_omitida, out_file) = {
            let Ok(st) = sess_xls.lock() else { return };
            let datos = leer_datos_de_ui(&win, &st);
            let d = win.global::<AppData>();
            form_errors::limpiar(&win);
            if st.cuotas.is_empty() {
                d.set_corp02_paso(0);
                form_errors::mostrar_error_general(
                    &win,
                    "Faltan las diferencias pagadas",
                    "Elige la carpeta o los PDF «Resumen de diferencias» del SUA.",
                );
                return;
            }
            if !catalogo_completo(&win, &datos) {
                return;
            }
            let errores = validar_campos(
                &datos,
                &d.get_corp02_trabajadores(),
                &d.get_corp02_fecha(),
                true,
            );
            if !errores.is_empty() {
                d.set_corp02_paso(1);
                form_errors::mostrar_errores(&win, &errores);
                return;
            }
            recordar(&pool_xls, &st, &datos);
            let fecha = chrono::Local::now().date_naive();
            let folio = limpiar_folio_archivo(&st.meta.revision_folio);
            let out_file = temporales::subdir("reportes")
                .join(format!("Cuotas_CORP02_{folio}_{}.xlsx", fecha.format("%Y-%m-%d")));
            (datos, st.meta.clone(), st.cuotas.clone(), st.base_omitida, out_file)
        };

        ejecutar_con_avance(
            &win,
            "Generando CUOTAS y CORP-02",
            "Construyendo libro de Excel con fórmulas enlazadas…",
            move || -> Result<PathBuf, String> {
                corp02_excel::exportar(&out_file, &datos, &meta, &meses, base_omitida)?;
                Ok(out_file)
            },
            move |win, resultado| match resultado {
                Ok(out_file) => match temporales::guardar_como(
                    &out_file,
                    "Guardar CUOTAS y CORP-02",
                    temporales::FILTRO_EXCEL,
                ) {
                    Ok(Some(destino)) => {
                        let _ = std::fs::remove_file(&out_file);
                        crate::show_toast_message(
                            win,
                            &format!("Excel guardado: {}", destino.display()),
                        );
                        if let Some(carpeta) = destino.parent() {
                            crate::open_folder_in_os(carpeta);
                        }
                    }
                    Ok(None) => {
                        let _ = std::fs::remove_file(&out_file);
                        crate::show_toast_message(win, "No se guardó el archivo Excel.");
                    }
                    Err(e) => {
                        form_errors::mostrar_error_general(win, "No se pudo guardar el Excel", &e);
                    }
                },
                Err(e) => {
                    form_errors::mostrar_error_general(win, "No se pudo generar el Excel", &e);
                }
            },
        );
    });

    // Exportar escrito en Word (.docx)
    let ui_weak_doc = main_window.as_weak();
    let pool_doc = db_pool.clone();
    let sess_doc = session.clone();
    app_logic.on_corp02_exportar_word(move || {
        let Some(win) = ui_weak_doc.upgrade() else { return };
        let (datos, meta, out_file, usar_membrete, id_cliente) = {
            let Ok(st) = sess_doc.lock() else { return };
            let datos = leer_datos_de_ui(&win, &st);
            let d = win.global::<AppData>();
            form_errors::limpiar(&win);
            if !catalogo_completo(&win, &datos) {
                return;
            }
            let errores = validar_campos(
                &datos,
                &d.get_corp02_trabajadores(),
                &d.get_corp02_fecha(),
                false,
            );
            if !errores.is_empty() {
                d.set_corp02_paso(1);
                form_errors::mostrar_errores(&win, &errores);
                return;
            }
            recordar(&pool_doc, &st, &datos);
            let fecha = chrono::Local::now().date_naive();
            let folio = limpiar_folio_archivo(&st.meta.revision_folio);
            let out_file = temporales::subdir("reportes")
                .join(format!("Escrito_CORP02_{folio}_{}.docx", fecha.format("%Y-%m-%d")));
            let usar_membrete = d.get_corp02_tiene_membrete() && d.get_corp02_usar_membrete();
            (datos, st.meta.clone(), out_file, usar_membrete, st.id_cliente)
        };

        ejecutar_con_avance(
            &win,
            "Generando escrito CORP-02",
            "Construyendo documento Word…",
            move || -> Result<PathBuf, String> {
                let memb = if usar_membrete {
                    let Some(id_cli) = id_cliente else {
                        return Err("No se identificó el cliente para leer su membrete. Desmarca «Usar membrete del cliente» para generar el escrito sin encabezado.".to_string());
                    };
                    match crate::membrete::leer(id_cli) {
                        Ok(Some(m)) => Some(m),
                        Ok(None) => {
                            return Err("El cliente ya no tiene membrete disponible. Desmarca «Usar membrete del cliente» para generar el escrito sin encabezado.".to_string());
                        }
                        Err(e) => {
                            return Err(format!("No se pudo leer el membrete del cliente: {e}. Puedes desmarcar «Usar membrete del cliente» para generar el escrito sin encabezado."));
                        }
                    }
                } else {
                    None
                };
                corp02_escrito::exportar(&out_file, &datos, &meta, memb.as_ref())?;
                Ok(out_file)
            },
            move |win, resultado| match resultado {
                Ok(out_file) => match temporales::guardar_como(
                    &out_file,
                    "Guardar escrito CORP-02",
                    FILTRO_WORD,
                ) {
                    Ok(Some(destino)) => {
                        let _ = std::fs::remove_file(&out_file);
                        crate::show_toast_message(
                            win,
                            &format!("Escrito Word guardado: {}", destino.display()),
                        );
                        if let Some(carpeta) = destino.parent() {
                            crate::open_folder_in_os(carpeta);
                        }
                    }
                    Ok(None) => {
                        let _ = std::fs::remove_file(&out_file);
                        crate::show_toast_message(win, "No se guardó el escrito Word.");
                    }
                    Err(e) => {
                        form_errors::mostrar_error_general(win, "No se pudo guardar el Word", &e);
                    }
                },
                Err(e) => {
                    form_errors::mostrar_error_general(win, "No se pudo generar el Word", &e);
                }
            },
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cuotas_diferencias::Rama;
    use std::str::FromStr;

    fn meta_demo() -> ReporteFinalHeaderMeta {
        ReporteFinalHeaderMeta {
            delegacion: "COAHUILA".into(),
            subdelegacion: "SALTILLO".into(),
            cliente_nombre: "EMPRESA DE PRUEBA SA DE CV".into(),
            rp_registro: "A0000000101".into(),
            rfc: "ABC010101AB1".into(),
            periodo_obra: "01/06/2025 AL 31/07/2025".into(),
            representante_legal: "REPRESENTANTE DE PRUEBA".into(),
            revision_folio: "0000/CCE/2026/0001".into(),
        }
    }

    #[test]
    fn armado_datos_por_defecto_usa_catalogo_y_respeta_guardado() {
        let meta = meta_demo();
        let hoy = NaiveDate::from_ymd_opt(2026, 12, 20).unwrap();
        let periodo = Some((
            NaiveDate::from_ymd_opt(2025, 6, 1).unwrap(),
            NaiveDate::from_ymd_opt(2025, 7, 31).unwrap(),
        ));

        let d1 = armar_datos_iniciales(
            &meta,
            periodo,
            "",
            "CALLE PRUEBA 126 COL. CENTRO",
            "25000",
            "COAHUILA",
            "AV. OBRA 45 COL. INDUSTRIAL",
            4,
            hoy,
            None,
            None,
        );
        assert_eq!(d1.fiscal.calle, "CALLE PRUEBA");
        assert_eq!(d1.fiscal.num_ext, "126");
        assert_eq!(d1.fiscal.colonia, "CENTRO");
        assert_eq!(d1.centro.calle, "AV. OBRA");
        assert_eq!(d1.trabajadores, 4);
        assert!(d1.espontanea);
        assert_eq!(d1.fecha, Some(hoy));

        let reg_g = Corp02RegistroGuardado {
            fiscal: Domicilio {
                calle: "CALLE EDITADA".into(),
                num_ext: "99".into(),
                colonia: "NORTE".into(),
                municipio: "SALTILLO".into(),
                entidad: "COAHUILA".into(),
                cp: "25200".into(),
                ..Default::default()
            },
            telefono: "8440000000".into(),
            correo: "correo@ejemplo.com".into(),
            lugar: "SALTILLO, COAHUILA".into(),
        };
        let rev_g = Corp02RevisionGuardada {
            centro: Domicilio {
                calle: "OBRA RECORDADA".into(),
                num_ext: "12".into(),
                colonia: "PARQUE".into(),
                municipio: "RAMOS ARIZPE".into(),
                entidad: "COAHUILA".into(),
                cp: "25900".into(),
                ..Default::default()
            },
            trabajadores: 7,
            espontanea: false,
            cuotas: Vec::new(),
            fecha: NaiveDate::from_ymd_opt(2026, 12, 5),
        };
        let d2 = armar_datos_iniciales(
            &meta,
            periodo,
            "",
            "CALLE PRUEBA 126 COL. CENTRO",
            "25000",
            "COAHUILA",
            "AV. OBRA 45 COL. INDUSTRIAL",
            4,
            hoy,
            Some(&reg_g),
            Some(&rev_g),
        );
        assert_eq!(d2.fiscal.calle, "CALLE EDITADA");
        assert_eq!(d2.representante, "REPRESENTANTE DE PRUEBA");
        assert_eq!(d2.centro.calle, "OBRA RECORDADA");
        assert_eq!(d2.trabajadores, 7);
        assert!(!d2.espontanea);
        assert_eq!(d2.fecha, NaiveDate::from_ymd_opt(2026, 12, 5));
    }

    #[test]
    fn correo_y_codigo_postal_se_validan() {
        for bueno in ["nombre@empresa.com", " a.b@sub.empresa.com.mx "] {
            assert!(correo_valido(bueno), "{bueno}");
        }
        for malo in ["prueba", "@empresa.com", "a@empresa", "a@@empresa.com", "a b@empresa.com", "a@empresa.", "a@b@c.com"] {
            assert!(!correo_valido(malo), "{malo}");
        }
        for (cp, ok) in [("25000", true), (" 25000 ", true), ("2500", false), ("2500A", false), ("", false)] {
            let mut e = ErroresFormulario::new();
            exigir_cp(&mut e, "cp", cp, "El código postal");
            assert_eq!(!e.tiene("cp"), ok, "{cp:?}");
        }
    }

    #[test]
    fn validar_detecta_faltantes_y_trabajadores_invalidos() {
        let vacio = DatosCorp02::default();
        let e_xls = validar_campos(&vacio, "0", "", true);
        assert!(e_xls.tiene("corp02_fiscal_calle"));
        assert!(e_xls.tiene("corp02_telefono"));
        assert!(e_xls.tiene("corp02_trabajadores"));
        assert!(e_xls.tiene("corp02_centro_calle"));
        assert!(e_xls.tiene("corp02_fecha"));

        let e_doc = validar_campos(&vacio, "0", "mal", false);
        assert!(e_doc.tiene("corp02_fiscal_calle"));
        assert!(e_doc.tiene("corp02_fecha"));
        assert!(!e_doc.tiene("corp02_centro_calle"));
    }

    #[test]
    fn filas_ui_incluyen_total_y_parsean_fechas() {
        let m = CuotaMes {
            anio: 2025,
            mes: 6,
            imss: Rama {
                cuotas: Decimal::from_str("100.00").unwrap(),
                actualizacion: Decimal::from_str("5.00").unwrap(),
                recargos: Decimal::from_str("10.00").unwrap(),
            },
            rcv: Rama {
                cuotas: Decimal::from_str("50.00").unwrap(),
                actualizacion: Decimal::ZERO,
                recargos: Decimal::ZERO,
            },
            ..Default::default()
        };
        let filas = construir_filas_meses(&[m]);
        assert_eq!(filas.len(), 2);
        assert_eq!(filas[0].mes.as_str(), "jun-25");
        assert_eq!(filas[1].mes.as_str(), "TOTAL");
        assert!(filas[1].es_total);
        assert_eq!(filas[1].gran_total.as_str(), "$165.00");
        assert_eq!(
            parsear_fecha_dmy("07/12/2026"),
            NaiveDate::from_ymd_opt(2026, 12, 7)
        );
    }

    #[test]
    fn recordar_solo_guarda_domicilios_editados() {
        let mut c = crate::db::local::pruebas::conectar();
        let id_rp = Uuid::now_v7();
        let id_rev = Uuid::now_v7();
        let hoy = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap();
        let meta = meta_demo();
        let fiscal_cat = propuesta_fiscal("CALLE VIEJA 10 COL. CENTRO", "25000", "COAHUILA");
        let centro_cat = propuesta_centro("AV. OBRA VIEJA 20 COL. NORTE");

        let st = Corp02SessionState {
            id_revision: Some(id_rev),
            id_registro_patronal: Some(id_rp),
            meta: meta.clone(),
            fiscal_propuesto: fiscal_cat.clone(),
            centro_propuesto: centro_cat.clone(),
            trabajadores_auto: 3,
            ..Default::default()
        };

        // 1) Sin editar: guarda Domicilio::default() para fiscal y centro.
        let sin_editar = armar_datos_iniciales(
            &meta,
            None,
            "",
            "CALLE VIEJA 10 COL. CENTRO",
            "25000",
            "COAHUILA",
            "AV. OBRA VIEJA 20 COL. NORTE",
            3,
            hoy,
            None,
            None,
        );
        recordar_en(&mut c, &st, &sin_editar, hoy);
        let reg1 = corp02_datos::leer_registro(&mut c, id_rp).unwrap().unwrap();
        let rev1 = corp02_datos::leer_revision(&mut c, id_rev).unwrap().unwrap();
        assert_eq!(reg1.fiscal, Domicilio::default());
        assert_eq!(rev1.centro, Domicilio::default());

        // Al cambiar el catálogo después, el cambio se ve inmediatamente.
        let tras_cambio = armar_datos_iniciales(
            &meta,
            None,
            "",
            "CALLE CORREGIDA 99 COL. MODERNA",
            "25100",
            "COAHUILA",
            "AV. OBRA NUEVA 77 COL. PARQUE",
            3,
            hoy,
            Some(&reg1),
            Some(&rev1),
        );
        assert_eq!(tras_cambio.fiscal.calle, "CALLE CORREGIDA");
        assert_eq!(tras_cambio.centro.calle, "AV. OBRA NUEVA");

        // 2) Editado manualmente: sí se conserva aunque cambie el catálogo.
        let mut editado = sin_editar;
        editado.fiscal.num_ext = "10 BIS".into();
        editado.centro.colonia = "COLONIA EDITADA".into();
        recordar_en(&mut c, &st, &editado, hoy);
        let reg2 = corp02_datos::leer_registro(&mut c, id_rp).unwrap().unwrap();
        let rev2 = corp02_datos::leer_revision(&mut c, id_rev).unwrap().unwrap();
        assert_eq!(reg2.fiscal.num_ext, "10 BIS");
        assert_eq!(rev2.centro.colonia, "COLONIA EDITADA");

        let con_editado = armar_datos_iniciales(
            &meta,
            None,
            "",
            "CALLE CORREGIDA 99 COL. MODERNA",
            "25100",
            "COAHUILA",
            "AV. OBRA NUEVA 77 COL. PARQUE",
            3,
            hoy,
            Some(&reg2),
            Some(&rev2),
        );
        assert_eq!(con_editado.fiscal.num_ext, "10 BIS");
        assert_eq!(con_editado.centro.colonia, "COLONIA EDITADA");
    }
}
