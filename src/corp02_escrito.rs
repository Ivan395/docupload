//! Exportación del escrito de presentación de corrección patronal en formato Word (.docx).
//!
//! Genera un documento OOXML válido desde cero usando `zip`: hoja carta, Arial 11,
//! texto justificado, lista con viñetas reales (`numbering.xml`) y espacio superior
//! reservado para el membrete del cliente (sin logotipo).

use std::fs::File;
use std::io::Write;
use std::path::Path;

use chrono::Datelike;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::corp02::DatosCorp02;
use crate::db::entregables::normalizar_delegacion;
use crate::db::reporte_liquidaciones::ReporteFinalHeaderMeta;
use crate::membrete::{self, MembreteListo};

const CONTENT_TYPES_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/>
</Types>"#;

const CONTENT_TYPES_CON_MEMBRETE_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="png" ContentType="image/png"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/>
  <Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/>
</Types>"#;

const ROOT_RELS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;

const DOCUMENT_RELS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>
</Relationships>"#;

const DOCUMENT_RELS_CON_MEMBRETE_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>
</Relationships>"#;

const HEADER_RELS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/membrete.png"/>
</Relationships>"#;

const EMU_POR_TWIP: i64 = 635;
const HEADER_TWIPS_CON_MEMBRETE: i64 = 450;
/// 0.45" (separación del encabezado) + 0.20" (aire bajo la imagen) = 0.65" = 936 twips.
const MARGEN_EXTRA_MEMBRETE_TWIPS: i64 = 936;
const MARGEN_SUPERIOR_MIN_TWIPS: i64 = 1800;

const STYLES_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:docDefaults>
    <w:rPrDefault>
      <w:rPr>
        <w:rFonts w:ascii="Arial" w:hAnsi="Arial" w:cs="Arial"/>
        <w:sz w:val="22"/>
        <w:szCs w:val="22"/>
        <w:lang w:val="es-MX"/>
      </w:rPr>
    </w:rPrDefault>
    <w:pPrDefault>
      <w:pPr>
        <w:spacing w:after="120" w:line="276" w:lineRule="auto"/>
      </w:pPr>
    </w:pPrDefault>
  </w:docDefaults>
  <w:style w:type="paragraph" w:default="1" w:styleId="Normal">
    <w:name w:val="Normal"/>
  </w:style>
</w:styles>"#;

const NUMBERING_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:abstractNum w:abstractNumId="0">
    <w:multiLevelType w:val="singleLevel"/>
    <w:lvl w:ilvl="0">
      <w:start w:val="1"/>
      <w:numFmt w:val="bullet"/>
      <w:lvlText w:val="•"/>
      <w:lvlJc w:val="left"/>
      <w:pPr>
        <w:ind w:left="720" w:hanging="360"/>
      </w:pPr>
      <w:rPr>
        <w:rFonts w:ascii="Arial" w:hAnsi="Arial" w:cs="Arial" w:hint="default"/>
      </w:rPr>
    </w:lvl>
  </w:abstractNum>
  <w:num w:numId="1">
    <w:abstractNumId w:val="0"/>
  </w:num>
</w:numbering>"#;

const DOCUMENTOS_ENTREGADOS: [&str; 13] = [
    "Oficio de entrega de Corrección Patronal",
    "Presentación de la corrección patronal (CORP-02)",
    "Cédulas de corrección debidamente requisitadas",
    "Papel de trabajo de las nóminas",
    "Nóminas timbradas",
    "Papel de trabajo de las liquidaciones",
    "SUA de los meses del periodo revisado con trabajadores vinculados",
    "Liquidaciones de cuotas obrero-patronales del periodo revisado con sus pagos representados en el estado de cuenta",
    "Contratos de obra",
    "Orden de compra (dentro del contrato)",
    "Papel de trabajo de las cuotas pagadas por diferencias autodeterminadas",
    "Pagos de diferencias autodeterminadas",
    "Movimientos afiliatorios de las diferencias autodeterminadas",
];

pub(crate) fn escapar_xml(texto: &str) -> String {
    let mut salida = String::with_capacity(texto.len());
    for ch in texto.chars() {
        match ch {
            '&' => salida.push_str("&amp;"),
            '<' => salida.push_str("&lt;"),
            '>' => salida.push_str("&gt;"),
            '"' => salida.push_str("&quot;"),
            '\'' => salida.push_str("&apos;"),
            '\r' => {}
            _ => salida.push(ch),
        }
    }
    salida
}

fn nombre_mes(mes: u32) -> &'static str {
    match mes {
        1 => "enero",
        2 => "febrero",
        3 => "marzo",
        4 => "abril",
        5 => "mayo",
        6 => "junio",
        7 => "julio",
        8 => "agosto",
        9 => "septiembre",
        10 => "octubre",
        11 => "noviembre",
        12 => "diciembre",
        _ => "",
    }
}

pub(crate) fn capitalizar_frase(texto: &str) -> String {
    let mut partes = Vec::new();
    for palabra in texto.split_whitespace() {
        let lower = palabra.to_lowercase();
        if matches!(lower.as_str(), "de" | "del" | "en" | "la" | "las" | "los" | "y") && !partes.is_empty() {
            partes.push(lower);
        } else {
            let mut chars = lower.chars();
            if let Some(primera) = chars.next() {
                let mut cap = primera.to_uppercase().to_string();
                cap.push_str(chars.as_str());
                partes.push(cap);
            }
        }
    }
    partes.join(" ")
}

pub(crate) fn formatear_fecha_escrito(lugar: &str, fecha: Option<chrono::NaiveDate>) -> String {
    let lugar = lugar.trim();
    match (lugar.is_empty(), fecha) {
        (false, Some(f)) => format!(
            "{}; a {:02} de {} de {}",
            capitalizar_frase(lugar),
            f.day(),
            nombre_mes(f.month()),
            f.year()
        ),
        (true, Some(f)) => format!(
            "{:02} de {} de {}",
            f.day(),
            nombre_mes(f.month()),
            f.year()
        ),
        (false, None) => capitalizar_frase(lugar),
        (true, None) => String::new(),
    }
}

fn valor_o_respaldo<'a>(primario: &'a str, respaldo: &'a str) -> &'a str {
    let p = primario.trim();
    if !p.is_empty() { p } else { respaldo.trim() }
}

/// Espaciado vertical del escrito (twips). Con membrete se compacta para caber en una hoja.
#[derive(Clone, Copy)]
pub(crate) struct Espaciado {
    pub(crate) linea: u32,
    pub(crate) fecha: u32,
    pub(crate) oficina: u32,
    pub(crate) intro: u32,
    pub(crate) vineta: u32,
    pub(crate) tras_vinetas: u32,
    pub(crate) finales: u32,
    pub(crate) saludos: u32,
    pub(crate) firma_vacio: u32,
    pub(crate) linea_firma: u32,
}

pub(crate) const ESPACIADO_NORMAL: Espaciado = Espaciado {
    linea: 276,
    fecha: 240,
    oficina: 280,
    intro: 180,
    vineta: 40,
    tras_vinetas: 120,
    finales: 160,
    saludos: 480,
    firma_vacio: 240,
    linea_firma: 40,
};

pub(crate) const ESPACIADO_COMPACTO: Espaciado = Espaciado {
    linea: 240,
    fecha: 140,
    oficina: 160,
    intro: 100,
    vineta: 20,
    tras_vinetas: 40,
    finales: 80,
    saludos: 160,
    firma_vacio: 320,
    linea_firma: 20,
};

/// Control de paginación para mantener unido el bloque de cierre.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cierre {
    Ninguno,
    Seguir,
    Ultimo,
}

fn escribir_keep_ppr(xml: &mut String, cierre: Cierre) {
    match cierre {
        Cierre::Ninguno => {}
        Cierre::Seguir => xml.push_str("<w:keepNext/><w:keepLines/>"),
        Cierre::Ultimo => xml.push_str("<w:keepLines/>"),
    }
}

pub(crate) fn parrafo(
    xml: &mut String,
    texto: &str,
    alinear: &str,
    negrita: bool,
    despues_twips: u32,
    linea_twips: u32,
    cierre: Cierre,
) {
    xml.push_str("<w:p><w:pPr>");
    // Orden del esquema OOXML: keepNext, keepLines, spacing, jc.
    escribir_keep_ppr(xml, cierre);
    xml.push_str(&format!(
        "<w:spacing w:after=\"{despues_twips}\" w:line=\"{linea_twips}\" w:lineRule=\"auto\"/>"
    ));
    xml.push_str(&format!("<w:jc w:val=\"{alinear}\"/>"));
    xml.push_str("</w:pPr><w:r><w:rPr>");
    xml.push_str("<w:rFonts w:ascii=\"Arial\" w:hAnsi=\"Arial\" w:cs=\"Arial\"/>");
    if negrita {
        xml.push_str("<w:b/><w:bCs/>");
    }
    xml.push_str("<w:sz w:val=\"22\"/><w:szCs w:val=\"22\"/></w:rPr>");
    xml.push_str("<w:t xml:space=\"preserve\">");
    xml.push_str(&escapar_xml(texto));
    xml.push_str("</w:t></w:r></w:p>");
}

pub(crate) fn parrafo_vacio(xml: &mut String, despues_twips: u32, cierre: Cierre) {
    xml.push_str("<w:p><w:pPr>");
    escribir_keep_ppr(xml, cierre);
    xml.push_str(&format!("<w:spacing w:after=\"{despues_twips}\"/>"));
    xml.push_str("</w:pPr></w:p>");
}

pub(crate) fn parrafo_vineta(xml: &mut String, texto: &str, despues_twips: u32) {
    xml.push_str("<w:p><w:pPr>");
    xml.push_str("<w:numPr><w:ilvl w:val=\"0\"/><w:numId w:val=\"1\"/></w:numPr>");
    xml.push_str(&format!(
        "<w:spacing w:after=\"{despues_twips}\" w:line=\"240\" w:lineRule=\"auto\"/>"
    ));
    xml.push_str("<w:jc w:val=\"both\"/>");
    xml.push_str("</w:pPr><w:r><w:rPr>");
    xml.push_str("<w:rFonts w:ascii=\"Arial\" w:hAnsi=\"Arial\" w:cs=\"Arial\"/>");
    xml.push_str("<w:sz w:val=\"22\"/><w:szCs w:val=\"22\"/></w:rPr>");
    xml.push_str("<w:t xml:space=\"preserve\">");
    xml.push_str(&escapar_xml(texto));
    xml.push_str("</w:t></w:r></w:p>");
}

/// Alineación horizontal de una columna de tabla Word.
#[derive(Clone, Copy)]
pub(crate) enum AlineacionCelda {
    #[allow(dead_code)]
    Izquierda,
    Centro,
    Derecha,
}

impl AlineacionCelda {
    fn xml(self) -> &'static str {
        match self {
            Self::Izquierda => "left",
            Self::Centro => "center",
            Self::Derecha => "right",
        }
    }
}

/// Definición de una columna para [`escribir_tabla`].
pub(crate) struct ColumnaTabla<'a> {
    pub(crate) titulo: &'a str,
    pub(crate) ancho_twips: u32,
    pub(crate) alinear: AlineacionCelda,
}

fn escribir_celda_tabla(
    xml: &mut String,
    texto: &str,
    ancho_twips: u32,
    alinear: AlineacionCelda,
    negrita: bool,
    sombreado_hex: Option<&str>,
) {
    // Orden del esquema OOXML en w:tcPr: tcW, shd, vAlign.
    xml.push_str("<w:tc><w:tcPr>");
    xml.push_str(&format!("<w:tcW w:w=\"{ancho_twips}\" w:type=\"dxa\"/>"));
    if let Some(fill) = sombreado_hex {
        xml.push_str(&format!(
            "<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"{fill}\"/>"
        ));
    }
    xml.push_str("<w:vAlign w:val=\"center\"/></w:tcPr>");
    xml.push_str("<w:p><w:pPr>");
    xml.push_str("<w:spacing w:before=\"0\" w:after=\"0\" w:line=\"240\" w:lineRule=\"auto\"/>");
    xml.push_str(&format!("<w:jc w:val=\"{}\"/>", alinear.xml()));
    xml.push_str("</w:pPr><w:r><w:rPr>");
    xml.push_str("<w:rFonts w:ascii=\"Arial\" w:hAnsi=\"Arial\" w:cs=\"Arial\"/>");
    if negrita {
        xml.push_str("<w:b/><w:bCs/>");
    }
    xml.push_str("<w:sz w:val=\"20\"/><w:szCs w:val=\"20\"/></w:rPr>");
    xml.push_str("<w:t xml:space=\"preserve\">");
    xml.push_str(&escapar_xml(texto));
    xml.push_str("</w:t></w:r></w:p></w:tc>");
}

/// Escribe una tabla OOXML con bordes, ancho fijo, encabezado repetido y renglones sin partir.
/// Si `totales` es `Some`, agrega un último renglón en negritas y sombreado suave.
pub(crate) fn escribir_tabla(
    xml: &mut String,
    columnas: &[ColumnaTabla<'_>],
    filas: &[Vec<String>],
    totales: Option<&[String]>,
) {
    if columnas.is_empty() {
        return;
    }
    let ancho_total: u32 = columnas.iter().map(|c| c.ancho_twips).sum();

    // Orden del esquema OOXML en w:tbl: tblPr, tblGrid, tr*.
    // Orden en w:tblPr: tblW, tblBorders, tblLayout, tblCellMar.
    xml.push_str("<w:tbl><w:tblPr>");
    xml.push_str(&format!("<w:tblW w:w=\"{ancho_total}\" w:type=\"dxa\"/>"));
    xml.push_str(
        "<w:tblBorders>\
         <w:top w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"404040\"/>\
         <w:left w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"404040\"/>\
         <w:bottom w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"404040\"/>\
         <w:right w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"404040\"/>\
         <w:insideH w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"404040\"/>\
         <w:insideV w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"404040\"/>\
         </w:tblBorders>",
    );
    xml.push_str("<w:tblLayout w:type=\"fixed\"/>");
    xml.push_str(
        "<w:tblCellMar>\
         <w:top w:w=\"60\" w:type=\"dxa\"/>\
         <w:left w:w=\"100\" w:type=\"dxa\"/>\
         <w:bottom w:w=\"60\" w:type=\"dxa\"/>\
         <w:right w:w=\"100\" w:type=\"dxa\"/>\
         </w:tblCellMar>",
    );
    xml.push_str("</w:tblPr>");

    xml.push_str("<w:tblGrid>");
    for col in columnas {
        xml.push_str(&format!("<w:gridCol w:w=\"{}\"/>", col.ancho_twips));
    }
    xml.push_str("</w:tblGrid>");

    // Renglón de encabezado: no se parte y se repite si la tabla pasa de hoja.
    // Orden en w:trPr: cantSplit, tblHeader.
    xml.push_str("<w:tr><w:trPr><w:cantSplit/><w:tblHeader/></w:trPr>");
    for col in columnas {
        escribir_celda_tabla(
            xml,
            col.titulo,
            col.ancho_twips,
            AlineacionCelda::Centro,
            true,
            Some("F2F2F2"),
        );
    }
    xml.push_str("</w:tr>");

    for fila in filas {
        xml.push_str("<w:tr><w:trPr><w:cantSplit/></w:trPr>");
        for (i, col) in columnas.iter().enumerate() {
            let valor = fila.get(i).map(String::as_str).unwrap_or("");
            escribir_celda_tabla(xml, valor, col.ancho_twips, col.alinear, false, None);
        }
        xml.push_str("</w:tr>");
    }

    if let Some(celdas_total) = totales {
        xml.push_str("<w:tr><w:trPr><w:cantSplit/></w:trPr>");
        for (i, col) in columnas.iter().enumerate() {
            let valor = celdas_total.get(i).map(String::as_str).unwrap_or("");
            escribir_celda_tabla(
                xml,
                valor,
                col.ancho_twips,
                col.alinear,
                true,
                Some("F2F2F2"),
            );
        }
        xml.push_str("</w:tr>");
    }

    xml.push_str("</w:tbl>");
}

/// Bloque de firma autógrafa unido con `keepNext` / `keepLines`.
pub(crate) fn escribir_bloque_firma(
    xml: &mut String,
    representante: &str,
    razon: &str,
    esp: Espaciado,
) {
    parrafo_vacio(xml, esp.firma_vacio, Cierre::Seguir);
    parrafo(
        xml,
        "___________________________________",
        "center",
        true,
        esp.linea_firma,
        esp.linea,
        Cierre::Seguir,
    );
    parrafo(xml, representante, "center", true, 0, esp.linea, Cierre::Seguir);
    parrafo(xml, "Apoderado legal de la empresa", "center", true, 0, esp.linea, Cierre::Seguir);
    parrafo(xml, razon, "center", true, 0, esp.linea, Cierre::Ultimo);
}

pub(crate) fn inicio_documento_xml(con_membrete: bool) -> &'static str {
    if con_membrete {
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:body>"#
    } else {
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>"#
    }
}

pub(crate) fn fin_documento_xml(alto_membrete_emu: Option<i64>) -> String {
    // Hoja carta (8.5 x 11 in) con margen superior amplio para el membrete del cliente.
    match alto_membrete_emu {
        Some(alto_emu) => {
            let top = margen_superior_con_membrete_twips(alto_emu);
            format!(
                r#"<w:sectPr><w:headerReference w:type="default" r:id="rId3"/><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="{top}" w:right="1440" w:bottom="850" w:left="1440" w:header="{HEADER_TWIPS_CON_MEMBRETE}" w:footer="720" w:gutter="0"/></w:sectPr></w:body></w:document>"#
            )
        }
        None => {
            r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1800" w:right="1440" w:bottom="850" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/></w:sectPr></w:body></w:document>"#
                .to_string()
        }
    }
}

pub(crate) fn espaciado_para(alto_membrete_emu: Option<i64>) -> Espaciado {
    if alto_membrete_emu.is_some() {
        ESPACIADO_COMPACTO
    } else {
        ESPACIADO_NORMAL
    }
}

/// Empaqueta un documento OOXML (hoja carta, Arial 11, viñetas y membrete opcional) en `.docx`.
pub(crate) fn empaquetar_docx(
    ruta: &Path,
    membrete: Option<&MembreteListo>,
    construir_xml: impl FnOnce(Option<i64>) -> String,
) -> Result<(), String> {
    let file = File::create(ruta).map_err(|e| format!("No se pudo crear el escrito Word: {e}"))?;
    let mut zip = ZipWriter::new(file);
    let opciones = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    let (content_types, doc_rels, medida_membrete) = match membrete {
        Some(m) => {
            let (cx, cy) = membrete::medidas_emu(m.ancho, m.alto);
            (CONTENT_TYPES_CON_MEMBRETE_XML, DOCUMENT_RELS_CON_MEMBRETE_XML, Some((cx, cy)))
        }
        None => (CONTENT_TYPES_XML, DOCUMENT_RELS_XML, None),
    };

    let entradas: [(&str, String); 6] = [
        ("[Content_Types].xml", content_types.to_string()),
        ("_rels/.rels", ROOT_RELS_XML.to_string()),
        ("word/_rels/document.xml.rels", doc_rels.to_string()),
        ("word/styles.xml", STYLES_XML.to_string()),
        ("word/numbering.xml", NUMBERING_XML.to_string()),
        ("word/document.xml", construir_xml(medida_membrete.map(|(_, cy)| cy))),
    ];

    for (nombre, contenido) in entradas {
        zip.start_file(nombre, opciones)
            .map_err(|e| format!("No se pudo agregar {nombre} al documento Word: {e}"))?;
        zip.write_all(contenido.as_bytes())
            .map_err(|e| format!("No se pudo escribir {nombre} en el documento Word: {e}"))?;
    }

    if let (Some(m), Some((cx, cy))) = (membrete, medida_membrete) {
        let header_xml = construir_header_xml(cx, cy);
        for (nombre, bytes) in [
            ("word/_rels/header1.xml.rels", HEADER_RELS_XML.as_bytes()),
            ("word/header1.xml", header_xml.as_bytes()),
            ("word/media/membrete.png", m.png.as_slice()),
        ] {
            zip.start_file(nombre, opciones)
                .map_err(|e| format!("No se pudo agregar {nombre} al documento Word: {e}"))?;
            zip.write_all(bytes)
                .map_err(|e| format!("No se pudo escribir {nombre} en el documento Word: {e}"))?;
        }
    }

    zip.finish()
        .map_err(|e| format!("No se pudo cerrar el documento Word: {e}"))?;
    Ok(())
}

fn margen_superior_con_membrete_twips(alto_emu: i64) -> i64 {
    let alto_twips = (alto_emu + EMU_POR_TWIP - 1) / EMU_POR_TWIP;
    (alto_twips + MARGEN_EXTRA_MEMBRETE_TWIPS).max(MARGEN_SUPERIOR_MIN_TWIPS)
}

fn construir_header_xml(cx: i64, cy: i64) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><w:p><w:pPr><w:spacing w:before="0" w:after="0"/><w:jc w:val="center"/></w:pPr><w:r><w:drawing><wp:inline distT="0" distB="0" distL="0" distR="0"><wp:extent cx="{cx}" cy="{cy}"/><wp:effectExtent l="0" t="0" r="0" b="0"/><wp:docPr id="1" name="Membrete" descr="Membrete"/><wp:cNvGraphicFramePr><a:graphicFrameLocks noChangeAspect="1"/></wp:cNvGraphicFramePr><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="0" name="membrete.png"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="rId1"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p></w:hdr>"#
    )
}

fn construir_document_xml(
    datos: &DatosCorp02,
    meta: &ReporteFinalHeaderMeta,
    alto_membrete_emu: Option<i64>,
) -> String {
    let subdel = valor_o_respaldo(&datos.subdelegacion, &meta.subdelegacion);
    let delegacion = normalizar_delegacion(&meta.delegacion, subdel);
    let razon = valor_o_respaldo(&datos.razon_social, &meta.cliente_nombre);
    let registro = valor_o_respaldo(&datos.registro, &meta.rp_registro);
    let folio = valor_o_respaldo(&datos.folio, &meta.revision_folio);
    let representante = valor_o_respaldo(&datos.representante, &meta.representante_legal);
    let lugar = valor_o_respaldo(&datos.lugar, "");
    let domicilio = datos.fiscal.en_mayusculas().en_linea();

    let fecha_linea = formatear_fecha_escrito(lugar, datos.fecha);

    let del_linea = if delegacion.is_empty() {
        "Delegación Estatal".to_string()
    } else {
        format!("Delegación Estatal en {}", capitalizar_frase(&delegacion))
    };
    let sub_linea = if subdel.is_empty() {
        "Subdelegación".to_string()
    } else {
        format!("Subdelegación {}", capitalizar_frase(subdel))
    };

    let cuerpo_intro = format!(
        "Yo, {representante}, apoderado legal de la empresa {razon}, con Registro Patronal IMSS {registro}, \
         con domicilio fiscal para oír y recibir notificaciones en {domicilio}; comparezco ante ustedes \
         para darle seguimiento a la Corrección Patronal número {folio}, de la cual voluntariamente nos \
         adherimos, entregando para ello la información que a continuación se detalla:"
    );

    let mut xml = String::with_capacity(4096);
    xml.push_str(inicio_documento_xml(alto_membrete_emu.is_some()));

    let esp = espaciado_para(alto_membrete_emu);

    if !fecha_linea.is_empty() {
        parrafo(&mut xml, &fecha_linea, "right", false, esp.fecha, esp.linea, Cierre::Ninguno);
    }

    parrafo(&mut xml, "Instituto Mexicano del Seguro Social", "left", true, 0, esp.linea, Cierre::Ninguno);
    parrafo(&mut xml, &del_linea, "left", false, 0, esp.linea, Cierre::Ninguno);
    parrafo(&mut xml, &sub_linea, "left", false, 0, esp.linea, Cierre::Ninguno);
    parrafo(&mut xml, "Oficina de Corrección Patronal", "left", false, esp.oficina, esp.linea, Cierre::Ninguno);

    parrafo(&mut xml, &cuerpo_intro, "both", false, esp.intro, esp.linea, Cierre::Ninguno);

    for item in DOCUMENTOS_ENTREGADOS {
        parrafo_vineta(&mut xml, item, esp.vineta);
    }

    parrafo_vacio(&mut xml, esp.tras_vinetas, Cierre::Ninguno);
    parrafo(
        &mut xml,
        "Esperando que dicha información y documentación sea suficiente para poder determinar nuestra \
         posición voluntaria de corrección positivamente y así estar en condiciones de que se nos haga \
         entrega del oficio de la conclusión de dicha revisión.",
        "both",
        false,
        esp.finales,
        esp.linea,
        Cierre::Ninguno,
    );
    parrafo(
        &mut xml,
        "Esperando reciba de conformidad lo anterior, no omito mencionarles que seguimos a su \
         disposición para cualquier duda o detalle a este respecto.",
        "both",
        false,
        esp.finales,
        esp.linea,
        Cierre::Ninguno,
    );
    parrafo(&mut xml, "Saludos.", "left", false, esp.saludos, esp.linea, Cierre::Seguir);

    escribir_bloque_firma(&mut xml, representante, razon, esp);

    xml.push_str(&fin_documento_xml(alto_membrete_emu));
    xml
}

/// Genera el escrito de presentación de la corrección patronal en un archivo `.docx`.
/// Si `membrete` es `None`, las partes del documento quedan idénticas al formato sin encabezado.
pub fn exportar(
    ruta: &Path,
    datos: &DatosCorp02,
    meta: &ReporteFinalHeaderMeta,
    membrete: Option<&MembreteListo>,
) -> Result<(), String> {
    empaquetar_docx(ruta, membrete, |alto_emu| {
        construir_document_xml(datos, meta, alto_emu)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::corp02::Domicilio;
    use chrono::NaiveDate;
    use std::io::Read;
    use zip::ZipArchive;

    #[test]
    fn exportar_docx_valido_escapa_xml_y_corrige_ortografia() {
        let dir = tempfile::tempdir().unwrap();
        let carpeta = std::env::var_os("CORP02_SALIDA").map_or(dir.path().to_path_buf(), Into::into);
        let ruta = carpeta.join("escrito_corp02.docx");
        let meta = ReporteFinalHeaderMeta {
            delegacion: "SALTILLO".into(),
            subdelegacion: "SALTILLO".into(),
            cliente_nombre: "EMPRESA & PRUEBA <A> SA DE CV".into(),
            rp_registro: "A0000000101".into(),
            rfc: "ABC010101AB1".into(),
            periodo_obra: "01/01/2025 AL 31/03/2025".into(),
            representante_legal: "REPRESENTANTE DE PRUEBA".into(),
            revision_folio: "0000/CCE/2026/0001".into(),
        };
        let datos = DatosCorp02 {
            subdelegacion: "SALTILLO".into(),
            razon_social: "EMPRESA & PRUEBA <A> SA DE CV".into(),
            folio: "0000/CCE/2026/0001".into(),
            registro: "A0000000101".into(),
            curp: String::new(),
            rfc: "ABC010101AB1".into(),
            fiscal: Domicilio {
                calle: "CALLE PRUEBA".into(),
                num_ext: "126".into(),
                num_int: String::new(),
                colonia: "Centro".into(),
                municipio: "SALTILLO".into(),
                localidad: "SALTILLO".into(),
                entidad: "COAHUILA".into(),
                cp: "25000".into(),
            },
            telefono: "8440000000".into(),
            correo: "correo@ejemplo.com".into(),
            espontanea: true,
            periodo_inicio: NaiveDate::from_ymd_opt(2025, 1, 1),
            periodo_fin: NaiveDate::from_ymd_opt(2025, 3, 31),
            trabajadores: 2,
            centro: Domicilio::default(),
            representante: "REPRESENTANTE DE PRUEBA".into(),
            lugar: "SALTILLO, COAHUILA".into(),
            fecha: NaiveDate::from_ymd_opt(2026, 12, 4),
            ..Default::default()
        };

        exportar(&ruta, &datos, &meta, None).unwrap();

        let archivo = File::open(&ruta).unwrap();
        let mut zip = ZipArchive::new(archivo).unwrap();
        let mut nombres = Vec::new();
        let mut documento = String::new();
        for i in 0..zip.len() {
            let mut entrada = zip.by_index(i).unwrap();
            let nombre = entrada.name().unwrap().to_string();
            let mut contenido = String::new();
            entrada.read_to_string(&mut contenido).unwrap();
            roxmltree::Document::parse(&contenido)
                .unwrap_or_else(|e| panic!("XML inválido en {nombre}: {e}"));
            if nombre == "[Content_Types].xml" {
                assert_eq!(contenido, CONTENT_TYPES_XML);
            } else if nombre == "_rels/.rels" {
                assert_eq!(contenido, ROOT_RELS_XML);
            } else if nombre == "word/_rels/document.xml.rels" {
                assert_eq!(contenido, DOCUMENT_RELS_XML);
            } else if nombre == "word/styles.xml" {
                assert_eq!(contenido, STYLES_XML);
            } else if nombre == "word/numbering.xml" {
                assert_eq!(contenido, NUMBERING_XML);
            } else if nombre == "word/document.xml" {
                documento = contenido;
            }
            nombres.push(nombre);
        }
        assert_eq!(nombres.len(), 6);
        assert!(!documento.contains("headerReference"));
        assert!(!documento.contains("xmlns:r="));
        assert!(documento.contains(r#"w:top="1800""#));
        assert!(documento.contains(r#"w:header="720""#));

        assert!(documento.contains("EMPRESA &amp; PRUEBA &lt;A&gt; SA DE CV"));
        assert!(documento.contains("Delegación Estatal en Coahuila"));
        assert!(documento.contains("Subdelegación Saltillo"));
        assert!(documento.contains("CENTRO") && !documento.contains("Centro"));
        assert!(documento.contains("Oficina de Corrección Patronal"));
        assert!(documento.contains("mencionarles"));
        assert!(documento.contains("Cédulas de corrección"));
        assert!(documento.contains("Papel de trabajo de las nóminas"));
        assert!(documento.contains("Nóminas timbradas"));
        assert!(documento.contains("04 de diciembre de 2026"));
        assert!(documento.contains("<w:numId w:val=\"1\"/>"));
        assert!(!documento.contains("Correción"));
        assert!(!documento.contains("menciónales"));
        assert!(!documento.contains("Órden"));
    }

    #[test]
    fn exportar_docx_con_membrete_incluye_encabezado_y_relaciones_validas() {
        use std::collections::BTreeMap;

        let dir = tempfile::tempdir().unwrap();
        let ruta = dir.path().join("escrito_con_membrete.docx");
        let meta = ReporteFinalHeaderMeta {
            delegacion: "COAHUILA".into(),
            subdelegacion: "SALTILLO".into(),
            cliente_nombre: "EMPRESA PRUEBA SA DE CV".into(),
            rp_registro: "A0000000101".into(),
            rfc: "ABC010101AB1".into(),
            periodo_obra: "01/01/2025 AL 31/03/2025".into(),
            representante_legal: "REPRESENTANTE PRUEBA".into(),
            revision_folio: "0000/CCE/2026/0001".into(),
        };
        let datos = DatosCorp02 {
            fiscal: Domicilio {
                calle: "CALLE PRUEBA".into(),
                num_ext: "10".into(),
                colonia: "CENTRO".into(),
                municipio: "SALTILLO".into(),
                entidad: "COAHUILA".into(),
                cp: "25000".into(),
                ..Default::default()
            },
            lugar: "SALTILLO, COAHUILA".into(),
            fecha: NaiveDate::from_ymd_opt(2026, 12, 24),
            ..Default::default()
        };
        let img = image::RgbaImage::from_pixel(1200, 300, image::Rgba([20, 60, 120, 255]));
        let mut png = Vec::new();
        image::ImageEncoder::write_image(
            image::codecs::png::PngEncoder::new(&mut png),
            img.as_raw(),
            1200,
            300,
            image::ExtendedColorType::Rgba8,
        )
        .unwrap();
        let memb = MembreteListo { png: png.clone(), ancho: 1200, alto: 300, avisos: Vec::new() };

        exportar(&ruta, &datos, &meta, Some(&memb)).unwrap();

        let archivo = File::open(&ruta).unwrap();
        let mut zip = ZipArchive::new(archivo).unwrap();
        let mut partes: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        for i in 0..zip.len() {
            let mut entrada = zip.by_index(i).unwrap();
            let nombre = entrada.name().unwrap().to_string();
            let mut buf = Vec::new();
            entrada.read_to_end(&mut buf).unwrap();
            if nombre.ends_with(".xml") || nombre.ends_with(".rels") {
                let s = std::str::from_utf8(&buf).unwrap();
                roxmltree::Document::parse(s)
                    .unwrap_or_else(|e| panic!("XML inválido en {nombre}: {e}"));
            }
            partes.insert(nombre, buf);
        }

        // Partes obligatorias presentes y PNG idéntico.
        assert_eq!(partes.get("word/media/membrete.png").unwrap(), &png);
        assert!(partes.contains_key("word/header1.xml"));
        assert!(partes.contains_key("word/_rels/header1.xml.rels"));

        // Verificar que todas las relaciones apuntan a partes existentes en el zip.
        for (rels_nombre, base_dir) in [
            ("_rels/.rels", ""),
            ("word/_rels/document.xml.rels", "word/"),
            ("word/_rels/header1.xml.rels", "word/"),
        ] {
            let xml = std::str::from_utf8(&partes[rels_nombre]).unwrap();
            let doc = roxmltree::Document::parse(xml).unwrap();
            for n in doc.descendants().filter(|n| n.has_tag_name("Relationship")) {
                let target = n.attribute("Target").unwrap();
                let resuelto = format!("{base_dir}{target}");
                assert!(partes.contains_key(&resuelto), "Relación rota en {rels_nombre}: {resuelto}");
            }
        }

        // Content types declara png y header1.
        let ct = std::str::from_utf8(&partes["[Content_Types].xml"]).unwrap();
        assert!(ct.contains(r#"Extension="png""#));
        assert!(ct.contains(r#"PartName="/word/header1.xml""#));

        // headerReference es el PRIMER hijo de sectPr y w:top cubre imagen + 0.65".
        let doc_xml = std::str::from_utf8(&partes["word/document.xml"]).unwrap();
        let doc = roxmltree::Document::parse(doc_xml).unwrap();
        let sect = doc.descendants().find(|n| n.has_tag_name("sectPr")).unwrap();
        let primer = sect.first_element_child().unwrap();
        assert!(primer.has_tag_name("headerReference"));
        assert_eq!(
            primer.attribute(("http://schemas.openxmlformats.org/wordprocessingml/2006/main", "type")),
            Some("default")
        );
        assert_eq!(
            primer.attribute(("http://schemas.openxmlformats.org/officeDocument/2006/relationships", "id")),
            Some("rId3")
        );
        let pg_mar = sect.children().find(|n| n.has_tag_name("pgMar")).unwrap();
        let header_twips: i64 = pg_mar
            .attribute(("http://schemas.openxmlformats.org/wordprocessingml/2006/main", "header"))
            .unwrap()
            .parse()
            .unwrap();
        let top_twips: i64 = pg_mar
            .attribute(("http://schemas.openxmlformats.org/wordprocessingml/2006/main", "top"))
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(header_twips, 450);

        let (cx, cy) = membrete::medidas_emu(1200, 300);
        assert!(top_twips >= 1800);
        assert!(top_twips >= ((cy + 634) / 635) + 936);

        // Encabezado centrado, docPr con id y descr="Membrete", y medidas proporcionales.
        let hdr_xml = std::str::from_utf8(&partes["word/header1.xml"]).unwrap();
        let hdr = roxmltree::Document::parse(hdr_xml).unwrap();
        let jc = hdr.descendants().find(|n| n.has_tag_name("jc")).unwrap();
        assert_eq!(
            jc.attribute(("http://schemas.openxmlformats.org/wordprocessingml/2006/main", "val")),
            Some("center")
        );
        let doc_pr = hdr.descendants().find(|n| n.has_tag_name("docPr")).unwrap();
        assert!(doc_pr.attribute("id").is_some());
        assert_eq!(doc_pr.attribute("descr"), Some("Membrete"));
        let extent = hdr.descendants().find(|n| n.has_tag_name("extent")).unwrap();
        let ex: i64 = extent.attribute("cx").unwrap().parse().unwrap();
        let ey: i64 = extent.attribute("cy").unwrap().parse().unwrap();
        assert_eq!((ex, ey), (cx, cy));
        let ratio_orig = 1200.0 / 300.0;
        let ratio_xml = ex as f64 / ey as f64;
        assert!((ratio_orig - ratio_xml).abs() < 0.01);
    }

    /// Escribe `ESCRITO_SALIDA/sin.docx` y `con.docx` (con el membrete de `ESCRITO_MEMBRETE`) para revisarlos a la vista.
    #[test]
    #[ignore]
    fn escrito_de_muestra() {
        let salida = std::path::PathBuf::from(std::env::var("ESCRITO_SALIDA").expect("ESCRITO_SALIDA"));
        let entrada = std::fs::read(std::env::var("ESCRITO_MEMBRETE").expect("ESCRITO_MEMBRETE")).unwrap();
        let memb = membrete::preparar(&entrada).unwrap();
        println!("membrete {}x{} avisos {:?}", memb.ancho, memb.alto, memb.avisos);
        let meta = ReporteFinalHeaderMeta {
            delegacion: "COAHUILA".into(),
            subdelegacion: "SALTILLO".into(),
            cliente_nombre: "EMPRESA PRUEBA SA DE CV".into(),
            rp_registro: "A0000000101".into(),
            rfc: "ABC010101AB1".into(),
            periodo_obra: "01/01/2025 AL 31/03/2025".into(),
            representante_legal: "REPRESENTANTE PRUEBA".into(),
            revision_folio: "0000/CCE/2026/0001".into(),
        };
        let datos = DatosCorp02 {
            fiscal: Domicilio { calle: "CALLE PRUEBA".into(), num_ext: "10".into(), cp: "25000".into(), ..Default::default() },
            lugar: "SALTILLO, COAHUILA".into(),
            fecha: NaiveDate::from_ymd_opt(2026, 12, 24),
            ..Default::default()
        };
        exportar(&salida.join("sin.docx"), &datos, &meta, None).unwrap();
        exportar(&salida.join("con.docx"), &datos, &meta, Some(&memb)).unwrap();
    }

    fn membrete_solido(ancho: u32, alto: u32, color: [u8; 4]) -> MembreteListo {
        let img = image::RgbaImage::from_pixel(ancho, alto, image::Rgba(color));
        let mut png = Vec::new();
        image::ImageEncoder::write_image(
            image::codecs::png::PngEncoder::new(&mut png),
            img.as_raw(),
            ancho,
            alto,
            image::ExtendedColorType::Rgba8,
        )
        .unwrap();
        MembreteListo { png, ancho, alto, avisos: Vec::new() }
    }

    fn verificar_bloque_cierre_y_espaciado(xml: &str, esp: Espaciado) {
        const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
        let orden_ppr = |nombre: &str| match nombre {
            "keepNext" => 0,
            "keepLines" => 1,
            "numPr" => 2,
            "spacing" => 3,
            "jc" => 4,
            _ => 99,
        };

        let doc = roxmltree::Document::parse(xml).unwrap();
        let body = doc.descendants().find(|n| n.has_tag_name("body")).unwrap();
        let parrafos: Vec<_> = body.children().filter(|n| n.has_tag_name("p")).collect();

        // Orden OOXML en todos los w:pPr del documento.
        for p in &parrafos {
            if let Some(ppr) = p.children().find(|n| n.has_tag_name("pPr")) {
                let rangos: Vec<u8> = ppr
                    .children()
                    .filter(|n| n.is_element())
                    .map(|n| orden_ppr(n.tag_name().name()))
                    .collect();
                assert!(rangos.windows(2).all(|w| w[0] <= w[1]), "Orden OOXML inválido en pPr: {rangos:?}");
            }
        }

        // Bloque de cierre: últimos 6 párrafos (Saludos., vacío, línea, representante, apoderado, razón).
        assert!(parrafos.len() >= 6);
        let cierre = &parrafos[parrafos.len() - 6..];
        let texto_p = |p: &roxmltree::Node| -> String {
            p.descendants().filter(|n| n.has_tag_name("t")).filter_map(|n| n.text()).collect()
        };
        assert_eq!(texto_p(&cierre[0]), "Saludos.");
        assert_eq!(texto_p(&cierre[1]), "");
        assert!(texto_p(&cierre[2]).contains("___"));
        assert_eq!(texto_p(&cierre[4]), "Apoderado legal de la empresa");

        for (i, p) in cierre.iter().enumerate() {
            let ppr = p.children().find(|n| n.has_tag_name("pPr")).unwrap();
            let tiene_next = ppr.children().any(|n| n.has_tag_name("keepNext"));
            let tiene_lines = ppr.children().any(|n| n.has_tag_name("keepLines"));
            assert!(tiene_lines, "Falta keepLines en párrafo de cierre #{i}");
            if i < cierre.len() - 1 {
                assert!(tiene_next, "Falta keepNext en párrafo de cierre #{i}");
            } else {
                assert!(!tiene_next, "El último párrafo de cierre no debe llevar keepNext");
            }
        }

        // Verificar espaciados clave.
        let spacing_de = |p: &roxmltree::Node| {
            let sp = p
                .children()
                .find(|n| n.has_tag_name("pPr"))
                .unwrap()
                .children()
                .find(|n| n.has_tag_name("spacing"))
                .unwrap();
            (
                sp.attribute((W_NS, "after")).and_then(|v| v.parse::<u32>().ok()),
                sp.attribute((W_NS, "line")).and_then(|v| v.parse::<u32>().ok()),
            )
        };
        assert_eq!(spacing_de(&parrafos[0]), (Some(esp.fecha), Some(esp.linea)));
        assert_eq!(spacing_de(&parrafos[4]), (Some(esp.oficina), Some(esp.linea)));
        assert_eq!(spacing_de(&parrafos[5]), (Some(esp.intro), Some(esp.linea)));
        assert_eq!(spacing_de(&cierre[0]), (Some(esp.saludos), Some(esp.linea)));
        assert_eq!(spacing_de(&cierre[1]), (Some(esp.firma_vacio), None));
        assert_eq!(spacing_de(&cierre[2]), (Some(esp.linea_firma), Some(esp.linea)));
        assert_eq!(spacing_de(&cierre[5]), (Some(0), Some(esp.linea)));
        // Los párrafos finales son los dos anteriores a «Saludos.».
        let idx_saludos = parrafos.len() - 6;
        assert_eq!(spacing_de(&parrafos[idx_saludos - 2]), (Some(esp.finales), Some(esp.linea)));
        assert_eq!(spacing_de(&parrafos[idx_saludos - 1]), (Some(esp.finales), Some(esp.linea)));
    }

    #[test]
    fn bloque_cierre_unido_y_espaciado_segun_membrete() {
        let meta = ReporteFinalHeaderMeta {
            delegacion: "COAHUILA".into(),
            subdelegacion: "SALTILLO".into(),
            cliente_nombre: "EMPRESA DEMO DEL NORTE SA DE CV".into(),
            rp_registro: "A0000000101".into(),
            rfc: "EDN010101AB1".into(),
            periodo_obra: "01/01/2025 AL 31/03/2025".into(),
            representante_legal: "JUAN PEREZ LOPEZ".into(),
            revision_folio: "0000/CCE/2026/0001".into(),
        };
        let datos = DatosCorp02 {
            fiscal: Domicilio {
                calle: "CALLE DEMO".into(),
                num_ext: "100".into(),
                colonia: "CENTRO".into(),
                municipio: "SALTILLO".into(),
                entidad: "COAHUILA".into(),
                cp: "25000".into(),
                ..Default::default()
            },
            lugar: "SALTILLO, COAHUILA".into(),
            fecha: NaiveDate::from_ymd_opt(2026, 12, 24),
            ..Default::default()
        };

        let xml_sin = construir_document_xml(&datos, &meta, None);
        verificar_bloque_cierre_y_espaciado(&xml_sin, ESPACIADO_NORMAL);

        let (_, alto_emu) = membrete::medidas_emu(600, 600);
        assert_eq!(alto_emu, membrete::ALTO_MAX_EMU);
        let xml_con = construir_document_xml(&datos, &meta, Some(alto_emu));
        verificar_bloque_cierre_y_espaciado(&xml_con, ESPACIADO_COMPACTO);
        // Al menos 0.5 pulgadas (720 twips) entre «Saludos.» y la línea de firma (línea vacía ≈ 240 twips).
        const { assert!(ESPACIADO_COMPACTO.saludos + 240 + ESPACIADO_COMPACTO.firma_vacio >= 720) };
    }

    /// Escribe 4 muestras en `CORP02_MUESTRAS` para inspección visual en Word/LibreOffice.
    #[test]
    #[ignore]
    fn escribir_escritos_de_muestra() {
        let carpeta = std::path::PathBuf::from(std::env::var("CORP02_MUESTRAS").expect("CORP02_MUESTRAS"));
        std::fs::create_dir_all(&carpeta).unwrap();

        let meta_base = ReporteFinalHeaderMeta {
            delegacion: "COAHUILA".into(),
            subdelegacion: "SALTILLO".into(),
            cliente_nombre: "CONSTRUCTORA DEMO DEL NORTE SA DE CV".into(),
            rp_registro: "B0000000202".into(),
            rfc: "CDN020202CD2".into(),
            periodo_obra: "01/03/2025 AL 30/06/2025".into(),
            representante_legal: "CARLOS ALBERTO MENDEZ RUIZ".into(),
            revision_folio: "0000/CCE/2026/0042".into(),
        };
        let datos_base = DatosCorp02 {
            fiscal: Domicilio {
                calle: "CALLE DE PRUEBA".into(),
                num_ext: "245".into(),
                colonia: "CENTRO".into(),
                municipio: "SALTILLO".into(),
                localidad: "SALTILLO".into(),
                entidad: "COAHUILA".into(),
                cp: "25000".into(),
                ..Default::default()
            },
            lugar: "SALTILLO, COAHUILA".into(),
            fecha: NaiveDate::from_ymd_opt(2026, 12, 24),
            ..Default::default()
        };

        let memb_1200x220 = membrete_solido(1200, 220, [20, 60, 120, 255]);
        let memb_600x600 = membrete_solido(600, 600, [30, 90, 70, 255]);

        let meta_largo = ReporteFinalHeaderMeta {
            cliente_nombre: "CONSTRUCTORA E INMOBILIARIA INDUSTRIAL DEL NORTE Y SERVICIOS INTEGRALES DE MEXICO SA DE CV".into(),
            ..meta_base.clone()
        };
        let datos_largo = DatosCorp02 {
            fiscal: Domicilio {
                calle: "BOULEVARD PERIFERICO LUIS ECHEVERRIA ALVAREZ PONIENTE".into(),
                num_ext: "1234".into(),
                num_int: "502-B".into(),
                colonia: "AMPLIACION RESIDENCIAL CUMBRES DEL MIRADOR".into(),
                municipio: "SALTILLO".into(),
                localidad: "SALTILLO".into(),
                entidad: "COAHUILA DE ZARAGOZA".into(),
                cp: "25000".into(),
            },
            ..datos_base.clone()
        };

        exportar(&carpeta.join("01_sin_membrete.docx"), &datos_base, &meta_base, None).unwrap();
        exportar(&carpeta.join("02_membrete_1200x220.docx"), &datos_base, &meta_base, Some(&memb_1200x220)).unwrap();
        exportar(&carpeta.join("03_membrete_alto_max.docx"), &datos_base, &meta_base, Some(&memb_600x600)).unwrap();
        exportar(&carpeta.join("04_membrete_alto_max_largos.docx"), &datos_largo, &meta_largo, Some(&memb_600x600)).unwrap();
    }
}
