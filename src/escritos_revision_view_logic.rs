//! Lógica de interfaz del modal «Escritos» (vista de Nóminas).
//!
//! Dos pestañas en una sola ventana:
//! 0. Información complementaria (lista de 12 documentos + campo libre).
//! 1. Retomar una corrección no validada (oficio, fecha e importe opcional con `Decimal`).
//!
//! No guarda nada en la base de datos: únicamente lee los datos del cliente/revisión en
//! segundo plano y genera el archivo Word (`.docx`) solicitado.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

use chrono::NaiveDate;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use uuid::Uuid;

use crate::corp02::Domicilio;
use crate::corp02_view_logic::{
    construir_subtitulo, formatear_fecha_dmy, propuesta_fiscal,
};
use crate::db::revisiones::parse_date_opt;
use crate::db::analistas::id_analista_actual;
use crate::db::corp02_datos;
use crate::db::entregables::fetch_reporte_header_y_periodo;
use crate::db::permisos;
use crate::db::reporte_liquidaciones::ReporteFinalHeaderMeta;
use crate::db::DbPool;
use crate::escritos_revision::{
    self, aviso_para_documento, es_documento_critico, DatosComplementaria, DatosRetomar,
    EstadoDocumento, DOCUMENTOS_COMPLEMENTARIA,
};
use crate::form_errors::{self, ErroresFormulario};
use crate::operacion_ui::ejecutar_con_avance;
use crate::plazos_tramite;
use crate::temporales;
use crate::{AppData, AppLogic, EscritoDocumentoFila, MainWindow};

const FILTRO_WORD: (&str, &[&str]) = ("Documento de Word (*.docx)", &["docx"]);

#[derive(Default)]
struct EscritosSessionState {
    id_revision: Option<Uuid>,
    id_cliente: Option<Uuid>,
    meta: ReporteFinalHeaderMeta,
    fiscal: Domicilio,
    lugar: String,
}

struct DatosEscritosDb {
    id_revision: Uuid,
    id_cliente: Option<Uuid>,
    tiene_membrete: bool,
    meta: ReporteFinalHeaderMeta,
    fiscal: Domicilio,
    lugar: String,
    notificacion_no_validacion: Option<NaiveDate>,
}

fn filas_iniciales() -> Vec<EscritoDocumentoFila> {
    DOCUMENTOS_COMPLEMENTARIA
        .iter()
        .enumerate()
        .map(|(i, nombre)| EscritoDocumentoFila {
            nombre: (*nombre).into(),
            estado_idx: EstadoDocumento::NoSeRequirio.indice(),
            es_critico: es_documento_critico(i),
            aviso: "".into(),
        })
        .collect()
}

fn leer_estados_de_modelo(modelo: &ModelRc<EscritoDocumentoFila>) -> [EstadoDocumento; 12] {
    let mut estados = [EstadoDocumento::NoSeRequirio; 12];
    for i in 0..12 {
        if let Some(fila) = modelo.row_data(i) {
            estados[i] = EstadoDocumento::desde_indice(fila.estado_idx);
        }
    }
    estados
}

fn leer_membrete_opcional(
    usar_membrete: bool,
    id_cliente: Option<Uuid>,
) -> Result<Option<crate::membrete::MembreteListo>, String> {
    if !usar_membrete {
        return Ok(None);
    }
    let Some(id_cli) = id_cliente else {
        return Err(
            "No se identificó el cliente para leer su membrete. Desmarca «Usar membrete del cliente» para generar el escrito sin encabezado."
                .to_string(),
        );
    };
    match crate::membrete::leer(id_cli) {
        Ok(Some(m)) => Ok(Some(m)),
        Ok(None) => Err(
            "El cliente ya no tiene membrete disponible. Desmarca «Usar membrete del cliente» para generar el escrito sin encabezado."
                .to_string(),
        ),
        Err(e) => Err(format!(
            "No se pudo leer el membrete del cliente: {e}. Puedes desmarcar «Usar membrete del cliente» para generar el escrito sin encabezado."
        )),
    }
}

/// Lector único de fechas del modal Escritos (acepta DD/MM/AAAA, DD-MM-AAAA y AAAA-MM-DD).
fn leer_fecha_escrito(texto: &str) -> Option<NaiveDate> {
    parse_date_opt(texto)
}

fn finalizar_guardado_word(win: &MainWindow, out_file: PathBuf, titulo_dialogo: &str) {
    match temporales::guardar_como(&out_file, titulo_dialogo, FILTRO_WORD) {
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
            let _ = std::fs::remove_file(&out_file);
            form_errors::mostrar_error_general(win, "No se pudo guardar el Word", &e);
        }
    }
}

/// Conecta los callbacks del modal «Escritos».
pub fn wire_escritos_callbacks(
    main_window: &MainWindow,
    db_pool: Option<Arc<DbPool>>,
    _inhabiles: Arc<RwLock<HashSet<chrono::NaiveDate>>>,
) {
    let session = Arc::new(Mutex::new(EscritosSessionState::default()));
    let app_logic = main_window.global::<AppLogic>();

    let ui_weak_plazo = main_window.as_weak();
    app_logic.on_escritos_calcular_plazo(move || {
        let Some(win) = ui_weak_plazo.upgrade() else { return };
        let d = win.global::<AppData>();
        let aviso = leer_fecha_escrito(&d.get_escritos_retomar_notificacion())
            .and_then(|f| {
                escritos_revision::aviso_plazo_retomar(f, chrono::Local::now().date_naive())
            })
            .unwrap_or_default();
        d.set_escritos_retomar_plazo(aviso.into());
    });

    // Abrir modal (lectura en segundo plano, sin guardar nada en la base)
    let ui_weak_open = main_window.as_weak();
    let pool_open = db_pool.clone();
    let sess_open = session.clone();
    app_logic.on_escritos_abrir(move || {
        let Some(win) = ui_weak_open.upgrade() else { return };
        let rev_str = win.global::<AppData>().get_selected_revision_id().to_string();
        let Ok(id_rev) = Uuid::parse_str(rev_str.trim()) else {
            crate::show_toast_message(&win, "Selecciona una revisión para abrir Escritos.");
            return;
        };
        let Some(pool) = pool_open.clone() else {
            crate::show_toast_message(&win, "Sin conexión con la base de datos.");
            return;
        };

        let sess = sess_open.clone();
        ejecutar_con_avance(
            &win,
            "Cargando datos para escritos",
            "Consultando datos de la revisión y domicilio fiscal…",
            move || -> Result<DatosEscritosDb, String> {
                let mut client = pool
                    .get()
                    .map_err(|e| format!("Error de conexión a la base de datos: {e}"))?;

                let (meta, _) = fetch_reporte_header_y_periodo(&mut client, id_rev)?;
                let fila_cat = client
                    .query_opt(
                        "SELECT r.id_registro_patronal, rp.id_cliente, \
                         COALESCE(rp.domicilio, ''), COALESCE(rp.codigo_postal, ''), \
                         COALESCE(rp.entidad, '') \
                         FROM revisiones r \
                         LEFT JOIN registros_patronales rp ON rp.id = r.id_registro_patronal \
                         WHERE r.id = $1",
                        &[&id_rev],
                    )
                    .map_err(|e| crate::db::schema::format_pg_error(&e))?;

                let (id_registro_patronal, id_cliente, rp_domicilio, rp_cp, rp_entidad) =
                    match fila_cat {
                        Some(f) => (
                            f.get::<_, Option<Uuid>>(0),
                            f.get::<_, Option<Uuid>>(1),
                            f.get::<_, String>(2),
                            f.get::<_, String>(3),
                            f.get::<_, String>(4),
                        ),
                        None => (None, None, String::new(), String::new(), String::new()),
                    };

                // Reutiliza solo en lectura el domicilio fiscal y lugar recordados en CORP-02 si existen.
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
                            log::warn!(
                                "Escritos: no se pudo verificar membrete del cliente {id}: {e}"
                            );
                            false
                        }
                    },
                    None => false,
                };

                let notificacion_no_validacion = plazos_tramite::leer_guardados(&mut client, id_rev)
                    .ok()
                    .and_then(|g| g.notificacion_no_validacion);

                Ok(DatosEscritosDb {
                    id_revision: id_rev,
                    id_cliente,
                    tiene_membrete,
                    meta,
                    fiscal,
                    lugar,
                    notificacion_no_validacion,
                })
            },
            move |win, resultado| match resultado {
                Ok(datos_db) => {
                    let subtitulo = construir_subtitulo(&datos_db.meta);
                    let domicilio_txt = datos_db.fiscal.en_mayusculas().en_linea();
                    let razon = datos_db.meta.cliente_nombre.trim().to_string();
                    let registro = datos_db.meta.rp_registro.trim().to_string();
                    let folio = datos_db.meta.revision_folio.trim().to_string();
                    let subdel = datos_db.meta.subdelegacion.trim().to_string();
                    let notif_txt = formatear_fecha_dmy(datos_db.notificacion_no_validacion);
                    let aviso_inicial = datos_db
                        .notificacion_no_validacion
                        .and_then(|f| {
                            escritos_revision::aviso_plazo_retomar(
                                f,
                                chrono::Local::now().date_naive(),
                            )
                        })
                        .unwrap_or_default();

                    let Ok(mut st) = sess.lock() else { return };
                    st.id_revision = Some(datos_db.id_revision);
                    st.id_cliente = datos_db.id_cliente;
                    st.meta = datos_db.meta;
                    st.fiscal = datos_db.fiscal;
                    st.lugar = datos_db.lugar;

                    form_errors::limpiar(win);
                    let d = win.global::<AppData>();
                    d.set_escritos_tab(0);
                    d.set_escritos_subtitulo(subtitulo.into());
                    d.set_escritos_razon_social(razon.into());
                    d.set_escritos_registro(registro.into());
                    d.set_escritos_folio(folio.into());
                    d.set_escritos_subdelegacion(subdel.into());
                    d.set_escritos_domicilio(domicilio_txt.into());
                    d.set_escritos_documentos(ModelRc::new(VecModel::from(filas_iniciales())));
                    d.set_escritos_otro_doc("".into());
                    d.set_escritos_otro_estado(EstadoDocumento::NoSeRequirio.indice());
                    d.set_escritos_retomar_oficio("".into());
                    d.set_escritos_retomar_fecha("".into());
                    d.set_escritos_retomar_notificacion(notif_txt.into());
                    d.set_escritos_retomar_plazo(aviso_inicial.into());
                    d.set_escritos_retomar_importe("".into());
                    d.set_escritos_tiene_membrete(datos_db.tiene_membrete);
                    d.set_escritos_usar_membrete(true);
                    d.set_escritos_mostrar(true);
                }
                Err(e) => {
                    log::error!("Escritos: error al abrir: {e}");
                    crate::show_toast_message(
                        win,
                        &format!("No se pudo abrir Escritos: {e}"),
                    );
                }
            },
        );
    });

    // Cerrar modal
    let ui_weak_close = main_window.as_weak();
    app_logic.on_escritos_cerrar(move || {
        let Some(win) = ui_weak_close.upgrade() else { return };
        form_errors::limpiar(&win);
        win.global::<AppData>().set_escritos_mostrar(false);
    });

    // Cambiar estado de un documento en la lista de información complementaria
    let ui_weak_est = main_window.as_weak();
    app_logic.on_escritos_cambiar_estado(move |idx, estado_idx| {
        let Some(win) = ui_weak_est.upgrade() else { return };
        if idx < 0 {
            return;
        }
        let i = idx as usize;
        let modelo = win.global::<AppData>().get_escritos_documentos();
        let Some(mut fila) = modelo.row_data(i) else { return };
        let estado = EstadoDocumento::desde_indice(estado_idx);
        fila.estado_idx = estado.indice();
        fila.aviso = aviso_para_documento(i, estado).unwrap_or("").into();
        modelo.set_row_data(i, fila);
    });

    // Exportar el escrito correspondiente a la pestaña activa
    let ui_weak_exp = main_window.as_weak();
    let pool_exp = db_pool;
    let sess_exp = session.clone();
    app_logic.on_escritos_exportar(move || {
        let Some(win) = ui_weak_exp.upgrade() else { return };
        let d = win.global::<AppData>();
        let tab = d.get_escritos_tab();
        let usar_membrete = d.get_escritos_tiene_membrete() && d.get_escritos_usar_membrete();
        form_errors::limpiar(&win);

        if tab == 0 {
            let (datos, out_file, id_cliente) = {
                let Ok(st) = sess_exp.lock() else { return };
                let estados = leer_estados_de_modelo(&d.get_escritos_documentos());
                let otro_doc = d.get_escritos_otro_doc().to_string();
                let otro_estado = EstadoDocumento::desde_indice(d.get_escritos_otro_estado());

                let mut errores = ErroresFormulario::new();
                if otro_estado != EstadoDocumento::NoSeRequirio && otro_doc.trim().is_empty() {
                    errores.agregar(
                        "escritos_otro_doc",
                        "Escribe el nombre del otro documento o déjalo en «No se requirió».",
                    );
                }
                if !errores.is_empty() {
                    form_errors::mostrar_errores(&win, &errores);
                    return;
                }

                let datos = DatosComplementaria {
                    subdelegacion: st.meta.subdelegacion.trim().to_string(),
                    razon_social: st.meta.cliente_nombre.trim().to_string(),
                    registro: st.meta.rp_registro.trim().to_string(),
                    folio: st.meta.revision_folio.trim().to_string(),
                    representante: st.meta.representante_legal.trim().to_string(),
                    fiscal: st.fiscal.clone(),
                    lugar: st.lugar.clone(),
                    fecha: Some(chrono::Local::now().date_naive()),
                    estados,
                    otro_documento: otro_doc,
                    otro_estado,
                };

                let faltan = datos.faltantes();
                if !faltan.is_empty() {
                    form_errors::mostrar_error_general(
                        &win,
                        "Faltan datos del cliente o de la revisión",
                        &format!(
                            "Captura en Clientes, Registros patronales o Revisiones: {}.",
                            faltan.join(", ")
                        ),
                    );
                    return;
                }

                if datos.lineas_documentos().is_empty() {
                    form_errors::mostrar_error_general(
                        &win,
                        "No hay documentos seleccionados",
                        "Cambia el estado de al menos un documento (o captura otro) para generar el escrito.",
                    );
                    return;
                }

                let out_file = temporales::subdir("reportes")
                    .join(escritos_revision::nombre_archivo_complementaria(&datos.folio));
                (datos, out_file, st.id_cliente)
            };

            ejecutar_con_avance(
                &win,
                "Generando escrito de información complementaria",
                "Construyendo documento Word…",
                move || -> Result<PathBuf, String> {
                    let memb = leer_membrete_opcional(usar_membrete, id_cliente)?;
                    escritos_revision::exportar_complementaria(&out_file, &datos, memb.as_ref())?;
                    Ok(out_file)
                },
                move |win, resultado| match resultado {
                    Ok(out_file) => finalizar_guardado_word(
                        win,
                        out_file,
                        "Guardar escrito de información complementaria",
                    ),
                    Err(e) => {
                        form_errors::mostrar_error_general(
                            win,
                            "No se pudo generar el escrito",
                            &e,
                        );
                    }
                },
            );
        } else {
            let (datos, out_file, id_cliente, id_revision, fecha_notificacion) = {
                let Ok(st) = sess_exp.lock() else { return };
                let oficio = d.get_escritos_retomar_oficio().to_string();
                let fecha_txt = d.get_escritos_retomar_fecha().to_string();
                let notif_txt = d.get_escritos_retomar_notificacion().to_string();
                let importe_txt = d.get_escritos_retomar_importe().to_string();

                let mut errores = ErroresFormulario::new();
                errores.requerido("escritos_retomar_oficio", &oficio, "El número de oficio");

                let fecha_oficio = if fecha_txt.trim().is_empty() {
                    errores.agregar("escritos_retomar_fecha", "La fecha del oficio es obligatoria.");
                    None
                } else {
                    match leer_fecha_escrito(&fecha_txt) {
                        Some(f) => Some(f),
                        None => {
                            errores.agregar(
                                "escritos_retomar_fecha",
                                "Formato de fecha inválido (usa DD/MM/AAAA, DD-MM-AAAA o AAAA-MM-DD).",
                            );
                            None
                        }
                    }
                };

                let fecha_notificacion = if notif_txt.trim().is_empty() {
                    None
                } else {
                    match leer_fecha_escrito(&notif_txt) {
                        Some(f) => Some(f),
                        None => {
                            errores.agregar(
                                "escritos_retomar_notificacion",
                                "Formato de fecha inválido (usa DD/MM/AAAA, DD-MM-AAAA o AAAA-MM-DD).",
                            );
                            None
                        }
                    }
                };

                let importe = match escritos_revision::parsear_importe_mx(&importe_txt) {
                    Ok(v) => v,
                    Err(msg) => {
                        errores.agregar("escritos_retomar_importe", msg);
                        None
                    }
                };

                if !errores.is_empty() {
                    form_errors::mostrar_errores(&win, &errores);
                    return;
                }

                let datos = DatosRetomar {
                    delegacion: st.meta.delegacion.trim().to_string(),
                    subdelegacion: st.meta.subdelegacion.trim().to_string(),
                    razon_social: st.meta.cliente_nombre.trim().to_string(),
                    registro: st.meta.rp_registro.trim().to_string(),
                    folio: st.meta.revision_folio.trim().to_string(),
                    representante: st.meta.representante_legal.trim().to_string(),
                    fiscal: st.fiscal.clone(),
                    lugar: st.lugar.clone(),
                    fecha_escrito: Some(chrono::Local::now().date_naive()),
                    oficio,
                    fecha_oficio,
                    importe,
                };

                let faltan = datos.faltantes();
                if !faltan.is_empty() {
                    form_errors::mostrar_error_general(
                        &win,
                        "Faltan datos del cliente o de la revisión",
                        &format!(
                            "Captura en Clientes, Registros patronales o Revisiones: {}.",
                            faltan.join(", ")
                        ),
                    );
                    return;
                }

                let out_file = temporales::subdir("reportes")
                    .join(escritos_revision::nombre_archivo_retomar(&datos.folio));
                (datos, out_file, st.id_cliente, st.id_revision, fecha_notificacion)
            };

            let pool_notif = pool_exp.clone();
            ejecutar_con_avance(
                &win,
                "Generando escrito para retomar corrección",
                "Construyendo documento Word…",
                move || -> Result<PathBuf, String> {
                    // Guarda solo la fecha de notificación si se capturó; NO se marca como entregado.
                    if let (Some(id_rev), Some(pool)) = (id_revision, pool_notif) {
                        if let Ok(mut client) = pool.get() {
                            let editable = permisos::estado_edicion(
                                &mut client,
                                id_rev,
                                id_analista_actual(),
                            )
                            .map(|e| e.editable)
                            .unwrap_or(false);
                            if editable {
                                match plazos_tramite::leer_guardados(&mut client, id_rev) {
                                    Ok(mut guardados) => {
                                        if guardados.notificacion_no_validacion != fecha_notificacion
                                            && fecha_notificacion.is_some()
                                        {
                                            guardados.notificacion_no_validacion =
                                                fecha_notificacion;
                                            if let Err(e) = plazos_tramite::guardar_guardados(
                                                &mut client,
                                                id_rev,
                                                &guardados,
                                            ) {
                                                log::warn!(
                                                    "Escritos: no se pudo guardar notificacion_no_validacion: {e}"
                                                );
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        log::warn!(
                                            "Escritos: no se pudieron leer plazos guardados: {e}"
                                        );
                                    }
                                }
                            }
                        }
                    }
                    let memb = leer_membrete_opcional(usar_membrete, id_cliente)?;
                    escritos_revision::exportar_retomar(&out_file, &datos, memb.as_ref())?;
                    Ok(out_file)
                },
                move |win, resultado| match resultado {
                    Ok(out_file) => finalizar_guardado_word(
                        win,
                        out_file,
                        "Guardar escrito para retomar corrección",
                    ),
                    Err(e) => {
                        form_errors::mostrar_error_general(
                            win,
                            "No se pudo generar el escrito",
                            &e,
                        );
                    }
                },
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leer_fecha_escrito_acepta_tres_formatos_y_rechaza_invalidas() {
        let esperada = NaiveDate::from_ymd_opt(2026, 10, 15);
        assert_eq!(leer_fecha_escrito("15/10/2026"), esperada);
        assert_eq!(leer_fecha_escrito(" 15-10-2026 "), esperada);
        assert_eq!(leer_fecha_escrito("2026-10-15"), esperada);
        assert_eq!(leer_fecha_escrito(""), None);
        assert_eq!(leer_fecha_escrito("-- / -- / ----"), None);
        assert_eq!(leer_fecha_escrito("32/13/2026"), None);
    }
}
