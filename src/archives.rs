use rayon::prelude::*;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use walkdir::WalkDir;

static EXTRACT_COUNTER: AtomicU64 = AtomicU64::new(0);

fn get_unique_temp_folder(temp_dir: &Path, prefix: &str) -> PathBuf {
    let id = EXTRACT_COUNTER.fetch_add(1, Ordering::Relaxed);
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    temp_dir.join(format!("{}_{}_{}_{}", prefix, std::process::id(), millis, id))
}

/// Collects or extracts all files with `target_extension` (e.g., "xml" or "pdf")
/// from a collection of paths that may include single files, directories, `.zip`, or `.rar` archives.
/// Processes multiple files and archives concurrently in parallel.
pub fn collect_or_extract_files(
    input_paths: &[PathBuf],
    target_extension: &str,
    temp_dir: &Path,
    progress_callback: Option<&(dyn Fn(usize, usize, &str) + Send + Sync)>,
) -> Result<Vec<PathBuf>, String> {
    let target_ext_lower = target_extension.to_lowercase();

    let results: Result<Vec<Vec<PathBuf>>, String> = input_paths
        .par_iter()
        .map(|path| {
            let mut collected = Vec::new();
            if !path.exists() {
                return Ok(collected);
            }

            if path.is_dir() {
                // Scan directory recursively for direct files and nested archives
                let mut dir_files = Vec::new();
                for entry in WalkDir::new(path).into_iter().flatten() {
                    if entry.file_type().is_file() {
                        let p = entry.path();
                        if let Some(ext) = p.extension().and_then(|s| s.to_str()) {
                            let ext_lower = ext.to_lowercase();
                            if ext_lower == target_ext_lower {
                                dir_files.push(p.to_path_buf());
                            } else if ext_lower == "zip" {
                                if let Ok(extracted) = extract_zip(p, &target_ext_lower, temp_dir, progress_callback) {
                                    dir_files.extend(extracted);
                                }
                            } else if ext_lower == "rar" {
                                if let Ok(extracted) = extract_rar(p, &target_ext_lower, temp_dir) {
                                    dir_files.extend(extracted);
                                }
                            }
                        }
                    }
                }
                return Ok(dir_files);
            }

            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_lowercase();

            if ext == target_ext_lower {
                collected.push(path.clone());
            } else if ext == "zip" {
                let extracted = extract_zip(path, &target_ext_lower, temp_dir, progress_callback)?;
                collected.extend(extracted);
            } else if ext == "rar" {
                let extracted = extract_rar(path, &target_ext_lower, temp_dir)?;
                collected.extend(extracted);
            }

            Ok(collected)
        })
        .collect();

    let all_files = results?.into_iter().flatten().collect();
    Ok(all_files)
}

fn extract_zip(
    zip_path: &Path,
    target_extension: &str,
    temp_dir: &Path,
    progress_callback: Option<&(dyn Fn(usize, usize, &str) + Send + Sync)>,
) -> Result<Vec<PathBuf>, String> {
    extract_zip_with_dest(zip_path, target_extension, temp_dir, progress_callback).map(|(_, files)| files)
}

pub fn extract_zip_with_dest(
    zip_path: &Path,
    target_extension: &str,
    temp_dir: &Path,
    progress_callback: Option<&(dyn Fn(usize, usize, &str) + Send + Sync)>,
) -> Result<(PathBuf, Vec<PathBuf>), String> {
    let zip_filename = zip_path.file_name().unwrap_or_default().to_string_lossy().into_owned();

    // 1. First pass: inspect central directory to find all matching entries
    let matching_entries: Vec<(usize, PathBuf)> = {
        let file = File::open(zip_path)
            .map_err(|e| format!("No se pudo abrir ZIP {}: {}", zip_filename, e))?;

        let mut archive = zip::ZipArchive::new(file)
            .map_err(|e| format!("Error leyendo contenido de ZIP {}: {}", zip_filename, e))?;

        let total_in_zip = archive.len();
        let mut list = Vec::new();

        for i in 0..total_in_zip {
            if let Ok(entry) = archive.by_index_raw(i) {
                if !entry.is_dir() {
                    if let Some(enclosed) = entry.enclosed_name() {
                        if let Some(ext) = enclosed.extension().and_then(|s| s.to_str()) {
                            if ext.eq_ignore_ascii_case(target_extension) {
                                list.push((i, enclosed.to_path_buf()));
                            }
                        }
                    }
                }
            }
        }
        list
    };

    if matching_entries.is_empty() {
        return Ok((temp_dir.to_path_buf(), Vec::new()));
    }

    let total_matching = matching_entries.len();
    let archive_stem = zip_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("zip_extract");
    let dest_folder = get_unique_temp_folder(temp_dir, archive_stem);
    fs::create_dir_all(&dest_folder)
        .map_err(|e| format!("Error creando carpeta temporal: {}", e))?;

    // 2. Extract entries in parallel across Rayon worker threads
    let extracted_counter = std::sync::atomic::AtomicUsize::new(0);

    // Chunk size balanced for CPU cache & thread utilization
    let chunk_size = (total_matching / rayon::current_num_threads().max(1)).clamp(8, 64);

    let extracted_chunks: Result<Vec<Vec<PathBuf>>, String> = matching_entries
        .par_chunks(chunk_size)
        .map(|chunk| {
            // Open a separate file handle per chunk/thread to allow full parallel seeking and decompression
            let file = File::open(zip_path)
                .map_err(|e| format!("Error abriendo ZIP en hilo de extracción: {}", e))?;
            let mut archive = zip::ZipArchive::new(file)
                .map_err(|e| format!("Error accediendo a ZIP en hilo de extracción: {}", e))?;

            let mut chunk_paths = Vec::with_capacity(chunk.len());

            for &(idx, ref enclosed_name) in chunk {
                let mut file_entry = archive
                    .by_index(idx)
                    .map_err(|e| format!("Error accediendo a archivo {} en ZIP: {}", idx, e))?;

                let outpath = docu_local::fs_util::unir_ruta_relativa(
                    &dest_folder,
                    &enclosed_name.to_string_lossy(),
                );
                if let Some(parent) = outpath.parent() {
                    if !parent.exists() {
                        let _ = fs::create_dir_all(parent);
                    }
                }

                {
                    let outfile_raw = File::create(&outpath).map_err(|e| {
                        format!("Error creando archivo extraído {:?}: {}", outpath, e)
                    })?;
                    let mut outfile = io::BufWriter::with_capacity(64 * 1024, outfile_raw);
                    io::copy(&mut file_entry, &mut outfile).map_err(|e| {
                        format!("Error escribiendo archivo extraído {:?}: {}", outpath, e)
                    })?;
                    use std::io::Write;
                    outfile.flush().map_err(|e| {
                        format!("Error finalizando archivo extraído {:?}: {}", outpath, e)
                    })?;
                    drop(outfile);
                }
                drop(file_entry);

                chunk_paths.push(outpath);

                let current = extracted_counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                if let Some(cb) = progress_callback {
                    if current % 40 == 0 || current == total_matching {
                        cb(
                            current,
                            total_matching,
                            &format!(
                                "Extrayendo {} archivos en paralelo: {}/{}...",
                                target_extension.to_uppercase(),
                                current,
                                total_matching
                            ),
                        );
                    }
                }
            }

            drop(archive);
            Ok(chunk_paths)
        })
        .collect();

    let all_extracted = extracted_chunks?.into_iter().flatten().collect();
    Ok((dest_folder, all_extracted))
}

fn get_7z_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    #[cfg(windows)]
    {
        for p in &[
            r"C:\Program Files\7-Zip\7z.exe",
            r"C:\Program Files (x86)\7-Zip\7z.exe",
        ] {
            let path = Path::new(p);
            if path.exists() {
                candidates.push(path.to_path_buf());
            }
        }
    }
    candidates.push(PathBuf::from("7z"));
    candidates
}

fn get_unrar_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    #[cfg(windows)]
    {
        for p in &[
            r"C:\Program Files\WinRAR\UnRAR.exe",
            r"C:\Program Files\WinRAR\WinRAR.exe",
            r"C:\Program Files (x86)\WinRAR\UnRAR.exe",
            r"C:\Program Files (x86)\WinRAR\WinRAR.exe",
        ] {
            let path = Path::new(p);
            if path.exists() {
                candidates.push(path.to_path_buf());
            }
        }
    }
    candidates.push(PathBuf::from("unrar"));
    candidates
}

fn create_archive_cmd(bin: &Path) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(bin);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    cmd
}

fn extract_rar(
    rar_path: &Path,
    target_extension: &str,
    temp_dir: &Path,
) -> Result<Vec<PathBuf>, String> {
    extract_rar_with_dest(rar_path, target_extension, temp_dir).map(|(_, files)| files)
}

/// Descomprime un RAR con la librería `unrar` integrada (no requiere 7z ni unrar instalados).
fn extraer_rar_integrado(rar_path: &Path, dest: &Path) -> Result<(), String> {
    let mut cursor = unrar::Archive::new(rar_path)
        .open_for_processing()
        .map_err(|e| format!("no se pudo abrir el RAR: {e}"))?;
    loop {
        let Some(header) = cursor
            .read_header()
            .map_err(|e| format!("error leyendo cabecera RAR: {e}"))?
        else {
            break;
        };
        cursor = if header.entry().is_file() {
            header
                .extract_with_base(dest)
                .map_err(|e| format!("error extrayendo entrada RAR: {e}"))?
        } else {
            header
                .skip()
                .map_err(|e| format!("error omitiendo entrada RAR: {e}"))?
        };
    }
    Ok(())
}

pub fn extract_rar_with_dest(
    rar_path: &Path,
    target_extension: &str,
    temp_dir: &Path,
) -> Result<(PathBuf, Vec<PathBuf>), String> {
    let archive_stem = rar_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("rar_extract");
    let dest_folder = get_unique_temp_folder(temp_dir, archive_stem);
    fs::create_dir_all(&dest_folder)
        .map_err(|e| format!("Error creando carpeta temporal: {}", e))?;

    let mut success = false;
    let mut executed_any = false;
    let mut last_error = String::new();
    let mut error_integrado = String::new();

    // 0. Extractor integrado (crate unrar): no depende de 7z ni unrar instalados
    match extraer_rar_integrado(rar_path, &dest_folder) {
        Ok(()) => {
            success = true;
            executed_any = true;
        }
        Err(e) => {
            log::warn!("Extractor RAR integrado falló, se intentan herramientas externas: {e}");
            error_integrado = e;
        }
    }

    // 1. Si el extractor integrado falló, probar 7z (PATH o carpetas estándar en Windows)
    if !success {
        for bin in get_7z_candidates() {
            let mut cmd = create_archive_cmd(&bin);
            cmd.arg("x")
                .arg("-y")
                .arg(format!("-o{}", dest_folder.display()))
                .arg(rar_path);

            if let Ok(out) = cmd.output() {
                executed_any = true;
                if out.status.success() {
                    success = true;
                    break;
                } else {
                    last_error = String::from_utf8_lossy(&out.stderr).to_string();
                }
            }
        }
    }

    // 2. Si falló 7z, probar unrar (PATH o WinRAR en Windows)
    if !success {
        for bin in get_unrar_candidates() {
            let mut cmd = create_archive_cmd(&bin);
            cmd.arg("x")
                .arg("-y")
                .arg(rar_path)
                .arg(&dest_folder);

            if let Ok(out) = cmd.output() {
                executed_any = true;
                if out.status.success() {
                    success = true;
                    break;
                } else {
                    last_error = String::from_utf8_lossy(&out.stderr).to_string();
                }
            }
        }
    }

    if !executed_any {
        return Err(format!(
            "No se encontró '7z' ni 'unrar' en el sistema (ni en PATH ni en directorios comunes de instalación) para descomprimir RAR {:?}. Extractor integrado: {}",
            rar_path.file_name().unwrap_or_default(),
            error_integrado.trim()
        ));
    }

    if !success {
        return Err(format!(
            "Falló la descompresión del archivo RAR {:?}. {}",
            rar_path.file_name().unwrap_or_default(),
            last_error.trim()
        ));
    }

    // Scan extracted files
    let mut extracted_paths = Vec::new();
    for entry in WalkDir::new(&dest_folder).into_iter().flatten() {
        if entry.file_type().is_file() {
            if let Some(ext) = entry.path().extension().and_then(|s| s.to_str()) {
                if ext.eq_ignore_ascii_case(target_extension) {
                    extracted_paths.push(entry.path().to_path_buf());
                }
            }
        }
    }

    Ok((dest_folder, extracted_paths))
}

#[derive(Debug, Clone)]
pub struct PreparedUploadItem {
    pub local_path: PathBuf,
    pub rel_path: String,
}

/// Resultado de preparar archivos para carga: elementos válidos y comprimidos omitidos con su motivo.
#[derive(Debug, Clone, Default)]
pub struct PreparedUploadResult {
    pub items: Vec<PreparedUploadItem>,
    pub skipped_archives: Vec<String>,
}

/// Recorre archivos, carpetas o paquetes ZIP/RAR y extrae los archivos correspondientes (por ej. "pdf"),
/// preservando la estructura interna de subdirectorios relativa para su carga en RustFS,
/// y devuelve también la lista de comprimidos omitidos con su motivo.
pub fn collect_prepared_upload_items_con_omitidos(
    input_paths: &[PathBuf],
    target_extension: &str,
    temp_dir: &Path,
) -> Result<PreparedUploadResult, String> {
    let mut items = Vec::new();
    let mut skipped_archives = Vec::new();
    let target_ext_lower = target_extension.to_lowercase();
    let target_ext_upper = target_extension.to_uppercase();

    let registrar_extraidos = |archive_path: &Path,
                               parent_rel: Option<&str>,
                               resultado: Result<(PathBuf, Vec<PathBuf>), String>,
                               items: &mut Vec<PreparedUploadItem>,
                               skipped_archives: &mut Vec<String>| {
        let nombre = archive_path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        match resultado {
            Ok((dest_folder, extracted)) => {
                if extracted.is_empty() {
                    skipped_archives.push(format!(
                        "{}: no contiene archivos {}",
                        nombre, target_ext_upper
                    ));
                    return;
                }
                for f in extracted {
                    if let Ok(internal) = f.strip_prefix(&dest_folder) {
                        let internal_str = internal.to_string_lossy().replace('\\', "/");
                        let full_rel = match parent_rel {
                            Some(pr) => format!("{}/{}", pr, internal_str),
                            None => internal_str,
                        };
                        items.push(PreparedUploadItem {
                            local_path: f,
                            rel_path: full_rel,
                        });
                    }
                }
            }
            Err(e) => {
                skipped_archives.push(format!("{}: no se pudo abrir: {}", nombre, e));
            }
        }
    };

    for path in input_paths {
        if !path.exists() {
            continue;
        }

        if path.is_dir() {
            let base_dir = path;
            for entry in WalkDir::new(base_dir).into_iter().flatten() {
                if entry.file_type().is_file() {
                    let p = entry.path();
                    if let Some(ext) = p.extension().and_then(|s| s.to_str()) {
                        let ext_lower = ext.to_lowercase();
                        if ext_lower == target_ext_lower {
                            let rel = p.strip_prefix(base_dir)
                                .unwrap_or(p)
                                .to_string_lossy()
                                .replace('\\', "/");
                            items.push(PreparedUploadItem {
                                local_path: p.to_path_buf(),
                                rel_path: rel,
                            });
                        } else if ext_lower == "zip" {
                            let parent_rel = p
                                .parent()
                                .and_then(|pr| pr.strip_prefix(base_dir).ok())
                                .map(|pr| pr.to_string_lossy().replace('\\', "/"))
                                .filter(|s| !s.is_empty());
                            let res = extract_zip_with_dest(p, &target_ext_lower, temp_dir, None);
                            registrar_extraidos(
                                p,
                                parent_rel.as_deref(),
                                res,
                                &mut items,
                                &mut skipped_archives,
                            );
                        } else if ext_lower == "rar" {
                            let parent_rel = p
                                .parent()
                                .and_then(|pr| pr.strip_prefix(base_dir).ok())
                                .map(|pr| pr.to_string_lossy().replace('\\', "/"))
                                .filter(|s| !s.is_empty());
                            let res = extract_rar_with_dest(p, &target_ext_lower, temp_dir);
                            registrar_extraidos(
                                p,
                                parent_rel.as_deref(),
                                res,
                                &mut items,
                                &mut skipped_archives,
                            );
                        }
                    }
                }
            }
        } else {
            let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
            if ext == target_ext_lower {
                let rel = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                items.push(PreparedUploadItem {
                    local_path: path.clone(),
                    rel_path: rel,
                });
            } else if ext == "zip" {
                let res = extract_zip_with_dest(path, &target_ext_lower, temp_dir, None);
                registrar_extraidos(path, None, res, &mut items, &mut skipped_archives);
            } else if ext == "rar" {
                let res = extract_rar_with_dest(path, &target_ext_lower, temp_dir);
                registrar_extraidos(path, None, res, &mut items, &mut skipped_archives);
            }
        }
    }

    Ok(PreparedUploadResult {
        items,
        skipped_archives,
    })
}

/// Recorre archivos, carpetas o paquetes ZIP/RAR y extrae los archivos correspondientes (por ej. "pdf"),
/// preservando la estructura interna de subdirectorios relativa para su carga en RustFS.
pub fn collect_prepared_upload_items(
    input_paths: &[PathBuf],
    target_extension: &str,
    temp_dir: &Path,
) -> Result<Vec<PreparedUploadItem>, String> {
    collect_prepared_upload_items_con_omitidos(input_paths, target_extension, temp_dir)
        .map(|res| res.items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    #[test]
    fn zip_sin_pdf_se_reporta_como_omitido_junto_a_pdf_suelto() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let temp_extract = tmp.path().join("extract");
        fs::create_dir_all(&temp_extract).unwrap();

        let pdf_suelto = tmp.path().join("cedula_ejemplo.pdf");
        fs::write(&pdf_suelto, b"%PDF-1.4 ejemplo").unwrap();

        let zip_sin_pdf = tmp.path().join("solo_xml.zip");
        {
            let archivo = File::create(&zip_sin_pdf).unwrap();
            let mut zip = ZipWriter::new(archivo);
            zip.start_file("recibo_ejemplo.xml", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"<cfdi/>").unwrap();
            zip.finish().unwrap();
        }

        let res = collect_prepared_upload_items_con_omitidos(
            &[pdf_suelto.clone(), zip_sin_pdf],
            "pdf",
            &temp_extract,
        )
        .expect("no debe fallar la recolección");

        assert_eq!(res.items.len(), 1);
        assert_eq!(res.items[0].local_path, pdf_suelto);
        assert_eq!(res.items[0].rel_path, "cedula_ejemplo.pdf");
        assert_eq!(
            res.skipped_archives,
            vec!["solo_xml.zip: no contiene archivos PDF".to_string()]
        );

        let solo_items =
            collect_prepared_upload_items(&[pdf_suelto.clone()], "pdf", &temp_extract)
                .expect("la firma previa sigue funcionando");
        assert_eq!(solo_items.len(), 1);
        assert_eq!(solo_items[0].local_path, pdf_suelto);
    }

    #[test]
    fn zip_invalido_se_reporta_como_omitido_con_motivo() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let temp_extract = tmp.path().join("extract");
        fs::create_dir_all(&temp_extract).unwrap();

        let zip_roto = tmp.path().join("danado.zip");
        fs::write(&zip_roto, b"no es un zip valido").unwrap();

        let res = collect_prepared_upload_items_con_omitidos(&[zip_roto], "pdf", &temp_extract)
            .expect("no debe abortar la recolección");

        assert!(res.items.is_empty());
        assert_eq!(res.skipped_archives.len(), 1);
        assert!(
            res.skipped_archives[0].starts_with("danado.zip: no se pudo abrir:"),
            "mensaje inesperado: {}",
            res.skipped_archives[0]
        );
    }
}
