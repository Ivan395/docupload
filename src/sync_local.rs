//! Base local cifrada y sincronización con el servidor central (crate `docu_local`).
//!
//! - La primera vez que el perfil tiene su archivo de conexión, se crea la base SQLite cifrada y la bóveda, y se
//!   llenan con los datos del servidor (D36). Después todo se lee de este equipo.
//! - Con la app abierta, cada alta, edición o borrado se sube al servidor en cuanto se guarda en este equipo, y los
//!   cambios del servidor se bajan cada minuto. Si el servidor no responde se reintenta cada 30 segundos.
//! - Con la app cerrada lo lanza cada 5 minutos el servicio del sistema (`--sync-once --todos-los-perfiles`, como
//!   root o SYSTEM; intervalo con `--intervalo-sync <min>` o `DOCU_SYNC_INTERVALO_MIN`), que recorre los
//!   perfiles registrados en la carpeta de máquina (`docu_local::maquina`). Solo sincroniza si ya pasó el
//!   intervalo, con un margen de [`docu_local::motor::MARGEN_SERVICIO_MIN`] minutos.
//! - Si lleva [`docu_local::motor::DIAS_AVISO`] días sin sincronizar, se avisa al abrir (D17).
//! - `--rehidratar [--forzar]`: sube lo pendiente, aparta la base local (`docupload.db.rehidratada-<fecha>`, nunca
//!   se borra) y crea una nueva desde el servidor. Sin `--forzar` no se aparta si quedan cambios sin subir.
//! - Cambio de la contraseña del analista en el servidor: [`cambiar_contrasena`] (la cambia en el servidor) y
//!   [`actualizar_contrasena_local`] (ya cambiada en otro equipo; solo guarda la nueva si el servidor la acepta).

use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use docu_local::motor;
use docu_local::perfil::RutasPerfil;

/// Disparador global para despertar al hilo de sincronización inmediatamente tras cambios locales.
static DISPARADOR_SYNC: OnceLock<Arc<(Mutex<bool>, Condvar)>> = OnceLock::new();

fn disparador_sync() -> &'static Arc<(Mutex<bool>, Condvar)> {
    DISPARADOR_SYNC.get_or_init(|| Arc::new((Mutex::new(false), Condvar::new())))
}

/// Avisa al hilo de sincronización en segundo plano que existen cambios locales listos para subir.
/// Nunca bloquea: es seguro llamarla desde la interfaz o cualquier hilo de trabajo.
pub fn notificar_cambios_locales() {
    let par = disparador_sync();
    if let Ok(mut pendiente) = par.0.lock() {
        *pendiente = true;
        par.1.notify_one();
    }
}

/// Sincroniza una vez y termina (lo usan los temporizadores del sistema).
pub const ARG_SYNC_ONCE: &str = "--sync-once";
/// Con `--sync-once`: sincroniza aunque no haya pasado el intervalo.
pub const ARG_FORZAR: &str = "--forzar";
/// Con `--sync-once`: todos los perfiles registrados en el equipo (servicio del sistema, como administrador).
pub const ARG_TODOS: &str = "--todos-los-perfiles";
/// Con `--sync-once`: un perfil concreto; con `--llave-stdin` la DEK llega por la entrada estándar (proceso hijo
/// que el servicio lanza como el dueño del perfil).
pub const ARG_PERFIL: &str = "--perfil";
pub const ARG_LLAVE_STDIN: &str = "--llave-stdin";
/// Rehidrata la base local desde el servidor (ver [`docu_local::motor::rehidratar`]).
pub const ARG_REHIDRATAR: &str = "--rehidratar";
/// Crea la llave de máquina (instalador, como administrador).
pub const ARG_PREPARAR_MAQUINA: &str = "--preparar-maquina";
/// Fija los minutos entre sincronizaciones: `--intervalo-sync <min>`.
pub const ARG_INTERVALO: &str = "--intervalo-sync";

fn rutas() -> RutasPerfil {
    RutasPerfil::predeterminada()
}

/// Contraseña maestra cuando la llave no está en el llavero del sistema: la del archivo de conexión, si sigue
/// en las carpetas habituales. Nunca se pide por pantalla desde aquí.
pub fn contrasena_del_archivo() -> Option<String> {
    let ruta = crate::conexion::buscar_archivo_conexion()?;
    let texto = std::fs::read_to_string(ruta).ok()?;
    let v: serde_json::Value = serde_json::from_str(&texto).ok()?;
    v.get("contrasena_maestra").and_then(|c| c.as_str()).map(str::to_string)
}

/// Usuario de PostgreSQL y nombre del analista configurado en este perfil (del archivo de conexión importado).
pub fn credenciales_del_equipo() -> Result<docu_local::config::CredencialesAnalista, String> {
    motor::credenciales_del_perfil(&rutas(), &mut |_: &str| contrasena_del_archivo()).map_err(|e| e.to_string())
}

/// Importa el archivo de conexión en la configuración cifrada del perfil. Devuelve el nombre del analista.
pub fn importar(origen: &Path) -> Result<String, String> {
    let texto = std::fs::read_to_string(origen).map_err(|e| format!("No se pudo leer '{}': {}", origen.display(), e))?;
    let analista = motor::importar_conexion(&rutas(), &texto, &mut |_: &str| None).map_err(|e| e.to_string())?;
    log::info!("Archivo de conexión '{}' importado (analista «{}»).", origen.display(), analista);
    Ok(analista)
}

/// ¿El perfil ya tiene la conexión al servidor configurada?
pub fn configurado() -> bool {
    motor::configurado(&rutas())
}

/// Un ciclo: crea la base local si falta y sincroniza. Devuelve un resumen legible.
pub fn sincronizar_ahora() -> Result<String, String> {
    let r = rutas();
    let inicio = std::time::Instant::now();
    match motor::ciclo(&r, &mut |_: &str| contrasena_del_archivo(), &|_| {}) {
        Ok(res) => {
            let mut texto = String::new();
            if res.base_creada {
                texto.push_str(&format!("Base local creada con {} filas del servidor. ", res.filas_hidratadas));
            }
            texto.push_str(&format!("Sincronización: {} ({:.1} s).", res.sync.texto(), inicio.elapsed().as_secs_f64()));
            log::info!("{texto}");
            recalcular_reportes_pendientes();
            crate::analista_view_logic::refrescar_analista_del_equipo();
            Ok(texto)
        }
        Err(docu_local::Error::EnCurso) => Ok("Otra parte del programa ya está sincronizando.".into()),
        Err(e) => {
            log::warn!("Sincronización con el servidor central: {e}");
            Err(e.to_string())
        }
    }
}

/// Datos (host, puerto, base, usuario, contraseña) de la base PostgreSQL anterior de este equipo, del archivo
/// `db_config.json`, para sembrar la base local sin servidor central. `None` si el archivo falta, no se entiende
/// o no tiene servidor.
fn semilla_del_archivo_anterior() -> Option<(String, u16, String, String, String)> {
    let texto = std::fs::read_to_string(crate::db::config::get_active_config_path()).ok()?;
    let v: serde_json::Value = serde_json::from_str(&texto).ok()?;
    let texto_de = |clave: &str| v.get(clave).and_then(|c| c.as_str()).unwrap_or("").to_string();
    let host = texto_de("host");
    if host.trim().is_empty() {
        return None;
    }
    let puerto = v.get("port").and_then(|p| p.as_u64()).and_then(|p| u16::try_from(p).ok()).unwrap_or(5432);
    Some((host, puerto, texto_de("database"), texto_de("user"), texto_de("password")))
}

/// Crea la base local de este equipo sin servidor central (sembrada con la base PostgreSQL anterior, si la hay).
/// Devuelve el número de filas sembradas. Si otra parte ya la está creando, el error es el mensaje de
/// `docu_local::Error::EnCurso`.
pub fn crear_base_sin_servidor() -> Result<u64, String> {
    let semilla_datos = semilla_del_archivo_anterior();
    let con_semilla = semilla_datos.is_some();
    let semilla = semilla_datos.map(|(host, puerto, base, usuario, contrasena)| {
        docu_local::inicio::opciones_semilla(&host, puerto, &base, &usuario, &contrasena)
    });
    let filas = motor::crear_base_sin_servidor(&rutas(), &mut |_: &str| contrasena_del_archivo(), semilla)
        .map_err(|e| e.to_string())?;
    log::info!(
        "Base local creada sin servidor central{}: {filas} filas sembradas.",
        if con_semilla { " (semilla de la base anterior)" } else { "" }
    );
    Ok(filas)
}

/// Recalcula los reportes de las revisiones editables cuyas cédulas bajó la última sincronización (9.2).
fn recalcular_reportes_pendientes() {
    let Some(pool) = crate::db::client::get_global_pool() else { return };
    let mut c = match pool.get() {
        Ok(c) => c,
        Err(e) => {
            log::warn!("Recálculo tras la sincronización: {e}");
            return;
        }
    };
    match crate::db::recalculo_sync::recalcular_rp_pendientes(&mut c) {
        Ok(0) => {}
        Ok(n) => log::info!("Tras la sincronización se recalcularon {n} revisiones."),
        Err(e) => log::warn!("Recálculo tras la sincronización: {e}"),
    }
}

/// Herramienta de fusión de empleados duplicados (sección 9.6, candado en el servidor).
pub const HERRAMIENTA_FUSION_DUPLICADOS: &str = "fusion_duplicados";

/// Ejecuta `trabajo` con el candado de mantenimiento del servidor (9.6): exige conexión, sincroniza antes y
/// después para que el resultado llegue a los demás equipos, y suelta el candado y la conexión siempre.
pub fn con_candado_mantenimiento<T>(herramienta: &str, trabajo: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    const SIN_SERVIDOR: &str = "Esta herramienta requiere conexión con el servidor central";
    let (cfg, cred) = {
        let b = crate::db::client::boveda().map_err(|e| format!("{SIN_SERVIDOR}: {e}"))?;
        let cfg = docu_local::config::leer_config_remota_perfil(&b.rutas, &b.dek).map_err(|e| format!("{SIN_SERVIDOR}: {e}"))?;
        let cred = docu_local::config::leer_credenciales(&b.rutas, &b.dek).map_err(|e| format!("{SIN_SERVIDOR}: {e}"))?;
        (cfg, cred)
    };
    let pg = docu_local::runtime::bloquear(docu_local::remoto::conectar_pg(&cfg, &cred))
        .map_err(|e| format!("{SIN_SERVIDOR} (revisa NordVPN): {e}"))?;
    let candado = match docu_local::runtime::bloquear(docu_local::remoto::CandadoMantenimiento::tomar(
        &pg,
        docu_local::remoto::id_candado(herramienta),
    )) {
        Ok(Some(candado)) => candado,
        Ok(None) => {
            docu_local::runtime::bloquear(docu_local::remoto::cerrar_pg(&pg));
            return Err(format!("Otro equipo está usando la herramienta «{herramienta}». Intenta más tarde."));
        }
        Err(e) => {
            docu_local::runtime::bloquear(docu_local::remoto::cerrar_pg(&pg));
            return Err(format!("{SIN_SERVIDOR} (revisa NordVPN): {e}"));
        }
    };
    let resultado = match sincronizar_ahora() {
        Err(e) => Err(e),
        Ok(_) => trabajo().inspect(|_| {
            if let Err(e) = sincronizar_ahora() {
                log::warn!("Sincronización tras la herramienta «{herramienta}»: {e}");
            }
        }),
    };
    if let Err(e) = docu_local::runtime::bloquear(candado.soltar()) {
        log::warn!("No se pudo soltar el candado de «{herramienta}»: {e}");
    }
    docu_local::runtime::bloquear(docu_local::remoto::cerrar_pg(&pg));
    resultado
}

/// Argumentos de línea de comandos de la sincronización. `Some(código)` si se atendió alguno.
pub fn ejecutar_desde_argumentos(args: &[String]) -> Option<i32> {
    if let Some(pos) = args.iter().position(|a| a == ARG_INTERVALO) {
        let Some(min) = args.get(pos + 1).and_then(|m| m.trim().parse::<u32>().ok()) else {
            eprintln!(
                "Uso: docu_ffacd {ARG_INTERVALO} <minutos>   (entre {} y {})",
                motor::INTERVALO_MIN_MIN,
                motor::INTERVALO_MAX_MIN
            );
            return Some(2);
        };
        return Some(match motor::fijar_intervalo_min(&rutas(), min) {
            Ok(()) => {
                println!("La sincronización con el servidor será cada {min} minutos.");
                0
            }
            Err(e) => {
                eprintln!("{e}");
                2
            }
        });
    }
    if args.iter().any(|a| a == ARG_REHIDRATAR) {
        return Some(match rehidratar(args.iter().any(|a| a == ARG_FORZAR)) {
            Ok(t) => {
                println!("{t}");
                0
            }
            Err(e) => {
                eprintln!("DocUpload: no se pudo rehidratar la base local: {e}");
                1
            }
        });
    }
    if args.iter().any(|a| a == ARG_PREPARAR_MAQUINA) {
        return Some(match motor::preparar_maquina() {
            Ok(creada) => {
                println!("DocUpload: llave de máquina {}.", if creada { "creada" } else { "ya existía" });
                0
            }
            Err(e) => {
                eprintln!("DocUpload: no se pudo preparar la llave de máquina: {e}");
                1
            }
        });
    }
    if !args.iter().any(|a| a == ARG_SYNC_ONCE) {
        return None;
    }
    let forzar = args.iter().any(|a| a == ARG_FORZAR);
    if args.iter().any(|a| a == ARG_TODOS) {
        return Some(sincronizar_todos(forzar));
    }
    if let Some(pos) = args.iter().position(|a| a == ARG_PERFIL) {
        let Some(ruta) = args.get(pos + 1) else {
            eprintln!("Uso: docu_ffacd {ARG_SYNC_ONCE} {ARG_PERFIL} <carpeta> {ARG_LLAVE_STDIN}");
            return Some(2);
        };
        if !args.iter().any(|a| a == ARG_LLAVE_STDIN) {
            eprintln!("DocUpload: {ARG_PERFIL} requiere {ARG_LLAVE_STDIN}.");
            return Some(2);
        }
        return Some(sincronizar_perfil_hijo(Path::new(ruta), forzar));
    }
    let r = rutas();
    if !motor::configurado(&r) {
        // Perfil sin archivo de conexión (o cuenta de sistema): no hay nada que sincronizar.
        println!("DocUpload: este perfil no tiene archivo de conexión; no se sincroniza.");
        return Some(0);
    }
    if !forzar && !motor::toca_sincronizar_servicio(&r) {
        return Some(0);
    }
    Some(match sincronizar_ahora() {
        Ok(t) => {
            println!("{t}");
            0
        }
        Err(e) => {
            eprintln!("DocUpload: no se pudo sincronizar: {e}");
            1
        }
    })
}

/// Rehidrata la base local: sube lo pendiente, aparta la base anterior y baja una nueva del servidor.
pub fn rehidratar(forzar: bool) -> Result<String, String> {
    let inicio = std::time::Instant::now();
    let (apartada, res) = motor::rehidratar(&rutas(), &mut |_: &str| contrasena_del_archivo(), forzar, &|_| {})
        .map_err(|e| e.to_string())?;
    let mut texto = String::new();
    if let Some(ruta) = apartada {
        texto.push_str(&format!("Base anterior apartada en '{}'. ", ruta.display()));
    }
    texto.push_str(&format!(
        "Base local rehidratada con {} filas del servidor. Sincronización: {} ({:.1} s).",
        res.filas_hidratadas,
        res.sync.texto(),
        inicio.elapsed().as_secs_f64()
    ));
    log::info!("{texto}");
    recalcular_reportes_pendientes();
    Ok(texto)
}

/// Cambia la contraseña del analista en el servidor y la guarda en este equipo.
pub fn cambiar_contrasena(nueva: &str) -> Result<(), String> {
    motor::cambiar_contrasena(&rutas(), &mut |_: &str| contrasena_del_archivo(), nueva).map_err(|e| e.to_string())
}

/// Guarda la contraseña ya cambiada en el servidor desde otro equipo, si el servidor la acepta.
pub fn actualizar_contrasena_local(nueva: &str) -> Result<(), String> {
    motor::actualizar_contrasena_local(&rutas(), &mut |_: &str| contrasena_del_archivo(), nueva).map_err(|e| e.to_string())
}

/// `--sync-once --todos-los-perfiles`: lo ejecuta el servicio del sistema cada hora.
fn sincronizar_todos(forzar: bool) -> i32 {
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("DocUpload: no se pudo ubicar el ejecutable: {e}");
            return 1;
        }
    };
    match motor::sincronizar_perfiles_registrados(&exe, forzar) {
        Ok(res) => {
            println!("DocUpload: {}.", res.texto());
            for e in &res.errores {
                eprintln!("DocUpload: {e}");
            }
            log::info!("Servicio de sincronización: {}.", res.texto());
            if res.errores.is_empty() { 0 } else { 1 }
        }
        Err(e) => {
            eprintln!("DocUpload: {e}");
            1
        }
    }
}

/// Proceso hijo del servicio: ya corre como el dueño del perfil y recibe la DEK por stdin.
fn sincronizar_perfil_hijo(ruta: &Path, forzar: bool) -> i32 {
    let dek = match motor::leer_llave_de(&mut std::io::stdin().lock()) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("DocUpload: {e}");
            return 2;
        }
    };
    let inicio = std::time::Instant::now();
    match motor::sincronizar_perfil_con_llave(&RutasPerfil::new(ruta), dek, forzar) {
        Ok(motor::EstadoPerfil::Sincronizado(res)) => {
            let mut texto = String::new();
            if res.base_creada {
                texto.push_str(&format!("Base local creada con {} filas del servidor. ", res.filas_hidratadas));
            }
            texto.push_str(&format!("Sincronización: {} ({:.1} s).", res.sync.texto(), inicio.elapsed().as_secs_f64()));
            println!("DocUpload ({}): {texto}", ruta.display());
            log::info!("{texto}");
            0
        }
        Ok(motor::EstadoPerfil::NoConfigurado | motor::EstadoPerfil::NoToca) => motor::CODIGO_SIN_TURNO,
        Err(docu_local::Error::EnCurso) => motor::CODIGO_SIN_TURNO,
        Err(e) => {
            eprintln!("DocUpload ({}): no se pudo sincronizar: {e}", ruta.display());
            log::warn!("Sincronización del servicio: {e}");
            1
        }
    }
}

/// Cada cuánto revisa el hilo de la app si hay cambios locales sin subir (filas o archivos).
const REVISION_PENDIENTES: Duration = Duration::from_secs(3);
/// Cada cuánto baja los cambios del servidor aunque este equipo no haya cambiado nada.
const INTERVALO_BAJADA: Duration = Duration::from_secs(60);
/// Pausa mínima para volver a intentar lo que quedó pendiente tras un ciclo que sí se completó.
const MINIMO_ENTRE_REINTENTOS: Duration = Duration::from_secs(10);
/// Espera antes de reintentar tras un fallo (sin conexión, VPN caída…).
const REINTENTO_TRAS_FALLO: Duration = Duration::from_secs(30);

/// Cambios locales que aún no llegan al servidor, contados con la base abierta de la app (sin abrir otra).
fn hay_pendientes_locales() -> bool {
    let Some(pool) = crate::db::client::get_global_pool() else { return false };
    let Ok(mut c) = pool.get() else { return false };
    c.query_one(
        "SELECT (SELECT count(*) FROM sync_salida WHERE estado = 'PENDIENTE') \
              + (SELECT count(*) FROM vault_objects WHERE sync_state IN ('PENDIENTE_SUBIDA','PENDIENTE_TRASH','PENDIENTE_BORRADO'))",
        &[],
    )
    .map(|f| f.get::<_, i64>(0) > 0)
    .unwrap_or(false)
}

/// Devuelve a la cola los cambios que el servidor rechazó varias veces (estado `ERROR`), para que se reintenten:
/// un error del servidor ya corregido (como el de los borrados, `cannot delete from scalar`) no deja cambios
/// atorados para siempre. Se hace una vez al abrir la app.
fn reintentar_cambios_con_error() {
    let Some(pool) = crate::db::client::get_global_pool() else { return };
    let Ok(mut c) = pool.get() else { return };
    match c.execute("UPDATE sync_salida SET estado = 'PENDIENTE', intentos = 0 WHERE estado = 'ERROR'", &[]) {
        Ok(0) => {}
        Ok(n) => log::info!("Sincronización: {n} cambios que el servidor había rechazado vuelven a la cola."),
        Err(e) => log::warn!("Sincronización: no se pudieron reintentar los cambios con error: {e}"),
    }
}

/// Hilo de la app: sube los cambios locales en cuanto existen (aviso de [`notificar_cambios_locales`] o revisión
/// de la cola cada [`REVISION_PENDIENTES`]), baja los del servidor cada [`INTERVALO_BAJADA`] y, si falla, reintenta
/// a los [`REINTENTO_TRAS_FALLO`]. El avance solo queda en el registro: la interfaz no lo muestra.
pub fn iniciar_en_segundo_plano() {
    let par = Arc::clone(disparador_sync());
    let r = std::thread::Builder::new().name("docu-sync".into()).spawn(move || {
        let mut preparado = false;
        let mut ultimo_intento: Option<std::time::Instant> = None;
        let mut ultimo_fallo = false;

        loop {
            // Al abrir la base: reintentar lo rechazado, borrar los archivos sin cliente ni registro patronal y
            // recalcular lo que dejó pendiente la última bajada.
            if !preparado && crate::db::client::get_global_pool().is_some() {
                reintentar_cambios_con_error();
                if let Err(e) = crate::rustfs::limpiar_archivos_sin_contexto() {
                    log::warn!("No se pudieron borrar los archivos sin cliente ni registro patronal: {e}");
                }
                recalcular_reportes_pendientes();
                preparado = true;
            }

            let notificado = {
                let mut pendiente = par.0.lock().unwrap_or_else(|e| e.into_inner());
                if !*pendiente {
                    let (guardia, _) =
                        par.1.wait_timeout(pendiente, REVISION_PENDIENTES).unwrap_or_else(|e| e.into_inner());
                    pendiente = guardia;
                }
                std::mem::take(&mut *pendiente)
            };
            if notificado {
                // Agrupa una ráfaga de escrituras locales en un solo ciclo.
                std::thread::sleep(Duration::from_millis(600));
                *par.0.lock().unwrap_or_else(|e| e.into_inner()) = false;
            }

            let rutas = rutas();
            if !motor::configurado(&rutas) {
                continue;
            }
            let desde_ultimo = ultimo_intento.map(|t| t.elapsed());
            let toca = if ultimo_fallo {
                desde_ultimo.is_none_or(|d| d >= REINTENTO_TRAS_FALLO)
            } else {
                notificado
                    || desde_ultimo.is_none_or(|d| d >= INTERVALO_BAJADA)
                    // Lo que quedó en la cola tras el último ciclo (un archivo que no subió, un cambio que el
                    // servidor rechazó) se reintenta con una pausa, no cada 3 segundos.
                    || (desde_ultimo.is_none_or(|d| d >= MINIMO_ENTRE_REINTENTOS) && hay_pendientes_locales())
            };
            if !toca {
                continue;
            }
            ultimo_intento = Some(std::time::Instant::now());
            ultimo_fallo = sincronizar_ahora().is_err();
        }
    });
    if let Err(e) = r {
        log::warn!("No se pudo iniciar la sincronización en segundo plano: {e}");
    }
}

/// Aviso al abrir si lleva varios días sin sincronizar (D17).
pub fn avisar_si_no_sincroniza() {
    let Some(dias) = motor::dias_sin_sincronizar(&rutas()) else { return };
    if dias < motor::DIAS_AVISO {
        return;
    }
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Warning)
        .set_title("Sincronización con el servidor")
        .set_description(format!(
            "Este equipo lleva {dias} días sin sincronizar con el servidor central.\n\n\
             Revisa que NordVPN esté conectado y con Meshnet activo. Tus datos siguen guardados en este equipo."
        ))
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argumento_de_rehidratar() {
        assert_eq!(ARG_REHIDRATAR, "--rehidratar");
    }

    #[test]
    fn argumentos() {
        assert_eq!(ejecutar_desde_argumentos(&["app".into()]), None);
        assert_eq!(ejecutar_desde_argumentos(&["app".into(), ARG_INTERVALO.into()]), Some(2));
        assert_eq!(ejecutar_desde_argumentos(&["app".into(), ARG_INTERVALO.into(), "x".into()]), Some(2));
        assert_eq!(ejecutar_desde_argumentos(&["app".into(), ARG_INTERVALO.into(), "1".into()]), Some(2));
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(ejecutar_desde_argumentos(&s(&["app", ARG_SYNC_ONCE, ARG_PERFIL])), Some(2));
        assert_eq!(ejecutar_desde_argumentos(&s(&["app", ARG_SYNC_ONCE, ARG_PERFIL, "/tmp"])), Some(2));
    }
}
