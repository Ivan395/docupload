//! Descarga, verificación e instalación local de las piezas del lector OCR (`lector-ocr/1`).

use std::collections::HashSet;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Versión fija del paquete de piezas del lector OCR.
pub const VERSION_COMPONENTE: u32 = 1;
/// Nombre del manifiesto escrito tras completar la instalación.
const NOMBRE_MANIFIESTO: &str = "manifiesto.json";
/// Agente de usuario genérico: no expone datos del usuario ni del proyecto.
const AGENTE_USUARIO: &str = "ocr-component-downloader/1";
/// Tamaño del búfer de lectura/copia en flujo.
const TAMANO_BUFER: usize = 64 * 1024;
/// Tiempo máximo sin recibir datos antes de abortar la descarga conservando el parcial.
const TIEMPO_SILENCIO_DESCARGA: Duration = Duration::from_secs(30);
/// Intervalo máximo para revisar la bandera de cancelación aunque la red esté bloqueada.
const INTERVALO_REVISION_CANCELAR: Duration = Duration::from_millis(100);

fn es_disco_lleno(err: &io::Error) -> bool {
    #[cfg(unix)]
    if err.raw_os_error() == Some(28) {
        return true;
    }
    #[cfg(windows)]
    if matches!(err.raw_os_error(), Some(112) | Some(39)) {
        return true;
    }
    let texto = err.to_string().to_lowercase();
    texto.contains("no space left")
        || texto.contains("not enough space")
        || texto.contains("disk full")
        || texto.contains("disco lleno")
}

fn mensaje_error_escritura(contexto: &str, err: &io::Error) -> String {
    if es_disco_lleno(err) {
        "No hay suficiente espacio en disco para guardar el lector de escaneados (libera al menos 600 MB e intenta de nuevo).".to_string()
    } else {
        format!("{contexto}: {err}")
    }
}

/// Estado de instalación del lector OCR en este equipo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EstadoComponente {
    /// Todas las piezas requeridas están presentes y coinciden con el manifiesto.
    Instalado { carpeta: PathBuf },
    /// Faltan archivos o el manifiesto no es válido; se requiere instalar.
    FaltaInstalar,
    /// Esta plataforma o arquitectura no cuenta con piezas oficiales.
    NoDisponible,
}

/// Errores posibles al instalar o validar el lector OCR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorComponente {
    /// El sistema operativo o la arquitectura no están soportados.
    NoDisponible,
    /// Otra instalación del lector OCR está en curso en este equipo.
    EnCurso,
    /// El usuario canceló la instalación.
    Cancelado,
    /// La huella SHA-256 no coincide con la esperada.
    HuellaInvalida {
        archivo: String,
        esperada: String,
        obtenida: String,
    },
    /// Un archivo `.whl` contiene una ruta inválida o peligrosa.
    ZipInvalido(String),
    /// Error de red, disco o formato.
    Fallo(String),
}

impl fmt::Display for ErrorComponente {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoDisponible => write!(f, "El lector OCR no está disponible en este sistema."),
            Self::EnCurso => write!(f, "Ya hay una instalación del lector OCR en curso."),
            Self::Cancelado => write!(f, "La instalación del lector OCR fue cancelada."),
            Self::HuellaInvalida {
                archivo,
                esperada,
                obtenida,
            } => write!(
                f,
                "La huella SHA-256 de '{archivo}' no coincide (esperada {esperada}, obtenida {obtenida})."
            ),
            Self::ZipInvalido(detalle) => {
                write!(f, "El paquete comprimido del lector OCR es inválido: {detalle}")
            }
            Self::Fallo(detalle) => write!(f, "{detalle}"),
        }
    }
}

impl std::error::Error for ErrorComponente {}

/// Regla de extracción de un archivo dentro de un paquete `.whl` (zip).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Extraccion {
    /// Ruta exacta dentro del zip (si `por_nombre` es falso) o nombre base de archivo (si es verdadero).
    pub origen: &'static str,
    /// Ruta relativa de destino dentro de `lector-ocr/1`.
    pub destino: &'static str,
    /// Si es verdadero, busca por nombre base en cualquier carpeta del zip (p. ej. `LICENSE`).
    pub por_nombre: bool,
    /// Si es verdadero, la instalación falla cuando este archivo no aparece en el paquete.
    pub requerido: bool,
}

/// Pieza fija descargable o instalable localmente.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Pieza {
    /// Nombre esperado del archivo en la descarga o en la carpeta local.
    pub nombre: &'static str,
    /// URL pública oficial de descarga.
    pub url: &'static str,
    /// Huella SHA-256 en hexadecimal minúscula.
    pub sha256: &'static str,
    /// Tamaño exacto en bytes.
    pub bytes: u64,
    /// Si está vacío, la pieza se copia tal cual con su `nombre`. Si no, se extrae como zip.
    pub extracciones: &'static [Extraccion],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EntradaManifiesto {
    ruta: String,
    sha256: String,
    bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Manifiesto {
    version: u32,
    plataforma: String,
    archivos: Vec<EntradaManifiesto>,
}

const URL_BASE_MODELOS: &str = "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/";

const PIEZA_DET_MEDIUM: Pieza = Pieza {
    nombre: "PP-OCRv6_det_medium.onnx",
    url: "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.9.0/onnx/PP-OCRv6/det/PP-OCRv6_det_medium.onnx",
    sha256: "92078b7355007ccfffcd4c8cd441a3afd4538904d06881b29a155e1e679907c2",
    bytes: 62_119_454,
    extracciones: &[],
};

const PIEZA_REC_MEDIUM: Pieza = Pieza {
    nombre: "PP-OCRv6_rec_medium.onnx",
    url: "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.9.0/onnx/PP-OCRv6/rec/PP-OCRv6_rec_medium.onnx",
    sha256: "eef444829dbbe18d7fea59a3f6eb75647518d2b3a9568d27c92e42940204894b",
    bytes: 76_629_984,
    extracciones: &[],
};

/// Letras que reconoce el modelo, en el orden que espera.
const DICCIONARIO: &[u8] = include_bytes!("ppocrv6_dict.txt");

const PIEZA_DICCIONARIO: Pieza = Pieza {
    nombre: "ppocrv6_dict.txt",
    url: "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/master/paddle/PP-OCRv6/rec/PP-OCRv6_rec_small/ppocrv6_dict.txt",
    sha256: "b5f2bfe2bdd9448429e3e82b51c789775d9b42f2403d082b00662eb77e401c5d",
    bytes: 74_947,
    extracciones: &[],
};

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const EXTRACCIONES_ORT_LINUX: &[Extraccion] = &[
    Extraccion {
        origen: "onnxruntime/capi/libonnxruntime.so.1.32.0",
        destino: "libonnxruntime.so.1.32.0",
        por_nombre: false,
        requerido: true,
    },
    Extraccion {
        origen: "LICENSE",
        destino: "licencias/onnxruntime/LICENSE",
        por_nombre: true,
        requerido: false,
    },
    Extraccion {
        origen: "ThirdPartyNotices.txt",
        destino: "licencias/onnxruntime/ThirdPartyNotices.txt",
        por_nombre: true,
        requerido: false,
    },
];

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const EXTRACCIONES_WEBGPU_LINUX: &[Extraccion] = &[
    Extraccion {
        origen: "onnxruntime_ep_webgpu/libonnxruntime_providers_webgpu.so",
        destino: "libonnxruntime_providers_webgpu.so",
        por_nombre: false,
        requerido: true,
    },
    Extraccion {
        origen: "LICENSE",
        destino: "licencias/onnxruntime_ep_webgpu/LICENSE",
        por_nombre: true,
        requerido: false,
    },
    Extraccion {
        origen: "ThirdPartyNotices.txt",
        destino: "licencias/onnxruntime_ep_webgpu/ThirdPartyNotices.txt",
        por_nombre: true,
        requerido: false,
    },
];

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const PIEZAS_LINUX_X86_64: &[Pieza] = &[
    Pieza {
        nombre: "onnxruntime-1.32.0-cp313-cp313-manylinux_2_28_x86_64.whl",
        url: "https://files.pythonhosted.org/packages/92/74/1f7c51522822e93aa91f633ebcd75688e2deebeca5901b2e6da8a8c5ad7c/onnxruntime-1.32.0-cp313-cp313-manylinux_2_28_x86_64.whl",
        sha256: "02ea12a28c069ea8510093d95a7f6ff8126bfd9fc5c0d3381c03b80fb2b424ba",
        bytes: 27_780_404,
        extracciones: EXTRACCIONES_ORT_LINUX,
    },
    Pieza {
        nombre: "onnxruntime_ep_webgpu-0.6.0-py3-none-manylinux_2_28_x86_64.whl",
        url: "https://files.pythonhosted.org/packages/98/57/656e7b4071d754674fc9f749bcd9dc0229efc685b084ca71932a34d7cad4/onnxruntime_ep_webgpu-0.6.0-py3-none-manylinux_2_28_x86_64.whl",
        sha256: "791d991f2779ae23cdd273d4689413e798080cfa4b736012ec53da8cd14a7c79",
        bytes: 7_244_584,
        extracciones: EXTRACCIONES_WEBGPU_LINUX,
    },
    PIEZA_DET_MEDIUM,
    PIEZA_REC_MEDIUM,
    PIEZA_DICCIONARIO,
];

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
const EXTRACCIONES_ORT_WINDOWS: &[Extraccion] = &[
    Extraccion {
        origen: "onnxruntime/capi/onnxruntime.dll",
        destino: "onnxruntime.dll",
        por_nombre: false,
        requerido: true,
    },
    Extraccion {
        origen: "onnxruntime/capi/onnxruntime_providers_shared.dll",
        destino: "onnxruntime_providers_shared.dll",
        por_nombre: false,
        requerido: true,
    },
    Extraccion {
        origen: "LICENSE",
        destino: "licencias/onnxruntime/LICENSE",
        por_nombre: true,
        requerido: false,
    },
    Extraccion {
        origen: "ThirdPartyNotices.txt",
        destino: "licencias/onnxruntime/ThirdPartyNotices.txt",
        por_nombre: true,
        requerido: false,
    },
];

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
const EXTRACCIONES_WEBGPU_WINDOWS: &[Extraccion] = &[
    Extraccion {
        origen: "onnxruntime_ep_webgpu/onnxruntime_providers_webgpu.dll",
        destino: "onnxruntime_providers_webgpu.dll",
        por_nombre: false,
        requerido: true,
    },
    Extraccion {
        origen: "onnxruntime_ep_webgpu/dxcompiler.dll",
        destino: "dxcompiler.dll",
        por_nombre: false,
        requerido: true,
    },
    Extraccion {
        origen: "onnxruntime_ep_webgpu/D3D12/D3D12Core.dll",
        destino: "D3D12/D3D12Core.dll",
        por_nombre: false,
        requerido: true,
    },
    Extraccion {
        origen: "LICENSE",
        destino: "licencias/onnxruntime_ep_webgpu/LICENSE",
        por_nombre: true,
        requerido: false,
    },
    Extraccion {
        origen: "ThirdPartyNotices.txt",
        destino: "licencias/onnxruntime_ep_webgpu/ThirdPartyNotices.txt",
        por_nombre: true,
        requerido: false,
    },
];

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
const PIEZAS_WINDOWS_X86_64: &[Pieza] = &[
    Pieza {
        nombre: "onnxruntime-1.32.0-cp313-cp313-win_amd64.whl",
        url: "https://files.pythonhosted.org/packages/6f/ee/a776ccc71ba54de3739c20c7c815d9695c55db1d08e2b3c621452676c23f/onnxruntime-1.32.0-cp313-cp313-win_amd64.whl",
        sha256: "c7f9aa98036ba2a47aa041a4a8c6d0a1f7bfe1bde44c131dcd15ce334f2f148d",
        bytes: 16_697_937,
        extracciones: EXTRACCIONES_ORT_WINDOWS,
    },
    Pieza {
        nombre: "onnxruntime_ep_webgpu-0.6.0-py3-none-win_amd64.whl",
        url: "https://files.pythonhosted.org/packages/0e/12/25312b2220bdf969a6cdc937e0faad9d6456cadbd602e88bced36f1011af/onnxruntime_ep_webgpu-0.6.0-py3-none-win_amd64.whl",
        sha256: "00853e242f74f4b9072e1620bce9222547c2f988265eb674b5749680c8d62fb9",
        bytes: 18_122_790,
        extracciones: EXTRACCIONES_WEBGPU_WINDOWS,
    },
    PIEZA_DET_MEDIUM,
    PIEZA_REC_MEDIUM,
    PIEZA_DICCIONARIO,
];

/// Base oficial de modelos (documentada para auditoría de origen).
#[allow(dead_code)]
pub const BASE_MODELOS_OFICIAL: &str = URL_BASE_MODELOS;

/// Devuelve las piezas fijas para la plataforma actual, o `None` si no hay soporte.
#[allow(clippy::needless_return)] // el `return` hace falta: cada plataforma compila un bloque distinto
pub(crate) fn piezas_plataforma() -> Option<&'static [Pieza]> {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        return Some(PIEZAS_LINUX_X86_64);
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        return Some(PIEZAS_WINDOWS_X86_64);
    }
    #[cfg(not(any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "x86_64")
    )))]
    {
        None
    }
}

/// Nombre legible de la plataforma actual para el manifiesto.
fn nombre_plataforma() -> &'static str {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "linux-x86_64"
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "windows-x86_64"
    }
    #[cfg(not(any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "x86_64")
    )))]
    {
        "no-disponible"
    }
}

/// Ruta de la carpeta de instalación del lector OCR: `<datos_local>/lector-ocr/1`.
pub fn carpeta_componente() -> PathBuf {
    crate::paths::data_dir()
        .join("lector-ocr")
        .join(VERSION_COMPONENTE.to_string())
}

/// Carpeta del equipo donde los instaladores dejan el lector para todas las cuentas. Solo la escribe un
/// administrador: de ella se cargan bibliotecas. Windows: junto al ejecutable instalado; Linux: `/var/lib/docu_ffacd`.
pub fn carpeta_compartida() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    let base = std::env::current_exe().ok().and_then(|exe| exe.parent().map(Path::to_path_buf));
    #[cfg(target_os = "linux")]
    let base = Some(PathBuf::from("/var/lib/docu_ffacd"));
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    let base: Option<PathBuf> = None;
    base.map(|b| b.join("lector-ocr").join(VERSION_COMPONENTE.to_string()))
}

/// Indica si el instalador está bajando ahora mismo el lector compartido (tiene tomado su candado).
pub fn instalacion_compartida_en_curso() -> bool {
    carpeta_compartida()
        .and_then(|c| c.parent().map(candado_tomado))
        .unwrap_or(false)
}

/// Consulta, sin crear nada, si alguien tiene tomado el candado de instalación de `padre`.
fn candado_tomado(padre: &Path) -> bool {
    File::open(padre.join(format!("{VERSION_COMPONENTE}.lock")))
        .is_ok_and(|f| matches!(f.try_lock_shared(), Err(std::fs::TryLockError::WouldBlock)))
}

/// Nombre del archivo principal de ONNX Runtime para la plataforma actual.
#[allow(clippy::needless_return)] // el `return` hace falta: cada plataforma compila un bloque distinto
pub(crate) fn nombre_lib_motor() -> Option<&'static str> {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        return Some("libonnxruntime.so.1.32.0");
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        return Some("onnxruntime.dll");
    }
    #[cfg(not(any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "x86_64")
    )))]
    {
        None
    }
}

/// Nombre del complemento WebGPU de ONNX Runtime para la plataforma actual.
#[allow(clippy::needless_return)] // el `return` hace falta: cada plataforma compila un bloque distinto
pub(crate) fn nombre_lib_webgpu() -> Option<&'static str> {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        return Some("libonnxruntime_providers_webgpu.so");
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        return Some("onnxruntime_providers_webgpu.dll");
    }
    #[cfg(not(any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "x86_64")
    )))]
    {
        None
    }
}

/// Consulta el estado del lector OCR: primero el compartido del equipo y luego el de la cuenta.
pub fn estado() -> EstadoComponente {
    let Some(piezas) = piezas_plataforma() else {
        return EstadoComponente::NoDisponible;
    };
    if let Some(compartida) = carpeta_compartida() {
        if let instalado @ EstadoComponente::Instalado { .. } = estado_en(&compartida, piezas) {
            return instalado;
        }
    }
    estado_en(&carpeta_componente(), piezas)
}

/// Descarga e instala el lector para todas las cuentas del equipo (instaladores, como administrador).
/// Si ya está completo no usa la red.
pub fn instalar_compartido(
    avance: &dyn Fn(u64, u64),
    cancelar: &AtomicBool,
) -> Result<PathBuf, ErrorComponente> {
    let (Some(piezas), Some(destino)) = (piezas_plataforma(), carpeta_compartida()) else {
        return Err(ErrorComponente::NoDisponible);
    };
    if !matches!(estado_en(&destino, piezas), EstadoComponente::Instalado { .. }) {
        instalar_con_piezas(&destino, piezas, avance, cancelar)?;
    }
    Ok(destino)
}

/// Valida que la carpeta contenga un manifiesto íntegro y que todos los archivos
/// coincidan en tamaño con él.
fn estado_en(carpeta: &Path, piezas: &[Pieza]) -> EstadoComponente {
    let ruta_manifiesto = carpeta.join(NOMBRE_MANIFIESTO);
    let contenido = match fs::read_to_string(&ruta_manifiesto) {
        Ok(c) => c,
        Err(_) => return EstadoComponente::FaltaInstalar,
    };
    let manifiesto: Manifiesto = match serde_json::from_str(&contenido) {
        Ok(m) => m,
        Err(_) => return EstadoComponente::FaltaInstalar,
    };
    if manifiesto.version != VERSION_COMPONENTE || manifiesto.archivos.is_empty() {
        return EstadoComponente::FaltaInstalar;
    }

    let mut presentes = HashSet::new();
    for entrada in &manifiesto.archivos {
        let Ok(rel) = validar_ruta_relativa(&entrada.ruta, false) else {
            return EstadoComponente::FaltaInstalar;
        };
        let ruta = carpeta.join(&rel);
        let Ok(meta) = fs::metadata(&ruta) else {
            return EstadoComponente::FaltaInstalar;
        };
        if !meta.is_file() || meta.len() != entrada.bytes {
            return EstadoComponente::FaltaInstalar;
        }
        presentes.insert(entrada.ruta.as_str());
    }

    for pieza in piezas {
        if pieza.extracciones.is_empty() {
            if !presentes.contains(pieza.nombre) {
                return EstadoComponente::FaltaInstalar;
            }
        } else {
            for ext in pieza.extracciones {
                if ext.requerido && !presentes.contains(ext.destino) {
                    return EstadoComponente::FaltaInstalar;
                }
            }
        }
    }

    EstadoComponente::Instalado {
        carpeta: carpeta.to_path_buf(),
    }
}

/// Descarga, verifica e instala las piezas oficiales del lector OCR.
pub fn instalar(avance: &dyn Fn(u64, u64), cancelar: &AtomicBool) -> Result<(), ErrorComponente> {
    let Some(piezas) = piezas_plataforma() else {
        return Err(ErrorComponente::NoDisponible);
    };
    instalar_con_piezas(&carpeta_componente(), piezas, avance, cancelar)
}

/// Instala el lector OCR usando archivos ya descargados en `carpeta` con sus nombres oficiales.
#[cfg(test)]
pub fn instalar_desde(carpeta: &Path) -> Result<(), ErrorComponente> {
    let Some(piezas) = piezas_plataforma() else {
        return Err(ErrorComponente::NoDisponible);
    };
    let cancelar = AtomicBool::new(false);
    instalar_desde_con_piezas(&carpeta_componente(), carpeta, piezas, &|_, _| {}, &cancelar)
}

/// Toma un candado de archivo exclusivo para impedir dos instalaciones simultáneas.
fn tomar_candado(padre: &Path) -> Result<File, ErrorComponente> {
    fs::create_dir_all(padre)
        .map_err(|e| ErrorComponente::Fallo(format!("No se pudo crear la carpeta '{}': {e}", padre.display())))?;
    let ruta = padre.join(format!("{VERSION_COMPONENTE}.lock"));
    let archivo = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&ruta)
        .map_err(|e| ErrorComponente::Fallo(format!("No se pudo abrir el candado de instalación: {e}")))?;
    match archivo.try_lock() {
        Ok(()) => Ok(archivo),
        Err(std::fs::TryLockError::WouldBlock) => Err(ErrorComponente::EnCurso),
        Err(std::fs::TryLockError::Error(e)) => {
            Err(ErrorComponente::Fallo(format!("No se pudo bloquear la instalación: {e}")))
        }
    }
}

/// Crea una carpeta temporal hermana de `destino` para extraer sin afectar la instalación previa.
fn crear_carpeta_temporal(destino: &Path) -> Result<(PathBuf, PathBuf), ErrorComponente> {
    let padre = destino
        .parent()
        .ok_or_else(|| ErrorComponente::Fallo("La ruta de destino no tiene carpeta padre.".to_string()))?;
    let nombre = destino
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| ErrorComponente::Fallo("La ruta de destino no tiene nombre válido.".to_string()))?;
    let temp = padre.join(format!("{nombre}.tmp.{}", std::process::id()));
    if temp.exists() {
        fs::remove_dir_all(&temp).map_err(|e| {
            ErrorComponente::Fallo(format!("No se pudo limpiar la carpeta temporal previa: {e}"))
        })?;
    }
    fs::create_dir_all(&temp)
        .map_err(|e| ErrorComponente::Fallo(format!("No se pudo crear la carpeta temporal: {e}")))?;
    Ok((padre.to_path_buf(), temp))
}

/// Reemplaza `destino` por `temporal` mediante renombrado atómico en el mismo directorio.
fn promover_carpeta(temporal: &Path, destino: &Path) -> Result<(), ErrorComponente> {
    if !destino.exists() {
        return fs::rename(temporal, destino).map_err(|e| {
            ErrorComponente::Fallo(format!("No se pudo mover el lector OCR a su destino final: {e}"))
        });
    }
    let padre = destino
        .parent()
        .ok_or_else(|| ErrorComponente::Fallo("La ruta de destino no tiene carpeta padre.".to_string()))?;
    let nombre = destino
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| ErrorComponente::Fallo("La ruta de destino no tiene nombre válido.".to_string()))?;
    let respaldo = padre.join(format!("{nombre}.respaldo.{}", std::process::id()));
    if respaldo.exists() {
        let _ = fs::remove_dir_all(&respaldo);
    }
    fs::rename(destino, &respaldo).map_err(|e| {
        ErrorComponente::Fallo(format!("No se pudo apartar la instalación anterior: {e}"))
    })?;
    if let Err(e) = fs::rename(temporal, destino) {
        let _ = fs::rename(&respaldo, destino);
        return Err(ErrorComponente::Fallo(format!(
            "No se pudo activar la nueva instalación del lector OCR: {e}"
        )));
    }
    let _ = fs::remove_dir_all(&respaldo);
    Ok(())
}

/// Descarga todas las piezas con soporte de reanudación `Range` y las instala de forma atómica.
fn instalar_con_piezas(
    destino: &Path,
    piezas: &[Pieza],
    avance: &dyn Fn(u64, u64),
    cancelar: &AtomicBool,
) -> Result<(), ErrorComponente> {
    let padre = destino
        .parent()
        .ok_or_else(|| ErrorComponente::Fallo("La ruta de destino no tiene carpeta padre.".to_string()))?;
    let _candado = tomar_candado(padre)?;

    let carpeta_descargas = padre.join(format!("{VERSION_COMPONENTE}.descarga"));
    fs::create_dir_all(&carpeta_descargas).map_err(|e| {
        ErrorComponente::Fallo(format!("No se pudo crear la carpeta de descarga: {e}"))
    })?;

    let cliente = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .timeout(None::<Duration>)
        .build()
        .map_err(|e| ErrorComponente::Fallo(format!("No se pudo crear el cliente HTTP: {e}")))?;

    let total_global: u64 = piezas.iter().map(|p| p.bytes).sum();
    let mut acumulado: u64 = 0;

    let mut rutas_descargadas: Vec<(Pieza, PathBuf)> = Vec::with_capacity(piezas.len());
    for pieza in piezas {
        if cancelar.load(Ordering::Relaxed) {
            return Err(ErrorComponente::Cancelado);
        }
        let parcial = carpeta_descargas.join(format!("{}.part", pieza.nombre));
        if pieza.nombre == PIEZA_DICCIONARIO.nombre {
            // Viene dentro de la aplicación: su dirección no está fija a una versión y podría cambiar.
            // Ya completo en disco, `descargar_pieza` solo comprueba la huella y no usa la red.
            fs::write(&parcial, DICCIONARIO).map_err(|e| {
                ErrorComponente::Fallo(format!("No se pudo preparar '{}': {e}", pieza.nombre))
            })?;
        }
        descargar_pieza(
            &cliente,
            pieza,
            &parcial,
            acumulado,
            total_global,
            avance,
            cancelar,
        )?;
        acumulado = acumulado.saturating_add(pieza.bytes);
        rutas_descargadas.push((*pieza, parcial));
    }

    let (_, temp) = crear_carpeta_temporal(destino)?;
    let resultado = ensamblar_y_promover(&rutas_descargadas, &temp, destino, cancelar);
    if resultado.is_err() {
        let _ = fs::remove_dir_all(&temp);
        return resultado;
    }

    let _ = fs::remove_dir_all(&carpeta_descargas);
    Ok(())
}

/// Instala las piezas ya presentes en `origen` verificando tamaño y huella SHA-256.
#[cfg(test)]
fn instalar_desde_con_piezas(
    destino: &Path,
    origen: &Path,
    piezas: &[Pieza],
    avance: &dyn Fn(u64, u64),
    cancelar: &AtomicBool,
) -> Result<(), ErrorComponente> {
    let padre = destino
        .parent()
        .ok_or_else(|| ErrorComponente::Fallo("La ruta de destino no tiene carpeta padre.".to_string()))?;
    let _candado = tomar_candado(padre)?;

    let total_global: u64 = piezas.iter().map(|p| p.bytes).sum();
    let mut acumulado: u64 = 0;

    let mut rutas: Vec<(Pieza, PathBuf)> = Vec::with_capacity(piezas.len());
    for pieza in piezas {
        if cancelar.load(Ordering::Relaxed) {
            return Err(ErrorComponente::Cancelado);
        }
        let ruta = origen.join(pieza.nombre);
        if !ruta.is_file() {
            return Err(ErrorComponente::Fallo(format!(
                "Falta el archivo '{}' en '{}'.",
                pieza.nombre,
                origen.display()
            )));
        }
        let sha_real = calcular_sha256_archivo(&ruta)?;
        let meta = fs::metadata(&ruta).map_err(|e| {
            ErrorComponente::Fallo(format!("No se pudo leer '{}': {e}", ruta.display()))
        })?;
        if meta.len() != pieza.bytes {
            return Err(ErrorComponente::Fallo(format!(
                "El tamaño de '{}' no coincide (esperado {} bytes, obtenido {} bytes).",
                pieza.nombre,
                pieza.bytes,
                meta.len()
            )));
        }
        if !sha_real.eq_ignore_ascii_case(pieza.sha256) {
            return Err(ErrorComponente::HuellaInvalida {
                archivo: pieza.nombre.to_string(),
                esperada: pieza.sha256.to_ascii_lowercase(),
                obtenida: sha_real,
            });
        }
        acumulado = acumulado.saturating_add(pieza.bytes);
        avance(acumulado, total_global);
        rutas.push((*pieza, ruta));
    }

    let (_, temp) = crear_carpeta_temporal(destino)?;
    let resultado = ensamblar_y_promover(&rutas, &temp, destino, cancelar);
    if resultado.is_err() {
        let _ = fs::remove_dir_all(&temp);
    }
    resultado
}

/// Extrae/copia cada pieza verificada a `temp`, escribe `manifiesto.json` y renombra a `destino`.
fn ensamblar_y_promover(
    piezas: &[(Pieza, PathBuf)],
    temp: &Path,
    destino: &Path,
    cancelar: &AtomicBool,
) -> Result<(), ErrorComponente> {
    let mut entradas: Vec<EntradaManifiesto> = Vec::new();
    for (pieza, ruta_origen) in piezas {
        if cancelar.load(Ordering::Relaxed) {
            return Err(ErrorComponente::Cancelado);
        }
        if pieza.extracciones.is_empty() {
            let rel = validar_ruta_relativa(pieza.nombre, false)
                .map_err(ErrorComponente::Fallo)?;
            let ruta_salida = temp.join(&rel);
            let (bytes, sha256) = copiar_y_hashear(ruta_origen, &ruta_salida)?;
            entradas.push(EntradaManifiesto {
                ruta: pieza.nombre.to_string(),
                sha256,
                bytes,
            });
        } else {
            let extraidos = extraer_wheel(ruta_origen, temp, pieza.extracciones)?;
            entradas.extend(extraidos);
        }
    }

    let manifiesto = Manifiesto {
        version: VERSION_COMPONENTE,
        plataforma: nombre_plataforma().to_string(),
        archivos: entradas,
    };
    let json = serde_json::to_vec_pretty(&manifiesto)
        .map_err(|e| ErrorComponente::Fallo(format!("No se pudo serializar el manifiesto: {e}")))?;
    fs::write(temp.join(NOMBRE_MANIFIESTO), json)
        .map_err(|e| ErrorComponente::Fallo(format!("No se pudo escribir el manifiesto: {e}")))?;

    promover_carpeta(temp, destino)
}

/// Descarga una pieza a `parcial`, reanudando con `Range` si quedó una descarga previa.
/// Calcula el SHA-256 sobre el flujo completo y borra `parcial` si la huella no coincide.
fn descargar_pieza(
    cliente: &reqwest::blocking::Client,
    pieza: &Pieza,
    parcial: &Path,
    base_global: u64,
    total_global: u64,
    avance: &dyn Fn(u64, u64),
    cancelar: &AtomicBool,
) -> Result<(), ErrorComponente> {
    descargar_pieza_con_espera(
        cliente,
        pieza,
        parcial,
        base_global,
        total_global,
        avance,
        cancelar,
        TIEMPO_SILENCIO_DESCARGA,
    )
}

enum EventoDescarga {
    Respuesta(Result<(StatusCode, Option<String>), String>),
    Bloque(Result<Vec<u8>, io::Error>),
}

#[allow(clippy::too_many_arguments)]
fn descargar_pieza_con_espera(
    cliente: &reqwest::blocking::Client,
    pieza: &Pieza,
    parcial: &Path,
    base_global: u64,
    total_global: u64,
    avance: &dyn Fn(u64, u64),
    cancelar: &AtomicBool,
    silencio_max: Duration,
) -> Result<(), ErrorComponente> {
    if cancelar.load(Ordering::Relaxed) {
        return Err(ErrorComponente::Cancelado);
    }

    let mut existente: u64 = match fs::metadata(parcial) {
        Ok(m) if m.is_file() => m.len(),
        _ => 0,
    };

    if existente > pieza.bytes {
        let _ = fs::remove_file(parcial);
        existente = 0;
    }

    if existente == pieza.bytes {
        let sha_real = calcular_sha256_archivo(parcial)?;
        if sha_real.eq_ignore_ascii_case(pieza.sha256) {
            avance(base_global.saturating_add(pieza.bytes), total_global);
            return Ok(());
        }
        let _ = fs::remove_file(parcial);
        existente = 0;
    }

    let mut solicitud = cliente
        .get(pieza.url)
        .header("User-Agent", AGENTE_USUARIO);
    if existente > 0 {
        solicitud = solicitud.header("Range", format!("bytes={existente}-"));
    }

    // La lectura corre en otro hilo para poder responder a Cancelar en < 1 s y detectar silencio de red.
    let nombre_pieza = pieza.nombre;
    let (tx, rx) = mpsc::sync_channel::<EventoDescarga>(8);
    let _ = thread::Builder::new()
        .name("ocr-descarga-lector".into())
        .spawn(move || {
            let mut respuesta = match solicitud.send() {
                Ok(r) => r,
                Err(e) => {
                    let _ = tx.send(EventoDescarga::Respuesta(Err(format!(
                        "Error descargando '{nombre_pieza}': {e}"
                    ))));
                    return;
                }
            };
            let estado_http = respuesta.status();
            let content_range = respuesta
                .headers()
                .get("Content-Range")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());
            let leer_cuerpo = (existente > 0 && estado_http == StatusCode::PARTIAL_CONTENT)
                || estado_http == StatusCode::OK
                || (existente == 0 && estado_http.is_success());
            if tx
                .send(EventoDescarga::Respuesta(Ok((estado_http, content_range))))
                .is_err()
                || !leer_cuerpo
            {
                return;
            }

            let mut buffer = vec![0u8; TAMANO_BUFER];
            loop {
                match respuesta.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(n) => {
                        if tx.send(EventoDescarga::Bloque(Ok(buffer[..n].to_vec()))).is_err() {
                            break;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        let _ = tx.send(EventoDescarga::Bloque(Err(e)));
                        break;
                    }
                }
            }
        });

    let mut ultimo_dato = Instant::now();
    let (estado_http, content_range) = loop {
        if cancelar.load(Ordering::Relaxed) {
            return Err(ErrorComponente::Cancelado);
        }
        if ultimo_dato.elapsed() >= silencio_max {
            return Err(ErrorComponente::Fallo("La conexión se detuvo".to_string()));
        }
        match rx.recv_timeout(INTERVALO_REVISION_CANCELAR) {
            Ok(EventoDescarga::Respuesta(Ok(info))) => {
                ultimo_dato = Instant::now();
                break info;
            }
            Ok(EventoDescarga::Respuesta(Err(msg))) => {
                return Err(ErrorComponente::Fallo(msg));
            }
            Ok(EventoDescarga::Bloque(_)) => continue,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => {
                return Err(ErrorComponente::Fallo(format!(
                    "Se cerró la conexión al descargar '{}'.",
                    pieza.nombre
                )));
            }
        }
    };

    let mut hasher = Sha256::new();
    let mut descargados_pieza: u64;
    let mut archivo: File;

    if existente > 0 && estado_http == StatusCode::PARTIAL_CONTENT {
        let prefijo_esperado = format!("bytes {existente}-");
        let rango_valido = content_range
            .as_deref()
            .is_some_and(|v| v.starts_with(&prefijo_esperado));
        if !rango_valido {
            return Err(ErrorComponente::Fallo(format!(
                "El servidor devolvió un Content-Range inesperado al reanudar '{}'.",
                pieza.nombre
            )));
        }
        // Incorporar los bytes ya guardados al cálculo de SHA-256 antes de agregar el resto.
        let mut previo = File::open(parcial).map_err(|e| {
            ErrorComponente::Fallo(format!(
                "No se pudo abrir la descarga parcial de '{}': {e}",
                pieza.nombre
            ))
        })?;
        let mut buf = [0u8; TAMANO_BUFER];
        let mut leidos_previos: u64 = 0;
        loop {
            let n = previo.read(&mut buf).map_err(|e| {
                ErrorComponente::Fallo(format!(
                    "No se pudo leer la descarga parcial de '{}': {e}",
                    pieza.nombre
                ))
            })?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            leidos_previos = leidos_previos.saturating_add(n as u64);
        }
        if leidos_previos != existente {
            return Err(ErrorComponente::Fallo(format!(
                "La descarga parcial de '{}' cambió durante la lectura.",
                pieza.nombre
            )));
        }
        drop(previo);
        archivo = OpenOptions::new().append(true).open(parcial).map_err(|e| {
            ErrorComponente::Fallo(mensaje_error_escritura(
                &format!("No se pudo reanudar la descarga de '{}'", pieza.nombre),
                &e,
            ))
        })?;
        descargados_pieza = existente;
        avance(base_global.saturating_add(descargados_pieza), total_global);
    } else if estado_http == StatusCode::OK || (existente == 0 && estado_http.is_success()) {
        archivo = File::create(parcial).map_err(|e| {
            ErrorComponente::Fallo(mensaje_error_escritura(
                &format!("No se pudo crear el archivo parcial de '{}'", pieza.nombre),
                &e,
            ))
        })?;
        descargados_pieza = 0;
    } else {
        return Err(ErrorComponente::Fallo(format!(
            "El servidor rechazó la descarga de '{}' con código {estado_http}.",
            pieza.nombre
        )));
    }

    loop {
        if cancelar.load(Ordering::Relaxed) {
            let _ = archivo.flush();
            return Err(ErrorComponente::Cancelado);
        }
        if ultimo_dato.elapsed() >= silencio_max {
            let _ = archivo.flush();
            return Err(ErrorComponente::Fallo("La conexión se detuvo".to_string()));
        }
        match rx.recv_timeout(INTERVALO_REVISION_CANCELAR) {
            Ok(EventoDescarga::Bloque(Ok(datos))) => {
                if !datos.is_empty() {
                    ultimo_dato = Instant::now();
                    archivo.write_all(&datos).map_err(|e| {
                        ErrorComponente::Fallo(mensaje_error_escritura(
                            &format!("Error guardando datos de '{}'", pieza.nombre),
                            &e,
                        ))
                    })?;
                    hasher.update(&datos);
                    descargados_pieza = descargados_pieza.saturating_add(datos.len() as u64);
                    avance(base_global.saturating_add(descargados_pieza), total_global);
                }
            }
            Ok(EventoDescarga::Bloque(Err(e))) => {
                let _ = archivo.flush();
                return Err(ErrorComponente::Fallo(format!(
                    "Error leyendo datos de '{}': {e}",
                    pieza.nombre
                )));
            }
            Ok(EventoDescarga::Respuesta(_)) => continue,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    archivo.flush().map_err(|e| {
        ErrorComponente::Fallo(mensaje_error_escritura(
            &format!("Error finalizando la descarga de '{}'", pieza.nombre),
            &e,
        ))
    })?;
    drop(archivo);

    if descargados_pieza != pieza.bytes {
        if descargados_pieza > pieza.bytes {
            let _ = fs::remove_file(parcial);
        }
        return Err(ErrorComponente::Fallo(format!(
            "La descarga de '{}' quedó incompleta ({descargados_pieza} de {} bytes).",
            pieza.nombre, pieza.bytes
        )));
    }

    let sha_real = hex_minusculas(&hasher.finalize());
    if !sha_real.eq_ignore_ascii_case(pieza.sha256) {
        let _ = fs::remove_file(parcial);
        return Err(ErrorComponente::HuellaInvalida {
            archivo: pieza.nombre.to_string(),
            esperada: pieza.sha256.to_ascii_lowercase(),
            obtenida: sha_real,
        });
    }

    Ok(())
}

/// Valida que un nombre de entrada zip no sea absoluto, no contenga `..`, `.`, prefijos de
/// unidad de Windows, barras invertidas maliciosas ni bytes nulos.
pub(crate) fn validar_ruta_relativa(nombre: &str, permitir_barra_final: bool) -> Result<PathBuf, String> {
    if nombre.is_empty() {
        return Err("entrada vacía".to_string());
    }
    if nombre.contains('\0') {
        return Err(format!("la ruta '{nombre}' contiene un byte nulo"));
    }
    if nombre.starts_with('/') || nombre.starts_with('\\') {
        return Err(format!("la ruta '{nombre}' es absoluta"));
    }
    let bytes = nombre.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(format!("la ruta '{nombre}' incluye unidad de disco"));
    }

    let limpia = if permitir_barra_final {
        nombre.trim_end_matches(['/', '\\'])
    } else {
        nombre
    };
    if limpia.is_empty() {
        return Err(format!("la ruta '{nombre}' no es un archivo válido"));
    }

    let mut destino = PathBuf::new();
    for segmento in limpia.split(['/', '\\']) {
        if segmento.is_empty() || segmento == "." || segmento == ".." {
            return Err(format!("la ruta '{nombre}' contiene segmentos no permitidos"));
        }
        destino.push(segmento);
    }
    Ok(destino)
}

/// Extrae únicamente las entradas configuradas desde un `.whl` (zip) hacia `destino`.
/// Rechaza cualquier entrada del archivo que contenga rutas peligrosas o enlaces simbólicos.
fn extraer_wheel(
    ruta_zip: &Path,
    destino: &Path,
    reglas: &[Extraccion],
) -> Result<Vec<EntradaManifiesto>, ErrorComponente> {
    let archivo = File::open(ruta_zip).map_err(|e| {
        ErrorComponente::Fallo(format!("No se pudo abrir '{}': {e}", ruta_zip.display()))
    })?;
    let mut zip = zip::ZipArchive::new(archivo)
        .map_err(|e| ErrorComponente::ZipInvalido(format!("no se pudo leer el zip: {e}")))?;

    // Validar primero todas las entradas del zip antes de extraer nada.
    let mut nombres_validos: Vec<(usize, String, bool)> = Vec::with_capacity(zip.len());
    for i in 0..zip.len() {
        let entrada = zip
            .by_index(i)
            .map_err(|e| ErrorComponente::ZipInvalido(format!("entrada #{i} ilegible: {e}")))?;
        let nombre = entrada
            .name()
            .map_err(|e| ErrorComponente::ZipInvalido(format!("nombre inválido en entrada #{i}: {e}")))?
            .into_owned();
        if entrada.is_symlink() {
            return Err(ErrorComponente::ZipInvalido(format!(
                "el paquete contiene un enlace simbólico no permitido: '{nombre}'"
            )));
        }
        let es_dir = entrada.is_dir();
        validar_ruta_relativa(&nombre, es_dir).map_err(ErrorComponente::ZipInvalido)?;
        if entrada.enclosed_name().is_none() {
            return Err(ErrorComponente::ZipInvalido(format!(
                "ruta fuera del paquete: '{nombre}'"
            )));
        }
        nombres_validos.push((i, nombre, es_dir));
    }

    let mut extraidos: Vec<EntradaManifiesto> = Vec::new();
    for regla in reglas {
        let coincidencia = nombres_validos.iter().find(|(_, nombre, es_dir)| {
            if *es_dir {
                return false;
            }
            if regla.por_nombre {
                nombre
                    .rsplit(['/', '\\'])
                    .next()
                    .is_some_and(|base| base == regla.origen)
            } else {
                nombre == regla.origen
            }
        });

        let Some((indice, _, _)) = coincidencia else {
            if regla.requerido {
                return Err(ErrorComponente::ZipInvalido(format!(
                    "no se encontró '{}' dentro de '{}'",
                    regla.origen,
                    ruta_zip
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("paquete")
                )));
            }
            continue;
        };

        let mut entrada = zip.by_index(*indice).map_err(|e| {
            ErrorComponente::ZipInvalido(format!("no se pudo leer '{}': {e}", regla.origen))
        })?;
        let rel_dest = validar_ruta_relativa(regla.destino, false)
            .map_err(ErrorComponente::ZipInvalido)?;
        let ruta_salida = destino.join(&rel_dest);
        if let Some(padre) = ruta_salida.parent() {
            fs::create_dir_all(padre).map_err(|e| {
                ErrorComponente::Fallo(format!("No se pudo crear la carpeta '{}': {e}", padre.display()))
            })?;
        }
        let (bytes, sha256) = copiar_lector_y_hashear(&mut entrada, &ruta_salida)?;
        extraidos.push(EntradaManifiesto {
            ruta: regla.destino.to_string(),
            sha256,
            bytes,
        });
    }

    Ok(extraidos)
}

fn copiar_y_hashear(origen: &Path, destino: &Path) -> Result<(u64, String), ErrorComponente> {
    let mut lector = File::open(origen)
        .map_err(|e| ErrorComponente::Fallo(format!("No se pudo leer '{}': {e}", origen.display())))?;
    if let Some(padre) = destino.parent() {
        fs::create_dir_all(padre).map_err(|e| {
            ErrorComponente::Fallo(format!("No se pudo crear la carpeta '{}': {e}", padre.display()))
        })?;
    }
    copiar_lector_y_hashear(&mut lector, destino)
}

fn copiar_lector_y_hashear<R: Read>(lector: &mut R, destino: &Path) -> Result<(u64, String), ErrorComponente> {
    let mut salida = File::create(destino)
        .map_err(|e| ErrorComponente::Fallo(format!("No se pudo crear '{}': {e}", destino.display())))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; TAMANO_BUFER];
    let mut total: u64 = 0;
    loop {
        let n = match lector.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                return Err(ErrorComponente::Fallo(format!(
                    "Error leyendo datos hacia '{}': {e}",
                    destino.display()
                )));
            }
        };
        salida.write_all(&buffer[..n]).map_err(|e| {
            ErrorComponente::Fallo(mensaje_error_escritura(
                &format!("Error escribiendo '{}'", destino.display()),
                &e,
            ))
        })?;
        hasher.update(&buffer[..n]);
        total = total.saturating_add(n as u64);
    }
    salida.flush().map_err(|e| {
        ErrorComponente::Fallo(mensaje_error_escritura(
            &format!("Error guardando '{}'", destino.display()),
            &e,
        ))
    })?;
    Ok((total, hex_minusculas(&hasher.finalize())))
}

fn calcular_sha256_archivo(ruta: &Path) -> Result<String, ErrorComponente> {
    let mut archivo = File::open(ruta)
        .map_err(|e| ErrorComponente::Fallo(format!("No se pudo abrir '{}': {e}", ruta.display())))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; TAMANO_BUFER];
    loop {
        let n = match archivo.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                return Err(ErrorComponente::Fallo(format!(
                    "Error leyendo '{}': {e}",
                    ruta.display()
                )));
            }
        };
        hasher.update(&buffer[..n]);
    }
    Ok(hex_minusculas(&hasher.finalize()))
}

fn hex_minusculas(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    fn sha256_texto(datos: &[u8]) -> String {
        hex_minusculas(&Sha256::digest(datos))
    }

    #[test]
    fn valida_rutas_peligrosas_en_zip() {
        for mala in [
            "",
            "../evil.so",
            "a/../../b",
            "/etc/passwd",
            "\\windows\\system32\\a.dll",
            "a\\..\\b",
            "C:\\Windows\\x.dll",
            "a/./b",
            "a\0b",
            "a//b",
        ] {
            assert!(
                validar_ruta_relativa(mala, false).is_err(),
                "debió rechazar '{mala}'"
            );
        }

        assert!(validar_ruta_relativa("onnxruntime/capi/onnxruntime.dll", false).is_ok());
        assert!(validar_ruta_relativa("onnxruntime_ep_webgpu/D3D12/", true).is_ok());
    }

    #[test]
    fn rechaza_zip_con_ruta_peligrosa() {
        let tmp = tempfile::tempdir().unwrap();
        let ruta_zip = tmp.path().join("malicioso.whl");
        let destino = tmp.path().join("salida");
        fs::create_dir_all(&destino).unwrap();

        let archivo = File::create(&ruta_zip).unwrap();
        let mut zip = ZipWriter::new(archivo);
        let opciones = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file("../escape.txt", opciones).unwrap();
        zip.write_all(b"peligro").unwrap();
        zip.finish().unwrap();

        let reglas = [Extraccion {
            origen: "../escape.txt",
            destino: "escape.txt",
            por_nombre: false,
            requerido: true,
        }];
        let err = extraer_wheel(&ruta_zip, &destino, &reglas).unwrap_err();
        assert!(matches!(err, ErrorComponente::ZipInvalido(_)));
        assert!(!tmp.path().join("escape.txt").exists());
    }

    #[test]
    fn huella_mala_falla_y_no_crea_destino() {
        let tmp = tempfile::tempdir().unwrap();
        let origen = tmp.path().join("descargas");
        let destino = tmp.path().join("lector-ocr").join("1");
        fs::create_dir_all(&origen).unwrap();

        let datos = b"contenido de prueba no autentico";
        fs::write(origen.join("modelo.onnx"), datos).unwrap();

        let piezas = [Pieza {
            nombre: "modelo.onnx",
            url: "http://127.0.0.1:0/modelo.onnx",
            sha256: "0000000000000000000000000000000000000000000000000000000000000000",
            bytes: datos.len() as u64,
            extracciones: &[],
        }];

        let cancelar = AtomicBool::new(false);
        let err = instalar_desde_con_piezas(&destino, &origen, &piezas, &|_, _| {}, &cancelar)
            .unwrap_err();
        assert!(matches!(err, ErrorComponente::HuellaInvalida { .. }));
        assert!(!destino.exists());
    }

    #[test]
    fn instalar_desde_valida_manifiesto_y_estado() {
        let tmp = tempfile::tempdir().unwrap();
        let origen = tmp.path().join("descargas");
        let destino = tmp.path().join("lector-ocr").join("1");
        fs::create_dir_all(&origen).unwrap();

        let contenido_zip = {
            let mut buf = Vec::new();
            {
                let mut zip = ZipWriter::new(io::Cursor::new(&mut buf));
                let opciones =
                    SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
                zip.start_file("pkg/libprueba.so", opciones).unwrap();
                zip.write_all(b"binario-prueba").unwrap();
                zip.start_file("pkg-1.0.dist-info/LICENSE", opciones).unwrap();
                zip.write_all(b"MIT").unwrap();
                zip.finish().unwrap();
            }
            buf
        };
        let sha_zip = sha256_texto(&contenido_zip);
        fs::write(origen.join("pkg.whl"), &contenido_zip).unwrap();

        let extracciones: &'static [Extraccion] = Box::leak(Box::new([
            Extraccion {
                origen: "pkg/libprueba.so",
                destino: "libprueba.so",
                por_nombre: false,
                requerido: true,
            },
            Extraccion {
                origen: "LICENSE",
                destino: "licencias/pkg/LICENSE",
                por_nombre: true,
                requerido: false,
            },
        ]));
        let sha_static: &'static str = Box::leak(sha_zip.into_boxed_str());
        let piezas = [Pieza {
            nombre: "pkg.whl",
            url: "http://127.0.0.1:0/pkg.whl",
            sha256: sha_static,
            bytes: contenido_zip.len() as u64,
            extracciones,
        }];

        let cancelar = AtomicBool::new(false);
        instalar_desde_con_piezas(&destino, &origen, &piezas, &|_, _| {}, &cancelar).unwrap();

        assert_eq!(
            estado_en(&destino, &piezas),
            EstadoComponente::Instalado {
                carpeta: destino.clone()
            }
        );
        assert_eq!(
            fs::read(destino.join("libprueba.so")).unwrap(),
            b"binario-prueba"
        );
        assert_eq!(
            fs::read(destino.join("licencias/pkg/LICENSE")).unwrap(),
            b"MIT"
        );

        // Si un archivo cambia de tamaño, estado() detecta que falta instalar.
        fs::write(destino.join("libprueba.so"), b"corto").unwrap();
        assert_eq!(
            estado_en(&destino, &piezas),
            EstadoComponente::FaltaInstalar
        );
    }

    #[test]
    fn el_servicio_de_linux_mira_la_carpeta_de_esta_version() {
        let servicio = include_str!("../../packaging/linux/docu-ffacd-lector.service");
        let ruta = format!("!/var/lib/docu_ffacd/lector-ocr/{VERSION_COMPONENTE}/{NOMBRE_MANIFIESTO}");
        assert!(servicio.contains(&ruta), "falta {ruta} en docu-ffacd-lector.service");
    }

    #[test]
    fn se_nota_que_otra_instalacion_esta_en_curso() {
        let tmp = tempfile::tempdir().unwrap();
        let padre = tmp.path().join("lector-ocr");
        assert!(!candado_tomado(&padre), "sin carpeta no hay instalación en curso");
        assert!(!padre.exists(), "consultar no crea nada");
        let candado = tomar_candado(&padre).unwrap();
        assert!(candado_tomado(&padre));
        drop(candado);
        assert!(!candado_tomado(&padre));
    }

    #[test]
    fn candado_impide_dos_instalaciones_simultaneas() {
        let tmp = tempfile::tempdir().unwrap();
        let primero = tomar_candado(tmp.path()).unwrap();
        let segundo = tomar_candado(tmp.path());
        assert_eq!(segundo.unwrap_err(), ErrorComponente::EnCurso);
        drop(primero);
        assert!(tomar_candado(tmp.path()).is_ok());
    }

    #[test]
    fn reanuda_descarga_parcial_con_range_en_servidor_local() {
        let datos: Vec<u8> = (0..4096u32).map(|i| (i % 251) as u8).collect();
        let sha_esperado = sha256_texto(&datos);
        let corte = 1500usize;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let datos_srv = datos.clone();

        let hilo = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut range_recibido: Option<String> = None;
            let mut agent_recibido: Option<String> = None;
            loop {
                let mut linea = String::new();
                let n = reader.read_line(&mut linea).unwrap();
                if n == 0 || linea == "\r\n" || linea == "\n" {
                    break;
                }
                let lower = linea.to_ascii_lowercase();
                if let Some(v) = lower.strip_prefix("range:") {
                    range_recibido = Some(v.trim().to_string());
                }
                if let Some(v) = lower.strip_prefix("user-agent:") {
                    agent_recibido = Some(v.trim().to_string());
                }
            }
            assert_eq!(range_recibido.as_deref(), Some("bytes=1500-"));
            let ua = agent_recibido.unwrap_or_default();
            assert!(!ua.contains("docu") && !ua.contains("firma"));

            let resto = &datos_srv[corte..];
            let header = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {corte}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                datos_srv.len() - 1,
                datos_srv.len(),
                resto.len()
            );
            stream.write_all(header.as_bytes()).unwrap();
            stream.write_all(resto).unwrap();
            stream.flush().unwrap();
        });

        let tmp = tempfile::tempdir().unwrap();
        let parcial = tmp.path().join("archivo.bin.part");
        fs::write(&parcial, &datos[..corte]).unwrap();

        // Las piezas son constantes (`&'static str`): en la prueba se liberan al terminar el proceso.
        let url_str: &'static str = Box::leak(format!("http://{addr}/archivo.bin").into_boxed_str());
        let pieza = Pieza {
            nombre: "archivo.bin",
            url: url_str,
            sha256: Box::leak(sha_esperado.clone().into_boxed_str()),
            bytes: datos.len() as u64,
            extracciones: &[],
        };

        let cliente = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        let cancelar = AtomicBool::new(false);
        descargar_pieza(
            &cliente,
            &pieza,
            &parcial,
            0,
            datos.len() as u64,
            &|actual, total| {
                assert_eq!(total, datos.len() as u64);
                let _ = actual;
            },
            &cancelar,
        )
        .unwrap();
        let tam_final = fs::metadata(&parcial).unwrap().len();
        assert_eq!(tam_final, datos.len() as u64);
        assert_eq!(fs::read(&parcial).unwrap(), datos);

        hilo.join().unwrap();
    }

    #[test]
    fn descarga_se_detiene_por_silencio_y_conserva_parcial() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx_fin, rx_fin) = mpsc::channel::<()>();

        let hilo = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut linea = String::new();
                let n = reader.read_line(&mut linea).unwrap();
                if n == 0 || linea == "\r\n" || linea == "\n" {
                    break;
                }
            }
            let header = "HTTP/1.1 200 OK\r\nContent-Length: 4096\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&[0x42u8; 500]);
            let _ = stream.flush();
            let _ = rx_fin.recv_timeout(Duration::from_secs(5));
        });

        let tmp = tempfile::tempdir().unwrap();
        let parcial = tmp.path().join("lento.bin.part");
        let url_str: &'static str = Box::leak(format!("http://{addr}/lento.bin").into_boxed_str());
        let pieza = Pieza {
            nombre: "lento.bin",
            url: url_str,
            sha256: "0000000000000000000000000000000000000000000000000000000000000000",
            bytes: 4096,
            extracciones: &[],
        };

        let cliente = reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(2))
            .timeout(None::<Duration>)
            .build()
            .unwrap();
        let cancelar = AtomicBool::new(false);
        let err = descargar_pieza_con_espera(
            &cliente,
            &pieza,
            &parcial,
            0,
            4096,
            &|_, _| {},
            &cancelar,
            Duration::from_millis(400),
        )
        .unwrap_err();

        let _ = tx_fin.send(());
        let _ = hilo.join();

        assert_eq!(err, ErrorComponente::Fallo("La conexión se detuvo".to_string()));
        assert_eq!(fs::metadata(&parcial).unwrap().len(), 500);
    }

    #[test]
    fn cancelar_descarga_responde_en_menos_de_un_segundo() {
        use std::sync::Arc;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx_fin, rx_fin) = mpsc::channel::<()>();

        let hilo = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut linea = String::new();
                let n = reader.read_line(&mut linea).unwrap();
                if n == 0 || linea == "\r\n" || linea == "\n" {
                    break;
                }
            }
            let header = "HTTP/1.1 200 OK\r\nContent-Length: 4096\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&[0x11u8; 100]);
            let _ = stream.flush();
            let _ = rx_fin.recv_timeout(Duration::from_secs(5));
        });

        let tmp = tempfile::tempdir().unwrap();
        let parcial = tmp.path().join("cancelar.bin.part");
        let url_str: &'static str =
            Box::leak(format!("http://{addr}/cancelar.bin").into_boxed_str());
        let pieza = Pieza {
            nombre: "cancelar.bin",
            url: url_str,
            sha256: "0000000000000000000000000000000000000000000000000000000000000000",
            bytes: 4096,
            extracciones: &[],
        };

        let cliente = reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(2))
            .timeout(None::<Duration>)
            .build()
            .unwrap();
        let cancelar = Arc::new(AtomicBool::new(false));
        let cancelar_hilo = cancelar.clone();
        let hilo_cancel = thread::spawn(move || {
            thread::sleep(Duration::from_millis(150));
            cancelar_hilo.store(true, Ordering::Relaxed);
        });

        let inicio = Instant::now();
        let res = descargar_pieza_con_espera(
            &cliente,
            &pieza,
            &parcial,
            0,
            4096,
            &|_, _| {},
            &cancelar,
            Duration::from_secs(30),
        );
        let transcurrido = inicio.elapsed();

        let _ = tx_fin.send(());
        let _ = hilo_cancel.join();
        let _ = hilo.join();

        assert_eq!(res, Err(ErrorComponente::Cancelado));
        assert!(
            transcurrido < Duration::from_secs(1),
            "cancelar tardó demasiado: {transcurrido:?}"
        );
    }

    #[test]
    fn traduce_error_de_disco_lleno() {
        let err = io::Error::other("No space left on device");
        let msg = mensaje_error_escritura("Error escribiendo archivo", &err);
        assert!(msg.contains("suficiente espacio en disco"));
    }

#[test]
    fn el_diccionario_incluido_es_el_esperado_y_no_usa_la_red() {
        let tmp = tempfile::tempdir().unwrap();
        let destino = tmp.path().join("lector-ocr").join("1");
        fs::create_dir_all(destino.parent().unwrap()).unwrap();
        let pieza = Pieza { url: "http://127.0.0.1:1/no-existe", ..PIEZA_DICCIONARIO };
        instalar_con_piezas(&destino, &[pieza], &|_, _| {}, &AtomicBool::new(false)).unwrap();
        assert_eq!(fs::read(destino.join(pieza.nombre)).unwrap(), DICCIONARIO);
    }

    /// Descarga real de todas las piezas desde sus direcciones oficiales.
    #[test]
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[ignore = "descarga 175 MB"]
    fn descarga_lector_desde_internet() {
        let tmp = tempfile::tempdir_in(std::env::var("OCR_PRUEBA_DESCARGA").expect("define OCR_PRUEBA_DESCARGA")).unwrap();
        let destino = tmp.path().join("1");
        instalar_con_piezas(&destino, PIEZAS_LINUX_X86_64, &|_, _| {}, &AtomicBool::new(false)).unwrap();
        for entrada in fs::read_dir(&destino).unwrap().flatten() {
            eprintln!("{} {}", entrada.file_name().to_string_lossy(), entrada.metadata().unwrap().len());
        }
    }

    /// Instala el lector desde `OCR_PRUEBA_PIEZAS` en la carpeta de datos de la prueba.
    #[test]
    #[ignore]
    fn instala_lector_desde_carpeta_de_entorno() {
        let carpeta = std::env::var("OCR_PRUEBA_PIEZAS").expect("define OCR_PRUEBA_PIEZAS");
        instalar_desde(Path::new(&carpeta)).expect("no se pudo instalar el lector");
        assert!(matches!(estado(), EstadoComponente::Instalado { .. }));
    }
}
