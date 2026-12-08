//! Configuración dividida y cifrada (5.3).
//!
//! | Archivo | Contenido | Cifrado con |
//! |---|---|---|
//! | `remote_config.enc` | Host, puertos, base, bucket, credencial de servicio de RustFS, intervalos | KEK (contraseña maestra) + HKDF |
//! | `credenciales.enc` | Usuario y contraseña de PostgreSQL del analista | `HKDF(DEK, "docupload-v2-cred")` |
//!
//! [`importar_archivo_conexion`] convierte el `conexion_docu_<analista>.json` que entrega el administrador
//! (sección 17.4) en estos dos archivos.

use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use crate::crypto::{self, Llave, ParamsArgon, ETIQUETA_CONFIG_MAQUINA, ETIQUETA_CREDENCIALES};
use crate::perfil::RutasPerfil;
use crate::{Error, Resultado};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ConfigRemota {
    pub pg_host: String,
    #[serde(default = "pg_puerto")]
    pub pg_puerto: u16,
    #[serde(default = "pg_base")]
    pub pg_base: String,
    #[serde(default = "ssl_mode")]
    pub pg_ssl_mode: String,
    pub rustfs_endpoint: String,
    #[serde(default = "bucket")]
    pub rustfs_bucket: String,
    pub rustfs_access_key: String,
    pub rustfs_secret_key: String,
    /// Minutos entre sincronizaciones (D16).
    #[serde(default = "intervalo")]
    pub intervalo_min: u32,
    /// Timeout de conexión en segundos (10.3, paso 3).
    #[serde(default = "timeout")]
    pub timeout_s: u32,
}

fn pg_puerto() -> u16 {
    5432
}
fn pg_base() -> String {
    "firma_fiscal_acd".into()
}
fn ssl_mode() -> String {
    "disable".into()
}
fn bucket() -> String {
    "correciones".into()
}
fn intervalo() -> u32 {
    60
}
fn timeout() -> u32 {
    10
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct CredencialesAnalista {
    pub usuario: String,
    pub contrasena: String,
    #[serde(default)]
    pub analista: String,
}

impl std::fmt::Debug for CredencialesAnalista {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CredencialesAnalista").field("usuario", &self.usuario).field("analista", &self.analista).finish()
    }
}

impl Drop for CredencialesAnalista {
    fn drop(&mut self) {
        self.contrasena.zeroize();
    }
}

const AAD_REMOTA: &[u8] = b"docupload-remote-config-v1";
const AAD_CRED: &[u8] = b"docupload-credenciales-v1";

pub fn guardar_config_remota(rutas: &RutasPerfil, contrasena_maestra: &str, c: &ConfigRemota, p: ParamsArgon) -> Resultado<()> {
    let mut json = serde_json::to_vec(c).map_err(|e| Error::otro(e.to_string()))?;
    let mut con_aad = AAD_REMOTA.to_vec();
    con_aad.extend_from_slice(&json);
    let sobre = crypto::sellar_con_contrasena(contrasena_maestra, Some(ETIQUETA_CONFIG_MAQUINA), p, &con_aad)?;
    json.zeroize();
    con_aad.zeroize();
    crate::permisos::escribir_privado_atomico(&rutas.config_remota(), &sobre)?;
    Ok(())
}

pub fn leer_config_remota(rutas: &RutasPerfil, contrasena_maestra: &str) -> Resultado<ConfigRemota> {
    let sobre = std::fs::read(rutas.config_remota())?;
    let pt = crypto::abrir_con_contrasena(contrasena_maestra, Some(ETIQUETA_CONFIG_MAQUINA), &sobre)?;
    let json = pt.strip_prefix(AAD_REMOTA).ok_or_else(|| Error::otro("remote_config.enc con formato inesperado"))?;
    serde_json::from_slice(json).map_err(|e| Error::otro(format!("remote_config.enc: {e}")))
}

/// Copia de `remote_config` cifrada con la DEK del perfil, para no pedir la contraseña maestra al
/// sincronizar (se crea al importar).
pub fn guardar_config_remota_perfil(rutas: &RutasPerfil, dek: &Llave, c: &ConfigRemota) -> Resultado<()> {
    let json = serde_json::to_vec(c).map_err(|e| Error::otro(e.to_string()))?;
    let sobre = crypto::sellar(&dek.derivar(ETIQUETA_CREDENCIALES), AAD_REMOTA, &json);
    crate::permisos::escribir_privado_atomico(&rutas.raiz.join("remote_config.perfil.enc"), &sobre)?;
    Ok(())
}

pub fn leer_config_remota_perfil(rutas: &RutasPerfil, dek: &Llave) -> Resultado<ConfigRemota> {
    let sobre = std::fs::read(rutas.raiz.join("remote_config.perfil.enc"))?;
    let pt = crypto::abrir(&dek.derivar(ETIQUETA_CREDENCIALES), AAD_REMOTA, &sobre)?;
    serde_json::from_slice(&pt).map_err(|e| Error::otro(format!("configuración remota: {e}")))
}

pub fn guardar_credenciales(rutas: &RutasPerfil, dek: &Llave, c: &CredencialesAnalista) -> Resultado<()> {
    let mut json = serde_json::to_vec(c).map_err(|e| Error::otro(e.to_string()))?;
    let sobre = crypto::sellar(&dek.derivar(ETIQUETA_CREDENCIALES), AAD_CRED, &json);
    json.zeroize();
    crate::permisos::escribir_privado_atomico(&rutas.credenciales(), &sobre)?;
    Ok(())
}

pub fn leer_credenciales(rutas: &RutasPerfil, dek: &Llave) -> Resultado<CredencialesAnalista> {
    let sobre = std::fs::read(rutas.credenciales())?;
    let pt = crypto::abrir(&dek.derivar(ETIQUETA_CREDENCIALES), AAD_CRED, &sobre)?;
    serde_json::from_slice(&pt).map_err(|e| Error::otro(format!("credenciales.enc: {e}")))
}

pub fn hay_configuracion(rutas: &RutasPerfil) -> bool {
    rutas.credenciales().exists() && rutas.raiz.join("remote_config.perfil.enc").exists()
}

/// Archivo `conexion_docu_<analista>.json` (formato `docupload-conexion`, v1 o v2).
/// La v2 puede traer `contrasena_maestra` para que el equipo no la pida nunca (D2).
#[derive(Deserialize)]
pub struct ArchivoConexion {
    pub formato: String,
    pub version: u32,
    #[serde(default)]
    pub analista: String,
    #[serde(default)]
    pub contrasena_maestra: Option<String>,
    pub postgres: PgArchivo,
    pub rustfs: RustfsArchivo,
}

#[derive(Deserialize)]
pub struct PgArchivo {
    pub host: String,
    #[serde(default = "pg_puerto")]
    pub port: u16,
    #[serde(default = "pg_base")]
    pub database: String,
    pub user: String,
    pub password: String,
    #[serde(default = "ssl_mode")]
    pub ssl_mode: String,
}

#[derive(Deserialize)]
pub struct RustfsArchivo {
    pub endpoint: String,
    pub access_key: String,
    pub secret_key: String,
    #[serde(default = "bucket")]
    pub bucket: String,
}

impl Drop for ArchivoConexion {
    fn drop(&mut self) {
        self.postgres.password.zeroize();
        self.rustfs.secret_key.zeroize();
        if let Some(c) = self.contrasena_maestra.as_mut() {
            c.zeroize();
        }
    }
}

pub fn leer_archivo_conexion(texto: &str) -> Resultado<ArchivoConexion> {
    let a: ArchivoConexion =
        serde_json::from_str(texto).map_err(|e| Error::otro(format!("El archivo de conexión no es válido: {e}")))?;
    if a.formato != "docupload-conexion" {
        return Err(Error::otro("El archivo no es un archivo de conexión de DocUpload."));
    }
    if a.version > 2 {
        return Err(Error::otro("El archivo de conexión es de una versión más nueva. Actualiza la aplicación."));
    }
    for (k, v) in [
        ("postgres.host", &a.postgres.host),
        ("postgres.user", &a.postgres.user),
        ("postgres.password", &a.postgres.password),
        ("rustfs.endpoint", &a.rustfs.endpoint),
        ("rustfs.access_key", &a.rustfs.access_key),
        ("rustfs.secret_key", &a.rustfs.secret_key),
    ] {
        if v.trim().is_empty() {
            return Err(Error::otro(format!("Falta {k} en el archivo de conexión.")));
        }
    }
    Ok(a)
}

impl ArchivoConexion {
    pub fn config_remota(&self) -> ConfigRemota {
        ConfigRemota {
            pg_host: self.postgres.host.trim().into(),
            pg_puerto: self.postgres.port,
            pg_base: self.postgres.database.trim().into(),
            pg_ssl_mode: self.postgres.ssl_mode.trim().into(),
            rustfs_endpoint: self.rustfs.endpoint.trim().into(),
            rustfs_bucket: self.rustfs.bucket.trim().into(),
            rustfs_access_key: self.rustfs.access_key.trim().into(),
            rustfs_secret_key: self.rustfs.secret_key.trim().into(),
            intervalo_min: intervalo(),
            timeout_s: timeout(),
        }
    }

    pub fn credenciales(&self) -> CredencialesAnalista {
        CredencialesAnalista {
            usuario: self.postgres.user.trim().into(),
            contrasena: self.postgres.password.clone(),
            analista: self.analista.clone(),
        }
    }
}

/// Escribe `remote_config.enc` (si hay contraseña maestra), su copia del perfil y `credenciales.enc`.
pub fn importar_archivo_conexion(
    rutas: &RutasPerfil,
    dek: &Llave,
    a: &ArchivoConexion,
    contrasena_maestra: Option<&str>,
    p: ParamsArgon,
) -> Resultado<()> {
    let c = a.config_remota();
    if let Some(pw) = contrasena_maestra.or(a.contrasena_maestra.as_deref()) {
        guardar_config_remota(rutas, pw, &c, p)?;
    }
    guardar_config_remota_perfil(rutas, dek, &c)?;
    guardar_credenciales(rutas, dek, &a.credenciales())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const EJ: &str = r#"{"formato":"docupload-conexion","version":2,"analista":"Ana","contrasena_maestra":"m",
        "postgres":{"host":"srv","user":"analista_ana","password":"pw"},
        "rustfs":{"endpoint":"http://srv:9000","access_key":"k","secret_key":"s"}}"#;

    #[test]
    fn importa_y_lee_todo_cifrado() {
        let dir = tempfile::tempdir().unwrap();
        let rutas = RutasPerfil::new(dir.path());
        rutas.preparar().unwrap();
        let dek = Llave::aleatoria();
        let a = leer_archivo_conexion(EJ).unwrap();
        importar_archivo_conexion(&rutas, &dek, &a, None, ParamsArgon::pruebas()).unwrap();
        assert!(hay_configuracion(&rutas));
        let c = leer_config_remota(&rutas, "m").unwrap();
        assert_eq!((c.pg_host.as_str(), c.pg_puerto, c.rustfs_bucket.as_str()), ("srv", 5432, "correciones"));
        assert_eq!(leer_config_remota_perfil(&rutas, &dek).unwrap(), c);
        assert!(matches!(leer_config_remota(&rutas, "x"), Err(Error::ContrasenaIncorrecta)));
        let cr = leer_credenciales(&rutas, &dek).unwrap();
        assert_eq!((cr.usuario.as_str(), cr.contrasena.as_str()), ("analista_ana", "pw"));
        assert!(!format!("{cr:?}").contains("pw"));
        assert!(leer_credenciales(&rutas, &Llave::aleatoria()).is_err());
        for f in [rutas.credenciales(), rutas.config_remota()] {
            let b = std::fs::read(f).unwrap();
            assert!(!b.windows(12).any(|w| w == b"analista_ana"));
        }
    }

    #[test]
    fn rechaza_archivos_invalidos() {
        assert!(leer_archivo_conexion(&EJ.replace("\"version\":2", "\"version\":3")).is_err());
        assert!(leer_archivo_conexion(&EJ.replace("\"pw\"", "\" \"")).is_err());
        assert!(leer_archivo_conexion(&EJ.replace("docupload-conexion", "x")).is_err());
    }
}
