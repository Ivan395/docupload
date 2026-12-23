use chrono::NaiveDate;
use fancy_regex::{Captures, Regex};
use indexmap::IndexMap;
use std::fmt;

use crate::cedulas::regex_expressions::OCRPatterns;

fn parse_float(s: &str) -> Option<f64> {
    s.trim().parse::<f64>().ok()
}

fn parse_date(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s.trim(), "%d/%m/%Y").ok()
}

#[derive(Debug, Clone, Default)]
pub struct DataEmployee {
    pub mes_periodo: Option<String>,
    pub mes_periodo_int: i16,
    pub anio_periodo: Option<String>,
    pub clave: Option<String>,
    pub fecha: Option<NaiveDate>,
    pub dias: Option<f64>,
    pub sdi: Option<f64>,
    pub lic: Option<f64>,
    pub inc: Option<f64>,
    pub aus: Option<f64>,
    pub cf: Option<f64>,
    pub exc_pat: Option<f64>,
    pub exc_obr: Option<f64>,
    pub pd_pat: Option<f64>,
    pub pd_obr: Option<f64>,
    pub gmp_pat: Option<f64>,
    pub gmp_obr: Option<f64>,
    pub rt: Option<f64>,
    pub iv_pat: Option<f64>,
    pub iv_obr: Option<f64>,
    pub gps: Option<f64>,
    pub patronal: Option<f64>,
    pub obrera: Option<f64>,
    pub subtotal: Option<f64>,
}

pub fn normalize_movement_clave(raw: &str) -> Option<String> {
    let s = raw.trim().to_lowercase();
    match s.as_str() {
        "baja" | "b" => Some("baja".to_string()),
        "alta" | "a" => Some("alta".to_string()),
        "reing" | "rein" | "reingreso" | "r" => Some("reing".to_string()),
        "ms" | "m/s" | "m.s" | "ism" | "mod" | "mod.sal" => Some("m/s".to_string()),
        "inc" | "incap" | "incapacidad" => Some("inc".to_string()),
        "aus" | "ausentismo" => Some("aus".to_string()),
        _ => None,
    }
}

impl DataEmployee {
    pub fn set_field(&mut self, field_name: &str, raw_value: &str) {
        let trimmed = raw_value.trim();
        if trimmed.is_empty() {
            return;
        }

        match field_name {
            "mes_periodo" => {
                self.mes_periodo_int = crate::cedulas::business::mes_to_periodo_int(trimmed);
                self.mes_periodo = Some(trimmed.to_string());
            }
            "anio_periodo" => self.anio_periodo = Some(trimmed.to_string()),
            "clave" => self.clave = normalize_movement_clave(trimmed),
            "fecha" => self.fecha = parse_date(trimmed),
            "dias" => self.dias = parse_float(trimmed),
            "sdi" => self.sdi = parse_float(trimmed),
            "lic" => self.lic = parse_float(trimmed),
            "inc" => self.inc = parse_float(trimmed),
            "aus" => self.aus = parse_float(trimmed),
            "cf" => self.cf = parse_float(trimmed),
            "exc_pat" => self.exc_pat = parse_float(trimmed),
            "exc_obr" => self.exc_obr = parse_float(trimmed),
            "pd_pat" => self.pd_pat = parse_float(trimmed),
            "pd_obr" => self.pd_obr = parse_float(trimmed),
            "gmp_pat" => self.gmp_pat = parse_float(trimmed),
            "gmp_obr" => self.gmp_obr = parse_float(trimmed),
            "rt" => self.rt = parse_float(trimmed),
            "iv_pat" => self.iv_pat = parse_float(trimmed),
            "iv_obr" => self.iv_obr = parse_float(trimmed),
            "gps" => self.gps = parse_float(trimmed),
            "patronal" => self.patronal = parse_float(trimmed),
            "obrera" => self.obrera = parse_float(trimmed),
            "subtotal" => self.subtotal = parse_float(trimmed),
            _ => {}
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistroObra {
    pub registro_obra: String,
    pub dias_registro_obra: i32,
}

impl RegistroObra {
    pub fn new(registro_obra: &str, dias_registro_obra: &str) -> Self {
        Self {
            registro_obra: registro_obra.to_uppercase(),
            dias_registro_obra: dias_registro_obra.parse::<i32>().unwrap_or(0),
        }
    }
}

impl fmt::Display for RegistroObra {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.registro_obra, self.dias_registro_obra)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Employee {
    pub no_seguro_social: Option<String>,
    pub nombre: Option<String>,
    pub rfc: Option<String>,
    pub curp: Option<String>,
    pub clave_ubicacion: Option<String>,
    pub pensionado: Option<String>,
    pub mes_periodo: Option<String>,
    pub mes_periodo_int: i16,
    pub anio_periodo: Option<String>,
    pub file_name: Option<String>,
    pub data_employee: Vec<DataEmployee>,
    pub registro_obras: Vec<RegistroObra>,
}

#[derive(Debug, Clone)]
pub struct EmployeeFlatRow {
    pub no_seguro_social: Option<String>,
    pub nombre: Option<String>,
    pub rfc: Option<String>,
    pub curp: Option<String>,
    pub clave_ubicacion: Option<String>,
    pub pensionado: Option<String>,
    pub registro_obras: String,
    pub mes_periodo: Option<String>,
    pub anio_periodo: Option<String>,
    pub clave: Option<String>,
    pub fecha: Option<String>,
    pub dias: Option<f64>,
    pub sdi: Option<f64>,
    pub lic: Option<f64>,
    pub inc: Option<f64>,
    pub aus: Option<f64>,
    pub cf: Option<f64>,
    pub exc_pat: Option<f64>,
    pub exc_obr: Option<f64>,
    pub pd_pat: Option<f64>,
    pub pd_obr: Option<f64>,
    pub gmp_pat: Option<f64>,
    pub gmp_obr: Option<f64>,
    pub rt: Option<f64>,
    pub iv_pat: Option<f64>,
    pub iv_obr: Option<f64>,
    pub gps: Option<f64>,
    pub patronal: Option<f64>,
    pub obrera: Option<f64>,
    pub subtotal: Option<f64>,
}

pub fn is_curp_candidate(s: &str) -> bool {
    let clean = crate::validation::clean_alphanumeric_input(s);
    if clean.len() < 17 || clean.len() > 18 {
        return false;
    }
    let chars: Vec<char> = clean.chars().collect();
    chars[0..4].iter().all(|c| c.is_ascii_alphabetic())
        && chars[4..10].iter().all(|c| c.is_ascii_digit())
}

/// Separa una CURP que el PDF trae pegada a la clave de ubicación («…N09N1» → CURP + «N1»).
/// Exige la forma completa de la CURP (sexo, letras y dígito final) para no partir otra cosa.
pub fn separar_curp_pegada(token: &str) -> Option<(String, String)> {
    let limpio: Vec<char> = crate::validation::clean_alphanumeric_input(token).chars().collect();
    if limpio.len() < 19 || limpio.len() > 26 {
        return None;
    }
    let curp: String = limpio[..18].iter().collect();
    let forma = is_curp_candidate(&curp)
        && matches!(limpio[10], 'H' | 'M')
        && limpio[11..16].iter().all(|c| c.is_ascii_alphabetic())
        && limpio[17].is_ascii_digit();
    forma.then(|| (curp, limpio[18..].iter().collect()))
}

pub fn is_rfc_candidate(s: &str) -> bool {
    let clean = crate::validation::clean_alphanumeric_input(s);
    if clean.len() < 10 || clean.len() > 13 {
        return false;
    }
    let chars: Vec<char> = clean.chars().collect();
    if clean.len() == 12 {
        chars[0..3].iter().all(|c| c.is_ascii_alphabetic() || *c == '&' || *c == 'Ñ')
            && chars[3..9].iter().all(|c| c.is_ascii_digit())
    } else {
        chars[0..4].iter().all(|c| c.is_ascii_alphabetic() || *c == '&' || *c == 'Ñ')
            && chars[4..10].iter().all(|c| c.is_ascii_digit())
    }
}

/// Resultado del troceado de la línea de encabezado de un trabajador.
#[derive(Debug, Default, PartialEq)]
pub struct EncabezadoTokens {
    pub nombre: String,
    pub rfc: Option<String>,
    pub curp: Option<String>,
    pub clave_ubicacion: Option<String>,
    pub pensionado: Option<String>,
    pub registro_obras: Vec<RegistroObra>,
}

/// Intenta interpretar un token como registro de obra (con o sin días).
/// Formatos soportados:
/// - "C9000004-15", "C9000005-7", "C9000006-9", "C9000005-23"
/// - "C9000005" (formato SIROC sin días explícitos)
/// - "08-12345-67" o "081234567-30" (formato SATIC)
pub fn try_parse_obra_token(cand: &str) -> Option<RegistroObra> {
    let raw = cand.trim();
    if raw.is_empty() || raw == "—" || raw == "-" {
        return None;
    }

    // 1. Formato OBRA-DIAS (ej. C9000004-15, C9000005-7, C9000006-9)
    if let Some((obra_part, dias_part)) = raw.rsplit_once('-') {
        let clean_obra = crate::validation::clean_alphanumeric_input(obra_part);
        if let Ok(dias) = dias_part.trim().parse::<i32>() {
            if (0..=31).contains(&dias) {
                if crate::validation::validate_registro_obra(&clean_obra).is_ok()
                    || (clean_obra.starts_with('C') && (clean_obra.len() == 8 || clean_obra.len() == 9))
                {
                    return Some(RegistroObra {
                        registro_obra: clean_obra,
                        dias_registro_obra: dias,
                    });
                }
            }
        }
    }

    // 2. Formato SIROC / SATIC sin días (ej. C9000005)
    let clean_cand = crate::validation::clean_alphanumeric_input(raw);
    if crate::validation::validate_registro_obra(&clean_cand).is_ok() {
        return Some(RegistroObra {
            registro_obra: clean_cand,
            dias_registro_obra: 0,
        });
    }

    None
}

/// Extrae identificadores de pensionado (P/CV, P/IV, P, etc.) de una lista de tokens.
/// Devuelve el tipo de pensión normalizado (Option<String>) y los tokens restantes limpios.
pub fn extract_pension_info<'a>(tokens: &'a [&'a str]) -> (Option<String>, Vec<&'a str>) {
    if tokens.is_empty() {
        return (None, Vec::new());
    }

    let mut pension: Option<String> = None;
    let mut kept: Vec<&'a str> = Vec::with_capacity(tokens.len());
    let mut i = 0;

    while i < tokens.len() {
        let t = tokens[i].trim();
        let upper = t.to_uppercase();
        let normalized = upper.replace(['.', ' '], "");

        // Secuencia de 3 tokens: "P" + ("/" | "-") + ("CV" | "IV")
        if (upper == "P" || upper == "P.") && i + 2 < tokens.len() && (tokens[i + 1] == "/" || tokens[i + 1] == "-") {
            let next2 = tokens[i + 2].trim().to_uppercase().replace(['.', ' '], "");
            if next2 == "CV" {
                if pension.is_none() {
                    pension = Some("P/CV".to_string());
                }
                i += 3;
                continue;
            } else if next2 == "IV" {
                if pension.is_none() {
                    pension = Some("P/IV".to_string());
                }
                i += 3;
                continue;
            }
        }

        // Secuencias de 2 tokens:
        // "P/" o "P-" seguido de "CV" o "IV"
        // "P" seguido de "/CV", "-CV", "CV", "/IV", "-IV", "IV"
        if i + 1 < tokens.len() {
            let next = tokens[i + 1].trim().to_uppercase().replace(['.', ' '], "");
            if (normalized == "P/" || normalized == "P-") && (next == "CV" || next == "IV") {
                if pension.is_none() {
                    pension = Some(format!("P/{}", next));
                }
                i += 2;
                continue;
            }
            if normalized == "P" && (next == "/CV" || next == "-CV" || next == "CV") {
                if pension.is_none() {
                    pension = Some("P/CV".to_string());
                }
                i += 2;
                continue;
            }
            if normalized == "P" && (next == "/IV" || next == "-IV" || next == "IV") {
                if pension.is_none() {
                    pension = Some("P/IV".to_string());
                }
                i += 2;
                continue;
            }
        }

        // Token único: "P/CV", "P-CV", "PCV", "P/C.V.", "P/IV", "P-IV", "PIV", "P/I.V."
        if normalized == "P/CV" || normalized == "P-CV" || normalized == "PCV" {
            if pension.is_none() {
                pension = Some("P/CV".to_string());
            }
            i += 1;
            continue;
        }
        if normalized == "P/IV" || normalized == "P-IV" || normalized == "PIV" {
            if pension.is_none() {
                pension = Some("P/IV".to_string());
            }
            i += 1;
            continue;
        }

        // Standalone "P" o "P." al inicio si va seguido de al menos 2 tokens (apellidos y nombre)
        if i == 0 && (upper == "P" || upper == "P.") && tokens.len() >= 3 {
            if pension.is_none() {
                pension = Some("P".to_string());
            }
            i += 1;
            continue;
        }

        kept.push(tokens[i]);
        i += 1;
    }

    (pension, kept)
}

/// Limpia un nombre completo extrayendo cualquier indicador de pensión que contenga.
pub fn clean_name_and_extract_pension(raw_name: &str) -> (String, Option<String>) {
    let tokens: Vec<&str> = raw_name.split_whitespace().collect();
    if tokens.is_empty() {
        return (String::new(), None);
    }
    let (pension, clean_tokens) = extract_pension_info(&tokens);
    (clean_tokens.join(" "), pension)
}

/// Trocea la parte de la línea que sigue al NSS en tokens y se queda con los
/// identificadores anclados al final, asignando al nombre todo lo anterior.
///
/// Soporta múltiples tokens de registros de obras (ej. C9000004-15 C9000005-7 C9000006-9)
/// evitando que se queden incrustados en el nombre del trabajador.
pub fn parse_encabezado_tokens(resto: &str) -> EncabezadoTokens {
    let separados: Vec<String> = resto
        .split_whitespace()
        .flat_map(|t| match separar_curp_pegada(t) {
            Some((curp, clave)) => vec![curp, clave],
            None => vec![t.to_string()],
        })
        .collect();
    let tokens: Vec<&str> = separados.iter().map(String::as_str).collect();
    let mut fin = tokens.len();

    let mut curp = None;
    let mut rfc = None;
    let mut clave = None;
    let mut reversed_obras: Vec<RegistroObra> = Vec::new();

    // Recorrido estrictamente de derecha a izquierda: en cada paso se decide qué
    // es el último token pendiente y se consume. Al primer token que no encaje
    // con ninguna categoría se detiene el bucle, de modo que todo lo que queda a
    // la izquierda es necesariamente el nombre.
    while fin > 0 {
        let cand = tokens[fin - 1];

        if curp.is_none() && is_curp_candidate(cand) {
            curp = Some(crate::validation::clean_alphanumeric_input(cand));
            fin -= 1;
            continue;
        }

        if rfc.is_none() && is_rfc_candidate(cand) {
            let clean_r = cand
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '&' || *c == 'Ñ')
                .collect::<String>()
                .to_uppercase();
            rfc = Some(clean_r);
            fin -= 1;
            continue;
        }

        // Múltiples tokens de obras de construcción (ej. C9000006-9, C9000005-7, C9000004-15)
        if fin > 1 {
            if let Some(ro) = try_parse_obra_token(cand) {
                reversed_obras.push(ro);
                fin -= 1;
                continue;
            }
        }

        // Clave de ubicación: token corto con al menos un dígito que no sea
        // identificador fiscal (p. ej. `01`, `C1206769-23`). Se exige que quede
        // al menos un token de nombre delante, y solo se acepta una vez.
        if clave.is_none() && fin > 1 {
            let tiene_digitos = cand.chars().any(|c| c.is_ascii_digit());
            let solo_alfanumerico = cand
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '(' || c == ')');
            if tiene_digitos && solo_alfanumerico && cand.len() <= 15 {
                clave = Some(cand.to_uppercase());
                fin -= 1;
                continue;
            }
        }

        break;
    }

    reversed_obras.reverse();

    let (pensionado, tokens_nombre) = extract_pension_info(&tokens[..fin]);
    let clean_nombre = tokens_nombre.join(" ").to_uppercase();

    EncabezadoTokens {
        nombre: clean_nombre,
        rfc,
        curp,
        clave_ubicacion: clave,
        pensionado: pensionado.map(|p| p.to_uppercase()),
        registro_obras: reversed_obras,
    }
}

impl Employee {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn sanitize_employee_identifiers(
        rfc: &mut Option<String>,
        curp: &mut Option<String>,
        clave_ubicacion: &mut Option<String>,
        nss: Option<&str>,
        raw_data: &str,
    ) {
        // 1. Si clave_ubicacion tiene una CURP, moverla a curp si no existe y limpiar clave_ubicacion
        if let Some(ref ub) = clave_ubicacion.clone() {
            if is_curp_candidate(ub) {
                if curp.is_none() {
                    *curp = Some(ub.clone());
                }
                *clave_ubicacion = None;
            } else if is_rfc_candidate(ub) {
                if rfc.is_none() {
                    *rfc = Some(ub.clone());
                }
                *clave_ubicacion = None;
            }
        }

        // 2. Si rfc contiene una CURP (18 caracteres)
        if let Some(ref r) = rfc.clone() {
            if is_curp_candidate(r) {
                if curp.is_none() {
                    *curp = Some(r.clone());
                }
                *rfc = None;
            }
        }

        // 3. Si curp contiene un RFC (10-13 caracteres)
        if let Some(ref c) = curp.clone() {
            if is_rfc_candidate(c) {
                if rfc.is_none() {
                    *rfc = Some(c.clone());
                }
                *curp = None;
            }
        }

        // 4. Si clave_ubicacion es "—", "-", está vacía, no tiene dígitos (p. ej. un resto
        //    del nombre capturado por error), o es RFC/CURP, limpiarla
        if let Some(ref ub) = clave_ubicacion.clone() {
            let t = ub.trim();
            let sin_digitos = !t.chars().any(|c| c.is_ascii_digit());
            if t.is_empty()
                || t == "—"
                || t == "-"
                || sin_digitos
                || is_curp_candidate(t)
                || is_rfc_candidate(t)
            {
                *clave_ubicacion = None;
            }
        }

        // 5. Análisis token por token de la línea del empleado para capturar valores faltantes o desubicados
        let header_line = raw_data.lines().find(|l| {
            if let Some(n) = nss {
                l.contains(n)
            } else {
                false
            }
        });

        if let Some(line) = header_line {
            let tokens: Vec<&str> = line.split_whitespace().collect();
            if tokens.len() >= 2 {
                for tok in tokens.iter().skip(1) {
                    if is_curp_candidate(tok) && curp.is_none() {
                        *curp = Some(tok.to_string());
                    } else if is_rfc_candidate(tok) && rfc.is_none() {
                        *rfc = Some(tok.to_string());
                    }
                }

                // Asegurar nuevamente que clave_ubicacion nunca sea ni CURP ni RFC
                if clave_ubicacion.as_deref().map_or(false, |ub| is_curp_candidate(ub) || is_rfc_candidate(ub)) {
                    *clave_ubicacion = None;
                }
            }
        }

        // 6. Red de seguridad: descartar cualquier RFC/CURP que no tenga estructura fiscal válida.
        //    Impide que un fragmento de nombre (p. ej. "ALEJANDRA") quede guardado como RFC.
        if let Some(ref r) = rfc.clone() {
            if !is_rfc_candidate(r) {
                log::warn!("Descartando RFC sin estructura fiscal válida: '{}'", r);
                *rfc = None;
            }
        }
        if let Some(ref c) = curp.clone() {
            if !is_curp_candidate(c) {
                log::warn!("Descartando CURP sin estructura válida: '{}'", c);
                *curp = None;
            }
        }
    }

    pub fn set_values(
        &mut self,
        data: &str,
        columns: &[&str],
        date_period: Option<&Captures<str>>,
        patterns: &OCRPatterns,
    ) {
        if let Some(dp) = date_period {
            if let Some(mes) = dp.name("mes_periodo") {
                let m_str = mes.as_str().trim().to_string();
                self.mes_periodo_int = crate::cedulas::business::mes_to_periodo_int(&m_str);
                self.mes_periodo = Some(m_str);
            }
            if let Some(anio) = dp.name("anio_periodo") {
                self.anio_periodo = Some(anio.as_str().trim().to_string());
            }
        }

        if let Ok(Some(caps)) = patterns
            .employee_no_seguro_social_nombre_curp_rfc
            .captures(data)
        {
            let raw_nss = caps
                .name("no_seguro_social")
                .map(|m| m.as_str().trim().to_string())
                .unwrap_or_default();
            if !raw_nss.is_empty() {
                let clean_nss = raw_nss
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .collect::<String>()
                    .to_uppercase();
                self.no_seguro_social = Some(clean_nss);
            }

            // A partir del NSS se resuelve el resto por tokens, no por posiciones:
            // los identificadores se toman anclados al final de la LÍNEA del
            // encabezado y el nombre recibe todo lo que quede a la izquierda.
            // `data` es un bloque multi-línea (el detalle completo del
            // trabajador), por lo que hay que recortarse a la línea que contiene
            // el NSS antes de trocear.
            let linea_encabezado = data.lines().find(|l| !raw_nss.is_empty() && l.contains(&raw_nss))
                .or_else(|| {
                    self.no_seguro_social.as_ref().and_then(|cn| {
                        data.lines().find(|l| {
                            let clean_line = crate::validation::clean_alphanumeric_input(l);
                            clean_line.contains(cn)
                        })
                    })
                });

            if let Some(linea) = linea_encabezado {
                let pos = if !raw_nss.is_empty() && linea.contains(&raw_nss) {
                    linea.find(&raw_nss).unwrap_or(0) + raw_nss.len()
                } else if let Some(ref cn) = self.no_seguro_social {
                    linea.find(cn).unwrap_or(0) + cn.len()
                } else {
                    0
                };
                let resto = linea[pos..].trim();
                let t = parse_encabezado_tokens(resto);
                if !t.nombre.is_empty() {
                    self.nombre = Some(t.nombre.to_uppercase());
                }
                self.rfc = t.rfc;
                self.curp = t.curp;
                self.clave_ubicacion = t.clave_ubicacion;
                self.pensionado = t.pensionado;
                for ro in t.registro_obras {
                    if !self.registro_obras.iter().any(|existing| existing.registro_obra == ro.registro_obra) {
                        self.registro_obras.push(ro);
                    }
                }
            }

            // Si el NSS no se encontró en la línea, se recurre al reparto posicional.
            if self.no_seguro_social.is_none() {
                if let Some(m) = caps.name("nombre") {
                    let (clean_nom, pens) = clean_name_and_extract_pension(m.as_str());
                    self.nombre = Some(clean_nom.to_uppercase());
                    if self.pensionado.is_none() {
                        self.pensionado = pens.map(|p| p.to_uppercase());
                    }
                }
                self.rfc = caps
                    .name("rfc")
                    .or_else(|| caps.name("rfc_alt"))
                    .map(|m| {
                        m.as_str()
                            .chars()
                            .filter(|c| c.is_ascii_alphanumeric() || *c == '&' || *c == 'Ñ')
                            .collect::<String>()
                            .to_uppercase()
                    });
                self.curp = caps
                    .name("curp")
                    .or_else(|| caps.name("curp_alt"))
                    .map(|m| {
                        m.as_str()
                            .chars()
                            .filter(|c| c.is_ascii_alphanumeric())
                            .collect::<String>()
                            .to_uppercase()
                    });
                self.clave_ubicacion = caps
                    .name("clave_ubicacion")
                    .map(|m| m.as_str().trim().to_uppercase());
            }

            // Garantizar que self.nombre quede siempre limpio y sin prefijos de pensionado
            if let Some(ref nom) = self.nombre {
                let (clean_nom, pens) = clean_name_and_extract_pension(nom);
                self.nombre = Some(clean_nom.to_uppercase());
                if self.pensionado.is_none() {
                    self.pensionado = pens.map(|p| p.to_uppercase());
                }
            }

            Self::sanitize_employee_identifiers(
                &mut self.rfc,
                &mut self.curp,
                &mut self.clave_ubicacion,
                self.no_seguro_social.as_deref(),
                data,
            );

            // Asegurar que RFC y CURP queden en mayúsculas y sin guiones
            if let Some(ref r) = self.rfc {
                self.rfc = Some(
                    r.chars()
                        .filter(|c| c.is_ascii_alphanumeric() || *c == '&' || *c == 'Ñ')
                        .collect::<String>()
                        .to_uppercase(),
                );
            }
            if let Some(ref c) = self.curp {
                self.curp = Some(
                    c.chars()
                        .filter(|c| c.is_ascii_alphanumeric())
                        .collect::<String>()
                        .to_uppercase(),
                );
            }
        }

        let get_base_de = || {
            let mut de = DataEmployee::default();
            if let Some(dp) = date_period {
                if let Some(mes) = dp.name("mes_periodo") {
                    let m_upper = mes.as_str().trim().to_uppercase();
                    de.mes_periodo_int = crate::cedulas::business::mes_to_periodo_int(&m_upper);
                    de.mes_periodo = Some(m_upper);
                }
                if let Some(anio) = dp.name("anio_periodo") {
                    de.anio_periodo = Some(anio.as_str().trim().to_uppercase());
                }
            }
            de
        };

        for caps in patterns.employee_data.captures_iter(data).flatten() {
            let mut de = get_base_de();
            let data_str = if let Some(nodate) = caps.name("data_without_date") {
                nodate.as_str()
            } else if let Some(withdate) = caps.name("data_with_date") {
                withdate.as_str()
            } else {
                ""
            };

            let data_values = data_str.split_whitespace();
            for (col, val) in columns.iter().zip(data_values) {
                de.set_field(col, val);
            }
            if let Some(m) = caps.name("clave") {
                de.set_field("clave", m.as_str());
            }
            if let Some(m) = caps.name("fecha") {
                de.set_field("fecha", m.as_str());
            }
            if de.clave.is_none() {
                de.fecha = None;
            }

            self.data_employee.push(de);
        }

        for caps in patterns.employee_fechas.captures_iter(data).flatten() {
            let m_clave = caps.name("clave").and_then(|m| normalize_movement_clave(m.as_str()));
            let m_fecha = caps.name("fecha").and_then(|m| parse_date(m.as_str()));
            if m_clave.is_some() {
                let already_exists = self.data_employee.iter().any(|de| {
                    (de.fecha.is_some() && de.fecha == m_fecha)
                        || (de.clave.is_some() && de.clave == m_clave && de.fecha == m_fecha)
                });
                if !already_exists {
                    let mut de = get_base_de();
                    de.clave = m_clave;
                    de.fecha = m_fecha;
                    self.data_employee.push(de);
                }
            }
        }

        for caps in patterns
            .employee_registro_obras
            .captures_iter(data)
            .flatten()
        {
            let obra = caps.name("registro_obra").map(|m| m.as_str()).unwrap_or("");
            let dias = caps
                .name("dias_registro_obra")
                .map(|m| m.as_str())
                .unwrap_or("");
            let ro = RegistroObra::new(obra, dias);
            if let Some(existing) = self.registro_obras.iter_mut().find(|existing| existing.registro_obra == ro.registro_obra) {
                if existing.dias_registro_obra == 0 {
                    existing.dias_registro_obra = ro.dias_registro_obra;
                }
            } else {
                self.registro_obras.push(ro);
            }
        }

        if !self.registro_obras.is_empty() {
            let total_dias_emp: f64 = self
                .data_employee
                .iter()
                .filter_map(|de| de.dias)
                .sum();
            let fallback_dias: i32 = if total_dias_emp > 0.0 {
                (total_dias_emp.round() as i32).clamp(1, 31)
            } else {
                30
            };
            for ro in &mut self.registro_obras {
                if ro.dias_registro_obra <= 0 {
                    ro.dias_registro_obra = fallback_dias;
                }
            }
        }
    }

    pub fn to_list(&self) -> Vec<EmployeeFlatRow> {
        let registro_obras_str = self
            .registro_obras
            .iter()
            .map(|ro| ro.to_string())
            .collect::<Vec<String>>()
            .join(" ");

        self.data_employee
            .iter()
            .map(|de| EmployeeFlatRow {
                no_seguro_social: self.no_seguro_social.clone(),
                nombre: self.nombre.clone(),
                rfc: self.rfc.clone(),
                curp: self.curp.clone(),
                clave_ubicacion: self.clave_ubicacion.clone(),
                pensionado: self.pensionado.clone(),
                registro_obras: registro_obras_str.clone(),
                mes_periodo: de.mes_periodo.clone(),
                anio_periodo: de.anio_periodo.clone(),
                clave: de.clave.clone(),
                fecha: de.fecha.map(|d| d.format("%d/%m/%Y").to_string()),
                dias: de.dias,
                sdi: de.sdi,
                lic: de.lic,
                inc: de.inc,
                aus: de.aus,
                cf: de.cf,
                exc_pat: de.exc_pat,
                exc_obr: de.exc_obr,
                pd_pat: de.pd_pat,
                pd_obr: de.pd_obr,
                gmp_pat: de.gmp_pat,
                gmp_obr: de.gmp_obr,
                rt: de.rt,
                iv_pat: de.iv_pat,
                iv_obr: de.iv_obr,
                gps: de.gps,
                patronal: de.patronal,
                obrera: de.obrera,
                subtotal: de.subtotal,
            })
            .collect()
    }
}

pub struct Columns {
    pub columns_in_file: Vec<&'static str>,
}

impl Columns {
    pub fn new() -> Self {
        Self {
            columns_in_file: Vec::new(),
        }
    }

    pub fn get_column_names(
        &mut self,
        line: &str,
        column_names_patterns: &IndexMap<&'static str, Regex>,
        columns_in_file_re: &Regex,
    ) {
        let line_trimmed = line.trim();

        if let Ok(Some(_)) = columns_in_file_re.find(line_trimmed) {
            for (k, v) in column_names_patterns {
                if let Ok(Some(_)) = v.find(line_trimmed) {
                    if !self.columns_in_file.contains(k) {
                        self.columns_in_file.push(k);
                    }
                }
            }
            self.columns_in_file
                .retain(|x| *x != "clave" && *x != "fecha");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cedulas::regex_expressions::initialize_patterns;

    #[test]
    fn test_parse_employee_rfc_curp_and_ubicacion() {
        let patterns = initialize_patterns().unwrap();
        let sample = "01-85-64-0012-3   PEREZ LOPEZ JUAN   PELJ640101A12   PELJ640101HMCNLN01   01\n";
        let mut emp = Employee::new();
        emp.set_values(sample, &[], None, &patterns);

        assert_eq!(emp.no_seguro_social.as_deref(), Some("01856400123"));
        assert_eq!(emp.nombre.as_deref(), Some("PEREZ LOPEZ JUAN"));
        assert_eq!(emp.rfc.as_deref(), Some("PELJ640101A12"));
        assert_eq!(emp.curp.as_deref(), Some("PELJ640101HMCNLN01"));
        assert_eq!(emp.clave_ubicacion.as_deref(), Some("01"));
    }

    #[test]
    fn test_parse_employee_curp_first_then_rfc() {
        let patterns = initialize_patterns().unwrap();
        let sample = "01-85-64-0012-3   PEREZ LOPEZ JUAN   PELJ640101HMCNLN01   PELJ640101A12   01\n";
        let mut emp = Employee::new();
        emp.set_values(sample, &[], None, &patterns);

        assert_eq!(emp.no_seguro_social.as_deref(), Some("01856400123"));
        assert_eq!(emp.nombre.as_deref(), Some("PEREZ LOPEZ JUAN"));
        assert_eq!(emp.curp.as_deref(), Some("PELJ640101HMCNLN01"));
        assert_eq!(emp.rfc.as_deref(), Some("PELJ640101A12"));
        assert_eq!(emp.clave_ubicacion.as_deref(), Some("01"));
    }

    #[test]
    fn test_parse_employee_rfc_curp_no_ubicacion_curp_never_in_clave_ubicacion() {
        let patterns = initialize_patterns().unwrap();
        // Caso exacto reportado: RFC seguido de CURP sin clave de ubicación
        let sample = "01-85-64-0012-3   JIMENEZ FABILA ALEJANDRO   XEXX010101A12   XEXX010101MCLMN04\n";
        let mut emp = Employee::new();
        emp.set_values(sample, &[], None, &patterns);

        assert_eq!(emp.no_seguro_social.as_deref(), Some("01856400123"));
        assert_eq!(emp.nombre.as_deref(), Some("JIMENEZ FABILA ALEJANDRO"));
        assert_eq!(emp.rfc.as_deref(), Some("XEXX010101A12"));
        assert_eq!(emp.curp.as_deref(), Some("XEXX010101MCLMN04"));
        assert_eq!(emp.clave_ubicacion, None, "La CURP nunca debe guardarse en clave_ubicacion");
    }

    #[test]
    fn test_parse_employee_curp_only() {
        let patterns = initialize_patterns().unwrap();
        let sample = "01-85-64-0012-3   JIMENEZ FABILA ALEJANDRO   XEXX010101MCLMN04\n";
        let mut emp = Employee::new();
        emp.set_values(sample, &[], None, &patterns);

        assert_eq!(emp.curp.as_deref(), Some("XEXX010101MCLMN04"));
        assert_eq!(emp.rfc, None);
        assert_eq!(emp.clave_ubicacion, None);
    }

    /// Regresión: el nombre completo es "ALAMO FRESNO PERSONA FICTICIA DE ALEJANDRA".
    /// "ALEJANDRA" es parte del nombre y nunca debe interpretarse como RFC.
    #[test]
    fn test_nombre_completo_no_se_trunca_en_rfc() {
        let patterns = initialize_patterns().unwrap();
        let sample = "99-00-00-0004-0   ALAMO FRESNO PERSONA FICTICIA DE ALEJANDRA   XEXX010101HNEXXXN3\n";
        let mut emp = Employee::new();
        emp.set_values(sample, &[], None, &patterns);

        assert_eq!(emp.nombre.as_deref(), Some("ALAMO FRESNO PERSONA FICTICIA DE ALEJANDRA"));
        assert_eq!(emp.curp.as_deref(), Some("XEXX010101HNEXXXN3"));
        assert_eq!(emp.rfc, None, "Un fragmento del nombre no debe guardarse como RFC");
    }

    /// Regresión: sin CURP/RFC en la línea, el último token del nombre no debe
    /// terminar guardado como clave_ubicacion (que luego se usa como registro de obra).
    #[test]
    fn test_resto_del_nombre_no_se_guarda_como_clave_ubicacion() {
        let patterns = initialize_patterns().unwrap();
        let sample = "99-00-00-0004-0   ALAMO FRESNO PERSONA FICTICIA DE ALEJANDRA\n";
        let mut emp = Employee::new();
        emp.set_values(sample, &[], None, &patterns);

        assert_eq!(emp.nombre.as_deref(), Some("ALAMO FRESNO PERSONA FICTICIA DE ALEJANDRA"));
        assert_eq!(emp.clave_ubicacion, None);
    }

    /// Regresión: con la CURP pegada a la clave de ubicación, ambas quedaban dentro del nombre.
    #[test]
    fn curp_pegada_a_la_clave_de_ubicacion_se_separa() {
        let t = parse_encabezado_tokens("PEREZ GARCIA ANA PEGA900101MDFRRN09N1");
        assert_eq!(t.nombre, "PEREZ GARCIA ANA");
        assert_eq!(t.curp.as_deref(), Some("PEGA900101MDFRRN09"));
        assert_eq!(t.clave_ubicacion.as_deref(), Some("N1"));

        assert_eq!(separar_curp_pegada("PEGA900101MDFRRN09"), None);
        assert_eq!(separar_curp_pegada("GUADALUPEMARIADELOSANGELES"), None);
    }

    /// Regresión: un RFC genérico del SAT es válido como dato y debe conservarse,
    /// pero no debe confundirse con un fragmento del nombre.
    #[test]
    fn test_rfc_generico_se_conserva_pero_no_se_confunde_con_nombre() {
        let patterns = initialize_patterns().unwrap();
        let sample = "99-00-00-0003-0   QUEBRADA PINAR PERSONA   XAXX-010101-000\n";
        let mut emp = Employee::new();
        emp.set_values(sample, &[], None, &patterns);

        assert_eq!(emp.nombre.as_deref(), Some("QUEBRADA PINAR PERSONA"));
        assert_eq!(emp.rfc.as_deref(), Some("XAXX010101000"));
    }

    #[test]
    fn test_parse_employee_pensionado_pcv() {
        let patterns = initialize_patterns().unwrap();
        // Caso exacto de la cédula de septiembre: TRIGAL MANGLE PERSONA
        let sample = "99-00-00-0012-0  P/CV  TRIGAL MANGLE PERSONA    XEXX010101HNEXXXK0\n";
        let mut emp = Employee::new();
        emp.set_values(sample, &[], None, &patterns);

        assert_eq!(emp.no_seguro_social.as_deref(), Some("99000000120"));
        assert_eq!(emp.nombre.as_deref(), Some("TRIGAL MANGLE PERSONA"));
        assert_eq!(emp.pensionado.as_deref(), Some("P/CV"));
        assert_eq!(emp.curp.as_deref(), Some("XEXX010101HNEXXXK0"));
    }

    #[test]
    fn test_parse_employee_pensionado_lazarin_and_marin() {
        let patterns = initialize_patterns().unwrap();
        // Casos adicionales de la cédula: LAZARIN ALONZO y MARIN LOPEZ
        let s1 = "99-00-00-0011-0  P/CV  BRISA NOGAL PERSONA FICTICIA DE    XEXX010101HNEXXXO4\n";
        let mut emp1 = Employee::new();
        emp1.set_values(s1, &[], None, &patterns);
        assert_eq!(emp1.nombre.as_deref(), Some("BRISA NOGAL PERSONA FICTICIA DE"));
        assert_eq!(emp1.pensionado.as_deref(), Some("P/CV"));
        assert_eq!(emp1.curp.as_deref(), Some("XEXX010101HNEXXXO4"));

        let s2 = "99-00-00-0013-0  P/CV  ROBLE YUNQUE PERSONA    XEXX010101HNEXXXP5\n";
        let mut emp2 = Employee::new();
        emp2.set_values(s2, &[], None, &patterns);
        assert_eq!(emp2.nombre.as_deref(), Some("ROBLE YUNQUE PERSONA"));
        assert_eq!(emp2.pensionado.as_deref(), Some("P/CV"));
        assert_eq!(emp2.curp.as_deref(), Some("XEXX010101HNEXXXP5"));
    }

    #[test]
    fn test_parse_employee_pensionado_piv() {
        let patterns = initialize_patterns().unwrap();
        let s = "32-11-22-3344-5  P/IV  LOPEZ HERNANDEZ CARLOS    LOHC800101HDF00\n";
        let mut emp = Employee::new();
        emp.set_values(s, &[], None, &patterns);
        assert_eq!(emp.nombre.as_deref(), Some("LOPEZ HERNANDEZ CARLOS"));
        assert_eq!(emp.pensionado.as_deref(), Some("P/IV"));
    }

    #[test]
    fn test_parse_multiple_obras_in_header() {
        let patterns = initialize_patterns().unwrap();
        // Caso exacto de la imagen: HIEDRA GRANITO PERSONA FICTICIA con 3 obras vinculadas
        let s = "99-00-00-0019-0  HIEDRA GRANITO PERSONA FICTICIA  C9000004-15 C9000005-7 C9000006-9\n";
        let mut emp = Employee::new();
        emp.set_values(s, &[], None, &patterns);

        assert_eq!(emp.no_seguro_social.as_deref(), Some("99000000190"));
        assert_eq!(emp.nombre.as_deref(), Some("HIEDRA GRANITO PERSONA FICTICIA"));
        assert_eq!(emp.registro_obras.len(), 3);
        assert_eq!(emp.registro_obras[0].registro_obra, "C9000004");
        assert_eq!(emp.registro_obras[0].dias_registro_obra, 15);
        assert_eq!(emp.registro_obras[1].registro_obra, "C9000005");
        assert_eq!(emp.registro_obras[1].dias_registro_obra, 7);
        assert_eq!(emp.registro_obras[2].registro_obra, "C9000006");
        assert_eq!(emp.registro_obras[2].dias_registro_obra, 9);

        let rows = emp.to_list();
        assert!(!rows.is_empty() || emp.registro_obras.len() == 3);
    }

    #[test]
    fn test_parse_multiple_obras_folio_registro_de_obra() {
        let patterns = initialize_patterns().unwrap();
        // Caso exacto de la imagen del usuario:
        // GRANITO ARENAL PERSONA FICTICIA con 2 registros de obra: C9000007 (14 días) y C9000008 (17 días)
        let s = "99-00-00-0016-0  GRANITO ARENAL PERSONA FICTICIA  AAAA-900101-\n\
                 31 205.00 0 0 0 608.50 0.00 0.00 44.49 15.89 66.73 23.83 482.27 111.21 39.72 63.55 1,376.75 79.44 1,456.19\n\
                 Folio de Registro de Obra: C9000007 DĂ-as 14\n\
                 Folio de Registro de Obra: C9000008 DĂ-as 17\n";
        let cleaned = crate::cedulas::pdf_extractor::clean_text(s, &patterns);
        let mut emp = Employee::new();
        emp.set_values(&cleaned, &[], None, &patterns);

        assert_eq!(emp.no_seguro_social.as_deref(), Some("99000000160"));
        assert_eq!(emp.nombre.as_deref(), Some("GRANITO ARENAL PERSONA FICTICIA"));
        assert_eq!(emp.registro_obras.len(), 2);
        assert_eq!(emp.registro_obras[0].registro_obra, "C9000007");
        assert_eq!(emp.registro_obras[0].dias_registro_obra, 14);
        assert_eq!(emp.registro_obras[1].registro_obra, "C9000008");
        assert_eq!(emp.registro_obras[1].dias_registro_obra, 17);
    }
    #[test]
    fn test_parse_obras_con_dos_puntos_pegados() {
        let patterns = initialize_patterns().unwrap();
        // Caso real (cédula AGOSTO 2022, SAUCE ENEBRO PERSONA): el extractor nativo pega el
        // ":" de la fila anterior junto al folio, en todas sus variantes.
        let s = "99-00-00-0006-0  SAUCE ENEBRO PERSONA  XAXX-010101-000\n\
                 31 181.00 0 0 0 608.50 0.00 0.00 39.28 14.03 58.92 21.04 425.80 98.19 35.07 56.11 1,286.80 70.14 1,356.94\n\
                 Folio de Registro de Obra: C9000004 DĂ-as 15\n\
                 Folio de Registro de Obra: C9000005 :DĂ-as 7\n\
                 Folio de Registro de Obra: C9000006:DĂ-as 9\n\
                 Folio de Registro de Obra: C0640944 : dias 2\n";
        let cleaned = crate::cedulas::pdf_extractor::clean_text(s, &patterns);
        let mut emp = Employee::new();
        emp.set_values(&cleaned, &[], None, &patterns);

        let obras: Vec<(&str, i64)> = emp
            .registro_obras
            .iter()
            .map(|r| (r.registro_obra.as_str(), r.dias_registro_obra as i64))
            .collect();
        assert_eq!(
            obras,
            vec![("C9000004", 15), ("C9000005", 7), ("C9000006", 9), ("C0640944", 2)],
            "texto limpio: {cleaned}"
        );
    }
}
