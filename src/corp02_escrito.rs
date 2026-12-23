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

const CONTENT_TYPES_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/>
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

fn escapar_xml(texto: &str) -> String {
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

fn capitalizar_frase(texto: &str) -> String {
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

fn valor_o_respaldo<'a>(primario: &'a str, respaldo: &'a str) -> &'a str {
    let p = primario.trim();
    if !p.is_empty() { p } else { respaldo.trim() }
}

fn parrafo(xml: &mut String, texto: &str, alinear: &str, negrita: bool, despues_twips: u32) {
    xml.push_str("<w:p><w:pPr>");
    xml.push_str(&format!("<w:spacing w:after=\"{despues_twips}\" w:line=\"276\" w:lineRule=\"auto\"/>"));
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

fn parrafo_vacio(xml: &mut String, despues_twips: u32) {
    xml.push_str(&format!(
        "<w:p><w:pPr><w:spacing w:after=\"{despues_twips}\"/></w:pPr></w:p>"
    ));
}

fn parrafo_vineta(xml: &mut String, texto: &str) {
    xml.push_str("<w:p><w:pPr>");
    xml.push_str("<w:numPr><w:ilvl w:val=\"0\"/><w:numId w:val=\"1\"/></w:numPr>");
    xml.push_str("<w:spacing w:after=\"40\" w:line=\"240\" w:lineRule=\"auto\"/>");
    xml.push_str("<w:jc w:val=\"both\"/>");
    xml.push_str("</w:pPr><w:r><w:rPr>");
    xml.push_str("<w:rFonts w:ascii=\"Arial\" w:hAnsi=\"Arial\" w:cs=\"Arial\"/>");
    xml.push_str("<w:sz w:val=\"22\"/><w:szCs w:val=\"22\"/></w:rPr>");
    xml.push_str("<w:t xml:space=\"preserve\">");
    xml.push_str(&escapar_xml(texto));
    xml.push_str("</w:t></w:r></w:p>");
}

fn construir_document_xml(datos: &DatosCorp02, meta: &ReporteFinalHeaderMeta) -> String {
    let subdel = valor_o_respaldo(&datos.subdelegacion, &meta.subdelegacion);
    let delegacion = normalizar_delegacion(&meta.delegacion, subdel);
    let razon = valor_o_respaldo(&datos.razon_social, &meta.cliente_nombre);
    let registro = valor_o_respaldo(&datos.registro, &meta.rp_registro);
    let folio = valor_o_respaldo(&datos.folio, &meta.revision_folio);
    let representante = valor_o_respaldo(&datos.representante, &meta.representante_legal);
    let lugar = valor_o_respaldo(&datos.lugar, "");
    let domicilio = datos.fiscal.en_mayusculas().en_linea();

    let fecha_linea = match (lugar.is_empty(), datos.fecha) {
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
    };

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
    xml.push_str(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#);
    xml.push_str(r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>"#);

    if !fecha_linea.is_empty() {
        parrafo(&mut xml, &fecha_linea, "right", false, 240);
    }

    parrafo(&mut xml, "Instituto Mexicano del Seguro Social", "left", true, 0);
    parrafo(&mut xml, &del_linea, "left", false, 0);
    parrafo(&mut xml, &sub_linea, "left", false, 0);
    parrafo(&mut xml, "Oficina de Corrección Patronal", "left", false, 280);

    parrafo(&mut xml, &cuerpo_intro, "both", false, 180);

    for item in DOCUMENTOS_ENTREGADOS {
        parrafo_vineta(&mut xml, item);
    }

    parrafo_vacio(&mut xml, 120);
    parrafo(
        &mut xml,
        "Esperando que dicha información y documentación sea suficiente para poder determinar nuestra \
         posición voluntaria de corrección positivamente y así estar en condiciones de que se nos haga \
         entrega del oficio de la conclusión de dicha revisión.",
        "both",
        false,
        160,
    );
    parrafo(
        &mut xml,
        "Esperando reciba de conformidad lo anterior, no omito mencionarles que seguimos a su \
         disposición para cualquier duda o detalle a este respecto.",
        "both",
        false,
        160,
    );
    parrafo(&mut xml, "Saludos.", "left", false, 480);

    // Espacio para firma autógrafa.
    parrafo_vacio(&mut xml, 240);
    parrafo(&mut xml, "___________________________________", "center", true, 40);
    parrafo(&mut xml, representante, "center", true, 0);
    parrafo(&mut xml, "Apoderado legal de la empresa", "center", true, 0);
    parrafo(&mut xml, razon, "center", true, 0);

    // Hoja carta (8.5 x 11 in) con margen superior amplio para el membrete del cliente.
    xml.push_str(
        r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1800" w:right="1440" w:bottom="850" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/></w:sectPr>"#,
    );
    xml.push_str("</w:body></w:document>");
    xml
}

/// Genera el escrito de presentación de la corrección patronal en un archivo `.docx`.
pub fn exportar(
    ruta: &Path,
    datos: &DatosCorp02,
    meta: &ReporteFinalHeaderMeta,
) -> Result<(), String> {
    let file = File::create(ruta).map_err(|e| format!("No se pudo crear el escrito Word: {e}"))?;
    let mut zip = ZipWriter::new(file);
    let opciones = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    let entradas: [(&str, String); 6] = [
        ("[Content_Types].xml", CONTENT_TYPES_XML.to_string()),
        ("_rels/.rels", ROOT_RELS_XML.to_string()),
        ("word/_rels/document.xml.rels", DOCUMENT_RELS_XML.to_string()),
        ("word/styles.xml", STYLES_XML.to_string()),
        ("word/numbering.xml", NUMBERING_XML.to_string()),
        ("word/document.xml", construir_document_xml(datos, meta)),
    ];

    for (nombre, contenido) in entradas {
        zip.start_file(nombre, opciones)
            .map_err(|e| format!("No se pudo agregar {nombre} al documento Word: {e}"))?;
        zip.write_all(contenido.as_bytes())
            .map_err(|e| format!("No se pudo escribir {nombre} en el documento Word: {e}"))?;
    }

    zip.finish()
        .map_err(|e| format!("No se pudo cerrar el documento Word: {e}"))?;
    Ok(())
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
        };

        exportar(&ruta, &datos, &meta).unwrap();

        let archivo = File::open(&ruta).unwrap();
        let mut zip = ZipArchive::new(archivo).unwrap();
        let mut documento = String::new();
        for i in 0..zip.len() {
            let mut entrada = zip.by_index(i).unwrap();
            let nombre = entrada.name().unwrap().to_string();
            let mut contenido = String::new();
            entrada.read_to_string(&mut contenido).unwrap();
            roxmltree::Document::parse(&contenido)
                .unwrap_or_else(|e| panic!("XML inválido en {nombre}: {e}"));
            if nombre == "word/document.xml" {
                documento = contenido;
            }
        }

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
}
