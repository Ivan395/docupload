//! Datos puros, validaciones de catálogo y avisos del formato CORP-01
//! «Solicitud de Corrección Patronal» (solo hoja 1).

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::corp02::Domicilio;

/// Datos necesarios para llenar la hoja 1 del formato oficial CORP-01.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatosCorp01 {
    pub subdelegacion: String,
    pub razon_social: String,
    /// Normalmente vacío al iniciar el trámite: lo asigna el IMSS al recibir la solicitud.
    pub folio: String,
    /// Registro patronal (10 caracteres más dígito verificador).
    pub registro: String,
    pub curp: String,
    pub rfc: String,
    pub fiscal: Domicilio,
    pub telefono: String,
    pub correo: String,
    pub subdelegacion_fiscal: String,
    pub espontanea: bool,
    /// Solo aplica cuando la corrección es por invitación.
    pub fecha_oficio: Option<NaiveDate>,
    pub periodo_inicio: Option<NaiveDate>,
    pub periodo_fin: Option<NaiveDate>,
    pub trabajadores: u32,
    pub centro: Domicilio,
    pub actividad: String,
    pub clase: String,
    pub fraccion: String,
    pub prima: String,
    pub representante: String,
    pub lugar: String,
    pub fecha: Option<NaiveDate>,
}

/// Normaliza un texto geográfico para comparaciones tolerantes a acentos, espacios y mayúsculas.
fn clave_normalizada(texto: &str) -> String {
    unidecode::unidecode(texto)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_uppercase()
}

/// Arma el prefijo esperado de 4 dígitos (delegación + subdelegación, 2 dígitos cada una).
/// Devuelve cadena vacía si falta alguno o no es numérico de hasta 2 dígitos.
pub fn prefijo_folio(codigo_delegacion: &str, codigo_subdelegacion: &str) -> String {
    let del: String = codigo_delegacion
        .trim()
        .chars()
        .filter(|c| c.is_ascii_digit())
        .collect();
    let sub: String = codigo_subdelegacion
        .trim()
        .chars()
        .filter(|c| c.is_ascii_digit())
        .collect();
    if del.is_empty() || sub.is_empty() || del.len() > 2 || sub.len() > 2 {
        return String::new();
    }
    format!("{del:0>2}{sub:0>2}")
}

/// Asegura que la prima termine con «%» si tiene valor.
pub fn formatear_prima(prima: &str) -> String {
    let t = prima.trim();
    if t.is_empty() {
        String::new()
    } else if t.ends_with('%') {
        t.to_string()
    } else {
        format!("{t}%")
    }
}

/// Convierte la prima numérica del catálogo a texto sin ceros sobrantes (vacío si es 0 o menor).
pub fn prima_desde_catalogo(prima: f64) -> String {
    if !prima.is_finite() || prima <= 0.0 {
        return String::new();
    }
    let mut txt = format!("{prima:.5}");
    while txt.contains('.') && txt.ends_with('0') {
        txt.pop();
    }
    if txt.ends_with('.') {
        txt.pop();
    }
    txt
}

impl DatosCorp01 {
    /// Datos obligatorios que vienen de catálogos o de la revisión (no se editan aquí) y están vacíos.
    /// El folio NO es obligatorio en la CORP-01.
    pub fn faltantes_catalogo(&self) -> Vec<&'static str> {
        let mut falta: Vec<&'static str> = [
            (&self.razon_social, "razón social"),
            (&self.rfc, "RFC"),
            (&self.representante, "representante legal"),
            (&self.registro, "registro patronal"),
            (&self.subdelegacion, "subdelegación"),
        ]
        .into_iter()
        .filter(|(valor, _)| valor.trim().is_empty())
        .map(|(_, etiqueta)| etiqueta)
        .collect();
        if self.periodo_inicio.is_none() || self.periodo_fin.is_none() {
            falta.push("periodo de la revisión");
        }
        falta
    }

    /// Avisos informativos (no bloquean la generación del PDF).
    pub fn avisos(&self, entidad_registro: &str, prefijo_folio_esperado: &str) -> Vec<String> {
        let mut out = Vec::new();

        let rfc = self.rfc.trim();
        let rfc_len = rfc.chars().count();
        if !rfc.is_empty() && rfc_len != 12 && rfc_len != 13 {
            out.push(format!(
                "El RFC «{rfc}» tiene {rfc_len} caracteres; debe tener 12 (persona moral) o 13 (persona física)."
            ));
        }

        if rfc_len == 13 && self.curp.trim().is_empty() {
            out.push(
                "El RFC corresponde a persona física (13 caracteres) y la CURP está vacía."
                    .to_string(),
            );
        }

        let ent_fiscal = clave_normalizada(&self.fiscal.entidad);
        let ent_reg = clave_normalizada(entidad_registro);
        let sub_fiscal = clave_normalizada(&self.subdelegacion_fiscal);
        let sub_reg = clave_normalizada(&self.subdelegacion);
        if !ent_fiscal.is_empty()
            && !ent_reg.is_empty()
            && ent_fiscal != ent_reg
            && !sub_fiscal.is_empty()
            && !sub_reg.is_empty()
            && sub_fiscal == sub_reg
        {
            out.push(format!(
                "Confirma la casilla 10 (Subdelegación del domicilio fiscal): la entidad del domicilio fiscal ({}) es distinta de la del registro patronal ({}), pero quedó igual que la subdelegación del registro ({}).",
                self.fiscal.entidad.trim(),
                entidad_registro.trim(),
                self.subdelegacion.trim(),
            ));
        }

        let folio = self.folio.trim();
        if !folio.is_empty() {
            let primer_seg = folio.split('/').next().unwrap_or("").trim();
            let pref = prefijo_folio_esperado.trim();
            let es_4_digitos = primer_seg.len() == 4 && primer_seg.bytes().all(|b| b.is_ascii_digit());
            if !pref.is_empty() {
                if primer_seg != pref {
                    out.push(format!(
                        "El folio «{folio}» no inicia con el código de delegación y subdelegación esperado («{pref}»)."
                    ));
                }
            } else if !es_4_digitos {
                out.push(format!(
                    "El folio «{folio}» no inicia con código de delegación y subdelegación a dos dígitos cada uno (4 dígitos antes de la primera diagonal)."
                ));
            }
        }

        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn datos_base() -> DatosCorp01 {
        DatosCorp01 {
            subdelegacion: "SALTILLO".into(),
            razon_social: "CONSTRUCTORA DE PRUEBA SA DE CV".into(),
            folio: String::new(),
            registro: "A0000000101".into(),
            curp: String::new(),
            rfc: "CPR010101AB1".into(),
            fiscal: Domicilio {
                entidad: "COAHUILA".into(),
                ..Default::default()
            },
            subdelegacion_fiscal: "SALTILLO".into(),
            periodo_inicio: NaiveDate::from_ymd_opt(2025, 1, 1),
            periodo_fin: NaiveDate::from_ymd_opt(2025, 3, 31),
            representante: "REPRESENTANTE DE PRUEBA".into(),
            ..Default::default()
        }
    }

    #[test]
    fn faltantes_catalogo_no_exige_folio() {
        assert_eq!(DatosCorp01::default().faltantes_catalogo().len(), 6);
        let d = datos_base();
        assert!(d.faltantes_catalogo().is_empty());
        assert_eq!(
            DatosCorp01 {
                periodo_fin: None,
                ..d
            }
            .faltantes_catalogo(),
            vec!["periodo de la revisión"]
        );
    }

    #[test]
    fn avisos_detecta_rfc_curp_casilla10_y_folio() {
        let d_ok = datos_base();
        assert!(d_ok.avisos("COAHUILA", "0501").is_empty());

        let d_rfc = DatosCorp01 {
            rfc: "ABC123".into(),
            ..datos_base()
        };
        assert_eq!(d_rfc.avisos("COAHUILA", "0501").len(), 1);
        assert!(d_rfc.avisos("COAHUILA", "0501")[0].contains("12"));

        let d_fisica = DatosCorp01 {
            rfc: "PEGL800101AB1".into(),
            curp: " ".into(),
            ..datos_base()
        };
        let av_fisica = d_fisica.avisos("COAHUILA", "0501");
        assert!(av_fisica.iter().any(|a| a.contains("CURP")));

        let d_casilla10 = DatosCorp01 {
            fiscal: Domicilio {
                entidad: "NUEVO LEÓN".into(),
                ..Default::default()
            },
            subdelegacion_fiscal: "Saltillo".into(),
            ..datos_base()
        };
        let av_c10 = d_casilla10.avisos("COAHUILA", "0501");
        assert!(av_c10.iter().any(|a| a.contains("casilla 10")));

        // Con entidad igual (ignorando acentos) no avisa casilla 10.
        let d_misma_ent = DatosCorp01 {
            fiscal: Domicilio {
                entidad: "NUEVO LEON".into(),
                ..Default::default()
            },
            ..datos_base()
        };
        assert!(d_misma_ent.avisos("Nuevo León", "0501").is_empty());

        // Folio con primer segmento distinto del prefijo esperado.
        let d_folio_mal = DatosCorp01 {
            folio: "0999/CCE/2026/0001".into(),
            ..datos_base()
        };
        assert!(d_folio_mal
            .avisos("COAHUILA", "0501")
            .iter()
            .any(|a| a.contains("0501")));

        // Sin prefijo conocido, exige 4 dígitos antes de la diagonal.
        let d_folio_sin_cod = DatosCorp01 {
            folio: "ABC/CCE/2026/0001".into(),
            ..datos_base()
        };
        assert!(d_folio_sin_cod
            .avisos("COAHUILA", "")
            .iter()
            .any(|a| a.contains("dos dígitos")));

        let d_folio_ok = DatosCorp01 {
            folio: "0501/CCE/2026/0001".into(),
            ..datos_base()
        };
        assert!(d_folio_ok.avisos("COAHUILA", "0501").is_empty());
        assert!(d_folio_ok.avisos("COAHUILA", "").is_empty());
    }

    #[test]
    fn utilidades_prefijo_y_prima() {
        assert_eq!(prefijo_folio("5", "1"), "0501");
        assert_eq!(prefijo_folio("19", "03"), "1903");
        assert_eq!(prefijo_folio("", "03"), "");
        assert_eq!(prefijo_folio("123", "01"), "");
        assert_eq!(formatear_prima("7.58875"), "7.58875%");
        assert_eq!(formatear_prima("7.58875%"), "7.58875%");
        assert_eq!(formatear_prima("  "), "");
        assert_eq!(prima_desde_catalogo(7.58875), "7.58875");
        assert_eq!(prima_desde_catalogo(2.5), "2.5");
        assert_eq!(prima_desde_catalogo(0.0), "");
    }
}
