//! Protocolo binario con marco de longitud (u32 little-endian) entre la aplicación
//! y el proceso trabajador `docu_ffacd --ocr-trabajador`.

use std::io::{self, ErrorKind, Read, Write};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// Límite de seguridad por marco (256 MiB) para evitar asignaciones descontroladas ante datos dañados.
pub const MAX_MARCO_BYTES: u32 = 256 * 1024 * 1024;

/// Solicitud inicial del proceso principal hacia el trabajador.
/// Después de este marco JSON se envía un segundo marco con los bytes crudos del PDF.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeticionOcr {
    /// Índices de página (base 0) que deben leerse con OCR.
    pub paginas: Vec<usize>,
    /// Si es verdadero, el trabajador debe usar CPU aunque haya GPU disponible.
    pub forzar_cpu: bool,
}

/// Letra o token reconocido en una página, expresado en puntos PDF.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LetraOcr {
    /// Texto reconocido (normalmente un carácter o token corto).
    pub texto: String,
    /// Coordenada horizontal inicial en puntos PDF.
    pub x0: f32,
    /// Coordenada horizontal final en puntos PDF.
    pub x1: f32,
    /// Coordenada vertical de la línea base en puntos PDF (origen arriba-izquierda).
    pub linea_base: f32,
    /// Confianza del reconocedor (0.0 a 1.0).
    pub confianza: f32,
    /// Identificador de la caja de texto detectada a la que pertenece la letra.
    #[serde(default)]
    pub caja: usize,
    /// Alto de la letra en puntos; sirve para separar renglones (0 si se desconoce).
    #[serde(default)]
    pub alto: f32,
}

/// Resultado de OCR de una sola página.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PaginaOcr {
    /// Índice de página (base 0) dentro del PDF original.
    pub indice: usize,
    /// Ancho de la página ya orientada para lectura, en puntos PDF.
    pub ancho_pt: f32,
    /// Alto de la página ya orientada para lectura, en puntos PDF.
    pub alto_pt: f32,
    /// Letras detectadas y reconocidas en puntos PDF.
    pub letras: Vec<LetraOcr>,
}

/// Cada marco JSON devuelto por el trabajador para una petición.
/// Se emite uno de tipo `Pagina` por cada página procesada y uno final de tipo `Fin`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "tipo", rename_all = "snake_case")]
pub enum RespuestaTrabajador {
    Pagina(PaginaOcr),
    Fin {
        /// Procesador realmente usado (`"WebGPU"` o `"CPU"`).
        procesador: String,
        /// Mensaje de error si la petición no pudo completarse.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
}

/// Escribe un marco prefijado por su longitud en `u32` little-endian y vacía el búfer.
pub fn escribir_marco<W: Write>(salida: &mut W, datos: &[u8]) -> io::Result<()> {
    let largo = u32::try_from(datos.len()).map_err(|_| {
        io::Error::new(
            ErrorKind::InvalidInput,
            "el marco supera el tamaño máximo representable en u32",
        )
    })?;
    if largo > MAX_MARCO_BYTES {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("el marco ({largo} bytes) supera el límite permitido de {MAX_MARCO_BYTES} bytes"),
        ));
    }
    salida.write_all(&largo.to_le_bytes())?;
    if !datos.is_empty() {
        salida.write_all(datos)?;
    }
    salida.flush()
}

/// Lee un marco prefijado por su longitud en `u32` little-endian.
///
/// Devuelve `Ok(None)` únicamente en un fin de flujo limpio antes del primer byte del encabezado.
/// Si el encabezado o el cuerpo quedan truncados, devuelve `Err(ErrorKind::UnexpectedEof)`.
pub fn leer_marco<R: Read>(entrada: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut primero = [0u8; 1];
    loop {
        match entrada.read(&mut primero) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }

    let mut resto = [0u8; 3];
    entrada.read_exact(&mut resto)?;
    let largo = u32::from_le_bytes([primero[0], resto[0], resto[1], resto[2]]);
    if largo > MAX_MARCO_BYTES {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!("marco recibido demasiado grande: {largo} bytes (límite {MAX_MARCO_BYTES})"),
        ));
    }

    let mut datos = vec![0u8; largo as usize];
    if largo > 0 {
        entrada.read_exact(&mut datos)?;
    }
    Ok(Some(datos))
}

/// Serializa `valor` como JSON y lo escribe en un marco de longitud.
pub fn escribir_json<W: Write, T: Serialize>(salida: &mut W, valor: &T) -> io::Result<()> {
    let bytes = serde_json::to_vec(valor)
        .map_err(|e| io::Error::new(ErrorKind::InvalidData, format!("no se pudo serializar JSON: {e}")))?;
    escribir_marco(salida, &bytes)
}

/// Lee un marco de longitud y lo deserializa como JSON.
pub fn leer_json<R: Read, T: DeserializeOwned>(entrada: &mut R) -> io::Result<Option<T>> {
    let Some(bytes) = leer_marco(entrada)? else {
        return Ok(None);
    };
    let valor = serde_json::from_slice(&bytes)
        .map_err(|e| io::Error::new(ErrorKind::InvalidData, format!("JSON inválido en marco OCR: {e}")))?;
    Ok(Some(valor))
}

/// Decodifica un marco ya leído como JSON.
pub fn decodificar_json<T: DeserializeOwned>(bytes: &[u8]) -> io::Result<T> {
    serde_json::from_slice(bytes)
        .map_err(|e| io::Error::new(ErrorKind::InvalidData, format!("JSON inválido en marco OCR: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn marco_ida_y_vuelta_con_json_binario_y_vacio() {
        let mut buf = Vec::new();
        let peticion = PeticionOcr {
            paginas: vec![0, 2],
            forzar_cpu: false,
        };
        escribir_json(&mut buf, &peticion).unwrap();
        escribir_marco(&mut buf, b"%PDF-1.4\x00contenido").unwrap();
        escribir_marco(&mut buf, &[]).unwrap();

        let pagina = RespuestaTrabajador::Pagina(PaginaOcr {
            indice: 0,
            ancho_pt: 612.0,
            alto_pt: 792.0,
            letras: vec![LetraOcr {
                texto: "A".to_string(),
                x0: 10.5,
                x1: 18.0,
                linea_base: 42.25,
                confianza: 0.98,
                caja: 0,
                alto: 7.0,
            }],
        });
        escribir_json(&mut buf, &pagina).unwrap();
        escribir_json(
            &mut buf,
            &RespuestaTrabajador::Fin {
                procesador: "CPU".to_string(),
                error: None,
            },
        )
        .unwrap();

        let mut cursor = Cursor::new(buf);
        let p_leida: PeticionOcr = leer_json(&mut cursor).unwrap().unwrap();
        assert_eq!(p_leida, peticion);

        let pdf = leer_marco(&mut cursor).unwrap().unwrap();
        assert_eq!(pdf, b"%PDF-1.4\x00contenido");

        let vacio = leer_marco(&mut cursor).unwrap().unwrap();
        assert!(vacio.is_empty());

        let r1: RespuestaTrabajador = leer_json(&mut cursor).unwrap().unwrap();
        assert_eq!(r1, pagina);

        let r2: RespuestaTrabajador = leer_json(&mut cursor).unwrap().unwrap();
        assert_eq!(
            r2,
            RespuestaTrabajador::Fin {
                procesador: "CPU".to_string(),
                error: None,
            }
        );

        assert!(leer_marco(&mut cursor).unwrap().is_none());
    }

    #[test]
    fn marco_rechaza_encabezado_truncado_y_longitud_excesiva() {
        let mut truncado = Cursor::new(vec![0x01, 0x02]);
        let err = leer_marco(&mut truncado).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::UnexpectedEof);

        let mut enorme = Cursor::new((MAX_MARCO_BYTES + 1).to_le_bytes().to_vec());
        let err = leer_marco(&mut enorme).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidData);
    }

    #[test]
    fn marco_vacio_devuelve_none() {
        let mut vacio = Cursor::new(Vec::<u8>::new());
        assert!(leer_marco(&mut vacio).unwrap().is_none());
    }
}
