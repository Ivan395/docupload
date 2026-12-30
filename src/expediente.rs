//! Lista de control y armado del expediente de la revisión.
//!
//! Este módulo es puro salvo por la lectura/escritura de marcas locales en `sync_estado`
//! (`lista_control:<uuid>`) y la exportación física del expediente con `Relacion_de_anexos.docx`.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use uuid::Uuid;

use crate::corp02_escrito::{
    empaquetar_docx, escribir_tabla, espaciado_para, fin_documento_xml, inicio_documento_xml,
    parrafo, parrafo_vacio, parrafo_vineta, AlineacionCelda, Cierre, ColumnaTabla,
};
use crate::db::corp02_datos::{guardar_json, leer_json};
use crate::db::local::Client;
use crate::documentos::{
    self, DocumentoInfo, TipoDocumento, TipoDocumentoCliente, TipoDocumentoRevision,
};

/// Carpeta para los documentos que no coinciden con ningún renglón de la lista de control.
pub const CARPETA_OTROS: &str = "07_Otros";

/// Prefijo de la clave local en `sync_estado` para las marcas manuales por revisión.
const PREFIJO_CLAVE_MARCAS: &str = "lista_control:";

/// Nombre del archivo Word con la relación de anexos generada en la raíz del expediente.
const NOMBRE_RELACION_ANEXOS: &str = "Relacion_de_anexos.docx";

/// Etapas de la lista de control del expediente.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EtapaControl {
    Solicitud,
    Movimientos,
    Entrega,
    Construccion,
    Complementaria,
    Conclusion,
}

impl EtapaControl {
    /// Etiqueta legible en español para la interfaz.
    pub fn etiqueta(self) -> &'static str {
        match self {
            Self::Solicitud => "1. Solicitud (CORP-01)",
            Self::Movimientos => "2. Movimientos afiliatorios",
            Self::Entrega => "3. Entrega (CORP-02)",
            Self::Construccion => "4. Documentos de construcción",
            Self::Complementaria => "5. Complementaria",
            Self::Conclusion => "6. Conclusión",
        }
    }

    /// Nombre de carpeta ASCII dentro del expediente armado.
    pub fn carpeta(self) -> &'static str {
        match self {
            Self::Solicitud => "01_Solicitud",
            Self::Movimientos => "02_Movimientos",
            Self::Entrega => "03_Entrega",
            Self::Construccion => "04_Construccion",
            Self::Complementaria => "05_Complementaria",
            Self::Conclusion => "06_Conclusion",
        }
    }
}

/// Definición estática de un renglón de la lista de control.
#[derive(Debug, Clone, Copy)]
pub struct ItemControl {
    pub id: &'static str,
    pub etapa: EtapaControl,
    pub nombre: &'static str,
    pub en_su_caso: bool,
    /// Tipos de documento permitidos; si está vacío no restringe por tipo.
    pub donde: &'static [TipoDocumento],
    /// Alternativas de coincidencia: una alternativa coincide si TODAS sus palabras aparecen
    /// como palabras completas en el nombre normalizado. Vacío coincide con cualquier nombre.
    pub palabras: &'static [&'static [&'static str]],
    /// Palabras que descartan la coincidencia (p. ej. el escrito que acompaña al formato).
    pub excluye: &'static [&'static str],
}

const SOLICITUD_Y_OTROS: &[TipoDocumento] = &[
    TipoDocumento::Revision(TipoDocumentoRevision::Solicitud),
    TipoDocumento::Revision(TipoDocumentoRevision::Otros),
];
const DOMICILIO_DONDE: &[TipoDocumento] = &[
    TipoDocumento::Revision(TipoDocumentoRevision::Solicitud),
    TipoDocumento::Revision(TipoDocumentoRevision::Entrega),
    TipoDocumento::Revision(TipoDocumentoRevision::Otros),
    TipoDocumento::Cliente(TipoDocumentoCliente::Otros),
];
const MOVIMIENTOS_Y_OTROS: &[TipoDocumento] = &[
    TipoDocumento::Revision(TipoDocumentoRevision::Movimientos),
    TipoDocumento::Revision(TipoDocumentoRevision::Otros),
];
const ENTREGA_Y_OTROS: &[TipoDocumento] = &[
    TipoDocumento::Revision(TipoDocumentoRevision::Entrega),
    TipoDocumento::Revision(TipoDocumentoRevision::Otros),
];
const AVISOS_AFILIATORIOS_DONDE: &[TipoDocumento] = &[
    TipoDocumento::Revision(TipoDocumentoRevision::Entrega),
    TipoDocumento::Revision(TipoDocumentoRevision::Movimientos),
    TipoDocumento::Revision(TipoDocumentoRevision::Otros),
];
const ENTREGA_COMP_OTROS: &[TipoDocumento] = &[
    TipoDocumento::Revision(TipoDocumentoRevision::Entrega),
    TipoDocumento::Revision(TipoDocumentoRevision::Complementaria),
    TipoDocumento::Revision(TipoDocumentoRevision::Otros),
];
const COMPLEMENTARIA_Y_OTROS: &[TipoDocumento] = &[
    TipoDocumento::Revision(TipoDocumentoRevision::Complementaria),
    TipoDocumento::Revision(TipoDocumentoRevision::Otros),
];

/// Renglones de la lista de control en el orden oficial del expediente.
pub const ITEMS: &[ItemControl] = &[
    // 1. Solicitud (CORP-01)
    ItemControl {
        id: "solicitud_corp01",
        etapa: EtapaControl::Solicitud,
        nombre: "Solicitud CORP-01",
        en_su_caso: false,
        donde: SOLICITUD_Y_OTROS,
        palabras: &[&["corp", "01"], &["corp01"]],
        excluye: &["escrito"],
    },
    ItemControl {
        id: "tarjeta_identificacion_patronal",
        etapa: EtapaControl::Solicitud,
        nombre: "Tarjeta de identificación patronal",
        en_su_caso: false,
        donde: &[TipoDocumento::Cliente(TipoDocumentoCliente::TarjetaPatronal)],
        palabras: &[],
        excluye: &[],
    },
    ItemControl {
        id: "identificacion_oficial",
        etapa: EtapaControl::Solicitud,
        nombre: "Identificación oficial vigente",
        en_su_caso: false,
        donde: &[TipoDocumento::Cliente(TipoDocumentoCliente::Identificacion)],
        palabras: &[],
        excluye: &[],
    },
    ItemControl {
        id: "acta_constitutiva",
        etapa: EtapaControl::Solicitud,
        nombre: "Acta o escritura constitutiva",
        en_su_caso: false,
        donde: &[TipoDocumento::Cliente(TipoDocumentoCliente::Acta)],
        palabras: &[],
        excluye: &[],
    },
    ItemControl {
        id: "poder_notarial",
        etapa: EtapaControl::Solicitud,
        nombre: "Poder notarial del representante",
        en_su_caso: true,
        donde: &[TipoDocumento::Cliente(TipoDocumentoCliente::Poder)],
        palabras: &[],
        excluye: &[],
    },
    ItemControl {
        id: "aviso_cambio_domicilio",
        etapa: EtapaControl::Solicitud,
        nombre: "Aviso de cambio de domicilio",
        en_su_caso: true,
        donde: DOMICILIO_DONDE,
        palabras: &[&["cambio", "domicilio"], &["aviso", "domicilio"]],
        excluye: &[],
    },
    ItemControl {
        id: "oficio_aceptacion",
        etapa: EtapaControl::Solicitud,
        nombre: "Oficio de aceptación",
        en_su_caso: false,
        donde: &[TipoDocumento::Revision(TipoDocumentoRevision::Aceptacion)],
        palabras: &[],
        excluye: &[],
    },
    // 2. Movimientos afiliatorios
    ItemControl {
        id: "escrito_movimientos",
        etapa: EtapaControl::Movimientos,
        nombre: "Escrito de movimientos",
        en_su_caso: false,
        donde: MOVIMIENTOS_Y_OTROS,
        palabras: &[
            &["escrito", "movimientos"],
            &["escrito", "movimiento"],
            &["escrito", "afiliatorio"],
            &["escrito", "afiliatorios"],
            &["escrito", "movafil"],
        ],
        excluye: &[],
    },
    ItemControl {
        id: "archivos_asc_desc",
        etapa: EtapaControl::Movimientos,
        nombre: "Archivos ASC y DESC",
        en_su_caso: false,
        donde: MOVIMIENTOS_Y_OTROS,
        palabras: &[&["asc"], &["desc"]],
        excluye: &[],
    },
    ItemControl {
        id: "acuse_movimientos",
        etapa: EtapaControl::Movimientos,
        nombre: "Acuse de los movimientos",
        en_su_caso: false,
        donde: MOVIMIENTOS_Y_OTROS,
        palabras: &[&["acuse"], &["afil", "25"], &["afil25"], &["saiia"]],
        excluye: &[],
    },
    // 3. Entrega (CORP-02)
    ItemControl {
        id: "presentacion_corp02",
        etapa: EtapaControl::Entrega,
        nombre: "Presentación CORP-02",
        en_su_caso: false,
        donde: ENTREGA_Y_OTROS,
        palabras: &[&["corp", "02"], &["corp02"]],
        excluye: &["escrito"],
    },
    ItemControl {
        id: "comprobante_avisos_afiliatorios",
        etapa: EtapaControl::Entrega,
        nombre: "Comprobante de los avisos afiliatorios",
        en_su_caso: false,
        donde: AVISOS_AFILIATORIOS_DONDE,
        palabras: &[
            &["avisos", "afiliatorios"],
            &["aviso", "afiliatorio"],
            &["comprobante", "avisos"],
            &["comprobante", "afiliatorios"],
            &["comprobante", "movimientos"],
        ],
        excluye: &[],
    },
    ItemControl {
        id: "comprobante_pago_diferencias",
        etapa: EtapaControl::Entrega,
        nombre: "Comprobante de pago de las diferencias",
        en_su_caso: false,
        donde: ENTREGA_Y_OTROS,
        palabras: &[
            &["pago", "diferencias"],
            &["pago", "diferencia"],
            &["orden", "ingreso"],
            &["comprobante", "diferencias"],
        ],
        excluye: &[],
    },
    ItemControl {
        id: "balanza_comprobacion",
        etapa: EtapaControl::Entrega,
        nombre: "Balanza de comprobación",
        en_su_caso: false,
        donde: ENTREGA_COMP_OTROS,
        palabras: &[&["balanza"]],
        excluye: &[],
    },
    ItemControl {
        id: "concentrado_nomina",
        etapa: EtapaControl::Entrega,
        nombre: "Concentrado de nómina",
        en_su_caso: false,
        donde: ENTREGA_Y_OTROS,
        palabras: &[
            &["concentrado", "nomina"],
            &["concentrado", "nominas"],
            &["resumen", "nomina"],
            &["resumen", "nominas"],
        ],
        excluye: &[],
    },
    ItemControl {
        id: "recibos_nomina",
        etapa: EtapaControl::Entrega,
        nombre: "Recibos de nómina",
        en_su_caso: false,
        donde: ENTREGA_Y_OTROS,
        palabras: &[
            &["recibos", "nomina"],
            &["recibo", "nomina"],
            &["recibos", "nominas"],
            &["nomina", "timbrada"],
            &["nominas", "timbradas"],
        ],
        excluye: &[],
    },
    ItemControl {
        id: "pagos_oportunos_cuotas",
        etapa: EtapaControl::Entrega,
        nombre: "Pagos oportunos de cuotas",
        en_su_caso: false,
        donde: ENTREGA_Y_OTROS,
        palabras: &[
            &["pagos", "oportunos"],
            &["pago", "oportuno"],
            &["cuotas", "oportunas"],
            &["liquidacion", "cuotas"],
            &["liquidaciones", "cuotas"],
        ],
        excluye: &[],
    },
    ItemControl {
        id: "declaracion_anual_isr",
        etapa: EtapaControl::Entrega,
        nombre: "Declaración anual de ISR",
        en_su_caso: false,
        donde: ENTREGA_Y_OTROS,
        palabras: &[
            &["declaracion", "anual"],
            &["declaracion", "isr"],
            &["anual", "isr"],
        ],
        excluye: &[],
    },
    ItemControl {
        id: "recibos_honorarios",
        etapa: EtapaControl::Entrega,
        nombre: "Recibos de honorarios",
        en_su_caso: true,
        donde: ENTREGA_Y_OTROS,
        palabras: &[&["honorarios"], &["honorario"]],
        excluye: &[],
    },
    ItemControl {
        id: "contrato_trabajo",
        etapa: EtapaControl::Entrega,
        nombre: "Contrato colectivo o individual de trabajo",
        en_su_caso: false,
        donde: ENTREGA_COMP_OTROS,
        palabras: &[
            &["contrato", "trabajo"],
            &["contratos", "trabajo"],
            &["contrato", "colectivo"],
            &["contrato", "individual"],
            &["contrato", "laboral"],
            &["contratos", "laborales"],
        ],
        excluye: &[],
    },
    // 4. Documentos de construcción
    ItemControl {
        id: "licencia_construccion",
        etapa: EtapaControl::Construccion,
        nombre: "Licencia de construcción o autorización",
        en_su_caso: false,
        donde: ENTREGA_COMP_OTROS,
        palabras: &[
            &["licencia", "construccion"],
            &["licencia", "obra"],
            &["autorizacion", "construccion"],
            &["permiso", "construccion"],
        ],
        excluye: &[],
    },
    ItemControl {
        id: "contrato_obra_publica",
        etapa: EtapaControl::Construccion,
        nombre: "Contrato de obra pública",
        en_su_caso: true,
        donde: ENTREGA_COMP_OTROS,
        palabras: &[&["obra", "publica"]],
        excluye: &[],
    },
    ItemControl {
        id: "registro_obra",
        etapa: EtapaControl::Construccion,
        nombre: "Registro de la obra",
        en_su_caso: false,
        donde: ENTREGA_COMP_OTROS,
        palabras: &[&["siroc"], &["satic"], &["aviso", "obra"], &["registro", "obra"]],
        excluye: &[],
    },
    ItemControl {
        id: "contrato_obra_subcontratos",
        etapa: EtapaControl::Construccion,
        nombre: "Contrato de obra y subcontratos",
        en_su_caso: false,
        donde: ENTREGA_COMP_OTROS,
        palabras: &[
            &["contrato", "obra"],
            &["contratos", "obra"],
            &["subcontrato"],
            &["subcontratos"],
        ],
        excluye: &[],
    },
    ItemControl {
        id: "planos",
        etapa: EtapaControl::Construccion,
        nombre: "Planos",
        en_su_caso: true,
        donde: ENTREGA_COMP_OTROS,
        palabras: &[&["plano"], &["planos"]],
        excluye: &[],
    },
    ItemControl {
        id: "presupuesto",
        etapa: EtapaControl::Construccion,
        nombre: "Presupuesto",
        en_su_caso: false,
        donde: ENTREGA_COMP_OTROS,
        palabras: &[&["presupuesto"], &["presupuestos"]],
        excluye: &[],
    },
    ItemControl {
        id: "analisis_precios_unitarios",
        etapa: EtapaControl::Construccion,
        nombre: "Análisis de precios unitarios",
        en_su_caso: false,
        donde: ENTREGA_COMP_OTROS,
        palabras: &[&["precios", "unitarios"], &["precio", "unitario"], &["apu"]],
        excluye: &[],
    },
    ItemControl {
        id: "explosion_insumos",
        etapa: EtapaControl::Construccion,
        nombre: "Explosión de insumos",
        en_su_caso: false,
        donde: ENTREGA_COMP_OTROS,
        palabras: &[&["explosion", "insumos"], &["insumos"]],
        excluye: &[],
    },
    ItemControl {
        id: "estimaciones",
        etapa: EtapaControl::Construccion,
        nombre: "Estimaciones",
        en_su_caso: false,
        donde: ENTREGA_COMP_OTROS,
        palabras: &[&["estimacion"], &["estimaciones"]],
        excluye: &[],
    },
    ItemControl {
        id: "factor_salario_real",
        etapa: EtapaControl::Construccion,
        nombre: "Análisis del factor de salario real",
        en_su_caso: false,
        donde: ENTREGA_COMP_OTROS,
        palabras: &[&["factor", "salario", "real"], &["fasar"]],
        excluye: &[],
    },
    ItemControl {
        id: "costo_horario_maquinaria",
        etapa: EtapaControl::Construccion,
        nombre: "Costo horario de maquinaria",
        en_su_caso: true,
        donde: ENTREGA_COMP_OTROS,
        palabras: &[&["costo", "horario"], &["maquinaria"]],
        excluye: &[],
    },
    // 5. Complementaria (todos en su caso)
    ItemControl {
        id: "oficio_requerimiento",
        etapa: EtapaControl::Complementaria,
        nombre: "Oficio de requerimiento",
        en_su_caso: true,
        donde: COMPLEMENTARIA_Y_OTROS,
        palabras: &[&["requerimiento"]],
        excluye: &[],
    },
    ItemControl {
        id: "escrito_respuesta",
        etapa: EtapaControl::Complementaria,
        nombre: "Escrito de respuesta",
        en_su_caso: true,
        donde: COMPLEMENTARIA_Y_OTROS,
        palabras: &[
            &["respuesta"],
            &["escrito", "complementaria"],
            &["complementaria"],
        ],
        excluye: &[],
    },
    // 6. Conclusión
    ItemControl {
        id: "oficio_conclusion",
        etapa: EtapaControl::Conclusion,
        nombre: "Oficio de conclusión",
        en_su_caso: false,
        donde: &[TipoDocumento::Revision(TipoDocumentoRevision::Conclusion)],
        palabras: &[],
        excluye: &[],
    },
];

/// Estado de un renglón de la lista de control.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum EstadoControl {
    #[default]
    Pendiente = 0,
    Listo = 1,
    NoSeTiene = 2,
    NoAplica = 3,
}

impl EstadoControl {
    /// Convierte desde entero; cualquier valor desconocido regresa `Pendiente`.
    pub fn desde_i32(valor: i32) -> Self {
        match valor {
            1 => Self::Listo,
            2 => Self::NoSeTiene,
            3 => Self::NoAplica,
            _ => Self::Pendiente,
        }
    }

    pub fn a_i32(self) -> i32 {
        self as i32
    }

    pub fn como_texto(self) -> &'static str {
        match self {
            Self::Pendiente => "pendiente",
            Self::Listo => "listo",
            Self::NoSeTiene => "no_se_tiene",
            Self::NoAplica => "no_aplica",
        }
    }

    pub fn desde_texto(texto: &str) -> Option<Self> {
        match texto.trim() {
            "pendiente" => Some(Self::Pendiente),
            "listo" => Some(Self::Listo),
            "no_se_tiene" => Some(Self::NoSeTiene),
            "no_aplica" => Some(Self::NoAplica),
            _ => None,
        }
    }
}

impl From<i32> for EstadoControl {
    fn from(valor: i32) -> Self {
        Self::desde_i32(valor)
    }
}

impl From<EstadoControl> for i32 {
    fn from(estado: EstadoControl) -> Self {
        estado.a_i32()
    }
}

/// Renglón evaluado de la lista de control.
#[derive(Debug, Clone)]
pub struct FilaControl {
    pub item: &'static ItemControl,
    pub estado: EstadoControl,
    /// `true` cuando está `Listo` por detección automática (sin marca de la persona).
    pub automatico: bool,
    pub documentos: Vec<DocumentoInfo>,
}

/// Resultado de armar la carpeta del expediente.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultadoExpediente {
    pub carpeta: PathBuf,
    pub copiados: usize,
    pub fallidos: Vec<(String, String)>,
}

/// Divide el nombre en palabras completas normalizadas (minúsculas, sin acentos,
/// todo lo no alfanumérico actúa como separador).
fn normalizar_palabras(nombre: &str) -> Vec<String> {
    unidecode::unidecode(nombre)
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Indica si `doc` corresponde al renglón `item`.
pub fn coincide_item(item: &ItemControl, doc: &DocumentoInfo) -> bool {
    if !item.donde.is_empty() && !item.donde.contains(&doc.tipo) {
        return false;
    }
    if item.palabras.is_empty() {
        return true;
    }
    let tokens = normalizar_palabras(&doc.nombre);
    if item.excluye.iter().any(|p| tokens.iter().any(|t| t == p)) {
        return false;
    }
    item.palabras
        .iter()
        .any(|alt| !alt.is_empty() && alt.iter().all(|p| tokens.iter().any(|t| t == p)))
}

/// Evalúa la lista de control combinando documentos encontrados y marcas manuales.
/// La marca de la persona siempre prevalece sobre la detección automática.
pub fn evaluar(
    rev: &[DocumentoInfo],
    cli: &[DocumentoInfo],
    marcas: &BTreeMap<String, EstadoControl>,
) -> Vec<FilaControl> {
    ITEMS
        .iter()
        .map(|item| {
            let documentos: Vec<DocumentoInfo> = rev
                .iter()
                .chain(cli.iter())
                .filter(|doc| coincide_item(item, doc))
                .cloned()
                .collect();
            let (estado, automatico) = match marcas.get(item.id).copied() {
                Some(marca) => (marca, false),
                None if !documentos.is_empty() => (EstadoControl::Listo, true),
                None => (EstadoControl::Pendiente, false),
            };
            FilaControl {
                item,
                estado,
                automatico,
                documentos,
            }
        })
        .collect()
}

/// Texto resumido con los cuatro conteos de la lista de control.
pub fn resumen(filas: &[FilaControl]) -> String {
    let mut listos = 0usize;
    let mut pendientes = 0usize;
    let mut no_se_tienen = 0usize;
    let mut no_aplican = 0usize;

    for fila in filas {
        match fila.estado {
            EstadoControl::Listo => listos += 1,
            EstadoControl::Pendiente => pendientes += 1,
            EstadoControl::NoSeTiene => no_se_tienen += 1,
            EstadoControl::NoAplica => no_aplican += 1,
        }
    }

    let txt_listos = if listos == 1 {
        "1 listo".to_string()
    } else {
        format!("{listos} listos")
    };
    let txt_pend = if pendientes == 1 {
        "1 pendiente".to_string()
    } else {
        format!("{pendientes} pendientes")
    };
    let txt_no_tiene = if no_se_tienen == 1 {
        "1 no se tiene".to_string()
    } else {
        format!("{no_se_tienen} no se tienen")
    };
    let txt_no_aplica = if no_aplican == 1 {
        "1 no aplica".to_string()
    } else {
        format!("{no_aplican} no aplican")
    };

    format!("{txt_listos} · {txt_pend} · {txt_no_tiene} · {txt_no_aplica}")
}

/// Clave local en `sync_estado` para las marcas de una revisión.
pub fn clave_marcas(id_revision: Uuid) -> String {
    format!("{PREFIJO_CLAVE_MARCAS}{id_revision}")
}

/// Aplica un cambio de marca manual sobre el mapa.
/// Elegir `Pendiente` guarda la marca si hay archivo encontrado y la borra si no lo hay.
pub fn aplicar_marca(
    marcas: &mut BTreeMap<String, EstadoControl>,
    id: &str,
    estado: EstadoControl,
    tiene_archivo: bool,
) {
    if estado == EstadoControl::Pendiente && !tiene_archivo {
        marcas.remove(id);
    } else {
        marcas.insert(id.to_string(), estado);
    }
}

/// Convierte un mapa JSON crudo en marcas válidas, ignorando valores desconocidos sin fallar.
pub fn marcas_desde_json_map(
    raw: &BTreeMap<String, serde_json::Value>,
) -> BTreeMap<String, EstadoControl> {
    let mut marcas = BTreeMap::new();
    for (id, val) in raw {
        if let Some(estado) = val.as_str().and_then(EstadoControl::desde_texto) {
            marcas.insert(id.clone(), estado);
        }
    }
    marcas
}

/// Convierte las marcas a su representación de texto para guardar en JSON.
pub fn marcas_a_json_map(marcas: &BTreeMap<String, EstadoControl>) -> BTreeMap<String, String> {
    marcas
        .iter()
        .map(|(id, estado)| (id.clone(), estado.como_texto().to_string()))
        .collect()
}

/// Lee las marcas locales de una revisión desde `sync_estado`.
pub fn leer_marcas(
    c: &mut Client,
    id_revision: Uuid,
) -> Result<BTreeMap<String, EstadoControl>, String> {
    let clave = clave_marcas(id_revision);
    let Some(raw) = leer_json::<BTreeMap<String, serde_json::Value>>(c, &clave)? else {
        return Ok(BTreeMap::new());
    };
    Ok(marcas_desde_json_map(&raw))
}

/// Guarda las marcas locales de una revisión en `sync_estado`.
pub fn guardar_marcas(
    c: &mut Client,
    id_revision: Uuid,
    marcas: &BTreeMap<String, EstadoControl>,
) -> Result<(), String> {
    let clave = clave_marcas(id_revision);
    let serializadas = marcas_a_json_map(marcas);
    guardar_json(c, &clave, &serializadas)
}

/// Elimina la carpeta creada por esta llamada si ocurre un error a la mitad.
struct LimpiarCarpeta(Option<PathBuf>);

impl LimpiarCarpeta {
    fn desarmar(&mut self) {
        self.0 = None;
    }
}

impl Drop for LimpiarCarpeta {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

fn crear_carpeta_expediente(destino: &Path, titulo: &str) -> Result<PathBuf, String> {
    let base_cruda = if titulo.trim().is_empty() {
        "Expediente"
    } else {
        titulo.trim()
    };
    let base = documentos::sanear_nombre(base_cruda);
    for n in 1..=9999u32 {
        let nombre = if n == 1 {
            base.clone()
        } else {
            format!("{base} ({n})")
        };
        let candidata = destino.join(nombre);
        match fs::create_dir(&candidata) {
            Ok(()) => return Ok(candidata),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(format!(
                    "No se pudo crear la carpeta del expediente «{}»: {e}",
                    candidata.display()
                ));
            }
        }
    }
    Err("No se encontró un nombre disponible para la carpeta del expediente.".to_string())
}

fn construir_xml_relacion_anexos(
    titulo: &str,
    anexos: &[Vec<String>],
    filas: &[FilaControl],
    alto_membrete_emu: Option<i64>,
) -> String {
    let mut xml = String::with_capacity(4096);
    xml.push_str(inicio_documento_xml(alto_membrete_emu.is_some()));
    let esp = espaciado_para(alto_membrete_emu);

    parrafo(
        &mut xml,
        "Relación de anexos del expediente",
        "center",
        true,
        if titulo.trim().is_empty() { esp.oficina } else { 80 },
        esp.linea,
        Cierre::Seguir,
    );
    if !titulo.trim().is_empty() {
        parrafo(
            &mut xml,
            titulo.trim(),
            "center",
            false,
            esp.oficina,
            esp.linea,
            Cierre::Ninguno,
        );
    }

    // Ancho útil hoja carta con márgenes 1440 twips por lado: 12240 - 2880 = 9360 twips.
    let columnas = [
        ColumnaTabla {
            titulo: "Anexo",
            ancho_twips: 1000,
            alinear: AlineacionCelda::Centro,
        },
        ColumnaTabla {
            titulo: "Documento",
            ancho_twips: 3760,
            alinear: AlineacionCelda::Izquierda,
        },
        ColumnaTabla {
            titulo: "Archivo",
            ancho_twips: 4600,
            alinear: AlineacionCelda::Izquierda,
        },
    ];

    escribir_tabla(&mut xml, &columnas, anexos, None);

    let pendientes: Vec<&str> = filas
        .iter()
        .filter(|f| f.estado == EstadoControl::Pendiente)
        .map(|f| f.item.nombre)
        .collect();
    if !pendientes.is_empty() {
        parrafo_vacio(&mut xml, esp.tras_vinetas, Cierre::Seguir);
        parrafo(
            &mut xml,
            "Documentos pendientes",
            "left",
            true,
            esp.vineta,
            esp.linea,
            Cierre::Seguir,
        );
        for nombre in pendientes {
            parrafo_vineta(&mut xml, nombre, esp.vineta);
        }
    }

    let no_se_tienen: Vec<&str> = filas
        .iter()
        .filter(|f| f.estado == EstadoControl::NoSeTiene)
        .map(|f| f.item.nombre)
        .collect();
    if !no_se_tienen.is_empty() {
        parrafo_vacio(&mut xml, esp.tras_vinetas, Cierre::Seguir);
        parrafo(
            &mut xml,
            "Documentos que no se tienen",
            "left",
            true,
            esp.vineta,
            esp.linea,
            Cierre::Seguir,
        );
        for nombre in no_se_tienen {
            parrafo_vineta(&mut xml, nombre, esp.vineta);
        }
    }

    xml.push_str(&fin_documento_xml(alto_membrete_emu));
    xml
}

/// Copia los documentos de la revisión y del cliente en una carpeta nueva organizada por etapa
/// y genera `Relacion_de_anexos.docx` en la raíz. Nunca sobrescribe carpetas existentes.
pub fn armar_expediente(
    destino: &Path,
    titulo: &str,
    filas: &[FilaControl],
    rev: &[DocumentoInfo],
    cli: &[DocumentoInfo],
    leer: impl Fn(&DocumentoInfo) -> Result<Vec<u8>, String>,
    avance: impl Fn(usize, usize),
) -> Result<ResultadoExpediente, String> {
    if rev.is_empty() && cli.is_empty() {
        return Err(
            "No hay documentos en la revisión ni en el cliente para armar el expediente."
                .to_string(),
        );
    }

    // Orden global: primero el primer renglón de la lista donde coincide cada documento,
    // después cualquier documento restante en `07_Otros`.
    let mut vistos: HashSet<String> = HashSet::new();
    let mut plan: Vec<(&DocumentoInfo, &'static str, &'static str)> = Vec::new();
    for fila in filas {
        for doc in &fila.documentos {
            if vistos.insert(doc.clave.clone()) {
                plan.push((doc, fila.item.etapa.carpeta(), fila.item.nombre));
            }
        }
    }
    for doc in rev.iter().chain(cli.iter()) {
        if vistos.insert(doc.clave.clone()) {
            plan.push((doc, CARPETA_OTROS, "Otros documentos"));
        }
    }

    let carpeta = crear_carpeta_expediente(destino, titulo)?;
    let mut guardia = LimpiarCarpeta(Some(carpeta.clone()));

    let total = plan.len();
    let mut copiados = 0usize;
    let mut anexo_num = 0usize;
    let mut fallidos: Vec<(String, String)> = Vec::new();
    let mut anexos: Vec<Vec<String>> = Vec::new();

    for (idx, (doc, subcarpeta, etiqueta_doc)) in plan.into_iter().enumerate() {
        match leer(doc) {
            Ok(bytes) => {
                anexo_num += 1;
                let prefijo = format!("A{anexo_num:02}");
                let nombre_saneado = documentos::sanear_nombre(&doc.nombre);
                let nombre_archivo = format!("{prefijo}_{nombre_saneado}");
                let dir_etapa = carpeta.join(subcarpeta);
                fs::create_dir_all(&dir_etapa).map_err(|e| {
                    format!("No se pudo crear la carpeta «{subcarpeta}» del expediente: {e}")
                })?;
                let ruta_archivo = dir_etapa.join(&nombre_archivo);
                fs::write(&ruta_archivo, &bytes).map_err(|e| {
                    format!("No se pudo escribir «{nombre_archivo}» en el expediente: {e}")
                })?;
                copiados += 1;
                anexos.push(vec![
                    prefijo,
                    etiqueta_doc.to_string(),
                    format!("{subcarpeta}/{nombre_archivo}"),
                ]);
            }
            Err(motivo) => {
                fallidos.push((doc.nombre.clone(), motivo));
            }
        }
        avance(idx + 1, total);
    }

    if copiados == 0 {
        // La guardia borra la carpeta recién creada: un expediente vacío no sirve.
        let motivo = fallidos.first().map(|(n, m)| format!(" «{n}»: {m}")).unwrap_or_default();
        return Err(format!("No se pudo leer ningún documento, así que no se armó el expediente.{motivo}"));
    }

    let ruta_docx = carpeta.join(NOMBRE_RELACION_ANEXOS);
    empaquetar_docx(&ruta_docx, None, |alto_emu| {
        construir_xml_relacion_anexos(titulo, &anexos, filas, alto_emu)
    })?;

    guardia.desarmar();
    Ok(ResultadoExpediente {
        carpeta,
        copiados,
        fallidos,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Read;
    use zip::ZipArchive;

    fn doc_rev(id: Uuid, tipo: TipoDocumentoRevision, nombre: &str, sufijo: &str) -> DocumentoInfo {
        let t = TipoDocumento::Revision(tipo);
        DocumentoInfo {
            clave: format!("DOCUMENTOS/{id}/{}/{sufijo}_{nombre}", t.carpeta()),
            ambito: documentos::AmbitoDocumento::Revision(id),
            tipo: t,
            tipo_carpeta: t.carpeta().to_string(),
            nombre: nombre.to_string(),
            size_bytes: 120,
            inserted_at: "2026-12-01T10:00:00Z".to_string(),
            local_present: true,
            sha256: sufijo.to_string(),
        }
    }

    fn doc_cli(id: Uuid, tipo: TipoDocumentoCliente, nombre: &str, sufijo: &str) -> DocumentoInfo {
        let t = TipoDocumento::Cliente(tipo);
        DocumentoInfo {
            clave: format!("DOCUMENTOS_CLIENTE/{id}/{}/{sufijo}_{nombre}", t.carpeta()),
            ambito: documentos::AmbitoDocumento::Cliente(id),
            tipo: t,
            tipo_carpeta: t.carpeta().to_string(),
            nombre: nombre.to_string(),
            size_bytes: 120,
            inserted_at: "2026-12-01T10:00:00Z".to_string(),
            local_present: true,
            sha256: sufijo.to_string(),
        }
    }

    fn buscar_fila<'a>(filas: &'a [FilaControl], id: &str) -> &'a FilaControl {
        filas
            .iter()
            .find(|f| f.item.id == id)
            .unwrap_or_else(|| panic!("No existe renglón {id}"))
    }

    fn leer_document_xml(ruta_docx: &Path) -> String {
        let archivo = File::open(ruta_docx).unwrap();
        let mut zip = ZipArchive::new(archivo).unwrap();
        let mut doc_xml = String::new();
        for i in 0..zip.len() {
            let mut entrada = zip.by_index(i).unwrap();
            let nombre = entrada.name().unwrap().to_string();
            let mut buf = String::new();
            entrada.read_to_string(&mut buf).unwrap();
            roxmltree::Document::parse(&buf)
                .unwrap_or_else(|e| panic!("XML inválido en {nombre}: {e}"));
            if nombre == "word/document.xml" {
                doc_xml = buf;
            }
        }
        doc_xml
    }

    #[test]
    fn coincidencias_y_falsos_positivos() {
        let rev_id = Uuid::now_v7();
        let cli_id = Uuid::now_v7();

        // «corp-01», «corp01» y «corp 01» deben coincidir igual.
        for nombre in ["Solicitud CORP-01.pdf", "solicitud_corp01.pdf", "solicitud corp 01.pdf"] {
            let rev = vec![doc_rev(rev_id, TipoDocumentoRevision::Solicitud, nombre, "11111111")];
            let filas = evaluar(&rev, &[], &BTreeMap::new());
            let f = buscar_fila(&filas, "solicitud_corp01");
            assert_eq!(f.estado, EstadoControl::Listo, "Falló con {nombre}");
            assert!(f.automatico);
        }

        // Carpetas propias de cliente, aceptación y conclusión coinciden sin mirar el nombre.
        let cli = vec![
            doc_cli(cli_id, TipoDocumentoCliente::Acta, "escaneo_001.pdf", "aaaaaaaa"),
            doc_cli(cli_id, TipoDocumentoCliente::Poder, "doc_varios.pdf", "bbbbbbbb"),
            doc_cli(cli_id, TipoDocumentoCliente::Identificacion, "archivo.png", "cccccccc"),
            doc_cli(cli_id, TipoDocumentoCliente::TarjetaPatronal, "scan.jpg", "dddddddd"),
        ];
        let rev = vec![
            doc_rev(rev_id, TipoDocumentoRevision::Aceptacion, "sin_nombre_clave.pdf", "eeeeeeee"),
            doc_rev(rev_id, TipoDocumentoRevision::Conclusion, "oficio_final.pdf", "ffffffff"),
            doc_rev(rev_id, TipoDocumentoRevision::Movimientos, "AFIL-25.pdf", "10101010"),
            doc_rev(rev_id, TipoDocumentoRevision::Entrega, "escrito CORP-02.pdf", "20202020"),
            doc_rev(rev_id, TipoDocumentoRevision::Entrega, "contrato_de_trabajo.pdf", "30303030"),
        ];
        let filas = evaluar(&rev, &cli, &BTreeMap::new());

        assert_eq!(buscar_fila(&filas, "acta_constitutiva").estado, EstadoControl::Listo);
        assert_eq!(buscar_fila(&filas, "poder_notarial").estado, EstadoControl::Listo);
        assert_eq!(buscar_fila(&filas, "identificacion_oficial").estado, EstadoControl::Listo);
        assert_eq!(buscar_fila(&filas, "tarjeta_identificacion_patronal").estado, EstadoControl::Listo);
        assert_eq!(buscar_fila(&filas, "oficio_aceptacion").estado, EstadoControl::Listo);
        assert_eq!(buscar_fila(&filas, "oficio_conclusion").estado, EstadoControl::Listo);
        assert_eq!(buscar_fila(&filas, "acuse_movimientos").estado, EstadoControl::Listo);

        // Falsos positivos pedidos:
        // «escrito CORP-02» NO marca «Presentación CORP-02».
        assert_eq!(buscar_fila(&filas, "presentacion_corp02").estado, EstadoControl::Pendiente);
        // «contrato_de_trabajo» marca trabajo, NO marca obra.
        assert_eq!(buscar_fila(&filas, "contrato_trabajo").estado, EstadoControl::Listo);
        assert_eq!(buscar_fila(&filas, "contrato_obra_subcontratos").estado, EstadoControl::Pendiente);

        // Y al revés: «contrato_de_obra» marca obra, NO marca trabajo.
        let solo_obra = vec![doc_rev(
            rev_id,
            TipoDocumentoRevision::Entrega,
            "contrato_de_obra.pdf",
            "40404040",
        )];
        let filas_obra = evaluar(&solo_obra, &[], &BTreeMap::new());
        assert_eq!(buscar_fila(&filas_obra, "contrato_obra_subcontratos").estado, EstadoControl::Listo);
        assert_eq!(buscar_fila(&filas_obra, "contrato_trabajo").estado, EstadoControl::Pendiente);

        // El formato CORP-02 marca el renglón con los nombres habituales.
        for nombre in ["Presentación CORP-02.pdf", "corp02_firmado.pdf", "CORP 02 sellada.pdf"] {
            let pres = vec![doc_rev(rev_id, TipoDocumentoRevision::Entrega, nombre, "50505050")];
            let filas_pres = evaluar(&pres, &[], &BTreeMap::new());
            assert_eq!(buscar_fila(&filas_pres, "presentacion_corp02").estado, EstadoControl::Listo, "{nombre}");
        }
        for (tipo, nombre) in [
            (TipoDocumentoRevision::Entrega, "Escrito_CORP02_0001_2026-12-30.docx"),
            (TipoDocumentoRevision::Solicitud, "Escrito CORP-01.docx"),
        ] {
            let escrito = vec![doc_rev(rev_id, tipo, nombre, "60606060")];
            let filas_esc = evaluar(&escrito, &[], &BTreeMap::new());
            assert_eq!(buscar_fila(&filas_esc, "presentacion_corp02").estado, EstadoControl::Pendiente);
            assert_eq!(buscar_fila(&filas_esc, "solicitud_corp01").estado, EstadoControl::Pendiente);
        }
    }

    #[test]
    fn los_ids_no_se_repiten() {
        let ids: HashSet<&str> = ITEMS.iter().map(|i| i.id).collect();
        assert_eq!(ids.len(), ITEMS.len());
    }

    #[test]
    fn sin_documentos_legibles_no_deja_carpeta() {
        let dir = tempfile::tempdir().unwrap();
        let rev = vec![doc_rev(Uuid::now_v7(), TipoDocumentoRevision::Entrega, "roto.pdf", "11111111")];
        let filas = evaluar(&rev, &[], &BTreeMap::new());
        let e = armar_expediente(dir.path(), "REV", &filas, &rev, &[], |_| Err("Sin conexión".into()), |_, _| {})
            .unwrap_err();
        assert!(e.contains("Sin conexión"), "{e}");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn marca_manual_contra_automatica_y_pendiente() {
        let rev_id = Uuid::now_v7();
        let rev = vec![doc_rev(
            rev_id,
            TipoDocumentoRevision::Aceptacion,
            "oficio_aceptacion.pdf",
            "11111111",
        )];
        let mut marcas = BTreeMap::new();
        // Sin marca: automático Listo.
        let f_auto = evaluar(&rev, &[], &marcas);
        let acept = buscar_fila(&f_auto, "oficio_aceptacion");
        assert_eq!(acept.estado, EstadoControl::Listo);
        assert!(acept.automatico);

        // Marca manual Pendiente sobre archivo encontrado => se guarda y manda sobre automático.
        aplicar_marca(&mut marcas, "oficio_aceptacion", EstadoControl::Pendiente, true);
        assert_eq!(marcas.get("oficio_aceptacion"), Some(&EstadoControl::Pendiente));
        let f_manual = evaluar(&rev, &[], &marcas);
        let acept_m = buscar_fila(&f_manual, "oficio_aceptacion");
        assert_eq!(acept_m.estado, EstadoControl::Pendiente);
        assert!(!acept_m.automatico);

        // Marca manual NoAplica sin archivo, y luego volver a Pendiente => borra la marca.
        aplicar_marca(&mut marcas, "planos", EstadoControl::NoAplica, false);
        assert_eq!(marcas.get("planos"), Some(&EstadoControl::NoAplica));
        aplicar_marca(&mut marcas, "planos", EstadoControl::Pendiente, false);
        assert!(!marcas.contains_key("planos"));

        // Conversión desde i32 raro => Pendiente.
        assert_eq!(EstadoControl::desde_i32(99), EstadoControl::Pendiente);
        assert_eq!(EstadoControl::desde_i32(-3), EstadoControl::Pendiente);
    }

    #[test]
    fn json_con_valor_desconocido_y_resumen() {
        let raw: BTreeMap<String, serde_json::Value> = serde_json::from_str(
            r#"{
                "planos": "no_aplica",
                "balanza_comprobacion": "no_se_tiene",
                "oficio_aceptacion": "listo",
                "presupuesto": "pendiente",
                "raro_texto": "inventado",
                "raro_num": 42
            }"#,
        )
        .unwrap();
        let marcas = marcas_desde_json_map(&raw);
        assert_eq!(marcas.len(), 4);
        assert_eq!(marcas.get("planos"), Some(&EstadoControl::NoAplica));
        assert_eq!(marcas.get("balanza_comprobacion"), Some(&EstadoControl::NoSeTiene));
        assert_eq!(marcas.get("oficio_aceptacion"), Some(&EstadoControl::Listo));
        assert_eq!(marcas.get("presupuesto"), Some(&EstadoControl::Pendiente));

        let serial = marcas_a_json_map(&marcas);
        assert_eq!(serial.get("planos").map(String::as_str), Some("no_aplica"));
        assert_eq!(serial.get("balanza_comprobacion").map(String::as_str), Some("no_se_tiene"));
        assert_eq!(serial.get("oficio_aceptacion").map(String::as_str), Some("listo"));

        let filas = evaluar(&[], &[], &marcas);
        let texto = resumen(&filas);
        assert!(texto.contains("1 listo ·"));
        assert!(texto.contains("1 no se tiene ·"));
        assert!(texto.contains("1 no aplica"));
    }

    #[test]
    fn armar_expediente_igual_nombre_fallido_y_carpeta_existente() {
        let dir = tempfile::tempdir().unwrap();
        let rev_id = Uuid::now_v7();
        let cli_id = Uuid::now_v7();

        // Carpeta preexistente cuyo contenido no debe cambiar.
        let previa = dir.path().join("REV_2026_001");
        fs::create_dir(&previa).unwrap();
        fs::write(previa.join("conservar.txt"), b"original").unwrap();

        let d1 = doc_rev(rev_id, TipoDocumentoRevision::Solicitud, "soporte.pdf", "11111111");
        let d2 = doc_rev(rev_id, TipoDocumentoRevision::Entrega, "soporte.pdf", "22222222");
        let d_fail = doc_rev(rev_id, TipoDocumentoRevision::Conclusion, "roto.pdf", "33333333");
        let d_cli = doc_cli(cli_id, TipoDocumentoCliente::Acta, "acta.pdf", "44444444");
        let rev = vec![d1.clone(), d2.clone(), d_fail.clone()];
        let cli = vec![d_cli.clone()];

        let mut marcas = BTreeMap::new();
        marcas.insert("balanza_comprobacion".to_string(), EstadoControl::NoSeTiene);
        marcas.insert("planos".to_string(), EstadoControl::NoAplica);
        let filas = evaluar(&rev, &cli, &marcas);

        let pasos = std::cell::RefCell::new(Vec::new());
        let res = armar_expediente(
            dir.path(),
            "REV_2026_001",
            &filas,
            &rev,
            &cli,
            |doc| {
                if doc.clave == d_fail.clave {
                    Err("Sin conexión".to_string())
                } else {
                    Ok(format!("contenido-{}", doc.sha256).into_bytes())
                }
            },
            |hecho, total| pasos.borrow_mut().push((hecho, total)),
        )
        .unwrap();

        if let Ok(carpeta) = std::env::var("DOCU_MUESTRAS") {
            fs::copy(res.carpeta.join(NOMBRE_RELACION_ANEXOS), Path::new(&carpeta).join(NOMBRE_RELACION_ANEXOS)).unwrap();
        }

        // No tocó la carpeta preexistente y creó « (2)».
        assert_eq!(fs::read(previa.join("conservar.txt")).unwrap(), b"original");
        assert!(res.carpeta.ends_with("REV_2026_001 (2)"));
        assert_eq!(res.copiados, 3);
        assert_eq!(res.fallidos.len(), 1);
        assert_eq!(res.fallidos[0].0, "roto.pdf");
        assert_eq!(res.fallidos[0].1, "Sin conexión");
        assert_eq!(pasos.borrow().len(), 4);
        assert_eq!(pasos.borrow().last().copied(), Some((4, 4)));

        // Los dos «soporte.pdf» quedaron copiados sin pisarse (en 07_Otros con anexo global).
        assert!(res.carpeta.join("01_Solicitud/A01_acta.pdf").exists());
        assert!(res.carpeta.join("07_Otros/A02_soporte.pdf").exists());
        assert!(res.carpeta.join("07_Otros/A03_soporte.pdf").exists());

        // Relación de anexos válida; incluye pendientes y no se tienen, omite no aplican.
        let xml = leer_document_xml(&res.carpeta.join(NOMBRE_RELACION_ANEXOS));
        assert!(xml.contains("Relación de anexos del expediente"));
        assert!(xml.contains("A01"));
        assert!(xml.contains("Documentos pendientes"));
        assert!(xml.contains("Documentos que no se tienen"));
        assert!(xml.contains("Balanza de comprobación"));
        assert!(!xml.contains("Planos"));
    }
}
