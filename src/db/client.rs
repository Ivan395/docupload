//! Pool global de la base local cifrada del perfil (SQLite + SQLCipher, sección 7).
//!
//! La app ya no se conecta a PostgreSQL: lee y escribe en la base local y el servicio de sincronización la
//! cruza con el servidor central (`docu_local::sync`). La llave sale del llavero del sistema sin preguntar
//! nada (D2); si no está, de la contraseña maestra del archivo de conexión.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use docu_local::perfil::RutasPerfil;

pub use super::local::{Client, DbPool, PooledClient};

static GLOBAL_POOL: RwLock<Option<Arc<DbPool>>> = RwLock::new(None);

/// Bóveda cifrada del perfil (sección 8) con la llave de datos con que se abrió la base.
pub struct BovedaApp {
    pub boveda: docu_local::boveda::Boveda,
    pub dek: docu_local::crypto::Llave,
    pub rutas: RutasPerfil,
}

static BOVEDA: RwLock<Option<Arc<BovedaApp>>> = RwLock::new(None);

/// Bóveda del perfil. Si la base aún no está abierta, la abre (la bóveda usa la misma llave).
pub fn boveda() -> Result<Arc<BovedaApp>, String> {
    if let Some(b) = BOVEDA.read().ok().and_then(|g| g.clone()) {
        return Ok(b);
    }
    if get_global_pool().is_none() {
        reload_global_pool(0)?;
    }
    BOVEDA
        .read()
        .ok()
        .and_then(|g| g.clone())
        .ok_or_else(|| "La bóveda de archivos de este equipo no está disponible.".to_string())
}

/// Ya no hay base de respaldo: se conserva por compatibilidad con la interfaz.
pub fn is_fallback_active() -> bool {
    false
}

pub fn set_global_pool(pool: Arc<DbPool>) {
    if let Ok(mut lock) = GLOBAL_POOL.write() {
        *lock = Some(pool);
    }
}

pub fn get_global_pool() -> Option<Arc<DbPool>> {
    GLOBAL_POOL.read().ok().and_then(|guard| guard.clone())
}

/// Cierra el pool global (al terminar la app; ver [`DbPool::cerrar`]).
pub fn cerrar_global_pool() {
    let pool = GLOBAL_POOL.write().ok().and_then(|mut g| g.take());
    if let Some(p) = pool {
        p.cerrar(std::time::Duration::from_secs(10));
    }
}

/// Cómo quedó lista la base local.
pub enum BasePreparada {
    /// Ya existía en este equipo.
    Existente,
    /// Se descargó del servidor central.
    DelServidor,
    /// Se creó en este equipo sin servidor central, con `filas_sembradas` filas de la base anterior.
    SinServidor { filas_sembradas: u64 },
}

/// Hay una preparación de la base local en curso (descarga o creación).
static PREPARANDO: AtomicBool = AtomicBool::new(false);

/// ¿Otra parte de la app está preparando ahora la base local de este equipo?
pub fn preparando_base() -> bool {
    PREPARANDO.load(Ordering::SeqCst)
}

/// Baja la marca de preparación al salir de [`preparar_base_local`], también si falla.
struct MarcaPreparando;

impl Drop for MarcaPreparando {
    fn drop(&mut self) {
        PREPARANDO.store(false, Ordering::SeqCst);
    }
}

/// Espera máxima para que otra parte termine de crear o descargar la base local.
const ESPERA_PREPARACION: Duration = Duration::from_secs(10 * 60);
/// Pausa entre reintentos mientras otra parte prepara la base.
const PAUSA_PREPARACION: Duration = Duration::from_secs(3);

/// Prepara la base local si falta (descarga del servidor central; sin servidor, la crea en este equipo). Bloquea:
/// llamarla solo desde un hilo de trabajo, nunca desde el hilo de la interfaz.
pub fn preparar_base_local() -> Result<BasePreparada, String> {
    let r = rutas();
    if r.db().exists() {
        return Ok(BasePreparada::Existente);
    }
    PREPARANDO.store(true, Ordering::SeqCst);
    let _marca = MarcaPreparando;

    if crate::sync_local::configurado() {
        let limite = Instant::now() + ESPERA_PREPARACION;
        loop {
            match crate::sync_local::sincronizar_ahora() {
                Ok(_) if r.db().exists() => return Ok(BasePreparada::DelServidor),
                Ok(_) if Instant::now() < limite => std::thread::sleep(PAUSA_PREPARACION),
                Ok(_) => {
                    log::warn!("La base local no apareció tras esperar a la descarga del servidor; se crea en este equipo.");
                    break;
                }
                Err(e) => {
                    log::warn!("No se pudo descargar la base del servidor central: {e}. Se crea en este equipo.");
                    break;
                }
            }
        }
    }

    let limite = Instant::now() + ESPERA_PREPARACION;
    loop {
        if r.db().exists() {
            return Ok(BasePreparada::Existente);
        }
        match crate::sync_local::crear_base_sin_servidor() {
            Ok(filas_sembradas) => return Ok(BasePreparada::SinServidor { filas_sembradas }),
            // Otra parte del programa ya la está creando: se espera a que aparezca.
            Err(e) if e == docu_local::Error::EnCurso.to_string() && Instant::now() < limite => {
                std::thread::sleep(PAUSA_PREPARACION);
            }
            Err(e) => return Err(format!("No se pudo crear la base local: {e}")),
        }
    }
}

/// Prepara la base local (ver [`preparar_base_local`]) y abre el pool global. Bloquea: solo desde un hilo de trabajo.
pub fn preparar_y_abrir_global_pool(max_size: u32) -> Result<(Arc<DbPool>, BasePreparada), String> {
    let resultado = preparar_base_local().and_then(|preparada| Ok((reload_global_pool(max_size)?, preparada)));
    registrar_error_preparacion(resultado.as_ref().err().cloned());
    resultado
}

/// Último error al preparar o abrir la base local (vacío si la última vez fue bien). Lo muestra el diagnóstico.
static ULTIMO_ERROR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Guarda el resultado de la última preparación de la base local (`None` si salió bien).
pub fn registrar_error_preparacion(e: Option<String>) {
    if let Ok(mut g) = ULTIMO_ERROR.lock() {
        *g = e;
    }
}

fn ultimo_error_preparacion() -> Option<String> {
    ULTIMO_ERROR.lock().ok().and_then(|g| g.clone())
}

/// ¿La base del pool global está en modo local (creada sin servidor central y aún no unida al servidor)?
pub fn base_en_modo_local() -> bool {
    let Some(pool) = get_global_pool() else { return false };
    let Ok(mut c) = pool.get() else { return false };
    c.query_one("SELECT valor FROM sync_estado WHERE clave = 'hidratacion'", &[])
        .ok()
        .and_then(|fila| fila.try_get::<_, String>(0).ok())
        .is_some_and(|valor| valor == "LOCAL")
}

pub fn reload_global_pool(max_size: u32) -> Result<Arc<DbPool>, String> {
    let pool = create_pool(max_size)?;
    let arc_pool = Arc::new(pool);
    set_global_pool(arc_pool.clone());
    Ok(arc_pool)
}

/// Conexión suelta: la toma del pool global (lo abre si hace falta).
pub fn create_client() -> Result<PooledClient, super::local::Error> {
    let pool = match get_global_pool() {
        Some(p) => p,
        None => reload_global_pool(0).map_err(super::local::Error::nuevo)?,
    };
    pool.get()
}

/// Conexiones del pool: SQLite admite muchos lectores y un escritor a la vez; los hilos de trabajo retienen su
/// conexión durante una operación completa, así que hacen falta varias.
pub fn optimal_pool_size() -> u32 {
    let hilos = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(8);
    hilos.clamp(4, 16)
}

fn rutas() -> RutasPerfil {
    RutasPerfil::predeterminada()
}

/// Llave de datos del perfil (DEK): del llavero del sistema o, si no está, con la contraseña maestra del archivo
/// de conexión. Nunca crea una llave nueva (eso lo hace la sincronización al crear la base).
fn llave_datos(r: &RutasPerfil) -> Result<docu_local::crypto::Llave, String> {
    let mut fuente = |_: &str| crate::sync_local::contrasena_del_archivo();
    let dek = docu_local::perfil::obtener_o_crear_dek(
        r,
        &docu_local::llavero::LlaveroSistema,
        &mut fuente,
        docu_local::crypto::ParamsArgon::default(),
    )
    .map_err(|e| match e {
        docu_local::Error::Cancelado => {
            "Este equipo aún no tiene la llave de sus datos locales: importa el archivo de conexión que te dio el administrador."
                .to_string()
        }
        otro => format!("No se pudo abrir la llave de los datos locales: {otro}"),
    })?;
    Ok(dek)
}

/// Abre la base local del perfil. Nunca toca la red: si la base aún no existe, devuelve error (la preparan
/// [`preparar_base_local`] y la sincronización en un hilo de trabajo).
pub fn create_pool(max_size: u32) -> Result<DbPool, String> {
    let r = rutas();
    if !r.db().exists() {
        return Err("La base local de este equipo todavía no está lista.".into());
    }
    let dek = llave_datos(&r)?;
    let llave = docu_local::sqlite::llave_de_base(&dek);
    let n = if max_size == 0 { optimal_pool_size() } else { max_size.max(optimal_pool_size()) };
    let pool = DbPool::abrir(&r.db(), &llave, n).map_err(|e| format!("No se pudo abrir la base local: {e}"))?;
    log::info!("Base local abierta: {}", r.db().display());
    let boveda = docu_local::boveda::Boveda::new(r.boveda(), &dek);
    if let Ok(mut g) = BOVEDA.write() {
        *g = Some(Arc::new(BovedaApp { boveda, dek, rutas: r }));
    }
    Ok(pool)
}

/// Estado de la base para la barra de estado (el nombre se conserva por la interfaz).
#[derive(Debug, Clone)]
pub struct PostgresDiagnosis {
    pub is_connected: bool,
    pub is_installed: bool,
    pub status_text: String,
    pub detail_text: String,
}

pub fn diagnose_postgres() -> PostgresDiagnosis {
    let configurado = crate::sync_local::configurado();
    let abierta = get_global_pool()
        .and_then(|p| p.get().ok())
        .is_some_and(|mut c| c.query_one("SELECT 1", &[]).is_ok());
    let ultima = docu_local::motor::ultima_sincronizacion(&rutas())
        .map(|f| f.with_timezone(&chrono::Local).format("%d/%m/%Y %H:%M").to_string())
        .unwrap_or_else(|| "nunca".into());
    if abierta && base_en_modo_local() {
        PostgresDiagnosis {
            is_connected: true,
            is_installed: true,
            status_text: "Base local (sin servidor)".to_string(),
            detail_text: "Trabajando solo en este equipo. Cuando el servidor central esté disponible, se subirá lo \
                          hecho aquí y se descargarán sus datos."
                .to_string(),
        }
    } else if abierta {
        PostgresDiagnosis {
            is_connected: true,
            is_installed: true,
            status_text: "Base de datos local (cifrada)".to_string(),
            detail_text: format!("Datos en este equipo. Última sincronización con el servidor: {ultima}."),
        }
    } else if preparando_base() {
        PostgresDiagnosis {
            is_connected: false,
            is_installed: configurado,
            status_text: "Preparando base local".to_string(),
            detail_text: "Creando la base de datos de este equipo. Si el servidor central no responde, se crea solo \
                          con los datos de este equipo. Puede tardar unos minutos."
                .to_string(),
        }
    } else {
        let detalle = match ultimo_error_preparacion() {
            Some(e) => format!("No se pudo preparar la base local: {e}. Pulsa Reintentar."),
            None => "La base de datos de este equipo todavía no está lista. Pulsa Reintentar.".to_string(),
        };
        PostgresDiagnosis {
            is_connected: false,
            is_installed: configurado,
            status_text: "Base local no disponible".to_string(),
            detail_text: detalle,
        }
    }
}
