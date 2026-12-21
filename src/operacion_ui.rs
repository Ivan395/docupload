//! Ejecución de operaciones largas en segundo plano con capa global de avance.
//!
//! Las operaciones de BD (revertir, sincronizar, asignaciones) no deben correr en el hilo de la
//! interfaz: lo congelan y ningún indicador de "procesando" llega a pintarse. Este módulo activa la
//! capa `OperacionEnCursoOverlay` (AppData.operacion_en_curso), ejecuta el trabajo en otro hilo y
//! vuelve al hilo de la interfaz para aplicar el resultado y apagar la capa.

use slint::ComponentHandle;

use crate::{AppData, MainWindow};

/// Controlador de avance por etapas para actualizar la barra determinada y el detalle en
/// `OperacionEnCursoOverlay` desde un hilo de fondo.
#[derive(Clone)]
pub struct ProgresoOperacion {
    ui: slint::Weak<MainWindow>,
}

impl ProgresoOperacion {
    /// Actualiza la fracción de avance (`0.0..=1.0`) y el texto de detalle en el hilo de la interfaz.
    pub fn avanzar(&self, fraccion: f32, detalle: impl Into<String>) {
        let ui_weak = self.ui.clone();
        let detalle = detalle.into();
        let fraccion = fraccion.clamp(0.0, 1.0);
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let app_data = ui.global::<AppData>();
                app_data.set_operacion_progreso(fraccion);
                app_data.set_operacion_detalle(detalle.into());
            }
        });
    }
}

/// Ejecuta `trabajo` en un hilo de fondo mostrando la capa de avance indeterminada con `titulo` y `detalle`.
/// Al terminar, `al_terminar` se ejecuta en el hilo de la interfaz con el resultado y la capa se oculta.
/// Si ya hay una operación en curso, no inicia otra (evita dobles clics y operaciones simultáneas).
pub fn ejecutar_con_avance<T, W, D>(ui: &MainWindow, titulo: &str, detalle: &str, trabajo: W, al_terminar: D)
where
    T: Send + 'static,
    W: FnOnce() -> T + Send + 'static,
    D: FnOnce(&MainWindow, T) + Send + 'static,
{
    let app_data = ui.global::<AppData>();
    if app_data.get_operacion_en_curso() {
        crate::show_toast_message(ui, "Espera a que termine la operación en curso.");
        return;
    }
    app_data.set_operacion_titulo(titulo.into());
    app_data.set_operacion_detalle(detalle.into());
    app_data.set_operacion_progreso(-1.0);
    app_data.set_operacion_en_curso(true);

    let ui_weak = ui.as_weak();
    let lanzado = std::thread::Builder::new()
        .name("operacion_en_curso".into())
        .spawn(move || {
            let resultado = trabajo();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui_weak.upgrade() {
                    al_terminar(&ui, resultado);
                    let app_data = ui.global::<AppData>();
                    app_data.set_operacion_progreso(-1.0);
                    app_data.set_operacion_en_curso(false);
                }
            });
        });
    if let Err(e) = lanzado {
        app_data.set_operacion_progreso(-1.0);
        app_data.set_operacion_en_curso(false);
        crate::show_toast_message(ui, &format!("No se pudo iniciar la operación: {e}"));
    }
}

/// Ejecuta `trabajo` en un hilo de fondo mostrando la capa de avance determinada por etapas
/// (`AppData.operacion_progreso` en `0.0..=1.0`). Al terminar, restablece `operacion_progreso = -1.0`
/// y oculta la capa.
pub fn ejecutar_con_progreso<T, F, C>(
    ui: &MainWindow,
    titulo: impl Into<String>,
    detalle_inicial: impl Into<String>,
    trabajo: F,
    al_terminar: C,
) where
    T: Send + 'static,
    F: FnOnce(ProgresoOperacion) -> T + Send + 'static,
    C: FnOnce(&MainWindow, T) + Send + 'static,
{
    let app_data = ui.global::<AppData>();
    if app_data.get_operacion_en_curso() {
        crate::show_toast_message(ui, "Espera a que termine la operación en curso.");
        return;
    }
    app_data.set_operacion_titulo(titulo.into().into());
    app_data.set_operacion_detalle(detalle_inicial.into().into());
    app_data.set_operacion_progreso(0.0);
    app_data.set_operacion_en_curso(true);

    let ui_weak = ui.as_weak();
    let progreso = ProgresoOperacion { ui: ui_weak.clone() };
    let lanzado = std::thread::Builder::new()
        .name("operacion_con_progreso".into())
        .spawn(move || {
            let resultado = trabajo(progreso);
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui_weak.upgrade() {
                    al_terminar(&ui, resultado);
                    let app_data = ui.global::<AppData>();
                    app_data.set_operacion_progreso(-1.0);
                    app_data.set_operacion_en_curso(false);
                }
            });
        });
    if let Err(e) = lanzado {
        app_data.set_operacion_progreso(-1.0);
        app_data.set_operacion_en_curso(false);
        crate::show_toast_message(ui, &format!("No se pudo iniciar la operación: {e}"));
    }
}

/// Muestra la capa de avance (barra indeterminada) con `titulo` y `detalle` y, ya pintada, ejecuta `trabajo` en el
/// hilo de la interfaz; al terminar oculta la capa. Es para los guardados cortos de formularios (altas, ediciones)
/// que leen y escriben la interfaz al mismo tiempo que la base: así el usuario ve que se está guardando sin mover
/// ese código a otro hilo. Si ya hay una operación en curso, no hace nada y avisa.
pub fn guardar_con_capa<W>(ui: &MainWindow, titulo: &str, detalle: &str, trabajo: W)
where
    W: FnOnce(&MainWindow) + 'static,
{
    let app_data = ui.global::<AppData>();
    if app_data.get_operacion_en_curso() {
        crate::show_toast_message(ui, "Espera a que termine la operación en curso.");
        return;
    }
    app_data.set_operacion_titulo(titulo.into());
    app_data.set_operacion_detalle(detalle.into());
    app_data.set_operacion_progreso(-1.0);
    app_data.set_operacion_en_curso(true);
    let ui_weak = ui.as_weak();
    // Un instante para que la capa llegue a pintarse antes de ocupar el hilo de la interfaz.
    slint::Timer::single_shot(std::time::Duration::from_millis(40), move || {
        if let Some(ui) = ui_weak.upgrade() {
            // Se apaga antes de `trabajo`: mientras este ocupa el hilo de la interfaz la capa sigue en pantalla (no se
            // vuelve a pintar hasta que termina) y, si `trabajo` lanza una operación con capa propia
            // (`ejecutar_con_avance`), esa la vuelve a encender en lugar de rechazarse.
            ui.global::<AppData>().set_operacion_en_curso(false);
            trabajo(&ui);
        }
    });
}

/// Texto de ayuda de atajos según el sistema operativo (en macOS, Control equivale a ⌘ Command).
pub fn texto_atajos() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘F buscar · ⌘Z deshacer · ⌘⇧A asistente · Esc limpiar"
    } else {
        "Ctrl+F buscar · Ctrl+Z deshacer · Ctrl+Shift+A asistente · Esc limpiar"
    }
}

/// Texto de ayuda de atajos de la vista de Reporte de Liquidaciones (⌘ en macOS, Ctrl en Windows/Linux).
pub fn texto_atajos_reporte() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘F buscar · ⌘⇧A asistente · Esc cerrar/limpiar"
    } else {
        "Ctrl+F buscar · Ctrl+Shift+A asistente · Esc cerrar/limpiar"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texto_atajos_reporte_coincide_con_el_sistema() {
        let t = texto_atajos_reporte();
        if cfg!(target_os = "macos") {
            assert!(t.contains('⌘'));
        } else {
            assert!(t.contains("Ctrl+F") && t.contains("Ctrl+Shift+A"));
        }
    }

    #[test]
    fn texto_atajos_coincide_con_el_sistema() {
        let t = texto_atajos();
        if cfg!(target_os = "macos") {
            assert!(t.contains('⌘'));
        } else {
            assert!(t.contains("Ctrl+F") && t.contains("Ctrl+Shift+A"));
        }
    }
}
