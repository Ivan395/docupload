//! Llenado del formato oficial CORP-03 («Solicitud de Prórroga»)
//! sobre el PDF oficial del IMSS usando MuPDF 0.8.

use chrono::NaiveDate;
use mupdf::pdf::PdfDocument;
use mupdf::shape::{PdfColor, Shape, TextOptions};
use mupdf::{Font, Point, SimpleFontEncoding};
use serde::{Deserialize, Serialize};

use crate::corp01_pdf::{
    escribir_casilla, escribir_fecha, normalizar_latin, partir_sin_recortar,
    Alineacion, Casilla, DESPEJE_LINEA, INTERLINEA, MARGEN_X, TAM_MAX, TAM_MIN,
};
use crate::corp02::Domicilio;

/// Plantilla oficial del IMSS (1 página, 612.12 × 792.12 pt).
const PLANTILLA: &[u8] = include_bytes!("../ui/assets/corp03_imss.pdf");

/// Resultado de generar la solicitud CORP-03 en memoria.
#[derive(Debug, Clone)]
pub struct PdfCorp03 {
    pub bytes: Vec<u8>,
    /// Etiquetas de las casillas cuyo texto no cupo ni a la letra mínima (5.5 pt).
    pub ajustados: Vec<String>,
}

/// Datos necesarios para llenar el formato oficial CORP-03.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatosCorp03 {
    pub subdelegacion: String,
    pub razon_social: String,
    pub folio: String,
    pub registro: String,
    pub curp: String,
    pub rfc: String,
    pub fiscal: Domicilio,
    pub telefono: String,
    pub correo: String,
    pub motivo: String,
    pub representante: String,
    pub lugar: String,
    pub fecha: Option<NaiveDate>,
}

// Líneas del formato CORP-03 (y de la línea; x inicial–final), centradas y en mayúsculas salvo correo.
const C_SUBDELEGACION: Casilla = Casilla { clave: "subdelegación", x0: 204.8, x1: 428.5, y_linea: 122.6, y_tope: 104.0, alineacion: Alineacion::Centro };
const C_NOMBRE: Casilla = Casilla { clave: "razón social", x0: 27.0, x1: 408.0, y_linea: 166.8, y_tope: 137.0, alineacion: Alineacion::Centro };
const C_FOLIO: Casilla = Casilla { clave: "folio", x0: 421.0, x1: 584.0, y_linea: 166.8, y_tope: 137.0, alineacion: Alineacion::Centro };
const C_REGISTRO: Casilla = Casilla { clave: "registro patronal", x0: 32.0, x1: 174.0, y_linea: 201.2, y_tope: 180.0, alineacion: Alineacion::Centro };
const C_CURP: Casilla = Casilla { clave: "CURP", x0: 206.0, x1: 407.0, y_linea: 201.2, y_tope: 180.0, alineacion: Alineacion::Centro };
const C_RFC: Casilla = Casilla { clave: "RFC", x0: 427.0, x1: 581.0, y_linea: 201.2, y_tope: 180.0, alineacion: Alineacion::Centro };

const C_FISCAL_CALLE: Casilla = Casilla { clave: "calle del domicilio fiscal", x0: 27.0, x1: 218.0, y_linea: 283.6, y_tope: 256.0, alineacion: Alineacion::Centro };
const C_FISCAL_NUM_EXT: Casilla = Casilla { clave: "núm. exterior fiscal", x0: 231.0, x1: 306.0, y_linea: 283.6, y_tope: 256.0, alineacion: Alineacion::Centro };
const C_FISCAL_NUM_INT: Casilla = Casilla { clave: "núm. interior fiscal", x0: 318.0, x1: 386.0, y_linea: 283.6, y_tope: 256.0, alineacion: Alineacion::Centro };
const C_FISCAL_COLONIA: Casilla = Casilla { clave: "colonia del domicilio fiscal", x0: 399.0, x1: 584.0, y_linea: 283.6, y_tope: 256.0, alineacion: Alineacion::Centro };
const C_FISCAL_MUN: Casilla = Casilla { clave: "municipio del domicilio fiscal", x0: 27.0, x1: 182.0, y_linea: 321.5, y_tope: 296.0, alineacion: Alineacion::Centro };
const C_FISCAL_LOC: Casilla = Casilla { clave: "localidad del domicilio fiscal", x0: 195.0, x1: 336.0, y_linea: 321.5, y_tope: 296.0, alineacion: Alineacion::Centro };
const C_FISCAL_ENT: Casilla = Casilla { clave: "entidad del domicilio fiscal", x0: 349.0, x1: 508.0, y_linea: 321.5, y_tope: 296.0, alineacion: Alineacion::Centro };
const C_FISCAL_CP: Casilla = Casilla { clave: "C.P. del domicilio fiscal", x0: 521.0, x1: 585.0, y_linea: 321.5, y_tope: 296.0, alineacion: Alineacion::Centro };

const C_TELEFONO: Casilla = Casilla { clave: "teléfono", x0: 27.0, x1: 308.0, y_linea: 352.4, y_tope: 334.0, alineacion: Alineacion::Centro };
const C_CORREO: Casilla = Casilla { clave: "correo electrónico", x0: 325.0, x1: 585.0, y_linea: 352.4, y_tope: 334.0, alineacion: Alineacion::Centro };

const MOTIVO_X0: f32 = 34.0;
const MOTIVO_X1: f32 = 578.0;
const MOTIVO_Y_TOPE: f32 = 403.0;
const MOTIVO_LINEAS_Y: [f32; 7] = [415.9, 430.2, 444.4, 458.5, 472.8, 487.0, 501.1];

const C_REPRESENTANTE: Casilla = Casilla { clave: "representante legal", x0: 30.0, x1: 410.0, y_linea: 591.6, y_tope: 556.0, alineacion: Alineacion::Centro };
const C_LUGAR: Casilla = Casilla { clave: "lugar", x0: 27.0, x1: 230.0, y_linea: 634.1, y_tope: 612.0, alineacion: Alineacion::Centro };
const C_FECHA_DIA: Casilla = Casilla { clave: "día", x0: 296.0, x1: 318.0, y_linea: 634.1, y_tope: 620.0, alineacion: Alineacion::Centro };
const C_FECHA_MES: Casilla = Casilla { clave: "mes", x0: 324.0, x1: 348.0, y_linea: 634.1, y_tope: 620.0, alineacion: Alineacion::Centro };
const C_FECHA_ANIO: Casilla = Casilla { clave: "año", x0: 356.0, x1: 382.0, y_linea: 634.1, y_tope: 620.0, alineacion: Alineacion::Centro };

/// Envuelve el motivo respetando saltos de línea explícitos, normalizando cada renglón
/// a Latin-1 en mayúsculas y partiendo por palabras sin perder ningún carácter.
fn envolver_motivo(font: &Font, texto: &str, ancho_disp: f32, tam: f32) -> Vec<String> {
    let mut lineas = Vec::new();
    let unificado = texto.replace("\r\n", "\n").replace('\r', "\n");
    let recortado = unificado.trim_end_matches('\n');
    for parrafo in recortado.split('\n') {
        let normalizado = normalizar_latin(parrafo.trim());
        let p = normalizar_latin(&normalizado.to_uppercase());
        let p = p.trim();
        if p.is_empty() {
            lineas.push(String::new());
        } else {
            lineas.extend(partir_sin_recortar(font, p, ancho_disp, tam));
        }
    }
    lineas
}

/// Escribe el motivo sobre los 7 renglones del formato CORP-03, bajando el tamaño de letra
/// hasta el mínimo (5.5 pt) si hace falta. Si aun así no cabe en 7 renglones, devuelve un
/// error para evitar que el texto se encime con la sección de abajo.
fn escribir_motivo(
    shape: &mut Shape<'_>,
    font: &Font,
    texto: &str,
) -> Result<(), String> {
    if texto.trim().is_empty() {
        return Ok(());
    }
    let ancho_disp = (MOTIVO_X1 - MOTIVO_X0 - 2.0 * MARGEN_X).max(1.0);
    let asc = font.ascender().clamp(0.72, 0.90);
    let alto_0 = (MOTIVO_LINEAS_Y[0] - DESPEJE_LINEA - MOTIVO_Y_TOPE).max(1.0);
    let tam_max = TAM_MAX.min(alto_0 / asc);

    let mut elegido: Option<(f32, Vec<String>)> = None;
    let mut tam = tam_max;
    while tam > TAM_MIN + 0.001 {
        let cand = envolver_motivo(font, texto, ancho_disp, tam);
        if cand.len() <= MOTIVO_LINEAS_Y.len() {
            elegido = Some((tam, cand));
            break;
        }
        tam -= 0.25;
    }

    let (tam_final, lineas) = match elegido {
        Some((t, ls)) => (t, ls),
        None => {
            let ls = envolver_motivo(font, texto, ancho_disp, TAM_MIN);
            if ls.len() > MOTIVO_LINEAS_Y.len() {
                return Err("El motivo es demasiado largo para el formato; acórtalo.".to_string());
            }
            (TAM_MIN, ls)
        }
    };

    let opts = TextOptions {
        fontname: "helv".to_owned(),
        fontsize: tam_final,
        lineheight: INTERLINEA,
        fill: Some(PdfColor::gray(0.0)),
        simple: true,
        encoding: SimpleFontEncoding::Latin,
        ..Default::default()
    };

    for (idx, linea) in lineas.iter().enumerate() {
        if linea.is_empty() {
            continue;
        }
        let y = MOTIVO_LINEAS_Y[idx] - DESPEJE_LINEA;
        shape
            .insert_text(Point::new(MOTIVO_X0, y), linea, &opts)
            .map_err(|e| format!("Error al escribir «motivo»: {e}"))?;
    }

    Ok(())
}

/// Genera en memoria el PDF de la solicitud de prórroga CORP-03 sobre el formato oficial del IMSS.
pub fn generar(datos: &DatosCorp03) -> Result<PdfCorp03, String> {
    let mut doc = PdfDocument::from_copied_bytes(PLANTILLA)
        .map_err(|e| format!("No se pudo abrir la plantilla CORP-03: {e}"))?;
    let mut page = doc
        .load_pdf_page(0)
        .map_err(|e| format!("No se pudo cargar la página de la plantilla CORP-03: {e}"))?;
    let font = Font::new("Helvetica")
        .map_err(|e| format!("No se pudo cargar la fuente Helvetica: {e}"))?;

    let mut ajustados = Vec::new();
    {
        let mut shape = Shape::new(&mut page)
            .map_err(|e| format!("No se pudo preparar la escritura sobre el PDF: {e}"))?;

        escribir_casilla(&mut shape, &font, &C_SUBDELEGACION, &datos.subdelegacion, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_NOMBRE, &datos.razon_social, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_FOLIO, &datos.folio, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_REGISTRO, &datos.registro, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_CURP, &datos.curp, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_RFC, &datos.rfc, true, &mut ajustados)?;

        let f = &datos.fiscal;
        escribir_casilla(&mut shape, &font, &C_FISCAL_CALLE, &f.calle, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_FISCAL_NUM_EXT, &f.num_ext, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_FISCAL_NUM_INT, &f.num_int, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_FISCAL_COLONIA, &f.colonia, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_FISCAL_MUN, &f.municipio, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_FISCAL_LOC, &f.localidad, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_FISCAL_ENT, &f.entidad, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_FISCAL_CP, &f.cp, true, &mut ajustados)?;

        escribir_casilla(&mut shape, &font, &C_TELEFONO, &datos.telefono, true, &mut ajustados)?;
        // El correo conserva sus mayúsculas y minúsculas originales.
        escribir_casilla(&mut shape, &font, &C_CORREO, &datos.correo, false, &mut ajustados)?;

        escribir_motivo(&mut shape, &font, &datos.motivo)?;

        escribir_casilla(&mut shape, &font, &C_REPRESENTANTE, &datos.representante, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_LUGAR, &datos.lugar, true, &mut ajustados)?;
        escribir_fecha(
            &mut shape,
            &font,
            datos.fecha,
            &C_FECHA_DIA,
            &C_FECHA_MES,
            &C_FECHA_ANIO,
            &mut ajustados,
        )?;

        shape
            .commit(&mut doc, true)
            .map_err(|e| format!("No se pudo guardar el texto en el formato CORP-03: {e}"))?;
    }
    drop(page);

    let mut bytes = Vec::new();
    doc.write_to(&mut bytes)
        .map_err(|e| format!("No se pudo serializar el PDF CORP-03: {e}"))?;

    Ok(PdfCorp03 { bytes, ajustados })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use mupdf::{Document, TextPageFlags};

    type CharPos = (char, f32, f32, f32, f32);

    fn datos_demo() -> DatosCorp03 {
        DatosCorp03 {
            subdelegacion: "TORREÓN".into(),
            razon_social: "EDIFICACIONES Y DISEÑOS PEÑA SA DE CV".into(),
            folio: "0503/CCE/2026/0123".into(),
            registro: "A0000000101".into(),
            curp: "PEGL800101HCOÑPR01".into(),
            rfc: "EDP010101AB1".into(),
            fiscal: Domicilio {
                calle: "CALLE NIÑOS HÉROES".into(),
                num_ext: "126".into(),
                num_int: "4B".into(),
                colonia: "GÜEMES".into(),
                municipio: "TORREÓN".into(),
                localidad: "TORREÓN".into(),
                entidad: "COAHUILA".into(),
                cp: "27000".into(),
            },
            telefono: "8710000000".into(),
            correo: "Contacto@Ejemplo.com".into(),
            motivo: "RECOPILACIÓN DE INFORMACIÓN".into(),
            representante: "MARÍA JOSÉ PEÑA GÜEMES".into(),
            lugar: "TORREÓN, COAHUILA".into(),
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

    fn texto_en_casilla(chars: &[CharPos], c: &Casilla) -> String {
        let mut filtrados: Vec<CharPos> = chars
            .iter()
            .copied()
            .filter(|(ch, x0, y0, x1, y1)| {
                !ch.is_whitespace()
                    && *x0 >= c.x0 - 0.5
                    && *x1 <= c.x1 + 0.5
                    && *y0 >= c.y_tope - 2.0
                    && *y1 <= c.y_linea + 1.0
            })
            .collect();
        filtrados.sort_by(|a, b| {
            let dy = (a.2 - b.2).abs();
            if dy > 3.0 {
                a.2.partial_cmp(&b.2).unwrap()
            } else {
                a.1.partial_cmp(&b.1).unwrap()
            }
        });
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
        assert!(!texto.contains('@'), "la plantilla CORP-03 contiene '@'");
        assert!(
            !contiene_11_digitos_seguidos(&texto),
            "la plantilla CORP-03 contiene 11 dígitos consecutivos"
        );
    }

    #[test]
    fn cada_dato_cae_dentro_de_su_casilla() {
        let datos = datos_demo();
        let pdf = generar(&datos).unwrap();
        if let Ok(dir) = std::env::var("ESCRITOS_SALIDA") {
            std::fs::write(std::path::Path::new(&dir).join("corp03.pdf"), &pdf.bytes).unwrap();
        }
        assert!(pdf.ajustados.is_empty(), "no debía ajustar: {:?}", pdf.ajustados);

        let (paginas, texto, chars) = extraer_texto_y_chars(&pdf.bytes);
        assert_eq!(paginas, 1);
        let nuevos = chars_agregados(&chars);

        let esperados = [
            (&C_SUBDELEGACION, "TORREÓN"),
            (&C_NOMBRE, "EDIFICACIONESYDISEÑOSPEÑASADECV"),
            (&C_FOLIO, "0503/CCE/2026/0123"),
            (&C_REGISTRO, "A0000000101"),
            (&C_CURP, "PEGL800101HCOÑPR01"),
            (&C_RFC, "EDP010101AB1"),
            (&C_FISCAL_CALLE, "CALLENIÑOSHÉROES"),
            (&C_FISCAL_NUM_EXT, "126"),
            (&C_FISCAL_NUM_INT, "4B"),
            (&C_FISCAL_COLONIA, "GÜEMES"),
            (&C_FISCAL_MUN, "TORREÓN"),
            (&C_FISCAL_LOC, "TORREÓN"),
            (&C_FISCAL_ENT, "COAHUILA"),
            (&C_FISCAL_CP, "27000"),
            (&C_TELEFONO, "8710000000"),
            (&C_CORREO, "Contacto@Ejemplo.com"),
            (&C_REPRESENTANTE, "MARÍAJOSÉPEÑAGÜEMES"),
            (&C_LUGAR, "TORREÓN,COAHUILA"),
            (&C_FECHA_DIA, "28"),
            (&C_FECHA_MES, "12"),
            (&C_FECHA_ANIO, "2026"),
        ];

        for (casilla, esperado) in esperados {
            let hallado = texto_en_casilla(&nuevos, casilla);
            assert!(
                hallado.contains(esperado),
                "En casilla «{}» esperaba «{esperado}», se obtuvo «{hallado}»",
                casilla.clave
            );
        }

        assert!(texto.contains("Contacto@Ejemplo.com"), "el correo no conservó mayúsculas/minúsculas");
        assert!(texto.contains("RECOPILACIÓN DE INFORMACIÓN"));
    }

    #[test]
    fn textos_largos_con_acentos_y_enie_caben_en_sus_casillas() {
        let mut datos = datos_demo();
        datos.razon_social = "CONSTRUCTORA, DISEÑO Y URBANIZACIÓN DE LA CAÑADA Y PEÑAÑOLES DEL NORTE SA DE CV".into();
        datos.fiscal.calle = "PROLONGACIÓN BOULEVARD DE LOS NIÑOS HÉROES DE CHAPULTEPEC Y CAÑAVERALES".into();
        datos.representante = "JOSÉ ANTONIO MUÑOZ Y CASTAÑEDA DE LA PEÑA GÜEMES".into();

        let pdf = generar(&datos).unwrap();
        assert!(pdf.ajustados.is_empty(), "debieron caber en sus casillas: {:?}", pdf.ajustados);

        let (_, texto, _) = extraer_texto_y_chars(&pdf.bytes);
        let compacto = texto.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(compacto.contains("CAÑADA"));
        assert!(compacto.contains("HÉROES"));
        assert!(compacto.contains("MUÑOZ"));
        assert!(compacto.contains("CASTAÑEDA"));
    }

    #[test]
    fn motivo_de_varias_lineas_respeta_saltos_y_cae_en_renglones() {
        let mut datos = datos_demo();
        datos.motivo = "PRIMER RENGLÓN CON ACENTOS Y Ñ\nSEGUNDO RENGLÓN\nTERCER RENGLÓN\nCUARTO RENGLÓN\nQUINTO RENGLÓN\nSEXTO RENGLÓN\nSÉPTIMO RENGLÓN".into();
        let pdf = generar(&datos).unwrap();
        assert!(pdf.ajustados.is_empty(), "7 renglones cortos no debían ajustarse: {:?}", pdf.ajustados);

        let (_, _, chars) = extraer_texto_y_chars(&pdf.bytes);
        let nuevos = chars_agregados(&chars);
        let en_motivo: Vec<CharPos> = nuevos
            .into_iter()
            .filter(|(c, x0, y0, x1, y1)| {
                !c.is_whitespace()
                    && *x0 >= MOTIVO_X0 - 0.5
                    && *x1 <= MOTIVO_X1 + 0.5
                    && *y0 >= MOTIVO_Y_TOPE - 2.0
                    && *y1 <= MOTIVO_LINEAS_Y[6] + 1.0
            })
            .collect();
        assert!(en_motivo.len() >= 80, "esperaba los 7 renglones en la zona del motivo");
        let y_min = en_motivo.iter().map(|c| c.2).fold(f32::MAX, f32::min);
        let y_max = en_motivo.iter().map(|c| c.4).fold(f32::MIN, f32::max);
        assert!(y_max - y_min > 80.0, "esperaba salto vertical a través de los 7 renglones ({y_min}..{y_max})");
    }

    #[test]
    fn motivo_demasiado_largo_devuelve_error_sin_encimar() {
        let mut datos = datos_demo();
        let bloque = "SOLICITAMOS PRÓRROGA PARA CONTINUAR CON LA RECOPILACIÓN, REVISIÓN, \
                      COTEJO Y DIGITALIZACIÓN DE NÓMINAS, RECIBOS, CONTRATOS, PÓLIZAS, \
                      COMPROBANTES FISCALES Y DEMÁS DOCUMENTACIÓN CONTABLE DEL PERIODO.";
        datos.motivo = format!(
            "{bloque}\n{bloque}\n{bloque}\n{bloque}\n{bloque}\n{bloque}\n{bloque}\n{bloque}\n{bloque} MARCAFIN"
        );
        let err = generar(&datos).unwrap_err();
        assert_eq!(err, "El motivo es demasiado largo para el formato; acórtalo.");
    }
}
