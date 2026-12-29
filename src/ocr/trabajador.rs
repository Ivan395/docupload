//! Proceso trabajador del lector OCR (`docu_ffacd --ocr-trabajador`).
//!
//! Se ejecuta sin ventana, sin base de datos, sin red y antes de la instancia única.
//! Recibe peticiones por stdin y responde por stdout con marcos `u32` little-endian.
//! Todos los diagnósticos del motor se escriben únicamente en stderr.

use std::io;
use std::path::Path;

use image::RgbImage;
use mupdf::{Colorspace, Document, Matrix};
use rapidocr_core::config::{ExecutionProvider, InferenceOptions, PipelineConfig};
use rapidocr_core::model::PPOCRV6_MEDIUM;
use rapidocr_core::types::{OcrLine, Quad};
use rapidocr_core::{OcrRuntime, RapidOcr};

use crate::ocr::componente::{
    estado, nombre_lib_motor, nombre_lib_webgpu, EstadoComponente,
};
use crate::ocr::protocolo::{
    escribir_json, leer_json, leer_marco, LetraOcr, PaginaOcr, PeticionOcr, RespuestaTrabajador,
};

/// Resolución objetivo al convertir cada página PDF en imagen RGB.
const PPP_RENDER: f32 = 300.0;
/// Límite máximo en píxeles por lado de la imagen renderizada.
const MAX_LADO_PX: f32 = 4500.0;
/// Confianza media por debajo de la cual se prueban rotaciones de 90°, 180° y 270°.
///
/// Medido el 28/12/2026: hojas derechas, 0.98 o más; de cabeza, entre 0.68 y 0.81.
const UMBRAL_CONFIANZA_ROTACION: f32 = 0.9;

/// Hilos de CPU usados cuando no hay GPU: mitad de los núcleos, entre 2 y 8.
pub fn hilos_cpu() -> usize {
    let nucleos = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    (nucleos / 2).clamp(2, 8)
}

struct MotorOcr {
    ocr: RapidOcr,
    procesador: &'static str,
    carpeta: std::path::PathBuf,
    runtime: OcrRuntime,
}

impl MotorOcr {
    fn inicializar(carpeta: &Path, forzar_cpu: bool) -> Result<Self, String> {
        let nombre_motor = nombre_lib_motor()
            .ok_or_else(|| "El lector OCR no está disponible en este sistema.".to_string())?;
        let ruta_motor = carpeta.join(nombre_motor);
        if !ruta_motor.is_file() {
            return Err(format!(
                "No se encontró la biblioteca del motor OCR en '{}'.",
                ruta_motor.display()
            ));
        }

        let runtime = OcrRuntime::load_from(&ruta_motor).map_err(|e| {
            let mut texto = format!("No se pudo cargar ONNX Runtime: {e}");
            // El instalador y el ZIP llevan estas bibliotecas junto al ejecutable; faltan si solo se copió el .exe.
            if cfg!(windows) {
                texto.push_str(
                    ". Si faltan las bibliotecas de Microsoft Visual C++, reinstala DocuUpload con su instalador o \
                     instálalas desde https://aka.ms/vs/17/release/vc_redist.x64.exe",
                );
            }
            texto
        })?;

        let (ocr, procesador) = crear_pipeline(carpeta, &runtime, forzar_cpu)?;
        Ok(Self {
            ocr,
            procesador,
            carpeta: carpeta.to_path_buf(),
            runtime,
        })
    }

    fn asegurar_cpu(&mut self) -> Result<(), String> {
        if self.procesador == "CPU" {
            return Ok(());
        }
        let (ocr, procesador) = crear_pipeline(&self.carpeta, &self.runtime, true)?;
        self.ocr = ocr;
        self.procesador = procesador;
        Ok(())
    }
}

/// Carga la biblioteca de Visual C++ que solo usa el complemento de tarjeta gráfica. ONNX Runtime busca lo que
/// necesita ese complemento en su carpeta y en la de Windows, no junto al ejecutable, donde la deja el instalador;
/// ya cargada, Windows la reutiliza. Si falta, el lector sigue con el procesador.
fn cargar_bibliotecas_vecinas() {
    #[cfg(windows)]
    {
        let Some(ruta) = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|c| c.join("msvcp140_atomic_wait.dll")))
            .filter(|ruta| ruta.is_file())
        else {
            return;
        };
        match unsafe { libloading::Library::new(&ruta) } {
            // Se queda cargada mientras viva el proceso.
            Ok(biblioteca) => std::mem::forget(biblioteca),
            Err(e) => eprintln!("ocr-trabajador: no se pudo cargar {}: {e}", ruta.display()),
        }
    }
}

fn crear_pipeline(
    carpeta: &Path,
    runtime: &OcrRuntime,
    forzar_cpu: bool,
) -> Result<(RapidOcr, &'static str), String> {
    let hilos = hilos_cpu();
    let pipeline = PipelineConfig::without_cls();

    if !forzar_cpu {
        if let Some(nombre_gpu) = nombre_lib_webgpu() {
            let ruta_gpu = carpeta.join(nombre_gpu);
            if ruta_gpu.is_file() {
                cargar_bibliotecas_vecinas();
                match runtime.register_webgpu(&ruta_gpu) {
                    Ok(()) if runtime.has_gpu() => {
                        let mut cfg = PPOCRV6_MEDIUM
                            .config(carpeta)
                            .with_pipeline(pipeline)
                            .with_inference_options(
                                InferenceOptions::new()
                                    .with_intra_threads(hilos)
                                    .with_execution_provider(ExecutionProvider::WebGpu),
                            );
                        if let Some(rec) = cfg.rec.as_mut() {
                            rec.return_tokens = true;
                        }
                        match RapidOcr::new_with_runtime(cfg, runtime) {
                            Ok(ocr) => {
                                eprintln!("ocr-trabajador: usando WebGPU");
                                return Ok((ocr, "WebGPU"));
                            }
                            Err(e) => {
                                eprintln!(
                                    "ocr-trabajador: no se pudo iniciar WebGPU ({e}); cambiando a CPU"
                                );
                            }
                        }
                    }
                    Ok(()) => {
                        eprintln!("ocr-trabajador: WebGPU registrado sin GPU compatible; usando CPU");
                    }
                    Err(e) => {
                        eprintln!(
                            "ocr-trabajador: no se pudo registrar WebGPU ({e}); usando CPU"
                        );
                    }
                }
            }
        }
    }

    let mut cfg = PPOCRV6_MEDIUM
        .config(carpeta)
        .with_pipeline(pipeline)
        .with_inference_options(
            InferenceOptions::new()
                .with_intra_threads(hilos)
                .with_execution_provider(ExecutionProvider::Cpu),
        );
    if let Some(rec) = cfg.rec.as_mut() {
        rec.return_tokens = true;
    }
    let ocr = RapidOcr::new_with_runtime(cfg, runtime)
        .map_err(|e| format!("No se pudo iniciar el motor OCR en CPU: {e}"))?;
    eprintln!("ocr-trabajador: usando CPU ({hilos} hilos)");
    Ok((ocr, "CPU"))
}

/// Comprueba que las bibliotecas y los modelos de `carpeta` cargan en este equipo (sin tarjeta gráfica).
pub fn comprobar(carpeta: &Path) -> Result<(), String> {
    MotorOcr::inicializar(carpeta, true).map(|_| ())
}

/// Aparta la salida estándar para los resultados y manda a stderr lo que impriman las bibliotecas: el complemento
/// de tarjeta gráfica escribe avisos en stdout y se mezclaban con los marcos.
fn abrir_canal_resultados() -> io::Result<std::fs::File> {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd;
        let canal = io::stdout().as_fd().try_clone_to_owned()?;
        if unsafe { libc::dup2(libc::STDERR_FILENO, libc::STDOUT_FILENO) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(canal.into())
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsHandle;
        use windows_sys::Win32::System::Console::{
            GetStdHandle, SetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
        };
        let canal = io::stdout().as_handle().try_clone_to_owned()?;
        let redirigir = || {
            if unsafe { SetStdHandle(STD_OUTPUT_HANDLE, GetStdHandle(STD_ERROR_HANDLE)) } == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        };
        redirigir()?;
        // Las bibliotecas imprimen con el C de Windows, que guarda su propia copia de stdout si ya estaba cargado.
        type Dup2 = unsafe extern "C" fn(i32, i32) -> i32;
        match unsafe { libloading::Library::new("ucrtbase.dll") } {
            Ok(crt) => {
                match unsafe { crt.get::<Dup2>(b"_dup2\0") } {
                    Ok(dup2) => {
                        if unsafe { dup2(2, 1) } != 0 {
                            eprintln!("ocr-trabajador: el C de Windows no aceptó cambiar su salida");
                        }
                    }
                    Err(e) => eprintln!("ocr-trabajador: no se encontró _dup2: {e}"),
                }
                std::mem::forget(crt);
            }
            Err(e) => eprintln!("ocr-trabajador: no se pudo abrir ucrtbase.dll: {e}"),
        }
        redirigir()?;
        Ok(canal.into())
    }
}

/// Punto de entrada del subproceso `docu_ffacd --ocr-trabajador`.
/// Atiende peticiones sucesivas hasta que se cierra `stdin`.
pub fn ejecutar() -> i32 {
    std::panic::set_hook(Box::new(|info| {
        eprintln!("ocr-trabajador: error inesperado: {info}");
    }));

    let carpeta = match estado() {
        EstadoComponente::Instalado { carpeta } => carpeta,
        EstadoComponente::FaltaInstalar => {
            eprintln!("ocr-trabajador: el lector OCR no está instalado");
            return 2;
        }
        EstadoComponente::NoDisponible => {
            eprintln!("ocr-trabajador: el lector OCR no está disponible en este sistema");
            return 3;
        }
    };

    let canal = match abrir_canal_resultados() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ocr-trabajador: no se pudo preparar el canal de resultados: {e}");
            return 1;
        }
    };
    let stdin = io::stdin();
    let mut entrada = io::BufReader::new(stdin.lock());
    let mut salida = io::BufWriter::new(canal);
    let mut motor: Option<MotorOcr> = None;

    loop {
        let peticion: PeticionOcr = match leer_json(&mut entrada) {
            Ok(Some(p)) => p,
            Ok(None) => return 0,
            Err(e) => {
                eprintln!("ocr-trabajador: error leyendo petición: {e}");
                return 1;
            }
        };

        let pdf_bytes = match leer_marco(&mut entrada) {
            Ok(Some(b)) => b,
            Ok(None) => {
                eprintln!("ocr-trabajador: stdin cerrado antes de recibir el PDF");
                return 1;
            }
            Err(e) => {
                eprintln!("ocr-trabajador: error leyendo bytes del PDF: {e}");
                return 1;
            }
        };

        let resultado = procesar_peticion(&carpeta, &mut motor, &peticion, &pdf_bytes, &mut salida);
        let procesador = motor
            .as_ref()
            .map(|m| m.procesador.to_string())
            .unwrap_or_default();

        let respuesta_final = match resultado {
            Ok(()) => RespuestaTrabajador::Fin {
                procesador,
                error: None,
            },
            Err(msg) => {
                eprintln!("ocr-trabajador: error procesando petición: {msg}");
                RespuestaTrabajador::Fin {
                    procesador,
                    error: Some(msg),
                }
            }
        };

        if let Err(e) = escribir_json(&mut salida, &respuesta_final) {
            eprintln!("ocr-trabajador: error escribiendo respuesta final: {e}");
            return 1;
        }
    }
}

fn procesar_peticion<W: io::Write>(
    carpeta: &Path,
    motor_opt: &mut Option<MotorOcr>,
    peticion: &PeticionOcr,
    pdf_bytes: &[u8],
    salida: &mut W,
) -> Result<(), String> {
    if motor_opt.is_none() {
        *motor_opt = Some(MotorOcr::inicializar(carpeta, peticion.forzar_cpu)?);
    }
    let motor = motor_opt
        .as_mut()
        .ok_or_else(|| "El motor OCR no quedó inicializado.".to_string())?;
    if peticion.forzar_cpu {
        motor.asegurar_cpu()?;
    }

    let doc = Document::from_copied_bytes(pdf_bytes, "application/pdf")
        .map_err(|e| format!("MuPDF no pudo abrir el PDF: {e}"))?;
    let total_paginas = doc
        .page_count()
        .map_err(|e| format!("No se pudo leer el número de páginas: {e}"))?
        as usize;

    for &indice in &peticion.paginas {
        if indice >= total_paginas {
            return Err(format!(
                "Índice de página fuera de rango: {indice} (total {total_paginas})."
            ));
        }
        let pagina = doc
            .load_page(indice as i32)
            .map_err(|e| format!("No se pudo cargar la página {}: {e}", indice + 1))?;
        let (imagen, ancho_pt, alto_pt) = renderizar_pagina_rgb(&pagina)?;
        let pagina_ocr = leer_pagina_con_orientacion(&mut motor.ocr, indice, &imagen, ancho_pt, alto_pt)?;
        escribir_json(salida, &RespuestaTrabajador::Pagina(pagina_ocr))
            .map_err(|e| format!("No se pudo enviar la página {} al proceso principal: {e}", indice + 1))?;
    }

    Ok(())
}

/// Convierte una página PDF a imagen RGB a 300 ppp con tope de 4500 px por lado.
/// `page.bounds()` y `page.to_pixmap()` en MuPDF aplican `/Rotate` automáticamente.
fn renderizar_pagina_rgb(pagina: &mupdf::Page) -> Result<(RgbImage, f32, f32), String> {
    let bounds = pagina
        .bounds()
        .map_err(|e| format!("No se pudieron leer las dimensiones de la página: {e}"))?;
    let ancho_pt = (bounds.x1 - bounds.x0).abs();
    let alto_pt = (bounds.y1 - bounds.y0).abs();
    if !ancho_pt.is_finite() || !alto_pt.is_finite() || ancho_pt <= 0.0 || alto_pt <= 0.0 {
        return Err("La página PDF tiene dimensiones inválidas.".to_string());
    }

    let mut escala = PPP_RENDER / 72.0;
    let lado_max_pt = ancho_pt.max(alto_pt);
    if lado_max_pt * escala > MAX_LADO_PX {
        // Pequeño margen para que el redondeo entero de MuPDF no supere los 4500 px.
        escala = (MAX_LADO_PX - 1.0) / lado_max_pt;
    }

    let ctm = Matrix::new_scale(escala, escala);
    let pix = pagina
        .to_pixmap(&ctm, &Colorspace::device_rgb(), false, true)
        .map_err(|e| format!("No se pudo renderizar la página PDF: {e}"))?;

    let w = pix.width() as usize;
    let h = pix.height() as usize;
    let n = pix.n() as usize;
    let stride = pix.stride().max(0) as usize;
    if w == 0 || h == 0 || stride == 0 {
        return Err("La imagen renderizada de la página quedó vacía.".to_string());
    }

    let src = pix.samples();
    let mut rgb = Vec::with_capacity(w.saturating_mul(h).saturating_mul(3));
    for y in 0..h {
        let inicio = y.saturating_mul(stride);
        if inicio >= src.len() {
            return Err("Los datos renderizados de la página están incompletos.".to_string());
        }
        let fila = &src[inicio..];
        for x in 0..w {
            let p = x.saturating_mul(n);
            match n {
                3 if p + 3 <= fila.len() => rgb.extend_from_slice(&fila[p..p + 3]),
                4 if p + 4 <= fila.len() => rgb.extend_from_slice(&fila[p..p + 3]),
                1 if p < fila.len() => {
                    let g = fila[p];
                    rgb.extend_from_slice(&[g, g, g]);
                }
                _ => {
                    return Err(format!(
                        "Formato de color inesperado al renderizar la página ({n} canales)."
                    ));
                }
            }
        }
    }

    let mut imagen = RgbImage::from_raw(w as u32, h as u32, rgb)
        .ok_or_else(|| "No se pudo construir la imagen RGB de la página.".to_string())?;

    // Resguardo final por si algún PDF extremo excede el límite tras redondeo.
    if imagen.width() > MAX_LADO_PX as u32 || imagen.height() > MAX_LADO_PX as u32 {
        let factor = (MAX_LADO_PX / imagen.width().max(imagen.height()) as f32).min(1.0);
        let nw = ((imagen.width() as f32 * factor).floor() as u32).clamp(1, MAX_LADO_PX as u32);
        let nh = ((imagen.height() as f32 * factor).floor() as u32).clamp(1, MAX_LADO_PX as u32);
        imagen = image::imageops::resize(&imagen, nw, nh, image::imageops::FilterType::Triangle);
    }

    Ok((imagen, ancho_pt, alto_pt))
}

fn leer_pagina_con_orientacion(
    ocr: &mut RapidOcr,
    indice: usize,
    imagen: &RgbImage,
    ancho_pt: f32,
    alto_pt: f32,
) -> Result<PaginaOcr, String> {
    let inicial = ocr
        .run_image(imagen)
        .map_err(|e| format!("Falló el OCR en la página {}: {e}", indice + 1))?;

    let mut mejor_grados = 0u16;
    let mut mejor_dim = (imagen.width(), imagen.height());
    let mut mejor_puntaje = puntaje_orientacion(&inicial.lines);
    let mut mejores_lineas = inicial.lines;

    for &grados in giros_por_probar(&mejores_lineas) {
        let rotada = match grados {
            90 => image::imageops::rotate90(imagen),
            180 => image::imageops::rotate180(imagen),
            _ => image::imageops::rotate270(imagen),
        };
        let salida = ocr
            .run_image(&rotada)
            .map_err(|e| format!("Falló el OCR en la página {} ({grados}°): {e}", indice + 1))?;
        let puntaje = puntaje_orientacion(&salida.lines);
        if puntaje > mejor_puntaje {
            mejor_puntaje = puntaje;
            mejor_grados = grados;
            mejor_dim = (rotada.width(), rotada.height());
            mejores_lineas = salida.lines;
        }
        // Una hoja ya derecha y legible no necesita más intentos.
        if giros_por_probar(&mejores_lineas).is_empty() {
            break;
        }
    }

    let (salida_ancho_pt, salida_alto_pt) = if mejor_grados == 90 || mejor_grados == 270 {
        (alto_pt, ancho_pt)
    } else {
        (ancho_pt, alto_pt)
    };
    let sx = salida_ancho_pt / mejor_dim.0.max(1) as f32;
    let sy = salida_alto_pt / mejor_dim.1.max(1) as f32;

    let letras = convertir_lineas_a_letras(&mejores_lineas, sx, sy);
    Ok(PaginaOcr {
        indice,
        ancho_pt: salida_ancho_pt,
        alto_pt: salida_alto_pt,
        letras,
    })
}

fn caja_es_vertical(quad: &Quad) -> bool {
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for p in &quad.points {
        if p[0] < min_x {
            min_x = p[0];
        }
        if p[0] > max_x {
            max_x = p[0];
        }
        if p[1] < min_y {
            min_y = p[1];
        }
        if p[1] > max_y {
            max_y = p[1];
        }
    }
    (max_y - min_y) > (max_x - min_x)
}

/// Confianza media ponderada por el número de letras de cada línea.
fn confianza_ponderada(lineas: &[OcrLine]) -> f32 {
    let (mut suma, mut letras) = (0.0f32, 0.0f32);
    for l in lineas {
        let n = l.text.chars().count() as f32;
        suma += l.score * n;
        letras += n;
    }
    if letras > 0.0 { suma / letras } else { 0.0 }
}

/// Giros que vale la pena probar: acostada si la mayoría de las cajas son verticales, de cabeza si
/// son horizontales pero se leen mal, y ninguno si la hoja ya está derecha.
fn giros_por_probar(lineas: &[OcrLine]) -> &'static [u16] {
    if lineas.is_empty() {
        return &[180, 90, 270];
    }
    let verticales = lineas.iter().filter(|l| caja_es_vertical(&l.bbox)).count();
    if verticales * 2 > lineas.len() {
        &[270, 90]
    } else if confianza_ponderada(lineas) < UMBRAL_CONFIANZA_ROTACION {
        &[180]
    } else {
        &[]
    }
}

fn puntaje_orientacion(lineas: &[OcrLine]) -> f32 {
    if lineas.is_empty() {
        return 0.0;
    }
    let verticales = lineas.iter().filter(|l| caja_es_vertical(&l.bbox)).count();
    let frac_horizontales = (lineas.len() - verticales) as f32 / lineas.len() as f32;
    let suma_conf_por_char: f32 = lineas
        .iter()
        .map(|l| l.score.max(0.0) * l.text.chars().count() as f32)
        .sum();
    suma_conf_por_char * (0.1 + 0.9 * frac_horizontales)
}

fn distancia(a: [f32; 2], b: [f32; 2]) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn convertir_lineas_a_letras(lineas: &[OcrLine], sx: f32, sy: f32) -> Vec<LetraOcr> {
    let mut salida = Vec::new();
    for (caja, linea) in lineas.iter().enumerate() {
        if let Some(alineacion) = linea.text_alignment.as_ref() {
            for token in &alineacion.tokens {
                let Some(texto) = linea.text.get(token.text_range.clone()) else {
                    continue;
                };
                if texto.is_empty() {
                    continue;
                }
                let p2 = token.bbox.points[2];
                let p3 = token.bbox.points[3];
                let xa = p3[0] * sx;
                let xb = p2[0] * sx;
                let (x0, x1) = if xa <= xb { (xa, xb) } else { (xb, xa) };
                let linea_base = ((p3[1] + p2[1]) * 0.5) * sy;
                salida.push(LetraOcr {
                    texto: texto.to_string(),
                    x0,
                    x1,
                    linea_base,
                    confianza: token.score,
                    caja,
                    alto: distancia(token.bbox.points[0], p3) * sy,
                });
            }
            continue;
        }

        // Respaldo si el modelo no devolvió alineación por token.
        let total = linea.text.chars().count();
        if total == 0 {
            continue;
        }
        let p2 = linea.bbox.points[2];
        let p3 = linea.bbox.points[3];
        let dx = (p2[0] - p3[0]) * sx;
        let dy = (p2[1] - p3[1]) * sy;
        let base_x = p3[0] * sx;
        let base_y = p3[1] * sy;
        for (i, ch) in linea.text.chars().enumerate() {
            let t0 = i as f32 / total as f32;
            let t1 = (i + 1) as f32 / total as f32;
            let xa = base_x + dx * t0;
            let xb = base_x + dx * t1;
            let (x0, x1) = if xa <= xb { (xa, xb) } else { (xb, xa) };
            let tm = (t0 + t1) * 0.5;
            salida.push(LetraOcr {
                texto: ch.to_string(),
                x0,
                x1,
                linea_base: base_y + dy * tm,
                confianza: linea.score,
                caja,
                alto: distancia(linea.bbox.points[0], p3) * sy,
            });
        }
    }
    salida
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocr::protocolo::escribir_marco;

    const VARIABLE: &str = "OCR_PRUEBA_CANAL";

    /// Imprime con el C del sistema, como lo hacen las bibliotecas del lector.
    fn imprimir_desde_c(texto: &std::ffi::CStr) {
        #[cfg(unix)]
        unsafe {
            libc::puts(texto.as_ptr());
            libc::fflush(std::ptr::null_mut());
        }
        #[cfg(windows)]
        unsafe {
            let crt = libloading::Library::new("ucrtbase.dll").unwrap();
            let puts = crt
                .get::<unsafe extern "C" fn(*const std::ffi::c_char) -> i32>(b"puts\0")
                .unwrap();
            let fflush = crt
                .get::<unsafe extern "C" fn(*mut std::ffi::c_void) -> i32>(b"fflush\0")
                .unwrap();
            puts(texto.as_ptr());
            fflush(std::ptr::null_mut());
        }
    }

    /// Proceso hijo de la prueba siguiente; por sí sola no hace nada.
    #[test]
    fn canal_hijo() {
        if std::env::var_os(VARIABLE).is_none() {
            return;
        }
        // La biblioteca ya estaba en uso antes de separar la salida.
        imprimir_desde_c(c"antes");
        let mut canal = abrir_canal_resultados().unwrap();
        imprimir_desde_c(c"Info: aviso de la biblioteca");
        println!("aviso de Rust");
        escribir_marco(&mut canal, b"resultado").unwrap();
        imprimir_desde_c(c"Info: aviso posterior");
        std::process::exit(0);
    }

    #[test]
    fn los_avisos_de_las_bibliotecas_no_ensucian_los_resultados() {
        let salida = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "ocr::trabajador::tests::canal_hijo", "--nocapture", "--test-threads=1"])
            .env(VARIABLE, "1")
            .output()
            .unwrap();
        let mut marco = Vec::new();
        escribir_marco(&mut marco, b"resultado").unwrap();
        let recibido = String::from_utf8_lossy(&salida.stdout).into_owned();
        let errores = String::from_utf8_lossy(&salida.stderr).into_owned();
        assert!(salida.stdout.ends_with(&marco), "stdout: {recibido:?}\nstderr: {errores:?}");
        assert!(recibido.contains("antes"), "stdout: {recibido:?}");
        assert!(!recibido.contains("aviso"), "stdout: {recibido:?}");
        for aviso in ["aviso de la biblioteca", "aviso de Rust", "aviso posterior"] {
            assert!(errores.contains(aviso), "falta «{aviso}» en stderr: {errores:?}");
        }
    }
}
