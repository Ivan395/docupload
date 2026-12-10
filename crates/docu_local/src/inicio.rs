//! Creación automática de la base local (D36, sección 12.2).
//!
//! Cada vez que se instala el programa, o si por cualquier razón falta la base SQLite, se crea y se llena
//! con los datos del servidor la primera vez:
//!
//! | Estado encontrado | Qué hace |
//! |---|---|
//! | Existe, abre con la llave y `hidratacion = 'COMPLETA'` | Arranque normal (migraciones locales si hacen falta) |
//! | Existe con `hidratacion = 'LOCAL'` | Arranque normal; la sincronización la une al servidor cuando responde |
//! | No existe | La crea en `docupload.db.nueva`, la hidrata y la renombra de forma atómica |
//! | No abre con la llave, está dañada o quedó incompleta | La aparta (`docupload.db.danada-<fecha>`, nunca se borra) y crea otra |
//!
//! Un candado `hidratacion.lock` evita que la app y el servicio hidraten a la vez.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sqlx::postgres::PgPool;
use sqlx::ConnectOptions;

use crate::crypto::{Llave, ETIQUETA_SQLITE};
use crate::hidratacion::{Avance, ResumenHidratacion};
use crate::perfil::RutasPerfil;
use crate::sqlite::{BaseLocal, LlaveBase};
use crate::{esquema, Error, Resultado};

/// Qué pasó al preparar la base.
#[derive(Debug, Clone)]
pub enum Preparacion {
    /// La base ya existía y estaba completa.
    Existente,
    /// Se creó e hidrató una base nueva. `apartada` es la base anterior movida a un lado, si la había.
    Creada { resumen: ResumenHidratacion, apartada: Option<PathBuf> },
}

/// Candado de un perfil: bloqueo del sistema operativo sobre un archivo. Se libera al soltarse o si el proceso
/// muere (un cierre de golpe no deja el candado tomado).
pub struct Candado(#[allow(dead_code)] std::fs::File);

impl Candado {
    pub fn tomar(ruta: PathBuf) -> Resultado<Self> {
        let mut f = std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(&ruta)?;
        match f.try_lock() {
            Ok(()) => {
                use std::io::{Seek, Write};
                let _ = f.set_len(0);
                let _ = f.seek(std::io::SeekFrom::Start(0));
                let _ = writeln!(f, "{}", std::process::id());
                Ok(Candado(f))
            }
            Err(std::fs::TryLockError::WouldBlock) => Err(Error::EnCurso),
            Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
        }
    }
}

fn con_sufijo(p: &Path, sufijo: &str) -> PathBuf {
    PathBuf::from(format!("{}{}", p.display(), sufijo))
}

fn quitar_con_auxiliares(p: &Path) {
    for s in ["", "-wal", "-shm", "-journal"] {
        let _ = std::fs::remove_file(con_sufijo(p, s));
    }
}

/// En Windows un archivo no se puede renombrar mientras alguien lo tenga abierto, y sqlx cierra las conexiones
/// que se sueltan sin `close()` en su propio hilo, un poco después. Reintenta durante unos dos segundos.
fn renombrar_con_reintentos(origen: &Path, destino: &Path) -> std::io::Result<()> {
    let mut intentos = 0;
    loop {
        match std::fs::rename(origen, destino) {
            Err(e) if intentos < 20 && e.kind() != std::io::ErrorKind::NotFound => {
                intentos += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            r => return r,
        }
    }
}

/// Mueve la base (y sus `-wal`/`-shm`) a `docupload.db.<motivo>-<fecha>`.
pub fn apartar(db: &Path, motivo: &str) -> Resultado<PathBuf> {
    let fecha = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let destino = con_sufijo(db, &format!(".{motivo}-{fecha}"));
    renombrar_con_reintentos(db, &destino)?;
    for s in ["-wal", "-shm"] {
        let aux = con_sufijo(db, s);
        if aux.exists() {
            let _ = renombrar_con_reintentos(&aux, &con_sufijo(&destino, s));
        }
    }
    log::warn!("Base local apartada ({motivo}): {}", destino.display());
    Ok(destino)
}

/// Resultado de mirar la base del perfil sin tocarla.
pub enum Existente {
    /// No hay archivo de base.
    NoExiste,
    /// La base abre con la llave y está completa (o se sembró sin servidor).
    Lista(BaseLocal),
    /// La base abre y el esquema se aplicó, pero `hidratacion` no es COMPLETA ni LOCAL (quedó a medias).
    Incompleta,
}

/// Qué hacer con la base del perfil después de mirarla.
enum Decision {
    Usar(BaseLocal),
    NoHay,
    Apartada(PathBuf),
}

/// Mira la base del perfil. Solo aparta si está incompleta o no abre con la llave; cualquier otro error (p. ej.
/// SQLITE_BUSY porque la app está escribiendo, o E/S pasajera) se devuelve sin tocar el archivo.
async fn revisar_base(db: &Path, llave: &LlaveBase) -> Resultado<Decision> {
    match abrir_existente(db, llave).await {
        Ok(Existente::Lista(base)) => Ok(Decision::Usar(base)),
        Ok(Existente::NoExiste) => Ok(Decision::NoHay),
        Ok(Existente::Incompleta) => {
            log::warn!("La base local quedó incompleta; se aparta y se crea otra.");
            Ok(Decision::Apartada(apartar(db, "incompleta")?))
        }
        Err(Error::LlaveIncorrecta(ruta)) => {
            log::warn!("La base local no abre con la llave de este equipo ({ruta}); se aparta y se crea otra.");
            Ok(Decision::Apartada(apartar(db, "danada")?))
        }
        Err(e) => {
            log::warn!("La base local no se pudo abrir ({e}); no se toca el archivo.");
            Err(e)
        }
    }
}

/// Abre la base del perfil y revisa si está completa. `Err` solo para fallos al abrirla o aplicar el esquema:
/// nunca aparta nada por sí misma.
async fn abrir_existente(db: &Path, llave: &LlaveBase) -> Resultado<Existente> {
    if !db.exists() {
        return Ok(Existente::NoExiste);
    }
    let base = BaseLocal::abrir(db, llave, false).await?;
    let completa = async {
        let mut con = base.escritura.acquire().await?;
        let dispositivo = esquema::estado(&mut *con, "dispositivo")
            .await?
            .and_then(|d| uuid::Uuid::parse_str(&d).ok())
            .unwrap_or_else(uuid::Uuid::now_v7);
        esquema::aplicar_esquema(&mut con, &dispositivo).await?;
        Ok::<_, Error>(matches!(
            esquema::estado(&mut *con, "hidratacion").await?.as_deref(),
            Some(esquema::HIDRATACION_COMPLETA | esquema::HIDRATACION_LOCAL)
        ))
    }
    .await;
    match completa {
        Ok(true) => Ok(Existente::Lista(base)),
        Ok(false) => {
            base.cerrar().await;
            Ok(Existente::Incompleta)
        }
        Err(e) => {
            // Cerrar antes de devolver el error: quien llama aparta el archivo y en Windows no puede si sigue abierto.
            base.cerrar().await;
            Err(e)
        }
    }
}

/// Prepara la base local del perfil (D36). `conectar` abre la conexión al servidor solo si hace falta.
pub async fn preparar_base_local<F, Fut>(
    rutas: &RutasPerfil,
    dek: &Llave,
    conectar: F,
    progreso: &(dyn Fn(Avance) + Send + Sync),
) -> Resultado<(BaseLocal, Preparacion)>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Resultado<PgPool>>,
{
    rutas.preparar()?;
    let llave = LlaveBase::new(*dek.derivar(ETIQUETA_SQLITE).bytes());
    let db = rutas.db();

    let mut apartada = None;
    match revisar_base(&db, &llave).await? {
        Decision::Usar(base) => return Ok((base, Preparacion::Existente)),
        Decision::NoHay => {}
        Decision::Apartada(ruta) => apartada = Some(ruta),
    }

    let _candado = Candado::tomar(rutas.candado("hidratacion"))?;
    // Otra instancia pudo terminar mientras esperábamos.
    match revisar_base(&db, &llave).await? {
        Decision::Usar(base) => return Ok((base, Preparacion::Existente)),
        Decision::NoHay => {}
        Decision::Apartada(ruta) => apartada = Some(ruta),
    }

    let pg = conectar().await?;
    let nueva = rutas.db_nueva();
    quitar_con_auxiliares(&nueva);
    let resumen = {
        let base = BaseLocal::abrir(&nueva, &llave, true).await?;
        let r = async {
            let mut con = base.escritura.acquire().await?;
            esquema::aplicar_esquema(&mut con, &uuid::Uuid::now_v7()).await?;
            let r = crate::hidratacion::hidratar(&mut con, &pg, progreso, false).await?;
            sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)").execute(&mut *con).await?;
            Ok::<_, Error>(r)
        }
        .await;
        base.cerrar().await;
        match r {
            Ok(r) => r,
            Err(e) => {
                quitar_con_auxiliares(&nueva);
                return Err(e);
            }
        }
    };
    crate::remoto::cerrar_pg(&pg).await;
    renombrar_con_reintentos(&nueva, &db)?;
    for s in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(con_sufijo(&nueva, s));
    }
    let base = BaseLocal::abrir(&db, &llave, false).await?;
    log::info!("Base local creada e hidratada: {} filas.", resumen.total_filas());
    Ok((base, Preparacion::Creada { resumen, apartada }))
}

/// ¿La base es la creada sin servidor (`hidratacion = 'LOCAL'`)? La sincronización la une al servidor después.
pub async fn es_local(base: &BaseLocal) -> Resultado<bool> {
    Ok(esquema::estado(&base.lectura, "hidratacion").await?.as_deref() == Some(esquema::HIDRATACION_LOCAL))
}

/// Copia la base PostgreSQL anterior de este equipo a `con`. Si no se puede leer, la base queda vacía y se avisa.
async fn sembrar(
    con: &mut sqlx::SqliteConnection,
    opciones: sqlx::postgres::PgConnectOptions,
    progreso: &(dyn Fn(Avance) + Send + Sync),
) -> u64 {
    let conexion = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(10))
        .connect_with(opciones);
    let pool = match crate::remoto::con_limite_de(Duration::from_secs(20), "la conexión a la base anterior", conexion).await {
        Ok(p) => p,
        Err(e) => {
            log::warn!("No se pudo abrir la base anterior ({e}); la base local se crea vacía.");
            return 0;
        }
    };
    let r = crate::hidratacion::sembrar_desde_pg(con, &pool, progreso).await;
    crate::remoto::cerrar_pg(&pool).await;
    match r {
        Ok(n) => n,
        Err(e) => {
            log::warn!("No se pudo copiar la base anterior ({e}); la base local se crea vacía.");
            0
        }
    }
}

/// Opciones de conexión a la base PostgreSQL anterior de este equipo (la de `db_config.json`), para sembrar la
/// base local cuando no hay servidor central.
pub fn opciones_semilla(host: &str, puerto: u16, base: &str, usuario: &str, contrasena: &str) -> sqlx::postgres::PgConnectOptions {
    sqlx::postgres::PgConnectOptions::new()
        .host(host)
        .port(puerto)
        .database(base)
        .username(usuario)
        .password(contrasena)
        .ssl_mode(sqlx::postgres::PgSslMode::Prefer)
        .application_name("docupload-semilla")
        .log_slow_statements(log::LevelFilter::Debug, std::time::Duration::from_secs(5))
}

/// Crea la base local sin el servidor central (D36 sin conexión): esquema vacío, o sembrado desde la base
/// PostgreSQL anterior de este equipo si `semilla` se puede usar. Queda con `hidratacion = 'LOCAL'`: al volver
/// el servidor, la sincronización sube lo hecho aquí y la llena con los datos del servidor.
pub async fn crear_base_sin_servidor(
    rutas: &RutasPerfil,
    dek: &Llave,
    semilla: Option<sqlx::postgres::PgConnectOptions>,
    progreso: &(dyn Fn(Avance) + Send + Sync),
) -> Resultado<(BaseLocal, u64)> {
    rutas.preparar()?;
    let llave = LlaveBase::new(*dek.derivar(ETIQUETA_SQLITE).bytes());
    let db = rutas.db();

    match revisar_base(&db, &llave).await? {
        Decision::Usar(base) => return Ok((base, 0)),
        Decision::NoHay | Decision::Apartada(_) => {}
    }

    let _candado = Candado::tomar(rutas.candado("hidratacion"))?;
    // Otra instancia pudo terminar mientras esperábamos.
    match revisar_base(&db, &llave).await? {
        Decision::Usar(base) => return Ok((base, 0)),
        Decision::NoHay | Decision::Apartada(_) => {}
    }

    let nueva = rutas.db_nueva();
    quitar_con_auxiliares(&nueva);
    let base = match BaseLocal::abrir(&nueva, &llave, true).await {
        Ok(b) => b,
        Err(e) => {
            quitar_con_auxiliares(&nueva);
            return Err(e);
        }
    };
    let r = async {
        let mut con = base.escritura.acquire().await?;
        esquema::aplicar_esquema(&mut con, &uuid::Uuid::now_v7()).await?;
        let filas = match semilla {
            Some(opciones) => sembrar(&mut con, opciones, progreso).await,
            None => 0,
        };
        esquema::fijar_estado(&mut *con, "hidratacion", Some(esquema::HIDRATACION_LOCAL)).await?;
        sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)").execute(&mut *con).await?;
        Ok::<_, Error>(filas)
    }
    .await;
    base.cerrar().await;
    let filas = match r {
        Ok(n) => n,
        Err(e) => {
            quitar_con_auxiliares(&nueva);
            return Err(e);
        }
    };
    if let Err(e) = renombrar_con_reintentos(&nueva, &db) {
        quitar_con_auxiliares(&nueva);
        return Err(e.into());
    }
    for s in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(con_sufijo(&nueva, s));
    }
    let base = BaseLocal::abrir(&db, &llave, false).await?;
    log::info!("Base local creada sin servidor ({filas} filas copiadas de la base anterior de este equipo).");
    Ok((base, filas))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candado_exclusivo_y_libre_al_soltar() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path().join("h.lock");
        let c = Candado::tomar(r.clone()).unwrap();
        assert!(matches!(Candado::tomar(r.clone()), Err(Error::EnCurso)));
        drop(c);
        assert!(Candado::tomar(r.clone()).is_ok(), "al soltarlo queda libre");
        // Un archivo que sobró de un proceso caído no bloquea.
        let r2 = d.path().join("viejo.lock");
        std::fs::write(&r2, "12345\n").unwrap();
        assert!(Candado::tomar(r2).is_ok(), "un archivo sobrante no bloquea");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sin_servidor_no_deja_base_a_medias_y_aparta_la_danada() {
        let d = tempfile::tempdir().unwrap();
        let rutas = RutasPerfil::new(d.path());
        let dek = Llave::aleatoria();
        let sin_red = || async { Err::<PgPool, _>(Error::SinConexion("prueba".into())) };
        let r = preparar_base_local(&rutas, &dek, sin_red, &|_| {}).await;
        assert!(matches!(r, Err(Error::SinConexion(_))));
        assert!(!rutas.db().exists() && !rutas.db_nueva().exists());
        // Base existente con otra llave: se aparta, no se borra.
        std::fs::write(rutas.db(), vec![7u8; 4096]).unwrap();
        let r = preparar_base_local(&rutas, &dek, sin_red, &|_| {}).await;
        assert!(matches!(r, Err(Error::SinConexion(_))));
        let apartadas: Vec<_> = std::fs::read_dir(rutas.db_dir())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".danada-"))
            .collect();
        assert_eq!(apartadas.len(), 1);
        assert!(Candado::tomar(rutas.candado("hidratacion")).is_ok(), "el candado quedó libre");
    }

    /// Hidratación de punta a punta contra un PostgreSQL con `scripts/servidor/05_funciones_sync.sql` aplicado
    /// (una copia desechable del servidor central, nunca el servidor real). Ejemplo:
    /// `DOCU_PRUEBA_PG_URL=postgres://analista_banana:...@127.0.0.1:55439/firma_fiscal_acd \
    ///  cargo test -p docu_local -- --ignored hidrata_desde_servidor_de_prueba --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "requiere DOCU_PRUEBA_PG_URL"]
    async fn hidrata_desde_servidor_de_prueba() {
        let Ok(url) = std::env::var("DOCU_PRUEBA_PG_URL") else { return };
        let d = tempfile::tempdir().unwrap();
        let rutas = RutasPerfil::new(d.path());
        let dek = Llave::aleatoria();
        let conectar = || async move {
            sqlx::postgres::PgPoolOptions::new().max_connections(2).connect(&url).await.map_err(Error::from)
        };
        let inicio = std::time::Instant::now();
        let (base, prep) = preparar_base_local(&rutas, &dek, conectar, &|_| {}).await.unwrap();
        let Preparacion::Creada { resumen, apartada } = prep else { panic!("debía crearse") };
        assert!(apartada.is_none());
        println!(
            "{} filas, {} versiones, {} archivos pendientes, cursor {} en {:?}",
            resumen.total_filas(),
            resumen.versiones,
            resumen.archivos_pendientes,
            resumen.cursor_xid,
            inicio.elapsed()
        );
        assert!(resumen.total_filas() > 0);
        // La hidratación no deja nada en la cola de salida (no se re-sube lo que bajó).
        let en_cola: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_salida").fetch_one(&base.lectura).await.unwrap();
        assert_eq!(en_cola, 0);
        let fk: Vec<sqlx::sqlite::SqliteRow> = sqlx::query("PRAGMA foreign_key_check").fetch_all(&base.lectura).await.unwrap();
        assert!(fk.is_empty(), "{} filas violan llaves foráneas", fk.len());
        base.cerrar().await;
        // Segunda apertura: usa la base existente, sin servidor.
        let sin_red = || async { Err::<PgPool, _>(Error::SinConexion("prueba".into())) };
        let (base, prep) = preparar_base_local(&rutas, &dek, sin_red, &|_| {}).await.unwrap();
        assert!(matches!(prep, Preparacion::Existente));
        base.cerrar().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn crea_base_sin_servidor_y_la_acepta() {
        let d = tempfile::tempdir().unwrap();
        let rutas = RutasPerfil::new(d.path());
        let dek = Llave::aleatoria();
        let (base, filas) = crear_base_sin_servidor(&rutas, &dek, None, &|_| {}).await.unwrap();
        assert_eq!(filas, 0);
        assert!(es_local(&base).await.unwrap());
        sqlx::query("INSERT INTO clientes (nombre) VALUES ('ACME')").execute(&base.escritura).await.unwrap();
        let en_cola: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_salida WHERE tabla = 'clientes'")
            .fetch_one(&base.lectura)
            .await
            .unwrap();
        assert_eq!(en_cola, 1, "lo que se hace aquí se captura para subirlo después");
        base.cerrar().await;

        // Segunda llamada: se abre la misma base, sin crear otra ni apartar nada.
        let (base, filas) = crear_base_sin_servidor(&rutas, &dek, None, &|_| {}).await.unwrap();
        assert_eq!(filas, 0);
        assert!(es_local(&base).await.unwrap());
        let clientes: i64 = sqlx::query_scalar("SELECT count(*) FROM clientes").fetch_one(&base.lectura).await.unwrap();
        assert_eq!(clientes, 1);
        base.cerrar().await;
        let sobrantes = std::fs::read_dir(rutas.db_dir())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".danada") || e.file_name().to_string_lossy().contains(".incompleta"))
            .count();
        assert_eq!(sobrantes, 0);
        assert!(!rutas.db_nueva().exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn semilla_inaccesible_deja_base_vacia() {
        let d = tempfile::tempdir().unwrap();
        let rutas = RutasPerfil::new(d.path());
        let dek = Llave::aleatoria();
        let semilla = sqlx::postgres::PgConnectOptions::new().host("127.0.0.1").port(1).username("x").database("x");
        let (base, filas) = crear_base_sin_servidor(&rutas, &dek, Some(semilla), &|_| {}).await.unwrap();
        assert_eq!(filas, 0);
        assert!(es_local(&base).await.unwrap());
        let clientes: i64 = sqlx::query_scalar("SELECT count(*) FROM clientes").fetch_one(&base.lectura).await.unwrap();
        assert_eq!(clientes, 0);
        base.cerrar().await;
    }

    /// Cuenta los archivos apartados de la base (`docupload.db.<motivo>-<fecha>`) que contienen `marca`.
    fn apartadas(rutas: &RutasPerfil, marca: &str) -> usize {
        std::fs::read_dir(rutas.db_dir())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(marca))
            .count()
    }

    /// Base completa mientras otra conexión tiene una escritura abierta (candado ocupado): no se aparta. Puede
    /// fallar con SQLITE_BUSY tras el busy_timeout, pero el archivo sigue en su ruta.
    #[tokio::test(flavor = "multi_thread")]
    async fn base_completa_con_candado_ocupado_no_se_aparta() {
        let d = tempfile::tempdir().unwrap();
        let rutas = RutasPerfil::new(d.path());
        let dek = Llave::aleatoria();
        let llave = LlaveBase::new(*dek.derivar(ETIQUETA_SQLITE).bytes());
        let (base, _) = crear_base_sin_servidor(&rutas, &dek, None, &|_| {}).await.unwrap();
        esquema::fijar_estado(&base.escritura, "hidratacion", Some(esquema::HIDRATACION_COMPLETA)).await.unwrap();
        base.cerrar().await;

        // Otro proceso (la app) escribe y mantiene el candado de escritura.
        let otra = BaseLocal::abrir(&rutas.db(), &llave, false).await.unwrap();
        let mut con = otra.escritura.acquire().await.unwrap();
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *con).await.unwrap();
        esquema::fijar_estado(&mut *con, "prueba_candado", Some("1")).await.unwrap();

        let sin_red = || async { Err::<PgPool, _>(Error::SinConexion("prueba".into())) };
        let r = preparar_base_local(&rutas, &dek, sin_red, &|_| {}).await;
        assert!(!matches!(r, Ok((_, Preparacion::Creada { .. }))), "no debe crear una base nueva");
        if let Err(e) = &r {
            assert!(!matches!(e, Error::LlaveIncorrecta(_)), "un candado ocupado no es llave incorrecta: {e}");
        }
        if let Ok((b, _)) = r {
            b.cerrar().await;
        }
        assert!(rutas.db().exists(), "la base sigue en su ruta");
        assert_eq!(apartadas(&rutas, ".incompleta-") + apartadas(&rutas, ".danada-"), 0);

        sqlx::query("ROLLBACK").execute(&mut *con).await.unwrap();
        drop(con);
        otra.cerrar().await;
    }

    /// Base sin `hidratacion` (a medias): `abrir_existente` la reporta como incompleta y solo entonces se aparta.
    #[tokio::test(flavor = "multi_thread")]
    async fn base_sin_hidratacion_es_incompleta_y_se_aparta() {
        let d = tempfile::tempdir().unwrap();
        let rutas = RutasPerfil::new(d.path());
        let dek = Llave::aleatoria();
        let llave = LlaveBase::new(*dek.derivar(ETIQUETA_SQLITE).bytes());
        let (base, _) = crear_base_sin_servidor(&rutas, &dek, None, &|_| {}).await.unwrap();
        sqlx::query("DELETE FROM sync_estado WHERE clave = 'hidratacion'").execute(&base.escritura).await.unwrap();
        base.cerrar().await;

        assert!(matches!(abrir_existente(&rutas.db(), &llave).await.unwrap(), Existente::Incompleta));
        assert!(rutas.db().exists(), "mirar la base no la aparta");
        assert_eq!(apartadas(&rutas, ".incompleta-"), 0);

        let sin_red = || async { Err::<PgPool, _>(Error::SinConexion("prueba".into())) };
        let r = preparar_base_local(&rutas, &dek, sin_red, &|_| {}).await;
        assert!(matches!(r, Err(Error::SinConexion(_))));
        assert_eq!(apartadas(&rutas, ".incompleta-"), 1);
        assert!(!rutas.db().exists(), "la base apartada ya no está en su ruta");
    }

    /// Siembra desde una base PostgreSQL anterior real (copia, nunca la original):
    /// `DOCU_PRUEBA_SEMILLA_URL=postgres://usuario:…@127.0.0.1:5432/base_anterior \
    ///  cargo test -p docu_local -- --ignored siembra_desde_base_anterior --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "requiere DOCU_PRUEBA_SEMILLA_URL"]
    async fn siembra_desde_base_anterior() {
        use std::str::FromStr;
        let Ok(url) = std::env::var("DOCU_PRUEBA_SEMILLA_URL") else { return };
        let opciones = sqlx::postgres::PgConnectOptions::from_str(&url).unwrap();
        let d = tempfile::tempdir().unwrap();
        let rutas = RutasPerfil::new(d.path());
        let dek = Llave::aleatoria();
        let (base, filas) = crear_base_sin_servidor(&rutas, &dek, Some(opciones), &|_| {}).await.unwrap();
        println!("{filas} filas sembradas");
        assert!(filas > 0);
        let en_cola: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_salida").fetch_one(&base.lectura).await.unwrap();
        assert_eq!(en_cola, 0, "lo sembrado no se encola");
        base.cerrar().await;
    }

    /// Une una base creada sin servidor con un PostgreSQL desechable:
    /// `DOCU_PRUEBA_PG_URL=postgres://analista_banana:…@127.0.0.1:55439/firma_fiscal_acd \
    ///  cargo test -p docu_local -- --ignored base_local_se_integra_al_servidor --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "requiere DOCU_PRUEBA_PG_URL"]
    async fn base_local_se_integra_al_servidor() {
        let Ok(url) = std::env::var("DOCU_PRUEBA_PG_URL") else { return };
        let d = tempfile::tempdir().unwrap();
        let rutas = RutasPerfil::new(d.path());
        let dek = Llave::aleatoria();
        let (base, _) = crear_base_sin_servidor(&rutas, &dek, None, &|_| {}).await.unwrap();
        let nombre = format!("PRUEBA LOCAL {}", uuid::Uuid::now_v7());
        sqlx::query("INSERT INTO clientes (nombre) VALUES (?)").bind(nombre.as_str()).execute(&base.escritura).await.unwrap();
        let pg = sqlx::postgres::PgPoolOptions::new().max_connections(2).connect(&url).await.unwrap();
        let boveda = crate::boveda::Boveda::new(rutas.boveda(), &dek);
        let almacen: std::sync::Arc<dyn crate::remoto::AlmacenObjetos> =
            std::sync::Arc::new(crate::remoto::AlmacenMemoria::default());
        let subido = crate::sync::subir_pendientes(&base, &pg, almacen, &boveda).await.unwrap();
        println!("{subido:?}");
        assert_eq!(crate::sync::pendientes_locales(&base).await.unwrap(), 0);
        let mut con = base.escritura.acquire().await.unwrap();
        let hid = crate::hidratacion::hidratar(&mut con, &pg, &|_| {}, true).await.unwrap();
        println!("{} filas tras reemplazar", hid.total_filas());
        drop(con);
        assert_eq!(esquema::estado(&base.lectura, "hidratacion").await.unwrap().as_deref(), Some(esquema::HIDRATACION_COMPLETA));
        // El servidor guarda los nombres en mayúsculas.
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM clientes WHERE nombre = upper(?)")
            .bind(nombre.as_str())
            .fetch_one(&base.lectura)
            .await
            .unwrap();
        assert_eq!(n, 1);
        crate::remoto::cerrar_pg(&pg).await;
        base.cerrar().await;
    }
}
