-- Tablas locales de sincronización y de la bóveda (secciones 8.3 y 10.2). No se sincronizan como tablas.

-- Estado clave/valor: dispositivo, cursor de bajada, hidratación, última sincronización, marca de bajada.
CREATE TABLE IF NOT EXISTS sync_estado (
    clave TEXT PRIMARY KEY NOT NULL,
    valor TEXT
) WITHOUT ROWID;

-- Reloj lógico híbrido (10.1): milisegundos que nunca retroceden. HLC = printf('%015d', ms) || '-' || dispositivo.
CREATE TABLE IF NOT EXISTS sync_reloj (
    id          INTEGER PRIMARY KEY CHECK (id = 1),
    ms          INTEGER NOT NULL,
    dispositivo TEXT NOT NULL
);

-- Cola de salida llenada por los disparadores de captura.
CREATE TABLE IF NOT EXISTS sync_salida (
    seq          INTEGER PRIMARY KEY AUTOINCREMENT,
    tabla        TEXT NOT NULL,
    id           BLOB NOT NULL,
    op           TEXT NOT NULL CHECK (op IN ('INSERT','UPDATE','DELETE')),
    campos       TEXT,
    hlc          TEXT NOT NULL,
    estado       TEXT NOT NULL DEFAULT 'PENDIENTE' CHECK (estado IN ('PENDIENTE','ENVIADO','ERROR')),
    intentos     INTEGER NOT NULL DEFAULT 0,
    ultimo_error TEXT,
    inserted_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE INDEX IF NOT EXISTS idx_sync_salida_estado ON sync_salida(estado, seq);
CREATE INDEX IF NOT EXISTS idx_sync_salida_fila ON sync_salida(tabla, id);

-- Última versión conocida de cada campo. campo = '*' es la versión de la fila completa (alta);
-- la versión de un campo es la de su entrada propia o, si no tiene, la de '*'.
CREATE TABLE IF NOT EXISTS sync_versiones_campo (
    tabla TEXT NOT NULL,
    id    BLOB NOT NULL,
    campo TEXT NOT NULL,
    hlc   TEXT NOT NULL,
    PRIMARY KEY (tabla, id, campo)
) WITHOUT ROWID;

-- Índice local de RustFS (8.3).
CREATE TABLE IF NOT EXISTS vault_objects (
    id               BLOB PRIMARY KEY NOT NULL,
    s3_key           TEXT NOT NULL UNIQUE,
    categoria        TEXT NOT NULL,
    sha256           TEXT NOT NULL,
    size_bytes       INTEGER NOT NULL,
    nombre_original  TEXT NOT NULL,
    estado           TEXT NOT NULL DEFAULT 'ACTIVO' CHECK (estado IN ('STAGED','ACTIVO','TRASH','ELIMINADO')),
    trash_s3_key     TEXT,
    sync_state       TEXT NOT NULL DEFAULT 'PENDIENTE_SUBIDA'
                     CHECK (sync_state IN ('PENDIENTE_SUBIDA','SINCRONIZADO','PENDIENTE_TRASH','PENDIENTE_BORRADO','PENDIENTE_BAJADA','ERROR')),
    remote_synced_at TEXT,
    sync_attempts    INTEGER NOT NULL DEFAULT 0,
    last_sync_error  TEXT,
    local_present    INTEGER NOT NULL DEFAULT 1,
    last_accessed_at TEXT,
    inserted_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE INDEX IF NOT EXISTS idx_vault_objects_sync ON vault_objects(sync_state);

-- Alertas que el servidor genera para este analista (9.5); se bajan, no se suben (salvo `leida`).
-- (La tabla `alertas` sincronizada ya existe en el esquema base.)
