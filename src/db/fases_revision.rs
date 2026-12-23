//! Fases con historial de las revisiones (`revisiones_fases`).
//!
//! Cada revisión avanza por dos líneas independientes:
//! - `REVISION`: `INICIADA` → `EN REVISIÓN` → `FINALIZADA`.
//! - `DICTAMEN_IMSS`: `CORP 01` → `CORP 02` → `CORP 03` (`CORP 03` solo si pidió prórroga).
//!
//! Los movimientos se hacen de uno en uno (`avanzar` / `regresar`) dentro de una transacción que valida
//! la fase esperada (evitando saltos si otro analista cambió la fase antes), actualiza `revisiones` y
//! conserva cada avance o retroceso en `revisiones_fases` con fecha automática.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::db::local::{Client, GenericClient, Row};
use crate::db::schema::format_pg_error;

pub const FASES_REVISION: [&str; 3] = ["INICIADA", "EN REVISIÓN", "FINALIZADA"];
pub const FASES_DICTAMEN_IMSS: [&str; 3] = ["CORP 01", "CORP 02", "CORP 03"];

pub const MOVIMIENTO_INICIO: &str = "INICIO";
pub const MOVIMIENTO_AVANCE: &str = "AVANCE";
pub const MOVIMIENTO_RETROCESO: &str = "RETROCESO";
pub const MOVIMIENTO_CONVERSION: &str = "CONVERSION";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TipoFase {
    Revision,
    DictamenImss,
}

impl TipoFase {
    pub fn as_str(self) -> &'static str {
        match self {
            TipoFase::Revision => "REVISION",
            TipoFase::DictamenImss => "DICTAMEN_IMSS",
        }
    }

    pub fn desde_str(s: &str) -> Option<Self> {
        match s.trim() {
            "REVISION" => Some(TipoFase::Revision),
            "DICTAMEN_IMSS" => Some(TipoFase::DictamenImss),
            _ => None,
        }
    }
}

/// Fases canónicas en orden para `tipo`.
pub fn fases(tipo: TipoFase) -> &'static [&'static str] {
    match tipo {
        TipoFase::Revision => &FASES_REVISION,
        TipoFase::DictamenImss => &FASES_DICTAMEN_IMSS,
    }
}

/// Normaliza un nombre de estatus: sin acentos en vocales, mayúsculas y espacios colapsados.
fn normalizar_estatus(nombre: &str) -> String {
    let mut out = String::with_capacity(nombre.len());
    let mut espacio_prev = true;
    for ch in nombre.chars() {
        if ch.is_whitespace() {
            if !espacio_prev {
                out.push(' ');
                espacio_prev = true;
            }
            continue;
        }
        espacio_prev = false;
        match ch {
            'á' | 'à' | 'â' | 'ã' | 'Á' | 'À' | 'Â' | 'Ã' => out.push('A'),
            'é' | 'è' | 'ê' | 'É' | 'È' | 'Ê' => out.push('E'),
            'í' | 'ì' | 'î' | 'Í' | 'Ì' | 'Î' => out.push('I'),
            'ó' | 'ò' | 'ô' | 'õ' | 'Ó' | 'Ò' | 'Ô' | 'Õ' => out.push('O'),
            'ú' | 'ù' | 'û' | 'ü' | 'Ú' | 'Ù' | 'Û' | 'Ü' => out.push('U'),
            c => {
                for uc in c.to_uppercase() {
                    out.push(uc);
                }
            }
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Índice (0..3) de la fase equivalente a `nombre` dentro de `tipo`.
/// Tolerante a acentos, mayúsculas, espacios y nombres anteriores (mismas reglas que `07_fases_revision.sql`).
pub fn indice_fase(tipo: TipoFase, nombre: &str) -> usize {
    let norm = normalizar_estatus(nombre);
    match tipo {
        TipoFase::Revision => match norm.as_str() {
            "FINALIZADA" => 2,
            "" | "INICIADA" => 0,
            _ => 1,
        },
        TipoFase::DictamenImss => match norm.as_str() {
            "APROBADA POR IMSS" | "CORP 02" | "CORP02" => 1,
            "CORP 03" | "CORP03" => 2,
            _ => 0,
        },
    }
}

/// Nombre canónico de la fase equivalente a `nombre` para `tipo`.
pub fn fase_canonica(tipo: TipoFase, nombre: &str) -> &'static str {
    fases(tipo)[indice_fase(tipo, nombre)]
}

/// Evento registrado en `revisiones_fases`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventoFase {
    pub id: Uuid,
    pub id_revision: Uuid,
    pub tipo: TipoFase,
    pub id_estatus: Uuid,
    pub estatus: String,
    pub id_estatus_anterior: Option<Uuid>,
    pub estatus_anterior: Option<String>,
    pub movimiento: String,
    pub cambiado_at: DateTime<Utc>,
    pub id_analista: Option<Uuid>,
    pub analista: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EstadoPaso {
    Realizada,
    Actual,
    Pendiente,
}

/// Estado visual de cada paso de una línea de fases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EstadoFase {
    pub nombre: &'static str,
    pub estado: EstadoPaso,
    pub fecha: Option<DateTime<Utc>>,
}

/// Calcula los pasos a mostrar para `tipo` a partir de la fase actual y el historial de eventos.
///
/// Reglas:
/// - Las fases anteriores a la actual son `Realizada` con la fecha en que se pasó a la fase siguiente
///   (si hubo retrocesos, cuenta el último avance hacia la siguiente).
/// - `FINALIZADA` alcanzada es `Realizada`; el dictamen actual también es `Realizada` si `revision_finalizada`.
/// - `CORP 03` solo aparece si `pidio_prorroga` o si ya es la fase actual.
/// - La fase actual lleva la fecha del último evento en que quedó en esa fase; las pendientes llevan `None`.
pub fn calcular_pasos(
    tipo: TipoFase,
    fase_actual: &str,
    eventos: &[EventoFase],
    pidio_prorroga: bool,
    revision_finalizada: bool,
) -> Vec<EstadoFase> {
    let lista = fases(tipo);
    let idx_actual = indice_fase(tipo, fase_actual);
    let limite = match tipo {
        TipoFase::Revision => lista.len(),
        TipoFase::DictamenImss => {
            if pidio_prorroga || idx_actual == 2 {
                3
            } else {
                2
            }
        }
    };

    let mut de_tipo: Vec<&EventoFase> = eventos.iter().filter(|e| e.tipo == tipo).collect();
    de_tipo.sort_by(|a, b| a.cambiado_at.cmp(&b.cambiado_at).then_with(|| a.id.cmp(&b.id)));

    (0..limite)
        .map(|i| {
            let estado = if i < idx_actual {
                EstadoPaso::Realizada
            } else if i == idx_actual {
                match tipo {
                    TipoFase::Revision if idx_actual + 1 == lista.len() => EstadoPaso::Realizada,
                    TipoFase::DictamenImss if revision_finalizada => EstadoPaso::Realizada,
                    _ => EstadoPaso::Actual,
                }
            } else {
                EstadoPaso::Pendiente
            };

            let fecha = if i < idx_actual {
                // Fecha en que se pasó a la fase siguiente; los retrocesos desde fases superiores no cuentan.
                de_tipo
                    .iter()
                    .rev()
                    .find(|e| {
                        e.movimiento != MOVIMIENTO_RETROCESO
                            && indice_fase(tipo, &e.estatus) == i + 1
                    })
                    .map(|e| e.cambiado_at)
            } else if i == idx_actual {
                de_tipo
                    .iter()
                    .rev()
                    .find(|e| indice_fase(tipo, &e.estatus) == idx_actual)
                    .map(|e| e.cambiado_at)
            } else {
                None
            };

            EstadoFase {
                nombre: lista[i],
                estado,
                fecha,
            }
        })
        .collect()
}

/// Busca el `id` del estatus exacto en `estatus`; si aún no existe en la base local (p. ej. sin servidor o
/// en pruebas), lo inserta para que se fusione por clave natural (`nombre`) al sincronizar.
pub fn obtener_o_crear_estatus_tx<C: GenericClient>(c: &mut C, nombre: &str) -> Result<Uuid, String> {
    let limpio = nombre.trim();
    if limpio.is_empty() {
        return Err("El nombre del estatus no puede estar vacío.".to_string());
    }
    if let Some(row) = c
        .query_opt("SELECT id FROM estatus WHERE nombre = $1 LIMIT 1", &[&limpio])
        .map_err(|e| format!("Error consultando estatus '{}': {}", limpio, format_pg_error(&e)))?
    {
        return Ok(row.get(0));
    }
    c.execute(
        "INSERT INTO estatus (nombre) VALUES ($1) ON CONFLICT (nombre) DO NOTHING",
        &[&limpio],
    )
    .map_err(|e| format!("Error registrando estatus '{}': {}", limpio, format_pg_error(&e)))?;
    let row = c
        .query_one("SELECT id FROM estatus WHERE nombre = $1 LIMIT 1", &[&limpio])
        .map_err(|e| format!("Error leyendo estatus '{}': {}", limpio, format_pg_error(&e)))?;
    Ok(row.get(0))
}

fn fila_a_evento(row: &Row) -> Result<EventoFase, String> {
    let tipo_raw: String = row.get(2);
    let tipo = TipoFase::desde_str(&tipo_raw)
        .ok_or_else(|| format!("Tipo de fase desconocido en revisiones_fases: '{tipo_raw}'"))?;
    let estatus: String = row.get(4);
    let estatus_anterior: Option<String> = row.get(6);
    let movimiento: String = row.get(7);
    let analista: Option<String> = row.get(10);
    Ok(EventoFase {
        id: row.get(0),
        id_revision: row.get(1),
        tipo,
        id_estatus: row.get(3),
        estatus: estatus.trim().to_string(),
        id_estatus_anterior: row.get(5),
        estatus_anterior: estatus_anterior.map(|s| s.trim().to_string()),
        movimiento: movimiento.trim().to_string(),
        cambiado_at: row.get(8),
        id_analista: row.get(9),
        analista: analista.map(|s| s.trim().to_string()),
    })
}

/// Historial cronológico de fases de una revisión, con el nombre del analista que registró cada movimiento.
pub fn historial<C: GenericClient>(client: &mut C, id_revision: Uuid) -> Result<Vec<EventoFase>, String> {
    let filas = client
        .query(
            "SELECT f.id, f.id_revision, f.tipo, f.id_estatus, COALESCE(e.nombre, ''), \
                    f.id_estatus_anterior, e_ant.nombre, f.movimiento, f.cambiado_at, \
                    f.id_analista, a.nombre \
               FROM revisiones_fases f \
               LEFT JOIN estatus e ON e.id = f.id_estatus \
               LEFT JOIN estatus e_ant ON e_ant.id = f.id_estatus_anterior \
               LEFT JOIN analistas a ON a.id = f.id_analista \
              WHERE f.id_revision = $1 \
              ORDER BY f.cambiado_at ASC, f.id ASC",
            &[&id_revision],
        )
        .map_err(|e| format!("Error consultando historial de fases: {}", format_pg_error(&e)))?;
    filas.iter().map(fila_a_evento).collect()
}

/// Historial de fases de todas las revisiones de un registro patronal en una sola consulta (evita N+1).
pub fn historial_de_rp<C: GenericClient>(
    client: &mut C,
    id_rp: Uuid,
) -> Result<HashMap<Uuid, Vec<EventoFase>>, String> {
    let filas = client
        .query(
            "SELECT f.id, f.id_revision, f.tipo, f.id_estatus, COALESCE(e.nombre, ''), \
                    f.id_estatus_anterior, e_ant.nombre, f.movimiento, f.cambiado_at, \
                    f.id_analista, a.nombre \
               FROM revisiones_fases f \
               JOIN revisiones r ON r.id = f.id_revision \
               LEFT JOIN estatus e ON e.id = f.id_estatus \
               LEFT JOIN estatus e_ant ON e_ant.id = f.id_estatus_anterior \
               LEFT JOIN analistas a ON a.id = f.id_analista \
              WHERE r.id_registro_patronal = $1 \
              ORDER BY f.cambiado_at ASC, f.id ASC",
            &[&id_rp],
        )
        .map_err(|e| format!("Error consultando historial de fases del RP: {}", format_pg_error(&e)))?;

    let mut mapa: HashMap<Uuid, Vec<EventoFase>> = HashMap::new();
    for fila in &filas {
        let ev = fila_a_evento(fila)?;
        mapa.entry(ev.id_revision).or_default().push(ev);
    }
    Ok(mapa)
}

/// Registra una fila `INICIO` por tipo (`REVISION` y `DICTAMEN_IMSS`) al crear una revisión.
/// Debe ejecutarse en la misma transacción que insertó la revisión.
pub fn registrar_inicio_tx<C: GenericClient>(
    c: &mut C,
    id_revision: Uuid,
    id_estatus_revision: Uuid,
    id_estatus_imss: Uuid,
) -> Result<(), String> {
    let autor = crate::db::analistas::id_analista_actual();
    let ahora = Utc::now();
    let mov = MOVIMIENTO_INICIO;
    for (tipo, id_estatus) in [
        (TipoFase::Revision, id_estatus_revision),
        (TipoFase::DictamenImss, id_estatus_imss),
    ] {
        let id = Uuid::now_v7();
        let tipo_str = tipo.as_str();
        c.execute(
            "INSERT INTO revisiones_fases \
               (id, id_revision, tipo, id_estatus, id_estatus_anterior, movimiento, cambiado_at, id_analista) \
             VALUES ($1, $2, $3, $4, NULL, $5, $6, $7)",
            &[&id, &id_revision, &tipo_str, &id_estatus, &mov, &ahora, &autor],
        )
        .map_err(|e| {
            format!(
                "Error registrando fase inicial ({}): {}",
                tipo_str,
                format_pg_error(&e)
            )
        })?;
    }
    Ok(())
}

/// Avanza una fase en `tipo` para `id_revision`, verificando que la fase actual coincida con `fase_esperada`.
pub fn avanzar(
    client: &mut Client,
    id_revision: Uuid,
    tipo: TipoFase,
    fase_esperada: &str,
) -> Result<EventoFase, String> {
    mover_fase(client, id_revision, tipo, fase_esperada, true)
}

/// Regresa una fase en `tipo` para `id_revision`, verificando que la fase actual coincida con `fase_esperada`.
pub fn regresar(
    client: &mut Client,
    id_revision: Uuid,
    tipo: TipoFase,
    fase_esperada: &str,
) -> Result<EventoFase, String> {
    mover_fase(client, id_revision, tipo, fase_esperada, false)
}

fn mover_fase(
    client: &mut Client,
    id_revision: Uuid,
    tipo: TipoFase,
    fase_esperada: &str,
    hacia_adelante: bool,
) -> Result<EventoFase, String> {
    let mut tx = client
        .transaction()
        .map_err(|e| format!("Error iniciando transacción de cambio de fase: {}", format_pg_error(&e)))?;

    let fila = tx
        .query_opt(
            "SELECT r.id_estatus, COALESCE(e.nombre, ''), \
                    r.id_estatus_imss, COALESCE(e_imss.nombre, ''), \
                    COALESCE(r.pidio_prorroga, false) \
               FROM revisiones r \
               LEFT JOIN estatus e ON e.id = r.id_estatus \
               LEFT JOIN estatus e_imss ON e_imss.id = r.id_estatus_imss \
              WHERE r.id = $1",
            &[&id_revision],
        )
        .map_err(|e| format!("Error consultando la revisión: {}", format_pg_error(&e)))?
        .ok_or_else(|| "La revisión no existe.".to_string())?;

    let (id_actual_opt, nombre_actual): (Option<Uuid>, String) = match tipo {
        TipoFase::Revision => (fila.get(0), fila.get(1)),
        TipoFase::DictamenImss => (fila.get(2), fila.get(3)),
    };
    let pidio_prorroga: bool = fila.get(4);

    let lista = fases(tipo);
    let idx_actual = indice_fase(tipo, &nombre_actual);
    let idx_esperada = indice_fase(tipo, fase_esperada);
    let actual_canon = lista[idx_actual];
    let esperada_canon = lista[idx_esperada];

    if idx_actual != idx_esperada {
        return Err(format!(
            "La fase ya cambió: se esperaba '{}' pero la revisión está en '{}'. Recarga la vista e inténtalo de nuevo.",
            esperada_canon, actual_canon
        ));
    }

    let idx_destino = if hacia_adelante {
        if idx_actual + 1 >= lista.len() {
            return Err(format!(
                "No se puede avanzar: la revisión ya está en la última fase ('{}').",
                actual_canon
            ));
        }
        let siguiente = idx_actual + 1;
        if tipo == TipoFase::DictamenImss && siguiente == 2 && !pidio_prorroga {
            return Err(
                "No se puede avanzar a CORP 03 porque la revisión no tiene prórroga registrada.".to_string(),
            );
        }
        siguiente
    } else {
        if idx_actual == 0 {
            return Err(format!(
                "No se puede regresar: la revisión ya está en la primera fase ('{}').",
                actual_canon
            ));
        }
        idx_actual - 1
    };

    let destino_canon = lista[idx_destino];
    let id_estatus_destino = obtener_o_crear_estatus_tx(&mut tx, destino_canon)?;
    let id_estatus_anterior = match id_actual_opt {
        Some(id) => Some(id),
        None => Some(obtener_o_crear_estatus_tx(&mut tx, actual_canon)?),
    };

    let sql_update = match tipo {
        TipoFase::Revision => "UPDATE revisiones SET id_estatus = $1 WHERE id = $2",
        TipoFase::DictamenImss => "UPDATE revisiones SET id_estatus_imss = $1 WHERE id = $2",
    };
    tx.execute(sql_update, &[&id_estatus_destino, &id_revision])
        .map_err(|e| format!("Error actualizando el estatus de la revisión: {}", format_pg_error(&e)))?;

    let id_evento = Uuid::now_v7();
    let tipo_str = tipo.as_str();
    let movimiento = if hacia_adelante {
        MOVIMIENTO_AVANCE
    } else {
        MOVIMIENTO_RETROCESO
    };
    let ahora = Utc::now();
    let id_analista = crate::db::analistas::id_analista_actual();
    let analista_nombre: Option<String> = if let Some(aid) = id_analista {
        tx.query_opt("SELECT nombre FROM analistas WHERE id = $1 LIMIT 1", &[&aid])
            .map_err(|e| format!("Error consultando analista: {}", format_pg_error(&e)))?
            .map(|r| r.get::<_, String>(0).trim().to_string())
    } else {
        None
    };

    tx.execute(
        "INSERT INTO revisiones_fases \
           (id, id_revision, tipo, id_estatus, id_estatus_anterior, movimiento, cambiado_at, id_analista) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        &[
            &id_evento,
            &id_revision,
            &tipo_str,
            &id_estatus_destino,
            &id_estatus_anterior,
            &movimiento,
            &ahora,
            &id_analista,
        ],
    )
    .map_err(|e| format!("Error registrando el movimiento de fase: {}", format_pg_error(&e)))?;

    tx.commit()
        .map_err(|e| format!("Error confirmando el cambio de fase: {}", format_pg_error(&e)))?;

    Ok(EventoFase {
        id: id_evento,
        id_revision,
        tipo,
        id_estatus: id_estatus_destino,
        estatus: destino_canon.to_string(),
        id_estatus_anterior,
        estatus_anterior: Some(actual_canon.to_string()),
        movimiento: movimiento.to_string(),
        cambiado_at: ahora,
        id_analista,
        analista: analista_nombre,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    use chrono::TimeZone;

    use crate::db::analistas::{fijar_analista_actual, Analista};
    use crate::db::local::pruebas::conectar;
    use crate::db::permisos::registrar_analista_en_base;
    use crate::db::revisiones::{create_revision, fetch_revisiones_by_rp, update_revision, RevisionItem};

    /// Serializa las pruebas que tocan el analista global de sesión.
    static LOCK_SESION: Mutex<()> = Mutex::new(());

    struct GuardiaAnalista;
    impl Drop for GuardiaAnalista {
        fn drop(&mut self) {
            fijar_analista_actual(None);
        }
    }

    fn ts(dia: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 3, dia, 12, 0, 0).unwrap()
    }

    fn ev(seq: u128, tipo: TipoFase, estatus: &str, mov: &str, dia: u32) -> EventoFase {
        EventoFase {
            id: Uuid::from_u128(seq),
            id_revision: Uuid::from_u128(1000),
            tipo,
            id_estatus: Uuid::from_u128(2000 + seq),
            estatus: estatus.to_string(),
            id_estatus_anterior: None,
            estatus_anterior: None,
            movimiento: mov.to_string(),
            cambiado_at: ts(dia),
            id_analista: None,
            analista: None,
        }
    }

    fn crear_rp(c: &mut Client, sufijo: &str, registro: &str) -> Uuid {
        let nombre_cliente = format!("CLIENTE FASES {sufijo}");
        let cliente: Uuid = c
            .query_one(
                "INSERT INTO clientes (nombre) VALUES ($1) RETURNING id",
                &[&nombre_cliente],
            )
            .unwrap()
            .get(0);
        c.query_one(
            "INSERT INTO registros_patronales (id_cliente, registro) VALUES ($1, $2) RETURNING id",
            &[&cliente, &registro],
        )
        .unwrap()
        .get(0)
    }

    #[test]
    fn fases_y_indice_tolerante_a_acentos_mayusculas_y_nombres_viejos() {
        assert_eq!(fases(TipoFase::Revision), &["INICIADA", "EN REVISIÓN", "FINALIZADA"]);
        assert_eq!(fases(TipoFase::DictamenImss), &["CORP 01", "CORP 02", "CORP 03"]);

        assert_eq!(indice_fase(TipoFase::Revision, ""), 0);
        assert_eq!(indice_fase(TipoFase::Revision, "  iniciada "), 0);
        assert_eq!(indice_fase(TipoFase::Revision, "En Revision"), 1);
        assert_eq!(indice_fase(TipoFase::Revision, "EN   REVISIÓN"), 1);
        assert_eq!(indice_fase(TipoFase::Revision, "EN PROCESO"), 1);
        assert_eq!(indice_fase(TipoFase::Revision, "finalizada"), 2);

        assert_eq!(indice_fase(TipoFase::DictamenImss, ""), 0);
        assert_eq!(indice_fase(TipoFase::DictamenImss, "PENDIENTE DICTAMEN IMSS"), 0);
        assert_eq!(indice_fase(TipoFase::DictamenImss, "corp 01"), 0);
        assert_eq!(indice_fase(TipoFase::DictamenImss, "aprobada por imss"), 1);
        assert_eq!(indice_fase(TipoFase::DictamenImss, "CORP 02"), 1);
        assert_eq!(indice_fase(TipoFase::DictamenImss, "corp 03"), 2);
    }

    #[test]
    fn calcular_pasos_revision_con_avance_retroceso_y_finalizada() {
        let eventos = vec![
            ev(1, TipoFase::Revision, "INICIADA", MOVIMIENTO_INICIO, 1),
            ev(2, TipoFase::Revision, "EN REVISIÓN", MOVIMIENTO_AVANCE, 5),
            ev(3, TipoFase::Revision, "FINALIZADA", MOVIMIENTO_AVANCE, 10),
            ev(4, TipoFase::Revision, "EN REVISIÓN", MOVIMIENTO_RETROCESO, 12),
        ];

        // Tras retroceder a EN REVISIÓN: INICIADA conserva t=5 (no t=12 que fue retroceso), FINALIZADA es Pendiente.
        let pasos_rev = calcular_pasos(TipoFase::Revision, "EN REVISIÓN", &eventos, false, false);
        assert_eq!(pasos_rev.len(), 3);
        assert_eq!(pasos_rev[0], EstadoFase { nombre: "INICIADA", estado: EstadoPaso::Realizada, fecha: Some(ts(5)) });
        assert_eq!(pasos_rev[1], EstadoFase { nombre: "EN REVISIÓN", estado: EstadoPaso::Actual, fecha: Some(ts(12)) });
        assert_eq!(pasos_rev[2], EstadoFase { nombre: "FINALIZADA", estado: EstadoPaso::Pendiente, fecha: None });

        // Al volver a avanzar a FINALIZADA en t=15: cuenta el último paso (t=15, no t=10) y FINALIZADA es Realizada.
        let mut eventos_fin = eventos.clone();
        eventos_fin.push(ev(5, TipoFase::Revision, "FINALIZADA", MOVIMIENTO_AVANCE, 15));
        let pasos_fin = calcular_pasos(TipoFase::Revision, "FINALIZADA", &eventos_fin, false, true);
        assert_eq!(pasos_fin[0], EstadoFase { nombre: "INICIADA", estado: EstadoPaso::Realizada, fecha: Some(ts(5)) });
        assert_eq!(pasos_fin[1], EstadoFase { nombre: "EN REVISIÓN", estado: EstadoPaso::Realizada, fecha: Some(ts(15)) });
        assert_eq!(pasos_fin[2], EstadoFase { nombre: "FINALIZADA", estado: EstadoPaso::Realizada, fecha: Some(ts(15)) });

        // Si retrocede hasta INICIADA y vuelve a avanzar a EN REVISIÓN en t=20: cuenta t=20.
        let eventos_doble = vec![
            ev(1, TipoFase::Revision, "INICIADA", MOVIMIENTO_INICIO, 1),
            ev(2, TipoFase::Revision, "EN REVISIÓN", MOVIMIENTO_AVANCE, 5),
            ev(3, TipoFase::Revision, "INICIADA", MOVIMIENTO_RETROCESO, 8),
            ev(4, TipoFase::Revision, "EN REVISIÓN", MOVIMIENTO_AVANCE, 20),
        ];
        let pasos_doble = calcular_pasos(TipoFase::Revision, "EN REVISIÓN", &eventos_doble, false, false);
        assert_eq!(pasos_doble[0].fecha, Some(ts(20)));
        assert_eq!(pasos_doble[1].estado, EstadoPaso::Actual);
    }

    #[test]
    fn calcular_pasos_dictamen_prorroga_y_revision_finalizada() {
        let eventos = vec![
            ev(1, TipoFase::DictamenImss, "CORP 01", MOVIMIENTO_CONVERSION, 2),
            ev(2, TipoFase::DictamenImss, "CORP 02", MOVIMIENTO_CONVERSION, 9),
        ];

        // Sin prórroga y revisión no finalizada: solo CORP 01 y CORP 02 (Actual).
        let sin_prorroga = calcular_pasos(TipoFase::DictamenImss, "CORP 02", &eventos, false, false);
        assert_eq!(sin_prorroga.len(), 2);
        assert_eq!(sin_prorroga[0], EstadoFase { nombre: "CORP 01", estado: EstadoPaso::Realizada, fecha: Some(ts(9)) });
        assert_eq!(sin_prorroga[1], EstadoFase { nombre: "CORP 02", estado: EstadoPaso::Actual, fecha: Some(ts(9)) });

        // Con revisión finalizada: CORP 02 pasa a Realizada.
        let finalizada = calcular_pasos(TipoFase::DictamenImss, "CORP 02", &eventos, false, true);
        assert_eq!(finalizada.len(), 2);
        assert_eq!(finalizada[1].estado, EstadoPaso::Realizada);

        // Con prórroga: aparece CORP 03 como Pendiente.
        let con_prorroga = calcular_pasos(TipoFase::DictamenImss, "CORP 02", &eventos, true, false);
        assert_eq!(con_prorroga.len(), 3);
        assert_eq!(con_prorroga[2], EstadoFase { nombre: "CORP 03", estado: EstadoPaso::Pendiente, fecha: None });

        // Sin prórroga pero actualmente en CORP 03: CORP 03 sí aparece.
        let mut ev_c3 = eventos.clone();
        ev_c3.push(ev(3, TipoFase::DictamenImss, "CORP 03", MOVIMIENTO_AVANCE, 14));
        let en_c3 = calcular_pasos(TipoFase::DictamenImss, "CORP 03", &ev_c3, false, false);
        assert_eq!(en_c3.len(), 3);
        assert_eq!(en_c3[1], EstadoFase { nombre: "CORP 02", estado: EstadoPaso::Realizada, fecha: Some(ts(14)) });
        assert_eq!(en_c3[2], EstadoFase { nombre: "CORP 03", estado: EstadoPaso::Actual, fecha: Some(ts(14)) });
    }

    #[test]
    fn crear_revision_fija_fases_iniciales_y_guarda_analista_en_historial() {
        let _lock = LOCK_SESION.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = GuardiaAnalista;

        let mut c = conectar();
        let id_ana: Uuid = c
            .query_one("INSERT INTO analistas (nombre) VALUES ('ANA FASES') RETURNING id", &[])
            .unwrap()
            .get(0);
        fijar_analista_actual(Some(Analista { id: id_ana, nombre: "ANA FASES".to_string() }));
        registrar_analista_en_base(&mut *c, Some(id_ana)).unwrap();

        let id_rp = crear_rp(&mut c, "INI", "Y5839210104");
        let creada = create_revision(
            &mut c,
            &RevisionItem {
                id_registro_patronal: id_rp.to_string(),
                nombre: "REV INICIO".to_string(),
                ..Default::default()
            },
        )
        .expect("crear revisión");

        assert_eq!(creada.estatus, "INICIADA");
        assert_eq!(creada.estatus_imss, "CORP 01");
        assert!(creada.id_estatus.is_some());
        assert!(creada.id_estatus_imss.is_some());

        let rev_id = Uuid::parse_str(&creada.id).unwrap();
        let hist = historial(&mut *c, rev_id).expect("leer historial");
        assert_eq!(hist.len(), 2);
        assert!(hist.iter().any(|e| e.tipo == TipoFase::Revision && e.estatus == "INICIADA" && e.movimiento == MOVIMIENTO_INICIO && e.analista.as_deref() == Some("ANA FASES")));
        assert!(hist.iter().any(|e| e.tipo == TipoFase::DictamenImss && e.estatus == "CORP 01" && e.movimiento == MOVIMIENTO_INICIO && e.analista.as_deref() == Some("ANA FASES")));

        // Estatus viejo en alta (p. ej. desde un lote): se mapea a su fase canónica equivalente.
        let con_viejo = create_revision(
            &mut c,
            &RevisionItem {
                id_registro_patronal: id_rp.to_string(),
                nombre: "REV LOTE".to_string(),
                estatus: "EN PROCESO".to_string(),
                ..Default::default()
            },
        )
        .expect("crear revisión con estatus viejo");
        assert_eq!(con_viejo.estatus, "EN REVISIÓN");
        assert_eq!(con_viejo.estatus_imss, "CORP 01");
    }

    #[test]
    fn avanzar_regresar_prorroga_y_update_revision() {
        // El analista en sesión es global: otra prueba no debe cambiarlo mientras corre esta.
        let _lock = LOCK_SESION.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = GuardiaAnalista;
        fijar_analista_actual(None);
        let mut c = conectar();
        let id_rp = crear_rp(&mut c, "MOV", "Y5839210105");
        let mut item = create_revision(
            &mut c,
            &RevisionItem {
                id_registro_patronal: id_rp.to_string(),
                nombre: "REV FLUJO".to_string(),
                ..Default::default()
            },
        )
        .expect("crear revisión");
        let rev_id = Uuid::parse_str(&item.id).unwrap();

        // Avances de REVISION de una en una.
        let e1 = avanzar(&mut c, rev_id, TipoFase::Revision, "INICIADA").expect("INICIADA -> EN REVISIÓN");
        assert_eq!(e1.estatus, "EN REVISIÓN");
        assert_eq!(e1.estatus_anterior.as_deref(), Some("INICIADA"));
        assert_eq!(e1.movimiento, MOVIMIENTO_AVANCE);

        // Fase esperada incorrecta falla con mensaje claro.
        let err_esp = avanzar(&mut c, rev_id, TipoFase::Revision, "INICIADA").unwrap_err();
        assert!(err_esp.contains("ya cambió"), "{err_esp}");

        let e2 = avanzar(&mut c, rev_id, TipoFase::Revision, "EN REVISIÓN").expect("EN REVISIÓN -> FINALIZADA");
        assert_eq!(e2.estatus, "FINALIZADA");
        assert!(avanzar(&mut c, rev_id, TipoFase::Revision, "FINALIZADA").is_err(), "no hay fase siguiente");

        // Retrocesos conservados en historial.
        let r1 = regresar(&mut c, rev_id, TipoFase::Revision, "FINALIZADA").expect("FINALIZADA -> EN REVISIÓN");
        assert_eq!(r1.estatus, "EN REVISIÓN");
        assert_eq!(r1.movimiento, MOVIMIENTO_RETROCESO);
        let r2 = regresar(&mut c, rev_id, TipoFase::Revision, "EN REVISIÓN").expect("EN REVISIÓN -> INICIADA");
        assert_eq!(r2.estatus, "INICIADA");
        assert!(regresar(&mut c, rev_id, TipoFase::Revision, "INICIADA").is_err(), "no hay fase anterior");

        // Dictamen IMSS: CORP 03 requiere prórroga.
        let d1 = avanzar(&mut c, rev_id, TipoFase::DictamenImss, "CORP 01").expect("CORP 01 -> CORP 02");
        assert_eq!(d1.estatus, "CORP 02");
        let err_pror = avanzar(&mut c, rev_id, TipoFase::DictamenImss, "CORP 02").unwrap_err();
        assert!(err_pror.contains("prórroga"), "{err_pror}");

        // Activar prórroga e intentar cambiar estatus vía update_revision (debe ignorar los estatus).
        item.pidio_prorroga = true;
        item.estatus = "FINALIZADA".to_string();
        item.id_estatus = None;
        let actualizada = update_revision(&mut c, &item).expect("activar prórroga");
        assert_eq!(actualizada.estatus, "INICIADA", "update_revision no debe modificar id_estatus");
        assert_eq!(actualizada.estatus_imss, "CORP 02", "update_revision no debe modificar id_estatus_imss");

        let d2 = avanzar(&mut c, rev_id, TipoFase::DictamenImss, "CORP 02").expect("CORP 02 -> CORP 03");
        assert_eq!(d2.estatus, "CORP 03");

        // No se puede quitar la prórroga mientras el dictamen siga en CORP 03.
        let mut sin_pror = actualizada.clone();
        sin_pror.pidio_prorroga = false;
        let err_quitar = update_revision(&mut c, &sin_pror).unwrap_err();
        assert!(err_quitar.contains("CORP 03"), "{err_quitar}");

        // Tras regresar a CORP 02 ya se puede quitar la prórroga.
        regresar(&mut c, rev_id, TipoFase::DictamenImss, "CORP 03").expect("CORP 03 -> CORP 02");
        update_revision(&mut c, &sin_pror).expect("quitar prórroga tras regresar a CORP 02");

        // El historial conserva todos los movimientos (2 INICIO + 4 REVISION + 3 DICTAMEN_IMSS).
        let hist = historial(&mut *c, rev_id).unwrap();
        assert_eq!(hist.len(), 9);

        // fetch_revisiones_by_rp refleja los estatus vigentes.
        let lista = fetch_revisiones_by_rp(&mut c, &id_rp.to_string()).unwrap();
        assert_eq!(lista.len(), 1);
        assert_eq!(lista[0].estatus, "INICIADA");
        assert_eq!(lista[0].estatus_imss, "CORP 02");
    }

    #[test]
    fn historial_de_rp_agrupa_varias_revisiones_en_una_sola_consulta() {
        // El analista en sesión es global: otra prueba no debe cambiarlo mientras corre esta.
        let _lock = LOCK_SESION.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = GuardiaAnalista;
        fijar_analista_actual(None);
        let mut c = conectar();
        let rp1 = crear_rp(&mut c, "RP1", "Y5839210106");
        let rp2 = crear_rp(&mut c, "RP2", "Y5839210107");

        let r1 = create_revision(
            &mut c,
            &RevisionItem {
                id_registro_patronal: rp1.to_string(),
                nombre: "REV A".to_string(),
                ..Default::default()
            },
        )
        .unwrap();
        let r2 = create_revision(
            &mut c,
            &RevisionItem {
                id_registro_patronal: rp1.to_string(),
                nombre: "REV B".to_string(),
                ..Default::default()
            },
        )
        .unwrap();
        let r_otro = create_revision(
            &mut c,
            &RevisionItem {
                id_registro_patronal: rp2.to_string(),
                nombre: "REV C".to_string(),
                ..Default::default()
            },
        )
        .unwrap();

        let id1 = Uuid::parse_str(&r1.id).unwrap();
        let id2 = Uuid::parse_str(&r2.id).unwrap();
        let id_otro = Uuid::parse_str(&r_otro.id).unwrap();
        avanzar(&mut c, id1, TipoFase::Revision, "INICIADA").unwrap();
        avanzar(&mut c, id2, TipoFase::DictamenImss, "CORP 01").unwrap();

        let mapa = historial_de_rp(&mut *c, rp1).expect("historial por RP");
        assert_eq!(mapa.len(), 2);
        assert_eq!(mapa.get(&id1).map(Vec::len), Some(3));
        assert_eq!(mapa.get(&id2).map(Vec::len), Some(3));
        assert!(!mapa.contains_key(&id_otro));
    }

    #[test]
    fn permiso_local_bloquea_cambio_de_fase_en_revision_ajena() {
        // El analista en sesión es global: otra prueba no debe cambiarlo mientras corre esta.
        let _lock = LOCK_SESION.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = GuardiaAnalista;
        fijar_analista_actual(None);
        let mut c = conectar();
        let a: Uuid = c
            .query_one("INSERT INTO analistas (nombre) VALUES ('DUENO FASES') RETURNING id", &[])
            .unwrap()
            .get(0);
        let b: Uuid = c
            .query_one("INSERT INTO analistas (nombre) VALUES ('AJENO FASES') RETURNING id", &[])
            .unwrap()
            .get(0);
        let id_rp = crear_rp(&mut c, "PERM", "Y5839210108");

        registrar_analista_en_base(&mut *c, Some(a)).unwrap();
        let rev = create_revision(
            &mut c,
            &RevisionItem {
                id_registro_patronal: id_rp.to_string(),
                nombre: "REV DE A".to_string(),
                ..Default::default()
            },
        )
        .unwrap();
        let rev_id = Uuid::parse_str(&rev.id).unwrap();

        // Como analista B sin permiso: los disparadores locales bloquean la edición y el historial.
        registrar_analista_en_base(&mut *c, Some(b)).unwrap();
        let err = avanzar(&mut c, rev_id, TipoFase::Revision, "INICIADA").unwrap_err();
        assert!(err.contains("SOLO_LECTURA"), "{err}");

        let id_est = Uuid::parse_str(rev.id_estatus.as_deref().unwrap()).unwrap();
        let err_ins = c
            .execute(
                "INSERT INTO revisiones_fases (id_revision, tipo, id_estatus, movimiento) VALUES ($1, 'REVISION', $2, 'AVANCE')",
                &[&rev_id, &id_est],
            )
            .unwrap_err()
            .to_string();
        assert!(err_ins.contains("SOLO_LECTURA"), "{err_ins}");
    }
}
