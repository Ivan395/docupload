//! Punto de entrada de la app y del servicio para la capa local (secciones 10.3 y 12.2).
//!
//! - [`importar_conexion`]: convierte el archivo `cred-server-remote-….json` en la configuración cifrada del
//!   perfil (llave en el llavero del sistema, `remote_config.enc`, `credenciales.enc`). No sale a la red.
//! - [`ciclo`]: abre (o crea e hidrata, la primera vez) la base SQLite cifrada y la bóveda, y sincroniza con el
//!   servidor. Es lo único que sale a la red.
//! - Intervalo configurable ([`intervalo_min`], [`fijar_intervalo_min`]) y fecha de la última sincronización
//!   ([`ultima_sincronizacion`]), legibles sin la llave para decidir si toca sincronizar.
//! - [`sincronizar_perfiles_registrados`]: el servicio del sistema (sin sesión iniciada) sincroniza cada perfil
//!   que la app registró en la carpeta de máquina (ver [`crate::maquina`]).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::boveda::Boveda;
use crate::config::{self, ArchivoConexion};
use crate::crypto::ParamsArgon;
use crate::hidratacion::Avance;
use crate::inicio::{self, Candado, Preparacion};
use crate::llavero::{AlmacenLlaves, LlaveroMemoria, LlaveroSistema};
use crate::maquina::{self, DirMaquina};
use crate::perfil::{self, FuenteContrasena, RutasPerfil};
use crate::remoto::{self, AlmacenS3};
use crate::sync::ResumenSync;
use crate::{Error, Resultado};

/// Intervalo predeterminado entre sincronizaciones (D16).
pub const INTERVALO_PREDETERMINADO_MIN: u32 = 60;
/// Límites del intervalo configurable.
pub const INTERVALO_MIN_MIN: u32 = 5;
pub const INTERVALO_MAX_MIN: u32 = 24 * 60;
/// Variable de entorno que fija el intervalo (tiene prioridad sobre `sync.json`).
pub const ENV_INTERVALO: &str = "DOCU_SYNC_INTERVALO_MIN";
/// Días sin sincronizar a partir de los cuales la app avisa (D17).
pub const DIAS_AVISO: i64 = 2;
/// El servicio sincroniza aunque falten estos minutos para cumplir el intervalo: el temporizador corre cada hora
/// con un retraso aleatorio y, sin margen, una sincronización de hace 58 minutos haría saltar un turno completo.
pub const MARGEN_SERVICIO_MIN: u32 = 10;

/// `sync.json` del perfil: preferencias de sincronización (sin secretos, en claro).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PreferenciasSync {
    #[serde(default)]
    intervalo_min: Option<u32>,
    #[serde(default)]
    ultima_sync: Option<DateTime<Utc>>,
    #[serde(default)]
    ultimo_error: Option<String>,
}

fn ruta_preferencias(rutas: &RutasPerfil) -> PathBuf {
    rutas.raiz.join("sync.json")
}

fn leer_preferencias(rutas: &RutasPerfil) -> PreferenciasSync {
    std::fs::read_to_string(ruta_preferencias(rutas)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn guardar_preferencias(rutas: &RutasPerfil, p: &PreferenciasSync) -> Resultado<()> {
    std::fs::create_dir_all(&rutas.raiz)?;
    let texto = serde_json::to_string_pretty(p).map_err(|e| Error::otro(e.to_string()))?;
    Ok(crate::permisos::escribir_privado_atomico(&ruta_preferencias(rutas), texto.as_bytes())?)
}

/// Minutos entre sincronizaciones: `DOCU_SYNC_INTERVALO_MIN`, luego `sync.json`, luego 60.
pub fn intervalo_min(rutas: &RutasPerfil) -> u32 {
    let env = std::env::var(ENV_INTERVALO).ok().and_then(|v| v.trim().parse::<u32>().ok());
    env.or(leer_preferencias(rutas).intervalo_min)
        .unwrap_or(INTERVALO_PREDETERMINADO_MIN)
        .clamp(INTERVALO_MIN_MIN, INTERVALO_MAX_MIN)
}

/// Guarda el intervalo (en minutos, entre 5 y 1440).
pub fn fijar_intervalo_min(rutas: &RutasPerfil, minutos: u32) -> Resultado<()> {
    if !(INTERVALO_MIN_MIN..=INTERVALO_MAX_MIN).contains(&minutos) {
        return Err(Error::otro(format!(
            "El intervalo debe estar entre {INTERVALO_MIN_MIN} y {INTERVALO_MAX_MIN} minutos."
        )));
    }
    let mut p = leer_preferencias(rutas);
    p.intervalo_min = Some(minutos);
    guardar_preferencias(rutas, &p)
}

/// Fecha de la última sincronización completa de este perfil.
pub fn ultima_sincronizacion(rutas: &RutasPerfil) -> Option<DateTime<Utc>> {
    leer_preferencias(rutas).ultima_sync
}

/// ¿Ya pasó el intervalo desde la última sincronización?
pub fn toca_sincronizar(rutas: &RutasPerfil) -> bool {
    toca_con_margen(rutas, 0)
}

/// Igual que [`toca_sincronizar`], con el margen del servicio del sistema ([`MARGEN_SERVICIO_MIN`]).
pub fn toca_sincronizar_servicio(rutas: &RutasPerfil) -> bool {
    toca_con_margen(rutas, MARGEN_SERVICIO_MIN)
}

fn toca_con_margen(rutas: &RutasPerfil, margen_min: u32) -> bool {
    let intervalo = intervalo_min(rutas);
    let minimo = intervalo.saturating_sub(margen_min).max(intervalo / 2);
    match ultima_sincronizacion(rutas) {
        None => true,
        Some(u) => Utc::now().signed_duration_since(u) >= chrono::Duration::minutes(minimo as i64),
    }
}

/// Días completos sin sincronizar (solo si el perfil está configurado y ya sincronizó alguna vez).
pub fn dias_sin_sincronizar(rutas: &RutasPerfil) -> Option<i64> {
    if !configurado(rutas) {
        return None;
    }
    ultima_sincronizacion(rutas).map(|u| Utc::now().signed_duration_since(u).num_days())
}

/// ¿Este perfil ya tiene la conexión al servidor configurada?
pub fn configurado(rutas: &RutasPerfil) -> bool {
    config::hay_configuracion(rutas)
}

/// Importa el archivo de conexión (`cred-server-remote-….json`). Devuelve el nombre del analista.
///
/// La contraseña maestra sale del propio archivo (v2) o, si no la trae (v1), de `fuente`.
pub fn importar_conexion(rutas: &RutasPerfil, texto: &str, fuente: &mut dyn FuenteContrasena) -> Resultado<String> {
    importar_con(rutas, texto, fuente, &LlaveroSistema, ParamsArgon::default())
}

fn importar_con(
    rutas: &RutasPerfil,
    texto: &str,
    fuente: &mut dyn FuenteContrasena,
    llavero: &dyn AlmacenLlaves,
    params: ParamsArgon,
) -> Resultado<String> {
    let a: ArchivoConexion = config::leer_archivo_conexion(texto)?;
    rutas.preparar()?;
    let del_archivo = a.contrasena_maestra.clone();
    let mut desde_archivo = |m: &str| del_archivo.clone().or_else(|| fuente.contrasena_maestra(m));
    let dek = perfil::obtener_o_crear_dek(rutas, llavero, &mut desde_archivo, params)?;
    config::importar_archivo_conexion(rutas, &dek, &a, None, params)?;
    registrar_para_servicio(rutas, &dek);
    log::info!("Conexión al servidor configurada para el analista «{}».", a.analista);
    Ok(a.analista.clone())
}

/// Resultado de un ciclo.
#[derive(Debug, Clone)]
pub struct ResultadoCiclo {
    /// La base se creó en este ciclo (primera vez en el equipo o base dañada).
    pub base_creada: bool,
    /// Filas que bajaron en la creación de la base.
    pub filas_hidratadas: u64,
    pub sync: ResumenSync,
}

/// Un ciclo completo para el perfil: prepara la base local (la crea e hidrata si falta) y sincroniza.
///
/// `fuente` solo se usa si la llave no está en el llavero del sistema. Devuelve [`Error::EnCurso`] si otro
/// proceso (la app o el servicio) ya está sincronizando este perfil.
pub fn ciclo(
    rutas: &RutasPerfil,
    fuente: &mut dyn FuenteContrasena,
    progreso: &(dyn Fn(Avance) + Send + Sync),
) -> Resultado<ResultadoCiclo> {
    ciclo_con(rutas, fuente, &LlaveroSistema, progreso, true)
}

/// Registra el perfil para el servicio sin sesión, si es el perfil instalado del usuario (no el portable).
/// Nunca falla: sin registro el perfil solo se sincroniza con la app abierta (D18).
fn registrar_para_servicio(rutas: &RutasPerfil, dek: &crate::crypto::Llave) {
    let instalado = match (std::fs::canonicalize(&rutas.raiz), std::fs::canonicalize(perfil::data_dir())) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    if !instalado {
        return;
    }
    if let Err(e) = maquina::registrar_perfil(&DirMaquina::predeterminada(), rutas, dek) {
        log::warn!("No se pudo registrar el perfil para la sincronización sin sesión: {e}");
    }
}

fn ciclo_con(
    rutas: &RutasPerfil,
    fuente: &mut dyn FuenteContrasena,
    llavero: &dyn AlmacenLlaves,
    progreso: &(dyn Fn(Avance) + Send + Sync),
    registrar: bool,
) -> Resultado<ResultadoCiclo> {
    if !configurado(rutas) {
        return Err(Error::otro("Este equipo aún no tiene el archivo de conexión al servidor."));
    }
    let _candado = Candado::tomar(rutas.candado("sync"), Duration::from_secs(3 * 3600))?;
    let dek = perfil::obtener_o_crear_dek(rutas, llavero, fuente, ParamsArgon::default())?;
    if registrar {
        registrar_para_servicio(rutas, &dek);
    }
    let cfg = config::leer_config_remota_perfil(rutas, &dek)?;
    let cred = config::leer_credenciales(rutas, &dek)?;
    let resultado = crate::runtime::bloquear(async {
        let (base, prep) = inicio::preparar_base_local(rutas, &dek, || remoto::conectar_pg(&cfg, &cred), progreso).await?;
        let (base_creada, filas_hidratadas) = match &prep {
            Preparacion::Existente => (false, 0),
            Preparacion::Creada { resumen, .. } => (true, resumen.total_filas()),
        };
        let r = async {
            let pg = remoto::conectar_pg(&cfg, &cred).await?;
            let almacen = Arc::new(AlmacenS3::new(&cfg)?);
            let boveda = Boveda::new(rutas.boveda(), &dek);
            let r = crate::sync::sincronizar(&base, &pg, almacen, &boveda).await;
            pg.close().await;
            r
        }
        .await;
        base.cerrar().await;
        Ok::<_, Error>(ResultadoCiclo { base_creada, filas_hidratadas, sync: r? })
    });
    let mut p = leer_preferencias(rutas);
    match &resultado {
        Ok(_) => {
            p.ultima_sync = Some(Utc::now());
            p.ultimo_error = None;
        }
        Err(e) => p.ultimo_error = Some(e.to_string()),
    }
    if let Err(e) = guardar_preferencias(rutas, &p) {
        log::warn!("No se pudo guardar sync.json: {e}");
    }
    resultado
}

// ---------------------------------------------------------------------------------------------------------------
// Servicio del sistema (sin sesión iniciada, 5.2 y 10.3)
// ---------------------------------------------------------------------------------------------------------------

/// Qué pasó con un perfil en una pasada del servicio.
#[derive(Debug)]
pub enum EstadoPerfil {
    /// El perfil no tiene archivo de conexión.
    NoConfigurado,
    /// Aún no se cumple el intervalo (la app abierta sincronizó hace poco).
    NoToca,
    Sincronizado(ResultadoCiclo),
}

/// Sincroniza un perfil con su DEK ya abierta (el servicio la sacó del registro). No toca el llavero del sistema.
pub fn sincronizar_perfil_con_llave(
    rutas: &RutasPerfil,
    dek: crate::crypto::Llave,
    forzar: bool,
) -> Resultado<EstadoPerfil> {
    if !configurado(rutas) {
        return Ok(EstadoPerfil::NoConfigurado);
    }
    if !forzar && !toca_sincronizar_servicio(rutas) {
        return Ok(EstadoPerfil::NoToca);
    }
    let llavero = LlaveroMemoria::default();
    llavero.guardar(&rutas.id_llavero(), &dek)?;
    ciclo_con(rutas, &mut |_: &str| None, &llavero, &|_| {}, false).map(EstadoPerfil::Sincronizado)
}

/// Crea la llave de máquina si falta (instalador, `--preparar-maquina`; requiere administrador).
pub fn preparar_maquina() -> Resultado<bool> {
    let dir = DirMaquina::predeterminada();
    maquina::preparar_maquina(&dir, &maquina::protecciones_del_sistema()).map(|(_, creada)| creada)
}

/// Resultado de una pasada del servicio.
#[derive(Debug, Default)]
pub struct ResumenServicio {
    pub registrados: usize,
    pub sincronizados: usize,
    pub sin_cambios: usize,
    pub errores: Vec<String>,
}

impl ResumenServicio {
    pub fn texto(&self) -> String {
        format!(
            "{} perfiles registrados: {} sincronizados, {} sin turno o sin conexión configurada, {} con error",
            self.registrados,
            self.sincronizados,
            self.sin_cambios,
            self.errores.len()
        )
    }
}

/// `--sync-once --todos-los-perfiles`: el servicio (root o SYSTEM) sincroniza cada perfil registrado.
///
/// En Unix cada perfil ajeno se sincroniza en un proceso hijo (`exe --sync-once --perfil <ruta> --llave-stdin`)
/// que corre con el UID y el grupo del dueño; la DEK viaja por stdin. En Windows se sincroniza en este mismo
/// proceso (los archivos nuevos heredan las ACL de la carpeta del usuario).
pub fn sincronizar_perfiles_registrados(exe: &Path, forzar: bool) -> Resultado<ResumenServicio> {
    let dir = DirMaquina::predeterminada();
    let (llave, _) = maquina::preparar_maquina(&dir, &maquina::protecciones_del_sistema())?;
    let registros = maquina::perfiles_registrados(&dir)?;
    let mut resumen = ResumenServicio { registrados: registros.len(), ..Default::default() };
    for r in registros {
        let dek = match llave.abrir_dek(&r) {
            Ok(d) => d,
            Err(e) => {
                resumen.errores.push(format!("{}: {e}", r.ruta.display()));
                continue;
            }
        };
        match sincronizar_registro(exe, &r, dek, forzar) {
            Ok(true) => resumen.sincronizados += 1,
            Ok(false) => resumen.sin_cambios += 1,
            Err(e) => resumen.errores.push(format!("{}: {e}", r.ruta.display())),
        }
    }
    Ok(resumen)
}

#[cfg(unix)]
fn sincronizar_registro(exe: &Path, r: &maquina::RegistroPerfil, dek: crate::crypto::Llave, forzar: bool) -> Resultado<bool> {
    let uid = r.uid.ok_or_else(|| Error::otro("el registro no indica el UID"))?;
    if uid == unsafe { libc::geteuid() } {
        return en_este_proceso(&r.ruta, dek, forzar);
    }
    let cuenta = maquina::cuenta_unix(uid).ok_or_else(|| Error::otro(format!("no existe la cuenta con UID {uid}")))?;
    let codigo = ejecutar_como(exe, &cuenta, &r.ruta, &dek, forzar)?;
    match codigo {
        0 => Ok(true),
        CODIGO_SIN_TURNO => Ok(false),
        c => Err(Error::otro(format!("la sincronización como «{}» terminó con código {c}", cuenta.nombre))),
    }
}

#[cfg(not(unix))]
fn sincronizar_registro(_exe: &Path, r: &maquina::RegistroPerfil, dek: crate::crypto::Llave, forzar: bool) -> Resultado<bool> {
    en_este_proceso(&r.ruta, dek, forzar)
}

fn en_este_proceso(ruta: &Path, dek: crate::crypto::Llave, forzar: bool) -> Resultado<bool> {
    let rutas = RutasPerfil::new(ruta);
    match sincronizar_perfil_con_llave(&rutas, dek, forzar)? {
        EstadoPerfil::Sincronizado(res) => {
            log::info!("Perfil '{}': {}", ruta.display(), res.sync.texto());
            Ok(true)
        }
        EstadoPerfil::NoConfigurado | EstadoPerfil::NoToca => Ok(false),
    }
}

/// Código de salida del proceso hijo cuando no tocaba sincronizar o el perfil no tiene conexión.
pub const CODIGO_SIN_TURNO: i32 = 3;

/// Lanza `exe --sync-once --perfil <ruta> --llave-stdin` como la cuenta indicada, con un entorno mínimo.
#[cfg(unix)]
fn ejecutar_como(exe: &Path, cuenta: &maquina::CuentaUnix, ruta: &Path, dek: &crate::crypto::Llave, forzar: bool) -> Resultado<i32> {
    use std::io::Write;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let mut cmd = Command::new(exe);
    cmd.arg("--sync-once").arg("--perfil").arg(ruta).arg("--llave-stdin");
    if forzar {
        cmd.arg("--forzar");
    }
    cmd.env_clear()
        .env("HOME", &cuenta.home)
        .env("USER", &cuenta.nombre)
        .env("LOGNAME", &cuenta.nombre)
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("LANG", std::env::var("LANG").unwrap_or_else(|_| "C.UTF-8".into()));
    for v in ["RUST_LOG", crate::maquina::ENV_DIR_MAQUINA] {
        if let Some(x) = std::env::var_os(v) {
            cmd.env(v, x);
        }
    }
    // Al fijar el UID desde root, std quita también los grupos suplementarios (setgroups vacío).
    cmd.uid(cuenta.uid).gid(cuenta.gid).current_dir(&cuenta.home).stdin(Stdio::piped());
    let mut hijo = cmd.spawn().map_err(|e| Error::otro(format!("no se pudo lanzar la sincronización como «{}»: {e}", cuenta.nombre)))?;
    if let Some(mut stdin) = hijo.stdin.take() {
        let mut linea = zeroize::Zeroizing::new(hex::encode(dek.bytes()));
        linea.push('\n');
        stdin.write_all(linea.as_bytes())?;
    }
    let estado = hijo.wait()?;
    Ok(estado.code().unwrap_or(-1))
}

/// Lee la DEK que el servicio pasa por stdin al proceso hijo (`--llave-stdin`).
pub fn leer_llave_de(entrada: &mut dyn std::io::Read) -> Resultado<crate::crypto::Llave> {
    let mut texto = zeroize::Zeroizing::new(String::new());
    entrada.read_to_string(&mut texto)?;
    let bytes = zeroize::Zeroizing::new(hex::decode(texto.trim()).map_err(|_| Error::otro("llave no hexadecimal"))?);
    let arr: [u8; 32] = bytes.as_slice().try_into().map_err(|_| Error::otro("la llave debe tener 32 bytes"))?;
    Ok(crate::crypto::Llave::desde_bytes(arr))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llavero::LlaveroMemoria;

    #[test]
    fn intervalo_configurable_y_acotado() {
        let d = tempfile::tempdir().unwrap();
        let rutas = RutasPerfil::new(d.path());
        assert_eq!(intervalo_min(&rutas), INTERVALO_PREDETERMINADO_MIN);
        fijar_intervalo_min(&rutas, 15).unwrap();
        assert_eq!(intervalo_min(&rutas), 15);
        assert!(fijar_intervalo_min(&rutas, 1).is_err());
        assert!(fijar_intervalo_min(&rutas, 5000).is_err());
        assert!(toca_sincronizar(&rutas), "nunca ha sincronizado");
        let mut p = leer_preferencias(&rutas);
        p.ultima_sync = Some(Utc::now());
        guardar_preferencias(&rutas, &p).unwrap();
        assert!(!toca_sincronizar(&rutas));
        assert_eq!(intervalo_min(&rutas), 15, "guardar la fecha no pierde el intervalo");
    }

    #[test]
    fn el_servicio_sincroniza_con_margen() {
        let d = tempfile::tempdir().unwrap();
        let rutas = RutasPerfil::new(d.path());
        let hace = |min: i64| {
            let mut p = leer_preferencias(&rutas);
            p.ultima_sync = Some(Utc::now() - chrono::Duration::minutes(min));
            guardar_preferencias(&rutas, &p).unwrap();
        };
        hace(55);
        assert!(!toca_sincronizar(&rutas), "la app espera la hora completa");
        assert!(toca_sincronizar_servicio(&rutas), "el temporizador horario no se salta un turno");
        hace(45);
        assert!(!toca_sincronizar_servicio(&rutas));
        // Con intervalos cortos el margen no deja el mínimo por debajo de la mitad.
        fijar_intervalo_min(&rutas, 10).unwrap();
        hace(4);
        assert!(!toca_sincronizar_servicio(&rutas));
        hace(5);
        assert!(toca_sincronizar_servicio(&rutas));
    }

    #[test]
    fn llave_por_stdin_y_perfil_sin_conexion() {
        let dek = crate::crypto::Llave::aleatoria();
        let texto = format!("{}\n", hex::encode(dek.bytes()));
        assert_eq!(leer_llave_de(&mut texto.as_bytes()).unwrap().bytes(), dek.bytes());
        assert!(leer_llave_de(&mut "abc".as_bytes()).is_err());
        assert!(leer_llave_de(&mut "00".as_bytes()).is_err());

        let d = tempfile::tempdir().unwrap();
        let rutas = RutasPerfil::new(d.path());
        assert!(matches!(sincronizar_perfil_con_llave(&rutas, dek, true).unwrap(), EstadoPerfil::NoConfigurado));
    }

    #[test]
    fn importa_con_la_contrasena_del_archivo_y_sin_red() {
        let d = tempfile::tempdir().unwrap();
        let rutas = RutasPerfil::new(d.path());
        let llavero = LlaveroMemoria::default();
        let texto = r#"{"formato":"docupload-conexion","version":2,"analista":"Ana","contrasena_maestra":"m",
            "postgres":{"host":"127.0.0.1","port":1,"user":"analista_ana","password":"pw"},
            "rustfs":{"endpoint":"http://127.0.0.1:1","access_key":"k","secret_key":"s"}}"#;
        let mut nunca = |_: &str| -> Option<String> { panic!("no debe pedir la contraseña") };
        assert_eq!(importar_con(&rutas, texto, &mut nunca, &llavero, ParamsArgon::pruebas()).unwrap(), "Ana");
        assert!(configurado(&rutas));
        assert!(rutas.llave_envuelta().exists());
        // Sin servidor: el ciclo falla sin dejar base a medias y guarda el error.
        let r = ciclo_con(&rutas, &mut |_: &str| None, &llavero, &|_| {}, false);
        assert!(r.is_err());
        assert!(!rutas.db().exists());
        assert!(leer_preferencias(&rutas).ultimo_error.is_some());
        assert!(dias_sin_sincronizar(&rutas).is_none());
    }
}
