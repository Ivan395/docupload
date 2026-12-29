//! Exportación del escrito «MOV AFIL» en formato Word (.docx) para entregar
//! movimientos afiliatorios ASC/DESC a la Oficina de Afiliación del IMSS.
//!
//! Reutiliza el empaquetado OOXML, estilos, viñetas, firma y membrete de [`crate::corp02_escrito`].

use std::path::Path;

use chrono::NaiveDate;

use crate::corp02::Domicilio;
use crate::corp02_escrito::{
    empaquetar_docx, escribir_bloque_firma, espaciado_para, fin_documento_xml,
    formatear_fecha_escrito, inicio_documento_xml, parrafo, parrafo_vacio, parrafo_vineta, Cierre,
};
use crate::membrete::MembreteListo;

const DOCUMENTOS_MOV_AFIL: [&str; 7] = [
    "SAIIA",
    "Movimientos afiliatorios en papel",
    "USB con los movimientos afiliatorios",
    "Acta constitutiva",
    "Poder notariado",
    "Identificación oficial del apoderado legal",
    "Tarjeta patronal",
];

/// Datos necesarios para generar el escrito «MOV AFIL».
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DatosMovAfil {
    pub subdelegacion: String,
    pub razon_social: String,
    pub registro: String,
    pub rfc: String,
    pub folio: String,
    pub representante: String,
    pub fiscal: Domicilio,
    pub lugar: String,
    pub fecha: Option<NaiveDate>,
}

impl DatosMovAfil {
    /// Etiquetas de los datos obligatorios que estén vacíos.
    pub fn faltantes(&self) -> Vec<&'static str> {
        [
            (&self.representante, "representante legal"),
            (&self.razon_social, "razón social"),
            (&self.registro, "registro patronal"),
            (&self.folio, "folio de la revisión"),
        ]
        .into_iter()
        .filter(|(valor, _)| valor.trim().is_empty())
        .map(|(_, etiqueta)| etiqueta)
        .collect()
    }
}

fn es_persona_fisica(rfc: &str) -> bool {
    rfc.chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .count()
        == 13
}

/// Folio corto (dígitos del último segmento sin ceros a la izquierda), igual que en ASC/DESC.
pub(crate) fn folio_corto(folio: &str) -> String {
    let ultimo = folio.trim().rsplit('/').next().unwrap_or("");
    let digitos: String = ultimo.chars().filter(|c| c.is_ascii_digit()).collect();
    digitos.trim_start_matches('0').to_string()
}

/// Nombre sugerido para el archivo Word: `ESCRITO MOV AFIL {folio corto}.docx`.
pub fn nombre_archivo(folio: &str) -> String {
    let corto = folio_corto(folio);
    if corto.is_empty() {
        "ESCRITO MOV AFIL.docx".to_string()
    } else {
        format!("ESCRITO MOV AFIL {corto}.docx")
    }
}

fn construir_document_xml(datos: &DatosMovAfil, alto_membrete_emu: Option<i64>) -> String {
    let subdel = datos.subdelegacion.trim().to_uppercase();
    let razon = datos.razon_social.trim();
    let registro = datos.registro.trim();
    let folio = datos.folio.trim();
    let representante = datos.representante.trim();
    let domicilio = datos.fiscal.en_mayusculas().en_linea();
    let fecha_linea = formatear_fecha_escrito(&datos.lugar, datos.fecha);

    let sub_linea = if subdel.is_empty() {
        "SUBDELEGACIÓN IMSS".to_string()
    } else {
        format!("SUBDELEGACIÓN IMSS {subdel}")
    };

    let mun = datos.fiscal.municipio.trim().to_uppercase();
    let ent = datos.fiscal.entidad.trim().to_uppercase();
    let ubicacion_linea = match (mun.is_empty(), ent.is_empty()) {
        (false, false) => Some(format!("{mun}, {ent}")),
        (false, true) => Some(mun),
        (true, false) => Some(ent),
        (true, true) => None,
    };

    let cuerpo_intro = format!(
        "Yo, {representante}, apoderado legal de la empresa {razon}, con Registro Patronal IMSS {registro}, \
         con domicilio fiscal para oír y recibir notificaciones en {domicilio}; comparezco ante ustedes \
         para darle seguimiento a la Corrección Patronal número {folio}, a la cual voluntariamente nos \
         adherimos, y entregamos para ello los movimientos afiliatorios de las diferencias autodeterminadas. \
         La documentación es la siguiente:"
    );

    let persona_fisica = es_persona_fisica(&datos.rfc);

    let mut xml = String::with_capacity(4096);
    xml.push_str(inicio_documento_xml(alto_membrete_emu.is_some()));

    let esp = espaciado_para(alto_membrete_emu);

    if !fecha_linea.is_empty() {
        parrafo(&mut xml, &fecha_linea, "right", false, esp.fecha, esp.linea, Cierre::Ninguno);
    }

    parrafo(&mut xml, &sub_linea, "left", true, 0, esp.linea, Cierre::Ninguno);
    parrafo(
        &mut xml,
        "DEPARTAMENTO DE AFILIACIÓN Y VIGENCIA",
        "left",
        true,
        0,
        esp.linea,
        Cierre::Ninguno,
    );
    match ubicacion_linea {
        Some(ubic) => {
            parrafo(&mut xml, "OFICINA DE AFILIACIÓN", "left", true, 0, esp.linea, Cierre::Ninguno);
            parrafo(&mut xml, &ubic, "left", true, esp.oficina, esp.linea, Cierre::Ninguno);
        }
        None => {
            parrafo(
                &mut xml,
                "OFICINA DE AFILIACIÓN",
                "left",
                true,
                esp.oficina,
                esp.linea,
                Cierre::Ninguno,
            );
        }
    }

    parrafo(&mut xml, &cuerpo_intro, "both", false, esp.intro, esp.linea, Cierre::Ninguno);

    for item in DOCUMENTOS_MOV_AFIL {
        if persona_fisica && item == "Acta constitutiva" {
            continue;
        }
        parrafo_vineta(&mut xml, item, esp.vineta);
    }

    parrafo_vacio(&mut xml, esp.tras_vinetas, Cierre::Ninguno);
    parrafo(
        &mut xml,
        "Esperamos que dichos movimientos puedan ser ingresados a su sistema institucional y que \
         posteriormente nos sea entregado el AFIL 25, donde consten debidamente inscritos.",
        "both",
        false,
        esp.finales,
        esp.linea,
        Cierre::Ninguno,
    );
    parrafo(
        &mut xml,
        "Esperando reciban de conformidad lo anterior, no omito mencionarles que seguimos a su \
         disposición para cualquier duda o detalle a este respecto.",
        "both",
        false,
        esp.finales,
        esp.linea,
        Cierre::Ninguno,
    );
    parrafo(
        &mut xml,
        "Saludos cordiales.",
        "left",
        false,
        esp.saludos,
        esp.linea,
        Cierre::Seguir,
    );

    escribir_bloque_firma(&mut xml, representante, razon, esp);

    xml.push_str(&fin_documento_xml(alto_membrete_emu));
    xml
}

/// Genera el escrito «MOV AFIL» en un archivo `.docx`.
/// Si faltan representante legal, razón social, registro patronal o folio, no crea el archivo y
/// devuelve un error indicando cuáles faltan.
pub fn exportar(
    ruta: &Path,
    datos: &DatosMovAfil,
    membrete: Option<&MembreteListo>,
) -> Result<(), String> {
    let faltan = datos.faltantes();
    if !faltan.is_empty() {
        return Err(format!(
            "No se puede generar el escrito MOV AFIL porque faltan los siguientes datos: {}.",
            faltan.join(", ")
        ));
    }

    empaquetar_docx(ruta, membrete, |alto_emu| {
        construir_document_xml(datos, alto_emu)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::membrete;
    use std::collections::BTreeMap;
    use std::fs::File;
    use std::io::Read;
    use zip::ZipArchive;

    fn datos_demo() -> DatosMovAfil {
        DatosMovAfil {
            subdelegacion: "SALTILLO".into(),
            razon_social: "EMPRESA & PRUEBA <A> SA DE CV".into(),
            registro: "A0000000101".into(),
            rfc: "ABC010101AB1".into(),
            folio: "0000/CCE/2026/0042".into(),
            representante: "REPRESENTANTE & DEMO".into(),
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
            lugar: "SALTILLO, COAHUILA".into(),
            fecha: NaiveDate::from_ymd_opt(2026, 12, 4),
        }
    }

    fn membrete_demo() -> MembreteListo {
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
        MembreteListo {
            png,
            ancho: 1200,
            alto: 300,
            avisos: Vec::new(),
        }
    }

    fn leer_zip(ruta: &Path) -> BTreeMap<String, Vec<u8>> {
        let archivo = File::open(ruta).unwrap();
        let mut zip = ZipArchive::new(archivo).unwrap();
        let mut partes = BTreeMap::new();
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
        partes
    }

    #[test]
    fn exportar_docx_valido_sin_membrete_y_escapa_xml() {
        let dir = tempfile::tempdir().unwrap();
        let carpeta = std::env::var_os("MOVAFIL_SALIDA").map_or(dir.path().to_path_buf(), std::path::PathBuf::from);
        let ruta = carpeta.join("mov_afil.docx");
        let datos = datos_demo();

        exportar(&ruta, &datos, None).unwrap();

        let partes = leer_zip(&ruta);
        assert_eq!(partes.len(), 6);
        assert!(!partes.contains_key("word/header1.xml"));

        let documento = std::str::from_utf8(&partes["word/document.xml"]).unwrap();
        assert!(!documento.contains("headerReference"));
        assert!(!documento.contains("xmlns:r="));
        assert!(documento.contains(r#"w:top="1800""#));
        assert!(documento.contains(r#"w:header="720""#));

        // Fecha, destinatario y textos clave
        assert!(documento.contains("Saltillo, Coahuila; a 04 de diciembre de 2026"));
        assert!(documento.contains("SUBDELEGACIÓN IMSS SALTILLO"));
        assert!(documento.contains("DEPARTAMENTO DE AFILIACIÓN Y VIGENCIA"));
        assert!(documento.contains("OFICINA DE AFILIACIÓN"));
        assert!(documento.contains("SALTILLO, COAHUILA"));

        // Escape XML en datos del cliente y representante
        assert!(documento.contains("EMPRESA &amp; PRUEBA &lt;A&gt; SA DE CV"));
        assert!(documento.contains("REPRESENTANTE &amp; DEMO"));
        assert!(documento.contains("CENTRO") && !documento.contains("Centro"));
        assert!(documento.contains("Corrección Patronal número 0000/CCE/2026/0042"));
        assert!(documento.contains("AFIL 25"));
        assert!(documento.contains("Esperando reciban de conformidad lo anterior"));
        assert!(documento.contains("Saludos cordiales."));
        assert!(documento.contains("Apoderado legal de la empresa"));

        // Persona moral incluye todas las viñetas, incluida «Acta constitutiva».
        for item in DOCUMENTOS_MOV_AFIL {
            assert!(documento.contains(item), "Falta la viñeta: {item}");
        }
        assert!(documento.contains(r#"<w:numId w:val="1"/>"#));

        // Bloque de cierre unido (keepNext / keepLines) y orden válido en pPr.
        let doc = roxmltree::Document::parse(documento).unwrap();
        let body = doc.descendants().find(|n| n.has_tag_name("body")).unwrap();
        let parrafos: Vec<_> = body.children().filter(|n| n.has_tag_name("p")).collect();
        let cierre = &parrafos[parrafos.len() - 6..];
        let texto_p = |p: &roxmltree::Node| -> String {
            p.descendants()
                .filter(|n| n.has_tag_name("t"))
                .filter_map(|n| n.text())
                .collect()
        };
        assert_eq!(texto_p(&cierre[0]), "Saludos cordiales.");
        assert_eq!(texto_p(&cierre[1]), "");
        assert!(texto_p(&cierre[2]).contains("___"));
        assert_eq!(texto_p(&cierre[4]), "Apoderado legal de la empresa");
        for (i, p) in cierre.iter().enumerate() {
            let ppr = p.children().find(|n| n.has_tag_name("pPr")).unwrap();
            assert!(ppr.children().any(|n| n.has_tag_name("keepLines")));
            if i < cierre.len() - 1 {
                assert!(ppr.children().any(|n| n.has_tag_name("keepNext")));
            } else {
                assert!(!ppr.children().any(|n| n.has_tag_name("keepNext")));
            }
        }
    }

    #[test]
    fn exportar_docx_con_membrete_incluye_encabezado_y_relaciones() {
        let dir = tempfile::tempdir().unwrap();
        let carpeta = std::env::var_os("MOVAFIL_SALIDA").map_or(dir.path().to_path_buf(), std::path::PathBuf::from);
        let ruta = carpeta.join("mov_afil_membrete.docx");
        let datos = datos_demo();
        let memb = membrete_demo();

        exportar(&ruta, &datos, Some(&memb)).unwrap();

        let partes = leer_zip(&ruta);
        assert_eq!(partes.len(), 9);
        assert_eq!(partes.get("word/media/membrete.png").unwrap(), &memb.png);
        assert!(partes.contains_key("word/header1.xml"));
        assert!(partes.contains_key("word/_rels/header1.xml.rels"));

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

        let documento = std::str::from_utf8(&partes["word/document.xml"]).unwrap();
        assert!(documento.contains("headerReference"));
        assert!(documento.contains(r#"w:header="450""#));
        let (_, cy) = membrete::medidas_emu(memb.ancho, memb.alto);
        let doc = roxmltree::Document::parse(documento).unwrap();
        let pg_mar = doc.descendants().find(|n| n.has_tag_name("pgMar")).unwrap();
        let top_twips: i64 = pg_mar
            .attribute(("http://schemas.openxmlformats.org/wordprocessingml/2006/main", "top"))
            .unwrap()
            .parse()
            .unwrap();
        assert!(top_twips >= 1800);
        assert!(top_twips >= ((cy + 634) / 635) + 936);
    }

    #[test]
    fn persona_fisica_omite_acta_constitutiva_y_ubicacion_vacia_se_omite() {
        let dir = tempfile::tempdir().unwrap();
        let ruta = dir.path().join("mov_afil_pf.docx");
        let mut datos = datos_demo();
        datos.rfc = "PEGL850101AB1".into(); // 13 caracteres (persona física)
        datos.fiscal.municipio.clear();
        datos.fiscal.entidad.clear();

        exportar(&ruta, &datos, None).unwrap();

        let partes = leer_zip(&ruta);
        let documento = std::str::from_utf8(&partes["word/document.xml"]).unwrap();
        assert!(!documento.contains("Acta constitutiva"));
        for item in DOCUMENTOS_MOV_AFIL
            .into_iter()
            .filter(|i| *i != "Acta constitutiva")
        {
            assert!(documento.contains(item), "Falta la viñeta: {item}");
        }

        let doc = roxmltree::Document::parse(documento).unwrap();
        let body = doc.descendants().find(|n| n.has_tag_name("body")).unwrap();
        let parrafos: Vec<_> = body.children().filter(|n| n.has_tag_name("p")).collect();
        let texto_p = |p: &roxmltree::Node| -> String {
            p.descendants()
                .filter(|n| n.has_tag_name("t"))
                .filter_map(|n| n.text())
                .collect()
        };
        // Fecha (0), SUBDELEGACIÓN (1), DEPARTAMENTO (2), OFICINA (3), intro (4)
        assert_eq!(texto_p(&parrafos[1]), "SUBDELEGACIÓN IMSS SALTILLO");
        assert_eq!(texto_p(&parrafos[2]), "DEPARTAMENTO DE AFILIACIÓN Y VIGENCIA");
        assert_eq!(texto_p(&parrafos[3]), "OFICINA DE AFILIACIÓN");
        assert!(texto_p(&parrafos[4]).starts_with("Yo, "));
    }

    #[test]
    fn datos_faltantes_no_genera_archivo_y_enumera_campos() {
        let dir = tempfile::tempdir().unwrap();
        let ruta = dir.path().join("no_crear.docx");

        let err = exportar(&ruta, &DatosMovAfil::default(), None).unwrap_err();
        assert!(!ruta.exists());
        assert!(err.contains("representante legal"));
        assert!(err.contains("razón social"));
        assert!(err.contains("registro patronal"));
        assert!(err.contains("folio de la revisión"));

        let mut parcial = datos_demo();
        parcial.folio = "   ".into();
        let err2 = exportar(&ruta, &parcial, None).unwrap_err();
        assert!(!ruta.exists());
        assert!(err2.contains("folio de la revisión"));
        assert!(!err2.contains("razón social"));
    }

    #[test]
    fn nombre_archivo_usa_folio_corto() {
        assert_eq!(nombre_archivo("0000/CCE/2026/0123S"), "ESCRITO MOV AFIL 123.docx");
        assert_eq!(nombre_archivo("0000/CCE/2026/0007"), "ESCRITO MOV AFIL 7.docx");
        assert_eq!(nombre_archivo("SIN-DIGITOS"), "ESCRITO MOV AFIL.docx");
        assert_eq!(nombre_archivo(""), "ESCRITO MOV AFIL.docx");
    }
}
