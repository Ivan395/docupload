//! Permisos de edición por revisión (9.3).
//!
//! Una revisión tiene un dueño (`revisiones.id_analista_responsable`). Otro analista solo puede
//! editarla con un permiso APROBADO y vigente, que el dueño concede desde la app:
//!
//! - `TEMPORAL`: el dueño la comparte por un rato (1 a 720 horas); al vencer vuelve a ser de solo lectura.
//! - `TRANSFERENCIA_PERMANENTE`: la revisión pasa a ser del solicitante.
//!
//! La regla de edición está en la vista `revisiones_bloqueadas` (migración 0004) y los disparadores
//! la aplican en la base local: escribir en una revisión ajena sin permiso aborta con `SOLO_LECTURA:`.
//! El analista en sesión se espeja en `sync_estado` (`registrar_analista_en_base`) para que esa
//! regla lo conozca. Las solicitudes y aprobaciones se envían al servidor con `avisar_servidor`.

use std::thread;

use uuid::Uuid;

use crate::db::local::{Client, GenericClient};
use crate::db::schema::format_pg_error;

/// Permiso temporal: el solicitante edita la revisión hasta `expira_at`.
pub const TIPO_TEMPORAL: &str = "TEMPORAL";
/// Transferencia permanente: la revisión pasa a ser del solicitante al aprobarla.
pub const TIPO_TRANSFERENCIA: &str = "TRANSFERENCIA_PERMANENTE";

/// Horas mínima y máxima de vigencia de un permiso temporal.
const HORAS_MIN: i32 = 1;
const HORAS_MAX: i32 = 720;

/// Estado de edición de una revisión para un analista.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EstadoEdicion {
    /// Si el analista puede escribir en la revisión.
    pub editable: bool,
    /// Dueño actual de la revisión.
    pub id_dueno: Option<Uuid>,
    /// Nombre del dueño.
    pub dueno: Option<String>,
    /// Vencimiento del permiso TEMPORAL que la hace editable.
    pub vence: Option<String>,
    /// El analista ya tiene una solicitud PENDIENTE para esta revisión.
    pub solicitud_pendiente: bool,
    /// El analista en sesión es el dueño de la revisión.
    pub soy_dueno: bool,
    /// La revisión existe pero no tiene dueño (datos anteriores).
    pub sin_dueno: bool,
}

/// Permiso con datos legibles para mostrarlo en pantalla.
#[derive(Debug, Clone, PartialEq)]
pub struct PermisoInfo {
    pub id: Uuid,
    pub id_revision: Uuid,
    pub revision: String,
    pub registro_patronal: String,
    pub cliente: String,
    pub dueno: String,
    pub solicitante: String,
    pub tipo: String,
    /// Estado efectivo: un APROBADO TEMPORAL con `expira_at` pasado se muestra como "EXPIRADO".
    pub estado: String,
    pub vigencia_horas: Option<i32>,
    pub expira_at: Option<String>,
    pub motivo: Option<String>,
    pub creado: String,
    /// Si el analista consultado es el dueño de la revisión.
    pub soy_dueno: bool,
}

/// Estado de edición de `id_revision` para `analista` (None: sin analista en sesión, todo es editable).
pub fn estado_edicion<C: GenericClient>(
    c: &mut C,
    id_revision: Uuid,
    analista: Option<Uuid>,
) -> Result<EstadoEdicion, String> {
    let fila = c
        .query_opt(
            "SELECT r.id_analista_responsable, a.nombre FROM revisiones r \
             LEFT JOIN analistas a ON a.id = r.id_analista_responsable WHERE r.id = $1",
            &[&id_revision],
        )
        .map_err(|e| format!("estado_edicion: {}", format_pg_error(&e)))?;
    // Sin revisión o sin dueño: cualquiera puede editarla.
    let existe = fila.is_some();
    let (id_dueno, dueno): (Option<Uuid>, Option<String>) = match fila {
        Some(r) => (r.get(0), r.get(1)),
        None => (None, None),
    };
    let mut estado = EstadoEdicion {
        editable: true,
        id_dueno,
        dueno,
        vence: None,
        solicitud_pendiente: false,
        soy_dueno: analista.is_some() && id_dueno == analista,
        sin_dueno: existe && id_dueno.is_none(),
    };
    let (Some(yo), Some(dueno_id)) = (analista, id_dueno) else {
        return Ok(estado);
    };
    if dueno_id == yo {
        return Ok(estado);
    }

    let permiso = c
        .query_opt(
            "SELECT expira_at FROM revisiones_permisos \
              WHERE id_revision = $1 AND id_analista_solicitante = $2 AND estado = 'APROBADO' \
                AND aprobado_at IS NOT NULL \
                AND (tipo = 'TRANSFERENCIA_PERMANENTE' OR julianday(expira_at) > julianday('now')) \
              ORDER BY aprobado_at DESC LIMIT 1",
            &[&id_revision, &yo],
        )
        .map_err(|e| format!("estado_edicion: {}", format_pg_error(&e)))?;
    if let Some(r) = permiso {
        estado.editable = true;
        estado.vence = r.get::<_, Option<String>>(0);
        return Ok(estado);
    }

    let pendiente = c
        .query_opt(
            "SELECT 1 FROM revisiones_permisos \
              WHERE id_revision = $1 AND id_analista_solicitante = $2 AND estado = 'PENDIENTE' LIMIT 1",
            &[&id_revision, &yo],
        )
        .map_err(|e| format!("estado_edicion: {}", format_pg_error(&e)))?;
    estado.editable = false;
    estado.solicitud_pendiente = pendiente.is_some();
    Ok(estado)
}

/// Crea una solicitud de permiso. Si ya hay una PENDIENTE del mismo solicitante, devuelve su id.
pub fn solicitar<C: GenericClient>(
    c: &mut C,
    id_revision: Uuid,
    solicitante: Uuid,
    tipo: &str,
    motivo: &str,
) -> Result<Uuid, String> {
    if tipo != TIPO_TEMPORAL && tipo != TIPO_TRANSFERENCIA {
        return Err(format!("Tipo de permiso no válido: {tipo}."));
    }
    let fila = c
        .query_opt(
            "SELECT id_analista_responsable FROM revisiones WHERE id = $1",
            &[&id_revision],
        )
        .map_err(|e| format!("solicitar: {}", format_pg_error(&e)))?;
    let Some(fila) = fila else {
        return Err("La revisión no existe.".to_string());
    };
    let dueno: Option<Uuid> = fila.get(0);
    let Some(dueno) = dueno else {
        return Err("La revisión no tiene dueño: cualquiera puede editarla.".to_string());
    };
    if dueno == solicitante {
        return Err("Ya eres el dueño de esta revisión.".to_string());
    }

    let existente = c
        .query_opt(
            "SELECT id FROM revisiones_permisos \
              WHERE id_revision = $1 AND id_analista_solicitante = $2 AND estado = 'PENDIENTE' \
              ORDER BY inserted_at DESC LIMIT 1",
            &[&id_revision, &solicitante],
        )
        .map_err(|e| format!("solicitar: {}", format_pg_error(&e)))?;
    if let Some(r) = existente {
        return Ok(r.get(0));
    }

    let id = Uuid::now_v7();
    let motivo = Some(motivo.trim().to_string()).filter(|m| !m.is_empty());
    c.execute(
        "INSERT INTO revisiones_permisos \
           (id, id_revision, id_analista_dueno, id_analista_solicitante, tipo, estado, motivo) \
         VALUES ($1, $2, $3, $4, $5, 'PENDIENTE', $6)",
        &[&id, &id_revision, &dueno, &solicitante, &tipo, &motivo],
    )
    .map_err(|e| format!("solicitar: {}", format_pg_error(&e)))?;
    Ok(id)
}

/// El dueño aprueba o rechaza una solicitud PENDIENTE.
///
/// Aprobar un TEMPORAL fija `vigencia_horas` (1..=720) y `expira_at`. Aprobar una TRANSFERENCIA
/// pone a la revisión como del solicitante. Debe ejecutarse con el dueño como analista en sesión.
pub fn responder(
    c: &mut Client,
    id_permiso: Uuid,
    dueno: Uuid,
    aprobar: bool,
    vigencia_horas: i32,
) -> Result<(), String> {
    let mut tx = c
        .transaction()
        .map_err(|e| format!("responder: {}", format_pg_error(&e)))?;
    let fila = tx
        .query_opt(
            "SELECT id_revision, id_analista_solicitante, id_analista_dueno, tipo, estado \
               FROM revisiones_permisos WHERE id = $1",
            &[&id_permiso],
        )
        .map_err(|e| format!("responder: {}", format_pg_error(&e)))?;
    let Some(fila) = fila else {
        return Err("El permiso no existe.".to_string());
    };
    let id_revision: Uuid = fila.get(0);
    let solicitante: Uuid = fila.get(1);
    let id_dueno: Uuid = fila.get(2);
    let tipo: String = fila.get(3);
    let estado: String = fila.get(4);
    if id_dueno != dueno {
        return Err("No eres el dueño de esta revisión.".to_string());
    }
    if estado != "PENDIENTE" {
        return Err("La solicitud ya no está pendiente.".to_string());
    }

    let map = |e| format!("responder: {}", format_pg_error(&e));
    if !aprobar {
        tx.execute(
            "UPDATE revisiones_permisos SET estado = 'RECHAZADO', updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id = $1",
            &[&id_permiso],
        )
        .map_err(map)?;
    } else if tipo == TIPO_TEMPORAL {
        let horas = vigencia_horas.clamp(HORAS_MIN, HORAS_MAX);
        tx.execute(
            "UPDATE revisiones_permisos SET estado = 'APROBADO', \
                 aprobado_at = strftime('%Y-%m-%dT%H:%M:%fZ','now'), \
                 vigencia_horas = $2, \
                 expira_at = strftime('%Y-%m-%dT%H:%M:%fZ','now', '+' || CAST($2 AS TEXT) || ' hours'), \
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now') \
               WHERE id = $1",
            &[&id_permiso, &horas],
        )
        .map_err(map)?;
    } else {
        tx.execute(
            "UPDATE revisiones_permisos SET estado = 'APROBADO', \
                 aprobado_at = strftime('%Y-%m-%dT%H:%M:%fZ','now'), \
                 vigencia_horas = NULL, expira_at = NULL, \
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now') \
               WHERE id = $1",
            &[&id_permiso],
        )
        .map_err(map)?;
        // La transferencia la hace el dueño actual, así que el disparador de solo lectura la permite.
        tx.execute(
            "UPDATE revisiones SET id_analista_responsable = $1 WHERE id = $2",
            &[&solicitante, &id_revision],
        )
        .map_err(map)?;
    }
    tx.commit().map_err(map)
}

/// El dueño concede un permiso sin solicitud previa: TEMPORAL por `vigencia_horas` (1..=720) o TRANSFERENCIA_PERMANENTE.
/// Si el beneficiario ya tenía una solicitud PENDIENTE de esa revisión, se aprueba esa misma (con `responder`).
/// En la transferencia, el permiso se inserta ANTES de cambiar el dueño de la revisión (el servidor exige que quien
/// concede siga siendo el dueño cuando recibe el permiso). Devuelve el id del permiso.
pub fn conceder(
    c: &mut Client,
    id_revision: Uuid,
    dueno: Uuid,
    beneficiario: Uuid,
    tipo: &str,
    vigencia_horas: i32,
) -> Result<Uuid, String> {
    if tipo != TIPO_TEMPORAL && tipo != TIPO_TRANSFERENCIA {
        return Err(format!("Tipo de permiso no válido: {tipo}."));
    }
    let map = |e: crate::db::local::Error| format!("conceder: {}", format_pg_error(&e));
    let mut tx = c.transaction().map_err(map)?;
    let fila = tx
        .query_opt("SELECT id_analista_responsable FROM revisiones WHERE id = $1", &[&id_revision])
        .map_err(map)?;
    let Some(fila) = fila else {
        return Err("La revisión no existe.".to_string());
    };
    let dueno_actual: Option<Uuid> = fila.get(0);
    if dueno_actual != Some(dueno) {
        return Err("Solo el dueño de la revisión puede compartirla.".to_string());
    }
    if beneficiario == dueno {
        return Err("Ya eres el dueño de esta revisión.".to_string());
    }

    let pendiente = tx
        .query_opt(
            "SELECT id, tipo FROM revisiones_permisos \
              WHERE id_revision = $1 AND id_analista_solicitante = $2 AND estado = 'PENDIENTE' \
              ORDER BY inserted_at DESC LIMIT 1",
            &[&id_revision, &beneficiario],
        )
        .map_err(map)?;
    if let Some(p) = pendiente {
        let id: Uuid = p.get(0);
        let tipo_actual: String = p.get(1);
        if tipo_actual != tipo {
            tx.execute(
                "UPDATE revisiones_permisos SET tipo = $2, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id = $1",
                &[&id, &tipo],
            )
            .map_err(map)?;
        }
        tx.commit().map_err(map)?;
        responder(c, id, dueno, true, vigencia_horas)?;
        return Ok(id);
    }

    let id = Uuid::now_v7();
    let horas: Option<i32> = (tipo == TIPO_TEMPORAL).then(|| vigencia_horas.clamp(HORAS_MIN, HORAS_MAX));
    tx.execute(
        "INSERT INTO revisiones_permisos \
           (id, id_revision, id_analista_dueno, id_analista_solicitante, tipo, estado, motivo, aprobado_at, vigencia_horas, expira_at) \
         VALUES ($1, $2, $3, $4, $5, 'APROBADO', 'Compartida por el dueño', strftime('%Y-%m-%dT%H:%M:%fZ','now'), $6, \
           CASE WHEN $6 IS NULL THEN NULL \
                ELSE strftime('%Y-%m-%dT%H:%M:%fZ','now', '+' || CAST($6 AS TEXT) || ' hours') END)",
        &[&id, &id_revision, &dueno, &beneficiario, &tipo, &horas],
    )
    .map_err(map)?;
    if tipo == TIPO_TRANSFERENCIA {
        // La transferencia la hace el dueño actual, así que el disparador de solo lectura la permite.
        tx.execute(
            "UPDATE revisiones SET id_analista_responsable = $1 WHERE id = $2",
            &[&beneficiario, &id_revision],
        )
        .map_err(map)?;
    }
    tx.commit().map_err(map)?;
    Ok(id)
}

/// El analista se queda con una revisión que no tiene dueño. Error si ya tiene dueño.
pub fn asignarme<C: GenericClient>(c: &mut C, id_revision: Uuid, analista: Uuid) -> Result<(), String> {
    let n = c
        .execute(
            "UPDATE revisiones SET id_analista_responsable = $1 WHERE id = $2 AND id_analista_responsable IS NULL",
            &[&analista, &id_revision],
        )
        .map_err(|e| format!("asignarme: {}", format_pg_error(&e)))?;
    if n == 0 {
        return Err("La revisión ya tiene dueño o no existe.".to_string());
    }
    Ok(())
}

/// Analistas activos distintos de `yo`, ordenados por nombre.
pub fn otros_analistas<C: GenericClient>(c: &mut C, yo: Uuid) -> Result<Vec<(Uuid, String)>, String> {
    let filas = c
        .query(
            "SELECT id, nombre FROM analistas WHERE activo AND id <> $1 ORDER BY nombre",
            &[&yo],
        )
        .map_err(|e| format!("otros_analistas: {}", format_pg_error(&e)))?;
    Ok(filas.iter().map(|r| (r.get(0), r.get(1))).collect())
}

/// El dueño revoca un permiso TEMPORAL aprobado de su revisión.
pub fn revocar(c: &mut Client, id_permiso: Uuid, dueno: Uuid) -> Result<(), String> {
    let n = c
        .execute(
            "UPDATE revisiones_permisos SET estado = 'REVOCADO', \
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now') \
               WHERE id = $1 AND id_analista_dueno = $2 AND tipo = 'TEMPORAL' AND estado = 'APROBADO'",
            &[&id_permiso, &dueno],
        )
        .map_err(|e| format!("revocar: {}", format_pg_error(&e)))?;
    if n == 0 {
        return Err("Solo puedes revocar un permiso temporal aprobado de tu revisión.".to_string());
    }
    Ok(())
}

/// El solicitante cancela su solicitud PENDIENTE.
pub fn cancelar<C: GenericClient>(c: &mut C, id_permiso: Uuid, solicitante: Uuid) -> Result<(), String> {
    let n = c
        .execute(
            "DELETE FROM revisiones_permisos \
              WHERE id = $1 AND id_analista_solicitante = $2 AND estado = 'PENDIENTE'",
            &[&id_permiso, &solicitante],
        )
        .map_err(|e| format!("cancelar: {}", format_pg_error(&e)))?;
    if n == 0 {
        return Err("No hay una solicitud pendiente tuya con ese id.".to_string());
    }
    Ok(())
}

/// Permisos en los que el analista es dueño o solicitante, los más recientes primero (máximo 200).
pub fn listar<C: GenericClient>(c: &mut C, analista: Uuid) -> Result<Vec<PermisoInfo>, String> {
    let filas = c
        .query(
            "SELECT p.id, p.id_revision, COALESCE(rev.nombre, ''), COALESCE(rp.registro, ''), \
                    COALESCE(cl.nombre, ''), COALESCE(du.nombre, ''), COALESCE(so.nombre, ''), \
                    p.tipo, \
                    CASE WHEN p.estado = 'APROBADO' AND p.tipo = 'TEMPORAL' \
                              AND julianday(p.expira_at) <= julianday('now') THEN 'EXPIRADO' \
                         ELSE p.estado END, \
                    p.vigencia_horas, p.expira_at, p.motivo, p.inserted_at, p.id_analista_dueno \
               FROM revisiones_permisos p \
               LEFT JOIN revisiones rev ON rev.id = p.id_revision \
               LEFT JOIN registros_patronales rp ON rp.id = rev.id_registro_patronal \
               LEFT JOIN clientes cl ON cl.id = rp.id_cliente \
               LEFT JOIN analistas du ON du.id = p.id_analista_dueno \
               LEFT JOIN analistas so ON so.id = p.id_analista_solicitante \
              WHERE p.id_analista_dueno = $1 OR p.id_analista_solicitante = $2 \
              ORDER BY p.inserted_at DESC LIMIT 200",
            &[&analista, &analista],
        )
        .map_err(|e| format!("listar permisos: {}", format_pg_error(&e)))?;
    Ok(filas
        .iter()
        .map(|r| {
            let id_dueno: Uuid = r.get(13);
            PermisoInfo {
                id: r.get(0),
                id_revision: r.get(1),
                revision: r.get(2),
                registro_patronal: r.get(3),
                cliente: r.get(4),
                dueno: r.get(5),
                solicitante: r.get(6),
                tipo: r.get(7),
                estado: r.get(8),
                vigencia_horas: r.get(9),
                expira_at: r.get(10),
                motivo: r.get(11),
                creado: r.get(12),
                soy_dueno: id_dueno == analista,
            }
        })
        .collect())
}

/// De `ids`, las revisiones que `analista` puede editar (None: todas).
pub fn revisiones_editables<C: GenericClient>(
    c: &mut C,
    ids: &[Uuid],
    analista: Option<Uuid>,
) -> Result<Vec<Uuid>, String> {
    let mut editables = Vec::new();
    for id in ids {
        if estado_edicion(c, *id, analista)?.editable {
            editables.push(*id);
        }
    }
    Ok(editables)
}

/// Copia el analista de la sesión a `sync_estado` (la vista `revisiones_bloqueadas` la lee de ahí).
/// Con `None` borra la clave.
pub fn registrar_analista_en_base<C: GenericClient>(c: &mut C, analista: Option<Uuid>) -> Result<(), String> {
    match analista {
        Some(id) => {
            c.execute(
                "INSERT INTO sync_estado (clave, valor) VALUES ('analista_actual', $1) \
                 ON CONFLICT (clave) DO UPDATE SET valor = excluded.valor",
                &[&id.simple().to_string()],
            )
            .map_err(|e| format!("registrar analista: {}", format_pg_error(&e)))?;
        }
        None => {
            c.execute("DELETE FROM sync_estado WHERE clave = 'analista_actual'", &[])
                .map_err(|e| format!("registrar analista: {}", format_pg_error(&e)))?;
        }
    }
    Ok(())
}

/// Envía de inmediato las solicitudes y aprobaciones al servidor, en un hilo aparte.
pub fn avisar_servidor() {
    let lanzado = thread::Builder::new()
        .name("permisos-sync".to_string())
        .spawn(|| match crate::sync_local::sincronizar_ahora() {
            Ok(resumen) => log::info!("Permisos sincronizados: {resumen}"),
            Err(e) => log::warn!("No se pudieron sincronizar los permisos ahora: {e}"),
        });
    if let Err(e) = lanzado {
        log::warn!("No se pudo lanzar la sincronización de permisos: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::local::pruebas::conectar;

    /// Crea analistas A (dueño) y B, un cliente, un RP y una revisión de A.
    fn preparar(c: &mut Client, nombre: &str) -> (Uuid, Uuid, Uuid) {
        let a: Uuid = c
            .query_one(&format!("INSERT INTO analistas (nombre) VALUES ('A {nombre}') RETURNING id"), &[])
            .unwrap()
            .get(0);
        let b: Uuid = c
            .query_one(&format!("INSERT INTO analistas (nombre) VALUES ('B {nombre}') RETURNING id"), &[])
            .unwrap()
            .get(0);
        let cliente: Uuid = c
            .query_one(&format!("INSERT INTO clientes (nombre) VALUES ('C {nombre}') RETURNING id"), &[])
            .unwrap()
            .get(0);
        let rp: Uuid = c
            .query_one("INSERT INTO registros_patronales (id_cliente, registro) VALUES ($1, 'R1') RETURNING id", &[&cliente])
            .unwrap()
            .get(0);
        let rev: Uuid = c
            .query_one(
                "INSERT INTO revisiones (id_registro_patronal, nombre, id_analista_responsable) VALUES ($1, 'REV', $2) RETURNING id",
                &[&rp, &a],
            )
            .unwrap()
            .get(0);
        c.execute(
            "INSERT INTO empleados (id_cliente, nombre, nss) VALUES ($1, 'E', '1')",
            &[&cliente],
        )
        .unwrap();
        (a, b, rev)
    }

    /// Intenta escribir en reportes_liquidaciones de la revisión; devuelve el error si lo hay.
    fn escribir_liquidacion(c: &mut Client, rev: Uuid) -> Result<(), String> {
        let (rp, emp): (Uuid, Uuid) = {
            let f = c
                .query_one(
                    "SELECT r.id_registro_patronal, e.id FROM revisiones r, empleados e \
                      WHERE r.id = $1 AND e.nombre = 'E' LIMIT 1",
                    &[&rev],
                )
                .unwrap();
            (f.get(0), f.get(1))
        };
        c.execute(
            "INSERT INTO reportes_liquidaciones (id_revision, id_registro_patronal, id_empleado, anio_periodo, mes_periodo_int) \
             VALUES ($1, $2, $3, 2025, 1)",
            &[&rev, &rp, &emp],
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
    }

    fn sesion(c: &mut Client, analista: Option<Uuid>) {
        registrar_analista_en_base(c, analista).unwrap();
    }

    #[test]
    fn estado_edicion_del_dueno_y_de_otro_analista() {
        let mut c = conectar();
        let (a, b, rev) = preparar(&mut c, "est");
        let ea = estado_edicion(&mut *c, rev, Some(a)).unwrap();
        assert!(ea.editable);
        assert_eq!(ea.id_dueno, Some(a));
        let eb = estado_edicion(&mut *c, rev, Some(b)).unwrap();
        assert!(!eb.editable);
        assert!(!eb.solicitud_pendiente);
        assert_eq!(eb.dueno.as_deref(), Some("A est"));
        // Sin analista en sesión todo es editable.
        assert!(estado_edicion(&mut *c, rev, None).unwrap().editable);
    }

    #[test]
    fn flujo_temporal_con_bloqueo_real_en_la_base() {
        let mut c = conectar();
        let (a, b, rev) = preparar(&mut c, "tmp");

        sesion(&mut c, Some(b));
        let err = escribir_liquidacion(&mut c, rev).unwrap_err();
        assert!(err.contains("SOLO_LECTURA"), "{err}");

        let id = solicitar(&mut *c, rev, b, TIPO_TEMPORAL, "  necesito editar  ").unwrap();
        let otra = solicitar(&mut *c, rev, b, TIPO_TEMPORAL, "").unwrap();
        assert_eq!(id, otra, "una segunda solicitud PENDIENTE devuelve la misma");
        assert!(solicitar(&mut *c, rev, a, TIPO_TEMPORAL, "").is_err(), "el dueño no se pide permiso");
        assert!(solicitar(&mut *c, rev, b, "OTRO", "").is_err());
        let eb = estado_edicion(&mut *c, rev, Some(b)).unwrap();
        assert!(eb.solicitud_pendiente);

        sesion(&mut c, Some(a));
        responder(&mut c, id, a, true, 2).unwrap();
        sesion(&mut c, Some(b));
        let eb = estado_edicion(&mut *c, rev, Some(b)).unwrap();
        assert!(eb.editable);
        assert!(eb.vence.is_some());
        escribir_liquidacion(&mut c, rev).expect("con permiso vigente se puede escribir");

        sesion(&mut c, Some(a));
        revocar(&mut c, id, a).unwrap();
        sesion(&mut c, Some(b));
        assert!(!estado_edicion(&mut *c, rev, Some(b)).unwrap().editable);
        let err = escribir_liquidacion(&mut c, rev).unwrap_err();
        assert!(err.contains("SOLO_LECTURA"), "{err}");
    }

    #[test]
    fn transferencia_cambia_el_responsable() {
        let mut c = conectar();
        let (a, b, rev) = preparar(&mut c, "trf");
        let id = solicitar(&mut *c, rev, b, TIPO_TRANSFERENCIA, "").unwrap();
        sesion(&mut c, Some(a));
        responder(&mut c, id, a, true, 5).unwrap();
        let resp: Uuid = c
            .query_one("SELECT id_analista_responsable FROM revisiones WHERE id = $1", &[&rev])
            .unwrap()
            .get(0);
        assert_eq!(resp, b);
        let fila = c
            .query_one("SELECT estado, expira_at FROM revisiones_permisos WHERE id = $1", &[&id])
            .unwrap();
        assert_eq!(fila.get::<_, String>(0), "APROBADO");
        assert_eq!(fila.get::<_, Option<String>>(1), None);
        sesion(&mut c, Some(b));
        assert!(estado_edicion(&mut *c, rev, Some(b)).unwrap().editable);
    }

    #[test]
    fn responder_rechazar_y_cancelar() {
        let mut c = conectar();
        let (a, b, rev) = preparar(&mut c, "rech");
        let id = solicitar(&mut *c, rev, b, TIPO_TEMPORAL, "").unwrap();
        assert!(responder(&mut c, id, b, true, 1).is_err(), "solo el dueño responde");
        responder(&mut c, id, a, false, 1).unwrap();
        assert!(responder(&mut c, id, a, true, 1).is_err(), "ya no está pendiente");
        assert!(!estado_edicion(&mut *c, rev, Some(b)).unwrap().solicitud_pendiente);

        let id2 = solicitar(&mut *c, rev, b, TIPO_TEMPORAL, "").unwrap();
        assert!(cancelar(&mut *c, id2, a).is_err(), "solo el solicitante cancela");
        cancelar(&mut *c, id2, b).unwrap();
        let n: i64 = c
            .query_one("SELECT COUNT(*) FROM revisiones_permisos WHERE id = $1", &[&id2])
            .unwrap()
            .get(0);
        assert_eq!(n, 0);
    }

    #[test]
    fn listar_muestra_rol_y_expirados() {
        let mut c = conectar();
        let (a, b, rev) = preparar(&mut c, "lst");
        let id = solicitar(&mut *c, rev, b, TIPO_TEMPORAL, "motivo X").unwrap();
        sesion(&mut c, Some(a));
        responder(&mut c, id, a, true, 3).unwrap();

        let de_a = listar(&mut *c, a).unwrap();
        assert_eq!(de_a.len(), 1);
        assert!(de_a[0].soy_dueno);
        assert_eq!(de_a[0].estado, "APROBADO");
        assert_eq!(de_a[0].vigencia_horas, Some(3));
        assert_eq!(de_a[0].motivo.as_deref(), Some("motivo X"));
        let de_b = listar(&mut *c, b).unwrap();
        assert_eq!(de_b.len(), 1);
        assert!(!de_b[0].soy_dueno);
        assert_eq!(de_b[0].cliente, "C LST");

        // Permiso aprobado con vencimiento pasado: EXPIRADO y no editable.
        let (a2, b2, rev2) = preparar(&mut c, "exp");
        c.execute(
            "INSERT INTO revisiones_permisos (id_revision, id_analista_dueno, id_analista_solicitante, tipo, estado, vigencia_horas, aprobado_at, expira_at) \
             VALUES ($1, $2, $3, 'TEMPORAL', 'APROBADO', 1, strftime('%Y-%m-%dT%H:%M:%fZ','now','-2 hours'), strftime('%Y-%m-%dT%H:%M:%fZ','now','-1 hours'))",
            &[&rev2, &a2, &b2],
        )
        .unwrap();
        assert!(!estado_edicion(&mut *c, rev2, Some(b2)).unwrap().editable);
        let de_b2 = listar(&mut *c, b2).unwrap();
        assert_eq!(de_b2[0].estado, "EXPIRADO");
        assert_eq!(revisiones_editables(&mut *c, &[rev2], Some(b2)).unwrap(), Vec::<Uuid>::new());
        assert_eq!(revisiones_editables(&mut *c, &[rev2], None).unwrap(), vec![rev2]);
    }

    #[test]
    fn conceder_temporal_sin_solicitud() {
        let mut c = conectar();
        let (a, b, rev) = preparar(&mut c, "cnt");
        sesion(&mut c, Some(b));
        assert!(escribir_liquidacion(&mut c, rev).is_err());

        sesion(&mut c, Some(a));
        conceder(&mut c, rev, a, b, TIPO_TEMPORAL, 4).unwrap();
        sesion(&mut c, Some(b));
        let eb = estado_edicion(&mut *c, rev, Some(b)).unwrap();
        assert!(eb.editable);
        assert!(eb.vence.is_some());
        assert!(!eb.soy_dueno);
        escribir_liquidacion(&mut c, rev).expect("con permiso concedido se puede escribir");
    }

    #[test]
    fn conceder_transferencia_cambia_el_dueno() {
        let mut c = conectar();
        let (a, b, rev) = preparar(&mut c, "cnt_trf");
        sesion(&mut c, Some(a));
        conceder(&mut c, rev, a, b, TIPO_TRANSFERENCIA, 8).unwrap();
        let resp: Uuid = c
            .query_one("SELECT id_analista_responsable FROM revisiones WHERE id = $1", &[&rev])
            .unwrap()
            .get(0);
        assert_eq!(resp, b);
        sesion(&mut c, Some(b));
        let eb = estado_edicion(&mut *c, rev, Some(b)).unwrap();
        assert!(eb.soy_dueno);
        assert!(eb.editable);
    }

    #[test]
    fn conceder_solo_por_el_dueno_y_no_a_si_mismo() {
        let mut c = conectar();
        let (a, b, rev) = preparar(&mut c, "cnt_err");
        sesion(&mut c, Some(b));
        assert!(conceder(&mut c, rev, b, b, TIPO_TEMPORAL, 2).is_err(), "no es el dueño");
        sesion(&mut c, Some(a));
        assert!(conceder(&mut c, rev, a, a, TIPO_TEMPORAL, 2).is_err(), "no a sí mismo");
        assert!(conceder(&mut c, rev, a, b, "OTRO", 2).is_err(), "tipo no válido");
    }

    #[test]
    fn conceder_aprueba_la_solicitud_pendiente_del_beneficiario() {
        let mut c = conectar();
        let (a, b, rev) = preparar(&mut c, "cnt_pen");
        let id = solicitar(&mut *c, rev, b, TIPO_TEMPORAL, "").unwrap();
        sesion(&mut c, Some(a));
        let otro = conceder(&mut c, rev, a, b, TIPO_TRANSFERENCIA, 8).unwrap();
        assert_eq!(otro, id, "se aprueba la misma solicitud");
        let fila = c
            .query_one("SELECT estado, tipo FROM revisiones_permisos WHERE id = $1", &[&id])
            .unwrap();
        assert_eq!(fila.get::<_, String>(0), "APROBADO");
        assert_eq!(fila.get::<_, String>(1), TIPO_TRANSFERENCIA);
        let n: i64 = c
            .query_one(
                "SELECT COUNT(*) FROM revisiones_permisos WHERE id_revision = $1 AND id_analista_solicitante = $2",
                &[&rev, &b],
            )
            .unwrap()
            .get(0);
        assert_eq!(n, 1);
        let resp: Uuid = c
            .query_one("SELECT id_analista_responsable FROM revisiones WHERE id = $1", &[&rev])
            .unwrap()
            .get(0);
        assert_eq!(resp, b);
    }

    #[test]
    fn asignarme_solo_si_no_hay_dueno() {
        let mut c = conectar();
        let (a, b, rev) = preparar(&mut c, "asg");
        // Sin analista en sesión, la revisión se queda sin dueño.
        sesion(&mut c, None);
        c.execute("UPDATE revisiones SET id_analista_responsable = NULL WHERE id = $1", &[&rev])
            .unwrap();
        sesion(&mut c, Some(b));
        assert!(estado_edicion(&mut *c, rev, Some(b)).unwrap().sin_dueno);

        asignarme(&mut *c, rev, b).unwrap();
        let eb = estado_edicion(&mut *c, rev, Some(b)).unwrap();
        assert!(!eb.sin_dueno);
        assert!(eb.soy_dueno);
        assert!(asignarme(&mut *c, rev, a).is_err(), "ya tiene dueño");
        assert!(asignarme(&mut *c, Uuid::now_v7(), a).is_err(), "la revisión no existe");
    }

    #[test]
    fn otros_analistas_excluye_al_que_pregunta() {
        let mut c = conectar();
        let (a, b, _rev) = preparar(&mut c, "otr");
        let lista = otros_analistas(&mut *c, a).unwrap();
        assert!(lista.iter().any(|(id, _)| *id == b));
        assert!(lista.iter().all(|(id, _)| *id != a));
    }
}
