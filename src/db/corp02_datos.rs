//! Persistencia local (cifrada y sin sincronización) de los datos de CORP-02 y del papel de trabajo.
//!
//! Usa la tabla `sync_estado` (clave, valor) exclusiva de SQLite local, sin modificar el esquema
//! ni encolar cambios en `sync_salida`.

use std::collections::{BTreeMap, HashMap};

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use uuid::Uuid;

use crate::corp02::Domicilio;
use crate::cuotas_diferencias::CuotaMes;
use crate::db::analistas::id_analista_actual;
use crate::db::local::{Client, GenericClient};
use crate::db::permisos;
use crate::db::schema::format_pg_error;

/// Datos recordados por registro patronal (`corp02_registro:<id_registro_patronal>`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Corp02RegistroGuardado {
    pub fiscal: Domicilio,
    pub telefono: String,
    pub correo: String,
    pub lugar: String,
}

/// Teléfono y correo predeterminados del despacho (`despacho_contacto`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DespachoContacto {
    #[serde(default)]
    pub telefono: String,
    #[serde(default)]
    pub correo: String,
}

impl DespachoContacto {
    pub fn esta_vacio(&self) -> bool {
        self.telefono.trim().is_empty() && self.correo.trim().is_empty()
    }

    pub fn recortado(&self) -> Self {
        Self {
            telefono: self.telefono.trim().to_string(),
            correo: self.correo.trim().to_string(),
        }
    }
}

/// Datos recordados por revisión (`corp02_revision:<id_revision>`).
/// `espontanea` refleja el valor de la regla única compartida; ya no se escribe en el JSON nuevo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Corp02RevisionGuardada {
    pub centro: Domicilio,
    /// Solo si la analista lo cambió; en 0 se vuelve a contar al abrir.
    pub trabajadores: u32,
    pub espontanea: bool,
    pub cuotas: Vec<CuotaMes>,
    /// Solo si la analista puso otra que la del día.
    pub fecha: Option<NaiveDate>,
    /// Multa IMSS capturada en la CORP-02 (en 0 si no hubo multa).
    #[serde(default)]
    pub multa_imss: Decimal,
    /// Multa R.C.V. capturada en la CORP-02 (en 0 si no hubo multa).
    #[serde(default)]
    pub multa_rcv: Decimal,
    /// Observaciones impresas en el recuadro de la CORP-02 (máximo 300 caracteres).
    #[serde(default)]
    pub observaciones: String,
}

impl Default for Corp02RevisionGuardada {
    fn default() -> Self {
        Self {
            centro: Domicilio::default(),
            trabajadores: 0,
            espontanea: true,
            cuotas: Vec::new(),
            fecha: None,
            multa_imss: Decimal::ZERO,
            multa_rcv: Decimal::ZERO,
            observaciones: String::new(),
        }
    }
}

/// Representación en disco de `corp02_revision:<id_revision>`.
/// `espontanea` es opcional y no se escribe al guardar; solo se lee (y se conserva cuando
/// no se puede migrar) para no perder valores viejos pendientes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Corp02RevisionDisco {
    #[serde(default)]
    centro: Domicilio,
    #[serde(default)]
    trabajadores: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    espontanea: Option<bool>,
    #[serde(default)]
    cuotas: Vec<CuotaMes>,
    #[serde(default)]
    fecha: Option<NaiveDate>,
    #[serde(default)]
    multa_imss: Decimal,
    #[serde(default)]
    multa_rcv: Decimal,
    #[serde(default)]
    observaciones: String,
}

/// Lectura ligera de la llave vieja `espontanea` dentro de `corp02_revision:<id_revision>`.
#[derive(Debug, Deserialize)]
struct SoloEspontaneaOpcional {
    #[serde(default)]
    espontanea: Option<bool>,
}

/// Datos propios de CORP-01 recordados por registro patronal (`corp01_registro:<id_registro_patronal>`).
/// Solo se guarda lo que difiere del catálogo; vacío significa usar el catálogo.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Corp01RegistroGuardado {
    #[serde(default)]
    pub subdelegacion_fiscal: String,
    #[serde(default)]
    pub actividad: String,
    #[serde(default)]
    pub clase: String,
    #[serde(default)]
    pub fraccion: String,
    #[serde(default)]
    pub prima: String,
}

/// Datos propios de CORP-01 recordados por revisión (`corp01_revision:<id_revision>`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Corp01RevisionGuardada {
    #[serde(default)]
    pub folio: String,
    /// Solo si la analista lo cambió; en 0 se vuelve a contar al abrir.
    #[serde(default)]
    pub trabajadores: u32,
    /// Solo si la analista puso otra que la del día.
    #[serde(default)]
    pub fecha: Option<NaiveDate>,
    #[serde(default)]
    pub fecha_oficio: Option<NaiveDate>,
    /// El patrón confirmó que no hay fiscalización previa por este periodo.
    #[serde(default)]
    pub sin_fiscalizacion: bool,
}

/// Parámetros recordados del papel de trabajo (`papel_sdi:<id_revision>`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PapelSdiGuardado {
    pub sdi_input: String,
    pub factor_input: String,
    #[serde(default)]
    pub sdi_por_persona: BTreeMap<String, String>,
}

/// Nombre separado en sus tres campos del layout SUA.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NombrePartido {
    pub paterno: String,
    pub materno: String,
    pub nombres: String,
}

fn verdadero_por_defecto() -> bool {
    true
}

/// Decisiones recordadas para los archivos MODIFICACION ASC / DESC (`movimientos_salario:<id_revision>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovimientosGuardados {
    #[serde(default)]
    pub guia: String,
    #[serde(default = "verdadero_por_defecto")]
    pub ajustar: bool,
    #[serde(default)]
    pub nombres: BTreeMap<String, NombrePartido>,
    #[serde(default)]
    pub cambios: BTreeMap<String, bool>,
}

impl Default for MovimientosGuardados {
    fn default() -> Self {
        Self {
            guia: String::new(),
            ajustar: true,
            nombres: BTreeMap::new(),
            cambios: BTreeMap::new(),
        }
    }
}

const CLAVE_DESPACHO_CONTACTO: &str = "despacho_contacto";
const PREFIJO_REGISTRO: &str = "corp02_registro:";
/// Prefijo de la clave local en `sync_estado` para datos CORP-02 por revisión.
pub const PREFIJO_REVISION: &str = "corp02_revision:";
/// Nombre de la columna sincronizada en `revisiones` que indica si la corrección es espontánea.
pub const COLUMNA_ESPONTANEA: &str = "correccion_espontanea";

fn clave_registro(id_rp: Uuid) -> String {
    format!("{PREFIJO_REGISTRO}{id_rp}")
}

pub fn clave_revision(id_rev: Uuid) -> String {
    format!("{PREFIJO_REVISION}{id_rev}")
}

fn clave_corp01_registro(id_rp: Uuid) -> String {
    format!("corp01_registro:{id_rp}")
}

fn clave_corp01_revision(id_rev: Uuid) -> String {
    format!("corp01_revision:{id_rev}")
}

fn clave_papel_sdi(id_rev: Uuid) -> String {
    format!("papel_sdi:{id_rev}")
}

fn clave_movimientos_salario(id_rev: Uuid) -> String {
    format!("movimientos_salario:{id_rev}")
}

pub(crate) fn leer_json_gen<C: GenericClient, T: DeserializeOwned>(
    c: &mut C,
    clave: &str,
) -> Result<Option<T>, String> {
    let fila = c
        .query_opt("SELECT valor FROM sync_estado WHERE clave = $1", &[&clave])
        .map_err(|e| format!("No se pudo leer «{clave}»: {}", format_pg_error(&e)))?;
    let Some(valor) = fila.and_then(|f| f.get::<_, Option<String>>(0)) else {
        return Ok(None);
    };
    let parsed = serde_json::from_str::<T>(&valor)
        .map_err(|e| format!("Dato guardado inválido en «{clave}»: {e}"))?;
    Ok(Some(parsed))
}

pub(crate) fn guardar_json_gen<C: GenericClient, T: Serialize>(
    c: &mut C,
    clave: &str,
    valor: &T,
) -> Result<(), String> {
    let json = serde_json::to_string(valor)
        .map_err(|e| format!("No se pudo serializar «{clave}»: {e}"))?;
    c.execute(
        "INSERT INTO sync_estado (clave, valor) VALUES ($1, $2) \
         ON CONFLICT (clave) DO UPDATE SET valor = excluded.valor",
        &[&clave, &json],
    )
    .map_err(|e| format!("No se pudo guardar «{clave}»: {}", format_pg_error(&e)))?;
    Ok(())
}

pub fn leer_json<T: DeserializeOwned>(c: &mut Client, clave: &str) -> Result<Option<T>, String> {
    leer_json_gen(c, clave)
}

pub fn guardar_json<T: Serialize>(c: &mut Client, clave: &str, valor: &T) -> Result<(), String> {
    guardar_json_gen(c, clave, valor)
}

/// Lee en una sola consulta todas las entradas de `sync_estado` cuya clave inicia con `prefijo`.
pub fn leer_todos_por_prefijo<T: DeserializeOwned>(
    c: &mut Client,
    prefijo: &str,
) -> Result<Vec<(String, T)>, String> {
    let patron = format!("{prefijo}%");
    let filas = c
        .query(
            "SELECT clave, valor FROM sync_estado WHERE clave LIKE $1 ORDER BY clave",
            &[&patron],
        )
        .map_err(|e| {
            format!(
                "No se pudieron leer las entradas con prefijo «{prefijo}»: {}",
                format_pg_error(&e)
            )
        })?;

    let mut out = Vec::new();
    for fila in filas {
        let clave: String = fila.get(0);
        let Some(valor) = fila.get::<_, Option<String>>(1) else {
            continue;
        };
        match serde_json::from_str::<T>(&valor) {
            Ok(dato) => out.push((clave, dato)),
            Err(e) => log::warn!("Dato guardado inválido en «{clave}»: {e}"),
        }
    }
    Ok(out)
}

pub fn leer_registro(c: &mut Client, id_rp: Uuid) -> Result<Option<Corp02RegistroGuardado>, String> {
    leer_json(c, &clave_registro(id_rp))
}

pub fn guardar_registro(
    c: &mut Client,
    id_rp: Uuid,
    datos: &Corp02RegistroGuardado,
) -> Result<(), String> {
    guardar_json(c, &clave_registro(id_rp), datos)
}

pub fn leer_despacho_contacto(c: &mut Client) -> Result<Option<DespachoContacto>, String> {
    leer_json(c, CLAVE_DESPACHO_CONTACTO)
}

pub fn guardar_despacho_contacto(
    c: &mut Client,
    datos: &DespachoContacto,
) -> Result<(), String> {
    guardar_json(c, CLAVE_DESPACHO_CONTACTO, &datos.recortado())
}

/// Lista todos los registros patronales guardados en `sync_estado` (`corp02_registro:%`).
pub fn leer_todos_los_registros(
    c: &mut Client,
) -> Result<Vec<(String, Corp02RegistroGuardado)>, String> {
    let patron = format!("{PREFIJO_REGISTRO}%");
    let filas = c
        .query(
            "SELECT clave, valor FROM sync_estado WHERE clave LIKE $1 ORDER BY clave",
            &[&patron],
        )
        .map_err(|e| format!("No se pudieron leer los registros CORP-02: {}", format_pg_error(&e)))?;

    let mut out = Vec::new();
    for fila in filas {
        let clave: String = fila.get(0);
        let Some(valor) = fila.get::<_, Option<String>>(1) else {
            continue;
        };
        match serde_json::from_str::<Corp02RegistroGuardado>(&valor) {
            Ok(reg) => out.push((clave, reg)),
            Err(e) => log::warn!("Dato guardado inválido en «{clave}»: {e}"),
        }
    }
    Ok(out)
}

/// Reemplaza el contacto del despacho y borra el teléfono/correo propio de los demás registros guardados.
pub fn aplicar_contacto_despacho_en_todos(
    c: &mut Client,
    contacto: &DespachoContacto,
) -> Result<usize, String> {
    guardar_despacho_contacto(c, contacto)?;
    let registros = leer_todos_los_registros(c)?;
    let mut limpiados = 0usize;
    for (clave, mut reg) in registros {
        if !reg.telefono.trim().is_empty() || !reg.correo.trim().is_empty() {
            reg.telefono.clear();
            reg.correo.clear();
            guardar_json(c, &clave, &reg)?;
            limpiados += 1;
        }
    }
    Ok(limpiados)
}

fn mas_frecuente(valores: impl Iterator<Item = String>) -> String {
    let mut conteo: BTreeMap<String, usize> = BTreeMap::new();
    for v in valores {
        let t = v.trim();
        if !t.is_empty() {
            *conteo.entry(t.to_string()).or_insert(0) += 1;
        }
    }
    conteo
        .into_iter()
        .max_by(|(ka, ca), (kb, cb)| ca.cmp(cb).then_with(|| kb.cmp(ka)))
        .map(|(k, _)| k)
        .unwrap_or_default()
}

/// Resuelve teléfono y correo según prioridad:
/// 1) lo guardado en el registro patronal;
/// 2) el contacto global del despacho;
/// 3) el valor no vacío más usado en los demás registros guardados.
pub fn resolver_contacto(
    registro: Option<&Corp02RegistroGuardado>,
    despacho: Option<&DespachoContacto>,
    otros_registros: &[Corp02RegistroGuardado],
) -> DespachoContacto {
    let reg_tel = registro.map(|r| r.telefono.trim()).unwrap_or("");
    let reg_cor = registro.map(|r| r.correo.trim()).unwrap_or("");
    let desp_tel = despacho.map(|d| d.telefono.trim()).unwrap_or("");
    let desp_cor = despacho.map(|d| d.correo.trim()).unwrap_or("");

    let telefono = if !reg_tel.is_empty() {
        reg_tel.to_string()
    } else if !desp_tel.is_empty() {
        desp_tel.to_string()
    } else {
        mas_frecuente(otros_registros.iter().map(|r| r.telefono.clone()))
    };

    let correo = if !reg_cor.is_empty() {
        reg_cor.to_string()
    } else if !desp_cor.is_empty() {
        desp_cor.to_string()
    } else {
        mas_frecuente(otros_registros.iter().map(|r| r.correo.clone()))
    };

    DespachoContacto { telefono, correo }
}

fn leer_columna_espontanea<C: GenericClient>(
    c: &mut C,
    id_rev: Uuid,
) -> Result<Option<bool>, String> {
    let fila = c
        .query_opt(
            "SELECT correccion_espontanea FROM revisiones WHERE id = $1",
            &[&id_rev],
        )
        .map_err(|e| {
            format!(
                "No se pudo leer correccion_espontanea de la revisión: {}",
                format_pg_error(&e)
            )
        })?;
    Ok(fila.and_then(|f| f.get::<_, Option<bool>>(0)))
}

pub(crate) fn leer_espontanea_json_viejo<C: GenericClient>(
    c: &mut C,
    id_rev: Uuid,
) -> Result<Option<bool>, String> {
    Ok(leer_json_gen::<C, SoloEspontaneaOpcional>(c, &clave_revision(id_rev))?
        .and_then(|v| v.espontanea))
}

/// Regla única de lectura para saber si una corrección es espontánea:
/// 1) columna sincronizada `revisiones.correccion_espontanea` si no es NULL;
/// 2) llave `espontanea` del JSON local viejo `corp02_revision:<id>` si aún existe;
/// 3) `true` (espontánea) en cualquier otro caso.
pub fn leer_espontanea(c: &mut Client, id_rev: Uuid) -> bool {
    match leer_columna_espontanea(c, id_rev) {
        Ok(Some(v)) => return v,
        Ok(None) => {}
        Err(e) => {
            log::warn!("No se pudo leer correccion_espontanea de la revisión {id_rev}: {e}");
        }
    }
    match leer_espontanea_json_viejo(c, id_rev) {
        Ok(Some(v)) => v,
        Ok(None) => true,
        Err(e) => {
            log::warn!("No se pudo leer espontanea vieja de corp02_revision:{id_rev}: {e}");
            true
        }
    }
}

/// Lee en pocas consultas el valor efectivo de `correccion_espontanea` para todas las revisiones.
/// Solo incluye las revisiones con columna no NULL o llave vieja en `corp02_revision:%`;
/// si una revisión no aparece en el mapa, se trata como espontánea (`true`).
pub fn leer_espontanea_por_revision(c: &mut Client) -> HashMap<Uuid, bool> {
    let mut mapa = HashMap::new();

    // 1) Respaldo local viejo (solo entradas que aún traen la llave `espontanea`).
    match leer_todos_por_prefijo::<SoloEspontaneaOpcional>(c, PREFIJO_REVISION) {
        Ok(entradas) => {
            for (clave, dato) in entradas {
                if let Some(valor) = dato.espontanea {
                    if let Some(id_str) = clave.strip_prefix(PREFIJO_REVISION) {
                        if let Ok(id_rev) = Uuid::parse_str(id_str.trim()) {
                            mapa.insert(id_rev, valor);
                        }
                    }
                }
            }
        }
        Err(e) => {
            log::warn!("No se pudo leer espontanea de corp02_revision: {e}");
        }
    }

    // 2) La columna sincronizada siempre prevalece cuando no es NULL.
    match c.query(
        "SELECT id, correccion_espontanea FROM revisiones WHERE correccion_espontanea IS NOT NULL",
        &[],
    ) {
        Ok(filas) => {
            for fila in filas {
                let id_rev: Uuid = fila.get(0);
                if let Some(valor) = fila.get::<_, Option<bool>>(1) {
                    mapa.insert(id_rev, valor);
                }
            }
        }
        Err(e) => {
            log::warn!("No se pudo leer revisiones.correccion_espontanea: {e}");
        }
    }

    mapa
}

/// Devuelve los identificadores de revisiones cuyo `corp02_revision:<id>` aún contiene la llave `espontanea`.
pub(crate) fn revisiones_con_espontanea_local(c: &mut Client) -> Result<Vec<Uuid>, String> {
    let mut ids = Vec::new();
    for (clave, dato) in leer_todos_por_prefijo::<SoloEspontaneaOpcional>(c, PREFIJO_REVISION)? {
        if dato.espontanea.is_some() {
            if let Some(id_str) = clave.strip_prefix(PREFIJO_REVISION) {
                if let Ok(id_rev) = Uuid::parse_str(id_str.trim()) {
                    ids.push(id_rev);
                } else {
                    log::warn!("Clave corp02_revision con UUID inválido: «{clave}»");
                }
            }
        }
    }
    Ok(ids)
}

fn quitar_conflicto_espontanea<C: GenericClient>(
    tx: &mut C,
    id_rev: Uuid,
) -> Result<(), String> {
    let clave_conf = crate::plazos_tramite::clave_conflicto(id_rev);
    let Some(mut lista) =
        leer_json_gen::<C, Vec<crate::plazos_tramite::ConflictoFecha>>(tx, &clave_conf)?
    else {
        return Ok(());
    };
    let antes = lista.len();
    lista.retain(|c| c.campo != COLUMNA_ESPONTANEA);
    if lista.len() == antes {
        return Ok(());
    }
    if lista.is_empty() {
        tx.execute("DELETE FROM sync_estado WHERE clave = $1", &[&clave_conf])
            .map_err(|e| {
                format!(
                    "No se pudo limpiar «{clave_conf}»: {}",
                    format_pg_error(&e)
                )
            })?;
    } else {
        guardar_json_gen(tx, &clave_conf, &lista)?;
    }
    Ok(())
}

fn guardar_revision_en_tx<C: GenericClient>(
    tx: &mut C,
    id_rev: Uuid,
    datos: &Corp02RevisionGuardada,
    analista: Option<Uuid>,
) -> Result<bool, String> {
    let clave = clave_revision(id_rev);
    let viejo_esp = leer_json_gen::<C, SoloEspontaneaOpcional>(tx, &clave)?
        .and_then(|v| v.espontanea);

    let fila_col = tx
        .query_opt(
            "SELECT correccion_espontanea FROM revisiones WHERE id = $1",
            &[&id_rev],
        )
        .map_err(|e| {
            format!(
                "No se pudo leer correccion_espontanea de la revisión: {}",
                format_pg_error(&e)
            )
        })?;

    let mut cambio_escrito = false;
    let conservar_esp = match fila_col {
        Some(fila) => {
            let columna: Option<bool> = fila.get(0);
            let regla = columna.or(viejo_esp).unwrap_or(true);
            let editable = permisos::estado_edicion(tx, id_rev, analista)?.editable;
            if !editable {
                // Sin permiso: no se toca la columna y se conserva un valor viejo local sin pasar.
                viejo_esp
            } else if datos.espontanea != regla {
                let nuevo: Option<bool> = Some(datos.espontanea);
                tx.execute(
                    "UPDATE revisiones SET correccion_espontanea = $2 WHERE id = $1",
                    &[&id_rev, &nuevo],
                )
                .map_err(|e| {
                    format!(
                        "No se pudo actualizar correccion_espontanea de la revisión: {}",
                        format_pg_error(&e)
                    )
                })?;
                // Quita únicamente el conflicto de correccion_espontanea; conserva los de fechas.
                quitar_conflicto_espontanea(tx, id_rev)?;
                cambio_escrito = true;
                None
            } else if columna.is_none() {
                // Columna NULL sin cambio respecto a la regla: conserva `false` viejo local para no perderlo.
                viejo_esp.filter(|v| !*v)
            } else {
                None
            }
        }
        None => viejo_esp,
    };

    let disco = Corp02RevisionDisco {
        centro: datos.centro.clone(),
        trabajadores: datos.trabajadores,
        espontanea: conservar_esp,
        cuotas: datos.cuotas.clone(),
        fecha: datos.fecha,
        multa_imss: datos.multa_imss,
        multa_rcv: datos.multa_rcv,
        observaciones: datos.observaciones.clone(),
    };
    guardar_json_gen(tx, &clave, &disco)?;
    Ok(cambio_escrito)
}

pub fn leer_revision(c: &mut Client, id_rev: Uuid) -> Result<Option<Corp02RevisionGuardada>, String> {
    let Some(disco) = leer_json::<Corp02RevisionDisco>(c, &clave_revision(id_rev))? else {
        return Ok(None);
    };
    let columna = leer_columna_espontanea(c, id_rev)?;
    let espontanea = columna.or(disco.espontanea).unwrap_or(true);
    Ok(Some(Corp02RevisionGuardada {
        centro: disco.centro,
        trabajadores: disco.trabajadores,
        espontanea,
        cuotas: disco.cuotas,
        fecha: disco.fecha,
        multa_imss: disco.multa_imss,
        multa_rcv: disco.multa_rcv,
        observaciones: disco.observaciones,
    }))
}

/// Guarda `corp02_revision:<id_rev>` sin la llave `espontanea` y, en la misma transacción,
/// actualiza `revisiones.correccion_espontanea` solo si cambió respecto a la regla de lectura
/// y el analista puede editar la revisión. Si no se puede editar, guarda el resto sin error,
/// no cambia lo compartido y conserva cualquier valor local viejo sin pasar.
/// Devuelve `true` si se escribió un cambio en `revisiones.correccion_espontanea`.
pub fn guardar_revision(
    c: &mut Client,
    id_rev: Uuid,
    datos: &Corp02RevisionGuardada,
) -> Result<bool, String> {
    guardar_revision_para_analista(c, id_rev, datos, id_analista_actual())
}

pub(crate) fn guardar_revision_para_analista(
    c: &mut Client,
    id_rev: Uuid,
    datos: &Corp02RevisionGuardada,
    analista: Option<Uuid>,
) -> Result<bool, String> {
    let mut tx = c
        .transaction()
        .map_err(|e| format!("No se pudo iniciar la transacción CORP-02: {}", format_pg_error(&e)))?;
    let cambio = guardar_revision_en_tx(&mut tx, id_rev, datos, analista)?;
    tx.commit()
        .map_err(|e| format!("No se pudo confirmar el guardado CORP-02: {}", format_pg_error(&e)))?;
    Ok(cambio)
}

pub fn leer_corp01_registro(
    c: &mut Client,
    id_rp: Uuid,
) -> Result<Option<Corp01RegistroGuardado>, String> {
    leer_json(c, &clave_corp01_registro(id_rp))
}

pub fn guardar_corp01_registro(
    c: &mut Client,
    id_rp: Uuid,
    datos: &Corp01RegistroGuardado,
) -> Result<(), String> {
    guardar_json(c, &clave_corp01_registro(id_rp), datos)
}

pub fn leer_corp01_revision(
    c: &mut Client,
    id_rev: Uuid,
) -> Result<Option<Corp01RevisionGuardada>, String> {
    leer_json(c, &clave_corp01_revision(id_rev))
}

pub fn guardar_corp01_revision(
    c: &mut Client,
    id_rev: Uuid,
    datos: &Corp01RevisionGuardada,
) -> Result<(), String> {
    guardar_json(c, &clave_corp01_revision(id_rev), datos)
}

/// Actualiza los campos compartidos de `corp02_registro:<id_rp>` sin perder datos previos.
pub fn guardar_registro_compartido_corp01(
    c: &mut Client,
    id_rp: Uuid,
    fiscal: &Domicilio,
    telefono: &str,
    correo: &str,
    lugar: &str,
) -> Result<(), String> {
    let mut actual = leer_registro(c, id_rp)?.unwrap_or_default();
    actual.fiscal = fiscal.clone();
    actual.telefono = telefono.trim().to_string();
    actual.correo = correo.trim().to_string();
    actual.lugar = lugar.trim().to_string();
    guardar_registro(c, id_rp, &actual)
}

/// Actualiza solo `centro` en `corp02_revision:<id_rev>` (conservando cuotas, trabajadores y fecha)
/// y aplica la misma regla que [`guardar_revision`] para `revisiones.correccion_espontanea`,
/// todo en la misma transacción. Devuelve `true` si cambió `correccion_espontanea` en la base.
pub fn guardar_revision_compartida_corp01(
    c: &mut Client,
    id_rev: Uuid,
    centro: &Domicilio,
    espontanea: bool,
) -> Result<bool, String> {
    guardar_revision_compartida_corp01_impl(c, id_rev, centro, espontanea, id_analista_actual())
}

fn guardar_revision_compartida_corp01_impl(
    c: &mut Client,
    id_rev: Uuid,
    centro: &Domicilio,
    espontanea: bool,
    analista: Option<Uuid>,
) -> Result<bool, String> {
    let mut tx = c
        .transaction()
        .map_err(|e| format!("No se pudo iniciar la transacción CORP-01: {}", format_pg_error(&e)))?;
    let clave = clave_revision(id_rev);
    let actual = leer_json_gen::<_, Corp02RevisionDisco>(&mut tx, &clave)?.unwrap_or_default();
    let datos = Corp02RevisionGuardada {
        centro: centro.clone(),
        trabajadores: actual.trabajadores,
        espontanea,
        cuotas: actual.cuotas,
        fecha: actual.fecha,
        multa_imss: actual.multa_imss,
        multa_rcv: actual.multa_rcv,
        observaciones: actual.observaciones,
    };
    let cambio = guardar_revision_en_tx(&mut tx, id_rev, &datos, analista)?;
    tx.commit()
        .map_err(|e| format!("No se pudo confirmar el guardado CORP-01: {}", format_pg_error(&e)))?;
    Ok(cambio)
}

pub fn leer_papel_sdi(c: &mut Client, id_rev: Uuid) -> Result<Option<PapelSdiGuardado>, String> {
    leer_json(c, &clave_papel_sdi(id_rev))
}

pub fn guardar_papel_sdi(
    c: &mut Client,
    id_rev: Uuid,
    datos: &PapelSdiGuardado,
) -> Result<(), String> {
    guardar_json(c, &clave_papel_sdi(id_rev), datos)
}

pub fn leer_movimientos(
    c: &mut Client,
    id_rev: Uuid,
) -> Result<Option<MovimientosGuardados>, String> {
    leer_json(c, &clave_movimientos_salario(id_rev))
}

pub fn guardar_movimientos(
    c: &mut Client,
    id_rev: Uuid,
    datos: &MovimientosGuardados,
) -> Result<(), String> {
    guardar_json(c, &clave_movimientos_salario(id_rev), datos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cuotas_diferencias::Rama;
    use crate::db::local::pruebas;
    use std::str::FromStr;

    #[test]
    fn guarda_y_lee_sin_encolar_en_sync_salida() {
        let mut c = pruebas::conectar();
        let id_rp = Uuid::now_v7();
        let id_rev = Uuid::now_v7();

        let antes: i64 = c
            .query_one("SELECT COUNT(*) FROM sync_salida", &[])
            .unwrap()
            .get(0);

        let reg = Corp02RegistroGuardado {
            fiscal: Domicilio {
                calle: "CALLE PRUEBA".into(),
                num_ext: "126".into(),
                colonia: "CENTRO".into(),
                municipio: "SALTILLO".into(),
                entidad: "COAHUILA".into(),
                cp: "25000".into(),
                ..Default::default()
            },
            telefono: "8440000000".into(),
            correo: "correo@ejemplo.com".into(),
            lugar: "SALTILLO, COAHUILA".into(),
        };
        guardar_registro(&mut c, id_rp, &reg).unwrap();
        assert_eq!(leer_registro(&mut c, id_rp).unwrap(), Some(reg));

        let rev = Corp02RevisionGuardada {
            centro: Domicilio {
                calle: "AV. OBRA".into(),
                num_ext: "10".into(),
                colonia: "INDUSTRIAL".into(),
                municipio: "RAMOS ARIZPE".into(),
                entidad: "COAHUILA".into(),
                cp: "25900".into(),
                ..Default::default()
            },
            trabajadores: 3,
            espontanea: true,
            cuotas: vec![CuotaMes {
                anio: 2025,
                mes: 6,
                fecha_proceso: NaiveDate::from_ymd_opt(2026, 12, 1),
                rfc: "ABC010101AB1".into(),
                registro: "A0000000101".into(),
                archivo: "jun.pdf".into(),
                imss: Rama {
                    cuotas: Decimal::from_str("100.50").unwrap(),
                    actualizacion: Decimal::ZERO,
                    recargos: Decimal::ZERO,
                },
                ..Default::default()
            }],
            fecha: NaiveDate::from_ymd_opt(2026, 12, 7),
            multa_imss: Decimal::from_str("1250.50").unwrap(),
            multa_rcv: Decimal::from_str("340.25").unwrap(),
            observaciones: "Pago complementario con multa".into(),
        };
        guardar_revision(&mut c, id_rev, &rev).unwrap();
        assert_eq!(leer_revision(&mut c, id_rev).unwrap(), Some(rev));

        let sdi = PapelSdiGuardado {
            sdi_input: "350.00".into(),
            factor_input: "1.04931507".into(),
            sdi_por_persona: BTreeMap::from([("01234567890".into(), "365.50".into())]),
        };
        guardar_papel_sdi(&mut c, id_rev, &sdi).unwrap();
        assert_eq!(leer_papel_sdi(&mut c, id_rev).unwrap(), Some(sdi));

        let mut movs = MovimientosGuardados {
            guia: "03405".into(),
            ajustar: false,
            ..Default::default()
        };
        movs.nombres.insert(
            "01234567890".into(),
            NombrePartido {
                paterno: "PEREZ".into(),
                materno: "GOMEZ".into(),
                nombres: "LUIS".into(),
            },
        );
        movs.cambios.insert("01234567890|DESC|2025-11-14".into(), false);
        guardar_movimientos(&mut c, id_rev, &movs).unwrap();
        assert_eq!(leer_movimientos(&mut c, id_rev).unwrap(), Some(movs));

        let despues: i64 = c
            .query_one("SELECT COUNT(*) FROM sync_salida", &[])
            .unwrap()
            .get(0);
        assert_eq!(antes, despues, "sync_estado no debe encolar nada en sync_salida");
    }

    #[test]
    fn papel_sdi_anterior_sin_sdi_por_persona_se_sigue_leyendo() {
        let mut c = pruebas::conectar();
        let id_rev = Uuid::now_v7();
        let clave = clave_papel_sdi(id_rev);
        let json_anterior = r#"{"sdi_input":"350.00","factor_input":"1.04931507"}"#;
        c.execute(
            "INSERT INTO sync_estado (clave, valor) VALUES ($1, $2)",
            &[&clave, &json_anterior],
        )
        .unwrap();

        let leido = leer_papel_sdi(&mut c, id_rev).unwrap().unwrap();
        assert_eq!(leido.sdi_input, "350.00");
        assert_eq!(leido.factor_input, "1.04931507");
        assert!(leido.sdi_por_persona.is_empty());
    }

    #[test]
    fn movimientos_guardados_ajustar_por_defecto_es_true() {
        let g: MovimientosGuardados = serde_json::from_str(r#"{"guia":"03405"}"#).unwrap();
        assert!(g.ajustar);
        assert!(g.nombres.is_empty());
        assert!(g.cambios.is_empty());
    }

    #[test]
    fn resolver_contacto_respeta_prioridad_y_mas_usado() {
        let reg_propio = Corp02RegistroGuardado {
            telefono: "8441111111".into(),
            correo: "".into(),
            ..Default::default()
        };
        let despacho = DespachoContacto {
            telefono: "8442222222".into(),
            correo: "despacho@ejemplo.com".into(),
        };
        let otros = vec![
            Corp02RegistroGuardado {
                telefono: "8443333333".into(),
                correo: "uno@ejemplo.com".into(),
                ..Default::default()
            },
            Corp02RegistroGuardado {
                telefono: "8444444444".into(),
                correo: "dos@ejemplo.com".into(),
                ..Default::default()
            },
            Corp02RegistroGuardado {
                telefono: "8444444444".into(),
                correo: "dos@ejemplo.com".into(),
                ..Default::default()
            },
        ];

        // Propio gana sobre despacho; vacío cae al despacho.
        let r1 = resolver_contacto(Some(&reg_propio), Some(&despacho), &otros);
        assert_eq!(r1.telefono, "8441111111");
        assert_eq!(r1.correo, "despacho@ejemplo.com");

        // Sin propio ni despacho, usa el más frecuente en otros registros.
        let r2 = resolver_contacto(None, None, &otros);
        assert_eq!(r2.telefono, "8444444444");
        assert_eq!(r2.correo, "dos@ejemplo.com");

        // Con despacho parcial, el vacío cae al más frecuente de otros registros.
        let desp_parcial = DespachoContacto {
            telefono: "8442222222".into(),
            correo: "  ".into(),
        };
        let r3 = resolver_contacto(None, Some(&desp_parcial), &otros);
        assert_eq!(r3.telefono, "8442222222");
        assert_eq!(r3.correo, "dos@ejemplo.com");
    }

    #[test]
    fn aplicar_contacto_despacho_limpia_los_demas_registros() {
        let mut c = pruebas::conectar();
        let (rp1, rp2) = (Uuid::now_v7(), Uuid::now_v7());
        let reg1 = Corp02RegistroGuardado {
            telefono: "8441111111".into(),
            correo: "a@ejemplo.com".into(),
            lugar: "SALTILLO".into(),
            ..Default::default()
        };
        let reg2 = Corp02RegistroGuardado {
            telefono: "8442222222".into(),
            correo: "b@ejemplo.com".into(),
            lugar: "MONTERREY".into(),
            ..Default::default()
        };
        guardar_registro(&mut c, rp1, &reg1).unwrap();
        guardar_registro(&mut c, rp2, &reg2).unwrap();

        let nuevo = DespachoContacto {
            telefono: "8449999999".into(),
            correo: "nuevo@ejemplo.com".into(),
        };
        let limpiados = aplicar_contacto_despacho_en_todos(&mut c, &nuevo).unwrap();
        assert_eq!(limpiados, 2);
        assert_eq!(leer_despacho_contacto(&mut c).unwrap(), Some(nuevo.clone()));

        let r1_post = leer_registro(&mut c, rp1).unwrap().unwrap();
        assert_eq!(r1_post.telefono, "");
        assert_eq!(r1_post.correo, "");
        assert_eq!(r1_post.lugar, "SALTILLO");

        let r2_post = leer_registro(&mut c, rp2).unwrap().unwrap();
        assert_eq!(r2_post.telefono, "");
        assert_eq!(r2_post.correo, "");
        assert_eq!(r2_post.lugar, "MONTERREY");
    }

    #[test]
    fn guardar_corp01_conserva_cuotas_trabajadores_y_fecha_de_corp02() {
        let mut c = pruebas::conectar();
        let cliente: Uuid = c
            .query_one(
                "INSERT INTO clientes (nombre) VALUES ('Constructora Demo CORP SA de CV') RETURNING id",
                &[],
            )
            .unwrap()
            .get(0);
        let id_rp: Uuid = c
            .query_one(
                "INSERT INTO registros_patronales (id_cliente, registro) VALUES ($1, 'Y9900003304') RETURNING id",
                &[&cliente],
            )
            .unwrap()
            .get(0);
        let id_rev: Uuid = c
            .query_one(
                "INSERT INTO revisiones (id_registro_patronal, nombre, folio) \
                 VALUES ($1, 'REV CORP01 DEMO', '0000/CRP/2026/0001S') RETURNING id",
                &[&id_rp],
            )
            .unwrap()
            .get(0);

        let cuota = CuotaMes {
            anio: 2025,
            mes: 4,
            fecha_proceso: NaiveDate::from_ymd_opt(2026, 12, 1),
            rfc: "ABC010101AB1".into(),
            registro: "A0000000101".into(),
            archivo: "abr.pdf".into(),
            imss: Rama {
                cuotas: Decimal::from_str("250.75").unwrap(),
                actualizacion: Decimal::from_str("10.00").unwrap(),
                recargos: Decimal::from_str("15.25").unwrap(),
            },
            ..Default::default()
        };
        let rev_corp02 = Corp02RevisionGuardada {
            centro: Domicilio {
                calle: "CALLE ANTERIOR".into(),
                colonia: "CENTRO".into(),
                ..Default::default()
            },
            trabajadores: 9,
            espontanea: true,
            cuotas: vec![cuota.clone()],
            fecha: NaiveDate::from_ymd_opt(2026, 12, 3),
            multa_imss: Decimal::from_str("500.00").unwrap(),
            multa_rcv: Decimal::from_str("120.75").unwrap(),
            observaciones: "Nota de CORP-02".into(),
        };
        assert!(!guardar_revision(&mut c, id_rev, &rev_corp02).unwrap());

        let nuevo_centro = Domicilio {
            calle: "CALLE NUEVA OBRA".into(),
            num_ext: "55".into(),
            colonia: "INDUSTRIAL".into(),
            municipio: "SALTILLO".into(),
            entidad: "COAHUILA".into(),
            cp: "25200".into(),
            ..Default::default()
        };
        assert!(guardar_revision_compartida_corp01(&mut c, id_rev, &nuevo_centro, false).unwrap());

        let col: Option<bool> = c
            .query_one("SELECT correccion_espontanea FROM revisiones WHERE id = $1", &[&id_rev])
            .unwrap()
            .get(0);
        assert_eq!(col, Some(false));

        let json_raw: String = c
            .query_one("SELECT valor FROM sync_estado WHERE clave = $1", &[&clave_revision(id_rev)])
            .unwrap()
            .get(0);
        assert!(!json_raw.contains("espontanea"), "el JSON nuevo no debe llevar la llave espontanea: {json_raw}");

        let rev_post = leer_revision(&mut c, id_rev).unwrap().unwrap();
        assert_eq!(rev_post.centro, nuevo_centro);
        assert!(!rev_post.espontanea);
        assert_eq!(rev_post.cuotas, vec![cuota]);
        assert_eq!(rev_post.trabajadores, 9);
        assert_eq!(rev_post.fecha, NaiveDate::from_ymd_opt(2026, 12, 3));
        assert_eq!(rev_post.multa_imss, Decimal::from_str("500.00").unwrap());
        assert_eq!(rev_post.multa_rcv, Decimal::from_str("120.75").unwrap());
        assert_eq!(rev_post.observaciones, "Nota de CORP-02");

        let reg_c01 = Corp01RegistroGuardado {
            subdelegacion_fiscal: "MONTERREY".into(),
            actividad: "EDIFICACIÓN".into(),
            clase: "V".into(),
            fraccion: "412".into(),
            prima: "7.58875".into(),
        };
        guardar_corp01_registro(&mut c, id_rp, &reg_c01).unwrap();
        assert_eq!(leer_corp01_registro(&mut c, id_rp).unwrap(), Some(reg_c01));

        let rev_c01 = Corp01RevisionGuardada {
            folio: "0501/CCE/2026/0099".into(),
            trabajadores: 5,
            fecha: NaiveDate::from_ymd_opt(2026, 12, 20),
            fecha_oficio: NaiveDate::from_ymd_opt(2026, 12, 10),
            sin_fiscalizacion: true,
        };
        guardar_corp01_revision(&mut c, id_rev, &rev_c01).unwrap();
        assert_eq!(leer_corp01_revision(&mut c, id_rev).unwrap(), Some(rev_c01));

        // JSON viejo sin sin_fiscalizacion debe deserializarse con false.
        let viejo_json = r#"{"folio":"0501/CCE/2025/0010","trabajadores":3,"fecha":null,"fecha_oficio":null}"#;
        let rev_vieja: Corp01RevisionGuardada = serde_json::from_str(viejo_json).unwrap();
        assert_eq!(rev_vieja.folio, "0501/CCE/2025/0010");
        assert!(!rev_vieja.sin_fiscalizacion);

        guardar_registro_compartido_corp01(
            &mut c,
            id_rp,
            &nuevo_centro,
            "8440001122",
            "contacto@ejemplo.com",
            "SALTILLO, COAHUILA",
        )
        .unwrap();
        let reg_post = leer_registro(&mut c, id_rp).unwrap().unwrap();
        assert_eq!(reg_post.fiscal, nuevo_centro);
        assert_eq!(reg_post.telefono, "8440001122");
        assert_eq!(reg_post.correo, "contacto@ejemplo.com");
        assert_eq!(reg_post.lugar, "SALTILLO, COAHUILA");
    }

    #[test]
    fn regla_espontanea_guardado_sync_salida_conflictos_y_revision_ajena() {
        use crate::plazos_tramite::{clave_conflicto, ConflictoFecha, ValorConflicto};

        let mut c = pruebas::conectar();
        let analista_a: Uuid = c
            .query_one("INSERT INTO analistas (nombre) VALUES ('Analista Prueba Uno') RETURNING id", &[])
            .unwrap()
            .get(0);
        let analista_b: Uuid = c
            .query_one("INSERT INTO analistas (nombre) VALUES ('Analista Prueba Dos') RETURNING id", &[])
            .unwrap()
            .get(0);
        permisos::registrar_analista_en_base(&mut *c, Some(analista_a)).unwrap();

        let cliente: Uuid = c
            .query_one("INSERT INTO clientes (nombre) VALUES ('Obras Demo Norte SA de CV') RETURNING id", &[])
            .unwrap()
            .get(0);
        let rp: Uuid = c
            .query_one(
                "INSERT INTO registros_patronales (id_cliente, registro) VALUES ($1, 'Y9900004405') RETURNING id",
                &[&cliente],
            )
            .unwrap()
            .get(0);
        let rev_a: Uuid = c
            .query_one(
                "INSERT INTO revisiones (id_registro_patronal, nombre, folio, id_analista_responsable, correccion_espontanea) \
                 VALUES ($1, 'REV PROPIA', '0000/PRB/2026/0001S', $2, 0) RETURNING id",
                &[&rp, &analista_a],
            )
            .unwrap()
            .get(0);
        let rev_b: Uuid = c
            .query_one(
                "INSERT INTO revisiones (id_registro_patronal, nombre, folio, id_analista_responsable, correccion_espontanea) \
                 VALUES ($1, 'REV AJENA', '0000/PRB/2026/0002S', $2, NULL) RETURNING id",
                &[&rp, &analista_b],
            )
            .unwrap()
            .get(0);
        let rev_null: Uuid = c
            .query_one(
                "INSERT INTO revisiones (id_registro_patronal, nombre, folio, id_analista_responsable) \
                 VALUES ($1, 'REV NULL', '0000/PRB/2026/0003S', $2) RETURNING id",
                &[&rp, &analista_a],
            )
            .unwrap()
            .get(0);

        // Segunda computadora: columna false sin JSON -> leer_espontanea y mapa dan false; leer_revision es None.
        assert_eq!(leer_revision(&mut c, rev_a).unwrap(), None);
        assert!(!leer_espontanea(&mut c, rev_a));
        assert_eq!(leer_espontanea_por_revision(&mut c).get(&rev_a), Some(&false));
        assert!(leer_espontanea(&mut c, rev_null));

        // Guardar sin cambiar no escribe la columna ni encola nada en sync_salida.
        let antes: i64 = c.query_one("SELECT COUNT(*) FROM sync_salida", &[]).unwrap().get(0);
        let datos_sin_cambio = Corp02RevisionGuardada {
            espontanea: false,
            trabajadores: 4,
            ..Default::default()
        };
        assert!(!guardar_revision_para_analista(&mut c, rev_a, &datos_sin_cambio, Some(analista_a)).unwrap());
        let despues: i64 = c.query_one("SELECT COUNT(*) FROM sync_salida", &[]).unwrap().get(0);
        assert_eq!(antes, despues);

        let raw_a: String = c
            .query_one("SELECT valor FROM sync_estado WHERE clave = $1", &[&clave_revision(rev_a)])
            .unwrap()
            .get(0);
        assert!(!raw_a.contains("espontanea"));

        // Conflictos previos: uno de fecha y uno de correccion_espontanea.
        let fecha_conf = NaiveDate::from_ymd_opt(2026, 6, 10).unwrap();
        let conf_inicial = vec![
            ConflictoFecha {
                campo: "fecha_entrega_complementaria".to_string(),
                valor_local: ValorConflicto::Fecha(fecha_conf),
            },
            ConflictoFecha {
                campo: COLUMNA_ESPONTANEA.to_string(),
                valor_local: ValorConflicto::Bool(true),
            },
        ];
        guardar_json(&mut c, &clave_conflicto(rev_a), &conf_inicial).unwrap();

        // Guardar cambiando sí escribe la columna, quita solo el conflicto de correccion_espontanea
        // y conserva el de fecha.
        let datos_cambio = Corp02RevisionGuardada {
            espontanea: true,
            trabajadores: 4,
            ..Default::default()
        };
        assert!(guardar_revision_para_analista(&mut c, rev_a, &datos_cambio, Some(analista_a)).unwrap());
        let col_a: Option<bool> = c
            .query_one("SELECT correccion_espontanea FROM revisiones WHERE id = $1", &[&rev_a])
            .unwrap()
            .get(0);
        assert_eq!(col_a, Some(true));
        let desp_cambio: i64 = c.query_one("SELECT COUNT(*) FROM sync_salida", &[]).unwrap().get(0);
        assert!(desp_cambio > antes);

        let conf_restantes =
            leer_json::<Vec<ConflictoFecha>>(&mut c, &clave_conflicto(rev_a)).unwrap().unwrap();
        assert_eq!(
            conf_restantes,
            vec![ConflictoFecha {
                campo: "fecha_entrega_complementaria".to_string(),
                valor_local: ValorConflicto::Fecha(fecha_conf),
            }]
        );

        // Revisión ajena con JSON viejo `espontanea: false` y columna NULL: guarda el resto sin error,
        // no toca la columna y conserva el valor local viejo.
        let clave_b = clave_revision(rev_b);
        c.execute(
            "INSERT INTO sync_estado (clave, valor) VALUES ($1, $2)",
            &[&clave_b, &r#"{"centro":{"calle":"VIEJA","num_ext":"","num_int":"","colonia":"","municipio":"","localidad":"","entidad":"","cp":""},"trabajadores":2,"espontanea":false,"cuotas":[],"fecha":null}"#],
        )
        .unwrap();
        let datos_b = Corp02RevisionGuardada {
            centro: Domicilio {
                calle: "NUEVA".into(),
                ..Default::default()
            },
            trabajadores: 6,
            espontanea: true,
            cuotas: Vec::new(),
            fecha: NaiveDate::from_ymd_opt(2026, 12, 9),
            ..Default::default()
        };
        assert!(!guardar_revision_para_analista(&mut c, rev_b, &datos_b, Some(analista_a)).unwrap());
        let col_b: Option<bool> = c
            .query_one("SELECT correccion_espontanea FROM revisiones WHERE id = $1", &[&rev_b])
            .unwrap()
            .get(0);
        assert_eq!(col_b, None);
        let raw_b: String = c
            .query_one("SELECT valor FROM sync_estado WHERE clave = $1", &[&clave_b])
            .unwrap()
            .get(0);
        assert!(raw_b.contains(r#""espontanea":false"#), "debe conservar el valor viejo: {raw_b}");
        let leida_b = leer_revision(&mut c, rev_b).unwrap().unwrap();
        assert_eq!(leida_b.centro.calle, "NUEVA");
        assert_eq!(leida_b.trabajadores, 6);
        assert!(!leida_b.espontanea);
        assert_eq!(leida_b.fecha, NaiveDate::from_ymd_opt(2026, 12, 9));

        // Columna NULL + JSON viejo `false` en revisión editable al guardar sin cambiar (`false`):
        // no escribe columna y conserva `false` en JSON para no perderlo.
        let clave_n = clave_revision(rev_null);
        c.execute(
            "INSERT INTO sync_estado (clave, valor) VALUES ($1, $2)",
            &[&clave_n, &r#"{"centro":{"calle":"","num_ext":"","num_int":"","colonia":"","municipio":"","localidad":"","entidad":"","cp":""},"trabajadores":1,"espontanea":false,"cuotas":[],"fecha":null}"#],
        )
        .unwrap();
        let antes_n: i64 = c.query_one("SELECT COUNT(*) FROM sync_salida", &[]).unwrap().get(0);
        assert!(!guardar_revision_para_analista(
            &mut c,
            rev_null,
            &Corp02RevisionGuardada { espontanea: false, trabajadores: 1, ..Default::default() },
            Some(analista_a),
        )
        .unwrap());
        let desp_n: i64 = c.query_one("SELECT COUNT(*) FROM sync_salida", &[]).unwrap().get(0);
        assert_eq!(antes_n, desp_n);
        assert!(!leer_espontanea(&mut c, rev_null));
    }

    #[test]
    fn corp02_revision_anterior_sin_multa_ni_observaciones_se_sigue_leyendo() {
        let mut c = pruebas::conectar();
        let id_rev = Uuid::now_v7();
        let clave = clave_revision(id_rev);
        let json_anterior = r#"{"centro":{"calle":"CALLE VIEJA","num_ext":"10","num_int":"","colonia":"CENTRO","municipio":"SALTILLO","localidad":"","entidad":"COAHUILA","cp":"25000"},"trabajadores":3,"espontanea":false,"cuotas":[],"fecha":"2026-12-01"}"#;

        let directo: Corp02RevisionGuardada = serde_json::from_str(json_anterior).unwrap();
        assert_eq!(directo.trabajadores, 3);
        assert!(!directo.espontanea);
        assert_eq!(directo.multa_imss, Decimal::ZERO);
        assert_eq!(directo.multa_rcv, Decimal::ZERO);
        assert_eq!(directo.observaciones, "");

        c.execute(
            "INSERT INTO sync_estado (clave, valor) VALUES ($1, $2)",
            &[&clave, &json_anterior],
        )
        .unwrap();

        let leido = leer_revision(&mut c, id_rev).unwrap().unwrap();
        assert_eq!(leido.centro.calle, "CALLE VIEJA");
        assert_eq!(leido.trabajadores, 3);
        assert!(!leido.espontanea);
        assert_eq!(leido.fecha, NaiveDate::from_ymd_opt(2026, 12, 1));
        assert_eq!(leido.multa_imss, Decimal::ZERO);
        assert_eq!(leido.multa_rcv, Decimal::ZERO);
        assert_eq!(leido.observaciones, "");
    }
}
