use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

use slint::{ComponentHandle, ModelRc, VecModel};

use crate::db::nominas_reporte::{
    fetch_all_nominas_for_stats, fetch_dias_cedula_registro_patronal, month_name_es,
    periodo_revisado, summarize_nominas,
};
use crate::db::DbPool;
use crate::nominas_resumen::{resumir, Periodo, ResumenCargaNominas, Totales};
use crate::nominas_view_logic::{fmt_dias, fmt_fecha, fmt_money, NominasSessionState};
use crate::rustfs::{sanitize_path_component, sanitize_relative_path};
use crate::show_toast_message;
use crate::{
    AppData, AppLogic, FileItemData, FilaResumen, MainWindow, NominaRow, TarjetaResumenNomina,
};

/// Contexto con el que se cargan nóminas: a qué registro patronal (y, si aplica, a qué revisión)
/// se guardan. Se fija al abrir la vista de carga y es la única fuente de cliente, RP y ruta RustFS.
#[derive(Clone, Debug, PartialEq)]
pub struct ContextoCargaNominas {
    pub id_registro_patronal: Uuid,
    pub id_revision: Option<Uuid>,
    pub cliente_nombre: String,
    pub cliente_rfc: String,
    pub rp_registro: String,
    /// Nombre de la revisión o "GENERAL" si la carga es a nivel registro patronal (ruta RustFS, igual que cédulas)
    pub revision_nombre: String,
}

/// Estado de la vista de carga de nóminas.
///
/// Réplica de la máquina de estados de la vista de cédulas:
///   0 = en blanco (solo interfaz de carga)
///   1 = archivos seleccionados, pendientes de procesar
///   2 = procesados y guardados en la base de datos
pub struct NominasUploadSessionState {
    /// Archivos seleccionados en esta sesión, pendientes de procesar.
    pub staged_paths: Vec<PathBuf>,
    /// Archivos ya procesados y guardados.
    pub saved_count: usize,
    pub current_page: usize,
    pub page_size: usize,
    pub search_query: String,
    /// Registro patronal (y revisión, si aplica) al que se guardan las nóminas cargadas.
    pub contexto: Option<ContextoCargaNominas>,
}

impl Default for NominasUploadSessionState {
    fn default() -> Self {
        Self {
            staged_paths: Vec::new(),
            saved_count: 0,
            current_page: 0,
            page_size: 100,
            search_query: String::new(),
            contexto: None,
        }
    }
}

/// Formatea un tamaño de archivo en unidades legibles.
pub fn format_filesize(bytes: u64) -> String {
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

/// Determina si una extensión corresponde a un archivo comprimido.
fn is_archive_extension(ext: &str) -> bool {
    matches!(ext, "zip" | "rar")
}

/// Construye el modelo de un archivo seleccionado para la tabla de la vista.
fn build_file_item(id: usize, path: &PathBuf, rustfs_path: Option<String>) -> Option<FileItemData> {
    let metadata = std::fs::metadata(path).ok()?;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    let filename = path
        .file_name()
        .and_then(|f| f.to_str())
        .unwrap_or("")
        .to_string();

    Some(FileItemData {
        id: id as i32,
        filename: filename.into(),
        filesize: format_filesize(metadata.len()).into(),
        extension: ext.clone().into(),
        is_archive: is_archive_extension(&ext),
        rustfs_path: rustfs_path.unwrap_or_default().into(),
    })
}

/// Añade rutas seleccionadas a la sesión (normalizadas sin prefijo `\\?\`) y deduplica en O(1).
fn add_files_to_session(
    session: &Arc<Mutex<NominasUploadSessionState>>,
    paths: Vec<PathBuf>,
) {
    if let Ok(mut st) = session.lock() {
        // Conjunto de rutas existentes para deduplicar en O(1) por archivo
        let mut existentes: std::collections::HashSet<PathBuf> = st.staged_paths.iter().cloned().collect();
        for p in paths {
            let norm = crate::paths::strip_windows_verbatim_prefix(&p);
            if existentes.insert(norm.clone()) {
                st.staged_paths.push(norm);
            }
        }
    }
}

/// Construye el contexto desde la selección actual de AppData. None si no hay registro patronal válido.
fn contexto_desde_app(d: &AppData, con_revision: bool) -> Option<ContextoCargaNominas> {
    let id_rp = Uuid::parse_str(d.get_selected_rp_id().as_ref()).ok()?;
    Some(contexto_para_rp(d, id_rp, con_revision))
}

/// Contexto para un registro patronal concreto. Con revisión toma la revisión seleccionada
/// (si no es un UUID válido, la carga queda a nivel registro patronal).
fn contexto_para_rp(d: &AppData, id_registro_patronal: Uuid, con_revision: bool) -> ContextoCargaNominas {
    let (id_revision, revision_nombre) = if con_revision {
        match Uuid::parse_str(d.get_selected_revision_id().as_ref()) {
            Ok(rev) => {
                let nombre = d.get_selected_revision_nombre().to_string();
                let nombre = if nombre.trim().is_empty() { "GENERAL".to_string() } else { nombre };
                (Some(rev), nombre)
            }
            Err(_) => (None, "GENERAL".to_string()),
        }
    } else {
        (None, "GENERAL".to_string())
    };
    ContextoCargaNominas {
        id_registro_patronal,
        id_revision,
        cliente_nombre: d.get_selected_cliente_nombre().to_string(),
        cliente_rfc: d.get_selected_cliente_rfc().to_string(),
        rp_registro: d.get_selected_rp_registro().to_string(),
        revision_nombre,
    }
}

/// Texto que muestra la vista de carga para un contexto.
fn texto_contexto(ctx: &ContextoCargaNominas) -> String {
    match ctx.id_revision {
        Some(_) => format!("Registro Patronal {} · Revisión {}", ctx.rp_registro, ctx.revision_nombre),
        None => format!("Registro Patronal {} · todas sus revisiones", ctx.rp_registro),
    }
}

/// Guarda el nuevo contexto en la sesión. Si cambia, descarta archivos pendientes,
/// el conteo guardado, la página y el filtro de búsqueda. Devuelve true si el contexto cambió.
fn aplicar_contexto(session: &mut NominasUploadSessionState, nuevo: Option<ContextoCargaNominas>) -> bool {
    let cambio = session.contexto != nuevo;
    if cambio {
        session.staged_paths.clear();
        session.saved_count = 0;
        session.current_page = 0;
        session.search_query.clear();
        session.contexto = nuevo;
    }
    cambio
}

/// Fija el contexto y actualiza el texto que muestra la vista de carga.
fn fijar_contexto(d: &AppData, session: &mut NominasUploadSessionState, nuevo: Option<ContextoCargaNominas>) {
    if aplicar_contexto(session, nuevo) {
        d.set_nominas_view_detalle_search("".into());
    }
    let texto = session.contexto.as_ref().map(texto_contexto).unwrap_or_default();
    d.set_nominas_upload_contexto(texto.into());
}

const FILTROS_NOMINAS: &[crate::file_dialog::FiltroArchivo<'_>] = &[
    crate::file_dialog::FiltroArchivo {
        nombre: "Nóminas y Archivos Comprimidos",
        extensiones: &["xml", "zip", "rar"],
    },
    crate::file_dialog::FiltroArchivo {
        nombre: "Archivos XML",
        extensiones: &["xml"],
    },
    crate::file_dialog::FiltroArchivo {
        nombre: "Comprimidos ZIP / RAR",
        extensiones: &["zip", "rar"],
    },
];

/// Diálogo de selección de archivos de nóminas (XML, ZIP o RAR). None si cancela o hay error.
fn pick_nominas_files(win: &MainWindow) -> Option<Vec<PathBuf>> {
    crate::app_logger::log_ui_event(
        "Carga Nóminas",
        "Selector de Archivos",
        "Abrir Diálogo Nóminas",
        "Mostrando selector de archivos (XML, ZIP, RAR)",
    );
    match crate::file_dialog::pick_files("Seleccionar Nóminas (XML, ZIP o RAR)", FILTROS_NOMINAS) {
        crate::file_dialog::DialogResult::Seleccionado(paths) => {
            log::info!("Carga Nóminas: {} archivo(s) seleccionado(s)", paths.len());
            crate::app_logger::log_ui_event(
                "Carga Nóminas",
                "Selector de Archivos",
                "Archivos Seleccionados",
                &format!("{} archivo(s) elegido(s)", paths.len()),
            );
            Some(paths)
        }
        crate::file_dialog::DialogResult::Cancelado => {
            let carpeta = crate::file_dialog::directorio_inicial()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "(sin carpeta)".to_string());
            log::info!(
                "Carga Nóminas: selector de archivos cancelado por el usuario (carpeta inicial: '{}')",
                carpeta
            );
            crate::app_logger::log_ui_event(
                "Carga Nóminas",
                "Selector de Archivos",
                "Selección Cancelada",
                &format!("Cancelado en '{}'", carpeta),
            );
            show_toast_message(win, "Selección de archivos cancelada.");
            None
        }
        crate::file_dialog::DialogResult::Error(msg) => {
            log::warn!("Error al seleccionar archivos de nóminas: {}", msg);
            show_toast_message(win, &msg);
            None
        }
    }
}

/// Abre el explorador de carpetas propio (en lugar del selector nativo `FOS_PICKFOLDERS` de
/// Windows) para elegir una carpeta con nóminas (XML, ZIP o RAR). Al confirmar entrega los
/// archivos a `al_seleccionar`; al cancelar o no hallar archivos avisa y deja registro con la ruta.
fn pick_nominas_carpeta(
    win: &MainWindow,
    al_seleccionar: impl FnOnce(&MainWindow, Vec<PathBuf>) + Send + 'static,
) {
    crate::app_logger::log_ui_event(
        "Carga Nóminas",
        "Selector de Carpetas",
        "Abrir Explorador Carpeta Nóminas",
        "Mostrando explorador de carpetas propio para búsqueda recursiva (XML, ZIP, RAR)",
    );

    crate::explorador_carpeta::abrir_explorador_carpeta(
        win,
        "Seleccionar Carpeta con Nóminas (XML, ZIP o RAR)",
        crate::file_dialog::TipoCarpeta::Nominas,
        move |win, folder_path, escaneo| {
            log::info!(
                "Escaneo recursivo de nóminas en '{}': {} archivo(s), {} carpeta(s) sin acceso",
                folder_path.display(),
                escaneo.archivos.len(),
                escaneo.directorios_sin_acceso
            );
            crate::app_logger::log_ui_event(
                "Carga Nóminas",
                "Selector de Carpetas",
                "Resultado Búsqueda Recursiva",
                &format!(
                    "Carpeta='{}', encontrados={}, sin_acceso={}",
                    folder_path.display(),
                    escaneo.archivos.len(),
                    escaneo.directorios_sin_acceso
                ),
            );

            if escaneo.directorios_sin_acceso > 0 {
                log::warn!(
                    "Se omitieron {} subcarpeta(s) sin permiso de acceso en '{}' (muestra: {:?})",
                    escaneo.directorios_sin_acceso,
                    folder_path.display(),
                    escaneo.errores_muestra
                );
            }

            if escaneo.archivos.is_empty() {
                log::info!(
                    "Carga Nóminas: no se encontraron XML, ZIP ni RAR en '{}'",
                    folder_path.display()
                );
                if escaneo.directorios_sin_acceso > 0 {
                    show_toast_message(
                        win,
                        &format!(
                            "No se encontraron nóminas (XML, ZIP o RAR) en '{}' y no se pudo acceder a {} carpeta(s) restringida(s).",
                            folder_path.display(),
                            escaneo.directorios_sin_acceso
                        ),
                    );
                } else {
                    show_toast_message(
                        win,
                        &format!(
                            "No se encontraron archivos de nóminas (XML, ZIP o RAR) en '{}'.",
                            folder_path.display()
                        ),
                    );
                }
                return;
            }

            al_seleccionar(win, escaneo.archivos);
        },
        move |win, ultima_carpeta| {
            let carpeta_txt = ultima_carpeta
                .as_deref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "(sin carpeta)".to_string());
            log::info!(
                "Carga Nóminas: selección de carpeta cancelada por el usuario (carpeta: '{}')",
                carpeta_txt
            );
            crate::app_logger::log_ui_event(
                "Carga Nóminas",
                "Selector de Carpetas",
                "Selección Cancelada",
                &format!("Cancelado en '{}'", carpeta_txt),
            );
            show_toast_message(
                win,
                &format!(
                    "Selección de carpeta cancelada (estabas en: {}).",
                    carpeta_txt
                ),
            );
        },
    );
}

/// Incorpora los archivos ya elegidos al contexto de un registro patronal y abre la vista de carga.
fn finalizar_carga_nominas_desde_rp(
    win: &MainWindow,
    session: &Arc<Mutex<NominasUploadSessionState>>,
    pool: Option<&DbPool>,
    id_rp: Uuid,
    paths: Vec<PathBuf>,
) {
    if paths.is_empty() {
        show_toast_message(
            win,
            "No se encontraron archivos de nóminas (XML, ZIP o RAR) en la carpeta.",
        );
        return;
    }

    let d = win.global::<AppData>();
    {
        let mut st = session.lock().unwrap_or_else(|e| e.into_inner());
        fijar_contexto(&d, &mut st, Some(contexto_para_rp(&d, id_rp, false)));
    }
    add_files_to_session(session, paths);
    d.set_nominas_upload_access_allowed(true);
    d.set_current_view(10);
    if let Ok(st) = session.lock() {
        refresh_nominas_upload_state(win, &st);
    }
    if let Some(pool) = pool {
        let _ = load_nominas_upload_stats(win, pool, session);
    }
}

/// Carga nóminas a nivel registro patronal (desde la vista Revisiones): aplican a todas sus revisiones.
fn cargar_nominas_desde_rp(
    win: &MainWindow,
    session: &Arc<Mutex<NominasUploadSessionState>>,
    pool: Option<&Arc<DbPool>>,
    rp_id: &str,
    por_carpeta: bool,
) {
    let d = win.global::<AppData>();
    let rp_txt = if rp_id.trim().is_empty() {
        d.get_selected_rp_id().to_string()
    } else {
        rp_id.trim().to_string()
    };
    let Ok(id_rp) = Uuid::parse_str(&rp_txt) else {
        show_toast_message(win, "Seleccione un registro patronal para cargar nóminas.");
        return;
    };

    if por_carpeta {
        let session_c = session.clone();
        let pool_c = pool.cloned();
        pick_nominas_carpeta(win, move |win, paths| {
            finalizar_carga_nominas_desde_rp(win, &session_c, pool_c.as_deref(), id_rp, paths);
        });
    } else if let Some(paths) = pick_nominas_files(win) {
        finalizar_carga_nominas_desde_rp(win, session, pool.map(Arc::as_ref), id_rp, paths);
    }
}

/// Calcula el ancestro común más profundo de un conjunto de rutas (normalizadas sin `\\?\`).
fn common_ancestor(paths: &[PathBuf]) -> Option<PathBuf> {
    if paths.is_empty() {
        return None;
    }
    let norm: Vec<PathBuf> = paths
        .iter()
        .map(|p| crate::paths::strip_windows_verbatim_prefix(p))
        .collect();
    let mut anc = norm[0].parent()?.to_path_buf();
    for p in norm.iter().skip(1) {
        while !p.starts_with(&anc) {
            anc = anc.parent()?.to_path_buf();
        }
    }
    Some(anc)
}

/// Sube los archivos de nómina a RustFS conservando la ruta
/// relativa con la que se cargaron.
///
/// Destino: `correcciones/<empresa>/<registro patronal>/<revision>/
/// Nominas/<ruta_padre>/<sub_carpetas>/<nombre_archivo.xml>`
///
/// Devuelve `(subidos, errores)`.
fn upload_nominas_to_rustfs(
    paths: &[PathBuf],
    cliente: &str,
    rp: &str,
    revision: &str,
) -> (usize, usize) {
    if paths.is_empty() {
        return (0, 0);
    }

    let _base = common_ancestor(paths);
    let mut ok = 0;
    let mut err = 0;

    for p in paths {
        // En PostgreSQL public.nominas.nombre_archivo se almacena el nombre del archivo XML.
        // El nombre en RustFS debe coincidir exactamente con este nombre.
        let file_name = p
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default();

        if file_name.is_empty() {
            err += 1;
            continue;
        }

        // Subida en streaming desde disco (no carga el archivo completo en memoria)
        match crate::rustfs::upload_path_to_rustfs(
            cliente, rp, revision, "Nominas", &file_name, p,
        ) {
            Ok(_) => ok += 1,
            Err(e) => {
                log::warn!("Error subiendo {} a RustFS: {}", file_name, e);
                err += 1;
            }
        }
    }

    (ok, err)
}

/// Recalcula la tabla de archivos y el estado de la vista a partir de la sesión.
pub fn refresh_nominas_upload_state(ui: &MainWindow, session: &NominasUploadSessionState) {
    let d = ui.global::<AppData>();

    let staged_paths = session.staged_paths.clone();

    // Calcular el ancestro común para obtener rutas relativas
    let common_base = common_ancestor(&staged_paths);

    // Ruta RustFS desde el contexto fijado al abrir la vista de carga
    let (rustfs_cliente, rustfs_rp, rustfs_revision) = match session.contexto.as_ref() {
        Some(c) => (c.cliente_nombre.clone(), c.rp_registro.clone(), c.revision_nombre.clone()),
        None => ("GENERAL".to_string(), "GENERAL".to_string(), "GENERAL".to_string()),
    };

    let items: Vec<FileItemData> = staged_paths
        .iter()
        .enumerate()
        .filter_map(|(i, p)| {
            let p_norm = crate::paths::strip_windows_verbatim_prefix(p);
            let rustfs_path = common_base
                .as_ref()
                .and_then(|base| p_norm.strip_prefix(base).ok())
                .map(|rel| {
                    let clean_c = sanitize_path_component(&rustfs_cliente);
                    let clean_rp = sanitize_path_component(&rustfs_rp);
                    let clean_rev = sanitize_path_component(&rustfs_revision);
                    let clean_rel = sanitize_relative_path(&rel.to_string_lossy());
                    format!("correcciones/{}/{}/{}/Nominas/{}", clean_c, clean_rp, clean_rev, clean_rel)
                });
            build_file_item(i, &p_norm, rustfs_path)
        })
        .collect();

    let count = items.len();
    let total_bytes: u64 = session
        .staged_paths
        .iter()
        .filter_map(|p| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .sum();

    d.set_nominas_view_files(ModelRc::new(VecModel::from(items)));
    d.set_nominas_view_files_count(count as i32);
    d.set_nominas_view_total_size_str(format_filesize(total_bytes).into());

    // Estado 1 cuando hay archivos pendientes; se conserva el estado 2 si ya
    // hay nóminas guardadas y el usuario no ha seleccionado archivos nuevos.
    if count > 0 && d.get_nominas_view_state() != 2 {
        d.set_nominas_view_state(1);
        d.set_nominas_view_status_banner_text(
            "Archivos listos para procesar y guardar".into(),
        );
        d.set_nominas_view_extracted_count_str("0 Nóminas Extraídas".into());
    }

    if count == 0 && d.get_nominas_view_state() != 2 {
        d.set_nominas_view_state(0);
        d.set_nominas_view_status_banner_text("Sin archivos en memoria temporal".into());
    }
}

/// Indica si los archivos seleccionados deben conservarse en la sesión tras la carga
/// para permitir reintentar sin volver a elegirlos.
fn conservar_archivos_tras_carga(
    validas: usize,
    fallo_guardado: bool,
    categorias: &[&str],
) -> bool {
    fallo_guardado
        || (validas == 0
            && categorias.iter().any(|c| {
                matches!(
                    *c,
                    "ERROR COMUNICACIÓN SAT" | "ERROR INTERNO" | "CARGA CANCELADA"
                )
            }))
}

/// Texto en español (singular o plural) para cada categoría de descarte de nóminas.
fn texto_categoria_descarte(categoria: &str, cantidad: usize) -> String {
    match categoria {
        "NO ENCONTRADA SAT" => if cantidad == 1 {
            "no encontrada en el SAT".to_string()
        } else {
            "no encontradas en el SAT".to_string()
        },
        "CANCELADA SAT" => if cantidad == 1 {
            "cancelada en el SAT".to_string()
        } else {
            "canceladas en el SAT".to_string()
        },
        "ERROR COMUNICACIÓN SAT" => "sin respuesta del SAT".to_string(),
        "DATOS INCOMPLETOS" => "con datos incompletos".to_string(),
        "RFC EMISOR NO COINCIDE" => "de otro RFC".to_string(),
        "REGISTRO PATRONAL NO COINCIDE" => "de otro registro patronal".to_string(),
        "DUPLICADA" => if cantidad == 1 {
            "duplicada en el lote".to_string()
        } else {
            "duplicadas en el lote".to_string()
        },
        "ERROR XML" => "con error de lectura XML".to_string(),
        "ERROR INTERNO" => "con error interno".to_string(),
        "CARGA CANCELADA" => if cantidad == 1 {
            "cancelada por el usuario".to_string()
        } else {
            "canceladas por el usuario".to_string()
        },
        "OMITIDA POR EL USUARIO" => if cantidad == 1 {
            "omitida por el usuario".to_string()
        } else {
            "omitidas por el usuario".to_string()
        },
        otra => otra.to_lowercase(),
    }
}

/// Agrupa las nóminas descartadas por categoría, ordenadas de la más numerosa a la menos
/// (en caso de empate, por orden alfabético de la categoría).
fn resumen_descartes(items: &[crate::nominas::processor::UnprocessedNomina]) -> String {
    if items.is_empty() {
        return String::new();
    }
    let mut conteo: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for it in items {
        *conteo.entry(it.category.as_str()).or_insert(0) += 1;
    }
    let mut grupos: Vec<(&str, usize)> = conteo.into_iter().collect();
    grupos.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    grupos
        .into_iter()
        .map(|(cat, n)| format!("{} {}", n, texto_categoria_descarte(cat, n)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Lista hasta `max` renglones con el motivo de descarte y, si sobran, «y N más.».
fn detalle_descartes(items: &[crate::nominas::processor::UnprocessedNomina], max: usize) -> String {
    if items.is_empty() || max == 0 {
        return String::new();
    }
    let mut lineas: Vec<String> = items
        .iter()
        .take(max)
        .map(|it| format!("• {}: {}", it.filename, it.reason))
        .collect();
    if items.len() > max {
        lineas.push(format!("y {} más.", items.len() - max));
    }
    lineas.join("\n")
}

// Función auxiliar para ordenar meses en español
fn mes_orden(mes: &str) -> i32 {
    match mes {
        "ENERO" => 1, "FEBRERO" => 2, "MARZO" => 3, "ABRIL" => 4,
        "MAYO" => 5, "JUNIO" => 6, "JULIO" => 7, "AGOSTO" => 8,
        "SEPTIEMBRE" => 9, "OCTUBRE" => 10, "NOVIEMBRE" => 11, "DICIEMBRE" => 12,
        _ => 0,
    }
}

/// Estado de la vista tras consultar la BD: si hay archivos pendientes en `staged_paths`
/// y aún no hay nóminas guardadas, conserva el estado 1 en lugar de reiniciarlo a 0.
fn estado_tras_cargar_stats(hay_filas_bd: bool, hay_pendientes: bool) -> i32 {
    if hay_filas_bd {
        2
    } else if hay_pendientes {
        1
    } else {
        0
    }
}

/// Filtra las filas del detalle de nóminas por nombre del trabajador, NSS, RFC o CURP.
fn filtrar_filas_detalle<'a>(
    rows: &'a [crate::db::nominas_reporte::NominaReporteRowDb],
    query: &str,
) -> Vec<&'a crate::db::nominas_reporte::NominaReporteRowDb> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return rows.iter().collect();
    }
    rows.iter()
        .filter(|r| {
            r.nombre_trabajador.to_lowercase().contains(&q)
                || r.nss.to_lowercase().contains(&q)
                || r.rfc.to_lowercase().contains(&q)
                || r.curp.to_lowercase().contains(&q)
        })
        .collect()
}

/// Carga las nóminas desde la BD y publica el estado 2 con las estadísticas.
pub fn load_nominas_upload_stats(
    ui: &MainWindow,
    pool: &DbPool,
    session: &Arc<Mutex<NominasUploadSessionState>>,
) -> Result<(), String> {
    let mut client = pool
        .get()
        .map_err(|e| format!("Error de conexión a la base de datos: {}", e))?;

    // Solo las nóminas del registro patronal de la carga (sin contexto: todas).
    let (ctx, hay_pendientes) = {
        let st = session.lock().unwrap_or_else(|e| e.into_inner());
        (st.contexto.clone(), !st.staged_paths.is_empty())
    };
    let id_rp = ctx.as_ref().map(|c| c.id_registro_patronal);
    let rows = fetch_all_nominas_for_stats(&mut client, id_rp)?;

    // Días de cédula del registro patronal y periodo revisado de la revisión (si la hay).
    // Si fallan, el resumen sale sin cédula o sin resaltar, pero la carga se muestra igual.
    let cedula = match id_rp {
        Some(rp) => fetch_dias_cedula_registro_patronal(&mut client, rp).unwrap_or_else(|e| {
            log::warn!("Resumen de nóminas sin días de cédula: {}", e);
            Vec::new()
        }),
        None => Vec::new(),
    };
    let periodo = match ctx.as_ref().and_then(|c| c.id_revision) {
        Some(rev) => periodo_revisado(&mut client, rev).unwrap_or_else(|e| {
            log::warn!("Resumen de nóminas sin periodo revisado: {}", e);
            None
        }),
        None => None,
    };

    let d = ui.global::<AppData>();

    if rows.is_empty() {
        // No pisar el estado 1 cuando el usuario ya tiene archivos pendientes en `staged_paths`.
        d.set_nominas_view_state(estado_tras_cargar_stats(false, hay_pendientes));
        if hay_pendientes {
            d.set_nominas_view_status_banner_text(
                "Archivos listos para procesar y guardar".into(),
            );
        } else {
            d.set_nominas_view_status_banner_text(
                "Sin archivos en memoria temporal".into(),
            );
        }
        d.set_nominas_view_detalle_list(ModelRc::new(VecModel::from(Vec::new())));
        d.set_nominas_view_detalle_total_count(0);
        d.set_nominas_view_detalle_page_total(1);
        d.set_nominas_view_detalle_page_current(1);
        d.set_nominas_view_detalle_page_start_row(0);
        d.set_nominas_view_detalle_page_end_row(0);
        d.set_nominas_view_total_trabajadores_str("0".into());
        d.set_nominas_view_total_dias_str("0".into());
        d.set_nominas_view_total_percepciones_str("$0.00".into());
        d.set_nominas_view_extracted_count_str("0 Nóminas Extraídas".into());
        d.set_nominas_view_total_empleados_unicos(0);
        d.set_nominas_view_mes_stats(ModelRc::new(VecModel::from(Vec::new())));
        limpiar_resumen_ui(&d);
        return Ok(());
    }

    let resumen = resumir(&rows, &cedula, periodo);
    publicar_resumen(&d, &resumen, ctx.as_ref());

    let s = summarize_nominas(&rows);

    // Rango de periodos detectado (del más antiguo al más reciente).
    let mut periodos: Vec<String> = rows.iter().map(|r| r.periodo_str.clone()).collect();
    periodos.sort();
    periodos.dedup();
    let rango = match periodos.len() {
        0 => "-".to_string(),
        1 => periodos[0].clone(),
        n => format!("{} – {}", periodos[0], periodos[n - 1]),
    };

    d.set_nominas_view_periodo_rango_str(rango.into());
    d.set_nominas_view_periodo_sub_str(
        format!("{} periodo(s) distinto(s)", periodos.len()).into(),
    );
    d.set_nominas_view_total_trabajadores_str(s.total_empleados.to_string().into());
    d.set_nominas_view_total_dias_str(crate::nominas_view_logic::fmt_dias(s.dias_pagados).into());
    d.set_nominas_view_total_percepciones_str(
        crate::nominas_view_logic::fmt_money(s.total_percepciones).into(),
    );
    d.set_nominas_view_sbc_sub_str(
        format!("{} nómina(s) procesada(s)", s.total_nominas).into(),
    );
    d.set_nominas_view_extracted_count_str(
        format!("{} Nóminas Extraídas", s.total_nominas).into(),
    );

    // Estadísticas adicionales para el analista
    d.set_nominas_view_total_empleados_unicos(s.total_empleados as i32);
    if s.total_empleados > 0 {
        let prom_dias = s.dias_pagados / s.total_empleados as f64;
        let prom_perc = s.total_percepciones / s.total_empleados as f64;
        d.set_nominas_view_promedio_dias_por_empleado(crate::nominas_view_logic::fmt_dias(prom_dias).into());
        d.set_nominas_view_promedio_percepciones_por_empleado(crate::nominas_view_logic::fmt_money(prom_perc).into());
    }
    d.set_nominas_view_total_nominas_sin_cedula(s.nominas_sin_cedula.to_string().into());

    // Estadísticas mensuales para el analista
    let mut mes_stats_rows: Vec<crate::MesStatsRow> = s.totales_por_mes
        .iter()
        .map(|(mes_key, ms)| {
            // Parsear el mes_key para separar año y mes (formato "ANIO-MES")
            let parts: Vec<&str> = mes_key.split('-').collect();
            let anio = parts.get(0).and_then(|s| s.parse().ok()).unwrap_or(0);
            let mes_num = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
            let mes_nombre = month_name_es(mes_num as u32);

            // Preparar empleados del mes
            let empleados_rows: Vec<crate::EmpleadoMesStatsRow> = ms.empleados
                .values()
                .map(|emp| crate::EmpleadoMesStatsRow {
                    nombre: emp.nombre.clone().into(),
                    nss: emp.nss.clone().into(),
                    dias_pagados: fmt_dias(emp.dias_pagados).into(),
                    total_percepciones: fmt_money(emp.total_percepciones).into(),
                    dias_cedula: fmt_dias(emp.dias_cedula).into(),
                })
                .collect();
            // Ordenar empleados por nombre
            let mut empleados_rows_sorted = empleados_rows;
            empleados_rows_sorted.sort_by(|a, b| a.nombre.to_string().cmp(&b.nombre.to_string()));

            crate::MesStatsRow {
                mes: mes_nombre.into(),
                anio: anio as i32,
                total_nominas: ms.total_nominas as i32,
                empleados_unicos: ms.empleados_unicos as i32,
                dias_pagados: fmt_dias(ms.dias_pagados).into(),
                dias_cedula: fmt_dias(ms.dias_cedula).into(),
                total_percepciones: fmt_money(ms.total_percepciones).into(),
                nominas_sin_cedula: ms.nominas_sin_cedula as i32,
                empleados: ModelRc::new(VecModel::from(empleados_rows_sorted)),
            }
        })
        .collect();

    // Ordenar por año y mes
    mes_stats_rows.sort_by(|a, b| {
        if a.anio != b.anio {
            a.anio.cmp(&b.anio)
        } else {
            mes_orden(&a.mes).cmp(&mes_orden(&b.mes))
        }
    });
    d.set_nominas_view_mes_stats(ModelRc::new(VecModel::from(mes_stats_rows)));

    // Detalle filtrado y paginado: se reutiliza el mismo modelo de fila que la vista de
    // reporte para no duplicar la estructura de datos.
    let (search_query, page_size, saved_page) = {
        let st = session.lock().map_err(|_| "estado bloqueado".to_string())?;
        (st.search_query.clone(), st.page_size.max(1), st.current_page)
    };
    let filtradas = filtrar_filas_detalle(&rows, &search_query);
    let total_bd = rows.len();
    let total = filtradas.len();
    let total_pages = total.div_ceil(page_size).max(1);
    let current = saved_page.min(total_pages.saturating_sub(1));
    let start = current * page_size;
    let end = (start + page_size).min(total);

    let slice = if start < end {
        &filtradas[start..end]
    } else {
        &[]
    };

    let detalle: Vec<NominaRow> = slice
        .iter()
        .enumerate()
        .map(|(i, r)| NominaRow {
            idx: (start + i + 1) as i32,
            id_nomina: r.id_nomina.to_string().into(),
            id_empleado: r.id_empleado.to_string().into(),
            nombre_trabajador: r.nombre_trabajador.to_uppercase().into(),
            nss: r.nss.clone().into(),
            rfc_curp: crate::nominas_view_logic::build_rfc_curp(&r.rfc, &r.curp).into(),
            registro_patronal: r.registro_patronal.clone().into(),
            periodo_str: r.periodo_str.clone().into(),
            semana_fiscal: r.semana_fiscal,
            semana_fiscal_str: crate::nominas_view_logic::fmt_semana(r.semana_fiscal).into(),
            fecha_inicial_pago_str: crate::nominas_view_logic::fmt_fecha(r.fecha_inicial_pago).into(),
            fecha_final_pago_str: crate::nominas_view_logic::fmt_fecha(r.fecha_final_pago).into(),
            fecha_pago_str: crate::nominas_view_logic::fmt_fecha(r.fecha_pago).into(),
            fecha_inicio_rel_str: crate::nominas_view_logic::fmt_fecha(r.fecha_inicio_relacion_laboral).into(),
            fecha_emision_str: crate::nominas_view_logic::fmt_fecha(r.fecha_emision_cfdi).into(),
            fecha_timbrado_str: crate::nominas_view_logic::fmt_fecha(r.fecha_timbrado).into(),
            dias_obra_str: "-".into(),
            num_dias_pagados_str: crate::nominas_view_logic::fmt_dias(r.num_dias_pagados).into(),
            dias_cedula_str: if r.dias_cedula > 0.0 {
                crate::nominas_view_logic::fmt_dias(r.dias_cedula).into()
            } else {
                "-".into()
            },
            dias_delta_str: "-".into(),
            dias_coinciden: false,
            sin_cedula: r.dias_cedula <= 0.0,
            total_percepciones_str: crate::nominas_view_logic::fmt_money(r.total_percepciones).into(),
            total_gravado_str: crate::nominas_view_logic::fmt_money(r.percepciones_gravadas).into(),
            total_exento_str: crate::nominas_view_logic::fmt_money(r.percepciones_exentas).into(),
            num_percepciones: r.num_percepciones,
            // Nóminas del periodo revisado, en azul (igual que el resumen).
            row_bg_color: if crate::nominas_resumen::en_periodo(r.fecha_periodo, periodo) {
                slint::Color::from_rgb_u8(0xef, 0xf6, 0xff)
            } else {
                slint::Color::from_rgb_u8(0xff, 0xff, 0xff)
            },
            row_hover_color: slint::Color::from_rgb_u8(0xf1, 0xf5, 0xf9),
            percepcion_detalle_str: "-".into(),
            salario_diario_str: crate::nominas_view_logic::fmt_money(r.salario_diario_integrado).into(),
            tipo_nomina: r.tipo_nomina.clone().into(),
            periodicidad: r.periodicidad.clone().into(),
            total_dias_empleado: "-".into(),
            total_dias_meses: 0,
            meses: ModelRc::new(VecModel::from(Vec::new())),
            percepciones_cols: ModelRc::new(VecModel::from(Vec::new())),
        })
        .collect();

    d.set_nominas_view_detalle_list(ModelRc::new(VecModel::from(detalle)));
    d.set_nominas_view_detalle_total_count(total as i32);
    d.set_nominas_view_detalle_page_total(total_pages as i32);
    d.set_nominas_view_detalle_page_current((current + 1) as i32);
    d.set_nominas_view_detalle_page_start_row(if total == 0 { 0 } else { start + 1 } as i32);
    d.set_nominas_view_detalle_page_end_row(end as i32);

    d.set_nominas_view_state(estado_tras_cargar_stats(true, hay_pendientes));

    if let Ok(mut st) = session.lock() {
        st.saved_count = total_bd;
        st.current_page = current;
    }

    Ok(())
}

// ────────────────────────────────────────────────────────────────────────────
// Resumen de la carga (panel de tarjetas y pestañas)
// ────────────────────────────────────────────────────────────────────────────

const TONO_NORMAL: i32 = 0;
const TONO_VERDE: i32 = 1;
const TONO_ROJO: i32 = 2;
const TONO_TENUE: i32 = 3;

/// "Marzo 2026".
fn nombre_mes(anio: i32, mes: u32) -> String {
    let nombre = month_name_es(mes).to_lowercase();
    let mut letras = nombre.chars();
    match letras.next() {
        Some(primera) => format!("{}{} {}", primera.to_uppercase(), letras.as_str(), anio),
        None => format!("{}/{}", mes, anio),
    }
}

fn nombre_mes_de(fecha: Option<chrono::NaiveDate>) -> String {
    use chrono::Datelike;
    fecha.map_or_else(|| "-".to_string(), |f| nombre_mes(f.year(), f.month()))
}

fn rango_meses(t: &Totales) -> String {
    let primero = nombre_mes_de(t.primer_periodo);
    let ultimo = nombre_mes_de(t.ultimo_periodo);
    if primero == ultimo {
        primero
    } else {
        format!("{} – {}", primero, ultimo)
    }
}

/// Diferencia de días con signo ("+10", "-15", "0").
fn fmt_diferencia(v: f64) -> String {
    if v.abs() < 0.005 {
        "0".to_string()
    } else if v > 0.0 {
        format!("+{}", fmt_dias(v))
    } else {
        format!("-{}", fmt_dias(-v))
    }
}

fn tono_diferencia(v: f64) -> i32 {
    if v.abs() < 0.005 {
        TONO_VERDE
    } else {
        TONO_ROJO
    }
}

fn fila(celdas: Vec<String>, tonos: Vec<i32>, resaltada: bool) -> FilaResumen {
    FilaResumen {
        celdas: ModelRc::new(VecModel::from(
            celdas.into_iter().map(slint::SharedString::from).collect::<Vec<_>>(),
        )),
        tonos: ModelRc::new(VecModel::from(tonos)),
        resaltada,
    }
}

fn tarjeta(titulo: &str, icono: &str, valor: String, detalle: String, revision: String) -> TarjetaResumenNomina {
    TarjetaResumenNomina {
        titulo: titulo.into(),
        icono: icono.into(),
        valor: valor.into(),
        detalle: detalle.into(),
        revision: revision.into(),
    }
}

/// Aviso sobre qué se resalta: (texto, tipo). Tipo 0 informativo, 1 revisión con periodo, 2 aviso.
fn banner_resumen(ctx: Option<&ContextoCargaNominas>, periodo: Option<Periodo>) -> (String, i32) {
    match (ctx.and_then(|c| c.id_revision.map(|_| c)), periodo) {
        (Some(c), Some((inicio, fin))) => (
            format!(
                "Se muestran todas las nóminas del registro patronal. En azul, lo que corresponde al periodo revisado de la revisión {}: {} al {}.",
                c.revision_nombre,
                fmt_fecha(Some(inicio)),
                fmt_fecha(Some(fin))
            ),
            1,
        ),
        (Some(c), None) => (
            format!(
                "La revisión {} no tiene periodo revisado (fecha de inicio y fin), así que no se resalta nada: se muestran todas las nóminas del registro patronal.",
                c.revision_nombre
            ),
            2,
        ),
        (None, _) => (
            "Se muestran todas las nóminas del registro patronal. Para resaltar el periodo revisado, abre la carga desde una revisión.".to_string(),
            0,
        ),
    }
}

/// Tarjetas del resumen: dos filas de tres.
fn tarjetas_resumen(r: &ResumenCargaNominas) -> (Vec<TarjetaResumenNomina>, Vec<TarjetaResumenNomina>) {
    let g = &r.general;
    let v = &r.revision;
    let con_rev = r.periodo_revision.is_some();
    let rev = |texto: String| if con_rev { texto } else { String::new() };

    let fila1 = vec![
        tarjeta(
            "PERIODOS PROCESADOS",
            "📅",
            rango_meses(g),
            format!("{} mes(es) con nóminas", g.meses),
            rev(if v.nominas == 0 {
                "En la revisión: sin nóminas".to_string()
            } else {
                format!("En la revisión: {} ({} mes(es))", rango_meses(v), v.meses)
            }),
        ),
        tarjeta(
            "TRABAJADORES",
            "👥",
            g.trabajadores.to_string(),
            format!("Promedio: {} días pagados por trabajador", fmt_dias(g.prom_dias_trabajador)),
            rev(format!(
                "En la revisión: {} · {} días por trabajador",
                v.trabajadores,
                fmt_dias(v.prom_dias_trabajador)
            )),
        ),
        tarjeta(
            "NÓMINAS / DÍAS PAGADOS",
            "📄",
            format!("{} nóminas", g.nominas),
            format!("Días pagados: {}", fmt_dias(g.dias_pagados)),
            rev(format!("En la revisión: {} nóminas · {} días", v.nominas, fmt_dias(v.dias_pagados))),
        ),
    ];

    let fila2 = vec![
        tarjeta(
            "TOTAL PERCEPCIONES",
            "💵",
            fmt_money(g.percepciones),
            format!("Promedio por trabajador: {}", fmt_money(g.prom_percepciones_trabajador)),
            rev(format!("En la revisión: {}", fmt_money(v.percepciones))),
        ),
        tarjeta(
            "SDI PROMEDIO",
            "📈",
            fmt_money(g.sdi_prom),
            format!("Mínimo {} · Máximo {}", fmt_money(g.sdi_min), fmt_money(g.sdi_max)),
            rev(format!(
                "En la revisión: {} (mín. {} · máx. {})",
                fmt_money(v.sdi_prom),
                fmt_money(v.sdi_min),
                fmt_money(v.sdi_max)
            )),
        ),
        tarjeta(
            "DÍAS DE CÉDULA",
            "📋",
            fmt_dias(g.dias_cedula),
            format!("Nómina − cédula: {} días", fmt_diferencia(g.dias_pagados - g.dias_cedula)),
            rev(format!(
                "En la revisión: {} días (nómina − cédula: {})",
                fmt_dias(v.dias_cedula),
                fmt_diferencia(v.dias_pagados - v.dias_cedula)
            )),
        ),
    ];
    (fila1, fila2)
}

fn filas_por_mes_ui(r: &ResumenCargaNominas) -> Vec<FilaResumen> {
    r.por_mes
        .iter()
        .filter(|m| m.nominas > 0)
        .map(|m| {
            fila(
                vec![
                    nombre_mes(m.anio, m.mes),
                    m.nominas.to_string(),
                    m.trabajadores.to_string(),
                    fmt_dias(m.dias_pagados),
                    fmt_money(m.percepciones),
                ],
                vec![TONO_NORMAL; 5],
                m.en_revision,
            )
        })
        .collect()
}

fn filas_por_trabajador_ui(r: &ResumenCargaNominas) -> Vec<FilaResumen> {
    let con_rev = r.periodo_revision.is_some();
    r.por_trabajador
        .iter()
        .map(|t| {
            if t.solo_en_cedula {
                return fila(
                    vec![
                        t.nombre.to_uppercase(),
                        t.nss.clone(),
                        "0".to_string(),
                        "Solo en cédula".to_string(),
                        "0".to_string(),
                        "-".to_string(),
                        "-".to_string(),
                    ],
                    vec![TONO_NORMAL, TONO_NORMAL, TONO_ROJO, TONO_TENUE, TONO_TENUE, TONO_TENUE, TONO_TENUE],
                    t.en_revision,
                );
            }
            let nominas = if con_rev {
                format!("{} ({})", t.nominas, t.nominas_en_revision)
            } else {
                t.nominas.to_string()
            };
            let periodos = if t.primer_periodo == t.ultimo_periodo {
                fmt_fecha(t.primer_periodo)
            } else {
                format!("{} – {}", fmt_fecha(t.primer_periodo), fmt_fecha(t.ultimo_periodo))
            };
            let sdi = if t.sdi_prom > 0.0 { fmt_money(t.sdi_prom) } else { "-".to_string() };
            fila(
                vec![
                    t.nombre.to_uppercase(),
                    t.nss.clone(),
                    nominas,
                    periodos,
                    fmt_dias(t.dias_pagados),
                    fmt_money(t.percepciones),
                    sdi,
                ],
                vec![TONO_NORMAL; 7],
                t.en_revision,
            )
        })
        .collect()
}

fn filas_cedula_mes_ui(r: &ResumenCargaNominas) -> Vec<FilaResumen> {
    r.por_mes
        .iter()
        .map(|m| {
            let tono_cuenta = |n: usize| if n == 0 { TONO_TENUE } else { TONO_ROJO };
            fila(
                vec![
                    nombre_mes(m.anio, m.mes),
                    fmt_dias(m.dias_pagados),
                    fmt_dias(m.dias_cedula),
                    fmt_diferencia(m.diferencia_dias),
                    m.trabajadores_solo_nomina.to_string(),
                    m.trabajadores_solo_cedula.to_string(),
                ],
                vec![
                    TONO_NORMAL,
                    TONO_NORMAL,
                    TONO_NORMAL,
                    tono_diferencia(m.diferencia_dias),
                    tono_cuenta(m.trabajadores_solo_nomina),
                    tono_cuenta(m.trabajadores_solo_cedula),
                ],
                m.en_revision,
            )
        })
        .collect()
}

fn filas_cedula_trabajador_ui(r: &ResumenCargaNominas) -> Vec<FilaResumen> {
    let mut lista: Vec<&crate::nominas_resumen::FilaTrabajador> = r
        .por_trabajador
        .iter()
        .filter(|t| t.diferencia_dias.abs() >= 0.005)
        .collect();
    // Primero las diferencias más grandes.
    lista.sort_by(|a, b| {
        b.diferencia_dias
            .abs()
            .total_cmp(&a.diferencia_dias.abs())
            .then_with(|| a.nombre.cmp(&b.nombre))
    });
    lista
        .into_iter()
        .map(|t| {
            fila(
                vec![
                    t.nombre.to_uppercase(),
                    t.nss.clone(),
                    fmt_dias(t.dias_pagados),
                    fmt_dias(t.dias_cedula),
                    fmt_diferencia(t.diferencia_dias),
                ],
                vec![TONO_NORMAL, TONO_NORMAL, TONO_NORMAL, TONO_NORMAL, tono_diferencia(t.diferencia_dias)],
                t.en_revision,
            )
        })
        .collect()
}

fn nota_cedula(r: &ResumenCargaNominas) -> String {
    if r.general.dias_cedula <= 0.0 {
        "Este registro patronal aún no tiene días de cédula (liquidaciones cargadas), así que la diferencia es igual a los días de nómina.".to_string()
    } else {
        String::new()
    }
}

fn filas_grupos_ui(grupos: &[crate::nominas_resumen::Grupo], con_rev: bool) -> Vec<FilaResumen> {
    grupos
        .iter()
        .map(|g| {
            let en_rev = if con_rev { g.nominas_en_revision.to_string() } else { "-".to_string() };
            fila(
                vec![g.etiqueta.clone(), g.nominas.to_string(), en_rev],
                vec![TONO_NORMAL, TONO_NORMAL, if con_rev { TONO_NORMAL } else { TONO_TENUE }],
                con_rev && g.nominas_en_revision > 0,
            )
        })
        .collect()
}

fn modelo<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(v))
}

/// Limpia todas las propiedades del panel de resumen en la interfaz.
fn limpiar_resumen_ui(d: &AppData) {
    d.set_nominas_resumen_banner("".into());
    d.set_nominas_resumen_banner_tipo(0);
    d.set_nominas_resumen_sin_cedula_count(0);
    d.set_nominas_resumen_sin_cedula_detalle("".into());
    d.set_nominas_resumen_sin_cedula_revision("".into());
    d.set_nominas_resumen_comparativa_tarjetas(modelo(Vec::new()));
    d.set_nominas_resumen_comparativa_filas(modelo(Vec::new()));
    d.set_nominas_resumen_solo_nomina_filas(modelo(Vec::new()));
    d.set_nominas_resumen_tarjetas(modelo(Vec::new()));
    d.set_nominas_resumen_tarjetas_2(modelo(Vec::new()));
    d.set_nominas_resumen_por_mes(modelo(Vec::new()));
    d.set_nominas_resumen_por_trabajador(modelo(Vec::new()));
    d.set_nominas_resumen_cedula_mes(modelo(Vec::new()));
    d.set_nominas_resumen_cedula_trabajador(modelo(Vec::new()));
    d.set_nominas_resumen_cedula_nota("".into());
    d.set_nominas_resumen_tipos(modelo(Vec::new()));
    d.set_nominas_resumen_periodicidades(modelo(Vec::new()));
}

/// Construye las tarjetas y filas del desglose comparativo Cédulas vs Nóminas y la lista
/// detallada de empleados que están en nóminas pero NO figuran en cédulas.
fn comparativa_cedulas_vs_nominas(
    r: &ResumenCargaNominas,
) -> (
    i32,
    String,
    String,
    Vec<TarjetaResumenNomina>,
    Vec<FilaResumen>,
    Vec<FilaResumen>,
) {
    let g = &r.general;
    let v = &r.revision;
    let con_rev = r.periodo_revision.is_some();
    let rev = |texto: String| if con_rev { texto } else { String::new() };

    let sin_cedula_count = g.trabajadores_solo_nomina as i32;
    let sin_cedula_detalle = if g.trabajadores == 0 {
        "No hay trabajadores con nóminas cargadas.".to_string()
    } else if g.trabajadores_en_cedulas == 0 {
        format!(
            "No hay cédulas cargadas para este registro patronal; los {} trabajador(es) con nómina ({} días · {}) no tienen respaldo en cédulas.",
            g.trabajadores,
            fmt_dias(g.dias_pagados_solo_nomina),
            fmt_money(g.percepciones_solo_nomina),
        )
    } else if g.trabajadores_solo_nomina == 0 {
        format!(
            "Todos los {} trabajador(es) con nómina figuran también en las cédulas de cuotas.",
            g.trabajadores
        )
    } else {
        let pct = (g.trabajadores_solo_nomina as f64 / g.trabajadores as f64) * 100.0;
        format!(
            "{} de {} trabajador(es) en nóminas ({:.1}%) no aparecen en cédulas · {} días pagados · {} en percepciones.",
            g.trabajadores_solo_nomina,
            g.trabajadores,
            pct,
            fmt_dias(g.dias_pagados_solo_nomina),
            fmt_money(g.percepciones_solo_nomina),
        )
    };

    let sin_cedula_revision = rev(format!(
        "En la revisión: {} empleado(s) en nóminas sin cédula (de {} en nóminas; {} coinciden, {} solo en cédulas)",
        v.trabajadores_solo_nomina,
        v.trabajadores,
        v.trabajadores_en_ambos,
        v.trabajadores_solo_cedula,
    ));

    let tarjetas = vec![
        tarjeta(
            "COINCIDENCIAS (EN AMBOS)",
            "✓",
            format!("{} empleado(s)", g.trabajadores_en_ambos),
            format!(
                "{} días pagados · {}",
                fmt_dias(g.dias_pagados_en_ambos),
                fmt_money(g.percepciones_en_ambos)
            ),
            rev(format!(
                "En la revisión: {} empleado(s) · {} días",
                v.trabajadores_en_ambos,
                fmt_dias(v.dias_pagados_en_ambos)
            )),
        ),
        tarjeta(
            "SOLO EN NÓMINAS (NO EN CÉDULAS)",
            "⚠",
            format!("{} empleado(s)", g.trabajadores_solo_nomina),
            format!(
                "{} días pagados · {}",
                fmt_dias(g.dias_pagados_solo_nomina),
                fmt_money(g.percepciones_solo_nomina)
            ),
            rev(format!(
                "En la revisión: {} empleado(s) · {} días",
                v.trabajadores_solo_nomina,
                fmt_dias(v.dias_pagados_solo_nomina)
            )),
        ),
        tarjeta(
            "SOLO EN CÉDULAS (SIN NÓMINA)",
            "📋",
            format!("{} empleado(s)", g.trabajadores_solo_cedula),
            format!("De {} trabajador(es) único(s) en cédulas", g.trabajadores_en_cedulas),
            rev(format!(
                "En la revisión: {} empleado(s) (de {} en cédulas)",
                v.trabajadores_solo_cedula,
                v.trabajadores_en_cedulas
            )),
        ),
    ];

    let dias_solo_cedula: f64 = r
        .por_trabajador
        .iter()
        .filter(|t| t.solo_en_cedula)
        .map(|t| t.dias_cedula)
        .sum();
    let tono_alerta = |n: usize| if n > 0 { TONO_ROJO } else { TONO_TENUE };

    let mut filas_comp = vec![
        fila(
            vec![
                "Empleados únicos".to_string(),
                g.trabajadores_en_cedulas.to_string(),
                g.trabajadores.to_string(),
                g.trabajadores_en_ambos.to_string(),
                g.trabajadores_solo_cedula.to_string(),
                g.trabajadores_solo_nomina.to_string(),
            ],
            vec![
                TONO_NORMAL,
                TONO_NORMAL,
                TONO_NORMAL,
                if g.trabajadores_en_ambos > 0 { TONO_VERDE } else { TONO_TENUE },
                tono_alerta(g.trabajadores_solo_cedula),
                tono_alerta(g.trabajadores_solo_nomina),
            ],
            false,
        ),
        fila(
            vec![
                "Días totales".to_string(),
                fmt_dias(g.dias_cedula),
                fmt_dias(g.dias_pagados),
                fmt_dias(g.dias_pagados_en_ambos),
                fmt_dias(dias_solo_cedula),
                fmt_dias(g.dias_pagados_solo_nomina),
            ],
            vec![
                TONO_NORMAL,
                TONO_NORMAL,
                TONO_NORMAL,
                if g.dias_pagados_en_ambos > 0.0 { TONO_VERDE } else { TONO_TENUE },
                if dias_solo_cedula > 0.0 { TONO_ROJO } else { TONO_TENUE },
                if g.dias_pagados_solo_nomina > 0.0 { TONO_ROJO } else { TONO_TENUE },
            ],
            false,
        ),
        fila(
            vec![
                "Percepciones".to_string(),
                "-".to_string(),
                fmt_money(g.percepciones),
                fmt_money(g.percepciones_en_ambos),
                "-".to_string(),
                fmt_money(g.percepciones_solo_nomina),
            ],
            vec![
                TONO_NORMAL,
                TONO_TENUE,
                TONO_NORMAL,
                if g.percepciones_en_ambos > 0.0 { TONO_VERDE } else { TONO_TENUE },
                TONO_TENUE,
                if g.percepciones_solo_nomina > 0.0 { TONO_ROJO } else { TONO_TENUE },
            ],
            false,
        ),
    ];

    if con_rev {
        filas_comp.push(fila(
            vec![
                "Empleados (periodo revisión)".to_string(),
                v.trabajadores_en_cedulas.to_string(),
                v.trabajadores.to_string(),
                v.trabajadores_en_ambos.to_string(),
                v.trabajadores_solo_cedula.to_string(),
                v.trabajadores_solo_nomina.to_string(),
            ],
            vec![
                TONO_NORMAL,
                TONO_NORMAL,
                TONO_NORMAL,
                if v.trabajadores_en_ambos > 0 { TONO_VERDE } else { TONO_TENUE },
                tono_alerta(v.trabajadores_solo_cedula),
                tono_alerta(v.trabajadores_solo_nomina),
            ],
            true,
        ));
    }

    let mut solo_nomina: Vec<&crate::nominas_resumen::FilaTrabajador> = r
        .por_trabajador
        .iter()
        .filter(|t| t.solo_en_nomina)
        .collect();
    solo_nomina.sort_by(|a, b| {
        b.percepciones
            .total_cmp(&a.percepciones)
            .then_with(|| a.nombre.cmp(&b.nombre))
    });
    let filas_solo_nomina: Vec<FilaResumen> = solo_nomina
        .into_iter()
        .map(|t| {
            fila(
                vec![
                    t.nombre.to_uppercase(),
                    t.nss.clone(),
                    t.nominas.to_string(),
                    fmt_dias(t.dias_pagados),
                    fmt_money(t.percepciones),
                ],
                vec![TONO_NORMAL, TONO_NORMAL, TONO_NORMAL, TONO_ROJO, TONO_ROJO],
                t.en_revision,
            )
        })
        .collect();

    (
        sin_cedula_count,
        sin_cedula_detalle,
        sin_cedula_revision,
        tarjetas,
        filas_comp,
        filas_solo_nomina,
    )
}

/// Publica en la interfaz el resumen de la carga.
pub(crate) fn publicar_resumen(d: &AppData, r: &ResumenCargaNominas, ctx: Option<&ContextoCargaNominas>) {
    let (banner, tipo) = banner_resumen(ctx, r.periodo_revision);
    d.set_nominas_resumen_banner(banner.into());
    d.set_nominas_resumen_banner_tipo(tipo);

    let (
        sin_cedula_count,
        sin_cedula_detalle,
        sin_cedula_revision,
        comp_tarjetas,
        comp_filas,
        solo_nomina_filas,
    ) = comparativa_cedulas_vs_nominas(r);
    d.set_nominas_resumen_sin_cedula_count(sin_cedula_count);
    d.set_nominas_resumen_sin_cedula_detalle(sin_cedula_detalle.into());
    d.set_nominas_resumen_sin_cedula_revision(sin_cedula_revision.into());
    d.set_nominas_resumen_comparativa_tarjetas(modelo(comp_tarjetas));
    d.set_nominas_resumen_comparativa_filas(modelo(comp_filas));
    d.set_nominas_resumen_solo_nomina_filas(modelo(solo_nomina_filas));

    let (fila1, fila2) = tarjetas_resumen(r);
    d.set_nominas_resumen_tarjetas(modelo(fila1));
    d.set_nominas_resumen_tarjetas_2(modelo(fila2));

    let con_rev = r.periodo_revision.is_some();
    d.set_nominas_resumen_por_mes(modelo(filas_por_mes_ui(r)));
    d.set_nominas_resumen_por_trabajador(modelo(filas_por_trabajador_ui(r)));
    d.set_nominas_resumen_cedula_mes(modelo(filas_cedula_mes_ui(r)));
    d.set_nominas_resumen_cedula_trabajador(modelo(filas_cedula_trabajador_ui(r)));
    d.set_nominas_resumen_cedula_nota(nota_cedula(r).into());
    d.set_nominas_resumen_tipos(modelo(filas_grupos_ui(&r.tipos_nomina, con_rev)));
    d.set_nominas_resumen_periodicidades(modelo(filas_grupos_ui(&r.periodicidades, con_rev)));
}

impl NominasUploadSessionState {
    /// Elimina un archivo por su índice visible.
    pub fn remove_at(&mut self, idx: usize) {
        if idx < self.staged_paths.len() {
            self.staged_paths.remove(idx);
        }
    }
}

/// Registra los callbacks de la vista de carga de nóminas.
pub fn wire_nominas_upload_callbacks(
    main_window: &MainWindow,
    db_pool: Option<Arc<DbPool>>,
    session: Arc<Mutex<NominasUploadSessionState>>,
    report_session: Arc<Mutex<NominasSessionState>>,
) {
    let app_logic = main_window.global::<AppLogic>();

    // Abrir la vista de carga desde "Cargar Nominas" de Registros
    // de Obras: es el punto de entrada, no requiere permiso previo.
    // Carga las estadísticas existentes de la BD si hay datos.
    let ui_weak = main_window.as_weak();
    let pool_oc = db_pool.clone();
    let session_oc = session.clone();
    app_logic.on_open_nominas_carga(move || {
        let Some(win) = ui_weak.upgrade() else { return };
        let d = win.global::<AppData>();
        let ctx = contexto_desde_app(&d, true);
        {
            let mut st = session_oc.lock().unwrap_or_else(|e| e.into_inner());
            fijar_contexto(&d, &mut st, ctx);
        }
        d.set_current_view(10);
        if let Some(ref pool) = pool_oc {
            let _ = load_nominas_upload_stats(&win, pool, &session_oc);
        }
    });

    // Seleccionar archivos
    let ui_weak = main_window.as_weak();
    let s1 = session.clone();
    app_logic.on_select_nominas_view_files(move || {
        let Some(win) = ui_weak.upgrade() else { return };
        if let Some(paths) = pick_nominas_files(&win) {
            add_files_to_session(&s1, paths);
            if let Ok(st) = s1.lock() {
                refresh_nominas_upload_state(&win, &st);
            }
        }
    });

    // Seleccionar carpeta (abre el explorador propio)
    let ui_weak = main_window.as_weak();
    let s2 = session.clone();
    app_logic.on_select_nominas_view_folder(move || {
        let Some(win) = ui_weak.upgrade() else { return };
        let session_c = s2.clone();
        pick_nominas_carpeta(&win, move |win, found| {
            add_files_to_session(&session_c, found);
            if let Ok(st) = session_c.lock() {
                refresh_nominas_upload_state(win, &st);
            }
        });
    });

    // "Procesar y Guardar": parsea los XML, genera Excel, guarda en
    // PostgreSQL y sube los archivos originales a RustFS.
    let ui_weak = main_window.as_weak();
    let pool_pg = db_pool.clone();
    let s_pg = session.clone();
    app_logic.on_procesar_y_guardar_nominas(move || {
        let Some(win) = ui_weak.upgrade() else { return };
        let d = win.global::<AppData>();

        let paths: Vec<PathBuf> = {
            let st = s_pg.lock().unwrap_or_else(|e| e.into_inner());
            st.staged_paths.clone()
        };
        if paths.is_empty() {
            show_toast_message(&win, "Por favor agrega al menos un archivo antes de procesar.");
            return;
        }
        if d.get_nominas_view_is_processing() {
            return;
        }
        d.set_nominas_view_is_processing(true);
        d.set_nominas_view_progress_fraction(0.02);
        d.set_nominas_view_progress_text("Iniciando procesamiento de nóminas...".into());

        // Contexto fijado al abrir la vista: registro patronal (y revisión si aplica) y ruta RustFS
        // correcciones/<empresa>/<registro patronal>/<revision|GENERAL>/Nominas/...
        let ctx = s_pg.lock().unwrap_or_else(|e| e.into_inner()).contexto.clone();
        let Some(ctx) = ctx else {
            show_toast_message(&win, "Selecciona un Registro Patronal antes de procesar nóminas.");
            d.set_nominas_view_is_processing(false);
            return;
        };
        let rustfs_cliente = ctx.cliente_nombre.clone();
        let rustfs_rp = ctx.rp_registro.clone();
        let rustfs_revision = ctx.revision_nombre.clone();
        let client_rfc = ctx.cliente_rfc.clone();

        let ui_w = ui_weak.clone();
        let session_w = s_pg.clone();
        let pool_w = pool_pg.clone();
        let rp_id_w = ctx.id_registro_patronal;
        let revision_id_w = ctx.id_revision;

        let rustfs_rp_cb = rustfs_rp.clone();
        let client_rfc_cb = client_rfc.clone();

        let ui_error_nv = ui_w.clone();
        crate::proteccion::lanzar_hilo("nominas-vista", move || {
        let resultado = crate::proteccion::ejecutar_protegido("procesamiento de nóminas", move ||{

            let temp_dir_handle = crate::temporales::carpeta("docu_ffacd_nomview_");
            let temp_dir = match temp_dir_handle {
                Ok(ref d) => d.path().to_path_buf(),
                Err(_) => crate::temporales::dir(),
            };
            let temp_excel = temp_dir.join("nominas_procesadas_tmp.xlsx");

            let ui_for_cb = ui_w.clone();
            let progress_cb = move |current: usize, total: usize, msg: &str| {
                let frac = if total > 0 {
                    (current as f32 / total as f32).clamp(0.02, 0.98)
                } else {
                    0.05
                };
                let text = msg.to_string();
                let ui_clone = ui_for_cb.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_clone.upgrade() {
                        let app_data = ui.global::<AppData>();
                        app_data.set_nominas_view_progress_fraction(frac);
                        app_data.set_nominas_view_progress_text(text.into());
                    }
                });
            };

            let rfc_arg = if !client_rfc_cb.trim().is_empty() { Some(client_rfc_cb.as_str()) } else { None };
            let rp_arg = if !rustfs_rp_cb.trim().is_empty() && rustfs_rp_cb != "GENERAL" { Some(rustfs_rp_cb.as_str()) } else { None };

            // Discrepancias (RFC emisor/RP distintos, errores de captura de NSS, RFC, CURP o nombre):
            // se pausa el proceso y el usuario decide qué nóminas cargar.
            let ui_rev = ui_w.clone();
            let revisor = move |archivos: Vec<String>, advertencias: Vec<crate::advertencias_carga::AdvertenciaCarga>| {
                let ui_p = ui_rev.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_p.upgrade() {
                        ui.global::<AppData>().set_nominas_view_is_processing(false);
                    }
                });
                let decision = crate::carga_revision_ui::solicitar_decision(
                    ui_rev.clone(),
                    "nóminas",
                    "Revisa las nóminas antes de cargarlas",
                    archivos,
                    advertencias,
                );
                let ui_p = ui_rev.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_p.upgrade() {
                        ui.global::<AppData>().set_nominas_view_is_processing(true);
                    }
                });
                decision
            };

            let destino = Some(crate::nominas::processor::DestinoNominas {
                id_registro_patronal: Some(rp_id_w),
                id_revision: revision_id_w,
            });
            let res = crate::nominas::processor::process_nominas(
                &paths, &temp_excel, &temp_dir, progress_cb, destino, rfc_arg, rp_arg, Some(&revisor),
            );

            // Subida a RustFS de los archivos originales, únicamente si el guardado en BD fue exitoso
            // (no se suben lotes fallidos).
            let rustfs_ok;
            let rustfs_err;
            match res {
                Ok(ref r) if r.valid_count > 0 && r.error_guardado.is_none() => {
                    let (ok, err) = upload_nominas_to_rustfs(
                        &paths,
                        &rustfs_cliente,
                        &rustfs_rp,
                        &rustfs_revision,
                    );
                    rustfs_ok = ok;
                    rustfs_err = err;
                }
                _ => {
                    rustfs_ok = 0;
                    rustfs_err = 0;
                }
            }

            // Las nóminas pertenecen al registro patronal: sincroniza el papel de trabajo
            // (`reportes_nominas`) de TODAS sus revisiones. Inserta las nuevas y marca como
            // FUERA_ALCANCE las que ya no corresponden. No borra nada.
            let copy_msg: Option<String> = match res {
                Ok(ref r) if r.valid_count > 0 && r.error_guardado.is_none() => {
                    let msg = if let Some(ref pool) = pool_w {
                        if let Ok(mut client) = pool.get() {
                            match crate::db::nominas_reporte::sync_reportes_nominas_registro_patronal(&mut client, rp_id_w) {
                                Ok(resumen) => Some(format!(
                                    "Reporte de nóminas: {} nueva(s), {} fuera de alcance, {} reactivada(s).",
                                    resumen.insertadas, resumen.a_fuera_alcance, resumen.a_activo
                                )),
                                Err(e) => {
                                    log::warn!("Error sincronizando el reporte de nóminas: {}", e);
                                    Some(format!("Error sincronizando el reporte de nóminas: {}", e))
                                }
                            }
                        } else {
                            Some("Sin conexión para sincronizar el reporte de nóminas.".to_string())
                        }
                    } else {
                        Some("Base de datos no disponible para el reporte.".to_string())
                    };
                    crate::sync_local::notificar_cambios_locales();
                    msg
                }
                _ => None,
            };

            // Si las nóminas se leyeron pero no aparecen en el reporte, explica por qué
            // (obras o días asignados que faltan). Un fallo aquí no detiene la carga.
            let motivo_msg: Option<String> = match res {
                Ok(ref r) if r.valid_count > 0 => match (pool_w.as_ref(), revision_id_w) {
                    (Some(pool), Some(rev)) => match pool.get() {
                        Ok(mut client) => match crate::db::nominas_reporte::diagnosticar_alcance_nominas(&mut client, rev) {
                            Ok(diag) => diag.motivo_sin_nominas(),
                            Err(e) => {
                                log::warn!("No se pudo diagnosticar el alcance de nóminas: {}", e);
                                None
                            }
                        },
                        Err(e) => {
                            log::warn!("Sin conexión para diagnosticar el alcance de nóminas: {}", e);
                            None
                        }
                    },
                    _ => None,
                },
                _ => None,
            };

            let ui_final = ui_w.clone();
            let session_final = session_w.clone();
            let pool_final = pool_w.clone();
            let _ = slint::invoke_from_event_loop(move || {
                let Some(ui) = ui_final.upgrade() else { return };
                let app_data = ui.global::<AppData>();
                app_data.set_nominas_view_is_processing(false);
                app_data.set_nominas_view_progress_fraction(0.0);
                app_data.set_nominas_view_progress_text("".into());

                match res {
                    Ok(r) => {
                        let mismatch_items_slint: Vec<crate::MismatchDetailItem> = r
                            .invalid_items
                            .iter()
                            .filter_map(|it| {
                                if it.category == "RFC EMISOR NO COINCIDE" {
                                    Some(crate::MismatchDetailItem {
                                        filename: it.filename.clone().into(),
                                        tipo_error: "RFC no coincide".into(),
                                        valor_esperado: format!("RFC: {}", client_rfc).into(),
                                        valor_encontrado: format!("RFC: {}", it.rfc_emisor).into(),
                                        descripcion: it.reason.clone().into(),
                                    })
                                } else if it.category == "REGISTRO PATRONAL NO COINCIDE" {
                                    Some(crate::MismatchDetailItem {
                                        filename: it.filename.clone().into(),
                                        tipo_error: "Registro Patronal no coincide".into(),
                                        valor_esperado: format!("RP: {}", rustfs_rp).into(),
                                        valor_encontrado: format!("RP: {}", it.reason.split('\'').nth(1).unwrap_or("")).into(),
                                        descripcion: it.reason.clone().into(),
                                    })
                                } else {
                                    None
                                }
                            })
                            .collect();

                        if r.valid_count == 0 && !mismatch_items_slint.is_empty() {
                            app_data.set_nominas_mismatch_title("Discrepancia en Nóminas XML".into());
                            app_data.set_nominas_mismatch_expected_cliente(rustfs_cliente.into());
                            app_data.set_nominas_mismatch_expected_rfc(client_rfc.into());
                            app_data.set_nominas_mismatch_expected_rp(rustfs_rp.into());
                            app_data.set_nominas_mismatch_mensaje(
                                "Los archivos XML cargados no corresponden con el RFC de la empresa o el Registro Patronal de la revisión.".into(),
                            );
                            app_data.set_nominas_mismatch_items(slint::ModelRc::new(slint::VecModel::from(mismatch_items_slint)));
                            app_data.set_show_nominas_mismatch_modal(true);
                            return;
                        }

                        let categorias_descarte: Vec<&str> =
                            r.invalid_items.iter().map(|i| i.category.as_str()).collect();
                        let fallo_guardado = r.error_guardado.is_some();
                        let conservar = conservar_archivos_tras_carga(
                            r.valid_count,
                            fallo_guardado,
                            &categorias_descarte,
                        );
                        let es_cancelada = r.valid_count == 0
                            && r.invalid_items.iter().any(|i| i.category == "CARGA CANCELADA");
                        let resumen = resumen_descartes(&r.invalid_items);

                        // Solo vaciar la lista si no conviene conservarlos para reintentar.
                        {
                            let mut st = session_final.lock().unwrap_or_else(|e| e.into_inner());
                            if !conservar {
                                st.staged_paths.clear();
                            }
                            st.saved_count = if fallo_guardado { 0 } else { r.valid_count };
                            st.current_page = 0;
                        }
                        if r.valid_count > 0 {
                            app_data.set_nominas_access_allowed(true);
                        }
                        // Actualizar propiedades de navegación tras guardar nóminas
                        if let Some(ref pool) = pool_final {
                            if let Ok(mut client) = pool.get() {
                                if let Some(Ok((has_cedulas, has_nominas, has_liquidaciones, has_obras))) = revision_id_w
                                    .map(|rev_w| crate::db::nominas_reporte::check_all_data_exists(&mut client, rev_w)) {
                                    app_data.set_revision_has_cedulas(has_cedulas);
                                    app_data.set_revision_has_nominas(has_nominas);
                                    app_data.set_revision_has_liquidaciones(has_liquidaciones);
                                    app_data.set_revision_has_obras(has_obras);
                                    
                                    let all_data = has_obras && has_cedulas && has_nominas && has_liquidaciones;
                                    app_data.set_revision_has_all_data(all_data);

                                    if has_nominas {
                                        app_data.set_nominas_access_allowed(true);
                                    }
                                    if has_liquidaciones || has_cedulas {
                                        app_data.set_reporte_liquidaciones_access_allowed(true);
                                    }
                                }
                            }
                        }
                        if let Some(ref pool) = pool_final {
                            if let Err(e) =
                                load_nominas_upload_stats(&ui, pool, &session_final)
                            {
                                log::warn!("Error cargando estadísticas de nóminas: {}", e);
                            }
                        }
                        // Mantener la tabla sincronizada con la sesión en todos los casos.
                        {
                            let st = session_final.lock().unwrap_or_else(|e| e.into_inner());
                            refresh_nominas_upload_state(&ui, &st);
                        }
                        let descartadas_txt = if !resumen.is_empty() {
                            format!("{} descartada(s) ({})", r.invalid_count, resumen)
                        } else {
                            format!("{} descartada(s)", r.invalid_count)
                        };
                        let mut extras = String::new();
                        if r.ya_registradas > 0 {
                            extras.push_str(&format!(
                                "{} ya estaban cargadas y no se duplicaron.",
                                r.ya_registradas
                            ));
                        }
                        if let Some(ref extra) = copy_msg {
                            if !extras.is_empty() {
                                extras.push(' ');
                            }
                            extras.push_str(extra);
                        }
                        if let Some(ref motivo) = motivo_msg {
                            if !extras.is_empty() {
                                extras.push(' ');
                            }
                            extras.push_str(motivo);
                        }
                        let mut msg = if rustfs_err > 0 {
                            format!(
                                "Carga terminada: {} nómina(s) leída(s), {}. {} archivo(s) guardados; {} no se pudieron guardar.",
                                r.valid_count, descartadas_txt, rustfs_ok, rustfs_err
                            )
                        } else if rustfs_ok > 0 {
                            format!(
                                "Carga terminada: {} nómina(s) leída(s), {}. {} archivo(s) guardados.",
                                r.valid_count, descartadas_txt, rustfs_ok
                            )
                        } else {
                            format!(
                                "Carga terminada: {} nómina(s) leída(s), {}.",
                                r.valid_count, descartadas_txt
                            )
                        };
                        if !extras.is_empty() {
                            msg.push(' ');
                            msg.push_str(&extras);
                        }
                        if let Some(ref err) = r.error_guardado {
                            crate::form_errors::mostrar_error_sistema(
                                &ui,
                                "Las nóminas no se guardaron en la base de datos",
                                &format!(
                                    "Se procesaron {} nómina(s) válidas, pero no se pudieron guardar.\n\n{}\n\nLos archivos siguen en la lista: puedes intentarlo de nuevo; las nóminas que ya se hayan guardado no se duplican.",
                                    r.valid_count,
                                    crate::form_errors::describir_error(err)
                                ),
                            );
                        } else if es_cancelada {
                            show_toast_message(&ui, "Carga cancelada: no se cargó ninguna nómina.");
                        } else if r.valid_count == 0 && !r.invalid_items.is_empty() {
                            let detalle = detalle_descartes(&r.invalid_items, 5);
                            let cierre = if conservar {
                                "Los archivos siguen en la lista: puedes intentarlo de nuevo."
                            } else {
                                "Revisa los archivos y vuelve a agregarlos."
                            };
                            let mut cuerpo = format!("{}\n\n{}", resumen, detalle);
                            if !extras.is_empty() {
                                cuerpo.push_str("\n\n");
                                cuerpo.push_str(&extras);
                            }
                            cuerpo.push_str("\n\n");
                            cuerpo.push_str(cierre);
                            crate::form_errors::mostrar_error_sistema(
                                &ui,
                                "No se cargó ninguna nómina",
                                &cuerpo,
                            );
                        } else {
                            show_toast_message(&ui, &msg);
                            // Errores de captura pudieron crear empleados duplicados: avisar para corregirlos
                            if r.valid_count > 0 {
                                if let (Some(pool), Some(rev_w)) = (pool_final.as_ref(), revision_id_w) {
                                    crate::duplicados_ui::revisar_tras_carga(ui.as_weak(), pool.clone(), rev_w);
                                }
                            }
                        }
                    }
                    Err(e) => {
                        crate::form_errors::mostrar_error_sistema(
                            &ui,
                            "No se pudieron procesar las nóminas",
                            &crate::form_errors::describir_error(&e),
                        );
                    }
                }
            });
        });
        if let Err(msg) = resultado {
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui_error_nv.upgrade() {
                    let app_data = ui.global::<AppData>();
                    app_data.set_nominas_view_is_processing(false);
                    app_data.set_nominas_view_progress_text(format!("Error: {}", msg).into());
                    show_toast_message(&ui, &msg);
                }
            });
        }
        });
    });

    // Cargar nóminas desde la vista Revisiones (encabezado): el destino es el registro
    // patronal y los archivos aplican a todas sus revisiones.
    let ui_weak = main_window.as_weak();
    let pool_rp_files = db_pool.clone();
    let s_rp_files = session.clone();
    app_logic.on_cargar_nominas_from_rp(move |rp_id| {
        let Some(win) = ui_weak.upgrade() else { return };
        cargar_nominas_desde_rp(&win, &s_rp_files, pool_rp_files.as_ref(), rp_id.as_str(), false);
    });

    let ui_weak = main_window.as_weak();
    let pool_rp_folder = db_pool.clone();
    let s_rp_folder = session.clone();
    app_logic.on_cargar_nominas_folder_from_rp(move |rp_id| {
        let Some(win) = ui_weak.upgrade() else { return };
        cargar_nominas_desde_rp(&win, &s_rp_folder, pool_rp_folder.as_ref(), rp_id.as_str(), true);
    });

    // Eliminar un archivo
    let ui_weak = main_window.as_weak();
    let s3 = session.clone();
    app_logic.on_remove_nomina_view_file(move |idx| {
        let Some(win) = ui_weak.upgrade() else { return };
        if let Ok(mut st) = s3.lock() {
            st.remove_at(idx.max(0) as usize);
            refresh_nominas_upload_state(&win, &st);
        }
    });

    // "Realizar Reporte" → lleva a la vista de reporte (vista 9).
    // El reporte muestra únicamente las nóminas activas de
    // `reportes_nominas` (estado ACTIVO: dentro del alcance de
    // las obras creadas por el usuario y con fechas coincidentes).
    let ui_weak = main_window.as_weak();
    let pool_rp = db_pool.clone();
    let rep_sess = report_session.clone();
    app_logic.on_realizar_reporte_nominas(move || {
        let Some(win) = ui_weak.upgrade() else { return };
        let d = win.global::<AppData>();
        d.set_nominas_access_allowed(true);
        d.set_current_view(9);
        if let Some(ref pool) = pool_rp {
            let _ = crate::nominas_view_logic::sync_and_load_nominas_data(
                &win, pool, &rep_sess, None,
            );
        }
    });

    // Recargar
    let ui_weak = main_window.as_weak();
    let pool_rec = db_pool.clone();
    let s5 = session.clone();
    app_logic.on_recargar_nominas_view(move || {
        let Some(win) = ui_weak.upgrade() else { return };
        if let Some(ref pool) = pool_rec {
            let _ = load_nominas_upload_stats(&win, pool, &s5);
        }
    });

    // Buscador de detalle
    let ui_weak = main_window.as_weak();
    let pool_s = db_pool.clone();
    let s6 = session.clone();
    app_logic.on_nominas_view_filtrar_busqueda(move |txt| {
        let Some(win) = ui_weak.upgrade() else { return };
        if let Ok(mut st) = s6.lock() {
            st.search_query = txt.to_string();
            st.current_page = 0;
        }
        if let Some(ref pool) = pool_s {
            let _ = load_nominas_upload_stats(&win, pool, &s6);
        }
    });

    // Cambiar de página en el detalle
    let ui_weak = main_window.as_weak();
    let pool_p = db_pool.clone();
    let s7 = session.clone();
    app_logic.on_nominas_view_cambiar_pagina(move |page| {
        let Some(win) = ui_weak.upgrade() else { return };
        if let Ok(mut st) = s7.lock() {
            st.current_page = (page.max(1) - 1) as usize;
        }
        if let Some(ref pool) = pool_p {
            let _ = load_nominas_upload_stats(&win, pool, &s7);
        }
    });

    // "Borrar Todo": abre el modal de confirmación con el conteo real de TODAS las nóminas del Registro Patronal
    // (funciona tanto a nivel Revisión como a nivel Registro Patronal).
    let ui_weak = main_window.as_weak();
    let pool_solicitar = db_pool.clone();
    let s_sol = session.clone();
    app_logic.on_solicitar_borrar_todas_nominas(move || {
        let Some(win) = ui_weak.upgrade() else { return };
        let d = win.global::<AppData>();

        let ctx = s_sol
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contexto
            .clone()
            .or_else(|| contexto_desde_app(&d, false));
        let Some(ctx) = ctx else {
            show_toast_message(&win, "Selecciona un Registro Patronal antes de borrar sus nóminas.");
            return;
        };
        let id_rp = ctx.id_registro_patronal;
        let rp_registro = ctx.rp_registro.clone();

        let conteo = match pool_solicitar.as_ref().map(|p| p.get()) {
            Some(Ok(mut client)) => crate::db::contar_nominas_de_registro_patronal(&mut client, id_rp)
                .map_err(|e| e.to_string()),
            _ => Err("Sin conexión a la base de datos.".to_string()),
        };

        match conteo {
            Ok(c) if c.nominas == 0 && c.reportes == 0 => {
                show_toast_message(&win, "El registro patronal seleccionado no tiene nóminas cargadas.");
                return;
            }
            Ok(c) => {
                d.set_delete_nominas_resumen(
                    format!(
                        "Registro patronal {}: se borrarán {} nómina(s) y {} fila(s) de los reportes de nóminas de todas sus revisiones, en este equipo y en el servidor.",
                        rp_registro, c.nominas, c.reportes
                    )
                    .into(),
                );
            }
            Err(e) => {
                log::warn!("No se pudo contar las nóminas del registro patronal: {}", e);
                d.set_delete_nominas_resumen(
                    format!(
                        "No se pudo contar cuántas hay. Se borrarán todas las nóminas del registro patronal {}, en este equipo y en el servidor.",
                        rp_registro
                    )
                    .into(),
                );
            }
        }

        d.set_show_delete_all_nominas_modal(true);
    });

    // Cancelar borrado
    let ui_weak = main_window.as_weak();
    app_logic.on_cancelar_borrar_todas_nominas(move || {
        let Some(win) = ui_weak.upgrade() else { return };
        win.global::<AppData>().set_show_delete_all_nominas_modal(false);
    });

    // Confirmar borrado unificado de TODAS las nóminas del Registro Patronal con barra de progreso por etapas
    let ui_weak = main_window.as_weak();
    let pool_del = db_pool.clone();
    let s_del = session.clone();
    app_logic.on_confirmar_borrar_todas_nominas(move || {
        let Some(win) = ui_weak.upgrade() else { return };
        let d = win.global::<AppData>();

        let ctx = s_del
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contexto
            .clone()
            .or_else(|| contexto_desde_app(&d, false));
        let Some(ctx) = ctx else {
            show_toast_message(&win, "Selecciona un Registro Patronal antes de borrar sus nóminas.");
            return;
        };
        d.set_show_delete_all_nominas_modal(false);

        let id_rp = ctx.id_registro_patronal;
        let rf_cliente = ctx.cliente_nombre.clone();
        let rf_rp = ctx.rp_registro.clone();

        let session_w = s_del.clone();
        let pool_w = pool_del.clone();
        let pool_ui = pool_del.clone();

        crate::operacion_ui::ejecutar_con_progreso(
            &win,
            "Eliminando nóminas",
            "Borrando nóminas…",
            move |progreso| -> Result<crate::db::ConteoNominasRevision, String> {
                progreso.avanzar(0.20, "Borrando nóminas y sus detalles…");
                let Some(ref pool) = pool_w else {
                    return Err("Sin conexión a la base de datos.".to_string());
                };
                let mut client = pool
                    .get()
                    .map_err(|e| format!("Sin conexión a la base de datos: {}", e))?;

                // Si devuelve Err (p. ej. SOLO_LECTURA), abortar sin tocar bóveda ni RustFS.
                let conteo = crate::db::delete_nominas_de_registro_patronal(&mut client, id_rp)
                    .map_err(|e| e.to_string())?;
                log::info!(
                    "Borradas {} nómina(s) y {} reporte(s) del registro patronal {}",
                    conteo.nominas,
                    conteo.reportes,
                    id_rp
                );

                progreso.avanzar(0.55, "Borrando los archivos guardados…");
                if !rf_cliente.is_empty() && !rf_rp.is_empty() {
                    if let Err(e) = crate::rustfs::eliminar_objetos_rp_categoria(&rf_cliente, &rf_rp, "Nominas") {
                        log::warn!("No se pudieron limpiar objetos de nóminas en bóveda/RustFS: {}", e);
                    }
                }

                progreso.avanzar(0.85, "Preparando el borrado en el servidor…");
                crate::sync_local::notificar_cambios_locales();
                progreso.avanzar(1.0, "Limpieza completada.");
                Ok(conteo)
            },
            move |ui, res| match res {
                Ok(conteo) => {
                    {
                        let mut st = session_w.lock().unwrap_or_else(|e| e.into_inner());
                        st.staged_paths.clear();
                        st.saved_count = 0;
                        st.current_page = 0;
                        st.search_query.clear();
                    }
                    let app_data = ui.global::<AppData>();
                    app_data.set_nominas_view_detalle_search("".into());
                    app_data.set_nominas_view_files(ModelRc::new(VecModel::default()));
                    app_data.set_nominas_view_files_count(0);
                    app_data.set_nominas_view_total_size_str("0.0 MB".into());
                    app_data.set_nominas_view_status_banner_text("Sin archivos en memoria temporal".into());
                    app_data.set_revision_has_nominas(false);
                    app_data.set_revision_has_all_data(false);
                    if let Some(ref pool) = pool_ui {
                        let _ = load_nominas_upload_stats(ui, pool, &session_w);
                    } else {
                        limpiar_resumen_ui(&app_data);
                        app_data.set_nominas_view_state(0);
                    }
                    show_toast_message(
                        ui,
                        &format!(
                            "Se borraron {} nómina(s) y {} fila(s) de reporte. El servidor se actualiza en segundo plano.",
                            conteo.nominas, conteo.reportes
                        ),
                    );
                }
                Err(e) => {
                    crate::form_errors::mostrar_error_sistema(
                        ui,
                        "No se pudieron borrar las nóminas",
                        &crate::form_errors::describir_error(&e),
                    );
                }
            },
        );
    });
}
#[cfg(test)]
mod tests {
    use super::*;

    fn contexto(con_revision: bool) -> ContextoCargaNominas {
        ContextoCargaNominas {
            id_registro_patronal: Uuid::from_u128(1),
            id_revision: if con_revision { Some(Uuid::from_u128(2)) } else { None },
            cliente_nombre: "CLIENTE DE PRUEBA".to_string(),
            cliente_rfc: "XAXX010101000".to_string(),
            rp_registro: "A1234567890".to_string(),
            revision_nombre: if con_revision { "Revisión 1".to_string() } else { "GENERAL".to_string() },
        }
    }

    #[test]
    fn texto_contexto_con_y_sin_revision() {
        assert_eq!(
            texto_contexto(&contexto(true)),
            "Registro Patronal A1234567890 · Revisión Revisión 1"
        );
        assert_eq!(
            texto_contexto(&contexto(false)),
            "Registro Patronal A1234567890 · todas sus revisiones"
        );
    }

    #[test]
    fn cambiar_contexto_limpia_pendientes_y_mismo_contexto_no() {
        let mut st = NominasUploadSessionState::default();
        st.staged_paths.push(PathBuf::from("a.xml"));
        st.saved_count = 3;
        st.current_page = 2;

        // Primer contexto fijado: cambia y limpia.
        assert!(aplicar_contexto(&mut st, Some(contexto(false))));
        assert!(st.staged_paths.is_empty());
        assert_eq!(st.saved_count, 0);
        assert_eq!(st.current_page, 0);

        // Mismo contexto: no cambia y conserva los pendientes.
        st.staged_paths.push(PathBuf::from("b.xml"));
        assert!(!aplicar_contexto(&mut st, Some(contexto(false))));
        assert_eq!(st.staged_paths.len(), 1);

        // Otro contexto (con revisión): cambia y limpia.
        assert!(aplicar_contexto(&mut st, Some(contexto(true))));
        assert!(st.staged_paths.is_empty());
    }

    #[test]
    fn add_files_to_session_normaliza_prefijo_verbatim_y_deduplica() {
        let session = Arc::new(Mutex::new(NominasUploadSessionState::default()));
        add_files_to_session(
            &session,
            vec![
                PathBuf::from(r"\\?\C:\Users\anaka\OneDrive\Documentos\n1.xml"),
                PathBuf::from(r"C:\Users\anaka\OneDrive\Documentos\n1.xml"),
                PathBuf::from(r"\\?\UNC\srv\comp\n2.xml"),
            ],
        );
        let st = session.lock().unwrap();
        assert_eq!(
            st.staged_paths,
            vec![
                PathBuf::from(r"C:\Users\anaka\OneDrive\Documentos\n1.xml"),
                PathBuf::from(r"\\srv\comp\n2.xml"),
            ]
        );
    }

    #[test]
    fn common_ancestor_funciona_con_mezcla_de_prefijo_verbatim() {
        let a = PathBuf::from("/tmp/nominas/enero/a.xml");
        let b = PathBuf::from("/tmp/nominas/febrero/b.xml");
        assert_eq!(common_ancestor(&[a, b]), Some(PathBuf::from("/tmp/nominas")));
    }

    #[test]
    fn estado_tras_cargar_stats_conserva_estado_1_con_pendientes() {
        assert_eq!(estado_tras_cargar_stats(false, true), 1);
        assert_eq!(estado_tras_cargar_stats(false, false), 0);
        assert_eq!(estado_tras_cargar_stats(true, false), 2);
        assert_eq!(estado_tras_cargar_stats(true, true), 2);
    }

    fn fila_nomina_prueba(nombre: &str, nss: &str, rfc: &str, curp: &str) -> crate::db::nominas_reporte::NominaReporteRowDb {
        crate::db::nominas_reporte::NominaReporteRowDb {
            id_nomina: Uuid::from_u128(10),
            id_empleado: Uuid::from_u128(20),
            nombre_trabajador: nombre.to_string(),
            nss: nss.to_string(),
            rfc: rfc.to_string(),
            curp: curp.to_string(),
            registro_patronal: "A1234567890".to_string(),
            periodo_str: "MARZO / 2026".to_string(),
            anio_periodo: 2026,
            mes_periodo: "MARZO".to_string(),
            fecha_periodo: None,
            semana_fiscal: 10,
            fecha_inicial_pago: None,
            fecha_final_pago: None,
            fecha_pago: None,
            fecha_inicio_relacion_laboral: None,
            fecha_emision_cfdi: None,
            fecha_timbrado: None,
            num_dias_pagados: 15.0,
            dias_cedula: 15.0,
            dias_obra: None,
            dias_obra_por_mes: Default::default(),
            total_sueldos: 5000.0,
            total_gravado: 5000.0,
            total_exento: 0.0,
            total_percepciones: 5000.0,
            percepciones_gravadas: 5000.0,
            percepciones_exentas: 0.0,
            num_percepciones: 1,
            salario_diario_integrado: 350.0,
            salario_diario_calculado: 333.33,
            tipo_nomina: "O".to_string(),
            periodicidad: "04".to_string(),
            version_nomina: "1.2".to_string(),
            nombre_archivo: "n.xml".to_string(),
        }
    }

    #[test]
    fn filtrar_filas_detalle_filtra_por_nombre_nss_rfc_y_curp() {
        let rows = vec![
            fila_nomina_prueba("Juan Pérez López", "12345678901", "PELJ800101AAA", "PELJ800101HDFR01"),
            fila_nomina_prueba("María Gómez Ruiz", "99887766554", "GORM900202BBB", "GORM900202MDFM02"),
        ];

        assert_eq!(filtrar_filas_detalle(&rows, "").len(), 2);
        assert_eq!(filtrar_filas_detalle(&rows, "  maría ").len(), 1);
        assert_eq!(filtrar_filas_detalle(&rows, "12345678901")[0].nombre_trabajador, "Juan Pérez López");
        assert_eq!(filtrar_filas_detalle(&rows, "gorm900202")[0].nombre_trabajador, "María Gómez Ruiz");
        assert_eq!(filtrar_filas_detalle(&rows, "HDfr01")[0].nombre_trabajador, "Juan Pérez López");
        assert!(filtrar_filas_detalle(&rows, "inexistente").is_empty());
    }

    fn descarte_prueba(archivo: &str, categoria: &str, motivo: &str) -> crate::nominas::processor::UnprocessedNomina {
        crate::nominas::processor::UnprocessedNomina {
            filename: archivo.to_string(),
            uuid: String::new(),
            rfc_emisor: String::new(),
            rfc_receptor: String::new(),
            total: 0.0,
            category: categoria.to_string(),
            reason: motivo.to_string(),
            is_sat_error: false,
        }
    }

    #[test]
    fn conservar_archivos_tras_carga_respeta_reglas() {
        assert!(conservar_archivos_tras_carga(0, false, &["ERROR COMUNICACIÓN SAT"]));
        assert!(conservar_archivos_tras_carga(0, false, &["NO ENCONTRADA SAT", "ERROR INTERNO"]));
        assert!(conservar_archivos_tras_carga(0, false, &["CARGA CANCELADA"]));
        assert!(!conservar_archivos_tras_carga(0, false, &["NO ENCONTRADA SAT", "CANCELADA SAT"]));
        assert!(!conservar_archivos_tras_carga(0, false, &[]));
        assert!(!conservar_archivos_tras_carga(1, false, &["ERROR COMUNICACIÓN SAT"]));
        assert!(!conservar_archivos_tras_carga(2, false, &["CARGA CANCELADA"]));
        assert!(conservar_archivos_tras_carga(5, true, &[]));
        assert!(conservar_archivos_tras_carga(0, true, &["NO ENCONTRADA SAT"]));
        assert!(!conservar_archivos_tras_carga(5, false, &[]));
    }

    #[test]
    fn resumen_descartes_agrupa_ordena_y_pluraliza() {
        assert_eq!(resumen_descartes(&[]), "");

        let items = vec![
            descarte_prueba("a.xml", "CANCELADA SAT", "cancelada"),
            descarte_prueba("b.xml", "NO ENCONTRADA SAT", "no encontrada"),
            descarte_prueba("c.xml", "NO ENCONTRADA SAT", "no encontrada"),
            descarte_prueba("d.xml", "DUPLICADA", "dup"),
            descarte_prueba("e.xml", "DATOS INCOMPLETOS", "incompleto"),
            descarte_prueba("f.xml", "ERROR COMUNICACIÓN SAT", "timeout"),
            descarte_prueba("g.xml", "RFC EMISOR NO COINCIDE", "rfc"),
            descarte_prueba("h.xml", "REGISTRO PATRONAL NO COINCIDE", "rp"),
            descarte_prueba("i.xml", "ESTADO SAT: DESCONOCIDO", "otro"),
        ];
        // Empate en 1: orden alfabético por categoría.
        assert_eq!(
            resumen_descartes(&items),
            "2 no encontradas en el SAT, 1 cancelada en el SAT, 1 con datos incompletos, 1 duplicada en el lote, 1 sin respuesta del SAT, 1 estado sat: desconocido, 1 de otro registro patronal, 1 de otro RFC"
        );
    }

    #[test]
    fn detalle_descartes_limita_y_agrega_restantes() {
        assert_eq!(detalle_descartes(&[], 5), "");
        let items = vec![
            descarte_prueba("n1.xml", "NO ENCONTRADA SAT", "Motivo 1"),
            descarte_prueba("n2.xml", "CANCELADA SAT", "Motivo 2"),
            descarte_prueba("n3.xml", "DUPLICADA", "Motivo 3"),
        ];
        assert_eq!(
            detalle_descartes(&items, 2),
            "• n1.xml: Motivo 1\n• n2.xml: Motivo 2\ny 1 más."
        );
        assert_eq!(
            detalle_descartes(&items, 5),
            "• n1.xml: Motivo 1\n• n2.xml: Motivo 2\n• n3.xml: Motivo 3"
        );
        assert_eq!(detalle_descartes(&items, 0), "");
    }
}
