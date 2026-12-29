use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::archives::collect_or_extract_files;
use crate::cedulas::business::{month_to_num, Business};
use crate::cedulas::clasificacion::{motivos_descarte_extemporaneas, ClavePeriodo, TipoDocumentoCedula};
use crate::cedulas::employees::{Columns, Employee};
use crate::cedulas::excel::Excel;
use crate::cedulas::pdf_extractor::{TextoExtraido, clean_text, extraer_en_lote};
#[cfg(test)]
use crate::cedulas::pdf_extractor::extraer_en_lote_con_lector;
use crate::cedulas::regex_expressions::{initialize_patterns, OCRPatterns};
use crate::ocr::{AvanceOcr, ErrorOcr};
#[cfg(test)]
use crate::ocr::LecturaOcr;

/// Motivo exacto cuando un PDF escaneado se leyó con OCR pero no arrojó trabajadores.
pub const MOTIVO_OCR_SIN_FORMATO: &str =
    "Se leyó con OCR, pero no se reconoció el formato de la cédula";

#[derive(Debug, Clone)]
pub struct UnprocessedCedula {
    pub filename: String,
    pub registro_patronal: String,
    pub razon_social: String,
    pub identifier: String,
    pub periodo: String,
    pub category: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default)]
pub struct CedulasStats {
    pub total_files: usize,
    pub valid_files: usize,
    pub valid_workers: usize,
    pub duplicate_workers: usize,
    pub invalid_files: usize,
    pub total_cuotas: f64,
}

#[derive(Debug, Clone)]
pub struct CedulasProcessResult {
    pub total_files: usize,
    pub valid_count: usize,
    pub duplicate_count: usize,
    pub invalid_count: usize,
    pub invalid_items: Vec<UnprocessedCedula>,
    pub excel_path: Option<PathBuf>,
    /// Motivo por el que las cédulas no se guardaron (o no todas) en la base de datos; `None` si todo salió bien.
    pub error_guardado: Option<String>,
    /// Cantidad de cédulas válidas leídas mediante OCR en este lote.
    pub archivos_escaneados: usize,
}

pub fn get_employee_data(data: &str, patterns: &OCRPatterns) -> Vec<Employee> {
    let mut employees = Vec::new();
    let mut columns = Columns::new();
    columns.get_column_names(data, &patterns.column_names, &patterns.columns_in_file);

    let re_emp_data = &patterns.employee_data_per_employee;
    let re_period = &patterns.employee_periodo_proceso;

    let date_period_caps = re_period.captures(data).ok().flatten();

    for cap_res in re_emp_data.captures_iter(data) {
        if let Ok(caps) = cap_res {
            if let Some(m) = caps.get(1) {
                let data_emp = m.as_str().trim();
                let mut employee = Employee::new();
                employee.set_values(
                    data_emp,
                    &columns.columns_in_file,
                    date_period_caps.as_ref(),
                    patterns,
                );
                employees.push(employee);
            }
        }
    }
    employees
}

/// Registro patronal, mes y año del primer trabajador legible del documento.
fn clave_periodo_de(secciones: &[(Business, Vec<Employee>)]) -> Option<ClavePeriodo> {
    let (biz, emps) = secciones.iter().find(|(_, e)| !e.is_empty())?;
    let primero = emps.first()?;
    let mes = month_to_num(primero.mes_periodo.as_deref().unwrap_or("ENERO"));
    let anio = primero.anio_periodo.as_deref()?.trim().parse::<i32>().ok()?;
    if !(1..=12).contains(&mes) {
        return None;
    }
    Some(ClavePeriodo {
        rp: canonical_reg(biz.registro_patronal.as_deref().unwrap_or("")),
        mes,
        anio,
    })
}

fn normalize_ascii_lower(s: &str) -> String {
    s.chars()
        .filter(|c| !('\u{0300}'..='\u{036f}').contains(c) && *c != '\u{feff}')
        .map(|c| match c {
            'á' | 'à' | 'ä' | 'â' | 'Á' | 'À' | 'Ä' | 'Â' => 'a',
            'é' | 'è' | 'ë' | 'ê' | 'É' | 'È' | 'Ë' | 'Ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' | 'Í' | 'Ì' | 'Ï' | 'Î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'Ó' | 'Ò' | 'Ö' | 'Ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' | 'Ú' | 'Ù' | 'Ü' | 'Û' => 'u',
            'ñ' | 'Ñ' => 'n',
            other => other.to_ascii_lowercase(),
        })
        .collect()
}

fn canonical_mes_key(mes: &str) -> String {
    let clean = normalize_ascii_lower(mes);
    let trimmed = clean.trim();
    let num = crate::cedulas::business::mes_to_periodo_int(trimmed);
    if (1..=12).contains(&num) {
        format!("{:02}", num)
    } else {
        trimmed.to_uppercase()
    }
}

pub fn canonical_reg(reg: &str) -> String {
    reg.chars()
        .filter(|c| c.is_alphanumeric())
        .collect::<String>()
        .to_uppercase()
}

pub fn canonical_razon(razon: &str) -> String {
    razon
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_uppercase()
}

pub fn process_cedulas(
    input_paths: &[PathBuf],
    output_excel_path: &Path,
    temp_dir: &Path,
    progress_callback: impl Fn(usize, usize, &str) + Send + Sync,
) -> Result<CedulasProcessResult, String> {
    let cancelar = AtomicBool::new(false);
    process_cedulas_con(
        input_paths,
        output_excel_path,
        temp_dir,
        progress_callback,
        &|_| {},
        &cancelar,
    )
}

/// Variante de [`process_cedulas`] con avance de OCR/descarga y cancelación.
pub fn process_cedulas_con(
    input_paths: &[PathBuf],
    output_excel_path: &Path,
    temp_dir: &Path,
    progress_callback: impl Fn(usize, usize, &str) + Send + Sync,
    avance_ocr: &(dyn Fn(AvanceOcr) + Send + Sync),
    cancelar: &AtomicBool,
) -> Result<CedulasProcessResult, String> {
    let error_lector_lote: Mutex<Option<ErrorOcr>> = Mutex::new(None);
    process_cedulas_interno(
        input_paths,
        output_excel_path,
        temp_dir,
        &progress_callback,
        &|bytes| extraer_en_lote(bytes, avance_ocr, cancelar, &error_lector_lote),
        true,
    )
}

#[cfg(test)]
pub(crate) fn process_cedulas_con_lector(
    input_paths: &[PathBuf],
    output_excel_path: &Path,
    temp_dir: &Path,
    lector: &(dyn Fn(&[u8], &[usize], &dyn Fn(AvanceOcr), &AtomicBool) -> Result<LecturaOcr, ErrorOcr>
          + Send
          + Sync),
    cancelar: &AtomicBool,
) -> Result<CedulasProcessResult, String> {
    let error_lector_lote: Mutex<Option<ErrorOcr>> = Mutex::new(None);
    let noop = |_: usize, _: usize, _: &str| {};
    process_cedulas_interno(
        input_paths,
        output_excel_path,
        temp_dir,
        &noop,
        &|bytes| extraer_en_lote_con_lector(bytes, lector, &|_| {}, cancelar, &error_lector_lote),
        false,
    )
}

fn process_cedulas_interno(
    input_paths: &[PathBuf],
    output_excel_path: &Path,
    temp_dir: &Path,
    progress_callback: &(dyn Fn(usize, usize, &str) + Send + Sync),
    extractor: &(dyn Fn(&[u8]) -> Result<TextoExtraido, String> + Send + Sync),
    guardar_en_bd: bool,
) -> Result<CedulasProcessResult, String> {
    progress_callback(0, 0, "Buscando y extrayendo cédulas PDF (procesamiento 100% local)...");

    let pdf_files = collect_or_extract_files(input_paths, "pdf", temp_dir, Some(progress_callback))?;

    if pdf_files.is_empty() {
        return Ok(CedulasProcessResult {
            total_files: 0,
            valid_count: 0,
            duplicate_count: 0,
            invalid_count: 0,
            invalid_items: Vec::new(),
            excel_path: None,
            error_guardado: None,
            archivos_escaneados: 0,
        });
    }

    let total_files = pdf_files.len();
    progress_callback(
        0,
        total_files,
        &format!("Se encontraron {} archivos PDF. Analizando localmente en paralelo (sin peticiones web)...", total_files),
    );

    let patterns = Arc::new(
        initialize_patterns().map_err(|e| format!("Error compilando expresiones regulares OCR: {}", e))?,
    );

    let completed_counter = AtomicUsize::new(0);
    let valid_counter = AtomicUsize::new(0);
    let invalid_counter = AtomicUsize::new(0);

    // Dedicated Rayon ThreadPool for Cédulas to run 100% independently from Nóminas
    let num_threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(num_threads)
        .thread_name(|i| format!("cedulas-pool-{}", i))
        .stack_size(crate::proteccion::STACK_HILOS_TRABAJO)
        .build()
        .map_err(|e| format!("Error creando thread pool para cédulas: {}", e))?;

    let parse_results: Vec<Result<(String, Vec<(Business, Vec<Employee>)>, TipoDocumentoCedula, bool), UnprocessedCedula>> = pool.install(|| {
        pdf_files
            .par_iter()
            .map(|pdf_path| {
                let file_display_name = pdf_path
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| pdf_path.to_string_lossy().into_owned());

                // Cuerpo protegido: un PDF que provoque pánico no debe tumbar el lote
                let nombre_panic = file_display_name.clone();
                let resultado_pdf = crate::proteccion::ejecutar_protegido("procesamiento de cédula", || {
                // 1. Extraer texto digital y, solo si hay páginas escaneadas, usar OCR
                let bytes = match std::fs::read(pdf_path) {
                    Ok(b) => b,
                    Err(e) => {
                        invalid_counter.fetch_add(1, Ordering::Relaxed);
                        let cur = completed_counter.fetch_add(1, Ordering::Relaxed) + 1;
                        let val = valid_counter.load(Ordering::Relaxed);
                        let rem = total_files.saturating_sub(cur);
                        progress_callback(cur, total_files, &format!("{}/{} analizadas ({} válidas SUA | Faltan {})", cur, total_files, val, rem));
                        return Err(UnprocessedCedula {
                            filename: file_display_name,
                            registro_patronal: "N/D".to_string(),
                            razon_social: "N/D".to_string(),
                            identifier: "DOCUMENTO".to_string(),
                            periodo: "N/D".to_string(),
                            category: "ERROR DE LECTURA".to_string(),
                            reason: format!("No se pudo leer el archivo PDF: {}", e),
                        });
                    }
                };
                let extraido = match extractor(&bytes) {
                    Ok(t) => t,
                    Err(e) => {
                        invalid_counter.fetch_add(1, Ordering::Relaxed);
                        let cur = completed_counter.fetch_add(1, Ordering::Relaxed) + 1;
                        let val = valid_counter.load(Ordering::Relaxed);
                        let rem = total_files.saturating_sub(cur);
                        progress_callback(cur, total_files, &format!("{}/{} analizadas ({} válidas SUA | Faltan {})", cur, total_files, val, rem));
                        return Err(UnprocessedCedula {
                            filename: file_display_name,
                            registro_patronal: "N/D".to_string(),
                            razon_social: "N/D".to_string(),
                            identifier: "DOCUMENTO".to_string(),
                            periodo: "N/D".to_string(),
                            category: "ERROR DE LECTURA".to_string(),
                            reason: format!("Error al extraer texto con layout: {}", e),
                        });
                    }
                };

                let uso_ocr = extraido.paginas_ocr > 0;
                if let Some(ref err_ocr) = extraido.error_ocr {
                    if !uso_ocr {
                        invalid_counter.fetch_add(1, Ordering::Relaxed);
                        let cur = completed_counter.fetch_add(1, Ordering::Relaxed) + 1;
                        let val = valid_counter.load(Ordering::Relaxed);
                        let rem = total_files.saturating_sub(cur);
                        progress_callback(cur, total_files, &format!("{}/{} analizadas ({} válidas SUA | Faltan {})", cur, total_files, val, rem));
                        let category = match extraido.error_ocr_detalle {
                            Some(ErrorOcr::Cancelado) => "OCR CANCELADO",
                            Some(ErrorOcr::NoDisponible) => "OCR NO DISPONIBLE",
                            Some(ErrorOcr::FaltaInstalar) => "FALTA LECTOR OCR",
                            _ => "ERROR OCR",
                        };
                        return Err(UnprocessedCedula {
                            filename: file_display_name,
                            registro_patronal: "N/D".to_string(),
                            razon_social: "N/D".to_string(),
                            identifier: "DOCUMENTO".to_string(),
                            periodo: "N/D".to_string(),
                            category: category.to_string(),
                            reason: err_ocr.clone(),
                        });
                    }
                }
                let raw_text = extraido.texto;

                // 2. Check for empty text / scanned PDF
                let trimmed_text = raw_text.trim();
                if trimmed_text.is_empty() || trimmed_text.len() < 50 {
                    invalid_counter.fetch_add(1, Ordering::Relaxed);
                    let cur = completed_counter.fetch_add(1, Ordering::Relaxed) + 1;
                    let val = valid_counter.load(Ordering::Relaxed);
                    let rem = total_files.saturating_sub(cur);
                    progress_callback(cur, total_files, &format!("{}/{} analizadas ({} válidas SUA | Faltan {})", cur, total_files, val, rem));
                    let reason = if uso_ocr {
                        MOTIVO_OCR_SIN_FORMATO.to_string()
                    } else {
                        "El archivo PDF no contiene texto legible (posible documento escaneado o imagen sin capa OCR)".to_string()
                    };
                    return Err(UnprocessedCedula {
                        filename: file_display_name,
                        registro_patronal: "N/D".to_string(),
                        razon_social: "N/D".to_string(),
                        identifier: "DOCUMENTO".to_string(),
                        periodo: "N/D".to_string(),
                        category: if uso_ocr { "SIN TRABAJADORES" } else { "SIN TEXTO OCR" }.to_string(),
                        reason,
                    });
                }

                // 3. Clasificación única del documento (ver `cedulas::clasificacion`)
                let tipo = crate::cedulas::clasificacion::clasificar_documento(&raw_text);
                if !tipo.es_cargable() {
                    invalid_counter.fetch_add(1, Ordering::Relaxed);
                    let cur = completed_counter.fetch_add(1, Ordering::Relaxed) + 1;
                    let val = valid_counter.load(Ordering::Relaxed);
                    let rem = total_files.saturating_sub(cur);
                    progress_callback(cur, total_files, &format!("{}/{} analizadas ({} válidas SUA | Faltan {})", cur, total_files, val, rem));
                    let reason = if uso_ocr
                        && matches!(tipo, TipoDocumentoCedula::Otro | TipoDocumentoCedula::SinTexto)
                    {
                        MOTIVO_OCR_SIN_FORMATO.to_string()
                    } else {
                        tipo.motivo().to_string()
                    };
                    return Err(UnprocessedCedula {
                        filename: file_display_name,
                        registro_patronal: "N/D".to_string(),
                        razon_social: "N/D".to_string(),
                        identifier: "DOCUMENTO".to_string(),
                        periodo: "N/D".to_string(),
                        category: tipo.categoria().to_string(),
                        reason,
                    });
                }
                if tipo == TipoDocumentoCedula::Ema {
                    match crate::cedulas::ema::parse_ema_document(&raw_text, &file_display_name) {
                        Ok((biz, emps)) => {
                            valid_counter.fetch_add(1, Ordering::Relaxed);
                            let cur = completed_counter.fetch_add(1, Ordering::Relaxed) + 1;
                            let val = valid_counter.load(Ordering::Relaxed);
                            let rem = total_files.saturating_sub(cur);
                            progress_callback(
                                cur,
                                total_files,
                                &format!("{}/{} analizadas ({} válidas SUA/EMA | Faltan {})", cur, total_files, val, rem),
                            );
                            return Ok((file_display_name, vec![(biz, emps)], tipo, uso_ocr));
                        }
                        Err(e) => {
                            invalid_counter.fetch_add(1, Ordering::Relaxed);
                            let cur = completed_counter.fetch_add(1, Ordering::Relaxed) + 1;
                            let val = valid_counter.load(Ordering::Relaxed);
                            let rem = total_files.saturating_sub(cur);
                            progress_callback(cur, total_files, &format!("{}/{} analizadas ({} válidas | Faltan {})", cur, total_files, val, rem));
                            return Err(UnprocessedCedula {
                                filename: file_display_name,
                                registro_patronal: "N/D".to_string(),
                                razon_social: "N/D".to_string(),
                                identifier: "DOCUMENTO EMA".to_string(),
                                periodo: "N/D".to_string(),
                                category: "ERROR PARSEO EMA".to_string(),
                                reason: if uso_ocr { MOTIVO_OCR_SIN_FORMATO.to_string() } else { e },
                            });
                        }
                    }
                }

                // 4. Split into pages and clean
                let mut pages: Vec<String> = raw_text.split('\x0c').map(|s| s.to_string()).collect();
                if let Some(last) = pages.last() {
                    if last.trim().is_empty() {
                        pages.pop();
                    }
                }

                pages.par_iter_mut().for_each(|page| {
                    *page = clean_text(&page.to_lowercase(), &patterns);
                });

                // 5. Extract per-page / per-chunk business and employees, handling multi-company or multi-registration PDFs
                let mut pdf_sections: Vec<(Business, Vec<Employee>)> = Vec::new();
                let mut current_biz = Business::new();
                let mut current_emps = Vec::new();

                for page in &pages {
                    // Check if multiple registro patronal headers exist within this single page
                    let header_positions: Vec<usize> = patterns
                        .business_registro_patronal
                        .find_iter(page)
                        .filter_map(|m| m.ok().map(|mat| mat.start()))
                        .collect();

                    let chunks: Vec<&str> = if header_positions.len() > 1 {
                        let mut chs = Vec::new();
                        for i in 0..header_positions.len() {
                            let start = if i == 0 { 0 } else { header_positions[i] };
                            let end = if i + 1 < header_positions.len() { header_positions[i + 1] } else { page.len() };
                            chs.push(&page[start..end]);
                        }
                        chs
                    } else {
                        vec![page.as_str()]
                    };

                    for chunk in chunks {
                        let mut chunk_biz = Business::new();
                        chunk_biz.extract_from_page(chunk, &patterns);

                        let has_new_reg = match (&chunk_biz.registro_patronal, &current_biz.registro_patronal) {
                            (Some(new_r), Some(curr_r)) => canonical_reg(new_r) != canonical_reg(curr_r),
                            (Some(_), None) => true,
                            _ => false,
                        };

                        let has_new_razon = match (&chunk_biz.razon_social, &current_biz.razon_social) {
                            (Some(new_rz), Some(curr_rz)) => canonical_razon(new_rz) != canonical_razon(curr_rz),
                            (Some(_), None) => true,
                            _ => false,
                        };

                        let is_new_section = (has_new_reg || has_new_razon)
                            && (current_biz.registro_patronal.is_some() || current_biz.razon_social.is_some());

                        if is_new_section {
                            if !current_emps.is_empty() {
                                pdf_sections.push((current_biz.clone(), current_emps));
                                current_emps = Vec::new();
                            }
                            let mut new_biz = chunk_biz.clone();
                            if new_biz.razon_social.is_none() {
                                new_biz.razon_social = current_biz.razon_social.clone();
                            }
                            if new_biz.delegacion.is_none() {
                                new_biz.delegacion = current_biz.delegacion.clone();
                                new_biz.codigo_delegacion = current_biz.codigo_delegacion.clone();
                            }
                            if new_biz.subdelegacion.is_none() {
                                new_biz.subdelegacion = current_biz.subdelegacion.clone();
                                new_biz.codigo_subdelegacion = current_biz.codigo_subdelegacion.clone();
                            }
                            current_biz = new_biz;
                        } else {
                            current_biz.merge_with(&chunk_biz, &file_display_name);
                        }

                        let emps = get_employee_data(chunk, &patterns);
                        current_emps.extend(emps);
                    }
                }

                if !current_emps.is_empty() {
                    pdf_sections.push((current_biz, current_emps));
                }

                if pdf_sections.is_empty() || pdf_sections.iter().all(|(_, emps)| emps.is_empty()) {
                    invalid_counter.fetch_add(1, Ordering::Relaxed);
                    let cur = completed_counter.fetch_add(1, Ordering::Relaxed) + 1;
                    let val = valid_counter.load(Ordering::Relaxed);
                    let rem = total_files.saturating_sub(cur);
                    progress_callback(cur, total_files, &format!("{}/{} analizadas ({} válidas SUA | Faltan {})", cur, total_files, val, rem));
                    return Err(UnprocessedCedula {
                        filename: file_display_name,
                        registro_patronal: "N/D".to_string(),
                        razon_social: "N/D".to_string(),
                        identifier: "DOCUMENTO".to_string(),
                        periodo: "N/D".to_string(),
                        category: "SIN TRABAJADORES".to_string(),
                        reason: if uso_ocr {
                            MOTIVO_OCR_SIN_FORMATO.to_string()
                        } else {
                            "No se pudieron extraer registros de trabajadores válidos en la cédula (posible formato incompatible o resumen sin desglose)".to_string()
                        },
                    });
                }

                valid_counter.fetch_add(1, Ordering::Relaxed);
                let cur = completed_counter.fetch_add(1, Ordering::Relaxed) + 1;
                let val = valid_counter.load(Ordering::Relaxed);
                let rem = total_files.saturating_sub(cur);
                progress_callback(
                    cur,
                    total_files,
                    &format!("{}/{} analizadas localmente ({} válidas SUA | Faltan {})", cur, total_files, val, rem),
                );

                Ok((file_display_name, pdf_sections, tipo, uso_ocr))
                });
                match resultado_pdf {
                    Ok(r) => r,
                    Err(msg) => {
                        invalid_counter.fetch_add(1, Ordering::Relaxed);
                        let cur = completed_counter.fetch_add(1, Ordering::Relaxed) + 1;
                        let val = valid_counter.load(Ordering::Relaxed);
                        let rem = total_files.saturating_sub(cur);
                        progress_callback(cur, total_files, &format!("{}/{} analizadas ({} válidas SUA | Faltan {})", cur, total_files, val, rem));
                        Err(UnprocessedCedula {
                            filename: nombre_panic,
                            registro_patronal: "N/D".to_string(),
                            razon_social: "N/D".to_string(),
                            identifier: "DOCUMENTO".to_string(),
                            periodo: "N/D".to_string(),
                            category: "ERROR INTERNO".to_string(),
                            reason: msg,
                        })
                    }
                }
            })
            .collect()
    });

    let mut grouped_businesses: HashMap<String, Business> = HashMap::new();
    let mut invalid_items = Vec::new();
    let mut valid_count = 0;
    let mut archivos_escaneados = 0usize;
    let mut duplicate_count = 0;
    let mut seen_workers: HashSet<(String, String)> = HashSet::new();

    // Extemporáneas: no se cargan si el lote ya trae la oportuna del mismo registro patronal y mes.
    // Se decide antes de agrupar para que la extemporánea no mezcle ni duplique meses.
    let lote_decision: Vec<(TipoDocumentoCedula, Option<ClavePeriodo>)> = parse_results
        .iter()
        .map(|r| match r {
            Ok((_, secciones, tipo, _)) => (*tipo, clave_periodo_de(secciones)),
            Err(_) => (TipoDocumentoCedula::Otro, None),
        })
        .collect();
    let motivos_descarte = motivos_descarte_extemporaneas(&lote_decision);

    for (res, motivo_descarte) in parse_results.into_iter().zip(motivos_descarte) {
        if let (Ok((file_display_name, _, _, _)), Some(motivo)) = (&res, &motivo_descarte) {
            invalid_items.push(UnprocessedCedula {
                filename: file_display_name.clone(),
                registro_patronal: "N/D".to_string(),
                razon_social: "N/D".to_string(),
                identifier: "DOCUMENTO".to_string(),
                periodo: "N/D".to_string(),
                category: TipoDocumentoCedula::Extemporanea.categoria().to_string(),
                reason: motivo.clone(),
            });
            continue;
        }
        match res {
            Ok((file_display_name, sections, _, uso_ocr)) => {
                valid_count += 1;
                if uso_ocr {
                    archivos_escaneados += 1;
                }
                for (biz, emps) in sections {
                    // Grouping key: Primary is canonical registro_patronal, secondary is canonical razon_social
                    let reg_opt = biz.registro_patronal.as_deref().map(canonical_reg);
                    let razon_opt = biz.razon_social.as_deref().map(canonical_razon);

                    let key = match (reg_opt, razon_opt) {
                        (Some(r), _) if !r.is_empty() => r,
                        (_, Some(rz)) if !rz.is_empty() => rz,
                        _ => "DEFAULT_CEDULA".to_string(),
                    };

                    let entry = grouped_businesses.entry(key.clone()).or_insert_with(Business::new);
                    entry.merge_with(&biz, "");

                    for emp in emps {
                        let worker_id = emp
                            .no_seguro_social
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                            .or(emp.curp.as_deref())
                            .or(emp.nombre.as_deref())
                            .unwrap_or("UNKNOWN")
                            .trim()
                            .to_uppercase();
                        let mes_raw = emp.mes_periodo.as_deref().unwrap_or("").trim();
                        let mes_key = canonical_mes_key(mes_raw);
                        let anio = emp.anio_periodo.as_deref().unwrap_or("").trim();
                        let dedupe_key = format!("{}_{}_{}", worker_id, mes_key, anio);

                        if seen_workers.contains(&(key.clone(), dedupe_key.clone())) {
                            duplicate_count += 1;
                            let new_is_better = !emp.registro_obras.is_empty() || emp.rfc.is_some() || emp.curp.is_some();
                            if new_is_better {
                                if let Some(existing_emp) = entry.employees.iter_mut().find(|e| {
                                    let wid = e
                                        .no_seguro_social
                                        .as_deref()
                                        .filter(|s| !s.trim().is_empty())
                                        .or(e.curp.as_deref())
                                        .or(e.nombre.as_deref())
                                        .unwrap_or("UNKNOWN")
                                        .trim()
                                        .to_uppercase();
                                    let m = canonical_mes_key(e.mes_periodo.as_deref().unwrap_or(""));
                                    let a = e.anio_periodo.as_deref().unwrap_or("").trim();
                                    format!("{}_{}_{}", wid, m, a) == dedupe_key
                                }) {
                                    if existing_emp.registro_obras.is_empty() && (!emp.registro_obras.is_empty() || existing_emp.rfc.is_none()) {
                                        *existing_emp = emp.clone();
                                    }
                                }
                            }
                            invalid_items.push(UnprocessedCedula {
                                filename: file_display_name.clone(),
                                registro_patronal: biz.registro_patronal.clone().unwrap_or_else(|| "N/D".to_string()),
                                razon_social: biz.razon_social.clone().unwrap_or_else(|| "N/D".to_string()),
                                identifier: worker_id,
                                periodo: if mes_raw.is_empty() && anio.is_empty() { "N/D".to_string() } else { format!("{}/{}", mes_raw, anio) },
                                category: "TRABAJADOR DUPLICADO".to_string(),
                                reason: "Registro de trabajador y periodo ya procesados previamente con el mismo NSS (descartado para evitar duplicados)".to_string(),
                            });
                        } else {
                            seen_workers.insert((key.clone(), dedupe_key));
                            entry.employees.push(emp);
                        }
                    }
                }
            }
            Err(inv) => {
                invalid_items.push(inv);
            }
        }
    }

    let mut generated_excel_path = None;
    let mut error_guardado: Option<String> = None;
    if total_files > 0 {
        progress_callback(
            total_files,
            total_files,
            "Generando reporte Excel de cédulas...",
        );

        if let Some(parent) = output_excel_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }

        // Sort employee data across all businesses in parallel
        pool.install(|| {
            grouped_businesses.par_iter_mut().for_each(|(_key, biz)| {
                biz.sort_employee_data();
            });
        });

        let mut keys: Vec<String> = grouped_businesses.keys().cloned().collect();
        keys.sort();

        let mut existing_sheet_names = HashSet::new();
        let mut sheets: Vec<(String, Business)> = Vec::new();

        for key in keys {
            if let Some(biz) = grouped_businesses.remove(&key) {
                if biz.employees.is_empty() {
                    continue;
                }
                let sheet_name = crate::cedulas::excel::make_cedula_sheet_name(
                    biz.razon_social.as_deref(),
                    biz.registro_patronal.as_deref(),
                    &mut existing_sheet_names,
                );
                sheets.push((sheet_name, biz));
            }
        }

        let valid_workers: usize = sheets.iter().map(|(_, b)| b.employees.len()).sum();
        let total_cuotas: f64 = sheets
            .iter()
            .flat_map(|(_, b)| &b.employees)
            .flat_map(|e| &e.data_employee)
            .filter_map(|d| d.subtotal)
            .sum();

        let stats = CedulasStats {
            total_files,
            valid_files: valid_count,
            valid_workers,
            duplicate_workers: duplicate_count,
            invalid_files: invalid_items.iter().filter(|i| i.category != "TRABAJADOR DUPLICADO").count(),
            total_cuotas,
        };

        let system_lang = crate::cedulas::excel::detect_system_language();
        let mut excel = Excel::new(&output_excel_path.to_string_lossy());
        excel
            .create_excel_full(&sheets, &invalid_items, &stats, system_lang)
            .map_err(|e| format!("Error creando archivo Excel de Cédulas: {}", e))?;

        generated_excel_path = Some(output_excel_path.to_path_buf());

        // Guardar en la base de datos PostgreSQL de manera concurrente
        if guardar_en_bd && !sheets.is_empty() {
            let total_workers = valid_workers;
            progress_callback(
                0,
                total_workers,
                "Preparando el guardado de las cédulas…",
            );

            match crate::db::create_client() {
                Ok(mut client) => {
                    progress_callback(
                        0,
                        total_workers,
                        "Guardando cédulas…",
                    );

                    let biz_list: Vec<Business> = sheets.iter().map(|(_, b)| b.clone()).collect();
                    match crate::db::save_cedulas_to_db(&mut client, &biz_list) {
                        Ok(db_stats) => {
                            log::info!(
                                "Cédulas guardadas: {} liquidaciones, {} detalles, {} vinculaciones obras, {} empleados, {} registros obras",
                                db_stats.liquidaciones_guardadas,
                                db_stats.detalles_guardados,
                                db_stats.vinculaciones_guardadas,
                                db_stats.empleados_guardados,
                                db_stats.registros_obras_guardados
                            );
                            for err in &db_stats.errores {
                                log::warn!("Advertencia al guardar cédula en BD: {}", err);
                            }
                            // La interfaz debe mostrar el fallo: no basta con el log.
                            if !db_stats.errores.is_empty() {
                                let primeros = db_stats.errores.iter().take(3).cloned().collect::<Vec<_>>().join("; ");
                                error_guardado = Some(if db_stats.liquidaciones_guardadas == 0 {
                                    format!("No se guardó ninguna liquidación: {primeros}")
                                } else {
                                    format!(
                                        "Se guardaron {} liquidaciones, pero {} no se pudieron guardar: {primeros}",
                                        db_stats.liquidaciones_guardadas,
                                        db_stats.errores.len()
                                    )
                                });
                            }
                        }
                        Err(e) => {
                            log::error!("Error al guardar cédulas en PostgreSQL: {}", e);
                            error_guardado = Some(format!("No se guardó ninguna liquidación: {e}"));
                        }
                    }
                }
                Err(e) => {
                    log::warn!("No se pudo conectar a PostgreSQL para guardar cédulas: {}", e);
                    error_guardado = Some(format!("Sin conexión con la base de datos: {e}"));
                }
            }

            progress_callback(
                total_workers,
                total_workers,
                "Cédulas guardadas.",
            );
        }
    }

    Ok(CedulasProcessResult {
        total_files,
        valid_count,
        duplicate_count,
        invalid_count: invalid_items.len(),
        invalid_items,
        excel_path: generated_excel_path,
        error_guardado,
        archivos_escaneados,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_canonical_reg() {
        assert_eq!(canonical_reg("A00_00102_10_2"), "A0000102102");
        assert_eq!(canonical_reg("A00-00102-10-2"), "A0000102102");
        assert_eq!(canonical_reg("a00 00102 10 2"), "A0000102102");
        assert_eq!(canonical_reg("A0000102102"), "A0000102102");

        // Different registration numbers must not match
        assert_ne!(canonical_reg("A00-00102-10-2"), canonical_reg("A00-00103-10-3"));
    }

    #[test]
    fn test_canonical_razon() {
        assert_eq!(canonical_razon("ALBORADA DE MEXICO SA DE CV"), "ALBORADA DE MEXICO SA DE CV");
        assert_eq!(canonical_razon("  alborada   de   mexico,   s.a. de c.v. "), "ALBORADA DE MEXICO SA DE CV");
    }

    #[test]
    fn test_multi_patronal_sheet_creation() {
        let mut grouped: HashMap<String, Business> = HashMap::new();

        // Business 1: Alborada Reg 1
        let mut b1 = Business::new();
        b1.razon_social = Some("ALBORADA DE MEXICO SA DE CV".to_string());
        b1.registro_patronal = Some("A00-00102-10-2".to_string());
        let mut emp1 = Employee::new();
        emp1.nombre = Some("JUAN PEREZ".to_string());
        b1.employees.push(emp1);

        // Business 2: Same company Alborada, but Reg 2
        let mut b2 = Business::new();
        b2.razon_social = Some("ALBORADA DE MEXICO SA DE CV".to_string());
        b2.registro_patronal = Some("A00_00103_10_3".to_string());
        let mut emp2 = Employee::new();
        emp2.nombre = Some("PEDRO GOMEZ".to_string());
        b2.employees.push(emp2);

        // Business 3: Bruma Reg 3
        let mut b3 = Business::new();
        b3.razon_social = Some("BRUMA CORP".to_string());
        b3.registro_patronal = Some("A00-00104-10-4".to_string());
        let mut emp3 = Employee::new();
        emp3.nombre = Some("CARLOS RUIZ".to_string());
        b3.employees.push(emp3);

        grouped.insert(canonical_reg("A00-00102-10-2"), b1);
        grouped.insert(canonical_reg("A00_00103_10_3"), b2);
        grouped.insert(canonical_reg("A00-00104-10-4"), b3);

        assert_eq!(grouped.len(), 3);

        let mut existing_names = HashSet::new();
        let mut sheet_names = Vec::new();

        for biz in grouped.values() {
            let name = crate::cedulas::excel::make_cedula_sheet_name(
                biz.razon_social.as_deref(),
                biz.registro_patronal.as_deref(),
                &mut existing_names,
            );
            sheet_names.push(name);
        }

        assert_eq!(sheet_names.len(), 3);
        assert!(sheet_names.iter().any(|s| s.contains("alborada") && s.contains("00102")));
        assert!(sheet_names.iter().any(|s| s.contains("alborada") && s.contains("00103")));
        assert!(sheet_names.iter().any(|s| s.contains("bruma") && s.contains("00104")));
    }

    #[test]
    fn test_cedula_worker_deduplication() {
        let mut seen_workers: HashSet<(String, String)> = HashSet::new();
        let key = "A0000102102".to_string();

        let mut emp1 = Employee::new();
        emp1.no_seguro_social = Some("12345678901".to_string());
        emp1.mes_periodo = Some("01".to_string());
        emp1.anio_periodo = Some("2024".to_string());

        let mut emp2 = Employee::new();
        emp2.no_seguro_social = Some("12345678901".to_string());
        emp2.mes_periodo = Some("01".to_string());
        emp2.anio_periodo = Some("2024".to_string());

        let mut emp3 = Employee::new();
        emp3.no_seguro_social = Some("98765432100".to_string());
        emp3.mes_periodo = Some("01".to_string());
        emp3.anio_periodo = Some("2024".to_string());

        let emps = vec![emp1, emp2, emp3];
        let mut valid_emps = Vec::new();
        let mut duplicate_count = 0;

        for emp in emps {
            let worker_id = emp.no_seguro_social.as_deref().unwrap();
            let mes = emp.mes_periodo.as_deref().unwrap();
            let anio = emp.anio_periodo.as_deref().unwrap();
            let dedupe_key = format!("{}_{}_{}", worker_id, mes, anio);

            if seen_workers.contains(&(key.clone(), dedupe_key.clone())) {
                duplicate_count += 1;
            } else {
                seen_workers.insert((key.clone(), dedupe_key));
                valid_emps.push(emp);
            }
        }

        assert_eq!(valid_emps.len(), 2);
        assert_eq!(duplicate_count, 1);
    }

    #[test]
    fn test_business_curp_extraction() {
        let patterns = crate::cedulas::regex_expressions::initialize_patterns().unwrap();
        let mut b = Business::new();
        let page_text = "NOMBRE O RAZÓN SOCIAL: JUAN PEREZ GARCIA\nRFC: PEGJ800101XYZ\nCURP: PEGJ800101HDFRRN01\nDOMICILIO: AV INSURGENTES 123\nCÓDIGO POSTAL: 06700\nACTIVIDAD: CONSTRUCCION\nENTIDAD: CIUDAD DE MEXICO\n";
        b.extract_from_page(page_text, &patterns);

        assert_eq!(b.curp.as_deref(), Some("PEGJ800101HDFRRN01"));
        assert_eq!(b.razon_social.as_deref(), Some("JUAN PEREZ GARCIA"));
        assert_eq!(b.rfc.as_deref(), Some("PEGJ800101XYZ"));
        assert_eq!(b.codigo_postal.as_deref(), Some("06700"));

        let mut b_no_curp = Business::new();
        let page_moral = "NOMBRE O RAZÓN SOCIAL: EMPRESA SA DE CV\nRFC: EMP900101XYZ\nDOMICILIO: AV JUAREZ 456\n";
        b_no_curp.extract_from_page(page_moral, &patterns);
        assert_eq!(b_no_curp.curp, None);
    }

    #[test]
    fn test_normalize_ascii_lower_and_canonical_mes_key() {
        // NFD (combining acute accent U+0301) y NFC deben producir exactamente la misma clave
        let nfd = "Ce\u{0301}dula de Determinacio\u{0301}n de Cuotas";
        let nfc = "Cédula de Determinación de Cuotas";
        assert_eq!(normalize_ascii_lower(nfd), "cedula de determinacion de cuotas");
        assert_eq!(normalize_ascii_lower(nfc), "cedula de determinacion de cuotas");

        assert_eq!(canonical_mes_key("  Enero\r\n"), "01");
        assert_eq!(canonical_mes_key("01"), "01");
        assert_eq!(canonical_mes_key("1"), "01");
        assert_eq!(canonical_mes_key("SEPTIEMBRE"), "09");
        assert_eq!(canonical_mes_key("Setiembre "), "09");
    }

    #[test]
    fn ocr_escaneado_sin_trabajadores_reporta_motivo_exacto_y_digital_no_arranca_lector() {
        let tmp = tempfile::tempdir().unwrap();
        let digital = tmp.path().join("digital.pdf");
        let escaneado = tmp.path().join("escaneado.pdf");
        let salida = tmp.path().join("out.xlsx");

        let pdf_dig = crate::cedulas::pdf_extractor::construir_pdf_prueba(
            None,
            Some("Documento digital de prueba que no es cedula SUA"),
        );
        let pdf_esc = crate::cedulas::pdf_extractor::construir_pdf_prueba(
            Some(mupdf::Rect::new(0.0, 0.0, 595.0, 842.0)),
            None,
        );
        std::fs::write(&digital, pdf_dig).unwrap();
        std::fs::write(&escaneado, pdf_esc).unwrap();

        let llamadas = AtomicUsize::new(0);
        let cancelar = AtomicBool::new(false);
        let lector_falso = |_pdf: &[u8], paginas: &[usize], _av: &dyn Fn(AvanceOcr), _c: &AtomicBool| {
            llamadas.fetch_add(1, Ordering::Relaxed);
            Ok(LecturaOcr {
                paginas: paginas
                    .iter()
                    .map(|&idx| crate::ocr::protocolo::PaginaOcr {
                        indice: idx,
                        ancho_pt: 595.0,
                        alto_pt: 842.0,
                        letras: "Texto irreconocible leido por OCR en prueba"
                            .chars()
                            .enumerate()
                            .map(|(i, ch)| crate::ocr::protocolo::LetraOcr {
                                texto: ch.to_string(),
                                x0: i as f32 * 5.0,
                                x1: (i + 1) as f32 * 5.0,
                                linea_base: 20.0,
                                confianza: 0.95,
                                caja: 0,
                                alto: 8.0,
                            })
                            .collect(),
                    })
                    .collect(),
                procesador: "CPU".to_string(),
            })
        };

        // 1. Solo digital -> lector nunca invocado
        let _ = process_cedulas_con_lector(
            std::slice::from_ref(&digital),
            &salida,
            tmp.path(),
            &lector_falso,
            &cancelar,
        )
        .unwrap();
        assert_eq!(llamadas.load(Ordering::Relaxed), 0);

        // 2. Escaneado sin formato reconocible -> motivo exacto
        let res_esc = process_cedulas_con_lector(
            std::slice::from_ref(&escaneado),
            &salida,
            tmp.path(),
            &lector_falso,
            &cancelar,
        )
        .unwrap();
        assert_eq!(llamadas.load(Ordering::Relaxed), 1);
        assert!(
            res_esc
                .invalid_items
                .iter()
                .any(|it| it.reason == MOTIVO_OCR_SIN_FORMATO),
            "no se encontró motivo exacto en {:?}",
            res_esc.invalid_items
        );
    }

    #[test]
    fn ocr_lector_ausente_y_cancelacion_en_lote_no_rompen() {
        let tmp = tempfile::tempdir().unwrap();
        let escaneado = tmp.path().join("escaneado.pdf");
        let salida = tmp.path().join("out.xlsx");
        let pdf_esc = crate::cedulas::pdf_extractor::construir_pdf_prueba(
            Some(mupdf::Rect::new(0.0, 0.0, 595.0, 842.0)),
            None,
        );
        std::fs::write(&escaneado, pdf_esc).unwrap();

        let cancelar = AtomicBool::new(false);
        let lector_falta = |_pdf: &[u8], _p: &[usize], _av: &dyn Fn(AvanceOcr), _c: &AtomicBool| {
            Err(ErrorOcr::FaltaInstalar)
        };
        let res_falta = process_cedulas_con_lector(
            std::slice::from_ref(&escaneado),
            &salida,
            tmp.path(),
            &lector_falta,
            &cancelar,
        )
        .unwrap();
        assert_eq!(res_falta.invalid_items.len(), 1);
        assert_eq!(res_falta.invalid_items[0].category, "FALTA LECTOR OCR");

        let cancelar_ya = AtomicBool::new(true);
        let res_canc = process_cedulas_con_lector(
            std::slice::from_ref(&escaneado),
            &salida,
            tmp.path(),
            &lector_falta,
            &cancelar_ya,
        )
        .unwrap();
        assert_eq!(res_canc.invalid_items.len(), 1);
        assert_eq!(res_canc.invalid_items[0].category, "OCR CANCELADO");
    }
}

