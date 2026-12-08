//! Pool global de la base local cifrada del perfil (SQLite + SQLCipher, sección 7).
//!
//! La app ya no se conecta a PostgreSQL: lee y escribe en la base local y el servicio de sincronización la
//! cruza con el servidor central (`docu_local::sync`). La llave sale del llavero del sistema sin preguntar
//! nada (D2); si no está, de la contraseña maestra del archivo de conexión.

use std::sync::{Arc, RwLock};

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
    if !r.llave_envuelta().exists() {
        return Err("Este equipo aún no tiene la llave de sus datos locales.".into());
    }
    let mut fuente = |_: &str| crate::sync_local::contrasena_del_archivo();
    let dek = docu_local::perfil::obtener_o_crear_dek(
        r,
        &docu_local::llavero::LlaveroSistema,
        &mut fuente,
        docu_local::crypto::ParamsArgon::default(),
    )
    .map_err(|e| format!("No se pudo abrir la llave de los datos locales: {e}"))?;
    Ok(dek)
}

/// Espera máxima a que otra parte (el hilo de sincronización o el servicio) termine de crear la base local.
const ESPERA_CREACION: std::time::Duration = std::time::Duration::from_secs(2 * 3600);

/// Abre la base local del perfil. Si aún no existe y el perfil tiene archivo de conexión, la crea con los datos
/// del servidor (D36) antes de abrirla. Si otra parte ya la está creando (`EnCurso`), espera a que termine: la base
/// aparece de golpe (se hidrata en un archivo aparte y se renombra), así que existir quiere decir completa.
pub fn create_pool(max_size: u32) -> Result<DbPool, String> {
    let r = rutas();
    if !r.db().exists() {
        if !crate::sync_local::configurado() {
            return Err("Este equipo aún no tiene el archivo de conexión al servidor central.".into());
        }
        let limite = std::time::Instant::now() + ESPERA_CREACION;
        loop {
            crate::sync_local::sincronizar_ahora()?;
            if r.db().exists() {
                break;
            }
            if std::time::Instant::now() > limite {
                return Err("La base local aún no se ha creado: otra parte del programa la está descargando del \
                            servidor. Intenta de nuevo en unos minutos."
                    .into());
            }
            std::thread::sleep(std::time::Duration::from_secs(3));
        }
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
    if abierta {
        PostgresDiagnosis {
            is_connected: true,
            is_installed: true,
            status_text: "Base de datos local (cifrada)".to_string(),
            detail_text: format!("Datos en este equipo. Última sincronización con el servidor: {ultima}."),
        }
    } else {
        PostgresDiagnosis {
            is_connected: false,
            is_installed: configurado,
            status_text: "Base de datos local no disponible".to_string(),
            detail_text: if configurado {
                "La base local aún no está lista. Revisa que NordVPN esté conectado y pulsa Reintentar.".to_string()
            } else {
                "Falta el archivo de conexión al servidor central.".to_string()
            },
        }
    }
}
