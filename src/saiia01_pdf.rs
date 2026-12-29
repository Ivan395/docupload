//! Llenado del formato oficial SAIIA-01 sobre el PDF oficial del IMSS usando MuPDF 0.8.
//!
//! No escribe nada en los campos «operados» ni «erróneos»: los llena el IMSS.

use chrono::NaiveDate;
use mupdf::pdf::PdfDocument;
use mupdf::shape::Shape;
use mupdf::Font;
use serde::{Deserialize, Serialize};

use crate::corp01_pdf::{escribir_casilla, escribir_fecha, Alineacion, Casilla, DESPEJE_LINEA};
use crate::movafil_escrito::folio_corto;

/// Plantilla oficial del IMSS (1 página, 612 × 963.78 pt).
const PLANTILLA: &[u8] = include_bytes!("../ui/assets/saiia01_imss.pdf");

/// Resultado de generar el formato SAIIA-01 en memoria.
#[derive(Debug, Clone)]
pub struct PdfSaiia01 {
    pub bytes: Vec<u8>,
    /// Etiquetas de las casillas cuyo texto no cupo ni a la letra mínima (5.5 pt).
    pub ajustados: Vec<String>,
}

/// Datos necesarios para llenar el formato SAIIA-01.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatosSaiia {
    pub delegacion: String,
    pub subdelegacion: String,
    pub razon_social: String,
    pub registro: String,
    pub representante: String,
    pub fecha: Option<NaiveDate>,
}

impl DatosSaiia {
    /// Etiquetas de los datos obligatorios que estén vacíos o inválidos.
    pub fn faltantes(&self) -> Vec<&'static str> {
        let mut out: Vec<&'static str> = [
            (&self.representante, "representante legal"),
            (&self.razon_social, "razón social"),
            (&self.registro, "registro patronal"),
            (&self.delegacion, "delegación"),
            (&self.subdelegacion, "subdelegación"),
        ]
        .into_iter()
        .filter(|(valor, _)| valor.trim().is_empty())
        .map(|(_, etiqueta)| etiqueta)
        .collect();

        if !self.registro.trim().is_empty() {
            let alfanum = self
                .registro
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .count();
            if alfanum != 11 {
                out.push("registro patronal (debe tener 11 letras o números)");
            }
        }

        if self.fecha.is_none() {
            out.push("fecha");
        }

        out
    }
}

/// Nombre sugerido para el archivo PDF: `SAIIA-01 {folio corto}.pdf`.
pub fn nombre_archivo(folio: &str) -> String {
    let corto = folio_corto(folio);
    if corto.is_empty() {
        "SAIIA-01.pdf".to_string()
    } else {
        format!("SAIIA-01 {corto}.pdf")
    }
}

// `escribir_casilla` coloca la línea base en `y_linea - DESPEJE_LINEA`, así que se suma `DESPEJE_LINEA`
// para ubicar cada texto exactamente sobre la línea base indicada del formato SAIIA-01.
const C_DIA: Casilla = Casilla { clave: "día", x0: 425.0, x1: 441.0, y_linea: 191.0 + DESPEJE_LINEA, y_tope: 179.0, alineacion: Alineacion::Centro };
const C_MES: Casilla = Casilla { clave: "mes", x0: 461.0, x1: 482.0, y_linea: 191.0 + DESPEJE_LINEA, y_tope: 179.0, alineacion: Alineacion::Centro };
const C_ANIO: Casilla = Casilla { clave: "año", x0: 503.0, x1: 527.0, y_linea: 191.0 + DESPEJE_LINEA, y_tope: 179.0, alineacion: Alineacion::Centro };
const C_DELEGACION: Casilla = Casilla { clave: "delegación", x0: 432.0, x1: 575.0, y_linea: 217.0 + DESPEJE_LINEA, y_tope: 205.0, alineacion: Alineacion::Izquierda };
const C_SUBDELEGACION: Casilla = Casilla { clave: "subdelegación", x0: 442.0, x1: 575.0, y_linea: 237.0 + DESPEJE_LINEA, y_tope: 224.0, alineacion: Alineacion::Izquierda };
const C_RAZON_SOCIAL: Casilla = Casilla { clave: "razón social", x0: 76.0, x1: 575.0, y_linea: 285.0 + DESPEJE_LINEA, y_tope: 271.0, alineacion: Alineacion::Izquierda };
const C_REGISTRO: Casilla = Casilla { clave: "registro patronal", x0: 52.0, x1: 300.0, y_linea: 331.0 + DESPEJE_LINEA, y_tope: 319.0, alineacion: Alineacion::Izquierda };
const C_REPRESENTANTE: Casilla = Casilla { clave: "representante legal", x0: 46.0, x1: 293.0, y_linea: 637.0 + DESPEJE_LINEA, y_tope: 620.0, alineacion: Alineacion::Centro };

/// Genera en memoria el PDF del formato SAIIA-01 sobre la plantilla oficial del IMSS.
/// Nunca escribe nada en «operados» ni «erróneos».
pub fn generar(datos: &DatosSaiia) -> Result<PdfSaiia01, String> {
    let mut doc = PdfDocument::from_copied_bytes(PLANTILLA)
        .map_err(|e| format!("No se pudo abrir la plantilla SAIIA-01: {e}"))?;
    let mut page = doc
        .load_pdf_page(0)
        .map_err(|e| format!("No se pudo cargar la página de la plantilla SAIIA-01: {e}"))?;
    let font = Font::new("Helvetica")
        .map_err(|e| format!("No se pudo cargar la fuente Helvetica: {e}"))?;

    let mut ajustados = Vec::new();
    {
        let mut shape = Shape::new(&mut page)
            .map_err(|e| format!("No se pudo preparar la escritura sobre el PDF: {e}"))?;

        escribir_fecha(
            &mut shape,
            &font,
            datos.fecha,
            &C_DIA,
            &C_MES,
            &C_ANIO,
            &mut ajustados,
        )?;
        escribir_casilla(&mut shape, &font, &C_DELEGACION, &datos.delegacion, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_SUBDELEGACION, &datos.subdelegacion, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_RAZON_SOCIAL, &datos.razon_social, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_REGISTRO, &datos.registro, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_REPRESENTANTE, &datos.representante, true, &mut ajustados)?;

        shape
            .commit(&mut doc, true)
            .map_err(|e| format!("No se pudo guardar el texto en el formato SAIIA-01: {e}"))?;
    }
    drop(page);

    let mut bytes = Vec::new();
    doc.write_to(&mut bytes)
        .map_err(|e| format!("No se pudo serializar el PDF SAIIA-01: {e}"))?;

    Ok(PdfSaiia01 { bytes, ajustados })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use mupdf::{Document, TextPageFlags};

    type CharPos = (char, f32, f32, f32, f32);

    fn datos_demo() -> DatosSaiia {
        DatosSaiia {
            delegacion: "COAHUILA".into(),
            subdelegacion: "TORREÓN".into(),
            razon_social: "CONSTRUCTORA Y DISEÑOS PEÑA SA DE CV".into(),
            registro: "A0000000101".into(),
            representante: "MARÍA JOSÉ PEÑA GÜEMES".into(),
            fecha: NaiveDate::from_ymd_opt(2026, 12, 28),
        }
    }

    fn extraer_texto_y_chars(bytes: &[u8]) -> (i32, String, Vec<CharPos>) {
        let doc = Document::from_copied_bytes(bytes, "application/pdf").unwrap();
        let n = doc.page_count().unwrap();
        let page = doc.load_page(0).unwrap();
        let tp = page.to_text_page(TextPageFlags::empty()).unwrap();
        let texto = tp.to_text().unwrap();
        let mut chars = Vec::new();
        for block in tp.blocks() {
            for line in block.lines() {
                for ch in line.chars() {
                    if let Some(c) = ch.char() {
                        let q = ch.quad();
                        let x0 = q.ul.x.min(q.ll.x);
                        let x1 = q.ur.x.max(q.lr.x);
                        let y0 = q.ul.y.min(q.ur.y);
                        let y1 = q.ll.y.max(q.lr.y);
                        chars.push((c, x0, y0, x1, y1));
                    }
                }
            }
        }
        (n, texto, chars)
    }

    fn chars_agregados(generado: &[CharPos]) -> Vec<CharPos> {
        let (_, _, base) = extraer_texto_y_chars(PLANTILLA);
        let mut conteo: HashMap<(char, i32, i32), usize> = HashMap::new();
        for (c, x0, y0, _, _) in base {
            let clave = (c, (x0 * 2.0).round() as i32, (y0 * 2.0).round() as i32);
            *conteo.entry(clave).or_insert(0) += 1;
        }
        generado
            .iter()
            .copied()
            .filter(|(c, x0, y0, _, _)| {
                let clave = (*c, (x0 * 2.0).round() as i32, (y0 * 2.0).round() as i32);
                if let Some(n) = conteo.get_mut(&clave) {
                    if *n > 0 {
                        *n -= 1;
                        return false;
                    }
                }
                true
            })
            .collect()
    }

    fn dentro(pos: &CharPos, c: &Casilla) -> bool {
        let (_, x0, y0, x1, y1) = *pos;
        let y_base = c.y_linea - DESPEJE_LINEA;
        x0 >= c.x0 - 0.5 && x1 <= c.x1 + 0.5 && y0 >= c.y_tope - 2.0 && y1 <= y_base + 3.5
    }

    fn texto_en_casilla(chars: &[CharPos], c: &Casilla) -> String {
        let mut filtrados: Vec<CharPos> = chars
            .iter()
            .copied()
            .filter(|p| !p.0.is_whitespace() && dentro(p, c))
            .collect();
        filtrados.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap());
        filtrados.into_iter().map(|(ch, _, _, _, _)| ch).collect()
    }

    fn contiene_11_digitos_seguidos(texto: &str) -> bool {
        let mut seguidos = 0usize;
        for ch in texto.chars() {
            if ch.is_ascii_digit() {
                seguidos += 1;
                if seguidos >= 11 {
                    return true;
                }
            } else {
                seguidos = 0;
            }
        }
        false
    }

    #[test]
    fn plantilla_no_tiene_datos_reales() {
        let (paginas, texto, _) = extraer_texto_y_chars(PLANTILLA);
        assert_eq!(paginas, 1);
        assert!(!texto.contains('@'), "la plantilla SAIIA-01 contiene '@'");
        assert!(
            !contiene_11_digitos_seguidos(&texto),
            "la plantilla SAIIA-01 contiene 11 dígitos consecutivos"
        );
    }

    #[test]
    fn cada_dato_cae_en_su_casilla_y_no_toca_operados_ni_erroneos() {
        let datos = datos_demo();
        let pdf = generar(&datos).unwrap();
        assert!(pdf.ajustados.is_empty(), "no debía ajustar: {:?}", pdf.ajustados);
        let bytes = pdf.bytes;
        if let Ok(dir) = std::env::var("ESCRITOS_SALIDA") {
            std::fs::write(std::path::Path::new(&dir).join("saiia01.pdf"), &bytes).unwrap();
        }
        let (paginas, _, chars) = extraer_texto_y_chars(&bytes);
        assert_eq!(paginas, 1);

        let nuevos = chars_agregados(&chars);
        let casillas = [
            (&C_DIA, "28"),
            (&C_MES, "12"),
            (&C_ANIO, "2026"),
            (&C_DELEGACION, "COAHUILA"),
            (&C_SUBDELEGACION, "TORREÓN"),
            (&C_RAZON_SOCIAL, "CONSTRUCTORAYDISEÑOSPEÑASADECV"),
            (&C_REGISTRO, "A0000000101"),
            (&C_REPRESENTANTE, "MARÍAJOSÉPEÑAGÜEMES"),
        ];

        for (casilla, esperado) in casillas {
            let hallado = texto_en_casilla(&nuevos, casilla);
            assert!(
                hallado.contains(esperado),
                "En casilla «{}» esperaba «{esperado}», se obtuvo «{hallado}»",
                casilla.clave
            );
        }

        // Ningún carácter nuevo debe quedar fuera de las 8 casillas permitidas
        // (lo que garantiza que «operados» y «erróneos» quedan sin tocar).
        for p in &nuevos {
            if p.0.is_whitespace() {
                continue;
            }
            let en_alguna = casillas.iter().any(|(c, _)| dentro(p, c));
            assert!(
                en_alguna,
                "Se escribió carácter '{}' fuera de las casillas permitidas en ({:.1}, {:.1}..{:.1}, {:.1})",
                p.0, p.1, p.2, p.3, p.4
            );
        }
    }

    #[test]
    fn faltantes_detecta_todos_los_obligatorios() {
        let vacio = DatosSaiia::default();
        assert_eq!(
            vacio.faltantes(),
            vec![
                "representante legal",
                "razón social",
                "registro patronal",
                "delegación",
                "subdelegación",
                "fecha",
            ]
        );
        assert!(datos_demo().faltantes().is_empty());

        let mut rp_corto = datos_demo();
        rp_corto.registro = "A0001".into();
        assert_eq!(
            rp_corto.faltantes(),
            vec!["registro patronal (debe tener 11 letras o números)"]
        );

        let mut sin_fecha = datos_demo();
        sin_fecha.fecha = None;
        assert_eq!(sin_fecha.faltantes(), vec!["fecha"]);
    }

    #[test]
    fn reporta_casilla_en_ajustados_cuando_no_cabe() {
        let mut datos = datos_demo();
        datos.delegacion = "DELEGACION EXTREMADAMENTE LARGA ".repeat(6);
        let pdf = generar(&datos).unwrap();
        assert!(
            pdf.ajustados.iter().any(|c| c == "delegación"),
            "esperaba 'delegación' en ajustados: {:?}",
            pdf.ajustados
        );
    }

    #[test]
    fn nombre_archivo_usa_folio_corto() {
        assert_eq!(nombre_archivo("0503/CCE/2026/0042"), "SAIIA-01 42.pdf");
        assert_eq!(nombre_archivo(""), "SAIIA-01.pdf");
        assert_eq!(nombre_archivo("S/F"), "SAIIA-01.pdf");
    }
}
