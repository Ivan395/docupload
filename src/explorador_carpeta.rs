//! Explorador de carpetas propio (igual en Windows y Linux) para la carga de nóminas.
//!
//! Sustituye al selector nativo `FOS_PICKFOLDERS` de Windows, que oculta los archivos
//! y confunde al usuario cuando entra a una carpeta llena de XML. Muestra subcarpetas,
//! archivos XML/ZIP/RAR y los PDF en gris ("no se carga"), accesos rápidos, campo para
//! pegar ruta y un conteo recursivo en segundo plano que nunca bloquea la interfaz.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use slint::{ComponentHandle, ModelRc, VecModel};

use crate::file_dialog::{escanear_archivos_por_extension, ResultadoEscaneo, TipoCarpeta};
use crate::paths::{is_readable_dir, strip_windows_verbatim_prefix};
use crate::{AppData, AppLogic, EntradaCarpeta, MainWindow};

/// Extensiones que el flujo de nóminas efectivamente carga y procesa.
pub const EXTENSIONES_CARGABLES: &[&str] = &["xml", "zip", "rar"];

/// Extensiones que el flujo de cédulas efectivamente carga y procesa.
pub const EXTENSIONES_CEDULAS: &[&str] = &["pdf", "zip", "rar"];

/// Extensiones que se cargan para cada flujo.
fn extensiones_de(tipo: TipoCarpeta) -> &'static [&'static str] {
    match tipo {
        TipoCarpeta::Nominas => EXTENSIONES_CARGABLES,
        TipoCarpeta::Cedulas => EXTENSIONES_CEDULAS,
    }
}

/// Texto del conteo en curso para cada flujo.
fn texto_contando(tipo: TipoCarpeta) -> &'static str {
    match tipo {
        TipoCarpeta::Nominas => "Contando archivos XML, ZIP y RAR en esta carpeta y sus subcarpetas...",
        TipoCarpeta::Cedulas => "Contando archivos PDF, ZIP y RAR en esta carpeta y sus subcarpetas...",
    }
}

/// Entrada visible en el listado del explorador (carpeta o archivo relevante).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntradaLista {
    pub nombre: String,
    pub ruta: PathBuf,
    pub es_carpeta: bool,
    pub cargable: bool,
    pub detalle: String,
}

impl EntradaLista {
    fn a_slint(&self) -> EntradaCarpeta {
        EntradaCarpeta {
            nombre: self.nombre.as_str().into(),
            ruta: self.ruta.to_string_lossy().as_ref().into(),
            es_carpeta: self.es_carpeta,
            cargable: self.cargable,
            detalle: self.detalle.as_str().into(),
        }
    }
}

/// Acceso rápido en la columna izquierda del explorador.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccesoRapido {
    pub nombre: String,
    pub ruta: PathBuf,
    pub detalle: String,
}

impl AccesoRapido {
    fn a_slint(&self) -> EntradaCarpeta {
        EntradaCarpeta {
            nombre: self.nombre.as_str().into(),
            ruta: self.ruta.to_string_lossy().as_ref().into(),
            es_carpeta: true,
            cargable: true,
            detalle: self.detalle.as_str().into(),
        }
    }
}

/// Resumen recursivo de archivos cargables dentro de una carpeta y sus subcarpetas.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConteoCarpeta {
    pub xml: usize,
    pub comprimidos: usize,
    pub pdf: usize,
    pub directorios_sin_acceso: usize,
    pub tipo: TipoCarpeta,
}

impl ConteoCarpeta {
    pub fn total_cargables(&self) -> usize {
        self.xml + self.comprimidos + self.pdf
    }

    pub fn texto_resumen(&self) -> String {
        let base = match self.tipo {
            TipoCarpeta::Nominas => format!(
                "{} XML, {} ZIP/RAR en esta carpeta y sus subcarpetas",
                self.xml, self.comprimidos
            ),
            TipoCarpeta::Cedulas => format!(
                "{} PDF, {} ZIP/RAR en esta carpeta y sus subcarpetas",
                self.pdf, self.comprimidos
            ),
        };
        if self.directorios_sin_acceso > 0 {
            format!(
                "{} ({} subcarpeta(s) sin acceso)",
                base, self.directorios_sin_acceso
            )
        } else {
            base
        }
    }

    pub fn motivo_deshabilitado(&self) -> String {
        let nombres = match self.tipo {
            TipoCarpeta::Nominas => "XML, ZIP ni RAR",
            TipoCarpeta::Cedulas => "PDF, ZIP ni RAR",
        };
        if self.total_cargables() > 0 {
            String::new()
        } else if self.directorios_sin_acceso > 0 {
            format!(
                "No se encontraron archivos {} y no se pudo acceder a {} subcarpeta(s) restringida(s).",
                nombres, self.directorios_sin_acceso
            )
        } else {
            format!("No hay archivos {} en esta carpeta ni en sus subcarpetas.", nombres)
        }
    }
}

/// Formatea el tamaño de archivo para la columna de detalle del explorador.
fn formato_tamano(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{} B", bytes)
    }
}

/// Ordena entradas: primero carpetas, luego archivos cargables (XML/ZIP/RAR) y al final
/// los no cargables (PDF); dentro de cada grupo, orden alfabético insensible a mayúsculas.
pub fn ordenar_entradas(entradas: &mut [EntradaLista]) {
    entradas.sort_by(|a, b| {
        b.es_carpeta
            .cmp(&a.es_carpeta)
            .then_with(|| b.cargable.cmp(&a.cargable))
            .then_with(|| a.nombre.to_lowercase().cmp(&b.nombre.to_lowercase()))
            .then_with(|| a.nombre.cmp(&b.nombre))
    });
}

/// Lista las subcarpetas directas y los archivos XML, ZIP, RAR y PDF de `dir`.
/// Los PDF aparecen marcados con `cargable = false` y la nota `"no se carga"` para que el
/// usuario distinga de inmediato una carpeta de cédulas de una carpeta de nóminas.
pub fn listar_carpeta(dir: &Path) -> Result<Vec<EntradaLista>, String> {
    listar_carpeta_tipo(dir, TipoCarpeta::Nominas)
}

/// Lista la carpeta mostrando como cargables las extensiones del flujo `tipo`.
pub fn listar_carpeta_tipo(dir: &Path, tipo: TipoCarpeta) -> Result<Vec<EntradaLista>, String> {
    let dir_limpia = strip_windows_verbatim_prefix(dir);
    if !dir_limpia.exists() {
        return Err(format!("La carpeta '{}' no existe.", dir_limpia.display()));
    }
    if !dir_limpia.is_dir() {
        return Err(format!(
            "'{}' es un archivo, no una carpeta.",
            dir_limpia.display()
        ));
    }

    let lector = fs::read_dir(&dir_limpia)
        .map_err(|e| format!("No se pudo abrir '{}': {}", dir_limpia.display(), e))?;

    let mut entradas = Vec::new();
    for item_res in lector {
        let entrada = match item_res {
            Ok(e) => e,
            Err(_) => continue,
        };
        let nombre = entrada.file_name().to_string_lossy().into_owned();
        if nombre.is_empty() {
            continue;
        }
        // En Unix ocultamos entradas que empiezan con punto para mantener limpia la vista.
        #[cfg(unix)]
        if nombre.starts_with('.') {
            continue;
        }

        let ruta = strip_windows_verbatim_prefix(&entrada.path());
        let ft = match entrada.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };

        let es_dir = if ft.is_dir() {
            true
        } else if ft.is_symlink() {
            fs::metadata(&ruta).map(|m| m.is_dir()).unwrap_or(false)
        } else {
            false
        };

        if es_dir {
            entradas.push(EntradaLista {
                nombre,
                ruta,
                es_carpeta: true,
                cargable: true,
                detalle: "Carpeta".to_string(),
            });
            continue;
        }

        let es_archivo = if ft.is_file() {
            true
        } else if ft.is_symlink() {
            fs::metadata(&ruta).map(|m| m.is_file()).unwrap_or(false)
        } else {
            false
        };
        if !es_archivo {
            continue;
        }

        let ext = ruta
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();

        let tam = entrada.metadata().map(|m| formato_tamano(m.len())).ok();
        let cargable_en_flujo = match (tipo, ext.as_str()) {
            (TipoCarpeta::Nominas, "xml" | "zip" | "rar") => true,
            (TipoCarpeta::Cedulas, "pdf" | "zip" | "rar") => true,
            _ => false,
        };
        if cargable_en_flujo {
            let etiqueta = ext.to_ascii_uppercase();
            let detalle = match tam {
                Some(t) => format!("{} · {}", etiqueta, t),
                None => etiqueta,
            };
            entradas.push(EntradaLista {
                nombre,
                ruta,
                es_carpeta: false,
                cargable: true,
                detalle,
            });
        } else if ext == "pdf" {
            // En nóminas los PDF se ven en gris: no se cargan.
            entradas.push(EntradaLista {
                nombre,
                ruta,
                es_carpeta: false,
                cargable: false,
                detalle: "PDF · no se carga".to_string(),
            });
        }
    }

    ordenar_entradas(&mut entradas);
    Ok(entradas)
}

/// Calcula el resumen de conteo a partir de un [`ResultadoEscaneo`] ya obtenido.
pub fn contar_desde_escaneo(escaneo: &ResultadoEscaneo) -> ConteoCarpeta {
    contar_desde_escaneo_tipo(escaneo, TipoCarpeta::Nominas)
}

/// Cuenta los archivos de un escaneo según el flujo `tipo`.
pub fn contar_desde_escaneo_tipo(escaneo: &ResultadoEscaneo, tipo: TipoCarpeta) -> ConteoCarpeta {
    let mut conteo = ConteoCarpeta {
        directorios_sin_acceso: escaneo.directorios_sin_acceso,
        tipo,
        ..Default::default()
    };
    for ruta in &escaneo.archivos {
        match ruta
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref()
        {
            Some("xml") => conteo.xml += 1,
            Some("pdf") => conteo.pdf += 1,
            Some("zip") | Some("rar") => conteo.comprimidos += 1,
            _ => {}
        }
    }
    conteo
}

/// Escanea recursivamente `dir` con [`escanear_archivos_por_extension`] y devuelve
/// tanto los archivos encontrados como su resumen de conteo.
pub fn escanear_y_contar_carpeta(dir: &Path) -> (ResultadoEscaneo, ConteoCarpeta) {
    escanear_y_contar_carpeta_tipo(dir, TipoCarpeta::Nominas)
}

/// Como [`escanear_y_contar_carpeta`], pero con las extensiones del flujo `tipo`.
pub fn escanear_y_contar_carpeta_tipo(dir: &Path, tipo: TipoCarpeta) -> (ResultadoEscaneo, ConteoCarpeta) {
    let escaneo = escanear_archivos_por_extension(dir, extensiones_de(tipo));
    let conteo = contar_desde_escaneo_tipo(&escaneo, tipo);
    (escaneo, conteo)
}

/// Normaliza y valida una ruta escrita o pegada por el usuario (elimina comillas de
/// "Copiar como ruta" en Windows y espacios sobrantes).
pub fn resolver_ruta_entrada(
    texto: &str,
    base_actual: Option<&Path>,
    es_legible: impl Fn(&Path) -> bool,
) -> Result<PathBuf, String> {
    let limpia = texto.trim().trim_matches('"').trim_matches('\'').trim();
    if limpia.is_empty() {
        return Err("Escribe o pega la ruta de una carpeta.".to_string());
    }
    let candidata = strip_windows_verbatim_prefix(Path::new(limpia));
    let resuelta = if candidata.is_relative() {
        match base_actual {
            Some(base) => base.join(&candidata),
            None => candidata,
        }
    } else {
        candidata
    };
    if !resuelta.exists() {
        return Err(format!("La ruta '{}' no existe.", resuelta.display()));
    }
    if resuelta.is_file() {
        return Err(format!(
            "'{}' es un archivo; pega la ruta de la carpeta que lo contiene.",
            resuelta.display()
        ));
    }
    if !es_legible(&resuelta) {
        return Err(format!(
            "No se puede leer la carpeta '{}' (sin permisos o no disponible).",
            resuelta.display()
        ));
    }
    Ok(resuelta)
}

/// Compara dos rutas para deduplicar accesos rápidos (insensible a mayúsculas en Windows).
fn misma_ruta(a: &Path, b: &Path) -> bool {
    a == b || (cfg!(target_os = "windows") && a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()))
}

/// Etiqueta corta para una unidad de Windows (p. ej. `C:\` -> `"Disco C:"`).
fn etiqueta_unidad(ruta: &Path) -> String {
    let s = ruta.to_string_lossy();
    let bytes = s.as_bytes();
    if bytes.len() <= 3
        && bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || bytes[2] == b'\\' || bytes[2] == b'/')
    {
        format!("Disco {}:", (bytes[0] as char).to_ascii_uppercase())
    } else {
        s.into_owned()
    }
}

/// Convierte la máscara de bits de `GetLogicalDrives` en rutas `A:\`..`Z:\`.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
fn unidades_desde_mascara(mascara: u32) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for i in 0..26u8 {
        if (mascara & (1u32 << i)) != 0 {
            let letra = (b'A' + i) as char;
            out.push(PathBuf::from(format!("{}:\\", letra)));
        }
    }
    out
}

/// Lista las unidades montadas en Windows sin sondear letras inexistentes.
#[cfg(target_os = "windows")]
fn unidades_windows() -> Vec<PathBuf> {
    let mascara = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
    if mascara != 0 {
        return unidades_desde_mascara(mascara);
    }
    // Respaldo si la API devolviera 0.
    ('C'..='Z')
        .map(|l| PathBuf::from(format!("{}:\\", l)))
        .filter(|p| is_readable_dir(p))
        .collect()
}

/// Arma la lista priorizada y deduplicada de accesos rápidos para el explorador.
/// Función pura parametrizada para poder probar Windows y Linux en cualquier plataforma.
pub fn construir_accesos_rapidos(
    ultima: Option<&Path>,
    descargas: Option<&Path>,
    escritorio: Option<&Path>,
    documentos: Option<&Path>,
    carpeta_personal: Option<&Path>,
    unidades: &[PathBuf],
    es_legible: impl Fn(&Path) -> bool,
) -> Vec<AccesoRapido> {
    let mut accesos: Vec<AccesoRapido> = Vec::new();

    let mut agregar = |nombre: String, ruta: &Path, detalle: String| {
        let limpia = strip_windows_verbatim_prefix(ruta);
        if limpia.as_os_str().is_empty() || !es_legible(&limpia) {
            return;
        }
        if accesos.iter().any(|a| misma_ruta(&a.ruta, &limpia)) {
            return;
        }
        accesos.push(AccesoRapido {
            nombre,
            ruta: limpia,
            detalle,
        });
    };

    if let Some(u) = ultima {
        let detalle = u
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| u.display().to_string());
        agregar("Última carpeta usada".to_string(), u, detalle);
    }
    if let Some(d) = descargas {
        agregar("Descargas".to_string(), d, String::new());
    }
    if let Some(e) = escritorio {
        agregar("Escritorio".to_string(), e, String::new());
    }
    if let Some(doc) = documentos {
        agregar("Documentos".to_string(), doc, String::new());
    }
    if let Some(home) = carpeta_personal {
        agregar("Carpeta personal".to_string(), home, String::new());
    }
    for unidad in unidades {
        agregar(
            etiqueta_unidad(unidad),
            unidad,
            unidad.display().to_string(),
        );
    }

    accesos
}

/// Accesos rápidos reales del sistema actual.
fn accesos_rapidos_sistema() -> Vec<AccesoRapido> {
    let ultima = crate::file_dialog::ultima_carpeta_recordada();
    let descargas = crate::file_dialog::downloads_dir();
    let escritorio = crate::file_dialog::desktop_dir();
    let documentos = crate::paths::documents_dir();

    #[cfg(target_os = "windows")]
    let personal: Option<PathBuf> = None;
    #[cfg(not(target_os = "windows"))]
    let personal: Option<PathBuf> = crate::file_dialog::home_dir();

    #[cfg(target_os = "windows")]
    let unidades: Vec<PathBuf> = unidades_windows();
    #[cfg(not(target_os = "windows"))]
    let unidades: Vec<PathBuf> = Vec::new();

    construir_accesos_rapidos(
        ultima.as_deref(),
        descargas.as_deref(),
        escritorio.as_deref(),
        documentos.as_deref(),
        personal.as_deref(),
        &unidades,
        is_readable_dir,
    )
}

// ────────────────────────────────────────────────────────────────────────────
// Estado y control del modal (no bloqueante, con conteo en hilo separado)
// ────────────────────────────────────────────────────────────────────────────

/// Número de solicitud monotónico para descartar conteos recursivos viejos al cambiar de carpeta.
static SOLICITUD_CONTEO: AtomicU64 = AtomicU64::new(0);

type ConfirmarCallback = Box<dyn FnOnce(&MainWindow, PathBuf, ResultadoEscaneo) + Send + 'static>;
type CancelarCallback = Box<dyn FnOnce(&MainWindow, Option<PathBuf>) + Send + 'static>;

#[derive(Default)]
struct EstadoExplorador {
    abierto: bool,
    /// Flujo para el que se abrió el explorador (nóminas o cédulas).
    tipo: TipoCarpeta,
    ruta_actual: Option<PathBuf>,
    /// Escaneo ya completado para `ruta_actual` y la solicitud vigente (evita reescanear al confirmar).
    escaneo_vigente: Option<(u64, PathBuf, ResultadoEscaneo)>,
    al_confirmar: Option<ConfirmarCallback>,
    al_cancelar: Option<CancelarCallback>,
}

static ESTADO: Mutex<EstadoExplorador> = Mutex::new(EstadoExplorador {
    abierto: false,
    tipo: TipoCarpeta::Nominas,
    ruta_actual: None,
    escaneo_vigente: None,
    al_confirmar: None,
    al_cancelar: None,
});

/// Navega el explorador a `dir`, actualiza la lista de inmediato y lanza el conteo recursivo
/// en un hilo separado con un número de solicitud nuevo.
fn navegar_a_carpeta(win: &MainWindow, dir: PathBuf) {
    let dir_limpia = strip_windows_verbatim_prefix(&dir);
    let tipo = ESTADO.lock().map(|st| st.tipo).unwrap_or_default();
    let entradas = match listar_carpeta_tipo(&dir_limpia, tipo) {
        Ok(e) => e,
        Err(msg) => {
            win.global::<AppData>().set_explorador_error(msg.into());
            return;
        }
    };

    let solicitud = SOLICITUD_CONTEO.fetch_add(1, Ordering::SeqCst) + 1;
    if let Ok(mut st) = ESTADO.lock() {
        st.ruta_actual = Some(dir_limpia.clone());
        st.escaneo_vigente = None;
    }

    let ruta_txt = dir_limpia.to_string_lossy().into_owned();
    let entradas_slint: Vec<EntradaCarpeta> = entradas.iter().map(EntradaLista::a_slint).collect();

    let d = win.global::<AppData>();
    d.set_explorador_error("".into());
    d.set_explorador_ruta_actual(ruta_txt.as_str().into());
    d.set_explorador_ruta_input(ruta_txt.as_str().into());
    d.set_explorador_puede_subir(dir_limpia.parent().is_some());
    d.set_explorador_entradas(ModelRc::new(VecModel::from(entradas_slint)));
    d.set_explorador_contando(true);
    d.set_explorador_total_cargables(0);
    d.set_explorador_resumen(texto_contando(tipo).into());
    d.set_explorador_motivo_deshabilitado("Esperando el conteo de archivos...".into());

    let ui_weak = win.as_weak();
    let ruta_hilo = dir_limpia;
    crate::proteccion::lanzar_hilo("explorador-conteo", move || {
        if SOLICITUD_CONTEO.load(Ordering::SeqCst) != solicitud {
            return;
        }
        let (escaneo, conteo) = escanear_y_contar_carpeta_tipo(&ruta_hilo, tipo);
        if SOLICITUD_CONTEO.load(Ordering::SeqCst) != solicitud {
            return;
        }

        if conteo.total_cargables() == 0 {
            log::info!(
                "Explorador de carpetas: sin XML/ZIP/RAR en '{}' ({} subcarpeta(s) sin acceso)",
                ruta_hilo.display(),
                conteo.directorios_sin_acceso
            );
        }

        // Guardar el escaneo solo si el modal sigue abierto en la misma solicitud.
        if let Ok(mut st) = ESTADO.lock() {
            if !st.abierto || SOLICITUD_CONTEO.load(Ordering::SeqCst) != solicitud {
                return;
            }
            st.escaneo_vigente = Some((solicitud, ruta_hilo.clone(), escaneo));
        }

        let total = conteo.total_cargables() as i32;
        let resumen = conteo.texto_resumen();
        let motivo = conteo.motivo_deshabilitado();
        let _ = slint::invoke_from_event_loop(move || {
            if SOLICITUD_CONTEO.load(Ordering::SeqCst) != solicitud {
                return;
            }
            let abierto = ESTADO.lock().map(|s| s.abierto).unwrap_or(false);
            if !abierto {
                return;
            }
            if let Some(ui) = ui_weak.upgrade() {
                let d = ui.global::<AppData>();
                d.set_explorador_contando(false);
                d.set_explorador_total_cargables(total);
                d.set_explorador_resumen(resumen.into());
                d.set_explorador_motivo_deshabilitado(motivo.into());
            }
        });
    });
}

/// Abre el modal del explorador de carpetas de forma no bloqueante.
/// Al confirmar o cancelar se invoca el callback correspondiente en el hilo de la interfaz.
pub fn abrir_explorador_carpeta(
    win: &MainWindow,
    titulo: &str,
    tipo: TipoCarpeta,
    al_confirmar: impl FnOnce(&MainWindow, PathBuf, ResultadoEscaneo) + Send + 'static,
    al_cancelar: impl FnOnce(&MainWindow, Option<PathBuf>) + Send + 'static,
) {
    let accesos = accesos_rapidos_sistema();
    let inicio = crate::file_dialog::directorio_inicial_por_tipo(tipo)
        .or_else(crate::file_dialog::home_dir)
        .or_else(|| accesos.first().map(|a| a.ruta.clone()))
        .or_else(|| std::env::current_dir().ok());

    SOLICITUD_CONTEO.fetch_add(1, Ordering::SeqCst);
    if let Ok(mut st) = ESTADO.lock() {
        st.abierto = true;
        st.tipo = tipo;
        st.ruta_actual = inicio.clone();
        st.escaneo_vigente = None;
        st.al_confirmar = Some(Box::new(al_confirmar));
        st.al_cancelar = Some(Box::new(al_cancelar));
    }

    let accesos_slint: Vec<EntradaCarpeta> = accesos.iter().map(AccesoRapido::a_slint).collect();
    let d = win.global::<AppData>();
    d.set_explorador_titulo(titulo.into());
    d.set_explorador_ayuda(
        match tipo {
            TipoCarpeta::Nominas => {
                "Navega hasta la carpeta con tus nóminas. Se cargarán todos los XML, ZIP y RAR de la carpeta actual y sus subcarpetas."
            }
            TipoCarpeta::Cedulas => {
                "Navega hasta la carpeta con tus cédulas. Se cargarán todos los PDF, ZIP y RAR de la carpeta actual y sus subcarpetas."
            }
        }
        .into(),
    );
    d.set_explorador_accesos(ModelRc::new(VecModel::from(accesos_slint)));
    d.set_explorador_error("".into());
    d.set_show_explorador_carpeta(true);

    match inicio {
        Some(dir) => navegar_a_carpeta(win, dir),
        None => {
            d.set_explorador_ruta_actual("".into());
            d.set_explorador_ruta_input("".into());
            d.set_explorador_puede_subir(false);
            d.set_explorador_entradas(ModelRc::new(VecModel::from(Vec::<EntradaCarpeta>::new())));
            d.set_explorador_contando(false);
            d.set_explorador_total_cargables(0);
            d.set_explorador_resumen(ConteoCarpeta { tipo, ..Default::default() }.texto_resumen().into());
            d.set_explorador_motivo_deshabilitado(
                "No se detectó una carpeta inicial accesible. Pega una ruta en el campo superior."
                    .into(),
            );
            d.set_explorador_error(
                "No se pudo abrir ninguna carpeta predeterminada. Pega la ruta de tu carpeta."
                    .into(),
            );
        }
    }
}

/// Conecta los callbacks de `AppLogic` del explorador de carpetas.
pub fn wire_callbacks(main_window: &MainWindow) {
    let app_logic = main_window.global::<AppLogic>();

    // Navegar a una carpeta (desde acceso rápido, subcarpeta o campo de ruta pegada)
    let w = main_window.as_weak();
    app_logic.on_explorador_ir_a(move |ruta_texto| {
        let Some(win) = w.upgrade() else { return };
        let base = ESTADO.lock().ok().and_then(|st| st.ruta_actual.clone());
        match resolver_ruta_entrada(ruta_texto.as_str(), base.as_deref(), is_readable_dir) {
            Ok(destino) => navegar_a_carpeta(&win, destino),
            Err(msg) => {
                win.global::<AppData>().set_explorador_error(msg.into());
            }
        }
    });

    // Subir a la carpeta padre
    let w = main_window.as_weak();
    app_logic.on_explorador_subir(move || {
        let Some(win) = w.upgrade() else { return };
        let padre = ESTADO
            .lock()
            .ok()
            .and_then(|st| st.ruta_actual.as_ref().and_then(|p| p.parent().map(Path::to_path_buf)));
        if let Some(dir_padre) = padre {
            navegar_a_carpeta(&win, dir_padre);
        }
    });

    // Confirmar carpeta actual
    let w = main_window.as_weak();
    app_logic.on_explorador_confirmar(move || {
        let Some(win) = w.upgrade() else { return };
        let solicitud_actual = SOLICITUD_CONTEO.fetch_add(1, Ordering::SeqCst);

        let (ruta_opt, escaneo_cache, cb_opt, tipo) = match ESTADO.lock() {
            Ok(mut st) => {
                if !st.abierto {
                    return;
                }
                st.abierto = false;
                st.al_cancelar = None;
                let tipo = st.tipo;
                let ruta = st.ruta_actual.take();
                let esc = st.escaneo_vigente.take().and_then(|(seq, p, res)| {
                    if seq == solicitud_actual && ruta.as_deref() == Some(p.as_path()) {
                        Some(res)
                    } else {
                        None
                    }
                });
                let cb = st.al_confirmar.take();
                (ruta, esc, cb, tipo)
            }
            Err(_) => return,
        };

        win.global::<AppData>().set_show_explorador_carpeta(false);

        let Some(ruta) = ruta_opt else { return };
        let escaneo = escaneo_cache
            .unwrap_or_else(|| escanear_archivos_por_extension(&ruta, extensiones_de(tipo)));
        if !escaneo.archivos.is_empty() {
            crate::file_dialog::recordar_carpeta_por_tipo(tipo, &ruta);
        }
        if let Some(cb) = cb_opt {
            cb(&win, ruta, escaneo);
        }
    });

    // Cancelar selección
    let w = main_window.as_weak();
    app_logic.on_explorador_cancelar(move || {
        let Some(win) = w.upgrade() else { return };
        SOLICITUD_CONTEO.fetch_add(1, Ordering::SeqCst);

        let (ruta_opt, cb_opt) = match ESTADO.lock() {
            Ok(mut st) => {
                if !st.abierto {
                    return;
                }
                st.abierto = false;
                st.escaneo_vigente = None;
                st.al_confirmar = None;
                (st.ruta_actual.take(), st.al_cancelar.take())
            }
            Err(_) => return,
        };

        win.global::<AppData>().set_show_explorador_carpeta(false);

        if let Some(cb) = cb_opt {
            cb(&win, ruta_opt);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listar_carpeta_muestra_subcarpetas_xml_zip_rar_y_pdf_no_cargable() {
        let tmp = tempfile::tempdir().expect("tempdir");
        fs::create_dir(tmp.path().join("Zeta")).unwrap();
        fs::create_dir(tmp.path().join("alfa")).unwrap();
        fs::write(tmp.path().join("nomina_b.XML"), b"<cfdi/>").unwrap();
        fs::write(tmp.path().join("lote.zip"), b"PK").unwrap();
        fs::write(tmp.path().join("respaldo.RaR"), b"Rar!").unwrap();
        fs::write(tmp.path().join("cedula.pdf"), b"%PDF").unwrap();
        fs::write(tmp.path().join("notas.txt"), b"ignorar").unwrap();

        let entradas = listar_carpeta(tmp.path()).expect("listado");
        let nombres: Vec<&str> = entradas.iter().map(|e| e.nombre.as_str()).collect();
        // Orden: carpetas (alfa, Zeta), luego cargables (lote.zip, nomina_b.XML, respaldo.RaR), luego PDF
        assert_eq!(
            nombres,
            vec!["alfa", "Zeta", "lote.zip", "nomina_b.XML", "respaldo.RaR", "cedula.pdf"]
        );

        assert!(entradas[0].es_carpeta && entradas[0].cargable);
        assert!(entradas[1].es_carpeta && entradas[1].cargable);
        assert!(!entradas[2].es_carpeta && entradas[2].cargable);
        assert!(entradas[2].detalle.starts_with("ZIP"));
        assert!(!entradas[3].es_carpeta && entradas[3].cargable);
        assert!(entradas[3].detalle.starts_with("XML"));
        assert!(!entradas[4].es_carpeta && entradas[4].cargable);
        assert!(entradas[4].detalle.starts_with("RAR"));

        let pdf = &entradas[5];
        assert!(!pdf.es_carpeta);
        assert!(!pdf.cargable);
        assert!(pdf.detalle.contains("no se carga"));
    }

    #[test]
    fn listar_carpeta_rechaza_inexistente_y_archivo() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let archivo = tmp.path().join("solo.xml");
        fs::write(&archivo, b"<cfdi/>").unwrap();

        assert!(listar_carpeta(&tmp.path().join("no_existe")).is_err());
        assert!(listar_carpeta(&archivo).is_err());
    }

    #[test]
    fn escanear_y_contar_carpeta_cuenta_xml_y_comprimidos_recursivamente() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let sub = tmp.path().join("2026").join("marzo");
        fs::create_dir_all(&sub).unwrap();

        fs::write(tmp.path().join("a.xml"), b"<cfdi/>").unwrap();
        fs::write(sub.join("B.XML"), b"<cfdi/>").unwrap();
        fs::write(sub.join("paquete.zip"), b"PK").unwrap();
        fs::write(sub.join("antiguo.RAR"), b"Rar!").unwrap();
        fs::write(sub.join("cedula.pdf"), b"%PDF").unwrap();

        let (escaneo, conteo) = escanear_y_contar_carpeta(tmp.path());
        assert_eq!(escaneo.archivos.len(), 4);
        assert_eq!(conteo.xml, 2);
        assert_eq!(conteo.comprimidos, 2);
        assert_eq!(conteo.total_cargables(), 4);
        assert_eq!(
            conteo.texto_resumen(),
            "2 XML, 2 ZIP/RAR en esta carpeta y sus subcarpetas"
        );
        assert!(conteo.motivo_deshabilitado().is_empty());
    }

    #[test]
    fn conteo_vacio_explica_motivo_para_deshabilitar_boton() {
        let tmp = tempfile::tempdir().expect("tempdir");
        fs::write(tmp.path().join("solo_cedula.pdf"), b"%PDF").unwrap();

        let (escaneo, conteo) = escanear_y_contar_carpeta(tmp.path());
        assert!(escaneo.archivos.is_empty());
        assert_eq!(conteo.total_cargables(), 0);
        assert_eq!(
            conteo.texto_resumen(),
            "0 XML, 0 ZIP/RAR en esta carpeta y sus subcarpetas"
        );
        assert!(!conteo.motivo_deshabilitado().is_empty());
    }

    #[test]
    fn resolver_ruta_entrada_acepta_comillas_y_rechaza_archivos_o_inexistentes() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let sub = tmp.path().join("nominas");
        fs::create_dir_all(&sub).unwrap();
        let archivo = sub.join("uno.xml");
        fs::write(&archivo, b"<cfdi/>").unwrap();

        // Ruta pegada con comillas estilo "Copiar como ruta" de Windows
        let con_comillas = format!("  \"{}\"  ", sub.display());
        let ok = resolver_ruta_entrada(&con_comillas, None, is_readable_dir).expect("valida");
        assert_eq!(ok, sub);

        // Ruta relativa contra base_actual
        let rel = resolver_ruta_entrada("nominas", Some(tmp.path()), is_readable_dir).expect("rel");
        assert_eq!(rel, sub);

        // Vacía, inexistente y archivo -> error descriptivo
        assert!(resolver_ruta_entrada("   ", None, is_readable_dir).is_err());
        assert!(resolver_ruta_entrada(&tmp.path().join("fantasma").to_string_lossy(), None, is_readable_dir).is_err());
        assert!(resolver_ruta_entrada(&archivo.to_string_lossy(), None, is_readable_dir).is_err());
    }

    #[test]
    fn construir_accesos_rapidos_ordena_filtra_ilegibles_y_deduplica() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ultima = tmp.path().join("Nominas_Feb");
        let descargas = tmp.path().join("Descargas");
        let escritorio = tmp.path().join("Escritorio");
        let documentos = tmp.path().join("Documentos");
        let personal = tmp.path().join("Home");
        let unidad_c = tmp.path().join("DiscoC");
        let inexistente = tmp.path().join("NoExiste");

        for d in [&ultima, &descargas, &documentos, &personal, &unidad_c] {
            fs::create_dir_all(d).unwrap();
        }
        // escritorio NO se crea -> debe omitirse; ultima duplicada con descargas en otro caso.
        let accesos = construir_accesos_rapidos(
            Some(&ultima),
            Some(&descargas),
            Some(&escritorio),
            Some(&documentos),
            Some(&personal),
            &[unidad_c.clone(), inexistente],
            is_readable_dir,
        );

        let nombres: Vec<&str> = accesos.iter().map(|a| a.nombre.as_str()).collect();
        assert_eq!(
            nombres,
            vec![
                "Última carpeta usada",
                "Descargas",
                "Documentos",
                "Carpeta personal",
                unidad_c.to_string_lossy().as_ref(),
            ]
        );
        assert_eq!(accesos[0].detalle, "Nominas_Feb");

        // Si última usada es la misma carpeta que Descargas, no se duplica la entrada.
        let sin_dup = construir_accesos_rapidos(
            Some(&descargas),
            Some(&descargas),
            None,
            Some(&documentos),
            None,
            &[],
            is_readable_dir,
        );
        assert_eq!(sin_dup.len(), 2);
        assert_eq!(sin_dup[0].nombre, "Última carpeta usada");
        assert_eq!(sin_dup[1].nombre, "Documentos");
    }

    /// Carpeta de prueba con archivos de nóminas y de cédulas mezclados (nombres genéricos).
    fn carpeta_mixta() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().expect("tempdir");
        fs::create_dir(tmp.path().join("sub")).unwrap();
        fs::write(tmp.path().join("cedula_marzo.pdf"), b"%PDF").unwrap();
        fs::write(tmp.path().join("sub").join("cedula_abril.PDF"), b"%PDF").unwrap();
        fs::write(tmp.path().join("lote.zip"), b"PK").unwrap();
        fs::write(tmp.path().join("nomina.xml"), b"<cfdi/>").unwrap();
        tmp
    }

    #[test]
    fn carpeta_de_cedulas_cuenta_pdf_y_zip_no_xml() {
        let tmp = carpeta_mixta();
        let (_, conteo) = escanear_y_contar_carpeta_tipo(tmp.path(), TipoCarpeta::Cedulas);
        assert_eq!(conteo.pdf, 2, "PDF de la carpeta y de subcarpetas");
        assert_eq!(conteo.comprimidos, 1);
        assert_eq!(conteo.xml, 0, "los XML no son cédulas");
        assert_eq!(conteo.total_cargables(), 3);
        assert_eq!(conteo.texto_resumen(), "2 PDF, 1 ZIP/RAR en esta carpeta y sus subcarpetas");
        assert!(conteo.motivo_deshabilitado().is_empty());
    }

    #[test]
    fn carpeta_de_nominas_sigue_contando_xml_y_no_pdf() {
        let tmp = carpeta_mixta();
        let (_, conteo) = escanear_y_contar_carpeta(tmp.path());
        assert_eq!(conteo.xml, 1);
        assert_eq!(conteo.pdf, 0, "en nóminas los PDF no se cargan");
        assert_eq!(conteo.comprimidos, 1);
        assert_eq!(conteo.texto_resumen(), "1 XML, 1 ZIP/RAR en esta carpeta y sus subcarpetas");
    }

    #[test]
    fn listado_de_cedulas_marca_pdf_cargable_y_oculta_xml() {
        let tmp = carpeta_mixta();
        let entradas = listar_carpeta_tipo(tmp.path(), TipoCarpeta::Cedulas).expect("listado");
        let pdf = entradas.iter().find(|e| e.nombre == "cedula_marzo.pdf").expect("pdf listado");
        assert!(pdf.cargable, "en cédulas el PDF sí se carga");
        assert!(entradas.iter().all(|e| e.nombre != "nomina.xml"), "el XML no aparece en cédulas");
    }

    #[test]
    fn motivo_y_resumen_vacio_nombran_los_archivos_de_cada_flujo() {
        let vacio_nominas = ConteoCarpeta { tipo: TipoCarpeta::Nominas, ..Default::default() };
        let vacio_cedulas = ConteoCarpeta { tipo: TipoCarpeta::Cedulas, ..Default::default() };
        assert!(vacio_nominas.motivo_deshabilitado().contains("XML"));
        assert!(vacio_cedulas.motivo_deshabilitado().contains("PDF"));
        assert_eq!(vacio_cedulas.texto_resumen(), "0 PDF, 0 ZIP/RAR en esta carpeta y sus subcarpetas");
    }

    #[test]
    fn unidades_desde_mascara_y_etiqueta_unidad_funcionan() {
        // Bits 2 (C) y 3 (D) encendidos
        let unidades = unidades_desde_mascara((1 << 2) | (1 << 3));
        assert_eq!(unidades, vec![PathBuf::from(r"C:\"), PathBuf::from(r"D:\")]);
        assert_eq!(etiqueta_unidad(Path::new(r"c:\")), "Disco C:");
        assert_eq!(etiqueta_unidad(Path::new(r"D:\")), "Disco D:");
    }
}
