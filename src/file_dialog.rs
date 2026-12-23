//! Selector de archivos/carpetas multiplataforma y escaneo recursivo seguro.
//!
//! En Windows implementa directamente `IFileOpenDialog` vía COM (`windows-sys`)
//! corrigiendo dos defectos conocidos de `rfd 0.18.0`:
//! 1. `SetOptions` se combina siempre mediante `GetOptions() | ...` preservando
//!    `FOS_FORCEFILESYSTEM` y `FOS_PATHMUSTEXIST` (evita fallos silenciosos con
//!    OneDrive Cloud Files y carpetas conocidas como `Documentos`).
//! 2. Si el hilo actual ya fue inicializado en modo MTA (`RPC_E_CHANGED_MODE`),
//!    el diálogo se ejecuta en un hilo STA dedicado para garantizar su apertura.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::paths::strip_windows_verbatim_prefix;

/// Filtro de extensiones mostrado en el selector de archivos.
#[derive(Debug, Clone, Copy)]
pub struct FiltroArchivo<'a> {
    pub nombre: &'a str,
    pub extensiones: &'a [&'a str],
}

/// Resultado explícito de un diálogo de selección (distingue cancelación de error).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogResult<T> {
    Seleccionado(T),
    Cancelado,
    Error(String),
}

/// Resultado de un escaneo recursivo tolerante a carpetas restringidas y *junctions*.
#[derive(Debug, Clone, Default)]
pub struct ResultadoEscaneo {
    pub archivos: Vec<PathBuf>,
    pub directorios_sin_acceso: usize,
    pub errores_muestra: Vec<String>,
}

const MAX_ERRORES_MUESTRA: usize = 10;

/// Normaliza una lista de extensiones a minúsculas sin punto inicial ni espacios.
fn normalizar_extensiones(extensiones: &[&str]) -> Vec<String> {
    extensiones
        .iter()
        .map(|e| e.trim().trim_start_matches('.').to_ascii_lowercase())
        .filter(|e| !e.is_empty())
        .collect()
}

/// Indica si `path` tiene una extensión presente en `extensiones_norm` (insensible a mayúsculas).
fn tiene_extension_permitida(path: &Path, extensiones_norm: &[String]) -> bool {
    if extensiones_norm.is_empty() {
        return true;
    }
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            let low = e.to_ascii_lowercase();
            extensiones_norm.iter().any(|ok| ok == &low)
        })
        .unwrap_or(false)
}

/// Construye el patrón de filtro estilo Windows (`"*.xml;*.zip;*.rar"`).
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
fn formatear_patron_filtro(extensiones: &[String]) -> String {
    let partes: Vec<String> = extensiones
        .iter()
        .map(|e| e.trim().trim_start_matches('.'))
        .filter(|e| !e.is_empty())
        .map(|e| format!("*.{}", e))
        .collect();
    if partes.is_empty() {
        "*.*".to_string()
    } else {
        partes.join(";")
    }
}

/// Valida que una cadena de ruta obtenida vía `SIGDN_DESKTOPABSOLUTEPARSING`
/// corresponda a una ruta física (y no a un namespace virtual del Shell como `::{...}`).
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
fn parece_ruta_fisica_windows(p: &Path) -> bool {
    let s = p.to_string_lossy();
    let t = s.trim();
    if t.is_empty() || t.starts_with("::{") || t.starts_with("shell:") {
        return false;
    }
    let bytes = t.as_bytes();
    // Unidad local (`C:\...` o `C:/...`)
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    // Ruta UNC (`\\servidor\recurso`)
    t.starts_with(r"\\") && t.len() > 2
}

/// Registra un error de acceso durante el escaneo recursivo sin abortar el recorrido.
fn registrar_error_escaneo(res: &mut ResultadoEscaneo, ruta: &Path, err: &std::io::Error) {
    res.directorios_sin_acceso += 1;
    let detalle = format!("{}: {}", ruta.display(), err);
    if res.errores_muestra.len() < MAX_ERRORES_MUESTRA {
        res.errores_muestra.push(detalle.clone());
    }
    if err.kind() == std::io::ErrorKind::PermissionDenied {
        log::debug!("Escaneo recursivo: acceso denegado (omitido): {}", detalle);
    } else {
        log::warn!("Escaneo recursivo: error leyendo '{}': {}", ruta.display(), err);
    }
}

/// Recorre recursivamente `raiz` recolectando archivos cuya extensión coincida con `extensiones`
/// (insensible a mayúsculas).
///
/// Características de robustez multiplataforma:
/// - Recorre carpetas OneDrive Cloud Files (en Windows tienen `FILE_ATTRIBUTE_REPARSE_POINT`
///   pero `metadata().is_dir() == true` y `read_dir` funciona con normalidad).
/// - Tolera *junction points* del sistema con `PermissionDenied` (como `Mi música`,
///   `Mis imágenes` y `Mis vídeos` en `C:\Users\<Usuario>\Documents`) sin abortar el escaneo.
/// - Evita ciclos infinitos en enlaces simbólicos / *junctions* usando `canonicalize`.
/// - Normaliza todas las rutas devolviendo rutas limpias sin prefijo `\\?\` y ordenadas.
pub fn escanear_archivos_por_extension(raiz: &Path, extensiones: &[&str]) -> ResultadoEscaneo {
    let mut resultado = ResultadoEscaneo::default();
    let raiz_limpia = strip_windows_verbatim_prefix(raiz);
    let exts = normalizar_extensiones(extensiones);

    // Si el usuario pasó un archivo directo, evaluarlo sin error.
    if raiz_limpia.is_file() {
        if tiene_extension_permitida(&raiz_limpia, &exts) {
            resultado.archivos.push(raiz_limpia);
        }
        return resultado;
    }

    let mut visitados: HashSet<PathBuf> = HashSet::new();
    let mut pila: Vec<PathBuf> = vec![raiz_limpia];

    while let Some(dir_actual) = pila.pop() {
        let clave_canon = fs::canonicalize(&dir_actual)
            .map(|p| strip_windows_verbatim_prefix(&p))
            .unwrap_or_else(|_| dir_actual.clone());
        if !visitados.insert(clave_canon) {
            continue;
        }

        let entradas = match fs::read_dir(&dir_actual) {
            Ok(it) => it,
            Err(e) => {
                registrar_error_escaneo(&mut resultado, &dir_actual, &e);
                continue;
            }
        };

        for entrada_res in entradas {
            let entrada = match entrada_res {
                Ok(e) => e,
                Err(e) => {
                    registrar_error_escaneo(&mut resultado, &dir_actual, &e);
                    continue;
                }
            };

            let ruta = strip_windows_verbatim_prefix(&entrada.path());
            let ft = match entrada.file_type() {
                Ok(ft) => ft,
                Err(e) => {
                    registrar_error_escaneo(&mut resultado, &ruta, &e);
                    continue;
                }
            };

            if ft.is_dir() {
                // Incluye directorios normales y carpetas OneDrive Cloud Files.
                pila.push(ruta);
            } else if ft.is_file() {
                if tiene_extension_permitida(&ruta, &exts) {
                    resultado.archivos.push(ruta);
                }
            } else if ft.is_symlink() {
                // Enlaces simbólicos o junctions (Windows): comprobar destino sin abortar
                // ante junctions del sistema con ACL DENY o enlaces rotos.
                match fs::metadata(&ruta) {
                    Ok(meta) if meta.is_file() => {
                        if tiene_extension_permitida(&ruta, &exts) {
                            resultado.archivos.push(ruta);
                        }
                    }
                    Ok(meta) if meta.is_dir() => {
                        // Solo encolar si efectivamente es legible; si tiene ACL DENY
                        // (p. ej. "Mi música"), registrar y continuar sin abortar.
                        match fs::read_dir(&ruta) {
                            Ok(_) => pila.push(ruta),
                            Err(e) => registrar_error_escaneo(&mut resultado, &ruta, &e),
                        }
                    }
                    Ok(_) => {}
                    Err(e) => {
                        if e.kind() == std::io::ErrorKind::PermissionDenied {
                            registrar_error_escaneo(&mut resultado, &ruta, &e);
                        } else {
                            log::debug!(
                                "Escaneo recursivo: enlace omitido '{}': {}",
                                ruta.display(),
                                e
                            );
                        }
                    }
                }
            }
        }
    }

    resultado.archivos.sort();
    resultado.archivos.dedup();
    resultado
}

/// Última carpeta usada por un selector durante la sesión (se respalda también en disco).
static ULTIMA_CARPETA: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Nombre del archivo donde se recuerda entre sesiones la última carpeta usada.
const ARCHIVO_ULTIMA_CARPETA: &str = "ultima_carpeta_selector.txt";

fn ruta_archivo_ultima_carpeta() -> PathBuf {
    docu_local::perfil::data_dir().join(ARCHIVO_ULTIMA_CARPETA)
}

/// Lee la última carpeta guardada en `ruta_archivo`, limpiando espacios y prefijo verbatim.
fn leer_ultima_carpeta_en(ruta_archivo: &Path) -> Option<PathBuf> {
    let texto = fs::read_to_string(ruta_archivo).ok()?;
    let limpia = texto.trim();
    if limpia.is_empty() {
        return None;
    }
    Some(strip_windows_verbatim_prefix(Path::new(limpia)))
}

/// Persiste `dir` en `ruta_archivo` para recordarla entre sesiones.
fn guardar_ultima_carpeta_en(ruta_archivo: &Path, dir: &Path) {
    let limpia = strip_windows_verbatim_prefix(dir);
    if limpia.as_os_str().is_empty() {
        return;
    }
    if let Some(padre) = ruta_archivo.parent() {
        let _ = fs::create_dir_all(padre);
    }
    if let Err(e) = fs::write(ruta_archivo, limpia.to_string_lossy().as_bytes()) {
        log::debug!(
            "No se pudo guardar la última carpeta usada en '{}': {}",
            ruta_archivo.display(),
            e
        );
    }
}

/// Devuelve la última carpeta usada, consultando primero la memoria de sesión y si no el archivo
/// persistido en `docu_local::perfil::data_dir()`.
pub fn ultima_carpeta_recordada() -> Option<PathBuf> {
    if let Ok(guardada) = ULTIMA_CARPETA.lock() {
        if let Some(ref p) = *guardada {
            return Some(p.clone());
        }
    }
    let en_disco = leer_ultima_carpeta_en(&ruta_archivo_ultima_carpeta())?;
    if let Ok(mut guardada) = ULTIMA_CARPETA.lock() {
        if guardada.is_none() {
            *guardada = Some(en_disco.clone());
        }
    }
    Some(en_disco)
}

/// Agrega una ruta a `lista` evitando duplicados y rutas vacías.
fn push_unico_dir(lista: &mut Vec<PathBuf>, ruta: PathBuf) {
    if !ruta.as_os_str().is_empty() && !lista.contains(&ruta) {
        lista.push(ruta);
    }
}

/// Lee una variable de entorno no vacía como `PathBuf`.
fn env_path_no_vacia(nombre: &str) -> Option<PathBuf> {
    std::env::var_os(nombre)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Parsea una clave de `user-dirs.dirs` en Linux/Unix (p. ej. `XDG_DOWNLOAD_DIR="$HOME/Descargas"`).
#[cfg(any(test, not(any(target_os = "windows", target_os = "macos"))))]
fn parse_xdg_dir_clave(contenido: &str, clave: &str, home: &Path) -> Option<PathBuf> {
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

/// Consulta una carpeta conocida de Windows (`FOLDERID_Downloads`, `FOLDERID_Desktop`, etc.).
#[cfg(target_os = "windows")]
fn known_folder_windows(folder_id: &windows_sys::core::GUID) -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::SHGetKnownFolderPath;

    let mut raw_ptr: windows_sys::core::PWSTR = std::ptr::null_mut();
    let hr = unsafe { SHGetKnownFolderPath(folder_id, 0, std::ptr::null_mut(), &mut raw_ptr) };
    if hr < 0 || raw_ptr.is_null() {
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

/// Carpeta personal del usuario actual (`%USERPROFILE%` en Windows, `$HOME` en Unix/macOS).
pub fn home_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        if let Some(up) = env_path_no_vacia("USERPROFILE") {
            let p = strip_windows_verbatim_prefix(&up);
            if crate::paths::is_readable_dir(&p) {
                return Some(p);
            }
        }
        if let (Some(hd), Some(hp)) = (
            std::env::var("HOMEDRIVE").ok().filter(|v| !v.is_empty()),
            std::env::var("HOMEPATH").ok().filter(|v| !v.is_empty()),
        ) {
            let p = PathBuf::from(format!("{}{}", hd.trim(), hp.trim()));
            if crate::paths::is_readable_dir(&p) {
                return Some(p);
            }
        }
        None
    }
    #[cfg(not(target_os = "windows"))]
    {
        env_path_no_vacia("HOME").filter(|p| crate::paths::is_readable_dir(p))
    }
}

/// Resuelve la carpeta Descargas del usuario actual.
#[cfg(target_os = "windows")]
pub fn downloads_dir() -> Option<PathBuf> {
    use windows_sys::Win32::UI::Shell::FOLDERID_Downloads;

    let mut candidatos = Vec::new();
    if let Some(kf) = known_folder_windows(&FOLDERID_Downloads) {
        push_unico_dir(&mut candidatos, kf);
    }
    if let Some(up) = env_path_no_vacia("USERPROFILE") {
        let up = strip_windows_verbatim_prefix(&up);
        push_unico_dir(&mut candidatos, up.join("Downloads"));
        push_unico_dir(&mut candidatos, up.join("Descargas"));
    }
    for var in ["OneDrive", "OneDriveCommercial", "OneDriveConsumer"] {
        if let Some(od) = env_path_no_vacia(var) {
            let od = strip_windows_verbatim_prefix(&od);
            push_unico_dir(&mut candidatos, od.join("Downloads"));
            push_unico_dir(&mut candidatos, od.join("Descargas"));
        }
    }
    if let (Some(hd), Some(hp)) = (
        std::env::var("HOMEDRIVE").ok().filter(|v| !v.is_empty()),
        std::env::var("HOMEPATH").ok().filter(|v| !v.is_empty()),
    ) {
        let base = PathBuf::from(format!("{}{}", hd.trim(), hp.trim()));
        push_unico_dir(&mut candidatos, base.join("Downloads"));
        push_unico_dir(&mut candidatos, base.join("Descargas"));
    }
    crate::paths::resolver_documentos_candidatos(&candidatos)
}

/// Resuelve la carpeta Descargas del usuario actual en macOS.
#[cfg(target_os = "macos")]
pub fn downloads_dir() -> Option<PathBuf> {
    let home = env_path_no_vacia("HOME")?;
    let candidatos = vec![home.join("Downloads"), home.join("Descargas")];
    crate::paths::resolver_documentos_candidatos(&candidatos)
}

/// Resuelve la carpeta Descargas del usuario actual en Linux/Unix.
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub fn downloads_dir() -> Option<PathBuf> {
    let mut candidatos = Vec::new();
    if let Some(xdg) = env_path_no_vacia("XDG_DOWNLOAD_DIR") {
        push_unico_dir(&mut candidatos, xdg);
    }
    if let Some(home) = env_path_no_vacia("HOME") {
        let user_dirs = env_path_no_vacia("XDG_CONFIG_HOME")
            .unwrap_or_else(|| home.join(".config"))
            .join("user-dirs.dirs");
        if let Ok(contenido) = fs::read_to_string(&user_dirs) {
            if let Some(dir) = parse_xdg_dir_clave(&contenido, "XDG_DOWNLOAD_DIR", &home) {
                push_unico_dir(&mut candidatos, dir);
            }
        }
        push_unico_dir(&mut candidatos, home.join("Downloads"));
        push_unico_dir(&mut candidatos, home.join("Descargas"));
    }
    crate::paths::resolver_documentos_candidatos(&candidatos)
}

/// Resuelve la carpeta Escritorio del usuario actual.
#[cfg(target_os = "windows")]
pub fn desktop_dir() -> Option<PathBuf> {
    use windows_sys::Win32::UI::Shell::FOLDERID_Desktop;

    let mut candidatos = Vec::new();
    if let Some(kf) = known_folder_windows(&FOLDERID_Desktop) {
        push_unico_dir(&mut candidatos, kf);
    }
    for var in ["OneDrive", "OneDriveCommercial", "OneDriveConsumer"] {
        if let Some(od) = env_path_no_vacia(var) {
            let od = strip_windows_verbatim_prefix(&od);
            push_unico_dir(&mut candidatos, od.join("Escritorio"));
            push_unico_dir(&mut candidatos, od.join("Desktop"));
        }
    }
    if let Some(up) = env_path_no_vacia("USERPROFILE") {
        let up = strip_windows_verbatim_prefix(&up);
        push_unico_dir(&mut candidatos, up.join("OneDrive").join("Escritorio"));
        push_unico_dir(&mut candidatos, up.join("OneDrive").join("Desktop"));
        push_unico_dir(&mut candidatos, up.join("Desktop"));
        push_unico_dir(&mut candidatos, up.join("Escritorio"));
    }
    crate::paths::resolver_documentos_candidatos(&candidatos)
}

/// Resuelve la carpeta Escritorio del usuario actual en macOS.
#[cfg(target_os = "macos")]
pub fn desktop_dir() -> Option<PathBuf> {
    let home = env_path_no_vacia("HOME")?;
    let candidatos = vec![home.join("Desktop"), home.join("Escritorio")];
    crate::paths::resolver_documentos_candidatos(&candidatos)
}

/// Resuelve la carpeta Escritorio del usuario actual en Linux/Unix.
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub fn desktop_dir() -> Option<PathBuf> {
    let mut candidatos = Vec::new();
    if let Some(xdg) = env_path_no_vacia("XDG_DESKTOP_DIR") {
        push_unico_dir(&mut candidatos, xdg);
    }
    if let Some(home) = env_path_no_vacia("HOME") {
        let user_dirs = env_path_no_vacia("XDG_CONFIG_HOME")
            .unwrap_or_else(|| home.join(".config"))
            .join("user-dirs.dirs");
        if let Ok(contenido) = fs::read_to_string(&user_dirs) {
            if let Some(dir) = parse_xdg_dir_clave(&contenido, "XDG_DESKTOP_DIR", &home) {
                push_unico_dir(&mut candidatos, dir);
            }
        }
        push_unico_dir(&mut candidatos, home.join("Desktop"));
        push_unico_dir(&mut candidatos, home.join("Escritorio"));
    }
    crate::paths::resolver_documentos_candidatos(&candidatos)
}

/// Decide la carpeta inicial de un selector: la última usada si sigue siendo legible;
/// si no, Descargas si es legible; si no, Documentos si es legible.
fn decidir_directorio_inicial(
    ultima: Option<&Path>,
    descargas: Option<&Path>,
    documentos: Option<&Path>,
    es_legible: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    for candidato in [ultima, descargas, documentos].into_iter().flatten() {
        if es_legible(candidato) {
            return Some(candidato.to_path_buf());
        }
    }
    None
}

/// Carpeta con la que se abre el próximo selector: la última usada (recordada entre sesiones)
/// si todavía es legible; si no, Descargas (donde suelen llegar las nóminas); si no, Documentos.
pub fn directorio_inicial() -> Option<PathBuf> {
    let ultima = ultima_carpeta_recordada();
    let descargas = downloads_dir();
    let documentos = crate::paths::documents_dir();
    decidir_directorio_inicial(
        ultima.as_deref(),
        descargas.as_deref(),
        documentos.as_deref(),
        crate::paths::is_readable_dir,
    )
}

/// Guarda `dir` como la última carpeta usada por un selector (en memoria y en disco).
pub fn recordar_carpeta(dir: &Path) {
    let limpia = strip_windows_verbatim_prefix(dir);
    if let Ok(mut guardada) = ULTIMA_CARPETA.lock() {
        *guardada = Some(limpia.clone());
    }
    guardar_ultima_carpeta_en(&ruta_archivo_ultima_carpeta(), &limpia);
}

/// Flujo que usa el explorador de carpetas. Cada uno recuerda su propia última carpeta.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TipoCarpeta {
    #[default]
    Nominas,
    Cedulas,
}

impl TipoCarpeta {
    fn archivo_recordado(self) -> &'static str {
        match self {
            Self::Nominas => "ultima_carpeta_nominas.txt",
            Self::Cedulas => "ultima_carpeta_cedulas.txt",
        }
    }
}

fn ruta_archivo_ultima_carpeta_por_tipo(tipo: TipoCarpeta) -> PathBuf {
    docu_local::perfil::data_dir().join(tipo.archivo_recordado())
}

/// Última carpeta usada por este tipo. Si el tipo aún no tiene una, se usa la que ya estaba
/// guardada antes de separar por tipo (`ultima_carpeta_selector.txt`), para no perderla.
pub fn ultima_carpeta_por_tipo(tipo: TipoCarpeta) -> Option<PathBuf> {
    leer_ultima_carpeta_en(&ruta_archivo_ultima_carpeta_por_tipo(tipo))
        .or_else(ultima_carpeta_recordada)
}

/// Carpeta inicial del explorador de un tipo: su última carpeta si sigue siendo legible; si no,
/// Descargas; si no, Documentos.
pub fn directorio_inicial_por_tipo(tipo: TipoCarpeta) -> Option<PathBuf> {
    let ultima = ultima_carpeta_por_tipo(tipo);
    let descargas = downloads_dir();
    let documentos = crate::paths::documents_dir();
    decidir_directorio_inicial(
        ultima.as_deref(),
        descargas.as_deref(),
        documentos.as_deref(),
        crate::paths::is_readable_dir,
    )
}

/// Guarda `dir` como la última carpeta usada por un flujo concreto (solo en disco; el resto de
/// selectores conserva su propia memoria).
pub fn recordar_carpeta_por_tipo(tipo: TipoCarpeta, dir: &Path) {
    let limpia = strip_windows_verbatim_prefix(dir);
    guardar_ultima_carpeta_en(&ruta_archivo_ultima_carpeta_por_tipo(tipo), &limpia);
}

/// Guarda la carpeta que contiene `archivo` como la última carpeta usada.
fn recordar_carpeta_de_archivo(archivo: &Path) {
    if let Some(padre) = archivo.parent() {
        recordar_carpeta(padre);
    }
}

/// Abre el selector nativo de archivos (selección múltiple).
pub fn pick_files(titulo: &str, filtros: &[FiltroArchivo<'_>]) -> DialogResult<Vec<PathBuf>> {
    log::info!("Abriendo selector de archivos: '{}'", titulo);
    let res = platform::pick_files(titulo, filtros);
    match &res {
        DialogResult::Seleccionado(paths) => {
            log::info!(
                "Selector de archivos '{}': {} archivo(s) seleccionado(s)",
                titulo,
                paths.len()
            );
            if let Some(primero) = paths.first() {
                recordar_carpeta_de_archivo(primero);
            }
        }
        DialogResult::Cancelado => {
            log::info!("Selector de archivos '{}': cancelado por el usuario", titulo);
        }
        DialogResult::Error(msg) => {
            log::error!("Selector de archivos '{}' falló: {}", titulo, msg);
        }
    }
    res
}

/// Abre el selector nativo de un solo archivo.
pub fn pick_file(titulo: &str, filtros: &[FiltroArchivo<'_>]) -> DialogResult<PathBuf> {
    log::info!("Abriendo selector de archivo: '{}'", titulo);
    let res = platform::pick_file(titulo, filtros);
    match &res {
        DialogResult::Seleccionado(path) => {
            log::info!(
                "Selector de archivo '{}': seleccionado '{}'",
                titulo,
                path.display()
            );
            recordar_carpeta_de_archivo(path);
        }
        DialogResult::Cancelado => {
            log::info!("Selector de archivo '{}': cancelado por el usuario", titulo);
        }
        DialogResult::Error(msg) => {
            log::error!("Selector de archivo '{}' falló: {}", titulo, msg);
        }
    }
    res
}

/// Abre el selector nativo de carpeta.
pub fn pick_folder(titulo: &str) -> DialogResult<PathBuf> {
    log::info!("Abriendo selector de carpeta: '{}'", titulo);
    let res = platform::pick_folder(titulo);
    match &res {
        DialogResult::Seleccionado(path) => {
            log::info!(
                "Selector de carpeta '{}': seleccionada '{}'",
                titulo,
                path.display()
            );
            recordar_carpeta(path);
        }
        DialogResult::Cancelado => {
            log::info!("Selector de carpeta '{}': cancelado por el usuario", titulo);
        }
        DialogResult::Error(msg) => {
            log::error!("Selector de carpeta '{}' falló: {}", titulo, msg);
        }
    }
    res
}

// ────────────────────────────────────────────────────────────────────────────
// Implementación nativa Windows (`IFileOpenDialog` vía COM + `windows-sys`)
// ────────────────────────────────────────────────────────────────────────────
#[cfg(target_os = "windows")]
mod platform {
    #![allow(dead_code, non_snake_case)]

    use std::ffi::{c_void, OsStr, OsString};
    use std::mem::MaybeUninit;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};
    use std::ptr::null_mut;

    use windows_sys::core::{GUID, HRESULT, PCWSTR, PWSTR};
    use windows_sys::Win32::Foundation::{HWND, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows_sys::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
    use windows_sys::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows_sys::Win32::UI::Shell::{
        FileOpenDialog, SHCreateItemFromParsingName, FDAP, FILEOPENDIALOGOPTIONS,
        FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST,
        FOS_PICKFOLDERS, SIGDN, SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_FILESYSPATH,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

    use super::{
        directorio_inicial, formatear_patron_filtro, parece_ruta_fisica_windows, DialogResult,
        FiltroArchivo,
    };
    use crate::paths::strip_windows_verbatim_prefix;

    /// `HRESULT_FROM_WIN32(ERROR_CANCELLED)` (`0x800704C7`).
    const HRESULT_ERROR_CANCELLED: HRESULT = 0x8007_04C7u32 as i32;

    const IID_IFILE_OPEN_DIALOG: GUID = GUID::from_u128(0xd57c7288_d4ad_4768_be02_9d969532d960);
    const IID_ISHELL_ITEM: GUID = GUID::from_u128(0x43826d1e_e718_42ee_bc55_a1e261c37bfe);

    fn str_to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn os_to_wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    unsafe fn pwstr_to_pathbuf(ptr: PWSTR) -> PathBuf {
        if ptr.is_null() {
            return PathBuf::new();
        }
        unsafe {
            let mut len = 0usize;
            while *ptr.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr, len);
            let os = OsString::from_wide(slice);
            CoTaskMemFree(ptr.cast());
            strip_windows_verbatim_prefix(&PathBuf::from(os))
        }
    }

    // ── Definiciones ABI mínimas de vtables COM ─────────────────────────────

    #[repr(C)]
    struct Interface<T> {
        vtable: *mut T,
    }

    impl<T> Interface<T> {
        #[inline]
        unsafe fn vtbl(&self) -> &T {
            unsafe { &*self.vtable }
        }
    }

    #[repr(C)]
    struct IUnknownV {
        _query_interface: usize,
        _add_ref: usize,
        release: unsafe extern "system" fn(this: *mut c_void) -> u32,
    }

    type IUnknown = Interface<IUnknownV>;

    #[inline]
    fn release_com(ptr: *mut c_void) {
        if !ptr.is_null() {
            unsafe {
                ((*ptr.cast::<IUnknown>()).vtbl().release)(ptr);
            }
        }
    }

    #[repr(C)]
    struct IShellItemV {
        base: IUnknownV,
        BindToHandler: usize,
        GetParent: usize,
        GetDisplayName: unsafe extern "system" fn(
            this: *mut c_void,
            sigdnname: SIGDN,
            ppszname: *mut PWSTR,
        ) -> HRESULT,
        GetAttributes: usize,
        Compare: usize,
    }

    #[repr(transparent)]
    struct IShellItem(*mut Interface<IShellItemV>);

    impl IShellItem {
        /// Obtiene la ruta física en disco del `IShellItem`.
        /// Intenta primero `SIGDN_FILESYSPATH` y, si falla, recurre a
        /// `SIGDN_DESKTOPABSOLUTEPARSING` validando que exista en disco.
        fn get_filesystem_path(&self) -> Result<PathBuf, String> {
            unsafe {
                let mut raw: PWSTR = null_mut();
                let hr_fs = ((*self.0).vtbl().GetDisplayName)(
                    self.0.cast(),
                    SIGDN_FILESYSPATH,
                    &mut raw,
                );
                if hr_fs >= 0 && !raw.is_null() {
                    let path = pwstr_to_pathbuf(raw);
                    if !path.as_os_str().is_empty() {
                        return Ok(path);
                    }
                }

                log::warn!(
                    "IShellItem::GetDisplayName(SIGDN_FILESYSPATH) falló (HRESULT=0x{:08X}); intentando SIGDN_DESKTOPABSOLUTEPARSING",
                    hr_fs as u32
                );

                let mut raw_parse: PWSTR = null_mut();
                let hr_parse = ((*self.0).vtbl().GetDisplayName)(
                    self.0.cast(),
                    SIGDN_DESKTOPABSOLUTEPARSING,
                    &mut raw_parse,
                );
                if hr_parse >= 0 && !raw_parse.is_null() {
                    let candidate = pwstr_to_pathbuf(raw_parse);
                    if parece_ruta_fisica_windows(&candidate) && candidate.exists() {
                        log::info!(
                            "Ruta recuperada vía SIGDN_DESKTOPABSOLUTEPARSING: '{}'",
                            candidate.display()
                        );
                        return Ok(candidate);
                    }
                    return Err(format!(
                        "La ubicación seleccionada ('{}') es una carpeta virtual sin ruta física en disco. Seleccione una carpeta real en su equipo o dentro de OneDrive.",
                        candidate.display()
                    ));
                }

                Err(format!(
                    "Windows no devolvió una ruta de archivo válida (HRESULT 0x{:08X} / 0x{:08X}).",
                    hr_fs as u32, hr_parse as u32
                ))
            }
        }
    }

    impl Drop for IShellItem {
        fn drop(&mut self) {
            release_com(self.0.cast());
        }
    }

    #[repr(C)]
    struct IShellItemArrayV {
        base: IUnknownV,
        BindToHandler: usize,
        GetPropertyStore: usize,
        GetPropertyDescriptionList: usize,
        GetAttributes: usize,
        GetCount: unsafe extern "system" fn(this: *mut c_void, pdwnumitems: *mut u32) -> HRESULT,
        GetItemAt: unsafe extern "system" fn(
            this: *mut c_void,
            dwindex: u32,
            ppsi: *mut IShellItem,
        ) -> HRESULT,
        EnumItems: usize,
    }

    #[repr(transparent)]
    struct IShellItemArray(*mut Interface<IShellItemArrayV>);

    impl IShellItemArray {
        fn get_count(&self) -> Result<u32, HRESULT> {
            let mut count = 0u32;
            let hr = unsafe { ((*self.0).vtbl().GetCount)(self.0.cast(), &mut count) };
            if hr >= 0 {
                Ok(count)
            } else {
                Err(hr)
            }
        }

        fn get_item_at(&self, index: u32) -> Result<IShellItem, HRESULT> {
            let mut item = MaybeUninit::<IShellItem>::uninit();
            let hr = unsafe { ((*self.0).vtbl().GetItemAt)(self.0.cast(), index, item.as_mut_ptr()) };
            if hr >= 0 {
                Ok(unsafe { item.assume_init() })
            } else {
                Err(hr)
            }
        }
    }

    impl Drop for IShellItemArray {
        fn drop(&mut self) {
            release_com(self.0.cast());
        }
    }

    #[repr(C)]
    struct IModalWindowV {
        base: IUnknownV,
        Show: unsafe extern "system" fn(this: *mut c_void, owner: HWND) -> HRESULT,
    }

    #[repr(C)]
    struct IFileDialogV {
        base: IModalWindowV,
        SetFileTypes: unsafe extern "system" fn(
            this: *mut c_void,
            cfiletypes: u32,
            rgfilterspec: *const COMDLG_FILTERSPEC,
        ) -> HRESULT,
        SetFileTypeIndex:
            unsafe extern "system" fn(this: *mut c_void, ifiletype: u32) -> HRESULT,
        GetFileTypeIndex: usize,
        Advise: usize,
        Unadvise: usize,
        SetOptions:
            unsafe extern "system" fn(this: *mut c_void, fos: FILEOPENDIALOGOPTIONS) -> HRESULT,
        GetOptions: unsafe extern "system" fn(
            this: *mut c_void,
            pfos: *mut FILEOPENDIALOGOPTIONS,
        ) -> HRESULT,
        SetDefaultFolder:
            unsafe extern "system" fn(this: *mut c_void, psi: *mut c_void) -> HRESULT,
        SetFolder: unsafe extern "system" fn(this: *mut c_void, psi: *mut c_void) -> HRESULT,
        GetFolder: usize,
        GetCurrentSelection: usize,
        SetFileName: unsafe extern "system" fn(this: *mut c_void, pszname: PCWSTR) -> HRESULT,
        GetFileName: usize,
        SetTitle: unsafe extern "system" fn(this: *mut c_void, psztitle: PCWSTR) -> HRESULT,
        SetOkButtonLabel: usize,
        SetFileNameLabel: usize,
        GetResult:
            unsafe extern "system" fn(this: *mut c_void, ppsi: *mut IShellItem) -> HRESULT,
        AddPlace:
            unsafe extern "system" fn(this: *mut c_void, psi: *mut c_void, fdap: FDAP) -> HRESULT,
        SetDefaultExtension: usize,
        Close: usize,
        SetClientGuid: usize,
        ClearClientData: usize,
        SetFilter: usize,
    }

    #[repr(C)]
    struct IFileOpenDialogV {
        base: IFileDialogV,
        GetResults:
            unsafe extern "system" fn(this: *mut c_void, ppenum: *mut IShellItemArray) -> HRESULT,
        GetSelectedItems: usize,
    }

    #[repr(transparent)]
    struct IFileOpenDialog(*mut Interface<IFileOpenDialogV>);

    impl IFileOpenDialog {
        fn create() -> Result<Self, HRESULT> {
            let mut ptr: *mut c_void = null_mut();
            let hr = unsafe {
                CoCreateInstance(
                    &FileOpenDialog,
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    &IID_IFILE_OPEN_DIALOG,
                    &mut ptr,
                )
            };
            if hr >= 0 && !ptr.is_null() {
                Ok(Self(ptr.cast()))
            } else {
                Err(hr)
            }
        }

        #[inline]
        unsafe fn fd_vtbl(&self) -> &IFileDialogV {
            unsafe { &(*self.0).vtbl().base }
        }

        fn get_options(&self) -> Result<FILEOPENDIALOGOPTIONS, HRESULT> {
            let mut opts: FILEOPENDIALOGOPTIONS = 0;
            let hr = unsafe { (self.fd_vtbl().GetOptions)(self.0.cast(), &mut opts) };
            if hr >= 0 {
                Ok(opts)
            } else {
                Err(hr)
            }
        }

        fn set_options(&self, opts: FILEOPENDIALOGOPTIONS) -> Result<(), HRESULT> {
            let hr = unsafe { (self.fd_vtbl().SetOptions)(self.0.cast(), opts) };
            if hr >= 0 {
                Ok(())
            } else {
                Err(hr)
            }
        }

        /// Combina las opciones actuales del diálogo con `extra` mediante OR
        /// para NUNCA borrar `FOS_FORCEFILESYSTEM` ni `FOS_PATHMUSTEXIST`.
        fn add_options(&self, extra: FILEOPENDIALOGOPTIONS) -> Result<(), HRESULT> {
            let actuales = self.get_options()?;
            let nuevas = actuales | extra;
            log::debug!(
                "IFileOpenDialog opciones: 0x{:08X} -> 0x{:08X}",
                actuales,
                nuevas
            );
            self.set_options(nuevas)
        }

        fn set_title(&self, titulo: &str) {
            let wide = str_to_wide(titulo);
            let hr = unsafe { (self.fd_vtbl().SetTitle)(self.0.cast(), wide.as_ptr()) };
            if hr < 0 {
                log::warn!("IFileOpenDialog::SetTitle falló (HRESULT=0x{:08X})", hr as u32);
            }
        }

        fn set_file_types(&self, filtros: &[(String, Vec<String>)]) {
            if filtros.is_empty() {
                return;
            }
            let wide_pairs: Vec<(Vec<u16>, Vec<u16>)> = filtros
                .iter()
                .map(|(nombre, exts)| {
                    (str_to_wide(nombre), str_to_wide(&formatear_patron_filtro(exts)))
                })
                .collect();
            let specs: Vec<COMDLG_FILTERSPEC> = wide_pairs
                .iter()
                .map(|(nombre_w, spec_w)| COMDLG_FILTERSPEC {
                    pszName: nombre_w.as_ptr(),
                    pszSpec: spec_w.as_ptr(),
                })
                .collect();
            unsafe {
                let hr = (self.fd_vtbl().SetFileTypes)(
                    self.0.cast(),
                    specs.len() as u32,
                    specs.as_ptr(),
                );
                if hr < 0 {
                    log::warn!(
                        "IFileOpenDialog::SetFileTypes falló (HRESULT=0x{:08X})",
                        hr as u32
                    );
                } else {
                    let _ = (self.fd_vtbl().SetFileTypeIndex)(self.0.cast(), 1);
                }
            }
        }

        /// Configura la carpeta inicial usando `SetDefaultFolder` y `SetFolder`.
        /// Si falla por cualquier motivo (p. ej. ruta protegida), loguea advertencia y continúa.
        fn try_set_initial_dir(&self, dir: &Path) {
            let limpia = strip_windows_verbatim_prefix(dir);
            let wide = os_to_wide(limpia.as_os_str());
            let mut item_ptr: *mut c_void = null_mut();
            let hr = unsafe {
                SHCreateItemFromParsingName(
                    wide.as_ptr(),
                    null_mut(),
                    &IID_ISHELL_ITEM,
                    &mut item_ptr,
                )
            };
            if hr < 0 || item_ptr.is_null() {
                log::warn!(
                    "SHCreateItemFromParsingName('{}') falló (HRESULT=0x{:08X}); continuando con carpeta predeterminada del sistema",
                    limpia.display(),
                    hr as u32
                );
                return;
            }
            let item = IShellItem(item_ptr.cast());
            unsafe {
                let hr_def = (self.fd_vtbl().SetDefaultFolder)(self.0.cast(), item.0.cast());
                if hr_def < 0 {
                    log::warn!(
                        "SetDefaultFolder('{}') falló (HRESULT=0x{:08X})",
                        limpia.display(),
                        hr_def as u32
                    );
                }
                let hr_set = (self.fd_vtbl().SetFolder)(self.0.cast(), item.0.cast());
                if hr_set < 0 {
                    log::warn!(
                        "SetFolder('{}') falló (HRESULT=0x{:08X})",
                        limpia.display(),
                        hr_set as u32
                    );
                }
            }
        }

        /// Muestra el diálogo modal con `owner` como ventana dueña (null = sin dueño).
        fn show(&self, owner: HWND) -> HRESULT {
            unsafe { (self.fd_vtbl().base.Show)(self.0.cast(), owner) }
        }

        fn get_result(&self) -> Result<IShellItem, HRESULT> {
            let mut item = MaybeUninit::<IShellItem>::uninit();
            let hr = unsafe { (self.fd_vtbl().GetResult)(self.0.cast(), item.as_mut_ptr()) };
            if hr >= 0 {
                Ok(unsafe { item.assume_init() })
            } else {
                Err(hr)
            }
        }

        fn get_results(&self) -> Result<IShellItemArray, HRESULT> {
            let mut arr = MaybeUninit::<IShellItemArray>::uninit();
            let hr = unsafe { ((*self.0).vtbl().GetResults)(self.0.cast(), arr.as_mut_ptr()) };
            if hr >= 0 {
                Ok(unsafe { arr.assume_init() })
            } else {
                Err(hr)
            }
        }
    }

    impl Drop for IFileOpenDialog {
        fn drop(&mut self) {
            release_com(self.0.cast());
        }
    }

    // ── Gestión segura de apartamento COM (STA / MTA) ───────────────────────

    struct ComGuard {
        activo: bool,
    }

    enum ComInit {
        Inicializado(ComGuard),
        RequiereHiloSta,
        Error(HRESULT),
    }

    impl ComGuard {
        fn init_sta() -> ComInit {
            let flags = (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32;
            let hr = unsafe { CoInitializeEx(null_mut(), flags) };
            if hr == S_OK || hr == S_FALSE {
                ComInit::Inicializado(Self { activo: true })
            } else if hr == RPC_E_CHANGED_MODE {
                ComInit::RequiereHiloSta
            } else {
                ComInit::Error(hr)
            }
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.activo {
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    /// Ejecuta `op` garantizando un apartamento COM STA válido.
    /// Si el hilo actual está en modo MTA (`RPC_E_CHANGED_MODE`), lanza un hilo STA dedicado.
    ///
    /// `op` recibe la ventana dueña del diálogo. En el hilo dedicado va sin dueña (0): `Show` le manda
    /// mensajes a la ventana dueña y su hilo está detenido en `join`, así que la app se quedaría trabada.
    fn ejecutar_en_sta<T, F>(op: F) -> DialogResult<T>
    where
        T: Send + 'static,
        F: FnOnce(isize) -> DialogResult<T> + Send + 'static,
    {
        match ComGuard::init_sta() {
            ComInit::Inicializado(_guard) => op(ventana_propietaria()),
            ComInit::RequiereHiloSta => {
                log::info!(
                    "Hilo actual en modo COM MTA (RPC_E_CHANGED_MODE); ejecutando diálogo Win32 en hilo STA dedicado"
                );
                let handle = std::thread::Builder::new()
                    .name("win32-file-dialog-sta".to_string())
                    .spawn(move || match ComGuard::init_sta() {
                        ComInit::Inicializado(_guard) => op(0),
                        ComInit::RequiereHiloSta => DialogResult::Error(
                            "No se pudo inicializar el hilo STA de Windows para el selector."
                                .to_string(),
                        ),
                        ComInit::Error(hr) => DialogResult::Error(format!(
                            "Error inicializando COM en hilo STA (HRESULT=0x{:08X}).",
                            hr as u32
                        )),
                    });
                match handle {
                    Ok(h) => match h.join() {
                        Ok(res) => res,
                        Err(_) => DialogResult::Error(
                            "El hilo del selector de archivos de Windows terminó inesperadamente."
                                .to_string(),
                        ),
                    },
                    Err(e) => DialogResult::Error(format!(
                        "No se pudo crear hilo STA para el selector de archivos: {}",
                        e
                    )),
                }
            }
            ComInit::Error(hr) => {
                log::error!("CoInitializeEx falló con HRESULT=0x{:08X}", hr as u32);
                DialogResult::Error(format!(
                    "No se pudo inicializar el entorno COM de Windows (HRESULT=0x{:08X}).",
                    hr as u32
                ))
            }
        }
    }

    /// Ventana dueña del diálogo: la ventana activa del hilo actual o, si no hay, la ventana en
    /// primer plano solo si pertenece a este proceso. Devuelve 0 (null) si no hay ninguna.
    fn ventana_propietaria() -> isize {
        unsafe {
            let activa = GetActiveWindow();
            if !activa.is_null() {
                return activa as isize;
            }
            let frontal = GetForegroundWindow();
            if frontal.is_null() {
                return 0;
            }
            let mut pid_ventana: u32 = 0;
            GetWindowThreadProcessId(frontal, &mut pid_ventana);
            if pid_ventana == GetCurrentProcessId() {
                frontal as isize
            } else {
                0
            }
        }
    }

    fn fallback_rfd_files(
        titulo: &str,
        filtros: &[(String, Vec<String>)],
        multiple: bool,
    ) -> DialogResult<Vec<PathBuf>> {
        let mut dlg = rfd::FileDialog::new().set_title(titulo);
        if let Some(dir) = directorio_inicial() {
            dlg = dlg.set_directory(dir);
        }
        for (nombre, exts) in filtros {
            let refs: Vec<&str> = exts.iter().map(String::as_str).collect();
            dlg = dlg.add_filter(nombre, &refs);
        }
        let elegidos = if multiple {
            dlg.pick_files()
        } else {
            dlg.pick_file().map(|p| vec![p])
        };
        match elegidos {
            Some(paths) => DialogResult::Seleccionado(
                paths
                    .into_iter()
                    .map(|p| strip_windows_verbatim_prefix(&p))
                    .collect(),
            ),
            None => DialogResult::Cancelado,
        }
    }

    fn fallback_rfd_folder(titulo: &str) -> DialogResult<PathBuf> {
        let mut dlg = rfd::FileDialog::new().set_title(titulo);
        if let Some(dir) = directorio_inicial() {
            dlg = dlg.set_directory(dir);
        }
        match dlg.pick_folder() {
            Some(path) => DialogResult::Seleccionado(strip_windows_verbatim_prefix(&path)),
            None => DialogResult::Cancelado,
        }
    }

    /// Flujo común a archivos y carpetas: crea el diálogo COM, aplica opciones, título, filtros
    /// y carpeta inicial, lo muestra con `owner` como ventana dueña y delega la lectura del
    /// resultado en `leer`. Si no se puede crear el diálogo COM se usa `fallback` (rfd).
    fn mostrar_dialogo<T>(
        tipo: &str,
        titulo: &str,
        opciones: FILEOPENDIALOGOPTIONS,
        filtros: &[(String, Vec<String>)],
        owner: isize,
        leer: impl FnOnce(&IFileOpenDialog) -> DialogResult<T>,
        fallback: impl FnOnce() -> DialogResult<T>,
    ) -> DialogResult<T> {
        let dialog = match IFileOpenDialog::create() {
            Ok(d) => d,
            Err(hr) => {
                log::warn!(
                    "CoCreateInstance(IFileOpenDialog) falló (HRESULT=0x{:08X}); usando fallback rfd",
                    hr as u32
                );
                return fallback();
            }
        };

        if let Err(hr) = dialog.add_options(opciones) {
            log::error!(
                "No se pudieron configurar las opciones de IFileOpenDialog ({tipo}) (HRESULT=0x{:08X})",
                hr as u32
            );
            return DialogResult::Error(format!(
                "Error configurando el selector de {tipo} de Windows (HRESULT=0x{:08X}).",
                hr as u32
            ));
        }

        dialog.set_title(titulo);
        dialog.set_file_types(filtros);
        if let Some(dir) = directorio_inicial() {
            dialog.try_set_initial_dir(&dir);
        }

        let hr_show = dialog.show(owner as HWND);
        if hr_show == HRESULT_ERROR_CANCELLED {
            return DialogResult::Cancelado;
        }
        if hr_show < 0 {
            log::error!(
                "IFileOpenDialog::Show ({tipo}) falló con HRESULT=0x{:08X}",
                hr_show as u32
            );
            return DialogResult::Error(format!(
                "No se pudo abrir el selector de {tipo} de Windows (HRESULT=0x{:08X}).",
                hr_show as u32
            ));
        }

        leer(&dialog)
    }

    /// Lee la selección de archivos (uno o varios) de un diálogo ya mostrado.
    fn leer_archivos(dialog: &IFileOpenDialog) -> DialogResult<Vec<PathBuf>> {
        let array = match dialog.get_results() {
            Ok(a) => a,
            Err(hr) => {
                log::error!(
                    "IFileOpenDialog::GetResults falló con HRESULT=0x{:08X}",
                    hr as u32
                );
                return DialogResult::Error(format!(
                    "No se pudieron leer los archivos seleccionados (HRESULT=0x{:08X}).",
                    hr as u32
                ));
            }
        };

        let count = match array.get_count() {
            Ok(c) => c,
            Err(hr) => {
                log::error!(
                    "IShellItemArray::GetCount falló con HRESULT=0x{:08X}",
                    hr as u32
                );
                return DialogResult::Error(format!(
                    "No se pudo contar la selección de archivos (HRESULT=0x{:08X}).",
                    hr as u32
                ));
            }
        };

        let mut rutas = Vec::with_capacity(count as usize);
        let mut primer_error: Option<String> = None;
        for i in 0..count {
            match array.get_item_at(i) {
                Ok(item) => match item.get_filesystem_path() {
                    Ok(p) => rutas.push(p),
                    Err(msg) => {
                        log::warn!("Elemento #{} omitido: {}", i, msg);
                        if primer_error.is_none() {
                            primer_error = Some(msg);
                        }
                    }
                },
                Err(hr) => {
                    let msg = format!(
                        "Error obteniendo el elemento #{} de la selección (HRESULT=0x{:08X}).",
                        i, hr as u32
                    );
                    log::warn!("{}", msg);
                    if primer_error.is_none() {
                        primer_error = Some(msg);
                    }
                }
            }
        }

        if rutas.is_empty() {
            if let Some(err) = primer_error {
                return DialogResult::Error(err);
            }
            return DialogResult::Cancelado;
        }
        DialogResult::Seleccionado(rutas)
    }

    /// Lee la carpeta elegida de un diálogo ya mostrado.
    fn leer_carpeta(dialog: &IFileOpenDialog) -> DialogResult<PathBuf> {
        let item = match dialog.get_result() {
            Ok(it) => it,
            Err(hr) => {
                log::error!(
                    "IFileOpenDialog::GetResult (carpeta) falló con HRESULT=0x{:08X}",
                    hr as u32
                );
                return DialogResult::Error(format!(
                    "No se pudo leer la carpeta seleccionada (HRESULT=0x{:08X}).",
                    hr as u32
                ));
            }
        };

        match item.get_filesystem_path() {
            Ok(path) => DialogResult::Seleccionado(path),
            Err(msg) => DialogResult::Error(msg),
        }
    }

    /// Selector de archivos; `multiple` activa `FOS_ALLOWMULTISELECT`.
    fn seleccion_archivos(
        titulo: &str,
        filtros: &[FiltroArchivo<'_>],
        multiple: bool,
    ) -> DialogResult<Vec<PathBuf>> {
        let titulo_owned = titulo.to_string();
        let filtros_owned: Vec<(String, Vec<String>)> = filtros
            .iter()
            .map(|f| {
                (
                    f.nombre.to_string(),
                    f.extensiones.iter().map(|e| (*e).to_string()).collect(),
                )
            })
            .collect();

        let mut opciones = FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_FILEMUSTEXIST;
        if multiple {
            opciones |= FOS_ALLOWMULTISELECT;
        }

        ejecutar_en_sta(move |owner| {
            mostrar_dialogo(
                "archivos",
                &titulo_owned,
                opciones,
                &filtros_owned,
                owner,
                leer_archivos,
                || fallback_rfd_files(&titulo_owned, &filtros_owned, multiple),
            )
        })
    }

    pub fn pick_files(titulo: &str, filtros: &[FiltroArchivo<'_>]) -> DialogResult<Vec<PathBuf>> {
        seleccion_archivos(titulo, filtros, true)
    }

    pub fn pick_file(titulo: &str, filtros: &[FiltroArchivo<'_>]) -> DialogResult<PathBuf> {
        match seleccion_archivos(titulo, filtros, false) {
            DialogResult::Seleccionado(rutas) => match rutas.into_iter().next() {
                Some(ruta) => DialogResult::Seleccionado(ruta),
                None => DialogResult::Cancelado,
            },
            DialogResult::Cancelado => DialogResult::Cancelado,
            DialogResult::Error(msg) => DialogResult::Error(msg),
        }
    }

    pub fn pick_folder(titulo: &str) -> DialogResult<PathBuf> {
        let titulo_owned = titulo.to_string();

        ejecutar_en_sta(move |owner| {
            mostrar_dialogo(
                "carpetas",
                &titulo_owned,
                FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_PICKFOLDERS,
                &[],
                owner,
                leer_carpeta,
                || fallback_rfd_folder(&titulo_owned),
            )
        })
    }
}

// ────────────────────────────────────────────────────────────────────────────
// Implementación Unix / macOS (`rfd` con directorio inicial `directorio_inicial()`)
// ────────────────────────────────────────────────────────────────────────────
#[cfg(not(target_os = "windows"))]
mod platform {
    use std::path::PathBuf;

    use super::{directorio_inicial, DialogResult, FiltroArchivo};
    use crate::paths::strip_windows_verbatim_prefix;

    /// Diálogo `rfd` con título, carpeta inicial y filtros comunes.
    fn dialogo_archivos(titulo: &str, filtros: &[FiltroArchivo<'_>]) -> rfd::FileDialog {
        let mut dlg = rfd::FileDialog::new().set_title(titulo);
        if let Some(dir) = directorio_inicial() {
            dlg = dlg.set_directory(dir);
        }
        for f in filtros {
            dlg = dlg.add_filter(f.nombre, f.extensiones);
        }
        dlg
    }

    pub fn pick_files(titulo: &str, filtros: &[FiltroArchivo<'_>]) -> DialogResult<Vec<PathBuf>> {
        match dialogo_archivos(titulo, filtros).pick_files() {
            Some(paths) => DialogResult::Seleccionado(
                paths
                    .into_iter()
                    .map(|p| strip_windows_verbatim_prefix(&p))
                    .collect(),
            ),
            None => DialogResult::Cancelado,
        }
    }

    pub fn pick_file(titulo: &str, filtros: &[FiltroArchivo<'_>]) -> DialogResult<PathBuf> {
        match dialogo_archivos(titulo, filtros).pick_file() {
            Some(path) => DialogResult::Seleccionado(strip_windows_verbatim_prefix(&path)),
            None => DialogResult::Cancelado,
        }
    }

    pub fn pick_folder(titulo: &str) -> DialogResult<PathBuf> {
        let mut dlg = rfd::FileDialog::new().set_title(titulo);
        if let Some(dir) = directorio_inicial() {
            dlg = dlg.set_directory(dir);
        }
        match dlg.pick_folder() {
            Some(path) => DialogResult::Seleccionado(strip_windows_verbatim_prefix(&path)),
            None => DialogResult::Cancelado,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatear_patron_filtro_arma_lista_windows() {
        assert_eq!(
            formatear_patron_filtro(&[
                "xml".to_string(),
                ".zip".to_string(),
                " RAR ".to_string(),
            ]),
            "*.xml;*.zip;*.RAR"
        );
        assert_eq!(formatear_patron_filtro(&[]), "*.*");
    }

    #[test]
    fn ultima_carpeta_se_recuerda_por_tipo_sin_mezclar_nominas_y_cedulas() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ruta_nominas = tmp.path().join(TipoCarpeta::Nominas.archivo_recordado());
        let ruta_cedulas = tmp.path().join(TipoCarpeta::Cedulas.archivo_recordado());
        assert_ne!(ruta_nominas, ruta_cedulas, "cada tipo tiene su propio archivo");

        let carpeta_nominas = tmp.path().join("nominas_junio");
        let carpeta_cedulas = tmp.path().join("cedulas_sua");
        guardar_ultima_carpeta_en(&ruta_nominas, &carpeta_nominas);
        guardar_ultima_carpeta_en(&ruta_cedulas, &carpeta_cedulas);

        assert_eq!(leer_ultima_carpeta_en(&ruta_nominas), Some(carpeta_nominas));
        assert_eq!(leer_ultima_carpeta_en(&ruta_cedulas), Some(carpeta_cedulas));
    }

    #[test]
    fn decidir_directorio_inicial_prefiere_ultima_luego_descargas_luego_documentos() {
        let ultima = Path::new(r"C:\Users\anaka\Downloads\Nominas_Marzo");
        let descargas = Path::new(r"C:\Users\anaka\Downloads");
        let documentos = Path::new(r"C:\Users\anaka\Documents");

        // 1. Última carpeta legible: gana aunque existan Descargas y Documentos.
        let elegida = decidir_directorio_inicial(
            Some(ultima),
            Some(descargas),
            Some(documentos),
            |p| p == ultima || p == descargas || p == documentos,
        );
        assert_eq!(elegida, Some(ultima.to_path_buf()));

        // 2. Última carpeta ilegible, Descargas legible: cae a Descargas (no Documentos).
        let elegida = decidir_directorio_inicial(
            Some(ultima),
            Some(descargas),
            Some(documentos),
            |p| p == descargas || p == documentos,
        );
        assert_eq!(elegida, Some(descargas.to_path_buf()));

        // 3. Sin carpeta recordada y Descargas legible: elige Descargas.
        let elegida = decidir_directorio_inicial(
            None,
            Some(descargas),
            Some(documentos),
            |p| p == descargas || p == documentos,
        );
        assert_eq!(elegida, Some(descargas.to_path_buf()));

        // 4. Última y Descargas ilegibles, Documentos legible: cae a Documentos.
        let elegida = decidir_directorio_inicial(
            Some(ultima),
            Some(descargas),
            Some(documentos),
            |p| p == documentos,
        );
        assert_eq!(elegida, Some(documentos.to_path_buf()));

        // 5. Sin Descargas, Documentos legible: elige Documentos.
        let elegida = decidir_directorio_inicial(None, None, Some(documentos), |p| p == documentos);
        assert_eq!(elegida, Some(documentos.to_path_buf()));

        // 6. Ningún candidato legible: devuelve None (no devuelve una ruta rota).
        let elegida = decidir_directorio_inicial(
            Some(ultima),
            Some(descargas),
            Some(documentos),
            |_| false,
        );
        assert_eq!(elegida, None);

        // 7. Todos None: devuelve None.
        assert_eq!(decidir_directorio_inicial(None, None, None, |_| true), None);
    }

    #[test]
    fn persistencia_ultima_carpeta_guarda_lee_y_normaliza() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let archivo = tmp.path().join("datos").join(ARCHIVO_ULTIMA_CARPETA);

        // Archivo inexistente -> None.
        assert_eq!(leer_ultima_carpeta_en(&archivo), None);

        // Guardar ruta con prefijo verbatim -> se normaliza y se lee limpia.
        guardar_ultima_carpeta_en(
            &archivo,
            Path::new(r"\\?\C:\Users\anaka\Downloads\Nominas"),
        );
        assert_eq!(
            leer_ultima_carpeta_en(&archivo),
            Some(PathBuf::from(r"C:\Users\anaka\Downloads\Nominas"))
        );

        // Archivo solo con espacios o saltos de línea -> None.
        fs::write(&archivo, "   \r\n\t ").unwrap();
        assert_eq!(leer_ultima_carpeta_en(&archivo), None);
    }

    #[test]
    fn parece_ruta_fisica_windows_filtra_namespaces_virtuales() {
        assert!(parece_ruta_fisica_windows(Path::new(
            r"C:\Users\anaka\OneDrive\Documentos"
        )));
        assert!(parece_ruta_fisica_windows(Path::new(
            r"\\servidor\nominas\2026"
        )));
        assert!(!parece_ruta_fisica_windows(Path::new(
            "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"
        )));
        assert!(!parece_ruta_fisica_windows(Path::new("shell:Personal")));
        assert!(!parece_ruta_fisica_windows(Path::new("")));
    }

    #[test]
    fn escanear_archivos_por_extension_recursivo_y_mayusculas() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let sub1 = tmp.path().join("enero").join("semana_1");
        let sub2 = tmp.path().join("febrero");
        fs::create_dir_all(&sub1).unwrap();
        fs::create_dir_all(&sub2).unwrap();

        let f_xml_mayus = sub1.join("NOMINA_01.XML");
        let f_zip = sub2.join("lote.zip");
        let f_rar_mix = tmp.path().join("respaldo.RaR");
        let f_ignorado = sub2.join("notas.txt");
        let f_sin_ext = sub1.join("README");

        fs::write(&f_xml_mayus, b"<cfdi/>").unwrap();
        fs::write(&f_zip, b"PK").unwrap();
        fs::write(&f_rar_mix, b"Rar!").unwrap();
        fs::write(&f_ignorado, b"ignorar").unwrap();
        fs::write(&f_sin_ext, b"ignorar").unwrap();

        let res = escanear_archivos_por_extension(tmp.path(), &["xml", "zip", "rar"]);
        assert_eq!(res.directorios_sin_acceso, 0);
        assert!(res.errores_muestra.is_empty());

        let mut esperados = vec![f_xml_mayus, f_zip, f_rar_mix];
        esperados.sort();
        assert_eq!(res.archivos, esperados);
    }

    #[test]
    fn escanear_archivos_maneja_archivo_directo_y_carpeta_inexistente() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let f_pdf = tmp.path().join("cedula.PDF");
        fs::write(&f_pdf, b"%PDF").unwrap();

        let res_archivo = escanear_archivos_por_extension(&f_pdf, &["pdf"]);
        assert_eq!(res_archivo.archivos, vec![f_pdf]);
        assert_eq!(res_archivo.directorios_sin_acceso, 0);

        let no_existe = tmp.path().join("carpeta_fantasma");
        let res_err = escanear_archivos_por_extension(&no_existe, &["xml"]);
        assert!(res_err.archivos.is_empty());
        assert_eq!(res_err.directorios_sin_acceso, 1);
        assert_eq!(res_err.errores_muestra.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn escanear_archivos_no_aborta_ante_directorio_sin_permisos_ni_ciclo_symlink() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let tmp = tempfile::tempdir().expect("tempdir");
        let dir_ok = tmp.path().join("visible");
        let dir_restringido = tmp.path().join("restringido");
        fs::create_dir_all(&dir_ok).unwrap();
        fs::create_dir_all(&dir_restringido).unwrap();

        let f_ok = dir_ok.join("nomina.xml");
        let f_oculto = dir_restringido.join("inaccesible.xml");
        fs::write(&f_ok, b"<cfdi/>").unwrap();
        fs::write(&f_oculto, b"<cfdi/>").unwrap();

        // Enlace simbólico circular que apunta a la raíz (no debe provocar bucle infinito)
        let _ = symlink(tmp.path(), dir_ok.join("ciclo_raiz"));

        // Quitar permisos de lectura/ejecución al subdirectorio restringido
        fs::set_permissions(&dir_restringido, fs::Permissions::from_mode(0o000)).unwrap();

        let res = escanear_archivos_por_extension(tmp.path(), &["xml"]);

        // Restaurar permisos antes de los asserts para que `tempdir` pueda limpiarse siempre
        let _ = fs::set_permissions(&dir_restringido, fs::Permissions::from_mode(0o755));

        assert!(
            res.archivos.contains(&f_ok),
            "Debe encontrar los archivos accesibles aunque otra subcarpeta esté restringida"
        );

        // Si el test corre como root (UID 0), Linux permite leer directorios 0o000;
        // solo exigimos error de permiso cuando corre como usuario normal.
        let es_root = fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| {
                s.lines()
                    .find(|l| l.starts_with("Uid:"))
                    .and_then(|l| l.split_whitespace().nth(1))
                    .map(|uid| uid == "0")
            })
            .unwrap_or(false);
        if !es_root {
            assert!(
                res.directorios_sin_acceso >= 1,
                "Debe contabilizar el subdirectorio sin permiso de acceso"
            );
            assert!(!res.errores_muestra.is_empty());
            assert!(!res.archivos.contains(&f_oculto));
        }
    }
}
