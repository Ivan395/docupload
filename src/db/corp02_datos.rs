//! Persistencia local (cifrada y sin sincronización) de los datos de CORP-02 y del papel de trabajo.
//!
//! Usa la tabla `sync_estado` (clave, valor) exclusiva de SQLite local, sin modificar el esquema
//! ni encolar cambios en `sync_salida`.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use uuid::Uuid;

use crate::corp02::Domicilio;
use crate::cuotas_diferencias::CuotaMes;
use crate::db::local::Client;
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
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Corp02RevisionGuardada {
    pub centro: Domicilio,
    /// Solo si la analista lo cambió; en 0 se vuelve a contar al abrir.
    pub trabajadores: u32,
    pub espontanea: bool,
    pub cuotas: Vec<CuotaMes>,
    /// Solo si la analista puso otra que la del día.
    pub fecha: Option<NaiveDate>,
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

fn clave_registro(id_rp: Uuid) -> String {
    format!("{PREFIJO_REGISTRO}{id_rp}")
}

fn clave_revision(id_rev: Uuid) -> String {
    format!("corp02_revision:{id_rev}")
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

pub fn leer_json<T: DeserializeOwned>(c: &mut Client, clave: &str) -> Result<Option<T>, String> {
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

pub fn guardar_json<T: Serialize>(c: &mut Client, clave: &str, valor: &T) -> Result<(), String> {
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

pub fn leer_revision(c: &mut Client, id_rev: Uuid) -> Result<Option<Corp02RevisionGuardada>, String> {
    leer_json(c, &clave_revision(id_rev))
}

pub fn guardar_revision(
    c: &mut Client,
    id_rev: Uuid,
    datos: &Corp02RevisionGuardada,
) -> Result<(), String> {
    guardar_json(c, &clave_revision(id_rev), datos)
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

/// Actualiza solo `centro` y `espontanea` en `corp02_revision:<id_rev>`, conservando
/// cuotas, trabajadores y fecha de la CORP-02.
pub fn guardar_revision_compartida_corp01(
    c: &mut Client,
    id_rev: Uuid,
    centro: &Domicilio,
    espontanea: bool,
) -> Result<(), String> {
    let mut actual = leer_revision(c, id_rev)?.unwrap_or_default();
    actual.centro = centro.clone();
    actual.espontanea = espontanea;
    guardar_revision(c, id_rev, &actual)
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
    use rust_decimal::Decimal;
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
        let id_rp = Uuid::now_v7();
        let id_rev = Uuid::now_v7();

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
        };
        guardar_revision(&mut c, id_rev, &rev_corp02).unwrap();

        let nuevo_centro = Domicilio {
            calle: "CALLE NUEVA OBRA".into(),
            num_ext: "55".into(),
            colonia: "INDUSTRIAL".into(),
            municipio: "SALTILLO".into(),
            entidad: "COAHUILA".into(),
            cp: "25200".into(),
            ..Default::default()
        };
        guardar_revision_compartida_corp01(&mut c, id_rev, &nuevo_centro, false).unwrap();

        let rev_post = leer_revision(&mut c, id_rev).unwrap().unwrap();
        assert_eq!(rev_post.centro, nuevo_centro);
        assert!(!rev_post.espontanea);
        assert_eq!(rev_post.cuotas, vec![cuota]);
        assert_eq!(rev_post.trabajadores, 9);
        assert_eq!(rev_post.fecha, NaiveDate::from_ymd_opt(2026, 12, 3));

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
        };
        guardar_corp01_revision(&mut c, id_rev, &rev_c01).unwrap();
        assert_eq!(leer_corp01_revision(&mut c, id_rev).unwrap(), Some(rev_c01));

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
}
