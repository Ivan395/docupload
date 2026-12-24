//! Membrete opcional del cliente (imagen de encabezado para los escritos Word).
//!
//! Clave en bóveda y servidor: `MEMBRETES/<uuid del cliente>/<AAAAMMDDhhmmss UTC>_<12 hex sha256>.png`.
//! Se identifica al cliente por su UUID para que renombrarlo no obligue a mover archivos.
//! Cuando hay varios objetos activos para un mismo cliente, el vigente es el de clave mayor.

use std::io::Cursor;

use chrono::{DateTime, Utc};
use docu_local::boveda::{llave_papelera, Boveda, CATEGORIA_MEMBRETES};
use docu_local::remoto::AlmacenObjetos;
use image::codecs::png::PngEncoder;
use image::imageops::{crop_imm, resize, FilterType};
use image::{DynamicImage, ExtendedColorType, ImageDecoder, ImageEncoder, ImageFormat, ImageReader, Limits, RgbaImage};
use mupdf::{Colorspace, Document, Matrix};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::db::local::GenericClient;
use crate::rustfs::{a_papelera, almacen_remoto, con_boveda, guardar_objeto, leer_objeto, listar_objetos};

/// Tamaño máximo aceptado del archivo de entrada (5 MB).
pub const MAX_BYTES_ENTRADA: usize = 5 * 1024 * 1024;
/// Límite de decodificación por lado para PNG/JPG.
const MAX_LADO_DECODIFICACION: u32 = 12_000;
/// Límite de memoria de decodificación para PNG/JPG (256 MB).
const MAX_MEMORIA_DECODIFICACION: u64 = 256 * 1024 * 1024;
/// Tope por lado al renderizar PDF a 300 dpi.
const MAX_LADO_PDF: f32 = 6_000.0;
/// Medidas máximas de salida tras reducir (sin agrandar).
const MAX_ANCHO_SALIDA: u32 = 1_950;
const MAX_ALTO_SALIDA: u32 = 1_000;
/// Umbral para considerar un píxel como blanco o transparente al recortar.
const UMBRAL_BLANCO: u8 = 245;
const UMBRAL_ALFA: u8 = 10;
/// Margen en píxeles que se deja alrededor del contenido recortado.
const MARGEN_RECORTE: u32 = 4;

/// Caja máxima del membrete en el encabezado de Word (EMU).
pub const ANCHO_MAX_EMU: i64 = 5_943_600;
pub const ALTO_MAX_EMU: i64 = 1_170_000;
const EMU_POR_PULGADA: f64 = 914_400.0;
const EMU_POR_PX_96: f64 = EMU_POR_PULGADA / 96.0;
const DPI_MIN_AVISO: f64 = 120.0;

pub const AVISO_IMAGEN_CHICA: &str = "La imagen es chica y puede salir borrosa al imprimir.";
pub const AVISO_HOJA_COMPLETA: &str = "La imagen parece una hoja completa; conviene recortar solo el encabezado.";

/// Imagen de membrete ya normalizada en PNG RGBA, lista para guardarse o incrustarse en Word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MembreteListo {
    pub png: Vec<u8>,
    pub ancho: u32,
    pub alto: u32,
    pub avisos: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TipoEntrada {
    Png,
    Jpeg,
    Pdf,
}

fn detectar_tipo(bytes: &[u8]) -> Option<TipoEntrada> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some(TipoEntrada::Png)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(TipoEntrada::Jpeg)
    } else if bytes.starts_with(b"%PDF") {
        Some(TipoEntrada::Pdf)
    } else {
        None
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    let dig = h.finalize();
    let mut out = String::with_capacity(64);
    for b in dig {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn prefijo_cliente(id_cliente: Uuid) -> String {
    format!("MEMBRETES/{id_cliente}/")
}

/// Construye la clave canónica de un membrete: `MEMBRETES/<uuid>/<AAAAMMDDhhmmss UTC>_<12 hex sha256>.png`.
pub fn clave_membrete(id_cliente: Uuid, momento: DateTime<Utc>, png: &[u8]) -> String {
    let hash = sha256_hex(png);
    format!("MEMBRETES/{}/{}_{}.png", id_cliente, momento.format("%Y%m%d%H%M%S"), &hash[..12])
}

fn hash12_de_clave(clave: &str) -> Option<&str> {
    let nombre = clave.rsplit('/').next()?;
    let base = nombre.strip_suffix(".png")?;
    let (_, sufijo) = base.rsplit_once('_')?;
    (sufijo.len() == 12 && sufijo.bytes().all(|b| b.is_ascii_hexdigit())).then_some(sufijo)
}

fn decodificar_imagen(bytes: &[u8], formato: ImageFormat) -> Result<RgbaImage, String> {
    let mut limites = Limits::default();
    limites.max_image_width = Some(MAX_LADO_DECODIFICACION);
    limites.max_image_height = Some(MAX_LADO_DECODIFICACION);
    limites.max_alloc = Some(MAX_MEMORIA_DECODIFICACION);

    let mut lector = ImageReader::new(Cursor::new(bytes));
    lector.set_format(formato);
    lector.limits(limites);

    let mut decodificador = lector
        .into_decoder()
        .map_err(|e| format!("No se pudo leer la imagen: {e}"))?;
    let orientacion = decodificador
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decodificador)
        .map_err(|e| format!("No se pudo decodificar la imagen (¿dañada o demasiado grande?): {e}"))?;
    img.apply_orientation(orientacion);
    Ok(img.to_rgba8())
}

fn renderizar_pdf(bytes: &[u8]) -> Result<RgbaImage, String> {
    let doc = Document::from_copied_bytes(bytes, "application/pdf")
        .map_err(|_| "No se pudo abrir el PDF. Verifica que no esté dañado.".to_string())?;
    if doc.needs_password().unwrap_or(false) {
        return Err("El PDF está protegido con contraseña. Quítala o usa una imagen PNG o JPG.".to_string());
    }
    let paginas = doc
        .page_count()
        .map_err(|_| "No se pudo leer el contenido del PDF. Verifica que no esté dañado.".to_string())?;
    if paginas < 1 {
        return Err("El PDF no contiene páginas.".to_string());
    }
    let pagina = doc
        .load_page(0)
        .map_err(|_| "No se pudo cargar la primera página del PDF. Verifica que no esté dañado.".to_string())?;
    let bounds = pagina
        .bounds()
        .map_err(|_| "No se pudieron leer las dimensiones del PDF.".to_string())?;
    let ancho_pt = (bounds.x1 - bounds.x0).abs();
    let alto_pt = (bounds.y1 - bounds.y0).abs();
    if !ancho_pt.is_finite() || !alto_pt.is_finite() || ancho_pt <= 0.0 || alto_pt <= 0.0 {
        return Err("El PDF tiene dimensiones inválidas.".to_string());
    }

    let mut escala = 300.0_f32 / 72.0_f32;
    let lado_max_pt = ancho_pt.max(alto_pt);
    if lado_max_pt * escala > MAX_LADO_PDF {
        escala = MAX_LADO_PDF / lado_max_pt;
    }

    let ctm = Matrix::new_scale(escala, escala);
    let pix = pagina
        .to_pixmap(&ctm, &Colorspace::device_rgb(), false, true)
        .map_err(|_| "No se pudo renderizar la primera página del PDF.".to_string())?;

    let w = pix.width();
    let h = pix.height();
    let n = pix.n() as usize;
    let stride = pix.stride().max(0) as usize;
    if w == 0 || h == 0 || stride == 0 {
        return Err("La página del PDF salió vacía.".to_string());
    }
    let w_u = w as usize;
    let h_u = h as usize;
    let src = pix.samples();
    let mut rgba = Vec::with_capacity(w_u * h_u * 4);

    for y in 0..h_u {
        let inicio = y.saturating_mul(stride);
        if inicio >= src.len() {
            return Err("Los datos renderizados del PDF están incompletos.".to_string());
        }
        let fila = &src[inicio..];
        for x in 0..w_u {
            let p = x.saturating_mul(n);
            match n {
                4 if p + 4 <= fila.len() => rgba.extend_from_slice(&fila[p..p + 4]),
                3 if p + 3 <= fila.len() => {
                    rgba.extend_from_slice(&[fila[p], fila[p + 1], fila[p + 2], 255]);
                }
                1 if p < fila.len() => {
                    let g = fila[p];
                    rgba.extend_from_slice(&[g, g, g, 255]);
                }
                _ => return Err("Formato de color inesperado al convertir el PDF.".to_string()),
            }
        }
    }

    RgbaImage::from_raw(w as u32, h as u32, rgba)
        .ok_or_else(|| "No se pudo construir la imagen del PDF.".to_string())
}

fn es_fondo(r: u8, g: u8, b: u8, a: u8) -> bool {
    a <= UMBRAL_ALFA || (r >= UMBRAL_BLANCO && g >= UMBRAL_BLANCO && b >= UMBRAL_BLANCO)
}

fn recortar_bordes(img: &RgbaImage) -> Result<RgbaImage, String> {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Err("La imagen está vacía.".to_string());
    }

    let mut min_x = w;
    let mut min_y = h;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut hay_contenido = false;

    for (x, y, px) in img.enumerate_pixels() {
        if !es_fondo(px[0], px[1], px[2], px[3]) {
            hay_contenido = true;
            if x < min_x {
                min_x = x;
            }
            if y < min_y {
                min_y = y;
            }
            if x > max_x {
                max_x = x;
            }
            if y > max_y {
                max_y = y;
            }
        }
    }

    if !hay_contenido {
        return Err("La imagen está en blanco o transparente; elige un membrete visible.".to_string());
    }

    let x0 = min_x.saturating_sub(MARGEN_RECORTE);
    let y0 = min_y.saturating_sub(MARGEN_RECORTE);
    let x1 = max_x.saturating_add(MARGEN_RECORTE).min(w - 1);
    let y1 = max_y.saturating_add(MARGEN_RECORTE).min(h - 1);

    Ok(crop_imm(img, x0, y0, x1 - x0 + 1, y1 - y0 + 1).to_image())
}

fn reducir_si_excede(img: RgbaImage) -> RgbaImage {
    let (w, h) = img.dimensions();
    if w <= MAX_ANCHO_SALIDA && h <= MAX_ALTO_SALIDA {
        return img;
    }
    let fx = MAX_ANCHO_SALIDA as f64 / w as f64;
    let fy = MAX_ALTO_SALIDA as f64 / h as f64;
    let factor = fx.min(fy);
    let nuevo_w = ((w as f64 * factor).round() as u32).clamp(1, MAX_ANCHO_SALIDA);
    let nuevo_h = ((h as f64 * factor).round() as u32).clamp(1, MAX_ALTO_SALIDA);
    resize(&img, nuevo_w, nuevo_h, FilterType::Lanczos3)
}

/// Calcula el tamaño en EMU para Word sin deformar, dentro de 5 943 600 × 1 170 000 EMU
/// y sin agrandar por encima de 96 dpi.
pub fn medidas_emu(ancho: u32, alto: u32) -> (i64, i64) {
    if ancho == 0 || alto == 0 {
        return (0, 0);
    }
    let nat_w = ancho as f64 * EMU_POR_PX_96;
    let nat_h = alto as f64 * EMU_POR_PX_96;
    let escala = 1.0_f64
        .min(ANCHO_MAX_EMU as f64 / nat_w)
        .min(ALTO_MAX_EMU as f64 / nat_h);
    let cx = ((nat_w * escala).round() as i64).clamp(1, ANCHO_MAX_EMU);
    let cy = ((nat_h * escala).round() as i64).clamp(1, ALTO_MAX_EMU);
    (cx, cy)
}

fn calcular_avisos(ancho: u32, alto: u32) -> Vec<String> {
    let mut avisos = Vec::new();
    let (cx, cy) = medidas_emu(ancho, alto);
    if cx > 0 && cy > 0 {
        let dpi_x = ancho as f64 / (cx as f64 / EMU_POR_PULGADA);
        let dpi_y = alto as f64 / (cy as f64 / EMU_POR_PULGADA);
        if dpi_x < DPI_MIN_AVISO - 0.01 || dpi_y < DPI_MIN_AVISO - 0.01 {
            avisos.push(AVISO_IMAGEN_CHICA.to_string());
        }
    }
    if (alto as u64) * 10 > (ancho as u64) * 6 {
        avisos.push(AVISO_HOJA_COMPLETA.to_string());
    }
    avisos
}

/// Valida, decodifica (PNG, JPG con EXIF o primera página de PDF), recorta bordes en blanco
/// o transparentes, reduce si excede 1950 × 1000 px y devuelve un PNG RGBA con avisos opcionales.
pub fn preparar(bytes: &[u8]) -> Result<MembreteListo, String> {
    if bytes.len() > MAX_BYTES_ENTRADA {
        let mb = bytes.len() as f64 / (1024.0 * 1024.0);
        return Err(format!("El archivo pesa {mb:.1} MB y el máximo permitido es 5 MB."));
    }
    let tipo = detectar_tipo(bytes).ok_or_else(|| "Usa una imagen PNG o JPG, o un PDF.".to_string())?;
    let cruda = match tipo {
        TipoEntrada::Png => decodificar_imagen(bytes, ImageFormat::Png)?,
        TipoEntrada::Jpeg => decodificar_imagen(bytes, ImageFormat::Jpeg)?,
        TipoEntrada::Pdf => renderizar_pdf(bytes)?,
    };

    let recortada = recortar_bordes(&cruda)?;
    let (ancho_rec, alto_rec) = recortada.dimensions();
    let final_img = reducir_si_excede(recortada);
    let (ancho, alto) = final_img.dimensions();

    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(final_img.as_raw(), ancho, alto, ExtendedColorType::Rgba8)
        .map_err(|e| format!("No se pudo codificar el membrete como PNG: {e}"))?;

    // Los avisos evalúan la proporción tras el recorte y la resolución al imprimirse.
    let mut avisos = calcular_avisos(ancho, alto);
    if (alto_rec as u64) * 10 > (ancho_rec as u64) * 6
        && !avisos.iter().any(|a| a == AVISO_HOJA_COMPLETA)
    {
        avisos.push(AVISO_HOJA_COMPLETA.to_string());
    }

    Ok(MembreteListo { png, ancho, alto, avisos })
}

fn dimensiones_png(png: &[u8]) -> Result<(u32, u32), String> {
    let mut lector = ImageReader::new(Cursor::new(png));
    lector.set_format(ImageFormat::Png);
    lector
        .into_dimensions()
        .map_err(|e| format!("El membrete guardado no es un PNG válido: {e}"))
}

/// Guarda un membrete PNG en la bóveda y manda los anteriores del mismo cliente a la papelera.
/// Si el contenido es idéntico al vigente (mismos 12 hex del sha256), no hace nada.
pub fn guardar_en<C: GenericClient>(
    c: &mut C,
    b: &Boveda,
    id_cliente: Uuid,
    png: &[u8],
) -> Result<String, String> {
    let existentes = listar_objetos(c, &prefijo_cliente(id_cliente))?;
    let nuevo_hash = sha256_hex(png);
    let nuevo_corto = &nuevo_hash[..12];

    if let Some(vigente) = existentes.iter().max_by(|a, b| a.key.cmp(&b.key)) {
        if hash12_de_clave(&vigente.key).is_some_and(|h| h.eq_ignore_ascii_case(nuevo_corto)) {
            return Ok(vigente.key.clone());
        }
    }

    let clave = clave_membrete(id_cliente, Utc::now(), png);
    guardar_objeto(c, b, &clave, CATEGORIA_MEMBRETES, "ACTIVO", png)?;

    for ant in existentes {
        if ant.key != clave {
            a_papelera(c, &ant.key, &llave_papelera(&ant.key))?;
        }
    }
    Ok(clave)
}

/// Lee el membrete vigente del cliente (el de clave mayor), o `None` si no tiene.
pub fn leer_en<C: GenericClient>(
    c: &mut C,
    b: &Boveda,
    id_cliente: Uuid,
    remoto: &dyn Fn() -> Result<Box<dyn AlmacenObjetos>, String>,
) -> Result<Option<MembreteListo>, String> {
    let existentes = listar_objetos(c, &prefijo_cliente(id_cliente))?;
    let Some(vigente) = existentes.into_iter().max_by(|a, b| a.key.cmp(&b.key)) else {
        return Ok(None);
    };
    let png = leer_objeto(c, b, &vigente.key, remoto)?;
    let (ancho, alto) = dimensiones_png(&png)?;
    Ok(Some(MembreteListo { png, ancho, alto, avisos: Vec::new() }))
}

/// Indica si el cliente tiene un membrete activo.
pub fn existe_en<C: GenericClient>(c: &mut C, id_cliente: Uuid) -> Result<bool, String> {
    Ok(!listar_objetos(c, &prefijo_cliente(id_cliente))?.is_empty())
}

/// Manda a la papelera todos los membretes activos del cliente. Devuelve cuántos se movieron.
pub fn quitar_en<C: GenericClient>(c: &mut C, id_cliente: Uuid) -> Result<usize, String> {
    let mut movidos = 0usize;
    for f in listar_objetos(c, &prefijo_cliente(id_cliente))? {
        if a_papelera(c, &f.key, &llave_papelera(&f.key))? {
            movidos += 1;
        }
    }
    Ok(movidos)
}

/// Guarda el membrete vigente del cliente y avisa al hilo de sincronización.
pub fn guardar(id_cliente: Uuid, png: &[u8]) -> Result<String, String> {
    let clave = con_boveda(|c, b| guardar_en(c, b, id_cliente, png))?;
    crate::sync_local::notificar_cambios_locales();
    Ok(clave)
}

/// Lee el membrete vigente del cliente desde la bóveda (o lo baja del servidor si falta).
pub fn leer(id_cliente: Uuid) -> Result<Option<MembreteListo>, String> {
    con_boveda(|c, b| leer_en(c, b, id_cliente, &almacen_remoto))
}

/// Indica si el cliente tiene membrete activo en la bóveda.
pub fn existe(id_cliente: Uuid) -> Result<bool, String> {
    con_boveda(|c, _b| existe_en(c, id_cliente))
}

/// Manda a la papelera el membrete del cliente y avisa al hilo de sincronización si había alguno.
pub fn quitar(id_cliente: Uuid) -> Result<usize, String> {
    let movidos = con_boveda(|c, _b| quitar_en(c, id_cliente))?;
    if movidos > 0 {
        crate::sync_local::notificar_cambios_locales();
    }
    Ok(movidos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::local::pruebas::conectar;
    use docu_local::crypto::Llave;
    use image::Rgba;

    fn boveda_temporal() -> (tempfile::TempDir, Boveda) {
        let dir = tempfile::tempdir().unwrap();
        let b = Boveda::new(dir.path().join("vault"), &Llave::aleatoria());
        (dir, b)
    }

    fn sin_remoto() -> Result<Box<dyn AlmacenObjetos>, String> {
        Err("sin servidor en la prueba".into())
    }

    fn png_desde_rgba(img: &RgbaImage) -> Vec<u8> {
        let mut out = Vec::new();
        PngEncoder::new(&mut out)
            .write_image(img.as_raw(), img.width(), img.height(), ExtendedColorType::Rgba8)
            .unwrap();
        out
    }

    fn imagen_encabezado(w: u32, h: u32, color: Rgba<u8>) -> Vec<u8> {
        let img = RgbaImage::from_pixel(w, h, color);
        png_desde_rgba(&img)
    }

    #[test]
    fn guardar_cambiar_identico_quitar_y_vigente_mayor() {
        let mut c = conectar();
        let (_d, b) = boveda_temporal();
        let id = Uuid::now_v7();

        assert!(!existe_en(&mut *c, id).unwrap());
        assert!(leer_en(&mut *c, &b, id, &sin_remoto).unwrap().is_none());

        let png1 = imagen_encabezado(400, 80, Rgba([20, 60, 120, 255]));
        let k1 = guardar_en(&mut *c, &b, id, &png1).unwrap();
        assert!(k1.starts_with(&format!("MEMBRETES/{id}/")));
        assert!(k1.ends_with(".png"));
        assert!(existe_en(&mut *c, id).unwrap());

        // Idéntico al vigente: no duplica ni reemplaza.
        let k1_rep = guardar_en(&mut *c, &b, id, &png1).unwrap();
        assert_eq!(k1_rep, k1);
        assert_eq!(listar_objetos(&mut *c, &prefijo_cliente(id)).unwrap().len(), 1);

        // Cambiar por uno nuevo manda el anterior a la papelera.
        let png2 = imagen_encabezado(600, 100, Rgba([180, 40, 40, 255]));
        let k2 = guardar_en(&mut *c, &b, id, &png2).unwrap();
        assert_ne!(k2, k1);
        let activos = listar_objetos(&mut *c, &prefijo_cliente(id)).unwrap();
        assert_eq!(activos.len(), 1);
        assert_eq!(activos[0].key, k2);
        let leido = leer_en(&mut *c, &b, id, &sin_remoto).unwrap().unwrap();
        assert_eq!(leido.png, png2);
        assert_eq!((leido.ancho, leido.alto), (600, 100));

        // Si existen dos activos simultáneamente, el vigente es el de clave mayor.
        let k_vieja = format!("MEMBRETES/{id}/20250101000000_aaaaaaaaaaaa.png");
        let k_nueva = format!("MEMBRETES/{id}/20261231235959_bbbbbbbbbbbb.png");
        guardar_objeto(&mut *c, &b, &k_vieja, CATEGORIA_MEMBRETES, "ACTIVO", png1.as_slice()).unwrap();
        guardar_objeto(&mut *c, &b, &k_nueva, CATEGORIA_MEMBRETES, "ACTIVO", png2.as_slice()).unwrap();
        let vig = leer_en(&mut *c, &b, id, &sin_remoto).unwrap().unwrap();
        assert_eq!(vig.png, png2);

        // Quitar manda todos los activos a la papelera.
        let movidos = quitar_en(&mut *c, id).unwrap();
        assert_eq!(movidos, 3);
        assert!(!existe_en(&mut *c, id).unwrap());
    }

    #[test]
    fn preparar_recorta_bordes_blancos_y_conserva_transparencia() {
        let mut img = RgbaImage::from_pixel(300, 160, Rgba([255, 255, 255, 255]));
        // Borde izquierdo transparente para verificar ambos umbrales.
        for y in 0..160 {
            for x in 0..40 {
                img.put_pixel(x, y, Rgba([0, 0, 0, 0]));
            }
        }
        // Franja de contenido visible de 100x40 con un píxel semitransparente.
        for y in 60..100 {
            for x in 100..200 {
                img.put_pixel(x, y, Rgba([15, 70, 140, 255]));
            }
        }
        img.put_pixel(100, 60, Rgba([15, 70, 140, 128]));

        let listo = preparar(&png_desde_rgba(&img)).unwrap();
        // 100 + 2*4 = 108, 40 + 2*4 = 48.
        assert_eq!((listo.ancho, listo.alto), (108, 48));
        assert!(listo.avisos.iter().any(|a| a == AVISO_IMAGEN_CHICA));

        let dec = ImageReader::new(Cursor::new(&listo.png))
            .with_guessed_format()
            .unwrap()
            .decode()
            .unwrap()
            .to_rgba8();
        assert_eq!(dec.get_pixel(4, 4)[3], 128);
    }

    #[test]
    fn preparar_reduce_sin_agrandar_y_avisa_hoja_completa() {
        // Imagen muy grande: se reduce para caber en 1950x1000.
        let grande = imagen_encabezado(3000, 400, Rgba([10, 20, 30, 255]));
        let r_grande = preparar(&grande).unwrap();
        assert!(r_grande.ancho <= 1950 && r_grande.alto <= 1000);
        assert_eq!(r_grande.ancho, 1950);
        assert_eq!(r_grande.alto, 260);
        assert!(r_grande.avisos.is_empty(), "no debía avisar: {:?}", r_grande.avisos);

        // Imagen alta (200x250): no se agranda; al encogerse al tope de 1 170 000 EMU queda a ~195 dpi,
        // así que solo avisa que parece una hoja completa.
        let alta = imagen_encabezado(200, 250, Rgba([40, 80, 120, 255]));
        let r_alta = preparar(&alta).unwrap();
        assert_eq!((r_alta.ancho, r_alta.alto), (200, 250));
        assert!(!r_alta.avisos.iter().any(|a| a == AVISO_IMAGEN_CHICA));
        assert!(r_alta.avisos.iter().any(|a| a == AVISO_HOJA_COMPLETA));

        // Imagen chica y alta (100x80): queda a 96 dpi (< 120) y alto > 0.6 * ancho -> ambos avisos.
        let chica_alta = imagen_encabezado(100, 80, Rgba([40, 80, 120, 255]));
        let r_chica = preparar(&chica_alta).unwrap();
        assert_eq!((r_chica.ancho, r_chica.alto), (100, 80));
        assert!(r_chica.avisos.iter().any(|a| a == AVISO_IMAGEN_CHICA));
        assert!(r_chica.avisos.iter().any(|a| a == AVISO_HOJA_COMPLETA));
    }

    #[test]
    fn preparar_rechaza_blanco_no_imagen_y_mas_de_5mb() {
        let blanco = imagen_encabezado(100, 50, Rgba([250, 252, 255, 255]));
        assert!(preparar(&blanco).unwrap_err().to_lowercase().contains("blanco"));

        let no_img = b"esto no es una imagen";
        assert_eq!(preparar(no_img).unwrap_err(), "Usa una imagen PNG o JPG, o un PDF.");

        let pdf_danado = b"%PDF-1.7 basura";
        assert!(preparar(pdf_danado).is_err());

        let enorme = vec![0u8; MAX_BYTES_ENTRADA + 1];
        assert!(preparar(&enorme).unwrap_err().contains("5 MB"));
    }

    #[test]
    fn medidas_emu_respeta_proporcion_tope_y_no_agranda() {
        let (cx, cy) = medidas_emu(1950, 300);
        assert_eq!(cx, ANCHO_MAX_EMU);
        assert_eq!(cy, 914_400);
        let ratio_orig = 1950.0 / 300.0;
        let ratio_emu = cx as f64 / cy as f64;
        assert!((ratio_orig - ratio_emu).abs() < 0.01);

        let (cx2, cy2) = medidas_emu(1000, 1000);
        assert_eq!(cy2, ALTO_MAX_EMU);
        assert_eq!(cx2, ALTO_MAX_EMU);

        // Chica: no se agranda por encima de 96 dpi.
        let (cx3, cy3) = medidas_emu(100, 50);
        assert_eq!(cx3, 952_500);
        assert_eq!(cy3, 476_250);
    }
}
