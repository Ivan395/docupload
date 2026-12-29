//! Fechas y plazos legales del trámite de corrección patronal IMSS y registro SIROC.
//!
//! El cálculo de plazos es puro: recibe el conjunto de días inhábiles y `hoy` como parámetros.
//! La persistencia local guarda un JSON por revisión en `sync_estado` bajo la clave
//! `plazos_tramite:<id_revision>` (sin cambiar el esquema ni sincronizar cambios).

use std::collections::{BTreeMap, HashSet};

use chrono::{Datelike, Duration, NaiveDate, Weekday};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::corp02_datos;
use crate::db::local::Client;
use crate::db::revisiones::add_business_days;

/// Prefijo de la clave en `sync_estado` para los plazos guardados por revisión.
pub const PREFIJO_CLAVE: &str = "plazos_tramite:";

/// Días naturales antes del vencimiento para marcar un plazo como «Por vencer».
pub const DIAS_AVISO_POR_VENCER: i64 = 10;

/// Días naturales para retomar una corrección no validada (criterio del despacho).
pub const DIAS_NATURALES_RETOMAR: i64 = 60;

/// Fechas adicionales del trámite guardadas localmente por revisión (`plazos_tramite:<id_revision>`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlazosGuardados {
    pub notificacion_invitacion: Option<NaiveDate>,
    pub notificacion_complementaria: Option<NaiveDate>,
    pub entrega_complementaria: Option<NaiveDate>,
    pub notificacion_oficio_diferencias: Option<NaiveDate>,
    pub notificacion_no_validacion: Option<NaiveDate>,
    pub entrega_escrito_retomar: Option<NaiveDate>,
    /// Fecha de registro en SIROC por `id` de obra.
    pub registro_siroc: BTreeMap<String, NaiveDate>,
}

/// Construye la clave local de persistencia para una revisión.
pub fn clave(id_rev: Uuid) -> String {
    format!("{PREFIJO_CLAVE}{id_rev}")
}

/// Lee los plazos guardados de una revisión; devuelve valores vacíos si aún no existen.
pub fn leer_guardados(c: &mut Client, id_rev: Uuid) -> Result<PlazosGuardados, String> {
    Ok(corp02_datos::leer_json::<PlazosGuardados>(c, &clave(id_rev))?.unwrap_or_default())
}

/// Guarda los plazos de una revisión en `sync_estado`.
pub fn guardar_guardados(
    c: &mut Client,
    id_rev: Uuid,
    datos: &PlazosGuardados,
) -> Result<(), String> {
    corp02_datos::guardar_json(c, &clave(id_rev), datos)
}

/// Lee en una sola consulta (`clave LIKE 'plazos_tramite:%'`) los plazos guardados de todas las revisiones.
pub fn leer_todos_guardados(c: &mut Client) -> Result<BTreeMap<Uuid, PlazosGuardados>, String> {
    let entradas = corp02_datos::leer_todos_por_prefijo::<PlazosGuardados>(c, PREFIJO_CLAVE)?;
    let mut mapa = BTreeMap::new();
    for (clave_completa, dato) in entradas {
        let Some(id_str) = clave_completa.strip_prefix(PREFIJO_CLAVE) else {
            continue;
        };
        if let Ok(id_rev) = Uuid::parse_str(id_str.trim()) {
            mapa.insert(id_rev, dato);
        } else {
            log::warn!("Clave de plazos con UUID inválido: «{clave_completa}»");
        }
    }
    Ok(mapa)
}

/// Estado de cumplimiento de un plazo legal o de despacho.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EstadoPlazo {
    Pendiente,
    /// Faltan `días` naturales (0..=10) para el vencimiento.
    PorVencer(i64),
    /// Pasaron `días` naturales desde el vencimiento sin cumplimiento.
    Vencido(i64),
    Cumplido,
    CumplidoTarde,
    SinFecha,
}

impl EstadoPlazo {
    /// Etiqueta legible para mostrar en la interfaz.
    pub fn etiqueta(self) -> String {
        match self {
            Self::Pendiente => "Pendiente".to_string(),
            Self::PorVencer(0) => "Vence hoy".to_string(),
            Self::PorVencer(1) => "Por vencer (1 día)".to_string(),
            Self::PorVencer(d) => format!("Por vencer ({d} días)"),
            Self::Vencido(1) => "Vencido (1 día)".to_string(),
            Self::Vencido(d) => format!("Vencido ({d} días)"),
            Self::Cumplido => "Cumplido".to_string(),
            Self::CumplidoTarde => "Cumplido tarde".to_string(),
            Self::SinFecha => "Sin fecha".to_string(),
        }
    }

    /// Código corto de estilo para colorear la insignia en Slint.
    pub fn codigo_color(self) -> &'static str {
        match self {
            Self::Pendiente => "pendiente",
            Self::PorVencer(_) => "por_vencer",
            Self::Vencido(_) => "vencido",
            Self::Cumplido => "cumplido",
            Self::CumplidoTarde => "cumplido_tarde",
            Self::SinFecha => "sin_fecha",
        }
    }
}

/// Un plazo del trámite de corrección patronal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plazo {
    pub titulo: String,
    pub regla: String,
    pub fundamento: String,
    pub desde: Option<NaiveDate>,
    pub vence: Option<NaiveDate>,
    pub cumplido: Option<NaiveDate>,
    pub estado: EstadoPlazo,
    /// Nota o aviso contextual (por ejemplo, afirmativa ficta o vencimiento para retomar).
    pub nota: String,
}

/// Fechas de la tabla `revisiones` necesarias para calcular los plazos del trámite.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FechasRevision {
    pub fecha_entrega_imss: Option<NaiveDate>,
    pub fecha_aprobacion_imss: Option<NaiveDate>,
    pub fecha_entrega_revision: Option<NaiveDate>,
    pub pidio_prorroga: bool,
    pub fecha_aprobacion_prorroga: Option<NaiveDate>,
    /// `true` para corrección espontánea (aplica art. 179 RACERF en la resolución de la solicitud).
    pub espontanea: bool,
}

/// Datos mínimos de una obra para evaluar su registro oportuno en SIROC.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ObraPlazo {
    pub id: String,
    pub numero: String,
    pub fecha_inicio: Option<NaiveDate>,
    pub fecha_fin: Option<NaiveDate>,
}

/// Resultado de evaluar el registro SIROC de una obra.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvaluacionSiroc {
    pub id_obra: String,
    pub numero: String,
    pub fecha_inicio: Option<NaiveDate>,
    pub fecha_fin: Option<NaiveDate>,
    pub fecha_registro: Option<NaiveDate>,
    pub vence: Option<NaiveDate>,
    pub estado: EstadoPlazo,
    /// Aviso cuando el registro se realizó después de los 5 días hábiles desde el inicio.
    pub aviso: Option<String>,
    /// Aviso aparte cuando el registro es posterior a la fecha de fin de la obra.
    pub aviso_posterior_fin: Option<String>,
}

/// Calcula el estado comparando `vence`, `cumplido` y `hoy`.
pub fn evaluar_estado(
    vence: Option<NaiveDate>,
    cumplido: Option<NaiveDate>,
    hoy: NaiveDate,
) -> EstadoPlazo {
    match (vence, cumplido) {
        (Some(v), Some(c)) => {
            if c <= v {
                EstadoPlazo::Cumplido
            } else {
                EstadoPlazo::CumplidoTarde
            }
        }
        (None, Some(_)) => EstadoPlazo::Cumplido,
        (None, None) => EstadoPlazo::SinFecha,
        (Some(v), None) => {
            let faltan = (v - hoy).num_days();
            if faltan < 0 {
                EstadoPlazo::Vencido(-faltan)
            } else if faltan <= DIAS_AVISO_POR_VENCER {
                EstadoPlazo::PorVencer(faltan)
            } else {
                EstadoPlazo::Pendiente
            }
        }
    }
}

/// Fecha límite de los 120 días hábiles del IMSS para revisar la corrección (art. 180 RACERF).
/// Se cuenta desde el día siguiente a la entrega de la información complementaria; si no hubo,
/// desde el día siguiente a la entrega de la CORP-02.
pub fn limite_revision_imss(
    entrega_corp02: Option<NaiveDate>,
    entrega_complementaria: Option<NaiveDate>,
    inhabiles: &HashSet<NaiveDate>,
) -> Option<NaiveDate> {
    entrega_complementaria
        .or(entrega_corp02)
        .map(|desde| add_business_days(desde, 120, Some(inhabiles)))
}

/// Suma `dias` naturales a `desde` (equivale a contar desde el día siguiente).
pub fn sumar_dias_naturales(desde: NaiveDate, dias: i64) -> Option<NaiveDate> {
    desde.checked_add_signed(Duration::days(dias))
}

/// Fecha de vencimiento de la información complementaria (10 días hábiles desde notificación).
pub fn limite_complementaria(
    notificacion_complementaria: Option<NaiveDate>,
    inhabiles: &HashSet<NaiveDate>,
) -> Option<NaiveDate> {
    notificacion_complementaria.map(|d| add_business_days(d, 10, Some(inhabiles)))
}

/// Fecha de vencimiento del oficio de diferencias (15 días hábiles desde notificación).
pub fn limite_oficio_diferencias(
    notificacion_oficio_diferencias: Option<NaiveDate>,
    inhabiles: &HashSet<NaiveDate>,
) -> Option<NaiveDate> {
    notificacion_oficio_diferencias.map(|d| add_business_days(d, 15, Some(inhabiles)))
}

/// Fecha de vencimiento para retomar una corrección no validada (60 días naturales desde notificación).
pub fn limite_retomar(notificacion_no_validacion: Option<NaiveDate>) -> Option<NaiveDate> {
    notificacion_no_validacion.and_then(|d| sumar_dias_naturales(d, DIAS_NATURALES_RETOMAR))
}

fn formatear_dmy(f: NaiveDate) -> String {
    f.format("%d/%m/%Y").to_string()
}

/// Calcula los 7 plazos principales del trámite de corrección patronal.
/// Todos los plazos cuentan desde el día siguiente a la fecha inicial (`desde`).
pub fn calcular_plazos(
    rev: &FechasRevision,
    guardados: &PlazosGuardados,
    inhabiles: &HashSet<NaiveDate>,
    hoy: NaiveDate,
) -> Vec<Plazo> {
    let mut lista = Vec::with_capacity(7);

    // 1. Resolución de la solicitud: 15 días hábiles desde fecha_entrega_imss (CORP-01).
    let res_desde = rev.fecha_entrega_imss;
    let res_vence = res_desde.map(|d| add_business_days(d, 15, Some(inhabiles)));
    let res_cumplido = rev.fecha_aprobacion_imss;
    let res_estado = evaluar_estado(res_vence, res_cumplido, hoy);
    let res_nota = match (res_vence, res_cumplido) {
        (Some(v), None) if rev.espontanea && hoy > v => {
            "Si el IMSS no respondió, la solicitud se entiende aceptada".to_string()
        }
        _ => String::new(),
    };
    lista.push(Plazo {
        titulo: "Resolución de la solicitud".to_string(),
        regla: "15 días hábiles desde la entrega (CORP-01)".to_string(),
        fundamento: "Art. 179 RACERF (solo corrección espontánea)".to_string(),
        desde: res_desde,
        vence: res_vence,
        cumplido: res_cumplido,
        estado: res_estado,
        nota: res_nota,
    });

    // 2. Invitación del IMSS: 6 días hábiles desde su notificación.
    let inv_desde = guardados.notificacion_invitacion;
    let inv_vence = inv_desde.map(|d| add_business_days(d, 6, Some(inhabiles)));
    let inv_cumplido = inv_desde.and(rev.fecha_entrega_imss);
    let inv_estado = evaluar_estado(inv_vence, inv_cumplido, hoy);
    lista.push(Plazo {
        titulo: "Invitación del IMSS".to_string(),
        regla: "6 días hábiles desde su notificación".to_string(),
        fundamento: "Art. 179 RACERF".to_string(),
        desde: inv_desde,
        vence: inv_vence,
        cumplido: inv_cumplido,
        estado: inv_estado,
        nota: String::new(),
    });

    // 3. Entrega de la corrección (CORP-02): 40 hábiles desde la aceptación; con prórroga +10.
    // Igual que `limite_entrega_revision`: la prórroga cuenta cuando se pidió y está aprobada.
    let con_prorroga = rev.pidio_prorroga && rev.fecha_aprobacion_prorroga.is_some();
    let c02_desde = rev.fecha_aprobacion_imss;
    let c02_vence = c02_desde.map(|d| {
        let base_40 = add_business_days(d, 40, Some(inhabiles));
        if con_prorroga {
            add_business_days(base_40, 10, Some(inhabiles))
        } else {
            base_40
        }
    });
    let c02_cumplido = rev.fecha_entrega_revision;
    let c02_estado = evaluar_estado(c02_vence, c02_cumplido, hoy);
    let c02_regla = if con_prorroga {
        "40 días hábiles + 10 por prórroga desde la aceptación"
    } else {
        "40 días hábiles desde la aceptación"
    };
    lista.push(Plazo {
        titulo: "Entrega de la corrección (CORP-02)".to_string(),
        regla: c02_regla.to_string(),
        fundamento: "Art. 180 RACERF".to_string(),
        desde: c02_desde,
        vence: c02_vence,
        cumplido: c02_cumplido,
        estado: c02_estado,
        nota: String::new(),
    });

    // 4. Información complementaria: 10 días hábiles desde su notificación.
    let comp_desde = guardados.notificacion_complementaria;
    let comp_vence = limite_complementaria(comp_desde, inhabiles);
    let comp_cumplido = guardados.entrega_complementaria;
    let comp_estado = evaluar_estado(comp_vence, comp_cumplido, hoy);
    // Art. 180: el IMSS tiene 20 días hábiles desde la entrega de la corrección para pedirla.
    let comp_nota = match (comp_desde, comp_cumplido, rev.fecha_entrega_revision) {
        (None, None, Some(entrega)) => format!(
            "El IMSS puede pedirla hasta el {} (20 días hábiles desde la CORP-02)",
            formatear_dmy(add_business_days(entrega, 20, Some(inhabiles)))
        ),
        _ => String::new(),
    };
    lista.push(Plazo {
        titulo: "Información complementaria".to_string(),
        regla: "10 días hábiles desde su notificación".to_string(),
        fundamento: "Art. 180 RACERF".to_string(),
        desde: comp_desde,
        vence: comp_vence,
        cumplido: comp_cumplido,
        estado: comp_estado,
        nota: comp_nota,
    });

    // 5. Oficio de diferencias: 15 días hábiles desde su notificación.
    let dif_desde = guardados.notificacion_oficio_diferencias;
    let dif_vence = limite_oficio_diferencias(dif_desde, inhabiles);
    let dif_estado = evaluar_estado(dif_vence, None, hoy);
    lista.push(Plazo {
        titulo: "Oficio de diferencias".to_string(),
        regla: "15 días hábiles desde su notificación".to_string(),
        fundamento: "Art. 180 RACERF".to_string(),
        desde: dif_desde,
        vence: dif_vence,
        cumplido: None,
        estado: dif_estado,
        nota: String::new(),
    });

    // 6. Revisión del IMSS: 120 días hábiles desde la complementaria o, si no hubo, desde CORP-02.
    let usa_comp = guardados.entrega_complementaria.is_some();
    let imss_desde = guardados.entrega_complementaria.or(rev.fecha_entrega_revision);
    let imss_vence = limite_revision_imss(
        rev.fecha_entrega_revision,
        guardados.entrega_complementaria,
        inhabiles,
    );
    let imss_estado = evaluar_estado(imss_vence, None, hoy);
    let imss_regla = if usa_comp {
        "120 días hábiles desde la entrega de información complementaria"
    } else {
        "120 días hábiles desde la entrega de la CORP-02"
    };
    lista.push(Plazo {
        titulo: "Revisión del IMSS".to_string(),
        regla: imss_regla.to_string(),
        fundamento: "Art. 180 RACERF".to_string(),
        desde: imss_desde,
        vence: imss_vence,
        cumplido: None,
        estado: imss_estado,
        nota: String::new(),
    });

    // 7. Retomar una corrección no validada: 60 días naturales desde su notificación.
    let ret_desde = guardados.notificacion_no_validacion;
    let ret_vence = limite_retomar(ret_desde);
    let ret_cumplido = guardados.entrega_escrito_retomar;
    let ret_estado = evaluar_estado(ret_vence, ret_cumplido, hoy);
    let ret_nota = match (ret_vence, ret_cumplido) {
        (Some(v), None) if hoy > v => {
            format!("El plazo para retomar venció el {}", formatear_dmy(v))
        }
        _ => String::new(),
    };
    lista.push(Plazo {
        titulo: "Retomar una corrección no validada".to_string(),
        regla: "60 días naturales desde la notificación".to_string(),
        fundamento: "Criterio del despacho (no hay plazo en el reglamento)".to_string(),
        desde: ret_desde,
        vence: ret_vence,
        cumplido: ret_cumplido,
        estado: ret_estado,
        nota: ret_nota,
    });

    // Plazos del patrón que vencen en viernes: solo se avisa, la fecha no se mueve.
    for indice in [1, 2, 3, 4] {
        let plazo = &mut lista[indice];
        if plazo.cumplido.is_none() && plazo.nota.is_empty() {
            if let Some(nota) = plazo.vence.and_then(nota_vence_en_viernes) {
                plazo.nota = nota;
            }
        }
    }

    lista
}

/// Art. 3 del RACERF, último párrafo: si el último día es inhábil o viernes, el plazo se prorroga
/// hasta el día hábil siguiente. La app conserva el viernes como fecha segura y solo lo avisa.
fn nota_vence_en_viernes(vence: NaiveDate) -> Option<String> {
    (vence.weekday() == Weekday::Fri).then(|| {
        "Vence en viernes: el art. 3 del RACERF lo prorroga al siguiente día hábil, pero conviene entregar a más tardar el viernes.".to_string()
    })
}

/// Evalúa el registro SIROC por cada obra de la revisión (5 días hábiles desde su inicio).
pub fn evaluar_siroc(
    obras: &[ObraPlazo],
    registro_siroc: &BTreeMap<String, NaiveDate>,
    inhabiles: &HashSet<NaiveDate>,
    hoy: NaiveDate,
) -> Vec<EvaluacionSiroc> {
    obras
        .iter()
        .map(|obra| {
            let fecha_registro = registro_siroc.get(&obra.id).copied();
            let vence = obra
                .fecha_inicio
                .map(|inicio| add_business_days(inicio, 5, Some(inhabiles)));
            let estado = evaluar_estado(vence, fecha_registro, hoy);
            let nombre_obra = if obra.numero.trim().is_empty() {
                "sin número".to_string()
            } else {
                obra.numero.trim().to_string()
            };

            let aviso = match (obra.fecha_inicio, vence, fecha_registro) {
                (Some(inicio), Some(v), Some(reg)) if reg > v => {
                    let dias = (reg - inicio).num_days();
                    let palabra = if dias == 1 { "día" } else { "días" };
                    Some(format!(
                        "La obra {nombre_obra} se registró en SIROC el {}, {dias} {palabra} después de su inicio. No hay multa, pero la subdelegación no toma en cuenta la mano de obra pagada entre el inicio y el registro.",
                        formatear_dmy(reg)
                    ))
                }
                _ => None,
            };

            let aviso_posterior_fin = match (obra.fecha_fin, fecha_registro) {
                (Some(fin), Some(reg)) if reg > fin => Some(format!(
                    "La obra {nombre_obra} se registró en SIROC el {}, después de la fecha de fin de la obra ({}).",
                    formatear_dmy(reg),
                    formatear_dmy(fin)
                )),
                _ => None,
            };

            EvaluacionSiroc {
                id_obra: obra.id.clone(),
                numero: obra.numero.trim().to_string(),
                fecha_inicio: obra.fecha_inicio,
                fecha_fin: obra.fecha_fin,
                fecha_registro,
                vence,
                estado,
                aviso,
                aviso_posterior_fin,
            }
        })
        .collect()
}

/// Validaciones informativas (no bloquean el guardado) sobre fechas futuras y orden lógico.
pub fn validar_fechas(
    rev: &FechasRevision,
    guardados: &PlazosGuardados,
    obras: &[ObraPlazo],
    hoy: NaiveDate,
) -> Vec<String> {
    let mut avisos = Vec::new();

    let fechas_guardadas = [
        ("Notificación de invitación", guardados.notificacion_invitacion),
        ("Notificación de información complementaria", guardados.notificacion_complementaria),
        ("Entrega de información complementaria", guardados.entrega_complementaria),
        ("Notificación de oficio de diferencias", guardados.notificacion_oficio_diferencias),
        ("Notificación de no validación", guardados.notificacion_no_validacion),
        ("Entrega del escrito para retomar", guardados.entrega_escrito_retomar),
    ];
    for (etiqueta, fecha) in fechas_guardadas {
        if let Some(f) = fecha {
            if f > hoy {
                avisos.push(format!(
                    "{etiqueta} ({}) es una fecha futura.",
                    formatear_dmy(f)
                ));
            }
        }
    }

    for obra in obras {
        if let Some(reg) = guardados.registro_siroc.get(&obra.id).copied() {
            let num = if obra.numero.trim().is_empty() {
                "sin número"
            } else {
                obra.numero.trim()
            };
            if reg > hoy {
                avisos.push(format!(
                    "El registro SIROC de la obra {num} ({}) es una fecha futura.",
                    formatear_dmy(reg)
                ));
            }
            if let Some(inicio) = obra.fecha_inicio {
                if reg < inicio {
                    avisos.push(format!(
                        "El registro SIROC de la obra {num} ({}) es anterior al inicio de la obra ({}).",
                        formatear_dmy(reg),
                        formatear_dmy(inicio)
                    ));
                }
            }
        }
    }

    if let (Some(notif), Some(ent)) = (
        guardados.notificacion_complementaria,
        guardados.entrega_complementaria,
    ) {
        if ent < notif {
            avisos.push(format!(
                "La entrega de información complementaria ({}) es anterior a su notificación ({}).",
                formatear_dmy(ent),
                formatear_dmy(notif)
            ));
        }
    }

    if let (Some(corp02), Some(ent_comp)) = (
        rev.fecha_entrega_revision,
        guardados.entrega_complementaria,
    ) {
        if ent_comp < corp02 {
            avisos.push(format!(
                "La entrega de información complementaria ({}) es anterior a la entrega de la CORP-02 ({}).",
                formatear_dmy(ent_comp),
                formatear_dmy(corp02)
            ));
        }
    }

    if let (Some(corp02), Some(notif_comp)) = (
        rev.fecha_entrega_revision,
        guardados.notificacion_complementaria,
    ) {
        if notif_comp < corp02 {
            avisos.push(format!(
                "La notificación de información complementaria ({}) es anterior a la entrega de la CORP-02 ({}).",
                formatear_dmy(notif_comp),
                formatear_dmy(corp02)
            ));
        }
    }

    if let (Some(corp02), Some(notif_dif)) = (
        rev.fecha_entrega_revision,
        guardados.notificacion_oficio_diferencias,
    ) {
        if notif_dif < corp02 {
            avisos.push(format!(
                "La notificación del oficio de diferencias ({}) es anterior a la entrega de la CORP-02 ({}).",
                formatear_dmy(notif_dif),
                formatear_dmy(corp02)
            ));
        }
    }

    if let (Some(corp02), Some(notif_nv)) = (
        rev.fecha_entrega_revision,
        guardados.notificacion_no_validacion,
    ) {
        if notif_nv < corp02 {
            avisos.push(format!(
                "La notificación de no validación ({}) es anterior a la entrega de la CORP-02 ({}).",
                formatear_dmy(notif_nv),
                formatear_dmy(corp02)
            ));
        }
    }

    if let (Some(notif_nv), Some(ent_ret)) = (
        guardados.notificacion_no_validacion,
        guardados.entrega_escrito_retomar,
    ) {
        if ent_ret < notif_nv {
            avisos.push(format!(
                "La entrega del escrito para retomar ({}) es anterior a la notificación de no validación ({}).",
                formatear_dmy(ent_ret),
                formatear_dmy(notif_nv)
            ));
        }
    }

    if let (Some(notif_inv), Some(ent_imss)) = (
        guardados.notificacion_invitacion,
        rev.fecha_entrega_imss,
    ) {
        if ent_imss < notif_inv {
            avisos.push(format!(
                "La entrega de la solicitud CORP-01 ({}) es anterior a la notificación de invitación ({}).",
                formatear_dmy(ent_imss),
                formatear_dmy(notif_inv)
            ));
        }
    }

    avisos
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::local::pruebas;

    fn f(a: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(a, m, d).unwrap()
    }

    #[test]
    fn todos_los_plazos_dia_siguiente_inhabiles_vence_hoy_vencido_y_cumplido_tarde() {
        let inhabiles = HashSet::from([f(2026, 2, 2), f(2026, 9, 16)]);

        // Caso base con todos los campos capturados.
        let rev = FechasRevision {
            fecha_entrega_imss: Some(f(2026, 1, 15)), // 15 hábiles -> 06/02 (salta 02/02)
            fecha_aprobacion_imss: Some(f(2026, 2, 10)), // cumplido tarde respecto a 06/02
            fecha_entrega_revision: Some(f(2026, 4, 15)), // 40 hábiles desde 10/02 -> 07/04; cumplido tarde
            pidio_prorroga: false,
            fecha_aprobacion_prorroga: None,
            espontanea: true,
        };
        let guardados = PlazosGuardados {
            notificacion_invitacion: Some(f(2026, 1, 5)), // 6 hábiles -> 13/01
            notificacion_complementaria: Some(f(2026, 9, 7)), // 10 hábiles (salta 16/09) -> 22/09
            entrega_complementaria: Some(f(2026, 9, 25)), // cumplido tarde
            notificacion_oficio_diferencias: Some(f(2026, 10, 1)), // 15 hábiles -> 22/10
            notificacion_no_validacion: Some(f(2026, 10, 20)), // 60 naturales -> 19/12/2026
            entrega_escrito_retomar: None,
            registro_siroc: BTreeMap::new(),
        };

        // Hoy = 22/10/2026 -> oficio de diferencias vence hoy.
        let plazos = calcular_plazos(&rev, &guardados, &inhabiles, f(2026, 10, 22));
        assert_eq!(plazos.len(), 7);

        // 1. Resolución de la solicitud: 15 hábiles saltando 02/02/2026 -> 06/02/2026.
        assert_eq!(plazos[0].vence, Some(f(2026, 2, 6)));
        assert_eq!(plazos[0].estado, EstadoPlazo::CumplidoTarde);

        // 2. Invitación: 6 hábiles desde lunes 05/01 -> martes 13/01; cumplido el 15/01 (tarde).
        assert_eq!(plazos[1].vence, Some(f(2026, 1, 13)));
        assert_eq!(plazos[1].estado, EstadoPlazo::CumplidoTarde);

        // 3. Entrega CORP-02: 40 hábiles desde 10/02 -> 07/04; entregada 15/04 (tarde).
        assert_eq!(plazos[2].vence, Some(f(2026, 4, 7)));
        assert_eq!(plazos[2].estado, EstadoPlazo::CumplidoTarde);

        // 4. Información complementaria: 10 hábiles desde 07/09 saltando 16/09 -> 22/09; entregada 25/09 (tarde).
        assert_eq!(plazos[3].vence, Some(f(2026, 9, 22)));
        assert_eq!(plazos[3].estado, EstadoPlazo::CumplidoTarde);

        // 5. Oficio de diferencias: 15 hábiles desde 01/10 -> 22/10 (vence hoy).
        assert_eq!(plazos[4].vence, Some(f(2026, 10, 22)));
        assert_eq!(plazos[4].estado, EstadoPlazo::PorVencer(0));

        // 6. Revisión del IMSS: 120 hábiles desde entrega de complementaria (25/09/2026).
        let esperado_120 = add_business_days(f(2026, 9, 25), 120, Some(&inhabiles));
        assert_eq!(plazos[5].desde, Some(f(2026, 9, 25)));
        assert_eq!(plazos[5].vence, Some(esperado_120));
        assert_eq!(plazos[5].estado, EstadoPlazo::Pendiente);

        // 7. Retomar: 60 días naturales desde 20/10/2026 -> 19/12/2026.
        assert_eq!(plazos[6].vence, Some(f(2026, 12, 19)));
        assert_eq!(plazos[6].estado, EstadoPlazo::Pendiente);

        // Si vence resolución sin aceptación y es espontánea -> nota art. 179.
        let rev_esp_venc = FechasRevision {
            fecha_entrega_imss: Some(f(2026, 1, 15)),
            fecha_aprobacion_imss: None,
            espontanea: true,
            ..Default::default()
        };
        let p_esp = calcular_plazos(&rev_esp_venc, &PlazosGuardados::default(), &inhabiles, f(2026, 2, 7));
        assert_eq!(p_esp[0].estado, EstadoPlazo::Vencido(1));
        assert_eq!(
            p_esp[0].nota,
            "Si el IMSS no respondió, la solicitud se entiende aceptada"
        );

        // Si no es espontánea, no muestra la nota de afirmativa ficta.
        let rev_ind = FechasRevision {
            espontanea: false,
            ..rev_esp_venc
        };
        let p_ind = calcular_plazos(&rev_ind, &PlazosGuardados::default(), &inhabiles, f(2026, 2, 7));
        assert!(p_ind[0].nota.is_empty());

        // Con prórroga: 40 + 10 hábiles.
        let rev_pror = FechasRevision {
            fecha_aprobacion_imss: Some(f(2026, 2, 10)),
            pidio_prorroga: true,
            fecha_aprobacion_prorroga: Some(f(2026, 3, 20)),
            ..Default::default()
        };
        // Pedida pero sin aprobar: siguen siendo 40 días.
        let sin_aprobar = FechasRevision {
            fecha_aprobacion_prorroga: None,
            ..rev_pror.clone()
        };
        let p_sin = calcular_plazos(&sin_aprobar, &PlazosGuardados::default(), &inhabiles, f(2026, 4, 15));
        assert_eq!(p_sin[2].vence, Some(add_business_days(f(2026, 2, 10), 40, Some(&inhabiles))));
        let base_40 = add_business_days(f(2026, 2, 10), 40, Some(&inhabiles));
        let mas_10 = add_business_days(base_40, 10, Some(&inhabiles));
        let p_pror = calcular_plazos(&rev_pror, &PlazosGuardados::default(), &inhabiles, f(2026, 4, 15));
        assert_eq!(p_pror[2].vence, Some(mas_10));

        // Retomar vencido -> texto exacto.
        let p_ret_venc = calcular_plazos(&rev, &guardados, &inhabiles, f(2026, 12, 20));
        assert_eq!(p_ret_venc[6].estado, EstadoPlazo::Vencido(1));
        assert_eq!(p_ret_venc[6].nota, "El plazo para retomar venció el 19/12/2026");

        // Por vencer exacto en 10 días naturales.
        let p_por_vencer = calcular_plazos(&rev, &guardados, &inhabiles, f(2026, 12, 9));
        assert_eq!(p_por_vencer[6].estado, EstadoPlazo::PorVencer(10));
    }

    #[test]
    fn limite_120_con_y_sin_complementaria() {
        let inhabiles = HashSet::from([f(2026, 9, 16)]);
        let corp02 = Some(f(2026, 5, 4));
        let comp = Some(f(2026, 6, 10));

        assert_eq!(
            limite_revision_imss(corp02, None, &inhabiles),
            Some(add_business_days(f(2026, 5, 4), 120, Some(&inhabiles)))
        );
        assert_eq!(
            limite_revision_imss(corp02, comp, &inhabiles),
            Some(add_business_days(f(2026, 6, 10), 120, Some(&inhabiles)))
        );
        assert_eq!(limite_revision_imss(None, None, &inhabiles), None);
    }

    #[test]
    fn sesenta_dias_naturales_desde_notificacion() {
        // 20/10/2026 + 60 días naturales = 19/12/2026.
        assert_eq!(limite_retomar(Some(f(2026, 10, 20))), Some(f(2026, 12, 19)));
    }

    #[test]
    fn siroc_oportuno_tarde_y_despues_del_fin() {
        let inhabiles = HashSet::from([f(2026, 2, 2)]);
        let obras = vec![
            ObraPlazo {
                id: "ob-1".into(),
                numero: "OBR-100".into(),
                fecha_inicio: Some(f(2026, 1, 30)), // viernes; 5 hábiles saltando 02/02 -> 09/02
                fecha_fin: Some(f(2026, 6, 30)),
            },
            ObraPlazo {
                id: "ob-2".into(),
                numero: "OBR-200".into(),
                fecha_inicio: Some(f(2026, 3, 2)), // 5 hábiles -> 09/03
                fecha_fin: Some(f(2026, 3, 20)),
            },
            ObraPlazo {
                id: "ob-3".into(),
                numero: "OBR-300".into(),
                fecha_inicio: Some(f(2026, 4, 1)), // 5 hábiles -> 08/04
                fecha_fin: Some(f(2026, 4, 10)),
            },
        ];
        let registros = BTreeMap::from([
            ("ob-1".into(), f(2026, 2, 9)),  // justo en el día 5 hábil
            ("ob-2".into(), f(2026, 3, 12)), // 10 días después del inicio, antes del fin
            ("ob-3".into(), f(2026, 4, 15)), // tarde y después del fin
        ]);

        let eval = evaluar_siroc(&obras, &registros, &inhabiles, f(2026, 5, 1));
        assert_eq!(eval[0].estado, EstadoPlazo::Cumplido);
        assert!(eval[0].aviso.is_none());
        assert!(eval[0].aviso_posterior_fin.is_none());

        assert_eq!(eval[1].estado, EstadoPlazo::CumplidoTarde);
        assert_eq!(
            eval[1].aviso.as_deref(),
            Some("La obra OBR-200 se registró en SIROC el 12/03/2026, 10 días después de su inicio. No hay multa, pero la subdelegación no toma en cuenta la mano de obra pagada entre el inicio y el registro.")
        );
        assert!(eval[1].aviso_posterior_fin.is_none());

        assert_eq!(eval[2].estado, EstadoPlazo::CumplidoTarde);
        assert!(eval[2].aviso.is_some());
        assert_eq!(
            eval[2].aviso_posterior_fin.as_deref(),
            Some("La obra OBR-300 se registró en SIROC el 15/04/2026, después de la fecha de fin de la obra (10/04/2026).")
        );
    }

    #[test]
    fn validaciones_avisan_fechas_futuras_e_incoherencias() {
        let rev = FechasRevision {
            fecha_entrega_imss: Some(f(2026, 1, 10)),
            fecha_entrega_revision: Some(f(2026, 5, 10)),
            ..Default::default()
        };
        let guardados = PlazosGuardados {
            notificacion_invitacion: Some(f(2026, 1, 12)),
            notificacion_complementaria: Some(f(2026, 5, 20)),
            entrega_complementaria: Some(f(2026, 5, 5)),
            notificacion_oficio_diferencias: None,
            notificacion_no_validacion: Some(f(2026, 12, 30)),
            entrega_escrito_retomar: Some(f(2026, 12, 20)),
            registro_siroc: BTreeMap::new(),
        };
        let avisos = validar_fechas(&rev, &guardados, &[], f(2026, 12, 28));
        assert!(avisos.iter().any(|a| a.contains("fecha futura")));
        assert!(avisos.iter().any(|a| a.contains("anterior a su notificación")));
        assert!(avisos.iter().any(|a| a.contains("anterior a la entrega de la CORP-02")));
        assert!(avisos.iter().any(|a| a.contains("anterior a la notificación de no validación")));
        assert!(avisos.iter().any(|a| a.contains("CORP-01")));
    }

    #[test]
    fn json_ida_y_vuelta_y_json_viejo_sin_campos() {
        let mut c = pruebas::conectar();
        let id_rev1 = Uuid::now_v7();
        let id_rev2 = Uuid::now_v7();

        let datos = PlazosGuardados {
            notificacion_invitacion: Some(f(2026, 1, 8)),
            notificacion_complementaria: Some(f(2026, 6, 1)),
            entrega_complementaria: Some(f(2026, 6, 12)),
            notificacion_oficio_diferencias: Some(f(2026, 7, 1)),
            notificacion_no_validacion: Some(f(2026, 10, 20)),
            entrega_escrito_retomar: Some(f(2026, 11, 5)),
            registro_siroc: BTreeMap::from([("obra-demo".into(), f(2026, 1, 15))]),
        };

        guardar_guardados(&mut c, id_rev1, &datos).unwrap();
        assert_eq!(leer_guardados(&mut c, id_rev1).unwrap(), datos);

        // JSON viejo sin campos nuevos.
        let clave_vieja = clave(id_rev2);
        let json_viejo = r#"{"notificacion_complementaria":"2026-03-10"}"#;
        c.execute(
            "INSERT INTO sync_estado (clave, valor) VALUES ($1, $2)",
            &[&clave_vieja, &json_viejo],
        )
        .unwrap();

        let leido_viejo = leer_guardados(&mut c, id_rev2).unwrap();
        assert_eq!(leido_viejo.notificacion_complementaria, Some(f(2026, 3, 10)));
        assert_eq!(leido_viejo.notificacion_invitacion, None);
        assert_eq!(leido_viejo.entrega_complementaria, None);
        assert_eq!(leido_viejo.notificacion_oficio_diferencias, None);
        assert_eq!(leido_viejo.notificacion_no_validacion, None);
        assert_eq!(leido_viejo.entrega_escrito_retomar, None);
        assert!(leido_viejo.registro_siroc.is_empty());

        // Lectura en una sola consulta con LIKE 'plazos_tramite:%'.
        let todos = leer_todos_guardados(&mut c).unwrap();
        assert_eq!(todos.get(&id_rev1), Some(&datos));
        assert_eq!(todos.get(&id_rev2), Some(&leido_viejo));
    }

    #[test]
    fn plazo_que_vence_en_viernes_avisa_sin_mover_la_fecha() {
        let f = |a, m, d| NaiveDate::from_ymd_opt(a, m, d).unwrap();
        // Notificada el viernes 05/06/2026: 10 días hábiles vencen el viernes 19/06/2026.
        let mut guardados = PlazosGuardados {
            notificacion_complementaria: Some(f(2026, 6, 5)),
            ..Default::default()
        };
        let sin_inhabiles = HashSet::new();
        let rev = FechasRevision::default();
        let plazos = calcular_plazos(&rev, &guardados, &sin_inhabiles, f(2026, 6, 8));
        assert_eq!(plazos[3].vence, Some(f(2026, 6, 19)));
        assert!(plazos[3].nota.contains("art. 3 del RACERF"));

        // Notificada un lunes vence en lunes: sin nota.
        guardados.notificacion_complementaria = Some(f(2026, 6, 8));
        let plazos = calcular_plazos(&rev, &guardados, &sin_inhabiles, f(2026, 6, 8));
        assert_eq!(plazos[3].vence, Some(f(2026, 6, 22)));
        assert!(plazos[3].nota.is_empty());
    }

    #[test]
    fn sin_complementaria_dice_hasta_cuando_puede_pedirla_el_imss() {
        let f = |a, m, d| NaiveDate::from_ymd_opt(a, m, d).unwrap();
        let rev = FechasRevision {
            fecha_entrega_revision: Some(f(2026, 6, 1)),
            ..Default::default()
        };
        // 20 días hábiles desde el lunes 01/06/2026: lunes 29/06/2026.
        let plazos = calcular_plazos(&rev, &PlazosGuardados::default(), &HashSet::new(), f(2026, 6, 2));
        assert!(plazos[3].nota.contains("29/06/2026"), "{}", plazos[3].nota);
        assert_eq!(plazos[3].estado, EstadoPlazo::SinFecha);
    }
}
