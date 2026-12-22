//! Permisos de edición y alertas en la interfaz (9.3 y 9.5): vista dedicada `PermisosView`,
//! modal `ColaboracionModal`, modales `SolicitarPermisoModal`, `CompartirRevisionModal` y
//! `ConcederPermisoModal`, insignias de la barra superior, notificaciones en tiempo real y
//! paso inmediato a modo solo lectura (*view only*).
//!
//! Las consultas a la base local se hacen en hilos aparte; los resultados vuelven al hilo de la
//! interfaz con `slint::invoke_from_event_loop`. Tras cada cambio de permisos se envía de inmediato
//! lo pendiente al servidor (`permisos::avisar_servidor`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use uuid::Uuid;

use crate::db::alertas::{self, AlertaInfo};
use crate::db::analistas::id_analista_actual;
use crate::db::local::Client;
use crate::db::permisos::{
    self, EstadoEdicion, PermisoInfo, TIPO_PERMANENTE, TIPO_TEMPORAL, TIPO_TRANSFERENCIA,
};
use crate::db::DbPool;
use crate::{show_toast_message, AlertaUi, AppData, AppLogic, MainWindow, PermisoUi};

/// Cada cuánto revisa el vigilante local expiraciones/activaciones de permisos en la base local.
const INTERVALO_VIGILANTE_PERMISOS: Duration = Duration::from_secs(3);
/// Horas de vigencia que se usan por defecto al aprobar en modo rápido.
const HORAS_POR_DEFECTO: i32 = 8;
const HORAS_MIN: i32 = 1;
const HORAS_MAX: i32 = 720;

/// Snapshot diferencial de estados conocidos de permisos para detectar eventos en tiempo real.
static ESTADOS_PERMISOS_CONOCIDOS: Mutex<Option<HashMap<Uuid, String>>> = Mutex::new(None);
/// Último estado editable conocido para la revisión abierta `(id_revision, editable)`.
static ULTIMO_EDITABLE_REV: Mutex<Option<(Uuid, bool)>> = Mutex::new(None);
/// Evita solapar consultas del vigilante periódico de 3 s.
static VIGILANTE_OCUPADO: AtomicBool = AtomicBool::new(false);

/// Ids de los analistas en "Compartir edición" (`compartir_analistas`).
static COMPARTIR_IDS: Mutex<Vec<Uuid>> = Mutex::new(Vec::new());
/// Ids de revisiones propias y analistas en "+ Conceder permiso" (`ConcederPermisoModal`).
static CONCEDER_REV_IDS: Mutex<Vec<Uuid>> = Mutex::new(Vec::new());
static CONCEDER_ANA_IDS: Mutex<Vec<Uuid>> = Mutex::new(Vec::new());
/// Ids de las obras de la revisión abierta en el modal de solicitud (sin contar "Toda la revisión").
static SOLICITUD_OBRA_IDS: Mutex<Vec<Uuid>> = Mutex::new(Vec::new());
/// Última lista de permisos publicada en la interfaz; evita republicar (y reiniciar desplazamientos) sin cambios.
static ULTIMA_LISTA_PERMISOS: Mutex<Option<Vec<PermisoInfo>>> = Mutex::new(None);

/// Evento detectado al comparar el snapshot anterior con la lista actual de permisos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EventoPermiso {
    pub titulo: String,
    pub mensaje: String,
    /// `"solicitud" | "aprobado" | "revocado" | "info"`
    pub tipo: &'static str,
    pub recalcular_revision: bool,
}

/// Convierte una fecha ISO (UTC, p. ej. "2026-12-08T17:05:00.000Z") a hora local "dd/mm/aaaa hh:mm".
/// Si no se puede interpretar, devuelve el texto original.
pub fn fecha_legible(iso: &str) -> String {
    match DateTime::parse_from_rfc3339(iso) {
        Ok(fecha) => fecha.with_timezone(&Local).format("%d/%m/%Y %H:%M").to_string(),
        Err(_) => iso.to_string(),
    }
}

/// Parsea fecha local `DD/MM/AAAA` y hora local `HH:MM` (o `HH:MM:SS`) a RFC3339 UTC.
pub fn parsear_fecha_hora_local(fecha: &str, hora: &str) -> Result<String, String> {
    let f = fecha.trim();
    let h = hora.trim();
    if f.is_empty() {
        return Err("Indica la fecha en formato DD/MM/AAAA.".to_string());
    }
    if h.is_empty() {
        return Err("Indica la hora en formato HH:MM.".to_string());
    }
    let d = NaiveDate::parse_from_str(f, "%d/%m/%Y")
        .map_err(|_| format!("La fecha '{f}' no es válida. Usa el formato DD/MM/AAAA (ej. 25/04/2026)."))?;
    let t = NaiveTime::parse_from_str(h, "%H:%M")
        .or_else(|_| NaiveTime::parse_from_str(h, "%H:%M:%S"))
        .map_err(|_| format!("La hora '{h}' no es válida. Usa el formato 24 h HH:MM (ej. 18:30)."))?;
    let naive = NaiveDateTime::new(d, t);
    let local_dt = Local
        .from_local_datetime(&naive)
        .earliest()
        .ok_or_else(|| format!("La fecha/hora local '{f} {h}' no existe por cambio de horario."))?;
    Ok(local_dt
        .with_timezone(&Utc)
        .format("%Y-%m-%dT%H:%M:%S%.6fZ")
        .to_string())
}

/// Devuelve `(inicio_fecha, inicio_hora, fin_fecha, fin_hora)` en hora local para `ahora .. ahora + horas`.
pub fn preset_temporal_local(horas: i64) -> (String, String, String, String) {
    let ahora = Local::now();
    let fin = ahora + chrono::Duration::hours(horas.max(1));
    (
        ahora.format("%d/%m/%Y").to_string(),
        ahora.format("%H:%M").to_string(),
        fin.format("%d/%m/%Y").to_string(),
        fin.format("%H:%M").to_string(),
    )
}

fn aplicar_preset_aprobacion(app: &AppData, horas: i64) {
    let (if_, ih, ff, fh) = preset_temporal_local(horas);
    app.set_permiso_aprob_inicio_fecha(if_.into());
    app.set_permiso_aprob_inicio_hora(ih.into());
    app.set_permiso_aprob_fin_fecha(ff.into());
    app.set_permiso_aprob_fin_hora(fh.into());
}

fn aplicar_preset_conceder(app: &AppData, horas: i64) {
    let (if_, ih, ff, fh) = preset_temporal_local(horas);
    app.set_conceder_inicio_fecha(if_.into());
    app.set_conceder_inicio_hora(ih.into());
    app.set_conceder_fin_fecha(ff.into());
    app.set_conceder_fin_hora(fh.into());
}

fn aplicar_preset_compartir(app: &AppData, horas: i64) {
    let (if_, ih, ff, fh) = preset_temporal_local(horas);
    app.set_compartir_inicio_fecha(if_.into());
    app.set_compartir_inicio_hora(ih.into());
    app.set_compartir_fin_fecha(ff.into());
    app.set_compartir_fin_hora(fh.into());
}

/// Nombre para mostrar de un tipo de permiso.
pub fn tipo_legible(tipo: &str) -> &'static str {
    match tipo {
        TIPO_TEMPORAL => "Temporal",
        TIPO_PERMANENTE => "Permanente (de por vida)",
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
    let pool = crate::db::get_global_pool().or_else(|| pool.clone());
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
    let es_permanente = p.tipo == TIPO_PERMANENTE || p.tipo == TIPO_TRANSFERENCIA;
    let puede_revocar = p.soy_dueno
        && (p.estado == "APROBADO" || p.estado == "PROGRAMADO")
        && (p.tipo == TIPO_TEMPORAL || p.tipo == TIPO_PERMANENTE);
    PermisoUi {
        id: p.id.to_string().into(),
        id_revision: p.id_revision.to_string().into(),
        revision: p.revision.as_str().into(),
        registro_patronal: p.registro_patronal.as_str().into(),
        cliente: p.cliente.as_str().into(),
        dueno: p.dueno.as_str().into(),
        solicitante: p.solicitante.as_str().into(),
        obra_numero: p.obra_numero.as_str().into(),
        tipo: tipo_legible(&p.tipo).into(),
        estado: p.estado.as_str().into(),
        vigencia: p.vigencia_horas.map(|h| format!("{h} h")).unwrap_or_default().into(),
        inicia: p.inicia_at.as_deref().map(fecha_legible).unwrap_or_default().into(),
        expira: p.expira_at.as_deref().map(fecha_legible).unwrap_or_default().into(),
        revocado: p.revocado_at.as_deref().map(fecha_legible).unwrap_or_default().into(),
        motivo: p.motivo.clone().unwrap_or_default().into(),
        creado: fecha_legible(&p.creado).into(),
        soy_dueno: p.soy_dueno,
        es_permanente,
        es_transferencia: p.tipo == TIPO_TRANSFERENCIA,
        puede_revocar,
    }
}

fn entero_ui(n: i64) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

/// Publica las 4 listas categorizadas y las insignias en `AppData`.
fn publicar_listas_permisos(app: &AppData, lista_permisos: &[PermisoInfo]) {
    let todos: Vec<PermisoUi> = lista_permisos.iter().map(permiso_a_ui).collect();
    let pendientes_recibidos: Vec<PermisoUi> = lista_permisos
        .iter()
        .filter(|p| p.soy_dueno && p.estado == "PENDIENTE")
        .map(permiso_a_ui)
        .collect();
    let pendientes_enviados: Vec<PermisoUi> = lista_permisos
        .iter()
        .filter(|p| !p.soy_dueno && p.estado == "PENDIENTE")
        .map(permiso_a_ui)
        .collect();
    let otorgados: Vec<PermisoUi> = lista_permisos
        .iter()
        .filter(|p| p.soy_dueno && p.estado != "PENDIENTE")
        .map(permiso_a_ui)
        .collect();
    let recibidos: Vec<PermisoUi> = lista_permisos
        .iter()
        .filter(|p| !p.soy_dueno && p.estado != "PENDIENTE")
        .map(permiso_a_ui)
        .collect();

    let pendientes_para_mi = entero_ui(pendientes_recibidos.len() as i64);
    // Al llegar la primera solicitud pendiente, la vigencia por omisión se recalcula desde ahora
    let llego_primera_solicitud = app.get_permisos_pendientes_recibidos().row_count() == 0
        && !pendientes_recibidos.is_empty();
    app.set_colaboracion_permisos(ModelRc::new(VecModel::from(todos)));
    app.set_permisos_pendientes_recibidos(ModelRc::new(VecModel::from(pendientes_recibidos)));
    app.set_permisos_pendientes_enviados(ModelRc::new(VecModel::from(pendientes_enviados)));
    app.set_permisos_otorgados(ModelRc::new(VecModel::from(otorgados)));
    app.set_permisos_recibidos(ModelRc::new(VecModel::from(recibidos)));
    app.set_permisos_pendientes_para_mi(pendientes_para_mi);
    if llego_primera_solicitud {
        aplicar_preset_aprobacion(app, 24);
    }
    *ULTIMA_LISTA_PERMISOS.lock().unwrap_or_else(|e| e.into_inner()) = Some(lista_permisos.to_vec());
}

/// `true` si la lista de permisos difiere de la última publicada en la interfaz.
fn listas_cambiaron(lista: &[PermisoInfo]) -> bool {
    ULTIMA_LISTA_PERMISOS.lock().unwrap_or_else(|e| e.into_inner()).as_deref() != Some(lista)
}

/// Compara el snapshot anterior de permisos con la lista actual y devuelve eventos en tiempo real.
/// En la primera ejecución (`prev.is_none()`) no emite eventos históricos.
pub(crate) fn detectar_eventos_permisos(
    prev: &Option<HashMap<Uuid, String>>,
    actual: &[PermisoInfo],
) -> Vec<EventoPermiso> {
    let Some(mapa) = prev else {
        return Vec::new();
    };
    let mut eventos = Vec::new();
    for p in actual {
        let anterior = mapa.get(&p.id).map(String::as_str);
        let contexto = if p.obra_numero.trim().is_empty() {
            format!("revisión «{}»", p.revision)
        } else {
            format!("obra {} (revisión «{}»)", p.obra_numero, p.revision)
        };
        let inicia = p
            .inicia_at
            .as_deref()
            .map(fecha_legible)
            .unwrap_or_else(|| "sin fecha".to_string());
        let expira = p
            .expira_at
            .as_deref()
            .map(fecha_legible)
            .unwrap_or_else(|| "sin fecha".to_string());

        // 1. Nueva solicitud pendiente para el dueño
        if p.soy_dueno && p.estado == "PENDIENTE" && anterior.is_none() {
            eventos.push(EventoPermiso {
                titulo: "Nueva solicitud de permiso".to_string(),
                mensaje: format!("{} solicita editar {}.", p.solicitante, contexto),
                tipo: "solicitud",
                recalcular_revision: false,
            });
            continue;
        }

        // 2. Permiso temporal recibido pasa a PROGRAMADO (inicia en una fecha futura)
        if !p.soy_dueno && p.estado == "PROGRAMADO" && anterior != Some("PROGRAMADO") {
            eventos.push(EventoPermiso {
                titulo: "Permiso programado".to_string(),
                mensaje: format!(
                    "{} te otorgó permiso temporal programado: inicia {}, vence {}.",
                    p.dueno, inicia, expira
                ),
                tipo: "info",
                recalcular_revision: false,
            });
            continue;
        }

        // 3. Permiso recibido pasa a APROBADO (activo ahora)
        if !p.soy_dueno && p.estado == "APROBADO" && anterior != Some("APROBADO") {
            if p.tipo == TIPO_TRANSFERENCIA {
                eventos.push(EventoPermiso {
                    titulo: "Revisión transferida".to_string(),
                    mensaje: format!("{} te transfirió la revisión «{}».", p.dueno, p.revision),
                    tipo: "aprobado",
                    recalcular_revision: true,
                });
            } else if anterior == Some("PROGRAMADO") {
                let hasta = if p.expira_at.is_some() {
                    format!(" hasta {expira}")
                } else {
                    String::new()
                };
                eventos.push(EventoPermiso {
                    titulo: "Permiso de edición activo".to_string(),
                    mensaje: format!(
                        "El permiso que te otorgó {} en {} ya inició: puedes editar{}.",
                        p.dueno, contexto, hasta
                    ),
                    tipo: "aprobado",
                    recalcular_revision: true,
                });
            } else {
                let vigencia = if p.tipo == TIPO_PERMANENTE {
                    "permiso permanente (de por vida)".to_string()
                } else if p.expira_at.is_some() {
                    format!("permiso temporal hasta {expira}")
                } else {
                    "permiso temporal".to_string()
                };
                eventos.push(EventoPermiso {
                    titulo: "Permiso de edición concedido".to_string(),
                    mensaje: format!("{} te otorgó {} en {}.", p.dueno, vigencia, contexto),
                    tipo: "aprobado",
                    recalcular_revision: true,
                });
            }
            continue;
        }

        // 4. Solicitud propia rechazada, o permiso recibido revocado/expirado. Solo con un estado
        // anterior conocido: al bajar el historial no deben salir avisos viejos.
        if !p.soy_dueno
            && matches!(p.estado.as_str(), "REVOCADO" | "EXPIRADO" | "RECHAZADO")
            && anterior.is_some_and(|a| a != p.estado.as_str())
        {
            let (titulo, mensaje) = match p.estado.as_str() {
                "RECHAZADO" => (
                    "Solicitud rechazada".to_string(),
                    format!("{} rechazó tu solicitud de edición en {}.", p.dueno, contexto),
                ),
                "REVOCADO" => (
                    "Permiso finalizado — Solo lectura".to_string(),
                    format!(
                        "Tu permiso en {} fue revocado por el propietario. Regresaste a modo solo lectura.",
                        contexto
                    ),
                ),
                _ => (
                    "Permiso finalizado — Solo lectura".to_string(),
                    format!("Tu permiso en {} ha expirado. Regresaste a modo solo lectura.", contexto),
                ),
            };
            eventos.push(EventoPermiso {
                titulo,
                mensaje,
                tipo: "revocado",
                recalcular_revision: true,
            });
        }
    }
    eventos
}

/// Actualiza el snapshot global de permisos y devuelve los eventos detectados.
fn actualizar_snapshot_y_detectar(lista: &[PermisoInfo]) -> Vec<EventoPermiso> {
    let mut guard = ESTADOS_PERMISOS_CONOCIDOS.lock().unwrap_or_else(|e| e.into_inner());
    let eventos = detectar_eventos_permisos(&guard, lista);
    let nuevo_mapa: HashMap<Uuid, String> = lista.iter().map(|p| (p.id, p.estado.clone())).collect();
    *guard = Some(nuevo_mapa);
    eventos
}

/// Muestra la notificación flotante en tiempo real (arriba a la derecha) y un toast.
fn mostrar_notificacion_permiso(ui: &MainWindow, titulo: &str, mensaje: &str, tipo: &str) {
    let app = ui.global::<AppData>();
    app.set_permiso_noti_titulo(titulo.into());
    app.set_permiso_noti_mensaje(mensaje.into());
    app.set_permiso_noti_tipo(tipo.into());
    app.set_permiso_noti_visible(true);
    show_toast_message(ui, mensaje);
}

/// Cierra automáticamente cualquier modal de edición abierto cuando la revisión pasa a solo lectura.
pub fn cerrar_modales_edicion_por_solo_lectura(app: &AppData) {
    app.set_show_obra_modal(false);
    app.set_show_obras_lote_modal(false);
    app.set_show_delete_obra_modal(false);
    app.set_show_reporte_edit_modal(false);
    app.set_show_reporte_add_obra_modal(false);
    app.set_show_reporte_batch_edit_modal(false);
    app.set_show_reporte_confirm_batch_dias_modal(false);
    app.set_show_reporte_confirmar_revertir(false);
    app.set_show_asig_asistente(false);
    app.set_show_asig_obra_agregar_modal(false);
}

/// Decide si hay que cerrar los modales de edición: al pasar de editable a solo lectura o al cambiar
/// la revisión abierta. Así no se vuelven a cerrar en cada vigilancia de 3 s.
pub fn debe_cerrar_modales_edicion(previo: Option<(Uuid, bool)>, rev: Uuid, editable: bool) -> bool {
    if editable {
        return false;
    }
    let cambio_de_revision = previo.map(|(r, _)| r) != Some(rev);
    let paso_a_solo_lectura = previo == Some((rev, true));
    cambio_de_revision || paso_a_solo_lectura
}

/// Aplica a AppData el estado de edición de la revisión abierta y detecta transiciones
/// inmediatas `editable -> solo lectura` para bloquear UI y cerrar modales al instante.
fn aplicar_estado(ui: &MainWindow, rev: Uuid, estado: &EstadoEdicion, notificar_transicion: bool) {
    let app = ui.global::<AppData>();
    let previo_editable = {
        let mut guard = ULTIMO_EDITABLE_REV.lock().unwrap_or_else(|e| e.into_inner());
        let prev = *guard;
        *guard = Some((rev, estado.editable));
        prev
    };

    app.set_revision_solo_lectura(!estado.editable);
    app.set_revision_dueno_nombre(estado.dueno.clone().unwrap_or_default().into());
    if estado.editable {
        app.set_revision_permiso_permanente(estado.es_permanente);
        app.set_revision_permiso_vence(
            if estado.es_permanente {
                "".into()
            } else {
                estado.vence.as_deref().map(fecha_legible).unwrap_or_default().into()
            },
        );
    } else {
        app.set_revision_permiso_permanente(false);
        app.set_revision_permiso_vence("".into());
    }
    if debe_cerrar_modales_edicion(previo_editable, rev, estado.editable) {
        cerrar_modales_edicion_por_solo_lectura(&app);
    }
    app.set_revision_solicitud_pendiente(estado.solicitud_pendiente);
    app.set_revision_soy_dueno(estado.soy_dueno);
    app.set_revision_sin_dueno(estado.sin_dueno);

    if notificar_transicion && previo_editable == Some((rev, true)) && !estado.editable {
        mostrar_notificacion_permiso(
            ui,
            "Permiso finalizado / revocado",
            "Permiso finalizado / revocado: regresaste a modo solo lectura.",
            "revocado",
        );
    }
}

/// Pone el estado de la revisión abierta como si no tuviera restricciones ni permisos.
fn limpiar_estado_revision(app: &AppData) {
    *ULTIMO_EDITABLE_REV.lock().unwrap_or_else(|e| e.into_inner()) = None;
    app.set_revision_solo_lectura(false);
    app.set_revision_dueno_nombre("".into());
    app.set_revision_permiso_vence("".into());
    app.set_revision_permiso_permanente(false);
    app.set_revision_solicitud_pendiente(false);
    app.set_revision_soy_dueno(false);
    app.set_revision_sin_dueno(false);
}

/// Carga alertas (según el filtro y el interruptor de no leídas) y permisos, actualiza las 4 listas
/// categorizadas y las insignias, y procesa eventos en tiempo real.
fn cargar_listas(ui: &MainWindow, pool: Arc<DbPool>) {
    let Some(analista) = id_analista_actual() else { return };
    let app = ui.global::<AppData>();
    let solo_no_leidas = app.get_colaboracion_solo_no_leidas();
    let filtro = uuid_de(app.get_colaboracion_filtro_revision_id().as_str());
    app.set_colaboracion_cargando(true);
    let pool_ui = pool.clone();

    en_hilo(
        ui,
        pool,
        move |c| {
            let lista_alertas = alertas::listar(c, analista, solo_no_leidas, filtro)?;
            let lista_permisos = permisos::listar(c, analista)?;
            let no_leidas = alertas::contar_no_leidas(c, analista)?;
            Ok((lista_alertas, lista_permisos, no_leidas))
        },
        move |ui, resultado| {
            let app = ui.global::<AppData>();
            app.set_colaboracion_cargando(false);
            match resultado {
                Ok((lista_alertas, lista_permisos, no_leidas)) => {
                    let alertas_ui: Vec<AlertaUi> = lista_alertas.iter().map(alerta_a_ui).collect();
                    app.set_colaboracion_alertas(ModelRc::new(VecModel::from(alertas_ui)));
                    app.set_alertas_no_leidas(entero_ui(no_leidas));
                    publicar_listas_permisos(&app, &lista_permisos);

                    let eventos = actualizar_snapshot_y_detectar(&lista_permisos);
                    let mut debe_recalcular = false;
                    for ev in &eventos {
                        mostrar_notificacion_permiso(ui, &ev.titulo, &ev.mensaje, ev.tipo);
                        debe_recalcular |= ev.recalcular_revision;
                    }
                    if debe_recalcular {
                        recalcular_revision_abierta(ui, pool_ui);
                    }
                }
                Err(e) => show_toast_message(ui, &e),
            }
        },
    );
}

/// Refresco ligero en segundo plano (usado por el observador remoto `pg_notify` y el vigilante local de 3 s).
fn refrescar_estado_tiempo_real(ui: &MainWindow, pool: Arc<DbPool>) {
    if VIGILANTE_OCUPADO.swap(true, Ordering::SeqCst) {
        return;
    }
    let Some(analista) = id_analista_actual() else {
        VIGILANTE_OCUPADO.store(false, Ordering::SeqCst);
        let app = ui.global::<AppData>();
        app.set_alertas_no_leidas(0);
        app.set_permisos_pendientes_para_mi(0);
        return;
    };
    let app = ui.global::<AppData>();
    let rev_txt = app.get_selected_revision_id().to_string();
    let rev_opt = uuid_de(&rev_txt);
    let ui_weak = ui.as_weak();

    thread::spawn(move || {
        let resultado = match pool.get() {
            Ok(mut c) => (|| -> Result<(i64, Vec<PermisoInfo>, Option<EstadoEdicion>), String> {
                let no_leidas = alertas::contar_no_leidas(&mut *c, analista)?;
                let lista_permisos = permisos::listar(&mut *c, analista)?;
                let estado_rev = match rev_opt {
                    Some(rev) => Some(permisos::estado_edicion(&mut *c, rev, Some(analista))?),
                    None => None,
                };
                Ok((no_leidas, lista_permisos, estado_rev))
            })(),
            Err(e) => Err(format!("Error de conexión: {e}")),
        };

        let _ = slint::invoke_from_event_loop(move || {
            VIGILANTE_OCUPADO.store(false, Ordering::SeqCst);
            let Some(ui) = ui_weak.upgrade() else { return };
            if let Ok((no_leidas, lista_permisos, estado_rev)) = resultado {
                let app = ui.global::<AppData>();
                app.set_alertas_no_leidas(entero_ui(no_leidas));
                // Republicar reiniciaría el desplazamiento y los controles de PermisosView
                if listas_cambiaron(&lista_permisos) {
                    publicar_listas_permisos(&app, &lista_permisos);
                }

                let eventos = actualizar_snapshot_y_detectar(&lista_permisos);
                for ev in &eventos {
                    mostrar_notificacion_permiso(&ui, &ev.titulo, &ev.mensaje, ev.tipo);
                }

                if let (Some(rev), Some(estado)) = (rev_opt, estado_rev) {
                    if app.get_selected_revision_id().as_str() == rev_txt {
                        // Si no hubo ya un evento de revocación/expiración mostrado arriba, notificar la transición local
                        let ya_notifico_rev = eventos.iter().any(|e| e.tipo == "revocado");
                        aplicar_estado(&ui, rev, &estado, !ya_notifico_rev);
                    }
                }
            }
        });
    });
}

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
                    aplicar_estado(ui, rev, &estado, !con_avisos);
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
    let Some(pool) = crate::db::get_global_pool().or(pool) else {
        limpiar_estado_revision(&ui.global::<AppData>());
        return;
    };
    cargar_estado_revision(ui, pool, rev_id.to_string(), rev, true);
}

/// Llamado al navegar a la vista dedicada de Gestión de Permisos (`view_idx == 12`).
pub fn al_abrir_vista_permisos(ui: &MainWindow, pool: Option<Arc<DbPool>>) {
    // Las fechas por omisión se recalculan en cada apertura: tras horas abierta la app quedarían viejas
    aplicar_preset_aprobacion(&ui.global::<AppData>(), 24);
    let Some(pool) = pool_o_aviso(ui, &pool) else { return };
    cargar_listas(ui, pool);
    // Sincronización rápida no bloqueante para traer eventos remotos recientes
    permisos::avisar_servidor();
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

/// Indica si el permiso `id` de la lista del modal es una transferencia de revisión.
fn es_transferencia(app: &AppData, id: &str) -> bool {
    app.get_colaboracion_permisos()
        .iter()
        .any(|p| p.id.as_str() == id && p.es_transferencia)
}

/// Obras de una revisión (id y número) para el modal de solicitud, ordenadas por número.
fn listar_obras_de_revision(c: &mut Client, rev: Uuid) -> Result<Vec<(Uuid, String)>, String> {
    let filas = c
        .query(
            "SELECT id, COALESCE(numero, '') FROM registros_obras WHERE id_revision = $1 ORDER BY numero",
            &[&rev],
        )
        .map_err(|e| format!("Error al listar las obras de la revisión: {e}"))?;
    Ok(filas
        .iter()
        .map(|r| {
            let id: Uuid = r.get(0);
            let numero: String = r.get(1);
            (id, numero)
        })
        .collect())
}

/// Consulta las revisiones propias del analista para el modal "+ Conceder permiso".
fn listar_revisiones_propias(c: &mut Client, analista: Uuid) -> Result<Vec<(Uuid, String)>, String> {
    let filas = c
        .query(
            "SELECT r.id, COALESCE(r.nombre, ''), COALESCE(rp.registro, ''), COALESCE(cl.nombre, '') \
               FROM revisiones r \
               LEFT JOIN registros_patronales rp ON rp.id = r.id_registro_patronal \
               LEFT JOIN clientes cl ON cl.id = rp.id_cliente \
              WHERE r.id_analista_responsable = $1 \
              ORDER BY COALESCE(cl.nombre, ''), COALESCE(r.nombre, '')",
            &[&analista],
        )
        .map_err(|e| format!("Error al listar tus revisiones: {e}"))?;
    Ok(filas
        .iter()
        .map(|r| {
            let id: Uuid = r.get(0);
            let rev: String = r.get(1);
            let rp: String = r.get(2);
            let cl: String = r.get(3);
            let etiqueta = format!("{rev} ({cl} · RP {rp})");
            (id, etiqueta)
        })
        .collect())
}

/// Conecta los callbacks de permisos y alertas, registra el observador de eventos remotos en tiempo
/// real y arranca el vigilante local de expiraciones (cada 3 s).
pub fn wire_colaboracion_callbacks(main_window: &MainWindow, db_pool: Option<Arc<DbPool>>) {
    let app_logic = main_window.global::<AppLogic>();

    // Inicializar presets por defecto (+24 h)
    {
        let app = main_window.global::<AppData>();
        aplicar_preset_aprobacion(&app, 24);
        aplicar_preset_conceder(&app, 24);
        aplicar_preset_compartir(&app, 24);
    }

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
        app_logic.on_permisos_vista_refrescar(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let Some(pool) = pool_o_aviso(&ui, &pool) else { return };
            permisos::avisar_servidor();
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

    // --- Solicitar permiso (desde franja solo lectura) ---
    {
        let ui_weak = main_window.as_weak();
        let pool = db_pool.clone();
        app_logic.on_permiso_solicitar_abrir(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            if analista_o_aviso(&ui).is_none() {
                return;
            }
            let Some(pool) = pool_o_aviso(&ui, &pool) else { return };
            let Some(rev) = uuid_de(ui.global::<AppData>().get_selected_revision_id().as_str()) else {
                show_toast_message(&ui, "Abre primero la revisión que quieres editar.");
                return;
            };
            en_hilo(
                &ui,
                pool,
                move |c| listar_obras_de_revision(c, rev),
                move |ui, resultado| match resultado {
                    Ok(obras) => {
                        let (ids, numeros): (Vec<Uuid>, Vec<String>) = obras.into_iter().unzip();
                        let mut opciones = vec![SharedString::from("Toda la revisión")];
                        opciones.extend(numeros.iter().map(|n| SharedString::from(n.as_str())));
                        *SOLICITUD_OBRA_IDS.lock().unwrap_or_else(|e| e.into_inner()) = ids;
                        let app = ui.global::<AppData>();
                        // Con una sola obra, esa es la que casi seguro necesita el analista
                        app.set_solicitud_obra_indice(if numeros.len() == 1 { 1 } else { 0 });
                        app.set_solicitud_obras(ModelRc::new(VecModel::from(opciones)));
                        app.set_solicitud_tipo(0);
                        app.set_solicitud_motivo("".into());
                        app.set_show_solicitar_permiso(true);
                    }
                    Err(e) => show_toast_message(ui, &e),
                },
            );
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
            // 0 = Temporal, 1 = Permanente (de por vida, revocable), 2 = Transferencia de la revisión
            let tipo = match app.get_solicitud_tipo() {
                1 => TIPO_PERMANENTE,
                2 => TIPO_TRANSFERENCIA,
                _ => TIPO_TEMPORAL,
            };
            let motivo = app.get_solicitud_motivo().trim().to_string();
            // Obra elegida en el modal: 0 = toda la revisión (sin obra); k > 0 = obra k-1 de la lista
            let id_obra = usize::try_from(app.get_solicitud_obra_indice())
                .ok()
                .filter(|&i| i > 0)
                .and_then(|i| SOLICITUD_OBRA_IDS.lock().unwrap_or_else(|e| e.into_inner()).get(i - 1).copied());
            app.set_show_solicitar_permiso(false);
            app.set_solicitud_motivo("".into());
            mutar_permiso(&ui, pool, move |c| {
                permisos::solicitar_con_obra(c, rev, id_obra, analista, tipo, &motivo)
                    .map(|_| "Solicitud enviada al dueño de la revisión.".to_string())
            });
        });
    }

    // --- Compartir revisión propia (desde franja verde del dueño) ---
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
                        let nombres_ui: Vec<SharedString> =
                            nombres.iter().map(|n| SharedString::from(n.as_str())).collect();
                        let app = ui.global::<AppData>();
                        app.set_compartir_analistas(ModelRc::new(VecModel::from(nombres_ui)));
                        app.set_compartir_indice(0);
                        app.set_compartir_tipo(0);
                        aplicar_preset_compartir(&app, 24);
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
        app_logic.on_compartir_preset_temporal(move |horas| {
            let Some(ui) = ui_weak.upgrade() else { return };
            aplicar_preset_compartir(&ui.global::<AppData>(), i64::from(horas));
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
            let tipo = app.get_compartir_tipo();
            if tipo == 2 {
                app.set_show_compartir_revision(false);
                mutar_permiso(&ui, pool, move |c| {
                    permisos::conceder(c, rev, analista, beneficiario, TIPO_TRANSFERENCIA, HORAS_POR_DEFECTO)?;
                    Ok("Revisión transferida.".to_string())
                });
                return;
            }
            let permanente = tipo == 1;
            let (ini_iso, exp_iso) = if permanente {
                (None, None)
            } else {
                let ini = match parsear_fecha_hora_local(
                    app.get_compartir_inicio_fecha().as_str(),
                    app.get_compartir_inicio_hora().as_str(),
                ) {
                    Ok(v) => v,
                    Err(e) => {
                        show_toast_message(&ui, &e);
                        return;
                    }
                };
                let exp = match parsear_fecha_hora_local(
                    app.get_compartir_fin_fecha().as_str(),
                    app.get_compartir_fin_hora().as_str(),
                ) {
                    Ok(v) => v,
                    Err(e) => {
                        show_toast_message(&ui, &e);
                        return;
                    }
                };
                (Some(ini), Some(exp))
            };
            app.set_show_compartir_revision(false);
            mutar_permiso(&ui, pool, move |c| {
                permisos::conceder_con_vigencia(
                    c,
                    rev,
                    None,
                    analista,
                    beneficiario,
                    permanente,
                    ini_iso.as_deref(),
                    exp_iso.as_deref(),
                )?;
                Ok(if permanente {
                    "Permiso permanente concedido correctamente.".to_string()
                } else {
                    "Permiso temporal concedido correctamente.".to_string()
                })
            });
        });
    }

    // --- Modal "+ Conceder permiso" desde la vista PermisosView ---
    {
        let ui_weak = main_window.as_weak();
        let pool = db_pool.clone();
        app_logic.on_conceder_permiso_abrir(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let Some(analista) = analista_o_aviso(&ui) else { return };
            let Some(pool) = pool_o_aviso(&ui, &pool) else { return };
            en_hilo(
                &ui,
                pool,
                move |c| {
                    let revs = listar_revisiones_propias(c, analista)?;
                    let analistas = permisos::otros_analistas(c, analista)?;
                    Ok((revs, analistas))
                },
                move |ui, resultado| match resultado {
                    Ok((revs, _)) if revs.is_empty() => {
                        show_toast_message(ui, "No tienes revisiones asignadas como propietario para compartir.");
                    }
                    Ok((_, analistas)) if analistas.is_empty() => {
                        show_toast_message(ui, "No hay otros analistas activos para conceder permiso.");
                    }
                    Ok((revs, analistas)) => {
                        let (rev_ids, rev_labels): (Vec<Uuid>, Vec<String>) = revs.into_iter().unzip();
                        let (ana_ids, ana_labels): (Vec<Uuid>, Vec<String>) = analistas.into_iter().unzip();
                        *CONCEDER_REV_IDS.lock().unwrap_or_else(|e| e.into_inner()) = rev_ids;
                        *CONCEDER_ANA_IDS.lock().unwrap_or_else(|e| e.into_inner()) = ana_ids;
                        let app = ui.global::<AppData>();
                        app.set_conceder_revisiones(ModelRc::new(VecModel::from(
                            rev_labels.into_iter().map(SharedString::from).collect::<Vec<_>>(),
                        )));
                        app.set_conceder_rev_indice(0);
                        app.set_conceder_analistas(ModelRc::new(VecModel::from(
                            ana_labels.into_iter().map(SharedString::from).collect::<Vec<_>>(),
                        )));
                        app.set_conceder_ana_indice(0);
                        app.set_conceder_tipo(0);
                        aplicar_preset_conceder(&app, 24);
                        app.set_show_conceder_permiso_modal(true);
                    }
                    Err(e) => show_toast_message(ui, &e),
                },
            );
        });
    }

    {
        let ui_weak = main_window.as_weak();
        app_logic.on_conceder_permiso_cerrar(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            ui.global::<AppData>().set_show_conceder_permiso_modal(false);
        });
    }

    {
        let ui_weak = main_window.as_weak();
        app_logic.on_conceder_preset_temporal(move |horas| {
            let Some(ui) = ui_weak.upgrade() else { return };
            aplicar_preset_conceder(&ui.global::<AppData>(), i64::from(horas));
        });
    }

    {
        let ui_weak = main_window.as_weak();
        let pool = db_pool.clone();
        app_logic.on_conceder_permiso_enviar(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let Some(analista) = analista_o_aviso(&ui) else { return };
            let Some(pool) = pool_o_aviso(&ui, &pool) else { return };
            let app = ui.global::<AppData>();
            let rev = usize::try_from(app.get_conceder_rev_indice()).ok().and_then(|i| {
                CONCEDER_REV_IDS.lock().unwrap_or_else(|e| e.into_inner()).get(i).copied()
            });
            let Some(rev) = rev else {
                show_toast_message(&ui, "Selecciona una revisión.");
                return;
            };
            let beneficiario = usize::try_from(app.get_conceder_ana_indice()).ok().and_then(|i| {
                CONCEDER_ANA_IDS.lock().unwrap_or_else(|e| e.into_inner()).get(i).copied()
            });
            let Some(beneficiario) = beneficiario else {
                show_toast_message(&ui, "Selecciona un analista beneficiario.");
                return;
            };
            let tipo = app.get_conceder_tipo();
            if tipo == 2 {
                app.set_show_conceder_permiso_modal(false);
                mutar_permiso(&ui, pool, move |c| {
                    permisos::conceder(c, rev, analista, beneficiario, TIPO_TRANSFERENCIA, HORAS_POR_DEFECTO)?;
                    Ok("Revisión transferida.".to_string())
                });
                return;
            }
            let permanente = tipo == 1;
            let (ini_iso, exp_iso) = if permanente {
                (None, None)
            } else {
                let ini = match parsear_fecha_hora_local(
                    app.get_conceder_inicio_fecha().as_str(),
                    app.get_conceder_inicio_hora().as_str(),
                ) {
                    Ok(v) => v,
                    Err(e) => {
                        show_toast_message(&ui, &e);
                        return;
                    }
                };
                let exp = match parsear_fecha_hora_local(
                    app.get_conceder_fin_fecha().as_str(),
                    app.get_conceder_fin_hora().as_str(),
                ) {
                    Ok(v) => v,
                    Err(e) => {
                        show_toast_message(&ui, &e);
                        return;
                    }
                };
                (Some(ini), Some(exp))
            };
            app.set_show_conceder_permiso_modal(false);
            mutar_permiso(&ui, pool, move |c| {
                permisos::conceder_con_vigencia(
                    c,
                    rev,
                    None,
                    analista,
                    beneficiario,
                    permanente,
                    ini_iso.as_deref(),
                    exp_iso.as_deref(),
                )?;
                Ok(if permanente {
                    "Permiso permanente concedido correctamente.".to_string()
                } else {
                    "Permiso temporal concedido correctamente.".to_string()
                })
            });
        });
    }

    // --- Presets y aprobación con vigencia en PermisosView ---
    {
        let ui_weak = main_window.as_weak();
        app_logic.on_permiso_preset_temporal(move |horas| {
            let Some(ui) = ui_weak.upgrade() else { return };
            aplicar_preset_aprobacion(&ui.global::<AppData>(), i64::from(horas));
        });
    }

    {
        let ui_weak = main_window.as_weak();
        let pool = db_pool.clone();
        app_logic.on_permiso_aprobar_con_vigencia(move |id| {
            let Some(ui) = ui_weak.upgrade() else { return };
            let Some(analista) = analista_o_aviso(&ui) else { return };
            let Some(pool) = pool_o_aviso(&ui, &pool) else { return };
            let Some(id_perm) = uuid_de(id.as_str()) else { return };
            let app = ui.global::<AppData>();
            // Una transferencia no tiene vigencia: se aprueba como cualquier respuesta
            if es_transferencia(&app, id.as_str()) {
                mutar_permiso(&ui, pool, move |c| {
                    permisos::responder(c, id_perm, analista, true, HORAS_POR_DEFECTO)?;
                    Ok("Transferencia aprobada: la revisión cambió de dueño.".to_string())
                });
                return;
            }
            let permanente = app.get_permiso_aprob_permanente();
            let (ini_iso, exp_iso) = if permanente {
                (None, None)
            } else {
                let ini = match parsear_fecha_hora_local(
                    app.get_permiso_aprob_inicio_fecha().as_str(),
                    app.get_permiso_aprob_inicio_hora().as_str(),
                ) {
                    Ok(v) => v,
                    Err(e) => {
                        show_toast_message(&ui, &e);
                        return;
                    }
                };
                let exp = match parsear_fecha_hora_local(
                    app.get_permiso_aprob_fin_fecha().as_str(),
                    app.get_permiso_aprob_fin_hora().as_str(),
                ) {
                    Ok(v) => v,
                    Err(e) => {
                        show_toast_message(&ui, &e);
                        return;
                    }
                };
                (Some(ini), Some(exp))
            };
            mutar_permiso(&ui, pool, move |c| {
                permisos::aprobar_con_vigencia(
                    c,
                    id_perm,
                    analista,
                    permanente,
                    ini_iso.as_deref(),
                    exp_iso.as_deref(),
                )?;
                Ok(if permanente {
                    "Permiso permanente aprobado correctamente.".to_string()
                } else {
                    "Permiso temporal aprobado correctamente.".to_string()
                })
            });
        });
    }

    // --- Notificación flotante en tiempo real ---
    {
        let ui_weak = main_window.as_weak();
        app_logic.on_permiso_noti_cerrar(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            ui.global::<AppData>().set_permiso_noti_visible(false);
        });
    }

    {
        let ui_weak = main_window.as_weak();
        let pool = db_pool.clone();
        app_logic.on_permiso_noti_ir_permisos(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let app = ui.global::<AppData>();
            app.set_permiso_noti_visible(false);
            app.set_current_view(12);
            al_abrir_vista_permisos(&ui, pool.clone());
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

    // --- Observador remoto en tiempo real (disparado al llegar pg_notify('docu_permisos', ...) o bajada remota) ---
    {
        let ui_weak = main_window.as_weak();
        let pool_fallback = db_pool.clone();
        crate::sync_local::registrar_observador_remoto(Box::new(move || {
            let ui_weak2 = ui_weak.clone();
            let pool_fb = pool_fallback.clone();
            let _ = slint::invoke_from_event_loop(move || {
                let Some(ui) = ui_weak2.upgrade() else { return };
                let Some(pool) = crate::db::get_global_pool().or(pool_fb) else { return };
                refrescar_estado_tiempo_real(&ui, pool);
            });
        }));
    }

    // --- Vigilante local de expiraciones y refresco cada 3 s ---
    {
        let ui_weak = main_window.as_weak();
        let pool_fallback = db_pool.clone();
        let vigilar = move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let Some(pool) = crate::db::get_global_pool().or_else(|| pool_fallback.clone()) else {
                return;
            };
            refrescar_estado_tiempo_real(&ui, pool);
        };
        vigilar();
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::Repeated, INTERVALO_VIGILANTE_PERMISOS, vigilar);
        // El temporizador debe seguir vivo mientras corra la aplicación.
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

    fn permiso_demo(id: Uuid, soy_dueno: bool, tipo: &str, estado: &str) -> PermisoInfo {
        PermisoInfo {
            id,
            id_revision: Uuid::now_v7(),
            revision: "Rev 2026".to_string(),
            registro_patronal: "A1234567890".to_string(),
            cliente: "Constructora Demo".to_string(),
            id_dueno: Uuid::now_v7(),
            dueno: "Ana Dueña".to_string(),
            id_solicitante: Uuid::now_v7(),
            solicitante: "Carlos Solicitante".to_string(),
            id_registro_obra: None,
            obra_numero: "C0991234".to_string(),
            tipo: tipo.to_string(),
            estado: estado.to_string(),
            vigencia_horas: Some(24),
            inicia_at: None,
            expira_at: Some("2026-12-08T17:05:00.000Z".to_string()),
            revocado_at: None,
            motivo: Some("Corrección urgente".to_string()),
            creado: "2026-12-07T17:05:00.000Z".to_string(),
            soy_dueno,
        }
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
    fn colaboracion_parsear_fecha_hora_local_valida_e_invalida() {
        let iso = parsear_fecha_hora_local("25/04/2026", "14:30").expect("debe parsear fecha/hora local");
        assert!(iso.ends_with('Z'), "debe devolver RFC3339 UTC: {iso}");
        assert_eq!(fecha_legible(&iso), "25/04/2026 14:30");

        assert!(parsear_fecha_hora_local("", "14:30").is_err());
        assert!(parsear_fecha_hora_local("25/04/2026", "").is_err());
        assert!(parsear_fecha_hora_local("2026-04-25", "14:30").is_err());
        assert!(parsear_fecha_hora_local("31/02/2026", "14:30").is_err());
        assert!(parsear_fecha_hora_local("25/04/2026", "25:99").is_err());
    }

    #[test]
    fn colaboracion_preset_temporal_devuelve_formato_parseable() {
        let (if_, ih, ff, fh) = preset_temporal_local(24);
        let ini = parsear_fecha_hora_local(&if_, &ih).expect("inicio válido");
        let fin = parsear_fecha_hora_local(&ff, &fh).expect("fin válido");
        let dt_ini = DateTime::parse_from_rfc3339(&ini).unwrap();
        let dt_fin = DateTime::parse_from_rfc3339(&fin).unwrap();
        assert_eq!((dt_fin - dt_ini).num_hours(), 24);
    }

    #[test]
    fn colaboracion_tipo_legible_de_cada_tipo() {
        assert_eq!(tipo_legible(TIPO_TEMPORAL), "Temporal");
        assert_eq!(tipo_legible(TIPO_PERMANENTE), "Permanente (de por vida)");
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

    #[test]
    fn colaboracion_detectar_eventos_tiempo_real_sin_spam_inicial() {
        let id1 = Uuid::now_v7();
        let p_pend = permiso_demo(id1, true, TIPO_TEMPORAL, "PENDIENTE");

        // Primera carga (prev = None): no debe emitir notificaciones históricas
        assert!(detectar_eventos_permisos(&None, std::slice::from_ref(&p_pend)).is_empty());

        // Con snapshot vacío previo: llega nueva solicitud pendiente para el dueño
        let prev = Some(HashMap::new());
        let evs = detectar_eventos_permisos(&prev, &[p_pend]);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].tipo, "solicitud");
        assert!(evs[0].mensaje.contains("Carlos Solicitante"));
        assert!(evs[0].mensaje.contains("C0991234"));

        // Permiso del solicitante pasa de PENDIENTE a APROBADO (permanente)
        let id2 = Uuid::now_v7();
        let mut mapa = HashMap::new();
        mapa.insert(id2, "PENDIENTE".to_string());
        let p_aprob = permiso_demo(id2, false, TIPO_PERMANENTE, "APROBADO");
        let evs_aprob = detectar_eventos_permisos(&Some(mapa), &[p_aprob]);
        assert_eq!(evs_aprob.len(), 1);
        assert_eq!(evs_aprob[0].tipo, "aprobado");
        assert!(evs_aprob[0].recalcular_revision);
        assert!(evs_aprob[0].mensaje.contains("permanente"));

        // Permiso del solicitante pasa de APROBADO a REVOCADO
        let mut mapa2 = HashMap::new();
        mapa2.insert(id2, "APROBADO".to_string());
        let p_rev = permiso_demo(id2, false, TIPO_PERMANENTE, "REVOCADO");
        let evs_rev = detectar_eventos_permisos(&Some(mapa2), &[p_rev]);
        assert_eq!(evs_rev.len(), 1);
        assert_eq!(evs_rev[0].tipo, "revocado");
        assert!(evs_rev[0].recalcular_revision);
        assert!(evs_rev[0].mensaje.contains("solo lectura"));
    }

    #[test]
    fn colaboracion_evento_programado_para_el_solicitante() {
        let id = Uuid::now_v7();
        let mut mapa = HashMap::new();
        mapa.insert(id, "PENDIENTE".to_string());
        let mut programado = permiso_demo(id, false, TIPO_TEMPORAL, "PROGRAMADO");
        programado.inicia_at = Some("2026-12-09T17:05:00.000Z".to_string());
        let evs = detectar_eventos_permisos(&Some(mapa.clone()), std::slice::from_ref(&programado));
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].tipo, "info");
        assert!(!evs[0].recalcular_revision);
        assert!(evs[0].mensaje.contains("inicia"));
        assert!(evs[0].mensaje.contains("vence"));

        // Ya programado en el snapshot: no se repite
        let mut ya = HashMap::new();
        ya.insert(id, "PROGRAMADO".to_string());
        assert!(detectar_eventos_permisos(&Some(ya), std::slice::from_ref(&programado)).is_empty());
    }

    #[test]
    fn colaboracion_programado_que_inicia_avisa_que_ya_inicio() {
        let id = Uuid::now_v7();
        let mut mapa = HashMap::new();
        mapa.insert(id, "PROGRAMADO".to_string());
        let activo = permiso_demo(id, false, TIPO_TEMPORAL, "APROBADO");
        let evs = detectar_eventos_permisos(&Some(mapa), &[activo]);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].tipo, "aprobado");
        assert!(evs[0].recalcular_revision);
        assert!(evs[0].mensaje.contains("ya inició"), "mensaje: {}", evs[0].mensaje);
    }

    #[test]
    fn colaboracion_transferencia_aprobada_avisa_al_solicitante() {
        let id = Uuid::now_v7();
        let mut mapa = HashMap::new();
        mapa.insert(id, "PENDIENTE".to_string());
        let transferida = permiso_demo(id, false, TIPO_TRANSFERENCIA, "APROBADO");
        let evs = detectar_eventos_permisos(&Some(mapa), &[transferida]);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].titulo, "Revisión transferida");
        assert!(evs[0].mensaje.contains("te transfirió la revisión"));
        assert!(evs[0].recalcular_revision);
    }

    #[test]
    fn colaboracion_solicitud_rechazada_avisa_al_solicitante() {
        let id = Uuid::now_v7();
        let mut mapa = HashMap::new();
        mapa.insert(id, "PENDIENTE".to_string());
        let rechazada = permiso_demo(id, false, TIPO_TEMPORAL, "RECHAZADO");
        let evs = detectar_eventos_permisos(&Some(mapa), &[rechazada]);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].tipo, "revocado");
        assert!(evs[0].mensaje.contains("rechazó tu solicitud"));
        assert!(evs[0].recalcular_revision);
    }

    #[test]
    fn colaboracion_historial_no_genera_avisos_de_fin_de_permiso() {
        // Un permiso finalizado que no estaba en el snapshot (anterior None) no debe avisar
        let id = Uuid::now_v7();
        let mapa: HashMap<Uuid, String> = HashMap::new();
        let revocado = permiso_demo(id, false, TIPO_TEMPORAL, "REVOCADO");
        let rechazado = permiso_demo(Uuid::now_v7(), false, TIPO_TEMPORAL, "RECHAZADO");
        let expirado = permiso_demo(Uuid::now_v7(), false, TIPO_TEMPORAL, "EXPIRADO");
        assert!(detectar_eventos_permisos(&Some(mapa), &[revocado, rechazado, expirado]).is_empty());
    }

    #[test]
    fn colaboracion_cerrar_modales_solo_en_transicion_o_cambio_de_revision() {
        let rev = Uuid::now_v7();
        let otra = Uuid::now_v7();
        // Editable -> solo lectura en la misma revisión: cerrar
        assert!(debe_cerrar_modales_edicion(Some((rev, true)), rev, false));
        // Ya era de solo lectura: no cerrar en cada vigilancia
        assert!(!debe_cerrar_modales_edicion(Some((rev, false)), rev, false));
        // Solo lectura y cambio de revisión abierta: cerrar
        assert!(debe_cerrar_modales_edicion(Some((otra, false)), rev, false));
        assert!(debe_cerrar_modales_edicion(Some((otra, true)), rev, false));
        assert!(debe_cerrar_modales_edicion(None, rev, false));
        // Editable: nunca cerrar
        assert!(!debe_cerrar_modales_edicion(Some((rev, true)), rev, true));
        assert!(!debe_cerrar_modales_edicion(None, rev, true));
    }
}
