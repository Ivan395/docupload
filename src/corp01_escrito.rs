//! Exportación en Word (.docx) del escrito de solicitud que acompaña la CORP-01.
//!
//! Reutiliza el empaquetado OOXML, estilos, viñetas, tabla, firma y membrete de
//! [`crate::corp02_escrito`]. Todos los montos usan [`Decimal`].

use std::path::Path;

use chrono::NaiveDate;
use rust_decimal::{Decimal, RoundingStrategy};

use crate::corp02::Domicilio;
use crate::corp02_escrito::{
    empaquetar_docx, escribir_bloque_firma, escribir_tabla, espaciado_para, fin_documento_xml,
    formatear_fecha_escrito, inicio_documento_xml, parrafo, parrafo_vacio, parrafo_vineta,
    AlineacionCelda, Cierre, ColumnaTabla,
};
use crate::db::entregables::normalizar_delegacion;
use crate::escritos_revision::formatear_importe_mx;
use crate::membrete::MembreteListo;
use crate::movafil_escrito::folio_corto;

/// Ancho útil de la hoja carta con márgenes de 1" (12240 - 1440 - 1440 = 9360 twips).
const COLUMNAS_OBRAS: [ColumnaTabla<'static>; 4] = [
    ColumnaTabla {
        titulo: "REGISTRO DE OBRA",
        ancho_twips: 2460,
        alinear: AlineacionCelda::Centro,
    },
    ColumnaTabla {
        titulo: "INICIO",
        ancho_twips: 1650,
        alinear: AlineacionCelda::Centro,
    },
    ColumnaTabla {
        titulo: "TÉRMINO",
        ancho_twips: 1650,
        alinear: AlineacionCelda::Centro,
    },
    ColumnaTabla {
        titulo: "MONTO DE LA OBRA EJERCIDO A LA FECHA",
        ancho_twips: 3600,
        alinear: AlineacionCelda::Derecha,
    },
];

/// Obra de la revisión que se relaciona en la tabla del escrito de la CORP-01.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ObraEscritoCorp01 {
    pub registro: String,
    pub fecha_inicio: Option<NaiveDate>,
    pub fecha_fin: Option<NaiveDate>,
    /// Monto ejercido a la fecha. `None` cuando no está capturado.
    pub monto: Option<Decimal>,
    /// Domicilio propio de la obra (para detectar obras en ubicaciones distintas).
    pub domicilio: String,
}

impl ObraEscritoCorp01 {
    fn etiqueta(&self) -> &str {
        let r = self.registro.trim();
        if r.is_empty() { "sin número" } else { r }
    }
}

/// Datos necesarios para generar el escrito de solicitud que acompaña la CORP-01.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DatosEscritoCorp01 {
    pub delegacion: String,
    pub subdelegacion: String,
    pub razon_social: String,
    pub registro: String,
    pub folio: String,
    pub representante: String,
    pub fiscal: Domicilio,
    pub centro: Domicilio,
    pub lugar: String,
    pub fecha: Option<NaiveDate>,
    pub obras: Vec<ObraEscritoCorp01>,
}

impl DatosEscritoCorp01 {
    /// Etiquetas de los datos obligatorios del catálogo que estén vacíos.
    /// El folio NO es obligatorio en la CORP-01.
    pub fn faltantes(&self) -> Vec<&'static str> {
        let mut faltan: Vec<&'static str> = [
            (&self.representante, "representante legal"),
            (&self.razon_social, "razón social"),
            (&self.registro, "registro patronal"),
            (&self.subdelegacion, "subdelegación"),
        ]
        .into_iter()
        .filter(|(valor, _)| valor.trim().is_empty())
        .map(|(_, etiqueta)| etiqueta)
        .collect();
        let hay_dom_centro = !self.centro.en_mayusculas().en_linea().trim().is_empty();
        let hay_dom_obra = self.obras.iter().any(|o| !o.domicilio.trim().is_empty());
        if !hay_dom_centro && !hay_dom_obra {
            faltan.push("domicilio de la obra");
        }
        faltan
    }

    /// Suma en [`Decimal`] de los montos capturados (redondeando cada renglón a centavos
    /// para que el total coincida con los importes mostrados). Devuelve `None` si ninguna obra
    /// tiene monto.
    pub fn total_montos(&self) -> Option<Decimal> {
        let mut suma = Decimal::ZERO;
        let mut alguno = false;
        for obra in &self.obras {
            if let Some(m) = obra.monto {
                suma += redondear_centavos(m);
                alguno = true;
            }
        }
        alguno.then_some(suma)
    }

    /// Avisos informativos no bloqueantes cuando alguna obra no tiene fecha o no tiene monto.
    pub fn avisos(&self) -> Vec<String> {
        let mut sin_fecha: Vec<&str> = Vec::new();
        let mut sin_monto: Vec<&str> = Vec::new();
        for obra in &self.obras {
            if obra.fecha_inicio.is_none() || obra.fecha_fin.is_none() {
                sin_fecha.push(obra.etiqueta());
            }
            if obra.monto.is_none() {
                sin_monto.push(obra.etiqueta());
            }
        }
        let mut salida = Vec::new();
        if !sin_fecha.is_empty() {
            salida.push(format!(
                "Obras sin fecha de inicio o término (se mostrarán con «—» en el escrito): {}.",
                sin_fecha.join(", ")
            ));
        }
        if !sin_monto.is_empty() {
            salida.push(format!(
                "Obras sin monto capturado (se mostrarán con «—» y no se incluyen en el total del escrito): {}.",
                sin_monto.join(", ")
            ));
        }
        salida
    }
}

fn redondear_centavos(valor: Decimal) -> Decimal {
    valor.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
}

fn formatear_fecha_celda(fecha: Option<NaiveDate>) -> String {
    fecha
        .map(|f| f.format("%d/%m/%Y").to_string())
        .unwrap_or_else(|| "—".to_string())
}

fn formatear_monto_celda(monto: Option<Decimal>) -> String {
    monto
        .map(|m| format!("${}", formatear_importe_mx(redondear_centavos(m))))
        .unwrap_or_else(|| "—".to_string())
}

fn clave_domicilio(texto: &str) -> String {
    unidecode::unidecode(texto)
        .to_uppercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Agrupa las obras por domicilio normalizado conservando el orden de aparición.
/// Devuelve `(domicilio_para_mostrar, registros_de_obra)`.
fn agrupar_domicilios(obras: &[ObraEscritoCorp01], domicilio_centro: &str) -> Vec<(String, Vec<String>)> {
    let mut grupos: Vec<(String, String, Vec<String>)> = Vec::new();
    for obra in obras {
        let propio = obra.domicilio.trim();
        let texto = if !propio.is_empty() {
            propio.to_uppercase()
        } else if !domicilio_centro.trim().is_empty() {
            domicilio_centro.trim().to_string()
        } else {
            continue;
        };
        let clave = clave_domicilio(&texto);
        if clave.is_empty() {
            continue;
        }
        if let Some((_, _, regs)) = grupos.iter_mut().find(|(k, _, _)| k == &clave) {
            regs.push(obra.etiqueta().to_string());
        } else {
            grupos.push((clave, texto, vec![obra.etiqueta().to_string()]));
        }
    }
    grupos.into_iter().map(|(_, t, r)| (t, r)).collect()
}

/// Nombre sugerido para el archivo Word: `ESCRITO CORP-01 {folio corto o registro de obra}.docx`.
pub fn nombre_archivo(folio: &str, obras: &[ObraEscritoCorp01]) -> String {
    let corto = folio_corto(folio);
    if !corto.is_empty() {
        return format!("ESCRITO CORP-01 {corto}.docx");
    }
    if let Some(reg) = obras
        .iter()
        .map(|o| o.registro.trim())
        .find(|r| !r.is_empty())
    {
        let limpio: String = reg
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let limpio = limpio.trim_matches('_');
        if !limpio.is_empty() {
            return format!("ESCRITO CORP-01 {limpio}.docx");
        }
    }
    "ESCRITO CORP-01.docx".to_string()
}

fn construir_document_xml(datos: &DatosEscritoCorp01, alto_membrete_emu: Option<i64>) -> String {
    let subdel = datos.subdelegacion.trim();
    let delegacion = normalizar_delegacion(&datos.delegacion, subdel);
    let razon = datos.razon_social.trim();
    let registro = datos.registro.trim();
    let representante = datos.representante.trim();
    let domicilio_fiscal = datos.fiscal.en_mayusculas().en_linea();
    let domicilio_centro = datos.centro.en_mayusculas().en_linea();
    let fecha_linea = formatear_fecha_escrito(&datos.lugar, datos.fecha);

    let del_linea = if delegacion.is_empty() {
        "DELEGACIÓN ESTATAL".to_string()
    } else {
        format!("DELEGACIÓN ESTATAL EN {}", delegacion.to_uppercase())
    };
    let sub_linea = if subdel.is_empty() {
        "SUBDELEGACIÓN".to_string()
    } else {
        format!("SUBDELEGACIÓN {}", subdel.to_uppercase())
    };

    let frase_obras = if datos.obras.len() == 1 {
        "el registro de obra que se describe"
    } else {
        "los registros de obra que se describen"
    };

    let cuerpo_intro = format!(
        "Yo, {representante}, apoderado legal de la empresa {razon}, con Registro Patronal IMSS \
         {registro}, con domicilio fiscal para oír y recibir notificaciones en {domicilio_fiscal}; \
         me permito de la manera más atenta solicitar adherirme al programa de corrección patronal \
         en relación con {frase_obras} a continuación:"
    );

    let filas: Vec<Vec<String>> = datos
        .obras
        .iter()
        .map(|o| {
            let reg = o.registro.trim();
            vec![
                if reg.is_empty() {
                    "—".to_string()
                } else {
                    reg.to_string()
                },
                formatear_fecha_celda(o.fecha_inicio),
                formatear_fecha_celda(o.fecha_fin),
                formatear_monto_celda(o.monto),
            ]
        })
        .collect();

    let totales = vec![
        "TOTALES".to_string(),
        String::new(),
        String::new(),
        formatear_monto_celda(datos.total_montos()),
    ];

    let grupos_dom = agrupar_domicilios(&datos.obras, &domicilio_centro);

    let mut xml = String::with_capacity(6144);
    xml.push_str(inicio_documento_xml(alto_membrete_emu.is_some()));

    let esp = espaciado_para(alto_membrete_emu);

    if !fecha_linea.is_empty() {
        parrafo(&mut xml, &fecha_linea, "right", false, esp.fecha, esp.linea, Cierre::Ninguno);
    }

    parrafo(
        &mut xml,
        "INSTITUTO MEXICANO DEL SEGURO SOCIAL",
        "left",
        true,
        0,
        esp.linea,
        Cierre::Ninguno,
    );
    parrafo(&mut xml, &del_linea, "left", true, 0, esp.linea, Cierre::Ninguno);
    parrafo(&mut xml, &sub_linea, "left", true, 0, esp.linea, Cierre::Ninguno);
    parrafo(
        &mut xml,
        "DEPARTAMENTO DE AUDITORÍA A PATRONES",
        "left",
        true,
        esp.oficina,
        esp.linea,
        Cierre::Ninguno,
    );

    parrafo(&mut xml, &cuerpo_intro, "both", false, esp.intro, esp.linea, Cierre::Ninguno);

    escribir_tabla(&mut xml, &COLUMNAS_OBRAS, &filas, Some(&totales));
    parrafo_vacio(&mut xml, esp.tras_vinetas, Cierre::Ninguno);

    if grupos_dom.len() >= 2 {
        parrafo(
            &mut xml,
            "Estas actividades se ubican en los domicilios siguientes:",
            "both",
            false,
            esp.vineta,
            esp.linea,
            Cierre::Ninguno,
        );
        for (dom, regs) in &grupos_dom {
            let etiqueta_reg = if regs.len() == 1 {
                "registro de obra"
            } else {
                "registros de obra"
            };
            let vineta = format!("{dom} ({etiqueta_reg}: {}).", regs.join(", "));
            parrafo_vineta(&mut xml, &vineta, esp.vineta);
        }
        parrafo_vacio(&mut xml, esp.tras_vinetas, Cierre::Ninguno);
        parrafo(
            &mut xml,
            "Solicito su aceptación y, de la manera más atenta, la información pertinente para \
             cumplir con las normas y procedimientos de Corrección Patronal vigentes.",
            "both",
            false,
            esp.finales,
            esp.linea,
            Cierre::Ninguno,
        );
    } else {
        let domicilio_unico = if !domicilio_centro.is_empty() {
            domicilio_centro.as_str()
        } else {
            grupos_dom
                .first()
                .map(|(dom, _)| dom.as_str())
                .unwrap_or("")
        };
        let parrafo_ubi = format!(
            "Estas actividades se ubican en el domicilio: {domicilio_unico}. \
             Solicito su aceptación y, de la manera más atenta, la información pertinente para \
             cumplir con las normas y procedimientos de Corrección Patronal vigentes."
        );
        parrafo(&mut xml, &parrafo_ubi, "both", false, esp.finales, esp.linea, Cierre::Ninguno);
    }

    parrafo(
        &mut xml,
        "Agradeciendo de antemano su apoyo, quedo a sus órdenes.",
        "both",
        false,
        esp.saludos,
        esp.linea,
        Cierre::Seguir,
    );

    escribir_bloque_firma(&mut xml, representante, razon, esp);

    xml.push_str(&fin_documento_xml(alto_membrete_emu));
    xml
}

/// Genera el escrito de solicitud que acompaña la CORP-01 en un archivo `.docx`.
/// Si no hay obras o faltan datos obligatorios del catálogo, no crea el archivo y explica el motivo.
pub fn exportar(
    ruta: &Path,
    datos: &DatosEscritoCorp01,
    membrete: Option<&MembreteListo>,
) -> Result<(), String> {
    if datos.obras.is_empty() {
        return Err(
            "No se puede generar el escrito de la CORP-01 porque la revisión no tiene obras activas registradas."
                .to_string(),
        );
    }
    let faltan = datos.faltantes();
    if !faltan.is_empty() {
        return Err(format!(
            "No se puede generar el escrito de la CORP-01 porque faltan los siguientes datos: {}.",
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
    use std::str::FromStr;
    use zip::ZipArchive;

    /// Con `ESCRITOS_SALIDA` los Word de prueba quedan en esa carpeta para revisarlos a la vista.
    fn carpeta_salida(dir: &tempfile::TempDir) -> std::path::PathBuf {
        std::env::var_os("ESCRITOS_SALIDA").map_or(dir.path().to_path_buf(), Into::into)
    }

    fn domicilio_fiscal_demo() -> Domicilio {
        Domicilio {
            calle: "CALLE PRUEBA".into(),
            num_ext: "126".into(),
            num_int: String::new(),
            colonia: "Centro".into(),
            municipio: "SALTILLO".into(),
            localidad: "SALTILLO".into(),
            entidad: "COAHUILA".into(),
            cp: "25000".into(),
        }
    }

    fn domicilio_centro_demo() -> Domicilio {
        Domicilio {
            calle: "AV. OBRA INDUSTRIAL".into(),
            num_ext: "500".into(),
            num_int: "B".into(),
            colonia: "PARQUE NORTE".into(),
            municipio: "RAMOS ARIZPE".into(),
            localidad: "RAMOS ARIZPE".into(),
            entidad: "COAHUILA".into(),
            cp: "25900".into(),
        }
    }

    fn obra_demo(registro: &str, ini: (i32, u32, u32), fin: (i32, u32, u32), monto: &str) -> ObraEscritoCorp01 {
        ObraEscritoCorp01 {
            registro: registro.into(),
            fecha_inicio: NaiveDate::from_ymd_opt(ini.0, ini.1, ini.2),
            fecha_fin: NaiveDate::from_ymd_opt(fin.0, fin.1, fin.2),
            monto: Some(Decimal::from_str(monto).unwrap()),
            domicilio: "AV. OBRA INDUSTRIAL #500, Int. B, Col. PARQUE NORTE, en RAMOS ARIZPE, COAHUILA, C.P. 25900".into(),
        }
    }

    fn datos_base(obras: Vec<ObraEscritoCorp01>) -> DatosEscritoCorp01 {
        DatosEscritoCorp01 {
            delegacion: "SALTILLO".into(),
            subdelegacion: "SALTILLO".into(),
            razon_social: "CONSTRUCTORA DEMO SA DE CV".into(),
            registro: "A0000000101".into(),
            folio: "0503/CCE/2026/0042".into(),
            representante: "REPRESENTANTE DEMO".into(),
            fiscal: domicilio_fiscal_demo(),
            centro: domicilio_centro_demo(),
            lugar: "SALTILLO, COAHUILA".into(),
            fecha: NaiveDate::from_ymd_opt(2026, 12, 28),
            obras,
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

    fn verificar_tabla_ooxml(doc_xml: &str, filas_datos_esperadas: usize) {
        const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
        let doc = roxmltree::Document::parse(doc_xml).unwrap();
        let tbl = doc.descendants().find(|n| n.has_tag_name("tbl")).expect("Debe existir w:tbl");

        // Orden directo en w:tbl: tblPr, tblGrid, luego tr*.
        let hijos: Vec<_> = tbl.children().filter(|n| n.is_element()).collect();
        assert!(hijos.len() >= 2 + filas_datos_esperadas + 2);
        assert!(hijos[0].has_tag_name("tblPr"));
        assert!(hijos[1].has_tag_name("tblGrid"));
        for h in &hijos[2..] {
            assert!(h.has_tag_name("tr"), "Hijo inesperado en w:tbl: {}", h.tag_name().name());
        }

        // Orden dentro de w:tblPr.
        let tbl_pr = hijos[0];
        let orden_tbl_pr: Vec<&str> = tbl_pr
            .children()
            .filter(|n| n.is_element())
            .map(|n| n.tag_name().name())
            .collect();
        assert_eq!(orden_tbl_pr, vec!["tblW", "tblBorders", "tblLayout", "tblCellMar"]);
        let tbl_w: u32 = tbl_pr
            .children()
            .find(|n| n.has_tag_name("tblW"))
            .unwrap()
            .attribute((W_NS, "w"))
            .unwrap()
            .parse()
            .unwrap();

        // w:tblGrid suma exactamente tblW.
        let grid_cols: Vec<u32> = hijos[1]
            .children()
            .filter(|n| n.has_tag_name("gridCol"))
            .map(|n| n.attribute((W_NS, "w")).unwrap().parse::<u32>().unwrap())
            .collect();
        assert_eq!(grid_cols.len(), 4);
        assert_eq!(grid_cols.iter().sum::<u32>(), tbl_w);

        // Cada w:tr tiene cantSplit, el encabezado lleva tblHeader, y cada w:tc tiene tcPr y p.
        let trs = &hijos[2..];
        assert_eq!(trs.len(), filas_datos_esperadas + 2);
        for (idx, tr) in trs.iter().enumerate() {
            let tr_pr = tr.children().find(|n| n.has_tag_name("trPr")).expect("Falta w:trPr");
            assert!(tr_pr.children().any(|n| n.has_tag_name("cantSplit")), "Falta cantSplit en fila {idx}");
            if idx == 0 {
                assert!(tr_pr.children().any(|n| n.has_tag_name("tblHeader")), "Falta tblHeader en encabezado");
            }
            let tcs: Vec<_> = tr.children().filter(|n| n.has_tag_name("tc")).collect();
            assert_eq!(tcs.len(), 4);
            for tc in tcs {
                assert!(tc.children().any(|n| n.has_tag_name("tcPr")));
                assert!(tc.children().any(|n| n.has_tag_name("p")));
            }
        }
    }

    #[test]
    fn una_obra_usa_singular_y_domicilio_unico() {
        let dir = tempfile::tempdir().unwrap();
        let ruta = carpeta_salida(&dir).join("corp01_una_obra.docx");
        let datos = datos_base(vec![obra_demo("C1000001", (2026, 1, 5), (2026, 6, 30), "1250000.50")]);

        assert!(datos.avisos().is_empty());
        exportar(&ruta, &datos, None).unwrap();

        let partes = leer_zip(&ruta);
        assert_eq!(partes.len(), 6);
        let doc = std::str::from_utf8(&partes["word/document.xml"]).unwrap();
        verificar_tabla_ooxml(doc, 1);

        assert!(doc.contains("Saltillo, Coahuila; a 28 de diciembre de 2026"));
        assert!(doc.contains("INSTITUTO MEXICANO DEL SEGURO SOCIAL"));
        assert!(doc.contains("DELEGACIÓN ESTATAL EN COAHUILA"));
        assert!(doc.contains("SUBDELEGACIÓN SALTILLO"));
        assert!(doc.contains("DEPARTAMENTO DE AUDITORÍA A PATRONES"));
        assert!(doc.contains("el registro de obra que se describe a continuación:"));
        assert!(!doc.contains("los registros de obra que se describen"));
        assert!(doc.contains("C1000001"));
        assert!(doc.contains("05/01/2026"));
        assert!(doc.contains("30/06/2026"));
        assert!(doc.contains("$1,250,000.50"));
        assert!(doc.contains("TOTALES"));
        assert!(doc.contains("Estas actividades se ubican en el domicilio: AV. OBRA INDUSTRIAL #500, Int. B, Col. PARQUE NORTE, en RAMOS ARIZPE, COAHUILA, C.P. 25900."));
        assert!(doc.contains("Agradeciendo de antemano su apoyo, quedo a sus órdenes."));
        assert!(doc.contains("Apoderado legal de la empresa"));
    }

    #[test]
    fn cuatro_obras_usa_plural_y_suma_total_con_decimal() {
        let dir = tempfile::tempdir().unwrap();
        let ruta = carpeta_salida(&dir).join("corp01_cuatro_obras.docx");
        let datos = datos_base(vec![
            obra_demo("C2000001", (2026, 1, 1), (2026, 3, 31), "100000.10"),
            obra_demo("C2000002", (2026, 2, 1), (2026, 4, 30), "250000.20"),
            obra_demo("C2000003", (2026, 3, 1), (2026, 5, 31), "349999.95"),
            obra_demo("C2000004", (2026, 4, 1), (2026, 6, 30), "500000.75"),
        ]);

        assert_eq!(datos.total_montos(), Some(Decimal::from_str("1200001.00").unwrap()));
        exportar(&ruta, &datos, None).unwrap();

        let partes = leer_zip(&ruta);
        let doc = std::str::from_utf8(&partes["word/document.xml"]).unwrap();
        verificar_tabla_ooxml(doc, 4);

        assert!(doc.contains("los registros de obra que se describen a continuación:"));
        assert!(doc.contains("REGISTRO DE OBRA"));
        assert!(doc.contains("INICIO"));
        assert!(doc.contains("TÉRMINO"));
        assert!(doc.contains("MONTO DE LA OBRA EJERCIDO A LA FECHA"));
        assert!(doc.contains("$100,000.10"));
        assert!(doc.contains("$250,000.20"));
        assert!(doc.contains("$349,999.95"));
        assert!(doc.contains("$500,000.75"));
        assert!(doc.contains("$1,200,001.00"));
    }

    #[test]
    fn domicilios_distintos_lista_vinetas_sin_mezclar_obras() {
        let dir = tempfile::tempdir().unwrap();
        let ruta = carpeta_salida(&dir).join("corp01_domicilios_distintos.docx");
        let mut o1 = obra_demo("C3000001", (2026, 1, 1), (2026, 3, 31), "10000.00");
        o1.domicilio = "CALLE NORTE 100, SALTILLO, COAHUILA".into();
        let mut o2 = obra_demo("C3000002", (2026, 2, 1), (2026, 4, 30), "20000.00");
        o2.domicilio = "calle norte 100,  saltillo, coahuila".into();
        let mut o3 = obra_demo("C3000003", (2026, 3, 1), (2026, 5, 31), "30000.00");
        o3.domicilio = "AV. SUR 250, TORREÓN, COAHUILA".into();

        let datos = datos_base(vec![o1, o2, o3]);
        exportar(&ruta, &datos, None).unwrap();

        let partes = leer_zip(&ruta);
        let doc = std::str::from_utf8(&partes["word/document.xml"]).unwrap();
        verificar_tabla_ooxml(doc, 3);

        assert!(doc.contains("Estas actividades se ubican en los domicilios siguientes:"));
        assert!(doc.contains("CALLE NORTE 100, SALTILLO, COAHUILA (registros de obra: C3000001, C3000002)."));
        assert!(doc.contains("AV. SUR 250, TORREÓN, COAHUILA (registro de obra: C3000003)."));
        assert!(doc.contains(r#"<w:numId w:val="1"/>"#));
    }

    #[test]
    fn monto_y_fecha_faltantes_muestran_raya_y_generan_avisos() {
        let dir = tempfile::tempdir().unwrap();
        let ruta = carpeta_salida(&dir).join("corp01_faltantes.docx");
        let o1 = obra_demo("C4000001", (2026, 1, 1), (2026, 3, 31), "50000.00");
        let o2 = ObraEscritoCorp01 {
            registro: "C4000002".into(),
            fecha_inicio: None,
            fecha_fin: NaiveDate::from_ymd_opt(2026, 5, 31),
            monto: None,
            domicilio: o1.domicilio.clone(),
        };
        let datos = datos_base(vec![o1, o2]);
        let avisos = datos.avisos();
        assert_eq!(avisos.len(), 2);
        assert!(avisos[0].contains("C4000002") && avisos[0].contains("fecha"));
        assert!(avisos[1].contains("C4000002") && avisos[1].contains("monto"));

        exportar(&ruta, &datos, None).unwrap();
        let partes = leer_zip(&ruta);
        let doc = std::str::from_utf8(&partes["word/document.xml"]).unwrap();
        verificar_tabla_ooxml(doc, 2);
        assert!(doc.contains(">—<"));
        assert!(doc.contains("$50,000.00"));

        // Si ninguna obra tiene monto, el total también muestra «—».
        let mut solo_sin_monto = datos_base(vec![ObraEscritoCorp01 {
            registro: "C4000003".into(),
            fecha_inicio: NaiveDate::from_ymd_opt(2026, 1, 1),
            fecha_fin: NaiveDate::from_ymd_opt(2026, 2, 1),
            monto: None,
            domicilio: "CALLE 1".into(),
        }]);
        assert_eq!(solo_sin_monto.total_montos(), None);
        solo_sin_monto.folio.clear();
        assert_eq!(nombre_archivo(&solo_sin_monto.folio, &solo_sin_monto.obras), "ESCRITO CORP-01 C4000003.docx");
    }

    #[test]
    fn sin_obras_no_genera_archivo_y_explica() {
        let dir = tempfile::tempdir().unwrap();
        let ruta = dir.path().join("no_generar.docx");
        let datos = datos_base(Vec::new());

        let err = exportar(&ruta, &datos, None).unwrap_err();
        assert!(!ruta.exists());
        assert!(err.contains("obras"));
    }

    #[test]
    fn sin_domicilio_ni_en_obra_ni_en_centro_no_genera_archivo() {
        let dir = tempfile::tempdir().unwrap();
        let ruta = dir.path().join("no_generar_dom.docx");
        let mut obra = obra_demo("C6000001", (2026, 1, 1), (2026, 3, 31), "1000.00");
        obra.domicilio = "   ".into();
        let mut datos = datos_base(vec![obra]);
        datos.centro = Domicilio::default();

        assert_eq!(datos.faltantes(), vec!["domicilio de la obra"]);
        let err = exportar(&ruta, &datos, None).unwrap_err();
        assert!(!ruta.exists());
        assert!(err.contains("domicilio de la obra"));
    }

    #[test]
    fn escapa_xml_y_funciona_con_membrete() {
        let dir = tempfile::tempdir().unwrap();
        let ruta_sin = dir.path().join("corp01_escape_sin.docx");
        let ruta_con = carpeta_salida(&dir).join("corp01_membrete.docx");
        let mut datos = datos_base(vec![ObraEscritoCorp01 {
            registro: "C500<01>&A".into(),
            fecha_inicio: NaiveDate::from_ymd_opt(2026, 1, 10),
            fecha_fin: NaiveDate::from_ymd_opt(2026, 8, 20),
            monto: Some(Decimal::from_str("75000.25").unwrap()),
            domicilio: "CALLE \"A\" & 'B' <SUR>".into(),
        }]);
        datos.razon_social = "EMPRESA & DEMO <A> SA DE CV".into();
        datos.representante = "REPRESENTANTE & <DEMO>".into();
        datos.centro = Domicilio::default();

        exportar(&ruta_sin, &datos, None).unwrap();
        let partes_sin = leer_zip(&ruta_sin);
        assert_eq!(partes_sin.len(), 6);
        let doc_sin = std::str::from_utf8(&partes_sin["word/document.xml"]).unwrap();
        assert!(doc_sin.contains("EMPRESA &amp; DEMO &lt;A&gt; SA DE CV"));
        assert!(doc_sin.contains("REPRESENTANTE &amp; &lt;DEMO&gt;"));
        assert!(doc_sin.contains("C500&lt;01&gt;&amp;A"));
        assert!(doc_sin.contains("CALLE &quot;A&quot; &amp; &apos;B&apos; &lt;SUR&gt;"));
        assert!(!doc_sin.contains("headerReference"));

        let memb = membrete_demo();
        let (_, cy) = membrete::medidas_emu(memb.ancho, memb.alto);
        exportar(&ruta_con, &datos, Some(&memb)).unwrap();
        let partes_con = leer_zip(&ruta_con);
        assert_eq!(partes_con.len(), 9);
        assert_eq!(partes_con.get("word/media/membrete.png").unwrap(), &memb.png);
        assert!(partes_con.contains_key("word/header1.xml"));
        assert!(partes_con.contains_key("word/_rels/header1.xml.rels"));

        let doc_con = std::str::from_utf8(&partes_con["word/document.xml"]).unwrap();
        verificar_tabla_ooxml(doc_con, 1);
        assert!(doc_con.contains("headerReference"));
        let doc = roxmltree::Document::parse(doc_con).unwrap();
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
    fn nombre_archivo_prefiere_folio_corto_y_luego_obra() {
        let obras = vec![obra_demo("C9999999", (2026, 1, 1), (2026, 2, 1), "10.00")];
        assert_eq!(nombre_archivo("0503/CCE/2026/0042S", &obras), "ESCRITO CORP-01 42.docx");
        assert_eq!(nombre_archivo("", &obras), "ESCRITO CORP-01 C9999999.docx");
        assert_eq!(nombre_archivo("", &[]), "ESCRITO CORP-01.docx");
    }
}
