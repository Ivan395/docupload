//! Lógica de interfaz del modal «Movimientos ASC/DESC» (vista de Nóminas).
//!
//! Carga en segundo plano los datos de la revisión, el calendario de obra, el código de
//! subdelegación y lo recordado en `sync_estado`. Recalcula al escribir sin tocar la base
//! en el hilo de la interfaz, permite editar nombres y SDI propio por persona y guarda los
//! archivos ASCII tipo 07 sin sobrescribir archivos existentes.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::{Datelike, NaiveDate};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use uuid::Uuid;

use crate::corp02::Domicilio;
use crate::corp02_view_logic::propuesta_fiscal;
use crate::db::calendario_obra::{cargar_calendario, CalendarioObra};
use crate::db::corp02_datos::{self, MovimientosGuardados, NombrePartido};
use crate::db::entregables::fetch_reporte_header_y_periodo;
use crate::db::nominas_reporte::{
    fetch_nominas_reporte, fetch_percepciones_por_nomina, sync_reportes_nominas_revision,
    AlcanceNominas, NominaReporteRowDb,
};
use crate::db::reporte_liquidaciones::{
    fetch_reporte_liquidaciones, ReporteFinalHeaderMeta, ReporteLiquidacionRowDb,
};
use crate::db::DbPool;
use crate::form_errors::{self, ErroresFormulario};
use crate::movafil_escrito::{self, DatosMovAfil};
use crate::saiia01_pdf::{self, DatosSaiia};
use crate::movimientos_salario::{self, Resultado, Tipo, Trabajador};
use crate::nominas_view_logic::fmt_money;
use crate::operacion_ui::ejecutar_con_avance;
use crate::papel_trabajo::{self, PapelTrabajo, FACTOR_INTEGRACION_MINIMO};
use crate::papel_trabajo_view_logic::{normalizar_entrada_sdi, parsear_factor_integracion};
use crate::propuesta_sdi::{self, clave_nss, PropuestaSdi};
use crate::temporales;
use crate::{
    AppData, AppLogic, MainWindow, MovimientoFila, MovimientoPersonaSdi, MovimientoSinPersona,
};

const FILTRO_PDF: (&str, &[&str]) = ("Documento PDF (*.pdf)", &["pdf"]);
const FILTRO_WORD: (&str, &[&str]) = ("Documento de Word (*.docx)", &["docx"]);
const RECORDATORIO_RESPUESTA_IMSS: &str = "Recoge la respuesta del IMSS en cuanto esté lista y revisa los movimientos rechazados: un rechazo deja el salario sin modificar y después genera diferencias (SIVEPA).";

fn mostrar_guardado_con_recordatorio(win: &MainWindow, mensaje: &str) {
    let completo = format!("{mensaje} {RECORDATORIO_RESPUESTA_IMSS}");
    crate::show_toast_message(win, &completo);
    // `show_toast_message` clasifica como error cualquier texto que contenga «rechazad»;
    // tras guardar correctamente el aviso debe mostrarse como éxito, no como error.
    let d = win.global::<AppData>();
    d.set_toast_type("success".into());
    d.set_toast_icon("✓".into());
}

#[derive(Default)]
struct MovimientosSessionState {
    id_revision: Option<Uuid>,
    id_cliente: Option<Uuid>,
    meta: ReporteFinalHeaderMeta,
    fiscal: Domicilio,
    lugar: String,
    liquidaciones: Vec<ReporteLiquidacionRowDb>,
    nominas: Vec<NominaReporteRowDb>,
    percepcion_headers: Vec<String>,
    percepciones_por_nomina: std::collections::HashMap<Uuid, Vec<f64>>,
    calendario: CalendarioObra,
    fin_revision: Option<NaiveDate>,
    fin_obras: HashMap<Uuid, NaiveDate>,
    sdi_input: String,
    factor_input: String,
    sdi_por_persona: BTreeMap<String, String>,
    guia: String,
    ajustar: bool,
    nombres: BTreeMap<String, NombrePartido>,
    cambios: BTreeMap<String, bool>,
    marcadas: BTreeSet<String>,
    filtro: String,
    trabajadores_vista: Vec<Trabajador>,
}

struct DatosMovimientosDb {
    id_revision: Uuid,
    id_cliente: Option<Uuid>,
    tiene_membrete: bool,
    meta: ReporteFinalHeaderMeta,
    fiscal: Domicilio,
    lugar: String,
    liquidaciones: Vec<ReporteLiquidacionRowDb>,
    nominas: Vec<NominaReporteRowDb>,
    percepcion_headers: Vec<String>,
    percepciones_por_nomina: std::collections::HashMap<Uuid, Vec<f64>>,
    calendario: CalendarioObra,
    fin_revision: Option<NaiveDate>,
    fin_obras: HashMap<Uuid, NaiveDate>,
    codigo_subdelegacion: String,
    sdi_guardado: Option<corp02_datos::PapelSdiGuardado>,
    mov_guardado: Option<MovimientosGuardados>,
}

struct CalculoVista {
    papel: PapelTrabajo,
    trabajadores: Vec<Trabajador>,
    resultado: Resultado,
    avisos_captura: Vec<String>,
}

fn fmt_dec(v: Decimal) -> String {
    fmt_money(v.to_f64().unwrap_or(0.0))
}

fn fmt_dec_con_signo(v: Decimal) -> String {
    let r = v.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero);
    if r > Decimal::ZERO {
        format!("+{}", fmt_dec(r))
    } else {
        fmt_dec(r)
    }
}

fn nombre_legible(n: &NombrePartido) -> String {
    [n.paterno.trim(), n.materno.trim(), n.nombres.trim()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn construir_subtitulo(meta: &ReporteFinalHeaderMeta) -> String {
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

/// Interpreta el SDI propio de una persona: vacío o `+` equivale a usar el SDI general (`Ok(None)`).
/// Un cero escrito (`0`, `+0`, `0.00`) es error.
pub fn validar_sdi_propio(texto: &str) -> Result<Option<String>, String> {
    let t = texto.trim();
    if t.is_empty() || t == "+" {
        return Ok(None);
    }
    let prop = propuesta_sdi::parsear(t)?;
    if prop.es_ninguna() {
        return Err(
            "El SDI propio debe ser mayor a cero (o déjalo vacío para usar el general)."
                .to_string(),
        );
    }
    Ok(Some(t.to_string()))
}

/// Valida que la guía tenga exactamente 5 dígitos ASCII.
pub fn validar_guia(guia: &str) -> Result<String, String> {
    let g = guia.trim();
    if g.len() == 5 && g.bytes().all(|b| b.is_ascii_digit()) {
        Ok(g.to_string())
    } else {
        Err("La guía debe tener exactamente 5 dígitos.".to_string())
    }
}

/// Valida los campos de nombre editados con las mismas reglas del layout SUA (máximo 27 caracteres ASCII).
fn validar_nombre_editado(
    paterno: &str,
    materno: &str,
    nombres: &str,
) -> Result<NombrePartido, ErroresFormulario> {
    let mut errs = ErroresFormulario::new();
    let p = movimientos_salario::limpiar_nombre_afiliacion(paterno).trim().to_string();
    let m = movimientos_salario::limpiar_nombre_afiliacion(materno).trim().to_string();
    let n = movimientos_salario::limpiar_nombre_afiliacion(nombres).trim().to_string();

    if p.is_empty() {
        errs.agregar("mov_edit_paterno", "El apellido paterno es obligatorio.");
    } else if p.len() > 27 {
        errs.agregar(
            "mov_edit_paterno",
            "El apellido paterno no puede superar 27 caracteres.",
        );
    }
    if m.len() > 27 {
        errs.agregar(
            "mov_edit_materno",
            "El apellido materno no puede superar 27 caracteres.",
        );
    }
    if n.is_empty() {
        errs.agregar("mov_edit_nombres", "Los nombres son obligatorios.");
    } else if n.len() > 27 {
        errs.agregar(
            "mov_edit_nombres",
            "El campo nombres no puede superar 27 caracteres.",
        );
    }

    if errs.is_empty() {
        Ok(NombrePartido {
            paterno: p,
            materno: m,
            nombres: n,
        })
    } else {
        Err(errs)
    }
}

/// Devuelve la primera ruta libre en `dir`: `<base>` o `<base> (2)`, `<base> (3)`, ...
#[cfg(test)]
pub fn ruta_libre(dir: &Path, base: &str) -> PathBuf {
    let candidato = dir.join(base);
    if !candidato.exists() {
        return candidato;
    }
    let mut n = 2usize;
    loop {
        let siguiente = dir.join(format!("{base} ({n})"));
        if !siguiente.exists() {
            return siguiente;
        }
        n += 1;
    }
}

/// Escribe bytes ASCII sin sobrescribir archivos existentes; si ya existe usa `<base> (2)`, etc.
pub fn escribir_sin_sobrescribir(
    dir: &Path,
    base: &str,
    contenido: &[u8],
) -> Result<PathBuf, String> {
    let mut n = 1usize;
    loop {
        let nombre = if n == 1 {
            base.to_string()
        } else {
            format!("{base} ({n})")
        };
        let ruta = dir.join(&nombre);
        match OpenOptions::new().write(true).create_new(true).open(&ruta) {
            Ok(mut archivo) => {
                archivo
                    .write_all(contenido)
                    .map_err(|e| format!("No se pudo escribir «{}»: {e}", ruta.display()))?;
                return Ok(ruta);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                n += 1;
            }
            Err(e) => {
                return Err(format!("No se pudo crear «{}»: {e}", ruta.display()));
            }
        }
    }
}

fn persistir_estado(pool: &Option<Arc<DbPool>>, st: &MovimientosSessionState) {
    let Some(pool) = pool else { return };
    let Some(id_rev) = st.id_revision else { return };
    let Ok(mut client) = pool.get() else {
        log::warn!("Movimientos ASC/DESC: sin conexión para recordar datos locales.");
        return;
    };

    // Actualiza solo el SDI general y por persona sin perder el factor guardado del papel de trabajo.
    let mut sdi_datos = corp02_datos::leer_papel_sdi(&mut client, id_rev)
        .ok()
        .flatten()
        .unwrap_or_default();
    sdi_datos.sdi_input = st.sdi_input.trim().to_string();
    sdi_datos.sdi_por_persona = st.sdi_por_persona.clone();
    if let Err(e) = corp02_datos::guardar_papel_sdi(&mut client, id_rev, &sdi_datos) {
        log::warn!("Movimientos ASC/DESC: no se pudo recordar SDI: {e}");
    }

    let mov_datos = MovimientosGuardados {
        guia: st.guia.trim().to_string(),
        ajustar: st.ajustar,
        nombres: st.nombres.clone(),
        cambios: st.cambios.clone(),
    };
    if let Err(e) = corp02_datos::guardar_movimientos(&mut client, id_rev, &mov_datos) {
        log::warn!("Movimientos ASC/DESC: no se pudo recordar decisiones: {e}");
    }
}

fn motivo_sin_movimientos(t: &Trabajador) -> String {
    if let Some(aum) = t.aumento {
        if aum <= Decimal::ZERO {
            return "Sin SDI propuesto.".to_string();
        }
        if !t.sdi_mes.values().any(|v| *v > Decimal::ZERO) {
            return "Sin SDI cotizado en las cédulas.".to_string();
        }
        return "Sin movimientos generados.".to_string();
    }
    if t.sdi_propuesto <= Decimal::ZERO {
        return "Sin SDI propuesto.".to_string();
    }
    if !t.sdi_mes.values().any(|v| *v > Decimal::ZERO) {
        return "Sin SDI cotizado en las cédulas.".to_string();
    }
    let max_cot = t
        .sdi_mes
        .values()
        .filter(|v| **v > Decimal::ZERO)
        .max()
        .copied()
        .unwrap_or(Decimal::ZERO);
    if t.sdi_propuesto <= max_cot {
        return format!("SDI propuesto menor o igual al cotizado ({}).", fmt_dec(max_cot));
    }
    "Sin movimientos generados.".to_string()
}

fn texto_rango(valores: impl IntoIterator<Item = Decimal>) -> String {
    let mut min: Option<Decimal> = None;
    let mut max: Option<Decimal> = None;
    for v in valores {
        if v <= Decimal::ZERO {
            continue;
        }
        let r = v.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero);
        min = Some(min.map_or(r, |m| m.min(r)));
        max = Some(max.map_or(r, |m| m.max(r)));
    }
    match (min, max) {
        (None, _) => "—".to_string(),
        (Some(a), Some(b)) if a == b => fmt_dec(a),
        (Some(a), Some(b)) => format!("{} a {}", fmt_dec(a), fmt_dec(b)),
        (Some(a), None) => fmt_dec(a),
    }
}

fn sdi_cotizado_rango(t: &Trabajador) -> String {
    texto_rango(
        t.dias
            .iter()
            .filter_map(|d| t.sdi_mes.get(&(d.year(), d.month())).copied()),
    )
}

fn sdi_resultante_rango(t: &Trabajador) -> String {
    texto_rango(t.dias.iter().map(|&d| t.propuesto_en(d)))
}

fn texto_propuesta(
    nss: &str,
    general: PropuestaSdi,
    por_persona: &HashMap<String, PropuestaSdi>,
) -> (String, bool) {
    let clave = clave_nss(nss);
    let propia_opt = por_persona.get(&clave).copied().filter(|p| !p.es_ninguna());
    let (prop, propia) = match propia_opt {
        Some(p) => (p, true),
        None => (general, false),
    };
    let base = match prop {
        PropuestaSdi::Ninguna => return ("Sin cambio".to_string(), false),
        PropuestaSdi::Fijo(v) => format!("Fijo {}", fmt_dec(v)),
        PropuestaSdi::Aumento(a) => format!("+{}", fmt_dec(a)),
    };
    if propia {
        (base, true)
    } else {
        (format!("{base} (general)"), false)
    }
}

fn normalizar_filtro(s: &str) -> String {
    unidecode::unidecode(s).to_uppercase().trim().to_string()
}

fn coincide_persona(nombre: &str, nss: &str, filtro: &str) -> bool {
    let q = normalizar_filtro(filtro);
    if q.is_empty() {
        return true;
    }
    let nombre_norm = normalizar_filtro(nombre);
    if q.split_whitespace().all(|tok| nombre_norm.contains(tok)) {
        return true;
    }
    let digitos_q: String = q.chars().filter(|c| c.is_ascii_digit()).collect();
    if !digitos_q.is_empty() {
        let digitos_nss: String = nss.chars().filter(|c| c.is_ascii_digit()).collect();
        if digitos_nss.contains(&digitos_q) {
            return true;
        }
    }
    false
}

fn filtrar_trabajadores<'a>(trabajadores: &'a [Trabajador], filtro: &str) -> Vec<&'a Trabajador> {
    trabajadores
        .iter()
        .filter(|t| coincide_persona(&nombre_legible(&t.nombre), &t.nss, filtro))
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
enum ErrorAplicarPersonas {
    General(String),
    Monto(String),
}

fn texto_personas(n: usize) -> String {
    if n == 1 {
        "1 persona".to_string()
    } else {
        format!("{n} personas")
    }
}

fn aplicar_a_marcadas(
    sdi_por_persona: &mut BTreeMap<String, String>,
    marcadas: &BTreeSet<String>,
    modo: i32,
    monto_raw: &str,
) -> Result<String, ErrorAplicarPersonas> {
    if marcadas.is_empty() {
        return Err(ErrorAplicarPersonas::General(
            "Marca al menos a una persona.".to_string(),
        ));
    }
    let quitar_claves_viejas = |mapa: &mut BTreeMap<String, String>, clave_obj: &str| {
        let viejas: Vec<String> = mapa
            .keys()
            .filter(|k| k.as_str() != clave_obj && clave_nss(k) == clave_obj)
            .cloned()
            .collect();
        for v in viejas {
            mapa.remove(&v);
        }
    };

    match modo {
        2 => {
            for clave_raw in marcadas {
                let clave = clave_nss(clave_raw);
                quitar_claves_viejas(sdi_por_persona, &clave);
                sdi_por_persona.remove(&clave);
            }
            let n = marcadas.len();
            Ok(if n == 1 {
                "1 persona usa ahora el salario general.".to_string()
            } else {
                format!("{n} personas usan ahora el salario general.")
            })
        }
        0 | 1 => {
            let sumar = modo == 1;
            let canonico = propuesta_sdi::componer(sumar, monto_raw);
            let prop = propuesta_sdi::parsear(&canonico).map_err(ErrorAplicarPersonas::Monto)?;
            let valor = match prop {
                PropuestaSdi::Fijo(v) | PropuestaSdi::Aumento(v) if v > Decimal::ZERO => v,
                _ => {
                    return Err(ErrorAplicarPersonas::Monto(if sumar {
                        "La cantidad que se suma debe ser mayor a cero.".to_string()
                    } else {
                        "El SDI debe ser mayor a cero.".to_string()
                    }));
                }
            };
            let guardado = if sumar {
                format!("+{valor:.2}")
            } else {
                format!("{valor:.2}")
            };
            for clave_raw in marcadas {
                let clave = clave_nss(clave_raw);
                quitar_claves_viejas(sdi_por_persona, &clave);
                sdi_por_persona.insert(clave, guardado.clone());
            }
            let n = marcadas.len();
            let monto_fmt = fmt_dec(valor);
            Ok(if sumar {
                format!("Se sumaron {monto_fmt} al SDI de {}.", texto_personas(n))
            } else {
                format!("El SDI de {} quedó en {monto_fmt}.", texto_personas(n))
            })
        }
        _ => Err(ErrorAplicarPersonas::General(
            "Elige una opción válida.".to_string(),
        )),
    }
}

fn calcular_en_vivo(st: &MovimientosSessionState) -> Option<CalculoVista> {
    let id_rev = st.id_revision?;
    let mut avisos_captura = Vec::new();
    let sdi_general = match propuesta_sdi::parsear(&st.sdi_input) {
        Ok(v) => v,
        Err(_) => {
            avisos_captura.push(
                "El salario propuesto no es un número válido: las cifras no lo toman en cuenta."
                    .to_string(),
            );
            PropuestaSdi::Ninguna
        }
    };
    let sdi_por_persona = propuesta_sdi::parsear_por_persona(&st.sdi_por_persona);
    let factor = parsear_factor_integracion(&st.factor_input).unwrap_or(FACTOR_INTEGRACION_MINIMO);

    let papel = papel_trabajo::calcular(
        &st.liquidaciones,
        &st.nominas,
        &st.percepcion_headers,
        &st.percepciones_por_nomina,
        sdi_general,
        &sdi_por_persona,
        factor,
    );
    let objetivo = movimientos_salario::base_objetivo(&papel);
    let trabajadores = movimientos_salario::trabajadores(
        &st.liquidaciones,
        &st.calendario,
        id_rev,
        sdi_general,
        &sdi_por_persona,
        &st.nombres,
        &st.fin_obras,
        st.fin_revision,
    );
    let resultado = movimientos_salario::calcular(&trabajadores, objetivo, st.ajustar, &st.cambios);

    Some(CalculoVista {
        papel,
        trabajadores,
        resultado,
        avisos_captura,
    })
}

fn publicar_personas_ui(win: &MainWindow, st: &MovimientosSessionState) {
    let d = win.global::<AppData>();
    let general = propuesta_sdi::parsear(&st.sdi_input).unwrap_or(PropuestaSdi::Ninguna);
    let por_persona = propuesta_sdi::parsear_por_persona(&st.sdi_por_persona);
    let filas: Vec<MovimientoPersonaSdi> = filtrar_trabajadores(&st.trabajadores_vista, &st.filtro)
        .into_iter()
        .map(|t| {
            let clave = clave_nss(&t.nss);
            let (propuesta, propia) = texto_propuesta(&t.nss, general, &por_persona);
            MovimientoPersonaSdi {
                nss: t.nss.as_str().into(),
                persona: nombre_legible(&t.nombre).into(),
                sdi_cotizado: sdi_cotizado_rango(t).into(),
                propuesta: propuesta.into(),
                sdi_resultante: sdi_resultante_rango(t).into(),
                marcada: st.marcadas.contains(&clave),
                propia,
            }
        })
        .collect();
    d.set_mov_personas(ModelRc::new(VecModel::from(filas)));
    d.set_mov_personas_total(st.trabajadores_vista.len() as i32);
    d.set_mov_personas_marcadas(st.marcadas.len() as i32);
}

fn publicar_ui(win: &MainWindow, st: &MovimientosSessionState, calc: &CalculoVista) {
    let d = win.global::<AppData>();

    let mut por_nss = std::collections::HashMap::new();
    for t in &calc.trabajadores {
        por_nss.insert(t.nss.as_str(), t);
    }

    let mut nss_con_mov: HashSet<&str> = HashSet::new();
    let mut asc_count = 0i32;
    let mut desc_count = 0i32;
    let filas: Vec<MovimientoFila> = calc
        .resultado
        .movimientos
        .iter()
        .map(|m| {
            nss_con_mov.insert(m.nss.as_str());
            if m.incluido {
                match m.tipo {
                    Tipo::Asc => asc_count += 1,
                    Tipo::Desc => desc_count += 1,
                }
            }
            let persona = por_nss
                .get(m.nss.as_str())
                .map(|t| nombre_legible(&t.nombre))
                .unwrap_or_else(|| m.nss.clone());
            let tipo = match m.tipo {
                Tipo::Asc => "ASC",
                Tipo::Desc => "DESC",
            };
            MovimientoFila {
                clave: m.clave.as_str().into(),
                nss: m.nss.as_str().into(),
                persona: persona.into(),
                tipo: tipo.into(),
                fecha: m.fecha.format("%d/%m/%Y").to_string().into(),
                sdi: fmt_dec(m.sdi).into(),
                motivo: m.motivo.as_str().into(),
                incluido: m.incluido,
            }
        })
        .collect();

    let sin_mov: Vec<MovimientoSinPersona> = calc
        .trabajadores
        .iter()
        .filter(|t| !nss_con_mov.contains(t.nss.as_str()))
        .map(|t| MovimientoSinPersona {
            nss: t.nss.as_str().into(),
            persona: nombre_legible(&t.nombre).into(),
            sdi_propuesto: match t.aumento {
                Some(a) if a > Decimal::ZERO => format!("+{}", fmt_dec(a)).into(),
                _ if t.sdi_propuesto > Decimal::ZERO => fmt_dec(t.sdi_propuesto).into(),
                _ => "—".into(),
            },
            detalle: motivo_sin_movimientos(t).into(),
        })
        .collect();

    let mut avisos: Vec<SharedString> = Vec::new();
    avisos.extend(calc.avisos_captura.iter().cloned().map(Into::into));
    avisos.extend(calc.resultado.avisos.iter().cloned().map(Into::into));
    avisos.extend(calc.papel.avisos().into_iter().map(Into::into));
    avisos.extend(
        movimientos_salario::avisos_de_sdi_duplicado(&st.liquidaciones)
            .into_iter()
            .map(Into::into),
    );
    if let Some(aviso) = movimientos_salario::aviso_de_traslapes(&st.calendario) {
        avisos.push(aviso.into());
    }
    avisos.extend(
        movimientos_salario::avisos_de_nombres(&calc.trabajadores)
            .into_iter()
            .map(Into::into),
    );

    d.set_mov_ajustar(st.ajustar);
    d.set_mov_base_objetivo_str(fmt_dec(calc.resultado.base_objetivo).into());
    d.set_mov_base_resultante_str(fmt_dec(calc.resultado.base_resultante).into());
    d.set_mov_base_sua_str(fmt_dec(calc.resultado.base_sua).into());
    let dif_sua = calc.resultado.base_sua - calc.resultado.base_objetivo;
    d.set_mov_diferencia_str(fmt_dec_con_signo(dif_sua).into());
    d.set_mov_cuadra(calc.resultado.cuadra());
    d.set_mov_asc_count(asc_count);
    d.set_mov_desc_count(desc_count);
    d.set_mov_avisos(ModelRc::new(VecModel::from(avisos)));
    d.set_mov_filas(ModelRc::new(VecModel::from(filas)));
    d.set_mov_sin_movimientos(ModelRc::new(VecModel::from(sin_mov)));
    publicar_personas_ui(win, st);
}

#[derive(Debug)]
struct ArchivosPreparados {
    asc: Option<String>,
    desc: Option<String>,
    nombre_asc: String,
    nombre_desc: String,
    base_objetivo: Decimal,
    base_sua: Decimal,
    cuadra: bool,
}

#[derive(Debug)]
enum ErrorPreparacion {
    Campos(ErroresFormulario),
    General(String),
}

fn preparar_archivos(st: &MovimientosSessionState) -> Result<ArchivosPreparados, ErrorPreparacion> {
    let mut errs = ErroresFormulario::new();
    let guia = match validar_guia(&st.guia) {
        Ok(g) => g,
        Err(msg) => {
            errs.agregar("mov_guia", msg);
            String::new()
        }
    };
    if let Err(msg) = propuesta_sdi::parsear(&st.sdi_input) {
        errs.agregar("mov_sdi_propuesto", msg);
    }
    if !errs.is_empty() {
        return Err(ErrorPreparacion::Campos(errs));
    }

    let Some(calc) = calcular_en_vivo(st) else {
        return Err(ErrorPreparacion::General("No hay una revisión cargada.".to_string()));
    };

    let asc = movimientos_salario::archivo(
        Tipo::Asc,
        &st.meta.rp_registro,
        &guia,
        &calc.trabajadores,
        &calc.resultado.movimientos,
    )
    .map_err(ErrorPreparacion::General)?;
    let desc = movimientos_salario::archivo(
        Tipo::Desc,
        &st.meta.rp_registro,
        &guia,
        &calc.trabajadores,
        &calc.resultado.movimientos,
    )
    .map_err(ErrorPreparacion::General)?;

    if asc.is_none() && desc.is_none() {
        return Err(ErrorPreparacion::General(
            "No hay movimientos marcados para guardar.".to_string(),
        ));
    }

    let nombre_asc = movimientos_salario::nombre_archivo(Tipo::Asc, &st.meta.revision_folio);
    let nombre_desc = movimientos_salario::nombre_archivo(Tipo::Desc, &st.meta.revision_folio);

    Ok(ArchivosPreparados {
        asc,
        desc,
        nombre_asc,
        nombre_desc,
        base_objetivo: calc.resultado.base_objetivo,
        base_sua: calc.resultado.base_sua,
        cuadra: calc.resultado.cuadra(),
    })
}

fn tiene_movimientos_incluidos(st: &MovimientosSessionState) -> bool {
    calcular_en_vivo(st).is_some_and(|c| c.resultado.movimientos.iter().any(|m| m.incluido))
}

fn mensaje_guardado_saiia(destino: &Path, ajustados: &[String]) -> String {
    if ajustados.is_empty() {
        format!("SAIIA-01 guardado: {}.", destino.display())
    } else {
        format!(
            "SAIIA-01 guardado: {}. Se redujo la letra de: {}.",
            destino.display(),
            ajustados.join(", ")
        )
    }
}

fn ejecutar_guardado_en_carpeta(
    win: &MainWindow,
    pool: &Option<Arc<DbPool>>,
    sess: &Arc<Mutex<MovimientosSessionState>>,
    prep: ArchivosPreparados,
) {
    let pool_cb = pool.clone();
    let sess_cb = sess.clone();
    crate::explorador_carpeta::abrir_explorador_carpeta(
        win,
        "Elegir carpeta para guardar los archivos ASC y DESC",
        crate::file_dialog::TipoCarpeta::Destino,
        move |win, dir, _escaneo| {
            let mut partes_msg = Vec::new();
            match prep.asc {
                Some(contenido) => match escribir_sin_sobrescribir(&dir, &prep.nombre_asc, contenido.as_bytes()) {
                    Ok(ruta) => {
                        let nom = ruta
                            .file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| prep.nombre_asc.clone());
                        partes_msg.push(format!("Guardado: {nom}"));
                    }
                    Err(e) => {
                        form_errors::mostrar_error_general(win, "No se pudo guardar el archivo ASC", &e);
                        return;
                    }
                },
                None => partes_msg.push("Sin movimientos ASC: no se creó archivo".to_string()),
            }

            match prep.desc {
                Some(contenido) => match escribir_sin_sobrescribir(&dir, &prep.nombre_desc, contenido.as_bytes()) {
                    Ok(ruta) => {
                        let nom = ruta
                            .file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| prep.nombre_desc.clone());
                        partes_msg.push(format!("Guardado: {nom}"));
                    }
                    Err(e) => {
                        form_errors::mostrar_error_general(win, "No se pudo guardar el archivo DESC", &e);
                        return;
                    }
                },
                None => partes_msg.push("Sin movimientos DESC: no se creó archivo".to_string()),
            }

            if let Ok(st) = sess_cb.lock() {
                persistir_estado(&pool_cb, &st);
            }

            win.global::<AppData>().set_mov_confirmar_guardar(false);
            mostrar_guardado_con_recordatorio(win, &format!("{}.", partes_msg.join(" · ")));
            crate::open_folder_in_os(&dir);
        },
        |_win, _ruta| {},
    );
}

/// Conecta los callbacks del modal «Movimientos ASC/DESC».
pub fn wire_movimientos_callbacks(main_window: &MainWindow, db_pool: Option<Arc<DbPool>>) {
    let session = Arc::new(Mutex::new(MovimientosSessionState::default()));
    let app_logic = main_window.global::<AppLogic>();

    // Abrir modal
    let ui_weak_open = main_window.as_weak();
    let pool_open = db_pool.clone();
    let sess_open = session.clone();
    app_logic.on_movimientos_abrir(move || {
        let Some(win) = ui_weak_open.upgrade() else { return };
        let rev_str = win.global::<AppData>().get_selected_revision_id().to_string();
        let Ok(id_rev) = Uuid::parse_str(rev_str.trim()) else {
            crate::show_toast_message(
                &win,
                "Selecciona una revisión para generar los movimientos ASC/DESC.",
            );
            return;
        };
        let Some(pool) = pool_open.clone() else {
            crate::show_toast_message(&win, "Sin conexión con la base de datos.");
            return;
        };

        let sess = sess_open.clone();
        ejecutar_con_avance(
            &win,
            "Cargando movimientos ASC/DESC",
            "Consultando cédulas, calendario de obra y datos guardados…",
            move || -> Result<DatosMovimientosDb, String> {
                let mut client = pool
                    .get()
                    .map_err(|e| format!("Error de conexión a la base de datos: {e}"))?;

                if let Err(e) = sync_reportes_nominas_revision(&mut client, id_rev) {
                    if !e.contains("SOLO_LECTURA") {
                        log::warn!("Movimientos ASC/DESC: no se pudo sincronizar nóminas: {e}");
                    }
                }

                let alcance = AlcanceNominas::Revision(id_rev);
                let liquidaciones = fetch_reporte_liquidaciones(&mut client, id_rev)?;
                let nominas = fetch_nominas_reporte(&mut client, alcance)?;
                let (percepcion_headers, percepciones_por_nomina) =
                    fetch_percepciones_por_nomina(&mut client, alcance)?;
                let (meta, periodo) = fetch_reporte_header_y_periodo(&mut client, id_rev)?;
                let fin_revision = periodo.map(|(_, fin)| fin);
                let filas_obras = client
                    .query(
                        "SELECT id, fecha_fin \
                         FROM registros_obras \
                         WHERE id_revision = $1 AND activa AND COALESCE(creado_usuario, false) AND fecha_fin IS NOT NULL",
                        &[&id_rev],
                    )
                    .map_err(|e| crate::db::schema::format_pg_error(&e))?;
                let mut fin_obras = HashMap::new();
                for f in filas_obras {
                    let id_obra: Uuid = f.get(0);
                    if let Some(fecha_fin) = f.get::<_, Option<NaiveDate>>(1) {
                        fin_obras.insert(id_obra, fecha_fin);
                    }
                }
                let calendario = cargar_calendario(&mut client, alcance)?;
                let fila_cat = client
                    .query_opt(
                        "SELECT COALESCE(rp.codigo_subdelegacion, ''), r.id_registro_patronal, \
                         rp.id_cliente, COALESCE(rp.domicilio, ''), COALESCE(rp.codigo_postal, ''), \
                         COALESCE(rp.entidad, '') \
                         FROM revisiones r \
                         LEFT JOIN registros_patronales rp ON rp.id = r.id_registro_patronal \
                         WHERE r.id = $1",
                        &[&id_rev],
                    )
                    .map_err(|e| crate::db::schema::format_pg_error(&e))?;
                let (
                    codigo_subdelegacion,
                    id_registro_patronal,
                    id_cliente,
                    rp_domicilio,
                    rp_cp,
                    rp_entidad,
                ) = match fila_cat {
                    Some(f) => (
                        f.get::<_, String>(0),
                        f.get::<_, Option<Uuid>>(1),
                        f.get::<_, Option<Uuid>>(2),
                        f.get::<_, String>(3),
                        f.get::<_, String>(4),
                        f.get::<_, String>(5),
                    ),
                    None => (
                        String::new(),
                        None,
                        None,
                        String::new(),
                        String::new(),
                        String::new(),
                    ),
                };

                // Reutiliza el registro guardado y la propuesta de domicilio fiscal de CORP-02.
                let reg_guardado = id_registro_patronal
                    .and_then(|rp| corp02_datos::leer_registro(&mut client, rp).ok().flatten());
                let fiscal = match reg_guardado.as_ref() {
                    Some(g) if !g.fiscal.calle.trim().is_empty() => g.fiscal.clone(),
                    _ => propuesta_fiscal(&rp_domicilio, &rp_cp, &rp_entidad),
                };
                let lugar = reg_guardado
                    .as_ref()
                    .map(|g| g.lugar.trim().to_string())
                    .unwrap_or_default();
                let tiene_membrete = match id_cliente {
                    Some(id) => match crate::membrete::existe(id) {
                        Ok(v) => v,
                        Err(e) => {
                            log::warn!("MOV AFIL: no se pudo verificar membrete del cliente {id}: {e}");
                            false
                        }
                    },
                    None => false,
                };

                let sdi_guardado = corp02_datos::leer_papel_sdi(&mut client, id_rev).ok().flatten();
                let mov_guardado = corp02_datos::leer_movimientos(&mut client, id_rev).ok().flatten();

                Ok(DatosMovimientosDb {
                    id_revision: id_rev,
                    id_cliente,
                    tiene_membrete,
                    meta,
                    fiscal,
                    lugar,
                    liquidaciones,
                    nominas,
                    percepcion_headers,
                    percepciones_por_nomina,
                    calendario,
                    fin_revision,
                    fin_obras,
                    codigo_subdelegacion,
                    sdi_guardado,
                    mov_guardado,
                })
            },
            move |win, resultado| match resultado {
                Ok(datos) => {
                    let sdi_init = datos
                        .sdi_guardado
                        .as_ref()
                        .map(|g| g.sdi_input.clone())
                        .unwrap_or_default();
                    let factor_init = datos
                        .sdi_guardado
                        .as_ref()
                        .map(|g| g.factor_input.clone())
                        .filter(|f| !f.trim().is_empty())
                        .unwrap_or_else(|| format!("{:.8}", FACTOR_INTEGRACION_MINIMO));
                    let sdi_por_persona_init = datos
                        .sdi_guardado
                        .as_ref()
                        .map(|g| g.sdi_por_persona.clone())
                        .unwrap_or_default();

                    let mov_g = datos.mov_guardado.unwrap_or_default();
                    let guia_init = if !mov_g.guia.trim().is_empty() {
                        mov_g.guia.trim().to_string()
                    } else {
                        movimientos_salario::guia_sugerida(&datos.codigo_subdelegacion)
                    };

                    let (sdi_sumar, sdi_visible) = propuesta_sdi::separar(&sdi_init);
                    let sdi_canonico = propuesta_sdi::componer(sdi_sumar, &sdi_visible);
                    let (subtitulo, calc) = {
                        let Ok(mut st) = sess.lock() else { return };
                        st.id_revision = Some(datos.id_revision);
                        st.id_cliente = datos.id_cliente;
                        st.meta = datos.meta;
                        st.fiscal = datos.fiscal;
                        st.lugar = datos.lugar;
                        st.liquidaciones = datos.liquidaciones;
                        st.nominas = datos.nominas;
                        st.percepcion_headers = datos.percepcion_headers;
                        st.percepciones_por_nomina = datos.percepciones_por_nomina;
                        st.calendario = datos.calendario;
                        st.fin_revision = datos.fin_revision;
                        st.fin_obras = datos.fin_obras;
                        st.sdi_input = sdi_canonico;
                        st.factor_input = factor_init;
                        st.sdi_por_persona = sdi_por_persona_init;
                        st.guia = guia_init.clone();
                        st.ajustar = mov_g.ajustar;
                        st.nombres = mov_g.nombres;
                        st.cambios = mov_g.cambios;
                        st.marcadas.clear();
                        st.filtro.clear();
                        let calc = calcular_en_vivo(&st);
                        st.trabajadores_vista = calc
                            .as_ref()
                            .map(|c| c.trabajadores.clone())
                            .unwrap_or_default();
                        (construir_subtitulo(&st.meta), calc)
                    };

                    form_errors::limpiar(win);
                    let d = win.global::<AppData>();
                    d.set_mov_subtitulo(subtitulo.into());
                    d.set_mov_sdi_sumar(sdi_sumar);
                    d.set_mov_sdi_input(sdi_visible.into());
                    d.set_mov_guia_input(guia_init.into());
                    d.set_mov_editar_sumar(false);
                    d.set_mov_editar_abierto(false);
                    d.set_mov_personas_abierto(false);
                    d.set_mov_personas_filtro("".into());
                    d.set_mov_personas_modo(0);
                    d.set_mov_personas_monto("".into());
                    d.set_mov_personas_aviso("".into());
                    d.set_mov_personas_marcadas(0);
                    d.set_mov_confirmar_guardar(false);
                    d.set_mov_tiene_membrete(datos.tiene_membrete);
                    d.set_mov_usar_membrete(true);
                    if let (Ok(st), Some(c)) = (sess.lock(), calc) {
                        publicar_ui(win, &st, &c);
                    }
                    d.set_mov_mostrar(true);
                }
                Err(e) => {
                    log::error!("Movimientos ASC/DESC: error al abrir: {e}");
                    crate::show_toast_message(
                        win,
                        &format!("No se pudieron cargar los movimientos ASC/DESC: {e}"),
                    );
                }
            },
        );
    });

    // Cerrar modal (recuerda estado local)
    let ui_weak_close = main_window.as_weak();
    let pool_close = db_pool.clone();
    let sess_close = session.clone();
    app_logic.on_movimientos_cerrar(move || {
        if let Ok(mut st) = sess_close.lock() {
            persistir_estado(&pool_close, &st);
            st.marcadas.clear();
            st.filtro.clear();
            st.trabajadores_vista.clear();
        }
        if let Some(win) = ui_weak_close.upgrade() {
            form_errors::limpiar(&win);
            let d = win.global::<AppData>();
            d.set_mov_confirmar_guardar(false);
            d.set_mov_editar_abierto(false);
            d.set_mov_editar_sumar(false);
            d.set_mov_personas_abierto(false);
            d.set_mov_personas(ModelRc::default());
            d.set_mov_personas_filtro("".into());
            d.set_mov_personas_total(0);
            d.set_mov_personas_marcadas(0);
            d.set_mov_personas_modo(0);
            d.set_mov_personas_monto("".into());
            d.set_mov_personas_aviso("".into());
            d.set_mov_mostrar(false);
        }
    });

    // Cambiar SDI general: recalcula en vivo sin tocar BD (un `+` inicial activa «Sumar al SDI»)
    let ui_weak_sdi = main_window.as_weak();
    let sess_sdi = session.clone();
    app_logic.on_movimientos_cambiar_sdi(move |txt| {
        let Some(win) = ui_weak_sdi.upgrade() else { return };
        let sumar_actual = win.global::<AppData>().get_mov_sdi_sumar();
        let (sumar_nuevo, visible, canonico) = normalizar_entrada_sdi(sumar_actual, txt.as_str());
        let Ok(mut st) = sess_sdi.lock() else { return };
        st.sdi_input = canonico;
        let d = win.global::<AppData>();
        if sumar_nuevo != sumar_actual {
            d.set_mov_sdi_sumar(sumar_nuevo);
        }
        d.set_mov_sdi_input(visible.into());
        if let Some(c) = calcular_en_vivo(&st) {
            st.trabajadores_vista = c.trabajadores.clone();
            publicar_ui(&win, &st, &c);
        }
    });

    // Cambiar modo del SDI general (fijar vs sumar): conserva la cantidad y recalcula
    let ui_weak_modo = main_window.as_weak();
    let sess_modo = session.clone();
    app_logic.on_movimientos_cambiar_modo_sdi(move |sumar| {
        let Some(win) = ui_weak_modo.upgrade() else { return };
        let Ok(mut st) = sess_modo.lock() else { return };
        let (_, monto) = propuesta_sdi::separar(&st.sdi_input);
        st.sdi_input = propuesta_sdi::componer(sumar, &monto);
        let d = win.global::<AppData>();
        d.set_mov_sdi_sumar(sumar);
        d.set_mov_sdi_input(monto.into());
        if let Some(c) = calcular_en_vivo(&st) {
            st.trabajadores_vista = c.trabajadores.clone();
            publicar_ui(&win, &st, &c);
        }
    });

    // Cambiar guía
    let ui_weak_guia = main_window.as_weak();
    let sess_guia = session.clone();
    app_logic.on_movimientos_cambiar_guia(move |txt| {
        let Some(win) = ui_weak_guia.upgrade() else { return };
        let Ok(mut st) = sess_guia.lock() else { return };
        st.guia = txt.to_string();
        win.global::<AppData>().set_mov_guia_input(txt);
    });

    // Alternar cuadre automático en último día
    let ui_weak_aj = main_window.as_weak();
    let sess_aj = session.clone();
    app_logic.on_movimientos_toggle_ajustar(move || {
        let Some(win) = ui_weak_aj.upgrade() else { return };
        let Ok(mut st) = sess_aj.lock() else { return };
        st.ajustar = !st.ajustar;
        if st.ajustar {
            if let Some(c) = calcular_en_vivo(&st) {
                if movimientos_salario::desbloquear_ajuste(&c.trabajadores, &mut st.cambios) == 0 {
                    publicar_ui(&win, &st, &c);
                    return;
                }
            }
        }
        if let Some(c) = calcular_en_vivo(&st) {
            publicar_ui(&win, &st, &c);
        }
    });

    // Marcar o desmarcar un movimiento
    let ui_weak_inc = main_window.as_weak();
    let sess_inc = session.clone();
    app_logic.on_movimientos_toggle_incluir(move |clave| {
        let Some(win) = ui_weak_inc.upgrade() else { return };
        let clave_s = clave.to_string();
        let Ok(mut st) = sess_inc.lock() else { return };
        if let Some(calc) = calcular_en_vivo(&st) {
            if let Some(m) = calc.resultado.movimientos.iter().find(|m| m.clave == clave_s) {
                if m.incluido && movimientos_salario::es_ajuste_propio(&calc.trabajadores, m) {
                    st.ajustar = false;
                } else {
                    st.cambios.insert(clave_s, !m.incluido);
                }
            } else {
                let actual = st.cambios.get(&clave_s).copied().unwrap_or(true);
                st.cambios.insert(clave_s, !actual);
            }
        } else {
            let actual = st.cambios.get(&clave_s).copied().unwrap_or(true);
            st.cambios.insert(clave_s, !actual);
        }
        if let Some(c) = calcular_en_vivo(&st) {
            st.trabajadores_vista = c.trabajadores.clone();
            publicar_ui(&win, &st, &c);
        }
    });

    // Abrir panel de edición para una persona (con o sin movimientos)
    let ui_weak_ed = main_window.as_weak();
    let sess_ed = session.clone();
    app_logic.on_movimientos_editar_abrir(move |nss| {
        let Some(win) = ui_weak_ed.upgrade() else { return };
        let nss_s = nss.to_string();
        let nss_k = clave_nss(&nss_s);
        let Ok(st) = sess_ed.lock() else { return };
        let Some(calc) = calcular_en_vivo(&st) else { return };
        let nombre = calc
            .trabajadores
            .iter()
            .find(|t| t.nss == nss_s || clave_nss(&t.nss) == nss_k)
            .map(|t| t.nombre.clone())
            .unwrap_or_default();
        let sdi_guardado = st
            .sdi_por_persona
            .get(&nss_s)
            .or_else(|| st.sdi_por_persona.get(&nss_k))
            .cloned()
            .unwrap_or_default();
        let (editar_sumar, editar_visible) = propuesta_sdi::separar(&sdi_guardado);

        form_errors::limpiar(&win);
        let d = win.global::<AppData>();
        d.set_mov_editar_nss(nss_s.into());
        d.set_mov_editar_paterno(nombre.paterno.into());
        d.set_mov_editar_materno(nombre.materno.into());
        d.set_mov_editar_nombres(nombre.nombres.into());
        d.set_mov_editar_sumar(editar_sumar);
        d.set_mov_editar_sdi_propio(editar_visible.into());
        d.set_mov_editar_abierto(true);
    });

    // Cerrar panel de edición
    let ui_weak_edc = main_window.as_weak();
    app_logic.on_movimientos_editar_cerrar(move || {
        if let Some(win) = ui_weak_edc.upgrade() {
            form_errors::limpiar(&win);
            win.global::<AppData>().set_mov_editar_abierto(false);
        }
    });

    // Guardar edición de persona (nombres en MovimientosGuardados, SDI propio en PapelSdiGuardado)
    let ui_weak_eds = main_window.as_weak();
    let pool_eds = db_pool.clone();
    let sess_eds = session.clone();
    app_logic.on_movimientos_editar_guardar(move || {
        let Some(win) = ui_weak_eds.upgrade() else { return };
        let d = win.global::<AppData>();
        let nss_s = d.get_mov_editar_nss().to_string();
        let nss_k = clave_nss(&nss_s);
        let paterno = d.get_mov_editar_paterno().to_string();
        let materno = d.get_mov_editar_materno().to_string();
        let nombres = d.get_mov_editar_nombres().to_string();
        let sdi_raw = d.get_mov_editar_sdi_propio().to_string();
        let editar_sumar = d.get_mov_editar_sumar() || sdi_raw.trim().starts_with('+');
        let sdi_canonico = propuesta_sdi::componer(editar_sumar, &sdi_raw);

        let mut errs = ErroresFormulario::new();
        let nombre_ok = match validar_nombre_editado(&paterno, &materno, &nombres) {
            Ok(n) => Some(n),
            Err(ne) => {
                for (c, m) in ne.campos() {
                    errs.agregar(c, m.clone());
                }
                None
            }
        };
        let sdi_ok = match validar_sdi_propio(&sdi_canonico) {
            Ok(v) => Some(v),
            Err(msg) => {
                errs.agregar("mov_edit_sdi_propio", msg);
                None
            }
        };
        if !errs.is_empty() {
            form_errors::mostrar_errores(&win, &errs);
            return;
        }
        form_errors::limpiar(&win);

        let Ok(mut st) = sess_eds.lock() else { return };
        if let Some(n) = nombre_ok {
            st.nombres.remove(&nss_s);
            st.nombres.insert(nss_k.clone(), n);
        }
        if let Some(sdi_opt) = sdi_ok {
            st.sdi_por_persona.remove(&nss_s);
            st.sdi_por_persona.remove(&nss_k);
            if let Some(val) = sdi_opt {
                st.sdi_por_persona.insert(nss_k, val);
            }
        }
        persistir_estado(&pool_eds, &st);
        if let Some(c) = calcular_en_vivo(&st) {
            st.trabajadores_vista = c.trabajadores.clone();
            publicar_ui(&win, &st, &c);
        }
        d.set_mov_editar_abierto(false);
    });

    // Panel «Salario por persona»
    let ui_weak_pa = main_window.as_weak();
    let sess_pa = session.clone();
    app_logic.on_movimientos_personas_abrir(move || {
        let Some(win) = ui_weak_pa.upgrade() else { return };
        form_errors::limpiar(&win);
        let d = win.global::<AppData>();
        let Ok(mut st) = sess_pa.lock() else { return };
        st.marcadas.clear();
        st.filtro.clear();
        if st.trabajadores_vista.is_empty() && st.id_revision.is_some() {
            if let Some(c) = calcular_en_vivo(&st) {
                st.trabajadores_vista = c.trabajadores;
            }
        }
        d.set_mov_personas_filtro("".into());
        d.set_mov_personas_modo(0);
        d.set_mov_personas_monto("".into());
        d.set_mov_personas_aviso("".into());
        publicar_personas_ui(&win, &st);
        d.set_mov_personas_abierto(true);
    });

    let ui_weak_pc = main_window.as_weak();
    let sess_pc = session.clone();
    app_logic.on_movimientos_personas_cerrar(move || {
        if let Ok(mut st) = sess_pc.lock() {
            st.marcadas.clear();
            st.filtro.clear();
        }
        if let Some(win) = ui_weak_pc.upgrade() {
            form_errors::limpiar(&win);
            let d = win.global::<AppData>();
            d.set_mov_personas_filtro("".into());
            d.set_mov_personas_monto("".into());
            d.set_mov_personas_aviso("".into());
            d.set_mov_personas_marcadas(0);
            d.set_mov_personas_abierto(false);
        }
    });

    let ui_weak_pf = main_window.as_weak();
    let sess_pf = session.clone();
    app_logic.on_movimientos_personas_filtrar(move |txt| {
        let Some(win) = ui_weak_pf.upgrade() else { return };
        let Ok(mut st) = sess_pf.lock() else { return };
        st.filtro = txt.to_string();
        win.global::<AppData>().set_mov_personas_filtro(txt);
        publicar_personas_ui(&win, &st);
    });

    let ui_weak_pm = main_window.as_weak();
    let sess_pm = session.clone();
    app_logic.on_movimientos_personas_marcar(move |nss| {
        let Some(win) = ui_weak_pm.upgrade() else { return };
        form_errors::limpiar(&win);
        let clave = clave_nss(nss.as_str());
        let Ok(mut st) = sess_pm.lock() else { return };
        if !st.marcadas.remove(&clave) {
            st.marcadas.insert(clave);
        }
        publicar_personas_ui(&win, &st);
    });

    let ui_weak_pt = main_window.as_weak();
    let sess_pt = session.clone();
    app_logic.on_movimientos_personas_marcar_todas(move |marcar| {
        let Some(win) = ui_weak_pt.upgrade() else { return };
        form_errors::limpiar(&win);
        let Ok(mut st) = sess_pt.lock() else { return };
        let claves: Vec<String> = filtrar_trabajadores(&st.trabajadores_vista, &st.filtro)
            .into_iter()
            .map(|t| clave_nss(&t.nss))
            .collect();
        for c in claves {
            if marcar {
                st.marcadas.insert(c);
            } else {
                st.marcadas.remove(&c);
            }
        }
        publicar_personas_ui(&win, &st);
    });

    let ui_weak_pap = main_window.as_weak();
    let pool_pap = db_pool.clone();
    let sess_pap = session.clone();
    app_logic.on_movimientos_personas_aplicar(move || {
        let Some(win) = ui_weak_pap.upgrade() else { return };
        let d = win.global::<AppData>();
        let modo = d.get_mov_personas_modo();
        let monto_raw = d.get_mov_personas_monto().to_string();

        let Ok(mut guarda) = sess_pap.lock() else { return };
        let st = &mut *guarda;
        let aviso = match aplicar_a_marcadas(&mut st.sdi_por_persona, &st.marcadas, modo, &monto_raw)
        {
            Ok(msg) => msg,
            Err(ErrorAplicarPersonas::General(msg)) => {
                form_errors::limpiar(&win);
                form_errors::mostrar_error_general(&win, "Revisa tu selección", &msg);
                d.set_mov_personas_aviso("".into());
                return;
            }
            Err(ErrorAplicarPersonas::Monto(msg)) => {
                let mut errs = ErroresFormulario::new();
                errs.agregar("mov_personas_monto", msg);
                form_errors::mostrar_errores(&win, &errs);
                d.set_mov_personas_aviso("".into());
                return;
            }
        };

        st.marcadas.clear();
        persistir_estado(&pool_pap, st);
        if let Some(c) = calcular_en_vivo(st) {
            st.trabajadores_vista = c.trabajadores.clone();
            publicar_ui(&win, st, &c);
        } else {
            publicar_personas_ui(&win, st);
        }
        form_errors::limpiar(&win);
        d.set_mov_personas_monto("".into());
        d.set_mov_personas_aviso(aviso.into());
    });

    // Guardar archivos (valida y pide confirmación si la base no cuadra)
    let ui_weak_save = main_window.as_weak();
    let pool_save = db_pool.clone();
    let sess_save = session.clone();
    app_logic.on_movimientos_guardar_archivos(move || {
        let Some(win) = ui_weak_save.upgrade() else { return };
        let prep = {
            let Ok(st) = sess_save.lock() else { return };
            match preparar_archivos(&st) {
                Ok(p) => p,
                Err(ErrorPreparacion::Campos(errs)) => {
                    form_errors::mostrar_errores(&win, &errs);
                    return;
                }
                Err(ErrorPreparacion::General(msg)) => {
                    form_errors::limpiar(&win);
                    form_errors::mostrar_error_general(&win, "Revisa los datos antes de guardar", &msg);
                    return;
                }
            }
        };
        form_errors::limpiar(&win);

        if !prep.cuadra {
            let dif_sua = prep.base_sua - prep.base_objetivo;
            let msg = format!(
                "La base estimada en el SUA ({}) no cuadra con la base omitida ({}); diferencia: {}. ¿Guardar de todos modos?",
                fmt_dec(prep.base_sua),
                fmt_dec(prep.base_objetivo),
                fmt_dec_con_signo(dif_sua),
            );
            let d = win.global::<AppData>();
            d.set_mov_confirmar_mensaje(msg.into());
            d.set_mov_confirmar_guardar(true);
            return;
        }

        ejecutar_guardado_en_carpeta(&win, &pool_save, &sess_save, prep);
    });

    // Confirmar guardado aunque la base no cuadre
    let ui_weak_cs = main_window.as_weak();
    let pool_cs = db_pool.clone();
    let sess_cs = session.clone();
    app_logic.on_movimientos_confirmar_guardar_si(move || {
        let Some(win) = ui_weak_cs.upgrade() else { return };
        win.global::<AppData>().set_mov_confirmar_guardar(false);
        let prep = {
            let Ok(st) = sess_cs.lock() else { return };
            match preparar_archivos(&st) {
                Ok(p) => p,
                Err(ErrorPreparacion::Campos(errs)) => {
                    form_errors::mostrar_errores(&win, &errs);
                    return;
                }
                Err(ErrorPreparacion::General(msg)) => {
                    form_errors::limpiar(&win);
                    form_errors::mostrar_error_general(&win, "Revisa los datos antes de guardar", &msg);
                    return;
                }
            }
        };
        ejecutar_guardado_en_carpeta(&win, &pool_cs, &sess_cs, prep);
    });

    // Cancelar confirmación
    let ui_weak_cn = main_window.as_weak();
    app_logic.on_movimientos_confirmar_guardar_no(move || {
        if let Some(win) = ui_weak_cn.upgrade() {
            win.global::<AppData>().set_mov_confirmar_guardar(false);
        }
    });

    // Exportar escrito «MOV AFIL» en Word (.docx)
    let ui_weak_doc = main_window.as_weak();
    let sess_doc = session.clone();
    app_logic.on_movimientos_exportar_escrito(move || {
        let Some(win) = ui_weak_doc.upgrade() else { return };
        let (datos, out_file, usar_membrete, id_cliente) = {
            let Ok(st) = sess_doc.lock() else { return };
            let d = win.global::<AppData>();
            form_errors::limpiar(&win);
            let datos = DatosMovAfil {
                subdelegacion: st.meta.subdelegacion.trim().to_string(),
                razon_social: st.meta.cliente_nombre.trim().to_string(),
                registro: st.meta.rp_registro.trim().to_string(),
                rfc: st.meta.rfc.trim().to_string(),
                folio: st.meta.revision_folio.trim().to_string(),
                representante: st.meta.representante_legal.trim().to_string(),
                fiscal: st.fiscal.clone(),
                lugar: st.lugar.clone(),
                fecha: Some(chrono::Local::now().date_naive()),
            };
            let faltan = datos.faltantes();
            if !faltan.is_empty() {
                form_errors::mostrar_error_general(
                    &win,
                    "Faltan datos para el escrito MOV AFIL",
                    &format!(
                        "No se puede generar el escrito MOV AFIL porque faltan los siguientes datos: {}.",
                        faltan.join(", ")
                    ),
                );
                return;
            }
            let out_file = temporales::subdir("reportes")
                .join(movafil_escrito::nombre_archivo(&st.meta.revision_folio));
            let usar_membrete = d.get_mov_tiene_membrete() && d.get_mov_usar_membrete();
            (datos, out_file, usar_membrete, st.id_cliente)
        };

        ejecutar_con_avance(
            &win,
            "Generando escrito MOV AFIL",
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
                movafil_escrito::exportar(&out_file, &datos, memb.as_ref())?;
                Ok(out_file)
            },
            move |win, resultado| match resultado {
                Ok(out_file) => match temporales::guardar_como(
                    &out_file,
                    "Guardar escrito MOV AFIL",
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

    // SAIIA-01 en PDF sobre el formato oficial (operados y erróneos los llena el IMSS)
    let ui_weak_saiia = main_window.as_weak();
    let sess_saiia = session.clone();
    app_logic.on_movimientos_exportar_saiia(move || {
        let Some(win) = ui_weak_saiia.upgrade() else { return };
        form_errors::limpiar(&win);
        let (datos, out_file) = {
            let Ok(st) = sess_saiia.lock() else { return };
            if !tiene_movimientos_incluidos(&st) {
                form_errors::mostrar_error_general(
                    &win,
                    "No hay movimientos incluidos",
                    "No se puede generar el SAIIA-01 porque no hay ningún movimiento incluido.",
                );
                return;
            }
            let datos = DatosSaiia {
                delegacion: st.meta.delegacion.trim().to_string(),
                subdelegacion: st.meta.subdelegacion.trim().to_string(),
                razon_social: st.meta.cliente_nombre.trim().to_string(),
                registro: st.meta.rp_registro.trim().to_string(),
                representante: st.meta.representante_legal.trim().to_string(),
                fecha: Some(chrono::Local::now().date_naive()),
            };
            let nombre = saiia01_pdf::nombre_archivo(&st.meta.revision_folio);
            (datos, temporales::subdir("reportes").join(nombre))
        };
        let faltan = datos.faltantes();
        if !faltan.is_empty() {
            form_errors::mostrar_error_general(
                &win,
                "Faltan datos para el SAIIA-01",
                &format!("Captura en Clientes o en Registros patronales: {}.", faltan.join(", ")),
            );
            return;
        }
        ejecutar_con_avance(
            &win,
            "Generando SAIIA-01",
            "Llenando el formato oficial del IMSS…",
            move || -> Result<(PathBuf, Vec<String>), String> {
                let pdf = saiia01_pdf::generar(&datos)?;
                if let Some(carpeta) = out_file.parent() {
                    std::fs::create_dir_all(carpeta)
                        .map_err(|e| format!("No se pudo crear la carpeta temporal: {e}"))?;
                }
                std::fs::write(&out_file, &pdf.bytes)
                    .map_err(|e| format!("No se pudo escribir el archivo temporal: {e}"))?;
                Ok((out_file, pdf.ajustados))
            },
            |win, resultado| match resultado {
                Ok((out_file, ajustados)) => {
                    let guardado = temporales::guardar_como(&out_file, "Guardar SAIIA-01", FILTRO_PDF);
                    let _ = std::fs::remove_file(&out_file);
                    match guardado {
                        Ok(Some(destino)) => {
                            let msg = mensaje_guardado_saiia(&destino, &ajustados);
                            mostrar_guardado_con_recordatorio(win, &msg);
                            if let Some(carpeta) = destino.parent() {
                                crate::open_folder_in_os(carpeta);
                            }
                        }
                        Ok(None) => crate::show_toast_message(win, "No se guardó el SAIIA-01."),
                        Err(e) => form_errors::mostrar_error_general(win, "No se pudo guardar el SAIIA-01", &e),
                    }
                }
                Err(e) => form_errors::mostrar_error_general(win, "No se pudo generar el SAIIA-01", &e),
            },
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn ruta_libre_y_escritura_no_sobrescriben() {
        let dir = tempfile::tempdir().unwrap();
        let base = "MODIFICACION ASC 223";

        let r1 = ruta_libre(dir.path(), base);
        assert_eq!(r1.file_name().unwrap(), "MODIFICACION ASC 223");

        let e1 = escribir_sin_sobrescribir(dir.path(), base, b"PRIMERO").unwrap();
        assert_eq!(e1.file_name().unwrap(), "MODIFICACION ASC 223");

        let r2 = ruta_libre(dir.path(), base);
        assert_eq!(r2.file_name().unwrap(), "MODIFICACION ASC 223 (2)");

        let e2 = escribir_sin_sobrescribir(dir.path(), base, b"SEGUNDO").unwrap();
        assert_eq!(e2.file_name().unwrap(), "MODIFICACION ASC 223 (2)");

        let e3 = escribir_sin_sobrescribir(dir.path(), base, b"TERCERO").unwrap();
        assert_eq!(e3.file_name().unwrap(), "MODIFICACION ASC 223 (3)");

        assert_eq!(fs::read(&e1).unwrap(), b"PRIMERO");
        assert_eq!(fs::read(&e2).unwrap(), b"SEGUNDO");
        assert_eq!(fs::read(&e3).unwrap(), b"TERCERO");
    }

    #[test]
    fn interpreta_sdi_propio_y_guia() {
        assert_eq!(validar_sdi_propio("").unwrap(), None);
        assert_eq!(validar_sdi_propio("   ").unwrap(), None);
        assert_eq!(validar_sdi_propio("+").unwrap(), None);
        assert_eq!(validar_sdi_propio(" + ").unwrap(), None);
        assert_eq!(validar_sdi_propio("365.50").unwrap(), Some("365.50".into()));
        assert_eq!(validar_sdi_propio("+100.00").unwrap(), Some("+100.00".into()));
        assert_eq!(validar_sdi_propio(" $1,250.00 ").unwrap(), Some("$1,250.00".into()));
        assert!(validar_sdi_propio("0").is_err());
        assert!(validar_sdi_propio("+0.00").is_err());
        assert!(validar_sdi_propio("-10").is_err());
        assert!(validar_sdi_propio("+-10").is_err());
        assert!(validar_sdi_propio("abc").is_err());

        assert_eq!(validar_guia("03405").unwrap(), "03405");
        assert!(validar_guia("3405").is_err());
        assert!(validar_guia("0340A").is_err());
    }

    fn trabajador_prueba(
        nss: &str,
        paterno: &str,
        materno: &str,
        nombres: &str,
        dias: Vec<NaiveDate>,
        sdi_mes: BTreeMap<(i32, u32), Decimal>,
        sdi_propuesto: Decimal,
        aumento: Option<Decimal>,
    ) -> Trabajador {
        Trabajador {
            nss: nss.into(),
            nombre: NombrePartido {
                paterno: paterno.into(),
                materno: materno.into(),
                nombres: nombres.into(),
            },
            dias,
            sdi_mes,
            sdi_propuesto,
            aumento,
            bajas: Vec::new(),
            altas: Vec::new(),
            otras: Vec::new(),
            fin_obra: None,
        }
    }

    #[test]
    fn filtra_trabajadores_sin_mayusculas_ni_acentos() {
        let d1 = NaiveDate::from_ymd_opt(2026, 5, 1).unwrap();
        let lista = vec![
            trabajador_prueba("10-00-00-0001-1", "PÉREZ", "GÓMEZ", "LUIS ÁNGEL", vec![d1], BTreeMap::new(), Decimal::ZERO, None),
            trabajador_prueba("10000000022", "HERNÁNDEZ", "LÓPEZ", "SOFÍA", vec![d1], BTreeMap::new(), Decimal::ZERO, None),
            trabajador_prueba("10000000033", "RAMÍREZ", "TORRES", "DIEGO", vec![d1], BTreeMap::new(), Decimal::ZERO, None),
        ];

        assert_eq!(filtrar_trabajadores(&lista, "").len(), 3);
        let por_nombre = filtrar_trabajadores(&lista, "angel perez");
        assert_eq!(por_nombre.len(), 1);
        assert_eq!(por_nombre[0].nss, "10-00-00-0001-1");
        let por_nss = filtrar_trabajadores(&lista, "00022");
        assert_eq!(por_nss.len(), 1);
        assert_eq!(por_nss[0].nss, "10000000022");
        let por_nss_guiones = filtrar_trabajadores(&lista, "10-00-00-0001");
        assert_eq!(por_nss_guiones.len(), 1);
        assert!(filtrar_trabajadores(&lista, "inexistente").is_empty());
    }

    #[test]
    fn aplica_a_marcadas_sumar_fijar_y_volver_al_general() {
        let mut mapa = BTreeMap::from([
            ("10-00-00-0001-1".to_string(), "310.00".to_string()),
            ("10000000022".to_string(), "320.00".to_string()),
        ]);

        // Sin marcadas
        assert_eq!(
            aplicar_a_marcadas(&mut mapa, &BTreeSet::new(), 1, "100"),
            Err(ErrorAplicarPersonas::General("Marca al menos a una persona.".into()))
        );

        // Sumar 100 a dos personas (reemplaza la clave vieja con guiones)
        let dos = BTreeSet::from(["10000000011".to_string(), "10000000022".to_string()]);
        assert_eq!(
            aplicar_a_marcadas(&mut mapa, &dos, 1, "100").unwrap(),
            "Se sumaron $100.00 al SDI de 2 personas."
        );
        assert!(!mapa.contains_key("10-00-00-0001-1"));
        assert_eq!(mapa.get("10000000011").map(String::as_str), Some("+100.00"));
        assert_eq!(mapa.get("10000000022").map(String::as_str), Some("+100.00"));

        // Sumar 50 a otra (singular)
        let tres = BTreeSet::from(["10000000033".to_string()]);
        assert_eq!(
            aplicar_a_marcadas(&mut mapa, &tres, 1, "50").unwrap(),
            "Se sumaron $50.00 al SDI de 1 persona."
        );
        assert_eq!(mapa.get("10000000033").map(String::as_str), Some("+50.00"));

        // Fijar 350 a otra (singular)
        let cuatro = BTreeSet::from(["10000000044".to_string()]);
        assert_eq!(
            aplicar_a_marcadas(&mut mapa, &cuatro, 0, "350").unwrap(),
            "El SDI de 1 persona quedó en $350.00."
        );
        assert_eq!(mapa.get("10000000044").map(String::as_str), Some("350.00"));

        // Fijar 380 a dos (plural)
        assert_eq!(
            aplicar_a_marcadas(&mut mapa, &dos, 0, "380").unwrap(),
            "El SDI de 2 personas quedó en $380.00."
        );

        // Volver al general (plural y singular)
        assert_eq!(
            aplicar_a_marcadas(&mut mapa, &dos, 2, "").unwrap(),
            "2 personas usan ahora el salario general."
        );
        assert!(!mapa.contains_key("10000000011"));
        assert!(!mapa.contains_key("10000000022"));
        assert_eq!(
            aplicar_a_marcadas(&mut mapa, &tres, 2, "").unwrap(),
            "1 persona usa ahora el salario general."
        );
        assert!(!mapa.contains_key("10000000033"));

        // Monto inválido o cero
        assert!(matches!(
            aplicar_a_marcadas(&mut mapa, &cuatro, 1, "0"),
            Err(ErrorAplicarPersonas::Monto(_))
        ));
        assert!(matches!(
            aplicar_a_marcadas(&mut mapa, &cuatro, 0, "abc"),
            Err(ErrorAplicarPersonas::Monto(_))
        ));
    }

    #[test]
    fn textos_de_rango_propuesta_y_motivo_con_aumento() {
        let d = |s: &str| s.parse::<Decimal>().unwrap();
        let may = NaiveDate::from_ymd_opt(2026, 5, 1).unwrap();
        let jun = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();

        assert_eq!(texto_rango([]), "—");
        assert_eq!(texto_rango([Decimal::ZERO]), "—");
        assert_eq!(texto_rango([d("257.37"), d("257.37")]), "$257.37");
        assert_eq!(texto_rango([d("257.37"), d("280.00")]), "$257.37 a $280.00");

        let t_aum = trabajador_prueba(
            "10000000011",
            "PEREZ",
            "GOMEZ",
            "LUIS",
            vec![may, jun],
            BTreeMap::from([((2026, 5), d("257.37")), ((2026, 6), d("280.00"))]),
            Decimal::ZERO,
            Some(d("100.00")),
        );
        assert_eq!(sdi_cotizado_rango(&t_aum), "$257.37 a $280.00");
        assert_eq!(sdi_resultante_rango(&t_aum), "$357.37 a $380.00");
        assert!(!motivo_sin_movimientos(&t_aum).contains("menor o igual"));

        let t_fijo = trabajador_prueba(
            "10000000022",
            "LOPEZ",
            "RUIZ",
            "ANA",
            vec![may],
            BTreeMap::from([((2026, 5), d("320.00"))]),
            d("300.00"),
            None,
        );
        assert!(motivo_sin_movimientos(&t_fijo).contains("menor o igual al cotizado ($320.00)"));

        let por_per = HashMap::from([
            ("10000000011".to_string(), PropuestaSdi::Aumento(d("100"))),
            ("10000000022".to_string(), PropuestaSdi::Fijo(d("350"))),
        ]);
        let general = PropuestaSdi::Aumento(d("50"));
        assert_eq!(texto_propuesta("10-00-00-0001-1", general, &por_per), ("+$100.00".into(), true));
        assert_eq!(texto_propuesta("10000000022", general, &por_per), ("Fijo $350.00".into(), true));
        assert_eq!(texto_propuesta("10000000033", general, &por_per), ("+$50.00 (general)".into(), false));
        assert_eq!(
            texto_propuesta("10000000033", PropuestaSdi::Ninguna, &por_per),
            ("Sin cambio".into(), false)
        );
    }

    #[test]
    fn valida_nombre_editado_reglas_sua() {
        let ok = validar_nombre_editado("pérez", "gómez", "luis ángel").unwrap();
        assert_eq!(ok.paterno, "PEREZ");
        assert_eq!(ok.materno, "GOMEZ");
        assert_eq!(ok.nombres, "LUIS ANGEL");

        let enie = validar_nombre_editado("peña", "mu/oz", "iñigo #1").unwrap();
        assert_eq!(enie.paterno, "PE#A");
        assert_eq!(enie.materno, "MU#OZ");
        assert_eq!(enie.nombres, "I#IGO #1");

        let e1 = validar_nombre_editado("", "GOMEZ", "LUIS").unwrap_err();
        assert!(e1.tiene("mov_edit_paterno"));
        assert!(!e1.tiene("mov_edit_nombres"));

        let largo = "A".repeat(28);
        let e2 = validar_nombre_editado(&largo, "", "LUIS").unwrap_err();
        assert!(e2.tiene("mov_edit_paterno"));
    }

    #[test]
    fn preparar_archivos_separa_errores_de_campo_y_generales() {
        let mut st = MovimientosSessionState {
            guia: "123".into(),
            sdi_input: "350.00".into(),
            ..Default::default()
        };
        match preparar_archivos(&st) {
            Err(ErrorPreparacion::Campos(errs)) => assert!(errs.tiene("mov_guia")),
            otro => panic!("esperaba error de campo, obtuve {otro:?}"),
        }

        st.guia = "03405".into();
        match preparar_archivos(&st) {
            Err(ErrorPreparacion::General(msg)) => assert!(msg.contains("revisión")),
            otro => panic!("esperaba error general, obtuve {otro:?}"),
        }

        st.id_revision = Some(Uuid::from_u128(1));
        match preparar_archivos(&st) {
            Err(ErrorPreparacion::General(msg)) => assert!(msg.contains("movimientos marcados")),
            otro => panic!("esperaba error general, obtuve {otro:?}"),
        }
    }

    #[test]
    fn fmt_dec_con_signo_muestra_limites_sua() {
        use std::str::FromStr;
        assert_eq!(fmt_dec_con_signo(Decimal::from_str("0.00").unwrap()), "$0.00");
        assert_eq!(fmt_dec_con_signo(Decimal::from_str("-0.00").unwrap()), "$0.00");
        assert_eq!(fmt_dec_con_signo(Decimal::from_str("-0.01").unwrap()), "-$0.01");
        assert_eq!(fmt_dec_con_signo(Decimal::from_str("10.00").unwrap()), "+$10.00");
        assert_eq!(fmt_dec_con_signo(Decimal::from_str("10.01").unwrap()), "+$10.01");
    }

    #[test]
    fn saiia_mensaje_incluye_ajustados_y_bloquea_sin_movimientos() {
        let ruta = Path::new("SAIIA-01 42.pdf");
        assert_eq!(
            mensaje_guardado_saiia(ruta, &[]),
            "SAIIA-01 guardado: SAIIA-01 42.pdf."
        );
        assert_eq!(
            mensaje_guardado_saiia(ruta, &["delegación".into(), "razón social".into()]),
            "SAIIA-01 guardado: SAIIA-01 42.pdf. Se redujo la letra de: delegación, razón social."
        );

        let vacio = MovimientosSessionState::default();
        assert!(!tiene_movimientos_incluidos(&vacio));

        let sin_movs = MovimientosSessionState {
            id_revision: Some(Uuid::from_u128(1)),
            ..Default::default()
        };
        assert!(!tiene_movimientos_incluidos(&sin_movs));
    }
}
