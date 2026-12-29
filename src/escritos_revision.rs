//! Exportación en Word (.docx) de los escritos de revisión IMSS:
//! - Información complementaria (Oficina de Corrección Patronal)
//! - Retomar una corrección patronal no validada (Departamento de Auditoría a Patrones)
//!
//! Reutiliza el empaquetado OOXML, estilos, viñetas, firma y membrete de [`crate::corp02_escrito`].

use std::path::Path;
use std::str::FromStr;

use chrono::{Datelike, NaiveDate};
use rust_decimal::{Decimal, RoundingStrategy};

use crate::corp02::Domicilio;
use crate::corp02_escrito::{
    capitalizar_frase, empaquetar_docx, escribir_bloque_firma, espaciado_para, fin_documento_xml,
    formatear_fecha_escrito, inicio_documento_xml, parrafo, parrafo_vacio, parrafo_vineta, Cierre,
};
use crate::db::entregables::normalizar_delegacion;
use crate::membrete::MembreteListo;
use crate::movafil_escrito::folio_corto;

/// Documentos incluidos en la lista del escrito de información complementaria.
pub const DOCUMENTOS_COMPLEMENTARIA: [&str; 12] = [
    "Facturación consecutiva del periodo de obra, con las facturas de la obra señaladas",
    "Balanza de comprobación por centro de costos",
    "Explosión de insumos",
    "Análisis de precios unitarios",
    "Listas de asistencia",
    "Acta de entrega-recepción de la obra firmada por el representante legal",
    "Presupuesto",
    "Estimaciones de obra",
    "Catálogo de conceptos",
    "Contratos laborales individuales",
    "Estados de cuenta bancarios",
    "Cédulas del SUA con los trabajadores vinculados al registro de obra",
];

/// Índices en [`DOCUMENTOS_COMPLEMENTARIA`] que generan aviso si quedan en «No se maneja»:
/// balanza por centro de costos (1), estados de cuenta bancarios (10) y cédulas vinculadas (11).
pub const INDICES_CRITICOS: [usize; 3] = [1, 10, 11];

/// Aviso no bloqueante cuando un documento crítico se marca como «No se maneja».
pub const AVISO_DOCUMENTO_CRITICO: &str =
    "El IMSS ha dejado revisiones sin validar por falta de este documento.";

/// Etiquetas de los cuatro estados de cada documento (en el mismo orden que los índices del combo).
pub const ETIQUETAS_ESTADO: [&str; 4] = [
    "No se requirió",
    "Se entrega (impreso)",
    "Se entrega (digital)",
    "No se maneja",
];

/// Estado de entrega de un documento en el escrito de información complementaria.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EstadoDocumento {
    #[default]
    NoSeRequirio,
    Impreso,
    Digital,
    NoSeManeja,
}

impl EstadoDocumento {
    /// Convierte el índice del selector de la interfaz en estado (cualquier otro valor cae en «No se requirió»).
    pub fn desde_indice(idx: i32) -> Self {
        match idx {
            1 => Self::Impreso,
            2 => Self::Digital,
            3 => Self::NoSeManeja,
            _ => Self::NoSeRequirio,
        }
    }

    /// Índice correspondiente en el selector de la interfaz.
    pub fn indice(self) -> i32 {
        match self {
            Self::NoSeRequirio => 0,
            Self::Impreso => 1,
            Self::Digital => 2,
            Self::NoSeManeja => 3,
        }
    }

    /// Texto visible para el usuario.
    pub fn etiqueta(self) -> &'static str {
        ETIQUETAS_ESTADO[self.indice() as usize]
    }

    /// Redacción de la viñeta en el escrito. Devuelve `None` si el estado es «No se requirió» o el texto está vacío.
    pub fn formatear_linea(self, documento: &str) -> Option<String> {
        let doc = documento.trim();
        if doc.is_empty() {
            return None;
        }
        match self {
            Self::NoSeRequirio => None,
            Self::Impreso => Some(format!("{doc}. IMPRESO")),
            Self::Digital => Some(format!("{doc}. DIGITAL")),
            Self::NoSeManeja => {
                // Concordancia: «No se manejan listas…» frente a «No se maneja presupuesto…».
                let plural = doc.split_whitespace().next().is_some_and(|p| p.to_lowercase().ends_with('s'));
                let n = if plural { "n" } else { "" };
                Some(format!(
                    "No se maneja{n} {}, por lo que no se entrega{n}.",
                    minuscula_inicial(doc)
                ))
            }
        }
    }
}

/// Pone en minúscula solo la primera letra (respetando acentos y resto del texto).
fn minuscula_inicial(texto: &str) -> String {
    let mut chars = texto.chars();
    match chars.next() {
        Some(primera) => {
            let mut salida = primera.to_lowercase().to_string();
            salida.push_str(chars.as_str());
            salida
        }
        None => String::new(),
    }
}

/// Indica si el índice en [`DOCUMENTOS_COMPLEMENTARIA`] corresponde a un documento crítico.
pub fn es_documento_critico(idx: usize) -> bool {
    INDICES_CRITICOS.contains(&idx)
}

/// Devuelve el aviso correspondiente a un renglón (solo si es crítico y está en «No se maneja»).
pub fn aviso_para_documento(idx: usize, estado: EstadoDocumento) -> Option<&'static str> {
    if es_documento_critico(idx) && estado == EstadoDocumento::NoSeManeja {
        Some(AVISO_DOCUMENTO_CRITICO)
    } else {
        None
    }
}

/// Lista de avisos `(índice, mensaje)` para los documentos críticos marcados como «No se maneja».
pub fn avisos_complementaria(estados: &[EstadoDocumento]) -> Vec<(usize, &'static str)> {
    estados
        .iter()
        .enumerate()
        .filter_map(|(i, e)| aviso_para_documento(i, *e).map(|msg| (i, msg)))
        .collect()
}

/// Datos para generar el escrito de «Información complementaria».
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DatosComplementaria {
    pub subdelegacion: String,
    pub razon_social: String,
    pub registro: String,
    pub folio: String,
    pub representante: String,
    pub fiscal: Domicilio,
    pub lugar: String,
    pub fecha: Option<NaiveDate>,
    pub estados: [EstadoDocumento; 12],
    pub otro_documento: String,
    pub otro_estado: EstadoDocumento,
}

/// Indica si el folio está vacío o contiene un marcador sin asignar («S/F», «SF», «S/N» o «-»).
fn folio_faltante(folio: &str) -> bool {
    let f = folio.trim().to_uppercase();
    f.is_empty() || matches!(f.as_str(), "S/F" | "SF" | "S/N" | "-")
}

/// Indica si el domicilio fiscal está vacío (sin línea imprimible).
fn domicilio_vacio(d: &Domicilio) -> bool {
    d.en_linea().trim().is_empty()
}

impl DatosComplementaria {
    /// Etiquetas de los datos obligatorios del catálogo o la revisión que estén vacíos.
    pub fn faltantes(&self) -> Vec<&'static str> {
        let mut faltan: Vec<&'static str> = [
            (&self.representante, "representante legal"),
            (&self.razon_social, "razón social"),
            (&self.registro, "registro patronal"),
        ]
        .into_iter()
        .filter(|(valor, _)| valor.trim().is_empty())
        .map(|(_, etiqueta)| etiqueta)
        .collect();
        if folio_faltante(&self.folio) {
            faltan.push("folio de la revisión");
        }
        if domicilio_vacio(&self.fiscal) {
            faltan.push("domicilio fiscal");
        }
        faltan
    }

    /// Viñetas finales del escrito, omitiendo los documentos en «No se requirió».
    pub fn lineas_documentos(&self) -> Vec<String> {
        let mut lineas: Vec<String> = DOCUMENTOS_COMPLEMENTARIA
            .iter()
            .zip(self.estados.iter())
            .filter_map(|(doc, estado)| estado.formatear_linea(doc))
            .collect();
        if let Some(extra) = self.otro_estado.formatear_linea(&self.otro_documento) {
            lineas.push(extra);
        }
        lineas
    }

    /// Avisos no bloqueantes de los documentos críticos en «No se maneja».
    pub fn avisos(&self) -> Vec<(usize, &'static str)> {
        avisos_complementaria(&self.estados)
    }
}

/// Datos para generar el escrito de «Retomar una corrección no validada».
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DatosRetomar {
    pub delegacion: String,
    pub subdelegacion: String,
    pub razon_social: String,
    pub registro: String,
    pub folio: String,
    pub representante: String,
    pub fiscal: Domicilio,
    pub lugar: String,
    pub fecha_escrito: Option<NaiveDate>,
    pub oficio: String,
    pub fecha_oficio: Option<NaiveDate>,
    pub importe: Option<Decimal>,
}

/// Días naturales para pedir que se retome una corrección no validada (criterio del despacho;
/// no hay plazo en el reglamento).
pub const DIAS_PARA_RETOMAR: u32 = 60;

/// Aviso con la fecha límite para retomar (60 días naturales contados desde el día siguiente
/// a la fecha en que se notificó la no validación).
pub fn aviso_plazo_retomar(fecha_notificacion: NaiveDate, hoy: NaiveDate) -> Option<String> {
    // Un año a medio escribir (p. ej. 0026) no debe calcular nada.
    if !(2000..2100).contains(&fecha_notificacion.year()) {
        return None;
    }
    let vence = fecha_notificacion
        .checked_add_signed(chrono::Duration::days(DIAS_PARA_RETOMAR.into()))?;
    let f = vence.format("%d/%m/%Y");
    Some(if hoy <= vence {
        format!(
            "Preséntalo a más tardar el {f} (60 días naturales contados desde el día siguiente a la notificación). Criterio del despacho; no hay plazo en el reglamento."
        )
    } else {
        format!(
            "El plazo para retomar venció el {f} (60 días naturales contados desde el día siguiente a la notificación). Criterio del despacho; no hay plazo en el reglamento."
        )
    })
}

impl DatosRetomar {
    /// Etiquetas de los datos obligatorios que estén vacíos.
    pub fn faltantes(&self) -> Vec<&'static str> {
        let mut faltan: Vec<&'static str> = [
            (&self.representante, "representante legal"),
            (&self.razon_social, "razón social"),
            (&self.registro, "registro patronal"),
            (&self.oficio, "número de oficio"),
        ]
        .into_iter()
        .filter(|(valor, _)| valor.trim().is_empty())
        .map(|(_, etiqueta)| etiqueta)
        .collect();
        if folio_faltante(&self.folio) {
            faltan.push("folio de la revisión");
        }
        if domicilio_vacio(&self.fiscal) {
            faltan.push("domicilio fiscal");
        }
        if self.fecha_oficio.is_none() {
            faltan.push("fecha del oficio");
        }
        faltan
    }
}

/// Nombre sugerido para el archivo de información complementaria.
pub fn nombre_archivo_complementaria(folio: &str) -> String {
    let corto = folio_corto(folio);
    if corto.is_empty() {
        "ESCRITO COMPLEMENTARIA.docx".to_string()
    } else {
        format!("ESCRITO COMPLEMENTARIA {corto}.docx")
    }
}

/// Nombre sugerido para el archivo de retomar corrección.
pub fn nombre_archivo_retomar(folio: &str) -> String {
    let corto = folio_corto(folio);
    if corto.is_empty() {
        "ESCRITO RETOMAR.docx".to_string()
    } else {
        format!("ESCRITO RETOMAR {corto}.docx")
    }
}

/// Formatea un [`Decimal`] con separador de miles y dos centavos (sin usar `f64`).
/// Ejemplo: `12345.5` → `"12,345.50"`.
pub fn formatear_importe_mx(valor: Decimal) -> String {
    let redondeado = valor.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero);
    let negativo = redondeado.is_sign_negative() && !redondeado.is_zero();
    let texto = format!("{:.2}", redondeado.abs());
    let (entero, centavos) = texto.split_once('.').unwrap_or((texto.as_str(), "00"));

    let mut con_comas = String::with_capacity(entero.len() + entero.len() / 3 + 4);
    for (i, ch) in entero.chars().enumerate() {
        if i > 0 && (entero.len() - i) % 3 == 0 {
            con_comas.push(',');
        }
        con_comas.push(ch);
    }

    if negativo {
        format!("-{con_comas}.{centavos}")
    } else {
        format!("{con_comas}.{centavos}")
    }
}

/// Interpreta un importe opcional capturado por el usuario usando [`Decimal`].
/// Acepta `$`, comas y espacios. Cadena vacía devuelve `Ok(None)`.
pub fn parsear_importe_mx(texto: &str) -> Result<Option<Decimal>, String> {
    let recortado = texto.trim();
    if recortado.is_empty() {
        return Ok(None);
    }
    let limpio: String = recortado
        .chars()
        .filter(|c| !matches!(c, '$' | ',' | ' ' | '\t'))
        .collect();
    if limpio.is_empty() {
        return Err("Escribe un importe numérico válido, por ejemplo 12,345.67.".to_string());
    }
    let valor = Decimal::from_str(&limpio)
        .map_err(|_| "Escribe un importe numérico válido, por ejemplo 12,345.67.".to_string())?;
    if valor <= Decimal::ZERO {
        return Err("El importe debe ser mayor a cero.".to_string());
    }
    if valor.scale() > 2 {
        return Err("Usa máximo dos decimales (centavos).".to_string());
    }
    Ok(Some(valor.round_dp(2)))
}

fn construir_xml_complementaria(
    datos: &DatosComplementaria,
    alto_membrete_emu: Option<i64>,
) -> String {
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
         adherimos, entregando para ello la información complementaria que a continuación se detalla:"
    );

    let mut xml = String::with_capacity(4096);
    xml.push_str(inicio_documento_xml(alto_membrete_emu.is_some()));

    let esp = espaciado_para(alto_membrete_emu);

    if !fecha_linea.is_empty() {
        parrafo(&mut xml, &fecha_linea, "right", false, esp.fecha, esp.linea, Cierre::Ninguno);
    }

    parrafo(&mut xml, &sub_linea, "left", true, 0, esp.linea, Cierre::Ninguno);
    parrafo(
        &mut xml,
        "DEPARTAMENTO DE AUDITORÍA A PATRONES",
        "left",
        true,
        0,
        esp.linea,
        Cierre::Ninguno,
    );
    match ubicacion_linea {
        Some(ubic) => {
            parrafo(
                &mut xml,
                "OFICINA DE CORRECCIÓN PATRONAL",
                "left",
                true,
                0,
                esp.linea,
                Cierre::Ninguno,
            );
            parrafo(&mut xml, &ubic, "left", true, esp.oficina, esp.linea, Cierre::Ninguno);
        }
        None => {
            parrafo(
                &mut xml,
                "OFICINA DE CORRECCIÓN PATRONAL",
                "left",
                true,
                esp.oficina,
                esp.linea,
                Cierre::Ninguno,
            );
        }
    }

    parrafo(&mut xml, &cuerpo_intro, "both", false, esp.intro, esp.linea, Cierre::Ninguno);

    for linea in datos.lineas_documentos() {
        parrafo_vineta(&mut xml, &linea, esp.vineta);
    }

    // Cierre igual que el escrito CORP-02.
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

fn construir_xml_retomar(datos: &DatosRetomar, alto_membrete_emu: Option<i64>) -> String {
    let subdel = datos.subdelegacion.trim();
    let delegacion = normalizar_delegacion(&datos.delegacion, subdel);
    let razon = datos.razon_social.trim();
    let registro = datos.registro.trim();
    let folio = datos.folio.trim();
    let representante = datos.representante.trim();
    let oficio = datos.oficio.trim();
    let domicilio = datos.fiscal.en_mayusculas().en_linea();
    let fecha_linea = formatear_fecha_escrito(&datos.lugar, datos.fecha_escrito);
    let fecha_oficio_txt = formatear_fecha_escrito("", datos.fecha_oficio);

    let del_linea = if delegacion.is_empty() {
        "Delegación Estatal".to_string()
    } else {
        format!("Delegación Estatal {}", capitalizar_frase(&delegacion))
    };
    let sub_linea = if subdel.is_empty() {
        "Subdelegación".to_string()
    } else {
        format!("Subdelegación {}", capitalizar_frase(subdel))
    };

    let cuerpo_intro = format!(
        "Por medio del presente, yo, {representante}, apoderado legal de la empresa {razon}, con \
         Registro Patronal {registro}, con domicilio para oír y recibir notificaciones en \
         {domicilio}, solicito de la manera más respetuosa retomar la Corrección Patronal número \
         {folio}, que nos fue notificada como no validada mediante el oficio número {oficio} de \
         fecha {fecha_oficio_txt}."
    );

    let mut xml = String::with_capacity(4096);
    xml.push_str(inicio_documento_xml(alto_membrete_emu.is_some()));

    let esp = espaciado_para(alto_membrete_emu);

    if !fecha_linea.is_empty() {
        parrafo(&mut xml, &fecha_linea, "right", false, esp.fecha, esp.linea, Cierre::Ninguno);
    }

    parrafo(
        &mut xml,
        "Instituto Mexicano del Seguro Social",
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
        "Departamento de Auditoría a Patrones",
        "left",
        true,
        esp.oficina,
        esp.linea,
        Cierre::Ninguno,
    );

    parrafo(&mut xml, &cuerpo_intro, "both", false, esp.intro, esp.linea, Cierre::Ninguno);

    if let Some(importe) = datos.importe.filter(|v| *v > Decimal::ZERO) {
        let monto = formatear_importe_mx(importe);
        let parrafo_pago = format!(
            "Detectamos diferencias de salario base de cotización omitido por la cantidad de ${monto} M.N., cuyas cuotas fueron pagadas mediante orden de ingreso."
        );
        parrafo(&mut xml, &parrafo_pago, "both", false, esp.intro, esp.linea, Cierre::Ninguno);
    }

    parrafo(
        &mut xml,
        "Queremos retomar dicha corrección para obtener el oficio de validación y contar con la \
         constancia de que, por esta obra, estamos al corriente en nuestras obligaciones ante el \
         Instituto.",
        "both",
        false,
        esp.finales,
        esp.linea,
        Cierre::Ninguno,
    );
    parrafo(
        &mut xml,
        "En espera de vernos favorecidos, agradecemos la atención que brinden a la presente y \
         reciban un cordial saludo.",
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

/// Genera el escrito de «Información complementaria» en un archivo `.docx`.
pub fn exportar_complementaria(
    ruta: &Path,
    datos: &DatosComplementaria,
    membrete: Option<&MembreteListo>,
) -> Result<(), String> {
    let faltan = datos.faltantes();
    if !faltan.is_empty() {
        return Err(format!(
            "No se puede generar el escrito de información complementaria porque faltan los siguientes datos: {}.",
            faltan.join(", ")
        ));
    }
    empaquetar_docx(ruta, membrete, |alto_emu| {
        construir_xml_complementaria(datos, alto_emu)
    })
}

/// Genera el escrito de «Retomar una corrección no validada» en un archivo `.docx`.
pub fn exportar_retomar(
    ruta: &Path,
    datos: &DatosRetomar,
    membrete: Option<&MembreteListo>,
) -> Result<(), String> {
    let faltan = datos.faltantes();
    if !faltan.is_empty() {
        return Err(format!(
            "No se puede generar el escrito para retomar la corrección porque faltan los siguientes datos: {}.",
            faltan.join(", ")
        ));
    }
    empaquetar_docx(ruta, membrete, |alto_emu| {
        construir_xml_retomar(datos, alto_emu)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Con `ESCRITOS_SALIDA` los Word de prueba quedan en esa carpeta para revisarlos a la vista.
    fn carpeta_salida(dir: &tempfile::TempDir) -> std::path::PathBuf {
        std::env::var_os("ESCRITOS_SALIDA").map_or(dir.path().to_path_buf(), Into::into)
    }
    use crate::membrete;
    use std::collections::BTreeMap;
    use std::fs::File;
    use std::io::Read;
    use zip::ZipArchive;

    fn domicilio_demo() -> Domicilio {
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

    fn datos_comp_demo() -> DatosComplementaria {
        let mut estados = [EstadoDocumento::NoSeRequirio; 12];
        estados[0] = EstadoDocumento::Impreso;
        estados[1] = EstadoDocumento::NoSeManeja; // crítico -> aviso
        estados[2] = EstadoDocumento::Digital;
        estados[10] = EstadoDocumento::Digital;
        estados[11] = EstadoDocumento::NoSeManeja; // crítico -> aviso
        DatosComplementaria {
            subdelegacion: "SALTILLO".into(),
            razon_social: "EMPRESA & DEMO <A> SA DE CV".into(),
            registro: "A0000000101".into(),
            folio: "0000/CCE/2026/0042".into(),
            representante: "REPRESENTANTE & DEMO".into(),
            fiscal: domicilio_demo(),
            lugar: "SALTILLO, COAHUILA".into(),
            fecha: NaiveDate::from_ymd_opt(2026, 12, 28),
            estados,
            otro_documento: "Carta <aclaratoria> & anexo".into(),
            otro_estado: EstadoDocumento::Impreso,
        }
    }

    fn datos_retomar_demo() -> DatosRetomar {
        DatosRetomar {
            delegacion: "SALTILLO".into(),
            subdelegacion: "SALTILLO".into(),
            razon_social: "EMPRESA & DEMO <A> SA DE CV".into(),
            registro: "A0000000101".into(),
            folio: "0000/CCE/2026/0042".into(),
            representante: "REPRESENTANTE & DEMO".into(),
            fiscal: domicilio_demo(),
            lugar: "SALTILLO, COAHUILA".into(),
            fecha_escrito: NaiveDate::from_ymd_opt(2026, 12, 28),
            oficio: "0503/CORR/2026/0099 & BIS".into(),
            fecha_oficio: NaiveDate::from_ymd_opt(2026, 10, 15),
            importe: Some(Decimal::from_str("12345.50").unwrap()),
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
    fn complementaria_textos_omision_no_requirio_y_escapado_xml() {
        let dir = tempfile::tempdir().unwrap();
        let ruta = carpeta_salida(&dir).join("complementaria.docx");
        let datos = datos_comp_demo();

        exportar_complementaria(&ruta, &datos, None).unwrap();

        let partes = leer_zip(&ruta);
        assert_eq!(partes.len(), 6);
        assert!(!partes.contains_key("word/header1.xml"));

        let doc = std::str::from_utf8(&partes["word/document.xml"]).unwrap();
        assert!(doc.contains("SUBDELEGACIÓN IMSS SALTILLO"));
        assert!(doc.contains("DEPARTAMENTO DE AUDITORÍA A PATRONES"));
        assert!(doc.contains("OFICINA DE CORRECCIÓN PATRONAL"));
        assert!(doc.contains("SALTILLO, COAHUILA"));
        assert!(doc.contains("EMPRESA &amp; DEMO &lt;A&gt; SA DE CV"));
        assert!(doc.contains("REPRESENTANTE &amp; DEMO"));
        assert!(doc.contains("entregando para ello la información complementaria que a continuación se detalla:"));

        // Estados presentes con redacción exacta.
        assert!(doc.contains(
            "Facturación consecutiva del periodo de obra, con las facturas de la obra señaladas. IMPRESO"
        ));
        assert!(doc.contains(
            "No se maneja balanza de comprobación por centro de costos, por lo que no se entrega."
        ));
        assert!(doc.contains("Explosión de insumos. DIGITAL"));
        assert!(doc.contains("Estados de cuenta bancarios. DIGITAL"));
        assert!(doc.contains(
            "No se manejan cédulas del SUA con los trabajadores vinculados al registro de obra, por lo que no se entregan."
        ));
        assert!(doc.contains("Carta &lt;aclaratoria&gt; &amp; anexo. IMPRESO"));

        // Los marcados como «No se requirió» no deben escribirse.
        assert!(!doc.contains("Análisis de precios unitarios"));
        assert!(!doc.contains("Listas de asistencia"));
        assert!(!doc.contains("Presupuesto"));
        assert!(!doc.contains("Estimaciones de obra"));
        assert!(!doc.contains("Catálogo de conceptos"));
        assert!(!doc.contains("Contratos laborales individuales"));

        // Cierre igual que CORP-02.
        assert!(doc.contains("oficio de la conclusión de dicha revisión."));
        assert!(doc.contains("Saludos."));
        assert!(doc.contains("Apoderado legal de la empresa"));
    }

    #[test]
    fn avisos_solo_en_documentos_criticos_cuando_no_se_maneja() {
        let mut estados = [EstadoDocumento::NoSeRequirio; 12];
        assert!(avisos_complementaria(&estados).is_empty());

        // Documentos no críticos en «No se maneja» NO generan aviso.
        estados[0] = EstadoDocumento::NoSeManeja;
        estados[4] = EstadoDocumento::NoSeManeja;
        estados[7] = EstadoDocumento::NoSeManeja;
        assert!(avisos_complementaria(&estados).is_empty());

        // Documentos críticos en Impreso / Digital / No se requirió NO generan aviso.
        estados[1] = EstadoDocumento::Impreso;
        estados[10] = EstadoDocumento::Digital;
        estados[11] = EstadoDocumento::NoSeRequirio;
        assert!(avisos_complementaria(&estados).is_empty());

        // Documentos críticos en «No se maneja» SÍ generan el aviso exacto.
        estados[1] = EstadoDocumento::NoSeManeja;
        estados[10] = EstadoDocumento::NoSeManeja;
        estados[11] = EstadoDocumento::NoSeManeja;
        let avisos = avisos_complementaria(&estados);
        assert_eq!(avisos.len(), 3);
        assert_eq!(avisos[0], (1, AVISO_DOCUMENTO_CRITICO));
        assert_eq!(avisos[1], (10, AVISO_DOCUMENTO_CRITICO));
        assert_eq!(avisos[2], (11, AVISO_DOCUMENTO_CRITICO));
    }

    #[test]
    fn retomar_con_y_sin_importe_y_escapado_xml() {
        let dir = tempfile::tempdir().unwrap();
        let ruta_con = carpeta_salida(&dir).join("retomar_con.docx");
        let datos_con = datos_retomar_demo();

        exportar_retomar(&ruta_con, &datos_con, None).unwrap();
        let partes_con = leer_zip(&ruta_con);
        let doc_con = std::str::from_utf8(&partes_con["word/document.xml"]).unwrap();

        assert!(doc_con.contains("Instituto Mexicano del Seguro Social"));
        assert!(doc_con.contains("Delegación Estatal Coahuila"));
        assert!(doc_con.contains("Subdelegación Saltillo"));
        assert!(doc_con.contains("Departamento de Auditoría a Patrones"));
        assert!(doc_con.contains("EMPRESA &amp; DEMO &lt;A&gt; SA DE CV"));
        assert!(doc_con.contains("0503/CORR/2026/0099 &amp; BIS"));
        assert!(doc_con.contains("de fecha 15 de octubre de 2026."));
        assert!(doc_con.contains(
            "Detectamos diferencias de salario base de cotización omitido por la cantidad de $12,345.50 M.N., cuyas cuotas fueron pagadas mediante orden de ingreso."
        ));
        assert!(doc_con.contains("obtener el oficio de validación"));
        assert!(doc_con.contains("reciban un cordial saludo."));

        let ruta_sin = dir.path().join("retomar_sin.docx");
        let mut datos_sin = datos_con;
        datos_sin.importe = None;
        exportar_retomar(&ruta_sin, &datos_sin, None).unwrap();
        let partes_sin = leer_zip(&ruta_sin);
        let doc_sin = std::str::from_utf8(&partes_sin["word/document.xml"]).unwrap();
        assert!(!doc_sin.contains("Detectamos diferencias de salario base de cotización omitido"));
    }

    #[test]
    fn importe_decimal_formateo_y_parseo_con_centavos() {
        assert_eq!(formatear_importe_mx(Decimal::from_str("0.5").unwrap()), "0.50");
        assert_eq!(formatear_importe_mx(Decimal::from_str("999").unwrap()), "999.00");
        assert_eq!(formatear_importe_mx(Decimal::from_str("12345.5").unwrap()), "12,345.50");
        assert_eq!(
            formatear_importe_mx(Decimal::from_str("1234567.89").unwrap()),
            "1,234,567.89"
        );

        assert_eq!(parsear_importe_mx("").unwrap(), None);
        assert_eq!(parsear_importe_mx("   ").unwrap(), None);
        assert_eq!(
            parsear_importe_mx("$12,345.5").unwrap(),
            Some(Decimal::from_str("12345.50").unwrap())
        );
        assert_eq!(
            parsear_importe_mx("8450").unwrap(),
            Some(Decimal::from_str("8450.00").unwrap())
        );
        assert!(parsear_importe_mx("0").is_err());
        assert!(parsear_importe_mx("-10.00").is_err());
        assert!(parsear_importe_mx("10.123").is_err());
        assert!(parsear_importe_mx("abc").is_err());
    }

    #[test]
    fn ambos_escritos_con_membrete_incluyen_encabezado_y_relaciones() {
        let dir = tempfile::tempdir().unwrap();
        let memb = membrete_demo();
        let (_, cy) = membrete::medidas_emu(memb.ancho, memb.alto);

        let ruta_c = carpeta_salida(&dir).join("comp_memb.docx");
        exportar_complementaria(&ruta_c, &datos_comp_demo(), Some(&memb)).unwrap();
        let ruta_r = carpeta_salida(&dir).join("retomar_memb.docx");
        exportar_retomar(&ruta_r, &datos_retomar_demo(), Some(&memb)).unwrap();

        for ruta in [&ruta_c, &ruta_r] {
            let partes = leer_zip(ruta);
            assert_eq!(partes.len(), 9);
            assert_eq!(partes.get("word/media/membrete.png").unwrap(), &memb.png);
            assert!(partes.contains_key("word/header1.xml"));
            assert!(partes.contains_key("word/_rels/header1.xml.rels"));

            let doc_xml = std::str::from_utf8(&partes["word/document.xml"]).unwrap();
            assert!(doc_xml.contains("headerReference"));
            let doc = roxmltree::Document::parse(doc_xml).unwrap();
            let pg_mar = doc.descendants().find(|n| n.has_tag_name("pgMar")).unwrap();
            let top_twips: i64 = pg_mar
                .attribute(("http://schemas.openxmlformats.org/wordprocessingml/2006/main", "top"))
                .unwrap()
                .parse()
                .unwrap();
            assert!(top_twips >= 1800);
            assert!(top_twips >= ((cy + 634) / 635) + 936);
        }
    }

    #[test]
    fn faltantes_no_crean_archivo_y_enumeran_campos() {
        let dir = tempfile::tempdir().unwrap();
        let ruta_c = dir.path().join("no_comp.docx");
        let err_c = exportar_complementaria(&ruta_c, &DatosComplementaria::default(), None).unwrap_err();
        assert!(!ruta_c.exists());
        assert!(err_c.contains("representante legal"));
        assert!(err_c.contains("razón social"));
        assert!(err_c.contains("registro patronal"));
        assert!(err_c.contains("folio de la revisión"));
        assert!(err_c.contains("domicilio fiscal"));

        let ruta_r = dir.path().join("no_retomar.docx");
        let err_r = exportar_retomar(&ruta_r, &DatosRetomar::default(), None).unwrap_err();
        assert!(!ruta_r.exists());
        assert!(err_r.contains("representante legal"));
        assert!(err_r.contains("domicilio fiscal"));
        assert!(err_r.contains("número de oficio"));
        assert!(err_r.contains("fecha del oficio"));
    }

    #[test]
    fn faltantes_exige_domicilio_fiscal_y_rechaza_folios_marcador() {
        let mut comp = datos_comp_demo();
        let mut ret = datos_retomar_demo();
        assert!(comp.faltantes().is_empty());
        assert!(ret.faltantes().is_empty());

        for marcador in ["", "   ", "S/F", "s/f", "SF", "sf", "S/N", "s/n", "-"] {
            comp.folio = marcador.into();
            ret.folio = marcador.into();
            assert_eq!(comp.faltantes(), vec!["folio de la revisión"], "comp con {marcador:?}");
            assert_eq!(ret.faltantes(), vec!["folio de la revisión"], "ret con {marcador:?}");
        }

        comp.folio = "0000/CCE/2026/0042".into();
        ret.folio = "0000/CCE/2026/0042".into();
        comp.fiscal = Domicilio::default();
        ret.fiscal = Domicilio::default();
        assert_eq!(comp.faltantes(), vec!["domicilio fiscal"]);
        assert_eq!(ret.faltantes(), vec!["domicilio fiscal"]);
    }

    #[test]
    fn nombres_archivo_y_otro_vacio_se_omite() {
        assert_eq!(
            nombre_archivo_complementaria("0000/CCE/2026/0042S"),
            "ESCRITO COMPLEMENTARIA 42.docx"
        );
        assert_eq!(
            nombre_archivo_retomar("0000/CCE/2026/0007"),
            "ESCRITO RETOMAR 7.docx"
        );
        assert_eq!(nombre_archivo_complementaria(""), "ESCRITO COMPLEMENTARIA.docx");
        assert_eq!(nombre_archivo_retomar("SIN-DIGITOS"), "ESCRITO RETOMAR.docx");

        let datos = DatosComplementaria {
            otro_documento: "   ".into(),
            otro_estado: EstadoDocumento::Impreso,
            ..Default::default()
        };
        assert!(datos.lineas_documentos().is_empty());
    }

    #[test]
    fn plazo_para_retomar_en_el_limite() {
        let f = |a, m, d| NaiveDate::from_ymd_opt(a, m, d).unwrap();
        // 20/10/2026 + 60 días naturales = 19/12/2026.
        let notif = f(2026, 10, 20);
        let en_plazo = aviso_plazo_retomar(notif, f(2026, 12, 19)).unwrap();
        assert!(en_plazo.starts_with("Preséntalo a más tardar el 19/12/2026"));
        assert!(en_plazo.contains("60 días naturales"));
        assert!(en_plazo.contains("día siguiente a la notificación"));
        assert!(!en_plazo.contains("hábiles"));

        let vencido = aviso_plazo_retomar(notif, f(2026, 12, 20)).unwrap();
        assert!(vencido.starts_with("El plazo para retomar venció el 19/12/2026"));
        assert!(vencido.contains("60 días naturales"));
        assert!(vencido.contains("día siguiente a la notificación"));
        assert!(!vencido.contains("hábiles"));

        assert_eq!(aviso_plazo_retomar(f(26, 10, 20), f(2026, 12, 20)), None);
    }
}
