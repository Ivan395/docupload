//! Permisos de edición y alertas en la interfaz (9.3 y 9.5): modal `ColaboracionModal`, modal
//! `SolicitarPermisoModal`, insignias de la barra superior y estado de la revisión abierta.
//!
//! Las consultas a la base local se hacen en hilos aparte; los resultados vuelven al hilo de la
//! interfaz con `slint::invoke_from_event_loop`. Tras cada cambio de permisos se envía de inmediato
//! lo pendiente al servidor (`permisos::avisar_servidor`).

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use chrono::{DateTime, Local};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use uuid::Uuid;

use crate::db::alertas::{self, AlertaInfo};
use crate::db::analistas::id_analista_actual;
use crate::db::local::Client;
use crate::db::permisos::{self, EstadoEdicion, PermisoInfo, TIPO_TEMPORAL, TIPO_TRANSFERENCIA};
use crate::db::DbPool;
use crate::{show_toast_message, AlertaUi, AppData, AppLogic, MainWindow, PermisoUi};

/// Cada cuánto se refrescan las insignias de alertas y permisos pendientes.
const INTERVALO_INSIGNIAS: Duration = Duration::from_secs(60);
/// Horas de vigencia que se usan al rechazar o transferir (no aplican a la vigencia).
const HORAS_POR_DEFECTO: i32 = 8;
const HORAS_MIN: i32 = 1;
const HORAS_MAX: i32 = 720;

/// Convierte una fecha ISO (UTC, p. ej. "2026-12-08T17:05:00.000Z") a hora local "dd/mm/aaaa hh:mm".
/// Si no se puede interpretar, devuelve el texto original.
pub fn fecha_legible(iso: &str) -> String {
    match DateTime::parse_from_rfc3339(iso) {
        Ok(fecha) => fecha.with_timezone(&Local).format("%d/%m/%Y %H:%M").to_string(),
        Err(_) => iso.to_string(),
    }
}

/// Nombre para mostrar de un tipo de permiso. Los textos "Temporal" se comparan en `colaboracion_modal.slint`.
pub fn tipo_legible(tipo: &str) -> &'static str {
    match tipo {
        TIPO_TEMPORAL => "Temporal",
        TIPO_TRANSFERENCIA => "Transferencia permanente",
        _ => "Otro",
    }
}

/// Interpreta las horas escritas para un permiso temporal: vacío significa 8 horas; si no es un
/// número entre 1 y 720, devuelve un mensaje para el usuario.
pub fn horas_desde_texto(texto: &str) -> Result<i32, String> {
    let limpio = texto.trim();
    if limpio.is_empty() {
        return Ok(HORAS_POR_DEFECTO);
    }
    match limpio.parse::<i32>() {
        Ok(h) if (HORAS_MIN..=HORAS_MAX).contains(&h) => Ok(h),
        _ => Err(format!("Indica entre {HORAS_MIN} y {HORAS_MAX} horas para el permiso temporal.")),
    }
}

/// Ejecuta `trabajo` con una conexión del pool en un hilo y entrega el resultado al hilo de la interfaz.
fn en_hilo<T, F, A>(ui: &MainWindow, pool: Arc<DbPool>, trabajo: F, al_terminar: A)
where
    T: Send + 'static,
    F: FnOnce(&mut Client) -> Result<T, String> + Send + 'static,
    A: FnOnce(&MainWindow, Result<T, String>) + Send + 'static,
{
    let ui_weak = ui.as_weak();
    thread::spawn(move || {
        let resultado = match pool.get() {
            Ok(mut cliente) => trabajo(&mut *cliente),
            Err(e) => Err(format!("Error de conexión: {e}")),
        };
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                al_terminar(&ui, resultado);
            }
        });
    });
}

/// Toast y `None` si no hay pool (sin conexión a la base de datos).
fn pool_o_aviso(ui: &MainWindow, pool: &Option<Arc<DbPool>>) -> Option<Arc<DbPool>> {
    let pool = pool.clone();
    if pool.is_none() {
        show_toast_message(ui, "Sin conexión a la base de datos.");
    }
    pool
}

/// Analista de la sesión, o toast y `None` si no hay ninguno.
fn analista_o_aviso(ui: &MainWindow) -> Option<Uuid> {
    let analista = id_analista_actual();
    if analista.is_none() {
        show_toast_message(ui, "Elige primero quién está trabajando.");
    }
    analista
}

/// Convierte un texto a UUID; `None` si no lo es (por ejemplo, una revisión vacía).
fn uuid_de(texto: &str) -> Option<Uuid> {
    Uuid::parse_str(texto.trim()).ok()
}

fn alerta_a_ui(a: &AlertaInfo) -> AlertaUi {
    AlertaUi {
        id: a.id.to_string().into(),
        tipo: a.tipo.as_str().into(),
        resumen: a.resumen.as_str().into(),
        detalle: a.detalle.clone().unwrap_or_default().into(),
        autor: a.autor.clone().unwrap_or_default().into(),
        revision: a.revision.clone().unwrap_or_default().into(),
        fecha: fecha_legible(&a.fecha).into(),
        leida: a.leida,
    }
}

fn permiso_a_ui(p: &PermisoInfo) -> PermisoUi {
    PermisoUi {
        id: p.id.to_string().into(),
        revision: p.revision.as_str().into(),
        registro_patronal: p.registro_patronal.as_str().into(),
        cliente: p.cliente.as_str().into(),
        dueno: p.dueno.as_str().into(),
        solicitante: p.solicitante.as_str().into(),
        tipo: tipo_legible(&p.tipo).into(),
        estado: p.estado.as_str().into(),
        vigencia: p.vigencia_horas.map(|h| format!("{h} h")).unwrap_or_default().into(),
        expira: p.expira_at.as_deref().map(fecha_legible).unwrap_or_default().into(),
        motivo: p.motivo.clone().unwrap_or_default().into(),
        creado: fecha_legible(&p.creado).into(),
        soy_dueno: p.soy_dueno,
    }
}

/// Cuenta las alertas no leídas y los permisos PENDIENTE de los que el analista es dueño.
fn contar_pendientes(c: &mut Client, analista: Uuid) -> Result<(i64, i64), String> {
    let no_leidas = alertas::contar_no_leidas(c, analista)?;
    let pendientes = permisos::listar(c, analista)?
        .iter()
        .filter(|p| p.soy_dueno && p.estado == "PENDIENTE")
        .count();
    Ok((no_leidas, i64::try_from(pendientes).unwrap_or(i64::MAX)))
}

fn entero_ui(n: i64) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

/// Carga alertas (según el filtro y el interruptor de no leídas) y permisos, y actualiza las insignias.
fn cargar_listas(ui: &MainWindow, pool: Arc<DbPool>) {
    let Some(analista) = id_analista_actual() else { return };
    let app = ui.global::<AppData>();
    let solo_no_leidas = app.get_colaboracion_solo_no_leidas();
    let filtro = uuid_de(app.get_colaboracion_filtro_revision_id().as_str());
    app.set_colaboracion_cargando(true);

    en_hilo(
        ui,
        pool,
        move |c| {
            let lista_alertas = alertas::listar(c, analista, solo_no_leidas, filtro)?;
            let lista_permisos = permisos::listar(c, analista)?;
            let (no_leidas, pendientes) = contar_pendientes(c, analista)?;
            Ok((lista_alertas, lista_permisos, no_leidas, pendientes))
        },
        |ui, resultado| {
            let app = ui.global::<AppData>();
            app.set_colaboracion_cargando(false);
            match resultado {
                Ok((lista_alertas, lista_permisos, no_leidas, pendientes)) => {
                    let alertas_ui: Vec<AlertaUi> = lista_alertas.iter().map(alerta_a_ui).collect();
                    let permisos_ui: Vec<PermisoUi> = lista_permisos.iter().map(permiso_a_ui).collect();
                    app.set_colaboracion_alertas(ModelRc::new(VecModel::from(alertas_ui)));
                    app.set_colaboracion_permisos(ModelRc::new(VecModel::from(permisos_ui)));
                    app.set_alertas_no_leidas(entero_ui(no_leidas));
                    app.set_permisos_pendientes_para_mi(entero_ui(pendientes));
                }
                Err(e) => show_toast_message(ui, &e),
            }
        },
    );
}

/// Aplica a AppData el estado de edición de la revisión abierta.
fn aplicar_estado(app: &AppData, estado: &EstadoEdicion) {
    app.set_revision_solo_lectura(!estado.editable);
    app.set_revision_dueno_nombre(estado.dueno.clone().unwrap_or_default().into());
    app.set_revision_permiso_vence(estado.vence.as_deref().map(fecha_legible).unwrap_or_default().into());
    app.set_revision_solicitud_pendiente(estado.solicitud_pendiente);
    app.set_revision_soy_dueno(estado.soy_dueno);
    app.set_revision_sin_dueno(estado.sin_dueno);
}

/// Pone el estado de la revisión abierta como si no tuviera restricciones ni permisos.
fn limpiar_estado_revision(app: &AppData) {
    app.set_revision_solo_lectura(false);
    app.set_revision_dueno_nombre("".into());
    app.set_revision_permiso_vence("".into());
    app.set_revision_solicitud_pendiente(false);
    app.set_revision_soy_dueno(false);
    app.set_revision_sin_dueno(false);
}

/// Ids de los analistas que muestra el desplegable de "Compartir edición", en el mismo orden que `compartir_analistas`.
static COMPARTIR_IDS: std::sync::Mutex<Vec<Uuid>> = std::sync::Mutex::new(Vec::new());

/// Calcula el estado de edición de `rev` para el analista en sesión. Con `con_avisos`, si hay
/// alertas sin leer de esa revisión, avisa y abre el modal filtrado a ella.
fn cargar_estado_revision(ui: &MainWindow, pool: Arc<DbPool>, rev_txt: String, rev: Uuid, con_avisos: bool) {
    let analista = id_analista_actual();
    let pool_ui = pool.clone();
    en_hilo(
        ui,
        pool,
        move |c| {
            let estado = permisos::estado_edicion(c, rev, analista)?;
            let no_leidas = match analista {
                Some(a) => alertas::listar(c, a, true, Some(rev))?.len(),
                None => 0,
            };
            Ok((estado, no_leidas))
        },
        move |ui, resultado| {
            let app = ui.global::<AppData>();
            // La revisión abierta pudo cambiar mientras se consultaba
            if app.get_selected_revision_id().as_str() != rev_txt {
                return;
            }
            match resultado {
                Ok((estado, no_leidas)) => {
                    aplicar_estado(&app, &estado);
                    if con_avisos && no_leidas > 0 {
                        let mensaje = if no_leidas == 1 {
                            "Hay 1 alerta sin leer de esta revisión".to_string()
                        } else {
                            format!("Hay {no_leidas} alertas sin leer de esta revisión")
                        };
                        show_toast_message(ui, &mensaje);
                        app.set_colaboracion_pestana(0);
                        app.set_colaboracion_filtro_revision_id(rev_txt.as_str().into());
                        app.set_colaboracion_filtro_revision_nombre(app.get_selected_revision_nombre());
                        app.set_show_colaboracion_modal(true);
                        cargar_listas(ui, pool_ui);
                    }
                }
                Err(e) => {
                    log::warn!("Estado de la revisión: {e}");
                    limpiar_estado_revision(&app);
                    show_toast_message(ui, &format!("No se pudo consultar el permiso de la revisión: {e}"));
                }
            }
        },
    );
}

/// Recalcula el estado de la revisión abierta (tras un cambio de permisos).
fn recalcular_revision_abierta(ui: &MainWindow, pool: Arc<DbPool>) {
    let rev_txt = ui.global::<AppData>().get_selected_revision_id().to_string();
    match uuid_de(&rev_txt) {
        Some(rev) => cargar_estado_revision(ui, pool, rev_txt, rev, false),
        None => limpiar_estado_revision(&ui.global::<AppData>()),
    }
}

/// Llamado al abrir una revisión: consulta si el analista puede editarla y avisa de sus alertas.
/// Si `rev_id` está vacío o no es un UUID, limpia el estado de la revisión.
pub fn al_abrir_revision(ui: &MainWindow, pool: Option<Arc<DbPool>>, rev_id: &str) {
    let Some(rev) = uuid_de(rev_id) else {
        limpiar_estado_revision(&ui.global::<AppData>());
        return;
    };
    let Some(pool) = pool else {
        limpiar_estado_revision(&ui.global::<AppData>());
        return;
    };
    cargar_estado_revision(ui, pool, rev_id.to_string(), rev, true);
}

/// Ejecuta un cambio de permisos en segundo plano: toast con el resultado, recarga de listas,
/// recálculo de la revisión abierta y envío al servidor.
fn mutar_permiso<F>(ui: &MainWindow, pool: Arc<DbPool>, trabajo: F)
where
    F: FnOnce(&mut Client) -> Result<String, String> + Send + 'static,
{
    let pool_ui = pool.clone();
    en_hilo(ui, pool, trabajo, move |ui, resultado| match resultado {
        Ok(mensaje) => {
            show_toast_message(ui, &mensaje);
            permisos::avisar_servidor();
            cargar_listas(ui, pool_ui.clone());
            recalcular_revision_abierta(ui, pool_ui);
        }
        Err(e) => show_toast_message(ui, &e),
    });
}

/// Indica si el permiso `id` de la lista del modal es temporal.
fn es_temporal(app: &AppData, id: &str) -> bool {
    app.get_colaboracion_permisos()
        .iter()
        .any(|p| p.id.as_str() == id && p.tipo.as_str() == tipo_legible(TIPO_TEMPORAL))
}

/// Conecta los callbacks de permisos y alertas, y arranca el refresco periódico de las insignias.
pub fn wire_colaboracion_callbacks(main_window: &MainWindow, db_pool: Option<Arc<DbPool>>) {
    let app_logic = main_window.global::<AppLogic>();

    // Abrir el modal desde la campana: muestra todo, sin filtro de revisión.
    {
        let ui_weak = main_window.as_weak();
        let pool = db_pool.clone();
        app_logic.on_colaboracion_abrir(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            if analista_o_aviso(&ui).is_none() {
                return;
            }
            let Some(pool) = pool_o_aviso(&ui, &pool) else { return };
            let app = ui.global::<AppData>();
            app.set_colaboracion_filtro_revision_id("".into());
            app.set_colaboracion_filtro_revision_nombre("".into());
            app.set_show_colaboracion_modal(true);
            cargar_listas(&ui, pool);
        });
    }

    {
        let ui_weak = main_window.as_weak();
        app_logic.on_colaboracion_cerrar(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            ui.global::<AppData>().set_show_colaboracion_modal(false);
        });
    }

    {
        let ui_weak = main_window.as_weak();
        let pool = db_pool.clone();
        app_logic.on_colaboracion_refrescar(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let Some(pool) = pool_o_aviso(&ui, &pool) else { return };
            cargar_listas(&ui, pool);
        });
    }

    {
        let ui_weak = main_window.as_weak();
        let pool = db_pool.clone();
        app_logic.on_colaboracion_quitar_filtro_revision(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let Some(pool) = pool_o_aviso(&ui, &pool) else { return };
            let app = ui.global::<AppData>();
            app.set_colaboracion_filtro_revision_id("".into());
            app.set_colaboracion_filtro_revision_nombre("".into());
            cargar_listas(&ui, pool);
        });
    }

    {
        let ui_weak = main_window.as_weak();
        let pool = db_pool.clone();
        app_logic.on_alerta_marcar_leida(move |id| {
            let Some(ui) = ui_weak.upgrade() else { return };
            let Some(analista) = analista_o_aviso(&ui) else { return };
            let Some(pool) = pool_o_aviso(&ui, &pool) else { return };
            let Some(id) = uuid_de(id.as_str()) else { return };
            let pool_ui = pool.clone();
            en_hilo(
                &ui,
                pool,
                move |c| alertas::marcar_leida(c, id, analista),
                move |ui, resultado| match resultado {
                    Ok(()) => cargar_listas(ui, pool_ui),
                    Err(e) => show_toast_message(ui, &e),
                },
            );
        });
    }

    {
        let ui_weak = main_window.as_weak();
        let pool = db_pool.clone();
        app_logic.on_alertas_marcar_todas(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let Some(analista) = analista_o_aviso(&ui) else { return };
            let Some(pool) = pool_o_aviso(&ui, &pool) else { return };
            let filtro = uuid_de(ui.global::<AppData>().get_colaboracion_filtro_revision_id().as_str());
            let pool_ui = pool.clone();
            en_hilo(
                &ui,
                pool,
                move |c| alertas::marcar_todas_leidas(c, analista, filtro),
                move |ui, resultado| match resultado {
                    Ok(n) => {
                        if n > 0 {
                            show_toast_message(ui, &format!("{n} alerta(s) marcada(s) como leídas"));
                        }
                        cargar_listas(ui, pool_ui);
                    }
                    Err(e) => show_toast_message(ui, &e),
                },
            );
        });
    }

    {
        let ui_weak = main_window.as_weak();
        app_logic.on_permiso_solicitar_abrir(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            if analista_o_aviso(&ui).is_none() {
                return;
            }
            let app = ui.global::<AppData>();
            app.set_solicitud_transferencia(false);
            app.set_solicitud_motivo("".into());
            app.set_show_solicitar_permiso(true);
        });
    }

    {
        let ui_weak = main_window.as_weak();
        app_logic.on_permiso_solicitar_cerrar(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            ui.global::<AppData>().set_show_solicitar_permiso(false);
        });
    }

    {
        let ui_weak = main_window.as_weak();
        let pool = db_pool.clone();
        app_logic.on_permiso_solicitar_enviar(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let Some(analista) = analista_o_aviso(&ui) else { return };
            let Some(pool) = pool_o_aviso(&ui, &pool) else { return };
            let app = ui.global::<AppData>();
            let Some(rev) = uuid_de(app.get_selected_revision_id().as_str()) else {
                show_toast_message(&ui, "Abre primero la revisión que quieres editar.");
                return;
            };
            let tipo = if app.get_solicitud_transferencia() { TIPO_TRANSFERENCIA } else { TIPO_TEMPORAL };
            let motivo = app.get_solicitud_motivo().trim().to_string();
            app.set_show_solicitar_permiso(false);
            app.set_solicitud_motivo("".into());
            mutar_permiso(&ui, pool, move |c| {
                permisos::solicitar(c, rev, analista, tipo, &motivo)
                    .map(|_| "Solicitud enviada al dueño de la revisión.".to_string())
            });
        });
    }

    {
        let ui_weak = main_window.as_weak();
        let pool = db_pool.clone();
        app_logic.on_permiso_compartir_abrir(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let Some(analista) = analista_o_aviso(&ui) else { return };
            let Some(pool) = pool_o_aviso(&ui, &pool) else { return };
            if uuid_de(ui.global::<AppData>().get_selected_revision_id().as_str()).is_none() {
                show_toast_message(&ui, "Abre primero la revisión que quieres compartir.");
                return;
            }
            en_hilo(
                &ui,
                pool,
                move |c| permisos::otros_analistas(c, analista),
                move |ui, resultado| match resultado {
                    Ok(lista) if lista.is_empty() => {
                        show_toast_message(ui, "No hay otros analistas con quien compartirla.");
                    }
                    Ok(lista) => {
                        let (ids, nombres): (Vec<Uuid>, Vec<String>) = lista.into_iter().unzip();
                        *COMPARTIR_IDS.lock().unwrap_or_else(|e| e.into_inner()) = ids;
                        let nombres_ui: Vec<slint::SharedString> =
                            nombres.iter().map(|n| slint::SharedString::from(n.as_str())).collect();
                        let app = ui.global::<AppData>();
                        app.set_compartir_analistas(ModelRc::new(VecModel::from(nombres_ui)));
                        app.set_compartir_indice(0);
                        app.set_compartir_transferencia(false);
                        app.set_compartir_horas("8".into());
                        app.set_show_compartir_revision(true);
                    }
                    Err(e) => show_toast_message(ui, &e),
                },
            );
        });
    }

    {
        let ui_weak = main_window.as_weak();
        app_logic.on_permiso_compartir_cerrar(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            ui.global::<AppData>().set_show_compartir_revision(false);
        });
    }

    {
        let ui_weak = main_window.as_weak();
        let pool = db_pool.clone();
        app_logic.on_permiso_compartir_enviar(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let Some(analista) = analista_o_aviso(&ui) else { return };
            let Some(pool) = pool_o_aviso(&ui, &pool) else { return };
            let app = ui.global::<AppData>();
            let Some(rev) = uuid_de(app.get_selected_revision_id().as_str()) else {
                show_toast_message(&ui, "Abre primero la revisión que quieres compartir.");
                return;
            };
            let beneficiario = usize::try_from(app.get_compartir_indice()).ok().and_then(|i| {
                COMPARTIR_IDS.lock().unwrap_or_else(|e| e.into_inner()).get(i).copied()
            });
            let Some(beneficiario) = beneficiario else {
                show_toast_message(&ui, "Elige a qué analista le compartes la revisión.");
                return;
            };
            let transferencia = app.get_compartir_transferencia();
            let (tipo, horas, mensaje) = if transferencia {
                (TIPO_TRANSFERENCIA, HORAS_POR_DEFECTO, "Revisión transferida.")
            } else {
                match horas_desde_texto(app.get_compartir_horas().as_str()) {
                    Ok(h) => (TIPO_TEMPORAL, h, "Permiso de edición concedido."),
                    Err(e) => {
                        show_toast_message(&ui, &e);
                        return;
                    }
                }
            };
            app.set_show_compartir_revision(false);
            mutar_permiso(&ui, pool, move |c| {
                permisos::conceder(c, rev, analista, beneficiario, tipo, horas)?;
                Ok(mensaje.to_string())
            });
        });
    }

    {
        let ui_weak = main_window.as_weak();
        let pool = db_pool.clone();
        app_logic.on_revision_asignarme(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let Some(analista) = analista_o_aviso(&ui) else { return };
            let Some(pool) = pool_o_aviso(&ui, &pool) else { return };
            let Some(rev) = uuid_de(ui.global::<AppData>().get_selected_revision_id().as_str()) else {
                show_toast_message(&ui, "Abre primero la revisión que quieres asignarte.");
                return;
            };
            mutar_permiso(&ui, pool, move |c| {
                permisos::asignarme(c, rev, analista)?;
                Ok("La revisión ahora es tuya.".to_string())
            });
        });
    }

    {
        let ui_weak = main_window.as_weak();
        let pool = db_pool.clone();
        app_logic.on_permiso_aprobar(move |id| {
            let Some(ui) = ui_weak.upgrade() else { return };
            let Some(analista) = analista_o_aviso(&ui) else { return };
            let Some(pool) = pool_o_aviso(&ui, &pool) else { return };
            let app = ui.global::<AppData>();
            let horas = if es_temporal(&app, id.as_str()) {
                match horas_desde_texto(app.get_aprobacion_horas().as_str()) {
                    Ok(h) => h,
                    Err(e) => {
                        show_toast_message(&ui, &e);
                        return;
                    }
                }
            } else {
                HORAS_POR_DEFECTO
            };
            let Some(id) = uuid_de(id.as_str()) else { return };
            mutar_permiso(&ui, pool, move |c| {
                permisos::responder(c, id, analista, true, horas)?;
                Ok("Permiso aprobado.".to_string())
            });
        });
    }

    {
        let ui_weak = main_window.as_weak();
        let pool = db_pool.clone();
        app_logic.on_permiso_rechazar(move |id| {
            let Some(ui) = ui_weak.upgrade() else { return };
            let Some(analista) = analista_o_aviso(&ui) else { return };
            let Some(pool) = pool_o_aviso(&ui, &pool) else { return };
            let Some(id) = uuid_de(id.as_str()) else { return };
            mutar_permiso(&ui, pool, move |c| {
                permisos::responder(c, id, analista, false, HORAS_POR_DEFECTO)?;
                Ok("Solicitud rechazada.".to_string())
            });
        });
    }

    {
        let ui_weak = main_window.as_weak();
        let pool = db_pool.clone();
        app_logic.on_permiso_revocar(move |id| {
            let Some(ui) = ui_weak.upgrade() else { return };
            let Some(analista) = analista_o_aviso(&ui) else { return };
            let Some(pool) = pool_o_aviso(&ui, &pool) else { return };
            let Some(id) = uuid_de(id.as_str()) else { return };
            mutar_permiso(&ui, pool, move |c| {
                permisos::revocar(c, id, analista)?;
                Ok("Permiso revocado.".to_string())
            });
        });
    }

    {
        let ui_weak = main_window.as_weak();
        let pool = db_pool.clone();
        app_logic.on_permiso_cancelar(move |id| {
            let Some(ui) = ui_weak.upgrade() else { return };
            let Some(analista) = analista_o_aviso(&ui) else { return };
            let Some(pool) = pool_o_aviso(&ui, &pool) else { return };
            let Some(id) = uuid_de(id.as_str()) else { return };
            mutar_permiso(&ui, pool, move |c| {
                permisos::cancelar(c, id, analista)?;
                Ok("Solicitud cancelada.".to_string())
            });
        });
    }

    // Insignias: una vez al arrancar y luego cada minuto.
    if let Some(pool) = db_pool {
        let ui_weak = main_window.as_weak();
        let actualizar = move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let Some(analista) = id_analista_actual() else {
                let app = ui.global::<AppData>();
                app.set_alertas_no_leidas(0);
                app.set_permisos_pendientes_para_mi(0);
                return;
            };
            en_hilo(
                &ui,
                pool.clone(),
                move |c| contar_pendientes(c, analista),
                |ui, resultado| {
                    if let Ok((no_leidas, pendientes)) = resultado {
                        let app = ui.global::<AppData>();
                        app.set_alertas_no_leidas(entero_ui(no_leidas));
                        app.set_permisos_pendientes_para_mi(entero_ui(pendientes));
                    }
                },
            );
        };
        actualizar();
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::Repeated, INTERVALO_INSIGNIAS, actualizar);
        // El temporal debe seguir vivo mientras corra la aplicación.
        std::mem::forget(timer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verdadero si `s` tiene el patrón "dd/mm/aaaa hh:mm".
    fn es_formato_fecha(s: &str) -> bool {
        let b = s.as_bytes();
        b.len() == 16
            && b.iter().enumerate().all(|(i, &c)| match i {
                2 | 5 => c == b'/',
                10 => c == b' ',
                13 => c == b':',
                _ => c.is_ascii_digit(),
            })
    }

    #[test]
    fn colaboracion_fecha_invalida_devuelve_el_texto_original() {
        assert_eq!(fecha_legible("no es una fecha"), "no es una fecha");
        assert_eq!(fecha_legible(""), "");
    }

    #[test]
    fn colaboracion_fecha_utc_se_muestra_en_formato_local() {
        let texto = fecha_legible("2026-12-08T17:05:00.000Z");
        assert!(es_formato_fecha(&texto), "formato inesperado: {texto}");
    }

    #[test]
    fn colaboracion_tipo_legible_de_cada_tipo() {
        assert_eq!(tipo_legible(TIPO_TEMPORAL), "Temporal");
        assert_eq!(tipo_legible(TIPO_TRANSFERENCIA), "Transferencia permanente");
        assert_eq!(tipo_legible("OTRO"), "Otro");
    }

    #[test]
    fn colaboracion_horas_por_defecto_y_limites() {
        assert_eq!(horas_desde_texto(""), Ok(8));
        assert_eq!(horas_desde_texto("  "), Ok(8));
        assert_eq!(horas_desde_texto(" 24 "), Ok(24));
        assert_eq!(horas_desde_texto("1"), Ok(1));
        assert_eq!(horas_desde_texto("720"), Ok(720));
        assert!(horas_desde_texto("0").is_err());
        assert!(horas_desde_texto("721").is_err());
        assert!(horas_desde_texto("ocho").is_err());
    }
}
