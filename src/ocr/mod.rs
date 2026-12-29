//! Cliente del proceso trabajador de OCR (`docu_ffacd --ocr-trabajador`).
//!
//! Mantiene un único subproceso compartido tras un `Mutex`, lo cierra tras 60 s sin uso
//! y al salir de la aplicación, y conmuta a CPU el resto de la sesión si la GPU falla o
//! vence el tiempo máximo (120 s con GPU, 300 s con CPU) por página.

pub mod componente;
pub mod comprobacion;
pub mod protocolo;
pub mod trabajador;

use std::fmt;
use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use crate::ocr::componente::{estado, EstadoComponente};
use crate::ocr::protocolo::{
    decodificar_json, escribir_json, escribir_marco, PaginaOcr, PeticionOcr, RespuestaTrabajador,
};

/// Tiempo máximo de espera por página en GPU antes de considerar colgado al trabajador.
const TIEMPO_MAX_POR_PAGINA_GPU: Duration = Duration::from_secs(120);
/// Tiempo máximo de espera por página en CPU antes de considerar colgado al trabajador.
const TIEMPO_MAX_POR_PAGINA_CPU: Duration = Duration::from_secs(300);
/// Intervalo máximo para revisar cancelación o cierre mientras se espera una página.
const INTERVALO_REVISION_CANCELAR: Duration = Duration::from_millis(200);
/// `--instalar-lector`: los instaladores dejan listo el lector para todas las cuentas del equipo.
pub const ARG_INSTALAR_LECTOR: &str = "--instalar-lector";
/// Tiempo máximo de `--instalar-lector`: con una red muy lenta el instalador termina y la app lo baja después.
const TIEMPO_MAX_INSTALADOR: Duration = Duration::from_secs(30 * 60);
/// Intentos de `--instalar-lector` si la red falla; la descarga continúa donde se quedó.
const INTENTOS_INSTALADOR: u32 = 5;
/// Espera antes de bajar el lector con la app recién abierta, para no estorbar al arranque.
const ESPERA_DESCARGA_INICIAL: Duration = Duration::from_secs(45);
/// Tiempo de inactividad tras el cual se cierra el trabajador para liberar memoria.
const TIEMPO_INACTIVIDAD: Duration = Duration::from_secs(60);
/// Intervalo de revisión del hilo vigilante de inactividad.
const INTERVALO_VIGILANCIA: Duration = Duration::from_secs(5);

/// Errores posibles al solicitar OCR sobre un PDF.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorOcr {
    /// El lector OCR aún no está instalado en este equipo.
    FaltaInstalar,
    /// El lector OCR no tiene soporte en este sistema o arquitectura.
    NoDisponible,
    /// La operación fue cancelada por el usuario o por el cierre de la aplicación.
    Cancelado,
    /// Error en el proceso trabajador, el protocolo o el motor.
    Fallo(String),
}

impl fmt::Display for ErrorOcr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FaltaInstalar => write!(f, "El lector OCR no está instalado."),
            Self::NoDisponible => write!(f, "El lector OCR no está disponible en este sistema."),
            Self::Cancelado => write!(f, "La lectura del escaneado fue cancelada."),
            Self::Fallo(detalle) => write!(f, "Error en el lector OCR: {detalle}"),
        }
    }
}

impl std::error::Error for ErrorOcr {}

/// Evento de avance que se reporta a la interfaz durante la descarga o la lectura OCR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AvanceOcr {
    /// Descarga inicial del lector: bytes descargados y totales (si se conocen).
    Descargando { descargado: u64, total: u64 },
    /// Lectura OCR de una página del escaneado.
    LeyendoPagina {
        pagina: usize,
        total_paginas: usize,
        procesador: String,
    },
}

impl AvanceOcr {
    /// Texto listo para mostrar en la ventana de avance.
    pub fn mensaje(&self) -> String {
        match self {
            Self::Descargando { .. } => {
                "Descargando el lector de escaneados (175 MB, solo la primera vez)".to_string()
            }
            Self::LeyendoPagina {
                pagina,
                total_paginas,
                procesador,
            } => format!("Leyendo escaneado: página {pagina} de {total_paginas} ({procesador})"),
        }
    }

    /// Fracción de avance en `0.0..=1.0`.
    pub fn fraccion(&self) -> f32 {
        match self {
            Self::Descargando { descargado, total } if *total > 0 => {
                (*descargado as f32 / *total as f32).clamp(0.0, 1.0)
            }
            Self::LeyendoPagina {
                pagina,
                total_paginas,
                ..
            } if *total_paginas > 0 => {
                // La página que se está leyendo todavía no cuenta como hecha.
                (pagina.saturating_sub(1) as f32 / *total_paginas as f32).clamp(0.0, 1.0)
            }
            _ => 0.0,
        }
    }
}

/// Resultado exitoso de lectura OCR de una o más páginas.
#[derive(Debug, Clone, PartialEq)]
pub struct LecturaOcr {
    /// Páginas leídas en el orden solicitado.
    pub paginas: Vec<PaginaOcr>,
    /// Procesador utilizado por el trabajador (`"WebGPU"` o `"CPU"`).
    pub procesador: String,
}

struct ProcesoOcr {
    pid: u32,
    hijo: Child,
    stdin: ChildStdin,
    lector: Receiver<io::Result<Option<Vec<u8>>>>,
    ultimo_uso: Instant,
    usando_cpu: bool,
}

impl ProcesoOcr {
    fn cerrar(mut self) {
        limpiar_pid_activo(self.pid);
        drop(self.stdin);
        let _ = self.hijo.kill();
        let _ = self.hijo.wait();
    }
}

struct EstadoGestor {
    proceso: Option<ProcesoOcr>,
    forzar_cpu: bool,
    vigilante_activo: bool,
}

impl EstadoGestor {
    const fn nuevo() -> Self {
        Self {
            proceso: None,
            forzar_cpu: false,
            vigilante_activo: false,
        }
    }
}

static GESTOR: Mutex<EstadoGestor> = Mutex::new(EstadoGestor::nuevo());
/// Identificador del proceso trabajador activo guardado aparte de `GESTOR` para poder
/// detenerlo de inmediato al cancelar o cerrar la aplicación sin esperar una página en curso.
static PID_ACTIVO: Mutex<Option<u32>> = Mutex::new(None);
/// Bandera global de cierre de la aplicación: impide reintentos en CPU y cancela páginas en curso.
static CERRANDO_APP: AtomicBool = AtomicBool::new(false);

fn registrar_pid_activo(pid: u32) {
    let mut g = PID_ACTIVO.lock().unwrap_or_else(|e| e.into_inner());
    *g = Some(pid);
}

fn limpiar_pid_activo(pid: u32) {
    let mut g = PID_ACTIVO.lock().unwrap_or_else(|e| e.into_inner());
    if *g == Some(pid) {
        *g = None;
    }
}

fn matar_pid(pid: u32) {
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .args(["-9", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn limite_por_pagina(usando_cpu: bool) -> Duration {
    if usando_cpu {
        TIEMPO_MAX_POR_PAGINA_CPU
    } else {
        TIEMPO_MAX_POR_PAGINA_GPU
    }
}

/// Asegura que el lector OCR esté instalado. Si falta, intenta descargarlo reportando avance
/// y respetando `cancelar`.
pub fn asegurar_lector_instalado(
    avance: &dyn Fn(AvanceOcr),
    cancelar: &AtomicBool,
) -> Result<(), ErrorOcr> {
    asegurar_lector_instalado_con(estado, &instalar_o_esperar, avance, cancelar)
}

/// Baja el lector para esta cuenta. Si el instalador u otra parte de la app ya lo está bajando, espera a que
/// termine en lugar de fallar o descargarlo dos veces.
fn instalar_o_esperar(
    avance: &dyn Fn(u64, u64),
    cancelar: &AtomicBool,
) -> Result<(), componente::ErrorComponente> {
    loop {
        if cancelar.load(Ordering::Relaxed) || CERRANDO_APP.load(Ordering::Relaxed) {
            return Err(componente::ErrorComponente::Cancelado);
        }
        if matches!(estado(), EstadoComponente::Instalado { .. }) {
            return Ok(());
        }
        if !componente::instalacion_compartida_en_curso() {
            match componente::instalar(avance, cancelar) {
                Err(componente::ErrorComponente::EnCurso) => {}
                otro => return otro,
            }
        }
        thread::sleep(INTERVALO_REVISION_CANCELAR);
    }
}

/// Con la app abierta, baja el lector en segundo plano si el instalador no lo dejó (AppImage, ZIP o sin internet
/// al instalar), para que esté listo antes del primer documento escaneado. Se omite con `DOCU_SIN_LECTOR`.
pub fn preparar_lector_en_segundo_plano() {
    if cfg!(debug_assertions) || std::env::var_os("DOCU_SIN_LECTOR").is_some() {
        return;
    }
    let _ = thread::Builder::new().name("ocr-preparar-lector".into()).spawn(|| {
        thread::sleep(ESPERA_DESCARGA_INICIAL);
        if !matches!(estado(), EstadoComponente::FaltaInstalar) {
            return;
        }
        log::info!("Lector de escaneados: no está instalado; se descarga en segundo plano.");
        match instalar_o_esperar(&|_, _| {}, &CERRANDO_APP) {
            Ok(()) => log::info!("Lector de escaneados: listo."),
            Err(componente::ErrorComponente::Cancelado) => {}
            Err(e) => log::warn!("Lector de escaneados: no se pudo descargar ({e}). Se intentará de nuevo al usarlo."),
        }
    });
}

/// Atiende `--instalar-lector`. Devuelve el código de salida: 0 listo (o sin soporte en este sistema), 1 no se
/// pudo descargar, 3 se descargó pero sus bibliotecas no cargan en este equipo.
pub fn instalar_desde_argumentos(argumentos: &[String]) -> Option<i32> {
    (argumentos.get(1).map(String::as_str) == Some(ARG_INSTALAR_LECTOR)).then(instalar_para_el_equipo)
}

fn instalar_para_el_equipo() -> i32 {
    static VENCIDO: AtomicBool = AtomicBool::new(false);
    let _ = thread::Builder::new().name("ocr-limite-instalador".into()).spawn(|| {
        thread::sleep(TIEMPO_MAX_INSTALADOR);
        VENCIDO.store(true, Ordering::Relaxed);
    });
    let decima = std::sync::atomic::AtomicU64::new(0);
    let avance = |hecho: u64, total: u64| {
        let actual = hecho.saturating_mul(10).checked_div(total).unwrap_or(0);
        if actual > decima.swap(actual, Ordering::Relaxed) {
            avisar_instalador(&format!("Lector de escaneados: {} %", actual * 10));
        }
    };
    let mut intento = 1;
    let carpeta = loop {
        match componente::instalar_compartido(&avance, &VENCIDO) {
            Ok(carpeta) => break carpeta,
            Err(componente::ErrorComponente::NoDisponible) => return 0,
            Err(e) if intento < INTENTOS_INSTALADOR && !VENCIDO.load(Ordering::Relaxed) => {
                avisar_instalador(&format!("Lector de escaneados: intento {intento} sin éxito: {e}"));
                intento += 1;
                thread::sleep(Duration::from_secs(10));
            }
            Err(e) => {
                avisar_instalador(&format!(
                    "Lector de escaneados: no se pudo instalar ({e}). La app lo descargará al abrirse."
                ));
                return 1;
            }
        }
    };
    match trabajador::comprobar(&carpeta) {
        Ok(()) => {
            avisar_instalador("Lector de escaneados: instalado y comprobado.");
            0
        }
        Err(e) => {
            avisar_instalador(&format!("Lector de escaneados: instalado, pero no funciona en este equipo: {e}"));
            3
        }
    }
}

fn avisar_instalador(mensaje: &str) {
    log::info!("{mensaje}");
    eprintln!("{mensaje}");
}

pub(crate) fn asegurar_lector_instalado_con(
    consultar_estado: fn() -> EstadoComponente,
    instalar_fn: &dyn Fn(&dyn Fn(u64, u64), &AtomicBool) -> Result<(), componente::ErrorComponente>,
    avance: &dyn Fn(AvanceOcr),
    cancelar: &AtomicBool,
) -> Result<(), ErrorOcr> {
    if cancelar.load(Ordering::Relaxed) || CERRANDO_APP.load(Ordering::Relaxed) {
        return Err(ErrorOcr::Cancelado);
    }
    match consultar_estado() {
        EstadoComponente::Instalado { .. } => Ok(()),
        EstadoComponente::NoDisponible => Err(ErrorOcr::NoDisponible),
        EstadoComponente::FaltaInstalar => {
            avance(AvanceOcr::Descargando {
                descargado: 0,
                total: 0,
            });
            match instalar_fn(
                &|descargado, total| {
                    avance(AvanceOcr::Descargando { descargado, total });
                },
                cancelar,
            ) {
                Ok(()) => Ok(()),
                Err(componente::ErrorComponente::NoDisponible) => Err(ErrorOcr::NoDisponible),
                Err(componente::ErrorComponente::Cancelado) => Err(ErrorOcr::Cancelado),
                Err(e) => Err(ErrorOcr::Fallo(format!(
                    "No se pudo descargar el lector de escaneados: {e}"
                ))),
            }
        }
    }
}

/// Lee las páginas indicadas reportando avance `(pagina_actual, total, procesador)` y
/// revisando `cancelar` al menos cada 200 ms. Una cancelación o cierre nunca dispara reintento en CPU.
pub fn leer_paginas_con(
    pdf: &[u8],
    paginas: &[usize],
    avance: &dyn Fn(usize, usize, &str),
    cancelar: &AtomicBool,
) -> Result<LecturaOcr, ErrorOcr> {
    if paginas.is_empty() {
        return Ok(LecturaOcr {
            paginas: Vec::new(),
            procesador: String::new(),
        });
    }
    if cancelar.load(Ordering::Relaxed) || CERRANDO_APP.load(Ordering::Relaxed) {
        return Err(ErrorOcr::Cancelado);
    }

    match estado() {
        EstadoComponente::NoDisponible => return Err(ErrorOcr::NoDisponible),
        EstadoComponente::FaltaInstalar => return Err(ErrorOcr::FaltaInstalar),
        EstadoComponente::Instalado { .. } => {}
    }

    let ejecutable = std::env::current_exe().map_err(|e| {
        ErrorOcr::Fallo(format!("No se pudo determinar la ruta del ejecutable: {e}"))
    })?;
    // El binario de pruebas no atiende `--ocr-trabajador`: la prueba completa usa la aplicación compilada.
    #[cfg(test)]
    let ejecutable =
        std::env::var_os("OCR_PRUEBA_EJECUTABLE").map_or(ejecutable, std::path::PathBuf::from);

    let mut gestor = GESTOR
        .lock()
        .unwrap_or_else(|envenenado| envenenado.into_inner());
    if cancelar.load(Ordering::Relaxed) || CERRANDO_APP.load(Ordering::Relaxed) {
        return Err(ErrorOcr::Cancelado);
    }
    let resultado = ejecutar_con_reintento_cpu(
        &mut gestor,
        &ejecutable,
        pdf,
        paginas,
        avance,
        cancelar,
        &CERRANDO_APP,
    );
    if gestor.proceso.is_some() && !gestor.vigilante_activo {
        gestor.vigilante_activo = true;
        let _ = thread::Builder::new()
            .name("ocr-vigilante-inactividad".into())
            .spawn(vigilar_inactividad);
    }
    resultado
}

/// Detiene de inmediato el proceso trabajador activo sin esperar el candado `GESTOR`.
/// Se llama al salir de la aplicación o cuando se requiere abortar una página en curso.
pub fn cerrar_trabajador() {
    CERRANDO_APP.store(true, Ordering::SeqCst);
    let pid = {
        let mut g = PID_ACTIVO.lock().unwrap_or_else(|e| e.into_inner());
        g.take()
    };
    if let Some(pid) = pid {
        matar_pid(pid);
    }
    if let Ok(mut gestor) = GESTOR.try_lock() {
        if let Some(p) = gestor.proceso.take() {
            p.cerrar();
        }
    }
}

fn vigilar_inactividad() {
    loop {
        thread::sleep(INTERVALO_VIGILANCIA);
        let cerrar = {
            let mut gestor = GESTOR
                .lock()
                .unwrap_or_else(|envenenado| envenenado.into_inner());
            match gestor.proceso.as_ref() {
                None => {
                    gestor.vigilante_activo = false;
                    return;
                }
                Some(p) if p.ultimo_uso.elapsed() >= TIEMPO_INACTIVIDAD => {
                    gestor.vigilante_activo = false;
                    gestor.proceso.take()
                }
                Some(_) => None,
            }
        };
        if let Some(p) = cerrar {
            log::info!("Cerrando trabajador OCR tras inactividad.");
            p.cerrar();
            return;
        }
    }
}

/// Variante interna para pruebas sin tocar el estado global ni exigir instalación previa.
#[cfg(test)]
pub(crate) fn leer_paginas_con_ejecutable(
    ejecutable: &Path,
    pdf: &[u8],
    paginas: &[usize],
    forzar_cpu: bool,
) -> Result<LecturaOcr, ErrorOcr> {
    let mut gestor = EstadoGestor::nuevo();
    gestor.forzar_cpu = forzar_cpu;
    let cancelar = AtomicBool::new(false);
    let cerrando = AtomicBool::new(false);
    ejecutar_con_reintento_cpu(
        &mut gestor,
        ejecutable,
        pdf,
        paginas,
        &|_, _, _| {},
        &cancelar,
        &cerrando,
    )
}

#[allow(clippy::too_many_arguments)]
fn ejecutar_con_reintento_cpu(
    gestor: &mut EstadoGestor,
    ejecutable: &Path,
    pdf: &[u8],
    paginas: &[usize],
    avance: &dyn Fn(usize, usize, &str),
    cancelar: &AtomicBool,
    cerrando: &AtomicBool,
) -> Result<LecturaOcr, ErrorOcr> {
    let mut intento_cpu_reintentado = false;

    loop {
        if cancelar.load(Ordering::Relaxed) || cerrando.load(Ordering::Relaxed) {
            return Err(ErrorOcr::Cancelado);
        }

        let forzar_cpu = gestor.forzar_cpu;
        if gestor
            .proceso
            .as_ref()
            .is_some_and(|actual| forzar_cpu && !actual.usando_cpu)
        {
            if let Some(anterior) = gestor.proceso.take() {
                anterior.cerrar();
            }
        }
        if gestor.proceso.is_none() {
            let nuevo = lanzar_trabajador(ejecutable, forzar_cpu)?;
            if cancelar.load(Ordering::Relaxed) || cerrando.load(Ordering::Relaxed) {
                nuevo.cerrar();
                return Err(ErrorOcr::Cancelado);
            }
            gestor.proceso = Some(nuevo);
        }

        let proceso = gestor
            .proceso
            .as_mut()
            .ok_or_else(|| ErrorOcr::Fallo("No se pudo iniciar el trabajador OCR.".to_string()))?;

        let resultado =
            conversar_con_trabajador(proceso, pdf, paginas, forzar_cpu, avance, cancelar, cerrando);
        match resultado {
            Ok(lectura) => {
                proceso.usando_cpu = lectura.procesador.eq_ignore_ascii_case("cpu");
                proceso.ultimo_uso = Instant::now();
                return Ok(lectura);
            }
            Err(fallo) => {
                let estaba_en_gpu = !proceso.usando_cpu;
                if let Some(muerto) = gestor.proceso.take() {
                    muerto.cerrar();
                }
                if fallo.cancelado
                    || cancelar.load(Ordering::Relaxed)
                    || cerrando.load(Ordering::Relaxed)
                {
                    return Err(ErrorOcr::Cancelado);
                }
                if estaba_en_gpu && fallo.reiniciable_con_cpu && !intento_cpu_reintentado {
                    log::warn!(
                        "El trabajador OCR falló usando GPU ({}); se reiniciará con CPU el resto de la sesión.",
                        fallo.mensaje
                    );
                    gestor.forzar_cpu = true;
                    intento_cpu_reintentado = true;
                    continue;
                }
                return Err(ErrorOcr::Fallo(fallo.mensaje));
            }
        }
    }
}

struct FalloConversacion {
    mensaje: String,
    reiniciable_con_cpu: bool,
    cancelado: bool,
}

#[allow(clippy::too_many_arguments)]
fn conversar_con_trabajador(
    proceso: &mut ProcesoOcr,
    pdf: &[u8],
    paginas: &[usize],
    forzar_cpu: bool,
    avance: &dyn Fn(usize, usize, &str),
    cancelar: &AtomicBool,
    cerrando: &AtomicBool,
) -> Result<LecturaOcr, FalloConversacion> {
    let peticion = PeticionOcr {
        paginas: paginas.to_vec(),
        forzar_cpu,
    };

    if let Err(e) = escribir_json(&mut proceso.stdin, &peticion) {
        let cancelado = cancelar.load(Ordering::Relaxed) || cerrando.load(Ordering::Relaxed);
        return Err(FalloConversacion {
            mensaje: format!("No se pudo enviar la petición al trabajador OCR: {e}"),
            reiniciable_con_cpu: !cancelado,
            cancelado,
        });
    }
    if let Err(e) = escribir_marco(&mut proceso.stdin, pdf) {
        let cancelado = cancelar.load(Ordering::Relaxed) || cerrando.load(Ordering::Relaxed);
        return Err(FalloConversacion {
            mensaje: format!("No se pudo enviar el PDF al trabajador OCR: {e}"),
            reiniciable_con_cpu: !cancelado,
            cancelado,
        });
    }

    let usando_cpu = forzar_cpu || proceso.usando_cpu;
    let limite_pagina = limite_por_pagina(usando_cpu);
    let etiqueta_proc = if usando_cpu { "CPU" } else { "GPU" };
    let total_paginas = paginas.len();
    let mut inicio_pagina = Instant::now();
    avance(1, total_paginas, etiqueta_proc);

    let mut resultados = Vec::with_capacity(total_paginas);
    loop {
        let marco = loop {
            if cancelar.load(Ordering::Relaxed) || cerrando.load(Ordering::Relaxed) {
                let _ = proceso.hijo.kill();
                return Err(FalloConversacion {
                    mensaje: "La lectura del escaneado fue cancelada.".to_string(),
                    reiniciable_con_cpu: false,
                    cancelado: true,
                });
            }
            if inicio_pagina.elapsed() >= limite_pagina {
                return Err(FalloConversacion {
                    mensaje: format!(
                        "Se superó el tiempo máximo de {} s esperando una página del lector OCR ({etiqueta_proc}).",
                        limite_pagina.as_secs()
                    ),
                    reiniciable_con_cpu: !usando_cpu,
                    cancelado: false,
                });
            }
            match proceso.lector.recv_timeout(INTERVALO_REVISION_CANCELAR) {
                Ok(Ok(Some(bytes))) => break bytes,
                Ok(Ok(None)) => {
                    let cancelado =
                        cancelar.load(Ordering::Relaxed) || cerrando.load(Ordering::Relaxed);
                    return Err(FalloConversacion {
                        mensaje: if cancelado {
                            "La lectura del escaneado fue cancelada.".to_string()
                        } else {
                            "El trabajador OCR terminó inesperadamente.".to_string()
                        },
                        reiniciable_con_cpu: !cancelado,
                        cancelado,
                    });
                }
                Ok(Err(e)) => {
                    let cancelado =
                        cancelar.load(Ordering::Relaxed) || cerrando.load(Ordering::Relaxed);
                    return Err(FalloConversacion {
                        mensaje: format!("Error leyendo la respuesta del trabajador OCR: {e}"),
                        reiniciable_con_cpu: !cancelado,
                        cancelado,
                    });
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    let cancelado =
                        cancelar.load(Ordering::Relaxed) || cerrando.load(Ordering::Relaxed);
                    return Err(FalloConversacion {
                        mensaje: if cancelado {
                            "La lectura del escaneado fue cancelada.".to_string()
                        } else {
                            "Se perdió la comunicación con el trabajador OCR.".to_string()
                        },
                        reiniciable_con_cpu: !cancelado,
                        cancelado,
                    });
                }
            }
        };

        let mensaje: RespuestaTrabajador = decodificar_json(&marco).map_err(|e| FalloConversacion {
            mensaje: format!("Respuesta inválida del trabajador OCR: {e}"),
            reiniciable_con_cpu: false,
            cancelado: false,
        })?;

        match mensaje {
            RespuestaTrabajador::Pagina(p) => {
                resultados.push(p);
                inicio_pagina = Instant::now();
                if resultados.len() < total_paginas {
                    avance(resultados.len() + 1, total_paginas, etiqueta_proc);
                }
            }
            RespuestaTrabajador::Fin { procesador, error } => {
                if let Some(msg) = error {
                    return Err(FalloConversacion {
                        mensaje: msg,
                        reiniciable_con_cpu: false,
                        cancelado: false,
                    });
                }
                return Ok(LecturaOcr {
                    paginas: resultados,
                    procesador,
                });
            }
        }
    }
}

#[allow(clippy::needless_return)] // el `return` hace falta: cada plataforma compila un bloque distinto
fn construir_comando(ejecutable: &Path) -> Command {
    #[cfg(unix)]
    {
        let mut cmd = Command::new("nice");
        cmd.args(["-n", "10"]).arg(ejecutable).arg("--ocr-trabajador");
        return cmd;
    }
    #[cfg(not(unix))]
    {
        let mut cmd = Command::new(ejecutable);
        cmd.arg("--ocr-trabajador");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
            cmd.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
        }
        cmd
    }
}

fn lanzar_trabajador(ejecutable: &Path, forzar_cpu: bool) -> Result<ProcesoOcr, ErrorOcr> {
    if !ejecutable.is_file() {
        return Err(ErrorOcr::Fallo(format!(
            "No se encontró el ejecutable del trabajador OCR en '{}'.",
            ejecutable.display()
        )));
    }
    let mut cmd = construir_comando(ejecutable);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut hijo = match cmd.spawn() {
        Ok(h) => h,
        #[cfg(unix)]
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // Respaldo si `nice` no está en PATH: ejecutar directamente.
            let mut directo = Command::new(ejecutable);
            directo
                .arg("--ocr-trabajador")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            directo.spawn().map_err(|err| {
                ErrorOcr::Fallo(format!("No se pudo lanzar el trabajador OCR: {err}"))
            })?
        }
        Err(e) => {
            return Err(ErrorOcr::Fallo(format!(
                "No se pudo lanzar el trabajador OCR: {e}"
            )));
        }
    };

    let stdin = hijo
        .stdin
        .take()
        .ok_or_else(|| ErrorOcr::Fallo("No se pudo abrir stdin del trabajador OCR.".to_string()))?;
    let stdout = hijo
        .stdout
        .take()
        .ok_or_else(|| ErrorOcr::Fallo("No se pudo abrir stdout del trabajador OCR.".to_string()))?;
    let stderr = hijo.stderr.take();

    let (tx, rx) = mpsc::sync_channel::<io::Result<Option<Vec<u8>>>>(64);
    let _ = thread::Builder::new()
        .name("ocr-lector-stdout".into())
        .spawn(move || {
            let mut lector = BufReader::new(stdout);
            loop {
                let res = protocolo::leer_marco(&mut lector);
                let terminar = !matches!(res, Ok(Some(_)));
                if tx.send(res).is_err() || terminar {
                    break;
                }
            }
        });

    if let Some(err_stream) = stderr {
        let _ = thread::Builder::new()
            .name("ocr-drenar-stderr".into())
            .spawn(move || {
                let lector = BufReader::new(err_stream);
                for linea in lector.lines().map_while(Result::ok) {
                    if !linea.trim().is_empty() {
                        log::debug!("[ocr-trabajador] {linea}");
                    }
                }
            });
    }

    let pid = hijo.id();
    registrar_pid_activo(pid);

    Ok(ProcesoOcr {
        pid,
        hijo,
        stdin,
        lector: rx,
        ultimo_uso: Instant::now(),
        usando_cpu: forzar_cpu,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trabajador_inexistente_devuelve_error_sin_panico() {
        let ruta = Path::new("/ruta/inexistente/docu_ffacd_no_existe");
        let res = leer_paginas_con_ejecutable(ruta, b"%PDF-1.4", &[0], true);
        assert!(matches!(res, Err(ErrorOcr::Fallo(_))));
    }

    #[test]
    fn tiempos_maximos_gpu_y_cpu() {
        assert_eq!(limite_por_pagina(false), Duration::from_secs(120));
        assert_eq!(limite_por_pagina(true), Duration::from_secs(300));
    }

    #[test]
    fn cancelacion_no_lanza_trabajador_ni_cambia_a_cpu() {
        let mut gestor = EstadoGestor::nuevo();
        let cancelar = AtomicBool::new(true);
        let cerrando = AtomicBool::new(false);
        let res = ejecutar_con_reintento_cpu(
            &mut gestor,
            Path::new("/ruta/inexistente"),
            b"%PDF-1.4",
            &[0],
            &|_, _, _| {},
            &cancelar,
            &cerrando,
        );
        assert_eq!(res, Err(ErrorOcr::Cancelado));
        assert!(!gestor.forzar_cpu);
        assert!(gestor.proceso.is_none());
    }

    #[test]
    fn instalar_lector_solo_atiende_su_argumento() {
        let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(instalar_desde_argumentos(&args(&["docu_ffacd"])), None);
        assert_eq!(instalar_desde_argumentos(&args(&["docu_ffacd", "--sync-once"])), None);
        assert_eq!(instalar_desde_argumentos(&args(&["docu_ffacd", "x", ARG_INSTALAR_LECTOR])), None);
    }

    #[test]
    fn mensajes_avance_ocr_tienen_formato_esperado() {
        let desc = AvanceOcr::Descargando {
            descargado: 50,
            total: 100,
        };
        assert_eq!(
            desc.mensaje(),
            "Descargando el lector de escaneados (175 MB, solo la primera vez)"
        );
        assert!((desc.fraccion() - 0.5).abs() < 1e-4);

        let pag = AvanceOcr::LeyendoPagina {
            pagina: 2,
            total_paginas: 6,
            procesador: "GPU".to_string(),
        };
        assert_eq!(pag.mensaje(), "Leyendo escaneado: página 2 de 6 (GPU)");
        assert!((pag.fraccion() - (1.0 / 6.0)).abs() < 1e-4);
    }

    #[test]
    fn asegurar_lector_propaga_cancelado_y_no_disponible() {
        fn solo_falta() -> EstadoComponente {
            EstadoComponente::FaltaInstalar
        }
        fn solo_no_disp() -> EstadoComponente {
            EstadoComponente::NoDisponible
        }
        let cancelar = AtomicBool::new(false);
        let res_no_disp = asegurar_lector_instalado_con(
            solo_no_disp,
            &|_, _| Ok(()),
            &|_| {},
            &cancelar,
        );
        assert_eq!(res_no_disp, Err(ErrorOcr::NoDisponible));

        let res_canc = asegurar_lector_instalado_con(
            solo_falta,
            &|_, _| Err(componente::ErrorComponente::Cancelado),
            &|_| {},
            &cancelar,
        );
        assert_eq!(res_canc, Err(ErrorOcr::Cancelado));

        let res_err = asegurar_lector_instalado_con(
            solo_falta,
            &|_, _| Err(componente::ErrorComponente::Fallo("sin red".to_string())),
            &|_| {},
            &cancelar,
        );
        assert!(matches!(res_err, Err(ErrorOcr::Fallo(m)) if m.contains("sin red")));
    }

    #[test]
    fn cierre_no_se_bloquea_si_gestor_esta_ocupado() {
        let guard = GESTOR.lock().unwrap_or_else(|e| e.into_inner());
        let inicio = Instant::now();
        // No llamamos `cerrar_trabajador()` global para no dejar CERRANDO_APP=true en otras pruebas.
        let pid = PID_ACTIVO.lock().unwrap_or_else(|e| e.into_inner()).take();
        assert!(pid.is_none());
        let intento = GESTOR.try_lock();
        assert!(intento.is_err());
        assert!(inicio.elapsed() < Duration::from_millis(200));
        drop(guard);
    }

    #[test]
    #[ignore]
    fn prueba_integracion_ocr_desde_entorno() {
        let pdf_path = std::env::var("OCR_PRUEBA_PDF")
            .expect("define OCR_PRUEBA_PDF con la ruta del PDF a leer");
        let salida_path = std::env::var("OCR_PRUEBA_SALIDA")
            .expect("define OCR_PRUEBA_SALIDA con la ruta de salida");

        let bytes = std::fs::read(&pdf_path).expect("no se pudo leer OCR_PRUEBA_PDF");
        let extraido = crate::cedulas::pdf_extractor::extraer_con_origen(&bytes)
            .expect("falló extraer_con_origen");
        eprintln!(
            "OCR completado: escaneadas={} ocr={} conf_min={:?} procesador={:?} error={:?}",
            extraido.paginas_escaneadas,
            extraido.paginas_ocr,
            extraido.confianza_minima,
            extraido.procesador,
            extraido.error_ocr
        );
        std::fs::write(&salida_path, extraido.texto.as_bytes())
            .expect("no se pudo escribir OCR_PRUEBA_SALIDA");
        assert!(
            extraido.error_ocr.is_none(),
            "el OCR devolvió error: {:?}",
            extraido.error_ocr
        );
    }
}
