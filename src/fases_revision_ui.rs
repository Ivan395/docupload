//! Capa de interfaz para las fases de la revisión y su historial.
//!
//! Convierte el modelo de `db::fases_revision` a structs Slint (`FaseUi`, `FaseHistorialUi`) y
//! conecta los callbacks de avance, retroceso y consulta del historial en `RevisionesView`.

use std::sync::Arc;

use chrono::{DateTime, Local, Utc};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use uuid::Uuid;

use crate::db::fases_revision::{
    avanzar, calcular_pasos, fase_canonica, fases, historial, indice_fase, regresar, EstadoFase, EstadoPaso,
    EventoFase, TipoFase, MOVIMIENTO_AVANCE, MOVIMIENTO_CONVERSION, MOVIMIENTO_INICIO, MOVIMIENTO_RETROCESO,
};
use crate::db::revisiones::parse_date_opt;
use crate::db::DbPool;
use crate::{
    form_errors, load_revisiones_ui, show_toast_message, AppData, AppLogic, FaseHistorialUi, FaseUi, MainWindow,
};

const TIPO_UI_REVISION: &str = "revision";
const TIPO_UI_IMSS: &str = "imss";

const AVISO_FALTA_APROBACION_IMSS: &str =
    "Esta revisión aún no tiene capturada la F. Aprobación IMSS. Recuerda capturarla en Editar para que se calculen los plazos legales.";

/// Campos de fases listos para incrustar en `RevisionData`.
pub struct FasesRevisionUiDatos {
    pub fases_revision: ModelRc<FaseUi>,
    pub fases_imss: ModelRc<FaseUi>,
    pub siguiente_revision: SharedString,
    pub anterior_revision: SharedString,
    pub siguiente_imss: SharedString,
    pub anterior_imss: SharedString,
    pub finalizada: bool,
    pub aprobada_imss: bool,
}

fn tipo_desde_ui(s: &str) -> Option<TipoFase> {
    match s.trim() {
        TIPO_UI_REVISION => Some(TipoFase::Revision),
        TIPO_UI_IMSS => Some(TipoFase::DictamenImss),
        _ => None,
    }
}

pub fn etiqueta_seccion(tipo: TipoFase) -> &'static str {
    match tipo {
        TipoFase::Revision => "Estatus de la Revisión",
        TipoFase::DictamenImss => "Estatus Dictamen IMSS",
    }
}

pub fn etiqueta_movimiento(mov: &str) -> &'static str {
    match mov.trim() {
        MOVIMIENTO_INICIO => "Inicio",
        MOVIMIENTO_AVANCE => "Avance",
        MOVIMIENTO_RETROCESO => "Retroceso",
        MOVIMIENTO_CONVERSION => "Conversión",
        _ => "Movimiento",
    }
}

fn formato_fecha_local(dt: DateTime<Utc>) -> String {
    dt.with_timezone(&Local).format("%d/%m/%Y").to_string()
}

fn formato_fecha_hora_local(dt: DateTime<Utc>) -> String {
    dt.with_timezone(&Local).format("%d/%m/%Y %H:%M").to_string()
}

/// Convierte los pasos calculados por `db::fases_revision::calcular_pasos` a modelos `FaseUi`.
pub fn estados_a_fases_ui(pasos: &[EstadoFase]) -> Vec<FaseUi> {
    pasos
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let (estado, fecha) = match p.estado {
                EstadoPaso::Pendiente => (0, "Pendiente".to_string()),
                EstadoPaso::Actual => {
                    let texto = match p.fecha {
                        Some(dt) => format!("desde {}", formato_fecha_local(dt)),
                        None => "En curso".to_string(),
                    };
                    (1, texto)
                }
                EstadoPaso::Realizada => {
                    let texto = match p.fecha {
                        Some(dt) => formato_fecha_local(dt),
                        None => "Realizada".to_string(),
                    };
                    (2, texto)
                }
            };
            FaseUi {
                numero: (i + 1) as i32,
                nombre: p.nombre.into(),
                estado,
                fecha: fecha.into(),
            }
        })
        .collect()
}

/// Calcula `(siguiente, anterior)` para los botones de `LineaFases`. Cadena vacía = acción no disponible.
pub fn transiciones_fase(tipo: TipoFase, fase_actual: &str, pidio_prorroga: bool) -> (String, String) {
    let lista = fases(tipo);
    let idx = indice_fase(tipo, fase_actual);
    let anterior = if idx > 0 {
        lista[idx - 1].to_string()
    } else {
        String::new()
    };
    let siguiente = if idx + 1 < lista.len() {
        let sig = idx + 1;
        // CORP 03 solo existe cuando la revisión tiene prórroga registrada.
        if tipo == TipoFase::DictamenImss && sig == 2 && !pidio_prorroga {
            String::new()
        } else {
            lista[sig].to_string()
        }
    } else {
        String::new()
    };
    (siguiente, anterior)
}

/// Construye las dos líneas de fases, las transiciones disponibles y las banderas derivadas para `RevisionData`.
pub fn construir_fases_revision_ui(
    estatus: &str,
    estatus_imss: &str,
    eventos: &[EventoFase],
    pidio_prorroga: bool,
) -> FasesRevisionUiDatos {
    let finalizada = indice_fase(TipoFase::Revision, estatus) == 2;
    let aprobada_imss = indice_fase(TipoFase::DictamenImss, estatus_imss) >= 1;

    let pasos_rev = calcular_pasos(TipoFase::Revision, estatus, eventos, pidio_prorroga, finalizada);
    let pasos_imss = calcular_pasos(TipoFase::DictamenImss, estatus_imss, eventos, pidio_prorroga, finalizada);

    let (sig_rev, ant_rev) = transiciones_fase(TipoFase::Revision, estatus, pidio_prorroga);
    let (sig_imss, ant_imss) = transiciones_fase(TipoFase::DictamenImss, estatus_imss, pidio_prorroga);

    FasesRevisionUiDatos {
        fases_revision: ModelRc::new(VecModel::from(estados_a_fases_ui(&pasos_rev))),
        fases_imss: ModelRc::new(VecModel::from(estados_a_fases_ui(&pasos_imss))),
        siguiente_revision: sig_rev.into(),
        anterior_revision: ant_rev.into(),
        siguiente_imss: sig_imss.into(),
        anterior_imss: ant_imss.into(),
        finalizada,
        aprobada_imss,
    }
}

/// Convierte el historial cronológico (`ASC`) a filas de la tabla del modal (más reciente arriba).
pub fn eventos_a_historial_ui(eventos: &[EventoFase]) -> Vec<FaseHistorialUi> {
    eventos
        .iter()
        .rev()
        .map(|ev| FaseHistorialUi {
            fecha: formato_fecha_hora_local(ev.cambiado_at).into(),
            seccion: etiqueta_seccion(ev.tipo).into(),
            movimiento: etiqueta_movimiento(&ev.movimiento).into(),
            fase: ev.estatus.clone().into(),
            analista: ev.analista.clone().unwrap_or_default().into(),
        })
        .collect()
}

/// Extrae el motivo legible si el error proviene del disparador local `SOLO_LECTURA`.
fn mensaje_solo_lectura(err: &str) -> Option<&str> {
    let idx = err.find("SOLO_LECTURA")?;
    let resto = err[idx + "SOLO_LECTURA".len()..].trim_start_matches(':').trim();
    Some(if resto.is_empty() {
        "La revisión es de otro analista y no tienes permiso vigente para editarla."
    } else {
        resto
    })
}

/// Conecta los callbacks de cambio de fase e historial en `MainWindow`.
pub fn wire_fases_revision(main_window: &MainWindow, db_pool: Option<Arc<DbPool>>) {
    let app_logic = main_window.global::<AppLogic>();

    // 1. Abrir modal de confirmación para avanzar o regresar una fase.
    {
        let ui_weak = main_window.as_weak();
        app_logic.on_pedir_cambio_fase(move |id_revision, tipo_str, es_retroceso| {
            let Some(ui) = ui_weak.upgrade() else { return };
            let Some(tipo) = tipo_desde_ui(tipo_str.as_str()) else { return };
            let app = ui.global::<AppData>();

            let lista = app.get_revisiones_list();
            let Some(rev) = lista.iter().find(|r| r.id == id_revision) else { return };

            let (origen, destino) = match tipo {
                TipoFase::Revision => {
                    let orig = fase_canonica(tipo, rev.estatus.as_str()).to_string();
                    let dest = if es_retroceso {
                        rev.anterior_revision.to_string()
                    } else {
                        rev.siguiente_revision.to_string()
                    };
                    (orig, dest)
                }
                TipoFase::DictamenImss => {
                    let orig = fase_canonica(tipo, rev.estatus_imss.as_str()).to_string();
                    let dest = if es_retroceso {
                        rev.anterior_imss.to_string()
                    } else {
                        rev.siguiente_imss.to_string()
                    };
                    (orig, dest)
                }
            };

            if destino.trim().is_empty() {
                return;
            }

            // Al avanzar Dictamen IMSS a CORP 02 sin F. Aprobación IMSS, recordar capturarla.
            let aviso_fecha = if !es_retroceso
                && tipo == TipoFase::DictamenImss
                && destino == "CORP 02"
                && parse_date_opt(rev.fecha_aprobacion_imss.as_str()).is_none()
            {
                AVISO_FALTA_APROBACION_IMSS
            } else {
                ""
            };

            app.set_confirmar_fase_id_revision(rev.id);
            app.set_confirmar_fase_revision_nombre(rev.nombre);
            app.set_confirmar_fase_tipo(tipo_str);
            app.set_confirmar_fase_seccion(etiqueta_seccion(tipo).into());
            app.set_confirmar_fase_es_retroceso(es_retroceso);
            app.set_confirmar_fase_origen(origen.into());
            app.set_confirmar_fase_destino(destino.into());
            app.set_confirmar_fase_aviso_fecha(aviso_fecha.into());
            app.set_show_confirmar_fase_modal(true);
        });
    }

    // 2. Cancelar confirmación.
    {
        let ui_weak = main_window.as_weak();
        app_logic.on_cancelar_cambio_fase(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.global::<AppData>().set_show_confirmar_fase_modal(false);
            }
        });
    }

    // 3. Confirmar cambio de fase: guarda con capa global, notifica sync y recarga la lista.
    {
        let ui_weak = main_window.as_weak();
        let pool_clone = db_pool.clone();
        app_logic.on_confirmar_cambio_fase(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let app = ui.global::<AppData>();

            let id_rev_str = app.get_confirmar_fase_id_revision().to_string();
            let tipo_str = app.get_confirmar_fase_tipo().to_string();
            let es_retroceso = app.get_confirmar_fase_es_retroceso();
            let fase_esperada = app.get_confirmar_fase_origen().to_string();
            let destino = app.get_confirmar_fase_destino().to_string();
            let rp_id = app.get_selected_rp_id().to_string();

            app.set_show_confirmar_fase_modal(false);

            let Some(tipo) = tipo_desde_ui(&tipo_str) else { return };
            let Ok(rev_uuid) = Uuid::parse_str(id_rev_str.trim()) else {
                show_toast_message(&ui, "Identificador de revisión inválido.");
                return;
            };

            let pool_opt = crate::db::get_global_pool().or_else(|| pool_clone.clone());
            let Some(pool) = pool_opt else {
                form_errors::mostrar_error_sistema(
                    &ui,
                    "Sin conexión con la base de datos",
                    "No hay conexión disponible con la base local.",
                );
                return;
            };

            let titulo = if es_retroceso {
                "Regresando fase"
            } else {
                "Avanzando fase"
            };
            let detalle = format!("Registrando el cambio a {}…", destino);

            crate::operacion_ui::guardar_con_capa(&ui, titulo, &detalle, move |ui| {
                let mut client = match pool.get() {
                    Ok(c) => c,
                    Err(e) => {
                        form_errors::mostrar_error_sistema(
                            ui,
                            "Sin conexión con la base de datos",
                            &form_errors::describir_error(&e.to_string()),
                        );
                        return;
                    }
                };

                let res = if es_retroceso {
                    regresar(&mut client, rev_uuid, tipo, &fase_esperada)
                } else {
                    avanzar(&mut client, rev_uuid, tipo, &fase_esperada)
                };

                match res {
                    Ok(ev) => {
                        crate::sync_local::notificar_cambios_locales();
                        load_revisiones_ui(ui, &pool, &rp_id);
                        show_toast_message(
                            ui,
                            &format!("{} actualizada a {}.", etiqueta_seccion(tipo), ev.estatus),
                        );
                    }
                    Err(err) => {
                        if let Some(msg) = mensaje_solo_lectura(&err) {
                            form_errors::mostrar_error_sistema(ui, "Revisión en solo lectura", msg);
                        } else {
                            // Si otro analista cambió la fase antes, recargar para mostrar el estado vigente.
                            if err.contains("ya cambió") {
                                load_revisiones_ui(ui, &pool, &rp_id);
                            }
                            form_errors::mostrar_error_sistema(
                                ui,
                                "No se pudo cambiar la fase",
                                &form_errors::describir_error(&err),
                            );
                        }
                    }
                }
            });
        });
    }

    // 4. Ver historial de fases de una revisión.
    {
        let ui_weak = main_window.as_weak();
        let pool_clone = db_pool.clone();
        app_logic.on_ver_historial_fases(move |id_revision| {
            let Some(ui) = ui_weak.upgrade() else { return };
            let Ok(rev_uuid) = Uuid::parse_str(id_revision.trim()) else {
                show_toast_message(&ui, "Identificador de revisión inválido.");
                return;
            };
            let pool_opt = crate::db::get_global_pool().or_else(|| pool_clone.clone());
            let Some(pool) = pool_opt else {
                show_toast_message(&ui, "Sin conexión con la base de datos.");
                return;
            };
            let mut client = match pool.get() {
                Ok(c) => c,
                Err(e) => {
                    form_errors::mostrar_error_sistema(
                        &ui,
                        "Sin conexión con la base de datos",
                        &form_errors::describir_error(&e.to_string()),
                    );
                    return;
                }
            };

            let eventos = match historial(&mut *client, rev_uuid) {
                Ok(ev) => ev,
                Err(e) => {
                    form_errors::mostrar_error_sistema(
                        &ui,
                        "No se pudo consultar el historial de fases",
                        &form_errors::describir_error(&e),
                    );
                    return;
                }
            };

            let app = ui.global::<AppData>();
            let (nombre, folio) = app
                .get_revisiones_list()
                .iter()
                .find(|r| r.id == id_revision)
                .map(|r| (r.nombre, r.folio))
                .unwrap_or_else(|| (SharedString::from("Revisión"), SharedString::default()));

            app.set_historial_fases_revision_nombre(nombre);
            app.set_historial_fases_revision_folio(folio);
            app.set_historial_fases_items(ModelRc::new(VecModel::from(eventos_a_historial_ui(&eventos))));
            app.set_show_historial_fases_modal(true);
        });
    }

    // 5. Cerrar modal de historial.
    {
        let ui_weak = main_window.as_weak();
        app_logic.on_cerrar_historial_fases(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.global::<AppData>().set_show_historial_fases_modal(false);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn ts(dia: u32, hora: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, dia, hora, 0, 0).unwrap()
    }

    #[test]
    fn convierte_estado_fase_a_fase_ui() {
        let pasos = vec![
            EstadoFase { nombre: "INICIADA", estado: EstadoPaso::Realizada, fecha: Some(ts(10, 18)) },
            EstadoFase { nombre: "EN REVISIÓN", estado: EstadoPaso::Actual, fecha: Some(ts(22, 18)) },
            EstadoFase { nombre: "FINALIZADA", estado: EstadoPaso::Pendiente, fecha: None },
        ];
        let ui = estados_a_fases_ui(&pasos);
        assert_eq!(ui.len(), 3);
        assert_eq!(ui[0].numero, 1);
        assert_eq!(ui[0].estado, 2);
        assert!(!ui[0].fecha.starts_with("desde "));
        assert_eq!(ui[1].numero, 2);
        assert_eq!(ui[1].estado, 1);
        assert!(ui[1].fecha.starts_with("desde "));
        assert_eq!(ui[2].numero, 3);
        assert_eq!(ui[2].estado, 0);
        assert_eq!(ui[2].fecha.as_str(), "Pendiente");
    }

    #[test]
    fn transiciones_respetan_extremos_y_prorroga() {
        assert_eq!(
            transiciones_fase(TipoFase::Revision, "INICIADA", false),
            ("EN REVISIÓN".to_string(), String::new())
        );
        assert_eq!(
            transiciones_fase(TipoFase::Revision, "FINALIZADA", false),
            (String::new(), "EN REVISIÓN".to_string())
        );
        assert_eq!(
            transiciones_fase(TipoFase::DictamenImss, "CORP 02", false),
            (String::new(), "CORP 01".to_string())
        );
        assert_eq!(
            transiciones_fase(TipoFase::DictamenImss, "CORP 02", true),
            ("CORP 03".to_string(), "CORP 01".to_string())
        );
        assert_eq!(
            transiciones_fase(TipoFase::DictamenImss, "CORP 03", true),
            (String::new(), "CORP 02".to_string())
        );
    }

    #[test]
    fn historial_se_muestra_mas_reciente_arriba() {
        let evs = vec![
            EventoFase {
                id: Uuid::from_u128(1),
                id_revision: Uuid::from_u128(10),
                tipo: TipoFase::Revision,
                id_estatus: Uuid::from_u128(20),
                estatus: "INICIADA".to_string(),
                id_estatus_anterior: None,
                estatus_anterior: None,
                movimiento: MOVIMIENTO_INICIO.to_string(),
                cambiado_at: ts(1, 15),
                id_analista: None,
                analista: Some("Ana Uno".to_string()),
            },
            EventoFase {
                id: Uuid::from_u128(2),
                id_revision: Uuid::from_u128(10),
                tipo: TipoFase::DictamenImss,
                id_estatus: Uuid::from_u128(21),
                estatus: "CORP 02".to_string(),
                id_estatus_anterior: None,
                estatus_anterior: Some("CORP 01".to_string()),
                movimiento: MOVIMIENTO_AVANCE.to_string(),
                cambiado_at: ts(5, 16),
                id_analista: None,
                analista: Some("Ana Dos".to_string()),
            },
        ];
        let filas = eventos_a_historial_ui(&evs);
        assert_eq!(filas.len(), 2);
        assert_eq!(filas[0].fase.as_str(), "CORP 02");
        assert_eq!(filas[0].seccion.as_str(), "Estatus Dictamen IMSS");
        assert_eq!(filas[0].movimiento.as_str(), "Avance");
        assert_eq!(filas[0].analista.as_str(), "Ana Dos");
        assert_eq!(filas[1].fase.as_str(), "INICIADA");
        assert_eq!(filas[1].movimiento.as_str(), "Inicio");
    }

    #[test]
    fn extrae_mensaje_de_solo_lectura() {
        assert_eq!(
            mensaje_solo_lectura("SOLO_LECTURA: sin permiso"),
            Some("sin permiso")
        );
        assert_eq!(
            mensaje_solo_lectura("Error actualizando: [SQLITE_ABORT] SOLO_LECTURA: la revisión es de otro analista."),
            Some("la revisión es de otro analista.")
        );
        assert_eq!(mensaje_solo_lectura("Otro error cualquiera"), None);
    }
}
