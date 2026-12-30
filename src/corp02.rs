//! Datos del formato CORP-02 y utilidades de validación y separación de domicilio.

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// Domicilio desglosado conforme a las casillas del formato CORP-02.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Domicilio {
    pub calle: String,
    pub num_ext: String,
    pub num_int: String,
    pub colonia: String,
    pub municipio: String,
    pub localidad: String,
    pub entidad: String,
    pub cp: String,
}

impl Domicilio {
    /// Copia con todos los datos en mayúsculas, como se presentan en los formatos del IMSS.
    pub fn en_mayusculas(&self) -> Self {
        let m = |v: &str| v.trim().to_uppercase();
        Self {
            calle: m(&self.calle),
            num_ext: m(&self.num_ext),
            num_int: m(&self.num_int),
            colonia: m(&self.colonia),
            municipio: m(&self.municipio),
            localidad: m(&self.localidad),
            entidad: m(&self.entidad),
            cp: m(&self.cp),
        }
    }

    /// Arma el domicilio en una sola línea legible, omitiendo partes vacías.
    pub fn en_linea(&self) -> String {
        let mut partes: Vec<String> = Vec::new();
        let calle = self.calle.trim();
        if !calle.is_empty() {
            let ext = self.num_ext.trim();
            if !ext.is_empty() {
                partes.push(format!("{calle} #{ext}"));
            } else {
                partes.push(calle.to_string());
            }
        }
        let num_int = self.num_int.trim();
        if !num_int.is_empty() {
            partes.push(format!("Int. {num_int}"));
        }
        let colonia = self.colonia.trim();
        if !colonia.is_empty() {
            let col_mayus = colonia.to_uppercase();
            if col_mayus.starts_with("COL.") || col_mayus.starts_with("COLONIA ") {
                partes.push(colonia.to_string());
            } else {
                partes.push(format!("Col. {colonia}"));
            }
        }
        let mut ubicacion: Vec<&str> = Vec::new();
        let mun = self.municipio.trim();
        let ent = self.entidad.trim();
        if !mun.is_empty() {
            ubicacion.push(mun);
        }
        if !ent.is_empty() {
            ubicacion.push(ent);
        }
        if !ubicacion.is_empty() {
            partes.push(format!("en {}", ubicacion.join(", ")));
        }
        let cp = self.cp.trim();
        if !cp.is_empty() {
            partes.push(format!("C.P. {cp}"));
        }
        partes.join(", ")
    }
}

/// Datos necesarios para llenar el formato oficial CORP-02 y su escrito de presentación.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatosCorp02 {
    pub subdelegacion: String,
    pub razon_social: String,
    pub folio: String,
    /// Registro patronal (10 caracteres más dígito verificador).
    pub registro: String,
    pub curp: String,
    pub rfc: String,
    pub fiscal: Domicilio,
    pub telefono: String,
    pub correo: String,
    pub espontanea: bool,
    pub periodo_inicio: Option<NaiveDate>,
    pub periodo_fin: Option<NaiveDate>,
    pub trabajadores: u32,
    pub centro: Domicilio,
    pub representante: String,
    pub lugar: String,
    pub fecha: Option<NaiveDate>,
    pub multa_imss: Decimal,
    pub multa_rcv: Decimal,
    pub observaciones: String,
}

impl DatosCorp02 {
    /// Datos obligatorios que vienen de los catálogos y de la revisión (no se escriben en el formato) y están vacíos.
    pub fn faltantes_catalogo(&self) -> Vec<&'static str> {
        let mut falta: Vec<&'static str> = [
            (&self.razon_social, "razón social"),
            (&self.rfc, "RFC"),
            (&self.representante, "representante legal"),
            (&self.registro, "registro patronal"),
            (&self.subdelegacion, "subdelegación"),
            (&self.folio, "folio de la revisión"),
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

    /// Avisos informativos previos a los de cuotas: RFC, prefijo del folio y año del folio.
    pub fn avisos(&self, prefijo_folio_esperado: &str, anio_solicitud: Option<i32>) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(aviso) = crate::cedulas::rfc_sat::aviso_rfc(&self.rfc) {
            out.push(aviso);
        }
        if let Some(aviso) = crate::corp01::aviso_prefijo_folio(&self.folio, prefijo_folio_esperado) {
            out.push(aviso);
        }
        if let Some(aviso) = crate::corp01::aviso_anio_folio(&self.folio, anio_solicitud) {
            out.push(aviso);
        }
        out
    }
}

/// Propuesta prudente para partir un domicilio en una sola línea (p. ej. «CALLE 126 COL. X»).
///
/// Si la cadena es ambigua o no hay certeza de dónde termina la calle o empieza la colonia,
/// deja el texto completo en `calle` y los campos de número/colonia vacíos para que la
/// analista los ajuste manualmente.
pub fn partir_domicilio(texto: &str, cp: &str, municipio: &str, entidad: &str) -> Domicilio {
    let original = texto.split_whitespace().collect::<Vec<_>>().join(" ");
    let base = Domicilio {
        calle: original.clone(),
        num_ext: String::new(),
        num_int: String::new(),
        colonia: String::new(),
        municipio: municipio.trim().to_string(),
        localidad: String::new(),
        entidad: entidad.trim().to_string(),
        cp: cp.trim().to_string(),
    };

    if original.is_empty() {
        return base;
    }

    // Buscar marcador explícito de colonia ("COLONIA ", "COL. ", "COL ").
    let Some((antes_col, colonia_raw)) = separar_colonia(&original) else {
        return base;
    };

    let colonia = colonia_raw
        .trim()
        .trim_matches(|c: char| c == ',' || c == ';' || c == '.')
        .trim();
    if colonia.is_empty() {
        return base;
    }

    let antes_col = antes_col
        .trim()
        .trim_end_matches(|c: char| c == ',' || c == ';')
        .trim();
    if antes_col.is_empty() {
        return base;
    }

    // Separar número interior opcional ("INT. ", "INT ", "INTERIOR ").
    let (antes_int, num_int) = separar_interior(antes_col);
    let antes_int = antes_int
        .trim()
        .trim_end_matches(|c: char| c == ',' || c == ';')
        .trim();

    // Evitar partir calles ambiguas con referencias múltiples de obra o carretera.
    let mayus = antes_int.to_uppercase();
    if mayus.contains(" KM ")
        || mayus.contains("KM.")
        || mayus.contains("LOTE ")
        || mayus.contains("MZ ")
        || mayus.contains("MANZANA ")
    {
        return base;
    }

    // Buscar un número exterior claro al final de la calle (p. ej. "126", "#126", "NO. 126", "126-A", "S/N").
    let Some((calle, num_ext)) = separar_num_ext(antes_int) else {
        return base;
    };

    let calle = calle
        .trim()
        .trim_end_matches(|c: char| c == ',' || c == ';')
        .trim();
    if calle.is_empty() || num_ext.is_empty() {
        return base;
    }

    Domicilio {
        calle: calle.to_string(),
        num_ext,
        num_int,
        colonia: colonia.to_string(),
        municipio: base.municipio,
        localidad: String::new(),
        entidad: base.entidad,
        cp: base.cp,
    }
}

fn separar_colonia(texto: &str) -> Option<(&str, &str)> {
    // Buscar la última aparición de un prefijo de colonia precedido por espacio o coma.
    let mayus = texto.to_uppercase();
    let marcadores = [" COLONIA ", ",COLONIA ", " COL. ", ",COL. ", " COL ", ",COL "];
    let mut mejor: Option<(usize, usize)> = None;
    for m in marcadores {
        if let Some(pos) = mayus.rfind(m) {
            // Confirmar que las posiciones de bytes coinciden (solo buscamos marcadores ASCII).
            let fin = pos + m.len();
            if texto.is_char_boundary(pos) && texto.is_char_boundary(fin) {
                if mejor.is_none_or(|(prev, _)| pos > prev) {
                    mejor = Some((pos, fin));
                }
            }
        }
    }
    mejor.map(|(ini, fin)| (&texto[..ini], &texto[fin..]))
}

fn separar_interior(texto: &str) -> (&str, String) {
    let mayus = texto.to_uppercase();
    let marcadores = [" INTERIOR ", " INT. ", " INT "];
    let mut mejor: Option<(usize, usize)> = None;
    for m in marcadores {
        if let Some(pos) = mayus.rfind(m) {
            let fin = pos + m.len();
            if texto.is_char_boundary(pos) && texto.is_char_boundary(fin) {
                if mejor.is_none_or(|(prev, _)| pos > prev) {
                    mejor = Some((pos, fin));
                }
            }
        }
    }
    if let Some((ini, fin)) = mejor {
        let num = texto[fin..]
            .trim()
            .trim_matches(|c: char| c == ',' || c == ';')
            .trim();
        if !num.is_empty() && !num.contains(' ') {
            return (&texto[..ini], num.to_string());
        }
    }
    (texto, String::new())
}

fn separar_num_ext(texto: &str) -> Option<(&str, String)> {
    let tokens: Vec<&str> = texto.split_whitespace().collect();
    if tokens.len() < 2 {
        return None;
    }
    let ultimo = tokens[tokens.len() - 1];
    let limpio = ultimo
        .trim_start_matches('#')
        .trim_matches(|c: char| c == ',' || c == ';');

    let parece_numero = limpio.eq_ignore_ascii_case("S/N")
        || (!limpio.is_empty()
            && limpio.chars().next().is_some_and(|c| c.is_ascii_digit())
            && limpio
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-'));

    if !parece_numero {
        return None;
    }

    // Quitar etiqueta previa como "NO.", "NO", "NUM.", "NUM", "EXT.", "EXT", "#" si está presente.
    let mut corte = tokens.len() - 1;
    if corte >= 1 {
        let prev = tokens[corte - 1].to_uppercase();
        if matches!(
            prev.as_str(),
            "NO." | "NO" | "NUM." | "NUM" | "NÚM." | "NÚM" | "EXT." | "EXT" | "#"
        ) {
            corte -= 1;
        }
    }
    if corte == 0 {
        return None;
    }

    // Recortar en la cadena original usando la longitud del último token antes del corte.
    let prefijo_fin = texto.rfind(tokens[corte]).unwrap_or(0);
    let calle = texto[..prefijo_fin].trim_end();
    if calle.is_empty() {
        return None;
    }
    Some((calle, limpio.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partir_domicilio_claro() {
        let d = partir_domicilio("CALLE FICTICIA 126 COL. CENTRO", "25000", "SALTILLO", "COAHUILA");
        assert_eq!(d.calle, "CALLE FICTICIA");
        assert_eq!(d.num_ext, "126");
        assert_eq!(d.num_int, "");
        assert_eq!(d.colonia, "CENTRO");
        assert_eq!(d.cp, "25000");
        assert_eq!(d.municipio, "SALTILLO");
        assert_eq!(d.entidad, "COAHUILA");
    }

    #[test]
    fn partir_domicilio_con_interior_y_etiquetas() {
        let d = partir_domicilio(
            "AV. EJEMPLO NO. 450 INT. 2B COLONIA INDUSTRIAL",
            "25900",
            "RAMOS ARIZPE",
            "COAHUILA",
        );
        assert_eq!(d.calle, "AV. EJEMPLO");
        assert_eq!(d.num_ext, "450");
        assert_eq!(d.num_int, "2B");
        assert_eq!(d.colonia, "INDUSTRIAL");
    }

    #[test]
    fn partir_domicilio_ambiguo_conserva_todo_en_calle() {
        let d = partir_domicilio("CARRETERA PRUEBA KM 12.5 LOTE 3", "25000", "SALTILLO", "COAHUILA");
        assert_eq!(d.calle, "CARRETERA PRUEBA KM 12.5 LOTE 3");
        assert_eq!(d.num_ext, "");
        assert_eq!(d.num_int, "");
        assert_eq!(d.colonia, "");

        let d2 = partir_domicilio("DOMICILIO CONOCIDO", "25000", "SALTILLO", "COAHUILA");
        assert_eq!(d2.calle, "DOMICILIO CONOCIDO");
        assert_eq!(d2.colonia, "");
    }

    #[test]
    fn faltantes_de_catalogo() {
        assert_eq!(DatosCorp02::default().faltantes_catalogo().len(), 7);
        let completo = DatosCorp02 {
            subdelegacion: "SALTILLO".into(),
            razon_social: "EMPRESA DE PRUEBA SA DE CV".into(),
            folio: "0000/CCE/2026/0001".into(),
            registro: "A0000000101".into(),
            rfc: "ABC010101AB1".into(),
            representante: "REPRESENTANTE DE PRUEBA".into(),
            periodo_inicio: NaiveDate::from_ymd_opt(2025, 1, 1),
            periodo_fin: NaiveDate::from_ymd_opt(2025, 3, 31),
            ..Default::default()
        };
        assert!(completo.faltantes_catalogo().is_empty());
        assert_eq!(DatosCorp02 { folio: " ".into(), ..completo }.faltantes_catalogo(), vec!["folio de la revisión"]);
    }

    #[test]
    fn domicilio_en_linea_sin_duplicar_col() {
        let d = Domicilio {
            calle: "CALLE PRUEBA".into(),
            num_ext: "126".into(),
            num_int: String::new(),
            colonia: "COL. CENTRO".into(),
            municipio: "SALTILLO".into(),
            localidad: String::new(),
            entidad: "COAHUILA".into(),
            cp: "25000".into(),
        };
        assert_eq!(
            d.en_linea(),
            "CALLE PRUEBA #126, COL. CENTRO, en SALTILLO, COAHUILA, C.P. 25000"
        );
    }

    #[test]
    fn avisos_corp02_rfc_prefijo_y_anio_folio() {
        // RFC moral válido calculado a mano: CPR010101AB4 (ver detalle en rfc_sat::tests).
        let ok = DatosCorp02 {
            rfc: "CPR010101AB4".into(),
            folio: "0503/CCE/2026/0001s".into(),
            ..Default::default()
        };
        assert!(ok.avisos("0503", Some(2026)).is_empty());
        assert!(ok.avisos("0503", None).is_empty());

        // CORP-02 de enero 2026 con folio y solicitud de 2025: sin aviso.
        let folio_2025 = DatosCorp02 {
            rfc: "XAXX010101000".into(),
            folio: "0503/CCE/2025/0001s".into(),
            ..Default::default()
        };
        assert!(folio_2025.avisos("0503", Some(2025)).is_empty());
        assert!(folio_2025.avisos("0503", None).is_empty());

        // Los tres avisos a la vez salen en orden: RFC, prefijo, año.
        let mal = DatosCorp02 {
            rfc: "CPR010101AB1".into(),
            folio: "0999/CCE/2025/0001s".into(),
            ..Default::default()
        };
        let av = mal.avisos("0503", Some(2026));
        assert_eq!(
            av,
            vec![
                "El RFC «CPR010101AB1» no pasa la comprobación del SAT: revisa que no haya un número en lugar de una letra (5 y S, 0 y O).",
                "El folio «0999/CCE/2025/0001s» no inicia con el código de delegación y subdelegación esperado («0503»).",
                "El folio «0999/CCE/2025/0001s» dice 2025, pero la solicitud es de 2026. Confirma el año.",
            ]
        );

        // Sin prefijo conocido, exige 4 dígitos antes de la primera diagonal.
        let sin_cod = DatosCorp02 {
            rfc: String::new(),
            folio: "ABC/CCE/2026/0001s".into(),
            ..Default::default()
        };
        assert_eq!(sin_cod.avisos("", None).len(), 1);
        assert!(sin_cod.avisos("", None)[0].contains("dos dígitos"));
    }
}
