//! Lógica de interfaz del modal «Excel de seguimiento de obras» (vista de Calendario).
//!
//! Lee opcionalmente el Excel actual de la analista, consulta las revisiones de la base local en
//! solo lectura y genera un libro nuevo fuera del hilo de la interfaz. El original jamás se
//! sobrescribe.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::db::DbPool;
use crate::file_dialog::{self, DialogResult, FiltroArchivo};
use crate::form_errors;
use crate::operacion_ui::ejecutar_con_avance;
use crate::paths::strip_windows_verbatim_prefix;
use crate::seguimiento_excel;
use crate::temporales;
use crate::{AppData, AppLogic, MainWindow};

const FILTROS_EXCEL: [FiltroArchivo<'static>; 1] = [FiltroArchivo {
    nombre: "Archivos de Excel (*.xlsx, *.xlsm, *.xls)",
    extensiones: &["xlsx", "xlsm", "xls"],
}];

#[derive(Default)]
struct SeguimientoSessionState {
    archivo_base: Option<PathBuf>,
}

fn modelo_lineas(lineas: &[String]) -> ModelRc<SharedString> {
    let items: Vec<SharedString> = lineas.iter().map(|s| SharedString::from(s.as_str())).collect();
    ModelRc::new(VecModel::from(items))
}

fn nombre_archivo_corto(ruta: &Path) -> String {
    ruta.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| ruta.display().to_string())
}

fn son_mismo_archivo(a: &Path, b: &Path) -> bool {
    let ca = std::fs::canonicalize(a)
        .map(|p| strip_windows_verbatim_prefix(&p))
        .unwrap_or_else(|_| strip_windows_verbatim_prefix(a));
    let cb = std::fs::canonicalize(b)
        .map(|p| strip_windows_verbatim_prefix(&p))
        .unwrap_or_else(|_| strip_windows_verbatim_prefix(b));
    if cfg!(windows) {
        ca.to_string_lossy()
            .eq_ignore_ascii_case(&cb.to_string_lossy())
    } else {
        ca == cb
    }
}

/// Guarda el temporal generado sin permitir nunca sobrescribir el Excel original.
/// Si no hay archivo base elegido, delega directamente en [`temporales::guardar_como`].
fn guardar_protegiendo_original(
    out_file: &Path,
    ruta_base: Option<&Path>,
) -> Result<Option<PathBuf>, String> {
    let titulo = "Guardar Excel de seguimiento";
    let Some(base) = ruta_base else {
        return temporales::guardar_como(out_file, titulo, temporales::FILTRO_EXCEL);
    };

    // Lee el temporal a memoria antes de abrir el diálogo (mismo resguardo que temporales::guardar_como).
    let contenido = std::fs::read(out_file).map_err(|e| {
        format!(
            "No se pudo leer el archivo generado ({}): {e}",
            out_file.display()
        )
    })?;
    let nombre = out_file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "SEGUIMIENTO_OBRAS_COMPLETADO.xlsx".to_string());

    let filtros = [FiltroArchivo {
        nombre: temporales::FILTRO_EXCEL.0,
        extensiones: temporales::FILTRO_EXCEL.1,
    }];
    let destino = match file_dialog::save_file(titulo, &nombre, None, &filtros) {
        DialogResult::Seleccionado(ruta) => ruta,
        DialogResult::Cancelado => return Ok(None),
        DialogResult::Error(msg) => return Err(msg),
    };

    if son_mismo_archivo(&destino, base) {
        return Err(
            "El destino elegido es el mismo archivo que tu Excel actual. El original nunca se modifica; elige otro nombre o carpeta."
                .to_string(),
        );
    }

    std::fs::write(&destino, &contenido)
        .map_err(|e| format!("No se pudo guardar en el destino ({}): {e}", destino.display()))?;
    Ok(Some(destino))
}

/// Conecta los callbacks del modal «Excel de seguimiento de obras».
pub fn wire_seguimiento_callbacks(main_window: &MainWindow, db_pool: Option<Arc<DbPool>>) {
    let app_logic = main_window.global::<AppLogic>();
    let state = Arc::new(Mutex::new(SeguimientoSessionState::default()));

    // Abrir modal
    {
        let ui_weak = main_window.as_weak();
        app_logic.on_seguimiento_abrir(move || {
            let Some(win) = ui_weak.upgrade() else {
                return;
            };
            form_errors::limpiar(&win);
            win.global::<AppData>().set_seguimiento_mostrar(true);
        });
    }

    // Cerrar modal
    {
        let ui_weak = main_window.as_weak();
        app_logic.on_seguimiento_cerrar(move || {
            let Some(win) = ui_weak.upgrade() else {
                return;
            };
            form_errors::limpiar(&win);
            win.global::<AppData>().set_seguimiento_mostrar(false);
        });
    }

    // Elegir Excel actual (opcional)
    {
        let ui_weak = main_window.as_weak();
        let st_clone = state.clone();
        app_logic.on_seguimiento_elegir_archivo(move || {
            let Some(win) = ui_weak.upgrade() else {
                return;
            };
            form_errors::limpiar(&win);
            match file_dialog::pick_file("Elegir mi Excel de seguimiento actual", &FILTROS_EXCEL) {
                DialogResult::Seleccionado(ruta) => {
                    let nombre = nombre_archivo_corto(&ruta);
                    if let Ok(mut st) = st_clone.lock() {
                        st.archivo_base = Some(ruta);
                    }
                    let d = win.global::<AppData>();
                    d.set_seguimiento_archivo(nombre.into());
                    d.set_seguimiento_resumen(modelo_lineas(&[]));
                }
                DialogResult::Cancelado => {}
                DialogResult::Error(err) => {
                    form_errors::mostrar_error_general(
                        &win,
                        "No se pudo abrir el selector de archivos",
                        &err,
                    );
                }
            }
        });
    }

    // Quitar Excel actual
    {
        let ui_weak = main_window.as_weak();
        let st_clone = state.clone();
        app_logic.on_seguimiento_quitar_archivo(move || {
            let Some(win) = ui_weak.upgrade() else {
                return;
            };
            form_errors::limpiar(&win);
            if let Ok(mut st) = st_clone.lock() {
                st.archivo_base = None;
            }
            let d = win.global::<AppData>();
            d.set_seguimiento_archivo("".into());
            d.set_seguimiento_resumen(modelo_lineas(&[]));
        });
    }

    // Generar Excel nuevo en segundo plano
    {
        let ui_weak = main_window.as_weak();
        let st_clone = state.clone();
        app_logic.on_seguimiento_generar(move || {
            let Some(win) = ui_weak.upgrade() else {
                return;
            };
            form_errors::limpiar(&win);

            let Some(pool) = db_pool.clone() else {
                form_errors::mostrar_error_general(
                    &win,
                    "Base de datos no disponible",
                    "No hay conexión con la base de datos local para consultar las revisiones.",
                );
                return;
            };

            let ruta_base = st_clone.lock().ok().and_then(|st| st.archivo_base.clone());
            let hoy = chrono::Local::now().date_naive();
            let out_file = temporales::subdir("seguimiento").join(format!(
                "SEGUIMIENTO_OBRAS_COMPLETADO_{}.xlsx",
                hoy.format("%Y-%m-%d")
            ));
            let detalle = if ruta_base.is_some() {
                "Leyendo tu Excel actual, cruzando revisiones y generando el libro nuevo…"
            } else {
                "Consultando revisiones de la app y generando el libro de seguimiento…"
            };

            ejecutar_con_avance(
                &win,
                "Generando Excel de seguimiento",
                detalle,
                move || -> Result<(PathBuf, Vec<String>, Option<PathBuf>), String> {
                    let leido = match &ruta_base {
                        Some(p) => Some(seguimiento_excel::leer_seguimiento(p)?),
                        None => None,
                    };
                    let mut client = pool
                        .get()
                        .map_err(|e| format!("No se pudo acceder a la base local: {e}"))?;
                    let revisiones = seguimiento_excel::cargar_revisiones_app(&mut client)?;
                    let inhabiles = crate::db::revisiones::fetch_imss_inhabiles(&mut client)
                        .unwrap_or_else(|e| {
                            log::warn!(
                                "No se pudieron cargar días inhábiles del IMSS para seguimiento: {e}"
                            );
                            std::collections::HashSet::new()
                        });
                    drop(client);

                    let resultado = seguimiento_excel::procesar_seguimiento_con_inhabiles(
                        leido,
                        &revisiones,
                        hoy,
                        Some(&inhabiles),
                    );
                    seguimiento_excel::escribir_seguimiento(&out_file, &resultado, hoy)?;
                    Ok((out_file, resultado.lineas_resumen_ui(), ruta_base))
                },
                move |win, res| match res {
                    Ok((out_file, mut lineas, ruta_base)) => {
                        match guardar_protegiendo_original(&out_file, ruta_base.as_deref()) {
                            Ok(Some(destino)) => {
                                let _ = std::fs::remove_file(&out_file);
                                lineas.push(format!("Guardado en: {}", destino.display()));
                                win.global::<AppData>()
                                    .set_seguimiento_resumen(modelo_lineas(&lineas));
                                crate::show_toast_message(
                                    win,
                                    &format!("Excel de seguimiento guardado: {}", destino.display()),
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
                                let _ = std::fs::remove_file(&out_file);
                                form_errors::mostrar_error_general(
                                    win,
                                    "No se pudo guardar el Excel",
                                    &e,
                                );
                            }
                        }
                    }
                    Err(e) => {
                        form_errors::mostrar_error_general(
                            win,
                            "No se pudo generar el Excel de seguimiento",
                            &e,
                        );
                    }
                },
            );
        });
    }
}
