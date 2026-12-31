//! Estimación de mano de obra con las tablas oficiales del IMSS (art. 18 del Reglamento de la construcción).
//!
//! Módulo puro y con aritmética exacta en [`Decimal`]: no accede a base de datos, red ni interfaz.
//! Las tablas anuales provienen de [`crate::mano_obra_tablas`] y cada una rige del 1 de febrero
//! de su año al 31 de enero del año siguiente.

use chrono::{Datelike, NaiveDate};
use rust_decimal::{Decimal, RoundingStrategy};

use crate::mano_obra_tablas::{TABLAS, TablaAnual};

/// Datos de una obra requeridos para estimar su mano de obra según las tablas oficiales del IMSS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObraEstimar {
    pub numero: String,
    pub clase: String,
    pub tipo_obra: String,
    pub inicio: NaiveDate,
    pub fin: NaiveDate,
    pub superficie_m2: Decimal,
    pub monto: Decimal,
}

/// Resultado de clasificar el tipo de obra frente a los catálogos oficiales del IMSS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clasificacion {
    /// Etiqueta en la tabla de costo por m² (obra privada), si aplica.
    pub costo_m2: Option<&'static str>,
    /// Etiqueta en la tabla de porcentaje (obra pública o referencia por monto), si aplica.
    pub porcentaje: Option<&'static str>,
    /// `true` cuando coincide exactamente (tras normalizar) con la tabla correspondiente a la clase
    /// de obra; `false` si se clasificó por palabras clave, asimilación o no se reconoció.
    pub exacta: bool,
}

/// Método de cálculo conforme al artículo 18 del Reglamento de la construcción del IMSS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetodoEstimacion {
    /// Superficie (m²) × costo de mano de obra por m² (tabla de obra privada).
    PorM2,
    /// Monto de la obra × porcentaje de mano de obra (tabla de obra pública).
    PorPorcentaje,
}

/// Renglón de desglose correspondiente a un año de tabla oficial aplicable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetalleTabla {
    pub metodo: MetodoEstimacion,
    pub anio: i32,
    pub acuerdo: &'static str,
    pub publicacion_dof: &'static str,
    /// Días naturales de la obra que caen en la vigencia de esta tabla (1 de feb – 31 de ene).
    pub dias: i64,
    /// Valor oficial aplicado: costo por m² en pesos (`PorM2`) o porcentaje en puntos (`PorPorcentaje`, p. ej. `29.5`).
    pub valor_aplicado: Decimal,
    /// Importe proporcional sin redondear; la suma total se redondea al final.
    pub importe_exacto: Decimal,
    /// Importe proporcional redondeado a centavos únicamente para presentación.
    pub importe: Decimal,
}

/// Importe estimado por un método oficial junto con el desglose por tabla anual.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImporteEstimado {
    /// Total estimado, redondeado a centavos (`MidpointAwayFromZero`) al final de la suma.
    pub total: Decimal,
    /// Etiqueta oficial aplicada (del catálogo canónico vigente).
    pub tipo_tabla: &'static str,
    /// Base utilizada en la fórmula: superficie en m² (`PorM2`) o monto en pesos (`PorPorcentaje`).
    pub base_calculo: Decimal,
    /// `true` si la etiqueta coincide exactamente con el tipo de obra capturado para este método.
    pub exacta: bool,
    /// Días naturales cubiertos por tablas oficiales cargadas.
    pub dias_cubiertos: i64,
    /// Días naturales totales de la obra (inclusive).
    pub dias_totales: i64,
    /// Desglose por tabla anual aplicable a este método.
    pub detalle: Vec<DetalleTabla>,
}

/// Resultado de estimar la mano de obra de una obra.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Estimacion {
    pub numero_obra: String,
    pub clase: String,
    pub tipo_obra: String,
    pub clasificacion: Clasificacion,
    pub por_m2: Option<ImporteEstimado>,
    pub por_porcentaje: Option<ImporteEstimado>,
    /// Detalle combinado por tabla (por m² y por porcentaje).
    pub detalle: Vec<DetalleTabla>,
    pub avisos: Vec<String>,
}

/// Comparación de la base cubierta contra la estimación de un método oficial.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComparacionMetodo {
    pub metodo: MetodoEstimacion,
    /// Suma de estimaciones de las obras que contaron con este método.
    pub estimado: Decimal,
    /// Base omitida presuntiva: `estimado − base_pagada − base_diferencias`.
    /// En los avisos textuales nunca se muestra negativa.
    pub faltante: Decimal,
    /// Proporción `base_cubierta / estimado`. `None` si `estimado <= 0`.
    pub proporcion: Option<Decimal>,
    /// `true` si `base_cubierta >= estimado`.
    pub alcanza: bool,
    /// Número de obras incluidas en la suma de este método.
    pub obras_incluidas: usize,
    /// Número de obras que no pudieron estimarse con este método.
    pub obras_omitidas: usize,
    /// Descripción corta de la regla aplicada (solo para redactar el aviso).
    pub resumen_regla: String,
}

/// Resultado de comparar la base de la corrección contra las estimaciones del IMSS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comparacion {
    pub base_pagada: Decimal,
    pub base_diferencias: Decimal,
    pub base_omitida: Decimal,
    /// `base_pagada + base_diferencias + base_omitida`.
    pub base_cubierta: Decimal,
    pub total_obras: usize,
    pub por_m2: Option<ComparacionMetodo>,
    pub por_porcentaje: Option<ComparacionMetodo>,
    /// Identificadores de obras cuya clasificación no fue exacta.
    pub obras_no_exactas: Vec<String>,
    /// Identificadores de obras cuyo tipo no se reconoció.
    pub obras_no_reconocidas: Vec<String>,
    /// Otros avisos provenientes de la estimación (fechas, tablas faltantes, superficie ≤ 1 m², etc.).
    pub avisos_estimacion: Vec<String>,
}

// Etiqueta oficial de asimilación para edificaciones no residenciales (art. 18).
const PCT_NO_RESIDENCIAL: &str = "Construcciones no residenciales";

// Alias conocido entre ediciones del DOF: en 2024 y 2025 aparece en singular
// ("Escuela de estructura metálica") y en 2026 en plural ("Escuelas de estructura metálica").
const PCT_ESCUELA_METALICA_PLURAL: &str = "Escuelas de estructura metálica";
const PCT_ESCUELA_METALICA_SINGULAR: &str = "Escuela de estructura metálica";

/// Año de la tabla oficial que rige en una fecha: del 1 de febrero al 31 de enero siguiente.
fn anio_tabla_para(fecha: NaiveDate) -> i32 {
    if fecha.month() == 1 {
        fecha.year() - 1
    } else {
        fecha.year()
    }
}

/// Devuelve la tabla oficial vigente en `fecha`.
///
/// Cada tabla rige del 1 de febrero de su año al 31 de enero del año siguiente.
/// Si no existe tabla cargada para ese año, devuelve `None` sin sustituirla por otro año.
pub fn tabla_vigente(fecha: NaiveDate) -> Option<&'static TablaAnual> {
    let anio = anio_tabla_para(fecha);
    TABLAS.iter().find(|t| t.anio == anio)
}

/// Normaliza texto para comparar categorías: quita acentos, pasa a mayúsculas,
/// elimina signos de puntuación y colapsa espacios.
fn normalizar_texto(texto: &str) -> String {
    let sin_acentos = unidecode::unidecode(texto);
    let mut limpio = String::with_capacity(sin_acentos.len());
    let mut espacio_pendiente = false;
    for ch in sin_acentos.chars() {
        if ch.is_ascii_alphanumeric() {
            if espacio_pendiente && !limpio.is_empty() {
                limpio.push(' ');
            }
            limpio.push(ch.to_ascii_uppercase());
            espacio_pendiente = false;
        } else {
            espacio_pendiente = true;
        }
    }
    limpio
}

fn contiene_frase(norm_padded: &str, frase: &str) -> bool {
    let aguja = format!(" {frase} ");
    norm_padded.contains(&aguja)
}

fn contiene_alguna(norm_padded: &str, frases: &[&str]) -> bool {
    frases.iter().any(|f| contiene_frase(norm_padded, f))
}

fn redondear_centavos(valor: Decimal) -> Decimal {
    valor.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
}

fn redondear_decima(valor: Decimal) -> Decimal {
    valor.round_dp_with_strategy(1, RoundingStrategy::MidpointAwayFromZero)
}

/// Formatea un [`Decimal`] con separador de miles y dos decimales, sin usar `f64`.
fn formatear_numero_2dp(valor: Decimal) -> String {
    let redondeado = redondear_centavos(valor);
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

pub(crate) fn formatear_pesos(valor: Decimal) -> String {
    let redondeado = redondear_centavos(valor);
    if redondeado.is_sign_negative() && !redondeado.is_zero() {
        format!("-${}", formatear_numero_2dp(redondeado.abs()))
    } else {
        format!("${}", formatear_numero_2dp(redondeado))
    }
}

fn formatear_porcentaje(valor: Decimal) -> String {
    format!("{:.1} %", redondear_decima(valor))
}

/// Tabla más reciente usada como catálogo canónico de etiquetas al clasificar.
fn tabla_canonica() -> &'static TablaAnual {
    // `TABLAS` siempre contiene las tablas oficiales generadas; si estuviera vacío no se clasifica.
    TABLAS
        .last()
        .expect("debe existir al menos una tabla oficial de mano de obra")
}

fn es_clase_publica(clase_norm: &str) -> bool {
    clase_norm == "PUBLICA"
}

fn es_clase_privada(clase_norm: &str) -> bool {
    clase_norm == "PRIVADA"
}

fn buscar_costo_m2(tabla: &TablaAnual, etiqueta: &str) -> Option<(&'static str, i64)> {
    if let Some(&(nombre, centavos)) = tabla.costo_m2_centavos.iter().find(|(n, _)| *n == etiqueta) {
        return Some((nombre, centavos));
    }
    let buscada = normalizar_texto(etiqueta);
    tabla
        .costo_m2_centavos
        .iter()
        .find(|(n, _)| normalizar_texto(n) == buscada)
        .copied()
}

fn buscar_porcentaje(tabla: &TablaAnual, etiqueta: &str) -> Option<(&'static str, i64)> {
    if let Some(&(nombre, decimas)) = tabla.porcentaje_decimas.iter().find(|(n, _)| *n == etiqueta) {
        return Some((nombre, decimas));
    }
    let buscada = normalizar_texto(etiqueta);
    if let Some(&(nombre, decimas)) = tabla
        .porcentaje_decimas
        .iter()
        .find(|(n, _)| normalizar_texto(n) == buscada)
    {
        return Some((nombre, decimas));
    }
    // Tolerancia al cambio singular/plural entre 2024-2025 y 2026.
    let plural_norm = normalizar_texto(PCT_ESCUELA_METALICA_PLURAL);
    let singular_norm = normalizar_texto(PCT_ESCUELA_METALICA_SINGULAR);
    if buscada == plural_norm || buscada == singular_norm {
        return tabla
            .porcentaje_decimas
            .iter()
            .find(|(n, _)| {
                let nn = normalizar_texto(n);
                nn == plural_norm || nn == singular_norm
            })
            .copied();
    }
    None
}

fn buscar_exacta_m2_en_catalogo(norm: &str) -> Option<&'static str> {
    if TABLAS.is_empty() {
        return None;
    }
    tabla_canonica()
        .costo_m2_centavos
        .iter()
        .find(|(n, _)| normalizar_texto(n) == norm)
        .map(|(n, _)| *n)
}

fn buscar_exacta_pct_en_catalogo(norm: &str) -> Option<&'static str> {
    if TABLAS.is_empty() {
        return None;
    }
    let canonica = tabla_canonica();
    if let Some((n, _)) = canonica
        .porcentaje_decimas
        .iter()
        .find(|(n, _)| normalizar_texto(n) == norm)
    {
        return Some(*n);
    }
    // Acepta también el singular de 2024/2025 devolviendo la etiqueta canónica de 2026.
    if norm == normalizar_texto(PCT_ESCUELA_METALICA_SINGULAR) {
        return canonica
            .porcentaje_decimas
            .iter()
            .find(|(n, _)| normalizar_texto(n) == normalizar_texto(PCT_ESCUELA_METALICA_PLURAL))
            .map(|(n, _)| *n);
    }
    None
}

/// Asigna el porcentaje oficial correspondiente cuando la obra se identificó exactamente por m².
fn porcentaje_asimilado_para_m2(etiqueta_m2: &str) -> Option<&'static str> {
    match etiqueta_m2 {
        "Casa habitación de interés social" | "Edificios habitacionales de interés social" => {
            Some("Viviendas de interés social")
        }
        "Casa habitación tipo medio"
        | "Casa habitación residencial de lujo"
        | "Edificios habitacionales tipo medio"
        | "Edificios habitacionales de lujo" => Some("Viviendas residenciales"),
        "Escuelas de estructura de concreto" => Some("Escuelas de estructura de concreto"),
        "Escuelas de estructura metálica" => Some(PCT_ESCUELA_METALICA_PLURAL),
        "Remodelaciones" => Some("Remodelaciones en general"),
        // Urbanizaciones y vías subterráneas tienen varios porcentajes incompatibles entre sí:
        // no se inventa uno solo.
        "Urbanizaciones" | "Vías de comunicación subterráneas y conexas" => None,
        // El resto son edificaciones no residenciales: art. 18 manda asimilarlas a la más parecida.
        _ => Some(PCT_NO_RESIDENCIAL),
    }
}

/// Clasifica una obra frente a las tablas de costo por m² (obra privada) y porcentaje (obra pública).
///
/// 1. Normaliza `tipo_obra` (mayúsculas, sin acentos ni signos, espacios colapsados).
/// 2. Busca coincidencia exacta contra el catálogo oficial.
/// 3. Si no coincide exactamente, clasifica por palabras clave y aplica la asimilación del art. 18
///    («Construcciones no residenciales» para edificaciones no vivienda), marcando `exacta = false`.
/// 4. Si resulta ambigua o no se reconoce, devuelve `None` sin inventar.
pub fn clasificar(tipo_obra: &str, clase: &str) -> Clasificacion {
    let norm = normalizar_texto(tipo_obra);
    if norm.is_empty() {
        return Clasificacion {
            costo_m2: None,
            porcentaje: None,
            exacta: false,
        };
    }

    let clase_norm = normalizar_texto(clase);
    let exacta_m2 = buscar_exacta_m2_en_catalogo(&norm);
    let exacta_pct = buscar_exacta_pct_en_catalogo(&norm);

    if exacta_m2.is_some() || exacta_pct.is_some() {
        let costo_m2 = exacta_m2;
        let porcentaje = exacta_pct.or_else(|| exacta_m2.and_then(porcentaje_asimilado_para_m2));
        let exacta = if es_clase_publica(&clase_norm) {
            exacta_pct.is_some()
        } else if es_clase_privada(&clase_norm) {
            exacta_m2.is_some() || (exacta_m2.is_none() && exacta_pct.is_some())
        } else {
            true
        };
        return Clasificacion {
            costo_m2,
            porcentaje,
            exacta,
        };
    }

    clasificar_por_palabras_clave(&norm)
}

fn clasificar_por_palabras_clave(norm: &str) -> Clasificacion {
    let p = format!(" {norm} ");

    let no_reconocida = Clasificacion {
        costo_m2: None,
        porcentaje: None,
        exacta: false,
    };

    // 1. Remodelaciones antes que escuela/hospital/oficina para no confundir con obra nueva.
    if contiene_alguna(
        &p,
        &[
            "REMODELACION",
            "REMODELACIONES",
            "REHABILITACION",
            "ADECUACION",
            "ADECUACIONES",
            "RESTAURACION",
        ],
    ) {
        let es_escuela = contiene_alguna(
            &p,
            &[
                "ESCUELA",
                "ESCUELAS",
                "PLANTEL",
                "AULA",
                "AULAS",
                "COLEGIO",
                "PREESCOLAR",
                "PRIMARIA",
                "SECUNDARIA",
                "UNIVERSIDAD",
            ],
        );
        return Clasificacion {
            costo_m2: Some("Remodelaciones"),
            porcentaje: Some(if es_escuela {
                "Remodelaciones de escuelas"
            } else {
                "Remodelaciones en general"
            }),
            exacta: false,
        };
    }

    // 2. Contratos exclusivos de mano de obra.
    if contiene_frase(&p, "MANO DE OBRA") {
        return Clasificacion {
            costo_m2: None,
            porcentaje: Some("Contratos de mano de obra"),
            exacta: false,
        };
    }

    // 3. Escuelas (exige indicar estructura metálica o de concreto; si no, es ambigua).
    if contiene_alguna(&p, &["ESCUELA", "ESCUELAS", "PLANTEL", "AULA", "AULAS", "COLEGIO"]) {
        if contiene_alguna(&p, &["METALICA", "METALICO", "METALICAS", "ACERO"]) {
            return Clasificacion {
                costo_m2: Some("Escuelas de estructura metálica"),
                porcentaje: Some(PCT_ESCUELA_METALICA_PLURAL),
                exacta: false,
            };
        }
        if contiene_alguna(&p, &["CONCRETO", "MAMPOSTERIA"]) {
            return Clasificacion {
                costo_m2: Some("Escuelas de estructura de concreto"),
                porcentaje: Some("Escuelas de estructura de concreto"),
                exacta: false,
            };
        }
        return no_reconocida;
    }

    // 4. Detección de familias de infraestructura pública y de edificación privada
    //    para detectar mezclas ambiguas (p. ej. "bodega y pavimentación").
    let tiene_infra = contiene_alguna(
        &p,
        &[
            "PAVIMENTACION",
            "PAVIMENTO",
            "ASFALTO",
            "ASFALTICA",
            "BACHEO",
            "DRENAJE",
            "DRENAJES",
            "ALCANTARILLADO",
            "AGUA POTABLE",
            "TERRACERIA",
            "TERRACERIAS",
            "PUENTE",
            "PUENTES",
            "VIADUCTO",
            "VIADUCTOS",
            "TUNEL",
            "TUNELES",
            "AEROPISTA",
            "AEROPISTAS",
            "PISTA DE ATERRIZAJE",
            "ESCOLLERA",
            "ESCOLLERAS",
            "ESPIGON",
            "ESPIGONES",
            "MUELLE",
            "MUELLES",
            "PLATAFORMA MARINA",
            "PLATAFORMAS MARINAS",
            "HIDROELECTRICA",
            "TERMOELECTRICA",
            "PETROQUIMICA",
            "SIDERURGICA",
            "TRATAMIENTO DE AGUA",
            "PTAR",
            "POTABILIZADORA",
            "SUBESTACION",
            "SUBESTACIONES",
            "TRANSMISION ELECTRICA",
            "TRANSMISIONES ELECTRICAS",
            "LINEA DE TRANSMISION",
            "LINEAS DE TRANSMISION",
            "ALUMBRADO PUBLICO",
            "CANALIZACION TELEFONICA",
            "CANALIZACIONES TELEFONICAS",
            "CIMENTACION PROFUNDA",
            "CIMENTACIONES PROFUNDAS",
            "PILOTE",
            "PILOTES",
            "CISTERNA",
            "CISTERNAS",
            "CANAL DE RIEGO",
            "CANALES DE RIEGO",
            "DREN DE RIEGO",
            "DRENES DE RIEGO",
            "NIVELACION DE RIEGO",
            "NIVELACIONES DE RIEGO",
            "POZO DE RIEGO",
            "POZOS DE RIEGO",
            "PRESA",
            "PRESAS",
            "VERTEDERO",
            "DIQUE",
            "VIA FERREA",
            "VIAS FERREAS",
            "FERROCARRIL",
            "FERROVIARIA",
            "FERROVIARIO",
            "METRO",
            "DUCTO",
            "DUCTOS",
            "GASODUCTO",
            "OLEODUCTO",
            "POLIDUCTO",
        ],
    );

    let tiene_urbanizacion = contiene_alguna(
        &p,
        &["URBANIZACION", "URBANIZACIONES", "URBANIZAR", "FRACCIONAMIENTO"],
    );

    let tiene_edificacion = contiene_alguna(
        &p,
        &[
            "CASA",
            "CASAS",
            "VIVIENDA",
            "VIVIENDAS",
            "HABITACION",
            "HABITACIONAL",
            "HABITACIONALES",
            "MULTIFAMILIAR",
            "DEPARTAMENTO",
            "DEPARTAMENTOS",
            "CONDOMINIO",
            "NAVE",
            "NAVES",
            "BODEGA",
            "BODEGAS",
            "ALMACEN",
            "ALMACENES",
            "CEDIS",
            "FABRICA",
            "FABRICAS",
            "TALLER",
            "TALLERES",
            "OFICINA",
            "OFICINAS",
            "LOCAL COMERCIAL",
            "LOCALES COMERCIALES",
            "COMERCIAL",
            "PLAZA COMERCIAL",
            "CENTRO COMERCIAL",
            "TIENDA",
            "SUPERMERCADO",
            "RESTAURANTE",
            "FARMACIA",
            "HOTEL",
            "HOTELES",
            "HOSPITAL",
            "HOSPITALES",
            "CLINICA",
            "CLINICAS",
            "SANATORIO",
            "CENTRO MEDICO",
            "GIMNASIO",
            "GIMNASIOS",
            "CINE",
            "CINES",
            "TEATRO",
            "AUDITORIO",
            "TEMPLO",
            "TEMPLOS",
            "IGLESIA",
            "PARROQUIA",
            "CAPILLA",
            "GASOLINERA",
            "GASOLINERAS",
            "ESTACION DE SERVICIO",
            "ESTACIONAMIENTO",
            "ESTACIONAMIENTOS",
            "APARCAMIENTO",
            "BARDA",
            "BARDAS",
            "MURO PERIMETRAL",
            "CERCA PERIMETRAL",
            "PISCINA",
            "PISCINAS",
            "ALBERCA",
            "ALBERCAS",
            "CANCHA DE TENIS",
            "CANCHAS DE TENIS",
        ],
    );

    // Mezcla de edificación con infraestructura no urbanización → ambigua.
    if tiene_edificacion && tiene_infra && !tiene_urbanizacion {
        return no_reconocida;
    }

    // 5. Vivienda / casa habitación / edificios habitacionales por nivel.
    let es_edificio_hab = contiene_alguna(
        &p,
        &[
            "EDIFICIO HABITACIONAL",
            "EDIFICIOS HABITACIONALES",
            "DEPARTAMENTO",
            "DEPARTAMENTOS",
            "MULTIFAMILIAR",
            "CONDOMINIO",
            "TORRE HABITACIONAL",
        ],
    );
    let es_casa_hab = !tiene_urbanizacion
        && contiene_alguna(
            &p,
            &[
                "CASA",
                "CASAS",
                "CASA HABITACION",
                "VIVIENDA",
                "VIVIENDAS",
                "UNIFAMILIAR",
            ],
        );

    if es_edificio_hab || es_casa_hab {
        let es_social = contiene_alguna(
            &p,
            &["INTERES SOCIAL", "SOCIAL", "ECONOMICA", "ECONOMICO", "POPULAR"],
        );
        let es_lujo = contiene_alguna(&p, &["LUJO", "PREMIUM"]);
        let es_medio = contiene_alguna(
            &p,
            &[
                "TIPO MEDIO",
                "INTERES MEDIO",
                "NIVEL MEDIO",
                "CLASE MEDIA",
                "MEDIO",
                "MEDIA",
            ],
        );
        let es_residencial = contiene_frase(&p, "RESIDENCIAL");

        // Contradicción entre niveles → ambigua.
        if (es_social && es_lujo) || (es_social && es_medio) {
            return no_reconocida;
        }

        if es_edificio_hab {
            return if es_social {
                Clasificacion {
                    costo_m2: Some("Edificios habitacionales de interés social"),
                    porcentaje: Some("Viviendas de interés social"),
                    exacta: false,
                }
            } else if es_lujo {
                Clasificacion {
                    costo_m2: Some("Edificios habitacionales de lujo"),
                    porcentaje: Some("Viviendas residenciales"),
                    exacta: false,
                }
            } else if es_medio {
                Clasificacion {
                    costo_m2: Some("Edificios habitacionales tipo medio"),
                    porcentaje: Some("Viviendas residenciales"),
                    exacta: false,
                }
            } else if es_residencial {
                Clasificacion {
                    costo_m2: None,
                    porcentaje: Some("Viviendas residenciales"),
                    exacta: false,
                }
            } else {
                no_reconocida
            };
        }

        return if es_social {
            Clasificacion {
                costo_m2: Some("Casa habitación de interés social"),
                porcentaje: Some("Viviendas de interés social"),
                exacta: false,
            }
        } else if es_lujo {
            Clasificacion {
                costo_m2: Some("Casa habitación residencial de lujo"),
                porcentaje: Some("Viviendas residenciales"),
                exacta: false,
            }
        } else if es_medio {
            Clasificacion {
                costo_m2: Some("Casa habitación tipo medio"),
                porcentaje: Some("Viviendas residenciales"),
                exacta: false,
            }
        } else if es_residencial {
            Clasificacion {
                costo_m2: None,
                porcentaje: Some("Viviendas residenciales"),
                exacta: false,
            }
        } else {
            no_reconocida
        };
    }

    // 6. Infraestructura específica (tabla de porcentaje).
    if tiene_infra {
        let pct = clasificar_infraestructura(&p);
        let costo_m2 = if tiene_urbanizacion {
            Some("Urbanizaciones")
        } else {
            None
        };
        return Clasificacion {
            costo_m2,
            porcentaje: pct,
            exacta: false,
        };
    }

    // 7. Urbanizaciones generales (cuando no especifica partida única de porcentaje).
    if tiene_urbanizacion {
        return Clasificacion {
            costo_m2: Some("Urbanizaciones"),
            porcentaje: None,
            exacta: false,
        };
    }

    // 8. Edificaciones privadas no residenciales (art. 18: porcentaje "Construcciones no residenciales").
    if let Some(m2) = clasificar_no_residencial(&p) {
        return Clasificacion {
            costo_m2: Some(m2),
            porcentaje: Some(PCT_NO_RESIDENCIAL),
            exacta: false,
        };
    }

    // 9. Edificación no residencial genérica sin subtipo específico.
    if contiene_alguna(
        &p,
        &[
            "NO RESIDENCIAL",
            "NO RESIDENCIALES",
            "EDIFICACION INDUSTRIAL",
            "EDIFICIO INDUSTRIAL",
            "CONSTRUCCION INDUSTRIAL",
        ],
    ) {
        return Clasificacion {
            costo_m2: None,
            porcentaje: Some(PCT_NO_RESIDENCIAL),
            exacta: false,
        };
    }

    no_reconocida
}

fn clasificar_infraestructura(p: &str) -> Option<&'static str> {
    // Obras con varias variantes de urbanización/vías mezcladas → no inventar un único porcentaje.
    let n_urb = usize::from(contiene_frase(p, "AGUA POTABLE"))
        + usize::from(contiene_alguna(p, &["DRENAJE", "DRENAJES", "ALCANTARILLADO"]))
        + usize::from(contiene_alguna(
            p,
            &["PAVIMENTACION", "PAVIMENTO", "ASFALTO", "ASFALTICA", "BACHEO"],
        ));
    if n_urb > 1 {
        return None;
    }

    if contiene_alguna(p, &["AEROPISTA", "AEROPISTAS", "PISTA DE ATERRIZAJE"]) {
        return Some("Aeropistas");
    }
    if contiene_alguna(p, &["PLATAFORMA MARINA", "PLATAFORMAS MARINAS"]) {
        return Some("Plataformas marinas");
    }
    if contiene_alguna(p, &["ESCOLLERA", "ESCOLLERAS"]) {
        return Some("Escolleras-obras marítimas");
    }
    if contiene_alguna(p, &["ESPIGON", "ESPIGONES"]) {
        return Some("Espigones-obras marítimas");
    }
    if contiene_alguna(p, &["MUELLE", "MUELLES"]) {
        return Some("Muelles (obra marítima)");
    }
    if contiene_frase(p, "HIDROELECTRICA") {
        return Some("Plantas hidroeléctricas");
    }
    if contiene_frase(p, "TERMOELECTRICA") {
        return Some("Plantas termoeléctricas");
    }
    if contiene_frase(p, "PETROQUIMICA") {
        return if contiene_alguna(p, &["DUCTO", "DUCTOS", "FLUIDO", "FLUIDOS"]) {
            Some("Ductos para transporte de fluidos fuera de la planta petroquímica")
        } else {
            Some("Plantas petroquímicas")
        };
    }
    if contiene_frase(p, "SIDERURGICA") {
        return Some("Plantas siderúrgicas");
    }
    if contiene_alguna(p, &["TRATAMIENTO DE AGUA", "PTAR", "POTABILIZADORA"]) {
        return Some("Plantas para tratamiento de agua");
    }
    if contiene_alguna(p, &["SUBESTACION", "SUBESTACIONES"]) {
        return Some("Subestaciones");
    }
    if contiene_alguna(
        p,
        &[
            "TRANSMISION ELECTRICA",
            "TRANSMISIONES ELECTRICAS",
            "LINEA DE TRANSMISION",
            "LINEAS DE TRANSMISION",
        ],
    ) {
        return Some("Líneas de transmisiones eléctricas");
    }
    if contiene_alguna(
        p,
        &[
            "ALUMBRADO PUBLICO",
            "CANALIZACION TELEFONICA",
            "CANALIZACIONES TELEFONICAS",
        ],
    ) {
        return Some("Alumbrado público y canalizaciones telefónicas");
    }
    if contiene_alguna(
        p,
        &[
            "CIMENTACION PROFUNDA",
            "CIMENTACIONES PROFUNDAS",
            "PILOTE",
            "PILOTES",
        ],
    ) {
        return Some("Cimentaciones profundas");
    }
    if contiene_alguna(p, &["CISTERNA", "CISTERNAS"]) {
        return Some("Cisternas");
    }
    if contiene_alguna(p, &["CANAL DE RIEGO", "CANALES DE RIEGO"]) {
        return Some("Canales de riego");
    }
    if contiene_alguna(p, &["DREN DE RIEGO", "DRENES DE RIEGO"]) {
        return Some("Drenes de riego");
    }
    if contiene_alguna(p, &["NIVELACION DE RIEGO", "NIVELACIONES DE RIEGO"]) {
        return Some("Nivelaciones de riego");
    }
    if contiene_alguna(p, &["POZO DE RIEGO", "POZOS DE RIEGO"]) {
        return Some("Pozos de riego");
    }
    if contiene_alguna(p, &["PRESA", "PRESAS", "VERTEDERO", "DIQUE"]) {
        return Some("Presas (cortinas, diques y vertederos)");
    }
    if contiene_alguna(p, &["VIADUCTO", "VIADUCTOS"]) {
        return Some("Viaductos elevados");
    }
    if contiene_alguna(p, &["VIA FERREA", "VIAS FERREAS", "FERROCARRIL", "FERROVIARIA", "FERROVIARIO"]) {
        return Some("Vías férreas");
    }
    if contiene_frase(p, "METRO") {
        return if contiene_frase(p, "ELECTROMECANICA") || contiene_frase(p, "ELECTROMECANICO") {
            Some("Metro (obra electromecánica)")
        } else if contiene_frase(p, "CIVIL") {
            Some("Metro (obra civil)")
        } else {
            None
        };
    }
    if contiene_alguna(p, &["TUNEL", "TUNELES"]) {
        return if contiene_alguna(p, &["BLANDO", "BLANDOS"]) {
            Some("Túneles (suelos blandos)")
        } else if contiene_alguna(p, &["DURO", "DUROS", "ROCA"]) {
            Some("Túneles (suelos duros)")
        } else {
            None
        };
    }
    if contiene_alguna(p, &["PUENTE", "PUENTES"]) {
        return if contiene_alguna(p, &["NO INCLUYE TERRAPLEN", "NO INCLUYE TERRAPLENES", "SIN TERRAPLEN", "SIN TERRAPLENES"]) {
            Some("Puentes (no incluye terraplenes)")
        } else if contiene_alguna(p, &["INCLUYE TERRAPLEN", "INCLUYE TERRAPLENES", "CON TERRAPLEN", "CON TERRAPLENES"]) {
            Some("Puentes (incluye terraplenes)")
        } else {
            None
        };
    }
    if contiene_alguna(p, &["TERRACERIA", "TERRACERIAS"]) {
        return Some("Terracerías");
    }
    if contiene_alguna(p, &["DUCTO", "DUCTOS", "GASODUCTO", "OLEODUCTO", "POLIDUCTO"]) {
        return Some("Ductos para transporte de fluidos fuera de la planta petroquímica");
    }
    if contiene_frase(p, "AGUA POTABLE") {
        return if contiene_frase(p, "CONTRATISTA") {
            Some("Agua potable (material contratista) urbanización")
        } else if contiene_frase(p, "PROPIETARIO") {
            Some("Agua potable (material propietario) urbanización")
        } else {
            None
        };
    }
    if contiene_alguna(p, &["DRENAJE", "DRENAJES", "ALCANTARILLADO"]) {
        return if contiene_alguna(p, &["VIA TERRESTRE", "VIAS TERRESTRES", "CARRETERA", "AUTOPISTA"]) {
            Some("Drenaje (vías terrestres)")
        } else if contiene_frase(p, "CONTRATISTA") {
            Some("Drenajes (material contratista) urbanización")
        } else if contiene_frase(p, "PROPIETARIO") {
            Some("Drenajes (material propietario) urbanización")
        } else {
            None
        };
    }
    if contiene_alguna(p, &["PAVIMENTACION", "PAVIMENTO", "ASFALTO", "ASFALTICA", "BACHEO"]) {
        return if contiene_alguna(
            p,
            &[
                "URBANIZACION",
                "URBANA",
                "URBANO",
                "CALLE",
                "CALLES",
                "AVENIDA",
                "VIALIDAD URBANA",
            ],
        ) {
            Some("Pavimentación - urbanización")
        } else if contiene_alguna(
            p,
            &["VIA TERRESTRE", "VIAS TERRESTRES", "CARRETERA", "AUTOPISTA", "CAMINO"],
        ) {
            Some("Pavimentación (vías terrestres)")
        } else {
            None
        };
    }

    None
}

fn clasificar_no_residencial(p: &str) -> Option<&'static str> {
    let tiene_oficina = contiene_alguna(p, &["OFICINA", "OFICINAS"]);
    let tiene_local = contiene_alguna(
        p,
        &[
            "LOCAL COMERCIAL",
            "LOCALES COMERCIALES",
            "COMERCIAL",
            "COMERCIALES",
            "PLAZA COMERCIAL",
            "CENTRO COMERCIAL",
            "TIENDA",
            "SUPERMERCADO",
            "RESTAURANTE",
            "FARMACIA",
        ],
    );
    if tiene_oficina && tiene_local {
        return Some("Edificios de oficinas y locales comerciales");
    }

    let tiene_nave = contiene_alguna(p, &["NAVE", "NAVES"]);
    let tiene_bodega = contiene_alguna(p, &["BODEGA", "BODEGAS", "ALMACEN", "ALMACENES", "CEDIS"]);
    let tiene_fabrica_o_taller = contiene_alguna(p, &["FABRICA", "FABRICAS", "TALLER", "TALLERES"]);

    if (tiene_nave && (tiene_bodega || tiene_fabrica_o_taller)) || tiene_fabrica_o_taller {
        return Some("Naves para fábricas, bodegas y/o talleres");
    }
    if tiene_nave {
        return Some("Naves industriales");
    }
    if tiene_bodega {
        return Some("Bodegas");
    }
    if tiene_oficina {
        return Some("Edificios de oficinas");
    }
    if tiene_local {
        return Some("Locales comerciales");
    }
    if contiene_alguna(p, &["HOTEL", "HOTELES"]) {
        return if contiene_alguna(p, &["LUJO", "PREMIUM"]) {
            Some("Hoteles de lujo")
        } else {
            Some("Hoteles")
        };
    }
    if contiene_alguna(
        p,
        &["HOSPITAL", "HOSPITALES", "CLINICA", "CLINICAS", "SANATORIO", "CENTRO MEDICO"],
    ) {
        return Some("Hospitales");
    }
    if contiene_alguna(p, &["GIMNASIO", "GIMNASIOS"]) {
        return Some("Gimnasios");
    }
    if contiene_alguna(p, &["CANCHA DE TENIS", "CANCHAS DE TENIS"]) {
        return Some("Canchas de tenis");
    }
    if contiene_alguna(p, &["PISCINA", "PISCINAS", "ALBERCA", "ALBERCAS"]) {
        return Some("Piscinas");
    }
    if contiene_alguna(p, &["CINE", "CINES", "TEATRO", "AUDITORIO"]) {
        return Some("Cines");
    }
    if contiene_alguna(p, &["TEMPLO", "TEMPLOS", "IGLESIA", "PARROQUIA", "CAPILLA"]) {
        return Some("Templos");
    }
    if contiene_alguna(p, &["GASOLINERA", "GASOLINERAS", "ESTACION DE SERVICIO"]) {
        return Some("Gasolineras");
    }
    if contiene_alguna(p, &["ESTACIONAMIENTO", "ESTACIONAMIENTOS", "APARCAMIENTO"]) {
        return Some("Estacionamientos");
    }
    if contiene_alguna(p, &["BARDA", "BARDAS", "MURO PERIMETRAL", "CERCA PERIMETRAL"]) {
        return Some("Bardas");
    }
    None
}

/// Tramo continuo de la obra que cae dentro de la vigencia de un mismo año de tabla.
struct TramoVigencia {
    anio_tabla: i32,
    inicio: NaiveDate,
    fin: NaiveDate,
    dias: i64,
    tabla: Option<&'static TablaAnual>,
}

/// Divide el intervalo `[inicio, fin]` (inclusive) según la vigencia anual de las tablas
/// (del 1 de febrero al 31 de enero siguiente).
///
/// Decisión documentada: se prorratea por **días naturales inclusive** que caen dentro de cada
/// año de tabla, en lugar de meses completos, porque una obra puede iniciar o terminar a mitad
/// de mes o cruzar el 1 de febrero (fecha exacta de cambio de tabla en el DOF).
fn partir_por_vigencia(inicio: NaiveDate, fin: NaiveDate) -> Vec<TramoVigencia> {
    let mut tramos = Vec::new();
    let mut cursor = inicio;
    while cursor <= fin {
        let anio_tabla = anio_tabla_para(cursor);
        let fin_vigencia = NaiveDate::from_ymd_opt(anio_tabla + 1, 1, 31).unwrap_or(fin);
        let tramo_fin = fin.min(fin_vigencia);
        let dias = (tramo_fin - cursor).num_days() + 1;
        let tabla = TABLAS.iter().find(|t| t.anio == anio_tabla);
        tramos.push(TramoVigencia {
            anio_tabla,
            inicio: cursor,
            fin: tramo_fin,
            dias,
            tabla,
        });
        if tramo_fin == fin {
            break;
        }
        match tramo_fin.succ_opt() {
            Some(siguiente) => cursor = siguiente,
            None => break,
        }
    }
    tramos
}

/// Calcula el importe proporcional de un tramo sin redondear hasta la suma final.
///
/// Multiplica primero (`base × tasa × días`) y divide después entre `dias_totales`
/// para conservar la máxima precisión decimal antes del redondeo final a centavos.
fn importe_proporcional(
    base: Decimal,
    tasa: Decimal,
    dias_tramo: i64,
    dias_totales: i64,
) -> Decimal {
    if dias_tramo == dias_totales {
        base * tasa
    } else {
        (base * tasa * Decimal::from(dias_tramo)) / Decimal::from(dias_totales)
    }
}

fn calcular_metodo(
    metodo: MetodoEstimacion,
    etiqueta_canonica: &'static str,
    base: Decimal,
    exacta_metodo: bool,
    dias_totales: i64,
    tramos: &[TramoVigencia],
) -> Option<ImporteEstimado> {
    let mut detalle = Vec::new();
    let mut suma_exacta = Decimal::ZERO;
    let mut dias_cubiertos: i64 = 0;

    for tramo in tramos {
        let Some(tabla) = tramo.tabla else {
            continue;
        };
        let (valor_aplicado, tasa) = match metodo {
            MetodoEstimacion::PorM2 => {
                let (_, centavos) = buscar_costo_m2(tabla, etiqueta_canonica)?;
                let costo = Decimal::new(centavos, 2);
                (costo, costo)
            }
            MetodoEstimacion::PorPorcentaje => {
                let (_, decimas) = buscar_porcentaje(tabla, etiqueta_canonica)?;
                let pct_mostrar = Decimal::new(decimas, 1);
                let factor = Decimal::new(decimas, 3);
                (pct_mostrar, factor)
            }
        };

        let importe_exacto = importe_proporcional(base, tasa, tramo.dias, dias_totales);
        suma_exacta += importe_exacto;
        dias_cubiertos += tramo.dias;
        detalle.push(DetalleTabla {
            metodo,
            anio: tabla.anio,
            acuerdo: tabla.acuerdo,
            publicacion_dof: tabla.publicacion_dof,
            dias: tramo.dias,
            valor_aplicado,
            importe_exacto,
            importe: redondear_centavos(importe_exacto),
        });
    }

    if detalle.is_empty() {
        return None;
    }

    Some(ImporteEstimado {
        total: redondear_centavos(suma_exacta),
        tipo_tabla: etiqueta_canonica,
        base_calculo: base,
        exacta: exacta_metodo,
        dias_cubiertos,
        dias_totales,
        detalle,
    })
}

fn etiqueta_obra(numero: &str) -> String {
    let limpio = numero.trim();
    if limpio.is_empty() {
        "sin número".to_string()
    } else {
        limpio.to_string()
    }
}

/// Estima la mano de obra de una obra conforme al artículo 18 del Reglamento de la construcción.
///
/// - **Obra privada (o mixta/sin clase)**: calcula por m² cuando `superficie_m2 > 1` (se descarta
///   `≤ 1 m²` porque suele capturarse `1` cuando se desconoce la superficie).
/// - **Por porcentaje**: se calcula **siempre** que `monto > 0`, también en obra privada, porque
///   los auditores del IMSS aplican ese criterio como referencia.
/// - **Varios años**: prorratea por días naturales dentro de la vigencia de cada tabla
///   (1 de febrero al 31 de enero siguiente) y suma sin redondear hasta el final (`MidpointAwayFromZero`).
/// - **Sin tabla para un año**: nunca sustituye con otro año; deja constancia en `avisos`.
pub fn estimar(obra: &ObraEstimar) -> Estimacion {
    let clasificacion = clasificar(&obra.tipo_obra, &obra.clase);
    let clase_norm = normalizar_texto(&obra.clase);
    let tipo_norm = normalizar_texto(&obra.tipo_obra);
    let num = etiqueta_obra(&obra.numero);
    let mut avisos = Vec::new();

    if obra.fin < obra.inicio {
        avisos.push(format!(
            "Obra {num}: la fecha de fin ({}) es anterior a la fecha de inicio ({}); no se puede estimar.",
            obra.fin.format("%d/%m/%Y"),
            obra.inicio.format("%d/%m/%Y")
        ));
        return Estimacion {
            numero_obra: obra.numero.clone(),
            clase: obra.clase.clone(),
            tipo_obra: obra.tipo_obra.clone(),
            clasificacion,
            por_m2: None,
            por_porcentaje: None,
            detalle: Vec::new(),
            avisos,
        };
    }

    let dias_totales = (obra.fin - obra.inicio).num_days() + 1;
    let tramos = partir_por_vigencia(obra.inicio, obra.fin);

    // Avisar por cada tramo sin tabla oficial; jamás sustituir por otro año en silencio.
    let mut hay_sin_tabla = false;
    let mut hay_con_tabla = false;
    for tramo in &tramos {
        if tramo.tabla.is_some() {
            hay_con_tabla = true;
        } else {
            hay_sin_tabla = true;
            avisos.push(format!(
                "Obra {num}: no hay tabla oficial del IMSS cargada para el año {} (del {} al {}, {} días). No se sustituyó por otro año.",
                tramo.anio_tabla,
                tramo.inicio.format("%d/%m/%Y"),
                tramo.fin.format("%d/%m/%Y"),
                tramo.dias
            ));
        }
    }
    if hay_sin_tabla && hay_con_tabla {
        let dias_cubiertos: i64 = tramos
            .iter()
            .filter(|t| t.tabla.is_some())
            .map(|t| t.dias)
            .sum();
        avisos.push(format!(
            "Obra {num}: la estimación es parcial porque solo cubre {dias_cubiertos} de {dias_totales} días con tabla vigente."
        ));
    }

    // Avisos de clasificación.
    let no_reconocida = clasificacion.costo_m2.is_none() && clasificacion.porcentaje.is_none();
    if no_reconocida {
        let texto_tipo = obra.tipo_obra.trim();
        if texto_tipo.is_empty() {
            avisos.push(format!(
                "Obra {num}: no se capturó el tipo de obra. Revisa la clasificación manualmente."
            ));
        } else {
            avisos.push(format!(
                "Obra {num}: no se reconoció el tipo de obra \"{texto_tipo}\". Revisa la clasificación manualmente."
            ));
        }
    } else if !clasificacion.exacta {
        avisos.push(format!(
            "Obra {num}: la clasificación de \"{}\" no es exacta; se asignó por palabras clave o asimilación.",
            obra.tipo_obra.trim()
        ));
    }

    let exacta_m2 = buscar_exacta_m2_en_catalogo(&tipo_norm).is_some();
    let exacta_pct = buscar_exacta_pct_en_catalogo(&tipo_norm).is_some();
    let es_publica = es_clase_publica(&clase_norm);

    // Cálculo por m² (obra privada, mixta o sin clase especificada).
    let por_m2 = if es_publica {
        if obra.superficie_m2 > Decimal::ZERO && obra.superficie_m2 <= Decimal::ONE {
            avisos.push(format!(
                "Obra {num}: superficie registrada de {} m² (≤ 1 m²); no se usa para estimar por m².",
                formatear_numero_2dp(obra.superficie_m2)
            ));
        }
        None
    } else if obra.superficie_m2 <= Decimal::ONE {
        if obra.superficie_m2 > Decimal::ZERO {
            avisos.push(format!(
                "Obra {num}: superficie registrada de {} m² (≤ 1 m²); no se calcula por m² porque suele registrarse 1 m² cuando se desconoce el dato.",
                formatear_numero_2dp(obra.superficie_m2)
            ));
        } else {
            avisos.push(format!(
                "Obra {num}: sin superficie mayor a 1 m²; no se calcula por m²."
            ));
        }
        None
    } else if let Some(etiqueta_m2) = clasificacion.costo_m2 {
        calcular_metodo(
            MetodoEstimacion::PorM2,
            etiqueta_m2,
            obra.superficie_m2,
            exacta_m2,
            dias_totales,
            &tramos,
        )
    } else {
        if !no_reconocida {
            avisos.push(format!(
                "Obra {num}: el tipo de obra \"{}\" no tiene costo por m² en la tabla oficial.",
                obra.tipo_obra.trim()
            ));
        }
        None
    };

    // Cálculo por porcentaje: SIEMPRE que haya monto, también en obra privada.
    let por_porcentaje = if obra.monto <= Decimal::ZERO {
        avisos.push(format!(
            "Obra {num}: monto en cero o no capturado; no se calcula por porcentaje."
        ));
        None
    } else if let Some(etiqueta_pct) = clasificacion.porcentaje {
        if etiqueta_pct == PCT_NO_RESIDENCIAL && !exacta_pct && clasificacion.exacta {
            avisos.push(format!(
                "Obra {num}: para el cálculo por porcentaje se asimiló a «{PCT_NO_RESIDENCIAL}» (art. 18 del Reglamento)."
            ));
        }
        calcular_metodo(
            MetodoEstimacion::PorPorcentaje,
            etiqueta_pct,
            obra.monto,
            exacta_pct,
            dias_totales,
            &tramos,
        )
    } else {
        if !no_reconocida {
            avisos.push(format!(
                "Obra {num}: el tipo de obra \"{}\" no tiene un porcentaje único aplicable en la tabla oficial.",
                obra.tipo_obra.trim()
            ));
        }
        None
    };

    let mut detalle = Vec::new();
    if let Some(ref est) = por_m2 {
        detalle.extend(est.detalle.iter().cloned());
    }
    if let Some(ref est) = por_porcentaje {
        detalle.extend(est.detalle.iter().cloned());
    }

    Estimacion {
        numero_obra: obra.numero.clone(),
        clase: obra.clase.clone(),
        tipo_obra: obra.tipo_obra.clone(),
        clasificacion,
        por_m2,
        por_porcentaje,
        detalle,
        avisos,
    }
}

fn construir_resumen_regla(metodo: MetodoEstimacion, incluidos: &[&ImporteEstimado]) -> String {
    if incluidos.len() == 1 {
        let est = incluidos[0];
        let parcial = if est.dias_cubiertos < est.dias_totales {
            format!(", parcial {}/{} días", est.dias_cubiertos, est.dias_totales)
        } else {
            String::new()
        };
        match metodo {
            MetodoEstimacion::PorPorcentaje => {
                if est.detalle.len() == 1 {
                    let d = &est.detalle[0];
                    format!(
                        "{} de {}, \"{}\"{parcial}",
                        formatear_porcentaje(d.valor_aplicado),
                        formatear_pesos(est.base_calculo),
                        est.tipo_tabla
                    )
                } else {
                    format!(
                        "\"{}\", {} años de tabla sobre {}{parcial}",
                        est.tipo_tabla,
                        est.detalle.len(),
                        formatear_pesos(est.base_calculo)
                    )
                }
            }
            MetodoEstimacion::PorM2 => {
                if est.detalle.len() == 1 {
                    let d = &est.detalle[0];
                    format!(
                        "{} m² a {}/m², \"{}\"{parcial}",
                        formatear_numero_2dp(est.base_calculo),
                        formatear_pesos(d.valor_aplicado),
                        est.tipo_tabla
                    )
                } else {
                    format!(
                        "{} m², \"{}\", {} años de tabla{parcial}",
                        formatear_numero_2dp(est.base_calculo),
                        est.tipo_tabla,
                        est.detalle.len()
                    )
                }
            }
        }
    } else {
        format!("{} obras estimadas", incluidos.len())
    }
}

fn comparar_un_metodo(
    metodo: MetodoEstimacion,
    incluidos: &[&ImporteEstimado],
    total_obras: usize,
    base_pagada: Decimal,
    base_diferencias: Decimal,
    base_cubierta: Decimal,
) -> Option<ComparacionMetodo> {
    if incluidos.is_empty() {
        return None;
    }

    let estimado = redondear_centavos(incluidos.iter().map(|e| e.total).sum());
    let faltante = redondear_centavos(estimado - base_pagada - base_diferencias);
    let proporcion = if estimado > Decimal::ZERO {
        Some(base_cubierta / estimado)
    } else {
        None
    };
    let alcanza = base_cubierta >= estimado;
    let obras_omitidas = total_obras.saturating_sub(incluidos.len());
    let resumen_regla = construir_resumen_regla(metodo, incluidos);

    Some(ComparacionMetodo {
        metodo,
        estimado,
        faltante,
        proporcion,
        alcanza,
        obras_incluidas: incluidos.len(),
        obras_omitidas,
        resumen_regla,
    })
}

/// Compara la base ya cubierta (`base_pagada + base_diferencias + base_omitida`) contra
/// las estimaciones del IMSS por m² y por porcentaje.
///
/// Para cada método calcula:
/// - `faltante = estimado − base_pagada − base_diferencias` (base omitida presuntiva).
/// - `proporcion = base_cubierta / estimado`.
pub fn comparar(
    estimaciones: &[Estimacion],
    base_pagada: Decimal,
    base_diferencias: Decimal,
    base_omitida: Decimal,
) -> Comparacion {
    let base_pagada = redondear_centavos(base_pagada);
    let base_diferencias = redondear_centavos(base_diferencias);
    let base_omitida = redondear_centavos(base_omitida);
    let base_cubierta = redondear_centavos(base_pagada + base_diferencias + base_omitida);

    let mut incluidos_m2 = Vec::new();
    let mut incluidos_pct = Vec::new();
    let mut obras_no_exactas = Vec::new();
    let mut obras_no_reconocidas = Vec::new();
    let mut avisos_estimacion = Vec::new();

    for est in estimaciones {
        if let Some(ref m2) = est.por_m2 {
            incluidos_m2.push(m2);
        }
        if let Some(ref pct) = est.por_porcentaje {
            incluidos_pct.push(pct);
        }

        let no_reconocida =
            est.clasificacion.costo_m2.is_none() && est.clasificacion.porcentaje.is_none();
        if no_reconocida {
            obras_no_reconocidas.push(etiqueta_obra(&est.numero_obra));
        } else if !est.clasificacion.exacta {
            obras_no_exactas.push(etiqueta_obra(&est.numero_obra));
        }

        // Conserva avisos operativos distintos a los de clasificación (ya resumidos arriba).
        for aviso in &est.avisos {
            let es_clasif_resumido = aviso.contains("no se reconoció el tipo de obra")
                || aviso.contains("no se capturó el tipo de obra")
                || aviso.contains("no es exacta");
            if !es_clasif_resumido {
                avisos_estimacion.push(aviso.clone());
            }
        }
    }

    let por_m2 = comparar_un_metodo(
        MetodoEstimacion::PorM2,
        &incluidos_m2,
        estimaciones.len(),
        base_pagada,
        base_diferencias,
        base_cubierta,
    );
    let por_porcentaje = comparar_un_metodo(
        MetodoEstimacion::PorPorcentaje,
        &incluidos_pct,
        estimaciones.len(),
        base_pagada,
        base_diferencias,
        base_cubierta,
    );

    Comparacion {
        base_pagada,
        base_diferencias,
        base_omitida,
        base_cubierta,
        total_obras: estimaciones.len(),
        por_m2,
        por_porcentaje,
        obras_no_exactas,
        obras_no_reconocidas,
        avisos_estimacion,
    }
}

impl Comparacion {
    /// Redacta avisos informativos en español claro. No bloquea ninguna operación.
    pub fn avisos(&self) -> Vec<String> {
        let mut salida = Vec::new();
        let cubierta_txt = formatear_pesos(self.base_cubierta);

        for cmp in [&self.por_porcentaje, &self.por_m2].into_iter().flatten() {
            let nombre_metodo = match cmp.metodo {
                MetodoEstimacion::PorPorcentaje => "porcentaje",
                MetodoEstimacion::PorM2 => "m²",
            };
            let estimado_txt = formatear_pesos(cmp.estimado);
            let sufijo_omitidas = if cmp.obras_omitidas > 0 {
                format!(
                    "; {} obra(s) sin estimación por {nombre_metodo}",
                    cmp.obras_omitidas
                )
            } else {
                String::new()
            };

            if cmp.alcanza {
                let pct_txt = cmp
                    .proporcion
                    .map(|p| formatear_porcentaje(p * Decimal::from(100)))
                    .unwrap_or_else(|| "100.0 %".to_string());
                salida.push(format!(
                    "La base de la corrección ({cubierta_txt}) alcanza la estimación del IMSS por {nombre_metodo} ({estimado_txt}; {pct_txt} de lo estimado{sufijo_omitidas})."
                ));
            } else {
                let faltante_positivo = cmp.faltante.max(Decimal::ZERO);
                salida.push(format!(
                    "La base de la corrección ({cubierta_txt}) queda debajo de lo que el IMSS estimaría con su tabla: {estimado_txt} por {nombre_metodo} ({}{sufijo_omitidas}). El IMSS podría determinar una base omitida de {}.",
                    cmp.resumen_regla,
                    formatear_pesos(faltante_positivo)
                ));
            }
        }

        if !self.obras_no_reconocidas.is_empty() {
            salida.push(format!(
                "No se reconoció el tipo de obra en: {}. Revisa su clasificación manualmente.",
                self.obras_no_reconocidas.join(", ")
            ));
        }
        if !self.obras_no_exactas.is_empty() {
            salida.push(format!(
                "La clasificación no es exacta (palabras clave o asimilación) en: {}. Conviene confirmarla.",
                self.obras_no_exactas.join(", ")
            ));
        }

        salida.extend(self.avisos_estimacion.iter().cloned());
        salida
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn fecha(a: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(a, m, d).expect("fecha válida")
    }

    fn obra(
        numero: &str,
        clase: &str,
        tipo_obra: &str,
        inicio: NaiveDate,
        fin: NaiveDate,
        superficie_m2: Decimal,
        monto: Decimal,
    ) -> ObraEstimar {
        ObraEstimar {
            numero: numero.to_string(),
            clase: clase.to_string(),
            tipo_obra: tipo_obra.to_string(),
            inicio,
            fin,
            superficie_m2,
            monto,
        }
    }

    #[test]
    fn integridad_tablas_28_y_45_sin_repetidos() {
        assert!(!TABLAS.is_empty());
        for tabla in TABLAS {
            assert_eq!(
                tabla.costo_m2_centavos.len(),
                28,
                "costo_m2 de {} debe tener 28 tipos",
                tabla.anio
            );
            assert_eq!(
                tabla.porcentaje_decimas.len(),
                45,
                "porcentaje de {} debe tener 45 tipos",
                tabla.anio
            );

            let mut vistos_m2 = HashSet::new();
            for &(nombre, centavos) in tabla.costo_m2_centavos {
                assert!(centavos > 0, "costo_m2 no positivo en {}: {nombre}", tabla.anio);
                let clave = normalizar_texto(nombre);
                assert!(
                    vistos_m2.insert(clave),
                    "tipo m² repetido en {}: {nombre}",
                    tabla.anio
                );
            }

            let mut vistos_pct = HashSet::new();
            for &(nombre, decimas) in tabla.porcentaje_decimas {
                assert!(decimas > 0, "porcentaje no positivo en {}: {nombre}", tabla.anio);
                let clave = normalizar_texto(nombre);
                assert!(
                    vistos_pct.insert(clave),
                    "tipo porcentaje repetido en {}: {nombre}",
                    tabla.anio
                );
            }
        }
    }

    #[test]
    fn alias_escuela_metalica_existe_en_todos_los_anios() {
        for tabla in TABLAS {
            assert!(
                buscar_porcentaje(tabla, PCT_ESCUELA_METALICA_PLURAL).is_some(),
                "falta escuela metálica en {}",
                tabla.anio
            );
        }
    }

    #[test]
    fn tabla_vigente_enero_usa_anio_anterior_y_fuera_de_rango_es_none() {
        assert!(tabla_vigente(fecha(2024, 1, 31)).is_none());
        assert_eq!(tabla_vigente(fecha(2024, 2, 1)).map(|t| t.anio), Some(2024));
        assert_eq!(tabla_vigente(fecha(2025, 1, 15)).map(|t| t.anio), Some(2024));
        assert_eq!(tabla_vigente(fecha(2025, 1, 31)).map(|t| t.anio), Some(2024));
        assert_eq!(tabla_vigente(fecha(2025, 2, 1)).map(|t| t.anio), Some(2025));
        assert_eq!(tabla_vigente(fecha(2026, 1, 31)).map(|t| t.anio), Some(2025));
        assert_eq!(tabla_vigente(fecha(2026, 2, 1)).map(|t| t.anio), Some(2026));
        assert_eq!(tabla_vigente(fecha(2027, 1, 31)).map(|t| t.anio), Some(2026));
        assert!(tabla_vigente(fecha(2027, 2, 1)).is_none());
    }

    #[test]
    fn clasificar_exacto_asimilado_y_desconocido() {
        // Exactos (ignorando acentos, signos y espacios repetidos).
        let c1 = clasificar("  escuelas de   estructura metálica! ", "PUBLICA");
        assert_eq!(c1.costo_m2, Some("Escuelas de estructura metálica"));
        assert_eq!(c1.porcentaje, Some("Escuelas de estructura metálica"));
        assert!(c1.exacta);

        // Singular de 2024/2025 también resuelve como exacto.
        let c1b = clasificar("Escuela de estructura metalica", "PUBLICA");
        assert_eq!(c1b.porcentaje, Some("Escuelas de estructura metálica"));
        assert!(c1b.exacta);

        let c2 = clasificar("pavimentacion (vias terrestres)", "PUBLICA");
        assert_eq!(c2.costo_m2, None);
        assert_eq!(c2.porcentaje, Some("Pavimentación (vías terrestres)"));
        assert!(c2.exacta);

        let c3 = clasificar("Bodegas", "PRIVADA");
        assert_eq!(c3.costo_m2, Some("Bodegas"));
        assert_eq!(c3.porcentaje, Some("Construcciones no residenciales"));
        assert!(c3.exacta);

        // Asimilados / palabras clave.
        let c4 = clasificar("Construcción de clínica privada", "PRIVADA");
        assert_eq!(c4.costo_m2, Some("Hospitales"));
        assert_eq!(c4.porcentaje, Some("Construcciones no residenciales"));
        assert!(!c4.exacta);

        let c5 = clasificar("Construcción de nave industrial", "PRIVADA");
        assert_eq!(c5.costo_m2, Some("Naves industriales"));
        assert_eq!(c5.porcentaje, Some("Construcciones no residenciales"));
        assert!(!c5.exacta);

        let c6 = clasificar("Casa habitación de interés social en lote", "PRIVADA");
        assert_eq!(c6.costo_m2, Some("Casa habitación de interés social"));
        assert_eq!(c6.porcentaje, Some("Viviendas de interés social"));
        assert!(!c6.exacta);

        let c7 = clasificar("Remodelación de escuela primaria", "PUBLICA");
        assert_eq!(c7.costo_m2, Some("Remodelaciones"));
        assert_eq!(c7.porcentaje, Some("Remodelaciones de escuelas"));
        assert!(!c7.exacta);

        let c8 = clasificar("Edificación no residencial", "PRIVADA");
        assert_eq!(c8.costo_m2, None);
        assert_eq!(c8.porcentaje, Some("Construcciones no residenciales"));
        assert!(!c8.exacta);

        // Desconocidos o ambiguos: no inventar.
        let d1 = clasificar("Trabajos diversos de prueba", "PRIVADA");
        assert_eq!(d1, Clasificacion { costo_m2: None, porcentaje: None, exacta: false });

        let d2 = clasificar("Construcción de casa habitación", "PRIVADA");
        assert_eq!(d2, Clasificacion { costo_m2: None, porcentaje: None, exacta: false });

        let d3 = clasificar("Bodega y pavimentación", "PRIVADA");
        assert_eq!(d3, Clasificacion { costo_m2: None, porcentaje: None, exacta: false });

        let d4 = clasificar("Construcción de puente", "PUBLICA");
        assert_eq!(d4, Clasificacion { costo_m2: None, porcentaje: None, exacta: false });

        let d5 = clasificar("", "PRIVADA");
        assert_eq!(d5, Clasificacion { costo_m2: None, porcentaje: None, exacta: false });
    }

    #[test]
    fn estimar_privada_500_m2_monto_cero() {
        // 2025: Naves industriales = $1,094.00/m²; 500 × 1,094.00 = $547,000.00.
        let o = obra(
            "C9000001",
            "PRIVADA",
            "Naves industriales",
            fecha(2025, 3, 1),
            fecha(2025, 8, 31),
            Decimal::from(500),
            Decimal::ZERO,
        );
        let est = estimar(&o);
        let m2 = est.por_m2.expect("debe estimar por m²");
        assert_eq!(m2.total, Decimal::new(54700000, 2));
        assert_eq!(m2.dias_cubiertos, 184);
        assert_eq!(m2.dias_totales, 184);
        assert_eq!(m2.detalle[0].anio, 2025);
        assert_eq!(m2.detalle[0].acuerdo, "ACDO.AS2.HCT.280125/22.P.DIR");
        assert!(est.por_porcentaje.is_none());
        assert!(est.avisos.iter().any(|a| a.contains("monto en cero")));
    }

    #[test]
    fn estimar_privada_1_m2_con_monto_usa_solo_porcentaje() {
        // 2026: Bodegas asimilada a Construcciones no residenciales (29.5 %).
        // 2,000,000.00 × 0.295 = 590,000.00.
        let o = obra(
            "C9000002",
            "PRIVADA",
            "Bodegas",
            fecha(2026, 3, 1),
            fecha(2026, 6, 30),
            Decimal::ONE,
            Decimal::from(2_000_000),
        );
        let est = estimar(&o);
        assert!(est.por_m2.is_none());
        let pct = est.por_porcentaje.expect("debe estimar por porcentaje");
        assert_eq!(pct.tipo_tabla, "Construcciones no residenciales");
        assert_eq!(pct.total, Decimal::new(59000000, 2));
        assert!(!pct.exacta);
        assert!(est.avisos.iter().any(|a| a.contains("1.00 m²")));
        assert!(est.avisos.iter().any(|a| a.contains("Construcciones no residenciales")));
    }

    #[test]
    fn estimar_publica_porcentaje_exacto_y_escuela_metalica_cruzando_anios() {
        // 2025: Pavimentación (vías terrestres) = 10.0 %; 4,500,000 × 0.10 = 450,000.00.
        let o = obra(
            "C9000003",
            "PUBLICA",
            "Pavimentación (vías terrestres)",
            fecha(2025, 4, 1),
            fecha(2025, 10, 31),
            Decimal::ZERO,
            Decimal::from(4_500_000),
        );
        let est = estimar(&o);
        assert!(est.por_m2.is_none());
        let pct = est.por_porcentaje.expect("debe estimar por porcentaje");
        assert_eq!(pct.total, Decimal::new(45000000, 2));
        assert!(pct.exacta);

        // Escuela de estructura metálica (12.0 %) cruzando 2025 (singular) y 2026 (plural).
        let o2 = obra(
            "C9000004",
            "PUBLICA",
            "Escuelas de estructura metálica",
            fecha(2026, 1, 1),
            fecha(2026, 3, 1),
            Decimal::ZERO,
            Decimal::from(1_000_000),
        );
        let est2 = estimar(&o2);
        let pct2 = est2.por_porcentaje.expect("debe encontrar ambos años");
        assert_eq!(pct2.detalle.len(), 2);
        assert_eq!(pct2.total, Decimal::new(12000000, 2));
    }

    #[test]
    fn estimar_dos_anios_y_suma_sin_redondeo_intermedio() {
        // Caso exacto: 2025-01-01..=2025-01-31 (31 d, tabla 2024: 1050) +
        // 2025-02-01..=2025-03-31 (59 d, tabla 2025: 1094) = 90 d.
        // 900 × 1050 × 31 / 90 = 325,500.00; 900 × 1094 × 59 / 90 = 645,460.00; total = 970,960.00.
        let o = obra(
            "C9000005",
            "PRIVADA",
            "Naves industriales",
            fecha(2025, 1, 1),
            fecha(2025, 3, 31),
            Decimal::from(900),
            Decimal::ZERO,
        );
        let est = estimar(&o);
        let m2 = est.por_m2.expect("debe estimar por m²");
        assert_eq!(m2.detalle.len(), 2);
        assert_eq!(m2.detalle[0].anio, 2024);
        assert_eq!(m2.detalle[0].dias, 31);
        assert_eq!(m2.detalle[1].anio, 2025);
        assert_eq!(m2.detalle[1].dias, 59);
        assert_eq!(m2.total, Decimal::new(97096000, 2));

        // Caso que demuestra suma sin redondear antes del final:
        // Bardas: 2024 = 532.00 (1 día), 2025 = 554.00 (2 días), sup = 100 m².
        // 53,200/3 = 17,733.3333... + 110,800/3 = 36,933.3333... = 164,000/3 = 54,666.6666... → 54,666.67.
        // (Redondear cada tramo primero daría 54,666.66).
        let o2 = obra(
            "C9000006",
            "PRIVADA",
            "Bardas",
            fecha(2025, 1, 31),
            fecha(2025, 2, 2),
            Decimal::from(100),
            Decimal::ZERO,
        );
        let est2 = estimar(&o2);
        assert_eq!(est2.por_m2.expect("estimación").total, Decimal::new(5466667, 2));
    }

    #[test]
    fn estimar_tres_anios_con_enero() {
        // 2025-01-01..=2025-01-31: 31 d (tabla 2024, Bodegas = 705) → 21,855.00
        // 2025-02-01..=2026-01-31: 365 d (tabla 2025, Bodegas = 735) → 268,275.00
        // 2026-02-01..=2026-03-31: 59 d (tabla 2026, Bodegas = 762) → 44,958.00
        // Total días = 455; con superficie = 455 m² → 335,088.00.
        let o = obra(
            "C9000007",
            "PRIVADA",
            "Bodegas",
            fecha(2025, 1, 1),
            fecha(2026, 3, 31),
            Decimal::from(455),
            Decimal::ZERO,
        );
        let est = estimar(&o);
        let m2 = est.por_m2.expect("debe estimar los 3 años");
        assert_eq!(m2.detalle.len(), 3);
        assert_eq!(m2.detalle[0].anio, 2024);
        assert_eq!(m2.detalle[0].dias, 31);
        assert_eq!(m2.detalle[1].anio, 2025);
        assert_eq!(m2.detalle[1].dias, 365);
        assert_eq!(m2.detalle[2].anio, 2026);
        assert_eq!(m2.detalle[2].dias, 59);
        assert_eq!(m2.total, Decimal::new(33508800, 2));
    }

    #[test]
    fn estimar_fecha_sin_tabla_y_parcial() {
        let o = obra(
            "C9000008",
            "PRIVADA",
            "Bodegas",
            fecha(2023, 6, 1),
            fecha(2023, 12, 31),
            Decimal::from(500),
            Decimal::from(1_000_000),
        );
        let est = estimar(&o);
        assert!(est.por_m2.is_none());
        assert!(est.por_porcentaje.is_none());
        assert!(est.avisos.iter().any(|a| a.contains("2023") && a.contains("No se sustituyó")));

        // Parcial: 2024-01-15..=2024-01-31 (17 d sin tabla 2023) + 2024-02-01..=2024-02-15 (15 d tabla 2024).
        // Total = 32 d; sup = 32 m²; Bardas 2024 = 532 → 32 × 532 × 15 / 32 = 7,980.00.
        let o2 = obra(
            "C9000009",
            "PRIVADA",
            "Bardas",
            fecha(2024, 1, 15),
            fecha(2024, 2, 15),
            Decimal::from(32),
            Decimal::ZERO,
        );
        let est2 = estimar(&o2);
        let m2 = est2.por_m2.expect("debe estimar el tramo cubierto");
        assert_eq!(m2.total, Decimal::new(798000, 2));
        assert_eq!(m2.dias_cubiertos, 15);
        assert_eq!(m2.dias_totales, 32);
        assert!(est2.avisos.iter().any(|a| a.contains("2023")));
        assert!(est2.avisos.iter().any(|a| a.contains("parcial")));
    }

    #[test]
    fn estimar_fechas_invertidas() {
        let o = obra(
            "C9000010",
            "PRIVADA",
            "Bodegas",
            fecha(2025, 10, 1),
            fecha(2025, 5, 1),
            Decimal::from(500),
            Decimal::from(1_000_000),
        );
        let est = estimar(&o);
        assert!(est.por_m2.is_none());
        assert!(est.por_porcentaje.is_none());
        assert!(est.avisos.iter().any(|a| a.contains("anterior a la fecha de inicio")));
    }

    #[test]
    fn comparar_insuficiente_suficiente_y_avisos() {
        // Obra de prueba: $1,000,000 × 29.5 % = $295,000.00.
        let o = obra(
            "C9000011",
            "PRIVADA",
            "Edificación no residencial",
            fecha(2026, 3, 1),
            fecha(2026, 6, 30),
            Decimal::ONE,
            Decimal::from(1_000_000),
        );
        let est = estimar(&o);

        // Insuficiente: cubierta = 100,000 + 20,000 + 50,000 = 170,000.00; faltante = 175,000.00.
        let cmp = comparar(
            std::slice::from_ref(&est),
            Decimal::from(100_000),
            Decimal::from(20_000),
            Decimal::from(50_000),
        );
        assert_eq!(cmp.base_cubierta, Decimal::new(17000000, 2));
        let pct = cmp.por_porcentaje.as_ref().expect("comparación por porcentaje");
        assert!(!pct.alcanza);
        assert_eq!(pct.faltante, Decimal::new(17500000, 2));

        let avisos = cmp.avisos();
        assert!(avisos[0].contains("$170,000.00"));
        assert!(avisos[0].contains("$295,000.00"));
        assert!(avisos[0].contains("29.5 %"));
        assert!(avisos[0].contains("$1,000,000.00"));
        assert!(avisos[0].contains("Construcciones no residenciales"));
        assert!(avisos[0].contains("$175,000.00"));
        assert!(avisos.iter().any(|a| a.contains("no es exacta")));

        // Suficiente: cubierta = 310,000.00 >= 295,000.00 (no muestra importe negativo).
        let cmp_ok = comparar(
            &[est],
            Decimal::from(250_000),
            Decimal::from(60_000),
            Decimal::ZERO,
        );
        let pct_ok = cmp_ok.por_porcentaje.as_ref().expect("comparación por porcentaje");
        assert!(pct_ok.alcanza);
        let avisos_ok = cmp_ok.avisos();
        assert!(avisos_ok[0].contains("alcanza la estimación"));
        assert!(!avisos_ok[0].contains('-'));

        // Desconocido pide revisar clasificación.
        let o_desc = obra(
            "C9000012",
            "PRIVADA",
            "Obra genérica desconocida",
            fecha(2026, 3, 1),
            fecha(2026, 4, 30),
            Decimal::from(200),
            Decimal::from(500_000),
        );
        let cmp_desc = comparar(&[estimar(&o_desc)], Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
        assert!(cmp_desc.avisos().iter().any(|a| a.contains("No se reconoció el tipo de obra")));
    }
}
