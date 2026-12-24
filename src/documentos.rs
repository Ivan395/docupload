//! Archivo de documentos por revisión y por cliente, cifrados en la bóveda y sincronizados con RustFS.
//!
//! Claves (siempre por UUID, nunca por nombre, para que renombrar una revisión o cliente no mueva archivos
//! y dos revisiones con el mismo nombre no se mezclen):
//! - `DOCUMENTOS/<uuid revisión>/<Tipo>/<8 hex del sha256>_<nombre saneado>`
//! - `DOCUMENTOS_CLIENTE/<uuid cliente>/<Tipo>/<8 hex del sha256>_<nombre saneado>`
//!
//! El prefijo de 8 hex del sha256 evita que dos computadoras se pisen un archivo con el mismo nombre;
//! en pantalla y al guardar copia se oculta. Si coincide tipo + nombre + contenido, no se duplica.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::Path;

use chrono::{DateTime, Local};
use docu_local::boveda::{llave_ignorada, llave_papelera, Boveda, CATEGORIA_DOCUMENTOS};
use docu_local::fs_util::{normalizar_clave_remota, normalizar_nfc};
use docu_local::remoto::AlmacenObjetos;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::db::local::GenericClient;
use crate::rustfs::{
    a_papelera, almacen_remoto, con_boveda, descartar_objeto, existe_objeto, guardar_objeto,
    leer_objeto, listar_objetos,
};

/// Prefijo raíz de los documentos de revisión en la bóveda y en RustFS.
pub const PREFIJO_REVISION: &str = "DOCUMENTOS";
/// Prefijo raíz de los documentos del cliente en la bóveda y en RustFS.
pub const PREFIJO_CLIENTE: &str = "DOCUMENTOS_CLIENTE";

/// Límite máximo de archivo aceptado (100 MB).
pub const MAX_BYTES_ARCHIVO: u64 = 100 * 1024 * 1024;
/// Umbral a partir del cual se pide confirmación antes de agregar (25 MB).
pub const UMBRAL_CONFIRMACION_BYTES: u64 = 25 * 1024 * 1024;
/// Tamaño del bloque de lectura para calcular SHA-256 sin cargar el archivo completo.
const TAMANO_BLOQUE_LECTURA: usize = 64 * 1024;
/// Cantidad inicial de bytes revisados para contenido de e.firma y detección de texto sin extensión.
const BYTES_MUESTRA_VALIDACION: usize = 8 * 1024;
/// Longitud máxima permitida del nombre saneado (en caracteres, conservando la extensión).
const MAX_CARACTERES_NOMBRE: usize = 120;

/// Mensaje único de rechazo para archivos de e.firma y contraseñas.
pub const MSG_RECHAZO_EFIRMA: &str =
    "Por seguridad la app no guarda archivos de e.firma ni contraseñas.";

/// Extensiones prohibidas (e.firma, certificados y llaves privadas).
const EXTENSIONES_PROHIBIDAS: [&str; 7] = ["key", "cer", "pfx", "p12", "pem", "req", "sdg"];

/// Extensiones permitidas (sin contar archivos de texto sin extensión).
pub const EXTENSIONES_PERMITIDAS: [&str; 16] = [
    "pdf", "doc", "docx", "xls", "xlsx", "xlsm", "csv", "png", "jpg", "jpeg", "tif", "tiff",
    "bmp", "webp", "txt", "xml",
];

/// Nombres reservados por Windows (insensibles a mayúsculas, con o sin extensión).
const NOMBRES_RESERVADOS_WINDOWS: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Ámbito al que pertenece un documento.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AmbitoDocumento {
    Revision(Uuid),
    Cliente(Uuid),
}

impl AmbitoDocumento {
    /// Prefijo completo en la bóveda terminado en `/`.
    pub fn prefijo(self) -> String {
        match self {
            Self::Revision(id) => format!("{PREFIJO_REVISION}/{id}/"),
            Self::Cliente(id) => format!("{PREFIJO_CLIENTE}/{id}/"),
        }
    }

    pub fn es_revision(self) -> bool {
        matches!(self, Self::Revision(_))
    }
}

/// Tipos de documento de una revisión patronal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TipoDocumentoRevision {
    Solicitud,
    Aceptacion,
    Movimientos,
    Prorroga,
    Entrega,
    Complementaria,
    Conclusion,
    Otros,
}

impl TipoDocumentoRevision {
    pub const TODOS: [Self; 8] = [
        Self::Solicitud,
        Self::Aceptacion,
        Self::Movimientos,
        Self::Prorroga,
        Self::Entrega,
        Self::Complementaria,
        Self::Conclusion,
        Self::Otros,
    ];

    /// Nombre de la carpeta en la bóveda/RustFS (ASCII, sin acentos ni espacios).
    pub fn carpeta(self) -> &'static str {
        match self {
            Self::Solicitud => "Solicitud",
            Self::Aceptacion => "Aceptacion",
            Self::Movimientos => "Movimientos",
            Self::Prorroga => "Prorroga",
            Self::Entrega => "Entrega",
            Self::Complementaria => "Complementaria",
            Self::Conclusion => "Conclusion",
            Self::Otros => "Otros",
        }
    }

    /// Etiqueta legible en español para la interfaz.
    pub fn etiqueta(self) -> &'static str {
        match self {
            Self::Solicitud => "Solicitud",
            Self::Aceptacion => "Aceptación",
            Self::Movimientos => "Movimientos",
            Self::Prorroga => "Prórroga",
            Self::Entrega => "Entrega",
            Self::Complementaria => "Complementaria",
            Self::Conclusion => "Conclusión",
            Self::Otros => "Otros",
        }
    }

    /// Interpreta el nombre de carpeta; cualquier carpeta desconocida se muestra como `Otros`.
    pub fn desde_carpeta(carpeta: &str) -> Self {
        match carpeta.trim().to_ascii_lowercase().as_str() {
            "solicitud" => Self::Solicitud,
            "aceptacion" => Self::Aceptacion,
            "movimientos" => Self::Movimientos,
            "prorroga" => Self::Prorroga,
            "entrega" => Self::Entrega,
            "complementaria" => Self::Complementaria,
            "conclusion" => Self::Conclusion,
            _ => Self::Otros,
        }
    }
}

/// Tipos de documento generales del cliente (se guardan una sola vez por cliente).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TipoDocumentoCliente {
    Acta,
    Poder,
    Identificacion,
    TarjetaPatronal,
    Otros,
}

impl TipoDocumentoCliente {
    pub const TODOS: [Self; 5] = [
        Self::Acta,
        Self::Poder,
        Self::Identificacion,
        Self::TarjetaPatronal,
        Self::Otros,
    ];

    /// Nombre de la carpeta en la bóveda/RustFS (ASCII, sin acentos ni espacios).
    pub fn carpeta(self) -> &'static str {
        match self {
            Self::Acta => "Acta",
            Self::Poder => "Poder",
            Self::Identificacion => "Identificacion",
            Self::TarjetaPatronal => "TarjetaPatronal",
            Self::Otros => "Otros",
        }
    }

    /// Etiqueta legible en español para la interfaz.
    pub fn etiqueta(self) -> &'static str {
        match self {
            Self::Acta => "Acta",
            Self::Poder => "Poder",
            Self::Identificacion => "Identificación",
            Self::TarjetaPatronal => "Tarjeta patronal",
            Self::Otros => "Otros",
        }
    }

    /// Interpreta el nombre de carpeta; cualquier carpeta desconocida se muestra como `Otros`.
    pub fn desde_carpeta(carpeta: &str) -> Self {
        match carpeta.trim().to_ascii_lowercase().as_str() {
            "acta" => Self::Acta,
            "poder" => Self::Poder,
            "identificacion" => Self::Identificacion,
            "tarjetapatronal" | "tarjeta_patronal" => Self::TarjetaPatronal,
            _ => Self::Otros,
        }
    }
}

/// Tipo unificado de documento (revisión o cliente).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TipoDocumento {
    Revision(TipoDocumentoRevision),
    Cliente(TipoDocumentoCliente),
}

impl TipoDocumento {
    pub fn carpeta(self) -> &'static str {
        match self {
            Self::Revision(t) => t.carpeta(),
            Self::Cliente(t) => t.carpeta(),
        }
    }

    pub fn etiqueta(self) -> &'static str {
        match self {
            Self::Revision(t) => t.etiqueta(),
            Self::Cliente(t) => t.etiqueta(),
        }
    }

    pub fn desde_carpeta(ambito: AmbitoDocumento, carpeta: &str) -> Self {
        match ambito {
            AmbitoDocumento::Revision(_) => Self::Revision(TipoDocumentoRevision::desde_carpeta(carpeta)),
            AmbitoDocumento::Cliente(_) => Self::Cliente(TipoDocumentoCliente::desde_carpeta(carpeta)),
        }
    }

    pub fn desde_indice(ambito: AmbitoDocumento, indice: usize) -> Self {
        match ambito {
            AmbitoDocumento::Revision(_) => {
                let t = TipoDocumentoRevision::TODOS
                    .get(indice)
                    .copied()
                    .unwrap_or(TipoDocumentoRevision::Otros);
                Self::Revision(t)
            }
            AmbitoDocumento::Cliente(_) => {
                let t = TipoDocumentoCliente::TODOS
                    .get(indice)
                    .copied()
                    .unwrap_or(TipoDocumentoCliente::Otros);
                Self::Cliente(t)
            }
        }
    }

    pub fn indice(self) -> usize {
        match self {
            Self::Revision(t) => TipoDocumentoRevision::TODOS
                .iter()
                .position(|x| *x == t)
                .unwrap_or(TipoDocumentoRevision::TODOS.len() - 1),
            Self::Cliente(t) => TipoDocumentoCliente::TODOS
                .iter()
                .position(|x| *x == t)
                .unwrap_or(TipoDocumentoCliente::TODOS.len() - 1),
        }
    }
}

/// Metadatos de un documento listado desde `vault_objects`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentoInfo {
    pub clave: String,
    pub ambito: AmbitoDocumento,
    pub tipo: TipoDocumento,
    pub tipo_carpeta: String,
    /// Nombre sin el prefijo `<8 hex>_`, para mostrar en pantalla y guardar copia.
    pub nombre: String,
    pub size_bytes: u64,
    /// Fecha de alta (`inserted_at`) en formato ISO-8601.
    pub inserted_at: String,
    /// `true` si el archivo cifrado ya está en la bóveda de este equipo.
    pub local_present: bool,
    pub sha256: String,
}

/// Resultado de intentar agregar un archivo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResultadoAgregar {
    Agregado(DocumentoInfo),
    YaExistia(DocumentoInfo),
}

/// Indica si un archivo supera el umbral de 25 MB y requiere confirmación antes de agregarlo.
pub fn pide_confirmacion(tamano: u64) -> bool {
    tamano > UMBRAL_CONFIRMACION_BYTES
}

/// Devuelve el prefijo de la clave para una revisión por su UUID.
pub fn prefijo_revision(id_revision: Uuid) -> String {
    AmbitoDocumento::Revision(id_revision).prefijo()
}

/// Devuelve el prefijo de la clave para un cliente por su UUID.
pub fn prefijo_cliente(id_cliente: Uuid) -> String {
    AmbitoDocumento::Cliente(id_cliente).prefijo()
}

/// Quita el prefijo `<8 hex>_` de un nombre almacenado en la bóveda.
pub fn nombre_mostrado(nombre_en_clave: &str) -> &str {
    let bytes = nombre_en_clave.as_bytes();
    if bytes.len() > 9 && bytes[8] == b'_' && bytes[..8].iter().all(|b| b.is_ascii_hexdigit()) {
        &nombre_en_clave[9..]
    } else {
        nombre_en_clave
    }
}

/// Nombre sugerido al abrir una copia temporal: si no tiene extensión, se agrega `.txt`.
pub fn nombre_para_abrir(nombre: &str) -> String {
    let saneado = sanear_nombre(nombre);
    let tiene_ext = Path::new(&saneado)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| !e.is_empty());
    if tiene_ext {
        saneado
    } else {
        format!("{saneado}.txt")
    }
}

fn es_nombre_reservado_windows(nombre: &str) -> bool {
    let base = nombre.split('.').next().unwrap_or(nombre).trim();
    let upper = base.to_ascii_uppercase();
    NOMBRES_RESERVADOS_WINDOWS.iter().any(|r| *r == upper)
}

fn recortar_conservando_extension(nombre: &str, max_chars: usize) -> String {
    let total = nombre.chars().count();
    if total <= max_chars {
        return nombre.to_string();
    }
    if let Some(pos) = nombre.rfind('.') {
        if pos > 0 && pos < nombre.len() - 1 {
            let ext = &nombre[pos..];
            let ext_chars = ext.chars().count();
            if ext_chars < max_chars {
                let stem_max = max_chars - ext_chars;
                let stem: String = nombre[..pos].chars().take(stem_max).collect();
                let stem = stem.trim_end_matches(['.', ' ']);
                if !stem.is_empty() {
                    return format!("{stem}{ext}");
                }
            }
        }
    }
    nombre.chars().take(max_chars).collect()
}

/// Sanea un nombre de archivo conservando acentos y extensión, evitando rutas, `..`,
/// nombres reservados de Windows y longitudes mayores a 120 caracteres.
pub fn sanear_nombre(nombre: &str) -> String {
    let nfc = normalizar_nfc(nombre);
    let limpio: String = nfc
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            other => other,
        })
        .collect();

    let mut sin_puntos_dobles = limpio;
    while sin_puntos_dobles.contains("..") {
        sin_puntos_dobles = sin_puntos_dobles.replace("..", "_");
    }

    let mut res = sin_puntos_dobles.trim().trim_matches('.').trim().to_string();
    if res.is_empty() {
        return "documento".to_string();
    }

    if es_nombre_reservado_windows(&res) {
        res = format!("_{res}");
    }

    let mut acortado = recortar_conservando_extension(&res, MAX_CARACTERES_NOMBRE);
    if es_nombre_reservado_windows(&acortado) {
        acortado = format!("_{}", recortar_conservando_extension(&res, MAX_CARACTERES_NOMBRE - 1));
    }
    let acortado = acortado.trim().trim_end_matches('.').trim().to_string();
    if acortado.is_empty() {
        "documento".to_string()
    } else {
        acortado
    }
}

/// Construye la clave canónica en bóveda/RustFS.
pub fn clave_documento(
    ambito: AmbitoDocumento,
    tipo: TipoDocumento,
    sha256_hex: &str,
    nombre_archivo: &str,
) -> String {
    let pref = ambito.prefijo();
    let hash8 = &sha256_hex[..sha256_hex.len().min(8)].to_ascii_lowercase();
    let saneado = sanear_nombre(nombre_archivo);
    format!("{pref}{}/{hash8}_{saneado}", tipo.carpeta())
}

fn contiene_bloque_pem_sensible(primeros_bytes: &[u8]) -> bool {
    let texto = String::from_utf8_lossy(primeros_bytes).to_ascii_uppercase();
    texto.contains("-----BEGIN") && (texto.contains("KEY") || texto.contains("CERTIFICATE"))
}

fn es_texto_latin1(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    if bytes.contains(&0) {
        return false;
    }
    let imprimibles = bytes
        .iter()
        .filter(|&&b| matches!(b, 0x09 | 0x0A | 0x0D | 0x20..=0x7E | 0xA0..=0xFF))
        .count();
    // Sin flotantes imprecisos: imprimibles / len >= 95 / 100.
    imprimibles * 100 >= bytes.len() * 95
}

fn mensaje_tipo_no_permitido(detalle: &str) -> String {
    format!(
        "{detalle} Se aceptan: pdf, doc, docx, xls, xlsx, xlsm, csv, png, jpg, jpeg, tif, tiff, bmp, webp, txt, xml y archivos de texto sin extensión (ASC/DESC del IMSS)."
    )
}

/// Valida un archivo antes de guardarlo en la bóveda.
pub fn validar_archivo(nombre: &str, tamano: u64, primeros_bytes: &[u8]) -> Result<(), String> {
    if tamano == 0 {
        return Err("El archivo está vacío.".to_string());
    }
    if tamano > MAX_BYTES_ARCHIVO {
        let mb = tamano as f64 / (1024.0 * 1024.0);
        return Err(format!(
            "El archivo pesa {mb:.1} MB y supera el límite máximo permitido de 100 MB."
        ));
    }

    let norm_nombre = nombre.replace('\\', "/");
    let base = norm_nombre
        .rsplit('/')
        .next()
        .unwrap_or(&norm_nombre)
        .trim();

    // Rechazo por extensión (incluyendo dobles extensiones como `llave.key.txt`).
    for (i, parte) in base.split('.').enumerate() {
        // El primer segmento solo cuenta si empieza con punto (p. ej. `.pem`).
        if i == 0 && !base.starts_with('.') {
            continue;
        }
        let ext = parte.trim().to_ascii_lowercase();
        if !ext.is_empty() && EXTENSIONES_PROHIBIDAS.contains(&ext.as_str()) {
            return Err(MSG_RECHAZO_EFIRMA.to_string());
        }
    }

    // Rechazo por contenido PEM de llaves o certificados.
    if contiene_bloque_pem_sensible(primeros_bytes) {
        return Err(MSG_RECHAZO_EFIRMA.to_string());
    }

    let ext_final = base
        .rsplit_once('.')
        .filter(|(stem, ext)| !stem.is_empty() && !ext.is_empty())
        .map(|(_, ext)| ext.trim().to_ascii_lowercase());

    match ext_final {
        Some(ext) if EXTENSIONES_PERMITIDAS.contains(&ext.as_str()) => Ok(()),
        Some(ext) => Err(mensaje_tipo_no_permitido(&format!(
            "No se admite el archivo «{base}» (formato .{ext})."
        ))),
        None => {
            if es_texto_latin1(primeros_bytes) {
                Ok(())
            } else {
                Err(mensaje_tipo_no_permitido(&format!(
                    "El archivo sin extensión «{base}» no parece ser un archivo de texto (ASC/DESC del IMSS)."
                )))
            }
        }
    }
}

fn bytes_a_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Primera pasada por partes: calcula SHA-256, tamaño y captura los primeros bytes para validación.
pub fn inspeccionar_archivo(ruta: &Path) -> Result<(u64, String, Vec<u8>), String> {
    let meta = fs::metadata(ruta)
        .map_err(|e| format!("No se pudo consultar '{}': {e}", ruta.display()))?;
    if !meta.is_file() {
        return Err(format!("'{}' no es un archivo válido.", ruta.display()));
    }
    let tamano = meta.len();
    // Lo que rebasa el límite se rechaza por tamaño en `validar_archivo`: no hace falta leerlo.
    if tamano > MAX_BYTES_ARCHIVO {
        return Ok((tamano, String::new(), Vec::new()));
    }

    let archivo = File::open(ruta)
        .map_err(|e| format!("No se pudo abrir '{}': {e}", ruta.display()))?;
    let mut lector = BufReader::new(archivo);
    let mut hasher = Sha256::new();
    let mut muestra = Vec::with_capacity(BYTES_MUESTRA_VALIDACION.min(tamano as usize));
    let mut buf = vec![0u8; TAMANO_BLOQUE_LECTURA];

    loop {
        let leidos = lector
            .read(&mut buf)
            .map_err(|e| format!("Error leyendo '{}': {e}", ruta.display()))?;
        if leidos == 0 {
            break;
        }
        let trozo = &buf[..leidos];
        if muestra.len() < BYTES_MUESTRA_VALIDACION {
            let falta = BYTES_MUESTRA_VALIDACION - muestra.len();
            muestra.extend_from_slice(&trozo[..leidos.min(falta)]);
        }
        hasher.update(trozo);
    }

    Ok((tamano, bytes_a_hex(&hasher.finalize()), muestra))
}

fn err_bd(e: crate::db::local::Error) -> String {
    crate::db::schema::format_pg_error(&e)
}

fn parsear_ambito_y_carpeta(clave: &str) -> Option<(AmbitoDocumento, String, String)> {
    let norm = normalizar_clave_remota(clave);
    let mut segs = norm.split('/');
    let raiz = segs.next()?;
    let id_str = segs.next()?;
    let carpeta = segs.next()?;
    let nombre_clave = segs.next()?;
    if segs.next().is_some() {
        return None;
    }
    let id = Uuid::parse_str(id_str).ok()?;
    let ambito = if raiz == PREFIJO_REVISION {
        AmbitoDocumento::Revision(id)
    } else if raiz == PREFIJO_CLIENTE {
        AmbitoDocumento::Cliente(id)
    } else {
        return None;
    };
    Some((ambito, carpeta.to_string(), nombre_clave.to_string()))
}

fn info_desde_fila(ambito: AmbitoDocumento, clave: String, size: i64, inserted_at: String, local_present: bool, sha256: String) -> Option<DocumentoInfo> {
    if llave_ignorada(&clave) {
        return None;
    }
    let pref = ambito.prefijo();
    let resto = clave.strip_prefix(&pref)?;
    let (tipo_carpeta, nombre_clave) = resto.split_once('/')?;
    let nombre_archivo = nombre_clave.rsplit('/').next().unwrap_or(nombre_clave);
    let tipo = TipoDocumento::desde_carpeta(ambito, tipo_carpeta);
    let tipo_carpeta_str = tipo_carpeta.to_string();
    let nombre_str = nombre_mostrado(nombre_archivo).to_string();
    Some(DocumentoInfo {
        clave,
        ambito,
        tipo,
        tipo_carpeta: tipo_carpeta_str,
        nombre: nombre_str,
        size_bytes: size.max(0) as u64,
        inserted_at,
        local_present,
        sha256,
    })
}

fn buscar_info_por_clave<C: GenericClient>(
    c: &mut C,
    ambito: AmbitoDocumento,
    clave: &str,
) -> Result<Option<DocumentoInfo>, String> {
    let clave_norm = normalizar_clave_remota(clave);
    let fila = c
        .query_opt(
            "SELECT s3_key, size_bytes, inserted_at, local_present, sha256
               FROM vault_objects
              WHERE s3_key = $1 AND estado = 'ACTIVO'",
            &[&clave_norm],
        )
        .map_err(err_bd)?;
    Ok(fila.and_then(|f| {
        info_desde_fila(
            ambito,
            normalizar_clave_remota(&f.get::<_, String>(0)),
            f.get(1),
            f.get(2),
            f.get(3),
            f.get(4),
        )
    }))
}

/// Agrega un archivo desde disco a la bóveda en dos pasadas por partes (SHA-256 + cifrado en flujo).
pub fn agregar_en<C: GenericClient>(
    c: &mut C,
    b: &Boveda,
    ambito: AmbitoDocumento,
    tipo: TipoDocumento,
    ruta: &Path,
) -> Result<ResultadoAgregar, String> {
    let nombre_orig = ruta
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| format!("Nombre de archivo inválido: {}", ruta.display()))?;

    let (tamano, sha256, muestra) = inspeccionar_archivo(ruta)?;
    validar_archivo(&nombre_orig, tamano, &muestra)?;

    let clave = clave_documento(ambito, tipo, &sha256, &nombre_orig);
    if existe_objeto(c, &clave)? {
        if let Some(info) = buscar_info_por_clave(c, ambito, &clave)? {
            return Ok(ResultadoAgregar::YaExistia(info));
        }
    }

    let archivo = File::open(ruta)
        .map_err(|e| format!("No se pudo abrir '{}' para cifrarlo: {e}", ruta.display()))?;
    guardar_objeto(c, b, &clave, CATEGORIA_DOCUMENTOS, "ACTIVO", BufReader::new(archivo))?;

    let info = buscar_info_por_clave(c, ambito, &clave)?.unwrap_or_else(|| DocumentoInfo {
        clave: clave.clone(),
        ambito,
        tipo,
        tipo_carpeta: tipo.carpeta().to_string(),
        nombre: sanear_nombre(&nombre_orig),
        size_bytes: tamano,
        inserted_at: String::new(),
        local_present: true,
        sha256,
    });
    Ok(ResultadoAgregar::Agregado(info))
}

/// Lista los documentos activos del ámbito (incluyendo fecha de alta y disponibilidad local).
/// Las carpetas desconocidas nunca se ocultan: se devuelven clasificadas como `Otros`.
pub fn listar_en<C: GenericClient>(
    c: &mut C,
    ambito: AmbitoDocumento,
) -> Result<Vec<DocumentoInfo>, String> {
    let prefijo = ambito.prefijo();
    let filas = c
        .query(
            "SELECT s3_key, size_bytes, inserted_at, local_present, sha256
               FROM vault_objects
              WHERE estado = 'ACTIVO' AND substr(s3_key, 1, length($1)) = $1
              ORDER BY s3_key",
            &[&prefijo],
        )
        .map_err(err_bd)?;

    let mut docs: Vec<DocumentoInfo> = filas
        .into_iter()
        .filter_map(|f| {
            let clave = normalizar_clave_remota(&f.get::<_, String>(0));
            info_desde_fila(ambito, clave, f.get(1), f.get(2), f.get(3), f.get(4))
        })
        .collect();

    docs.sort_by(|a, b| {
        a.tipo
            .indice()
            .cmp(&b.tipo.indice())
            .then_with(|| a.nombre.to_lowercase().cmp(&b.nombre.to_lowercase()))
            .then_with(|| a.clave.cmp(&b.clave))
    });
    Ok(docs)
}

/// Agrupa una lista de documentos por su tipo.
pub fn agrupar_por_tipo(docs: &[DocumentoInfo]) -> BTreeMap<TipoDocumento, Vec<&DocumentoInfo>> {
    let mut mapa: BTreeMap<TipoDocumento, Vec<&DocumentoInfo>> = BTreeMap::new();
    for doc in docs {
        mapa.entry(doc.tipo).or_default().push(doc);
    }
    mapa
}

/// Lee (descifra, y si falta en este equipo lo baja del servidor) un documento por su clave.
pub fn leer_en<C: GenericClient>(
    c: &mut C,
    b: &Boveda,
    clave: &str,
    remoto: &dyn Fn() -> Result<Box<dyn AlmacenObjetos>, String>,
) -> Result<Vec<u8>, String> {
    leer_objeto(c, b, clave, remoto)
}

/// Cambia el tipo (carpeta) de un documento guardando primero en la nueva clave y descartando
/// la anterior solo si la escritura salió bien. Si el archivo aún no está en este equipo, lo baja.
pub fn cambiar_tipo_en<C: GenericClient>(
    c: &mut C,
    b: &Boveda,
    clave_actual: &str,
    nuevo_tipo: TipoDocumento,
    remoto: &dyn Fn() -> Result<Box<dyn AlmacenObjetos>, String>,
) -> Result<String, String> {
    let clave_norm = normalizar_clave_remota(clave_actual);
    let (ambito, _carpeta_actual, nombre_clave) = parsear_ambito_y_carpeta(&clave_norm)
        .ok_or_else(|| format!("Clave de documento no reconocida: {clave_norm}"))?;
    let nueva_clave = format!("{}{}/{nombre_clave}", ambito.prefijo(), nuevo_tipo.carpeta());
    if nueva_clave == clave_norm {
        return Ok(clave_norm);
    }
    if existe_objeto(c, &nueva_clave)? {
        return Err(format!(
            "Ya existe un documento idéntico en «{}».",
            nuevo_tipo.etiqueta()
        ));
    }

    let datos = leer_objeto(c, b, &clave_norm, remoto)?;
    guardar_objeto(c, b, &nueva_clave, CATEGORIA_DOCUMENTOS, "ACTIVO", datos.as_slice())?;
    if let Err(e) = descartar_objeto(c, b, &clave_norm) {
        log::warn!("Documento guardado en '{nueva_clave}', pero no se pudo descartar '{clave_norm}': {e}");
        return Err(format!(
            "El documento se copió a «{}», pero no se pudo quitar el anterior: {e}",
            nuevo_tipo.etiqueta()
        ));
    }
    Ok(nueva_clave)
}

/// Envía un documento a la papelera (nunca borrado definitivo).
pub fn quitar_en<C: GenericClient>(c: &mut C, clave: &str) -> Result<bool, String> {
    let clave_norm = normalizar_clave_remota(clave);
    a_papelera(c, &clave_norm, &llave_papelera(&clave_norm))
}

/// Envía a la papelera todos los documentos activos bajo `prefijo`.
pub fn mover_todo_a_papelera_en<C: GenericClient>(c: &mut C, prefijo: &str) -> Result<usize, String> {
    let mut movidos = 0usize;
    for f in listar_objetos(c, prefijo)? {
        if a_papelera(c, &f.key, &llave_papelera(&f.key))? {
            movidos += 1;
        }
    }
    Ok(movidos)
}

// -------------------------------------------------------------------------------------------------
// Envoltorios con la base y la bóveda del perfil activo
// -------------------------------------------------------------------------------------------------

pub fn agregar(
    ambito: AmbitoDocumento,
    tipo: TipoDocumento,
    ruta: &Path,
) -> Result<ResultadoAgregar, String> {
    let res = con_boveda(|c, b| agregar_en(c, b, ambito, tipo, ruta))?;
    if matches!(res, ResultadoAgregar::Agregado(_)) {
        crate::sync_local::notificar_cambios_locales();
    }
    Ok(res)
}

pub fn listar(ambito: AmbitoDocumento) -> Result<Vec<DocumentoInfo>, String> {
    con_boveda(|c, _b| listar_en(c, ambito))
}

pub fn leer(clave: &str) -> Result<Vec<u8>, String> {
    con_boveda(|c, b| leer_en(c, b, clave, &almacen_remoto))
}

pub fn cambiar_tipo(clave_actual: &str, nuevo_tipo: TipoDocumento) -> Result<String, String> {
    let nueva = con_boveda(|c, b| cambiar_tipo_en(c, b, clave_actual, nuevo_tipo, &almacen_remoto))?;
    crate::sync_local::notificar_cambios_locales();
    Ok(nueva)
}

pub fn quitar(clave: &str) -> Result<bool, String> {
    let movido = con_boveda(|c, _b| quitar_en(c, clave))?;
    if movido {
        crate::sync_local::notificar_cambios_locales();
    }
    Ok(movido)
}

pub fn mover_revision_a_papelera(id_revision: Uuid) -> Result<usize, String> {
    con_boveda(|c, _b| mover_todo_a_papelera_en(c, &prefijo_revision(id_revision)))
}

pub fn mover_cliente_a_papelera(id_cliente: Uuid) -> Result<usize, String> {
    con_boveda(|c, _b| mover_todo_a_papelera_en(c, &prefijo_cliente(id_cliente)))
}

/// Formatea un tamaño en bytes para mostrarlo en la tabla.
pub fn formatear_tamano(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Formatea una fecha ISO-8601 (`inserted_at`) a `DD/MM/YYYY HH:MM` en hora local.
pub fn formatear_fecha(iso: &str) -> String {
    let t = iso.trim();
    if t.is_empty() {
        return "—".to_string();
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(t) {
        return dt.with_timezone(&Local).format("%d/%m/%Y %H:%M").to_string();
    }
    if t.len() >= 10 {
        let partes: Vec<&str> = t[..10].split('-').collect();
        if partes.len() == 3 {
            let hora = if t.len() >= 16 { &t[11..16] } else { "" };
            return if hora.is_empty() {
                format!("{}/{}/{}", partes[2], partes[1], partes[0])
            } else {
                format!("{}/{}/{} {hora}", partes[2], partes[1], partes[0])
            };
        }
    }
    t.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::local::pruebas::conectar;
    use docu_local::crypto::Llave;
    use docu_local::{Error as ErrorLocal, Resultado as ResultadoLocal};
    use std::collections::HashMap;
    use std::sync::Mutex;

    fn boveda_temporal() -> (tempfile::TempDir, Boveda) {
        let dir = tempfile::tempdir().unwrap();
        let b = Boveda::new(dir.path().join("vault"), &Llave::aleatoria());
        (dir, b)
    }

    fn sin_remoto() -> Result<Box<dyn AlmacenObjetos>, String> {
        Err("sin conexión en la prueba".into())
    }

    struct RemotoEnMemoria {
        objetos: Mutex<HashMap<String, Vec<u8>>>,
    }

    impl AlmacenObjetos for RemotoEnMemoria {
        fn subir(&self, llave: &str, datos: &[u8]) -> ResultadoLocal<()> {
            self.objetos.lock().unwrap().insert(llave.to_string(), datos.to_vec());
            Ok(())
        }
        fn bajar(&self, llave: &str) -> ResultadoLocal<Vec<u8>> {
            self.objetos
                .lock()
                .unwrap()
                .get(llave)
                .cloned()
                .ok_or_else(|| ErrorLocal::otro(format!("no encontrado: {llave}")))
        }
        fn mover(&self, de: &str, a: &str) -> ResultadoLocal<()> {
            let mut m = self.objetos.lock().unwrap();
            let v = m
                .remove(de)
                .ok_or_else(|| ErrorLocal::otro(format!("no encontrado: {de}")))?;
            m.insert(a.to_string(), v);
            Ok(())
        }
        fn borrar(&self, llave: &str) -> ResultadoLocal<()> {
            self.objetos.lock().unwrap().remove(llave);
            Ok(())
        }
        fn listar(&self) -> ResultadoLocal<Vec<String>> {
            Ok(self.objetos.lock().unwrap().keys().cloned().collect())
        }
    }

    fn escribir_temporal(dir: &Path, nombre: &str, contenido: &[u8]) -> std::path::PathBuf {
        let ruta = dir.join(nombre);
        std::fs::write(&ruta, contenido).unwrap();
        ruta
    }

    #[test]
    fn agregar_duplicado_mismo_nombre_otro_contenido_y_listar_agrupado() {
        let mut c = conectar();
        let (dir, b) = boveda_temporal();
        let rev = Uuid::now_v7();
        let ambito = AmbitoDocumento::Revision(rev);

        let r1 = escribir_temporal(dir.path(), "solicitud.pdf", b"%PDF-1.7 version uno");
        let res1 = agregar_en(
            &mut *c,
            &b,
            ambito,
            TipoDocumento::Revision(TipoDocumentoRevision::Solicitud),
            &r1,
        )
        .unwrap();
        let info1 = match res1 {
            ResultadoAgregar::Agregado(info) => info,
            ResultadoAgregar::YaExistia(_) => panic!("debía agregarse"),
        };
        assert_eq!(info1.nombre, "solicitud.pdf");
        assert!(info1.clave.starts_with(&format!("DOCUMENTOS/{rev}/Solicitud/")));
        assert!(info1.local_present);
        assert!(!info1.inserted_at.is_empty());

        // Duplicado exacto (mismo tipo + nombre + contenido): no duplica e informa.
        let res_dup = agregar_en(
            &mut *c,
            &b,
            ambito,
            TipoDocumento::Revision(TipoDocumentoRevision::Solicitud),
            &r1,
        )
        .unwrap();
        assert!(matches!(res_dup, ResultadoAgregar::YaExistia(_)));
        assert_eq!(listar_en(&mut *c, ambito).unwrap().len(), 1);

        // Mismo nombre con otro contenido: prefijo de 8 hex distinto, ambos coexisten.
        let r2 = escribir_temporal(dir.path(), "solicitud.pdf", b"%PDF-1.7 version dos");
        let res2 = agregar_en(
            &mut *c,
            &b,
            ambito,
            TipoDocumento::Revision(TipoDocumentoRevision::Solicitud),
            &r2,
        )
        .unwrap();
        assert!(matches!(res2, ResultadoAgregar::Agregado(_)));

        // Segundo tipo + carpeta desconocida (nunca se oculta, sale como Otros).
        let r3 = escribir_temporal(dir.path(), "prorroga.pdf", b"%PDF-1.7 prorroga");
        agregar_en(
            &mut *c,
            &b,
            ambito,
            TipoDocumento::Revision(TipoDocumentoRevision::Prorroga),
            &r3,
        )
        .unwrap();
        let clave_desc = format!("DOCUMENTOS/{rev}/CarpetaRara/1234abcd_viejo.pdf");
        guardar_objeto(&mut *c, &b, &clave_desc, CATEGORIA_DOCUMENTOS, "ACTIVO", &b"%PDF-1.7 viejo"[..]).unwrap();

        let lista = listar_en(&mut *c, ambito).unwrap();
        assert_eq!(lista.len(), 4);
        let agrupado = agrupar_por_tipo(&lista);
        assert_eq!(agrupado[&TipoDocumento::Revision(TipoDocumentoRevision::Solicitud)].len(), 2);
        assert_eq!(agrupado[&TipoDocumento::Revision(TipoDocumentoRevision::Prorroga)].len(), 1);
        assert_eq!(agrupado[&TipoDocumento::Revision(TipoDocumentoRevision::Otros)].len(), 1);
        assert_eq!(agrupado[&TipoDocumento::Revision(TipoDocumentoRevision::Otros)][0].nombre, "viejo.pdf");
    }

    #[test]
    fn cambiar_tipo_y_bajar_si_no_esta_local() {
        let mut c = conectar();
        let (dir, b) = boveda_temporal();
        let rev = Uuid::now_v7();
        let ambito = AmbitoDocumento::Revision(rev);

        let r1 = escribir_temporal(dir.path(), "acuse.pdf", b"%PDF-1.7 acuse");
        let info = match agregar_en(
            &mut *c,
            &b,
            ambito,
            TipoDocumento::Revision(TipoDocumentoRevision::Solicitud),
            &r1,
        )
        .unwrap()
        {
            ResultadoAgregar::Agregado(i) => i,
            _ => panic!("esperaba agregado"),
        };

        // Cambio normal local.
        let nueva = cambiar_tipo_en(
            &mut *c,
            &b,
            &info.clave,
            TipoDocumento::Revision(TipoDocumentoRevision::Entrega),
            &sin_remoto,
        )
        .unwrap();
        assert!(nueva.contains("/Entrega/"));
        assert_eq!(leer_en(&mut *c, &b, &nueva, &sin_remoto).unwrap(), b"%PDF-1.7 acuse");
        assert!(!existe_objeto(&mut *c, &info.clave).unwrap());

        // Simula objeto remoto no presente localmente: si falla el remoto, no se pierde el índice.
        let clave_remota = format!("DOCUMENTOS/{rev}/Otros/aabbccdd_remoto.pdf");
        let id_obj = Uuid::now_v7();
        c.execute(
            "INSERT INTO vault_objects (id, s3_key, categoria, sha256, size_bytes, nombre_original, estado, sync_state, local_present)
             VALUES ($1, $2, $3, 'aabbccdd', 10, 'aabbccdd_remoto.pdf', 'ACTIVO', 'PENDIENTE_BAJADA', 0)",
            &[&id_obj, &clave_remota, &CATEGORIA_DOCUMENTOS],
        )
        .unwrap();
        assert!(cambiar_tipo_en(
            &mut *c,
            &b,
            &clave_remota,
            TipoDocumento::Revision(TipoDocumentoRevision::Conclusion),
            &sin_remoto,
        )
        .is_err());
        assert!(existe_objeto(&mut *c, &clave_remota).unwrap());

        // Con remoto disponible, lo baja primero y luego cambia de tipo.
        let contenido_remoto = b"%PDF-1.7 desde otra compu".to_vec();
        let mapa = HashMap::from([(clave_remota.clone(), contenido_remoto.clone())]);
        let remoto_ok = move || -> Result<Box<dyn AlmacenObjetos>, String> {
            Ok(Box::new(RemotoEnMemoria { objetos: Mutex::new(mapa.clone()) }))
        };
        let movida = cambiar_tipo_en(
            &mut *c,
            &b,
            &clave_remota,
            TipoDocumento::Revision(TipoDocumentoRevision::Conclusion),
            &remoto_ok,
        )
        .unwrap();
        assert!(movida.contains("/Conclusion/"));
        assert_eq!(leer_en(&mut *c, &b, &movida, &sin_remoto).unwrap(), contenido_remoto);
        assert!(!existe_objeto(&mut *c, &clave_remota).unwrap());
    }

    #[test]
    fn quitar_va_a_papelera_y_mover_todo_por_prefijo() {
        let mut c = conectar();
        let (dir, b) = boveda_temporal();
        let rev = Uuid::now_v7();
        let cli = Uuid::now_v7();
        let r1 = escribir_temporal(dir.path(), "a.pdf", b"%PDF-1.7 A");
        let r2 = escribir_temporal(dir.path(), "b.pdf", b"%PDF-1.7 B");
        let rc = escribir_temporal(dir.path(), "acta.pdf", b"%PDF-1.7 ACTA");

        let i1 = match agregar_en(
            &mut *c,
            &b,
            AmbitoDocumento::Revision(rev),
            TipoDocumento::Revision(TipoDocumentoRevision::Solicitud),
            &r1,
        )
        .unwrap()
        {
            ResultadoAgregar::Agregado(i) => i,
            _ => panic!(),
        };
        agregar_en(
            &mut *c,
            &b,
            AmbitoDocumento::Revision(rev),
            TipoDocumento::Revision(TipoDocumentoRevision::Entrega),
            &r2,
        )
        .unwrap();
        agregar_en(
            &mut *c,
            &b,
            AmbitoDocumento::Cliente(cli),
            TipoDocumento::Cliente(TipoDocumentoCliente::Acta),
            &rc,
        )
        .unwrap();

        assert!(quitar_en(&mut *c, &i1.clave).unwrap());
        assert_eq!(listar_en(&mut *c, AmbitoDocumento::Revision(rev)).unwrap().len(), 1);
        let trash_estado: Option<String> = c
            .query_opt(
                "SELECT estado FROM vault_objects WHERE trash_s3_key = $1",
                &[&i1.clave],
            )
            .unwrap()
            .map(|f| f.get(0));
        assert_eq!(trash_estado.as_deref(), Some("TRASH"));

        assert_eq!(mover_todo_a_papelera_en(&mut *c, &prefijo_revision(rev)).unwrap(), 1);
        assert!(listar_en(&mut *c, AmbitoDocumento::Revision(rev)).unwrap().is_empty());
        // Los documentos del cliente siguen intactos.
        assert_eq!(listar_en(&mut *c, AmbitoDocumento::Cliente(cli)).unwrap().len(), 1);
    }

    #[test]
    fn renombrar_no_afecta_y_dos_revisiones_homonimas_no_se_mezclan() {
        let mut c = conectar();
        let (dir, b) = boveda_temporal();
        let rev_a = Uuid::now_v7();
        let rev_b = Uuid::now_v7();
        let c_id = Uuid::now_v7();
        let rp_a = Uuid::now_v7();
        let rp_b = Uuid::now_v7();

        c.execute("INSERT INTO clientes (id, nombre) VALUES ($1, 'CLIENTE DEMO')", &[&c_id]).unwrap();
        c.execute(
            "INSERT INTO registros_patronales (id, id_cliente, registro) VALUES ($1, $2, 'A0000000101'), ($3, $2, 'A0000000102')",
            &[&rp_a, &c_id, &rp_b],
        )
        .unwrap();
        c.execute(
            "INSERT INTO revisiones (id, id_registro_patronal, nombre) VALUES ($1, $2, 'REV IGUAL'), ($3, $4, 'REV IGUAL')",
            &[&rev_a, &rp_a, &rev_b, &rp_b],
        )
        .unwrap();

        let dir_a = dir.path().join("a");
        let dir_b = dir.path().join("b");
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        let fa = escribir_temporal(&dir_a, "doc.pdf", b"%PDF-1.7 de revision A");
        let fb = escribir_temporal(&dir_b, "doc.pdf", b"%PDF-1.7 de revision B");
        agregar_en(
            &mut *c,
            &b,
            AmbitoDocumento::Revision(rev_a),
            TipoDocumento::Revision(TipoDocumentoRevision::Solicitud),
            &fa,
        )
        .unwrap();
        agregar_en(
            &mut *c,
            &b,
            AmbitoDocumento::Revision(rev_b),
            TipoDocumento::Revision(TipoDocumentoRevision::Solicitud),
            &fb,
        )
        .unwrap();

        // Renombrar revisión A no afecta sus documentos ni los mezcla con revisión B.
        c.execute("UPDATE revisiones SET nombre = 'REV RENOMBRADA' WHERE id = $1", &[&rev_a]).unwrap();
        let la = listar_en(&mut *c, AmbitoDocumento::Revision(rev_a)).unwrap();
        let lb = listar_en(&mut *c, AmbitoDocumento::Revision(rev_b)).unwrap();
        assert_eq!(la.len(), 1);
        assert_eq!(lb.len(), 1);
        assert_eq!(leer_en(&mut *c, &b, &la[0].clave, &sin_remoto).unwrap(), b"%PDF-1.7 de revision A");
        assert_eq!(leer_en(&mut *c, &b, &lb[0].clave, &sin_remoto).unwrap(), b"%PDF-1.7 de revision B");
    }

    #[test]
    fn validar_rechaza_efirma_doble_extension_y_contenido() {
        for nombre in [
            "FIEL.key",
            "fiel.CER",
            "cert.pfx",
            "otro.p12",
            "llave.pem",
            "solicitud.req",
            "archivo.sdg",
            "llave.key.txt",
            "certificado.cer.pdf",
            ".pem",
        ] {
            let err = validar_archivo(nombre, 100, b"hola").unwrap_err();
            assert_eq!(err, MSG_RECHAZO_EFIRMA, "falló para {nombre}");
        }

        let pem_key = b"-----BEGIN ENCRYPTED PRIVATE KEY-----\nMII...";
        assert_eq!(validar_archivo("nota.txt", pem_key.len() as u64, pem_key).unwrap_err(), MSG_RECHAZO_EFIRMA);
        let pem_cert = b"-----BEGIN CERTIFICATE-----\nMII...";
        assert_eq!(validar_archivo("nota.txt", pem_cert.len() as u64, pem_cert).unwrap_err(), MSG_RECHAZO_EFIRMA);
    }

    #[test]
    fn validar_sin_extension_y_limites_y_rechazos_generales() {
        let asc = "01020304056PEREZ LOPEZ JUAN                 00035000\r\n".as_bytes();
        assert!(validar_archivo("MOV_IMSS_ASC", asc.len() as u64, asc).is_ok());

        let latin1 = b"C\xe9dula de prueba con acento\n";
        assert!(validar_archivo("DESC_2026", latin1.len() as u64, latin1).is_ok());

        let bin_nul = b"MZ\x90\x00\x03\x00\x00\x00";
        let err_bin = validar_archivo("ASC_MALO", bin_nul.len() as u64, bin_nul).unwrap_err();
        assert!(err_bin.contains("pdf") && err_bin.contains("xml"));

        let err_zip = validar_archivo("paquete.zip", 100, b"PK\x03\x04").unwrap_err();
        assert!(err_zip.contains("pdf") && err_zip.contains("ASC/DESC"));
        assert!(validar_archivo("paquete.rar", 100, b"Rar!").is_err());
        assert!(validar_archivo("instalar.exe", 100, b"MZ").is_err());

        assert!(validar_archivo("vacio.pdf", 0, b"").is_err());
        assert!(validar_archivo("enorme.pdf", MAX_BYTES_ARCHIVO + 1, b"%PDF").is_err());
        assert!(!pide_confirmacion(UMBRAL_CONFIRMACION_BYTES));
        assert!(pide_confirmacion(UMBRAL_CONFIRMACION_BYTES + 1));

        assert_eq!(nombre_para_abrir("MOV_IMSS_ASC"), "MOV_IMSS_ASC.txt");
        assert_eq!(nombre_para_abrir("acuse.pdf"), "acuse.pdf");
    }

    #[test]
    fn sanear_nombre_acentos_barras_puntos_largo_y_reservados_windows() {
        let con_acentos = sanear_nombre("Prórroga revisión ñandú.pdf");
        assert_eq!(con_acentos, "Prórroga revisión ñandú.pdf");

        let con_peligro = sanear_nombre("../../carpeta/sub\\archivo..final.pdf");
        assert!(!con_peligro.contains('/'));
        assert!(!con_peligro.contains('\\'));
        assert!(!con_peligro.contains(".."));
        assert!(con_peligro.ends_with(".pdf"));

        let muy_largo = format!("{}.docx", "á".repeat(180));
        let acortado = sanear_nombre(&muy_largo);
        assert!(acortado.chars().count() <= MAX_CARACTERES_NOMBRE);
        assert!(acortado.ends_with(".docx"));

        for res in ["CON", "con.txt", "NUL", "nul.pdf", "COM1.xml", "LPT9.xlsx", "PRN", "AUX"] {
            let s = sanear_nombre(res);
            assert!(s.starts_with('_'), "debía anteponer _ a {res}, salió {s}");
        }

        assert_eq!(nombre_mostrado("a1b2c3d4_acuse.pdf"), "acuse.pdf");
        assert_eq!(nombre_mostrado("sin_prefijo.pdf"), "sin_prefijo.pdf");
    }
}
