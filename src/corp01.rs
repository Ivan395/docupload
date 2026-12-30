//! Datos puros, validaciones de catálogo y avisos del formato CORP-01
//! «Solicitud de Corrección Patronal» (solo hoja 1).

use std::str::FromStr;

use chrono::{Datelike, NaiveDate};
use rust_decimal::Decimal;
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

/// Comprueba que el primer segmento del folio coincida con el prefijo esperado
/// (delegación + subdelegación a dos dígitos cada una). Si no hay prefijo esperado,
/// exige al menos que sean 4 dígitos antes de la primera diagonal.
pub fn aviso_prefijo_folio(folio: &str, prefijo_folio_esperado: &str) -> Option<String> {
    let folio = folio.trim();
    if folio.is_empty() {
        return None;
    }
    let primer_seg = folio.split('/').next().unwrap_or("").trim();
    let pref = prefijo_folio_esperado.trim();
    let es_4_digitos = primer_seg.len() == 4 && primer_seg.bytes().all(|b| b.is_ascii_digit());
    if !pref.is_empty() {
        if primer_seg != pref {
            return Some(format!(
                "El folio «{folio}» no inicia con el código de delegación y subdelegación esperado («{pref}»)."
            ));
        }
    } else if !es_4_digitos {
        return Some(format!(
            "El folio «{folio}» no inicia con código de delegación y subdelegación a dos dígitos cada uno (4 dígitos antes de la primera diagonal)."
        ));
    }
    None
}

/// Comprueba el año del folio (tercer segmento, p. ej. `0503/CCE/2026/0001s`).
/// Avisa si al tercer segmento parece faltarle una diagonal después del año (`20xx...`),
/// o si existe el año de la solicitud o aceptación y el año del folio difiere (anterior o posterior).
pub fn aviso_anio_folio(folio: &str, anio_solicitud: Option<i32>) -> Option<String> {
    let folio = folio.trim();
    if folio.is_empty() {
        return None;
    }
    let tercer_seg = folio.split('/').nth(2)?.trim();
    if tercer_seg.len() > 4
        && tercer_seg.starts_with("20")
        && tercer_seg.as_bytes()[..4].iter().all(|b| b.is_ascii_digit())
    {
        return Some(format!(
            "Al folio «{folio}» parece faltarle una diagonal después del año."
        ));
    }
    let anio_sol = anio_solicitud?;
    if tercer_seg.len() != 4 || !tercer_seg.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let anio_folio: i32 = tercer_seg.parse().ok()?;
    if anio_folio != anio_sol {
        Some(format!(
            "El folio «{folio}» dice {anio_folio}, pero la solicitud es de {anio_sol}. Confirma el año."
        ))
    } else {
        None
    }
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

/// Compara la prima capturada o guardada contra la del registro patronal (`rp.prima_riesgo`).
/// Devuelve un aviso no bloqueante con ambos valores cuando difieren.
pub fn aviso_prima_difiere(prima_capturada: &str, prima_catalogo: &str) -> Option<String> {
    let cap = prima_capturada.trim().trim_end_matches('%').trim();
    let cat = prima_catalogo.trim().trim_end_matches('%').trim();
    if cap.is_empty() || cat.is_empty() {
        return None;
    }
    let iguales = match (Decimal::from_str(cap), Decimal::from_str(cat)) {
        (Ok(d_cap), Ok(d_cat)) => d_cap == d_cat,
        _ => cap.eq_ignore_ascii_case(cat),
    };
    if iguales {
        None
    } else {
        Some(format!(
            "La prima escrita es {} y la última cédula cargada dice {}; usa la vigente al presentar la solicitud.",
            formatear_prima(cap),
            formatear_prima(cat),
        ))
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

fn formatear_dmy(fecha: NaiveDate) -> String {
    fecha.format("%d/%m/%Y").to_string()
}

/// Avisos no bloqueantes sobre el periodo de la revisión (artículo 179 del Reglamento):
/// - Si el fin del periodo es posterior a la fecha base (solicitud u oficio).
/// - Con obras registradas: si alguna obra no cabe completa en el periodo (máximo 3 y luego
///   «y N obras más»). En ese caso no se avisa por ejercicio.
/// - Sin obras: si el inicio es anterior al ejercicio inmediato anterior (espontánea) o a los
///   dos últimos ejercicios (por invitación).
/// Fechas inválidas (inicio > fin) nunca provocan pánico.
pub fn avisos_periodo(
    periodo: Option<(NaiveDate, NaiveDate)>,
    espontanea: bool,
    fecha_solicitud: Option<NaiveDate>,
    fecha_oficio: Option<NaiveDate>,
    obras: &[(String, Option<NaiveDate>, Option<NaiveDate>)],
) -> Vec<String> {
    let Some((p_ini, p_fin)) = periodo else {
        return Vec::new();
    };
    if p_ini > p_fin {
        return Vec::new();
    }

    let mut out = Vec::new();
    let (fecha_base, etiqueta_base) = if espontanea {
        (fecha_solicitud, "la solicitud")
    } else {
        (fecha_oficio, "la notificación del oficio")
    };

    if let Some(base) = fecha_base {
        if p_fin > base {
            out.push(format!(
                "El periodo termina el {}, después de {etiqueta_base} ({}).",
                formatear_dmy(p_fin),
                formatear_dmy(base),
            ));
        }
    }

    if !obras.is_empty() {
        let mut fuera = Vec::new();
        for (nombre, o_ini, o_fin) in obras {
            let antes = o_ini.is_some_and(|i| i < p_ini);
            let despues = o_fin.is_some_and(|f| f > p_fin);
            if antes || despues {
                let etiqueta = if nombre.trim().is_empty() {
                    "sin número"
                } else {
                    nombre.trim()
                };
                let ini_txt = o_ini.map(formatear_dmy).unwrap_or_else(|| "—".to_string());
                let fin_txt = o_fin.map(formatear_dmy).unwrap_or_else(|| "—".to_string());
                fuera.push(format!(
                    "La obra {etiqueta} ({ini_txt} a {fin_txt}) no cabe completa en el periodo de la revisión."
                ));
            }
        }
        let total = fuera.len();
        out.extend(fuera.into_iter().take(3));
        if total > 3 {
            let restantes = total - 3;
            out.push(if restantes == 1 {
                "y 1 obra más.".to_string()
            } else {
                format!("y {restantes} obras más.")
            });
        }
        return out;
    }

    if let Some(base) = fecha_base {
        let anios_atras = if espontanea { 1 } else { 2 };
        if let Some(limite) = base
            .year()
            .checked_sub(anios_atras)
            .and_then(|y| NaiveDate::from_ymd_opt(y, 1, 1))
        {
            if p_ini < limite {
                if espontanea {
                    out.push(
                        "El periodo empieza antes del ejercicio inmediato anterior; la corrección espontánea cubre ese ejercicio y lo transcurrido (artículo 179)."
                            .to_string(),
                    );
                } else {
                    out.push(
                        "El periodo empieza antes de los dos últimos ejercicios; la corrección por invitación cubre los dos últimos ejercicios y lo transcurrido (artículo 179)."
                            .to_string(),
                    );
                }
            }
        }
    }

    out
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
        self.avisos_con_contexto(entidad_registro, prefijo_folio_esperado, None, None)
    }

    /// Avisos informativos incluyendo año de solicitud/aceptación.
    /// El parámetro `trabajadores_revision` se conserva por compatibilidad de firma, pero no genera aviso:
    /// el contador confirmó que la casilla 14 es solo un estimado y no afecta la revisión.
    pub fn avisos_con_contexto(
        &self,
        entidad_registro: &str,
        prefijo_folio_esperado: &str,
        anio_solicitud: Option<i32>,
        _trabajadores_revision: Option<u32>,
    ) -> Vec<String> {
        let mut out = Vec::new();

        if let Some(aviso) = crate::cedulas::rfc_sat::aviso_rfc(&self.rfc) {
            out.push(aviso);
        }

        let rfc_limpio_len = self
            .rfc
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .count();
        if rfc_limpio_len == 13 && self.curp.trim().is_empty() {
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

        if let Some(aviso) = aviso_prefijo_folio(&self.folio, prefijo_folio_esperado) {
            out.push(aviso);
        }

        if let Some(aviso) = aviso_anio_folio(&self.folio, anio_solicitud) {
            out.push(aviso);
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
            // Dígito verificador calculado a mano anteponiendo ' ' a los primeros 11:
            // 37*13 + 12*12 + 26*11 + 28*10 + 0 + 1*8 + 0 + 1*6 + 0 + 1*4 + 10*3 + 11*2
            // = 1261; 1261 % 11 = 7; dv = 11 - 7 = 4.
            rfc: "CPR010101AB4".into(),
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
            // Persona física (13 caracteres):
            // 26*13 + 14*12 + 16*11 + 21*10 + 8*9 + 0 + 0 + 1*6 + 0 + 1*4 + 10*3 + 11*2
            // = 1026; 1026 % 11 = 3; dv = 11 - 3 = 8.
            rfc: "PEGL800101AB8".into(),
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

    #[test]
    fn avisos_detecta_digito_rfc_anio_folio_y_trabajadores() {
        let d_dv_mal = DatosCorp01 {
            rfc: "CPR010101AB1".into(),
            ..datos_base()
        };
        let av_dv = d_dv_mal.avisos("COAHUILA", "0501");
        assert_eq!(
            av_dv,
            vec!["El RFC «CPR010101AB1» no pasa la comprobación del SAT: revisa que no haya un número en lugar de una letra (5 y S, 0 y O)."]
        );

        let d_anio_ant = DatosCorp01 {
            folio: "0501/CCE/2025/0001s".into(),
            trabajadores: 5,
            ..datos_base()
        };
        let av_ctx = d_anio_ant.avisos_con_contexto("COAHUILA", "0501", Some(2026), Some(8));
        assert_eq!(
            av_ctx,
            vec![
                "El folio «0501/CCE/2025/0001s» dice 2025, pero la solicitud es de 2026. Confirma el año.",
            ]
        );

        // Sin fecha de solicitud o con mismo año no avisa el año del folio.
        assert!(d_anio_ant
            .avisos_con_contexto("COAHUILA", "0501", None, Some(5))
            .is_empty());
        assert!(d_anio_ant
            .avisos_con_contexto("COAHUILA", "0501", Some(2025), Some(5))
            .is_empty());
        // Año del folio posterior al de la solicitud sí avisa.
        assert_eq!(
            d_anio_ant.avisos_con_contexto("COAHUILA", "0501", Some(2024), Some(5)),
            vec![
                "El folio «0501/CCE/2025/0001s» dice 2025, pero la solicitud es de 2024. Confirma el año.",
            ]
        );

        // Sin trabajadores en liquidaciones (None o 0) o casilla 14 vacía (0), no avisa conteo.
        assert!(d_anio_ant
            .avisos_con_contexto("COAHUILA", "0501", None, None)
            .is_empty());
        assert!(d_anio_ant
            .avisos_con_contexto("COAHUILA", "0501", None, Some(0))
            .is_empty());
        let d_trab_cero = DatosCorp01 {
            trabajadores: 0,
            ..datos_base()
        };
        assert!(d_trab_cero
            .avisos_con_contexto("COAHUILA", "0501", None, Some(8))
            .is_empty());

        // Diferencia en el número de trabajadores (estimado) no genera aviso.
        let d_trab_distinto = DatosCorp01 {
            trabajadores: 3,
            ..datos_base()
        };
        assert!(d_trab_distinto
            .avisos_con_contexto("COAHUILA", "0501", None, Some(12))
            .is_empty());
    }

    #[test]
    fn aviso_prima_difiere_compara_valores_e_ignora_formato() {
        assert_eq!(
            aviso_prima_difiere("5.25", "7.58875"),
            Some("La prima escrita es 5.25% y la última cédula cargada dice 7.58875%; usa la vigente al presentar la solicitud.".to_string())
        );
        assert_eq!(
            aviso_prima_difiere(" 5.25 % ", "7.58875%"),
            Some("La prima escrita es 5.25% y la última cédula cargada dice 7.58875%; usa la vigente al presentar la solicitud.".to_string())
        );
        assert_eq!(aviso_prima_difiere("7.58875%", "7.58875"), None);
        assert_eq!(aviso_prima_difiere("2.50000", "2.5"), None);
        assert_eq!(aviso_prima_difiere("2.50 %", "2.5"), None);
        assert_eq!(aviso_prima_difiere("", "7.58875"), None);
        assert_eq!(aviso_prima_difiere("7.58875", ""), None);
        assert_eq!(aviso_prima_difiere(" % ", "7.58875"), None);
        assert_eq!(
            aviso_prima_difiere("abc", "7.58875"),
            Some("La prima escrita es abc% y la última cédula cargada dice 7.58875%; usa la vigente al presentar la solicitud.".to_string())
        );
    }

    #[test]
    fn aviso_anio_folio_detecta_posterior_y_diagonal_faltante() {
        // Año igual: sin aviso.
        assert_eq!(aviso_anio_folio("0503/CCE/2026/0001S", Some(2026)), None);
        // Año posterior: avisa.
        assert_eq!(
            aviso_anio_folio("0503/CCE/2027/0001S", Some(2026)),
            Some("El folio «0503/CCE/2027/0001S» dice 2027, pero la solicitud es de 2026. Confirma el año.".to_string())
        );
        // Diagonal faltante después del año 20xx: avisa incluso sin año de solicitud.
        assert_eq!(
            aviso_anio_folio("0503/CCE/20260999S", None),
            Some("Al folio «0503/CCE/20260999S» parece faltarle una diagonal después del año.".to_string())
        );
        assert_eq!(
            aviso_anio_folio("0503/CCE/20260999S", Some(2026)),
            Some("Al folio «0503/CCE/20260999S» parece faltarle una diagonal después del año.".to_string())
        );
    }

    fn fecha(a: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(a, m, d).unwrap()
    }

    #[test]
    fn avisos_periodo_sin_periodo_sin_fecha_base_e_invertido() {
        let f = fecha(2026, 6, 15);
        assert!(avisos_periodo(None, true, Some(f), None, &[]).is_empty());
        assert!(avisos_periodo(Some((fecha(2020, 1, 1), fecha(2026, 12, 31))), true, None, Some(f), &[]).is_empty());
        assert!(avisos_periodo(Some((fecha(2020, 1, 1), fecha(2026, 12, 31))), false, Some(f), None, &[]).is_empty());
        // Periodo inválido (inicio > fin): no entra en pánico ni avisa de más.
        assert!(avisos_periodo(Some((fecha(2026, 12, 31), fecha(2025, 1, 1))), true, Some(f), None, &[]).is_empty());
    }

    #[test]
    fn avisos_periodo_fin_posterior_a_fecha_base() {
        let per = Some((fecha(2026, 1, 1), fecha(2026, 6, 16)));
        assert_eq!(
            avisos_periodo(per, true, Some(fecha(2026, 6, 15)), None, &[]),
            vec!["El periodo termina el 16/06/2026, después de la solicitud (15/06/2026)."]
        );
        assert_eq!(
            avisos_periodo(per, false, None, Some(fecha(2026, 6, 15)), &[]),
            vec!["El periodo termina el 16/06/2026, después de la notificación del oficio (15/06/2026)."]
        );
        // Límite exacto: fin == fecha base no avisa.
        assert!(avisos_periodo(per, true, Some(fecha(2026, 6, 16)), None, &[]).is_empty());
        assert!(avisos_periodo(per, false, None, Some(fecha(2026, 6, 16)), &[]).is_empty());
    }

    #[test]
    fn avisos_periodo_limites_ejercicio_art_179() {
        let base = fecha(2026, 6, 15);
        // Espontánea: límite 01/01/2025.
        assert!(avisos_periodo(
            Some((fecha(2025, 1, 1), fecha(2026, 3, 31))),
            true,
            Some(base),
            None,
            &[],
        )
        .is_empty());
        let av_esp = avisos_periodo(
            Some((fecha(2024, 12, 31), fecha(2026, 3, 31))),
            true,
            Some(base),
            None,
            &[],
        );
        assert_eq!(
            av_esp,
            vec!["El periodo empieza antes del ejercicio inmediato anterior; la corrección espontánea cubre ese ejercicio y lo transcurrido (artículo 179)."]
        );

        // Por invitación: límite 01/01/2024.
        assert!(avisos_periodo(
            Some((fecha(2024, 1, 1), fecha(2026, 3, 31))),
            false,
            None,
            Some(base),
            &[],
        )
        .is_empty());
        let av_inv = avisos_periodo(
            Some((fecha(2023, 12, 31), fecha(2026, 3, 31))),
            false,
            None,
            Some(base),
            &[],
        );
        assert_eq!(
            av_inv,
            vec!["El periodo empieza antes de los dos últimos ejercicios; la corrección por invitación cubre los dos últimos ejercicios y lo transcurrido (artículo 179)."]
        );

        // Ambos avisos juntos: empieza antes y termina después de la solicitud.
        let av_ambos = avisos_periodo(
            Some((fecha(2024, 12, 31), fecha(2026, 7, 1))),
            true,
            Some(base),
            None,
            &[],
        );
        assert_eq!(av_ambos.len(), 2);
    }

    #[test]
    fn avisos_periodo_con_obras_no_avisa_ejercicio_y_limita_a_tres() {
        // Periodo desde 2020 normalmente avisaría por art. 179, pero con obras no.
        let per = Some((fecha(2020, 1, 1), fecha(2025, 12, 31)));
        let base = fecha(2026, 6, 15);
        let obras_ok = vec![(
            "OBRA-DEMO-01".to_string(),
            Some(fecha(2020, 1, 1)),
            Some(fecha(2025, 12, 31)),
        )];
        assert!(avisos_periodo(per, true, Some(base), None, &obras_ok).is_empty());

        // Obra con fechas invertidas no entra en pánico.
        let obra_inv = vec![(
            "OBRA-INV".to_string(),
            Some(fecha(2025, 6, 1)),
            Some(fecha(2024, 1, 1)),
        )];
        assert!(avisos_periodo(per, true, Some(base), None, &obra_inv).is_empty());

        // 5 obras fuera (antes del inicio, después del fin, o sin una fecha).
        let obras_fuera = vec![
            ("OBRA-1".to_string(), Some(fecha(2019, 12, 31)), Some(fecha(2025, 6, 1))),
            ("OBRA-2".to_string(), Some(fecha(2021, 1, 1)), Some(fecha(2026, 1, 1))),
            ("OBRA-3".to_string(), Some(fecha(2018, 5, 1)), None),
            ("OBRA-4".to_string(), Some(fecha(2019, 1, 1)), Some(fecha(2026, 2, 1))),
            (" ".to_string(), None, Some(fecha(2026, 3, 1))),
        ];
        let av = avisos_periodo(per, true, Some(base), None, &obras_fuera);
        assert_eq!(
            av,
            vec![
                "La obra OBRA-1 (31/12/2019 a 01/06/2025) no cabe completa en el periodo de la revisión.",
                "La obra OBRA-2 (01/01/2021 a 01/01/2026) no cabe completa en el periodo de la revisión.",
                "La obra OBRA-3 (01/05/2018 a —) no cabe completa en el periodo de la revisión.",
                "y 2 obras más.",
            ]
        );

        // Con 4 obras fuera: singular «y 1 obra más.».
        let av_4 = avisos_periodo(per, true, Some(base), None, &obras_fuera[..4]);
        assert_eq!(av_4.len(), 4);
        assert_eq!(av_4[3], "y 1 obra más.");
    }
}
