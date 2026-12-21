//! Sincronización sin sesión iniciada (sección 5.2): llave de máquina y registro de perfiles.
//!
//! El servicio del sistema (root o SYSTEM) no puede leer el llavero de cada usuario, y la app (que corre como
//! el usuario) no puede escribir en un almacén de administradores. Por eso:
//!
//! 1. El instalador (o el propio servicio) crea un par de llaves X25519 **de máquina** (`--preparar-maquina`).
//!    La privada queda en `llaves/` (solo administradores) y además protegida con `systemd-creds` (Linux, con
//!    TPM2 si existe) o DPAPI de máquina (Windows). En macOS queda en un archivo `0600` de root (FileVault
//!    protege el disco). La pública, en `maquina.pub`, la lee cualquiera.
//! 2. Cada vez que la app abre la DEK de un perfil instalado, lo registra en `perfiles/<id>.json` con la DEK
//!    sellada para la llave pública (sobre anónimo: X25519 efímera + HKDF-SHA256 + XChaCha20-Poly1305). Ninguna
//!    cuenta sin privilegios puede abrirla, ni siquiera la que la selló.
//! 3. El servicio abre cada DEK con la llave privada y sincroniza el perfil (en Unix, en un proceso hijo que
//!    corre como el dueño del perfil, para que los archivos no queden a nombre de root).
//!
//! | SO | Carpeta de máquina |
//! |---|---|
//! | Linux | `/var/lib/docu_ffacd` |
//! | macOS | `/Library/Application Support/DocUpload` |
//! | Windows | `%ProgramData%\DocUpload` |
//!
//! Consecuencia aceptada (D18): un administrador del equipo puede obtener las DEK.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

use crate::crypto::{self, Llave};
use crate::perfil::RutasPerfil;
use crate::{Error, Resultado};

/// Cambia la carpeta de máquina (pruebas y diagnóstico).
pub const ENV_DIR_MAQUINA: &str = "DOCU_DIR_MAQUINA";
const ETIQUETA_SELLO: &str = "docupload-v2-sello-maquina";
const VERSION_SELLO: u8 = 1;
/// Nombre con el que `systemd-creds` liga la credencial (no se puede abrir con otro nombre).
const NOMBRE_CREDENCIAL: &str = "docu-ffacd-maquina";
const VERSION_REGISTRO: u32 = 1;

/// Carpeta de máquina y sus partes.
#[derive(Clone, Debug)]
pub struct DirMaquina {
    pub raiz: PathBuf,
}

impl DirMaquina {
    pub fn new(raiz: impl Into<PathBuf>) -> Self {
        DirMaquina { raiz: raiz.into() }
    }

    /// La del sistema operativo, o la de `DOCU_DIR_MAQUINA`.
    pub fn predeterminada() -> Self {
        if let Some(d) = std::env::var_os(ENV_DIR_MAQUINA).filter(|v| !v.is_empty()) {
            return DirMaquina::new(d);
        }
        let raiz = if cfg!(windows) {
            std::env::var_os("ProgramData")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
                .join("DocUpload")
        } else if cfg!(target_os = "macos") {
            PathBuf::from("/Library/Application Support/DocUpload")
        } else {
            PathBuf::from("/var/lib/docu_ffacd")
        };
        DirMaquina::new(raiz)
    }

    /// Llave pública del equipo (legible por todos).
    pub fn publica(&self) -> PathBuf {
        self.raiz.join("maquina.pub")
    }
    /// Carpeta de la llave privada (solo administradores; la crea el instalador).
    pub fn llaves(&self) -> PathBuf {
        self.raiz.join("llaves")
    }
    /// Carpeta donde cada cuenta registra su perfil (la crea el instalador).
    pub fn perfiles(&self) -> PathBuf {
        self.raiz.join("perfiles")
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Protección de la llave privada
// ---------------------------------------------------------------------------------------------------------------

/// Cómo se guarda la llave privada del equipo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proteccion {
    /// Archivo `0600` de root / ACL de administradores, sin más (macOS, Linux sin `systemd-creds`).
    Ninguna,
    /// `systemd-creds encrypt` (TPM2 si existe, si no la llave del host).
    SystemdCreds,
    /// DPAPI con alcance de máquina.
    Dpapi,
}

impl Proteccion {
    const TODAS: [Proteccion; 3] = [Proteccion::Dpapi, Proteccion::SystemdCreds, Proteccion::Ninguna];

    fn archivo(self) -> &'static str {
        match self {
            Proteccion::Ninguna => "maquina.key",
            Proteccion::SystemdCreds => "maquina.cred",
            Proteccion::Dpapi => "maquina.dpapi",
        }
    }

    /// La que se intenta primero en este sistema operativo.
    pub fn preferida() -> Self {
        if cfg!(windows) {
            Proteccion::Dpapi
        } else if cfg!(target_os = "linux") {
            Proteccion::SystemdCreds
        } else {
            Proteccion::Ninguna
        }
    }

    fn proteger(self, secreto: &[u8]) -> Resultado<Vec<u8>> {
        match self {
            Proteccion::Ninguna => Ok(secreto.to_vec()),
            Proteccion::SystemdCreds => {
                let nombre = format!("--name={NOMBRE_CREDENCIAL}");
                ejecutar_con_entrada("systemd-creds", &["encrypt", &nombre, "-", "-"], secreto).map(|v| v.to_vec())
            }
            Proteccion::Dpapi => dpapi::proteger(secreto),
        }
    }

    fn desproteger(self, datos: &[u8]) -> Resultado<Zeroizing<Vec<u8>>> {
        match self {
            Proteccion::Ninguna => Ok(Zeroizing::new(datos.to_vec())),
            Proteccion::SystemdCreds => {
                let nombre = format!("--name={NOMBRE_CREDENCIAL}");
                ejecutar_con_entrada("systemd-creds", &["decrypt", &nombre, "-", "-"], datos)
            }
            Proteccion::Dpapi => dpapi::desproteger(datos),
        }
    }
}

/// Ejecuta un programa pasándole `entrada` por stdin (nunca por argumentos, que otros usuarios pueden ver).
fn ejecutar_con_entrada(programa: &str, args: &[&str], entrada: &[u8]) -> Resultado<Zeroizing<Vec<u8>>> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut hijo = Command::new(programa)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Error::otro(format!("no se pudo ejecutar {programa}: {e}")))?;
    if let Some(mut stdin) = hijo.stdin.take() {
        stdin.write_all(entrada)?;
    }
    let salida = hijo.wait_with_output()?;
    if !salida.status.success() {
        return Err(Error::otro(format!(
            "{programa} {}: {}",
            args.first().copied().unwrap_or(""),
            String::from_utf8_lossy(&salida.stderr).trim()
        )));
    }
    Ok(Zeroizing::new(salida.stdout))
}

#[cfg(windows)]
mod dpapi {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_LOCAL_MACHINE, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
        CryptUnprotectData,
    };
    use zeroize::Zeroizing;

    use crate::{Error, Resultado};

    /// Entropía adicional: liga el blob a DocUpload (otro programa que use DPAPI de máquina no lo abre por error).
    const ENTROPIA: &[u8] = b"DocUpload-llave-maquina-v1";

    fn blob(datos: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB { cbData: datos.len() as u32, pbData: datos.as_ptr() as *mut u8 }
    }

    /// Copia la salida de DPAPI y libera la memoria que reservó.
    unsafe fn tomar(salida: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        let v = unsafe { std::slice::from_raw_parts(salida.pbData, salida.cbData as usize) }.to_vec();
        unsafe { LocalFree(salida.pbData as _) };
        v
    }

    pub fn proteger(datos: &[u8]) -> Resultado<Vec<u8>> {
        let entrada = blob(datos);
        let entropia = blob(ENTROPIA);
        let mut salida = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        let ok = unsafe {
            CryptProtectData(
                &entrada,
                std::ptr::null(),
                &entropia,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_LOCAL_MACHINE | CRYPTPROTECT_UI_FORBIDDEN,
                &mut salida,
            )
        };
        if ok == 0 {
            return Err(Error::otro(format!("DPAPI (cifrar): {}", std::io::Error::last_os_error())));
        }
        Ok(unsafe { tomar(salida) })
    }

    pub fn desproteger(datos: &[u8]) -> Resultado<Zeroizing<Vec<u8>>> {
        let entrada = blob(datos);
        let entropia = blob(ENTROPIA);
        let mut salida = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        let ok = unsafe {
            CryptUnprotectData(
                &entrada,
                std::ptr::null_mut(),
                &entropia,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut salida,
            )
        };
        if ok == 0 {
            return Err(Error::otro(format!("DPAPI (descifrar): {}", std::io::Error::last_os_error())));
        }
        Ok(Zeroizing::new(unsafe { tomar(salida) }))
    }
}

#[cfg(not(windows))]
mod dpapi {
    use zeroize::Zeroizing;

    use crate::{Error, Resultado};

    pub fn proteger(_: &[u8]) -> Resultado<Vec<u8>> {
        Err(Error::otro("DPAPI solo existe en Windows"))
    }
    pub fn desproteger(_: &[u8]) -> Resultado<Zeroizing<Vec<u8>>> {
        Err(Error::otro("DPAPI solo existe en Windows"))
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Llave de máquina
// ---------------------------------------------------------------------------------------------------------------

/// Llave privada del equipo, ya abierta (solo la tiene el servicio).
pub struct LlaveMaquina {
    secreta: StaticSecret,
}

impl LlaveMaquina {
    pub fn publica(&self) -> [u8; 32] {
        PublicKey::from(&self.secreta).to_bytes()
    }

    /// Abre la DEK sellada de un registro.
    pub fn abrir_dek(&self, registro: &RegistroPerfil) -> Resultado<Llave> {
        if registro.huella_maquina != huella(&self.publica()) {
            return Err(Error::otro(
                "el perfil se registró con otra llave de máquina; se volverá a registrar la próxima vez que se abra la app",
            ));
        }
        let sobre = hex::decode(&registro.dek_sellada).map_err(|_| Error::otro("dek_sellada no es hexadecimal"))?;
        let dek = abrir_sellado(&self.secreta, &sobre)?;
        if huella_dek(&dek) != registro.huella_dek {
            return Err(Error::Descifrado);
        }
        Ok(dek)
    }
}

fn huella(b: &[u8]) -> String {
    hex::encode(&Sha256::digest(b)[..8])
}

fn huella_dek(dek: &Llave) -> String {
    let mut h = Sha256::new();
    h.update(b"docupload-huella-dek");
    h.update(dek.bytes());
    hex::encode(&h.finalize()[..8])
}

fn llave_de_sello(compartido: &[u8; 32], efimera: &[u8; 32], destino: &[u8; 32]) -> Llave {
    let mut sal = [0u8; 64];
    sal[..32].copy_from_slice(efimera);
    sal[32..].copy_from_slice(destino);
    let hk = Hkdf::<Sha256>::new(Some(&sal), compartido);
    let mut okm = Zeroizing::new([0u8; 32]);
    hk.expand(ETIQUETA_SELLO.as_bytes(), okm.as_mut()).expect("32 bytes es una longitud válida para HKDF");
    Llave::desde_bytes(*okm)
}

/// Sella una DEK para la llave pública del equipo: `versión ‖ pública efímera ‖ sobre`.
pub fn sellar_dek(publica: &[u8; 32], dek: &Llave) -> Vec<u8> {
    let efimera = StaticSecret::random();
    let efimera_pub = PublicKey::from(&efimera);
    let destino = PublicKey::from(*publica);
    let compartido = efimera.diffie_hellman(&destino);
    let llave = llave_de_sello(compartido.as_bytes(), efimera_pub.as_bytes(), destino.as_bytes());
    let mut out = Vec::with_capacity(1 + 32 + 96);
    out.push(VERSION_SELLO);
    out.extend_from_slice(efimera_pub.as_bytes());
    out.extend_from_slice(&crypto::sellar(&llave, destino.as_bytes(), dek.bytes()));
    out
}

fn abrir_sellado(secreta: &StaticSecret, sobre: &[u8]) -> Resultado<Llave> {
    if sobre.len() < 33 || sobre[0] != VERSION_SELLO {
        return Err(Error::otro("la llave sellada no tiene el formato esperado"));
    }
    let efimera_pub: [u8; 32] = sobre[1..33].try_into().expect("longitud comprobada");
    let destino = PublicKey::from(secreta);
    let compartido = secreta.diffie_hellman(&PublicKey::from(efimera_pub));
    if !compartido.was_contributory() {
        return Err(Error::Descifrado);
    }
    let llave = llave_de_sello(compartido.as_bytes(), &efimera_pub, destino.as_bytes());
    let claro = crypto::abrir(&llave, destino.as_bytes(), &sobre[33..])?;
    let bytes: [u8; 32] = claro.as_slice().try_into().map_err(|_| Error::Descifrado)?;
    Ok(Llave::desde_bytes(bytes))
}

/// Lee la llave privada del equipo (requiere permisos de administrador).
pub fn cargar_llave_maquina(dir: &DirMaquina) -> Resultado<LlaveMaquina> {
    for p in Proteccion::TODAS {
        let ruta = dir.llaves().join(p.archivo());
        let datos = match std::fs::read(&ruta) {
            Ok(d) => d,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(Error::otro(format!("no se pudo leer '{}': {e}", ruta.display()))),
        };
        let claro = p.desproteger(&datos)?;
        let bytes: [u8; 32] = claro
            .as_slice()
            .try_into()
            .map_err(|_| Error::otro(format!("'{}' no tiene una llave válida", ruta.display())))?;
        return Ok(LlaveMaquina { secreta: StaticSecret::from(bytes) });
    }
    Err(Error::otro(format!(
        "este equipo no tiene llave de máquina en '{}'; ejecuta docu_ffacd --preparar-maquina como administrador",
        dir.llaves().display()
    )))
}

/// Crea la llave de máquina si falta y deja la pública al día (instalador y servicio, como administrador).
/// Devuelve la llave y si se creó en esta llamada. Si la protección preferida falla, usa la siguiente.
pub fn preparar_maquina(dir: &DirMaquina, protecciones: &[Proteccion]) -> Resultado<(LlaveMaquina, bool)> {
    let (llave, creada) = match cargar_llave_maquina(dir) {
        Ok(l) => (l, false),
        Err(e) if Proteccion::TODAS.iter().any(|p| dir.llaves().join(p.archivo()).exists()) => {
            // Hay llave pero no se puede abrir (TPM cambiado, archivo dañado): no se reemplaza sola.
            return Err(e);
        }
        Err(_) => {
            std::fs::create_dir_all(dir.llaves())?;
            crate::permisos::carpeta_privada(&dir.llaves());
            let secreta = StaticSecret::random();
            let bytes = Zeroizing::new(secreta.to_bytes());
            let mut ultimo_error = None;
            let mut guardada = false;
            for p in protecciones {
                match p.proteger(bytes.as_ref()) {
                    Ok(datos) => {
                        crate::permisos::escribir_privado_atomico(&dir.llaves().join(p.archivo()), &datos)?;
                        log::info!("Llave de máquina creada ({p:?}) en '{}'.", dir.llaves().display());
                        guardada = true;
                        break;
                    }
                    Err(e) => {
                        log::warn!("No se pudo proteger la llave de máquina con {p:?}: {e}");
                        ultimo_error = Some(e);
                    }
                }
            }
            if !guardada {
                return Err(ultimo_error.unwrap_or_else(|| Error::otro("no hay forma de guardar la llave de máquina")));
            }
            (LlaveMaquina { secreta }, true)
        }
    };
    let publica = llave.publica();
    if std::fs::read(dir.publica()).ok().as_deref() != Some(&publica[..]) {
        escribir_publico_atomico(&dir.publica(), &publica)?;
    }
    Ok((llave, creada))
}

/// Protecciones en orden de preferencia para este sistema operativo.
pub fn protecciones_del_sistema() -> Vec<Proteccion> {
    let mut v = vec![Proteccion::preferida()];
    if !v.contains(&Proteccion::Ninguna) && !cfg!(windows) {
        v.push(Proteccion::Ninguna);
    }
    v
}

fn escribir_publico_atomico(ruta: &Path, datos: &[u8]) -> Resultado<()> {
    let tmp = ruta.with_extension("pub.tmp");
    std::fs::write(&tmp, datos)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644))?;
    }
    std::fs::rename(&tmp, ruta)?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// Registro de perfiles
// ---------------------------------------------------------------------------------------------------------------

/// `perfiles/<id>.json`: un perfil que el servicio debe sincronizar.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RegistroPerfil {
    pub version: u32,
    /// Raíz de datos del perfil (canónica).
    pub ruta: PathBuf,
    /// Cuenta del sistema (solo informativo).
    pub usuario: String,
    /// UID dueño del perfil (Unix): el servicio lo comprueba contra el dueño del archivo y de la carpeta.
    #[serde(default)]
    pub uid: Option<u32>,
    /// DEK sellada para la llave pública del equipo (hex).
    pub dek_sellada: String,
    pub huella_maquina: String,
    pub huella_dek: String,
    pub registrado: DateTime<Utc>,
}

#[cfg(unix)]
fn uid_actual() -> Option<u32> {
    Some(unsafe { libc::geteuid() })
}
#[cfg(not(unix))]
fn uid_actual() -> Option<u32> {
    None
}

fn nombre_registro(rutas: &RutasPerfil) -> String {
    match uid_actual() {
        Some(uid) => format!("{uid}.json"),
        None => format!("{}.json", rutas.id_llavero()),
    }
}

fn usuario_actual() -> String {
    std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_default()
}

/// Registra (o actualiza) el perfil para el servicio sin sesión. No hace nada si el equipo no tiene llave
/// pública (AppImage, portable, instalación sin el servicio) o si el registro ya está al día.
/// Devuelve `true` si escribió el registro.
/// Quita el prefijo `\\?\` que `canonicalize` pone en Windows (`\\?\C:\…` → `C:\…`,
/// `\\?\UNC\srv\…` → `\\srv\…`): la ruta registrada queda como la escribe el usuario y la reconoce
/// cualquier programa. En otros sistemas no cambia nada.
fn sin_prefijo_verbatim(ruta: PathBuf) -> PathBuf {
    let Some(texto) = ruta.to_str() else { return ruta };
    if let Some(resto) = texto.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{resto}"));
    }
    match texto.strip_prefix(r"\\?\") {
        Some(resto) if resto.as_bytes().get(1) == Some(&b':') => PathBuf::from(resto),
        _ => ruta,
    }
}

pub fn registrar_perfil(dir: &DirMaquina, rutas: &RutasPerfil, dek: &Llave) -> Resultado<bool> {
    let publica: [u8; 32] = match std::fs::read(dir.publica()) {
        Ok(b) => b.try_into().map_err(|_| Error::otro(format!("'{}' no es una llave pública", dir.publica().display())))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    if !dir.perfiles().is_dir() {
        return Ok(false);
    }
    let ruta = sin_prefijo_verbatim(std::fs::canonicalize(&rutas.raiz)?);
    let archivo = dir.perfiles().join(nombre_registro(rutas));
    let (hm, hd) = (huella(&publica), huella_dek(dek));
    if let Some(r) = std::fs::read_to_string(&archivo).ok().and_then(|t| serde_json::from_str::<RegistroPerfil>(&t).ok())
        && r.ruta == ruta && r.huella_maquina == hm && r.huella_dek == hd && r.uid == uid_actual() {
            return Ok(false);
        }
    let registro = RegistroPerfil {
        version: VERSION_REGISTRO,
        ruta,
        usuario: usuario_actual(),
        uid: uid_actual(),
        dek_sellada: hex::encode(sellar_dek(&publica, dek)),
        huella_maquina: hm,
        huella_dek: hd,
        registrado: Utc::now(),
    };
    let texto = serde_json::to_vec_pretty(&registro).map_err(|e| Error::otro(e.to_string()))?;
    crate::permisos::escribir_privado_atomico(&archivo, &texto)?;
    log::info!("Perfil registrado para la sincronización sin sesión ('{}').", archivo.display());
    Ok(true)
}

/// Perfiles registrados y válidos (el servicio, como administrador). En Unix descarta los registros cuyo
/// archivo o carpeta de datos no pertenecen al UID que declaran: una cuenta no puede hacerse pasar por otra.
pub fn perfiles_registrados(dir: &DirMaquina) -> Resultado<Vec<RegistroPerfil>> {
    let mut v = Vec::new();
    let entradas = match std::fs::read_dir(dir.perfiles()) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(v),
        Err(e) => return Err(Error::otro(format!("no se pudo leer '{}': {e}", dir.perfiles().display()))),
    };
    for e in entradas.flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let registro = match std::fs::read_to_string(&p).map_err(|e| e.to_string()).and_then(|t| {
            serde_json::from_str::<RegistroPerfil>(&t).map_err(|e| e.to_string())
        }) {
            Ok(r) => r,
            Err(err) => {
                log::warn!("Registro de perfil ilegible '{}': {err}", p.display());
                continue;
            }
        };
        if let Err(motivo) = validar_dueno(&p, &registro) {
            log::warn!("Registro de perfil descartado '{}': {motivo}", p.display());
            continue;
        }
        v.push(registro);
    }
    v.sort_by(|a, b| a.ruta.cmp(&b.ruta));
    Ok(v)
}

#[cfg(unix)]
fn validar_dueno(archivo: &Path, r: &RegistroPerfil) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::symlink_metadata(archivo).map_err(|e| e.to_string())?;
    if !m.file_type().is_file() {
        return Err("no es un archivo normal".into());
    }
    let Some(uid) = r.uid else { return Err("no indica el UID".into()) };
    if m.uid() != uid {
        return Err(format!("el archivo es del UID {} pero declara {uid}", m.uid()));
    }
    if archivo.file_stem().and_then(|s| s.to_str()) != Some(uid.to_string().as_str()) {
        return Err("el nombre del archivo no coincide con el UID".into());
    }
    let d = std::fs::symlink_metadata(&r.ruta).map_err(|e| format!("carpeta de datos: {e}"))?;
    if !d.file_type().is_dir() || d.uid() != uid {
        return Err(format!("la carpeta de datos '{}' no es del UID {uid}", r.ruta.display()));
    }
    Ok(())
}

#[cfg(not(unix))]
fn validar_dueno(_archivo: &Path, r: &RegistroPerfil) -> Result<(), String> {
    // En Windows la DEK sellada solo abre los datos de quien la selló: un registro ajeno no da acceso a nada.
    if !r.ruta.is_dir() {
        return Err(format!("la carpeta de datos '{}' no existe", r.ruta.display()));
    }
    Ok(())
}

/// Cuenta Unix: grupo principal, carpeta personal y nombre (para lanzar el proceso hijo como el usuario).
#[cfg(unix)]
pub struct CuentaUnix {
    pub uid: u32,
    pub gid: u32,
    pub home: PathBuf,
    pub nombre: String,
}

#[cfg(unix)]
pub fn cuenta_unix(uid: u32) -> Option<CuentaUnix> {
    use std::ffi::CStr;
    use std::os::unix::ffi::OsStrExt;
    let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buf = vec![0 as libc::c_char; 16 * 1024];
    let mut resultado: *mut libc::passwd = std::ptr::null_mut();
    let r = unsafe { libc::getpwuid_r(uid, &mut pwd, buf.as_mut_ptr(), buf.len(), &mut resultado) };
    if r != 0 || resultado.is_null() {
        return None;
    }
    let home = unsafe { CStr::from_ptr(pwd.pw_dir) };
    let nombre = unsafe { CStr::from_ptr(pwd.pw_name) };
    Some(CuentaUnix {
        uid,
        gid: pwd.pw_gid,
        home: PathBuf::from(std::ffi::OsStr::from_bytes(home.to_bytes())),
        nombre: nombre.to_string_lossy().into_owned(),
    })
}

#[cfg(test)]
mod tests {
    /// Una DEK sellada para la llave de máquina con v0.6.14 (x25519-dalek 2) se abre con la versión actual.
    #[test]
    fn abre_la_dek_sellada_con_la_version_0_6_14() {
        let secreta = super::StaticSecret::from([9u8; 32]);
        let dek = super::abrir_sellado(&secreta, include_bytes!("compat_0614/dek_sellada_maquina.bin")).unwrap();
        assert_eq!(dek.bytes(), &[7u8; 32]);
    }

    #[test]
    fn quita_el_prefijo_verbatim_de_windows() {
        use super::sin_prefijo_verbatim as q;
        assert_eq!(q(PathBuf::from(r"\\?\C:\Users\a\AppData\Local\DocUpload")), PathBuf::from(r"C:\Users\a\AppData\Local\DocUpload"));
        assert_eq!(q(PathBuf::from(r"\\?\UNC\srv\c\DocUpload")), PathBuf::from(r"\\srv\c\DocUpload"));
        assert_eq!(q(PathBuf::from(r"\\?\Volume{x}\d")), PathBuf::from(r"\\?\Volume{x}\d"));
        assert_eq!(q(PathBuf::from("/home/a/.local/share/docu_ffacd")), PathBuf::from("/home/a/.local/share/docu_ffacd"));
    }

    use super::*;

    fn maquina_de_prueba() -> (tempfile::TempDir, DirMaquina) {
        let d = tempfile::tempdir().unwrap();
        let dir = DirMaquina::new(d.path().join("maquina"));
        std::fs::create_dir_all(dir.perfiles()).unwrap();
        (d, dir)
    }

    #[test]
    fn sello_ida_y_vuelta_y_alteraciones() {
        let secreta = StaticSecret::random();
        let publica = PublicKey::from(&secreta).to_bytes();
        let dek = Llave::aleatoria();
        let sobre = sellar_dek(&publica, &dek);
        assert_eq!(abrir_sellado(&secreta, &sobre).unwrap().bytes(), dek.bytes());
        assert_ne!(sellar_dek(&publica, &dek), sobre, "cada sello usa una llave efímera nueva");

        let otra = StaticSecret::random();
        assert!(abrir_sellado(&otra, &sobre).is_err(), "otra llave de máquina no abre el sello");
        for i in [0, 5, 40, sobre.len() - 1] {
            let mut alterado = sobre.clone();
            alterado[i] ^= 1;
            assert!(abrir_sellado(&secreta, &alterado).is_err(), "byte {i} alterado");
        }
        // Pública efímera de orden bajo (todo ceros): se rechaza.
        let mut cero = sobre.clone();
        cero[1..33].fill(0);
        assert!(abrir_sellado(&secreta, &cero).is_err());
    }

    #[test]
    fn preparar_es_idempotente_y_no_pisa_una_llave_ilegible() {
        let (_d, dir) = maquina_de_prueba();
        let (l1, creada) = preparar_maquina(&dir, &[Proteccion::Ninguna]).unwrap();
        assert!(creada);
        assert_eq!(std::fs::read(dir.publica()).unwrap(), l1.publica());
        let (l2, creada) = preparar_maquina(&dir, &[Proteccion::Ninguna]).unwrap();
        assert!(!creada);
        assert_eq!(l1.publica(), l2.publica());
        // Pública borrada: se rehace desde la privada.
        std::fs::remove_file(dir.publica()).unwrap();
        preparar_maquina(&dir, &[Proteccion::Ninguna]).unwrap();
        assert_eq!(std::fs::read(dir.publica()).unwrap(), l1.publica());
        // Privada dañada: error, no se crea otra (los perfiles registrados la necesitan).
        std::fs::write(dir.llaves().join("maquina.key"), b"corta").unwrap();
        assert!(preparar_maquina(&dir, &[Proteccion::Ninguna]).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let m = std::fs::metadata(dir.publica()).unwrap().permissions().mode() & 0o777;
            assert_eq!(m, 0o644);
            let m = std::fs::metadata(dir.llaves()).unwrap().permissions().mode() & 0o777;
            assert_eq!(m, 0o700);
        }
    }

    #[test]
    fn registro_y_apertura_por_el_servicio() {
        let (d, dir) = maquina_de_prueba();
        let rutas = RutasPerfil::new(d.path().join("perfil"));
        rutas.preparar().unwrap();
        let dek = Llave::aleatoria();
        // Sin llave pública (AppImage, portable): no se registra nada.
        assert!(!registrar_perfil(&dir, &rutas, &dek).unwrap());
        assert!(perfiles_registrados(&dir).unwrap().is_empty());

        let (maquina, _) = preparar_maquina(&dir, &[Proteccion::Ninguna]).unwrap();
        assert!(registrar_perfil(&dir, &rutas, &dek).unwrap());
        assert!(!registrar_perfil(&dir, &rutas, &dek).unwrap(), "ya estaba al día");
        let regs = perfiles_registrados(&dir).unwrap();
        assert_eq!(regs.len(), 1);
        assert_eq!(regs[0].ruta, sin_prefijo_verbatim(std::fs::canonicalize(&rutas.raiz).unwrap()));
        assert_eq!(maquina.abrir_dek(&regs[0]).unwrap().bytes(), dek.bytes());

        // Otra DEK (perfil recreado): se vuelve a registrar.
        let dek2 = Llave::aleatoria();
        assert!(registrar_perfil(&dir, &rutas, &dek2).unwrap());
        let regs = perfiles_registrados(&dir).unwrap();
        assert_eq!(maquina.abrir_dek(&regs[0]).unwrap().bytes(), dek2.bytes());

        // Llave de máquina nueva: el registro viejo se reconoce como de otra llave y la app lo rehace.
        std::fs::remove_dir_all(dir.llaves()).unwrap();
        let (nueva, _) = preparar_maquina(&dir, &[Proteccion::Ninguna]).unwrap();
        let err = nueva.abrir_dek(&perfiles_registrados(&dir).unwrap()[0]).unwrap_err().to_string();
        assert!(err.contains("otra llave de máquina"), "{err}");
        assert!(registrar_perfil(&dir, &rutas, &dek2).unwrap());
        assert_eq!(nueva.abrir_dek(&perfiles_registrados(&dir).unwrap()[0]).unwrap().bytes(), dek2.bytes());
    }

    #[cfg(unix)]
    #[test]
    fn descarta_registros_que_no_cuadran_con_su_dueno() {
        let (d, dir) = maquina_de_prueba();
        let rutas = RutasPerfil::new(d.path().join("perfil"));
        rutas.preparar().unwrap();
        preparar_maquina(&dir, &[Proteccion::Ninguna]).unwrap();
        registrar_perfil(&dir, &rutas, &Llave::aleatoria()).unwrap();
        let propio = dir.perfiles().join(format!("{}.json", uid_actual().unwrap()));
        let mut r: RegistroPerfil = serde_json::from_str(&std::fs::read_to_string(&propio).unwrap()).unwrap();

        // Declara otro UID (el archivo sigue siendo nuestro).
        r.uid = Some(uid_actual().unwrap() + 1);
        std::fs::write(&propio, serde_json::to_vec(&r).unwrap()).unwrap();
        assert!(perfiles_registrados(&dir).unwrap().is_empty());

        // Nombre de archivo que no es el UID.
        r.uid = uid_actual();
        std::fs::remove_file(&propio).unwrap();
        std::fs::write(dir.perfiles().join("999999.json"), serde_json::to_vec(&r).unwrap()).unwrap();
        assert!(perfiles_registrados(&dir).unwrap().is_empty());

        // Enlace simbólico en lugar de archivo.
        std::fs::remove_file(dir.perfiles().join("999999.json")).unwrap();
        let real = d.path().join("real.json");
        std::fs::write(&real, serde_json::to_vec(&r).unwrap()).unwrap();
        std::os::unix::fs::symlink(&real, &propio).unwrap();
        assert!(perfiles_registrados(&dir).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn cuenta_del_usuario_actual() {
        let c = cuenta_unix(uid_actual().unwrap()).expect("la cuenta actual existe");
        assert!(!c.nombre.is_empty());
        assert!(c.home.is_absolute());
    }

    /// Protección con `systemd-creds` de verdad (requiere root): `sudo -E cargo test -p docu_local -- --ignored
    /// maquina::tests::systemd_creds` o dentro de un contenedor con systemd.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requiere root y systemd-creds"]
    fn systemd_creds_ida_y_vuelta() {
        let (_d, dir) = maquina_de_prueba();
        let (l1, creada) = preparar_maquina(&dir, &[Proteccion::SystemdCreds]).unwrap();
        assert!(creada);
        assert!(dir.llaves().join("maquina.cred").exists());
        let datos = std::fs::read(dir.llaves().join("maquina.cred")).unwrap();
        assert!(!datos.windows(32).any(|w| w == l1.secreta.to_bytes()), "la llave no queda en claro");
        let l2 = cargar_llave_maquina(&dir).unwrap();
        assert_eq!(l1.publica(), l2.publica());
    }
}
