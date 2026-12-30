//! Archivo de conexión al servidor central (`cred-server-remote-<analista>.json` o `conexion_docu_<analista>.json`).
//!
//! El administrador lo genera por analista con `scripts/servidor/nuevo_analista.sh` y lo entrega por un
//! canal privado: las credenciales nunca viajan dentro del instalador, que es público.
//!
//! Desde la 0.6.4 el archivo **no** cambia la base con la que trabaja la app: configura la capa local cifrada
//! (`docu_local`): guarda la llave en el llavero del sistema y las credenciales cifradas en el perfil, y a
//! partir de ahí la app crea la base SQLite y la bóveda con los datos del servidor y sincroniza cada hora
//! (ver `sync_local`). La app sigue usando su base local de siempre y solo sale a la red para sincronizar.
//!
//! Asignación de la computadora: cada equipo es de un solo analista (el del archivo de conexión), para todas
//! las cuentas del sistema operativo. Sin archivo de conexión la app no se abre. Si el equipo ya está asignado
//! a otro analista, tampoco se abre (`docu_local::equipo`). Solo un administrador puede reasignarlo con
//! `docu_ffacd --asignar-equipo <archivo>`; el instalador de Windows lo ejecuta elevado cuando el archivo está
//! junto al instalador, y así también reasigna al reinstalar con otro archivo.
//!
//! Formas de importarlo:
//! - El instalador de Windows ejecuta `docu_ffacd --asignar-equipo <archivo>` (asigna) y luego
//!   `docu_ffacd --importar-conexion <archivo>` como el usuario que instala.
//! - En el arranque, si el perfil aún no está configurado, la app lo busca en las carpetas habituales
//!   (`buscar_archivo_conexion`) y lo ofrece; si no lo encuentra, pide seleccionarlo. Sin archivo, la app se cierra.

use std::fs;
use std::path::{Path, PathBuf};

use docu_local::config::{ArchivoConexion, leer_archivo_conexion};
use docu_local::equipo::LugaresAsignacion;

/// Prefijos del nombre del archivo; se buscan `conexion_docu*.json` y `cred-server-remote*.json`.
pub const PREFIJOS_ARCHIVO: [&str; 2] = ["conexion_docu", "cred-server-remote"];
/// Argumento de línea de comandos que usa el instalador.
pub const ARG_IMPORTAR: &str = "--importar-conexion";
/// Argumento de línea de comandos para asignar o reasignar la computadora a un analista (solo administradores).
pub const ARG_ASIGNAR_EQUIPO: &str = "--asignar-equipo";

/// Importa un archivo de conexión en la configuración cifrada del perfil. Devuelve el nombre del analista.
pub fn importar_conexion(origen: &Path) -> Result<String, String> {
    crate::sync_local::importar(origen)
}

fn es_nombre_de_conexion(nombre: &str) -> bool {
    let n = nombre.to_lowercase();
    PREFIJOS_ARCHIVO.iter().any(|p| n.starts_with(p)) && n.ends_with(".json")
}

/// Carpetas donde se busca el archivo de conexión en el primer arranque.
fn carpetas_de_busqueda() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(p) = exe.parent() {
            v.push(p.to_path_buf());
        }
    }
    v.push(crate::paths::config_dir());
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|h| !h.is_empty())
        .map(PathBuf::from);
    if let Some(h) = home {
        for sub in ["Downloads", "Descargas", "Desktop", "Escritorio", "Documents", "Documentos"] {
            v.push(h.join(sub));
        }
        v.push(h);
    }
    v
}

/// El archivo `conexion_docu*.json` más reciente en `carpetas`, si hay alguno.
fn buscar_en(carpetas: &[PathBuf]) -> Option<PathBuf> {
    let mut mejor: Option<(std::time::SystemTime, PathBuf)> = None;
    for carpeta in carpetas {
        let Ok(entradas) = fs::read_dir(carpeta) else { continue };
        for e in entradas.flatten() {
            let nombre = e.file_name().to_string_lossy().to_string();
            if !es_nombre_de_conexion(&nombre) {
                continue;
            }
            let Ok(meta) = e.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            let fecha = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            if mejor.as_ref().map_or(true, |(f, _)| fecha > *f) {
                mejor = Some((fecha, e.path()));
            }
        }
    }
    mejor.map(|(_, p)| p)
}

/// Busca el archivo de conexión en las carpetas habituales del usuario.
pub fn buscar_archivo_conexion() -> Option<PathBuf> {
    buscar_en(&carpetas_de_busqueda())
}

/// Lee y valida el archivo de conexión (formato, versión) para obtener usuario y analista.
fn leer_archivo(ruta: &Path) -> Result<ArchivoConexion, String> {
    let texto = fs::read_to_string(ruta).map_err(|e| format!("No se pudo leer '{}': {}", ruta.display(), e))?;
    leer_archivo_conexion(&texto).map_err(|e| e.to_string())
}

/// Asigna la computadora al analista del archivo (solo administradores). Devuelve el código de salida.
fn asignar_equipo(ruta: &Path) -> i32 {
    if !docu_local::equipo::es_administrador() {
        eprintln!(
            "Solo un administrador puede asignar o reasignar esta computadora. \
             Ejecuta el comando como administrador (sudo en Linux y macOS)."
        );
        return 1;
    }
    let archivo = match leer_archivo(ruta) {
        Ok(a) => a,
        Err(e) => {
            log::error!("No se pudo asignar la computadora: {e}");
            eprintln!("{e}");
            return 1;
        }
    };
    match docu_local::equipo::reasignar(&LugaresAsignacion::predeterminados(), &archivo.postgres.user, &archivo.analista) {
        Ok(_) => {
            println!("Computadora asignada a «{}».", archivo.analista);
            0
        }
        Err(e) => {
            log::error!("No se pudo asignar la computadora: {e}");
            eprintln!("{e}");
            1
        }
    }
}

/// Modo de línea de comandos: `docu_ffacd --asignar-equipo <archivo>` o `docu_ffacd --importar-conexion <archivo>`.
/// Devuelve `Some(código de salida)` si se pidió alguno; `None` si la app debe arrancar normal.
pub fn ejecutar_desde_argumentos(args: &[String]) -> Option<i32> {
    if let Some(pos) = args.iter().position(|a| a == ARG_ASIGNAR_EQUIPO) {
        let Some(ruta) = args.get(pos + 1) else {
            eprintln!("Uso: docu_ffacd {} <archivo cred-server-remote-*.json>", ARG_ASIGNAR_EQUIPO);
            return Some(2);
        };
        return Some(asignar_equipo(Path::new(ruta)));
    }
    let pos = args.iter().position(|a| a == ARG_IMPORTAR)?;
    let Some(ruta) = args.get(pos + 1) else {
        eprintln!("Uso: docu_ffacd {} <archivo cred-server-remote-*.json>", ARG_IMPORTAR);
        return Some(2);
    };
    match importar_conexion(Path::new(ruta)) {
        Ok(analista) => {
            println!(
                "Conexión configurada para «{analista}». La base local se creará y sincronizará al abrir DocUpload."
            );
            Some(0)
        }
        Err(e) => {
            log::error!("No se pudo importar el archivo de conexión: {}", e);
            eprintln!("{}", e);
            Some(1)
        }
    }
}

/// Muestra un aviso (o un error) con un solo botón «Aceptar».
fn avisar(nivel: rfd::MessageLevel, titulo: &str, texto: &str) {
    rfd::MessageDialog::new()
        .set_level(nivel)
        .set_title(titulo)
        .set_description(texto)
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

/// Importa el archivo y avisa del resultado. `true` si la computadora quedó asignada.
fn importar_con_aviso(ruta: &Path) -> bool {
    match importar_conexion(ruta) {
        Ok(analista) => {
            avisar(
                rfd::MessageLevel::Info,
                "Computadora asignada",
                &format!(
                    "Esta computadora quedó asignada a «{analista}».\n\nDocUpload preparará la base local con los datos \
                     del servidor en segundo plano y después sincronizará cada hora."
                ),
            );
            true
        }
        Err(e) => {
            avisar(rfd::MessageLevel::Error, "Conexión al servidor", &e);
            false
        }
    }
}

/// Equipo ya configurado: si el analista del archivo de conexión no es el asignado, no se abre.
fn verificar_equipo_asignado() -> bool {
    let cred = match crate::sync_local::credenciales_del_equipo() {
        Ok(c) => c,
        Err(e) => {
            // No bloqueamos la app si el llavero no responde en este momento.
            log::warn!("No se pudo verificar la asignación de la computadora: {e}");
            return true;
        }
    };
    match docu_local::equipo::verificar_o_asignar(&LugaresAsignacion::predeterminados(), &cred.usuario, &cred.analista) {
        Ok(_) => true,
        Err(e) => {
            avisar(rfd::MessageLevel::Error, "Computadora asignada a otro analista", &e.to_string());
            false
        }
    }
}

/// Arranque: sin archivo de conexión la computadora no se asigna a nadie y la app no se abre. Si el archivo está
/// en las carpetas habituales, se ofrece usarlo; si no, se pide seleccionarlo. Devuelve `false` si la app debe
/// cerrarse.
pub fn exigir_equipo_asignado() -> bool {
    if crate::sync_local::configurado() {
        return verificar_equipo_asignado();
    }
    let mut ofrecido = false;
    loop {
        if !ofrecido {
            if let Some(ruta) = buscar_archivo_conexion() {
                ofrecido = true;
                if let Ok(archivo) = leer_archivo(&ruta) {
                    let analista = archivo.analista.clone();
                    let quiere = rfd::MessageDialog::new()
                        .set_level(rfd::MessageLevel::Info)
                        .set_title("Asignar esta computadora")
                        .set_description(format!(
                            "Se encontró el archivo de conexión de «{analista}»:\n{}\n\nEsta computadora quedará \
                             asignada a {analista} para todas las cuentas del sistema y ningún otro analista podrá \
                             usarla.\n\n¿Esta computadora es de {analista}?",
                            ruta.display()
                        ))
                        .set_buttons(rfd::MessageButtons::YesNo)
                        .show();
                    if quiere == rfd::MessageDialogResult::Yes {
                        if importar_con_aviso(&ruta) {
                            return true;
                        }
                        continue;
                    }
                }
            }
        }

        let elegir = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Info)
            .set_title("Asignar esta computadora")
            .set_description(
                "Esta computadora aún no tiene un analista asignado.\n\n\
                 Para usar DocUpload, selecciona tu archivo de conexión (cred-server-remote-….json) que te dio el \
                 administrador. La computadora quedará asignada a ti para todas las cuentas del sistema y ningún otro \
                 analista podrá usarla.\n\nElige «Cancelar» para cerrar DocUpload.",
            )
            .set_buttons(rfd::MessageButtons::OkCancel)
            .show();
        if elegir != rfd::MessageDialogResult::Ok {
            return false;
        }
        let filtros = [crate::file_dialog::FiltroArchivo {
            nombre: "Archivo de conexión",
            extensiones: &["json"],
        }];
        let ruta = match crate::file_dialog::pick_file("Archivo de conexión", &filtros) {
            crate::file_dialog::DialogResult::Seleccionado(ruta) => ruta,
            crate::file_dialog::DialogResult::Cancelado => continue,
            crate::file_dialog::DialogResult::Error(e) => {
                avisar(rfd::MessageLevel::Error, "Archivo de conexión", &e);
                continue;
            }
        };
        if importar_con_aviso(&ruta) {
            return true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn carpeta_temporal(nombre: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("docu_conexion_{}_{}", nombre, std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn busca_el_mas_reciente_y_solo_con_el_prefijo() {
        let d = carpeta_temporal("buscar");
        fs::write(d.join("otro.json"), "{}").unwrap();
        fs::write(d.join("conexion_docu_viejo.json"), "{}").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(d.join("Conexion_Docu_ana.JSON"), "{}").unwrap();
        let encontrado = buscar_en(&[d.clone(), d.join("no_existe")]).unwrap();
        assert_eq!(encontrado.file_name().unwrap(), "Conexion_Docu_ana.JSON");
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(d.join("cred-server-remote-ana.json"), "{}").unwrap();
        let encontrado = buscar_en(std::slice::from_ref(&d)).unwrap();
        assert_eq!(encontrado.file_name().unwrap(), "cred-server-remote-ana.json");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn argumentos() {
        assert_eq!(ejecutar_desde_argumentos(&["app".into()]), None);
        assert_eq!(ejecutar_desde_argumentos(&["app".into(), ARG_IMPORTAR.into()]), Some(2));
        assert_eq!(ejecutar_desde_argumentos(&["app".into(), ARG_ASIGNAR_EQUIPO.into()]), Some(2));
        assert_eq!(
            ejecutar_desde_argumentos(&["app".into(), ARG_IMPORTAR.into(), "/no/existe.json".into()]),
            Some(1)
        );
    }
}
