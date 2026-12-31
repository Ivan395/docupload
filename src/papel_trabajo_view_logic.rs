//! Lógica de interfaz del modal «Papel de trabajo» (vista de Nóminas).
//!
//! Carga en segundo plano las liquidaciones, nóminas, percepciones y encabezado de la revisión
//! elegida, recalcula en vivo al editar el SDI propuesto o el factor de integración y exporta
//! el libro Excel con fórmulas vivas fuera del hilo de la interfaz.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use chrono::NaiveDate;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use uuid::Uuid;

use crate::db::corp02_datos::{self, PapelSdiGuardado};
use crate::db::entregables::fetch_reporte_header_y_periodo;
use crate::db::nominas_reporte::{
    fetch_nominas_reporte, fetch_percepciones_por_nomina, sync_reportes_nominas_revision,
    AlcanceNominas, NominaReporteRowDb,
};
use crate::db::prorrateo::decimal_desde_f64;
use crate::db::revisiones::{fetch_obras_by_revision, RegistroObraItem};
use crate::db::reporte_liquidaciones::{
    fetch_reporte_liquidaciones, ReporteFinalHeaderMeta, ReporteLiquidacionRowDb,
};
use crate::db::DbPool;
use crate::form_errors::{self, ErroresFormulario};
use crate::mano_obra::{self, ObraEstimar};
use crate::nominas_view_logic::{fmt_dias, fmt_money};
use crate::operacion_ui::ejecutar_con_avance;
use crate::papel_trabajo::{self, PapelTrabajo, FACTOR_INTEGRACION_MINIMO};
use crate::papel_trabajo_excel;
use crate::papel_trabajo_ioq;
use crate::propuesta_sdi::{self, PropuestaSdi};
use crate::temporales;
use crate::{AppData, AppLogic, MainWindow};

/// Estado en memoria del modal de Papel de trabajo para la revisión cargada.
#[derive(Default)]
struct PapelTrabajoSessionState {
    id_revision: Option<Uuid>,
    meta: ReporteFinalHeaderMeta,
    periodo: Option<(NaiveDate, NaiveDate)>,
    liquidaciones: Vec<ReporteLiquidacionRowDb>,
    nominas: Vec<NominaReporteRowDb>,
    percepcion_headers: Vec<String>,
    percepciones_por_nomina: HashMap<Uuid, Vec<f64>>,
    sdi_input: String,
    factor_input: String,
    sdi_por_persona: BTreeMap<String, String>,
    /// Obras de la revisión con fechas, para la estimación de mano de obra del IMSS.
    obras: Vec<ObraEstimar>,
    /// Avisos de la carga que no dependen de lo que se escribe (p. ej. nóminas sin actualizar).
    avisos_carga: Vec<String>,
}

/// Datos cargados desde la BD en el hilo de trabajo al abrir el modal.
struct DatosPapelTrabajoDb {
    id_revision: Uuid,
    meta: ReporteFinalHeaderMeta,
    periodo: Option<(NaiveDate, NaiveDate)>,
    liquidaciones: Vec<ReporteLiquidacionRowDb>,
    nominas: Vec<NominaReporteRowDb>,
    percepcion_headers: Vec<String>,
    percepciones_por_nomina: HashMap<Uuid, Vec<f64>>,
    sdi_guardado: Option<PapelSdiGuardado>,
    obras: Vec<ObraEstimar>,
    avisos_carga: Vec<String>,
}

fn persistir_sdi_factor(pool: &DbPool, id_rev: Uuid, sdi: &str, factor: &str) {
    match pool.get() {
        Ok(mut client) => {
            let mut datos = corp02_datos::leer_papel_sdi(&mut client, id_rev)
                .ok()
                .flatten()
                .unwrap_or_default();
            datos.sdi_input = sdi.trim().to_string();
            datos.factor_input = factor.trim().to_string();
            if let Err(e) = corp02_datos::guardar_papel_sdi(&mut client, id_rev, &datos) {
                log::warn!("Papel de trabajo: no se pudo recordar SDI/factor: {e}");
            }
        }
        Err(e) => log::warn!("Papel de trabajo: sin conexión para recordar SDI/factor: {e}"),
    }
}

/// Une el modo actual con lo escrito en pantalla. Si el usuario escribe o pega un `+` inicial,
/// activa el modo «Sumar al SDI» y devuelve la cantidad sin el signo para mostrarla.
pub(crate) fn normalizar_entrada_sdi(sumar_actual: bool, texto: &str) -> (bool, String, String) {
    if let Some(resto) = texto.trim_start().strip_prefix('+') {
        let visible = resto.trim_start().to_string();
        let canonico = propuesta_sdi::componer(true, &visible);
        (true, visible, canonico)
    } else {
        let canonico = propuesta_sdi::componer(sumar_actual, texto);
        (sumar_actual, texto.to_string(), canonico)
    }
}

/// Parsea el campo obligatorio de factor de integración.
pub fn parsear_factor_integracion(texto: &str) -> Result<f64, String> {
    let limpio = texto.replace([' ', ','], "");
    if limpio.is_empty() {
        return Err("El factor de integración es obligatorio.".to_string());
    }
    match limpio.parse::<f64>() {
        Ok(v) if v.is_finite() && v >= 1.0 => Ok(v),
        Ok(_) => Err(
            "El factor de integración debe ser mayor o igual a 1.0 (por ejemplo 1.04931507)."
                .to_string(),
        ),
        Err(_) => Err("Formato inválido: escribe un número, por ejemplo 1.04931507.".to_string()),
    }
}

/// Construye el nombre sugerido del archivo: `Papel_Trabajo_<folio>_<fecha>.xlsx`.
pub fn nombre_archivo_papel_trabajo(folio: &str, fecha: NaiveDate) -> String {
    let limpio: String = folio
        .trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' })
        .collect();
    let limpio = limpio.trim_matches('_');
    let segmento = if limpio.is_empty() { "Revision" } else { limpio };
    format!("Papel_Trabajo_{}_{}.xlsx", segmento, fecha.format("%Y-%m-%d"))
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

fn calcular_en_vivo(st: &PapelTrabajoSessionState) -> PapelTrabajo {
    let sdi = propuesta_sdi::parsear(&st.sdi_input).unwrap_or(PropuestaSdi::Ninguna);
    let sdi_por_persona = propuesta_sdi::parsear_por_persona(&st.sdi_por_persona);
    let factor = parsear_factor_integracion(&st.factor_input).unwrap_or(FACTOR_INTEGRACION_MINIMO);
    papel_trabajo::calcular(
        &st.liquidaciones,
        &st.nominas,
        &st.percepcion_headers,
        &st.percepciones_por_nomina,
        sdi,
        &sdi_por_persona,
        factor,
    )
}

/// Avisos por lo que está escrito: con un dato no válido las cifras se calculan sin él y hay que decirlo.
fn avisos_de_captura(sdi: &str, factor: &str) -> Vec<String> {
    let mut avisos = Vec::new();
    if propuesta_sdi::parsear(sdi).is_err() {
        avisos.push("El salario propuesto no es un número válido: las cifras no lo toman en cuenta.".to_string());
    }
    if parsear_factor_integracion(factor).is_err() {
        avisos.push(format!(
            "El factor de integración no es válido: las cifras usan el mínimo de ley ({FACTOR_INTEGRACION_MINIMO})."
        ));
    }
    avisos
}

/// Pasa las obras de la revisión al formato de la estimación. Las que no tienen ambas fechas se avisan.
fn obras_para_estimar(obras: &[RegistroObraItem]) -> (Vec<ObraEstimar>, Vec<String>) {
    let mut listas = Vec::new();
    let mut avisos = Vec::new();
    for o in obras {
        let (Some(inicio), Some(fin)) = (o.fecha_inicio, o.fecha_fin) else {
            avisos.push(format!(
                "Obra {}: faltan sus fechas de inicio o fin; no se estima su mano de obra con la tabla del IMSS.",
                o.numero.trim()
            ));
            continue;
        };
        listas.push(ObraEstimar {
            numero: o.numero.clone(),
            clase: o.clase.clone(),
            tipo_obra: o.tipo_obra.clone(),
            inicio,
            fin,
            superficie_m2: decimal_desde_f64(o.superficie_construido),
            monto: decimal_desde_f64(o.monto.unwrap_or(0.0)),
        });
    }
    (listas, avisos)
}

/// Compara lo que cubre la corrección con lo que el IMSS estimaría con sus tablas (solo informa).
fn avisos_mano_obra(obras: &[ObraEstimar], p: &PapelTrabajo) -> Vec<String> {
    if obras.is_empty() {
        return Vec::new();
    }
    let estimaciones: Vec<_> = obras.iter().map(mano_obra::estimar).collect();
    // `base_omitida` ya incluye las diferencias de salario: se separan para no contarlas dos veces.
    let diferencias = decimal_desde_f64(p.diferencia_salario);
    let omitida = decimal_desde_f64(p.base_omitida) - diferencias;
    mano_obra::comparar(&estimaciones, decimal_desde_f64(p.base_pagada), diferencias, omitida).avisos()
}

fn avisos_extra(st: &PapelTrabajoSessionState, p: &PapelTrabajo) -> Vec<String> {
    st.avisos_carga.iter().cloned().chain(avisos_mano_obra(&st.obras, p)).collect()
}

/// Montos de los recibos con días dentro de la obra: los demás no entran en ninguna hoja.
fn montos_en_obra(st: &PapelTrabajoSessionState) -> HashMap<Uuid, Vec<f64>> {
    st.nominas
        .iter()
        .filter(|n| n.dias_obra.is_some_and(|d| d > 0.0))
        .filter_map(|n| st.percepciones_por_nomina.get(&n.id_nomina).map(|m| (n.id_nomina, m.clone())))
        .collect()
}

fn publicar_resumen_ui(ui: &MainWindow, p: &PapelTrabajo, personas_sdi_propio: usize, extra: Vec<String>) {
    let d = ui.global::<AppData>();
    d.set_papel_trabajo_dias_cedula_str(p.dias_cedula.to_string().into());
    d.set_papel_trabajo_dias_nomina_str(fmt_dias(p.dias_nomina).into());
    d.set_papel_trabajo_base_pagada_str(fmt_money(p.base_pagada).into());
    d.set_papel_trabajo_nomina_obra_str(fmt_money(p.nomina_obra).into());
    d.set_papel_trabajo_nomina_integrada_str(fmt_money(p.nomina_integrada).into());
    d.set_papel_trabajo_diferencia_salario_str(fmt_money(p.diferencia_salario).into());
    d.set_papel_trabajo_base_omitida_str(fmt_money(p.base_omitida).into());
    let sdi_nec = p
        .sdi_necesario()
        .map(fmt_money)
        .unwrap_or_else(|| "-".to_string());
    d.set_papel_trabajo_sdi_necesario_str(sdi_nec.into());
    d.set_papel_trabajo_otras_percepciones_str(fmt_money(p.otras_percepciones).into());

    let aviso_propio = match personas_sdi_propio {
        0 => String::new(),
        1 => "1 persona tiene un salario propuesto propio (se edita en Movimientos ASC/DESC).".to_string(),
        n => format!("{n} personas tienen un salario propuesto propio (se edita en Movimientos ASC/DESC)."),
    };
    d.set_papel_trabajo_aviso_sdi_propio(aviso_propio.into());

    let sdi_canonico = propuesta_sdi::componer(
        d.get_papel_trabajo_sdi_sumar(),
        &d.get_papel_trabajo_sdi_input(),
    );
    let captura = avisos_de_captura(&sdi_canonico, &d.get_papel_trabajo_factor_input());
    let avisos: Vec<SharedString> = captura.into_iter().chain(p.avisos()).chain(extra).map(Into::into).collect();
    d.set_papel_trabajo_avisos(ModelRc::new(VecModel::from(avisos)));
}

/// Conecta los callbacks del modal de Papel de trabajo.
pub fn wire_papel_trabajo_callbacks(
    main_window: &MainWindow,
    db_pool: Option<Arc<DbPool>>,
) {
    let session = Arc::new(Mutex::new(PapelTrabajoSessionState::default()));
    let app_logic = main_window.global::<AppLogic>();

    // Abrir modal: carga datos de la revisión fuera del hilo de la interfaz
    let ui_weak_open = main_window.as_weak();
    let pool_open = db_pool.clone();
    let sess_open = session.clone();
    app_logic.on_papel_trabajo_abrir(move || {
        let Some(win) = ui_weak_open.upgrade() else { return };
        let rev_str = win.global::<AppData>().get_selected_revision_id().to_string();
        let Ok(id_rev) = Uuid::parse_str(rev_str.trim()) else {
            crate::show_toast_message(&win, "Selecciona una revisión para generar el papel de trabajo.");
            return;
        };
        let Some(pool) = pool_open.clone() else {
            crate::show_toast_message(&win, "Sin conexión con la base de datos.");
            return;
        };

        let sess = sess_open.clone();
        ejecutar_con_avance(
            &win,
            "Cargando papel de trabajo",
            "Consultando liquidaciones y nóminas de la revisión…",
            move || -> Result<DatosPapelTrabajoDb, String> {
                let mut client = pool
                    .get()
                    .map_err(|e| format!("Error de conexión a la base de datos: {e}"))?;

                let mut avisos_carga = Vec::new();
                // Sincroniza nóminas de la revisión antes de leer, tolerando modo solo lectura
                if let Err(e) = sync_reportes_nominas_revision(&mut client, id_rev) {
                    if e.contains("SOLO_LECTURA") {
                        log::warn!(
                            "Papel de trabajo: revisión en solo lectura, se omite sincronización de nóminas: {e}"
                        );
                    } else {
                        log::error!("Papel de trabajo: no se pudo sincronizar nóminas: {e}");
                        avisos_carga.push(
                            "No se pudieron actualizar las nóminas de la revisión: las cifras usan los últimos datos guardados.".to_string(),
                        );
                    }
                }

                let alcance = AlcanceNominas::Revision(id_rev);
                let liquidaciones = fetch_reporte_liquidaciones(&mut client, id_rev)?;
                let nominas = fetch_nominas_reporte(&mut client, alcance)?;
                let (percepcion_headers, percepciones_por_nomina) =
                    fetch_percepciones_por_nomina(&mut client, alcance)?;
                let (meta, periodo) = fetch_reporte_header_y_periodo(&mut client, id_rev)?;
                let sdi_guardado = match corp02_datos::leer_papel_sdi(&mut client, id_rev) {
                    Ok(v) => v,
                    Err(e) => {
                        log::warn!("Papel de trabajo: no se pudo leer SDI/factor recordado: {e}");
                        None
                    }
                };

                let obras = match fetch_obras_by_revision(&mut client, &id_rev.to_string()) {
                    Ok(lista) => {
                        let (obras, avisos) = obras_para_estimar(&lista);
                        avisos_carga.extend(avisos);
                        obras
                    }
                    Err(e) => {
                        log::warn!("Papel de trabajo: no se pudieron leer las obras: {e}");
                        Vec::new()
                    }
                };

                Ok(DatosPapelTrabajoDb {
                    id_revision: id_rev,
                    meta,
                    periodo,
                    liquidaciones,
                    nominas,
                    percepcion_headers,
                    percepciones_por_nomina,
                    sdi_guardado,
                    obras,
                    avisos_carga,
                })
            },
            move |win, resultado| match resultado {
                Ok(datos) => {
                    let factor_def = format!("{:.8}", FACTOR_INTEGRACION_MINIMO);
                    let sdi_init = datos
                        .sdi_guardado
                        .as_ref()
                        .map(|g| g.sdi_input.clone())
                        .unwrap_or_default();
                    let sdi_por_persona_init = datos
                        .sdi_guardado
                        .as_ref()
                        .map(|g| g.sdi_por_persona.clone())
                        .unwrap_or_default();
                    let factor_init = datos
                        .sdi_guardado
                        .as_ref()
                        .map(|g| g.factor_input.clone())
                        .filter(|f| !f.trim().is_empty())
                        .unwrap_or(factor_def);
                    let (sdi_sumar, sdi_visible) = propuesta_sdi::separar(&sdi_init);
                    let sdi_canonico = propuesta_sdi::componer(sdi_sumar, &sdi_visible);
                    let (subtitulo, papel, n_propios, avisos_ioq, extra) = {
                        let Ok(mut st) = sess.lock() else { return };
                        st.id_revision = Some(datos.id_revision);
                        st.meta = datos.meta;
                        st.periodo = datos.periodo;
                        st.liquidaciones = datos.liquidaciones;
                        st.nominas = datos.nominas;
                        st.percepcion_headers = datos.percepcion_headers;
                        st.percepciones_por_nomina = datos.percepciones_por_nomina;
                        st.sdi_input = sdi_canonico;
                        st.factor_input = factor_init.clone();
                        st.sdi_por_persona = sdi_por_persona_init;
                        st.obras = datos.obras;
                        st.avisos_carga = datos.avisos_carga;
                        let n_propios = propuesta_sdi::parsear_por_persona(&st.sdi_por_persona).len();
                        let papel = calcular_en_vivo(&st);
                        let hallazgos_ioq = papel_trabajo_ioq::detectar_hallazgos_ioq(
                            &st.percepcion_headers,
                            &montos_en_obra(&st),
                        );
                        let extra = avisos_extra(&st, &papel);
                        let mut avisos_ioq_txt = hallazgos_ioq.avisos();
                        avisos_ioq_txt.extend(papel_trabajo_ioq::avisos_hojas_o(
                            &papel.percepciones_no_integradas,
                        ));
                        let avisos_ioq: Vec<SharedString> =
                            avisos_ioq_txt.into_iter().map(Into::into).collect();
                        (
                            construir_subtitulo(&st.meta),
                            papel,
                            n_propios,
                            avisos_ioq,
                            extra,
                        )
                    };
                    form_errors::limpiar(win);
                    let d = win.global::<AppData>();
                    d.set_papel_trabajo_subtitulo(subtitulo.into());
                    d.set_papel_trabajo_sdi_sumar(sdi_sumar);
                    d.set_papel_trabajo_sdi_input(sdi_visible.into());
                    d.set_papel_trabajo_factor_input(factor_init.into());
                    d.set_papel_trabajo_incluir_ioq(false);
                    d.set_papel_trabajo_avisos_ioq(ModelRc::new(VecModel::from(avisos_ioq)));
                    publicar_resumen_ui(win, &papel, n_propios, extra);
                    d.set_papel_trabajo_mostrar(true);
                }
                Err(e) => {
                    log::error!("Error cargando papel de trabajo: {e}");
                    crate::show_toast_message(win, &format!("No se pudo cargar el papel de trabajo: {e}"));
                }
            },
        );
    });

    // Cerrar modal (recuerda SDI y factor para la próxima apertura)
    let ui_weak_close = main_window.as_weak();
    let pool_close = db_pool.clone();
    let sess_close = session.clone();
    app_logic.on_papel_trabajo_cerrar(move || {
        if let (Some(pool), Ok(st)) = (pool_close.as_ref(), sess_close.lock()) {
            if let Some(id_rev) = st.id_revision {
                persistir_sdi_factor(pool, id_rev, &st.sdi_input, &st.factor_input);
            }
        }
        if let Some(win) = ui_weak_close.upgrade() {
            form_errors::limpiar(&win);
            win.global::<AppData>().set_papel_trabajo_mostrar(false);
        }
    });

    // Cambio en SDI propuesto: recalcula al escribir (un `+` inicial activa «Sumar al SDI»)
    let ui_weak_sdi = main_window.as_weak();
    let sess_sdi = session.clone();
    app_logic.on_papel_trabajo_cambiar_sdi(move |txt| {
        let Some(win) = ui_weak_sdi.upgrade() else { return };
        let sumar_actual = win.global::<AppData>().get_papel_trabajo_sdi_sumar();
        let (sumar_nuevo, visible, canonico) = normalizar_entrada_sdi(sumar_actual, txt.as_str());
        let (papel, n_propios, extra) = {
            let Ok(mut st) = sess_sdi.lock() else { return };
            st.sdi_input = canonico;
            let papel = calcular_en_vivo(&st);
            let extra = avisos_extra(&st, &papel);
            (papel, propuesta_sdi::parsear_por_persona(&st.sdi_por_persona).len(), extra)
        };
        let d = win.global::<AppData>();
        if sumar_nuevo != sumar_actual {
            d.set_papel_trabajo_sdi_sumar(sumar_nuevo);
        }
        d.set_papel_trabajo_sdi_input(visible.into());
        publicar_resumen_ui(&win, &papel, n_propios, extra);
    });

    // Cambio de modo (fijar vs sumar): conserva la cantidad y recalcula
    let ui_weak_modo = main_window.as_weak();
    let sess_modo = session.clone();
    app_logic.on_papel_trabajo_cambiar_modo_sdi(move |sumar| {
        let Some(win) = ui_weak_modo.upgrade() else { return };
        let (monto, papel, n_propios, extra) = {
            let Ok(mut st) = sess_modo.lock() else { return };
            let (_, monto) = propuesta_sdi::separar(&st.sdi_input);
            st.sdi_input = propuesta_sdi::componer(sumar, &monto);
            let papel = calcular_en_vivo(&st);
            let extra = avisos_extra(&st, &papel);
            (monto, papel, propuesta_sdi::parsear_por_persona(&st.sdi_por_persona).len(), extra)
        };
        let d = win.global::<AppData>();
        d.set_papel_trabajo_sdi_sumar(sumar);
        d.set_papel_trabajo_sdi_input(monto.into());
        publicar_resumen_ui(&win, &papel, n_propios, extra);
    });

    // Cambio en factor de integración: recalcula al escribir
    let ui_weak_fac = main_window.as_weak();
    let sess_fac = session.clone();
    app_logic.on_papel_trabajo_cambiar_factor(move |txt| {
        let Some(win) = ui_weak_fac.upgrade() else { return };
        let (papel, n_propios, extra) = {
            let Ok(mut st) = sess_fac.lock() else { return };
            st.factor_input = txt.to_string();
            let papel = calcular_en_vivo(&st);
            let extra = avisos_extra(&st, &papel);
            (papel, propuesta_sdi::parsear_por_persona(&st.sdi_por_persona).len(), extra)
        };
        win.global::<AppData>().set_papel_trabajo_factor_input(txt);
        publicar_resumen_ui(&win, &papel, n_propios, extra);
    });

    // Exportar Excel: valida con form_errors, genera el archivo en segundo plano y guarda con guardar_como
    let ui_weak_exp = main_window.as_weak();
    let pool_exp = db_pool.clone();
    let sess_exp = session.clone();
    app_logic.on_papel_trabajo_exportar(move || {
        let Some(win) = ui_weak_exp.upgrade() else { return };

        let incluir_ioq = win.global::<AppData>().get_papel_trabajo_incluir_ioq();

        let (id_revision, sdi_raw, factor_raw, meta, periodo, papel, hallazgos_ioq, out_file) = {
            let Ok(st) = sess_exp.lock() else { return };
            let mut errores = ErroresFormulario::new();
            let sdi = match propuesta_sdi::parsear(&st.sdi_input) {
                Ok(v) => v,
                Err(msg) => {
                    errores.agregar("sdi_propuesto", msg);
                    PropuestaSdi::Ninguna
                }
            };
            let factor = match parsear_factor_integracion(&st.factor_input) {
                Ok(v) => v,
                Err(msg) => {
                    errores.agregar("factor_integracion", msg);
                    FACTOR_INTEGRACION_MINIMO
                }
            };
            if !errores.is_empty() {
                form_errors::mostrar_errores(&win, &errores);
                return;
            }
            form_errors::limpiar(&win);

            let sdi_por_persona = propuesta_sdi::parsear_por_persona(&st.sdi_por_persona);
            let papel = papel_trabajo::calcular(
                &st.liquidaciones,
                &st.nominas,
                &st.percepcion_headers,
                &st.percepciones_por_nomina,
                sdi,
                &sdi_por_persona,
                factor,
            );
            let hallazgos_ioq = incluir_ioq.then(|| {
                papel_trabajo_ioq::detectar_hallazgos_ioq(
                    &st.percepcion_headers,
                    &montos_en_obra(&st),
                )
            });
            let output_dir = temporales::subdir("reportes");
            let fecha = chrono::Local::now().date_naive();
            let filename = nombre_archivo_papel_trabajo(&st.meta.revision_folio, fecha);
            let out_file = output_dir.join(filename);
            (
                st.id_revision,
                st.sdi_input.clone(),
                st.factor_input.clone(),
                st.meta.clone(),
                st.periodo,
                papel,
                hallazgos_ioq,
                out_file,
            )
        };

        if let (Some(pool), Some(id_rev)) = (pool_exp.as_ref(), id_revision) {
            persistir_sdi_factor(pool, id_rev, &sdi_raw, &factor_raw);
        }

        ejecutar_con_avance(
            &win,
            "Generando papel de trabajo",
            "Construyendo libro de Excel con fórmulas vivas…",
            move || -> Result<PathBuf, String> {
                papel_trabajo_excel::exportar_con_ioq(
                    &out_file,
                    &meta,
                    periodo,
                    &papel,
                    hallazgos_ioq.as_ref(),
                )?;
                Ok(out_file)
            },
            move |win, resultado| match resultado {
                Ok(out_file) => {
                    match temporales::guardar_como(
                        &out_file,
                        "Guardar Papel de Trabajo",
                        temporales::FILTRO_EXCEL,
                    ) {
                        Ok(Some(destino)) => {
                            let _ = std::fs::remove_file(&out_file);
                            win.global::<AppData>().set_papel_trabajo_mostrar(false);
                            crate::show_toast_message(
                                win,
                                &format!("Papel de trabajo guardado: {}", destino.display()),
                            );
                            if let Some(carpeta) = destino.parent() {
                                crate::open_folder_in_os(carpeta);
                            }
                        }
                        Ok(None) => {
                            let _ = std::fs::remove_file(&out_file);
                            crate::show_toast_message(win, "No se guardó el papel de trabajo.");
                        }
                        Err(e) => {
                            log::error!("{e}");
                            form_errors::mostrar_error_general(
                                win,
                                "No se pudo guardar el papel de trabajo",
                                &e,
                            );
                        }
                    }
                }
                Err(e) => {
                    log::error!("Error exportando papel de trabajo: {e}");
                    form_errors::mostrar_error_general(
                        win,
                        "No se pudo generar el papel de trabajo",
                        &e,
                    );
                }
            },
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn papel_trabajo_avisa_de_datos_no_validos() {
        assert!(avisos_de_captura("", "1.04931507").is_empty());
        assert!(avisos_de_captura("350", "1.05").is_empty());
        assert!(avisos_de_captura("+100.00", "1.05").is_empty());
        assert_eq!(avisos_de_captura("abc", "xyz").len(), 2);
        assert_eq!(avisos_de_captura("+-10", "1.05").len(), 1);
    }

    #[test]
    fn papel_trabajo_normaliza_entrada_y_factor() {
        assert_eq!(
            normalizar_entrada_sdi(false, "+100.00"),
            (true, "100.00".into(), "+100.00".into())
        );
        assert_eq!(
            normalizar_entrada_sdi(false, " + 50 "),
            (true, "50 ".into(), "+50".into())
        );
        assert_eq!(
            normalizar_entrada_sdi(true, "100"),
            (true, "100".into(), "+100".into())
        );
        assert_eq!(
            normalizar_entrada_sdi(true, ""),
            (true, "".into(), "+".into())
        );
        assert_eq!(
            normalizar_entrada_sdi(false, "350"),
            (false, "350".into(), "350".into())
        );

        assert_eq!(parsear_factor_integracion("1.04931507").unwrap(), 1.04931507);
        assert!(parsear_factor_integracion("").is_err());
        assert!(parsear_factor_integracion("0.5").is_err());
        assert!(parsear_factor_integracion("xyz").is_err());
    }

    #[test]
    fn papel_trabajo_nombre_archivo_limpia_folio() {
        let fecha = NaiveDate::from_ymd_opt(2026, 4, 15).unwrap();
        assert_eq!(
            nombre_archivo_papel_trabajo("0000/PRU/2026/0001", fecha),
            "Papel_Trabajo_0000_PRU_2026_0001_2026-04-15.xlsx"
        );
        assert_eq!(
            nombre_archivo_papel_trabajo("  ", fecha),
            "Papel_Trabajo_Revision_2026-04-15.xlsx"
        );
    }

    #[test]
    fn mano_obra_no_cuenta_dos_veces_las_diferencias_y_avisa_obras_sin_fechas() {
        let obra = |numero: &str, inicio| RegistroObraItem {
            numero: numero.into(),
            clase: "PRIVADA".into(),
            tipo_obra: "Contratos de mano de obra".into(),
            fecha_inicio: inicio,
            fecha_fin: NaiveDate::from_ymd_opt(2026, 6, 30),
            superficie_construido: 1.0,
            monto: Some(100_000.0),
            ..Default::default()
        };
        let (obras, avisos) = obras_para_estimar(&[
            obra("C9000001", NaiveDate::from_ymd_opt(2026, 4, 1)),
            obra("C9000002", None),
        ]);
        assert_eq!(obras.len(), 1);
        assert!(avisos[0].contains("C9000002"));

        let p = PapelTrabajo {
            base_pagada: 10_000.0,
            diferencia_salario: 2_000.0,
            base_omitida: 5_000.0,
            ..Default::default()
        };
        let textos = avisos_mano_obra(&obras, &p);
        // 10,000 pagada + 5,000 omitida (que ya trae los 2,000 de diferencias) = 15,000.
        assert!(textos.iter().any(|t| t.contains("$15,000.00")), "{textos:?}");
        assert!(avisos_mano_obra(&[], &p).is_empty());
    }

    /// Solo lectura: genera el papel de trabajo de cada folio de PAPEL_FOLIOS (separados por coma) en PAPEL_SALIDA.
    /// Requiere DOCU_PRUEBA_BASE_REAL=1.
    #[test]
    #[ignore = "necesita la base del equipo"]
    fn exportar_revisiones_reales() {
        let (Ok(folios), Ok(salida)) = (std::env::var("PAPEL_FOLIOS"), std::env::var("PAPEL_SALIDA")) else { return };
        let mut c = crate::db::client::create_client().expect("sin base local");
        for folio in folios.split(',').map(str::trim) {
            let filas = c.query("SELECT id FROM revisiones WHERE UPPER(folio) = UPPER($1)", &[&folio]).unwrap();
            for fila in filas {
                let id: Uuid = fila.get(0);
                let alcance = AlcanceNominas::Revision(id);
                let (percepcion_headers, percepciones_por_nomina) = fetch_percepciones_por_nomina(&mut c, alcance).unwrap();
                let (meta, periodo) = fetch_reporte_header_y_periodo(&mut c, id).unwrap();
                let (obras, avisos_carga) = obras_para_estimar(&fetch_obras_by_revision(&mut c, &id.to_string()).unwrap());
                let guardado = corp02_datos::leer_papel_sdi(&mut c, id).unwrap();
                let st = PapelTrabajoSessionState {
                    id_revision: Some(id),
                    meta,
                    periodo,
                    liquidaciones: fetch_reporte_liquidaciones(&mut c, id).unwrap(),
                    nominas: fetch_nominas_reporte(&mut c, alcance).unwrap(),
                    percepcion_headers,
                    percepciones_por_nomina,
                    sdi_input: guardado.as_ref().map(|g| g.sdi_input.clone()).unwrap_or_default(),
                    sdi_por_persona: guardado.map(|g| g.sdi_por_persona).unwrap_or_default(),
                    factor_input: format!("{FACTOR_INTEGRACION_MINIMO:.8}"),
                    obras,
                    avisos_carga,
                };
                let papel = calcular_en_vivo(&st);
                println!(
                    "{folio}: personas {} · base pagada {:.2} · nómina integrada {:.2} · omitida {:.2} · por antigüedad {:?}",
                    papel.personas_h.len(), papel.base_pagada, papel.nomina_integrada, papel.base_omitida, papel.base_omitida_antiguedad
                );
                for a in papel.avisos().into_iter().chain(avisos_extra(&st, &papel)) {
                    println!("  - {a}");
                }
                let hallazgos = papel_trabajo_ioq::detectar_hallazgos_ioq(&st.percepcion_headers, &montos_en_obra(&st));
                let ruta = PathBuf::from(&salida).join(nombre_archivo_papel_trabajo(folio, chrono::Local::now().date_naive()));
                papel_trabajo_excel::exportar_con_ioq(&ruta, &st.meta, st.periodo, &papel, Some(&hallazgos)).unwrap();
            }
        }
    }
}
