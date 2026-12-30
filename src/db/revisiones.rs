use std::collections::{HashMap, HashSet};
use chrono::NaiveDate;
use crate::db::local::{Client, GenericClient};
use uuid::Uuid;

use crate::revisiones_lote_logic::{EstadoRevisionLote, RevisionExistente, RevisionPrevia};

#[derive(Clone, Debug, Default)]
pub struct RevisionItem {
    pub id: String,
    pub id_registro_patronal: String,
    pub id_concepto_diferencia: Option<String>,
    pub concepto_diferencia: String,
    pub id_estatus_imss: Option<String>,
    pub estatus_imss: String,
    pub id_estatus: Option<String>,
    pub estatus: String,
    pub nombre: String,
    pub folio: String,
    pub fecha_entrega_imss: Option<NaiveDate>,
    pub fecha_aprobacion_imss: Option<NaiveDate>,
    pub fecha_maxima_aprobacion_imss: Option<NaiveDate>,
    pub fecha_maxima_entrega_revision: Option<NaiveDate>,
    pub fecha_maxima_entrega_imss: Option<NaiveDate>,
    pub fecha_entrega_revision: Option<NaiveDate>,
    pub fecha_aprobacion_prorroga: Option<NaiveDate>,
    pub fecha_entrega_con_prorroga: Option<NaiveDate>,
    /// Inicio del periodo revisado (meses que cubre la corrección). None si no se capturó.
    pub periodo_inicio: Option<NaiveDate>,
    /// Fin del periodo revisado. None si no se capturó.
    pub periodo_fin: Option<NaiveDate>,
    pub pidio_prorroga: bool,
    /// `true` cuando `pidio_prorroga` está activo o existe `fecha_solicitud_prorroga` (no se guarda aparte en BD).
    pub prorroga_pedida: bool,
    pub obras_count: i32,
    pub created_at: String,
}

#[derive(Clone, Debug, Default)]
pub struct RegistroObraItem {
    pub id: String,
    pub id_revision: String,
    pub id_registro_patronal: String,
    pub numero: String,
    pub clase: String,
    pub tipo_obra: String,
    pub fecha_inicio: Option<NaiveDate>,
    pub fecha_fin: Option<NaiveDate>,
    pub ubicacion: String,
    pub superficie_construido: f64,
    /// None = monto sin capturar (NULL o 0 en BD).
    pub monto: Option<f64>,
    pub delegacion: String,
    pub subdelegacion: String,
    pub created_at: String,
    pub creado_usuario: bool,
}

#[derive(Clone, Debug, Default)]
pub struct EstatusOption {
    pub id: String,
    pub nombre: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConceptoOption {
    pub id: String,
    pub tipo: String,
    pub nombre: String,
    pub tipo_concepto: String,
    pub etiqueta: String,
}

/// Rechaza años que solo salen de un error al teclear: «25/12/26» se leería como el año 26 y «1220» como tal.
pub fn anio_posible(fecha: NaiveDate) -> bool {
    use chrono::Datelike;
    (1940..=2100).contains(&fecha.year())
}

pub fn parse_date_opt(s: &str) -> Option<NaiveDate> {
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed == "-- / -- / ----" || trimmed == "----/--/--" {
        return None;
    }
    ["%d/%m/%Y", "%Y-%m-%d", "%d-%m-%Y"]
        .iter()
        .find_map(|formato| NaiveDate::parse_from_str(trimmed, formato).ok())
        .filter(|d| anio_posible(*d))
}

/// ¿Ya pasó la fecha máxima de entrega? Vencida desde el día siguiente a la fecha; sin fecha, no.
pub fn entrega_vencida(fecha_maxima: Option<NaiveDate>, hoy: NaiveDate) -> bool {
    fecha_maxima.is_some_and(|f| hoy > f)
}

/// Límite real de entrega de la revisión: si pidió prórroga, está aprobada y hay fecha con
/// prórroga, devuelve la mayor entre `fecha_maxima` y `fecha_entrega_con_prorroga`; en otro
/// caso devuelve `fecha_maxima`.
pub fn limite_entrega_revision(
    fecha_maxima: Option<NaiveDate>,
    pidio_prorroga: bool,
    fecha_aprobacion_prorroga: Option<NaiveDate>,
    fecha_entrega_con_prorroga: Option<NaiveDate>,
) -> Option<NaiveDate> {
    if pidio_prorroga && fecha_aprobacion_prorroga.is_some() {
        if let Some(con_prorroga) = fecha_entrega_con_prorroga {
            return Some(match fecha_maxima {
                Some(max) => max.max(con_prorroga),
                None => con_prorroga,
            });
        }
    }
    fecha_maxima
}

/// Estado del cumplimiento del plazo máximo de entrega de la revisión.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EstadoEntregaRevision {
    /// Sin entregar y todavía en plazo (o sin fecha máxima).
    EnPlazo,
    /// Sin entregar, ya pasó el plazo de 40 días y sigue dentro de la prórroga aprobada.
    EnProrroga,
    /// Sin entregar y la fecha límite (o prórroga aprobada) ya pasó.
    Vencida,
    /// Entregada en o antes de la fecha máxima (o sin fecha máxima registrada).
    EntregadaEnPlazo,
    /// Entregada después del plazo de 40 días pero dentro de la prórroga aprobada.
    EntregadaConProrroga,
    /// Entregada después de la fecha límite.
    EntregadaFueraDePlazo,
}

impl EstadoEntregaRevision {
    /// true solo cuando sigue sin entregar y ya pasó la fecha límite.
    pub fn es_vencida(self) -> bool {
        self == Self::Vencida
    }

    /// true cuando se entregó dentro del plazo máximo o dentro de la prórroga aprobada (verde #047857).
    pub fn es_entregada_en_plazo(self) -> bool {
        matches!(self, Self::EntregadaEnPlazo | Self::EntregadaConProrroga)
    }

    /// Subetiqueta para mostrar en la tarjeta; cadena vacía para conservar el texto por defecto sin entregar.
    pub fn texto_entregada(self) -> &'static str {
        match self {
            Self::EntregadaEnPlazo => "Entregada en plazo",
            Self::EntregadaConProrroga => "Entregada con prórroga",
            Self::EntregadaFueraDePlazo => "Entregada fuera de plazo",
            Self::EnProrroga => "En prórroga",
            Self::EnPlazo | Self::Vencida => "",
        }
    }
}

/// Calcula el estado de entrega de la revisión comparando contra el plazo de 40 días
/// (`fecha_maxima`) y el `limite` real devuelto por `limite_entrega_revision`.
pub fn estado_entrega_revision(
    fecha_maxima: Option<NaiveDate>,
    limite: Option<NaiveDate>,
    fecha_entrega: Option<NaiveDate>,
    hoy: NaiveDate,
) -> EstadoEntregaRevision {
    let limite_efectivo = limite.or(fecha_maxima);
    let hay_prorroga =
        matches!((fecha_maxima, limite_efectivo), (Some(max), Some(lim)) if lim > max);
    match fecha_entrega {
        Some(entrega) => match (fecha_maxima, limite_efectivo) {
            (Some(maxima), _) if entrega <= maxima => EstadoEntregaRevision::EntregadaEnPlazo,
            (_, Some(lim)) if entrega > lim => EstadoEntregaRevision::EntregadaFueraDePlazo,
            (Some(_), Some(_)) if hay_prorroga => EstadoEntregaRevision::EntregadaConProrroga,
            _ => EstadoEntregaRevision::EntregadaEnPlazo,
        },
        None => {
            if entrega_vencida(limite_efectivo, hoy) {
                EstadoEntregaRevision::Vencida
            } else if hay_prorroga && entrega_vencida(fecha_maxima, hoy) {
                EstadoEntregaRevision::EnProrroga
            } else {
                EstadoEntregaRevision::EnPlazo
            }
        }
    }
}

pub fn format_date_opt(d: Option<NaiveDate>) -> String {
    match d {
        Some(date) => date.format("%d/%m/%Y").to_string(),
        None => "-- / -- / ----".to_string(),
    }
}

pub fn add_business_days(
    start: NaiveDate,
    count: usize,
    holidays: Option<&HashSet<NaiveDate>>,
) -> NaiveDate {
    use chrono::Datelike;
    let mut added = 0;
    let mut cur = start;
    while added < count {
        cur = cur.succ_opt().unwrap_or(cur);
        let is_weekend = cur.weekday().number_from_monday() > 5;
        let is_holiday = holidays.map(|h| h.contains(&cur)).unwrap_or(false);
        if !is_weekend && !is_holiday {
            added += 1;
        }
    }
    cur
}

pub fn fetch_imss_inhabiles(client: &mut Client) -> Result<HashSet<NaiveDate>, String> {
    let rows = client
        .query("SELECT fecha FROM imss_inhabiles", &[])
        .map_err(|e| format!("Error consultando imss_inhabiles: {}", e))?;
    let mut set = HashSet::new();
    for r in rows {
        let f: NaiveDate = r.get(0);
        set.insert(f);
    }
    Ok(set)
}

pub fn fetch_revisiones_by_rp(client: &mut Client, id_rp: &str) -> Result<Vec<RevisionItem>, String> {
    let rp_uuid = Uuid::parse_str(id_rp).map_err(|e| format!("UUID inválido de RP: {}", e))?;

    let query = r#"
        SELECT 
            r.id,
            r.id_registro_patronal,
            r.id_concepto_diferencia,
            COALESCE(c.nombre, 'Sin Concepto Asignado') AS concepto_diferencia,
            r.id_estatus_imss,
            COALESCE(e_imss.nombre, 'CORP 01') AS estatus_imss,
            r.id_estatus,
            COALESCE(e.nombre, 'INICIADA') AS estatus,
            COALESCE(r.nombre, 'Revisión Sin Nombre') AS nombre,
            COALESCE(r.folio, 'S/F') AS folio,
            r.fecha_entrega_imss,
            r.fecha_aprobacion_imss,
            r.fecha_maxima_aprobacion_imss,
            r.fecha_maxima_entrega_revision,
            r.fecha_maxima_entrega_imss,
            r.fecha_entrega_revision,
            r.fecha_aprobacion_prorroga,
            r.fecha_entrega_con_prorroga,
            COALESCE(r.pidio_prorroga, false) AS pidio_prorroga,
            (SELECT COUNT(*) FROM registros_obras ro WHERE ro.id_revision = r.id AND COALESCE(ro.creado_usuario, false) = true AND ro.activa = true) AS obras_count,
            TO_CHAR(r.created_at, 'YYYY-MM-DD HH24:MI:SS') AS created_at_str,
            r.periodo_inicio,
            r.periodo_fin
        FROM revisiones r
        LEFT JOIN conceptos c ON c.id = r.id_concepto_diferencia
        LEFT JOIN estatus e_imss ON e_imss.id = r.id_estatus_imss
        LEFT JOIN estatus e ON e.id = r.id_estatus
        WHERE r.id_registro_patronal = $1
        ORDER BY r.created_at DESC;
    "#;

    let rows = client.query(query, &[&rp_uuid]).map_err(|e| e.to_string())?;

    // Días inhábiles, fechas adicionales y `espontanea` se leen una sola vez por llamada.
    let inhabiles = fetch_imss_inhabiles(client).unwrap_or_default();
    let plazos_por_rev = crate::plazos_tramite::leer_todos_guardados(client).unwrap_or_else(|e| {
        log::warn!("No se pudieron leer plazos_tramite para las revisiones del RP: {e}");
        Default::default()
    });
    let espontanea_por_rev = crate::db::corp02_datos::leer_espontanea_por_revision(client);
    let guardados_vacio = crate::plazos_tramite::PlazosGuardados::default();

    let mut list = Vec::new();
    for row in rows {
        let id_u: Uuid = row.get(0);
        let id_rp_u: Uuid = row.get(1);
        let id_conc_u: Option<Uuid> = row.get(2);
        let concepto_diff: String = row.get(3);
        let id_e_imss_u: Option<Uuid> = row.get(4);
        let e_imss_nom: String = row.get(5);
        let id_e_u: Option<Uuid> = row.get(6);
        let e_nom: String = row.get(7);
        let nombre: String = row.get(8);
        let folio: String = row.get(9);
        let f_ent_imss: Option<NaiveDate> = row.get(10);
        let f_aprob_imss: Option<NaiveDate> = row.get(11);
        let f_ent_rev: Option<NaiveDate> = row.get(15);
        let f_aprob_pror: Option<NaiveDate> = row.get(16);
        let pidio_pror: bool = row.get(18);
        let obras_count: i32 = row.get(19);
        let created_at: String = row.get(20);
        let periodo_ini: Option<NaiveDate> = row.get(21);
        let periodo_fin_val: Option<NaiveDate> = row.get(22);

        let guardados = plazos_por_rev.get(&id_u).unwrap_or(&guardados_vacio);
        let espontanea = espontanea_por_rev.get(&id_u).copied().unwrap_or(true);
        let fechas_rev = crate::plazos_tramite::FechasRevision {
            fecha_entrega_imss: f_ent_imss,
            fecha_aprobacion_imss: f_aprob_imss,
            fecha_entrega_revision: f_ent_rev,
            pidio_prorroga: pidio_pror,
            fecha_aprobacion_prorroga: f_aprob_pror,
            espontanea,
        };
        let limites = crate::plazos_tramite::limites_revision(&fechas_rev, guardados, &inhabiles);
        let prorroga_pedida = pidio_pror || guardados.solicitud_prorroga.is_some();

        list.push(RevisionItem {
            id: id_u.to_string(),
            id_registro_patronal: id_rp_u.to_string(),
            id_concepto_diferencia: id_conc_u.map(|u| u.to_string()),
            concepto_diferencia: concepto_diff.trim().to_string(),
            id_estatus_imss: id_e_imss_u.map(|u| u.to_string()),
            estatus_imss: e_imss_nom.trim().to_string(),
            id_estatus: id_e_u.map(|u| u.to_string()),
            estatus: e_nom.trim().to_string(),
            nombre: nombre.trim().to_string(),
            folio: folio.trim().to_string(),
            fecha_entrega_imss: f_ent_imss,
            fecha_aprobacion_imss: f_aprob_imss,
            fecha_maxima_aprobacion_imss: limites.maxima_aprobacion,
            fecha_maxima_entrega_revision: limites.maxima_entrega,
            fecha_maxima_entrega_imss: limites.maxima_revision_imss,
            fecha_entrega_revision: f_ent_rev,
            fecha_aprobacion_prorroga: f_aprob_pror,
            fecha_entrega_con_prorroga: limites.con_prorroga,
            periodo_inicio: periodo_ini,
            periodo_fin: periodo_fin_val,
            pidio_prorroga: pidio_pror,
            prorroga_pedida,
            obras_count,
            created_at,
        });
    }

    Ok(list)
}

pub fn fetch_obras_by_revision(client: &mut Client, id_revision: &str) -> Result<Vec<RegistroObraItem>, String> {
    let rev_uuid = Uuid::parse_str(id_revision).map_err(|e| format!("UUID inválido de Revisión: {}", e))?;

    let query = r#"
        SELECT 
            id,
            id_revision,
            id_registro_patronal,
            COALESCE(numero, '') AS numero,
            COALESCE(clase, '') AS clase,
            COALESCE(tipo_obra, '') AS tipo_obra,
            fecha_inicio,
            fecha_fin,
            COALESCE(ubicacion, '') AS ubicacion,
            COALESCE(superficie_construido, 0.0) AS superficie_construido,
            monto,
            COALESCE(delegacion, '') AS delegacion,
            COALESCE(subdelegacion, '') AS subdelegacion,
            TO_CHAR(created_at, 'YYYY-MM-DD HH24:MI:SS') AS created_at_str,
            COALESCE(creado_usuario, false) AS creado_usuario
        FROM registros_obras
        WHERE id_revision = $1 AND COALESCE(creado_usuario, false) = true AND activa = true
        ORDER BY created_at DESC;
    "#;

    let rows = client.query(query, &[&rev_uuid]).map_err(|e| e.to_string())?;

    let mut list = Vec::new();
    for row in rows {
        let id_u: Uuid = row.get(0);
        let id_rev_u: Uuid = row.get(1);
        let id_rp_u: Uuid = row.get(2);
        let numero: String = row.get(3);
        let clase: String = row.get(4);
        let tipo_obra: String = row.get(5);
        let fecha_inicio: Option<NaiveDate> = row.get(6);
        let fecha_fin: Option<NaiveDate> = row.get(7);
        let ubicacion: String = row.get(8);
        let superficie: f64 = row.get(9);
        let monto_db: Option<f64> = row.get(10);
        let monto = monto_db.filter(|m| *m > 0.0);
        let delegacion: String = row.get(11);
        let subdelegacion: String = row.get(12);
        let created_at: String = row.get(13);
        let creado_usuario: bool = row.get(14);

        list.push(RegistroObraItem {
            id: id_u.to_string(),
            id_revision: id_rev_u.to_string(),
            id_registro_patronal: id_rp_u.to_string(),
            numero: numero.trim().to_string(),
            clase: clase.trim().to_string(),
            tipo_obra: tipo_obra.trim().to_string(),
            fecha_inicio,
            fecha_fin,
            ubicacion: ubicacion.trim().to_string(),
            superficie_construido: superficie,
            monto,
            delegacion: delegacion.trim().to_string(),
            subdelegacion: subdelegacion.trim().to_string(),
            created_at,
            creado_usuario,
        });
    }

    Ok(list)
}

pub fn fetch_estatus_options(client: &mut Client) -> Result<Vec<EstatusOption>, String> {
    let rows = client
        .query("SELECT id, nombre FROM estatus ORDER BY nombre ASC", &[])
        .map_err(|e| e.to_string())?;

    let mut list = Vec::new();
    for row in rows {
        let id_u: Uuid = row.get(0);
        let nombre: String = row.get(1);
        list.push(EstatusOption {
            id: id_u.to_string(),
            nombre: nombre.trim().to_string(),
        });
    }
    Ok(list)
}

fn normalizar_clave_concepto(texto: &str) -> String {
    texto.split_whitespace().collect::<Vec<_>>().join(" ").to_uppercase()
}

/// Construye pares `(etiqueta, id)` únicos y ordenados para el combo «Concepto Diferencia».
///
/// - Omite conceptos cuyo nombre queda vacío al recortar espacios.
/// - Si el nombre es único (sin distinguir mayúsculas ni espacios sobrantes), la etiqueta es el nombre.
/// - Si el nombre se repite entre tipos de concepto, agrega `({TIPO_CONCEPTO})`.
/// - Si aun así se repite dentro del mismo tipo de concepto, agrega el código SAT (`({TIPO_CONCEPTO} {TIPO})`).
pub fn construir_etiquetas_conceptos(conceptos: &[ConceptoOption]) -> Vec<(String, String)> {
    let mut limpios: Vec<(String, String, String, String, String)> =
        Vec::with_capacity(conceptos.len());
    let mut conteo_nombre: HashMap<String, usize> = HashMap::new();
    let mut conteo_nombre_tipo: HashMap<(String, String), usize> = HashMap::new();

    for c in conceptos {
        let nombre = c.nombre.trim();
        if nombre.is_empty() {
            continue;
        }
        let id = c.id.trim().to_string();
        let tipo = c.tipo.trim().to_string();
        let tipo_concepto = c.tipo_concepto.trim().to_uppercase();
        let clave_nombre = normalizar_clave_concepto(nombre);

        *conteo_nombre.entry(clave_nombre.clone()).or_insert(0) += 1;
        *conteo_nombre_tipo
            .entry((clave_nombre.clone(), tipo_concepto.clone()))
            .or_insert(0) += 1;

        limpios.push((id, tipo, nombre.to_string(), tipo_concepto, clave_nombre));
    }

    let mut resultado: Vec<(String, String)> = limpios
        .into_iter()
        .map(|(id, tipo, nombre, tipo_concepto, clave_nombre)| {
            let etiqueta = if conteo_nombre.get(&clave_nombre).copied().unwrap_or(0) > 1 {
                let repetido_en_tipo = conteo_nombre_tipo
                    .get(&(clave_nombre, tipo_concepto.clone()))
                    .copied()
                    .unwrap_or(0)
                    > 1;
                if repetido_en_tipo && !tipo_concepto.is_empty() && !tipo.is_empty() {
                    format!("{} ({} {})", nombre, tipo_concepto, tipo)
                } else if !tipo_concepto.is_empty() {
                    format!("{} ({})", nombre, tipo_concepto)
                } else if !tipo.is_empty() {
                    format!("{} ({})", nombre, tipo)
                } else {
                    nombre
                }
            } else {
                nombre
            };
            (etiqueta, id)
        })
        .collect();

    resultado.sort_by(|a, b| {
        normalizar_clave_concepto(&a.0)
            .cmp(&normalizar_clave_concepto(&b.0))
            .then_with(|| a.0.cmp(&b.0))
            .then_with(|| a.1.cmp(&b.1))
    });
    resultado
}

pub fn fetch_conceptos_options(client: &mut Client) -> Result<Vec<ConceptoOption>, String> {
    let rows = client
        .query(
            r#"
            SELECT c.id, c.tipo, c.nombre, t.nombre
            FROM conceptos c
            JOIN tipos_conceptos t ON t.id = c.id_tipo_concepto
            "#,
            &[],
        )
        .map_err(|e| e.to_string())?;

    let mut crudos = Vec::with_capacity(rows.len());
    for row in rows {
        let id_u: Uuid = row.get(0);
        let tipo: String = row.get(1);
        let nombre: String = row.get(2);
        let tipo_concepto: String = row.get(3);
        crudos.push(ConceptoOption {
            id: id_u.to_string(),
            tipo: tipo.trim().to_string(),
            nombre: nombre.trim().to_string(),
            tipo_concepto: tipo_concepto.trim().to_string(),
            etiqueta: String::new(),
        });
    }

    let etiquetas = construir_etiquetas_conceptos(&crudos);
    let mut por_id: HashMap<String, ConceptoOption> =
        crudos.into_iter().map(|c| (c.id.clone(), c)).collect();

    let mut list = Vec::with_capacity(etiquetas.len());
    for (etiqueta, id) in etiquetas {
        if let Some(mut opt) = por_id.remove(&id) {
            opt.etiqueta = etiqueta;
            list.push(opt);
        }
    }
    Ok(list)
}

pub fn parse_optional_uuid(val: Option<&str>) -> Option<Uuid> {
    match val {
        Some(s) => {
            let s_trimmed = s.trim();
            if s_trimmed.is_empty() || s_trimmed.starts_with("--") || s_trimmed == "Sin Concepto Asignado" {
                None
            } else {
                Uuid::parse_str(s_trimmed).ok()
            }
        }
        None => None,
    }
}

/// Resuelve la fase inicial canónica (`INICIADA` / `CORP 01` si no trae estatus, o la fase equivalente
/// si llega un estatus desde un lote o formulario) y garantiza que exista en la tabla `estatus`.
fn resolver_fase_inicial_tx<C: GenericClient>(
    c: &mut C,
    tipo: crate::db::fases_revision::TipoFase,
    id_opt: Option<&str>,
    nombre_raw: &str,
) -> Result<(Uuid, &'static str), String> {
    use crate::db::fases_revision::{fase_canonica, obtener_o_crear_estatus_tx};

    let nombre_desde_id: Option<String> = if let Some(uuid) = parse_optional_uuid(id_opt) {
        c.query_opt("SELECT nombre FROM estatus WHERE id = $1 LIMIT 1", &[&uuid])
            .map_err(|e| format!("Error consultando estatus: {}", e))?
            .map(|r| r.get(0))
    } else {
        None
    };

    let fuente = nombre_desde_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            let t = nombre_raw.trim();
            if t.is_empty() || t.starts_with("--") {
                None
            } else {
                Some(t)
            }
        })
        .unwrap_or("");

    let canon = fase_canonica(tipo, fuente);
    let id = obtener_o_crear_estatus_tx(c, canon)?;
    Ok((id, canon))
}

pub fn create_revision(client: &mut Client, item: &RevisionItem) -> Result<RevisionItem, String> {
    let mut tx = client
        .transaction()
        .map_err(|e| format!("Error iniciando transacción al crear revisión: {}", e))?;
    let creada = create_revision_tx(&mut tx, item)?;
    tx.commit()
        .map_err(|e| format!("Error confirmando creación de revisión: {}", e))?;
    Ok(creada)
}

/// Versión genérica de `create_revision` para ejecutar dentro de una transacción.
pub fn create_revision_tx<C: GenericClient>(c: &mut C, item: &RevisionItem) -> Result<RevisionItem, String> {
    use crate::db::fases_revision::{registrar_inicio_tx, TipoFase};

    let rp_uuid = Uuid::parse_str(&item.id_registro_patronal)
        .map_err(|e| format!("ID de Registro Patronal inválido: {}", e))?;

    let rp_row = c
        .query_opt("SELECT registro FROM registros_patronales WHERE id = $1", &[&rp_uuid])
        .map_err(|e| format!("Error verificando registro patronal: {}", e))?;
    if let Some(r) = rp_row {
        let rp_reg: String = r.get(0);
        crate::validation::validate_registro_patronal(&rp_reg)
            .map_err(|e| format!("No se puede crear la revisión: {}", e))?;
    } else {
        return Err("El registro patronal especificado no existe.".to_string());
    }

    let conc_uuid = parse_optional_uuid(item.id_concepto_diferencia.as_deref());
    let (estatus_uuid, estatus_nombre) =
        resolver_fase_inicial_tx(c, TipoFase::Revision, item.id_estatus.as_deref(), &item.estatus)?;
    let (estatus_imss_uuid, estatus_imss_nombre) = resolver_fase_inicial_tx(
        c,
        TipoFase::DictamenImss,
        item.id_estatus_imss.as_deref(),
        &item.estatus_imss,
    )?;
    if estatus_imss_nombre == "CORP 03" && !item.pidio_prorroga {
        return Err(
            "No se puede asignar CORP 03 si la revisión no tiene prórroga registrada.".to_string(),
        );
    }

    let query = r#"
        INSERT INTO revisiones (
            id_registro_patronal,
            id_concepto_diferencia,
            id_estatus_imss,
            id_estatus,
            nombre,
            folio,
            fecha_entrega_imss,
            fecha_aprobacion_imss,
            fecha_maxima_aprobacion_imss,
            fecha_maxima_entrega_revision,
            fecha_maxima_entrega_imss,
            fecha_entrega_revision,
            fecha_aprobacion_prorroga,
            fecha_entrega_con_prorroga,
            pidio_prorroga,
            periodo_inicio,
            periodo_fin,
            created_by
        ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18)
        RETURNING id, TO_CHAR(created_at, 'YYYY-MM-DD HH24:MI:SS');
    "#;

    let clean_nombre = item.nombre.trim().to_uppercase();
    let clean_folio = item.folio.trim().to_uppercase();
    let folio_opt = if clean_folio.is_empty() || clean_folio == "S/F" {
        None
    } else {
        Some(clean_folio.clone())
    };
    let autor = crate::db::analistas::id_analista_actual();

    let row = c
        .query_one(
            query,
            &[
                &rp_uuid,
                &conc_uuid,
                &estatus_imss_uuid,
                &estatus_uuid,
                &clean_nombre,
                &folio_opt,
                &item.fecha_entrega_imss,
                &item.fecha_aprobacion_imss,
                &item.fecha_maxima_aprobacion_imss,
                &item.fecha_maxima_entrega_revision,
                &item.fecha_maxima_entrega_imss,
                &item.fecha_entrega_revision,
                &item.fecha_aprobacion_prorroga,
                &item.fecha_entrega_con_prorroga,
                &item.pidio_prorroga,
                &item.periodo_inicio,
                &item.periodo_fin,
                &autor,
            ],
        )
        .map_err(|e| {
            crate::app_logger::log_db_simple_error("revisiones", "INSERT", &e.to_string());
            format!("Error al crear revisión: {}", e)
        })?;

    let new_id: Uuid = row.get(0);
    let created_at: String = row.get(1);

    registrar_inicio_tx(c, new_id, estatus_uuid, estatus_imss_uuid)?;

    crate::app_logger::log_db_write(
        "revisiones",
        "INSERT",
        &format!("id={}, id_registro_patronal={}, nombre='{}', folio='{:?}'", new_id, rp_uuid, clean_nombre, folio_opt),
        query,
    );

    let mut res = item.clone();
    res.id = new_id.to_string();
    res.id_concepto_diferencia = conc_uuid.map(|u| u.to_string());
    res.id_estatus_imss = Some(estatus_imss_uuid.to_string());
    res.estatus_imss = estatus_imss_nombre.to_string();
    res.id_estatus = Some(estatus_uuid.to_string());
    res.estatus = estatus_nombre.to_string();
    res.nombre = clean_nombre;
    res.folio = folio_opt.unwrap_or_else(|| "S/F".to_string());
    res.created_at = created_at;
    Ok(res)
}

/// Recalcula y guarda las fechas límite de una revisión usando el mismo camino que el modal
/// «Fechas y plazos» (`fetch_revisiones_by_rp` + `update_revision`).
/// Devuelve `true` si la revisión existe y se actualizó.
pub fn actualizar_limites_revision(
    client: &mut Client,
    id_rp: &str,
    id_rev: Uuid,
) -> Result<bool, String> {
    let id_rev_str = id_rev.to_string();
    let revs = fetch_revisiones_by_rp(client, id_rp)?;
    let Some(item) = revs.into_iter().find(|r| r.id == id_rev_str) else {
        return Ok(false);
    };
    update_revision(client, &item)?;
    Ok(true)
}

pub fn update_revision(client: &mut Client, item: &RevisionItem) -> Result<RevisionItem, String> {
    use crate::db::fases_revision::{indice_fase, TipoFase};

    let rev_uuid = Uuid::parse_str(&item.id)
        .map_err(|e| format!("ID de Revisión inválido: {}", e))?;

    // Los estatus solo cambian mediante `fases_revision::{avanzar, regresar}` para mantener el historial.
    let actual = client
        .query_opt(
            "SELECT r.id_estatus, COALESCE(e.nombre, 'INICIADA'), \
                    r.id_estatus_imss, COALESCE(e_imss.nombre, 'CORP 01') \
               FROM revisiones r \
               LEFT JOIN estatus e ON e.id = r.id_estatus \
               LEFT JOIN estatus e_imss ON e_imss.id = r.id_estatus_imss \
              WHERE r.id = $1",
            &[&rev_uuid],
        )
        .map_err(|e| format!("Error consultando revisión: {}", e))?
        .ok_or_else(|| "La revisión no existe.".to_string())?;
    let id_estatus_actual: Option<Uuid> = actual.get(0);
    let estatus_actual: String = actual.get(1);
    let id_estatus_imss_actual: Option<Uuid> = actual.get(2);
    let estatus_imss_actual: String = actual.get(3);

    if !item.pidio_prorroga && indice_fase(TipoFase::DictamenImss, &estatus_imss_actual) == 2 {
        return Err(
            "No se puede quitar la prórroga mientras el dictamen IMSS esté en CORP 03. Regresa primero el dictamen a CORP 02."
                .to_string(),
        );
    }

    let conc_uuid = parse_optional_uuid(item.id_concepto_diferencia.as_deref());

    let query = r#"
        UPDATE revisiones SET
            id_concepto_diferencia = $2,
            nombre = $3,
            folio = $4,
            fecha_entrega_imss = $5,
            fecha_aprobacion_imss = $6,
            fecha_maxima_aprobacion_imss = $7,
            fecha_maxima_entrega_revision = $8,
            fecha_maxima_entrega_imss = $9,
            fecha_entrega_revision = $10,
            fecha_aprobacion_prorroga = $11,
            fecha_entrega_con_prorroga = $12,
            pidio_prorroga = $13,
            periodo_inicio = $14,
            periodo_fin = $15
        WHERE id = $1;
    "#;

    let clean_nombre = item.nombre.trim().to_uppercase();
    let clean_folio = item.folio.trim().to_uppercase();
    let folio_opt = if clean_folio.is_empty() || clean_folio == "S/F" {
        None
    } else {
        Some(clean_folio.clone())
    };

    client
        .execute(
            query,
            &[
                &rev_uuid,
                &conc_uuid,
                &clean_nombre,
                &folio_opt,
                &item.fecha_entrega_imss,
                &item.fecha_aprobacion_imss,
                &item.fecha_maxima_aprobacion_imss,
                &item.fecha_maxima_entrega_revision,
                &item.fecha_maxima_entrega_imss,
                &item.fecha_entrega_revision,
                &item.fecha_aprobacion_prorroga,
                &item.fecha_entrega_con_prorroga,
                &item.pidio_prorroga,
                &item.periodo_inicio,
                &item.periodo_fin,
            ],
        )
        .map_err(|e| {
            crate::app_logger::log_db_simple_error("revisiones", "UPDATE", &e.to_string());
            format!("Error al actualizar revisión: {}", e)
        })?;

    crate::app_logger::log_db_write(
        "revisiones",
        "UPDATE",
        &format!("id={}, nombre='{}', folio='{:?}'", rev_uuid, clean_nombre, folio_opt),
        query,
    );

    let mut res = item.clone();
    res.id_concepto_diferencia = conc_uuid.map(|u| u.to_string());
    res.id_estatus_imss = id_estatus_imss_actual.map(|u| u.to_string());
    res.estatus_imss = estatus_imss_actual.trim().to_string();
    res.id_estatus = id_estatus_actual.map(|u| u.to_string());
    res.estatus = estatus_actual.trim().to_string();
    res.nombre = clean_nombre;
    res.folio = folio_opt.unwrap_or_else(|| "S/F".to_string());
    Ok(res)
}

pub fn delete_revision(client: &mut Client, id: &str) -> Result<(), String> {
    let rev_uuid = Uuid::parse_str(id).map_err(|e| format!("ID de Revisión inválido: {}", e))?;

    let mut tx = client
        .transaction()
        .map_err(|e| format!("Error iniciando transacción: {}", e))?;

    // 1. Desvincular nóminas maestras de esta revisión (las nóminas y sus CFDIs pertenecen al registro patronal y persisten)
    tx.execute(
        "UPDATE nominas SET id_revision = NULL WHERE id_revision = $1",
        &[&rev_uuid],
    ).map_err(|e| {
        crate::app_logger::log_db_simple_error("nominas", "UPDATE", &e.to_string());
        format!("Error al desvincular nóminas de la revisión: {}", e)
    })?;

    // 2. Eliminar la revisión en sí (por ON DELETE CASCADE se eliminan liquidaciones, registros_obras, nominas, etc.)
    tx.execute("DELETE FROM revisiones WHERE id = $1", &[&rev_uuid])
        .map_err(|e| {
            crate::app_logger::log_db_simple_error("revisiones", "DELETE", &e.to_string());
            format!("Error al eliminar revisión: {}", e)
        })?;
    crate::app_logger::log_db_write(
        "revisiones",
        "DELETE",
        &format!("id={}", rev_uuid),
        "DELETE FROM revisiones WHERE id = $1",
    );

    tx.commit()
        .map_err(|e| format!("Error confirmando eliminación de revisión: {}", e))?;
    crate::app_logger::log_db_write(
        "revisiones_tx",
        "COMMIT",
        &format!("Eliminación de revisión {} confirmada", rev_uuid),
        "tx.commit()",
    );
    Ok(())
}

/// Obtiene el registro patronal al que pertenece una revisión. Error si la revisión no existe.
fn fetch_rp_de_revision<C: GenericClient>(c: &mut C, rev_uuid: &Uuid) -> Result<Uuid, String> {
    let row = c
        .query_opt("SELECT id_registro_patronal FROM revisiones WHERE id = $1", &[rev_uuid])
        .map_err(|e| format!("Error consultando la revisión: {}", e))?
        .ok_or_else(|| "La revisión de la obra no existe.".to_string())?;
    Ok(row.get(0))
}

pub fn create_obra(client: &mut Client, item: &RegistroObraItem) -> Result<RegistroObraItem, String> {
    create_obra_tx(client, item)
}

/// Versión genérica de `create_obra` para ejecutar dentro de una transacción.
pub fn create_obra_tx<C: GenericClient>(c: &mut C, item: &RegistroObraItem) -> Result<RegistroObraItem, String> {
    let rev_uuid = Uuid::parse_str(&item.id_revision)
        .map_err(|e| format!("ID de Revisión inválido: {}", e))?;
    let rp_uuid = Uuid::parse_str(&item.id_registro_patronal)
        .map_err(|e| format!("ID de Registro Patronal inválido: {}", e))?;

    let valida = crate::validation::validar_obra(&item.numero, item.fecha_inicio, item.fecha_fin, item.monto)
        .map_err(|errs| errs.join(" "))?;
    let clean_numero = valida.numero.clone();
    let f_ini = valida.fecha_inicio;
    let f_fin = valida.fecha_fin;
    let monto = valida.monto;

    let rp_rev = fetch_rp_de_revision(c, &rev_uuid)?;
    if rp_uuid != rp_rev {
        return Err("El registro patronal de la obra no coincide con el de la revisión.".to_string());
    }

    let clean_clase = item.clase.trim().to_uppercase();
    let clean_tipo_obra = item.tipo_obra.trim().to_uppercase();
    let clean_ubicacion = item.ubicacion.trim().to_uppercase();
    let clean_delegacion = item.delegacion.trim().to_uppercase();
    let clean_subdelegacion = item.subdelegacion.trim().to_uppercase();
    let autor = crate::db::analistas::id_analista_actual();

    let query = r#"
        INSERT INTO registros_obras (
            id_revision,
            id_registro_patronal,
            numero,
            clase,
            tipo_obra,
            fecha_inicio,
            fecha_fin,
            ubicacion,
            superficie_construido,
            monto,
            delegacion,
            subdelegacion,
            creado_usuario,
            created_by
        ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, true, $13)
        ON CONFLICT (id_revision, numero) DO UPDATE SET clase = EXCLUDED.clase,
            tipo_obra = EXCLUDED.tipo_obra,
            fecha_inicio = EXCLUDED.fecha_inicio,
            fecha_fin = EXCLUDED.fecha_fin,
            ubicacion = EXCLUDED.ubicacion,
            superficie_construido = EXCLUDED.superficie_construido,
            monto = EXCLUDED.monto,
            delegacion = EXCLUDED.delegacion,
            subdelegacion = EXCLUDED.subdelegacion,
            creado_usuario = true,
            activa = true,
            updated_by = EXCLUDED.created_by
        RETURNING id, TO_CHAR(created_at, 'YYYY-MM-DD HH24:MI:SS');
    "#;

    let row = c
        .query_one(
            query,
            &[
                &rev_uuid,
                &rp_uuid,
                &clean_numero,
                &clean_clase,
                &clean_tipo_obra,
                &f_ini,
                &f_fin,
                &clean_ubicacion,
                &item.superficie_construido,
                &monto,
                &clean_delegacion,
                &clean_subdelegacion,
                &autor,
            ],
        )
        .map_err(|e| {
            crate::app_logger::log_db_simple_error("registros_obras", "INSERT/UPSERT", &e.to_string());
            format!("Error al crear registro de obra: {}", e)
        })?;

    let new_id: Uuid = row.get(0);
    let created_at: String = row.get(1);

    crate::app_logger::log_db_write(
        "registros_obras",
        "INSERT",
        &format!("id={}, id_revision={}, numero='{}', clase='{}', tipo='{}', monto={:?}", new_id, rev_uuid, clean_numero, clean_clase, clean_tipo_obra, monto),
        query,
    );

    let mut res = item.clone();
    res.id = new_id.to_string();
    res.monto = monto;
    res.numero = clean_numero;
    res.clase = clean_clase;
    res.tipo_obra = clean_tipo_obra;
    res.ubicacion = clean_ubicacion;
    res.delegacion = clean_delegacion;
    res.subdelegacion = clean_subdelegacion;
    res.fecha_inicio = Some(f_ini);
    res.fecha_fin = Some(f_fin);
    res.created_at = created_at;
    res.creado_usuario = true;
    Ok(res)
}

pub fn update_obra(client: &mut Client, item: &RegistroObraItem) -> Result<RegistroObraItem, String> {
    update_obra_tx(client, item)
}

/// Versión genérica de `update_obra` para ejecutar dentro de una transacción.
pub fn update_obra_tx<C: GenericClient>(c: &mut C, item: &RegistroObraItem) -> Result<RegistroObraItem, String> {
    let obra_uuid = Uuid::parse_str(&item.id)
        .map_err(|e| format!("ID de Obra inválido: {}", e))?;

    let valida = crate::validation::validar_obra(&item.numero, item.fecha_inicio, item.fecha_fin, item.monto)
        .map_err(|errs| errs.join(" "))?;
    let clean_numero = valida.numero.clone();
    let f_ini = valida.fecha_inicio;
    let f_fin = valida.fecha_fin;
    let monto = valida.monto;

    let id_revision: Uuid = c
        .query_opt("SELECT id_revision FROM registros_obras WHERE id = $1", &[&obra_uuid])
        .map_err(|e| format!("Error consultando registro de obra: {}", e))?
        .ok_or_else(|| "La obra no existe o fue eliminada.".to_string())?
        .get(0);
    let rp_rev = fetch_rp_de_revision(c, &id_revision)?;

    let clean_clase = item.clase.trim().to_uppercase();
    let clean_tipo_obra = item.tipo_obra.trim().to_uppercase();
    let clean_ubicacion = item.ubicacion.trim().to_uppercase();
    let clean_delegacion = item.delegacion.trim().to_uppercase();
    let clean_subdelegacion = item.subdelegacion.trim().to_uppercase();

    let query = r#"
        UPDATE registros_obras SET
            numero = $2,
            clase = $3,
            tipo_obra = $4,
            fecha_inicio = $5,
            fecha_fin = $6,
            ubicacion = $7,
            superficie_construido = $8,
            monto = $9,
            delegacion = $10,
            subdelegacion = $11,
            creado_usuario = true,
            id_registro_patronal = $12,
            updated_by = $13
        WHERE id = $1;
    "#;
    let autor = crate::db::analistas::id_analista_actual();

    let filas = c
        .execute(
            query,
            &[
                &obra_uuid,
                &clean_numero,
                &clean_clase,
                &clean_tipo_obra,
                &f_ini,
                &f_fin,
                &clean_ubicacion,
                &item.superficie_construido,
                &monto,
                &clean_delegacion,
                &clean_subdelegacion,
                &rp_rev,
                &autor,
            ],
        )
        .map_err(|e| {
            crate::app_logger::log_db_simple_error("registros_obras", "UPDATE", &e.to_string());
            format!("Error al actualizar registro de obra: {}", e)
        })?;
    if filas == 0 {
        return Err("La obra no existe o fue eliminada.".to_string());
    }

    crate::app_logger::log_db_write(
        "registros_obras",
        "UPDATE",
        &format!("id={}, numero='{}', clase='{}', tipo='{}', monto={:?}", obra_uuid, clean_numero, clean_clase, clean_tipo_obra, monto),
        query,
    );

    let mut res = item.clone();
    res.monto = monto;
    res.numero = clean_numero;
    res.clase = clean_clase;
    res.tipo_obra = clean_tipo_obra;
    res.ubicacion = clean_ubicacion;
    res.delegacion = clean_delegacion;
    res.subdelegacion = clean_subdelegacion;
    res.fecha_inicio = Some(f_ini);
    res.fecha_fin = Some(f_fin);
    res.creado_usuario = true;
    Ok(res)
}

/// Borrado lógico de una obra (desactiva la obra y la quita de los tramos; ver `obras_ops`).
pub fn delete_obra(client: &mut Client, id: &str) -> Result<(), String> {
    let obra_uuid = Uuid::parse_str(id).map_err(|e| format!("ID de Obra inválido: {}", e))?;
    crate::db::obras_ops::desactivar_obra(client, obra_uuid).map(|_| ())?;
    crate::app_logger::log_db_write(
        "registros_obras",
        "DESACTIVAR",
        &format!("id={}", obra_uuid),
        "UPDATE registros_obras SET activa = false, desactivada_at = now() WHERE id = $1",
    );
    Ok(())
}

/// Revisiones del registro patronal (nombre y folio) para clasificar el lote de alta masiva.
pub fn fetch_revisiones_existentes<C: GenericClient>(c: &mut C, id_rp: Uuid) -> Result<Vec<RevisionExistente>, String> {
    let rows = c
        .query(
            "SELECT TRIM(nombre), TRIM(folio) FROM revisiones WHERE id_registro_patronal = $1",
            &[&id_rp],
        )
        .map_err(|e| format!("Error consultando revisiones existentes: {}", e))?;
    Ok(rows
        .iter()
        .map(|r| RevisionExistente {
            nombre: r.get(0),
            folio: r.get(1),
        })
        .collect())
}

/// Id del concepto de diferencia por nombre (sin distinguir mayúsculas ni espacios).
pub fn buscar_concepto_id<C: GenericClient>(c: &mut C, nombre: &str) -> Result<Option<Uuid>, String> {
    let row = c
        .query_opt(
            "SELECT id FROM conceptos WHERE UPPER(TRIM(nombre)) = UPPER(TRIM($1)) LIMIT 1",
            &[&nombre],
        )
        .map_err(|e| format!("Error buscando concepto: {}", e))?;
    Ok(row.map(|r| r.get(0)))
}

/// Id del estatus por nombre (sin distinguir mayúsculas ni espacios).
pub fn buscar_estatus_id<C: GenericClient>(c: &mut C, nombre: &str) -> Result<Option<Uuid>, String> {
    let row = c
        .query_opt(
            "SELECT id FROM estatus WHERE UPPER(TRIM(nombre)) = UPPER(TRIM($1)) LIMIT 1",
            &[&nombre],
        )
        .map_err(|e| format!("Error buscando estatus: {}", e))?;
    Ok(row.map(|r| r.get(0)))
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResumenLoteRevisiones {
    /// Nombres (normalizados) de las revisiones creadas.
    pub creadas: Vec<String>,
    pub omitidas: usize,
}

/// Crea las revisiones marcadas para incluir dentro de la transacción recibida. Cualquier error
/// aborta el lote completo (el llamador debe revertir la transacción).
pub fn crear_revisiones_lote_tx(
    tx: &mut crate::db::local::Transaction,
    id_rp: Uuid,
    filas: &[RevisionPrevia],
    inhabiles: &HashSet<NaiveDate>,
) -> Result<ResumenLoteRevisiones, String> {
    let mut resumen = ResumenLoteRevisiones::default();
    for p in filas {
        if !p.incluir {
            resumen.omitidas += 1;
            continue;
        }
        let fila = &p.fila;
        if p.estado != EstadoRevisionLote::Valida {
            return Err(format!(
                "Renglón {}: la fila no es válida y no puede crearse",
                fila.renglon
            ));
        }

        let concepto = fila.concepto.trim();
        let id_concepto = if concepto.is_empty() {
            None
        } else {
            buscar_concepto_id(tx, concepto)?
        };
        let estatus = fila.estatus.trim();
        let id_estatus = if estatus.is_empty() {
            None
        } else {
            buscar_estatus_id(tx, estatus)?
        };

        let item = RevisionItem {
            id_registro_patronal: id_rp.to_string(),
            id_concepto_diferencia: id_concepto.map(|u| u.to_string()),
            concepto_diferencia: if id_concepto.is_some() {
                concepto.to_string()
            } else {
                "Sin Concepto Asignado".to_string()
            },
            id_estatus: id_estatus.map(|u| u.to_string()),
            estatus: estatus.to_string(),
            nombre: fila.nombre.clone(),
            folio: fila.folio.clone().unwrap_or_default(),
            fecha_aprobacion_imss: fila.fecha_aprobacion_imss,
            fecha_maxima_entrega_revision: fila
                .fecha_aprobacion_imss
                .map(|a| add_business_days(a, 40, Some(inhabiles))),
            fecha_entrega_revision: fila.fecha_entrega_revision,
            periodo_inicio: fila.periodo_inicio,
            periodo_fin: fila.periodo_fin,
            ..Default::default()
        };

        let creada = create_revision_tx(tx, &item).map_err(|e| format!("Renglón {}: {}", fila.renglon, e))?;
        resumen.creadas.push(creada.nombre);
    }
    Ok(resumen)
}

/// Envoltorio de `crear_revisiones_lote_tx`: abre la transacción y hace COMMIT si todo sale bien.
pub fn crear_revisiones_lote(
    client: &mut Client,
    id_rp: Uuid,
    filas: &[RevisionPrevia],
    inhabiles: &HashSet<NaiveDate>,
) -> Result<ResumenLoteRevisiones, String> {
    let mut tx = client
        .transaction()
        .map_err(|e| format!("No se pudo iniciar la transacción: {}", e))?;
    let resumen = crear_revisiones_lote_tx(&mut tx, id_rp, filas, inhabiles)?;
    tx.commit()
        .map_err(|e| format!("No se pudo confirmar el lote de revisiones: {}", e))?;
    Ok(resumen)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    #[test]
    fn entrega_vencida_desde_el_dia_siguiente() {
        let f = NaiveDate::from_ymd_opt(2026, 4, 18).unwrap();
        assert!(!entrega_vencida(Some(f), f), "el mismo día todavía está en plazo");
        assert!(entrega_vencida(Some(f), f.succ_opt().unwrap()));
        assert!(!entrega_vencida(Some(f), f.pred_opt().unwrap()));
        assert!(!entrega_vencida(None, f));
    }

    #[test]
    fn estado_entrega_revision_entregada_y_pendiente() {
        let max = NaiveDate::from_ymd_opt(2026, 4, 18).unwrap();
        let antes = max.pred_opt().unwrap();
        let despues = max.succ_opt().unwrap();
        let muy_despues = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();

        // Entregada antes o el mismo día: en plazo y nunca vencida, aunque hoy sea posterior.
        for entrega in [antes, max] {
            let est = estado_entrega_revision(Some(max), Some(max), Some(entrega), muy_despues);
            assert_eq!(est, EstadoEntregaRevision::EntregadaEnPlazo);
            assert!(!est.es_vencida());
            assert!(est.es_entregada_en_plazo());
            assert_eq!(est.texto_entregada(), "Entregada en plazo");
        }

        // Entregada después del máximo: fuera de plazo, pero no marcada como vencida pendiente.
        let fuera = estado_entrega_revision(Some(max), Some(max), Some(despues), muy_despues);
        assert_eq!(fuera, EstadoEntregaRevision::EntregadaFueraDePlazo);
        assert!(!fuera.es_vencida());
        assert!(!fuera.es_entregada_en_plazo());
        assert_eq!(fuera.texto_entregada(), "Entregada fuera de plazo");

        // Entregada sin fecha máxima: se considera entregada en plazo.
        let sin_max = estado_entrega_revision(None, None, Some(antes), muy_despues);
        assert_eq!(sin_max, EstadoEntregaRevision::EntregadaEnPlazo);
        assert!(sin_max.es_entregada_en_plazo());
        assert!(!sin_max.es_vencida());

        // Sin entregar: conserva el comportamiento de entrega_vencida.
        assert_eq!(
            estado_entrega_revision(Some(max), Some(max), None, max),
            EstadoEntregaRevision::EnPlazo
        );
        assert_eq!(
            estado_entrega_revision(Some(max), Some(max), None, despues),
            EstadoEntregaRevision::Vencida
        );
        assert!(estado_entrega_revision(Some(max), Some(max), None, despues).es_vencida());
        assert_eq!(
            estado_entrega_revision(None, None, None, muy_despues),
            EstadoEntregaRevision::EnPlazo
        );
        assert_eq!(
            estado_entrega_revision(Some(max), Some(max), None, despues).texto_entregada(),
            ""
        );
    }

    #[test]
    fn limite_y_estado_con_prorroga_aprobada_y_sin_aprobar() {
        let max = NaiveDate::from_ymd_opt(2026, 4, 18).unwrap();
        let aprob = NaiveDate::from_ymd_opt(2026, 4, 10).unwrap();
        let con_prorroga = NaiveDate::from_ymd_opt(2026, 5, 4).unwrap();
        let dia_siguiente_max = max.succ_opt().unwrap();
        let dia_siguiente_pror = con_prorroga.succ_opt().unwrap();
        let muy_despues = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();

        // Prórroga pedida pero NO aprobada: sigue contando el plazo de 40 días.
        let lim_sin_aprobar = limite_entrega_revision(Some(max), true, None, Some(con_prorroga));
        assert_eq!(lim_sin_aprobar, Some(max));
        assert_eq!(
            estado_entrega_revision(Some(max), lim_sin_aprobar, Some(dia_siguiente_max), muy_despues),
            EstadoEntregaRevision::EntregadaFueraDePlazo
        );
        assert_eq!(
            estado_entrega_revision(Some(max), lim_sin_aprobar, None, dia_siguiente_max),
            EstadoEntregaRevision::Vencida
        );

        // Prórroga aprobada con fecha menor que max: conserva la mayor (max).
        let menor = max.pred_opt().unwrap();
        assert_eq!(
            limite_entrega_revision(Some(max), true, Some(aprob), Some(menor)),
            Some(max)
        );

        // No pidió prórroga aunque haya fechas: sigue contando max.
        assert_eq!(
            limite_entrega_revision(Some(max), false, Some(aprob), Some(con_prorroga)),
            Some(max)
        );

        // Prórroga aprobada sin fecha con prórroga: sigue contando max.
        assert_eq!(
            limite_entrega_revision(Some(max), true, Some(aprob), None),
            Some(max)
        );

        // Prórroga aprobada válida: el límite es fecha_entrega_con_prorroga.
        let lim = limite_entrega_revision(Some(max), true, Some(aprob), Some(con_prorroga));
        assert_eq!(lim, Some(con_prorroga));

        // Entregada antes o el mismo día del plazo de 40 días: sigue siendo "Entregada en plazo".
        let en_40 = estado_entrega_revision(Some(max), lim, Some(max), muy_despues);
        assert_eq!(en_40, EstadoEntregaRevision::EntregadaEnPlazo);
        assert!(en_40.es_entregada_en_plazo());
        assert_eq!(en_40.texto_entregada(), "Entregada en plazo");

        // Entregada después de 40 días y el mismo día del límite con prórroga: "Entregada con prórroga" (verde).
        for ent in [dia_siguiente_max, con_prorroga] {
            let e = estado_entrega_revision(Some(max), lim, Some(ent), muy_despues);
            assert_eq!(e, EstadoEntregaRevision::EntregadaConProrroga);
            assert!(!e.es_vencida());
            assert!(e.es_entregada_en_plazo());
            assert_eq!(e.texto_entregada(), "Entregada con prórroga");
        }

        // Entregada el día siguiente al límite con prórroga: "Entregada fuera de plazo".
        let tarde = estado_entrega_revision(Some(max), lim, Some(dia_siguiente_pror), muy_despues);
        assert_eq!(tarde, EstadoEntregaRevision::EntregadaFueraDePlazo);
        assert!(!tarde.es_entregada_en_plazo());
        assert_eq!(tarde.texto_entregada(), "Entregada fuera de plazo");

        // Sin entregar: el mismo día del plazo de 40 días -> EnPlazo.
        assert_eq!(
            estado_entrega_revision(Some(max), lim, None, max),
            EstadoEntregaRevision::EnPlazo
        );
        // Sin entregar: después de 40 días y hasta el mismo día del límite con prórroga -> EnProrroga.
        for hoy in [dia_siguiente_max, con_prorroga] {
            let e = estado_entrega_revision(Some(max), lim, None, hoy);
            assert_eq!(e, EstadoEntregaRevision::EnProrroga);
            assert!(!e.es_vencida());
            assert!(!e.es_entregada_en_plazo());
            assert_eq!(e.texto_entregada(), "En prórroga");
        }
        // Sin entregar: el día siguiente al límite con prórroga -> Vencida.
        let venc = estado_entrega_revision(Some(max), lim, None, dia_siguiente_pror);
        assert_eq!(venc, EstadoEntregaRevision::Vencida);
        assert!(venc.es_vencida());
    }

    #[test]
    fn test_add_business_days_15() {
        // Viernes 6 de Octubre de 2023 sin festivos
        let start = NaiveDate::from_ymd_opt(2023, 10, 6).unwrap();
        let end = add_business_days(start, 15, None);
        // Debe ser Viernes 27 de Octubre de 2023 (15 días hábiles, saltando fines de semana)
        assert_eq!(end, NaiveDate::from_ymd_opt(2023, 10, 27).unwrap());

        // Lunes 2 de Octubre de 2023
        let start_mon = NaiveDate::from_ymd_opt(2023, 10, 2).unwrap();
        let end_mon = add_business_days(start_mon, 15, None);
        // Debe ser Lunes 23 de Octubre de 2023
        assert_eq!(end_mon, NaiveDate::from_ymd_opt(2023, 10, 23).unwrap());
    }

    #[test]
    fn test_add_business_days_with_imss_holidays() {
        // Aprobación de Revisión IMSS: Lunes 15 de Enero de 2024.
        // Festivos IMSS: 05/Feb (Constitución) y 18/Mar (Natalicio Benito Juárez).
        let mut holidays = HashSet::new();
        holidays.insert(NaiveDate::from_ymd_opt(2024, 2, 5).unwrap());
        holidays.insert(NaiveDate::from_ymd_opt(2024, 3, 18).unwrap());

        let fecha_aprob_imss = NaiveDate::from_ymd_opt(2024, 1, 15).unwrap();
        // 40 días hábiles para entrega de revisión a partir del día siguiente de aprobación:
        let fecha_max_ent_rev = add_business_days(fecha_aprob_imss, 40, Some(&holidays));
        assert_eq!(fecha_max_ent_rev, NaiveDate::from_ymd_opt(2024, 3, 12).unwrap());

        // Fecha de entrega con prórroga: 10 días hábiles después de la Fecha Máxima de Entrega de Revisión
        // Base: 12/Marzo/2024 (Martes)
        // Conteo inicia el día siguiente: Miércoles 13/Mar
        // Días hábiles:
        // 13(1), 14(2), 15(3), [16-17 fin de semana], [18 festivo Benito Juárez],
        // 19(4), 20(5), 21(6), 22(7), [23-24 fin de semana], 25(8), 26(9), 27(10)
        let fecha_ent_pror = add_business_days(fecha_max_ent_rev, 10, Some(&holidays));
        assert_eq!(fecha_ent_pror, NaiveDate::from_ymd_opt(2024, 3, 27).unwrap());
    }

    #[test]
    fn test_parse_optional_uuid_null_and_empty() {
        assert_eq!(parse_optional_uuid(None), None);
        assert_eq!(parse_optional_uuid(Some("")), None);
        assert_eq!(parse_optional_uuid(Some("   ")), None);
        assert_eq!(parse_optional_uuid(Some("-- Seleccionar Concepto Diferencia --")), None);
        assert_eq!(parse_optional_uuid(Some("Sin Concepto Asignado")), None);
        assert_eq!(parse_optional_uuid(Some("invalid-uuid")), None);

        let valid_uuid = "018d4512-3456-7890-abcd-ef0123456789";
        let parsed = parse_optional_uuid(Some(valid_uuid));
        assert!(parsed.is_some());
        assert_eq!(parsed.unwrap().to_string(), valid_uuid);
    }

    #[test]
    fn test_registro_obra_campos_obligatorios_y_opcionales() {
        use crate::validation::validate_registro_obra;

        // Número obligatorio y válido
        let numero = "C1234567";
        assert!(validate_registro_obra(numero).is_ok());

        // Fecha inicio y fin obligatorias y válidas
        let f_ini_str = "01/01/2024";
        let f_fin_str = "31/12/2024";
        let f_ini = parse_date_opt(f_ini_str);
        let f_fin = parse_date_opt(f_fin_str);
        assert!(f_ini.is_some());
        assert!(f_fin.is_some());
        assert!(f_ini.unwrap() <= f_fin.unwrap());

        // Fechas invertidas detectables
        let f_fin_invalida = parse_date_opt("01/01/2023").unwrap();
        assert!(f_ini.unwrap() > f_fin_invalida);

        // Campos opcionales vacíos permitidos
        let item = RegistroObraItem {
            id: "".to_string(),
            id_revision: "rev-1".to_string(),
            id_registro_patronal: "rp-1".to_string(),
            numero: numero.to_string(),
            clase: "".to_string(),
            tipo_obra: "".to_string(),
            fecha_inicio: f_ini,
            fecha_fin: f_fin,
            ubicacion: "".to_string(),
            superficie_construido: 0.0,
            monto: None,
            delegacion: "".to_string(),
            subdelegacion: "".to_string(),
            creado_usuario: true,
            ..Default::default()
        };

        // Sin monto total se alerta para el límite del 18%
        let necesita_aviso_monto = item.monto.map_or(true, |m| m <= 0.0);
        assert!(necesita_aviso_monto, "Sin monto capturado debe emitir aviso para cálculo del 18%");
    }

    #[test]
    fn test_revision_folio_opcional() {
        // Folio vacío o "S/F" debe normalizarse a None para permitir NULL en Postgres sin chocar con UNIQUE constraint
        let folio_vacio = "";
        let opt_vacio = if folio_vacio.trim().is_empty() || folio_vacio.trim() == "S/F" {
            None
        } else {
            Some(folio_vacio.trim().to_uppercase())
        };
        assert!(opt_vacio.is_none());

        let folio_sf = "S/F";
        let opt_sf = if folio_sf.trim().is_empty() || folio_sf.trim() == "S/F" {
            None
        } else {
            Some(folio_sf.trim().to_uppercase())
        };
        assert!(opt_sf.is_none());

        let folio_capturado = "0503/CCE/2026/0153S";
        let opt_capturado = if folio_capturado.trim().is_empty() || folio_capturado.trim() == "S/F" {
            None
        } else {
            Some(folio_capturado.trim().to_uppercase())
        };
        assert_eq!(opt_capturado, Some("0503/CCE/2026/0153S".to_string()));
    }

    #[test]
    fn fecha_con_anio_imposible_no_se_acepta() {
        assert_eq!(parse_date_opt("25/12/2026"), NaiveDate::from_ymd_opt(2026, 12, 25));
        assert_eq!(parse_date_opt("25-12-2026"), NaiveDate::from_ymd_opt(2026, 12, 25));
        for mala in ["25/12/26", "02/05/1220", "25/12/20266", "31/02/2026"] {
            assert_eq!(parse_date_opt(mala), None, "{mala}");
        }
    }

    fn concepto_prueba(id: &str, tipo: &str, nombre: &str, tipo_concepto: &str) -> ConceptoOption {
        ConceptoOption {
            id: id.to_string(),
            tipo: tipo.to_string(),
            nombre: nombre.to_string(),
            tipo_concepto: tipo_concepto.to_string(),
            etiqueta: String::new(),
        }
    }

    #[test]
    fn etiquetas_conceptos_sin_repetidos_y_orden() {
        let conceptos = vec![
            concepto_prueba("id-3", "001", "SUELDO", "PERCEPCIONES"),
            concepto_prueba("id-1", "002", "aguinaldo", "PERCEPCIONES"),
            concepto_prueba("id-2", "003", "  FONDO DE AHORRO  ", "DEDUCCIONES"),
        ];
        assert_eq!(
            construir_etiquetas_conceptos(&conceptos),
            vec![
                ("aguinaldo".to_string(), "id-1".to_string()),
                ("FONDO DE AHORRO".to_string(), "id-2".to_string()),
                ("SUELDO".to_string(), "id-3".to_string()),
            ]
        );
    }

    #[test]
    fn etiquetas_conceptos_repetido_entre_percepciones_y_deducciones() {
        let conceptos = vec![
            concepto_prueba("id-per", "038", "OTROS", "PERCEPCIONES"),
            concepto_prueba("id-ded", "004", "  otros  ", "deducciones"),
            concepto_prueba("id-sueldo", "001", "SUELDO", "PERCEPCIONES"),
            concepto_prueba("id-he-1", "019", "HORAS  EXTRAS", "PERCEPCIONES"),
            concepto_prueba("id-he-2", "020", "horas extras", "OTROS PAGOS"),
        ];
        assert_eq!(
            construir_etiquetas_conceptos(&conceptos),
            vec![
                ("horas extras (OTROS PAGOS)".to_string(), "id-he-2".to_string()),
                ("HORAS  EXTRAS (PERCEPCIONES)".to_string(), "id-he-1".to_string()),
                ("otros (DEDUCCIONES)".to_string(), "id-ded".to_string()),
                ("OTROS (PERCEPCIONES)".to_string(), "id-per".to_string()),
                ("SUELDO".to_string(), "id-sueldo".to_string()),
            ]
        );
    }

    #[test]
    fn etiquetas_conceptos_repetido_dentro_del_mismo_tipo() {
        let conceptos = vec![
            concepto_prueba("id-p-045", "045", "OTROS", "PERCEPCIONES"),
            concepto_prueba("id-p-038", "038", "OTROS", "PERCEPCIONES"),
            concepto_prueba("id-d-004", "004", "Otros", "DEDUCCIONES"),
        ];
        assert_eq!(
            construir_etiquetas_conceptos(&conceptos),
            vec![
                ("Otros (DEDUCCIONES)".to_string(), "id-d-004".to_string()),
                ("OTROS (PERCEPCIONES 038)".to_string(), "id-p-038".to_string()),
                ("OTROS (PERCEPCIONES 045)".to_string(), "id-p-045".to_string()),
            ]
        );
    }

    #[test]
    fn etiquetas_conceptos_omite_nombres_vacios() {
        let conceptos = vec![
            concepto_prueba("id-v1", "001", "", "PERCEPCIONES"),
            concepto_prueba("id-v2", "002", "   ", "DEDUCCIONES"),
            concepto_prueba("id-v3", "003", "\t\n", "PERCEPCIONES"),
            concepto_prueba("id-ok", "021", "VACACIONES", "PERCEPCIONES"),
        ];
        assert_eq!(
            construir_etiquetas_conceptos(&conceptos),
            vec![("VACACIONES".to_string(), "id-ok".to_string())]
        );
    }

    #[test]
    fn fetch_conceptos_options_devuelve_dos_tipos_con_ids_correctos() {
        let mut client = crate::db::local::pruebas::conectar();

        let id_tipo_per = Uuid::now_v7();
        let id_tipo_ded = Uuid::now_v7();
        client
            .execute(
                "INSERT INTO tipos_conceptos (id, nombre) VALUES ($1, $2)",
                &[&id_tipo_per, &"PERCEPCIONES"],
            )
            .expect("insertar tipo percepciones");
        client
            .execute(
                "INSERT INTO tipos_conceptos (id, nombre) VALUES ($1, $2)",
                &[&id_tipo_ded, &"DEDUCCIONES"],
            )
            .expect("insertar tipo deducciones");

        let id_sueldo = Uuid::now_v7();
        let id_otros_per = Uuid::now_v7();
        let id_vacio = Uuid::now_v7();
        let id_isr = Uuid::now_v7();
        let id_otros_ded = Uuid::now_v7();

        for (id, id_tipo, tipo, nombre) in [
            (id_sueldo, id_tipo_per, "001", "SUELDO"),
            (id_otros_per, id_tipo_per, "038", "OTROS"),
            (id_vacio, id_tipo_per, "099", "   "),
            (id_isr, id_tipo_ded, "002", "ISR"),
            (id_otros_ded, id_tipo_ded, "004", "OTROS"),
        ] {
            client
                .execute(
                    "INSERT INTO conceptos (id, id_tipo_concepto, tipo, nombre) VALUES ($1, $2, $3, $4)",
                    &[&id, &id_tipo, &tipo, &nombre],
                )
                .expect("insertar concepto");
        }

        let opciones = fetch_conceptos_options(&mut client).expect("fetch_conceptos_options");
        let pares: Vec<(String, String)> = opciones
            .iter()
            .map(|c| (c.etiqueta.clone(), c.id.clone()))
            .collect();

        assert_eq!(
            pares,
            vec![
                ("ISR".to_string(), id_isr.to_string()),
                ("OTROS (DEDUCCIONES)".to_string(), id_otros_ded.to_string()),
                ("OTROS (PERCEPCIONES)".to_string(), id_otros_per.to_string()),
                ("SUELDO".to_string(), id_sueldo.to_string()),
            ]
        );
        assert_eq!(opciones[1].tipo, "004");
        assert_eq!(opciones[1].tipo_concepto, "DEDUCCIONES");
        assert_eq!(opciones[2].tipo, "038");
        assert_eq!(opciones[2].tipo_concepto, "PERCEPCIONES");
    }
}
