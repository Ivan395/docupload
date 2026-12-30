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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use docu_local::motor;
use docu_local::perfil::RutasPerfil;

/// Disparador global para despertar al hilo de sincronización inmediatamente tras cambios locales.
static DISPARADOR_SYNC: OnceLock<Arc<(Mutex<bool>, Condvar)>> = OnceLock::new();

type ObservadorRemoto = Arc<dyn Fn() + Send + Sync + 'static>;
static OBSERVADORES_REMOTOS: OnceLock<Mutex<Vec<ObservadorRemoto>>> = OnceLock::new();
static OBSERVADORES_BASE_LLENADA: OnceLock<Mutex<Vec<ObservadorRemoto>>> = OnceLock::new();
static ESCUCHA_RT_INICIADA: AtomicBool = AtomicBool::new(false);

fn disparador_sync() -> &'static Arc<(Mutex<bool>, Condvar)> {
    DISPARADOR_SYNC.get_or_init(|| Arc::new((Mutex::new(false), Condvar::new())))
}

fn observadores_remotos() -> &'static Mutex<Vec<ObservadorRemoto>> {
    OBSERVADORES_REMOTOS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Registra un callback que se invocará cuando lleguen cambios remotos desde PostgreSQL
/// (especialmente en `revisiones_permisos` y `alertas`). Seguro para llamar desde cualquier hilo.
pub fn registrar_observador_remoto(cb: Box<dyn Fn() + Send + Sync + 'static>) {
    if let Ok(mut lista) = observadores_remotos().lock() {
        lista.push(Arc::from(cb));
    }
}

fn notificar_observadores_remotos() {
    let callbacks: Vec<ObservadorRemoto> = {
        let lista = observadores_remotos().lock().unwrap_or_else(|e| e.into_inner());
        lista.clone()
    };
    for cb in callbacks {
        cb();
    }
}

fn observadores_base_llenada() -> &'static Mutex<Vec<ObservadorRemoto>> {
    OBSERVADORES_BASE_LLENADA.get_or_init(|| Mutex::new(Vec::new()))
}

/// Registra un callback que se invocará cuando la sincronización cree y llene la base local
/// desde el servidor (`res.base_creada`). Seguro para llamar desde cualquier hilo.
pub fn registrar_observador_base_llenada(cb: Box<dyn Fn() + Send + Sync + 'static>) {
    if let Ok(mut lista) = observadores_base_llenada().lock() {
        lista.push(Arc::from(cb));
    }
}

fn notificar_observadores_base_llenada() {
    let callbacks: Vec<ObservadorRemoto> = {
        let lista = observadores_base_llenada().lock().unwrap_or_else(|e| e.into_inner());
        lista.clone()
    };
    for cb in callbacks {
        cb();
    }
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
    let inicio = Instant::now();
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
            let unida = crate::db::client::salio_de_modo_local();
            let llenada = res.base_creada || unida;
            if llenada {
                notificar_observadores_base_llenada();
            }
            if res.sync.bajados > 0 || llenada {
                notificar_observadores_remotos();
            }
            Ok(texto)
        }
        Err(docu_local::Error::EnCurso) => Ok("Otra parte del programa ya está sincronizando.".into()),
        Err(e) => {
            log::warn!("Sincronización con el servidor central: {e}");
            Err(e.to_string())
        }
    }
}

/// Espera máxima a que otro ciclo libere el candado antes de rendirse y dejar el cambio al hilo en segundo plano.
const ESPERA_CANDADO_MAX: Duration = Duration::from_secs(15);
/// Pausa entre reintentos mientras otro ciclo tiene el candado.
const PAUSA_CANDADO: Duration = Duration::from_millis(400);

/// Sincronización rápida de BD con espera: si otro ciclo tiene el candado (`EnCurso`), reintenta cada 400 ms
/// hasta 15 s. Si se agota, avisa al hilo de sincronización en segundo plano y devuelve `Ok(None)`: así un cambio
/// de permisos no se queda esperando al siguiente ciclo (hasta 60 s).
fn sincronizar_bd_rapida_con_espera() -> Result<Option<docu_local::sync::ResumenSync>, docu_local::Error> {
    let r = rutas();
    let inicio = Instant::now();
    loop {
        match motor::sincronizar_bd_rapida(&r, &mut |_: &str| contrasena_del_archivo()) {
            Ok(res) => return Ok(Some(res)),
            Err(docu_local::Error::EnCurso) if inicio.elapsed() < ESPERA_CANDADO_MAX => {
                std::thread::sleep(PAUSA_CANDADO);
            }
            Err(docu_local::Error::EnCurso) => {
                notificar_cambios_locales();
                return Ok(None);
            }
            Err(e) => return Err(e),
        }
    }
}

/// Sincronización rápida solo de base de datos (sin listar ni sincronizar RustFS), pensada para propagar
/// y recibir cambios de permisos y alertas en menos de 0.5 s.
///
/// Bloqueante (hasta 15 s si otro ciclo tiene el candado): llamarla solo desde hilos secundarios.
pub fn sincronizar_permisos_rapido() -> Result<String, String> {
    let inicio = Instant::now();
    match sincronizar_bd_rapida_con_espera() {
        Ok(Some(res)) => {
            let unida = crate::db::client::salio_de_modo_local();
            let texto = format!("Sincronización rápida BD: {} ({:.2} s).", res.texto(), inicio.elapsed().as_secs_f64());
            log::info!("{texto}");
            if res.bajados > 0 || unida {
                recalcular_reportes_pendientes();
                crate::analista_view_logic::refrescar_analista_del_equipo();
                if unida {
                    notificar_observadores_base_llenada();
                }
                notificar_observadores_remotos();
            }
            Ok(texto)
        }
        Ok(None) => Ok("Otra parte del programa ya está sincronizando.".into()),
        Err(e) => {
            log::warn!("Sincronización rápida de permisos: {e}");
            Err(e.to_string())
        }
    }
}

/// Lanza un hilo dedicado (`docu-permisos-rt`) que escucha el canal `docu_permisos` de PostgreSQL
/// mediante `PgListener` y ejecuta [`sincronizar_permisos_rapido`] al instante cuando llega un evento.
///
/// Si se pierde la conexión (p. ej. VPN caída/reiniciada), reintenta con backoff exponencial
/// (2 s, 5 s, 10 s, máx. 30 s) y ejecuta un fallback ligero de sincronización BD cada 10 s mientras
/// no haya listener conectado.
pub fn iniciar_escucha_permisos_tiempo_real() {
    if ESCUCHA_RT_INICIADA.swap(true, Ordering::SeqCst) {
        return;
    }
    let res = std::thread::Builder::new().name("docu-permisos-rt".into()).spawn(|| {
        const BACKOFF_SEGS: [u64; 5] = [2, 5, 10, 20, 30];
        const INTERVALO_FALLBACK_DESCONECTADO: Duration = Duration::from_secs(10);
        const ESPERA_RECV: Duration = Duration::from_secs(30);

        let mut intento_backoff: usize = 0;
        let mut ultimo_fallback = Instant::now() - INTERVALO_FALLBACK_DESCONECTADO;

        // Mismo camino que los avisos de permisos (espera al candado y reprocesa si hace falta).
        let ejecutar_sync_rapido_con_reintento = || sincronizar_permisos_rapido().map(|_| ());

        loop {
            let r = rutas();
            if !motor::configurado(&r) || crate::db::client::get_global_pool().is_none() {
                std::thread::sleep(Duration::from_secs(2));
                continue;
            }

            let (cfg, cred) = match motor::leer_config_para_listener(&r, &mut |_: &str| contrasena_del_archivo()) {
                Ok(par) => par,
                Err(e) => {
                    log::debug!("Escucha de permisos en tiempo real esperando configuración: {e}");
                    std::thread::sleep(Duration::from_secs(5));
                    continue;
                }
            };

            match docu_local::runtime::bloquear(docu_local::remoto::conectar_listener_permisos(&cfg, &cred)) {
                Ok(mut listener) => {
                    log::info!("Escucha en tiempo real conectada al canal PostgreSQL 'docu_permisos'.");
                    intento_backoff = 0;
                    // Ponerse al día con cualquier permiso emitido antes de conectar el listener.
                    let _ = ejecutar_sync_rapido_con_reintento();

                    loop {
                        let recibido = docu_local::runtime::bloquear(async {
                            tokio::time::timeout(ESPERA_RECV, listener.try_recv()).await
                        });
                        match recibido {
                            Ok(Ok(Some(notif))) => {
                                log::info!(
                                    "Evento en tiempo real en '{}' recibido: {}",
                                    notif.channel(),
                                    notif.payload()
                                );
                                // Agrupar ráfagas cortas antes de bajar cambios.
                                std::thread::sleep(Duration::from_millis(120));
                                if let Err(e) = ejecutar_sync_rapido_con_reintento() {
                                    log::warn!("Error al bajar permisos tras evento en tiempo real: {e}");
                                }
                            }
                            Ok(Ok(None)) => {
                                // `try_recv()` devuelve Ok(None) cuando el listener perdió conexión y la restableció:
                                // sincronizamos inmediatamente por si se perdió algún NOTIFY durante el corte.
                                log::info!("Listener 'docu_permisos' reconectado; sincronizando cambios perdidos.");
                                if let Err(e) = ejecutar_sync_rapido_con_reintento() {
                                    log::warn!("Error al sincronizar tras reconexión de listener: {e}");
                                }
                            }
                            Ok(Err(e)) => {
                                log::warn!("Conexión de escucha 'docu_permisos' interrumpida: {e}");
                                break;
                            }
                            Err(_) => {
                                // Silencio de 30 s: comprobamos que la conexión sigue viva. Con la VPN cortada sin
                                // cerrar el TCP, `recv` no devuelve nada nunca; si la comprobación falla, reconectamos.
                                let viva = docu_local::runtime::bloquear(docu_local::remoto::comprobar_listener(&mut listener));
                                if let Err(e) = viva {
                                    log::warn!("Escucha 'docu_permisos' sin respuesta ({e}); se reconecta.");
                                    break;
                                }
                            }
                        }
                    }
                    // Salida del bucle por error: esperar antes de reconectar para no girar en vacío.
                    std::thread::sleep(Duration::from_secs(2));
                }
                Err(e) => {
                    let espera_s = BACKOFF_SEGS[intento_backoff.min(BACKOFF_SEGS.len() - 1)];
                    intento_backoff = (intento_backoff + 1).min(BACKOFF_SEGS.len() - 1);
                    log::debug!(
                        "No se pudo conectar el listener 'docu_permisos' ({e}); reintento en {espera_s} s."
                    );
                    if ultimo_fallback.elapsed() >= INTERVALO_FALLBACK_DESCONECTADO {
                        ultimo_fallback = Instant::now();
                        let _ = ejecutar_sync_rapido_con_reintento();
                    }
                    // Dormir en tramos cortos para poder correr el fallback ligero cada 10 s si el backoff es mayor.
                    let mut restante = Duration::from_secs(espera_s);
                    while !restante.is_zero() {
                        let tramo = restante.min(Duration::from_secs(5));
                        std::thread::sleep(tramo);
                        restante = restante.saturating_sub(tramo);
                        if ultimo_fallback.elapsed() >= INTERVALO_FALLBACK_DESCONECTADO {
                            ultimo_fallback = Instant::now();
                            let _ = ejecutar_sync_rapido_con_reintento();
                        }
                    }
                }
            }
        }
    });
    if let Err(e) = res {
        ESCUCHA_RT_INICIADA.store(false, Ordering::SeqCst);
        log::warn!("No se pudo iniciar el hilo de escucha de permisos en tiempo real: {e}");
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
    match crate::plazos_tramite::pasar_fechas_locales(&mut c) {
        Ok(0) => {}
        Ok(n) => {
            log::info!("Se pasaron a columnas sincronizadas las fechas locales de {n} revisiones.");
            notificar_cambios_locales();
        }
        Err(e) => log::warn!("Paso de fechas locales tras la sincronización: {e}"),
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

    #[test]
    fn observador_remoto_se_notifica() {
        use std::sync::atomic::AtomicUsize;
        let contador = Arc::new(AtomicUsize::new(0));
        let c2 = Arc::clone(&contador);
        registrar_observador_remoto(Box::new(move || {
            c2.fetch_add(1, Ordering::SeqCst);
        }));
        notificar_observadores_remotos();
        assert!(contador.load(Ordering::SeqCst) >= 1);
    }

    #[test]
    fn observador_base_llenada_se_notifica() {
        use std::sync::atomic::AtomicUsize;
        let contador = Arc::new(AtomicUsize::new(0));
        let c2 = Arc::clone(&contador);
        registrar_observador_base_llenada(Box::new(move || {
            c2.fetch_add(1, Ordering::SeqCst);
        }));
        notificar_observadores_base_llenada();
        assert!(contador.load(Ordering::SeqCst) >= 1);
    }
}
