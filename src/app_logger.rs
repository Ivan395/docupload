use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, SystemTime};
use chrono::Local;
use log::{Level, LevelFilter, Metadata, Record};

/// Capacidad del canal sin bloqueo para logs en memoria
const LOG_QUEUE_CAPACITY: usize = 50_000;
/// Tamaño máximo por archivo de log antes de rotar (25 MB)
const MAX_LOG_FILE_BYTES: u64 = 25 * 1024 * 1024;
/// Número máximo de archivos históricos rotados
const MAX_BACKUP_LOGS: usize = 5;

#[derive(Debug, Clone)]
pub enum LogCategory {
    UiAction,
    UiInput,
    UiError,
    DbOp,
    DbRead,
    DbError,
    General(Level),
}

#[derive(Debug, Clone)]
pub struct AppLogMessage {
    pub timestamp: String,
    pub category: LogCategory,
    pub target: String,
    pub message: String,
}

struct AppLoggerChannel {
    sender: SyncSender<AppLogMessage>,
    dropped_count: std::sync::atomic::AtomicUsize,
}

static LOGGER_CHANNEL: OnceLock<AppLoggerChannel> = OnceLock::new();
static IS_INITIALIZED: AtomicBool = AtomicBool::new(false);

/// Inicializa el sistema de logs global asíncrono y no bloqueante.
/// Crea el hilo de fondo y el archivo de log `docu_ffacd.log` (carpeta según `get_log_dir`).
pub fn init_app_logger() {
    if IS_INITIALIZED.swap(true, Ordering::SeqCst) {
        return;
    }

    let (sender, receiver) = sync_channel::<AppLogMessage>(LOG_QUEUE_CAPACITY);

    LOGGER_CHANNEL.set(AppLoggerChannel {
        sender,
        dropped_count: std::sync::atomic::AtomicUsize::new(0),
    }).ok();

    // Iniciar hilo trabajador en segundo plano con baja prioridad de E/S
    let _ = thread::Builder::new()
        .name("async-app-logger".to_string())
        .spawn(move || {
            run_logger_worker(receiver);
        });

    // Registrar como logger para la crate `log`
    struct GlobalLogBridge;
    impl log::Log for GlobalLogBridge {
        fn enabled(&self, metadata: &Metadata) -> bool {
            registro_permitido(metadata.target(), metadata.level())
        }

        fn log(&self, record: &Record) {
            if !registro_permitido(record.target(), record.level()) {
                return;
            }
            let now = Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string();
            let cat = match record.level() {
                Level::Error => LogCategory::General(Level::Error),
                Level::Warn => LogCategory::General(Level::Warn),
                Level::Info => LogCategory::General(Level::Info),
                Level::Debug => LogCategory::General(Level::Debug),
                Level::Trace => LogCategory::General(Level::Trace),
            };

            enqueue_log(AppLogMessage {
                timestamp: now,
                category: cat,
                target: record.target().to_string(),
                message: format!("{}", record.args()),
            });
        }

        fn flush(&self) {}
    }

    let _ = log::set_boxed_logger(Box::new(GlobalLogBridge));
    log::set_max_level(LevelFilter::Info);

    log_general_info("Sistema de logging no bloqueante inicializado correctamente");
}

/// Bibliotecas de terceros cuyos mensajes INFO/DEBUG/TRACE no se registran en el log de la app
const BIBLIOTECAS_RUIDOSAS: &[&str] = &[
    "zbus", "tracing", "async_io", "polling", "sqlx::query", "hyper", "reqwest", "rustls", "h2",
];

/// Indica si un registro debe entrar al log. Warn y Error siempre pasan; Info, Debug y Trace
/// se descartan cuando el target pertenece a una biblioteca ruidosa (igual al nombre o prefijo "<nombre>::").
fn registro_permitido(target: &str, nivel: Level) -> bool {
    if matches!(nivel, Level::Error | Level::Warn) {
        return true;
    }
    !BIBLIOTECAS_RUIDOSAS.iter().any(|lib| {
        target == *lib || target.strip_prefix(*lib).is_some_and(|resto| resto.starts_with("::"))
    })
}

/// Datos del entorno que deciden la carpeta del registro.
struct EntornoRegistro {
    /// Variable `DOCU_LOG_DIR` (no vacía).
    forzada: Option<PathBuf>,
    /// Carpeta `logs` junto al ejecutable, solo si ya existe (modo portable o desarrollo que la creó a propósito).
    junto_al_ejecutable: Option<PathBuf>,
    /// Carpeta de registros del usuario según el sistema, solo si HOME/LOCALAPPDATA existen.
    datos_usuario: Option<PathBuf>,
}

/// Elige la carpeta del registro a partir del entorno. Función pura: no toca el disco.
/// Nunca devuelve una ruta relativa, para que el registro no dependa del directorio de trabajo.
fn elegir_dir_logs(e: &EntornoRegistro) -> PathBuf {
    if let Some(forzada) = &e.forzada {
        return forzada.clone();
    }
    if let Some(junto) = &e.junto_al_ejecutable {
        return junto.clone();
    }
    if let Some(usuario) = &e.datos_usuario {
        return usuario.clone();
    }
    carpeta_logs_sin_usuario()
}

/// Carpeta de registros del sistema para cuando no hay carpeta de usuario (p. ej. servicio sin HOME).
#[cfg(target_os = "windows")]
fn carpeta_logs_sin_usuario() -> PathBuf {
    std::env::temp_dir().join("docu_ffacd-logs")
}

#[cfg(target_os = "macos")]
fn carpeta_logs_sin_usuario() -> PathBuf {
    PathBuf::from("/Library/Logs/DocUpload")
}

#[cfg(all(unix, not(target_os = "macos")))]
fn carpeta_logs_sin_usuario() -> PathBuf {
    PathBuf::from("/var/log/docu_ffacd")
}

#[cfg(not(any(windows, unix)))]
fn carpeta_logs_sin_usuario() -> PathBuf {
    std::env::temp_dir().join("docu_ffacd-logs")
}

/// Carpeta de registros del usuario actual, o `None` si el entorno no define su carpeta personal.
#[cfg(target_os = "windows")]
fn carpeta_logs_usuario() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(|appdata| PathBuf::from(appdata).join("docu_ffacd").join("logs"))
}

#[cfg(target_os = "macos")]
fn carpeta_logs_usuario() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|home| PathBuf::from(home).join("Library").join("Logs").join("docu_ffacd"))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn carpeta_logs_usuario() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|_| docu_local::perfil::data_dir().join("logs"))
}

#[cfg(not(any(windows, unix)))]
fn carpeta_logs_usuario() -> Option<PathBuf> {
    None
}

/// Resuelve la carpeta del registro leyendo el entorno, la crea y devuelve su ruta absoluta.
/// Si no se puede crear, usa una carpeta temporal del sistema.
fn get_log_dir() -> PathBuf {
    let entorno = EntornoRegistro {
        forzada: std::env::var_os("DOCU_LOG_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from),
        junto_al_ejecutable: std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join("logs")))
            .filter(|dir| dir.is_dir()),
        datos_usuario: carpeta_logs_usuario(),
    };

    let dir = elegir_dir_logs(&entorno);
    if fs::create_dir_all(&dir).is_ok() {
        return dir;
    }

    // Por ejemplo /var/log cuando el proceso no es root: usar una carpeta temporal escribible
    let alternativa = std::env::temp_dir().join("docu_ffacd-logs");
    let _ = fs::create_dir_all(&alternativa);
    alternativa
}

/// Registra un pánico de forma SÍNCRONA en el archivo de log y en stderr.
/// No usa el canal asíncrono porque en un cierre inesperado no se vaciaría.
pub fn registrar_panic(mensaje: &str) {
    let linea = format!(
        "{} [PANIC] {}\n",
        Local::now().format("%Y-%m-%d %H:%M:%S%.3f"),
        mensaje
    );
    eprintln!("{}", linea.trim_end());
    let ruta = get_log_dir().join("docu_ffacd.log");
    if let Ok(mut archivo) = OpenOptions::new().append(true).create(true).open(ruta) {
        let _ = archivo.write_all(linea.as_bytes());
        let _ = archivo.flush();
    }
}

fn run_logger_worker(receiver: Receiver<AppLogMessage>) {
    let log_dir = get_log_dir();
    let current_log_path = log_dir.join("docu_ffacd.log");

    let mut current_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&current_log_path)
        .ok();

    let mut buffer = String::with_capacity(32 * 1024);
    let mut last_flush = SystemTime::now();

    loop {
        // Espera no bloqueante con timeout para vaciar periódicamente a disco
        match receiver.recv_timeout(Duration::from_millis(200)) {
            Ok(msg) => {
                let category_str = match msg.category {
                    LogCategory::UiAction => "[UI_ACTION]",
                    LogCategory::UiInput => "[UI_INPUT]",
                    LogCategory::UiError => "[UI_ERROR]",
                    LogCategory::DbOp => "[DB_OPERACION]",
                    LogCategory::DbRead => "[DB_LECTURA]",
                    LogCategory::DbError => "[DB_ERROR]",
                    LogCategory::General(Level::Error) => "[ERROR]",
                    LogCategory::General(Level::Warn) => "[WARN]",
                    LogCategory::General(Level::Info) => "[INFO]",
                    LogCategory::General(Level::Debug) => "[DEBUG]",
                    LogCategory::General(Level::Trace) => "[TRACE]",
                };

                let line = format!("{} {:<14} [{}] {}\n", msg.timestamp, category_str, msg.target, msg.message);
                buffer.push_str(&line);

                // Imprimir a consola solo errores o advertencias para no saturar el flujo de la terminal
                match msg.category {
                    LogCategory::UiError | LogCategory::DbError | LogCategory::General(Level::Error) | LogCategory::General(Level::Warn) => {
                        eprint!("{}", line);
                    }
                    _ => {}
                }

                // Escribir a disco si el buffer alcanza ~16KB o periódicamente
                if buffer.len() >= 16 * 1024 || last_flush.elapsed().map(|d| d.as_millis() >= 300).unwrap_or(true) {
                    write_buffer_to_file(&mut buffer, &mut current_file, &current_log_path, &log_dir);
                    last_flush = SystemTime::now();
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if !buffer.is_empty() {
                    write_buffer_to_file(&mut buffer, &mut current_file, &current_log_path, &log_dir);
                    last_flush = SystemTime::now();
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                if !buffer.is_empty() {
                    write_buffer_to_file(&mut buffer, &mut current_file, &current_log_path, &log_dir);
                }
                break;
            }
        }
    }
}

fn write_buffer_to_file(
    buffer: &mut String,
    current_file: &mut Option<File>,
    current_log_path: &PathBuf,
    log_dir: &PathBuf,
) {
    if buffer.is_empty() {
        return;
    }

    // Verificar rotación
    if let Ok(meta) = fs::metadata(current_log_path) {
        if meta.len() >= MAX_LOG_FILE_BYTES {
            *current_file = None; // cerrar descriptor
            rotate_logs(log_dir);
            *current_file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(current_log_path)
                .ok();
        }
    }

    if current_file.is_none() {
        *current_file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(current_log_path)
            .ok();
    }

    if let Some(file) = current_file.as_mut() {
        let _ = file.write_all(buffer.as_bytes());
        let _ = file.flush();
    }

    buffer.clear();
}

fn rotate_logs(log_dir: &PathBuf) {
    let main_log = log_dir.join("docu_ffacd.log");
    for i in (1..MAX_BACKUP_LOGS).rev() {
        let src = log_dir.join(format!("docu_ffacd_{}.log", i));
        let dst = log_dir.join(format!("docu_ffacd_{}.log", i + 1));
        if src.exists() {
            let _ = fs::rename(&src, &dst);
        }
    }
    let first_backup = log_dir.join("docu_ffacd_1.log");
    let _ = fs::rename(&main_log, &first_backup);
}

fn enqueue_log(msg: AppLogMessage) {
    if let Some(channel) = LOGGER_CHANNEL.get() {
        match channel.sender.try_send(msg) {
            Ok(_) => {}
            Err(TrySendError::Full(_)) => {
                // Para no bloquear la UI ni generar cuellos de botella, registramos conteo de drops
                channel.dropped_count.fetch_add(1, Ordering::Relaxed);
            }
            Err(TrySendError::Disconnected(_)) => {}
        }
    }
}

// =========================================================================
// FUNCIONES PÚBLICAS DE LOGGING ESTRUCTURADO Y DE ALTO RENDIMIENTO
// =========================================================================

/// Registra una acción de usuario en la interfaz visual (clicks en botones, selección de filas, menús)
pub fn log_ui_action(view: &str, section: &str, element: &str, action: &str, details: &str) {
    let now = Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string();
    let msg = format!(
        "[VISTA: {}] [SECCIÓN: {}] [ELEMENTO: {}] ACCIÓN: {} | DETALLES: {}",
        view, section, element, action, details
    );
    enqueue_log(AppLogMessage {
        timestamp: now,
        category: LogCategory::UiAction,
        target: format!("UI::{}", view),
        message: msg,
    });
}

/// Registra una acción o evento de usuario en la interfaz visual (formato simplificado: vista, sección, acción, detalles)
pub fn log_ui_event(view: &str, section: &str, action: &str, details: &str) {
    let now = Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string();
    let msg = format!(
        "[VISTA: {}] [SECCIÓN: {}] ACCIÓN: {} | DETALLES: {}",
        view, section, action, details
    );
    enqueue_log(AppLogMessage {
        timestamp: now,
        category: LogCategory::UiAction,
        target: format!("UI::{}", view),
        message: msg,
    });
}


/// Registra cambios en inputs de usuario (textboxes, selects, comboboxes, switches, calendarios)
pub fn log_ui_input(view: &str, section: &str, element: &str, field_name: &str, new_val: &str) {
    let now = Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string();
    let msg = format!(
        "[VISTA: {}] [SECCIÓN: {}] [CONTROL: {}] CAMPO: '{}' -> NUEVO VALOR: '{}'",
        view, section, element, field_name, new_val
    );
    enqueue_log(AppLogMessage {
        timestamp: now,
        category: LogCategory::UiInput,
        target: format!("UI::{}", view),
        message: msg,
    });
}

/// Registra un error ocurrido en una vista o interacción de la interfaz
pub fn log_ui_error(view: &str, section: &str, element: &str, error: &str) {
    let now = Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string();
    let msg = format!(
        "[VISTA: {}] [SECCIÓN: {}] [ELEMENTO: {}] ERROR: {}",
        view, section, element, error
    );
    enqueue_log(AppLogMessage {
        timestamp: now,
        category: LogCategory::UiError,
        target: format!("UI::{}", view),
        message: msg,
    });
}

/// Registra una operación de modificación en la base de datos (INSERT, UPDATE, DELETE)
pub fn log_db_op(
    op_name: &str,
    tables: &[&str],
    query_sql: &str,
    data_summary: &str,
    rows_affected: Option<usize>,
) {
    let now = Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string();
    let tables_str = tables.join(", ");
    let rows_str = rows_affected.map(|r| r.to_string()).unwrap_or_else(|| "N/A".to_string());
    let clean_query = query_sql.split_whitespace().collect::<Vec<_>>().join(" ");
    let msg = format!(
        "OP: {} | TABLAS: [{}] | FILAS AFECTADAS: {} | DATOS GUARDADOS: {} | QUERY: {}",
        op_name, tables_str, rows_str, data_summary, clean_query
    );
    enqueue_log(AppLogMessage {
        timestamp: now,
        category: LogCategory::DbOp,
        target: "DB::WRITE".to_string(),
        message: msg,
    });
}

/// Registra una operación de lectura en la base de datos (SELECT)
pub fn log_db_read(
    tables: &[&str],
    query_sql: &str,
    filters_params: &str,
    rows_read: usize,
) {
    let now = Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string();
    let tables_str = tables.join(", ");
    let clean_query = query_sql.split_whitespace().collect::<Vec<_>>().join(" ");
    let msg = format!(
        "SELECT | TABLAS: [{}] | FILAS OBTENIDAS: {} | FILTROS: {} | QUERY: {}",
        tables_str, rows_read, filters_params, clean_query
    );
    enqueue_log(AppLogMessage {
        timestamp: now,
        category: LogCategory::DbRead,
        target: "DB::READ".to_string(),
        message: msg,
    });
}

/// Registra un error en una consulta o transacción a la base de datos
pub fn log_db_error(
    op_name: &str,
    tables: &[&str],
    query_sql: &str,
    error: &str,
) {
    let now = Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string();
    let tables_str = tables.join(", ");
    let clean_query = query_sql.split_whitespace().collect::<Vec<_>>().join(" ");
    let msg = format!(
        "FALLO BD ({}) | TABLAS: [{}] | ERROR: {} | QUERY: {}",
        op_name, tables_str, error, clean_query
    );
    enqueue_log(AppLogMessage {
        timestamp: now,
        category: LogCategory::DbError,
        target: "DB::ERROR".to_string(),
        message: msg,
    });
}

/// Registra una operación de modificación en una sola tabla (helper ergonómico: tabla, operación, datos, query)
pub fn log_db_write(table: &str, op_name: &str, data_summary: &str, query_sql: &str) {
    log_db_op(op_name, &[table], query_sql, data_summary, None);
}

/// Registra un fallo en base de datos para una tabla (helper ergonómico: tabla, operación, error)
pub fn log_db_simple_error(table: &str, op_name: &str, error: &str) {
    log_db_error(op_name, &[table], "", error);
}


pub fn log_system_info(tag: &str, msg: &str) {
    let now = Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string();
    enqueue_log(AppLogMessage {
        timestamp: now,
        category: LogCategory::General(Level::Info),
        target: format!("SISTEMA::{}", tag),
        message: msg.to_string(),
    });
}

pub fn log_general_info(msg: &str) {
    let now = Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string();
    enqueue_log(AppLogMessage {
        timestamp: now,
        category: LogCategory::General(Level::Info),
        target: "APP::CORE".to_string(),
        message: msg.to_string(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_logger_filtra_info_de_bibliotecas_ruidosas() {
        assert!(!registro_permitido("zbus", Level::Info));
        assert!(!registro_permitido("zbus::proxy", Level::Info));
        assert!(registro_permitido("zbus::proxy", Level::Warn));
        assert!(!registro_permitido("tracing::span", Level::Info));
        assert!(!registro_permitido("tracing::span", Level::Debug));
        assert!(registro_permitido("docu_ffacd", Level::Info));
        assert!(registro_permitido("docu_local::sync", Level::Debug));
        assert!(registro_permitido("zbusx", Level::Info));
    }
}

#[cfg(test)]
mod pruebas_dir_logs {
    use super::*;

    fn entorno_vacio() -> EntornoRegistro {
        EntornoRegistro {
            forzada: None,
            junto_al_ejecutable: None,
            datos_usuario: None,
        }
    }

    #[test]
    fn la_carpeta_forzada_gana_a_todo() {
        let e = EntornoRegistro {
            forzada: Some(PathBuf::from("/forzada/logs")),
            junto_al_ejecutable: Some(PathBuf::from("/exe/logs")),
            datos_usuario: Some(PathBuf::from("/usuario/logs")),
        };
        assert_eq!(elegir_dir_logs(&e), PathBuf::from("/forzada/logs"));
    }

    #[test]
    fn la_carpeta_junto_al_ejecutable_gana_a_la_de_usuario() {
        let e = EntornoRegistro {
            forzada: None,
            junto_al_ejecutable: Some(PathBuf::from("/exe/logs")),
            datos_usuario: Some(PathBuf::from("/usuario/logs")),
        };
        assert_eq!(elegir_dir_logs(&e), PathBuf::from("/exe/logs"));
    }

    #[test]
    fn la_carpeta_de_usuario_se_usa_si_no_hay_otras() {
        let e = EntornoRegistro {
            datos_usuario: Some(PathBuf::from("/usuario/logs")),
            ..entorno_vacio()
        };
        assert_eq!(elegir_dir_logs(&e), PathBuf::from("/usuario/logs"));
    }

    #[test]
    fn sin_ninguna_opcion_la_ruta_es_absoluta() {
        let dir = elegir_dir_logs(&entorno_vacio());
        assert!(dir.is_absolute(), "la carpeta debe ser absoluta: {:?}", dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn sin_ninguna_opcion_en_linux_es_var_log() {
        assert_eq!(elegir_dir_logs(&entorno_vacio()), PathBuf::from("/var/log/docu_ffacd"));
    }
}
