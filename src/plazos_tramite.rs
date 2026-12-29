//! Fechas y plazos legales del trámite de corrección patronal IMSS y registro SIROC.
//!
//! El cálculo de plazos es puro: recibe el conjunto de días inhábiles y `hoy` como parámetros.
//! La persistencia guarda las fechas en columnas sincronizadas de `revisiones` y
//! `registros_obras` (`fecha_registro_siroc`). Mientras un equipo aún tenga datos en el
//! JSON local viejo (`sync_estado`, clave `plazos_tramite:<id_revision>`), la lectura completa
//! los campos NULL con ese JSON y [`pasar_fechas_locales`] migra los valores editables.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use chrono::{Datelike, Duration, NaiveDate, Weekday};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::analistas::id_analista_actual;
use crate::db::corp02_datos;
use crate::db::local::{Client, Row, ToSql};
use crate::db::permisos;
use crate::db::revisiones::add_business_days;
use crate::db::schema::format_pg_error;

/// Prefijo de la clave local vieja en `sync_estado` para los plazos guardados por revisión.
pub const PREFIJO_CLAVE: &str = "plazos_tramite:";

/// Prefijo de la clave local en `sync_estado` para conflictos al migrar fechas viejas.
pub const PREFIJO_CONFLICTO: &str = "plazos_conflicto:";

/// Prefijo para identificar conflictos del campo `fecha_registro_siroc` por `id` de obra.
const PREFIJO_CONFLICTO_SIROC: &str = "siroc:";

/// Días naturales antes del vencimiento para marcar un plazo como «Por vencer».
pub const DIAS_AVISO_POR_VENCER: i64 = 10;

/// Días naturales para retomar una corrección no validada (criterio del despacho).
pub const DIAS_NATURALES_RETOMAR: i64 = 60;

/// Columnas sincronizadas de `revisiones` en orden fijo para lectura y actualización.
const SQL_COLUMNAS_REVISION: &str = "fecha_notificacion_invitacion, \
    fecha_solicitud_prorroga, \
    fecha_notificacion_complementaria, \
    fecha_entrega_complementaria, \
    fecha_notificacion_diferencias, \
    fecha_respuesta_diferencias, \
    fecha_conclusion_imss, \
    fecha_notificacion_no_validacion, \
    fecha_entrega_retomar";

/// Fechas adicionales del trámite guardadas por revisión en columnas sincronizadas.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlazosGuardados {
    pub notificacion_invitacion: Option<NaiveDate>,
    pub solicitud_prorroga: Option<NaiveDate>,
    pub notificacion_complementaria: Option<NaiveDate>,
    pub entrega_complementaria: Option<NaiveDate>,
    pub notificacion_oficio_diferencias: Option<NaiveDate>,
    pub respuesta_oficio_diferencias: Option<NaiveDate>,
    pub conclusion_imss: Option<NaiveDate>,
    pub notificacion_no_validacion: Option<NaiveDate>,
    pub entrega_escrito_retomar: Option<NaiveDate>,
    /// Fecha de registro en SIROC por `id` de obra.
    pub registro_siroc: BTreeMap<String, NaiveDate>,
}

impl PlazosGuardados {
    fn esta_vacio(&self) -> bool {
        self.notificacion_invitacion.is_none()
            && self.solicitud_prorroga.is_none()
            && self.notificacion_complementaria.is_none()
            && self.entrega_complementaria.is_none()
            && self.notificacion_oficio_diferencias.is_none()
            && self.respuesta_oficio_diferencias.is_none()
            && self.conclusion_imss.is_none()
            && self.notificacion_no_validacion.is_none()
            && self.entrega_escrito_retomar.is_none()
            && self.registro_siroc.is_empty()
    }

    fn completar_con(&mut self, respaldo: PlazosGuardados) {
        self.notificacion_invitacion = self.notificacion_invitacion.or(respaldo.notificacion_invitacion);
        self.solicitud_prorroga = self.solicitud_prorroga.or(respaldo.solicitud_prorroga);
        self.notificacion_complementaria =
            self.notificacion_complementaria.or(respaldo.notificacion_complementaria);
        self.entrega_complementaria = self.entrega_complementaria.or(respaldo.entrega_complementaria);
        self.notificacion_oficio_diferencias = self
            .notificacion_oficio_diferencias
            .or(respaldo.notificacion_oficio_diferencias);
        self.respuesta_oficio_diferencias = self
            .respuesta_oficio_diferencias
            .or(respaldo.respuesta_oficio_diferencias);
        self.conclusion_imss = self.conclusion_imss.or(respaldo.conclusion_imss);
        self.notificacion_no_validacion =
            self.notificacion_no_validacion.or(respaldo.notificacion_no_validacion);
        self.entrega_escrito_retomar =
            self.entrega_escrito_retomar.or(respaldo.entrega_escrito_retomar);
        for (id_obra, fecha) in respaldo.registro_siroc {
            self.registro_siroc.entry(id_obra).or_insert(fecha);
        }
    }
}

/// Valor local conservado en un conflicto al migrar datos viejos a columnas sincronizadas.
/// Con `#[serde(untagged)]`, los JSON existentes con fechas siguen leyéndose sin cambios.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ValorConflicto {
    Fecha(NaiveDate),
    Bool(bool),
}

/// Diferencia registrada en `plazos_conflicto:<id_revision>` cuando al migrar datos locales viejos
/// la columna compartida ya tenía un valor distinto.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictoFecha {
    /// Nombre de la columna de `revisiones` (incluida `correccion_espontanea`) o `siroc:<id_obra>`.
    pub campo: String,
    /// Valor que estaba capturado en esta computadora.
    pub valor_local: ValorConflicto,
}

/// Construye la clave local vieja de persistencia para una revisión.
pub fn clave(id_rev: Uuid) -> String {
    format!("{PREFIJO_CLAVE}{id_rev}")
}

/// Construye la clave local de conflictos para una revisión.
pub fn clave_conflicto(id_rev: Uuid) -> String {
    format!("{PREFIJO_CONFLICTO}{id_rev}")
}

fn fila_revision_a_plazos(fila: &Row, inicio: usize) -> PlazosGuardados {
    PlazosGuardados {
        notificacion_invitacion: fila.get(inicio),
        solicitud_prorroga: fila.get(inicio + 1),
        notificacion_complementaria: fila.get(inicio + 2),
        entrega_complementaria: fila.get(inicio + 3),
        notificacion_oficio_diferencias: fila.get(inicio + 4),
        respuesta_oficio_diferencias: fila.get(inicio + 5),
        conclusion_imss: fila.get(inicio + 6),
        notificacion_no_validacion: fila.get(inicio + 7),
        entrega_escrito_retomar: fila.get(inicio + 8),
        registro_siroc: BTreeMap::new(),
    }
}

/// Lee los plazos de una revisión desde las columnas sincronizadas de `revisiones` y
/// `registros_obras` (solo obras de esa revisión). Lo que esté NULL se completa con el JSON local
/// viejo si todavía existe.
pub fn leer_guardados(c: &mut Client, id_rev: Uuid) -> Result<PlazosGuardados, String> {
    let sql = format!("SELECT {SQL_COLUMNAS_REVISION} FROM revisiones WHERE id = $1");
    let mut datos = match c
        .query_opt(&sql, &[&id_rev])
        .map_err(|e| format!("No se pudieron leer las fechas de la revisión: {}", format_pg_error(&e)))?
    {
        Some(fila) => fila_revision_a_plazos(&fila, 0),
        None => PlazosGuardados::default(),
    };

    let obras_filas = c
        .query(
            "SELECT id, fecha_registro_siroc FROM registros_obras \
             WHERE id_revision = $1 AND fecha_registro_siroc IS NOT NULL",
            &[&id_rev],
        )
        .map_err(|e| format!("No se pudieron leer las fechas SIROC: {}", format_pg_error(&e)))?;
    for fila in obras_filas {
        let id_obra: Uuid = fila.get(0);
        if let Some(fecha) = fila.get::<_, Option<NaiveDate>>(1) {
            datos.registro_siroc.insert(id_obra.to_string(), fecha);
        }
    }

    if let Some(viejo) = corp02_datos::leer_json::<PlazosGuardados>(c, &clave(id_rev))? {
        datos.completar_con(viejo);
    }

    Ok(datos)
}

/// Guarda en una sola transacción los plazos de una revisión en las columnas sincronizadas
/// (solo las que cambian) y borra el JSON local viejo y el registro de conflictos.
pub fn guardar_guardados(
    c: &mut Client,
    id_rev: Uuid,
    datos: &PlazosGuardados,
) -> Result<(), String> {
    let mut tx = c
        .transaction()
        .map_err(|e| format!("No se pudo iniciar la transacción de fechas: {}", format_pg_error(&e)))?;

    let sql_leer = format!("SELECT {SQL_COLUMNAS_REVISION} FROM revisiones WHERE id = $1");
    let fila_rev = tx
        .query_opt(&sql_leer, &[&id_rev])
        .map_err(|e| format!("No se pudieron consultar las fechas de la revisión: {}", format_pg_error(&e)))?
        .ok_or_else(|| "La revisión no existe.".to_string())?;
    let actual = fila_revision_a_plazos(&fila_rev, 0);

    let mut sets: Vec<String> = Vec::new();
    let mut params: Vec<&(dyn ToSql + Sync)> = Vec::new();
    params.push(&id_rev);

    let campos: [(&str, Option<NaiveDate>, &Option<NaiveDate>); 9] = [
        ("fecha_notificacion_invitacion", actual.notificacion_invitacion, &datos.notificacion_invitacion),
        ("fecha_solicitud_prorroga", actual.solicitud_prorroga, &datos.solicitud_prorroga),
        ("fecha_notificacion_complementaria", actual.notificacion_complementaria, &datos.notificacion_complementaria),
        ("fecha_entrega_complementaria", actual.entrega_complementaria, &datos.entrega_complementaria),
        ("fecha_notificacion_diferencias", actual.notificacion_oficio_diferencias, &datos.notificacion_oficio_diferencias),
        ("fecha_respuesta_diferencias", actual.respuesta_oficio_diferencias, &datos.respuesta_oficio_diferencias),
        ("fecha_conclusion_imss", actual.conclusion_imss, &datos.conclusion_imss),
        ("fecha_notificacion_no_validacion", actual.notificacion_no_validacion, &datos.notificacion_no_validacion),
        ("fecha_entrega_retomar", actual.entrega_escrito_retomar, &datos.entrega_escrito_retomar),
    ];

    for (col, val_actual, val_nuevo) in campos {
        if val_actual != *val_nuevo {
            sets.push(format!("{col} = ${}", params.len() + 1));
            params.push(val_nuevo);
        }
    }

    if !sets.is_empty() {
        let sql_update = format!("UPDATE revisiones SET {} WHERE id = $1", sets.join(", "));
        tx.execute(&sql_update, params.as_slice())
            .map_err(|e| format!("No se pudieron actualizar las fechas de la revisión: {}", format_pg_error(&e)))?;
    }

    let obras_filas = tx
        .query(
            "SELECT id, fecha_registro_siroc FROM registros_obras WHERE id_revision = $1",
            &[&id_rev],
        )
        .map_err(|e| format!("No se pudieron leer las obras de la revisión: {}", format_pg_error(&e)))?;

    for fila in obras_filas {
        let id_obra: Uuid = fila.get(0);
        let actual_siroc: Option<NaiveDate> = fila.get(1);
        let nueva_siroc: Option<NaiveDate> = datos.registro_siroc.get(&id_obra.to_string()).copied();
        if nueva_siroc != actual_siroc {
            tx.execute(
                "UPDATE registros_obras SET fecha_registro_siroc = $2 WHERE id = $1 AND id_revision = $3",
                &[&id_obra, &nueva_siroc, &id_rev],
            )
            .map_err(|e| format!("No se pudo actualizar la fecha SIROC de la obra: {}", format_pg_error(&e)))?;
        }
    }

    // Los avisos de conflicto solo se borran porque la persona guardó explícitamente
    // desde el modal «Fechas y plazos».
    let clave_vieja = clave(id_rev);
    let clave_conf = clave_conflicto(id_rev);
    tx.execute(
        "DELETE FROM sync_estado WHERE clave = $1 OR clave = $2",
        &[&clave_vieja, &clave_conf],
    )
    .map_err(|e| format!("No se pudieron limpiar los datos locales de fechas: {}", format_pg_error(&e)))?;

    tx.commit()
        .map_err(|e| format!("No se pudo confirmar el guardado de fechas: {}", format_pg_error(&e)))?;

    Ok(())
}

/// Actualiza únicamente `revisiones.fecha_notificacion_no_validacion`.
/// No borra el JSON local viejo (`plazos_tramite:<id_revision>`), no limpia conflictos
/// (`plazos_conflicto:<id_revision>`) y no modifica ninguna otra columna ni `registros_obras`.
pub fn guardar_no_validacion(
    c: &mut Client,
    id_rev: Uuid,
    fecha: Option<NaiveDate>,
) -> Result<(), String> {
    c.execute(
        "UPDATE revisiones SET fecha_notificacion_no_validacion = $2 WHERE id = $1",
        &[&id_rev, &fecha],
    )
    .map_err(|e| {
        format!(
            "No se pudo actualizar la fecha de notificación de no validación: {}",
            format_pg_error(&e)
        )
    })?;
    Ok(())
}

/// Lee en pocas consultas (sin una por revisión) las fechas sincronizadas de todas las revisiones
/// y sus obras, completando los valores NULL con el JSON local viejo si aún existe.
pub fn leer_todos_guardados(c: &mut Client) -> Result<BTreeMap<Uuid, PlazosGuardados>, String> {
    let mut mapa: BTreeMap<Uuid, PlazosGuardados> = BTreeMap::new();

    let sql_revs = format!("SELECT id, {SQL_COLUMNAS_REVISION} FROM revisiones");
    let revs_filas = c
        .query(&sql_revs, &[])
        .map_err(|e| format!("No se pudieron leer las fechas de revisiones: {}", format_pg_error(&e)))?;
    for fila in revs_filas {
        let id_rev: Uuid = fila.get(0);
        let dato = fila_revision_a_plazos(&fila, 1);
        if !dato.esta_vacio() {
            mapa.insert(id_rev, dato);
        }
    }

    let obras_filas = c
        .query(
            "SELECT id_revision, id, fecha_registro_siroc FROM registros_obras \
             WHERE fecha_registro_siroc IS NOT NULL",
            &[],
        )
        .map_err(|e| format!("No se pudieron leer las fechas SIROC: {}", format_pg_error(&e)))?;
    for fila in obras_filas {
        let id_rev: Uuid = fila.get(0);
        let id_obra: Uuid = fila.get(1);
        if let Some(fecha) = fila.get::<_, Option<NaiveDate>>(2) {
            mapa.entry(id_rev)
                .or_default()
                .registro_siroc
                .insert(id_obra.to_string(), fecha);
        }
    }

    let entradas = corp02_datos::leer_todos_por_prefijo::<PlazosGuardados>(c, PREFIJO_CLAVE)?;
    for (clave_completa, viejo) in entradas {
        let Some(id_str) = clave_completa.strip_prefix(PREFIJO_CLAVE) else {
            continue;
        };
        if let Ok(id_rev) = Uuid::parse_str(id_str.trim()) {
            let entrada = mapa.entry(id_rev).or_default();
            entrada.completar_con(viejo);
            if entrada.esta_vacio() {
                mapa.remove(&id_rev);
            }
        } else {
            log::warn!("Clave de plazos con UUID inválido: «{clave_completa}»");
        }
    }

    Ok(mapa)
}

/// Lee los conflictos guardados localmente para una revisión (`plazos_conflicto:<id_revision>`).
pub fn leer_conflictos(c: &mut Client, id_rev: Uuid) -> Result<Vec<ConflictoFecha>, String> {
    Ok(corp02_datos::leer_json::<Vec<ConflictoFecha>>(c, &clave_conflicto(id_rev))?.unwrap_or_default())
}

/// Construye los avisos para el modal «Fechas y plazos» a partir de los conflictos detectados.
pub fn formatear_avisos_conflictos(
    conflictos: &[ConflictoFecha],
    actuales: &PlazosGuardados,
    obras: &[ObraPlazo],
    espontanea_compartida: bool,
) -> Vec<String> {
    let etiqueta_correccion = |v: bool| {
        if v { "espontánea" } else { "por invitación" }
    };
    conflictos
        .iter()
        .map(|conf| {
            if conf.campo == corp02_datos::COLUMNA_ESPONTANEA {
                let local_txt = match conf.valor_local {
                    ValorConflicto::Bool(v) => etiqueta_correccion(v),
                    ValorConflicto::Fecha(_) => "desconocido",
                };
                return format!(
                    "En esta computadora la corrección estaba marcada como {local_txt}. Se conservó lo compartido: {}. Si lo correcto es lo otro, cámbialo en la CORP-01 o la CORP-02 y guarda.",
                    etiqueta_correccion(espontanea_compartida),
                );
            }
            let (etiqueta, compartida) = match conf.campo.as_str() {
                "fecha_notificacion_invitacion" => {
                    ("Notificación de invitación".to_string(), actuales.notificacion_invitacion)
                }
                "fecha_solicitud_prorroga" => {
                    ("Solicitud de prórroga".to_string(), actuales.solicitud_prorroga)
                }
                "fecha_notificacion_complementaria" => (
                    "Notificación de información complementaria".to_string(),
                    actuales.notificacion_complementaria,
                ),
                "fecha_entrega_complementaria" => (
                    "Entrega de información complementaria".to_string(),
                    actuales.entrega_complementaria,
                ),
                "fecha_notificacion_diferencias" => (
                    "Notificación oficio de diferencias".to_string(),
                    actuales.notificacion_oficio_diferencias,
                ),
                "fecha_respuesta_diferencias" => (
                    "Respuesta al oficio de diferencias".to_string(),
                    actuales.respuesta_oficio_diferencias,
                ),
                "fecha_conclusion_imss" => (
                    "Conclusión de la revisión del IMSS".to_string(),
                    actuales.conclusion_imss,
                ),
                "fecha_notificacion_no_validacion" => (
                    "Notificación de no validación".to_string(),
                    actuales.notificacion_no_validacion,
                ),
                "fecha_entrega_retomar" => (
                    "Entrega escrito para retomar".to_string(),
                    actuales.entrega_escrito_retomar,
                ),
                campo if campo.starts_with(PREFIJO_CONFLICTO_SIROC) => {
                    let id_obra = campo.trim_start_matches(PREFIJO_CONFLICTO_SIROC);
                    let num = obras
                        .iter()
                        .find(|o| o.id == id_obra)
                        .map(|o| o.numero.trim())
                        .filter(|s| !s.is_empty())
                        .unwrap_or("sin número");
                    (
                        format!("Registro SIROC de la obra {num}"),
                        actuales.registro_siroc.get(id_obra).copied(),
                    )
                }
                otro => (otro.to_string(), None),
            };
            let local_txt = match conf.valor_local {
                ValorConflicto::Fecha(f) => formatear_dmy(f),
                ValorConflicto::Bool(b) => etiqueta_correccion(b).to_string(),
            };
            let compartida_txt = compartida
                .map(formatear_dmy)
                .unwrap_or_else(|| "sin fecha".to_string());
            format!(
                "En esta computadora se había capturado {etiqueta}: {local_txt}. Se conservó la fecha compartida: {compartida_txt}. Si la correcta es la otra, cámbiala y guarda."
            )
        })
        .collect()
}

fn columnas_por_descargar_pendientes(c: &mut Client) -> Result<bool, String> {
    let marca = docu_local::esquema::CLAVE_COLUMNAS_POR_DESCARGAR;
    Ok(c.query_opt("SELECT valor FROM sync_estado WHERE clave = $1", &[&marca])
        .map_err(|e| format!("No se pudo verificar «{marca}»: {}", format_pg_error(&e)))?
        .and_then(|fila| fila.get::<_, Option<String>>(0))
        // La sincronización no borra la marca al terminar: la deja en NULL.
        .is_some_and(|s| !s.trim().is_empty()))
}

/// Pasa las fechas locales viejas (`plazos_tramite:<id_revision>`) a las columnas sincronizadas.
/// Si existe la marca `docu_local::esquema::CLAVE_COLUMNAS_POR_DESCARGAR`, no hace nada.
/// Devuelve cuántas revisiones tuvieron al menos una columna escrita.
pub fn pasar_fechas_locales(c: &mut Client) -> Result<usize, String> {
    pasar_fechas_locales_para_analista(c, id_analista_actual())
}

/// Pasa las fechas locales viejas (`plazos_tramite:<id_revision>`) de una sola revisión
/// a las columnas sincronizadas, con las mismas reglas (marca pendiente, permiso y conflicto).
/// Devuelve `true` si escribió al menos una columna.
pub fn pasar_fechas_locales_de(c: &mut Client, id_rev: Uuid) -> Result<bool, String> {
    pasar_fechas_locales_de_para_analista(c, id_rev, id_analista_actual())
}

fn pasar_fechas_locales_de_para_analista(
    c: &mut Client,
    id_rev: Uuid,
    analista: Option<Uuid>,
) -> Result<bool, String> {
    if columnas_por_descargar_pendientes(c)? {
        return Ok(false);
    }
    let viejo = corp02_datos::leer_json::<PlazosGuardados>(c, &clave(id_rev))?;
    let tiene_esp = corp02_datos::leer_espontanea_json_viejo(c, id_rev)?.is_some();
    if viejo.is_none() && !tiene_esp {
        return Ok(false);
    }
    pasar_una_revision(c, id_rev, viejo.as_ref(), analista)
}

fn pasar_fechas_locales_para_analista(
    c: &mut Client,
    analista: Option<Uuid>,
) -> Result<usize, String> {
    if columnas_por_descargar_pendientes(c)? {
        return Ok(0);
    }

    let mut plazos_por_rev: BTreeMap<Uuid, PlazosGuardados> = BTreeMap::new();
    let mut ids: BTreeSet<Uuid> = BTreeSet::new();

    for (clave_completa, viejo) in corp02_datos::leer_todos_por_prefijo::<PlazosGuardados>(c, PREFIJO_CLAVE)? {
        let Some(id_str) = clave_completa.strip_prefix(PREFIJO_CLAVE) else {
            continue;
        };
        if let Ok(id_rev) = Uuid::parse_str(id_str.trim()) {
            plazos_por_rev.insert(id_rev, viejo);
            ids.insert(id_rev);
        } else {
            log::warn!("Clave de plazos con UUID inválido al migrar: «{clave_completa}»");
        }
    }

    // Incluye revisiones que solo tienen `corp02_revision:` con llave `espontanea` y no `plazos_tramite:`.
    for id_rev in corp02_datos::revisiones_con_espontanea_local(c)? {
        ids.insert(id_rev);
    }

    let mut escritas = 0usize;
    for id_rev in ids {
        let viejo_opt = plazos_por_rev.get(&id_rev);
        match pasar_una_revision(c, id_rev, viejo_opt, analista) {
            Ok(true) => escritas += 1,
            Ok(false) => {}
            Err(e) => {
                log::warn!("No se pudieron pasar los datos locales de la revisión {id_rev}: {e}");
            }
        }
    }

    Ok(escritas)
}

fn pasar_una_revision(
    c: &mut Client,
    id_rev: Uuid,
    viejo_opt: Option<&PlazosGuardados>,
    analista: Option<Uuid>,
) -> Result<bool, String> {
    if !permisos::estado_edicion(c, id_rev, analista)?.editable {
        return Ok(false);
    }

    let mut tx = c
        .transaction()
        .map_err(|e| format!("No se pudo iniciar la transacción: {}", format_pg_error(&e)))?;

    let sql_leer = format!(
        "SELECT {SQL_COLUMNAS_REVISION}, correccion_espontanea FROM revisiones WHERE id = $1"
    );
    let Some(fila_rev) = tx
        .query_opt(&sql_leer, &[&id_rev])
        .map_err(|e| format!("No se pudieron leer las columnas de la revisión: {}", format_pg_error(&e)))?
    else {
        return Ok(false);
    };
    let actual = fila_revision_a_plazos(&fila_rev, 0);
    let actual_esp: Option<bool> = fila_rev.get(9);
    let esp_false: Option<bool> = Some(false);

    let mut sets: Vec<String> = Vec::new();
    let mut params: Vec<&(dyn ToSql + Sync)> = Vec::new();
    let mut conflictos: Vec<ConflictoFecha> = Vec::new();
    let mut escribio = false;
    params.push(&id_rev);

    if let Some(viejo) = viejo_opt {
        let campos: [(&str, Option<NaiveDate>, &Option<NaiveDate>); 9] = [
            ("fecha_notificacion_invitacion", actual.notificacion_invitacion, &viejo.notificacion_invitacion),
            ("fecha_solicitud_prorroga", actual.solicitud_prorroga, &viejo.solicitud_prorroga),
            ("fecha_notificacion_complementaria", actual.notificacion_complementaria, &viejo.notificacion_complementaria),
            ("fecha_entrega_complementaria", actual.entrega_complementaria, &viejo.entrega_complementaria),
            ("fecha_notificacion_diferencias", actual.notificacion_oficio_diferencias, &viejo.notificacion_oficio_diferencias),
            ("fecha_respuesta_diferencias", actual.respuesta_oficio_diferencias, &viejo.respuesta_oficio_diferencias),
            ("fecha_conclusion_imss", actual.conclusion_imss, &viejo.conclusion_imss),
            ("fecha_notificacion_no_validacion", actual.notificacion_no_validacion, &viejo.notificacion_no_validacion),
            ("fecha_entrega_retomar", actual.entrega_escrito_retomar, &viejo.entrega_escrito_retomar),
        ];

        for (col, val_actual, val_viejo) in campos {
            let Some(v_local) = *val_viejo else {
                continue;
            };
            match val_actual {
                None => {
                    sets.push(format!("{col} = ${}", params.len() + 1));
                    params.push(val_viejo);
                    escribio = true;
                }
                Some(v_comp) if v_comp == v_local => {}
                Some(_) => {
                    conflictos.push(ConflictoFecha {
                        campo: col.to_string(),
                        valor_local: ValorConflicto::Fecha(v_local),
                    });
                }
            }
        }
    }

    // Pasar `espontanea` desde `corp02_revision:<id>` sin alterar el resto del JSON.
    let clave_c02 = corp02_datos::clave_revision(id_rev);
    let mut c02_sin_esp: Option<serde_json::Value> = None;
    if let Some(mut json_val) =
        corp02_datos::leer_json_gen::<_, serde_json::Value>(&mut tx, &clave_c02)?
    {
        if let Some(obj) = json_val.as_object_mut() {
            if let Some(raw_esp) = obj.remove("espontanea") {
                if let Some(v_local) = raw_esp.as_bool() {
                    match actual_esp {
                        None if !v_local => {
                            sets.push(format!(
                                "{} = ${}",
                                corp02_datos::COLUMNA_ESPONTANEA,
                                params.len() + 1
                            ));
                            params.push(&esp_false);
                            escribio = true;
                        }
                        // local true y columna NULL: NULL ya se lee como espontánea; solo se quita la llave.
                        None => {}
                        Some(v_comp) if v_comp == v_local => {}
                        Some(_) => {
                            conflictos.push(ConflictoFecha {
                                campo: corp02_datos::COLUMNA_ESPONTANEA.to_string(),
                                valor_local: ValorConflicto::Bool(v_local),
                            });
                        }
                    }
                }
                c02_sin_esp = Some(json_val);
            }
        }
    }

    if !sets.is_empty() {
        let sql_update = format!("UPDATE revisiones SET {} WHERE id = $1", sets.join(", "));
        tx.execute(&sql_update, params.as_slice())
            .map_err(|e| format!("No se pudieron actualizar las columnas de la revisión: {}", format_pg_error(&e)))?;
    }

    if let Some(json_actualizado) = c02_sin_esp {
        corp02_datos::guardar_json_gen(&mut tx, &clave_c02, &json_actualizado)?;
    }

    if let Some(viejo) = viejo_opt {
        let obras_filas = tx
            .query(
                "SELECT id, fecha_registro_siroc FROM registros_obras WHERE id_revision = $1",
                &[&id_rev],
            )
            .map_err(|e| format!("No se pudieron leer las obras de la revisión: {}", format_pg_error(&e)))?;

        for fila in obras_filas {
            let id_obra: Uuid = fila.get(0);
            let actual_siroc: Option<NaiveDate> = fila.get(1);
            let id_str = id_obra.to_string();
            let Some(&v_local) = viejo.registro_siroc.get(&id_str) else {
                continue;
            };
            match actual_siroc {
                None => {
                    let nueva = Some(v_local);
                    tx.execute(
                        "UPDATE registros_obras SET fecha_registro_siroc = $2 WHERE id = $1 AND id_revision = $3",
                        &[&id_obra, &nueva, &id_rev],
                    )
                    .map_err(|e| format!("No se pudo actualizar SIROC de la obra: {}", format_pg_error(&e)))?;
                    escribio = true;
                }
                Some(v_comp) if v_comp == v_local => {}
                Some(_) => {
                    conflictos.push(ConflictoFecha {
                        campo: format!("{PREFIJO_CONFLICTO_SIROC}{id_str}"),
                        valor_local: ValorConflicto::Fecha(v_local),
                    });
                }
            }
        }
    }

    if !conflictos.is_empty() {
        let c_conf = clave_conflicto(id_rev);
        let mut existentes =
            corp02_datos::leer_json_gen::<_, Vec<ConflictoFecha>>(&mut tx, &c_conf)?
                .unwrap_or_default();
        for nuevo in conflictos {
            existentes.retain(|e| e.campo != nuevo.campo);
            existentes.push(nuevo);
        }
        corp02_datos::guardar_json_gen(&mut tx, &c_conf, &existentes)?;
    }

    if viejo_opt.is_some() {
        let c_vieja = clave(id_rev);
        tx.execute("DELETE FROM sync_estado WHERE clave = $1", &[&c_vieja])
            .map_err(|e| format!("No se pudo borrar «{c_vieja}»: {}", format_pg_error(&e)))?;
    }

    tx.commit()
        .map_err(|e| format!("No se pudo confirmar la migración de fechas: {}", format_pg_error(&e)))?;

    Ok(escribio)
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

/// `true` cuando la corrección se originó por invitación del IMSS (no espontánea o con fecha de invitación).
pub fn es_por_invitacion(espontanea: bool, notificacion_invitacion: Option<NaiveDate>) -> bool {
    !espontanea || notificacion_invitacion.is_some()
}

/// Fecha de aceptación usada para computar los 40 días hábiles de entrega de la corrección (CORP-02).
/// Devuelve `(fecha, es_estimada)`:
/// - Con aprobación del IMSS: `(fecha_aprobacion, false)`.
/// - Sin aprobación, si NO es por invitación y hay entrega de CORP-01: `(entrega + 15 hábiles, true)`.
/// - En cualquier otro caso: `None`.
pub fn aceptacion_para_plazo(
    entrega_imss: Option<NaiveDate>,
    aprobacion_imss: Option<NaiveDate>,
    por_invitacion: bool,
    inhabiles: &HashSet<NaiveDate>,
) -> Option<(NaiveDate, bool)> {
    if let Some(aprobacion) = aprobacion_imss {
        Some((aprobacion, false))
    } else if !por_invitacion {
        entrega_imss.map(|entrega| (add_business_days(entrega, 15, Some(inhabiles)), true))
    } else {
        None
    }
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

fn agregar_nota(actual: &mut String, nueva: impl AsRef<str>) {
    let texto = nueva.as_ref().trim();
    if texto.is_empty() {
        return;
    }
    if !actual.is_empty() {
        actual.push(' ');
    }
    actual.push_str(texto);
}

/// Límites calculados de una revisión a partir de sus fechas base, las fechas del trámite y los días inhábiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LimitesRevision {
    pub por_invitacion: bool,
    pub aceptacion: Option<NaiveDate>,
    pub aceptacion_estimada: bool,
    /// Plazo de 15 días hábiles desde la entrega CORP-01 (solo si no es por invitación).
    pub maxima_aprobacion: Option<NaiveDate>,
    /// Plazo de 40 días hábiles desde la aceptación (sin prórroga).
    pub maxima_entrega: Option<NaiveDate>,
    /// Plazo de 40 + 10 días hábiles; solo si se pidió prórroga o hay fecha de solicitud.
    pub con_prorroga: Option<NaiveDate>,
    /// `true` solo si (`pidio_prorroga` o `solicitud_prorroga`) Y existe `fecha_aprobacion_prorroga`.
    pub prorroga_aprobada: bool,
    /// `con_prorroga` si `prorroga_aprobada`; si no, `maxima_entrega`.
    pub limite_vigente: Option<NaiveDate>,
    /// Plazo de 120 días hábiles desde la complementaria o, si no hubo, desde la CORP-02.
    pub maxima_revision_imss: Option<NaiveDate>,
}

/// Calcula de forma pura los límites principales de una revisión.
/// Prórroga aprobada = (`pidio_prorroga` o `solicitud_prorroga`) Y `fecha_aprobacion_prorroga`
/// (misma regla que `limite_entrega_revision`). Una aprobación sin prórroga pedida no extiende nada.
pub fn limites_revision(
    rev: &FechasRevision,
    guardados: &PlazosGuardados,
    inhabiles: &HashSet<NaiveDate>,
) -> LimitesRevision {
    let por_invitacion = es_por_invitacion(rev.espontanea, guardados.notificacion_invitacion);
    let maxima_aprobacion = if por_invitacion {
        None
    } else {
        rev.fecha_entrega_imss
            .map(|d| add_business_days(d, 15, Some(inhabiles)))
    };
    let aceptacion_par = aceptacion_para_plazo(
        rev.fecha_entrega_imss,
        rev.fecha_aprobacion_imss,
        por_invitacion,
        inhabiles,
    );
    let aceptacion = aceptacion_par.map(|(f, _)| f);
    let aceptacion_estimada = aceptacion_par.is_some_and(|(_, est)| est);
    let maxima_entrega = aceptacion.map(|d| add_business_days(d, 40, Some(inhabiles)));

    let prorroga_pedida = rev.pidio_prorroga || guardados.solicitud_prorroga.is_some();
    let prorroga_aprobada = prorroga_pedida && rev.fecha_aprobacion_prorroga.is_some();
    let con_prorroga = if prorroga_pedida {
        maxima_entrega.map(|d_max| add_business_days(d_max, 10, Some(inhabiles)))
    } else {
        None
    };
    let limite_vigente = if prorroga_aprobada {
        con_prorroga
    } else {
        maxima_entrega
    };
    let maxima_revision_imss = limite_revision_imss(
        rev.fecha_entrega_revision,
        guardados.entrega_complementaria,
        inhabiles,
    );

    LimitesRevision {
        por_invitacion,
        aceptacion,
        aceptacion_estimada,
        maxima_aprobacion,
        maxima_entrega,
        con_prorroga,
        prorroga_aprobada,
        limite_vigente,
        maxima_revision_imss,
    }
}

/// Calcula los plazos principales del trámite de corrección patronal.
/// Todos los plazos cuentan desde el día siguiente a la fecha inicial (`desde`).
/// Cuando la revisión es por invitación, se omite el plazo 1 (resolución en 15 días).
pub fn calcular_plazos(
    rev: &FechasRevision,
    guardados: &PlazosGuardados,
    inhabiles: &HashSet<NaiveDate>,
    hoy: NaiveDate,
) -> Vec<Plazo> {
    let limites = limites_revision(rev, guardados, inhabiles);
    let por_invitacion = limites.por_invitacion;
    let mut lista = Vec::with_capacity(if por_invitacion { 6 } else { 7 });

    // 1. Resolución de la solicitud: 15 días hábiles desde fecha_entrega_imss (CORP-01).
    // No aparece si la corrección es por invitación.
    if !por_invitacion {
        let res_desde = rev.fecha_entrega_imss;
        let res_vence = limites.maxima_aprobacion;
        let res_cumplido = rev.fecha_aprobacion_imss;
        let res_estado = evaluar_estado(res_vence, res_cumplido, hoy);
        let res_nota = match (res_vence, res_cumplido) {
            (Some(v), None) if hoy > v => {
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
    }

    // 2. Invitación del IMSS: 6 días hábiles desde su notificación.
    let inv_desde = guardados.notificacion_invitacion;
    let inv_vence = inv_desde.map(|d| add_business_days(d, 6, Some(inhabiles)));
    let inv_cumplido = inv_desde.and(rev.fecha_entrega_imss);
    let inv_estado = evaluar_estado(inv_vence, inv_cumplido, hoy);
    let mut inv_nota = String::new();
    if inv_cumplido.is_none() {
        if let Some(n) = inv_vence.and_then(nota_vence_en_viernes) {
            agregar_nota(&mut inv_nota, n);
        }
    }
    lista.push(Plazo {
        titulo: "Invitación del IMSS".to_string(),
        regla: "6 días hábiles desde su notificación".to_string(),
        fundamento: "Art. 179 RACERF".to_string(),
        desde: inv_desde,
        vence: inv_vence,
        cumplido: inv_cumplido,
        estado: inv_estado,
        nota: inv_nota,
    });

    // 3. Entrega de la corrección (CORP-02): 40 hábiles desde la aceptación (o estimada si es
    // espontánea sin respuesta); la fecha límite solo se extiende +10 cuando hay prórroga pedida y aprobada.
    let pidio_prorroga = rev.pidio_prorroga || guardados.solicitud_prorroga.is_some();
    let con_prorroga = limites.prorroga_aprobada;
    let c02_desde = limites.aceptacion;
    let c02_estimada = limites.aceptacion_estimada;
    let base_40 = limites.maxima_entrega;
    let c02_vence = limites.limite_vigente;
    let c02_cumplido = rev.fecha_entrega_revision;
    let c02_estado = evaluar_estado(c02_vence, c02_cumplido, hoy);
    let c02_regla = if con_prorroga {
        "40 días hábiles + 10 por prórroga desde la aceptación"
    } else {
        "40 días hábiles desde la aceptación"
    };
    let mut c02_nota = String::new();
    if c02_estimada {
        agregar_nota(
            &mut c02_nota,
            "Estimada: sin respuesta del IMSS en 15 días hábiles la solicitud se entiende aceptada (art. 179 RACERF). Falta capturar la fecha de aceptación.",
        );
    }
    if pidio_prorroga && rev.fecha_aprobacion_prorroga.is_none() {
        if let Some(b40) = base_40 {
            let f40 = formatear_dmy(b40);
            let f50 = limites
                .con_prorroga
                .map(formatear_dmy)
                .unwrap_or_else(|| formatear_dmy(add_business_days(b40, 10, Some(inhabiles))));
            match guardados.solicitud_prorroga {
                Some(s) if s <= b40 => agregar_nota(
                    &mut c02_nota,
                    format!(
                        "Prórroga pedida el {}. Si el IMSS no contesta se entiende aceptada y el plazo llega al {f50}; mientras no conste la aprobación, conviene entregar a más tardar el {f40}.",
                        formatear_dmy(s)
                    ),
                ),
                Some(s) => agregar_nota(
                    &mut c02_nota,
                    format!(
                        "La prórroga se pidió el {}, después de vencer los 40 días ({f40}).",
                        formatear_dmy(s)
                    ),
                ),
                None => agregar_nota(
                    &mut c02_nota,
                    format!(
                        "Prórroga pedida, sin respuesta capturada. Si se pidió antes del {f40} y el IMSS no contestó, se entiende aceptada hasta el {f50}."
                    ),
                ),
            }
        }
    }
    if c02_cumplido.is_none() {
        if let Some(n) = c02_vence.and_then(nota_vence_en_viernes) {
            agregar_nota(&mut c02_nota, n);
        }
    }
    lista.push(Plazo {
        titulo: "Entrega de la corrección (CORP-02)".to_string(),
        regla: c02_regla.to_string(),
        fundamento: "Art. 180 RACERF".to_string(),
        desde: c02_desde,
        vence: c02_vence,
        cumplido: c02_cumplido,
        estado: c02_estado,
        nota: c02_nota,
    });

    // 4. Información complementaria: 10 días hábiles desde su notificación.
    let comp_desde = guardados.notificacion_complementaria;
    let comp_vence = limite_complementaria(comp_desde, inhabiles);
    let comp_cumplido = guardados.entrega_complementaria;
    let comp_estado = evaluar_estado(comp_vence, comp_cumplido, hoy);
    let mut comp_nota = String::new();
    // Art. 180: el IMSS tiene 20 días hábiles desde la entrega de la corrección para pedirla.
    if let (None, None, Some(entrega)) = (comp_desde, comp_cumplido, rev.fecha_entrega_revision) {
        agregar_nota(
            &mut comp_nota,
            format!(
                "El IMSS puede pedirla hasta el {} (20 días hábiles desde la CORP-02)",
                formatear_dmy(add_business_days(entrega, 20, Some(inhabiles)))
            ),
        );
    }
    if comp_cumplido.is_none() {
        if let Some(n) = comp_vence.and_then(nota_vence_en_viernes) {
            agregar_nota(&mut comp_nota, n);
        }
    }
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
    let dif_cumplido = guardados.respuesta_oficio_diferencias;
    let dif_estado = evaluar_estado(dif_vence, dif_cumplido, hoy);
    let mut dif_nota = String::new();
    if dif_cumplido.is_none() {
        if let Some(n) = dif_vence.and_then(nota_vence_en_viernes) {
            agregar_nota(&mut dif_nota, n);
        }
    }
    lista.push(Plazo {
        titulo: "Oficio de diferencias".to_string(),
        regla: "15 días hábiles desde su notificación".to_string(),
        fundamento: "Art. 180 RACERF".to_string(),
        desde: dif_desde,
        vence: dif_vence,
        cumplido: dif_cumplido,
        estado: dif_estado,
        nota: dif_nota,
    });

    // 6. Revisión del IMSS: 120 días hábiles desde la complementaria o, si no hubo, desde CORP-02.
    let usa_comp = guardados.entrega_complementaria.is_some();
    let imss_desde = guardados.entrega_complementaria.or(rev.fecha_entrega_revision);
    let imss_vence = limites.maxima_revision_imss;
    let imss_cumplido = guardados.conclusion_imss.or(guardados.notificacion_no_validacion);
    let imss_estado = evaluar_estado(imss_vence, imss_cumplido, hoy);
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
        cumplido: imss_cumplido,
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
                        "La obra {nombre_obra} se registró en SIROC el {}, {dias} {palabra} después de su inicio. No hay multa si se registró antes de que el IMSS lo detectara o lo requiriera (art. 304 C LSS), pero la subdelegación no toma en cuenta la mano de obra pagada entre el inicio y el registro.",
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
    inhabiles: &HashSet<NaiveDate>,
    hoy: NaiveDate,
) -> Vec<String> {
    let mut avisos = Vec::new();

    let fechas_guardadas = [
        ("Notificación de invitación", guardados.notificacion_invitacion),
        ("Solicitud de prórroga", guardados.solicitud_prorroga),
        ("Notificación de información complementaria", guardados.notificacion_complementaria),
        ("Entrega de información complementaria", guardados.entrega_complementaria),
        ("Notificación de oficio de diferencias", guardados.notificacion_oficio_diferencias),
        ("Respuesta al oficio de diferencias", guardados.respuesta_oficio_diferencias),
        ("Conclusión de la revisión del IMSS", guardados.conclusion_imss),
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

    let por_invitacion = es_por_invitacion(rev.espontanea, guardados.notificacion_invitacion);
    if let Some(sol_pror) = guardados.solicitud_prorroga {
        if let Some((aceptacion, _)) = aceptacion_para_plazo(
            rev.fecha_entrega_imss,
            rev.fecha_aprobacion_imss,
            por_invitacion,
            inhabiles,
        ) {
            if sol_pror < aceptacion {
                avisos.push(format!(
                    "La solicitud de prórroga ({}) es anterior a la aceptación de la solicitud ({}).",
                    formatear_dmy(sol_pror),
                    formatear_dmy(aceptacion)
                ));
            }
            let limite_40 = add_business_days(aceptacion, 40, Some(inhabiles));
            if sol_pror > limite_40 {
                avisos.push(format!(
                    "La solicitud de prórroga ({}) es posterior al límite de 40 días hábiles ({}).",
                    formatear_dmy(sol_pror),
                    formatear_dmy(limite_40)
                ));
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

    if let (Some(notif_dif), Some(resp_dif)) = (
        guardados.notificacion_oficio_diferencias,
        guardados.respuesta_oficio_diferencias,
    ) {
        if resp_dif < notif_dif {
            avisos.push(format!(
                "La respuesta al oficio de diferencias ({}) es anterior a su notificación ({}).",
                formatear_dmy(resp_dif),
                formatear_dmy(notif_dif)
            ));
        }
    }

    if let (Some(corp02), Some(concl)) = (rev.fecha_entrega_revision, guardados.conclusion_imss) {
        if concl < corp02 {
            avisos.push(format!(
                "La conclusión de la revisión del IMSS ({}) es anterior a la entrega de la CORP-02 ({}).",
                formatear_dmy(concl),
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

    fn buscar<'a>(plazos: &'a [Plazo], titulo: &str) -> &'a Plazo {
        plazos
            .iter()
            .find(|p| p.titulo == titulo)
            .unwrap_or_else(|| panic!("no se encontró el plazo «{titulo}»"))
    }

    fn crear_entorno_prueba(c: &mut Client) -> (Uuid, Uuid, Uuid, Uuid, Uuid, Uuid) {
        let analista_a: Uuid = c
            .query_one("INSERT INTO analistas (nombre) VALUES ('Analista Demo A') RETURNING id", &[])
            .unwrap()
            .get(0);
        let analista_b: Uuid = c
            .query_one("INSERT INTO analistas (nombre) VALUES ('Analista Demo B') RETURNING id", &[])
            .unwrap()
            .get(0);
        let cliente: Uuid = c
            .query_one(
                "INSERT INTO clientes (nombre) VALUES ('Constructora Demo SA de CV') RETURNING id",
                &[],
            )
            .unwrap()
            .get(0);
        let rp: Uuid = c
            .query_one(
                "INSERT INTO registros_patronales (id_cliente, registro) VALUES ($1, 'Y9900001102') RETURNING id",
                &[&cliente],
            )
            .unwrap()
            .get(0);
        let rev_a: Uuid = c
            .query_one(
                "INSERT INTO revisiones (id_registro_patronal, nombre, folio, id_analista_responsable) \
                 VALUES ($1, 'REV DEMO A', '0000/DEM/2026/0001S', $2) RETURNING id",
                &[&rp, &analista_a],
            )
            .unwrap()
            .get(0);
        let rev_b: Uuid = c
            .query_one(
                "INSERT INTO revisiones (id_registro_patronal, nombre, folio, id_analista_responsable) \
                 VALUES ($1, 'REV DEMO B', '0000/DEM/2026/0002S', $2) RETURNING id",
                &[&rp, &analista_b],
            )
            .unwrap()
            .get(0);
        let obra_a: Uuid = c
            .query_one(
                "INSERT INTO registros_obras (id_revision, id_registro_patronal, numero, fecha_inicio, fecha_fin) \
                 VALUES ($1, $2, 'C9000001', '2026-01-30', '2026-06-30') RETURNING id",
                &[&rev_a, &rp],
            )
            .unwrap()
            .get(0);
        let obra_b: Uuid = c
            .query_one(
                "INSERT INTO registros_obras (id_revision, id_registro_patronal, numero, fecha_inicio, fecha_fin) \
                 VALUES ($1, $2, 'C9000002', '2026-02-01', '2026-07-31') RETURNING id",
                &[&rev_b, &rp],
            )
            .unwrap()
            .get(0);
        (analista_a, analista_b, rev_a, rev_b, obra_a, obra_b)
    }

    #[test]
    fn es_por_invitacion_y_aceptacion_para_plazo() {
        let inhabiles = HashSet::from([f(2026, 2, 2)]);

        assert!(!es_por_invitacion(true, None));
        assert!(es_por_invitacion(true, Some(f(2026, 1, 5))));
        assert!(es_por_invitacion(false, None));
        assert!(es_por_invitacion(false, Some(f(2026, 1, 5))));

        // Con aprobación: siempre (fecha, false), sea espontánea o por invitación.
        assert_eq!(
            aceptacion_para_plazo(Some(f(2026, 1, 15)), Some(f(2026, 2, 10)), false, &inhabiles),
            Some((f(2026, 2, 10), false))
        );
        assert_eq!(
            aceptacion_para_plazo(Some(f(2026, 1, 15)), Some(f(2026, 2, 10)), true, &inhabiles),
            Some((f(2026, 2, 10), false))
        );

        // Sin aprobación y espontánea: entrega + 15 hábiles saltando 02/02 -> 06/02 (estimada).
        assert_eq!(
            aceptacion_para_plazo(Some(f(2026, 1, 15)), None, false, &inhabiles),
            Some((f(2026, 2, 6), true))
        );
        // Sin aprobación y por invitación: None.
        assert_eq!(
            aceptacion_para_plazo(Some(f(2026, 1, 15)), None, true, &inhabiles),
            None
        );
        // Sin aprobación y sin entrega: None.
        assert_eq!(aceptacion_para_plazo(None, None, false, &inhabiles), None);
    }

    #[test]
    fn todos_los_plazos_invitacion_contra_espontanea_y_cumplidos() {
        let inhabiles = HashSet::from([f(2026, 2, 2), f(2026, 9, 16)]);

        // Con notificación de invitación: es por invitación -> se omite el plazo 1 (6 plazos).
        let rev = FechasRevision {
            fecha_entrega_imss: Some(f(2026, 1, 15)),
            fecha_aprobacion_imss: Some(f(2026, 2, 10)),
            fecha_entrega_revision: Some(f(2026, 4, 15)),
            pidio_prorroga: false,
            fecha_aprobacion_prorroga: None,
            espontanea: true,
        };
        let guardados = PlazosGuardados {
            notificacion_invitacion: Some(f(2026, 1, 5)), // 6 hábiles -> 13/01
            solicitud_prorroga: None,
            notificacion_complementaria: Some(f(2026, 9, 7)), // 10 hábiles (salta 16/09) -> 22/09
            entrega_complementaria: Some(f(2026, 9, 25)), // cumplido tarde
            notificacion_oficio_diferencias: Some(f(2026, 10, 1)), // 15 hábiles -> 22/10
            respuesta_oficio_diferencias: None,
            conclusion_imss: None,
            notificacion_no_validacion: Some(f(2026, 10, 20)), // 60 naturales -> 19/12/2026
            entrega_escrito_retomar: None,
            registro_siroc: BTreeMap::new(),
        };

        let plazos = calcular_plazos(&rev, &guardados, &inhabiles, f(2026, 10, 22));
        assert_eq!(plazos.len(), 6);
        assert!(plazos.iter().all(|p| p.titulo != "Resolución de la solicitud"));

        assert_eq!(buscar(&plazos, "Invitación del IMSS").vence, Some(f(2026, 1, 13)));
        assert_eq!(buscar(&plazos, "Invitación del IMSS").estado, EstadoPlazo::CumplidoTarde);
        assert_eq!(buscar(&plazos, "Entrega de la corrección (CORP-02)").vence, Some(f(2026, 4, 7)));
        assert_eq!(buscar(&plazos, "Entrega de la corrección (CORP-02)").estado, EstadoPlazo::CumplidoTarde);
        assert_eq!(buscar(&plazos, "Información complementaria").vence, Some(f(2026, 9, 22)));
        assert_eq!(buscar(&plazos, "Información complementaria").estado, EstadoPlazo::CumplidoTarde);
        assert_eq!(buscar(&plazos, "Oficio de diferencias").vence, Some(f(2026, 10, 22)));
        assert_eq!(buscar(&plazos, "Oficio de diferencias").estado, EstadoPlazo::PorVencer(0));

        // Plazo 6 cumplido por notificacion_no_validacion al faltar conclusion_imss.
        let esperado_120 = add_business_days(f(2026, 9, 25), 120, Some(&inhabiles));
        let p_imss = buscar(&plazos, "Revisión del IMSS");
        assert_eq!(p_imss.desde, Some(f(2026, 9, 25)));
        assert_eq!(p_imss.vence, Some(esperado_120));
        assert_eq!(p_imss.cumplido, Some(f(2026, 10, 20)));
        assert_eq!(p_imss.estado, EstadoPlazo::Cumplido);

        assert_eq!(buscar(&plazos, "Retomar una corrección no validada").vence, Some(f(2026, 12, 19)));
        assert_eq!(buscar(&plazos, "Retomar una corrección no validada").estado, EstadoPlazo::Pendiente);

        // Respuesta de diferencias: igual (cumplido) y un día después (cumplido tarde).
        let mut g_dif_ok = guardados.clone();
        g_dif_ok.respuesta_oficio_diferencias = Some(f(2026, 10, 22));
        let p_dif_ok = calcular_plazos(&rev, &g_dif_ok, &inhabiles, f(2026, 11, 1));
        assert_eq!(buscar(&p_dif_ok, "Oficio de diferencias").estado, EstadoPlazo::Cumplido);
        let mut g_dif_tarde = guardados.clone();
        g_dif_tarde.respuesta_oficio_diferencias = Some(f(2026, 10, 23));
        let p_dif_tarde = calcular_plazos(&rev, &g_dif_tarde, &inhabiles, f(2026, 11, 1));
        assert_eq!(buscar(&p_dif_tarde, "Oficio de diferencias").estado, EstadoPlazo::CumplidoTarde);

        // Conclusión IMSS: igual al límite 120 (cumplido) y un día después (cumplido tarde).
        let mut g_con_ok = guardados.clone();
        g_con_ok.conclusion_imss = Some(esperado_120);
        let p_con_ok = calcular_plazos(&rev, &g_con_ok, &inhabiles, f(2027, 4, 1));
        assert_eq!(buscar(&p_con_ok, "Revisión del IMSS").cumplido, Some(esperado_120));
        assert_eq!(buscar(&p_con_ok, "Revisión del IMSS").estado, EstadoPlazo::Cumplido);
        let mut g_con_tarde = guardados.clone();
        g_con_tarde.conclusion_imss = Some(esperado_120.succ_opt().unwrap());
        let p_con_tarde = calcular_plazos(&rev, &g_con_tarde, &inhabiles, f(2027, 4, 1));
        assert_eq!(buscar(&p_con_tarde, "Revisión del IMSS").estado, EstadoPlazo::CumplidoTarde);

        // Espontánea sin aceptación: plazo 1 presente, plazo 3 estimado (06/02 + 40 hábiles = 03/04 viernes).
        let rev_esp = FechasRevision {
            fecha_entrega_imss: Some(f(2026, 1, 15)),
            fecha_aprobacion_imss: None,
            espontanea: true,
            ..Default::default()
        };
        let p_esp = calcular_plazos(&rev_esp, &PlazosGuardados::default(), &inhabiles, f(2026, 2, 7));
        assert_eq!(p_esp.len(), 7);
        assert_eq!(buscar(&p_esp, "Resolución de la solicitud").estado, EstadoPlazo::Vencido(1));
        assert_eq!(
            buscar(&p_esp, "Resolución de la solicitud").nota,
            "Si el IMSS no respondió, la solicitud se entiende aceptada"
        );
        let p_c02_est = buscar(&p_esp, "Entrega de la corrección (CORP-02)");
        assert_eq!(p_c02_est.desde, Some(f(2026, 2, 6)));
        assert_eq!(p_c02_est.vence, Some(f(2026, 4, 3)));
        assert!(p_c02_est.nota.contains("Estimada: sin respuesta del IMSS en 15 días hábiles"));
        assert!(p_c02_est.nota.contains("art. 3 del RACERF"));

        // Retomar vencido y por vencer exacto en 10 días naturales.
        let p_ret_venc = calcular_plazos(&rev, &guardados, &inhabiles, f(2026, 12, 20));
        assert_eq!(buscar(&p_ret_venc, "Retomar una corrección no validada").estado, EstadoPlazo::Vencido(1));
        assert_eq!(
            buscar(&p_ret_venc, "Retomar una corrección no validada").nota,
            "El plazo para retomar venció el 19/12/2026"
        );
        let p_por_vencer = calcular_plazos(&rev, &guardados, &inhabiles, f(2026, 12, 9));
        assert_eq!(buscar(&p_por_vencer, "Retomar una corrección no validada").estado, EstadoPlazo::PorVencer(10));
    }

    #[test]
    fn prorroga_en_sus_cuatro_casos_y_notas_unidas_con_espacio() {
        let inhabiles = HashSet::from([f(2026, 3, 16)]);
        // Aprobación 06/02/2026 (viernes) + 40 hábiles saltando lunes 16/03 -> 06/04/2026 (lunes).
        // +10 hábiles desde 06/04/2026 -> 20/04/2026 (lunes).
        let base_rev = FechasRevision {
            fecha_aprobacion_imss: Some(f(2026, 2, 6)),
            espontanea: true,
            ..Default::default()
        };

        // 1. Prórroga aprobada: extiende a 20/04/2026 y sin nota de pendiente.
        let rev_aprob = FechasRevision {
            pidio_prorroga: true,
            fecha_aprobacion_prorroga: Some(f(2026, 3, 20)),
            ..base_rev.clone()
        };
        let p_aprob = calcular_plazos(&rev_aprob, &PlazosGuardados::default(), &inhabiles, f(2026, 4, 10));
        let c02_aprob = buscar(&p_aprob, "Entrega de la corrección (CORP-02)");
        assert_eq!(c02_aprob.vence, Some(f(2026, 4, 20)));
        assert!(c02_aprob.nota.is_empty());

        // 2. Pedida a tiempo (justo el día 40 = 06/04/2026), sin aprobar: NO extiende.
        let g_tiempo = PlazosGuardados {
            solicitud_prorroga: Some(f(2026, 4, 6)),
            ..Default::default()
        };
        let p_tiempo = calcular_plazos(&base_rev, &g_tiempo, &inhabiles, f(2026, 4, 7));
        let c02_tiempo = buscar(&p_tiempo, "Entrega de la corrección (CORP-02)");
        assert_eq!(c02_tiempo.vence, Some(f(2026, 4, 6)));
        assert_eq!(
            c02_tiempo.nota,
            "Prórroga pedida el 06/04/2026. Si el IMSS no contesta se entiende aceptada y el plazo llega al 20/04/2026; mientras no conste la aprobación, conviene entregar a más tardar el 06/04/2026."
        );

        // 3. Pedida después (un día después = 07/04/2026), sin aprobar: NO extiende.
        let g_tarde = PlazosGuardados {
            solicitud_prorroga: Some(f(2026, 4, 7)),
            ..Default::default()
        };
        let p_tarde = calcular_plazos(&base_rev, &g_tarde, &inhabiles, f(2026, 4, 8));
        let c02_tarde = buscar(&p_tarde, "Entrega de la corrección (CORP-02)");
        assert_eq!(c02_tarde.vence, Some(f(2026, 4, 6)));
        assert_eq!(
            c02_tarde.nota,
            "La prórroga se pidió el 07/04/2026, después de vencer los 40 días (06/04/2026)."
        );

        // 4. Pedida sin fecha de solicitud ni aprobación: NO extiende y explica la regla.
        let rev_sin_fecha = FechasRevision {
            pidio_prorroga: true,
            ..base_rev
        };
        let p_sin = calcular_plazos(&rev_sin_fecha, &PlazosGuardados::default(), &inhabiles, f(2026, 4, 1));
        let c02_sin = buscar(&p_sin, "Entrega de la corrección (CORP-02)");
        assert_eq!(c02_sin.vence, Some(f(2026, 4, 6)));
        assert_eq!(
            c02_sin.nota,
            "Prórroga pedida, sin respuesta capturada. Si se pidió antes del 06/04/2026 y el IMSS no contestó, se entiende aceptada hasta el 20/04/2026."
        );

        // Estimada + prórroga sin aprobar + vencimiento en viernes: las tres notas se unen con espacio.
        let rev_combo = FechasRevision {
            fecha_entrega_imss: Some(f(2026, 1, 15)),
            fecha_aprobacion_imss: None,
            pidio_prorroga: true,
            espontanea: true,
            ..Default::default()
        };
        let p_combo = calcular_plazos(
            &rev_combo,
            &PlazosGuardados::default(),
            &HashSet::from([f(2026, 2, 2)]),
            f(2026, 2, 10),
        );
        let c02_combo = buscar(&p_combo, "Entrega de la corrección (CORP-02)");
        assert_eq!(c02_combo.vence, Some(f(2026, 4, 3)));
        assert!(c02_combo.nota.contains("Estimada: sin respuesta del IMSS en 15 días hábiles"));
        assert!(c02_combo.nota.contains("Prórroga pedida, sin respuesta capturada."));
        assert!(c02_combo.nota.contains("Vence en viernes: el art. 3 del RACERF"));
    }

    #[test]
    fn calendario_modal_ficha_y_limites_coinciden_en_tabla_de_casos() {
        use crate::db::calendario::fetch_all_revisions_for_calendar;
        use crate::db::revisiones::{fetch_revisiones_by_rp, limite_entrega_revision};

        let mut c = pruebas::conectar();
        let inh_fechas = [f(2026, 2, 2), f(2026, 3, 16), f(2026, 9, 16)];
        for (fecha, dia, motivo) in [
            (inh_fechas[0], "LUNES", "Día demo febrero"),
            (inh_fechas[1], "LUNES", "Día demo marzo"),
            (inh_fechas[2], "MIÉRCOLES", "Día demo septiembre"),
        ] {
            c.execute(
                "INSERT INTO imss_inhabiles (fecha, dia, motivo) VALUES ($1, $2, $3)",
                &[&fecha, &dia, &motivo],
            )
            .unwrap();
        }
        let inhabiles: HashSet<NaiveDate> = inh_fechas.into_iter().collect();

        let cliente: Uuid = c
            .query_one(
                "INSERT INTO clientes (nombre) VALUES ('Inmobiliaria Prueba Tabla SA de CV') RETURNING id",
                &[],
            )
            .unwrap()
            .get(0);
        let rp: Uuid = c
            .query_one(
                "INSERT INTO registros_patronales (id_cliente, registro) VALUES ($1, 'Y9900002203') RETURNING id",
                &[&cliente],
            )
            .unwrap()
            .get(0);

        struct Caso {
            nombre: &'static str,
            ent_imss: Option<NaiveDate>,
            aprob_imss: Option<NaiveDate>,
            ent_rev: Option<NaiveDate>,
            pidio_pror: bool,
            aprob_pror: Option<NaiveDate>,
            espontanea: bool,
            notif_inv: Option<NaiveDate>,
            sol_pror: Option<NaiveDate>,
            ent_comp: Option<NaiveDate>,
            prorroga_aprobada_esp: bool,
        }

        let casos = [
            // 1. Espontánea sin entrega ni aprobación
            Caso {
                nombre: "Sin entrega ni aprob",
                ent_imss: None,
                aprob_imss: None,
                ent_rev: None,
                pidio_pror: false,
                aprob_pror: None,
                espontanea: true,
                notif_inv: None,
                sol_pror: None,
                ent_comp: None,
                prorroga_aprobada_esp: false,
            },
            // 2. Espontánea con entrega y sin aprobación (estimada)
            Caso {
                nombre: "Espontanea estimada",
                ent_imss: Some(f(2026, 1, 15)),
                aprob_imss: None,
                ent_rev: None,
                pidio_pror: false,
                aprob_pror: None,
                espontanea: true,
                notif_inv: None,
                sol_pror: None,
                ent_comp: None,
                prorroga_aprobada_esp: false,
            },
            // 3. Espontánea con entrega y aprobación real
            Caso {
                nombre: "Espontanea con aprob",
                ent_imss: Some(f(2026, 1, 15)),
                aprob_imss: Some(f(2026, 2, 6)),
                ent_rev: Some(f(2026, 4, 2)),
                pidio_pror: false,
                aprob_pror: None,
                espontanea: true,
                notif_inv: None,
                sol_pror: None,
                ent_comp: None,
                prorroga_aprobada_esp: false,
            },
            // 4. Por invitación (fecha de invitación) sin aprobación
            Caso {
                nombre: "Invitacion sin aprob",
                ent_imss: Some(f(2026, 1, 15)),
                aprob_imss: None,
                ent_rev: None,
                pidio_pror: false,
                aprob_pror: None,
                espontanea: true,
                notif_inv: Some(f(2026, 1, 5)),
                sol_pror: None,
                ent_comp: None,
                prorroga_aprobada_esp: false,
            },
            // 5. No espontánea (corp02) sin aprobación
            Caso {
                nombre: "No espontanea sin aprob",
                ent_imss: Some(f(2026, 1, 15)),
                aprob_imss: None,
                ent_rev: None,
                pidio_pror: false,
                aprob_pror: None,
                espontanea: false,
                notif_inv: None,
                sol_pror: None,
                ent_comp: None,
                prorroga_aprobada_esp: false,
            },
            // 6. No espontánea con aprobación y prórroga pedida sin aprobar
            Caso {
                nombre: "Prorroga pedida sin aprob",
                ent_imss: Some(f(2026, 1, 15)),
                aprob_imss: Some(f(2026, 2, 6)),
                ent_rev: None,
                pidio_pror: true,
                aprob_pror: None,
                espontanea: false,
                notif_inv: None,
                sol_pror: None,
                ent_comp: None,
                prorroga_aprobada_esp: false,
            },
            // 7. Prórroga aprobada (pidio_prorroga + fecha_aprobacion_prorroga)
            Caso {
                nombre: "Prorroga aprobada flag",
                ent_imss: Some(f(2026, 1, 15)),
                aprob_imss: Some(f(2026, 2, 6)),
                ent_rev: None,
                pidio_pror: true,
                aprob_pror: Some(f(2026, 3, 25)),
                espontanea: true,
                notif_inv: None,
                sol_pror: None,
                ent_comp: None,
                prorroga_aprobada_esp: true,
            },
            // 8. Prórroga aprobada vía solicitud_prorroga (pidio_prorroga = false)
            Caso {
                nombre: "Prorroga aprobada sol",
                ent_imss: Some(f(2026, 1, 15)),
                aprob_imss: Some(f(2026, 2, 6)),
                ent_rev: None,
                pidio_pror: false,
                aprob_pror: Some(f(2026, 3, 25)),
                espontanea: true,
                notif_inv: None,
                sol_pror: Some(f(2026, 3, 20)),
                ent_comp: None,
                prorroga_aprobada_esp: true,
            },
            // 9. Aprobación de prórroga SIN haberla pedido ni solicitado: NO extiende
            Caso {
                nombre: "Aprob pror sin pedir",
                ent_imss: Some(f(2026, 1, 15)),
                aprob_imss: Some(f(2026, 2, 6)),
                ent_rev: None,
                pidio_pror: false,
                aprob_pror: Some(f(2026, 3, 25)),
                espontanea: true,
                notif_inv: None,
                sol_pror: None,
                ent_comp: None,
                prorroga_aprobada_esp: false,
            },
            // 10. Con entrega complementaria (mueve límite 120d)
            Caso {
                nombre: "Con complementaria",
                ent_imss: Some(f(2026, 1, 15)),
                aprob_imss: Some(f(2026, 2, 6)),
                ent_rev: Some(f(2026, 4, 2)),
                pidio_pror: false,
                aprob_pror: None,
                espontanea: true,
                notif_inv: None,
                sol_pror: None,
                ent_comp: Some(f(2026, 5, 11)),
                prorroga_aprobada_esp: false,
            },
        ];

        // Valores obsoletos guardados en la tabla para verificar que ninguna vista los usa.
        let fecha_obsoleta = f(2030, 1, 2);
        let mut ids = Vec::new();
        for (i, caso) in casos.iter().enumerate() {
            let folio = format!("0000/TAB/2026/{:04}S", i + 1);
            let id_rev: Uuid = c
                .query_one(
                    "INSERT INTO revisiones ( \
                        id_registro_patronal, nombre, folio, \
                        fecha_entrega_imss, fecha_aprobacion_imss, fecha_entrega_revision, \
                        pidio_prorroga, fecha_aprobacion_prorroga, \
                        fecha_maxima_aprobacion_imss, fecha_maxima_entrega_revision, \
                        fecha_maxima_entrega_imss, fecha_entrega_con_prorroga, \
                        fecha_notificacion_invitacion, fecha_solicitud_prorroga, \
                        fecha_entrega_complementaria \
                     ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $9, $9, $9, $10, $11, $12) \
                     RETURNING id",
                    &[
                        &rp,
                        &caso.nombre,
                        &folio,
                        &caso.ent_imss,
                        &caso.aprob_imss,
                        &caso.ent_rev,
                        &caso.pidio_pror,
                        &caso.aprob_pror,
                        &fecha_obsoleta,
                        &caso.notif_inv,
                        &caso.sol_pror,
                        &caso.ent_comp,
                    ],
                )
                .unwrap()
                .get(0);
            if !caso.espontanea {
                let esp_false: Option<bool> = Some(false);
                c.execute(
                    "UPDATE revisiones SET correccion_espontanea = $2 WHERE id = $1",
                    &[&id_rev, &esp_false],
                )
                .unwrap();
            }
            ids.push(id_rev);
        }

        let tarjetas = fetch_revisiones_by_rp(&mut c, &rp.to_string()).unwrap();
        let calendario = fetch_all_revisions_for_calendar(&mut c, &inhabiles).unwrap();

        for (caso, id_rev) in casos.iter().zip(ids.iter()) {
            let id_str = id_rev.to_string();
            let rev = FechasRevision {
                fecha_entrega_imss: caso.ent_imss,
                fecha_aprobacion_imss: caso.aprob_imss,
                fecha_entrega_revision: caso.ent_rev,
                pidio_prorroga: caso.pidio_pror,
                fecha_aprobacion_prorroga: caso.aprob_pror,
                espontanea: caso.espontanea,
            };
            let g = PlazosGuardados {
                notificacion_invitacion: caso.notif_inv,
                solicitud_prorroga: caso.sol_pror,
                entrega_complementaria: caso.ent_comp,
                ..Default::default()
            };

            let lim = limites_revision(&rev, &g, &inhabiles);
            let plazos = calcular_plazos(&rev, &g, &inhabiles, f(2026, 2, 1));
            let modal_limite = buscar(&plazos, "Entrega de la corrección (CORP-02)").vence;
            let modal_120 = buscar(&plazos, "Revisión del IMSS").vence;

            let tar = tarjetas.iter().find(|r| r.id == id_str).unwrap();
            let tar_limite = limite_entrega_revision(
                tar.fecha_maxima_entrega_revision,
                tar.prorroga_pedida,
                tar.fecha_aprobacion_prorroga,
                tar.fecha_entrega_con_prorroga,
            );

            let cal = calendario.iter().find(|r| r.id == id_str).unwrap();
            let cal_limite = if cal.prorroga_aprobada {
                cal.fecha_entrega_con_prorroga
            } else {
                cal.fecha_maxima_entrega_revision
            };

            assert_eq!(lim.prorroga_aprobada, caso.prorroga_aprobada_esp, "{}", caso.nombre);
            assert_eq!(cal.prorroga_aprobada, caso.prorroga_aprobada_esp, "{}", caso.nombre);

            // Las cuatro fechas calculadas coinciden en limites_revision, tarjeta y calendario.
            assert_eq!(tar.fecha_maxima_aprobacion_imss, lim.maxima_aprobacion, "{}", caso.nombre);
            assert_eq!(cal.fecha_maxima_aprobacion_imss, lim.maxima_aprobacion, "{}", caso.nombre);
            assert_eq!(tar.fecha_maxima_entrega_revision, lim.maxima_entrega, "{}", caso.nombre);
            assert_eq!(cal.fecha_maxima_entrega_revision, lim.maxima_entrega, "{}", caso.nombre);
            assert_eq!(tar.fecha_entrega_con_prorroga, lim.con_prorroga, "{}", caso.nombre);
            assert_eq!(cal.fecha_entrega_con_prorroga, lim.con_prorroga, "{}", caso.nombre);
            assert_eq!(tar.fecha_maxima_entrega_imss, lim.maxima_revision_imss, "{}", caso.nombre);
            assert_eq!(cal.fecha_maxima_entrega_imss, lim.maxima_revision_imss, "{}", caso.nombre);
            assert_eq!(modal_120, lim.maxima_revision_imss, "{}", caso.nombre);

            // El límite vigente coincide en los cuatro: limites_revision, calcular_plazos (plazo 3), tarjeta y calendario.
            assert_eq!(modal_limite, lim.limite_vigente, "{}", caso.nombre);
            assert_eq!(tar_limite, lim.limite_vigente, "{}", caso.nombre);
            assert_eq!(cal_limite, lim.limite_vigente, "{}", caso.nombre);
        }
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
        assert_eq!(limite_retomar(Some(f(2026, 10, 20))), Some(f(2026, 12, 19)));
    }

    #[test]
    fn siroc_oportuno_tarde_y_despues_del_fin() {
        let inhabiles = HashSet::from([f(2026, 2, 2)]);
        let obras = vec![
            ObraPlazo {
                id: "ob-1".into(),
                numero: "OBR-100".into(),
                fecha_inicio: Some(f(2026, 1, 30)),
                fecha_fin: Some(f(2026, 6, 30)),
            },
            ObraPlazo {
                id: "ob-2".into(),
                numero: "OBR-200".into(),
                fecha_inicio: Some(f(2026, 3, 2)),
                fecha_fin: Some(f(2026, 3, 20)),
            },
            ObraPlazo {
                id: "ob-3".into(),
                numero: "OBR-300".into(),
                fecha_inicio: Some(f(2026, 4, 1)),
                fecha_fin: Some(f(2026, 4, 10)),
            },
        ];
        let registros = BTreeMap::from([
            ("ob-1".into(), f(2026, 2, 9)),
            ("ob-2".into(), f(2026, 3, 12)),
            ("ob-3".into(), f(2026, 4, 15)),
        ]);

        let eval = evaluar_siroc(&obras, &registros, &inhabiles, f(2026, 5, 1));
        assert_eq!(eval[0].estado, EstadoPlazo::Cumplido);
        assert!(eval[0].aviso.is_none());
        assert!(eval[0].aviso_posterior_fin.is_none());

        assert_eq!(eval[1].estado, EstadoPlazo::CumplidoTarde);
        assert_eq!(
            eval[1].aviso.as_deref(),
            Some("La obra OBR-200 se registró en SIROC el 12/03/2026, 10 días después de su inicio. No hay multa si se registró antes de que el IMSS lo detectara o lo requiriera (art. 304 C LSS), pero la subdelegación no toma en cuenta la mano de obra pagada entre el inicio y el registro.")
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
    fn validaciones_avisan_fechas_futuras_y_limites_exactos() {
        let inhabiles = HashSet::from([f(2026, 3, 16)]);
        // Aceptación 06/02/2026 -> límite 40 días hábiles = 06/04/2026.
        let rev = FechasRevision {
            fecha_entrega_imss: Some(f(2026, 1, 10)),
            fecha_aprobacion_imss: Some(f(2026, 2, 6)),
            fecha_entrega_revision: Some(f(2026, 5, 10)),
            espontanea: true,
            ..Default::default()
        };

        // En el límite exacto: sin avisos de orden para las tres nuevas.
        let exacto = PlazosGuardados {
            solicitud_prorroga: Some(f(2026, 4, 6)),
            notificacion_oficio_diferencias: Some(f(2026, 6, 1)),
            respuesta_oficio_diferencias: Some(f(2026, 6, 1)),
            conclusion_imss: Some(f(2026, 5, 10)),
            ..Default::default()
        };
        assert!(validar_fechas(&rev, &exacto, &[], &inhabiles, f(2026, 12, 28)).is_empty());

        // Solicitud igual a aceptación: válida.
        let en_aceptacion = PlazosGuardados {
            solicitud_prorroga: Some(f(2026, 2, 6)),
            ..Default::default()
        };
        assert!(validar_fechas(&rev, &en_aceptacion, &[], &inhabiles, f(2026, 12, 28)).is_empty());

        // Un día antes de aceptación, un día después de 40 días, respuesta < notif, conclusión < CORP-02 y futuras.
        let guardados = PlazosGuardados {
            notificacion_invitacion: Some(f(2026, 1, 12)),
            solicitud_prorroga: Some(f(2026, 2, 5)),
            notificacion_complementaria: Some(f(2026, 5, 20)),
            entrega_complementaria: Some(f(2026, 5, 5)),
            notificacion_oficio_diferencias: Some(f(2026, 6, 10)),
            respuesta_oficio_diferencias: Some(f(2026, 6, 9)),
            conclusion_imss: Some(f(2026, 5, 9)),
            notificacion_no_validacion: Some(f(2026, 12, 30)),
            entrega_escrito_retomar: Some(f(2026, 12, 20)),
            registro_siroc: BTreeMap::new(),
        };
        let avisos = validar_fechas(&rev, &guardados, &[], &inhabiles, f(2026, 12, 28));
        assert!(avisos.iter().any(|a| a.contains("fecha futura")));
        assert!(avisos.iter().any(|a| a.contains("anterior a la aceptación")));
        assert!(avisos.iter().any(|a| a.contains("anterior a su notificación")));
        assert!(avisos.iter().any(|a| a.contains("anterior a la entrega de la CORP-02")));
        assert!(avisos.iter().any(|a| a.contains("respuesta al oficio de diferencias")));
        assert!(avisos.iter().any(|a| a.contains("conclusión de la revisión del IMSS")));
        assert!(avisos.iter().any(|a| a.contains("anterior a la notificación de no validación")));
        assert!(avisos.iter().any(|a| a.contains("CORP-01")));

        // Un día después del límite de 40 días hábiles.
        let pror_tarde = PlazosGuardados {
            solicitud_prorroga: Some(f(2026, 4, 7)),
            ..Default::default()
        };
        let avisos_tarde = validar_fechas(&rev, &pror_tarde, &[], &inhabiles, f(2026, 12, 28));
        assert!(avisos_tarde.iter().any(|a| a.contains("posterior al límite de 40 días hábiles")));
    }

    #[test]
    fn columnas_ida_vuelta_borrar_y_completar_con_json_viejo() {
        let mut c = pruebas::conectar();
        let (_a, _b, rev_a, rev_b, obra_a, obra_b) = crear_entorno_prueba(&mut c);

        let datos = PlazosGuardados {
            notificacion_invitacion: Some(f(2026, 1, 8)),
            solicitud_prorroga: Some(f(2026, 3, 20)),
            notificacion_complementaria: Some(f(2026, 6, 1)),
            entrega_complementaria: Some(f(2026, 6, 12)),
            notificacion_oficio_diferencias: Some(f(2026, 7, 1)),
            respuesta_oficio_diferencias: Some(f(2026, 7, 10)),
            conclusion_imss: Some(f(2026, 10, 15)),
            notificacion_no_validacion: Some(f(2026, 10, 20)),
            entrega_escrito_retomar: Some(f(2026, 11, 5)),
            registro_siroc: BTreeMap::from([(obra_a.to_string(), f(2026, 2, 5))]),
        };

        guardar_guardados(&mut c, rev_a, &datos).unwrap();
        assert_eq!(leer_guardados(&mut c, rev_a).unwrap(), datos);

        // Guardar en rev_a nunca toca obras de rev_b.
        let vacio_b = leer_guardados(&mut c, rev_b).unwrap();
        assert!(vacio_b.esta_vacio());

        // Borrar una fecha de revisión y la fecha SIROC de obra_a.
        let mut modificado = datos.clone();
        modificado.solicitud_prorroga = None;
        modificado.registro_siroc.clear();
        guardar_guardados(&mut c, rev_a, &modificado).unwrap();
        let releido = leer_guardados(&mut c, rev_a).unwrap();
        assert_eq!(releido.solicitud_prorroga, None);
        assert!(releido.registro_siroc.is_empty());

        // Completar columnas NULL con JSON viejo (mientras la columna no esté puesta).
        let json_viejo = format!(
            r#"{{"notificacion_complementaria":"2026-03-10","registro_siroc":{{"{obra_b}":"2026-02-12"}}}}"#
        );
        let c_vieja = clave(rev_b);
        c.execute(
            "INSERT INTO sync_estado (clave, valor) VALUES ($1, $2)",
            &[&c_vieja, &json_viejo],
        )
        .unwrap();

        let leido_b = leer_guardados(&mut c, rev_b).unwrap();
        assert_eq!(leido_b.notificacion_complementaria, Some(f(2026, 3, 10)));
        assert_eq!(leido_b.registro_siroc.get(&obra_b.to_string()), Some(&f(2026, 2, 12)));

        let todos = leer_todos_guardados(&mut c).unwrap();
        assert_eq!(todos.get(&rev_a), Some(&modificado));
        assert_eq!(todos.get(&rev_b), Some(&leido_b));
    }

    #[test]
    fn pasar_fechas_locales_respeta_marca_permisos_y_conflictos() {
        let mut c = pruebas::conectar();
        let (analista_a, _analista_b, rev_a, rev_b, obra_a, obra_b) = crear_entorno_prueba(&mut c);
        permisos::registrar_analista_en_base(&mut *c, Some(analista_a)).unwrap();

        // Preparamos columnas en rev_a: una igual y una distinta; una vacía en el JSON.
        c.execute(
            "UPDATE revisiones SET fecha_notificacion_complementaria = '2026-06-01', \
             fecha_entrega_complementaria = '2026-06-15' WHERE id = $1",
            &[&rev_a],
        )
        .unwrap();

        let json_a = format!(
            r#"{{"notificacion_invitacion":"2026-01-08","notificacion_complementaria":"2026-06-01","entrega_complementaria":"2026-06-12","registro_siroc":{{"{obra_a}":"2026-02-09","{obra_b}":"2026-02-11"}}}}"#
        );
        let json_b = r#"{"notificacion_invitacion":"2026-01-09"}"#;
        let clave_a = clave(rev_a);
        let clave_b = clave(rev_b);
        c.execute(
            "INSERT INTO sync_estado (clave, valor) VALUES ($1, $2), ($3, $4)",
            &[&clave_a, &json_a, &clave_b, &json_b],
        )
        .unwrap();

        // Con la marca columnas_por_descargar puesta, no hace nada.
        let marca = docu_local::esquema::CLAVE_COLUMNAS_POR_DESCARGAR;
        c.execute(
            "INSERT INTO sync_estado (clave, valor) VALUES ($1, '[\"revisiones\"]')",
            &[&marca],
        )
        .unwrap();
        assert_eq!(pasar_fechas_locales_para_analista(&mut c, Some(analista_a)).unwrap(), 0);
        assert!(corp02_datos::leer_json::<PlazosGuardados>(&mut c, &clave_a).unwrap().is_some());

        // La sincronización terminó (deja la marca en NULL) y migramos: rev_a sí se migra, rev_b (ajena) queda intacta.
        c.execute("UPDATE sync_estado SET valor = NULL WHERE clave = $1", &[&marca]).unwrap();
        assert_eq!(pasar_fechas_locales_para_analista(&mut c, Some(analista_a)).unwrap(), 1);

        // JSON viejo de rev_a borrado; JSON viejo de rev_b intacto.
        assert!(corp02_datos::leer_json::<PlazosGuardados>(&mut c, &clave_a).unwrap().is_none());
        assert!(corp02_datos::leer_json::<PlazosGuardados>(&mut c, &clave_b).unwrap().is_some());

        // Columna NULL escrita, igual sin cambios, distinta conservada, obra ajena intacta.
        let leido_a = leer_guardados(&mut c, rev_a).unwrap();
        assert_eq!(leido_a.notificacion_invitacion, Some(f(2026, 1, 8)));
        assert_eq!(leido_a.notificacion_complementaria, Some(f(2026, 6, 1)));
        assert_eq!(leido_a.entrega_complementaria, Some(f(2026, 6, 15)));
        assert_eq!(leido_a.registro_siroc.get(&obra_a.to_string()), Some(&f(2026, 2, 9)));
        let siroc_b: Option<NaiveDate> = c
            .query_one("SELECT fecha_registro_siroc FROM registros_obras WHERE id = $1", &[&obra_b])
            .unwrap()
            .get(0);
        assert_eq!(siroc_b, None);

        // Se registró conflicto solo para entrega_complementaria.
        let conflictos = leer_conflictos(&mut c, rev_a).unwrap();
        assert_eq!(
            conflictos,
            vec![ConflictoFecha {
                campo: "fecha_entrega_complementaria".to_string(),
                valor_local: ValorConflicto::Fecha(f(2026, 6, 12)),
            }]
        );
        let avisos = formatear_avisos_conflictos(&conflictos, &leido_a, &[], true);
        assert_eq!(
            avisos,
            vec!["En esta computadora se había capturado Entrega de información complementaria: 12/06/2026. Se conservó la fecha compartida: 15/06/2026. Si la correcta es la otra, cámbiala y guarda."]
        );

        // Al guardar se borra el conflicto.
        guardar_guardados(&mut c, rev_a, &leido_a).unwrap();
        assert!(leer_conflictos(&mut c, rev_a).unwrap().is_empty());

        // Segunda pasada cuando solo hay valores iguales o distintos: devuelve 0.
        c.execute(
            "INSERT INTO sync_estado (clave, valor) VALUES ($1, $2)",
            &[&clave_a, &r#"{"notificacion_complementaria":"2026-06-01"}"#],
        )
        .unwrap();
        assert_eq!(pasar_fechas_locales_para_analista(&mut c, Some(analista_a)).unwrap(), 0);
        assert!(corp02_datos::leer_json::<PlazosGuardados>(&mut c, &clave_a).unwrap().is_none());
    }

    #[test]
    fn pasar_fechas_locales_de_solo_migra_una_revision_con_marca_permiso_y_conflicto() {
        let mut c = pruebas::conectar();
        let (analista_a, _analista_b, rev_a, rev_b, _obra_a, _obra_b) = crear_entorno_prueba(&mut c);
        permisos::registrar_analista_en_base(&mut *c, Some(analista_a)).unwrap();

        let rev_a2: Uuid = c
            .query_one(
                "INSERT INTO revisiones (id_registro_patronal, nombre, folio, id_analista_responsable) \
                 SELECT id_registro_patronal, 'REV DEMO A2', '0000/DEM/2026/0003S', $2 \
                 FROM revisiones WHERE id = $1 RETURNING id",
                &[&rev_a, &analista_a],
            )
            .unwrap()
            .get(0);

        // En rev_a la columna compartida ya tiene otra fecha -> debe registrar conflicto.
        c.execute(
            "UPDATE revisiones SET fecha_entrega_complementaria = '2026-06-15' WHERE id = $1",
            &[&rev_a],
        )
        .unwrap();

        let clave_a = clave(rev_a);
        let clave_a2 = clave(rev_a2);
        let clave_b = clave(rev_b);
        c.execute(
            "INSERT INTO sync_estado (clave, valor) VALUES ($1, $2), ($3, $4), ($5, $6)",
            &[
                &clave_a,
                &r#"{"notificacion_invitacion":"2026-01-08","entrega_complementaria":"2026-06-12"}"#,
                &clave_a2,
                &r#"{"notificacion_invitacion":"2026-01-10"}"#,
                &clave_b,
                &r#"{"notificacion_invitacion":"2026-01-11"}"#,
            ],
        )
        .unwrap();

        // Con marca pendiente no hace nada.
        let marca = docu_local::esquema::CLAVE_COLUMNAS_POR_DESCARGAR;
        c.execute(
            "INSERT INTO sync_estado (clave, valor) VALUES ($1, '[\"revisiones\"]')",
            &[&marca],
        )
        .unwrap();
        assert!(!pasar_fechas_locales_de_para_analista(&mut c, rev_a, Some(analista_a)).unwrap());
        assert!(corp02_datos::leer_json::<PlazosGuardados>(&mut c, &clave_a).unwrap().is_some());

        // Sin marca: revisión ajena no se migra.
        c.execute("UPDATE sync_estado SET valor = NULL WHERE clave = $1", &[&marca]).unwrap();
        assert!(!pasar_fechas_locales_de_para_analista(&mut c, rev_b, Some(analista_a)).unwrap());
        assert!(corp02_datos::leer_json::<PlazosGuardados>(&mut c, &clave_b).unwrap().is_some());

        // Sin marca: rev_a sí se migra, registra conflicto y NO toca rev_a2 ni rev_b.
        assert!(pasar_fechas_locales_de_para_analista(&mut c, rev_a, Some(analista_a)).unwrap());
        assert!(corp02_datos::leer_json::<PlazosGuardados>(&mut c, &clave_a).unwrap().is_none());
        assert!(corp02_datos::leer_json::<PlazosGuardados>(&mut c, &clave_a2).unwrap().is_some());
        assert!(corp02_datos::leer_json::<PlazosGuardados>(&mut c, &clave_b).unwrap().is_some());

        let conflictos = leer_conflictos(&mut c, rev_a).unwrap();
        assert_eq!(
            conflictos,
            vec![ConflictoFecha {
                campo: "fecha_entrega_complementaria".to_string(),
                valor_local: ValorConflicto::Fecha(f(2026, 6, 12)),
            }]
        );
        let leido_a = leer_guardados(&mut c, rev_a).unwrap();
        assert_eq!(leido_a.notificacion_invitacion, Some(f(2026, 1, 8)));
        assert_eq!(leido_a.entrega_complementaria, Some(f(2026, 6, 15)));
    }

    #[test]
    fn guardar_no_validacion_no_borra_json_ni_conflictos_ni_toca_otras_columnas() {
        let mut c = pruebas::conectar();
        let (_a, _b, rev_a, _rev_b, obra_a, _obra_b) = crear_entorno_prueba(&mut c);

        let iniciales = PlazosGuardados {
            notificacion_invitacion: Some(f(2026, 1, 8)),
            entrega_complementaria: Some(f(2026, 6, 12)),
            registro_siroc: BTreeMap::from([(obra_a.to_string(), f(2026, 2, 5))]),
            ..Default::default()
        };
        guardar_guardados(&mut c, rev_a, &iniciales).unwrap();

        let c_vieja = clave(rev_a);
        let c_conf = clave_conflicto(rev_a);
        let json_viejo = r#"{"solicitud_prorroga":"2026-03-10"}"#;
        let json_conf = r#"[{"campo":"fecha_entrega_complementaria","valor_local":"2026-06-10"}]"#;
        c.execute(
            "INSERT INTO sync_estado (clave, valor) VALUES ($1, $2), ($3, $4)",
            &[&c_vieja, &json_viejo, &c_conf, &json_conf],
        )
        .unwrap();

        guardar_no_validacion(&mut c, rev_a, Some(f(2026, 10, 20))).unwrap();

        let nv: Option<NaiveDate> = c
            .query_one(
                "SELECT fecha_notificacion_no_validacion FROM revisiones WHERE id = $1",
                &[&rev_a],
            )
            .unwrap()
            .get(0);
        assert_eq!(nv, Some(f(2026, 10, 20)));

        // Otras columnas de revisiones y registros_obras intactas.
        let (inv, comp): (Option<NaiveDate>, Option<NaiveDate>) = {
            let fila = c
                .query_one(
                    "SELECT fecha_notificacion_invitacion, fecha_entrega_complementaria FROM revisiones WHERE id = $1",
                    &[&rev_a],
                )
                .unwrap();
            (fila.get(0), fila.get(1))
        };
        assert_eq!(inv, Some(f(2026, 1, 8)));
        assert_eq!(comp, Some(f(2026, 6, 12)));
        let siroc: Option<NaiveDate> = c
            .query_one("SELECT fecha_registro_siroc FROM registros_obras WHERE id = $1", &[&obra_a])
            .unwrap()
            .get(0);
        assert_eq!(siroc, Some(f(2026, 2, 5)));

        // JSON viejo y conflictos siguen intactos.
        let viejo_sigue: Option<String> = c
            .query_opt("SELECT valor FROM sync_estado WHERE clave = $1", &[&c_vieja])
            .unwrap()
            .and_then(|r| r.get(0));
        let conf_sigue: Option<String> = c
            .query_opt("SELECT valor FROM sync_estado WHERE clave = $1", &[&c_conf])
            .unwrap()
            .and_then(|r| r.get(0));
        assert_eq!(viejo_sigue.as_deref(), Some(json_viejo));
        assert_eq!(conf_sigue.as_deref(), Some(json_conf));
    }

    #[test]
    fn plazo_que_vence_en_viernes_avisa_sin_mover_la_fecha() {
        let mut guardados = PlazosGuardados {
            notificacion_complementaria: Some(f(2026, 6, 5)),
            ..Default::default()
        };
        let sin_inhabiles = HashSet::new();
        let rev = FechasRevision::default();
        let plazos = calcular_plazos(&rev, &guardados, &sin_inhabiles, f(2026, 6, 8));
        let comp = buscar(&plazos, "Información complementaria");
        assert_eq!(comp.vence, Some(f(2026, 6, 19)));
        assert!(comp.nota.contains("art. 3 del RACERF"));

        guardados.notificacion_complementaria = Some(f(2026, 6, 8));
        let plazos = calcular_plazos(&rev, &guardados, &sin_inhabiles, f(2026, 6, 8));
        let comp = buscar(&plazos, "Información complementaria");
        assert_eq!(comp.vence, Some(f(2026, 6, 22)));
        assert!(comp.nota.is_empty());
    }

    #[test]
    fn sin_complementaria_dice_hasta_cuando_puede_pedirla_el_imss() {
        let rev = FechasRevision {
            fecha_entrega_revision: Some(f(2026, 6, 1)),
            ..Default::default()
        };
        let plazos = calcular_plazos(&rev, &PlazosGuardados::default(), &HashSet::new(), f(2026, 6, 2));
        let comp = buscar(&plazos, "Información complementaria");
        assert!(comp.nota.contains("29/06/2026"), "{}", comp.nota);
        assert_eq!(comp.estado, EstadoPlazo::SinFecha);
    }

    #[test]
    fn pasar_fechas_locales_espontanea_cuatro_casos_y_solo_corp02() {
        let mut c = pruebas::conectar();
        let (analista_a, _analista_b, rev_a, rev_ajena, _obra_a, _obra_b) =
            crear_entorno_prueba(&mut c);
        permisos::registrar_analista_en_base(&mut *c, Some(analista_a)).unwrap();

        let rp: Uuid = c
            .query_one("SELECT id_registro_patronal FROM revisiones WHERE id = $1", &[&rev_a])
            .unwrap()
            .get(0);
        let mut crear_rev = |nombre: &str, folio: &str, col_esp: Option<bool>| -> Uuid {
            c.query_one(
                "INSERT INTO revisiones (id_registro_patronal, nombre, folio, id_analista_responsable, correccion_espontanea) \
                 VALUES ($1, $2, $3, $4, $5) RETURNING id",
                &[&rp, &nombre, &folio, &analista_a, &col_esp],
            )
            .unwrap()
            .get(0)
        };

        // Caso 1: local false y columna NULL (solo corp02_revision:, sin plazos_tramite:) -> escribe false.
        let r_escribir = crear_rev("REV ESP 1", "0000/ESP/2026/0001S", None);
        // Caso 2: local true y columna NULL -> no escribe, quita llave.
        let r_null_true = crear_rev("REV ESP 2", "0000/ESP/2026/0002S", None);
        // Caso 3: igual (local false y columna false) -> no escribe, quita llave.
        let r_igual = crear_rev("REV ESP 3", "0000/ESP/2026/0003S", Some(false));
        // Caso 4: distinto (local false y columna true) -> conserva true, anota conflicto, quita llave.
        let r_conflicto = crear_rev("REV ESP 4", "0000/ESP/2026/0004S", Some(true));
        // Caso 5: solo para pasar_fechas_locales_de.
        let r_de = crear_rev("REV ESP 5", "0000/ESP/2026/0005S", None);

        let json_base = |esp: bool| {
            format!(
                r#"{{"centro":{{"calle":"OBRA DEMO","num_ext":"10","num_int":"","colonia":"CENTRO","municipio":"SALTILLO","localidad":"","entidad":"COAHUILA","cp":"25000"}},"trabajadores":7,"espontanea":{esp},"cuotas":[{{"anio":2025,"mes":6,"fecha_proceso":null,"rfc":"ABC010101AB1","registro":"A0000000101","archivo":"jun.pdf","imss":{{"cuotas":"100.50","actualizacion":"0","recargos":"0"}},"rcv":{{"cuotas":"0","actualizacion":"0","recargos":"0"}},"infonavit":{{"cuotas":"0","actualizacion":"0","recargos":"0"}},"guarderias":"0"}}],"fecha":"2026-12-07"}}"#
            )
        };

        for (id_rev, esp) in [
            (r_escribir, false),
            (r_null_true, true),
            (r_igual, false),
            (r_conflicto, false),
            (r_de, false),
            (rev_ajena, false),
        ] {
            let k = corp02_datos::clave_revision(id_rev);
            let j = json_base(esp);
            c.execute("INSERT INTO sync_estado (clave, valor) VALUES ($1, $2)", &[&k, &j])
                .unwrap();
        }

        // Con marca pendiente no hace nada.
        let marca = docu_local::esquema::CLAVE_COLUMNAS_POR_DESCARGAR;
        c.execute(
            "INSERT INTO sync_estado (clave, valor) VALUES ($1, '[\"revisiones\"]')",
            &[&marca],
        )
        .unwrap();
        assert!(!pasar_fechas_locales_de_para_analista(&mut c, r_de, Some(analista_a)).unwrap());
        c.execute("UPDATE sync_estado SET valor = NULL WHERE clave = $1", &[&marca]).unwrap();

        // `pasar_fechas_locales_de` migra solo r_de (sin tener `plazos_tramite:`).
        assert!(pasar_fechas_locales_de_para_analista(&mut c, r_de, Some(analista_a)).unwrap());
        let col_de: Option<bool> = c
            .query_one("SELECT correccion_espontanea FROM revisiones WHERE id = $1", &[&r_de])
            .unwrap()
            .get(0);
        assert_eq!(col_de, Some(false));
        let raw_de: String = c
            .query_one("SELECT valor FROM sync_estado WHERE clave = $1", &[&corp02_datos::clave_revision(r_de)])
            .unwrap()
            .get(0);
        assert!(!raw_de.contains("espontanea"));

        // `pasar_fechas_locales` recorre las que solo tienen `corp02_revision:`.
        // Solo `r_escribir` escribe una columna -> devuelve 1.
        assert_eq!(pasar_fechas_locales_para_analista(&mut c, Some(analista_a)).unwrap(), 1);

        let leer_col = |c: &mut Client, id: Uuid| -> Option<bool> {
            c.query_one("SELECT correccion_espontanea FROM revisiones WHERE id = $1", &[&id])
                .unwrap()
                .get(0)
        };
        let leer_raw = |c: &mut Client, id: Uuid| -> String {
            c.query_one("SELECT valor FROM sync_estado WHERE clave = $1", &[&corp02_datos::clave_revision(id)])
                .unwrap()
                .get(0)
        };

        // Caso 1: escribió false, quitó llave y conservó el resto del JSON.
        assert_eq!(leer_col(&mut c, r_escribir), Some(false));
        let raw_1 = leer_raw(&mut c, r_escribir);
        assert!(!raw_1.contains("espontanea"));
        let leido_1 = corp02_datos::leer_revision(&mut c, r_escribir).unwrap().unwrap();
        assert_eq!(leido_1.centro.calle, "OBRA DEMO");
        assert_eq!(leido_1.trabajadores, 7);
        assert_eq!(leido_1.cuotas.len(), 1);
        assert_eq!(leido_1.cuotas[0].archivo, "jun.pdf");
        assert_eq!(leido_1.fecha, Some(f(2026, 12, 7)));
        assert!(!leido_1.espontanea);

        // Caso 2: no escribió (sigue NULL) y quitó llave.
        assert_eq!(leer_col(&mut c, r_null_true), None);
        assert!(!leer_raw(&mut c, r_null_true).contains("espontanea"));

        // Caso 3: conservó false y quitó llave sin conflicto.
        assert_eq!(leer_col(&mut c, r_igual), Some(false));
        assert!(!leer_raw(&mut c, r_igual).contains("espontanea"));
        assert!(leer_conflictos(&mut c, r_igual).unwrap().is_empty());

        // Caso 4: conservó true, anotó conflicto con el texto exacto y quitó llave.
        assert_eq!(leer_col(&mut c, r_conflicto), Some(true));
        assert!(!leer_raw(&mut c, r_conflicto).contains("espontanea"));
        let conf = leer_conflictos(&mut c, r_conflicto).unwrap();
        assert_eq!(
            conf,
            vec![ConflictoFecha {
                campo: corp02_datos::COLUMNA_ESPONTANEA.to_string(),
                valor_local: ValorConflicto::Bool(false),
            }]
        );
        let avisos = formatear_avisos_conflictos(&conf, &PlazosGuardados::default(), &[], true);
        assert_eq!(
            avisos,
            vec!["En esta computadora la corrección estaba marcada como por invitación. Se conservó lo compartido: espontánea. Si lo correcto es lo otro, cámbialo en la CORP-01 o la CORP-02 y guarda."]
        );

        // Revisión ajena intacta.
        assert_eq!(leer_col(&mut c, rev_ajena), None);
        assert!(leer_raw(&mut c, rev_ajena).contains(r#""espontanea":false"#));

        // JSON viejo con solo fecha sigue deserializando en `ConflictoFecha`.
        let antiguo: Vec<ConflictoFecha> =
            serde_json::from_str(r#"[{"campo":"fecha_entrega_complementaria","valor_local":"2026-06-10"}]"#)
                .unwrap();
        assert_eq!(antiguo[0].valor_local, ValorConflicto::Fecha(f(2026, 6, 10)));
    }

    #[test]
    fn segunda_computadora_columna_false_sin_json_en_calendario_tarjeta_y_plazos() {
        use crate::db::calendario::fetch_all_revisions_for_calendar;
        use crate::db::revisiones::fetch_revisiones_by_rp;

        let mut c = pruebas::conectar();
        let cliente: Uuid = c
            .query_one("INSERT INTO clientes (nombre) VALUES ('Empresa Remota Demo SA de CV') RETURNING id", &[])
            .unwrap()
            .get(0);
        let rp: Uuid = c
            .query_one(
                "INSERT INTO registros_patronales (id_cliente, registro) VALUES ($1, 'Y9900005506') RETURNING id",
                &[&cliente],
            )
            .unwrap()
            .get(0);
        let id_rev: Uuid = c
            .query_one(
                "INSERT INTO revisiones (id_registro_patronal, nombre, folio, fecha_entrega_imss, correccion_espontanea) \
                 VALUES ($1, 'REV SEGUNDA PC', '0000/PC2/2026/0001S', '2026-01-15', 0) RETURNING id",
                &[&rp],
            )
            .unwrap()
            .get(0);

        let sin_inhabiles = HashSet::new();
        assert_eq!(corp02_datos::leer_revision(&mut c, id_rev).unwrap(), None);
        assert!(!corp02_datos::leer_espontanea(&mut c, id_rev));

        let tarjetas = fetch_revisiones_by_rp(&mut c, &rp.to_string()).unwrap();
        let tar = tarjetas.iter().find(|r| r.id == id_rev.to_string()).unwrap();
        assert_eq!(tar.fecha_maxima_aprobacion_imss, None);
        assert_eq!(tar.fecha_maxima_entrega_revision, None);

        let cal = fetch_all_revisions_for_calendar(&mut c, &sin_inhabiles).unwrap();
        let c_rev = cal.iter().find(|r| r.id == id_rev.to_string()).unwrap();
        assert!(c_rev.por_invitacion);
        assert_eq!(c_rev.fecha_maxima_aprobacion_imss, None);

        let plazos = calcular_plazos(
            &FechasRevision {
                fecha_entrega_imss: Some(f(2026, 1, 15)),
                espontanea: corp02_datos::leer_espontanea(&mut c, id_rev),
                ..Default::default()
            },
            &PlazosGuardados::default(),
            &sin_inhabiles,
            f(2026, 2, 1),
        );
        assert_eq!(plazos.len(), 6);
        assert!(plazos.iter().all(|p| p.titulo != "Resolución de la solicitud"));
    }
}
