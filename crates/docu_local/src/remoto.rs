//! Conexión al servidor central: PostgreSQL (sqlx) y RustFS (S3).

use std::str::FromStr;
use std::time::Duration;

use futures_util::stream::{FuturesUnordered, StreamExt};
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions, PgSslMode};
use sqlx::ConnectOptions;
use tokio::time::Instant;

use crate::config::{ConfigRemota, CredencialesAnalista};
use crate::{Error, Resultado};

/// Migración del servidor que deben tener las funciones de sincronización.
pub const MIGRACION_REQUERIDA: &str = "servidor_v2_funciones_sync";

/// Tiempo máximo de una operación con el servidor central (una consulta o un lote). Con una VPN que pierde
/// paquetes, una respuesta perdida dejaría la conexión esperando para siempre: sqlx no tiene límite propio.
pub const LIMITE_OPERACION: Duration = Duration::from_secs(300);
/// Tiempo máximo para cerrar el pool del servidor.
pub const LIMITE_CIERRE: Duration = Duration::from_secs(10);
/// Ventana de reintento al conectar con PostgreSQL: la VPN alterna ~30 s sin transmitir y 3–5 s buenos,
/// así que insistir durante 50 s permite alcanzar al menos una racha buena.
pub const VENTANA_CONEXION: Duration = Duration::from_secs(50);
/// Separación entre intentos de conexión dentro de [`VENTANA_CONEXION`] para caer en la racha buena
/// de 3–5 s sin saturar el servidor ni el túnel.
const PASO_INTENTO: Duration = Duration::from_secs(2);
/// Texto compartido para detectar cuando el servidor rechazó usuario o contraseña (error definitivo).
const CREDENCIALES_RECHAZADAS: &str = "credenciales rechazadas por el servidor";

/// Ejecuta una operación con el servidor con el límite [`LIMITE_OPERACION`].
pub async fn con_limite<T, E, F>(que: &str, fut: F) -> Resultado<T>
where
    F: std::future::Future<Output = Result<T, E>>,
    E: Into<Error>,
{
    con_limite_de(LIMITE_OPERACION, que, fut).await
}

/// Como [`con_limite`], con un límite dado.
pub async fn con_limite_de<T, E, F>(limite: Duration, que: &str, fut: F) -> Resultado<T>
where
    F: std::future::Future<Output = Result<T, E>>,
    E: Into<Error>,
{
    match tokio::time::timeout(limite, fut).await {
        Ok(r) => r.map_err(Into::into),
        Err(_) => Err(Error::SinConexion(format!(
            "el servidor dejó de responder durante {que} ({} s); revisa que NordVPN esté conectado y estable",
            limite.as_secs()
        ))),
    }
}

/// Cierra el pool del servidor sin esperar más de [`LIMITE_CIERRE`] (una conexión colgada no debe trabar el cierre).
pub async fn cerrar_pg(pg: &PgPool) {
    let _ = tokio::time::timeout(LIMITE_CIERRE, pg.close()).await;
}

/// Conecta al PostgreSQL central con el usuario del analista (timeout de la configuración, 10 s por defecto).
pub async fn conectar_pg(cfg: &ConfigRemota, cred: &CredencialesAnalista) -> Resultado<PgPool> {
    let ssl = PgSslMode::from_str(&cfg.pg_ssl_mode).unwrap_or(PgSslMode::Prefer);
    let opciones = PgConnectOptions::new()
        .host(&cfg.pg_host)
        .port(cfg.pg_puerto)
        .database(&cfg.pg_base)
        .username(&cred.usuario)
        .password(&cred.contrasena)
        .ssl_mode(ssl)
        .application_name("docupload-sync")
        .log_slow_statements(log::LevelFilter::Debug, Duration::from_secs(5));
    let pool = con_limite_de(Duration::from_secs(cfg.timeout_s.max(1) as u64 + 15), "la conexión", async {
        PgPoolOptions::new()
            .max_connections(2)
            .acquire_timeout(Duration::from_secs(cfg.timeout_s.max(1) as u64))
            .connect_with(opciones)
            .await
            .map_err(|e| Error::SinConexion(describir_error_conexion(&e)))
    })
    .await?;
    Ok(pool)
}

/// Lanza intentos cada `paso` dentro de `ventana` (hasta `max_simultaneos` en curso) y devuelve el primer éxito.
///
/// Un error marcado por `definitivo` se devuelve al instante. Sin `spawn`, los intentos pendientes se sueltan
/// dentro del mismo runtime al terminar.
async fn primer_exito<T, F, Fut>(
    ventana: Duration,
    paso: Duration,
    max_simultaneos: usize,
    definitivo: impl Fn(&Error) -> bool,
    mut intento: F,
) -> Resultado<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Resultado<T>>,
{
    let max_simultaneos = max_simultaneos.max(1);
    let limite = Instant::now() + ventana;
    let mut siguiente = Instant::now() + paso;
    let mut en_curso = FuturesUnordered::new();
    en_curso.push(intento());
    let mut ultimo_error: Option<Error> = None;

    loop {
        let puede_lanzar = en_curso.len() < max_simultaneos && siguiente < limite && Instant::now() < limite;
        if !puede_lanzar && en_curso.is_empty() {
            break;
        }
        tokio::select! {
            biased;
            Some(res) = en_curso.next(), if !en_curso.is_empty() => {
                match res {
                    Ok(v) => return Ok(v),
                    Err(e) if definitivo(&e) => return Err(e),
                    Err(e) => ultimo_error = Some(e),
                }
            }
            _ = tokio::time::sleep_until(siguiente), if puede_lanzar => {
                if Instant::now() < limite {
                    en_curso.push(intento());
                    siguiente = Instant::now() + paso;
                }
            }
        }
    }
    Err(ultimo_error.unwrap_or_else(|| Error::otro("no se pudo completar la conexión")))
}

fn es_error_definitivo_conexion(e: &Error) -> bool {
    match e {
        Error::SinConexion(m) => m.contains(CREDENCIALES_RECHAZADAS),
        _ => true,
    }
}

/// Conecta al PostgreSQL central de forma paciente durante [`VENTANA_CONEXION`]: lanza un intento cada
/// [`PASO_INTENTO`] (hasta 5 a la vez) para aprovechar una racha buena de la VPN. Un error definitivo (como
/// credenciales rechazadas) se devuelve al instante.
pub async fn conectar_pg_paciente(cfg: &ConfigRemota, cred: &CredencialesAnalista) -> Resultado<PgPool> {
    primer_exito(VENTANA_CONEXION, PASO_INTENTO, 5, es_error_definitivo_conexion, || conectar_pg(cfg, cred)).await
}

/// Conecta un `PgListener` al PostgreSQL central y se suscribe al canal `docu_permisos`
/// para recibir notificaciones en tiempo real de solicitudes, aprobaciones, rechazos y revocaciones.
pub async fn conectar_listener_permisos(
    cfg: &ConfigRemota,
    cred: &CredencialesAnalista,
) -> Resultado<crate::runtime::EnRuntime<sqlx::postgres::PgListener>> {
    let ssl = PgSslMode::from_str(&cfg.pg_ssl_mode).unwrap_or(PgSslMode::Prefer);
    let opciones = PgConnectOptions::new()
        .host(&cfg.pg_host)
        .port(cfg.pg_puerto)
        .database(&cfg.pg_base)
        .username(&cred.usuario)
        .password(&cred.contrasena)
        .ssl_mode(ssl)
        .application_name("docupload-permisos-rt")
        .log_slow_statements(log::LevelFilter::Debug, Duration::from_secs(5));
    let limite = Duration::from_secs(cfg.timeout_s.max(1) as u64 + 15);
    let mut listener = crate::runtime::EnRuntime::nuevo(con_limite_de(limite, "la conexión de escucha de permisos", async {
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .max_lifetime(None)
            .idle_timeout(None)
            .acquire_timeout(Duration::from_secs(cfg.timeout_s.max(1) as u64))
            .connect_with(opciones)
            .await
            .map_err(|e| Error::SinConexion(describir_error_conexion(&e)))?;
        let mut l = sqlx::postgres::PgListener::connect_with(&pool)
            .await
            .map_err(|e| Error::SinConexion(describir_error_conexion(&e)))?;
        l.ignore_pool_close_event(true);
        Ok::<_, Error>(l)
    })
    .await?);
    con_limite_de(limite, "la suscripción al canal docu_permisos", async {
        listener
            .listen("docu_permisos")
            .await
            .map_err(|e| Error::SinConexion(describir_error_conexion(&e)))
    })
    .await?;
    Ok(listener)
}

/// Comprueba que la conexión de escucha sigue viva con un `SELECT 1` sobre la propia conexión.
///
/// Con una VPN cortada sin cerrar el TCP, `recv` se queda mudo para siempre; esta consulta falla o expira
/// (10 s) y el llamador reconecta.
pub async fn comprobar_listener(listener: &mut sqlx::postgres::PgListener) -> Resultado<()> {
    con_limite_de(Duration::from_secs(10), "la comprobación de la escucha de permisos", async {
        sqlx::query("SELECT 1").execute(listener).await.map(|_| ())
    })
    .await
}

/// Cambia la contraseña del usuario del analista en el servidor con `ALTER ROLE CURRENT_USER`.
///
/// Se conecta con la contraseña actual y manda solo el verificador SCRAM-SHA-256 de la nueva: la contraseña en
/// claro no viaja ni queda en los registros del servidor. Cierra la conexión al terminar.
pub async fn cambiar_contrasena_pg(cfg: &ConfigRemota, cred: &CredencialesAnalista, nueva: &str) -> Resultado<()> {
    let verificador = crate::scram::verificador_nuevo(nueva);
    // El verificador va interpolado: solo se admiten sus caracteres (prefijo, base64, '$', ':').
    let seguro = verificador.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '$' | ':' | '-'));
    if !seguro {
        return Err(Error::otro("El verificador de la contraseña tiene caracteres no permitidos."));
    }
    let pg = conectar_pg(cfg, cred).await?;
    let sql = format!("ALTER ROLE CURRENT_USER PASSWORD '{verificador}'");
    // Protocolo simple: un comando de utilidad, sin sentencia preparada.
    let resultado = con_limite("el cambio de contraseña", sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(&pg)).await;
    cerrar_pg(&pg).await;
    resultado.map(|_| ())
}

/// Candado de una herramienta de mantenimiento en el servidor (9.6): `pg_try_advisory_lock` en una conexión
/// propia, que lo conserva mientras viva. Se libera con [`CandadoMantenimiento::soltar`] (o al cerrar la conexión).
pub struct CandadoMantenimiento {
    con: crate::runtime::EnRuntime<sqlx::pool::PoolConnection<sqlx::Postgres>>,
    id: i64,
}

impl CandadoMantenimiento {
    /// Intenta tomar el candado `id`. `Ok(None)` si otro equipo ya lo tiene.
    pub async fn tomar(pg: &PgPool, id: i64) -> Resultado<Option<Self>> {
        let mut con =
            crate::runtime::EnRuntime::nuevo(con_limite("tomar el candado de mantenimiento", pg.acquire()).await?);
        let ok: bool = con_limite(
            "tomar el candado de mantenimiento",
            sqlx::query_scalar("SELECT pg_try_advisory_lock($1)").bind(id).fetch_one(&mut **con),
        )
        .await?;
        Ok(ok.then_some(CandadoMantenimiento { con, id }))
    }

    pub async fn soltar(mut self) -> Resultado<()> {
        con_limite(
            "soltar el candado de mantenimiento",
            sqlx::query("SELECT pg_advisory_unlock($1)").bind(self.id).execute(&mut **self.con),
        )
        .await?;
        Ok(())
    }
}

/// Identificador estable del candado de una herramienta (los dos equipos deben calcular el mismo número).
pub fn id_candado(herramienta: &str) -> i64 {
    // FNV-1a de 64 bits: estable entre versiones y plataformas (a diferencia de `DefaultHasher`).
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in format!("docupload:{herramienta}").bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h as i64
}

fn describir_error_conexion(e: &sqlx::Error) -> String {
    let t = e.to_string();
    if t.contains("password authentication failed") || t.contains("autentificación") {
        CREDENCIALES_RECHAZADAS.into()
    } else if t.contains("timed out") || t.contains("Connection refused") || t.contains("failed to lookup") || t.contains("No route") {
        format!("el servidor no responde (¿VPN conectada?): {t}")
    } else {
        t
    }
}

/// Verifica que el servidor tenga las funciones de sincronización que espera esta app.
pub async fn verificar_version_servidor(pg: &PgPool) -> Resultado<()> {
    let ok: bool = con_limite(
        "verificar la versión del servidor",
        sqlx::query_scalar(
            "SELECT to_regclass('public.migraciones_aplicadas') IS NOT NULL
                AND EXISTS (SELECT 1 FROM public.migraciones_aplicadas WHERE nombre = $1)",
        )
        .bind(MIGRACION_REQUERIDA)
        .fetch_one(pg),
    )
    .await?;
    if !ok {
        return Err(Error::VersionServidor(format!(
            "el servidor no tiene la migración '{MIGRACION_REQUERIDA}' (scripts/servidor/05_funciones_sync.sql)"
        )));
    }
    Ok(())
}

/// Almacén de objetos remoto (RustFS). Métodos síncronos: se llaman desde `spawn_blocking`.
pub trait AlmacenObjetos: Send + Sync {
    fn subir(&self, llave: &str, datos: &[u8]) -> Resultado<()>;
    fn bajar(&self, llave: &str) -> Resultado<Vec<u8>>;
    fn mover(&self, de: &str, a: &str) -> Resultado<()>;
    fn borrar(&self, llave: &str) -> Resultado<()>;
    /// Llaves de todos los objetos del bucket.
    fn listar(&self) -> Resultado<Vec<String>>;
    /// Llaves de todos los objetos del bucket junto con su fecha de última modificación (si el almacén la informa).
    fn listar_con_fecha(&self) -> Resultado<Vec<(String, Option<String>)>> {
        Ok(self.listar()?.into_iter().map(|llave| (llave, None)).collect())
    }
}

/// RustFS por S3 (estilo de ruta, región us-east-1).
pub struct AlmacenS3 {
    bucket: Box<s3::Bucket>,
}

impl AlmacenS3 {
    pub fn new(cfg: &ConfigRemota) -> Resultado<Self> {
        let region = s3::Region::Custom { region: "us-east-1".into(), endpoint: cfg.rustfs_endpoint.clone() };
        let cred = s3::creds::Credentials::new(Some(&cfg.rustfs_access_key), Some(&cfg.rustfs_secret_key), None, None, None)
            .map_err(|e| Error::otro(format!("credenciales de RustFS: {e}")))?;
        let mut bucket = s3::Bucket::new(&cfg.rustfs_bucket, region, cred)
            .map_err(|e| Error::otro(format!("bucket de RustFS: {e}")))?;
        bucket.set_path_style();
        bucket.set_request_timeout(Some(Duration::from_secs(120)));
        Ok(AlmacenS3 { bucket })
    }
}

fn ok_http(codigo: u16, accion: &str, llave: &str) -> Resultado<()> {
    if (200..300).contains(&codigo) {
        Ok(())
    } else {
        Err(Error::otro(format!("RustFS respondió HTTP {codigo} al {accion} '{llave}'")))
    }
}

impl AlmacenObjetos for AlmacenS3 {
    fn subir(&self, llave: &str, datos: &[u8]) -> Resultado<()> {
        let r = self.bucket.put_object(llave, datos).map_err(|e| Error::otro(format!("RustFS: {e}")))?;
        ok_http(r.status_code(), "subir", llave)
    }
    fn bajar(&self, llave: &str) -> Resultado<Vec<u8>> {
        let r = self.bucket.get_object(llave).map_err(|e| Error::otro(format!("RustFS: {e}")))?;
        ok_http(r.status_code(), "bajar", llave)?;
        Ok(r.bytes().to_vec())
    }
    fn mover(&self, de: &str, a: &str) -> Resultado<()> {
        let datos = self.bajar(de)?;
        self.subir(a, &datos)?;
        self.borrar(de)
    }
    fn borrar(&self, llave: &str) -> Resultado<()> {
        let r = self.bucket.delete_object(llave).map_err(|e| Error::otro(format!("RustFS: {e}")))?;
        let c = r.status_code();
        if c == 404 { Ok(()) } else { ok_http(c, "borrar", llave) }
    }
    fn listar(&self) -> Resultado<Vec<String>> {
        Ok(self.listar_con_fecha()?.into_iter().map(|(llave, _)| llave).collect())
    }
    fn listar_con_fecha(&self) -> Resultado<Vec<(String, Option<String>)>> {
        let paginas = self.bucket.list(String::new(), None).map_err(|e| Error::otro(format!("RustFS: {e}")))?;
        Ok(paginas
            .into_iter()
            .flat_map(|p| {
                p.contents.into_iter().map(|o| {
                    let fecha = (!o.last_modified.trim().is_empty()).then_some(o.last_modified);
                    (o.key, fecha)
                })
            })
            .collect())
    }
}

/// Almacén en memoria (pruebas).
#[derive(Default)]
pub struct AlmacenMemoria(pub std::sync::Mutex<std::collections::BTreeMap<String, Vec<u8>>>);

impl AlmacenObjetos for AlmacenMemoria {
    fn subir(&self, llave: &str, datos: &[u8]) -> Resultado<()> {
        self.0.lock().unwrap().insert(llave.into(), datos.to_vec());
        Ok(())
    }
    fn bajar(&self, llave: &str) -> Resultado<Vec<u8>> {
        self.0.lock().unwrap().get(llave).cloned().ok_or_else(|| Error::otro(format!("no existe '{llave}'")))
    }
    fn mover(&self, de: &str, a: &str) -> Resultado<()> {
        let mut m = self.0.lock().unwrap();
        let v = m.remove(de).ok_or_else(|| Error::otro(format!("no existe '{de}'")))?;
        m.insert(a.into(), v);
        Ok(())
    }
    fn borrar(&self, llave: &str) -> Resultado<()> {
        self.0.lock().unwrap().remove(llave);
        Ok(())
    }
    fn listar(&self) -> Resultado<Vec<String>> {
        Ok(self.0.lock().unwrap().keys().cloned().collect())
    }
}

#[cfg(test)]
mod tests {
    /// Cambio de contraseña contra un PostgreSQL desechable (superusuario en la URL):
    /// `DOCU_PRUEBA_PG_ADMIN_URL=postgres://postgres:prueba@127.0.0.1:55439/postgres \
    ///  cargo test -p docu_local -- --ignored cambia_la_contrasena_con_scram`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "requiere DOCU_PRUEBA_PG_ADMIN_URL"]
    async fn cambia_la_contrasena_con_scram() {
        let Ok(url) = std::env::var("DOCU_PRUEBA_PG_ADMIN_URL") else { return };
        let admin = sqlx::postgres::PgPoolOptions::new().max_connections(1).connect(&url).await.unwrap();
        let rol = format!("prueba_scram_{}", uuid::Uuid::now_v7().simple());
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE ROLE {rol} LOGIN PASSWORD 'vieja-contrasena-1'")))
            .execute(&admin)
            .await
            .unwrap();
        let opts: sqlx::postgres::PgConnectOptions = url.parse().unwrap();
        let cfg = crate::config::ConfigRemota {
            pg_host: opts.get_host().to_string(),
            pg_puerto: opts.get_port(),
            pg_base: "postgres".into(),
            pg_ssl_mode: "disable".into(),
            rustfs_endpoint: String::new(),
            rustfs_bucket: String::new(),
            rustfs_access_key: String::new(),
            rustfs_secret_key: String::new(),
            intervalo_min: 60,
            timeout_s: 5,
        };
        let cred = |c: &str| crate::config::CredencialesAnalista { usuario: rol.clone(), contrasena: c.into(), analista: String::new() };
        super::cambiar_contrasena_pg(&cfg, &cred("vieja-contrasena-1"), "nueva contraseña ñ 'x' 2026").await.unwrap();
        let guardada: String = sqlx::query_scalar("SELECT rolpassword FROM pg_authid WHERE rolname = $1")
            .bind(&rol)
            .fetch_one(&admin)
            .await
            .unwrap();
        assert!(guardada.starts_with("SCRAM-SHA-256$4096:"));
        super::cerrar_pg(&super::conectar_pg(&cfg, &cred("nueva contraseña ñ 'x' 2026")).await.unwrap()).await;
        assert!(super::conectar_pg(&cfg, &cred("vieja-contrasena-1")).await.is_err());
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP ROLE {rol}"))).execute(&admin).await.unwrap();
    }

    #[test]
    fn id_de_candado_estable() {
        assert_eq!(super::id_candado("x"), super::id_candado("x"));
        assert_ne!(super::id_candado("fusion_duplicados"), super::id_candado("reconciliar_cedulas"));
    }

    #[tokio::test]
    async fn con_limite_corta_una_operacion_colgada() {
        use std::time::Duration;
        let r = super::con_limite_de(Duration::from_millis(50), "la prueba", std::future::pending::<Result<(), crate::Error>>())
            .await;
        assert!(matches!(r, Err(crate::Error::SinConexion(_))));
        let ok = super::con_limite_de(Duration::from_secs(5), "la prueba", async { Ok::<_, crate::Error>(5) }).await;
        assert_eq!(ok.unwrap(), 5);
    }

    #[tokio::test]
    async fn primer_exito_falla_tres_y_acierta_la_cuarta() {
        use std::cell::Cell;
        use std::time::{Duration, Instant};
        let n = Cell::new(0usize);
        let inicio = Instant::now();
        let r = super::primer_exito(
            Duration::from_millis(500),
            Duration::from_millis(20),
            3,
            super::es_error_definitivo_conexion,
            || {
                let actual = n.get() + 1;
                n.set(actual);
                async move {
                    if actual < 4 {
                        Err(crate::Error::SinConexion("fallo temporal de red".into()))
                    } else {
                        Ok(42)
                    }
                }
            },
        )
        .await;
        assert_eq!(r.unwrap(), 42);
        assert_eq!(n.get(), 4);
        assert!(inicio.elapsed() >= Duration::from_millis(45), "no debe hacer bucle ocupado");
    }

    #[tokio::test]
    async fn primer_exito_salta_intento_colgado() {
        use std::cell::Cell;
        use std::time::Duration;
        let n = Cell::new(0usize);
        let r = super::primer_exito(
            Duration::from_millis(500),
            Duration::from_millis(25),
            3,
            super::es_error_definitivo_conexion,
            || {
                let actual = n.get() + 1;
                n.set(actual);
                async move {
                    if actual == 1 {
                        std::future::pending::<crate::Resultado<i32>>().await
                    } else {
                        Ok(7)
                    }
                }
            },
        )
        .await;
        assert_eq!(r.unwrap(), 7);
        assert_eq!(n.get(), 2);
    }

    #[tokio::test]
    async fn primer_exito_detiene_en_error_definitivo() {
        use std::cell::Cell;
        use std::time::Duration;
        assert!(!super::es_error_definitivo_conexion(&crate::Error::SinConexion("tiempo agotado".into())));
        assert!(super::es_error_definitivo_conexion(&crate::Error::SinConexion(super::CREDENCIALES_RECHAZADAS.into())));
        assert!(super::es_error_definitivo_conexion(&crate::Error::otro("otro")));

        let n = Cell::new(0usize);
        let r = super::primer_exito(
            Duration::from_millis(500),
            Duration::from_millis(20),
            3,
            super::es_error_definitivo_conexion,
            || {
                n.set(n.get() + 1);
                async move { Err::<(), _>(crate::Error::SinConexion(super::CREDENCIALES_RECHAZADAS.into())) }
            },
        )
        .await;
        assert_eq!(n.get(), 1);
        assert!(matches!(r, Err(crate::Error::SinConexion(m)) if m.contains(super::CREDENCIALES_RECHAZADAS)));

        let n2 = Cell::new(0usize);
        let r2 = super::primer_exito(
            Duration::from_millis(500),
            Duration::from_millis(20),
            3,
            super::es_error_definitivo_conexion,
            || {
                n2.set(n2.get() + 1);
                async move { Err::<(), _>(crate::Error::otro("error no reintentable")) }
            },
        )
        .await;
        assert_eq!(n2.get(), 1);
        assert!(matches!(r2, Err(crate::Error::Otro(_))));
    }

    #[tokio::test]
    async fn primer_exito_devuelve_error_sin_pasar_la_ventana() {
        use std::cell::Cell;
        use std::time::{Duration, Instant};
        let n = Cell::new(0usize);
        let inicio = Instant::now();
        let r = super::primer_exito(
            Duration::from_millis(100),
            Duration::from_millis(20),
            3,
            super::es_error_definitivo_conexion,
            || {
                let actual = n.get() + 1;
                n.set(actual);
                async move { Err::<(), _>(crate::Error::SinConexion(format!("tiempo agotado #{actual}"))) }
            },
        )
        .await;
        let transcurrido = inicio.elapsed();
        assert!(n.get() >= 2);
        assert!(transcurrido <= Duration::from_millis(250), "tardó demasiado: {transcurrido:?}");
        assert!(matches!(r, Err(crate::Error::SinConexion(m)) if m.contains("tiempo agotado")));
    }

    #[tokio::test]
    async fn primer_exito_respeta_max_simultaneos() {
        use std::cell::Cell;
        use std::time::Duration;
        struct Guardia<'a>(&'a Cell<usize>);
        impl Drop for Guardia<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() - 1);
            }
        }
        let en_vuelo = Cell::new(0usize);
        let max_visto = Cell::new(0usize);
        let total = Cell::new(0usize);
        let en_vuelo_ref = &en_vuelo;
        let max_visto_ref = &max_visto;
        let total_ref = &total;
        let r = super::primer_exito(
            Duration::from_millis(120),
            Duration::from_millis(15),
            2,
            super::es_error_definitivo_conexion,
            || {
                let actual = en_vuelo_ref.get() + 1;
                en_vuelo_ref.set(actual);
                max_visto_ref.set(max_visto_ref.get().max(actual));
                total_ref.set(total_ref.get() + 1);
                let guardia = Guardia(en_vuelo_ref);
                async move {
                    let _g = guardia;
                    tokio::time::sleep(Duration::from_millis(90)).await;
                    Err::<(), _>(crate::Error::SinConexion("lento".into()))
                }
            },
        )
        .await;
        assert!(r.is_err());
        assert_eq!(en_vuelo.get(), 0);
        assert!(max_visto.get() <= 2, "superó max_simultaneos: {}", max_visto.get());
        assert!(total.get() >= 3, "se esperaban al menos 3 intentos, hubo {}", total.get());
    }
}
