use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use mupdf::{Document, TextBlockContent, TextPageFlags};

use crate::cedulas::regex_expressions::OCRPatterns;

struct CharInfo {
    ch: char,
    ox: f32,
    oy: i32,
    cwidth: f32,
}

/// Natively extracts text from a PDF page simulating the PyMuPDF layout engine
/// to maintain tabular column alignments without needing an external Python process.
fn extract_page_layout_native(page: &mupdf::Page) -> Result<String, String> {
    let text_page = page
        .to_text_page(TextPageFlags::PRESERVE_WHITESPACE | TextPageFlags::PRESERVE_LIGATURES)
        .map_err(|e| format!("Error creando TextPage en MuPDF: {}", e))?;

    let structured = text_page.structured();

    let mut chars: Vec<CharInfo> = Vec::new();
    let mut left = f32::MAX;
    let mut right = 0.0f32;

    for block in structured.blocks {
        if let TextBlockContent::Text { lines } = block.content {
            for line in lines {
                for sc in line.chars {
                    let ch = sc.ch;
                    let ox = sc.origin.x;
                    let oy = sc.origin.y.round() as i32;
                    let cwidth = (sc.quad.ur.x - sc.quad.ul.x).abs().max(1.0);

                    if ch != ' ' && ox < left {
                        left = ox;
                    }
                    if sc.quad.ur.x > right {
                        right = sc.quad.ur.x;
                    }

                    chars.push(CharInfo { ch, ox, oy, cwidth });
                }
            }
        }
    }

    if chars.is_empty() {
        return Ok(String::new());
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

    Ok(output)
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
        let sample = "dã-as trabajados   5  : \n  1,234.56\nFolio de Registro de Obra: C0701031 DĂ-as 14\nFolio de Registro de Obra: C0701034 DÃ-as 17";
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
            "\u{feff}Folio de Registro de Obra: C0701031 DĂ-as 14\r\nFolio de Registro de Obra: C0701034 DÃ-as 17\r",
            &patterns,
        );
        assert!(!cleaned.contains('\r'));
        assert!(!cleaned.contains('\u{feff}'));
        assert!(cleaned.contains("dias 14"));
        assert!(cleaned.contains("dias 17"));
    }
}

