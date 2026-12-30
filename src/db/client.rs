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

/// Asa global de la base local: existe desde el arranque (vacía hasta que se abre la base). Los callbacks la
/// capturan una vez y ven la base en cuanto se llena.
static GLOBAL_POOL: std::sync::LazyLock<Arc<DbPool>> = std::sync::LazyLock::new(|| Arc::new(DbPool::pendiente()));

/// Último valor de `hidratacion == "LOCAL"` leído con éxito (lo usa [`base_en_modo_local`] si el pool está ocupado).
static MODO_LOCAL: AtomicBool = AtomicBool::new(false);

/// Recuerda si alguna lectura real vio la base en modo local (`hidratacion == "LOCAL"`), sin apagarse nunca al
/// volver a leer; solo [`salio_de_modo_local`] la consume al detectar la transición.
static VISTA_EN_MODO_LOCAL: AtomicBool = AtomicBool::new(false);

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

/// Asa global de la base local (siempre la misma, abierta o no).
pub fn pool_global() -> Arc<DbPool> {
    Arc::clone(&*GLOBAL_POOL)
}

/// Lleva la base de `pool` al asa global: los que ya la capturaron la ven. No hace nada si es la misma asa.
pub fn set_global_pool(pool: Arc<DbPool>) {
    if Arc::ptr_eq(&pool, &*GLOBAL_POOL) {
        return;
    }
    GLOBAL_POOL.reemplazar_por(&pool);
    // Recién abierta, la base siempre tiene una conexión libre: así el modo ya se conoce aunque luego se ocupen todas.
    if let Ok(mut c) = GLOBAL_POOL.get() {
        leer_modo_local(&mut c);
    }
}

/// El asa global, solo si la base ya está abierta.
pub fn get_global_pool() -> Option<Arc<DbPool>> {
    GLOBAL_POOL.esta_abierta().then(pool_global)
}

/// Cierra la base del pool global (al terminar la app; ver [`DbPool::cerrar`]).
pub fn cerrar_global_pool() {
    if GLOBAL_POOL.esta_abierta() {
        GLOBAL_POOL.cerrar(std::time::Duration::from_secs(10));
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
///
/// Se llama desde el hilo de la interfaz: no espera a una conexión. Si todas están ocupadas, devuelve el último
/// valor leído.
pub fn base_en_modo_local() -> bool {
    if !GLOBAL_POOL.esta_abierta() {
        return false;
    }
    let Some(mut c) = GLOBAL_POOL.try_get() else {
        return MODO_LOCAL.load(Ordering::SeqCst);
    };
    leer_modo_local(&mut c)
}

/// Devuelve `true` una sola vez cuando `vista` estaba encendida y ya no sigue en modo local.
/// Si `sigue_local` es verdadero no toca `vista`.
fn consumir_salida(vista: &AtomicBool, sigue_local: bool) -> bool {
    if sigue_local {
        return false;
    }
    vista.swap(false, Ordering::SeqCst)
}

/// ¿La base abierta salió de modo local (ya sea porque la unió esta app o porque lo hizo otro proceso)?
///
/// Devuelve `true` una sola vez tras haberla visto realmente en modo local. Si el pool no está abierto devuelve
/// `false`. Si todas las conexiones están ocupadas, [`base_en_modo_local`] conserva el último valor conocido y la
/// transición se volverá a comprobar en el siguiente ciclo.
pub fn salio_de_modo_local() -> bool {
    if !GLOBAL_POOL.esta_abierta() {
        return false;
    }
    let sigue_local = base_en_modo_local();
    consumir_salida(&VISTA_EN_MODO_LOCAL, sigue_local)
}

/// Lee el modo de la base con `c` y lo guarda como último valor conocido.
fn leer_modo_local(c: &mut PooledClient) -> bool {
    let leido = c
        .query_one("SELECT valor FROM sync_estado WHERE clave = 'hidratacion'", &[])
        .ok()
        .and_then(|fila| fila.try_get::<_, String>(0).ok());
    match leido {
        Some(valor) => {
            let modo = valor == "LOCAL";
            MODO_LOCAL.store(modo, Ordering::SeqCst);
            if modo {
                VISTA_EN_MODO_LOCAL.store(true, Ordering::SeqCst);
            }
            modo
        }
        // Una lectura fallida no dice nada del modo: vale el último conocido.
        None => MODO_LOCAL.load(Ordering::SeqCst),
    }
}

/// Abre la base local y la lleva al asa global. Devuelve esa misma asa.
pub fn reload_global_pool(max_size: u32) -> Result<Arc<DbPool>, String> {
    let pool = create_pool(max_size)?;
    set_global_pool(Arc::new(pool));
    Ok(pool_global())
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
    #[cfg(test)]
    if std::env::var_os(pruebas::BASE_REAL).is_none() {
        return pruebas::pool_temporal(max_size);
    }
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
    pub is_preparing: bool,
    pub status_text: String,
    pub detail_text: String,
}

pub fn diagnose_postgres() -> PostgresDiagnosis {
    let configurado = crate::sync_local::configurado();
    // Sin conexión libre el pool está ocupado trabajando: cuenta como abierto y no se espera por él.
    let abierta = GLOBAL_POOL.esta_abierta()
        && match GLOBAL_POOL.try_get() {
            Some(mut c) => c.query_one("SELECT 1", &[]).is_ok(),
            None => true,
        };
    let ultima = docu_local::motor::ultima_sincronizacion(&rutas())
        .map(|f| f.with_timezone(&chrono::Local).format("%d/%m/%Y %H:%M").to_string())
        .unwrap_or_else(|| "nunca".into());
    if abierta && base_en_modo_local() {
        PostgresDiagnosis {
            is_connected: true,
            is_installed: true,
            is_preparing: false,
            status_text: "Base local (sin servidor)".to_string(),
            detail_text: "Trabajando solo en este equipo. Cuando el servidor central esté disponible, se subirá lo \
                          hecho aquí y se descargarán sus datos."
                .to_string(),
        }
    } else if abierta {
        PostgresDiagnosis {
            is_connected: true,
            is_installed: true,
            is_preparing: false,
            status_text: "Base de datos local (cifrada)".to_string(),
            detail_text: format!("Datos en este equipo. Última sincronización con el servidor: {ultima}."),
        }
    } else if preparando_base() {
        PostgresDiagnosis {
            is_connected: false,
            is_installed: configurado,
            is_preparing: true,
            status_text: "Preparando base…".to_string(),
            detail_text: "Se están descargando los datos. Esto puede tardar unos minutos la primera vez.".to_string(),
        }
    } else {
        let detalle = match ultimo_error_preparacion() {
            Some(e) => format!("No se pudo preparar la base local: {e}. Pulsa Reintentar."),
            None => "La base de datos de este equipo todavía no está lista. Pulsa Reintentar.".to_string(),
        };
        PostgresDiagnosis {
            is_connected: false,
            is_installed: configurado,
            is_preparing: false,
            status_text: "Base local no disponible".to_string(),
            detail_text: detalle,
        }
    }
}

/// En las pruebas, [`create_pool`] (y con él [`create_client`] y el pool global) nunca abre la base real del
/// perfil: lo que una prueba escribe ahí queda en la cola de salida y se sube al servidor central en la siguiente
/// sincronización. Todas las pruebas del proceso comparten una base temporal (vacía al empezar), con su bóveda.
/// Las pruebas de diagnóstico que necesitan la base real se corren con `DOCU_PRUEBA_BASE_REAL=1`.
#[cfg(test)]
mod pruebas {
    use super::*;
    use std::sync::OnceLock;

    pub const BASE_REAL: &str = "DOCU_PRUEBA_BASE_REAL";

    /// Perfil temporal del proceso, en la carpeta temporal del sistema. Es estático y nunca se suelta, así que su
    /// carpeta (`docu_prueba_perfil*`) queda ahí al terminar.
    static PERFIL: OnceLock<tempfile::TempDir> = OnceLock::new();
    const DEK: [u8; 32] = [5; 32];

    pub fn pool_temporal(max_size: u32) -> Result<DbPool, String> {
        let dir = PERFIL.get_or_init(|| {
            let dir = tempfile::Builder::new().prefix("docu_prueba_perfil").tempdir().expect("perfil temporal");
            let r = RutasPerfil::new(dir.path());
            let llave = docu_local::sqlite::llave_de_base(&docu_local::crypto::Llave::desde_bytes(DEK));
            crate::db::local::pruebas::crear_base_vacia(&r.db(), &llave);
            dir
        });
        let r = RutasPerfil::new(dir.path());
        let dek = docu_local::crypto::Llave::desde_bytes(DEK);
        let llave = docu_local::sqlite::llave_de_base(&dek);
        let n = if max_size == 0 { optimal_pool_size() } else { max_size.max(optimal_pool_size()) };
        let pool = DbPool::abrir(&r.db(), &llave, n).map_err(|e| format!("No se pudo abrir la base de prueba: {e}"))?;
        let boveda = docu_local::boveda::Boveda::new(r.boveda(), &dek);
        if let Ok(mut g) = BOVEDA.write() {
            *g = Some(Arc::new(BovedaApp { boveda, dek, rutas: r }));
        }
        Ok(pool)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consumir_salida_con_vista_apagada() {
        let vista = AtomicBool::new(false);
        assert!(!consumir_salida(&vista, false));
        assert!(!consumir_salida(&vista, true));
        assert!(!vista.load(Ordering::SeqCst));
    }

    #[test]
    fn consumir_salida_con_vista_encendida_y_aun_local() {
        let vista = AtomicBool::new(true);
        assert!(!consumir_salida(&vista, true));
        assert!(vista.load(Ordering::SeqCst));
    }

    #[test]
    fn consumir_salida_con_vista_encendida_y_ya_unida() {
        let vista = AtomicBool::new(true);
        assert!(consumir_salida(&vista, false));
        assert!(!vista.load(Ordering::SeqCst));
        assert!(!consumir_salida(&vista, false));
    }
}
