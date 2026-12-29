//! Lógica de interfaz del modal «Fechas y plazos» (vista de Revisiones).
//!
//! Lee y guarda las fechas en columnas sincronizadas de `revisiones` y `registros_obras`
//! (`fecha_registro_siroc`). Si el analista no tiene permiso de edición sobre la revisión,
//! el modal abre en solo lectura.
//! Si al guardar cambia cualquier fecha que mueva los límites (`notificacion_invitacion`,
//! `solicitud_prorroga` o `entrega_complementaria`), también actualiza la revisión usando
//! `update_revision` (mismo camino que la edición de la revisión).

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};

use chrono::NaiveDate;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use uuid::Uuid;

use crate::corp02_view_logic::{construir_subtitulo, formatear_fecha_dmy, parsear_fecha_dmy};
use crate::db::analistas::id_analista_actual;
use crate::db::corp02_datos;
use crate::db::entregables::fetch_reporte_header_y_periodo;
use crate::db::permisos;
use crate::db::revisiones::{
    actualizar_limites_revision, fetch_imss_inhabiles, fetch_obras_by_revision,
};
use crate::db::DbPool;
use crate::form_errors::{self, ErroresFormulario};
use crate::operacion_ui::ejecutar_con_avance;
use crate::plazos_tramite::{
    self, ConflictoFecha, EvaluacionSiroc, FechasRevision, ObraPlazo, Plazo, PlazosGuardados,
};
use crate::{AppData, AppLogic, MainWindow, PlazoFilaUi, PlazoObraSirocUi};

#[derive(Default)]
struct PlazosSessionState {
    id_revision: Option<Uuid>,
    id_rp: String,
    solo_lectura: bool,
    fechas_rev: FechasRevision,
    obras: Vec<ObraPlazo>,
    inhabiles: HashSet<NaiveDate>,
    notificacion_invitacion_anterior: Option<NaiveDate>,
    solicitud_prorroga_anterior: Option<NaiveDate>,
    entrega_complementaria_anterior: Option<NaiveDate>,
    siroc_textos: BTreeMap<String, String>,
    conflictos: Vec<ConflictoFecha>,
}

struct DatosAperturaDb {
    id_revision: Uuid,
    id_rp: String,
    subtitulo: String,
    solo_lectura: bool,
    dueno_nombre: String,
    fechas_rev: FechasRevision,
    obras: Vec<ObraPlazo>,
    inhabiles: HashSet<NaiveDate>,
    guardados: PlazosGuardados,
    conflictos: Vec<ConflictoFecha>,
}

fn fecha_a_tabla(f: Option<NaiveDate>) -> SharedString {
    match f {
        Some(d) => formatear_fecha_dmy(Some(d)).into(),
        None => "—".into(),
    }
}

fn parsear_fecha_campo(
    errores: &mut ErroresFormulario,
    campo: &str,
    texto: &str,
    etiqueta: &str,
) -> Option<NaiveDate> {
    let t = texto.trim();
    if t.is_empty() {
        return None;
    }
    match parsear_fecha_dmy(t) {
        Some(f) => Some(f),
        None => {
            errores.agregar(
                campo,
                format!("{etiqueta}: formato inválido (usa dd/mm/aaaa o déjalo vacío para borrar)."),
            );
            None
        }
    }
}

fn plazos_a_ui(plazos: &[Plazo]) -> ModelRc<PlazoFilaUi> {
    let filas: Vec<PlazoFilaUi> = plazos
        .iter()
        .map(|p| PlazoFilaUi {
            titulo: p.titulo.clone().into(),
            regla: p.regla.clone().into(),
            fundamento: p.fundamento.clone().into(),
            desde: fecha_a_tabla(p.desde),
            vence: fecha_a_tabla(p.vence),
            cumplido: fecha_a_tabla(p.cumplido),
            estado_texto: p.estado.etiqueta().into(),
            estado_color: p.estado.codigo_color().into(),
            nota: p.nota.clone().into(),
        })
        .collect();
    ModelRc::new(VecModel::from(filas))
}

fn obras_siroc_a_ui(
    evaluaciones: &[EvaluacionSiroc],
    textos: &BTreeMap<String, String>,
    errores: &ErroresFormulario,
) -> ModelRc<PlazoObraSirocUi> {
    let filas: Vec<PlazoObraSirocUi> = evaluaciones
        .iter()
        .map(|ev| {
            let campo = format!("plazos_siroc_{}", ev.id_obra);
            let txt = textos
                .get(&ev.id_obra)
                .cloned()
                .unwrap_or_else(|| formatear_fecha_dmy(ev.fecha_registro));
            PlazoObraSirocUi {
                id_obra: ev.id_obra.clone().into(),
                numero: if ev.numero.is_empty() {
                    "Sin número".into()
                } else {
                    ev.numero.clone().into()
                },
                fecha_inicio: fecha_a_tabla(ev.fecha_inicio),
                fecha_fin: fecha_a_tabla(ev.fecha_fin),
                fecha_registro: txt.into(),
                vence: fecha_a_tabla(ev.vence),
                estado_texto: ev.estado.etiqueta().into(),
                estado_color: ev.estado.codigo_color().into(),
                aviso: ev.aviso.clone().unwrap_or_default().into(),
                aviso_posterior_fin: ev.aviso_posterior_fin.clone().unwrap_or_default().into(),
                error: errores.mensaje(&campo).unwrap_or("").into(),
            }
        })
        .collect();
    ModelRc::new(VecModel::from(filas))
}

fn publicar_resultados(
    win: &MainWindow,
    st: &PlazosSessionState,
    guardados: &PlazosGuardados,
    errores: &ErroresFormulario,
    hoy: NaiveDate,
) {
    let plazos = plazos_tramite::calcular_plazos(&st.fechas_rev, guardados, &st.inhabiles, hoy);
    let siroc = plazos_tramite::evaluar_siroc(
        &st.obras,
        &guardados.registro_siroc,
        &st.inhabiles,
        hoy,
    );
    let mut avisos = plazos_tramite::formatear_avisos_conflictos(
        &st.conflictos,
        guardados,
        &st.obras,
        st.fechas_rev.espontanea,
    );
    avisos.extend(plazos_tramite::validar_fechas(
        &st.fechas_rev,
        guardados,
        &st.obras,
        &st.inhabiles,
        hoy,
    ));
    for ev in &siroc {
        if let Some(a) = &ev.aviso {
            avisos.push(a.clone());
        }
        if let Some(a_fin) = &ev.aviso_posterior_fin {
            avisos.push(a_fin.clone());
        }
    }

    let d = win.global::<AppData>();
    d.set_plazos_filas(plazos_a_ui(&plazos));
    d.set_plazos_obras(obras_siroc_a_ui(&siroc, &st.siroc_textos, errores));
    let avisos_ui: Vec<SharedString> = avisos.into_iter().map(Into::into).collect();
    d.set_plazos_avisos(ModelRc::new(VecModel::from(avisos_ui)));
}

/// Conecta los callbacks del modal «Fechas y plazos».
pub fn wire_plazos_callbacks(main_window: &MainWindow, db_pool: Option<Arc<DbPool>>) {
    let session = Arc::new(Mutex::new(PlazosSessionState::default()));
    let app_logic = main_window.global::<AppLogic>();

    // Abrir modal desde la tarjeta de la revisión.
    let ui_weak_open = main_window.as_weak();
    let pool_open = db_pool.clone();
    let sess_open = session.clone();
    app_logic.on_plazos_abrir(move |rev_id_str| {
        let Some(win) = ui_weak_open.upgrade() else { return };
        let Ok(id_rev) = Uuid::parse_str(rev_id_str.trim()) else {
            crate::show_toast_message(
                &win,
                "Selecciona una revisión válida para abrir Fechas y plazos.",
            );
            return;
        };
        let Some(pool) = crate::db::get_global_pool().or_else(|| pool_open.clone()) else {
            crate::show_toast_message(&win, "Sin conexión con la base de datos.");
            return;
        };

        let sess = sess_open.clone();
        ejecutar_con_avance(
            &win,
            "Cargando fechas y plazos",
            "Consultando revisión, obras y días inhábiles…",
            move || -> Result<DatosAperturaDb, String> {
                let mut client = pool
                    .get()
                    .map_err(|e| format!("Error de conexión a la base de datos: {e}"))?;

                let (meta, _) = fetch_reporte_header_y_periodo(&mut client, id_rev)?;
                let subtitulo = construir_subtitulo(&meta);

                let fila = client
                    .query_opt(
                        "SELECT id_registro_patronal, \
                         fecha_entrega_imss, \
                         fecha_aprobacion_imss, \
                         fecha_entrega_revision, \
                         COALESCE(pidio_prorroga, false), \
                         fecha_aprobacion_prorroga \
                         FROM revisiones WHERE id = $1",
                        &[&id_rev],
                    )
                    .map_err(|e| crate::db::schema::format_pg_error(&e))?
                    .ok_or_else(|| "La revisión no existe.".to_string())?;

                let id_rp: Uuid = fila.get(0);
                let fecha_entrega_imss: Option<NaiveDate> = fila.get(1);
                let fecha_aprobacion_imss: Option<NaiveDate> = fila.get(2);
                let fecha_entrega_revision: Option<NaiveDate> = fila.get(3);
                let pidio_prorroga: bool = fila.get(4);
                let fecha_aprobacion_prorroga: Option<NaiveDate> = fila.get(5);

                match plazos_tramite::pasar_fechas_locales_de(&mut client, id_rev) {
                    Ok(true) => crate::sync_local::notificar_cambios_locales(),
                    Ok(false) => {}
                    Err(e) => {
                        log::warn!("Plazos: no se pudieron migrar fechas locales de la revisión {id_rev}: {e}");
                    }
                }
                let espontanea = corp02_datos::leer_espontanea(&mut client, id_rev);

                let estado_permiso =
                    permisos::estado_edicion(&mut client, id_rev, id_analista_actual())?;
                let solo_lectura = !estado_permiso.editable;
                let dueno_nombre = estado_permiso.dueno.unwrap_or_default();

                let obras_db = fetch_obras_by_revision(&mut client, &id_rev.to_string())?;
                let obras: Vec<ObraPlazo> = obras_db
                    .into_iter()
                    .map(|o| ObraPlazo {
                        id: o.id,
                        numero: o.numero,
                        fecha_inicio: o.fecha_inicio,
                        fecha_fin: o.fecha_fin,
                    })
                    .collect();

                let inhabiles = fetch_imss_inhabiles(&mut client).unwrap_or_default();
                let guardados = plazos_tramite::leer_guardados(&mut client, id_rev)?;
                let conflictos = plazos_tramite::leer_conflictos(&mut client, id_rev)?;

                Ok(DatosAperturaDb {
                    id_revision: id_rev,
                    id_rp: id_rp.to_string(),
                    subtitulo,
                    solo_lectura,
                    dueno_nombre,
                    fechas_rev: FechasRevision {
                        fecha_entrega_imss,
                        fecha_aprobacion_imss,
                        fecha_entrega_revision,
                        pidio_prorroga,
                        fecha_aprobacion_prorroga,
                        espontanea,
                    },
                    obras,
                    inhabiles,
                    guardados,
                    conflictos,
                })
            },
            move |win, resultado| match resultado {
                Ok(datos) => {
                    let hoy = chrono::Local::now().date_naive();
                    let mut siroc_textos = BTreeMap::new();
                    for obra in &datos.obras {
                        let txt = formatear_fecha_dmy(
                            datos.guardados.registro_siroc.get(&obra.id).copied(),
                        );
                        siroc_textos.insert(obra.id.clone(), txt);
                    }

                    let Ok(mut st) = sess.lock() else { return };
                    st.id_revision = Some(datos.id_revision);
                    st.id_rp = datos.id_rp;
                    st.solo_lectura = datos.solo_lectura;
                    st.fechas_rev = datos.fechas_rev;
                    st.obras = datos.obras;
                    st.inhabiles = datos.inhabiles;
                    st.notificacion_invitacion_anterior = datos.guardados.notificacion_invitacion;
                    st.solicitud_prorroga_anterior = datos.guardados.solicitud_prorroga;
                    st.entrega_complementaria_anterior = datos.guardados.entrega_complementaria;
                    st.siroc_textos = siroc_textos;
                    st.conflictos = datos.conflictos;

                    form_errors::limpiar(win);
                    let d = win.global::<AppData>();
                    d.set_plazos_subtitulo(datos.subtitulo.into());
                    d.set_plazos_solo_lectura(datos.solo_lectura);
                    d.set_plazos_dueno_nombre(datos.dueno_nombre.into());
                    d.set_plazos_notif_invitacion(
                        formatear_fecha_dmy(datos.guardados.notificacion_invitacion).into(),
                    );
                    d.set_plazos_solicitud_prorroga(
                        formatear_fecha_dmy(datos.guardados.solicitud_prorroga).into(),
                    );
                    d.set_plazos_notif_complementaria(
                        formatear_fecha_dmy(datos.guardados.notificacion_complementaria).into(),
                    );
                    d.set_plazos_entrega_complementaria(
                        formatear_fecha_dmy(datos.guardados.entrega_complementaria).into(),
                    );
                    d.set_plazos_notif_diferencias(
                        formatear_fecha_dmy(datos.guardados.notificacion_oficio_diferencias).into(),
                    );
                    d.set_plazos_respuesta_diferencias(
                        formatear_fecha_dmy(datos.guardados.respuesta_oficio_diferencias).into(),
                    );
                    d.set_plazos_conclusion_imss(
                        formatear_fecha_dmy(datos.guardados.conclusion_imss).into(),
                    );
                    d.set_plazos_notif_no_validacion(
                        formatear_fecha_dmy(datos.guardados.notificacion_no_validacion).into(),
                    );
                    d.set_plazos_entrega_retomar(
                        formatear_fecha_dmy(datos.guardados.entrega_escrito_retomar).into(),
                    );

                    publicar_resultados(win, &st, &datos.guardados, &ErroresFormulario::new(), hoy);
                    d.set_plazos_mostrar(true);
                }
                Err(e) => {
                    log::error!("Plazos: error al abrir: {e}");
                    crate::show_toast_message(
                        win,
                        &format!("No se pudo abrir Fechas y plazos: {e}"),
                    );
                }
            },
        );
    });

    // Cerrar modal.
    let ui_weak_close = main_window.as_weak();
    app_logic.on_plazos_cerrar(move || {
        let Some(win) = ui_weak_close.upgrade() else { return };
        form_errors::limpiar(&win);
        win.global::<AppData>().set_plazos_mostrar(false);
    });

    // Editar fecha de registro SIROC de una obra.
    let sess_siroc = session.clone();
    app_logic.on_plazos_siroc_editado(move |id_obra, valor| {
        let Ok(mut st) = sess_siroc.lock() else { return };
        st.siroc_textos.insert(id_obra.to_string(), valor.to_string());
    });

    // Validar y guardar fechas adicionales y SIROC.
    let ui_weak_save = main_window.as_weak();
    let pool_save = db_pool;
    let sess_save = session;
    app_logic.on_plazos_guardar(move || {
        let Some(win) = ui_weak_save.upgrade() else { return };
        let Some(pool) = crate::db::get_global_pool().or_else(|| pool_save.clone()) else {
            form_errors::mostrar_error_general(
                &win,
                "Sin conexión con la base de datos",
                "No se pueden guardar las fechas en este momento.",
            );
            return;
        };

        let (id_rev, id_rp, nuevos, cambio_limites) = {
            let Ok(st) = sess_save.lock() else { return };
            if st.solo_lectura {
                crate::show_toast_message(
                    &win,
                    "Solo lectura: no tienes permiso para editar esta revisión.",
                );
                return;
            }
            let Some(id_rev) = st.id_revision else { return };

            form_errors::limpiar(&win);
            let d = win.global::<AppData>();
            let mut errores = ErroresFormulario::new();

            let notificacion_invitacion = parsear_fecha_campo(
                &mut errores,
                "plazos_notif_invitacion",
                &d.get_plazos_notif_invitacion(),
                "Notificación de invitación",
            );
            let solicitud_prorroga = parsear_fecha_campo(
                &mut errores,
                "plazos_solicitud_prorroga",
                &d.get_plazos_solicitud_prorroga(),
                "Solicitud de prórroga",
            );
            let notificacion_complementaria = parsear_fecha_campo(
                &mut errores,
                "plazos_notif_complementaria",
                &d.get_plazos_notif_complementaria(),
                "Notificación de complementaria",
            );
            let entrega_complementaria = parsear_fecha_campo(
                &mut errores,
                "plazos_entrega_complementaria",
                &d.get_plazos_entrega_complementaria(),
                "Entrega de complementaria",
            );
            let notificacion_oficio_diferencias = parsear_fecha_campo(
                &mut errores,
                "plazos_notif_diferencias",
                &d.get_plazos_notif_diferencias(),
                "Notificación de oficio de diferencias",
            );
            let respuesta_oficio_diferencias = parsear_fecha_campo(
                &mut errores,
                "plazos_respuesta_diferencias",
                &d.get_plazos_respuesta_diferencias(),
                "Respuesta al oficio de diferencias",
            );
            let conclusion_imss = parsear_fecha_campo(
                &mut errores,
                "plazos_conclusion_imss",
                &d.get_plazos_conclusion_imss(),
                "Conclusión de la revisión del IMSS",
            );
            let notificacion_no_validacion = parsear_fecha_campo(
                &mut errores,
                "plazos_notif_no_validacion",
                &d.get_plazos_notif_no_validacion(),
                "Notificación de no validación",
            );
            let entrega_escrito_retomar = parsear_fecha_campo(
                &mut errores,
                "plazos_entrega_retomar",
                &d.get_plazos_entrega_retomar(),
                "Entrega del escrito para retomar",
            );

            let mut registro_siroc = BTreeMap::new();
            for obra in &st.obras {
                let texto = st
                    .siroc_textos
                    .get(&obra.id)
                    .map(String::as_str)
                    .unwrap_or("");
                let num = if obra.numero.trim().is_empty() {
                    "sin número"
                } else {
                    obra.numero.trim()
                };
                if let Some(f) = parsear_fecha_campo(
                    &mut errores,
                    &format!("plazos_siroc_{}", obra.id),
                    texto,
                    &format!("SIROC obra {num}"),
                ) {
                    registro_siroc.insert(obra.id.clone(), f);
                }
            }

            let nuevos = PlazosGuardados {
                notificacion_invitacion,
                solicitud_prorroga,
                notificacion_complementaria,
                entrega_complementaria,
                notificacion_oficio_diferencias,
                respuesta_oficio_diferencias,
                conclusion_imss,
                notificacion_no_validacion,
                entrega_escrito_retomar,
                registro_siroc,
            };

            if !errores.is_empty() {
                let hoy = chrono::Local::now().date_naive();
                publicar_resultados(&win, &st, &nuevos, &errores, hoy);
                form_errors::mostrar_errores(&win, &errores);
                return;
            }

            let cambio_limites = nuevos.notificacion_invitacion != st.notificacion_invitacion_anterior
                || nuevos.solicitud_prorroga != st.solicitud_prorroga_anterior
                || nuevos.entrega_complementaria != st.entrega_complementaria_anterior;
            (id_rev, st.id_rp.clone(), nuevos, cambio_limites)
        };

        let sess_cb = sess_save.clone();
        let pool_ui = pool.clone();
        let id_rp_ui = id_rp.clone();
        ejecutar_con_avance(
            &win,
            "Guardando fechas y plazos",
            "Actualizando fechas del trámite…",
            move || -> Result<bool, String> {
                let mut client = pool
                    .get()
                    .map_err(|e| format!("Error de conexión a la base de datos: {e}"))?;

                let estado = permisos::estado_edicion(&mut client, id_rev, id_analista_actual())?;
                if !estado.editable {
                    let dueno = estado
                        .dueno
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("otro analista");
                    return Err(format!(
                        "Solo lectura: esta revisión es de {dueno}. No puedes modificar sus fechas."
                    ));
                }

                plazos_tramite::guardar_guardados(&mut client, id_rev, &nuevos)?;

                let mut actualizo_revision = false;
                if cambio_limites {
                    actualizo_revision =
                        actualizar_limites_revision(&mut client, &id_rp, id_rev)?;
                }

                crate::sync_local::notificar_cambios_locales();
                Ok(actualizo_revision)
            },
            move |win, resultado| match resultado {
                Ok(actualizo_revision) => {
                    let hoy = chrono::Local::now().date_naive();
                    if let Ok(mut st) = sess_cb.lock() {
                        // El aviso de conflicto solo se borra porque la persona guardó desde «Fechas y plazos».
                        st.conflictos.clear();
                        // Releer de la UI ya validada para reflejar el nuevo estado guardado.
                        let d = win.global::<AppData>();
                        let guardados_actual = PlazosGuardados {
                            notificacion_invitacion: parsear_fecha_dmy(
                                &d.get_plazos_notif_invitacion(),
                            ),
                            solicitud_prorroga: parsear_fecha_dmy(
                                &d.get_plazos_solicitud_prorroga(),
                            ),
                            notificacion_complementaria: parsear_fecha_dmy(
                                &d.get_plazos_notif_complementaria(),
                            ),
                            entrega_complementaria: parsear_fecha_dmy(
                                &d.get_plazos_entrega_complementaria(),
                            ),
                            notificacion_oficio_diferencias: parsear_fecha_dmy(
                                &d.get_plazos_notif_diferencias(),
                            ),
                            respuesta_oficio_diferencias: parsear_fecha_dmy(
                                &d.get_plazos_respuesta_diferencias(),
                            ),
                            conclusion_imss: parsear_fecha_dmy(
                                &d.get_plazos_conclusion_imss(),
                            ),
                            notificacion_no_validacion: parsear_fecha_dmy(
                                &d.get_plazos_notif_no_validacion(),
                            ),
                            entrega_escrito_retomar: parsear_fecha_dmy(
                                &d.get_plazos_entrega_retomar(),
                            ),
                            registro_siroc: st
                                .obras
                                .iter()
                                .filter_map(|o| {
                                    let txt = st.siroc_textos.get(&o.id)?;
                                    parsear_fecha_dmy(txt).map(|f| (o.id.clone(), f))
                                })
                                .collect(),
                        };
                        st.notificacion_invitacion_anterior =
                            guardados_actual.notificacion_invitacion;
                        st.solicitud_prorroga_anterior =
                            guardados_actual.solicitud_prorroga;
                        st.entrega_complementaria_anterior =
                            guardados_actual.entrega_complementaria;
                        publicar_resultados(
                            win,
                            &st,
                            &guardados_actual,
                            &ErroresFormulario::new(),
                            hoy,
                        );
                    }

                    if actualizo_revision {
                        crate::load_revisiones_ui(win, &pool_ui, &id_rp_ui);
                        crate::show_toast_message(
                            win,
                            "Fechas y plazos guardados. Se actualizaron las fechas límite de la revisión.",
                        );
                    } else {
                        crate::show_toast_message(win, "Fechas y plazos guardados.");
                    }
                }
                Err(e) => {
                    form_errors::mostrar_error_general(
                        win,
                        "No se pudieron guardar las fechas y plazos",
                        &e,
                    );
                }
            },
        );
    });
}
