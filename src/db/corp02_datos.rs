//! Persistencia local (cifrada y sin sincronización) de los datos de CORP-02 y del papel de trabajo.
//!
//! Usa la tabla `sync_estado` (clave, valor) exclusiva de SQLite local, sin modificar el esquema
//! ni encolar cambios en `sync_salida`.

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

/// Parámetros recordados del papel de trabajo (`papel_sdi:<id_revision>`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PapelSdiGuardado {
    pub sdi_input: String,
    pub factor_input: String,
}

fn clave_registro(id_rp: Uuid) -> String {
    format!("corp02_registro:{id_rp}")
}

fn clave_revision(id_rev: Uuid) -> String {
    format!("corp02_revision:{id_rev}")
}

fn clave_papel_sdi(id_rev: Uuid) -> String {
    format!("papel_sdi:{id_rev}")
}

fn leer_json<T: DeserializeOwned>(c: &mut Client, clave: &str) -> Result<Option<T>, String> {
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

fn guardar_json<T: Serialize>(c: &mut Client, clave: &str, valor: &T) -> Result<(), String> {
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
        };
        guardar_papel_sdi(&mut c, id_rev, &sdi).unwrap();
        assert_eq!(leer_papel_sdi(&mut c, id_rev).unwrap(), Some(sdi));

        let despues: i64 = c
            .query_one("SELECT COUNT(*) FROM sync_salida", &[])
            .unwrap()
            .get(0);
        assert_eq!(antes, despues, "sync_estado no debe encolar nada en sync_salida");
    }
}
