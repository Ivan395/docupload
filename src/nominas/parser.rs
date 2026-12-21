use anyhow::{Context, Result};
use chrono::NaiveDate;
use roxmltree::Document;
use std::fs;
use std::path::Path;

use crate::nominas::models::{Employee, Percepcion};
use crate::nominas::utils::clean_concepto;

const CP1252_EXTRA: [char; 32] = [
    '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
];

fn decode_windows_1252(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if (0x80..=0x9F).contains(&b) {
            out.push(CP1252_EXTRA[(b - 0x80) as usize]);
        } else {
            out.push(char::from(b));
        }
    }
    out
}

/// Decodifica bytes de un CFDI XML soportando UTF-8 (con o sin BOM), UTF-16LE/BE (con BOM)
/// y Latin-1 / Windows-1252 (común en PACs mexicanos), normalizando saltos de línea a `\n`.
fn decode_xml_bytes(bytes: &[u8]) -> String {
    let decoded = if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        match std::str::from_utf8(rest) {
            Ok(s) => s.to_string(),
            Err(_) => decode_windows_1252(rest),
        }
    } else if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        String::from_utf16_lossy(&units)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_be_bytes(*c))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        match std::str::from_utf8(bytes) {
            Ok(s) => s.to_string(),
            Err(_) => decode_windows_1252(bytes),
        }
    };

    let without_bom = decoded.strip_prefix('\u{feff}').unwrap_or(&decoded);
    if without_bom.contains('\r') || without_bom.contains('\u{feff}') {
        without_bom
            .replace('\u{feff}', "")
            .replace("\r\n", "\n")
            .replace('\r', "\n")
    } else {
        without_bom.to_string()
    }
}

/// Elimina prefijos de namespace conocidos únicamente en nombres de etiquetas (`<cfdi:...>`,
/// `</nomina12:...>`, etc.) sin alterar el contenido de los atributos ni el resto del XML.
fn strip_known_tag_prefixes(xml: &str) -> String {
    const PREFIXES: &[&str] = &["cfdi:", "nomina12:", "nomina:", "tfd:"];
    let mut out = String::with_capacity(xml.len());
    let bytes = xml.as_bytes();
    let mut i = 0usize;
    let mut in_quote: Option<u8> = None;

    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == q {
                in_quote = None;
            }
            let ch = xml[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }

        if b == b'"' || b == b'\'' {
            in_quote = Some(b);
            out.push(b as char);
            i += 1;
            continue;
        }

        if b == b'<' {
            out.push('<');
            i += 1;
            if i < bytes.len() && bytes[i] == b'/' {
                out.push('/');
                i += 1;
            }
            let rest = &xml[i..];
            let mut matched = 0usize;
            for p in PREFIXES {
                if rest.len() >= p.len()
                    && rest.is_char_boundary(p.len())
                    && rest[..p.len()].eq_ignore_ascii_case(p)
                {
                    matched = p.len();
                    break;
                }
            }
            i += matched;
            continue;
        }

        let ch = xml[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn tag_eq(node: &roxmltree::Node<'_, '_>, expected_lower: &str) -> bool {
    node.is_element() && node.tag_name().name().eq_ignore_ascii_case(expected_lower)
}

fn attr_ci<'a>(node: &'a roxmltree::Node<'a, 'a>, expected_lower: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.name().eq_ignore_ascii_case(expected_lower))
        .map(|a| a.value())
}

fn parse_iso_date(s: &str) -> Option<NaiveDate> {
    let trimmed = s.trim();
    let prefix = trimmed.get(..10).unwrap_or(trimmed);
    NaiveDate::parse_from_str(prefix, "%Y-%m-%d").ok()
}

pub fn parse_xml_file(path: &Path) -> Result<Employee> {
    // Solo se conserva el NOMBRE del archivo. Antes se componía
    // "{directorio_padre}/{archivo}", y cuando el XML venía de un ZIP/RAR esa
    // carpeta padre era el directorio temporal de extracción
    // (`temp_dir/<archivo>_<pid>_<millis>_<id>/`), que se borra al terminar el
    // proceso. La base de datos quedaba guardando una ruta que ya no existía.
    // El nombre base es estable y además es lo que la UI muestra, de modo que
    // base de datos y pantalla coinciden.
    let file_name = path
        .file_name()
        .map(|c| c.to_string_lossy().into_owned())
        .unwrap_or_default();

    let raw_bytes = fs::read(path)
        .with_context(|| format!("No se pudo leer el archivo XML: {}", file_name))?;
    let xml_text = decode_xml_bytes(&raw_bytes);

    let fallback_xml;
    let doc = match Document::parse(&xml_text) {
        Ok(d) => d,
        Err(_) => {
            fallback_xml = strip_known_tag_prefixes(&xml_text);
            Document::parse(&fallback_xml)
                .with_context(|| format!("El archivo no tiene una estructura XML válida: {}", file_name))?
        }
    };

    let mut employee = Employee {
        nombrearchivo: file_name.clone(),
        ..Default::default()
    };

    // Helper for parsing timestamptz (independiente de locale y zona horaria del SO)
    let parse_timestamptz = |s: &str| -> Option<chrono::DateTime<chrono::Utc>> {
        let trimmed = s.trim();
        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
            return Some(dt.with_timezone(&chrono::Utc));
        }
        let normalized = trimmed.replace('t', "T");
        for fmt in ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S"] {
            if let Ok(ndt) = chrono::NaiveDateTime::parse_from_str(&normalized, fmt) {
                return Some(chrono::DateTime::from_naive_utc_and_offset(ndt, chrono::Utc));
            }
        }
        None
    };

    // 1. Root comprobante attributes
    for node in doc.descendants().filter(|n| tag_eq(n, "comprobante")) {
        if let Some(val) = attr_ci(&node, "version") {
            employee.cfdi.version_cfdi = Some(val.trim().to_string());
        }
        if let Some(val) = attr_ci(&node, "fecha") {
            employee.cfdi.fecha_emision = parse_timestamptz(val);
        }
        if let Some(val) = attr_ci(&node, "nocertificado") {
            employee.cfdi.numero_certificado = Some(val.trim().to_string());
        }
        if let Some(val) = attr_ci(&node, "moneda") {
            employee.cfdi.moneda = Some(val.trim().to_uppercase());
        }
        if let Some(val) = attr_ci(&node, "tipodecomprobante") {
            employee.cfdi.tipo_comprobante = Some(val.trim().to_uppercase());
        }
        if let Some(val) = attr_ci(&node, "exportacion") {
            employee.cfdi.exportacion = Some(val.trim().to_string());
        }
        if let Some(val) = attr_ci(&node, "metodopago") {
            employee.cfdi.metodo_pago = Some(val.trim().to_uppercase());
        }
        if let Some(val) = attr_ci(&node, "serie") {
            employee.cfdi.serie = Some(val.trim().to_string());
        }
        if let Some(val) = attr_ci(&node, "folio") {
            employee.cfdi.folio = Some(val.trim().to_string());
        }
        if let Some(val) = attr_ci(&node, "lugarexpedicion") {
            employee.cfdi.lugar_expedicion = Some(val.trim().to_string());
        }
        if let Some(val) = attr_ci(&node, "subtotal") {
            employee.cfdi.subtotal = val.trim().parse().ok();
        }
        if let Some(val) = attr_ci(&node, "descuento") {
            employee.cfdi.descuento = val.trim().parse().ok();
        }
        if let Some(val) = attr_ci(&node, "total") {
            let tot = val.trim().parse().ok();
            employee.total = tot;
            employee.cfdi.total = tot;
        }
    }

    // 2. Emisor: RFC, Nombre, RegimenFiscal, RegistroPatronal
    for emisor in doc.descendants().filter(|n| tag_eq(n, "emisor")) {
        if let Some(val) = attr_ci(&emisor, "rfc") {
            employee.rfc_emisor = Some(val.trim().to_uppercase());
        }
        if let Some(val) = attr_ci(&emisor, "nombre") {
            employee.nombre_emisor = Some(val.trim().to_uppercase());
        }
        if let Some(val) = attr_ci(&emisor, "regimenfiscal") {
            employee.regimen_fiscal_emisor = Some(val.trim().to_string());
        }
        if let Some(val) = attr_ci(&emisor, "registropatronal") {
            employee.registro_patronal = Some(val.trim().to_uppercase());
        }
        if let Some(val) = attr_ci(&emisor, "curp") {
            employee.curp_emisor = Some(val.trim().to_uppercase());
        }
    }

    // 3. Conceptos CFDI
    for concepto_node in doc.descendants().filter(|n| tag_eq(n, "concepto")) {
        let clave_prod_serv = attr_ci(&concepto_node, "claveprodserv").map(|s| s.trim().to_string());
        let clave_unidad = attr_ci(&concepto_node, "claveunidad").map(|s| s.trim().to_string());
        let descripcion = attr_ci(&concepto_node, "descripcion").map(|s| s.trim().to_string());
        let cantidad = attr_ci(&concepto_node, "cantidad").and_then(|s| s.trim().parse::<i16>().ok());
        let valor_unitario = attr_ci(&concepto_node, "valorunitario").and_then(|s| s.trim().parse::<f64>().ok());
        let importe = attr_ci(&concepto_node, "importe").and_then(|s| s.trim().parse::<f64>().ok());
        let descuento = attr_ci(&concepto_node, "descuento").and_then(|s| s.trim().parse::<f64>().ok());
        let objeto_imp = attr_ci(&concepto_node, "objetoimp").map(|s| s.trim().to_string());

        if clave_prod_serv.is_some() || descripcion.is_some() {
            employee.cfdi.conceptos.push(crate::nominas::models::ConceptoCfdiItem {
                clave_prod_serv,
                clave_unidad,
                descripcion,
                cantidad,
                valor_unitario,
                importe,
                descuento,
                objeto_imp,
            });
        }
    }

    // 4. Receptor nodes (cfdi:Receptor and nomina12:Receptor)
    let mut found_receptor = false;
    for receptor in doc.descendants().filter(|n| tag_eq(n, "receptor")) {
        found_receptor = true;
        if let Some(val) = attr_ci(&receptor, "rfc") {
            employee.rfc_receptor = Some(val.trim().to_uppercase());
        }
        if let Some(val) = attr_ci(&receptor, "nombre") {
            if employee.nombre.is_none() {
                employee.nombre = Some(val.trim().to_uppercase());
            }
        }
        if let Some(val) = attr_ci(&receptor, "domiciliofiscalreceptor") {
            employee.contrato.domicilio_fiscal = Some(val.trim().to_string());
        }
        if let Some(val) = attr_ci(&receptor, "regimenfiscalreceptor") {
            employee.contrato.regimen_fiscal = Some(val.trim().to_string());
        }
        if let Some(val) = attr_ci(&receptor, "usocfdi") {
            employee.contrato.uso_cfdi = Some(val.trim().to_uppercase());
        }
        if let Some(val) = attr_ci(&receptor, "curp") {
            employee.curp_receptor = Some(val.trim().to_uppercase());
        }
        if let Some(val) = attr_ci(&receptor, "numseguridadsocial") {
            employee.numseguridadsocial = Some(val.trim().to_uppercase());
        }
        if let Some(val) = attr_ci(&receptor, "salariobasecotapor") {
            employee.salariobasecotapor = val.trim().parse().ok();
        }
        if let Some(val) = attr_ci(&receptor, "salariodiariointegrado") {
            employee.salariodiariointegrado = val.trim().parse().ok();
        }
        if let Some(val) = attr_ci(&receptor, "fechainiciorellaboral") {
            let parsed_d = parse_iso_date(val);
            employee.fechainiciorellaboral = parsed_d;
            employee.contrato.fecha_inicio_relacion_laboral = parsed_d;
        }
        if let Some(val) = attr_ci(&receptor, "antiguedad") {
            employee.contrato.cod_antiguedad = Some(val.trim().to_string());
            let trimmed = val.trim().to_uppercase();
            if let Some(w_pos) = trimmed.find('W') {
                if let Some(weeks) = trimmed.get(1..w_pos).and_then(|t| t.parse::<f64>().ok()) {
                    employee.contrato.antiguedad = Some((weeks / 52.0).floor() as i16);
                }
            } else if let Some(y_pos) = trimmed.find('Y') {
                if let Some(years) = trimmed.get(1..y_pos).and_then(|t| t.parse::<i16>().ok()) {
                    employee.contrato.antiguedad = Some(years);
                }
            }
        }
        if let Some(val) = attr_ci(&receptor, "tipocontrato") {
            employee.contrato.tipo_contrato = Some(val.trim().to_string());
        }
        if let Some(val) = attr_ci(&receptor, "sindicalizado") {
            let lower = val.trim().to_lowercase();
            employee.contrato.es_sindicalizado = Some(lower == "sí" || lower == "si");
        }
        if let Some(val) = attr_ci(&receptor, "tipojornada") {
            employee.contrato.tipo_jornada = Some(val.trim().to_string());
        }
        if let Some(val) = attr_ci(&receptor, "tiporegimen") {
            employee.contrato.tipo_regimen = Some(val.trim().to_string());
        }
        if let Some(val) = attr_ci(&receptor, "numempleado") {
            employee.contrato.num_empleado = Some(val.trim().to_string());
        }
        if let Some(val) = attr_ci(&receptor, "departamento") {
            employee.contrato.departamento = Some(val.trim().to_string());
        }
        if let Some(val) = attr_ci(&receptor, "puesto") {
            employee.contrato.puesto = Some(val.trim().to_string());
        }
        if let Some(val) = attr_ci(&receptor, "riesgopuesto") {
            employee.contrato.riesgo_puesto = Some(val.trim().to_string());
        }
        if let Some(val) = attr_ci(&receptor, "periodicidadpago") {
            if !val.trim().is_empty() {
                let up = val.trim().to_uppercase();
                employee.nomina.periodicidad_pago = Some(up.clone());
                employee.contrato.periodicidad_pago = Some(up);
            }
        }
        if let Some(val) = attr_ci(&receptor, "claveentfed") {
            employee.contrato.clave_entidad_federativa = Some(val.trim().to_uppercase());
        }
    }

    if !found_receptor {
        anyhow::bail!("El XML no contiene ningún nodo <Receptor>");
    }

    // 5. Timbre Fiscal Digital: UUID, Version, FechaTimbrado, NoCertificadoSAT, RfcProvCertif
    for timbre in doc.descendants().filter(|n| tag_eq(n, "timbrefiscaldigital")) {
        if let Some(val) = attr_ci(&timbre, "version") {
            employee.timbre.version = Some(val.trim().to_string());
        }
        if let Some(val) = attr_ci(&timbre, "uuid") {
            let up = val.trim().to_uppercase();
            employee.uuid = Some(up.clone());
            employee.timbre.uuid = Some(up);
        }
        if let Some(val) = attr_ci(&timbre, "fechatimbrado") {
            employee.timbre.fecha_timbrado = parse_timestamptz(val);
        }
        if let Some(val) = attr_ci(&timbre, "rfcprovcertif") {
            employee.timbre.rfc_prov_certif = Some(val.trim().to_uppercase());
        }
        if let Some(val) = attr_ci(&timbre, "nocertificadosat") {
            employee.timbre.no_certificado_sat = Some(val.trim().to_string());
        }
    }

    // 6. Nomina node
    let mut found_nomina = false;
    for nomina_node in doc.descendants().filter(|n| tag_eq(n, "nomina")) {
        found_nomina = true;
        if let Some(val) = attr_ci(&nomina_node, "version") {
            employee.nomina.version_nomina = Some(val.trim().to_string());
        }
        if let Some(val) = attr_ci(&nomina_node, "tiponomina") {
            if !val.trim().is_empty() {
                employee.nomina.tipo_nomina = Some(val.trim().to_uppercase());
            }
        }
        if employee.nomina.periodicidad_pago.is_none() {
            if let Some(val) = attr_ci(&nomina_node, "periodicidadpago") {
                if !val.trim().is_empty() {
                    let up = val.trim().to_uppercase();
                    employee.nomina.periodicidad_pago = Some(up.clone());
                    employee.contrato.periodicidad_pago = Some(up);
                }
            }
        }
        if let Some(val) = attr_ci(&nomina_node, "numdiaspagados") {
            employee.nomina.numdiaspagados = val.trim().parse().ok();
        }
        if let Some(val) = attr_ci(&nomina_node, "fechainicialpago") {
            employee.nomina.fechainicialpago = parse_iso_date(val);
        }
        if let Some(val) = attr_ci(&nomina_node, "fechafinalpago") {
            employee.nomina.fechafinalpago = parse_iso_date(val);
        }
        if let Some(val) = attr_ci(&nomina_node, "fechapago") {
            employee.nomina.fechapago = parse_iso_date(val);
        }
        if let Some(val) = attr_ci(&nomina_node, "totalpercepciones") {
            employee.nomina.total_percepciones = val.trim().parse().ok();
            if employee.total.is_none() {
                employee.total = employee.nomina.total_percepciones;
            }
        }
        if let Some(val) = attr_ci(&nomina_node, "totaldeducciones") {
            employee.nomina.total_deducciones = val.trim().parse().ok();
        }
        if let Some(val) = attr_ci(&nomina_node, "totalotrospagos") {
            employee.nomina.total_otros_pagos = val.trim().parse().ok();
        }
    }

    if !found_nomina {
        anyhow::bail!("El XML no contiene el complemento oficial de Nómina <Nomina>");
    }

    // 7. Percepciones totals and children
    for perc_group in doc.descendants().filter(|n| tag_eq(n, "percepciones")) {
        if let Some(val) = attr_ci(&perc_group, "totalsueldos") {
            employee.nomina.total_sueldos = val.trim().parse().ok();
        }
        if let Some(val) = attr_ci(&perc_group, "totalgravado") {
            employee.nomina.total_gravado = val.trim().parse().ok();
        }
        if let Some(val) = attr_ci(&perc_group, "totalexento") {
            employee.nomina.total_exento = val.trim().parse().ok();
        }
    }

    // 8. Deducciones totals
    for ded_group in doc.descendants().filter(|n| tag_eq(n, "deducciones")) {
        if let Some(val) = attr_ci(&ded_group, "totalotrasdeducciones") {
            employee.nomina.total_otras_deducciones = val.trim().parse().ok();
        }
        if let Some(val) = attr_ci(&ded_group, "totalimpuestosretenidos") {
            employee.nomina.total_impuestos_retenidos = val.trim().parse().ok();
        }
    }

    // 9. Percepciones, Deducciones, OtrosPagos line items
    for node in doc.descendants() {
        if !node.is_element() {
            continue;
        }
        let tag = node.tag_name().name();
        if tag.eq_ignore_ascii_case("percepcion") {
            let tipo = attr_ci(&node, "tipopercepcion").unwrap_or("001").trim().to_string();
            let clave = attr_ci(&node, "clave").unwrap_or("001").trim().to_string();
            let concepto = attr_ci(&node, "concepto").unwrap_or("").trim().to_string();
            let gravado: f64 = attr_ci(&node, "importegravado")
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(0.0);
            let exento: f64 = attr_ci(&node, "importeexento")
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(0.0);
            let mut importe = gravado + exento;
            if importe == 0.0 {
                importe = attr_ci(&node, "importe")
                    .and_then(|s| s.trim().parse().ok())
                    .unwrap_or(0.0);
            }

            employee.detalles_nomina.push(crate::nominas::models::DetalleNominaItem {
                tipo_concepto_categoria: "PERCEPCIONES".to_string(),
                tipo_sat: tipo,
                clave,
                concepto: concepto.clone(),
                importe_gravado: Some(gravado),
                importe_exento: Some(exento),
                importe,
            });

            if importe != 0.0 {
                employee.nomina.percepciones.push(Percepcion {
                    concepto: clean_concepto(&concepto),
                    importe,
                });
            }
        } else if tag.eq_ignore_ascii_case("deduccion") {
            let tipo = attr_ci(&node, "tipodeduccion").unwrap_or("001").trim().to_string();
            let clave = attr_ci(&node, "clave").unwrap_or("001").trim().to_string();
            let concepto = attr_ci(&node, "concepto").unwrap_or("").trim().to_string();
            let importe = attr_ci(&node, "importe")
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(0.0);

            employee.detalles_nomina.push(crate::nominas::models::DetalleNominaItem {
                tipo_concepto_categoria: "DEDUCCIONES".to_string(),
                tipo_sat: tipo,
                clave,
                concepto,
                importe_gravado: None,
                importe_exento: None,
                importe,
            });
        } else if tag.eq_ignore_ascii_case("otropago") {
            let tipo = attr_ci(&node, "tipootropago").unwrap_or("001").trim().to_string();
            let clave = attr_ci(&node, "clave").unwrap_or("001").trim().to_string();
            let concepto = attr_ci(&node, "concepto").unwrap_or("").trim().to_string();
            let importe = attr_ci(&node, "importe")
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(0.0);

            employee.detalles_nomina.push(crate::nominas::models::DetalleNominaItem {
                tipo_concepto_categoria: "OTROS PAGOS".to_string(),
                tipo_sat: tipo,
                clave,
                concepto: concepto.clone(),
                importe_gravado: None,
                importe_exento: None,
                importe,
            });

            if importe != 0.0 {
                employee.nomina.percepciones.push(Percepcion {
                    concepto: clean_concepto(&concepto),
                    importe,
                });
            }
        }
    }

    employee.calculate_salaries();
    Ok(employee)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;

    #[test]
    fn test_parse_cfdi_nomina_xml() {
        let sample_xml = r#"<?xml version="1.0" encoding="utf-8"?>
<cfdi:Comprobante Version="4.0" Total="8500.50" Fecha="2024-05-15T12:00:00" xmlns:cfdi="http://www.sat.gob.mx/cfd/4" xmlns:nomina12="http://www.sat.gob.mx/nomina12" xmlns:tfd="http://www.sat.gob.mx/TimbreFiscalDigital">
    <cfdi:Emisor Rfc="XAXX010101000" Nombre="EMPRESA DEMO SA DE CV"/>
    <cfdi:Receptor Rfc="ROGR880101XYZ" Nombre="JUAN PEREZ LOPEZ"/>
    <cfdi:Complemento>
        <tfd:TimbreFiscalDigital UUID="34B68007-AC25-45C0-94C3-4809DB7BA826" FechaTimbrado="2024-05-15T12:05:00"/>
        <nomina12:Nomina Version="1.2" TipoNomina="O" FechaPago="2024-05-15" FechaInicialPago="2024-05-01" FechaFinalPago="2024-05-15" NumDiasPagados="15.000">
            <nomina12:Receptor NumSeguridadSocial="12345678901" SalarioBaseCotApor="550.00" FechaInicioRelLaboral="2020-01-01"/>
            <nomina12:Percepciones TotalSueldos="7500.00">
                <nomina12:Percepcion TipoPercepcion="001" Clave="001" Concepto="SUELDO QUINCENAL" ImporteGravado="7500.00" ImporteExento="0.00"/>
                <nomina12:Percepcion TipoPercepcion="038" Clave="038" Concepto="VALES DE DESPENSA" ImporteGravado="0.00" ImporteExento="1000.50"/>
            </nomina12:Percepciones>
        </nomina12:Nomina>
    </cfdi:Complemento>
</cfdi:Comprobante>"#;

        let mut file = NamedTempFile::new().unwrap();
        file.write_all(sample_xml.as_bytes()).unwrap();

        let emp = parse_xml_file(file.path()).unwrap();
        assert_eq!(emp.uuid.unwrap(), "34B68007-AC25-45C0-94C3-4809DB7BA826");
        assert_eq!(emp.rfc_emisor.unwrap(), "XAXX010101000");
        assert_eq!(emp.rfc_receptor.unwrap(), "ROGR880101XYZ");
        assert_eq!(emp.total.unwrap(), 8500.50);
        assert_eq!(emp.nombre.unwrap(), "JUAN PEREZ LOPEZ");
        assert_eq!(emp.numseguridadsocial.unwrap(), "12345678901");
        assert_eq!(emp.nomina.numdiaspagados.unwrap(), 15.0);
        assert_eq!(emp.salariobasecotapor.unwrap(), 550.00);
        assert!(emp.salariodiariocalculado.is_some());
        assert!(emp.salariodiariointegradocalculado.is_some());
    }

    #[test]
    fn test_parse_cfdi_nomina_xml_semanal_septimo_dia() {
        let sample_xml = r#"<?xml version="1.0" encoding="utf-8"?>
<cfdi:Comprobante Version="4.0" Total="4200.00" Fecha="2024-05-07T12:00:00" xmlns:cfdi="http://www.sat.gob.mx/cfd/4" xmlns:nomina12="http://www.sat.gob.mx/nomina12" xmlns:tfd="http://www.sat.gob.mx/TimbreFiscalDigital">
    <cfdi:Emisor Rfc="XAXX010101000" Nombre="EMPRESA DEMO SA DE CV"/>
    <cfdi:Receptor Rfc="ROGR880101XYZ" Nombre="CARLOS RAMIREZ"/>
    <cfdi:Complemento>
        <tfd:TimbreFiscalDigital UUID="AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE" FechaTimbrado="2024-05-07T12:05:00"/>
        <nomina12:Nomina Version="1.2" TipoNomina="O" FechaPago="2024-05-07" FechaInicialPago="2024-05-01" FechaFinalPago="2024-05-07" NumDiasPagados="7.000">
            <nomina12:Receptor NumSeguridadSocial="98765432101" PeriodicidadPago="02" SalarioBaseCotApor="600.00" FechaInicioRelLaboral="2022-01-01"/>
            <nomina12:Percepciones TotalSueldos="4200.00">
                <nomina12:Percepcion TipoPercepcion="001" Clave="001" Concepto="SUELDO SEMANAL" ImporteGravado="3600.00" ImporteExento="0.00"/>
                <nomina12:Percepcion TipoPercepcion="001" Clave="002" Concepto="SEPTIMO DIA" ImporteGravado="600.00" ImporteExento="0.00"/>
            </nomina12:Percepciones>
        </nomina12:Nomina>
    </cfdi:Complemento>
</cfdi:Comprobante>"#;

        let mut file = NamedTempFile::new().unwrap();
        file.write_all(sample_xml.as_bytes()).unwrap();

        let emp = parse_xml_file(file.path()).unwrap();
        assert_eq!(emp.nomina.periodicidad_pago.as_deref(), Some("02"));
        assert_eq!(emp.periodicidad_display(), "Semanal");
        assert_eq!(emp.get_sueldo_importe(), 3600.00);
        assert_eq!(emp.get_septimo_dia_importe(), 600.00);
        assert_eq!(emp.get_sueldo_total_con_septimo(), 4200.00);
        assert_eq!(emp.salariodiariocalculado, Some(600.00));
    }

    #[test]
    fn test_antiguedad_malformada_no_hace_panic() {
        // Reusa el XML de ejemplo cambiando solo el atributo Antiguedad del Receptor.
        let plantilla = r#"<?xml version="1.0" encoding="utf-8"?>
<cfdi:Comprobante Version="4.0" Total="8500.50" Fecha="2024-05-15T12:00:00" xmlns:cfdi="http://www.sat.gob.mx/cfd/4" xmlns:nomina12="http://www.sat.gob.mx/nomina12" xmlns:tfd="http://www.sat.gob.mx/TimbreFiscalDigital">
    <cfdi:Emisor Rfc="XAXX010101000" Nombre="EMPRESA DEMO SA DE CV"/>
    <cfdi:Receptor Rfc="ROGR880101XYZ" Nombre="JUAN PEREZ LOPEZ"/>
    <cfdi:Complemento>
        <tfd:TimbreFiscalDigital UUID="34B68007-AC25-45C0-94C3-4809DB7BA826" FechaTimbrado="2024-05-15T12:05:00"/>
        <nomina12:Nomina Version="1.2" TipoNomina="O" FechaPago="2024-05-15" FechaInicialPago="2024-05-01" FechaFinalPago="2024-05-15" NumDiasPagados="15.000">
            <nomina12:Receptor NumSeguridadSocial="12345678901" Antiguedad="ANTIGUEDAD_VALOR" SalarioBaseCotApor="550.00" FechaInicioRelLaboral="2020-01-01"/>
            <nomina12:Percepciones TotalSueldos="7500.00">
                <nomina12:Percepcion TipoPercepcion="001" Clave="001" Concepto="SUELDO QUINCENAL" ImporteGravado="7500.00" ImporteExento="0.00"/>
            </nomina12:Percepciones>
        </nomina12:Nomina>
    </cfdi:Complemento>
</cfdi:Comprobante>"#;
        for valor in ["W", "Y", "", "ñW", "WW", "Yñ", "\u{00e9}Y", "x", "W12", "P2Y"] {
            let xml = plantilla.replace("ANTIGUEDAD_VALOR", valor);
            let mut file = NamedTempFile::new().unwrap();
            file.write_all(xml.as_bytes()).unwrap();
            // No debe hacer panic; el resultado puede ser Ok o Err, pero nunca un slice inválido.
            let _ = parse_xml_file(file.path());
        }
    }

    #[test]
    fn test_parse_xml_bom_crlf_windows1252_utf16_y_prefijos_mayusculas() {
        let base_xml = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n\
<CFDI:Comprobante Version=\"4.0\" Total=\"5000.00\" Fecha=\"2025-02-15T12:00:00\">\r\n\
    <CFDI:Emisor Rfc=\"XAXX010101000\" Nombre=\"CONSTRUCTORA DEL NORTE SA\"/>\r\n\
    <CFDI:Receptor Rfc=\"PEGM850101XYZ\" Nombre=\"MARÍA PEÑA\"/>\r\n\
    <CFDI:Complemento>\r\n\
        <TFD:TimbreFiscalDigital UUID=\"11111111-2222-3333-4444-555555555555\" FechaTimbrado=\"2025-02-15T12:05:00\"/>\r\n\
        <Nomina12:Nomina Version=\"1.2\" TipoNomina=\"O\" FechaPago=\"2025-02-15\" FechaInicialPago=\"2025-02-01\" FechaFinalPago=\"2025-02-15\" NumDiasPagados=\"15\">\r\n\
            <Nomina12:Receptor NumSeguridadSocial=\"12345678901\" SalarioBaseCotApor=\"400.00\" FechaInicioRelLaboral=\"2023-01-01\"/>\r\n\
            <Nomina12:Percepciones TotalSueldos=\"5000.00\">\r\n\
                <Nomina12:Percepcion TipoPercepcion=\"001\" Clave=\"001\" Concepto=\"PAGO CFDI: SUELDO\" ImporteGravado=\"5000.00\" ImporteExento=\"0.00\"/>\r\n\
            </Nomina12:Percepciones>\r\n\
        </Nomina12:Nomina>\r\n\
    </CFDI:Complemento>\r\n\
</CFDI:Comprobante>";

        // 1. UTF-8 con BOM + CRLF + prefijos en mayúsculas no declarados + atributo con "CFDI:"
        let mut utf8_bom = vec![0xEF, 0xBB, 0xBF];
        utf8_bom.extend_from_slice(base_xml.as_bytes());
        let mut f1 = NamedTempFile::new().unwrap();
        f1.write_all(&utf8_bom).unwrap();
        let emp1 = parse_xml_file(f1.path()).unwrap();
        assert_eq!(emp1.nombre.as_deref(), Some("MARÍA PEÑA"));
        assert_eq!(emp1.detalles_nomina[0].concepto, "PAGO CFDI: SUELDO");
        assert!(emp1.cfdi.fecha_emision.is_some());

        // 2. Windows-1252 / Latin-1 (Í = 0xCD, Ñ = 0xD1)
        let latin1_bytes: Vec<u8> = base_xml
            .replace("encoding=\"utf-8\"", "encoding=\"ISO-8859-1\"")
            .chars()
            .map(|c| c as u8)
            .collect();
        let mut f2 = NamedTempFile::new().unwrap();
        f2.write_all(&latin1_bytes).unwrap();
        let emp2 = parse_xml_file(f2.path()).unwrap();
        assert_eq!(emp2.nombre.as_deref(), Some("MARÍA PEÑA"));
        assert_eq!(emp2.uuid.as_deref(), Some("11111111-2222-3333-4444-555555555555"));

        // 3. UTF-16LE con BOM
        let mut utf16le = vec![0xFF, 0xFE];
        for unit in base_xml.encode_utf16() {
            utf16le.extend_from_slice(&unit.to_le_bytes());
        }
        let mut f3 = NamedTempFile::new().unwrap();
        f3.write_all(&utf16le).unwrap();
        let emp3 = parse_xml_file(f3.path()).unwrap();
        assert_eq!(emp3.nombre.as_deref(), Some("MARÍA PEÑA"));
        assert_eq!(emp3.total, Some(5000.0));
    }
}
