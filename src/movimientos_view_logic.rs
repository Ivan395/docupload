//! Lógica de interfaz del modal «Movimientos ASC/DESC» (vista de Nóminas).
//!
//! Carga en segundo plano los datos de la revisión, el calendario de obra, el código de
//! subdelegación y lo recordado en `sync_estado`. Recalcula al escribir sin tocar la base
//! en el hilo de la interfaz, permite editar nombres y SDI propio por persona y guarda los
//! archivos ASCII tipo 07 sin sobrescribir archivos existentes.

use std::collections::{BTreeMap, HashSet};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use uuid::Uuid;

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
use crate::file_dialog::{self, DialogResult};
use crate::form_errors::{self, ErroresFormulario};
use crate::movimientos_salario::{self, Resultado, Tipo, Trabajador};
use crate::nominas_view_logic::fmt_money;
use crate::operacion_ui::ejecutar_con_avance;
use crate::papel_trabajo::{self, PapelTrabajo, FACTOR_INTEGRACION_MINIMO};
use crate::papel_trabajo_view_logic::{
    parsear_factor_integracion, parsear_sdi_por_persona, parsear_sdi_propuesto,
};
use crate::sua_export::clean_ascii_sua;
use crate::{AppData, AppLogic, MainWindow, MovimientoFila, MovimientoSinPersona};

#[derive(Default)]
struct MovimientosSessionState {
    id_revision: Option<Uuid>,
    meta: ReporteFinalHeaderMeta,
    liquidaciones: Vec<ReporteLiquidacionRowDb>,
    nominas: Vec<NominaReporteRowDb>,
    percepcion_headers: Vec<String>,
    percepciones_por_nomina: std::collections::HashMap<Uuid, Vec<f64>>,
    calendario: CalendarioObra,
    sdi_input: String,
    factor_input: String,
    sdi_por_persona: BTreeMap<String, String>,
    guia: String,
    ajustar: bool,
    nombres: BTreeMap<String, NombrePartido>,
    cambios: BTreeMap<String, bool>,
}

struct DatosMovimientosDb {
    id_revision: Uuid,
    meta: ReporteFinalHeaderMeta,
    liquidaciones: Vec<ReporteLiquidacionRowDb>,
    nominas: Vec<NominaReporteRowDb>,
    percepcion_headers: Vec<String>,
    percepciones_por_nomina: std::collections::HashMap<Uuid, Vec<f64>>,
    calendario: CalendarioObra,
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

fn clave_nss(nss: &str) -> String {
    let digitos: String = nss.chars().filter(|c| c.is_ascii_digit()).collect();
    if digitos.len() == 11 {
        digitos
    } else {
        nss.trim().to_string()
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

/// Interpreta el SDI propio de una persona: vacío equivale a usar el SDI general (`Ok(None)`).
pub fn validar_sdi_propio(texto: &str) -> Result<Option<String>, String> {
    let t = texto.trim();
    if t.is_empty() {
        return Ok(None);
    }
    let val = parsear_sdi_propuesto(t)?;
    if val <= 0.0 {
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
    let p = clean_ascii_sua(paterno).trim().to_string();
    let m = clean_ascii_sua(materno).trim().to_string();
    let n = clean_ascii_sua(nombres).trim().to_string();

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

fn calcular_en_vivo(st: &MovimientosSessionState) -> Option<CalculoVista> {
    let id_rev = st.id_revision?;
    let mut avisos_captura = Vec::new();
    let sdi_general = match parsear_sdi_propuesto(&st.sdi_input) {
        Ok(v) => v,
        Err(_) => {
            avisos_captura.push(
                "El salario propuesto no es un número válido: las cifras no lo toman en cuenta."
                    .to_string(),
            );
            0.0
        }
    };
    let sdi_por_persona = parsear_sdi_por_persona(&st.sdi_por_persona);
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
    );
    let resultado = movimientos_salario::calcular(&trabajadores, objetivo, st.ajustar, &st.cambios);

    Some(CalculoVista {
        papel,
        trabajadores,
        resultado,
        avisos_captura,
    })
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
            sdi_propuesto: if t.sdi_propuesto > Decimal::ZERO {
                fmt_dec(t.sdi_propuesto).into()
            } else {
                "—".into()
            },
            detalle: motivo_sin_movimientos(t).into(),
        })
        .collect();

    let mut avisos: Vec<SharedString> = Vec::new();
    avisos.extend(calc.avisos_captura.iter().cloned().map(Into::into));
    avisos.extend(calc.resultado.avisos.iter().cloned().map(Into::into));
    avisos.extend(calc.papel.avisos().into_iter().map(Into::into));
    avisos.extend(
        movimientos_salario::avisos_de_nombres(&calc.trabajadores)
            .into_iter()
            .map(Into::into),
    );

    d.set_mov_ajustar(st.ajustar);
    d.set_mov_base_objetivo_str(fmt_dec(calc.resultado.base_objetivo).into());
    d.set_mov_base_resultante_str(fmt_dec(calc.resultado.base_resultante).into());
    d.set_mov_diferencia_str(fmt_dec(calc.resultado.diferencia).into());
    d.set_mov_cuadra(calc.resultado.diferencia == Decimal::ZERO);
    d.set_mov_asc_count(asc_count);
    d.set_mov_desc_count(desc_count);
    d.set_mov_avisos(ModelRc::new(VecModel::from(avisos)));
    d.set_mov_filas(ModelRc::new(VecModel::from(filas)));
    d.set_mov_sin_movimientos(ModelRc::new(VecModel::from(sin_mov)));
}

#[derive(Debug)]
struct ArchivosPreparados {
    asc: Option<String>,
    desc: Option<String>,
    nombre_asc: String,
    nombre_desc: String,
    diferencia: Decimal,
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
    if parsear_sdi_propuesto(&st.sdi_input).is_err() {
        errs.agregar(
            "mov_sdi_propuesto",
            "Formato inválido: escribe un número, por ejemplo 350 o 350.50.",
        );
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
        diferencia: calc.resultado.diferencia,
    })
}

fn ejecutar_guardado_en_carpeta(
    win: &MainWindow,
    pool: &Option<Arc<DbPool>>,
    sess: &Arc<Mutex<MovimientosSessionState>>,
    prep: ArchivosPreparados,
) {
    let dir = match file_dialog::pick_folder("Elegir carpeta para guardar los archivos ASC y DESC") {
        DialogResult::Seleccionado(d) => d,
        DialogResult::Cancelado => return,
        DialogResult::Error(e) => {
            crate::show_toast_message(win, &format!("No se pudo abrir la carpeta: {e}"));
            return;
        }
    };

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

    if let Ok(st) = sess.lock() {
        persistir_estado(pool, &st);
    }

    win.global::<AppData>().set_mov_confirmar_guardar(false);
    crate::show_toast_message(win, &partes_msg.join(" · "));
    crate::open_folder_in_os(&dir);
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
                let (meta, _) = fetch_reporte_header_y_periodo(&mut client, id_rev)?;
                let calendario = cargar_calendario(&mut client, alcance)?;
                let codigo_subdelegacion: String = client
                    .query_opt(
                        "SELECT COALESCE(rp.codigo_subdelegacion, '') \
                         FROM revisiones r \
                         LEFT JOIN registros_patronales rp ON rp.id = r.id_registro_patronal \
                         WHERE r.id = $1",
                        &[&id_rev],
                    )
                    .map_err(|e| crate::db::schema::format_pg_error(&e))?
                    .map(|f| f.get::<_, String>(0))
                    .unwrap_or_default();

                let sdi_guardado = corp02_datos::leer_papel_sdi(&mut client, id_rev).ok().flatten();
                let mov_guardado = corp02_datos::leer_movimientos(&mut client, id_rev).ok().flatten();

                Ok(DatosMovimientosDb {
                    id_revision: id_rev,
                    meta,
                    liquidaciones,
                    nominas,
                    percepcion_headers,
                    percepciones_por_nomina,
                    calendario,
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

                    let (subtitulo, calc) = {
                        let Ok(mut st) = sess.lock() else { return };
                        st.id_revision = Some(datos.id_revision);
                        st.meta = datos.meta;
                        st.liquidaciones = datos.liquidaciones;
                        st.nominas = datos.nominas;
                        st.percepcion_headers = datos.percepcion_headers;
                        st.percepciones_por_nomina = datos.percepciones_por_nomina;
                        st.calendario = datos.calendario;
                        st.sdi_input = sdi_init.clone();
                        st.factor_input = factor_init;
                        st.sdi_por_persona = sdi_por_persona_init;
                        st.guia = guia_init.clone();
                        st.ajustar = mov_g.ajustar;
                        st.nombres = mov_g.nombres;
                        st.cambios = mov_g.cambios;
                        (construir_subtitulo(&st.meta), calcular_en_vivo(&st))
                    };

                    form_errors::limpiar(win);
                    let d = win.global::<AppData>();
                    d.set_mov_subtitulo(subtitulo.into());
                    d.set_mov_sdi_input(sdi_init.into());
                    d.set_mov_guia_input(guia_init.into());
                    d.set_mov_editar_abierto(false);
                    d.set_mov_confirmar_guardar(false);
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
        if let Ok(st) = sess_close.lock() {
            persistir_estado(&pool_close, &st);
        }
        if let Some(win) = ui_weak_close.upgrade() {
            form_errors::limpiar(&win);
            let d = win.global::<AppData>();
            d.set_mov_confirmar_guardar(false);
            d.set_mov_editar_abierto(false);
            d.set_mov_mostrar(false);
        }
    });

    // Cambiar SDI general: recalcula en vivo sin tocar BD
    let ui_weak_sdi = main_window.as_weak();
    let sess_sdi = session.clone();
    app_logic.on_movimientos_cambiar_sdi(move |txt| {
        let Some(win) = ui_weak_sdi.upgrade() else { return };
        let Ok(mut st) = sess_sdi.lock() else { return };
        st.sdi_input = txt.to_string();
        win.global::<AppData>().set_mov_sdi_input(txt);
        if let Some(c) = calcular_en_vivo(&st) {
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
        let sdi_propio = st
            .sdi_por_persona
            .get(&nss_s)
            .or_else(|| st.sdi_por_persona.get(&nss_k))
            .cloned()
            .unwrap_or_default();

        form_errors::limpiar(&win);
        let d = win.global::<AppData>();
        d.set_mov_editar_nss(nss_s.into());
        d.set_mov_editar_paterno(nombre.paterno.into());
        d.set_mov_editar_materno(nombre.materno.into());
        d.set_mov_editar_nombres(nombre.nombres.into());
        d.set_mov_editar_sdi_propio(sdi_propio.into());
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
        let sdi_ok = match validar_sdi_propio(&sdi_raw) {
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
            publicar_ui(&win, &st, &c);
        }
        d.set_mov_editar_abierto(false);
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

        if prep.diferencia != Decimal::ZERO {
            let msg = format!(
                "La base no cuadra por {}. ¿Guardar de todos modos?",
                fmt_dec(prep.diferencia)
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
        assert_eq!(validar_sdi_propio("365.50").unwrap(), Some("365.50".into()));
        assert_eq!(validar_sdi_propio(" $1,250.00 ").unwrap(), Some("$1,250.00".into()));
        assert!(validar_sdi_propio("0").is_err());
        assert!(validar_sdi_propio("-10").is_err());
        assert!(validar_sdi_propio("abc").is_err());

        assert_eq!(validar_guia("03405").unwrap(), "03405");
        assert!(validar_guia("3405").is_err());
        assert!(validar_guia("0340A").is_err());
    }

    #[test]
    fn valida_nombre_editado_reglas_sua() {
        let ok = validar_nombre_editado("pérez", "gómez", "luis ángel").unwrap();
        assert_eq!(ok.paterno, "PEREZ");
        assert_eq!(ok.materno, "GOMEZ");
        assert_eq!(ok.nombres, "LUIS ANGEL");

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
}
