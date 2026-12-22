//! Rutas por usuario para configuración, datos y actualizaciones.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

/// Variable de entorno no vacía, si existe.
fn env_no_vacia(nombre: &str) -> Option<PathBuf> {
    env::var_os(nombre)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Directorio de configuración del usuario actual.
#[cfg(target_os = "windows")]
pub fn config_dir() -> PathBuf {
    env_no_vacia("APPDATA")
        .map(|p| p.join("DocUpload"))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Directorio de configuración del usuario actual.
#[cfg(target_os = "macos")]
pub fn config_dir() -> PathBuf {
    env_no_vacia("HOME")
        .map(|h| h.join("Library").join("Application Support").join("DocUpload"))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Directorio de configuración del usuario actual.
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub fn config_dir() -> PathBuf {
    if let Some(xdg) = env_no_vacia("XDG_CONFIG_HOME") {
        return xdg.join("docu_ffacd");
    }
    env_no_vacia("HOME")
        .map(|h| h.join(".config").join("docu_ffacd"))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Directorio de datos del usuario actual (no se sincroniza con la configuración).
#[cfg(target_os = "windows")]
pub fn data_dir() -> PathBuf {
    env_no_vacia("LOCALAPPDATA")
        .map(|p| p.join("DocUpload"))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Directorio de datos del usuario actual (no se sincroniza con la configuración).
#[cfg(target_os = "macos")]
pub fn data_dir() -> PathBuf {
    config_dir()
}

/// Directorio de datos del usuario actual (no se sincroniza con la configuración).
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub fn data_dir() -> PathBuf {
    if let Some(xdg) = env_no_vacia("XDG_DATA_HOME") {
        return xdg.join("docu_ffacd");
    }
    env_no_vacia("HOME")
        .map(|h| h.join(".local").join("share").join("docu_ffacd"))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Directorio donde se descargan las actualizaciones.
pub fn updates_dir() -> PathBuf {
    data_dir().join("updates")
}

/// Crea el directorio (y sus padres) si no existe.
pub fn ensure_dir(p: &Path) -> std::io::Result<()> {
    fs::create_dir_all(p)
}

/// Elimina el prefijo verbatim de Windows (`\\?\` y `\\?\UNC\`) para evitar
/// incompatibilidades con diálogos Win32, claves RustFS y APIs heredadas.
///
/// Funciona sobre la representación textual en todas las plataformas para
/// mantener comportamiento uniforme y permitir pruebas unitarias en Linux.
pub fn strip_windows_verbatim_prefix(p: &Path) -> PathBuf {
    let raw = p.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        // Caso UNC: `\\?\UNC\servidor\recurso\...` -> `\\servidor\recurso\...`
        if rest.len() >= 4 && rest[..4].eq_ignore_ascii_case(r"UNC\") {
            return PathBuf::from(format!(r"\\{}", &rest[4..]));
        }
        if !rest.is_empty() {
            return PathBuf::from(rest);
        }
    }
    p.to_path_buf()
}

/// Verifica que la ruta exista, sea un directorio y pueda listarse sin error de permisos.
///
/// En Windows esto sigue puntos de reanálisis válidos (como OneDrive Cloud Files) y
/// rechaza *junction points* del sistema con ACL DENY.
pub fn is_readable_dir(p: &Path) -> bool {
    p.is_dir() && fs::read_dir(p).is_ok()
}

/// Devuelve el primer directorio candidato que exista y sea legible, normalizado
/// sin prefijo verbatim de Windows.
pub fn resolver_documentos_candidatos(candidatos: &[PathBuf]) -> Option<PathBuf> {
    candidatos
        .iter()
        .find(|c| is_readable_dir(c))
        .map(|c| strip_windows_verbatim_prefix(c))
}

/// Agrega una ruta al listado evitando duplicados y manteniendo el orden de prioridad.
fn push_unico(lista: &mut Vec<PathBuf>, ruta: PathBuf) {
    if !ruta.as_os_str().is_empty() && !lista.contains(&ruta) {
        lista.push(ruta);
    }
}

/// Construye la lista priorizada de carpetas candidatas a "Documentos" en Windows,
/// contemplando `FOLDERID_Documents`, variables de OneDrive (general, comercial y personal),
/// `USERPROFILE` y `HOMEDRIVE`+`HOMEPATH`.
fn candidatos_documentos_windows_ext(
    known_folder: Option<&Path>,
    onedrive: Option<&Path>,
    onedrive_commercial: Option<&Path>,
    onedrive_consumer: Option<&Path>,
    userprofile: Option<&Path>,
    homedrive: Option<&str>,
    homepath: Option<&str>,
) -> Vec<PathBuf> {
    let mut out = Vec::new();

    // 1. Carpeta real reportada por Windows Shell (`FOLDERID_Documents`).
    if let Some(kf) = known_folder.filter(|p| !p.as_os_str().is_empty()) {
        push_unico(&mut out, strip_windows_verbatim_prefix(kf));
    }

    // 2. Carpetas OneDrive en español e inglés (priorizadas antes de `%USERPROFILE%\Documents`,
    //    que en Windows 11 con OneDrive suele quedar vacío con 3 junctions protegidos).
    for base in [onedrive, onedrive_commercial, onedrive_consumer]
        .into_iter()
        .flatten()
        .filter(|p| !p.as_os_str().is_empty())
    {
        let base = strip_windows_verbatim_prefix(base);
        push_unico(&mut out, base.join("Documentos"));
        push_unico(&mut out, base.join("Documents"));
    }

    // 3. `%USERPROFILE%\OneDrive\Documentos` / `Documents`.
    if let Some(up) = userprofile.filter(|p| !p.as_os_str().is_empty()) {
        let up = strip_windows_verbatim_prefix(up);
        push_unico(&mut out, up.join("OneDrive").join("Documentos"));
        push_unico(&mut out, up.join("OneDrive").join("Documents"));
        // 4. Documentos locales del perfil.
        push_unico(&mut out, up.join("Documents"));
        push_unico(&mut out, up.join("Documentos"));
    }

    // 5. `%HOMEDRIVE%%HOMEPATH%\Documents` / `Documentos`.
    if let (Some(hd), Some(hp)) = (homedrive, homepath) {
        let hd = hd.trim();
        let hp = hp.trim();
        if !hd.is_empty() && !hp.is_empty() {
            let home_comb = PathBuf::from(format!("{}{}", hd, hp));
            push_unico(&mut out, home_comb.join("Documents"));
            push_unico(&mut out, home_comb.join("Documentos"));
        }
    }

    // 6. Últimos respaldos dentro del perfil de usuario.
    if let Some(up) = userprofile.filter(|p| !p.as_os_str().is_empty()) {
        let up = strip_windows_verbatim_prefix(up);
        push_unico(&mut out, up.join("Downloads"));
        push_unico(&mut out, up.join("Descargas"));
        push_unico(&mut out, up);
    }

    out
}

/// Construye la lista priorizada de carpetas candidatas a "Documentos" en Windows.
/// Función pura exportada para pruebas multiplataforma de resolución de rutas.
pub fn candidatos_documentos_windows(
    known_folder: Option<&Path>,
    onedrive: Option<&Path>,
    userprofile: Option<&Path>,
    homedrive: Option<&str>,
    homepath: Option<&str>,
) -> Vec<PathBuf> {
    candidatos_documentos_windows_ext(
        known_folder,
        onedrive,
        None,
        None,
        userprofile,
        homedrive,
        homepath,
    )
}

/// Consulta `SHGetKnownFolderPath(&FOLDERID_Documents)` en Windows.
#[cfg(target_os = "windows")]
fn known_folder_documents_windows() -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{FOLDERID_Documents, SHGetKnownFolderPath};

    let mut raw_ptr: windows_sys::core::PWSTR = std::ptr::null_mut();
    let hr = unsafe {
        SHGetKnownFolderPath(
            &FOLDERID_Documents,
            0,
            std::ptr::null_mut(),
            &mut raw_ptr,
        )
    };
    if hr < 0 || raw_ptr.is_null() {
        log::debug!(
            "SHGetKnownFolderPath(FOLDERID_Documents) falló con HRESULT=0x{:08X}",
            hr as u32
        );
        return None;
    }

    let path = unsafe {
        let mut len = 0usize;
        while *raw_ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(raw_ptr, len);
        let os_str = OsString::from_wide(slice);
        CoTaskMemFree(raw_ptr.cast());
        PathBuf::from(os_str)
    };

    let limpio = strip_windows_verbatim_prefix(&path);
    if limpio.as_os_str().is_empty() {
        None
    } else {
        Some(limpio)
    }
}

/// Parsea una línea `CLAVE="valor"` del archivo XDG `user-dirs.dirs`, expandiendo `$HOME`.
#[cfg(any(test, not(any(target_os = "windows", target_os = "macos"))))]
fn parse_xdg_user_dir(contenido: &str, clave: &str, home: &Path) -> Option<PathBuf> {
    let prefijo = format!("{}=", clave);
    for linea in contenido.lines() {
        let t = linea.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let Some(resto) = t.strip_prefix(&prefijo) else {
            continue;
        };
        let valor = resto.trim().trim_matches('"').trim_matches('\'');
        if valor.is_empty() {
            continue;
        }
        if let Some(rel) = valor.strip_prefix("$HOME/") {
            return Some(home.join(rel));
        }
        if valor == "$HOME" {
            return Some(home.to_path_buf());
        }
        return Some(PathBuf::from(valor));
    }
    None
}

/// Resuelve la carpeta de documentos del usuario actual para inicializar los diálogos
/// de selección de archivos y carpetas.
#[cfg(target_os = "windows")]
pub fn documents_dir() -> Option<PathBuf> {
    let known = known_folder_documents_windows();
    let onedrive = env_no_vacia("OneDrive");
    let onedrive_commercial = env_no_vacia("OneDriveCommercial");
    let onedrive_consumer = env_no_vacia("OneDriveConsumer");
    let userprofile = env_no_vacia("USERPROFILE");
    let homedrive = env::var("HOMEDRIVE").ok().filter(|v| !v.is_empty());
    let homepath = env::var("HOMEPATH").ok().filter(|v| !v.is_empty());

    let candidatos = candidatos_documentos_windows_ext(
        known.as_deref(),
        onedrive.as_deref(),
        onedrive_commercial.as_deref(),
        onedrive_consumer.as_deref(),
        userprofile.as_deref(),
        homedrive.as_deref(),
        homepath.as_deref(),
    );
    let elegido = resolver_documentos_candidatos(&candidatos);
    log::debug!(
        "documents_dir() Windows -> {:?} (known={:?}, onedrive={:?})",
        elegido,
        known,
        onedrive
    );
    elegido
}

/// Resuelve la carpeta de documentos del usuario actual en macOS.
#[cfg(target_os = "macos")]
pub fn documents_dir() -> Option<PathBuf> {
    let home = env_no_vacia("HOME")?;
    let candidatos = vec![
        home.join("Documents"),
        home.join("Downloads"),
        home,
    ];
    resolver_documentos_candidatos(&candidatos)
}

/// Resuelve la carpeta de documentos del usuario actual en Linux/Unix.
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub fn documents_dir() -> Option<PathBuf> {
    let mut candidatos = Vec::new();
    if let Some(xdg_doc) = env_no_vacia("XDG_DOCUMENTS_DIR") {
        push_unico(&mut candidatos, xdg_doc);
    }

    if let Some(home) = env_no_vacia("HOME") {
        let user_dirs_file = env_no_vacia("XDG_CONFIG_HOME")
            .unwrap_or_else(|| home.join(".config"))
            .join("user-dirs.dirs");
        if let Ok(contenido) = fs::read_to_string(&user_dirs_file) {
            if let Some(dir) = parse_xdg_user_dir(&contenido, "XDG_DOCUMENTS_DIR", &home) {
                push_unico(&mut candidatos, dir);
            }
        }
        push_unico(&mut candidatos, home.join("Documents"));
        push_unico(&mut candidatos, home.join("Documentos"));
        push_unico(&mut candidatos, home.join("Downloads"));
        push_unico(&mut candidatos, home.join("Descargas"));
        push_unico(&mut candidatos, home);
    }

    resolver_documentos_candidatos(&candidatos)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn rutas_linux_terminan_en_docu_ffacd() {
        let config = config_dir();
        let data = data_dir();
        assert!(config.ends_with("docu_ffacd") || config == Path::new("."));
        assert!(data.ends_with("docu_ffacd") || data == Path::new("."));
    }

    #[test]
    fn updates_dir_es_subcarpeta_de_datos() {
        assert!(updates_dir().ends_with("updates"));
        assert_eq!(updates_dir(), data_dir().join("updates"));
    }

    #[test]
    fn strip_windows_verbatim_prefix_normaliza_disco_y_unc() {
        assert_eq!(
            strip_windows_verbatim_prefix(Path::new(r"\\?\C:\Users\anaka\OneDrive\Documentos")),
            PathBuf::from(r"C:\Users\anaka\OneDrive\Documentos")
        );
        assert_eq!(
            strip_windows_verbatim_prefix(Path::new(r"\\?\UNC\servidor\compartido\nominas\a.xml")),
            PathBuf::from(r"\\servidor\compartido\nominas\a.xml")
        );
        assert_eq!(
            strip_windows_verbatim_prefix(Path::new(r"\\?\unc\srv\share")),
            PathBuf::from(r"\\srv\share")
        );
        assert_eq!(
            strip_windows_verbatim_prefix(Path::new(r"C:\Users\anaka\Documents")),
            PathBuf::from(r"C:\Users\anaka\Documents")
        );
        assert_eq!(
            strip_windows_verbatim_prefix(Path::new("/home/analista/Documentos")),
            PathBuf::from("/home/analista/Documentos")
        );
    }

    #[test]
    fn candidatos_documentos_windows_prioriza_known_folder_y_onedrive() {
        let onedrive = Path::new(r"C:\Users\anaka\OneDrive");
        let userprofile = Path::new(r"C:\Users\anaka");
        let cands = candidatos_documentos_windows(
            Some(Path::new(r"\\?\C:\Users\anaka\OneDrive\Documentos")),
            Some(onedrive),
            Some(userprofile),
            Some("C:"),
            Some(r"\Users\anaka"),
        );

        assert!(!cands.is_empty());
        // 1) Known folder normalizado (sin \\?\) es la máxima prioridad
        assert_eq!(cands[0], PathBuf::from(r"C:\Users\anaka\OneDrive\Documentos"));
        // 2) OneDrive\Documents sigue antes que USERPROFILE\Documents
        let pos_od_en = cands
            .iter()
            .position(|p| p == &onedrive.join("Documents"))
            .expect("debe incluir OneDrive\\Documents");
        let pos_local_docs = cands
            .iter()
            .position(|p| p == &userprofile.join("Documents"))
            .expect("debe incluir USERPROFILE\\Documents");
        let pos_profile = cands
            .iter()
            .position(|p| p == &userprofile.to_path_buf())
            .expect("debe incluir USERPROFILE como último fallback");

        assert!(pos_od_en < pos_local_docs);
        assert!(pos_local_docs < pos_profile);
        // No debe haber duplicados
        let mut sin_dup = cands.clone();
        sin_dup.sort();
        sin_dup.dedup();
        assert_eq!(sin_dup.len(), cands.len());
    }

    #[test]
    fn resolver_documentos_candidatos_salta_inexistentes_y_elige_primero_legible() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let inexistente = tmp.path().join("no_existe");
        let archivo = tmp.path().join("no_es_carpeta.txt");
        fs::write(&archivo, b"hola").expect("crear archivo");
        let onedrive_docs = tmp.path().join("OneDrive").join("Documentos");
        let local_docs = tmp.path().join("Documents");
        fs::create_dir_all(&onedrive_docs).expect("crear onedrive_docs");
        fs::create_dir_all(&local_docs).expect("crear local_docs");

        assert!(!is_readable_dir(&inexistente));
        assert!(!is_readable_dir(&archivo));
        assert!(is_readable_dir(&onedrive_docs));

        let cands = vec![inexistente, archivo, onedrive_docs.clone(), local_docs];
        let resuelto = resolver_documentos_candidatos(&cands);
        assert_eq!(resuelto, Some(onedrive_docs));
    }

    #[test]
    fn parse_xdg_user_dir_expande_home_y_ignora_comentarios() {
        let contenido = r#"
# Comentario XDG
XDG_DESKTOP_DIR="$HOME/Escritorio"
XDG_DOCUMENTS_DIR="$HOME/Documentos"
XDG_DOWNLOAD_DIR="/mnt/descargas"
"#;
        let home = Path::new("/home/analista");
        assert_eq!(
            parse_xdg_user_dir(contenido, "XDG_DOCUMENTS_DIR", home),
            Some(PathBuf::from("/home/analista/Documentos"))
        );
        assert_eq!(
            parse_xdg_user_dir(contenido, "XDG_DOWNLOAD_DIR", home),
            Some(PathBuf::from("/mnt/descargas"))
        );
        assert_eq!(parse_xdg_user_dir(contenido, "XDG_VIDEOS_DIR", home), None);
    }
}
