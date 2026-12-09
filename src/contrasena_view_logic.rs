//! Cambio de la contraseña del analista en el servidor central (Fase 7). Callbacks del modal
//! `ContrasenaModal` y de la opción «Contraseña del servidor» del selector de analista.
//!
//! El cambio (red y llavero) corre en un hilo; el resultado vuelve al hilo de la interfaz con
//! `slint::invoke_from_event_loop`.

use std::thread;

use slint::ComponentHandle;

use crate::sync_local;
use crate::{show_toast_message, AppData, AppLogic, MainWindow};

/// Comprueba el formulario antes de llamar al servidor: las dos entradas deben coincidir y la contraseña
/// nueva debe cumplir las reglas de `docu_local::motor::validar_contrasena_nueva`.
pub fn validar_formulario(nueva: &str, confirmar: &str) -> Result<(), String> {
    if nueva != confirmar {
        return Err("Las dos contraseñas no coinciden.".into());
    }
    docu_local::motor::validar_contrasena_nueva(nueva).map_err(|e| e.to_string())
}

/// Qué hace la acción del modal.
#[derive(Clone, Copy)]
enum Modo {
    /// Cambia la contraseña en el servidor y la guarda en este equipo.
    EnServidor,
    /// Guarda una contraseña que ya se cambió en otro equipo (el servidor debe aceptarla).
    SoloEsteEquipo,
}

pub fn wire_contrasena_callbacks(main_window: &MainWindow) {
    let logic = main_window.global::<AppLogic>();

    logic.on_contrasena_abrir({
        let ui_weak = main_window.as_weak();
        move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let app = ui.global::<AppData>();
            limpiar_campos(&app);
            app.set_show_contrasena_modal(true);
        }
    });

    logic.on_contrasena_cerrar({
        let ui_weak = main_window.as_weak();
        move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let app = ui.global::<AppData>();
            if app.get_contrasena_en_curso() {
                return;
            }
            limpiar_campos(&app);
            app.set_show_contrasena_modal(false);
        }
    });

    logic.on_contrasena_cambiar_en_servidor({
        let ui_weak = main_window.as_weak();
        move || lanzar(&ui_weak, Modo::EnServidor)
    });

    logic.on_contrasena_solo_este_equipo({
        let ui_weak = main_window.as_weak();
        move || lanzar(&ui_weak, Modo::SoloEsteEquipo)
    });
}

fn limpiar_campos(app: &AppData) {
    app.set_contrasena_nueva("".into());
    app.set_contrasena_confirmar("".into());
}

/// Valida los campos y, si pasan, ejecuta la acción en un hilo.
fn lanzar(ui_weak: &slint::Weak<MainWindow>, modo: Modo) {
    let Some(ui) = ui_weak.upgrade() else { return };
    let app = ui.global::<AppData>();
    if app.get_contrasena_en_curso() {
        return;
    }
    let nueva = app.get_contrasena_nueva().to_string();
    let confirmar = app.get_contrasena_confirmar().to_string();
    if let Err(e) = validar_formulario(&nueva, &confirmar) {
        show_toast_message(&ui, &e);
        return;
    }
    app.set_contrasena_en_curso(true);

    let ui_weak = ui_weak.clone();
    thread::spawn(move || {
        let resultado = match modo {
            Modo::EnServidor => sync_local::cambiar_contrasena(&nueva),
            Modo::SoloEsteEquipo => sync_local::actualizar_contrasena_local(&nueva),
        };
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let app = ui.global::<AppData>();
            app.set_contrasena_en_curso(false);
            limpiar_campos(&app);
            match resultado {
                Ok(()) => {
                    app.set_show_contrasena_modal(false);
                    show_toast_message(&ui, "Contraseña actualizada.");
                }
                Err(e) => show_toast_message(&ui, &format!("No se pudo cambiar la contraseña: {e}")),
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contrasena_formulario_coincidencia_y_reglas() {
        assert!(validar_formulario("abcdefghijkl", "abcdefghijkx").is_err(), "no coinciden");
        assert!(validar_formulario("abcdefghijk", "abcdefghijk").is_err(), "muy corta");
        assert!(validar_formulario("            ", "            ").is_err(), "solo espacios");
        assert!(validar_formulario("abcdefghijkl", "abcdefghijkl").is_ok());
    }
}
