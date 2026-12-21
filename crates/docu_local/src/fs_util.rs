//! Utilidades multiplataforma para rutas, normalización Unicode NFC, finales de línea y operaciones
//! seguras sobre el sistema de archivos (reintentos ante bloqueos transitorios en Windows).

use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use unicode_normalization::UnicodeNormalization;

/// Tiempos de espera progresivos entre reintentos de E/S (6 intentos en total).
const BACKOFF_MS: [u64; 5] = [20, 40, 80, 160, 320];

/// Normaliza un texto a forma Unicode NFC (evita diferencias entre macOS NFD y Linux/Windows NFC).
pub fn normalizar_nfc(s: &str) -> String {
    s.nfc().collect()
}

/// Normaliza una clave remota de RustFS/S3: reemplaza `\` por `/`, quita barras sobrantes al inicio/fin,
/// colapsa `//` consecutivas y aplica normalización Unicode NFC.
pub fn normalizar_clave_remota(clave: &str) -> String {
    let normalizada = clave
        .replace('\\', "/")
        .split('/')
        .filter(|seg| !seg.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    normalizar_nfc(&normalizada)
}

/// Normaliza un nombre para búsquedas y comparaciones insensibles a mayúsculas/minúsculas y forma Unicode.
pub fn normalizar_nombre_busqueda(s: &str) -> String {
    normalizar_nfc(s).trim().to_lowercase()
}

/// Une de forma segura una clave relativa sobre `base`:
/// - Divide por `/` y `\`, omitiendo segmentos vacíos, `"."` y `".."` (previene path traversal).
/// - Descarta prefijos de unidad Windows (primer segmento con `:`) y componentes raíz/padre.
/// - Normaliza cada segmento a Unicode NFC y lo agrega con [`PathBuf::push`].
pub fn unir_ruta_relativa(base: &Path, clave_relativa: &str) -> PathBuf {
    let mut ruta = base.to_path_buf();
    let mut es_primer_segmento = true;

    for raw_seg in clave_relativa.split(['/', '\\']) {
        let seg = normalizar_nfc(raw_seg);
        if seg.is_empty() || seg == "." || seg == ".." {
            continue;
        }
        let primero = es_primer_segmento;
        es_primer_segmento = false;

        // Descartar prefijos de unidad Windows (p. ej. "C:" o "D:") en el primer segmento no vacío.
        if primero && seg.contains(':') {
            continue;
        }

        // Asegurar que el segmento no introduzca componentes de prefijo, raíz o directorio padre.
        let mut valido = true;
        let mut normales = 0usize;
        for comp in Path::new(&seg).components() {
            match comp {
                Component::Normal(_) => normales += 1,
                Component::Prefix(_) | Component::RootDir | Component::ParentDir | Component::CurDir => {
                    valido = false;
                    break;
                }
            }
        }
        if !valido || normales != 1 {
            continue;
        }

        ruta.push(&seg);
    }

    ruta
}

/// Indica si un error de E/S corresponde a un bloqueo transitorio (antivirus, indexador o handle recién
/// cerrado en Windows: `ERROR_ACCESS_DENIED` = 5, `ERROR_SHARING_VIOLATION` = 32, `ERROR_LOCK_VIOLATION` = 33).
fn es_error_bloqueo_transitorio(e: &std::io::Error) -> bool {
    e.kind() == ErrorKind::PermissionDenied || matches!(e.raw_os_error(), Some(5 | 32 | 33))
}

/// Elimina un archivo de forma segura y multiplataforma.
/// Devuelve `Ok(())` si no existe y reintenta con espera exponencial ante bloqueos transitorios.
pub fn eliminar_archivo_seguro(ruta: &Path) -> std::io::Result<()> {
    for (intento, &espera_ms) in BACKOFF_MS.iter().enumerate() {
        match std::fs::remove_file(ruta) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) if es_error_bloqueo_transitorio(&e) => {
                log::debug!(
                    "Reintento {}/{} eliminando archivo '{}': {}",
                    intento + 1,
                    BACKOFF_MS.len() + 1,
                    ruta.display(),
                    e
                );
                std::thread::sleep(Duration::from_millis(espera_ms));
            }
            Err(e) => return Err(e),
        }
    }
    match std::fs::remove_file(ruta) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Elimina un directorio recursivamente de forma segura.
/// Devuelve `Ok(())` si no existe y reintenta ante bloqueos transitorios en Windows.
pub fn eliminar_dir_seguro(ruta: &Path) -> std::io::Result<()> {
    for (intento, &espera_ms) in BACKOFF_MS.iter().enumerate() {
        match std::fs::remove_dir_all(ruta) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) if es_error_bloqueo_transitorio(&e) => {
                log::debug!(
                    "Reintento {}/{} eliminando directorio '{}': {}",
                    intento + 1,
                    BACKOFF_MS.len() + 1,
                    ruta.display(),
                    e
                );
                std::thread::sleep(Duration::from_millis(espera_ms));
            }
            Err(e) => return Err(e),
        }
    }
    match std::fs::remove_dir_all(ruta) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Renombra un archivo o directorio con reintentos ante bloqueos transitorios.
/// En Windows, si `destino` ya existe y el renombrado falla con `AlreadyExists`/`PermissionDenied`,
/// intenta eliminar `destino` antes de reintentar.
pub fn renombrar_seguro(origen: &Path, destino: &Path) -> std::io::Result<()> {
    for (intento, &espera_ms) in BACKOFF_MS.iter().enumerate() {
        match std::fs::rename(origen, destino) {
            Ok(()) => return Ok(()),
            Err(e) => {
                let reintentable = es_error_bloqueo_transitorio(&e)
                    || (cfg!(windows) && e.kind() == ErrorKind::AlreadyExists);
                if !reintentable {
                    return Err(e);
                }
                if cfg!(windows) && destino.exists() {
                    let _ = eliminar_archivo_seguro(destino);
                }
                log::debug!(
                    "Reintento {}/{} renombrando '{}' -> '{}': {}",
                    intento + 1,
                    BACKOFF_MS.len() + 1,
                    origen.display(),
                    destino.display(),
                    e
                );
                std::thread::sleep(Duration::from_millis(espera_ms));
            }
        }
    }
    if cfg!(windows) && destino.exists() {
        let _ = eliminar_archivo_seguro(destino);
    }
    std::fs::rename(origen, destino)
}

/// Quita un BOM UTF-8 inicial (`\u{feff}`) y normaliza finales de línea `\r\n` y `\r` a `\n`.
pub fn normalizar_saltos_y_bom(texto: &str) -> String {
    let sin_bom = texto.strip_prefix('\u{feff}').unwrap_or(texto);
    sin_bom.replace("\r\n", "\n").replace('\r', "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nfc_unifica_acentos_nfd_y_nfc() {
        let nfd = "Ce\u{0301}dulas";
        let nfc = "C\u{00e9}dulas";
        assert_ne!(nfd, nfc);
        assert_eq!(normalizar_nfc(nfd), nfc);
        assert_eq!(normalizar_nombre_busqueda("  Ce\u{0301}dulas  "), "cédulas");
        assert_eq!(normalizar_nombre_busqueda("CÉDULAS"), normalizar_nombre_busqueda(nfd));
    }

    #[test]
    fn clave_remota_normaliza_separadores_y_nfc() {
        assert_eq!(
            normalizar_clave_remota(r"\CLIENTE\\RP//REV\Cedulas\a.pdf/"),
            "CLIENTE/RP/REV/Cedulas/a.pdf"
        );
        let con_nfd = "CLIENTE\\RP\\\\REV//Ce\u{0301}dulas\\enero.pdf/";
        assert_eq!(normalizar_clave_remota(con_nfd), "CLIENTE/RP/REV/Cédulas/enero.pdf");
        assert_eq!(normalizar_clave_remota("///a///b//c///"), "a/b/c");
        assert_eq!(normalizar_clave_remota(""), "");
    }

    #[test]
    fn unir_ruta_relativa_previene_traversal_y_prefijos_windows() {
        let base = PathBuf::from("/tmp/docu_base");

        let p1 = unir_ruta_relativa(&base, "../../etc/passwd");
        assert_eq!(p1, base.join("etc").join("passwd"));
        assert!(p1.starts_with(&base));

        let p2 = unir_ruta_relativa(&base, r"C:\Windows\System32\..\drivers\test.pdf");
        assert_eq!(p2, base.join("Windows").join("System32").join("drivers").join("test.pdf"));
        assert!(p2.starts_with(&base));

        let p3 = unir_ruta_relativa(&base, "2025/./Ce\u{0301}dula.pdf");
        assert_eq!(p3, base.join("2025").join("Cédula.pdf"));

        let p4 = unir_ruta_relativa(&base, "/D:/sub/a.xml");
        assert_eq!(p4, base.join("sub").join("a.xml"));
    }

    #[test]
    fn normaliza_bom_y_saltos_de_linea() {
        assert_eq!(normalizar_saltos_y_bom("\u{feff}linea1\r\nlinea2\rlinea3\n"), "linea1\nlinea2\nlinea3\n");
        assert_eq!(normalizar_saltos_y_bom("sin_bom\r\nfin"), "sin_bom\nfin");
    }

    #[test]
    fn eliminar_y_renombrar_seguro_funcionan_y_son_idempotentes() {
        let dir = tempfile::tempdir().unwrap();
        let f1 = dir.path().join("a.txt");
        let f2 = dir.path().join("b.txt");
        std::fs::write(&f1, b"hola").unwrap();

        renombrar_seguro(&f1, &f2).unwrap();
        assert!(!f1.exists());
        assert_eq!(std::fs::read(&f2).unwrap(), b"hola");

        // Sobrescribir destino existente
        std::fs::write(&f1, b"nuevo").unwrap();
        renombrar_seguro(&f1, &f2).unwrap();
        assert_eq!(std::fs::read(&f2).unwrap(), b"nuevo");

        // Eliminar existente e inexistente (NotFound -> Ok)
        eliminar_archivo_seguro(&f2).unwrap();
        assert!(!f2.exists());
        eliminar_archivo_seguro(&f2).unwrap();

        // Eliminar directorio recursivo e inexistente
        let sub = dir.path().join("sub").join("anidado");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("x.bin"), b"123").unwrap();
        eliminar_dir_seguro(&dir.path().join("sub")).unwrap();
        assert!(!dir.path().join("sub").exists());
        eliminar_dir_seguro(&dir.path().join("sub")).unwrap();
    }
}
