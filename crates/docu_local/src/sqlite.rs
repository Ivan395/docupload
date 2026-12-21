//! Base SQLite cifrada con SQLCipher (7.1, 7.2).
//!
//! - La llave es cruda (32 bytes derivados de la DEK con HKDF): `PRAGMA key = "x'…'"`, sin KDF de SQLCipher.
//! - Dos pools: **escritura con 1 conexión** (evita `SQLITE_BUSY` entre escritores) y lectura con varias.
//! - Pragmas: `journal_mode=WAL; synchronous=NORMAL; foreign_keys=ON; busy_timeout=60000; temp_store=MEMORY`.
//! - [`verificar_cifrado`] comprueba que el archivo **no** empiece con `SQLite format 3\0`: protege contra
//!   enlazar por error un SQLite sin cifrado (riesgo 1).

use std::path::{Path, PathBuf};
use std::time::Duration;

use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions, SqliteSynchronous,
};
use zeroize::Zeroizing;

use crate::{Error, Resultado};

/// Encabezado de un archivo SQLite sin cifrar.
pub const ENCABEZADO_SQLITE_EN_CLARO: &[u8; 16] = b"SQLite format 3\0";

/// Llave cruda de la base (32 bytes). Se borra de memoria al soltarse.
#[derive(Clone)]
pub struct LlaveBase(Zeroizing<[u8; 32]>);

impl LlaveBase {
    pub fn new(bytes: [u8; 32]) -> Self {
        LlaveBase(Zeroizing::new(bytes))
    }

    pub fn bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Valor del `PRAGMA key` en formato de llave cruda de SQLCipher.
    fn pragma(&self) -> Zeroizing<String> {
        Zeroizing::new(format!("\"x'{}'\"", hex::encode_upper(*self.0)))
    }
}

impl std::fmt::Debug for LlaveBase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LlaveBase(**oculta**)")
    }
}

/// Base local abierta: pool de escritura (1 conexión) y pool de lectura.
#[derive(Clone, Debug)]
pub struct BaseLocal {
    pub ruta: PathBuf,
    pub escritura: SqlitePool,
    pub lectura: SqlitePool,
}

fn opciones(ruta: &Path, llave: &LlaveBase, crear: bool, solo_lectura: bool) -> Resultado<SqliteConnectOptions> {
    // Ruta como archivo, nunca como URL: en Windows la ruta canónica empieza con `\\?\` y `?` se leía como el
    // inicio de los parámetros de la URL ("unknown query parameter"), así que la tarea de sincronización no abría
    // la base.
    let o = SqliteConnectOptions::new()
        .filename(ruta)
        // `key` debe ser el primer pragma: sqlx lo reserva en primer lugar para SQLCipher.
        .pragma("key", llave.pragma().to_string())
        .create_if_missing(crear)
        .read_only(solo_lectura)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true)
        .busy_timeout(Duration::from_secs(60))
        .pragma("temp_store", "MEMORY")
        // `REGEXP` (sintaxis del crate `regex`): reemplaza a `~*` de PostgreSQL.
        .with_regexp();
    Ok(o)
}

/// Opciones de pool comunes: cada conexión nueva registra las funciones SQL propias ([`crate::funciones`]).
fn pool_opciones() -> SqlitePoolOptions {
    SqlitePoolOptions::new().after_connect(|con, _meta| {
        Box::pin(async move {
            let mut h = con.lock_handle().await?;
            // SAFETY: el handle es válido y está bloqueado por este hilo mientras se registran las funciones.
            unsafe { crate::funciones::registrar(h.as_raw_handle().as_ptr()) }
                .map_err(|e| sqlx::Error::Configuration(e.into()))
        })
    })
}

impl BaseLocal {
    /// Abre (o crea, si `crear`) la base cifrada. Verifica la llave con una lectura y el encabezado cifrado.
    pub async fn abrir(ruta: &Path, llave: &LlaveBase, crear: bool) -> Resultado<Self> {
        if let Some(padre) = ruta.parent()
            && !padre.as_os_str().is_empty() {
                std::fs::create_dir_all(padre)?;
                crate::permisos::carpeta_privada(padre);
            }
        let escritura = pool_opciones()
            .max_connections(1)
            .min_connections(1)
            .connect_with(opciones(ruta, llave, crear, false)?)
            .await
            .map_err(|e| traducir_error_apertura(ruta, e))?;
        let lectura = async {
            // Una lectura real comprueba la llave: con una llave incorrecta falla con "file is not a database".
            sqlx::query("SELECT count(*) FROM sqlite_master")
                .execute(&escritura)
                .await
                .map_err(|e| traducir_error_apertura(ruta, e))?;
            verificar_cifrado(ruta)?;
            crate::permisos::archivo_privado(ruta);
            Ok::<_, Error>(
                pool_opciones()
                    .max_connections(4)
                    .connect_with(opciones(ruta, llave, false, false)?)
                    .await?,
            )
        }
        .await;
        match lectura {
            Ok(lectura) => Ok(BaseLocal { ruta: ruta.to_path_buf(), escritura, lectura }),
            Err(e) => {
                // Cerrar antes de devolver el error: en Windows el archivo abierto no se puede apartar.
                escritura.close().await;
                Err(e)
            }
        }
    }

    /// Cierra los dos pools (necesario antes de renombrar o mover el archivo).
    pub async fn cerrar(&self) {
        self.lectura.close().await;
        self.escritura.close().await;
    }
}

/// Espera máxima de la app por el candado de escritura: la sincronización aplica bajadas grandes en una sola
/// transacción y la app no debe fallar con `SQLITE_BUSY` mientras tanto.
pub const ESPERA_ESCRITURA_APP: Duration = Duration::from_secs(120);

/// Llave de la base local derivada de la DEK del perfil.
pub fn llave_de_base(dek: &crate::crypto::Llave) -> LlaveBase {
    LlaveBase::new(*dek.derivar(crate::crypto::ETIQUETA_SQLITE).bytes())
}

/// Pool de la interfaz: varias conexiones de lectura y escritura sobre la base ya creada.
///
/// La app llama a la base desde muchos hilos que retienen su conexión durante una operación completa (como hacía
/// con PostgreSQL), así que no puede compartir un único escritor. SQLite en WAL admite lectores simultáneos y un
/// escritor a la vez: los demás esperan hasta [`ESPERA_ESCRITURA_APP`]. Las transacciones empiezan con
/// `BEGIN IMMEDIATE` para que la espera ocurra al empezar y no al primer `UPDATE`.
pub async fn pool_app(ruta: &Path, llave: &LlaveBase, conexiones: u32) -> Resultado<SqlitePool> {
    if !ruta.exists() {
        return Err(Error::otro(format!("La base local '{}' no existe.", ruta.display())));
    }
    let o = opciones(ruta, llave, false, false)?.busy_timeout(ESPERA_ESCRITURA_APP);
    let pool = pool_opciones()
        .max_connections(conexiones.max(1))
        .min_connections(1)
        .acquire_timeout(ESPERA_ESCRITURA_APP)
        .connect_with(o)
        .await
        .map_err(|e| traducir_error_apertura(ruta, e))?;
    verificar_cifrado(ruta)?;
    Ok(pool)
}

/// ¿La conexión quedó con una transacción abierta? (p. ej. un hilo que entró en pánico a la mitad).
pub async fn en_transaccion(con: &mut sqlx::SqliteConnection) -> bool {
    match con.lock_handle().await {
        // SAFETY: el handle es válido mientras se tiene el candado de la conexión.
        Ok(mut h) => unsafe { libsqlite3_sys::sqlite3_get_autocommit(h.as_raw_handle().as_ptr()) == 0 },
        Err(_) => false,
    }
}

fn traducir_error_apertura(ruta: &Path, e: sqlx::Error) -> Error {
    let texto = e.to_string();
    if texto.contains("file is not a database") || texto.contains("not a database") {
        Error::LlaveIncorrecta(ruta.display().to_string())
    } else {
        Error::Sql(e)
    }
}

/// Falla si el archivo existe y empieza como un SQLite en claro.
pub fn verificar_cifrado(ruta: &Path) -> Resultado<()> {
    use std::io::Read;
    let mut f = match std::fs::File::open(ruta) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let mut enc = [0u8; 16];
    let n = f.read(&mut enc)?;
    if n == 16 && &enc == ENCABEZADO_SQLITE_EN_CLARO {
        return Err(Error::otro(format!(
            "La base '{}' NO está cifrada: el programa se compiló sin SQLCipher.",
            ruta.display()
        )));
    }
    Ok(())
}

/// Versión de SQLCipher enlazada (`None` si el SQLite enlazado no es SQLCipher).
pub async fn version_sqlcipher(base: &BaseLocal) -> Resultado<Option<String>> {
    let v: Option<String> = sqlx::query_scalar("PRAGMA cipher_version")
        .fetch_optional(&base.lectura)
        .await?;
    Ok(v.filter(|s| !s.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn llave(b: u8) -> LlaveBase {
        LlaveBase::new([b; 32])
    }

    /// Genera `compat_0614/base_sqlcipher.db` con el SQLCipher de v0.6.14 (OpenSSL 3). Se corrió una vez antes de
    /// actualizar OpenSSL; no hace falta volver a correrla.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "genera el archivo de compatibilidad; solo se usó con v0.6.14"]
    async fn generar_base_de_compatibilidad() {
        let ruta = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/compat_0614/base_sqlcipher.db");
        let _ = std::fs::remove_file(&ruta);
        let b = BaseLocal::abrir(&ruta, &llave(7), true).await.unwrap();
        sqlx::query("CREATE TABLE t (x TEXT)").execute(&b.escritura).await.unwrap();
        sqlx::query("INSERT INTO t VALUES ('hola-0614')").execute(&b.escritura).await.unwrap();
        sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)").execute(&b.escritura).await.unwrap();
        b.cerrar().await;
    }

    /// Una base cifrada por v0.6.14 (SQLCipher con OpenSSL 3) se abre con las librerías actuales.
    #[tokio::test(flavor = "multi_thread")]
    async fn abre_la_base_de_la_version_0_6_14() {
        let dir = tempfile::tempdir().unwrap();
        let ruta = dir.path().join("docupload.db");
        std::fs::write(&ruta, include_bytes!("compat_0614/base_sqlcipher.db")).unwrap();
        let b = BaseLocal::abrir(&ruta, &llave(7), false).await.unwrap();
        let x: String = sqlx::query_scalar("SELECT x FROM t").fetch_one(&b.lectura).await.unwrap();
        assert_eq!(x, "hola-0614");
        b.cerrar().await;
        assert!(BaseLocal::abrir(&ruta, &llave(8), false).await.is_err(), "con otra llave no abre");
    }

    /// Una ruta con `?`, `#` o `%` (como `\\?\C:\…` en Windows) se abre como archivo, no como URL.
    #[tokio::test(flavor = "multi_thread")]
    async fn abre_rutas_con_caracteres_de_url() {
        let dir = tempfile::tempdir().unwrap();
        // Windows no admite `?` en un nombre de carpeta: allá el `?` llega con el prefijo verbatim `\\?\`.
        #[cfg(windows)]
        let ruta = {
            let carpeta = dir.path().join("a#b%20");
            std::fs::create_dir_all(&carpeta).unwrap();
            let canonica = std::fs::canonicalize(&carpeta).unwrap();
            assert!(canonica.to_string_lossy().starts_with(r"\\?\"), "se esperaba una ruta verbatim");
            canonica.join("docupload.db")
        };
        #[cfg(not(windows))]
        let ruta = dir.path().join("a?b#c%20").join("docupload.db");
        std::fs::create_dir_all(ruta.parent().unwrap()).unwrap();
        let base = BaseLocal::abrir(&ruta, &llave(9), true).await.unwrap();
        sqlx::query("CREATE TABLE t (v TEXT)").execute(&base.escritura).await.unwrap();
        base.cerrar().await;
        assert!(ruta.exists(), "la base quedó en la ruta pedida");
        let base = BaseLocal::abrir(&ruta, &llave(9), false).await.unwrap();
        base.cerrar().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn la_base_queda_cifrada_y_no_abre_sin_la_llave() {
        let dir = tempfile::tempdir().unwrap();
        let ruta = dir.path().join("db").join("docupload.db");
        let base = BaseLocal::abrir(&ruta, &llave(7), true).await.unwrap();
        assert!(version_sqlcipher(&base).await.unwrap().is_some(), "no se enlazó SQLCipher");
        sqlx::query("CREATE TABLE t (id BLOB PRIMARY KEY, v TEXT)").execute(&base.escritura).await.unwrap();
        sqlx::query("INSERT INTO t VALUES (?, 'secreto-visible')")
            .bind(uuid::Uuid::now_v7())
            .execute(&base.escritura)
            .await
            .unwrap();
        let modo: String = sqlx::query_scalar("PRAGMA journal_mode").fetch_one(&base.lectura).await.unwrap();
        assert_eq!(modo.to_lowercase(), "wal");
        base.cerrar().await;

        // Encabezado y contenido ilegibles.
        let bytes = std::fs::read(&ruta).unwrap();
        assert_ne!(&bytes[..16], ENCABEZADO_SQLITE_EN_CLARO);
        assert!(!bytes.windows(15).any(|w| w == b"secreto-visible"));

        // Llave incorrecta: error claro.
        match BaseLocal::abrir(&ruta, &llave(8), false).await {
            Err(Error::LlaveIncorrecta(_)) => {}
            otro => panic!("se esperaba LlaveIncorrecta, llegó {:?}", otro.map(|_| ())),
        }
        // Llave correcta: los datos siguen ahí.
        let base = BaseLocal::abrir(&ruta, &llave(7), false).await.unwrap();
        let v: String = sqlx::query_scalar("SELECT v FROM t").fetch_one(&base.lectura).await.unwrap();
        assert_eq!(v, "secreto-visible");
        base.cerrar().await;
    }

    #[test]
    fn detecta_un_sqlite_en_claro() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("claro.db");
        let mut contenido = ENCABEZADO_SQLITE_EN_CLARO.to_vec();
        contenido.extend_from_slice(&[0u8; 100]);
        std::fs::write(&p, contenido).unwrap();
        assert!(verificar_cifrado(&p).is_err());
        assert!(verificar_cifrado(&dir.path().join("no_existe.db")).is_ok());
    }

    #[test]
    fn la_llave_no_se_imprime() {
        assert_eq!(format!("{:?}", llave(1)), "LlaveBase(**oculta**)");
    }
}
