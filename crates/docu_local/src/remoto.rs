//! Conexión al servidor central: PostgreSQL (sqlx) y RustFS (S3).

use std::str::FromStr;
use std::time::Duration;

use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions, PgSslMode};

use crate::config::{ConfigRemota, CredencialesAnalista};
use crate::{Error, Resultado};

/// Migración del servidor que deben tener las funciones de sincronización.
pub const MIGRACION_REQUERIDA: &str = "servidor_v2_funciones_sync";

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
        .application_name("docupload-sync");
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .acquire_timeout(Duration::from_secs(cfg.timeout_s.max(1) as u64))
        .connect_with(opciones)
        .await
        .map_err(|e| Error::SinConexion(describir_error_conexion(&e)))?;
    Ok(pool)
}

fn describir_error_conexion(e: &sqlx::Error) -> String {
    let t = e.to_string();
    if t.contains("password authentication failed") || t.contains("autentificación") {
        "credenciales rechazadas por el servidor".into()
    } else if t.contains("timed out") || t.contains("Connection refused") || t.contains("failed to lookup") || t.contains("No route") {
        format!("el servidor no responde (¿VPN conectada?): {t}")
    } else {
        t
    }
}

/// Verifica que el servidor tenga las funciones de sincronización que espera esta app.
pub async fn verificar_version_servidor(pg: &PgPool) -> Resultado<()> {
    let ok: bool = sqlx::query_scalar(
        "SELECT to_regclass('public.migraciones_aplicadas') IS NOT NULL
            AND EXISTS (SELECT 1 FROM public.migraciones_aplicadas WHERE nombre = $1)",
    )
    .bind(MIGRACION_REQUERIDA)
    .fetch_one(pg)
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
        let paginas = self.bucket.list(String::new(), None).map_err(|e| Error::otro(format!("RustFS: {e}")))?;
        Ok(paginas.into_iter().flat_map(|p| p.contents.into_iter().map(|o| o.key)).collect())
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
