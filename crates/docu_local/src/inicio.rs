//! Creación automática de la base local (D36, sección 12.2).
//!
//! Cada vez que se instala el programa, o si por cualquier razón falta la base SQLite, se crea y se llena
//! con los datos del servidor la primera vez:
//!
//! | Estado encontrado | Qué hace |
//! |---|---|
//! | Existe, abre con la llave y `hidratacion = 'COMPLETA'` | Arranque normal (migraciones locales si hacen falta) |
//! | No existe | La crea en `docupload.db.nueva`, la hidrata y la renombra de forma atómica |
//! | No abre con la llave, está dañada o quedó incompleta | La aparta (`docupload.db.danada-<fecha>`, nunca se borra) y crea otra |
//!
//! Un candado `hidratacion.lock` evita que la app y el servicio hidraten a la vez.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use sqlx::postgres::PgPool;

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

/// Candado de un perfil; se libera al soltarse.
pub struct Candado(PathBuf);

impl Candado {
    pub fn tomar(ruta: PathBuf, vencimiento: Duration) -> Resultado<Self> {
        for _ in 0..2 {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&ruta) {
                Ok(mut f) => {
                    use std::io::Write;
                    let _ = writeln!(f, "{}", std::process::id());
                    return Ok(Candado(ruta));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let viejo = std::fs::metadata(&ruta)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| SystemTime::now().duration_since(t).ok())
                        .is_some_and(|d| d > vencimiento);
                    if viejo {
                        let _ = std::fs::remove_file(&ruta);
                        continue;
                    }
                    return Err(Error::EnCurso);
                }
                Err(e) => return Err(e.into()),
            }
        }
        Err(Error::EnCurso)
    }
}

impl Drop for Candado {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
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

/// Abre la base del perfil si existe y está completa. `Ok(None)` si no existe; `Err` si no sirve.
async fn abrir_existente(db: &Path, llave: &LlaveBase) -> Resultado<Option<BaseLocal>> {
    if !db.exists() {
        return Ok(None);
    }
    let base = BaseLocal::abrir(db, llave, false).await?;
    let completa = async {
        let mut con = base.escritura.acquire().await?;
        let dispositivo = esquema::estado(&mut *con, "dispositivo")
            .await?
            .and_then(|d| uuid::Uuid::parse_str(&d).ok())
            .unwrap_or_else(uuid::Uuid::now_v7);
        esquema::aplicar_esquema(&mut con, &dispositivo).await?;
        Ok::<_, Error>(esquema::estado(&mut *con, "hidratacion").await?.as_deref() == Some("COMPLETA"))
    }
    .await;
    match completa {
        Ok(true) => Ok(Some(base)),
        Ok(false) => {
            base.cerrar().await;
            Err(Error::otro("la base local quedó a medio llenar"))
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
    match abrir_existente(&db, &llave).await {
        Ok(Some(base)) => return Ok((base, Preparacion::Existente)),
        Ok(None) => {}
        Err(e) => {
            let motivo = if matches!(e, Error::LlaveIncorrecta(_)) { "danada" } else { "incompleta" };
            log::warn!("La base local no se puede usar ({e}); se crea una nueva.");
            apartada = Some(apartar(&db, motivo)?);
        }
    }

    let _candado = Candado::tomar(rutas.candado("hidratacion"), Duration::from_secs(2 * 3600))?;
    // Otra instancia pudo terminar mientras esperábamos.
    if let Ok(Some(base)) = abrir_existente(&db, &llave).await {
        return Ok((base, Preparacion::Existente));
    }

    let pg = conectar().await?;
    let nueva = rutas.db_nueva();
    quitar_con_auxiliares(&nueva);
    let resumen = {
        let base = BaseLocal::abrir(&nueva, &llave, true).await?;
        let r = async {
            let mut con = base.escritura.acquire().await?;
            esquema::aplicar_esquema(&mut con, &uuid::Uuid::now_v7()).await?;
            let r = crate::hidratacion::hidratar(&mut con, &pg, progreso).await?;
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
    pg.close().await;
    renombrar_con_reintentos(&nueva, &db)?;
    for s in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(con_sufijo(&nueva, s));
    }
    let base = BaseLocal::abrir(&db, &llave, false).await?;
    log::info!("Base local creada e hidratada: {} filas.", resumen.total_filas());
    Ok((base, Preparacion::Creada { resumen, apartada }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candado_exclusivo_y_vencido() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path().join("h.lock");
        let c = Candado::tomar(r.clone(), Duration::from_secs(3600)).unwrap();
        assert!(matches!(Candado::tomar(r.clone(), Duration::from_secs(3600)), Err(Error::EnCurso)));
        assert!(Candado::tomar(r.clone(), Duration::from_secs(0)).is_ok(), "un candado vencido se reemplaza");
        drop(c);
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
        assert!(!rutas.candado("hidratacion").exists());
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
}
