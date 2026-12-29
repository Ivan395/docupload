use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use mupdf::{Document, TextBlockContent, TextPageFlags};
use sha2::{Digest, Sha256};

use crate::cedulas::regex_expressions::OCRPatterns;
use crate::ocr::protocolo::{LetraOcr, PaginaOcr};
use crate::ocr::{AvanceOcr, ErrorOcr, LecturaOcr};

/// Máximo de documentos conservados en la memoria intermedia de extracción con OCR (solo RAM).
/// Alcanza para un lote de varios años de cédulas mensuales sin repetir el OCR.
const MAX_CACHE_EXTRACCION: usize = 128;
/// Umbral de caracteres visibles por debajo del cual una página con imagen grande se considera escaneada.
const UMBRAL_CARACTERES_ESCANEADA: usize = 20;

static CACHE_EXTRACCION: Mutex<VecDeque<([u8; 32], TextoExtraido)>> = Mutex::new(VecDeque::new());

/// Carácter posicionado para el armado de renglones alineados por columna.
#[derive(Debug, Clone, PartialEq)]
pub struct CharInfo {
    pub ch: char,
    pub ox: f32,
    pub oy: i32,
    pub cwidth: f32,
}

/// Resultado de `extraer_con_origen`, incluyendo metadatos de páginas escaneadas y OCR.
#[derive(Debug, Clone, PartialEq)]
pub struct TextoExtraido {
    pub texto: String,
    pub paginas_escaneadas: usize,
    pub paginas_ocr: usize,
    pub confianza_minima: Option<f32>,
    pub procesador: Option<String>,
    pub error_ocr: Option<String>,
    /// Error tipado del lector OCR (distingue falta de instalación, no disponible y cancelación).
    pub error_ocr_detalle: Option<ErrorOcr>,
    /// Letras y confianzas devueltas por el OCR por página (vacío para PDF digitales).
    pub paginas_letras: Vec<PaginaOcr>,
}

/// Arma renglones alineados por columnas a partir de caracteres posicionados.
pub fn armar_renglones(chars: Vec<CharInfo>) -> String {
    if chars.is_empty() {
        return String::new();
    }

    let mut left = f32::MAX;
    let mut right = 0.0f32;
    for c in &chars {
        if c.ch != ' ' && c.ox < left {
            left = c.ox;
        }
        let x_fin = c.ox + c.cwidth;
        if x_fin > right {
            right = x_fin;
        }
    }

    // 1. Group rows by baseline coordinate Y (tolerance of 2px)
    let mut raw_rows: Vec<i32> = chars.iter().map(|c| c.oy).collect();
    raw_rows.sort_unstable();
    raw_rows.dedup();

    let mut curated_rows: Vec<i32> = Vec::new();
    for &r in &raw_rows {
        if curated_rows.is_empty() || (r - curated_rows.last().copied().unwrap_or(0)) > 2 {
            curated_rows.push(r);
        }
    }

    let find_row = |oy: i32| -> i32 {
        let mut best_row = curated_rows[0];
        let mut min_diff = (oy - best_row).abs();
        for &r in &curated_rows[1..] {
            let diff = (oy - r).abs();
            if diff < min_diff {
                min_diff = diff;
                best_row = r;
            }
        }
        best_row
    };

    let mut lines_map: BTreeMap<i32, Vec<CharInfo>> = BTreeMap::new();
    for c in chars {
        let target_y = find_row(c.oy);
        lines_map.entry(target_y).or_default().push(c);
    }

    // 2. Compute slot resolution (median character width)
    let mut slot = (right - left).max(1.0);
    let mut line_slots: Vec<f32> = Vec::new();
    for lchars in lines_map.values() {
        if lchars.len() >= 2 {
            let mut widths: Vec<f32> = lchars.iter().map(|c| c.cwidth).collect();
            widths.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let median = widths[widths.len() / 2];
            if median > 0.0 && median < slot {
                slot = median;
            }
            line_slots.push(widths[0]);
        }
    }

    let min_slot = if line_slots.is_empty() {
        1.0
    } else {
        line_slots
            .iter()
            .copied()
            .fold(f32::INFINITY, f32::min)
            .max(0.5)
    };

    // 3. Assemble text lines with aligned spaces
    let mut output = String::new();
    for (_y, mut lchars) in lines_map {
        lchars.sort_by(|a, b| a.ox.partial_cmp(&b.ox).unwrap_or(std::cmp::Ordering::Equal));

        let mut line_text = String::new();
        let mut old_char = '\0';
        let mut old_x1 = 0.0f32;
        let mut old_ox = 0.0f32;

        for c in lchars {
            let ch = c.ch;
            let rel_ox = (c.ox - left).max(0.0);
            let x1 = rel_ox + c.cwidth;

            // Eliminate overprint
            if old_char == ch && (rel_ox - old_ox) <= c.cwidth * 0.2 {
                continue;
            }

            // Omit redundant spaces overlapping
            if ch == ' ' && (old_x1 - rel_ox) / c.cwidth > 0.8 {
                continue;
            }

            old_char = ch;

            // Character adjacent to previous?
            if rel_ox < old_x1 + min_slot {
                line_text.push(ch);
                old_x1 = x1;
                old_ox = rel_ox;
                continue;
            }

            if ch == ' ' {
                continue;
            }

            let delta = (rel_ox / slot) as i32 - line_text.chars().count() as i32;
            if rel_ox > old_x1 && delta > 1 {
                for _ in 0..delta {
                    line_text.push(' ');
                }
            }

            line_text.push(ch);
            old_x1 = x1;
            old_ox = rel_ox;
        }

        output.push_str(line_text.trim_end());
        output.push('\n');
    }

    output
}

/// Natively extracts text from a PDF page simulating the PyMuPDF layout engine
/// to maintain tabular column alignments without needing an external Python process.
fn extract_page_layout_native(page: &mupdf::Page) -> Result<String, String> {
    let text_page = page
        .to_text_page(TextPageFlags::PRESERVE_WHITESPACE | TextPageFlags::PRESERVE_LIGATURES)
        .map_err(|e| format!("Error creando TextPage en MuPDF: {}", e))?;

    let structured = text_page.structured();
    let mut chars: Vec<CharInfo> = Vec::new();

    for block in structured.blocks {
        if let TextBlockContent::Text { lines } = block.content {
            for line in lines {
                for sc in line.chars {
                    let ch = sc.ch;
                    let ox = sc.origin.x;
                    let oy = sc.origin.y.round() as i32;
                    let cwidth = (sc.quad.ur.x - sc.quad.ul.x).abs().max(1.0);
                    chars.push(CharInfo { ch, ox, oy, cwidth });
                }
            }
        }
    }

    Ok(armar_renglones(chars))
}

/// Determina si una página parece escaneada: menos de 20 caracteres visibles y al menos
/// una imagen que cubre al menos la mitad de la superficie de la hoja.
pub(crate) fn pagina_es_escaneada(page: &mupdf::Page) -> Result<bool, String> {
    let text_page = page
        .to_text_page(
            TextPageFlags::PRESERVE_WHITESPACE
                | TextPageFlags::PRESERVE_LIGATURES
                | TextPageFlags::PRESERVE_IMAGES,
        )
        .map_err(|e| format!("Error inspeccionando imágenes de página en MuPDF: {}", e))?;

    let bounds = page
        .bounds()
        .map_err(|e| format!("Error leyendo dimensiones de página en MuPDF: {}", e))?;
    let area_hoja = bounds.width() * bounds.height();

    let mut visibles = 0usize;
    let mut imagen_grande = false;

    for block in text_page.structured().blocks {
        match block.content {
            TextBlockContent::Text { lines } => {
                for line in lines {
                    for sc in line.chars {
                        if !sc.ch.is_whitespace() && !sc.ch.is_control() {
                            visibles += 1;
                        }
                    }
                }
            }
            TextBlockContent::Image { .. } => {
                if area_hoja > 0.0 && !imagen_grande {
                    let inter = block.bounds.intersect(&bounds);
                    if !inter.is_empty() && (inter.width() * inter.height()) >= area_hoja * 0.5 {
                        imagen_grande = true;
                    }
                }
            }
            TextBlockContent::Other => {}
        }
    }

    Ok(visibles < UMBRAL_CARACTERES_ESCANEADA && imagen_grande)
}

/// Ángulo de la hoja: mediana de las inclinaciones de las cajas, ponderada por su largo (las cajas
/// cortas dan ángulos ruidosos).
fn inclinacion_de_hoja(cajas: &[Vec<&LetraOcr>]) -> f32 {
    let mut angulos: Vec<(f32, f32)> = Vec::new();
    for grupo in cajas {
        let (Some(primera), Some(ultima)) = (grupo.first(), grupo.last()) else { continue };
        let dx = (ultima.x0 + ultima.x1 - primera.x0 - primera.x1) * 0.5;
        let angulo = (ultima.linea_base - primera.linea_base).atan2(dx);
        if dx > 1.0 && angulo.is_finite() && angulo.abs() < std::f32::consts::FRAC_PI_4 {
            angulos.push((angulo, dx));
        }
    }
    angulos.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mitad = angulos.iter().map(|a| a.1).sum::<f32>() * 0.5;
    let mut acumulado = 0.0;
    for (angulo, peso) in angulos {
        acumulado += peso;
        if acumulado >= mitad {
            return angulo;
        }
    }
    0.0
}

/// Afina la inclinación con las cajas entre sí: elige el ángulo que deja más pares de cajas lejanas a la
/// misma altura. En tablas de datos cortos cada caja, por sí sola, da un ángulo poco fiable.
fn afinar_inclinacion(inicial: f32, centros: &[(f32, f32)]) -> f32 {
    /// Distancia horizontal mínima, en puntos, para que un par diga algo del ángulo.
    const DISTANCIA_MINIMA: f32 = 40.0;
    /// Páginas con muchísimas cajas: basta una muestra para el ángulo.
    const MAXIMO_CAJAS: usize = 400;

    let salto = centros.len().div_ceil(MAXIMO_CAJAS).max(1);
    let muestra: Vec<(f32, f32)> = centros.iter().step_by(salto).copied().collect();
    let puntaje = |angulo: f32| -> f32 {
        let (sin, cos) = (-angulo).sin_cos();
        let mut total = 0.0;
        for (i, a) in muestra.iter().enumerate() {
            for b in &muestra[i + 1..] {
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                if dx.abs() >= DISTANCIA_MINIMA {
                    let desfase = (dx * sin + dy * cos) / 1.5;
                    total += (-desfase * desfase).exp();
                }
            }
        }
        total
    };

    let paso = 0.1_f32.to_radians();
    let alrededor = (-10..=10).map(|i| inicial + i as f32 * paso);
    let cerca_de_cero = (-60..=60).map(|i| i as f32 * paso);
    let base = puntaje(inicial);
    let (mejor, valor) = alrededor
        .chain(cerca_de_cero)
        .map(|angulo| (angulo, puntaje(angulo)))
        .fold((inicial, base), |m, c| if c.1 > m.1 { c } else { m });
    // Sin una mejora clara se conserva el ángulo de las propias cajas.
    if valor > base * 1.05 { mejor } else { inicial }
}

/// Convierte las letras del OCR en letras alineadas para [`armar_renglones`].
///
/// Endereza la hoja, da una sola línea base a cada caja detectada (un dato nunca se reparte entre dos
/// renglones) y une en un renglón las cajas separadas por menos de media letra de alto.
pub(crate) fn enderezar_letras_ocr(letras: &[LetraOcr]) -> Vec<CharInfo> {
    let mut por_caja: BTreeMap<usize, Vec<&LetraOcr>> = BTreeMap::new();
    for letra in letras.iter().filter(|l| !l.texto.is_empty()) {
        por_caja.entry(letra.caja).or_default().push(letra);
    }
    let mut cajas: Vec<Vec<&LetraOcr>> = por_caja.into_values().collect();
    for grupo in &mut cajas {
        grupo.sort_by(|a, b| (a.x0 + a.x1).total_cmp(&(b.x0 + b.x1)));
    }

    let mediana = |mut v: Vec<f32>| -> f32 {
        v.sort_by(f32::total_cmp);
        v.get(v.len() / 2).copied().unwrap_or(0.0)
    };

    let centros: Vec<(f32, f32)> = cajas
        .iter()
        .map(|grupo| {
            (
                mediana(grupo.iter().map(|l| (l.x0 + l.x1) * 0.5).collect()),
                mediana(grupo.iter().map(|l| l.linea_base).collect()),
            )
        })
        .collect();
    let (sin, cos) = (-afinar_inclinacion(inclinacion_de_hoja(&cajas), &centros)).sin_cos();

    // (línea base de la caja ya enderezada, letras)
    let mut bases: Vec<(f32, Vec<&LetraOcr>)> = cajas
        .into_iter()
        .map(|grupo| {
            let base = mediana(
                grupo
                    .iter()
                    .map(|l| (l.x0 + l.x1) * 0.5 * sin + l.linea_base * cos)
                    .collect(),
            );
            (base, grupo)
        })
        .collect();
    bases.sort_by(|a, b| a.0.total_cmp(&b.0));

    let alto = mediana(letras.iter().map(|l| l.alto).filter(|a| *a > 0.0).collect());
    let tolerancia = (alto * 0.5).max(2.0);

    let mut salida = Vec::with_capacity(letras.len());
    let mut inicio = 0;
    let mut renglon_previo = i32::MIN / 2;
    while inicio < bases.len() {
        // El renglón crece mientras la siguiente caja quede cerca del promedio de las que ya tiene.
        let mut suma = bases[inicio].0;
        let mut fin = inicio + 1;
        while fin < bases.len() && bases[fin].0 - suma / (fin - inicio) as f32 <= tolerancia {
            suma += bases[fin].0;
            fin += 1;
        }
        // `armar_renglones` une las líneas a 2 puntos o menos: se garantiza una separación mayor.
        let oy = ((suma / (fin - inicio) as f32).round() as i32).max(renglon_previo.saturating_add(3));
        renglon_previo = oy;

        for letra in bases[inicio..fin].iter().flat_map(|(_, grupo)| grupo) {
            let ox = letra.x0 * cos - letra.linea_base * sin;
            let n = letra.texto.chars().count().max(1) as f32;
            let paso = (letra.x1 - letra.x0).abs() * cos / n;
            for (i, ch) in letra.texto.chars().enumerate() {
                salida.push(CharInfo { ch, ox: ox + paso * i as f32, oy, cwidth: paso.max(1.0) });
            }
        }
        inicio = fin;
    }
    salida
}

/// Acomoda la puntuación de los importes leídos con OCR sin cambiar ningún dígito.
///
/// Un importe siempre termina en dos decimales, así que `1.743.78` y `1,743,78` solo pueden ser
/// `1,743.78`, y `56.6890.69` son dos importes pegados. Si los separadores de miles no son iguales
/// (`113.361,743.78`), tampoco es un solo importe. Lo demás se deja tal cual se leyó.
fn acomodar_importes_ocr(texto: &str) -> String {
    use std::sync::LazyLock;
    use fancy_regex::{Captures, Regex};
    static PALABRA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\d.,]*\d[\d.,]*(?: \d{2}\b)?").unwrap());
    static MILES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{1,3}([.,])\d{3}(?:\1\d{3})*[., ]\d{2}$").unwrap());
    static PEGADOS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:(?:\d{1,3}(?:,\d{3})+|\d{1,6})\.\d{2}){2,}$").unwrap());
    static IMPORTE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:\d{1,3}(?:,\d{3})+|\d{1,6})\.\d{2}").unwrap());

    PALABRA
        .replace_all(texto, |c: &Captures<'_, str>| {
            let leido = &c[0];
            let bytes = texto.as_bytes();
            let (inicio, fin) = c.get(0).map_or((0, 0), |m| (m.start(), m.end()));
            let suelto = (inicio == 0 || bytes[inicio - 1].is_ascii_whitespace())
                && (fin == bytes.len() || bytes[fin].is_ascii_whitespace());
            if !suelto {
                return leido.to_string();
            }
            if MILES.is_match(leido).unwrap_or(false) {
                let digitos: Vec<&str> = leido.split(['.', ',', ' ']).collect();
                let (centavos, enteros) = digitos.split_last().unwrap_or((&"", &[]));
                return format!("{}.{centavos}", enteros.join(","));
            }
            if PEGADOS.is_match(leido).unwrap_or(false) {
                return IMPORTE.find_iter(leido).flatten().map(|m| m.as_str()).collect::<Vec<_>>().join(" ");
            }
            leido.to_string()
        })
        .into_owned()
}

fn sha256_bytes(datos: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(datos);
    let dig = h.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&dig);
    out
}

fn buscar_en_cache(hash: &[u8; 32]) -> Option<TextoExtraido> {
    let mut cache = CACHE_EXTRACCION
        .lock()
        .unwrap_or_else(|envenenado| envenenado.into_inner());
    let pos = cache.iter().position(|(h, _)| h == hash)?;
    let entrada = cache.remove(pos)?;
    let copia = entrada.1.clone();
    cache.push_back(entrada);
    Some(copia)
}

/// Indica si este documento ya se leyó con OCR en esta sesión.
pub fn ya_leido_con_ocr(bytes: &[u8]) -> bool {
    buscar_en_cache(&sha256_bytes(bytes)).is_some_and(|t| t.paginas_ocr > 0)
}

fn guardar_en_cache(hash: [u8; 32], valor: &TextoExtraido) {
    let mut cache = CACHE_EXTRACCION
        .lock()
        .unwrap_or_else(|envenenado| envenenado.into_inner());
    if let Some(pos) = cache.iter().position(|(h, _)| h == &hash) {
        cache.remove(pos);
    } else if cache.len() >= MAX_CACHE_EXTRACCION {
        cache.pop_front();
    }
    cache.push_back((hash, valor.clone()));
}

/// Cuenta el número de páginas de un PDF usando solo MuPDF (nunca arranca OCR).
pub fn contar_paginas_pdf(pdf_path: &Path) -> Result<usize, String> {
    let bytes = std::fs::read(pdf_path).map_err(|e| {
        format!(
            "No se pudo leer el archivo PDF '{}': {}",
            pdf_path.display(),
            e
        )
    })?;
    let doc = Document::from_copied_bytes(&bytes, "application/pdf")
        .map_err(|e| format!("MuPDF no pudo abrir el PDF: {}", e))?;
    let total = doc
        .page_count()
        .map_err(|e| format!("Error leyendo páginas con MuPDF: {}", e))?;
    Ok(total.max(0) as usize)
}

/// Indica si un PDF (en bytes) contiene al menos una página escaneada (nunca arranca OCR).
pub fn pdf_tiene_paginas_escaneadas_bytes(bytes: &[u8]) -> Result<bool, String> {
    let doc = Document::from_copied_bytes(bytes, "application/pdf")
        .map_err(|e| format!("MuPDF no pudo abrir el PDF: {}", e))?;
    let total = doc
        .page_count()
        .map_err(|e| format!("Error leyendo páginas con MuPDF: {}", e))?;
    for i in 0..total {
        let page = doc
            .load_page(i)
            .map_err(|e| format!("Error cargando página {} con MuPDF: {}", i + 1, e))?;
        if pagina_es_escaneada(&page)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Indica si un PDF contiene al menos una página escaneada (nunca arranca OCR).
pub fn pdf_tiene_paginas_escaneadas(pdf_path: &Path) -> Result<bool, String> {
    let bytes = std::fs::read(pdf_path).map_err(|e| {
        format!(
            "No se pudo leer el archivo PDF '{}': {}",
            pdf_path.display(),
            e
        )
    })?;
    pdf_tiene_paginas_escaneadas_bytes(&bytes)
}

/// Extrae el texto del PDF usando la capa digital y, para páginas escaneadas,
/// el lector OCR en proceso separado. Conserva los resultados exitosos en memoria
/// (máximo 16 documentos por SHA-256).
pub fn extraer_con_origen(bytes: &[u8]) -> Result<TextoExtraido, String> {
    let cancelar = AtomicBool::new(false);
    extraer_con_origen_opciones(bytes, &|_| {}, &cancelar)
}

/// Variante de [`extraer_con_origen`] con reporte de avance (descarga y páginas) y cancelación.
pub fn extraer_con_origen_opciones(
    bytes: &[u8],
    avance: &dyn Fn(AvanceOcr),
    cancelar: &AtomicBool,
) -> Result<TextoExtraido, String> {
    extraer_en_lote(bytes, avance, cancelar, &Mutex::new(None))
}

/// Como [`extraer_con_origen_opciones`], pero si el lector falta, no se pudo descargar o se canceló, los
/// demás escaneados del lote reciben el mismo motivo sin volver a intentarlo.
pub fn extraer_en_lote(
    bytes: &[u8],
    avance: &dyn Fn(AvanceOcr),
    cancelar: &AtomicBool,
    error_lector_lote: &Mutex<Option<ErrorOcr>>,
) -> Result<TextoExtraido, String> {
    let hash = sha256_bytes(bytes);
    if let Some(en_cache) = buscar_en_cache(&hash) {
        return Ok(en_cache);
    }
    let resultado = extraer_en_lote_con_lector(bytes, &lector_real, avance, cancelar, error_lector_lote)?;
    if resultado.error_ocr.is_none() {
        guardar_en_cache(hash, &resultado);
    }
    Ok(resultado)
}

fn lector_real(
    pdf: &[u8],
    paginas: &[usize],
    avance: &dyn Fn(AvanceOcr),
    cancelar: &AtomicBool,
) -> Result<LecturaOcr, ErrorOcr> {
    crate::ocr::asegurar_lector_instalado(avance, cancelar)?;
    let por_pagina = |pagina: usize, total_paginas: usize, procesador: &str| {
        avance(AvanceOcr::LeyendoPagina { pagina, total_paginas, procesador: procesador.to_string() });
    };
    crate::ocr::leer_paginas_con(pdf, paginas, &por_pagina, cancelar)
}

/// Variante con lector inyectable (y caché de lote para evitar reintentos de descarga fallidos).
/// No lee ni escribe el caché global de extracción, para facilitar pruebas deterministas.
pub fn extraer_con_origen_con_lector(
    bytes: &[u8],
    lector: &dyn Fn(&[u8], &[usize], &dyn Fn(AvanceOcr), &AtomicBool) -> Result<LecturaOcr, ErrorOcr>,
    avance: &dyn Fn(AvanceOcr),
    cancelar: &AtomicBool,
) -> Result<TextoExtraido, String> {
    let doc = Document::from_copied_bytes(bytes, "application/pdf")
        .map_err(|e| format!("MuPDF no pudo abrir el PDF: {}", e))?;
    let page_count = doc
        .page_count()
        .map_err(|e| format!("Error leyendo páginas con MuPDF: {}", e))?;

    let mut textos_paginas: Vec<String> = Vec::with_capacity(page_count as usize);
    let mut indices_escaneadas: Vec<usize> = Vec::new();

    for i in 0..page_count {
        let page = doc
            .load_page(i)
            .map_err(|e| format!("Error cargando página {} con MuPDF: {}", i + 1, e))?;
        textos_paginas.push(extract_page_layout_native(&page)?);
        if pagina_es_escaneada(&page)? {
            indices_escaneadas.push(i as usize);
        }
    }

    if indices_escaneadas.is_empty() {
        let mut completo = String::new();
        for t in &textos_paginas {
            completo.push_str(t);
            completo.push('\x0c');
        }
        return Ok(TextoExtraido {
            texto: normalize_extracted_text(&completo),
            paginas_escaneadas: 0,
            paginas_ocr: 0,
            confianza_minima: None,
            procesador: None,
            error_ocr: None,
            error_ocr_detalle: None,
            paginas_letras: Vec::new(),
        });
    }

    if cancelar.load(Ordering::Relaxed) {
        let mut completo = String::new();
        for t in &textos_paginas {
            completo.push_str(t);
            completo.push('\x0c');
        }
        return Ok(TextoExtraido {
            texto: normalize_extracted_text(&completo),
            paginas_escaneadas: indices_escaneadas.len(),
            paginas_ocr: 0,
            confianza_minima: None,
            procesador: None,
            error_ocr: Some(ErrorOcr::Cancelado.to_string()),
            error_ocr_detalle: Some(ErrorOcr::Cancelado),
            paginas_letras: Vec::new(),
        });
    }

    match lector(bytes, &indices_escaneadas, avance, cancelar) {
        Ok(lectura) => {
            let mut paginas_ocr = 0usize;
            let mut conf_min = f32::INFINITY;
            let paginas_letras = lectura.paginas.clone();
            for pag in lectura.paginas {
                paginas_ocr += 1;
                for l in &pag.letras {
                    if l.confianza.is_finite() && l.confianza < conf_min {
                        conf_min = l.confianza;
                    }
                }
                if pag.indice < textos_paginas.len() && !pag.letras.is_empty() {
                    let chars = enderezar_letras_ocr(&pag.letras);
                    textos_paginas[pag.indice] = acomodar_importes_ocr(&armar_renglones(chars));
                }
            }
            let mut completo = String::new();
            for t in &textos_paginas {
                completo.push_str(t);
                completo.push('\x0c');
            }
            Ok(TextoExtraido {
                texto: normalize_extracted_text(&completo),
                paginas_escaneadas: indices_escaneadas.len(),
                paginas_ocr,
                confianza_minima: conf_min.is_finite().then_some(conf_min),
                procesador: Some(lectura.procesador),
                error_ocr: None,
                error_ocr_detalle: None,
                paginas_letras,
            })
        }
        Err(err) => {
            let mut completo = String::new();
            for t in &textos_paginas {
                completo.push_str(t);
                completo.push('\x0c');
            }
            Ok(TextoExtraido {
                texto: normalize_extracted_text(&completo),
                paginas_escaneadas: indices_escaneadas.len(),
                paginas_ocr: 0,
                confianza_minima: None,
                procesador: None,
                error_ocr: Some(err.to_string()),
                error_ocr_detalle: Some(err),
                paginas_letras: Vec::new(),
            })
        }
    }
}

/// Extrae un PDF en un lote recordando si falló la descarga/disponibilidad del lector para no
/// reintentarla en cada archivo escaneado del mismo lote.
pub(crate) fn extraer_en_lote_con_lector(
    bytes: &[u8],
    lector: &dyn Fn(&[u8], &[usize], &dyn Fn(AvanceOcr), &AtomicBool) -> Result<LecturaOcr, ErrorOcr>,
    avance: &dyn Fn(AvanceOcr),
    cancelar: &AtomicBool,
    error_lector_lote: &Mutex<Option<ErrorOcr>>,
) -> Result<TextoExtraido, String> {
    let lector_envuelto = |pdf: &[u8], paginas: &[usize], av: &dyn Fn(AvanceOcr), canc: &AtomicBool| {
        if let Some(prev) = error_lector_lote
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return Err(prev);
        }
        let res = lector(pdf, paginas, av, canc);
        if let Err(ref err) = res {
            if matches!(
                err,
                ErrorOcr::FaltaInstalar | ErrorOcr::NoDisponible | ErrorOcr::Cancelado
            ) || matches!(err, ErrorOcr::Fallo(m) if m.contains("descargar el lector"))
            {
                let mut g = error_lector_lote.lock().unwrap_or_else(|e| e.into_inner());
                if g.is_none() {
                    *g = Some(err.clone());
                }
            }
        }
        res
    };
    extraer_con_origen_con_lector(bytes, &lector_envuelto, avance, cancelar)
}

/// Normaliza saltos de línea (`\r\n` y `\r` -> `\n`) y elimina el BOM UTF-8 (`\u{feff}`)
/// para garantizar resultados idénticos de las expresiones regulares OCR en Windows, Linux y macOS.
fn normalize_extracted_text(text: &str) -> String {
    let without_bom = text.strip_prefix('\u{feff}').unwrap_or(text);
    if without_bom.contains('\r') || without_bom.contains('\u{feff}') {
        without_bom
            .replace('\u{feff}', "")
            .replace("\r\n", "\n")
            .replace('\r', "\n")
    } else {
        without_bom.to_string()
    }
}

/// Native in-process PDF layout extraction using MuPDF crate.
/// Lee los bytes con `std::fs::read` (UTF-16 `CreateFileW` en Windows, UTF-8 en Unix)
/// en lugar de `Document::open`, evitando fallos de `fopen` ANSI con acentos o rutas Unicode.
pub fn extract_with_mupdf_native(pdf_path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(pdf_path).map_err(|e| {
        format!(
            "No se pudo leer el archivo PDF '{}': {}",
            pdf_path.display(),
            e
        )
    })?;
    extract_with_layout_bytes(&bytes)
}

/// Extracción en proceso desde los bytes del PDF (p. ej. descifrados de la bóveda), sin escribirlo en disco (8.4).
pub fn extract_with_layout_bytes(datos: &[u8]) -> Result<String, String> {
    let doc = Document::from_copied_bytes(datos, "application/pdf")
        .map_err(|e| format!("MuPDF no pudo abrir el PDF: {}", e))?;
    texto_de_documento(&doc)
}

fn texto_de_documento(doc: &Document) -> Result<String, String> {
    let page_count = doc
        .page_count()
        .map_err(|e| format!("Error leyendo páginas con MuPDF: {}", e))?;

    let mut full_text = String::new();

    for i in 0..page_count {
        let page = doc
            .load_page(i)
            .map_err(|e| format!("Error cargando página {} con MuPDF: {}", i + 1, e))?;

        let page_text = extract_page_layout_native(&page)?;
        full_text.push_str(&page_text);
        full_text.push('\x0c'); // Formfeed page separator
    }

    Ok(normalize_extracted_text(&full_text))
}

/// Fallback extraction using pymupdf CLI if needed
fn extract_with_pymupdf_cli(pdf_path: &Path) -> Result<String, String> {
    let temp_file = crate::temporales::archivo()
        .map_err(|e| format!("Error creando archivo temporal para pymupdf: {}", e))?;
    // Cerrar el handle del archivo temporal antes de invocar el proceso externo (obligatorio en Windows).
    let temp_path = temp_file.into_temp_path();

    // Candidatos para invocar la CLI de forma multiplataforma
    let mut candidate_commands: Vec<(String, Vec<String>)> = Vec::new();

    // 1. Binario directo de pymupdf (o ruta en ~/.local/bin en Unix)
    #[cfg(unix)]
    if let Ok(home) = std::env::var("HOME") {
        let local_bin = std::path::PathBuf::from(home)
            .join(".local")
            .join("bin")
            .join("pymupdf");
        if local_bin.exists() {
            candidate_commands.push((local_bin.to_string_lossy().to_string(), vec![]));
        }
    }
    candidate_commands.push(("pymupdf".to_string(), vec![]));

    // 2. Invocación mediante módulo Python (`python -m fitz gettext ...`)
    #[cfg(windows)]
    {
        candidate_commands.push(("python".to_string(), vec!["-m".to_string(), "fitz".to_string()]));
        candidate_commands.push(("py".to_string(), vec!["-m".to_string(), "fitz".to_string()]));
    }
    #[cfg(not(windows))]
    {
        candidate_commands.push(("python3".to_string(), vec!["-m".to_string(), "fitz".to_string()]));
        candidate_commands.push(("python".to_string(), vec!["-m".to_string(), "fitz".to_string()]));
    }

    let mut last_error = String::new();

    for (bin, prefix_args) in candidate_commands {
        let mut cmd = Command::new(&bin);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        cmd.env("PYTHONIOENCODING", "utf-8");
        for arg in &prefix_args {
            cmd.arg(arg);
        }
        cmd.arg("gettext")
            .arg("-mode")
            .arg("layout")
            .arg("-output")
            .arg(&*temp_path)
            .arg(pdf_path);

        match cmd.output() {
            Ok(out) => {
                if out.status.success() {
                    let raw_bytes = std::fs::read(&*temp_path).map_err(|e| {
                        format!("Error leyendo archivo temporal generado por PyMuPDF: {}", e)
                    })?;
                    let content = match String::from_utf8(raw_bytes) {
                        Ok(s) => s,
                        Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
                    };
                    drop(temp_path);
                    return Ok(normalize_extracted_text(&content));
                } else {
                    let err_msg = String::from_utf8_lossy(&out.stderr);
                    last_error = format!("PyMuPDF falló ({bin}): {}", err_msg.trim());
                }
            }
            Err(e) => {
                last_error = format!("No se pudo ejecutar {bin}: {e}");
            }
        }
    }

    drop(temp_path);
    Err(format!(
        "No se pudo ejecutar pymupdf CLI de respaldo. Último error: {}",
        last_error
    ))
}

/// Primary extraction function:
/// Tries native in-process extraction via MuPDF crate first.
/// Falls back to PyMuPDF CLI if native extraction encounters an unexpected error.
pub fn extract_with_layout(pdf_path: &Path) -> Result<String, String> {
    if !pdf_path.exists() {
        return Err("El archivo PDF no existe o la ruta es inválida".to_string());
    }

    // 1. Try native MuPDF first (independent, standalone, fast)
    match extract_with_mupdf_native(pdf_path) {
        Ok(text) => Ok(text),
        Err(native_err) => {
            log::debug!(
                "MuPDF nativo retornó error ({}), intentando con CLI de respaldo...",
                native_err
            );
            // 2. Fallback to CLI
            extract_with_pymupdf_cli(pdf_path)
        }
    }
}

pub fn clean_text(text: &str, patterns: &OCRPatterns) -> String {
    let mut current_text = normalize_extracted_text(text);

    // Normalizar variantes corruptas/mal codificadas de "días" procedentes del extractor PDF (MuPDF):
    // e.g. "DĂ-as", "dă-as", "DÃ-as", "dã-as", "DÃas", "dãas", "Dãías", "dãías", etc.
    let dias_replacements = [
        ("DĂ-as", "dias"),
        ("dă-as", "dias"),
        ("DÃ-as", "dias"),
        ("dã-as", "dias"),
        ("DÃas", "dias"),
        ("dãas", "dias"),
        ("Dãías", "dias"),
        ("dãías", "dias"),
        ("DÂ-as", "dias"),
        ("dâ-as", "dias"),
    ];
    for (from, to) in dias_replacements {
        current_text = current_text.replace(from, to);
    }
    current_text = patterns.clean_replace_dias.replace_all(&current_text, "dias").into_owned();

    let mut last_nss_start = 0;
    let mut has_employees = false;
    let mut safe_cutoff = 0;
    if let Some(last_match) = patterns
        .employee_nss
        .find_iter(&current_text)
        .flatten()
        .last()
    {
        last_nss_start = last_match.start();
        safe_cutoff = last_match.end() + 350;
        has_employees = true;
    }

    let mut truncated = false;
    if has_employees {
        if let Some(last_dias_match) = patterns
            .employee_dias_cutoff
            .find_iter(&current_text)
            .flatten()
            .last()
        {
            if last_dias_match.start() > last_nss_start {
                current_text.truncate(last_dias_match.end());
                truncated = true;
            }
        }
    }

    if !truncated {
        if let Ok(Some(mat)) = patterns.clean_remove_summary_blocks.find(&current_text) {
            let match_start = mat.start();
            if match_start > safe_cutoff {
                current_text.truncate(match_start);
            }
        }
    }

    let res = patterns
        .clean_remove_floating_colons
        .replace_all(&current_text, "");
    let res = patterns.clean_remove_spaces.replace_all(&res, " ");
    let res = patterns.clean_remove_commas.replace_all(&res, "");
    let res = patterns.clean_remove_unnecesary_date.replace_all(&res, "");
    let res = patterns
        .clean_remove_unnecesary_spaces
        .replace_all(&res, "");

    res.into_owned()
}

#[cfg(test)]
pub(crate) fn construir_pdf_prueba(
    rect_imagen: Option<mupdf::Rect>,
    texto_visible: Option<&str>,
) -> Vec<u8> {
    use mupdf::pdf::page::{InsertFontOptions, InsertImageOptions, PageImageSource};
    use mupdf::pdf::PdfDocument;
    use mupdf::{Colorspace, Pixmap, Size};

    let mut doc = PdfDocument::new();
    let mut page = doc.new_page(Size::A4).unwrap();

    if let Some(rect) = rect_imagen {
        let mut pix = Pixmap::new_with_w_h(&Colorspace::device_rgb(), 4, 4, false).unwrap();
        pix.samples_mut().fill(240);
        page.insert_image(
            &mut doc,
            rect,
            PageImageSource::Pixmap(&pix),
            InsertImageOptions::default(),
        )
        .unwrap();
    }

    if let Some(txt) = texto_visible {
        let (fuente, _, _) = page
            .insert_font(&mut doc, &InsertFontOptions::new("Helvetica"))
            .unwrap();
        let stream = format!("BT /{fuente} 12 Tf 72 720 Td ({txt}) Tj ET");
        page.insert_contents(&mut doc, stream.as_bytes(), true)
            .unwrap();
    }

    let mut bytes = Vec::new();
    doc.write_to(&mut bytes).unwrap();
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_invalid_path() {
        let res = extract_with_layout(Path::new("/non/existent/path.pdf"));
        assert!(res.is_err());
    }

    #[test]
    fn test_clean_text_normalizations() {
        let patterns = crate::cedulas::regex_expressions::initialize_patterns().unwrap();
        let sample = "dã-as trabajados   5  : \n  1,234.56\nFolio de Registro de Obra: C0000105 DĂ-as 14\nFolio de Registro de Obra: C0000106 DÃ-as 17";
        let cleaned = clean_text(sample, &patterns);
        assert!(!cleaned.contains("dã-as"));
        assert!(!cleaned.contains("DĂ-as"));
        assert!(!cleaned.contains("DÃ-as"));
        assert!(!cleaned.contains(","));
        assert!(cleaned.contains("dias 14"));
        assert!(cleaned.contains("dias 17"));
    }

    #[test]
    fn test_normalize_extracted_text_bom_and_crlf() {
        let raw = "\u{feff}Línea 1\r\nLínea 2\rLínea 3\n";
        assert_eq!(normalize_extracted_text(raw), "Línea 1\nLínea 2\nLínea 3\n");

        let patterns = crate::cedulas::regex_expressions::initialize_patterns().unwrap();
        let cleaned = clean_text(
            "\u{feff}Folio de Registro de Obra: C0000105 DĂ-as 14\r\nFolio de Registro de Obra: C0000106 DÃ-as 17\r",
            &patterns,
        );
        assert!(!cleaned.contains('\r'));
        assert!(!cleaned.contains('\u{feff}'));
        assert!(cleaned.contains("dias 14"));
        assert!(cleaned.contains("dias 17"));
    }

    fn armar_renglones_referencia_original(chars: Vec<CharInfo>) -> String {
        if chars.is_empty() {
            return String::new();
        }
        let mut left = f32::MAX;
        let mut right = 0.0f32;
        for c in &chars {
            if c.ch != ' ' && c.ox < left {
                left = c.ox;
            }
            if c.ox + c.cwidth > right {
                right = c.ox + c.cwidth;
            }
        }
        let mut raw_rows: Vec<i32> = chars.iter().map(|c| c.oy).collect();
        raw_rows.sort_unstable();
        raw_rows.dedup();

        let mut curated_rows: Vec<i32> = Vec::new();
        for &r in &raw_rows {
            if curated_rows.is_empty() || (r - curated_rows.last().copied().unwrap_or(0)) > 2 {
                curated_rows.push(r);
            }
        }
        let find_row = |oy: i32| -> i32 {
            let mut best_row = curated_rows[0];
            let mut min_diff = (oy - best_row).abs();
            for &r in &curated_rows[1..] {
                let diff = (oy - r).abs();
                if diff < min_diff {
                    min_diff = diff;
                    best_row = r;
                }
            }
            best_row
        };
        let mut lines_map: BTreeMap<i32, Vec<CharInfo>> = BTreeMap::new();
        for c in chars {
            let target_y = find_row(c.oy);
            lines_map.entry(target_y).or_default().push(c);
        }
        let mut slot = (right - left).max(1.0);
        let mut line_slots: Vec<f32> = Vec::new();
        for lchars in lines_map.values() {
            if lchars.len() >= 2 {
                let mut widths: Vec<f32> = lchars.iter().map(|c| c.cwidth).collect();
                widths.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                let median = widths[widths.len() / 2];
                if median > 0.0 && median < slot {
                    slot = median;
                }
                line_slots.push(widths[0]);
            }
        }
        let min_slot = if line_slots.is_empty() {
            1.0
        } else {
            line_slots
                .iter()
                .copied()
                .fold(f32::INFINITY, f32::min)
                .max(0.5)
        };
        let mut output = String::new();
        for (_y, mut lchars) in lines_map {
            lchars.sort_by(|a, b| a.ox.partial_cmp(&b.ox).unwrap_or(std::cmp::Ordering::Equal));
            let mut line_text = String::new();
            let mut old_char = '\0';
            let mut old_x1 = 0.0f32;
            let mut old_ox = 0.0f32;
            for c in lchars {
                let ch = c.ch;
                let rel_ox = (c.ox - left).max(0.0);
                let x1 = rel_ox + c.cwidth;
                if old_char == ch && (rel_ox - old_ox) <= c.cwidth * 0.2 {
                    continue;
                }
                if ch == ' ' && (old_x1 - rel_ox) / c.cwidth > 0.8 {
                    continue;
                }
                old_char = ch;
                if rel_ox < old_x1 + min_slot {
                    line_text.push(ch);
                    old_x1 = x1;
                    old_ox = rel_ox;
                    continue;
                }
                if ch == ' ' {
                    continue;
                }
                let delta = (rel_ox / slot) as i32 - line_text.chars().count() as i32;
                if rel_ox > old_x1 && delta > 1 {
                    for _ in 0..delta {
                        line_text.push(' ');
                    }
                }
                line_text.push(ch);
                old_x1 = x1;
                old_ox = rel_ox;
            }
            output.push_str(line_text.trim_end());
            output.push('\n');
        }
        output
    }

    #[test]
    fn armar_renglones_identico_al_algoritmo_anterior() {
        let chars = vec![
            CharInfo { ch: 'N', ox: 10.0, oy: 100, cwidth: 6.0 },
            // Sobreimpresión duplicada (debe ignorarse)
            CharInfo { ch: 'N', ox: 10.5, oy: 100, cwidth: 6.0 },
            CharInfo { ch: 'S', ox: 16.0, oy: 101, cwidth: 6.0 },
            CharInfo { ch: 'S', ox: 22.0, oy: 100, cwidth: 6.0 },
            // Espacio traslapado (debe omitirse)
            CharInfo { ch: ' ', ox: 23.0, oy: 100, cwidth: 4.0 },
            // Columna derecha
            CharInfo { ch: '1', ox: 70.0, oy: 100, cwidth: 6.0 },
            CharInfo { ch: '2', ox: 76.0, oy: 100, cwidth: 6.0 },
            // Segunda fila
            CharInfo { ch: 'A', ox: 10.0, oy: 120, cwidth: 6.0 },
            CharInfo { ch: 'B', ox: 16.0, oy: 121, cwidth: 6.0 },
        ];
        assert_eq!(
            armar_renglones(chars.clone()),
            armar_renglones_referencia_original(chars)
        );
        assert_eq!(armar_renglones(Vec::new()), "");
    }

    #[test]
    fn enderezar_letras_ocr_alinea_renglones_inclinados() {
        let angulo = 6.0_f32.to_radians();
        let (sin, cos) = angulo.sin_cos();

        let crear_renglon = |texto: &str, base_y: f32, caja: usize| -> Vec<LetraOcr> {
            texto
                .chars()
                .enumerate()
                .map(|(i, ch)| {
                    let u = 40.0 + i as f32 * 8.0;
                    let v = base_y;
                    let x0 = u * cos - v * sin;
                    let linea_base = u * sin + v * cos;
                    LetraOcr {
                        texto: ch.to_string(),
                        x0,
                        x1: x0 + 6.5,
                        linea_base,
                        confianza: 0.95,
                        caja,
                        alto: 9.0,
                    }
                })
                .collect()
        };

        let mut letras = Vec::new();
        letras.extend(crear_renglon("NSS 12345678901", 100.0, 0));
        letras.extend(crear_renglon("PEREZ LOPEZ JUAN", 130.0, 1));

        let chars = enderezar_letras_ocr(&letras);
        let texto = armar_renglones(chars);
        let renglones: Vec<&str> = texto.lines().collect();
        assert_eq!(renglones.len(), 2, "salida inesperada: {texto:?}");
        assert!(renglones[0].contains("NSS") && renglones[0].contains("12345678901"));
        assert!(renglones[1].contains("PEREZ") && renglones[1].contains("JUAN"));
    }

    #[test]
    fn acomoda_puntuacion_de_importes_sin_cambiar_digitos() {
        for (leido, esperado) in [
            ("113.36  1.743.78", "113.36  1,743.78"),
            ("109.70  1,687,52", "109.70  1,687.52"),
            ("3,155 64  3,375.04", "3,155.64  3,375.04"),
            ("56.6890.69", "56.68 90.69"),
            ("113.361,743.78", "113.36 1,743.78"),
            ("1,013.66", "1,013.66"),
            // Lo que no es un importe claro no se toca.
            ("30  292.54  0  0", "30  292.54  0  0"),
            ("Prima de R.T. 5.58875%", "Prima de R.T. 5.58875%"),
            ("A00-00000-10-1 01/06/2025 31292.54 69242", "A00-00000-10-1 01/06/2025 31292.54 69242"),
        ] {
            assert_eq!(acomodar_importes_ocr(leido), esperado);
        }
    }

    /// Un renglón largo con datos en cajas separadas y ruido en la línea base queda en una sola línea,
    /// y el renglón siguiente, a 9 puntos, no se mezcla.
    #[test]
    fn cajas_con_ruido_forman_un_solo_renglon() {
        let mut letras = Vec::new();
        let mut caja = 0;
        for (fila, datos) in [["30", "292.54", "692.42", "61.43"], ["31", "300.00", "710.10", "65.00"]].iter().enumerate() {
            for (col, dato) in datos.iter().enumerate() {
                for (i, ch) in dato.chars().enumerate() {
                    let x0 = 40.0 + col as f32 * 180.0 + i as f32 * 4.5;
                    // 0.6 grados de inclinación más hasta 1.5 puntos de ruido por letra
                    let ruido = [0.0, 1.5, -1.0, 0.7, -1.5, 1.0][i % 6];
                    letras.push(LetraOcr {
                        texto: ch.to_string(),
                        x0,
                        x1: x0 + 4.2,
                        linea_base: 100.0 + fila as f32 * 9.0 + x0 * 0.6_f32.to_radians().tan() + ruido,
                        confianza: 0.99,
                        caja,
                        alto: 7.0,
                    });
                }
                caja += 1;
            }
        }
        let texto = armar_renglones(enderezar_letras_ocr(&letras));
        let filas: Vec<Vec<&str>> = texto.lines().map(|l| l.split_whitespace().collect()).collect();
        assert_eq!(filas, vec![vec!["30", "292.54", "692.42", "61.43"], vec!["31", "300.00", "710.10", "65.00"]], "{texto}");
    }

    #[test]
    fn detecta_pagina_escaneada_con_mupdf() {
        // Hoja completa con imagen y sin texto -> escaneada
        let pdf_escaneado = construir_pdf_prueba(Some(mupdf::Rect::new(0.0, 0.0, 595.0, 842.0)), None);
        let doc_esc = Document::from_copied_bytes(&pdf_escaneado, "application/pdf").unwrap();
        let pag_esc = doc_esc.load_page(0).unwrap();
        assert!(pagina_es_escaneada(&pag_esc).unwrap());

        // Imagen pequeña (< 50%) sin texto -> no escaneada
        let pdf_chica = construir_pdf_prueba(Some(mupdf::Rect::new(0.0, 0.0, 200.0, 200.0)), None);
        let doc_chica = Document::from_copied_bytes(&pdf_chica, "application/pdf").unwrap();
        let pag_chica = doc_chica.load_page(0).unwrap();
        assert!(!pagina_es_escaneada(&pag_chica).unwrap());

        // Imagen grande pero con >= 20 caracteres visibles -> no escaneada
        let pdf_mixto = construir_pdf_prueba(
            Some(mupdf::Rect::new(0.0, 0.0, 595.0, 842.0)),
            Some("Cedula digital de prueba con texto suficiente"),
        );
        let doc_mixto = Document::from_copied_bytes(&pdf_mixto, "application/pdf").unwrap();
        let pag_mixto = doc_mixto.load_page(0).unwrap();
        assert!(!pagina_es_escaneada(&pag_mixto).unwrap());

        // extraer_con_origen sobre PDF digital no usa OCR ni lo almacena con error
        let pdf_digital = construir_pdf_prueba(
            None,
            Some("Cedula digital de prueba con texto suficiente"),
        );
        let extraido = extraer_con_origen(&pdf_digital).unwrap();
        assert_eq!(extraido.paginas_escaneadas, 0);
        assert_eq!(extraido.paginas_ocr, 0);
        assert!(extraido.error_ocr.is_none());
        assert!(extraido.texto.contains("Cedula digital de prueba"));
    }

    #[test]
    fn pdf_digital_no_invoca_lector_ocr_y_escaneado_conserva_letras() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let llamadas = AtomicUsize::new(0);
        let cancelar = AtomicBool::new(false);
        let lector_falso = |_pdf: &[u8], paginas: &[usize], _av: &dyn Fn(AvanceOcr), _c: &AtomicBool| {
            llamadas.fetch_add(1, Ordering::Relaxed);
            Ok(LecturaOcr {
                paginas: paginas
                    .iter()
                    .map(|&idx| PaginaOcr {
                        indice: idx,
                        ancho_pt: 595.0,
                        alto_pt: 842.0,
                        letras: vec![LetraOcr {
                            texto: "H".to_string(),
                            x0: 10.0,
                            x1: 16.0,
                            linea_base: 20.0,
                            confianza: 0.91,
                            caja: 0,
                            alto: 8.0,
                        }],
                    })
                    .collect(),
                procesador: "CPU".to_string(),
            })
        };

        let pdf_digital = construir_pdf_prueba(
            None,
            Some("Cedula digital de prueba con texto suficiente"),
        );
        let res_dig = extraer_con_origen_con_lector(&pdf_digital, &lector_falso, &|_| {}, &cancelar).unwrap();
        assert_eq!(llamadas.load(Ordering::Relaxed), 0);
        assert_eq!(res_dig.paginas_ocr, 0);
        assert!(res_dig.paginas_letras.is_empty());

        let pdf_escaneado =
            construir_pdf_prueba(Some(mupdf::Rect::new(0.0, 0.0, 595.0, 842.0)), None);
        let res_esc =
            extraer_con_origen_con_lector(&pdf_escaneado, &lector_falso, &|_| {}, &cancelar).unwrap();
        assert_eq!(llamadas.load(Ordering::Relaxed), 1);
        assert_eq!(res_esc.paginas_ocr, 1);
        assert_eq!(res_esc.paginas_letras.len(), 1);
        assert_eq!(res_esc.paginas_letras[0].letras[0].texto, "H");
        assert!(res_esc.texto.contains('H'));
    }
}

