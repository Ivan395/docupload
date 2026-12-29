//! Llenado de la hoja 1 del formato oficial CORP-01 («Solicitud de Corrección Patronal»)
//! sobre el PDF oficial del IMSS usando MuPDF 0.8.

use chrono::Datelike;
use mupdf::pdf::PdfDocument;
use mupdf::shape::{PdfColor, Shape, TextOptions};
use mupdf::{Colorspace, Document, Font, Matrix, Point, SimpleFontEncoding};

use crate::corp01::{self, DatosCorp01};

/// Plantilla oficial del IMSS (1 página, 612.12 × 792.12 pt, sin rotación).
const PLANTILLA: &[u8] = include_bytes!("../ui/assets/corp01_imss.pdf");

pub(crate) const TAM_MAX: f32 = 10.0;
pub(crate) const TAM_MIN: f32 = 5.5;
pub(crate) const DESPEJE_LINEA: f32 = 3.0;
pub(crate) const INTERLINEA: f32 = 1.15;
pub(crate) const MARGEN_X: f32 = 1.0;

/// Resultado de generar la hoja CORP-01 en memoria.
#[derive(Debug, Clone)]
pub struct PdfCorp01 {
    pub bytes: Vec<u8>,
    /// Etiquetas de las casillas cuyo texto no cupo ni a la letra mínima (5.5 pt).
    pub ajustados: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Alineacion {
    Izquierda,
    Centro,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Casilla {
    pub(crate) clave: &'static str,
    pub(crate) x0: f32,
    pub(crate) x1: f32,
    pub(crate) y_linea: f32,
    pub(crate) y_tope: f32,
    pub(crate) alineacion: Alineacion,
}

// 1 subdelegación: base en 143 pt (= 146 - 3), alineada a la izquierda.
const C_SUBDELEGACION: Casilla = Casilla { clave: "subdelegación", x0: 106.0, x1: 320.0, y_linea: 146.0, y_tope: 131.0, alineacion: Alineacion::Izquierda };
const C_NOMBRE: Casilla = Casilla { clave: "razón social", x0: 26.0, x1: 403.0, y_linea: 179.8, y_tope: 155.0, alineacion: Alineacion::Centro };
const C_FOLIO: Casilla = Casilla { clave: "folio", x0: 418.0, x1: 579.0, y_linea: 179.8, y_tope: 155.0, alineacion: Alineacion::Centro };
const C_REGISTRO: Casilla = Casilla { clave: "registro patronal", x0: 28.0, x1: 170.0, y_linea: 214.0, y_tope: 191.0, alineacion: Alineacion::Centro };
const C_CURP: Casilla = Casilla { clave: "CURP", x0: 190.0, x1: 403.0, y_linea: 214.0, y_tope: 191.0, alineacion: Alineacion::Centro };
const C_RFC: Casilla = Casilla { clave: "RFC", x0: 411.0, x1: 577.0, y_linea: 214.0, y_tope: 191.0, alineacion: Alineacion::Centro };

const C_FISCAL_CALLE: Casilla = Casilla { clave: "calle del domicilio fiscal", x0: 28.0, x1: 209.0, y_linea: 275.8, y_tope: 247.0, alineacion: Alineacion::Centro };
const C_FISCAL_NUM_EXT: Casilla = Casilla { clave: "núm. exterior fiscal", x0: 221.0, x1: 297.0, y_linea: 275.8, y_tope: 260.0, alineacion: Alineacion::Centro };
const C_FISCAL_NUM_INT: Casilla = Casilla { clave: "núm. interior fiscal", x0: 308.0, x1: 377.0, y_linea: 275.8, y_tope: 260.0, alineacion: Alineacion::Centro };
const C_FISCAL_COLONIA: Casilla = Casilla { clave: "colonia del domicilio fiscal", x0: 389.0, x1: 576.0, y_linea: 275.8, y_tope: 247.0, alineacion: Alineacion::Centro };
const C_FISCAL_MUN: Casilla = Casilla { clave: "municipio del domicilio fiscal", x0: 28.0, x1: 173.0, y_linea: 299.8, y_tope: 285.5, alineacion: Alineacion::Centro };
const C_FISCAL_LOC: Casilla = Casilla { clave: "localidad del domicilio fiscal", x0: 185.0, x1: 327.0, y_linea: 299.8, y_tope: 285.5, alineacion: Alineacion::Centro };
const C_FISCAL_ENT: Casilla = Casilla { clave: "entidad del domicilio fiscal", x0: 339.0, x1: 499.0, y_linea: 299.8, y_tope: 285.5, alineacion: Alineacion::Centro };
const C_FISCAL_CP: Casilla = Casilla { clave: "C.P. del domicilio fiscal", x0: 511.0, x1: 576.0, y_linea: 299.8, y_tope: 285.5, alineacion: Alineacion::Centro };

const C_TELEFONO: Casilla = Casilla { clave: "teléfono", x0: 82.0, x1: 203.0, y_linea: 321.5, y_tope: 309.5, alineacion: Alineacion::Centro };
const C_CORREO: Casilla = Casilla { clave: "correo electrónico", x0: 340.0, x1: 555.0, y_linea: 321.5, y_tope: 309.5, alineacion: Alineacion::Centro };
const C_SUBDEL_FISCAL: Casilla = Casilla { clave: "subdelegación del domicilio fiscal", x0: 168.0, x1: 430.0, y_linea: 339.8, y_tope: 329.5, alineacion: Alineacion::Centro };

const CIRCULO_ESPONTANEA: (f32, f32) = (127.9, 383.6);
const CIRCULO_INVITACION: (f32, f32) = (209.2, 383.6);

const C_OFICIO_DIA: Casilla = Casilla { clave: "día del oficio", x0: 452.0, x1: 478.0, y_linea: 381.8, y_tope: 369.8, alineacion: Alineacion::Centro };
const C_OFICIO_MES: Casilla = Casilla { clave: "mes del oficio", x0: 489.0, x1: 513.0, y_linea: 381.8, y_tope: 369.8, alineacion: Alineacion::Centro };
const C_OFICIO_ANIO: Casilla = Casilla { clave: "año del oficio", x0: 524.0, x1: 572.0, y_linea: 381.8, y_tope: 369.8, alineacion: Alineacion::Centro };

const C_PER_INI_DIA: Casilla = Casilla { clave: "día inicial del periodo", x0: 130.0, x1: 155.0, y_linea: 416.2, y_tope: 404.2, alineacion: Alineacion::Centro };
const C_PER_INI_MES: Casilla = Casilla { clave: "mes inicial del periodo", x0: 166.0, x1: 190.0, y_linea: 416.2, y_tope: 404.2, alineacion: Alineacion::Centro };
const C_PER_INI_ANIO: Casilla = Casilla { clave: "año inicial del periodo", x0: 201.0, x1: 249.0, y_linea: 416.2, y_tope: 404.2, alineacion: Alineacion::Centro };
const C_PER_FIN_DIA: Casilla = Casilla { clave: "día final del periodo", x0: 282.0, x1: 306.0, y_linea: 416.2, y_tope: 404.2, alineacion: Alineacion::Centro };
const C_PER_FIN_MES: Casilla = Casilla { clave: "mes final del periodo", x0: 318.0, x1: 342.0, y_linea: 416.2, y_tope: 404.2, alineacion: Alineacion::Centro };
const C_PER_FIN_ANIO: Casilla = Casilla { clave: "año final del periodo", x0: 353.0, x1: 401.0, y_linea: 416.2, y_tope: 404.2, alineacion: Alineacion::Centro };
const C_TRABAJADORES: Casilla = Casilla { clave: "trabajadores", x0: 540.0, x1: 573.0, y_linea: 416.0, y_tope: 404.0, alineacion: Alineacion::Centro };

const C_CENTRO_CALLE: Casilla = Casilla { clave: "calle del centro de trabajo", x0: 25.0, x1: 196.0, y_linea: 463.2, y_tope: 436.5, alineacion: Alineacion::Centro };
const C_CENTRO_NUM_EXT: Casilla = Casilla { clave: "núm. exterior del centro", x0: 208.0, x1: 284.0, y_linea: 463.2, y_tope: 447.5, alineacion: Alineacion::Centro };
const C_CENTRO_NUM_INT: Casilla = Casilla { clave: "núm. interior del centro", x0: 297.0, x1: 368.0, y_linea: 463.2, y_tope: 447.5, alineacion: Alineacion::Centro };
const C_CENTRO_COLONIA: Casilla = Casilla { clave: "colonia del centro de trabajo", x0: 396.0, x1: 580.0, y_linea: 463.2, y_tope: 436.5, alineacion: Alineacion::Centro };
const C_CENTRO_MUN: Casilla = Casilla { clave: "municipio del centro", x0: 25.0, x1: 160.0, y_linea: 487.2, y_tope: 473.0, alineacion: Alineacion::Centro };
const C_CENTRO_LOC: Casilla = Casilla { clave: "localidad del centro", x0: 172.0, x1: 314.0, y_linea: 487.2, y_tope: 473.0, alineacion: Alineacion::Centro };
const C_CENTRO_ENT: Casilla = Casilla { clave: "entidad del centro", x0: 326.0, x1: 486.0, y_linea: 487.2, y_tope: 473.0, alineacion: Alineacion::Centro };
const C_CENTRO_CP: Casilla = Casilla { clave: "C.P. del centro", x0: 498.0, x1: 576.0, y_linea: 487.2, y_tope: 473.0, alineacion: Alineacion::Centro };

const C_ACTIVIDAD: Casilla = Casilla { clave: "actividad", x0: 100.0, x1: 493.0, y_linea: 516.5, y_tope: 497.0, alineacion: Alineacion::Centro };
const C_CLASE: Casilla = Casilla { clave: "clase", x0: 25.0, x1: 180.0, y_linea: 540.5, y_tope: 527.0, alineacion: Alineacion::Centro };
const C_FRACCION: Casilla = Casilla { clave: "fracción", x0: 194.0, x1: 422.0, y_linea: 540.5, y_tope: 527.0, alineacion: Alineacion::Centro };
const C_PRIMA: Casilla = Casilla { clave: "prima", x0: 444.0, x1: 580.0, y_linea: 540.5, y_tope: 527.0, alineacion: Alineacion::Centro };

const C_REPRESENTANTE: Casilla = Casilla { clave: "representante legal", x0: 42.0, x1: 427.0, y_linea: 652.2, y_tope: 625.0, alineacion: Alineacion::Centro };
const C_LUGAR: Casilla = Casilla { clave: "lugar", x0: 42.0, x1: 242.0, y_linea: 701.8, y_tope: 680.0, alineacion: Alineacion::Centro };
const C_FECHA_DIA: Casilla = Casilla { clave: "día", x0: 313.0, x1: 344.0, y_linea: 701.8, y_tope: 689.8, alineacion: Alineacion::Centro };
const C_FECHA_MES: Casilla = Casilla { clave: "mes", x0: 356.0, x1: 387.0, y_linea: 701.8, y_tope: 689.8, alineacion: Alineacion::Centro };
const C_FECHA_ANIO: Casilla = Casilla { clave: "año", x0: 399.0, x1: 429.0, y_linea: 701.8, y_tope: 689.8, alineacion: Alineacion::Centro };

#[derive(Debug, Clone)]
struct DisposicionTexto {
    lineas: Vec<String>,
    tamano: f32,
    ajustado: bool,
}

/// Normaliza un texto a caracteres representables en Latin-1 antes de medir y escribir:
/// guiones largos → `-`, comillas tipográficas → `"` / `'`, `…` → `...`, espacios raros → `' '`,
/// y cualquier otro carácter fuera de Latin-1 mediante `unidecode`.
pub(crate) fn normalizar_latin(texto: &str) -> String {
    let mut out = String::with_capacity(texto.len());
    for ch in texto.chars() {
        match ch {
            // Guiones y signo menos Unicode.
            '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2015}'
            | '\u{2212}' => out.push('-'),
            // Comillas dobles tipográficas.
            '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{201F}' | '\u{2033}' => out.push('"'),
            // Comillas simples tipográficas.
            '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' | '\u{2032}' => out.push('\''),
            // Puntos suspensivos.
            '\u{2026}' => out.push_str("..."),
            // Signo de número (unidecode 0.3 lo omite).
            '\u{2116}' => out.push_str("No."),
            // Guion suave y caracteres de ancho cero: se omiten.
            '\u{00AD}' | '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}' => {}
            // Espacio duro y otros espacios Unicode.
            '\u{00A0}' | '\u{1680}' | '\u{2000}'..='\u{200A}' | '\u{202F}' | '\u{205F}'
            | '\u{3000}' => out.push(' '),
            c if c.is_whitespace() => out.push(' '),
            // ASCII y Latin-1 imprimibles.
            c @ ('\u{0020}'..='\u{007E}' | '\u{00A1}'..='\u{00FF}') => out.push(c),
            // Cualquier otro carácter fuera de Latin-1 con unidecode.
            c => {
                for ac in unidecode::unidecode_char(c).chars() {
                    if matches!(ac, '\u{0020}'..='\u{007E}' | '\u{00A1}'..='\u{00FF}') {
                        out.push(ac);
                    } else if ac.is_whitespace() {
                        out.push(' ');
                    }
                }
            }
        }
    }
    out
}

/// Mide el ancho de `texto` con las métricas exactas de `font` a `tam` puntos.
pub(crate) fn medir_ancho(font: &Font, texto: &str, tam: f32) -> f32 {
    let mut unidades = 0.0_f32;
    for ch in texto.chars() {
        let g = font.encode_character(ch as i32).unwrap_or(0);
        let adv = font.advance_glyph(g).unwrap_or(0.5);
        unidades += adv;
    }
    unidades * tam
}

/// Parte un texto demasiado largo en tantas líneas como requiera a `tam` puntos,
/// sin perder ni recortar ningún carácter.
pub(crate) fn partir_sin_recortar(font: &Font, texto: &str, ancho_disp: f32, tam: f32) -> Vec<String> {
    let mut lineas: Vec<String> = Vec::new();
    let mut actual = String::new();

    for palabra in texto.split_whitespace() {
        let candidata = if actual.is_empty() {
            palabra.to_string()
        } else {
            format!("{actual} {palabra}")
        };
        if medir_ancho(font, &candidata, tam) <= ancho_disp {
            actual = candidata;
            continue;
        }
        if !actual.is_empty() {
            lineas.push(std::mem::take(&mut actual));
        }
        if medir_ancho(font, palabra, tam) <= ancho_disp {
            actual = palabra.to_string();
        } else {
            // Palabra más ancha que la casilla: partir por caracteres sin perder ninguno.
            let mut trozo = String::new();
            for ch in palabra.chars() {
                let mut prueba = trozo.clone();
                prueba.push(ch);
                if !trozo.is_empty() && medir_ancho(font, &prueba, tam) > ancho_disp {
                    lineas.push(std::mem::take(&mut trozo));
                }
                trozo.push(ch);
            }
            actual = trozo;
        }
    }
    if !actual.is_empty() {
        lineas.push(actual);
    }
    if lineas.is_empty() {
        lineas.push(texto.to_string());
    }
    lineas
}

/// Calcula la mejor disposición (1 o 2 líneas) eligiendo la opción con letra MÁS GRANDE
/// que quepa en el ancho y alto de la casilla. Mínimo 5.5 pt; si no cabe, reporta `ajustado = true`.
fn calcular_disposicion(font: &Font, casilla: &Casilla, texto: &str) -> DisposicionTexto {
    let limpio = texto.split_whitespace().collect::<Vec<_>>().join(" ");
    let ancho_disp = (casilla.x1 - casilla.x0 - 2.0 * MARGEN_X).max(1.0);
    let y_base = casilla.y_linea - DESPEJE_LINEA;
    let alto_disp = (y_base - casilla.y_tope).max(1.0);
    // Altura de mayúsculas de Helvetica (~0.72 em) como referencia real; el ascender de
    // la métrica de MuPDF puede incluir acentos/márgenes altos, así que acotamos para
    // aprovechar bien casillas angostas sin salir de y_tope.
    let asc = font.ascender().clamp(0.72, 0.90);

    // Opción A: 1 línea.
    let ancho_1 = medir_ancho(font, &limpio, 1.0).max(0.001);
    let tam_alto_1 = alto_disp / asc;
    let tam_1 = TAM_MAX.min(ancho_disp / ancho_1).min(tam_alto_1);

    // Opción B: 2 líneas (partiendo por palabras), eligiendo el corte con mayor tamaño.
    let palabras: Vec<&str> = limpio.split_whitespace().collect();
    let mut mejor_2: Option<(f32, f32, String, String)> = None;
    if palabras.len() >= 2 {
        let tam_alto_2 = alto_disp / (INTERLINEA + asc);
        for corte in 1..palabras.len() {
            let l1 = palabras[..corte].join(" ");
            let l2 = palabras[corte..].join(" ");
            let w1 = medir_ancho(font, &l1, 1.0);
            let w2 = medir_ancho(font, &l2, 1.0);
            let w_max = w1.max(w2).max(0.001);
            let tam = TAM_MAX.min(ancho_disp / w_max).min(tam_alto_2);
            let dif = (w1 - w2).abs();
            let mejora = match &mejor_2 {
                None => true,
                Some((prev_tam, prev_dif, _, _)) => {
                    tam > *prev_tam + 0.001 || ((tam - *prev_tam).abs() <= 0.001 && dif < *prev_dif)
                }
            };
            if mejora {
                mejor_2 = Some((tam, dif, l1, l2));
            }
        }
    }

    // Elegir la opción con letra más grande.
    if let Some((tam_2, _, l1, l2)) = mejor_2 {
        if tam_2 > tam_1 + 0.01 && tam_2 >= TAM_MIN {
            return DisposicionTexto {
                lineas: vec![l1, l2],
                tamano: tam_2,
                ajustado: false,
            };
        }
    }

    if tam_1 >= TAM_MIN {
        return DisposicionTexto {
            lineas: vec![limpio],
            tamano: tam_1,
            ajustado: false,
        };
    }

    // Ninguna opción cupo a >= 5.5 pt: se escribe completo a 5.5 pt y se reporta.
    DisposicionTexto {
        lineas: partir_sin_recortar(font, &limpio, ancho_disp, TAM_MIN),
        tamano: TAM_MIN,
        ajustado: true,
    }
}

pub(crate) fn escribir_casilla(
    shape: &mut Shape<'_>,
    font: &Font,
    casilla: &Casilla,
    texto: &str,
    en_mayusculas: bool,
    ajustados: &mut Vec<String>,
) -> Result<(), String> {
    let normalizado = normalizar_latin(texto.trim());
    let valor = if en_mayusculas {
        normalizar_latin(&normalizado.to_uppercase())
    } else {
        normalizado
    };
    if valor.is_empty() {
        return Ok(());
    }

    let disp = calcular_disposicion(font, casilla, &valor);
    if disp.ajustado {
        ajustados.push(casilla.clave.to_string());
    }

    let avance = disp.tamano * INTERLINEA;
    let y_ultima = casilla.y_linea - DESPEJE_LINEA;
    let y_primera = y_ultima - avance * (disp.lineas.len().saturating_sub(1) as f32);

    let opts = TextOptions {
        fontname: "helv".to_owned(),
        fontsize: disp.tamano,
        lineheight: INTERLINEA,
        fill: Some(PdfColor::gray(0.0)),
        simple: true,
        encoding: SimpleFontEncoding::Latin,
        ..Default::default()
    };

    for (idx, linea) in disp.lineas.iter().enumerate() {
        let ancho = medir_ancho(font, linea, disp.tamano);
        let x = match casilla.alineacion {
            Alineacion::Izquierda => casilla.x0,
            Alineacion::Centro => (casilla.x0 + casilla.x1 - ancho) / 2.0,
        };
        let y = y_primera + avance * (idx as f32);
        shape
            .insert_text(Point::new(x, y), linea, &opts)
            .map_err(|e| format!("Error al escribir «{}»: {e}", casilla.clave))?;
    }

    Ok(())
}

fn escribir_marca_x(shape: &mut Shape<'_>, font: &Font, centro: (f32, f32)) -> Result<(), String> {
    let tam = 9.5_f32;
    let ancho = medir_ancho(font, "X", tam);
    // Altura de mayúsculas de Helvetica (~0.718 em) para centrar visualmente en el círculo.
    let alto_mayus = 0.718 * tam;
    let x = centro.0 - ancho / 2.0;
    let y = centro.1 + alto_mayus / 2.0;
    let opts = TextOptions {
        fontname: "helv".to_owned(),
        fontsize: tam,
        fill: Some(PdfColor::gray(0.0)),
        simple: true,
        encoding: SimpleFontEncoding::Latin,
        ..Default::default()
    };
    shape
        .insert_text(Point::new(x, y), "X", &opts)
        .map_err(|e| format!("Error al marcar casilla de modalidad: {e}"))?;
    Ok(())
}

pub(crate) fn escribir_fecha(
    shape: &mut Shape<'_>,
    font: &Font,
    fecha: Option<chrono::NaiveDate>,
    c_dia: &Casilla,
    c_mes: &Casilla,
    c_anio: &Casilla,
    ajustados: &mut Vec<String>,
) -> Result<(), String> {
    let Some(f) = fecha else {
        return Ok(());
    };
    escribir_casilla(shape, font, c_dia, &format!("{:02}", f.day()), true, ajustados)?;
    escribir_casilla(shape, font, c_mes, &format!("{:02}", f.month()), true, ajustados)?;
    escribir_casilla(shape, font, c_anio, &format!("{:04}", f.year()), true, ajustados)?;
    Ok(())
}

/// Genera en memoria la hoja 1 de la CORP-01 llenada sobre el PDF oficial del IMSS.
pub fn generar(datos: &DatosCorp01) -> Result<PdfCorp01, String> {
    let mut doc = PdfDocument::from_copied_bytes(PLANTILLA)
        .map_err(|e| format!("No se pudo abrir la plantilla CORP-01: {e}"))?;
    let mut page = doc
        .load_pdf_page(0)
        .map_err(|e| format!("No se pudo cargar la hoja 1 de la plantilla CORP-01: {e}"))?;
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
        // El correo conserva sus mayúsculas/minúsculas originales.
        escribir_casilla(&mut shape, &font, &C_CORREO, &datos.correo, false, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_SUBDEL_FISCAL, &datos.subdelegacion_fiscal, true, &mut ajustados)?;

        if datos.espontanea {
            escribir_marca_x(&mut shape, &font, CIRCULO_ESPONTANEA)?;
        } else {
            escribir_marca_x(&mut shape, &font, CIRCULO_INVITACION)?;
            escribir_fecha(
                &mut shape,
                &font,
                datos.fecha_oficio,
                &C_OFICIO_DIA,
                &C_OFICIO_MES,
                &C_OFICIO_ANIO,
                &mut ajustados,
            )?;
        }

        escribir_fecha(
            &mut shape,
            &font,
            datos.periodo_inicio,
            &C_PER_INI_DIA,
            &C_PER_INI_MES,
            &C_PER_INI_ANIO,
            &mut ajustados,
        )?;
        escribir_fecha(
            &mut shape,
            &font,
            datos.periodo_fin,
            &C_PER_FIN_DIA,
            &C_PER_FIN_MES,
            &C_PER_FIN_ANIO,
            &mut ajustados,
        )?;
        if datos.trabajadores > 0 {
            escribir_casilla(
                &mut shape,
                &font,
                &C_TRABAJADORES,
                &datos.trabajadores.to_string(),
                true,
                &mut ajustados,
            )?;
        }

        let c = &datos.centro;
        escribir_casilla(&mut shape, &font, &C_CENTRO_CALLE, &c.calle, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_CENTRO_NUM_EXT, &c.num_ext, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_CENTRO_NUM_INT, &c.num_int, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_CENTRO_COLONIA, &c.colonia, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_CENTRO_MUN, &c.municipio, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_CENTRO_LOC, &c.localidad, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_CENTRO_ENT, &c.entidad, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_CENTRO_CP, &c.cp, true, &mut ajustados)?;

        escribir_casilla(&mut shape, &font, &C_ACTIVIDAD, &datos.actividad, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_CLASE, &datos.clase, true, &mut ajustados)?;
        escribir_casilla(&mut shape, &font, &C_FRACCION, &datos.fraccion, true, &mut ajustados)?;
        let prima = corp01::formatear_prima(&datos.prima);
        escribir_casilla(&mut shape, &font, &C_PRIMA, &prima, true, &mut ajustados)?;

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
            .map_err(|e| format!("No se pudo guardar el texto en la hoja CORP-01: {e}"))?;
    }
    drop(page);

    let mut bytes = Vec::new();
    doc.write_to(&mut bytes)
        .map_err(|e| format!("No se pudo serializar el PDF CORP-01: {e}"))?;

    Ok(PdfCorp01 { bytes, ajustados })
}

/// Renderiza la página 1 de un PDF a pixeles RGBA (`ancho * alto * 4`) para vista previa.
pub fn vista_previa(bytes: &[u8], escala: f32) -> Result<(u32, u32, Vec<u8>), String> {
    let escala = if escala.is_finite() && escala > 0.1 {
        escala
    } else {
        1.5
    };
    let doc = Document::from_copied_bytes(bytes, "application/pdf")
        .map_err(|e| format!("No se pudo abrir el PDF para vista previa: {e}"))?;
    let page = doc
        .load_page(0)
        .map_err(|e| format!("No se pudo cargar la página para vista previa: {e}"))?;
    let ctm = Matrix::new_scale(escala, escala);
    let pix = page
        .to_pixmap(&ctm, &Colorspace::device_rgb(), false, true)
        .map_err(|e| format!("No se pudo renderizar la vista previa: {e}"))?;

    let w = pix.width();
    let h = pix.height();
    let n = pix.n() as usize;
    let stride = pix.stride().max(0) as usize;
    let src = pix.samples();
    let mut rgba = Vec::with_capacity((w as usize) * (h as usize) * 4);

    for y in 0..(h as usize) {
        let fila = &src[y * stride..];
        for x in 0..(w as usize) {
            let p = x * n;
            match n {
                4 => rgba.extend_from_slice(&fila[p..p + 4]),
                3 => {
                    rgba.push(fila[p]);
                    rgba.push(fila[p + 1]);
                    rgba.push(fila[p + 2]);
                    rgba.push(255);
                }
                1 => {
                    let g = fila[p];
                    rgba.extend_from_slice(&[g, g, g, 255]);
                }
                _ => {
                    return Err(format!("Formato de color inesperado en vista previa ({n} canales)."));
                }
            }
        }
    }

    Ok((w, h, rgba))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::corp02::Domicilio;
    use chrono::NaiveDate;
    use mupdf::TextPageFlags;

    fn datos_demo() -> DatosCorp01 {
        DatosCorp01 {
            subdelegacion: "TORREÓN".into(),
            razon_social: "CONSTRUCCIONES Y DISEÑOS PEÑA SA DE CV".into(),
            folio: "0503/CCE/2026/0123".into(),
            registro: "A0000000101".into(),
            curp: "PEGL800101HCOÑPR01".into(),
            rfc: "CDP010101AB1".into(),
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
            subdelegacion_fiscal: "TORREÓN".into(),
            espontanea: true,
            fecha_oficio: None,
            periodo_inicio: NaiveDate::from_ymd_opt(2025, 1, 5),
            periodo_fin: NaiveDate::from_ymd_opt(2025, 11, 13),
            trabajadores: 12,
            centro: Domicilio {
                calle: "AV. INDUSTRIAL".into(),
                num_ext: "450".into(),
                num_int: "S/N".into(),
                colonia: "PARQUE NORTE".into(),
                municipio: "RAMOS ARIZPE".into(),
                localidad: "RAMOS ARIZPE".into(),
                entidad: "COAHUILA".into(),
                cp: "25900".into(),
            },
            actividad: "EDIFICACIÓN DE VIVIENDA Y OBRA CIVIL".into(),
            clase: "CLASE V".into(),
            fraccion: "412".into(),
            prima: "7.58875".into(),
            representante: "MARÍA JOSÉ PEÑA GÜEMES".into(),
            lugar: "TORREÓN, COAHUILA".into(),
            fecha: NaiveDate::from_ymd_opt(2026, 12, 23),
        }
    }

    fn extraer_texto_y_chars(bytes: &[u8]) -> (i32, String, Vec<(char, f32, f32, f32, f32)>) {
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

    #[test]
    fn genera_una_pagina_con_todos_los_valores_y_acentos() {
        let datos = datos_demo();
        let pdf = generar(&datos).unwrap();
        assert!(pdf.ajustados.is_empty(), "no debía ajustar: {:?}", pdf.ajustados);

        let (paginas, texto, _) = extraer_texto_y_chars(&pdf.bytes);
        assert_eq!(paginas, 1);

        for esperado in [
            "TORREÓN",
            "CONSTRUCCIONES Y DISEÑOS PEÑA SA DE CV",
            "0503/CCE/2026/0123",
            "A0000000101",
            "CDP010101AB1",
            "CALLE NIÑOS HÉROES",
            "GÜEMES",
            "Contacto@Ejemplo.com",
            "05",
            "01",
            "2025",
            "13",
            "11",
            "12",
            "RAMOS ARIZPE",
            "EDIFICACIÓN DE VIVIENDA Y OBRA CIVIL",
            "CLASE V",
            "412",
            "7.58875%",
            "MARÍA JOSÉ PEÑA GÜEMES",
            "TORREÓN, COAHUILA",
            "23",
            "2026",
        ] {
            assert!(
                texto.contains(esperado),
                "Falta «{esperado}» en el texto extraído:\n{texto}"
            );
        }

        // Vista previa devuelve pixeles RGBA válidos.
        let (w, h, rgba) = vista_previa(&pdf.bytes, 1.0).unwrap();
        assert!(w >= 600 && h >= 780);
        assert_eq!(rgba.len(), (w as usize) * (h as usize) * 4);
    }

    #[test]
    fn domicilio_largo_se_parte_en_dos_lineas_dentro_de_la_casilla() {
        let mut datos = datos_demo();
        datos.fiscal.calle = "PROLONGACIÓN BOULEVARD DE LOS CONSTITUYENTES DE COAHUILA ORIENTE".into();
        let pdf = generar(&datos).unwrap();
        assert!(
            !pdf.ajustados.contains(&C_FISCAL_CALLE.clave.to_string()),
            "debió caber en dos líneas sin reportarse ajustado"
        );

        let (_, _, chars) = extraer_texto_y_chars(&pdf.bytes);
        // Filtrar caracteres dentro de la zona de calle fiscal.
        let mut en_casilla: Vec<(char, f32, f32, f32, f32)> = chars
            .into_iter()
            .filter(|(c, x0, y0, x1, y1)| {
                !c.is_whitespace()
                    && *x0 >= C_FISCAL_CALLE.x0 - 1.0
                    && *x1 <= C_FISCAL_CALLE.x1 + 1.0
                    && *y0 >= C_FISCAL_CALLE.y_tope - 2.0
                    && *y1 <= C_FISCAL_CALLE.y_linea + 2.0
            })
            .collect();
        en_casilla.sort_by(|a, b| a.2.partial_cmp(&b.2).unwrap());

        assert!(en_casilla.len() >= 40, "esperaba el texto de la calle en la casilla");
        let y_min = en_casilla.first().unwrap().2;
        let y_max = en_casilla.last().unwrap().2;
        assert!(
            y_max - y_min > 5.0,
            "esperaba dos líneas verticales distintas (y_min={y_min}, y_max={y_max})"
        );
        for (c, x0, y0, x1, y1) in en_casilla {
            assert!(
                x0 >= C_FISCAL_CALLE.x0 - 0.5 && x1 <= C_FISCAL_CALLE.x1 + 0.5,
                "char '{c}' fuera horizontalmente: {x0}..{x1}"
            );
            assert!(
                y0 >= C_FISCAL_CALLE.y_tope - 2.0 && y1 <= C_FISCAL_CALLE.y_linea + 1.0,
                "char '{c}' fuera verticalmente: {y0}..{y1}"
            );
        }
    }

    #[test]
    fn texto_enorme_sale_completo_y_se_reporta_en_ajustados() {
        let mut datos = datos_demo();
        let largo = "ACTIVIDAD MUY EXTENSA DE CONSTRUCCIÓN E INFRAESTRUCTURA URBANA Y RURAL \
                     CON SUPERVISIÓN TÉCNICA, EDIFICACIÓN RESIDENCIAL, COMERCIAL, INDUSTRIAL, \
                     CARRETERAS, PUENTES, DRENAJE, ALCANTARILLADO, INSTALACIONES ELÉCTRICAS, \
                     HIDROSANITARIAS, ACABADOS, CIMENTACIONES PROFUNDAS, MOVIMIENTOS DE TIERRAS, \
                     ESTRUCTURAS METÁLICAS Y OBRA CIVIL EN GENERAL MARCAFIN";
        datos.fiscal.num_ext = largo.into();
        let pdf = generar(&datos).unwrap();
        assert!(
            pdf.ajustados.iter().any(|k| k == C_FISCAL_NUM_EXT.clave),
            "esperaba «{}» en ajustados: {:?}",
            C_FISCAL_NUM_EXT.clave,
            pdf.ajustados
        );
        let (_, texto, _) = extraer_texto_y_chars(&pdf.bytes);
        let normalizado = texto.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            normalizado.contains("MARCAFIN"),
            "el texto se cortó y perdió el final"
        );
    }

    #[test]
    fn por_invitacion_marca_segundo_circulo_y_muestra_fecha_oficio() {
        let mut datos = datos_demo();
        datos.espontanea = false;
        datos.fecha_oficio = NaiveDate::from_ymd_opt(2026, 2, 14);
        let pdf = generar(&datos).unwrap();

        let (_, texto, chars) = extraer_texto_y_chars(&pdf.bytes);
        assert!(texto.contains("14"), "falta día de oficio");
        assert!(texto.contains("02"), "falta mes de oficio");
        assert!(texto.contains("2026"), "falta año de oficio");

        // Buscar la marca 'X' cerca del segundo círculo (209.2, 383.6).
        let x_en_invitacion = chars.iter().any(|(c, x0, y0, x1, y1)| {
            *c == 'X'
                && ((x0 + x1) / 2.0 - CIRCULO_INVITACION.0).abs() < 6.0
                && ((y0 + y1) / 2.0 - CIRCULO_INVITACION.1).abs() < 6.0
        });
        let x_en_espontanea = chars.iter().any(|(c, x0, y0, x1, y1)| {
            *c == 'X'
                && ((x0 + x1) / 2.0 - CIRCULO_ESPONTANEA.0).abs() < 6.0
                && ((y0 + y1) / 2.0 - CIRCULO_ESPONTANEA.1).abs() < 6.0
        });
        assert!(x_en_invitacion, "la X no cayó en el círculo de invitación");
        assert!(!x_en_espontanea, "no debe marcar espontánea cuando es invitación");
    }

    #[test]
    fn normaliza_caracteres_fuera_de_latin1_sin_perderlos() {
        let mut datos = datos_demo();
        datos.actividad = "OBRA «A» – B — “C” ‘D’… • №\u{00A0}12 Łódź".into();
        let pdf = generar(&datos).unwrap();
        let (_, texto, _) = extraer_texto_y_chars(&pdf.bytes);
        let compacto = texto.split_whitespace().collect::<Vec<_>>().join(" ");

        assert!(!compacto.contains('\u{FFFD}'), "hay caracter de reemplazo en el PDF");
        assert!(!compacto.contains('?'), "hay signo '?' inesperado en el PDF:\n{compacto}");
        assert!(
            compacto.contains("OBRA «A» - B - \"C\" 'D'... * NO. 12 LÓDZ"),
            "no se normalizaron guiones, comillas, puntos suspensivos, •, №, espacio duro o Łódź:\n{compacto}"
        );
        assert_eq!(normalizar_latin("№\u{00A0}5"), "No. 5");
    }

    #[test]
    #[ignore]
    fn llenar_desde_json() {
        let (Ok(ruta_json), Ok(ruta_salida)) =
            (std::env::var("CORP01_JSON"), std::env::var("CORP01_SALIDA"))
        else {
            return;
        };
        let contenido = std::fs::read_to_string(&ruta_json)
            .unwrap_or_else(|e| panic!("No se pudo leer CORP01_JSON ({ruta_json}): {e}"));
        let datos: DatosCorp01 = serde_json::from_str(&contenido)
            .unwrap_or_else(|e| panic!("JSON inválido en CORP01_JSON ({ruta_json}): {e}"));
        let pdf = generar(&datos).unwrap_or_else(|e| panic!("Error generando PDF CORP-01: {e}"));
        if let Some(parent) = std::path::Path::new(&ruta_salida).parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).unwrap();
            }
        }
        std::fs::write(&ruta_salida, &pdf.bytes)
            .unwrap_or_else(|e| panic!("No se pudo escribir CORP01_SALIDA ({ruta_salida}): {e}"));
        println!("ajustados: {:?}", pdf.ajustados);
    }
}
