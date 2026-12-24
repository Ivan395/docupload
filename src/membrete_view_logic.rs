//! Lógica de interfaz para el recuadro «Membrete (opcional)» del modal «Actualizar Datos del Cliente».
//!
//! - Cargar el membrete actual, preparar una imagen nueva y guardar/quitar en la bóveda
//!   siempre se ejecutan en un hilo aparte para no trabar la interfaz.
//! - Elegir o quitar no escribe en la bóveda de inmediato: la acción queda pendiente hasta
//!   pulsar «Guardar Cambios» (después de guardar el cliente). «Cancelar» la descarta.
//! - Un contador de apertura (`generacion`) junto con el `id` del cliente descarta cualquier
//!   resultado tardío si el modal se cerró o se abrió otro cliente.

use std::io::Cursor;
use std::sync::{Arc, Mutex};
use std::thread;

use image::{ImageFormat, ImageReader};
use slint::{ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel};
use uuid::Uuid;

use crate::file_dialog::{self, DialogResult, FiltroArchivo};
use crate::membrete::{self, MembreteListo};
use crate::operacion_ui::ejecutar_con_avance;
use crate::{AppData, AppLogic, MainWindow};

const FILTROS_MEMBRETE: [FiltroArchivo<'static>; 1] = [FiltroArchivo {
    nombre: "Imagen o PDF (*.png, *.jpg, *.jpeg, *.pdf)",
    extensiones: &["png", "jpg", "jpeg", "pdf"],
}];

/// Cambio local del membrete pendiente de aplicarse al pulsar «Guardar Cambios».
#[derive(Debug, Clone)]
pub enum AccionPendiente {
    Ninguna,
    Guardar(Vec<u8>),
    Quitar,
}

#[derive(Debug, Clone)]
pub struct EstadoMembreteCliente {
    pub cliente_id: Option<Uuid>,
    pub generacion: u64,
    pub pendiente: AccionPendiente,
}

impl Default for EstadoMembreteCliente {
    fn default() -> Self {
        Self {
            cliente_id: None,
            generacion: 0,
            pendiente: AccionPendiente::Ninguna,
        }
    }
}

pub type MembreteSession = Arc<Mutex<EstadoMembreteCliente>>;

pub fn nuevo_estado() -> MembreteSession {
    Arc::new(Mutex::new(EstadoMembreteCliente::default()))
}

fn decodificar_rgba_png(png: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let mut lector = ImageReader::new(Cursor::new(png));
    lector.set_format(ImageFormat::Png);
    let img = lector
        .decode()
        .map_err(|e| format!("No se pudo mostrar la vista previa del membrete: {e}"))?
        .to_rgba8();
    let (w, h) = img.dimensions();
    Ok((w, h, img.into_raw()))
}

fn limpiar_ui(win: &MainWindow) {
    let d = win.global::<AppData>();
    d.set_edit_cliente_membrete_tiene(false);
    d.set_edit_cliente_membrete_cargando(false);
    d.set_edit_cliente_membrete_preparando(false);
    d.set_edit_cliente_membrete_imagen(Image::default());
    d.set_edit_cliente_membrete_avisos(ModelRc::default());
    d.set_edit_cliente_membrete_error("".into());
}

fn resultado_sigue_vigente(sess: &MembreteSession, win: &MainWindow, id_cliente: Uuid, generacion: u64) -> bool {
    if !win.global::<AppData>().get_show_edit_cliente_modal() {
        return false;
    }
    let Ok(st) = sess.lock() else {
        return false;
    };
    st.generacion == generacion && st.cliente_id == Some(id_cliente)
}

/// Inicia la carga en segundo plano del membrete actual al abrir «Editar cliente».
pub fn al_abrir(win: &MainWindow, sess: &MembreteSession, id_cliente: Uuid) {
    let generacion = {
        let Ok(mut st) = sess.lock() else { return };
        st.generacion = st.generacion.wrapping_add(1);
        st.cliente_id = Some(id_cliente);
        st.pendiente = AccionPendiente::Ninguna;
        st.generacion
    };

    limpiar_ui(win);
    let ya_tiene = match membrete::existe(id_cliente) {
        Ok(false) => {
            // No hay membrete activo local para este cliente: no hace falta esperar una descarga.
            return;
        }
        Ok(true) => true,
        Err(e) => {
            log::warn!("No se pudo verificar membrete local para {id_cliente}: {e}");
            false
        }
    };
    let d = win.global::<AppData>();
    d.set_edit_cliente_membrete_tiene(ya_tiene);
    d.set_edit_cliente_membrete_cargando(true);

    let ui_weak = win.as_weak();
    let sess_w = sess.clone();
    thread::spawn(move || {
        let res = membrete::leer(id_cliente).and_then(|opt| match opt {
            Some(m) => {
                let rgba = decodificar_rgba_png(&m.png)?;
                Ok(Some((m, rgba)))
            }
            None => Ok(None),
        });

        let _ = slint::invoke_from_event_loop(move || {
            let Some(win) = ui_weak.upgrade() else { return };
            if !resultado_sigue_vigente(&sess_w, &win, id_cliente, generacion) {
                return;
            }
            let d = win.global::<AppData>();
            d.set_edit_cliente_membrete_cargando(false);
            match res {
                Ok(Some((_m, (w, h, rgba)))) => {
                    let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&rgba, w, h);
                    d.set_edit_cliente_membrete_imagen(Image::from_rgba8(buf));
                    d.set_edit_cliente_membrete_tiene(true);
                    d.set_edit_cliente_membrete_error("".into());
                    d.set_edit_cliente_membrete_avisos(ModelRc::default());
                }
                Ok(None) => {
                    d.set_edit_cliente_membrete_imagen(Image::default());
                    d.set_edit_cliente_membrete_tiene(false);
                    d.set_edit_cliente_membrete_error("".into());
                }
                Err(e) => {
                    d.set_edit_cliente_membrete_imagen(Image::default());
                    d.set_edit_cliente_membrete_tiene(ya_tiene);
                    d.set_edit_cliente_membrete_error(e.into());
                }
            }
        });
    });
}

/// Descarta cambios pendientes e invalida cualquier carga/preparación en curso.
pub fn al_cerrar(win: &MainWindow, sess: &MembreteSession) {
    if let Ok(mut st) = sess.lock() {
        st.generacion = st.generacion.wrapping_add(1);
        st.cliente_id = None;
        st.pendiente = AccionPendiente::Ninguna;
    }
    limpiar_ui(win);
}

/// Toma y limpia la acción pendiente para `id_cliente` al guardar cambios del cliente.
pub fn tomar_pendiente(sess: &MembreteSession, id_cliente: Uuid) -> AccionPendiente {
    let Ok(mut st) = sess.lock() else {
        return AccionPendiente::Ninguna;
    };
    if st.cliente_id != Some(id_cliente) {
        return AccionPendiente::Ninguna;
    }
    std::mem::replace(&mut st.pendiente, AccionPendiente::Ninguna)
}

/// Aplica en un hilo aparte el cambio pendiente del membrete (guardar o quitar) tras guardar el cliente.
/// Si falla, mantiene el modal abierto y aclara que los datos del cliente sí se guardaron.
pub fn aplicar_pendiente_en_hilo<F>(
    win: &MainWindow,
    sess: &MembreteSession,
    id_cliente: Uuid,
    accion: AccionPendiente,
    al_completar: F,
) where
    F: FnOnce(&MainWindow) + Send + 'static,
{
    let detalle = match &accion {
        AccionPendiente::Ninguna => {
            al_completar(win);
            return;
        }
        AccionPendiente::Guardar(_) => "Guardando el membrete del cliente en la bóveda…",
        AccionPendiente::Quitar => "Enviando el membrete del cliente a la papelera…",
    };

    let accion_error = accion.clone();
    let sess_w = sess.clone();
    ejecutar_con_avance(
        win,
        "Actualizando membrete",
        detalle,
        move || -> Result<(), String> {
            match accion {
                AccionPendiente::Ninguna => Ok(()),
                AccionPendiente::Guardar(png) => {
                    membrete::guardar(id_cliente, &png)?;
                    Ok(())
                }
                AccionPendiente::Quitar => {
                    membrete::quitar(id_cliente)?;
                    Ok(())
                }
            }
        },
        move |win, res| match res {
            Ok(()) => {
                al_completar(win);
            }
            Err(e) => {
                // Conserva la acción pendiente para que la analista pueda reintentar.
                if let Ok(mut st) = sess_w.lock() {
                    if st.cliente_id == Some(id_cliente) {
                        st.pendiente = accion_error;
                    }
                }
                let mensaje = format!(
                    "Los datos del cliente sí se guardaron, pero no se pudo actualizar el membrete: {e}"
                );
                win.global::<AppData>().set_edit_cliente_membrete_error(mensaje.clone().into());
                crate::show_toast_message(win, &mensaje);
            }
        },
    );
}

/// Conecta los botones «Elegir imagen…» / «Cambiar…» y «Quitar» del modal de editar cliente.
pub fn wire_membrete_callbacks(main_window: &MainWindow, sess: MembreteSession) {
    let app_logic = main_window.global::<AppLogic>();

    let ui_weak = main_window.as_weak();
    let sess_pick = sess.clone();
    app_logic.on_edit_cliente_elegir_membrete(move || {
        let Some(win) = ui_weak.upgrade() else { return };
        let id_cliente = {
            let Ok(st) = sess_pick.lock() else { return };
            let Some(id) = st.cliente_id else { return };
            id
        };

        let ruta = match file_dialog::pick_file("Elegir membrete (PNG, JPG o PDF)", &FILTROS_MEMBRETE) {
            DialogResult::Seleccionado(p) => p,
            DialogResult::Cancelado => return,
            DialogResult::Error(e) => {
                win.global::<AppData>().set_edit_cliente_membrete_error(
                    format!("No se pudo abrir el selector de archivos: {e}").into(),
                );
                return;
            }
        };

        // Solo se avanza la generación después de elegir un archivo: si se cancela el selector,
        // la carga en curso debe seguir y terminar normalmente.
        let generacion = {
            let Ok(mut st) = sess_pick.lock() else { return };
            if st.cliente_id != Some(id_cliente) {
                return;
            }
            st.generacion = st.generacion.wrapping_add(1);
            st.generacion
        };

        let d = win.global::<AppData>();
        d.set_edit_cliente_membrete_cargando(false);
        d.set_edit_cliente_membrete_preparando(true);
        d.set_edit_cliente_membrete_error("".into());
        d.set_edit_cliente_membrete_avisos(ModelRc::default());

        let ui_weak_fin = win.as_weak();
        let sess_fin = sess_pick.clone();
        thread::spawn(move || {
            let res: Result<(MembreteListo, (u32, u32, Vec<u8>)), String> = (|| {
                let meta = std::fs::metadata(&ruta)
                    .map_err(|e| format!("No se pudo leer el archivo seleccionado: {e}"))?;
                if meta.len() > membrete::MAX_BYTES_ENTRADA as u64 {
                    let mb = meta.len() as f64 / (1024.0 * 1024.0);
                    return Err(format!("El archivo pesa {mb:.1} MB y el máximo permitido es 5 MB."));
                }
                let bytes = std::fs::read(&ruta)
                    .map_err(|e| format!("No se pudo leer el archivo seleccionado: {e}"))?;
                let listo = membrete::preparar(&bytes)?;
                let rgba = decodificar_rgba_png(&listo.png)?;
                Ok((listo, rgba))
            })();

            let _ = slint::invoke_from_event_loop(move || {
                let Some(win) = ui_weak_fin.upgrade() else { return };
                if !resultado_sigue_vigente(&sess_fin, &win, id_cliente, generacion) {
                    return;
                }
                let d = win.global::<AppData>();
                d.set_edit_cliente_membrete_preparando(false);
                match res {
                    Ok((listo, (w, h, rgba))) => {
                        if let Ok(mut st) = sess_fin.lock() {
                            if st.generacion != generacion || st.cliente_id != Some(id_cliente) {
                                return;
                            }
                            st.pendiente = AccionPendiente::Guardar(listo.png);
                        }
                        let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&rgba, w, h);
                        let avisos: Vec<SharedString> = listo.avisos.into_iter().map(Into::into).collect();
                        d.set_edit_cliente_membrete_imagen(Image::from_rgba8(buf));
                        d.set_edit_cliente_membrete_tiene(true);
                        d.set_edit_cliente_membrete_avisos(ModelRc::new(VecModel::from(avisos)));
                        d.set_edit_cliente_membrete_error("".into());
                    }
                    Err(e) => {
                        d.set_edit_cliente_membrete_error(e.into());
                    }
                }
            });
        });
    });

    let ui_weak_q = main_window.as_weak();
    let sess_q = sess;
    app_logic.on_edit_cliente_quitar_membrete(move || {
        let Some(win) = ui_weak_q.upgrade() else { return };
        if let Ok(mut st) = sess_q.lock() {
            if st.cliente_id.is_none() {
                return;
            }
            st.generacion = st.generacion.wrapping_add(1);
            st.pendiente = AccionPendiente::Quitar;
        }
        limpiar_ui(&win);
    });
}
