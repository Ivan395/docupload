//! Analista de la sesión: el asignado a la computadora. Su identidad sale del archivo de conexión (usuario de
//! PostgreSQL y nombre del analista) y no hay selector: cada equipo es de un solo analista. El indicador de la
//! barra superior solo informa quién es. Las consultas a BD se hacen en hilos; las actualizaciones de UI vuelven
//! al hilo de la interfaz con `invoke_from_event_loop`.

use std::sync::{Arc, OnceLock};
use std::thread;

use slint::ComponentHandle;

use crate::db::analistas::{
    analista_actual, buscar_por_usuario_pg, crear_o_obtener_analista, fijar_analista_actual,
    id_analista_actual, listar_analistas, olvidar_versiones, Analista,
};
use crate::db::local::GenericClient;
use crate::db::DbPool;
use crate::{show_toast_message, AppData, AppLogic, MainWindow};

/// Pura: devuelve el analista de `lista` cuyo nombre coincide con `nombre`, ignorando espacios sobrantes
/// y mayúsculas/minúsculas.
pub fn coincide_nombre(nombre: &str, lista: &[Analista]) -> Option<Analista> {
    let buscado = nombre.trim().to_lowercase();
    if buscado.is_empty() {
        return None;
    }
    lista
        .iter()
        .find(|a| a.nombre.trim().to_lowercase() == buscado)
        .cloned()
}

/// Identifica al analista de la computadora: primero por usuario de PostgreSQL, luego por nombre y, si no existe,
/// lo crea con ese nombre.
fn resolver<C: GenericClient>(client: &mut C, usuario: &str, nombre: &str) -> Result<Analista, String> {
    if let Some(a) = buscar_por_usuario_pg(client, usuario)? {
        return Ok(a);
    }
    if let Some(a) = coincide_nombre(nombre, &listar_analistas(client)?) {
        return Ok(a);
    }
    crear_o_obtener_analista(client, nombre)
}

/// Ventana principal, para mostrar al analista en cuanto se identifica.
static VENTANA: OnceLock<slint::Weak<MainWindow>> = OnceLock::new();

/// Muestra el nombre del analista en la barra superior (desde cualquier hilo).
fn mostrar_analista(nombre: String) {
    if let Some(ventana) = VENTANA.get() {
        let _ = ventana.upgrade_in_event_loop(move |ui| {
            ui.global::<AppData>().set_analista_actual_nombre(nombre.as_str().into());
        });
    }
}

/// Vuelve a identificar al analista de la computadora tras una sincronización (en el primer arranque la base
/// local todavía no existe y solo se le puede identificar aquí). Se llama desde el hilo de sincronización.
pub fn refrescar_analista_del_equipo() {
    let Some(pool) = crate::db::client::get_global_pool() else { return };
    let cred = match crate::sync_local::credenciales_del_equipo() {
        Ok(c) => c,
        Err(e) => {
            log::warn!("No se pudo leer el analista de la computadora: {e}");
            return;
        }
    };
    let res = pool
        .get()
        .map_err(|e| format!("Error de conexión: {e}"))
        .and_then(|mut client| resolver(&mut *client, &cred.usuario, &cred.analista));
    match res {
        Ok(a) => {
            mostrar_analista(a.nombre.clone());
            if id_analista_actual() != Some(a.id) {
                fijar_analista_actual(Some(a));
                // Las versiones vistas eran de otro analista.
                olvidar_versiones();
            }
        }
        Err(e) => log::warn!("No se pudo identificar al analista de la computadora: {e}"),
    }
}

pub fn wire_analista_callbacks(main_window: &MainWindow, db_pool: Option<Arc<DbPool>>) {
    let app_logic = main_window.global::<AppLogic>();
    let _ = VENTANA.set(main_window.as_weak());

    // Arranque: identifica al analista asignado a esta computadora.
    if let Some(pool) = db_pool {
        let ui_weak = main_window.as_weak();
        thread::spawn(move || {
            if !pool.esta_abierta() {
                log::info!("Analista de la computadora: la base local aún no está lista; se identificará al terminar de prepararla.");
                return;
            }
            let res = crate::sync_local::credenciales_del_equipo().and_then(|cred| {
                pool.get()
                    .map_err(|e| format!("Error de conexión: {e}"))
                    .and_then(|mut client| resolver(&mut *client, &cred.usuario, &cred.analista))
            });
            let _ = slint::invoke_from_event_loop(move || {
                let Some(ui) = ui_weak.upgrade() else { return };
                match res {
                    Ok(a) => {
                        ui.global::<AppData>().set_analista_actual_nombre(a.nombre.as_str().into());
                        fijar_analista_actual(Some(a));
                    }
                    Err(e) => {
                        if analista_actual().is_some() {
                            log::info!("Analista de la computadora: ya hay analista identificado; se omite error previo ({e}).");
                        } else if crate::db::get_global_pool().is_none() {
                            log::info!("Analista de la computadora: la base local aún no está lista ({e}); se identificará al terminar de prepararla.");
                        } else {
                            log::error!("Analista de la computadora: {e}");
                            show_toast_message(&ui, &format!("No se pudo identificar al analista de esta computadora: {e}"));
                        }
                    }
                }
            });
        });
    }

    // Indicador de la barra superior: informa el analista asignado; no se cambia desde la app.
    {
        let ui_weak = main_window.as_weak();
        app_logic.on_analista_info(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            match analista_actual() {
                Some(a) => show_toast_message(
                    &ui,
                    &format!(
                        "Esta computadora está asignada a {}. Para reasignarla, un administrador debe ejecutar: docu_ffacd --asignar-equipo <archivo>",
                        a.nombre
                    ),
                ),
                None => show_toast_message(&ui, "Esta computadora aún no identifica a su analista."),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn analista(n: u128, nombre: &str) -> Analista {
        Analista {
            id: Uuid::from_u128(n),
            nombre: nombre.to_string(),
        }
    }

    #[test]
    fn analista_coincide_nombre_ignora_mayusculas_y_espacios() {
        let lista = vec![analista(1, "ANA LOPEZ"), analista(2, "Luis Pérez")];
        let hallado = coincide_nombre("  ana lopez \n", &lista);
        assert_eq!(hallado, Some(analista(1, "ANA LOPEZ")));
        assert_eq!(coincide_nombre("LUIS PÉREZ", &lista), Some(analista(2, "Luis Pérez")));
    }

    #[test]
    fn analista_sin_coincidencia_o_nombre_vacio_es_none() {
        let lista = vec![analista(1, "ANA LOPEZ")];
        assert_eq!(coincide_nombre("OTRO", &lista), None);
        assert_eq!(coincide_nombre("   ", &lista), None);
        assert_eq!(coincide_nombre("ANA", &[]), None);
    }
}
