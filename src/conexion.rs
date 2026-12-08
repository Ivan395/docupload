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
//! Formas de importarlo:
//! - El instalador de Windows ejecuta `docu_ffacd --importar-conexion <archivo>` como el usuario que instala.
//! - En el arranque, si el perfil aún no está configurado, la app lo busca en las carpetas habituales
//!   (`buscar_archivo_conexion`) y, si no lo encuentra, ofrece seleccionarlo (una sola vez).

use std::fs;
use std::path::{Path, PathBuf};

/// Prefijos del nombre del archivo; se buscan `conexion_docu*.json` y `cred-server-remote*.json`.
pub const PREFIJOS_ARCHIVO: [&str; 2] = ["conexion_docu", "cred-server-remote"];
/// Argumento de línea de comandos que usa el instalador.
pub const ARG_IMPORTAR: &str = "--importar-conexion";
/// Marca en la carpeta de configuración: la persona respondió que no tiene el archivo; no se vuelve a preguntar.
const MARCA_OMITIDA: &str = "conexion_omitida";

/// Importa un archivo de conexión en la configuración cifrada del perfil. Devuelve el nombre del analista.
pub fn importar_conexion(origen: &Path) -> Result<String, String> {
    let analista = crate::sync_local::importar(origen)?;
    let _ = fs::remove_file(crate::paths::config_dir().join(MARCA_OMITIDA));
    Ok(analista)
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

/// Modo de línea de comandos: `docu_ffacd --importar-conexion <archivo>`.
/// Devuelve `Some(código de salida)` si se pidió la importación; `None` si la app debe arrancar normal.
pub fn ejecutar_desde_argumentos(args: &[String]) -> Option<i32> {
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

/// Arranque: si el perfil aún no tiene la conexión al servidor, importa el archivo que encuentre o pregunta
/// (una sola vez) si la persona quiere seleccionarlo. Si no, la app sigue trabajando solo con este equipo.
pub fn preparar_conexion_inicial() {
    if crate::sync_local::configurado() {
        return;
    }
    if let Some(encontrado) = buscar_archivo_conexion() {
        match importar_conexion(&encontrado) {
            Ok(_) => return,
            Err(e) => log::warn!("No se pudo importar '{}': {}", encontrado.display(), e),
        }
    }
    let marca = crate::paths::config_dir().join(MARCA_OMITIDA);
    if marca.exists() {
        return;
    }

    let quiere = rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Info)
        .set_title("Conexión al servidor")
        .set_description(
            "Para guardar una copia de tus datos en el servidor central y recibir los de los demás analistas, \
             DocUpload necesita el archivo que te dio el administrador (cred-server-remote-….json).\n\n\
             ¿Quieres seleccionarlo ahora?\n\n\
             Si eliges «No», DocUpload sigue funcionando con los datos de este equipo y no volverá a preguntar. \
             Puedes importarlo después con: docu_ffacd --importar-conexion <archivo>",
        )
        .set_buttons(rfd::MessageButtons::YesNo)
        .show();
    if quiere != rfd::MessageDialogResult::Yes {
        let _ = crate::paths::ensure_dir(&crate::paths::config_dir());
        let _ = fs::write(&marca, "omitida\n");
        return;
    }
    let Some(ruta) = rfd::FileDialog::new()
        .set_title("Archivo de conexión")
        .add_filter("Archivo de conexión", &["json"])
        .pick_file()
    else {
        return;
    };
    let (nivel, texto) = match importar_conexion(&ruta) {
        Ok(analista) => (
            rfd::MessageLevel::Info,
            format!(
                "Conexión configurada para «{analista}».\n\nDocUpload preparará la base local con los datos del servidor \
                 en segundo plano y después sincronizará cada hora."
            ),
        ),
        Err(e) => (rfd::MessageLevel::Error, e),
    };
    rfd::MessageDialog::new()
        .set_level(nivel)
        .set_title("Conexión al servidor")
        .set_description(texto)
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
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
        assert_eq!(
            ejecutar_desde_argumentos(&["app".into(), ARG_IMPORTAR.into(), "/no/existe.json".into()]),
            Some(1)
        );
    }
}
