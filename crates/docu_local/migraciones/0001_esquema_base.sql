-- Esquema SQLite local de DocUpload. GENERADO por scripts/servidor/generar_esquema_sqlite.py
-- a partir del esquema del servidor central. No editar a mano: regenerar.

CREATE TABLE IF NOT EXISTS analistas (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    nombre TEXT NOT NULL,
    activo INTEGER NOT NULL DEFAULT 1,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    usuario_pg TEXT,
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE UNIQUE INDEX IF NOT EXISTS analistas_nombre_key ON analistas(nombre);
CREATE UNIQUE INDEX IF NOT EXISTS uq_analistas_usuario_pg ON analistas(usuario_pg) WHERE (usuario_pg IS NOT NULL);

CREATE TABLE IF NOT EXISTS clases (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    nombre TEXT NOT NULL,
    descripcion TEXT NOT NULL,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_clases_nombre ON clases(nombre);

CREATE TABLE IF NOT EXISTS fracciones (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    codigo TEXT NOT NULL,
    actividad TEXT NOT NULL,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_fracciones_codigo ON fracciones(codigo);

CREATE TABLE IF NOT EXISTS clasificaciones_registros_patronales (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_clase BLOB NOT NULL,
    id_fraccion BLOB NOT NULL,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (id_clase) REFERENCES clases(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_fraccion) REFERENCES fracciones(id) ON UPDATE CASCADE ON DELETE CASCADE
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_clasificacion_riesgos_id_clase_id_fraccion ON clasificaciones_registros_patronales(id_clase, id_fraccion);

CREATE TABLE IF NOT EXISTS regimenes_fiscales (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    clave TEXT NOT NULL,
    nombre TEXT NOT NULL,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_regimenes_fiscales_clave ON regimenes_fiscales(clave);

CREATE TABLE IF NOT EXISTS tipos_personas (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    tipo TEXT NOT NULL,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_tipos_personas_tipo ON tipos_personas(tipo);

CREATE TABLE IF NOT EXISTS clasificaciones_clientes (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_regimen_fiscal BLOB NOT NULL,
    id_tipo_persona BLOB NOT NULL,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (id_regimen_fiscal) REFERENCES regimenes_fiscales(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_tipo_persona) REFERENCES tipos_personas(id) ON UPDATE CASCADE ON DELETE CASCADE
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_crps_id_regimen_fiscal_id_tipo_persona ON clasificaciones_clientes(id_regimen_fiscal, id_tipo_persona);

CREATE TABLE IF NOT EXISTS clientes (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_clasificacion_cliente BLOB,
    nombre TEXT NOT NULL,
    razon_social TEXT,
    rfc TEXT,
    curp TEXT,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    representante_legal TEXT,
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (id_clasificacion_cliente) REFERENCES clasificaciones_clientes(id) ON UPDATE CASCADE ON DELETE CASCADE
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_clientes_curp ON clientes(curp);
CREATE UNIQUE INDEX IF NOT EXISTS uq_clientes_nombre ON clientes(nombre);
CREATE UNIQUE INDEX IF NOT EXISTS uq_clientes_rfc ON clientes(rfc);

CREATE TABLE IF NOT EXISTS entidades_federativas (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    nombre TEXT NOT NULL,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);

CREATE TABLE IF NOT EXISTS delegaciones (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    clave TEXT NOT NULL,
    nombre TEXT NOT NULL,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_delegaciones_clave ON delegaciones(clave);

CREATE TABLE IF NOT EXISTS subdelegaciones (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    clave TEXT NOT NULL,
    nombre TEXT NOT NULL,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_subdelegaciones_clave ON subdelegaciones(clave);

CREATE TABLE IF NOT EXISTS rel_delegacion_subdelegacion (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_delegacion BLOB,
    id_subdelegacion BLOB,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (id_delegacion) REFERENCES delegaciones(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_subdelegacion) REFERENCES subdelegaciones(id) ON UPDATE CASCADE ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_rel_del_sub_id_del ON rel_delegacion_subdelegacion(id_delegacion);
CREATE INDEX IF NOT EXISTS idx_rel_del_sub_id_subdel ON rel_delegacion_subdelegacion(id_subdelegacion);

CREATE TABLE IF NOT EXISTS registros_patronales (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_cliente BLOB NOT NULL,
    id_clasificacion_regimen_persona BLOB,
    registro TEXT NOT NULL,
    actividad TEXT,
    domicilio TEXT,
    codigo_postal TEXT,
    entidad TEXT,
    area_geografica TEXT,
    delegacion TEXT,
    subdelegacion TEXT,
    prima_riesgo REAL,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    codigo_delegacion TEXT,
    codigo_subdelegacion TEXT,
    id_rel_del_sub BLOB,
    id_entidad_federativa BLOB,
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (id_clasificacion_regimen_persona) REFERENCES clasificaciones_registros_patronales(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_cliente) REFERENCES clientes(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_rel_del_sub) REFERENCES rel_delegacion_subdelegacion(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_entidad_federativa) REFERENCES entidades_federativas(id) ON UPDATE CASCADE ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_registros_patronales_id_cliente ON registros_patronales(id_cliente);
CREATE INDEX IF NOT EXISTS idx_registros_patronales_id_entidad_fed ON registros_patronales(id_entidad_federativa);
CREATE INDEX IF NOT EXISTS idx_registros_patronales_id_rel_del_sub ON registros_patronales(id_rel_del_sub);
CREATE INDEX IF NOT EXISTS idx_registros_patronales_registro ON registros_patronales(registro);
CREATE UNIQUE INDEX IF NOT EXISTS uq_registros_patronales_id_cliente_registro ON registros_patronales(id_cliente, registro);
CREATE UNIQUE INDEX IF NOT EXISTS uq_registros_patronales_id_rel_del_sub ON registros_patronales(id, id_rel_del_sub);

CREATE TABLE IF NOT EXISTS tipos_conceptos (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    nombre TEXT NOT NULL,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_tipos_conceptos_nombre ON tipos_conceptos(nombre);

CREATE TABLE IF NOT EXISTS conceptos (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_tipo_concepto BLOB NOT NULL,
    tipo TEXT NOT NULL,
    nombre TEXT NOT NULL,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (id_tipo_concepto) REFERENCES tipos_conceptos(id) ON UPDATE CASCADE ON DELETE CASCADE
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_conceptos_id_tipo_concepto_tipo ON conceptos(id_tipo_concepto, tipo);

CREATE TABLE IF NOT EXISTS estatus (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    nombre TEXT NOT NULL,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_estatus_nombre ON estatus(nombre);

CREATE TABLE IF NOT EXISTS revisiones (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_registro_patronal BLOB NOT NULL,
    id_concepto_diferencia BLOB,
    id_estatus_imss BLOB,
    id_estatus BLOB,
    nombre TEXT,
    folio TEXT,
    fecha_entrega_imss TEXT,
    fecha_aprobacion_imss TEXT,
    fecha_maxima_aprobacion_imss TEXT,
    fecha_maxima_entrega_revision TEXT,
    fecha_maxima_entrega_imss TEXT,
    fecha_entrega_revision TEXT,
    fecha_aprobacion_prorroga TEXT,
    fecha_entrega_con_prorroga TEXT,
    pidio_prorroga INTEGER,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    periodo_inicio TEXT,
    periodo_fin TEXT,
    created_by BLOB,
    id_analista_responsable BLOB,
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    fecha_notificacion_invitacion TEXT,
    fecha_solicitud_prorroga TEXT,
    fecha_notificacion_complementaria TEXT,
    fecha_entrega_complementaria TEXT,
    fecha_notificacion_diferencias TEXT,
    fecha_respuesta_diferencias TEXT,
    fecha_conclusion_imss TEXT,
    fecha_notificacion_no_validacion TEXT,
    fecha_entrega_retomar TEXT,
    correccion_espontanea INTEGER,
    FOREIGN KEY (id_concepto_diferencia) REFERENCES conceptos(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_estatus) REFERENCES estatus(id) ON UPDATE CASCADE ON DELETE RESTRICT,
    FOREIGN KEY (id_estatus_imss) REFERENCES estatus(id) ON UPDATE CASCADE ON DELETE RESTRICT,
    FOREIGN KEY (id_registro_patronal) REFERENCES registros_patronales(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (created_by) REFERENCES analistas(id) ON UPDATE CASCADE ON DELETE SET NULL,
    FOREIGN KEY (id_analista_responsable) REFERENCES analistas(id) ON UPDATE CASCADE ON DELETE SET NULL
);
CREATE INDEX IF NOT EXISTS idx_revisiones_id_concepto_diferencia ON revisiones(id_concepto_diferencia);
CREATE INDEX IF NOT EXISTS idx_revisiones_id_registro_patronal ON revisiones(id_registro_patronal);
CREATE UNIQUE INDEX IF NOT EXISTS uq_revisiones_id_registro_patronal_folio ON revisiones(id_registro_patronal, folio);
CREATE UNIQUE INDEX IF NOT EXISTS uq_revisiones_id_registro_patronal_nombre ON revisiones(id_registro_patronal, nombre);

CREATE TABLE IF NOT EXISTS alertas (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    tipo TEXT NOT NULL,
    id_analista_destino BLOB,
    id_analista_autor BLOB,
    id_revision BLOB,
    id_registro_patronal BLOB,
    resumen TEXT NOT NULL,
    detalle TEXT,
    leida INTEGER NOT NULL DEFAULT 0,
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (id_analista_autor) REFERENCES analistas(id) ON UPDATE CASCADE ON DELETE SET NULL,
    FOREIGN KEY (id_analista_destino) REFERENCES analistas(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_registro_patronal) REFERENCES registros_patronales(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_revision) REFERENCES revisiones(id) ON UPDATE CASCADE ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_alertas_destino_no_leidas ON alertas(id_analista_destino) WHERE (NOT leida);

CREATE TABLE IF NOT EXISTS archivos_cedulas (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_registro_patronal BLOB NOT NULL,
    id_revision_carga BLOB,
    sha256 TEXT NOT NULL,
    nombre_original TEXT NOT NULL,
    rustfs_key TEXT,
    tipo TEXT NOT NULL,
    anio_periodo INTEGER NOT NULL,
    mes_periodo_int INTEGER NOT NULL,
    paginas INTEGER,
    trabajadores INTEGER,
    estado TEXT NOT NULL DEFAULT 'STAGED',
    reemplazado_por BLOB,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    staging_key TEXT,
    created_by BLOB,
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (created_by) REFERENCES analistas(id) ON UPDATE CASCADE ON DELETE SET NULL,
    FOREIGN KEY (id_registro_patronal) REFERENCES registros_patronales(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_revision_carga) REFERENCES revisiones(id) ON UPDATE CASCADE ON DELETE SET NULL,
    FOREIGN KEY (reemplazado_por) REFERENCES archivos_cedulas(id) ON UPDATE CASCADE ON DELETE SET NULL
);
CREATE INDEX IF NOT EXISTS idx_archivos_cedulas_rp_periodo ON archivos_cedulas(id_registro_patronal, anio_periodo, mes_periodo_int) WHERE ((estado)= 'ACTIVO');
CREATE INDEX IF NOT EXISTS idx_archivos_cedulas_staged ON archivos_cedulas(created_at) WHERE ((estado)= 'STAGED');
CREATE UNIQUE INDEX IF NOT EXISTS uq_archivos_cedulas_rp_sha ON archivos_cedulas(id_registro_patronal, sha256);

CREATE TABLE IF NOT EXISTS cfdis (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    version_cfdi TEXT,
    fecha_emision TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    numero_certificado TEXT,
    moneda TEXT,
    tipo_comprobante TEXT,
    exportacion TEXT,
    metodo_pago TEXT,
    serie TEXT,
    folio TEXT,
    lugar_expedicion TEXT,
    subtotal REAL,
    descuento REAL,
    total REAL,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);

CREATE TABLE IF NOT EXISTS conceptos_cfdis (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    clave_prod_serv TEXT,
    clave_unidad TEXT,
    descripcion TEXT,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);

CREATE TABLE IF NOT EXISTS contratos (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_cfdi BLOB NOT NULL,
    domicilio_fiscal TEXT,
    regimen_fiscal TEXT,
    uso_cfdi TEXT,
    fecha_inicio_relacion_laboral TEXT,
    antiguedad INTEGER,
    cod_antiguedad TEXT,
    tipo_contrato TEXT,
    es_sindicalizado INTEGER,
    tipo_jornada TEXT,
    tipo_regimen TEXT,
    num_empleado TEXT,
    departamento TEXT,
    puesto TEXT,
    riesgo_puesto TEXT,
    periodicidad_pago TEXT,
    clave_entidad_federativa TEXT,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (id_cfdi) REFERENCES cfdis(id) ON UPDATE CASCADE ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_contratos_id_cfdi ON contratos(id_cfdi);

CREATE TABLE IF NOT EXISTS empleados (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_cliente BLOB NOT NULL,
    nombre TEXT,
    rfc TEXT,
    curp TEXT,
    nss TEXT,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    esta_activo INTEGER,
    clave_ubicacion TEXT,
    pensionado TEXT,
    estado_manual INTEGER NOT NULL DEFAULT 0,
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (id_cliente) REFERENCES clientes(id) ON UPDATE CASCADE ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_empleados_cliente_curp ON empleados(id_cliente, curp);
CREATE INDEX IF NOT EXISTS idx_empleados_cliente_nombre ON empleados(id_cliente, nombre);
CREATE INDEX IF NOT EXISTS idx_empleados_cliente_nss ON empleados(id_cliente, nss);
CREATE INDEX IF NOT EXISTS idx_empleados_cliente_rfc ON empleados(id_cliente, rfc);
CREATE INDEX IF NOT EXISTS idx_empleados_curp ON empleados(curp);
CREATE INDEX IF NOT EXISTS idx_empleados_id_cliente ON empleados(id_cliente);
CREATE INDEX IF NOT EXISTS idx_empleados_nombre ON empleados(nombre);
CREATE INDEX IF NOT EXISTS idx_empleados_nss ON empleados(nss);
CREATE INDEX IF NOT EXISTS idx_empleados_rfc ON empleados(rfc);
CREATE UNIQUE INDEX IF NOT EXISTS uq_empleados_cliente_nss ON empleados(id_cliente, nss) WHERE ((nss IS NOT NULL) AND (trim((nss)) <> ''));

CREATE TABLE IF NOT EXISTS liquidaciones (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_empleado BLOB NOT NULL,
    mes_periodo TEXT,
    anio_periodo INTEGER,
    nombre_archivo TEXT,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    id_registro_patronal BLOB NOT NULL,
    mes_periodo_int INTEGER,
    id_archivo BLOB,
    origen TEXT,
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (id_empleado) REFERENCES empleados(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_registro_patronal) REFERENCES registros_patronales(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_archivo) REFERENCES archivos_cedulas(id) ON UPDATE CASCADE ON DELETE SET NULL
);
CREATE INDEX IF NOT EXISTS idx_liquidaciones_emp_rp ON liquidaciones(id_empleado, id_registro_patronal);
CREATE INDEX IF NOT EXISTS idx_liquidaciones_empleado ON liquidaciones(id_empleado);
CREATE INDEX IF NOT EXISTS idx_liquidaciones_id_rp ON liquidaciones(id_registro_patronal);
CREATE INDEX IF NOT EXISTS idx_liquidaciones_rp_periodo ON liquidaciones(id_registro_patronal, anio_periodo, mes_periodo);
CREATE INDEX IF NOT EXISTS idx_liquidaciones_rp_periodo_int ON liquidaciones(id_registro_patronal, anio_periodo, mes_periodo_int);
CREATE UNIQUE INDEX IF NOT EXISTS uq_liquidaciones_rp_emp_periodo ON liquidaciones(IFNULL(id_registro_patronal, '∅'), IFNULL(id_empleado, '∅'), IFNULL(anio_periodo, '∅'), IFNULL(mes_periodo_int, '∅'));

CREATE TABLE IF NOT EXISTS detalles_liquidaciones (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_liquidacion BLOB NOT NULL,
    clave TEXT,
    fecha TEXT,
    dias INTEGER,
    sdi REAL,
    lic REAL,
    inc REAL,
    aus REAL,
    cf REAL,
    exc_pat REAL,
    exc_obr REAL,
    pd_pat REAL,
    pd_obr REAL,
    gmp_pat REAL,
    gmp_obr REAL,
    rt REAL,
    iv_pat REAL,
    iv_obr REAL,
    gps REAL,
    patronal REAL,
    obrera REAL,
    subtotal REAL,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (id_liquidacion) REFERENCES liquidaciones(id) ON UPDATE CASCADE ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_detalles_liq_id_clave_fecha ON detalles_liquidaciones(id_liquidacion, clave, fecha);
CREATE INDEX IF NOT EXISTS idx_detalles_liquidaciones_id_liquidacion ON detalles_liquidaciones(id_liquidacion);

CREATE TABLE IF NOT EXISTS nominas (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_cfdi BLOB NOT NULL,
    id_revision BLOB,
    id_empleado BLOB NOT NULL,
    version_nomina TEXT,
    tipo_nomina TEXT,
    fecha_pago TEXT,
    fecha_inicial_pago TEXT,
    fecha_final_pago TEXT,
    num_dias_pagados REAL,
    total_sueldos REAL,
    total_gravado REAL,
    total_exento REAL,
    total_otras_deducciones REAL,
    total_impuestos_retenidos REAL,
    salario_base_cotizacion_aportacion REAL,
    salario_diario_integrado REAL,
    salario_diario_calculado REAL,
    salario_base_cotizacion_aportacion_calculado REAL,
    salario_diario_integrado_calculado REAL,
    timbre_version TEXT,
    timbre_numero_cert_sat TEXT,
    timbre_rfc_proveedor_cert TEXT,
    timbre_uuid BLOB,
    timbre_fecha TEXT,
    nombre_archivo TEXT,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    id_registro_patronal BLOB NOT NULL,
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (id_cfdi) REFERENCES cfdis(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_empleado) REFERENCES empleados(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_revision) REFERENCES revisiones(id) ON UPDATE CASCADE ON DELETE SET NULL,
    FOREIGN KEY (id_registro_patronal) REFERENCES registros_patronales(id) ON UPDATE CASCADE ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_nominas_emp_fecha ON nominas(id_empleado, fecha_pago DESC);
CREATE INDEX IF NOT EXISTS idx_nominas_emp_rev ON nominas(id_empleado, id_revision);
CREATE INDEX IF NOT EXISTS idx_nominas_emp_rp ON nominas(id_empleado, id_registro_patronal);
CREATE INDEX IF NOT EXISTS idx_nominas_id_cfdi ON nominas(id_cfdi);
CREATE INDEX IF NOT EXISTS idx_nominas_id_empleado ON nominas(id_empleado);
CREATE INDEX IF NOT EXISTS idx_nominas_id_registro_patronal ON nominas(id_registro_patronal);
CREATE INDEX IF NOT EXISTS idx_nominas_id_revision ON nominas(id_revision);
CREATE UNIQUE INDEX IF NOT EXISTS uq_nominas_timbre_uuid ON nominas(timbre_uuid) WHERE (timbre_uuid IS NOT NULL);

CREATE TABLE IF NOT EXISTS detalles_nominas (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_nomina BLOB NOT NULL,
    id_concepto BLOB NOT NULL,
    clave TEXT NOT NULL,
    concepto TEXT NOT NULL,
    importe_gravado REAL,
    importe_exento REAL,
    importe REAL,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (id_concepto) REFERENCES conceptos(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_nomina) REFERENCES nominas(id) ON UPDATE CASCADE ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_detalles_nominas_id_concepto ON detalles_nominas(id_concepto);
CREATE INDEX IF NOT EXISTS idx_detalles_nominas_id_nomina ON detalles_nominas(id_nomina);

CREATE TABLE IF NOT EXISTS empleados_duplicados_descartados (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_cliente BLOB NOT NULL,
    id_empleado_a BLOB NOT NULL,
    id_empleado_b BLOB NOT NULL,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (id_cliente) REFERENCES clientes(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_empleado_a) REFERENCES empleados(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_empleado_b) REFERENCES empleados(id) ON UPDATE CASCADE ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_empleados_duplicados_descartados_cliente ON empleados_duplicados_descartados(id_cliente);
CREATE UNIQUE INDEX IF NOT EXISTS uq_empleados_duplicados_descartados ON empleados_duplicados_descartados(id_empleado_a, id_empleado_b);

CREATE TABLE IF NOT EXISTS empleados_nss_equivalencias (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_cliente BLOB NOT NULL,
    nss_alterno TEXT NOT NULL,
    id_empleado BLOB NOT NULL,
    motivo TEXT,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (id_cliente) REFERENCES clientes(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_empleado) REFERENCES empleados(id) ON UPDATE CASCADE ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_empleados_nss_equivalencias_empleado ON empleados_nss_equivalencias(id_empleado);
CREATE UNIQUE INDEX IF NOT EXISTS uq_empleados_nss_equivalencias_cliente_nss ON empleados_nss_equivalencias(id_cliente, nss_alterno);

CREATE TABLE IF NOT EXISTS exportaciones_reportes (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_revision BLOB NOT NULL,
    tipo TEXT NOT NULL,
    version INTEGER NOT NULL,
    sha256 TEXT NOT NULL,
    rustfs_key TEXT NOT NULL,
    resumen TEXT,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (id_revision) REFERENCES revisiones(id) ON UPDATE CASCADE ON DELETE CASCADE
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_export_rev_tipo_version ON exportaciones_reportes(id_revision, tipo, version);

CREATE TABLE IF NOT EXISTS imss_inhabiles (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    fecha TEXT NOT NULL,
    dia TEXT NOT NULL,
    motivo TEXT NOT NULL,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    es_sistema INTEGER DEFAULT 0,
    creado_sistema INTEGER DEFAULT 1,
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_imss_inhabiles_fecha ON imss_inhabiles(fecha);

CREATE TABLE IF NOT EXISTS lista_conceptos_cfdis (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_cfdi BLOB,
    id_concepto_cfdi BLOB,
    cantidad INTEGER,
    valor_unitario REAL,
    importe REAL,
    descuento REAL,
    objeto_imp TEXT,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (id_cfdi) REFERENCES cfdis(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_concepto_cfdi) REFERENCES conceptos_cfdis(id) ON UPDATE CASCADE ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_lista_conceptos_cfdis_id_cfdi ON lista_conceptos_cfdis(id_cfdi);
CREATE INDEX IF NOT EXISTS idx_lista_conceptos_cfdis_id_concepto_cfdi ON lista_conceptos_cfdis(id_concepto_cfdi);

CREATE TABLE IF NOT EXISTS registros_obras (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_revision BLOB NOT NULL,
    id_registro_patronal BLOB NOT NULL,
    numero TEXT,
    clase TEXT,
    tipo_obra TEXT,
    fecha_inicio TEXT NOT NULL,
    fecha_fin TEXT NOT NULL,
    ubicacion TEXT,
    superficie_construido REAL,
    monto REAL,
    delegacion TEXT,
    subdelegacion TEXT,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    creado_usuario INTEGER DEFAULT 0,
    activa INTEGER NOT NULL DEFAULT 1,
    desactivada_at TEXT,
    created_by BLOB,
    updated_by BLOB,
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    fecha_registro_siroc TEXT,
    FOREIGN KEY (id_registro_patronal) REFERENCES registros_patronales(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_revision) REFERENCES revisiones(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (created_by) REFERENCES analistas(id) ON UPDATE CASCADE ON DELETE SET NULL,
    FOREIGN KEY (updated_by) REFERENCES analistas(id) ON UPDATE CASCADE ON DELETE SET NULL
);
CREATE INDEX IF NOT EXISTS idx_registros_obras_id_registro_patronal ON registros_obras(id_registro_patronal);
CREATE INDEX IF NOT EXISTS idx_registros_obras_id_revision ON registros_obras(id_revision);
CREATE INDEX IF NOT EXISTS idx_registros_obras_rev_activa ON registros_obras(id_revision) WHERE activa;
CREATE UNIQUE INDEX IF NOT EXISTS uq_registros_obras_id_revision_numero ON registros_obras(id_revision, numero);

CREATE TABLE IF NOT EXISTS reportes_liquidaciones (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_liquidacion BLOB,
    id_empleado BLOB NOT NULL,
    mes_periodo TEXT,
    anio_periodo INTEGER,
    nombre_archivo TEXT,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    id_registro_patronal BLOB NOT NULL,
    id_revision BLOB NOT NULL,
    mes_periodo_int INTEGER,
    estado TEXT NOT NULL DEFAULT 'ACTIVO',
    editado_usuario INTEGER NOT NULL DEFAULT 0,
    cedula_actualizada INTEGER NOT NULL DEFAULT 0,
    version INTEGER NOT NULL DEFAULT 0,
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (id_empleado) REFERENCES empleados(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_liquidacion) REFERENCES liquidaciones(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_revision) REFERENCES revisiones(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_registro_patronal) REFERENCES registros_patronales(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_revision) REFERENCES revisiones(id) ON UPDATE CASCADE ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_reportes_liquidaciones_empleado ON reportes_liquidaciones(id_empleado);
CREATE INDEX IF NOT EXISTS idx_reportes_liquidaciones_id_liq ON reportes_liquidaciones(id_liquidacion);
CREATE INDEX IF NOT EXISTS idx_reportes_liquidaciones_id_revision ON reportes_liquidaciones(id_revision);
CREATE INDEX IF NOT EXISTS idx_reportes_liquidaciones_id_rp ON reportes_liquidaciones(id_registro_patronal);
CREATE INDEX IF NOT EXISTS idx_reportes_liquidaciones_rp_emp ON reportes_liquidaciones(id_registro_patronal, id_empleado);
CREATE INDEX IF NOT EXISTS idx_reportes_liquidaciones_rp_periodo ON reportes_liquidaciones(id_registro_patronal, anio_periodo, mes_periodo);
CREATE INDEX IF NOT EXISTS idx_reportes_liquidaciones_rp_rev_periodo_int ON reportes_liquidaciones(id_registro_patronal, id_revision, anio_periodo, mes_periodo_int);
CREATE UNIQUE INDEX IF NOT EXISTS uq_rl_rev_emp_periodo ON reportes_liquidaciones(IFNULL(id_revision, '∅'), IFNULL(id_empleado, '∅'), IFNULL(anio_periodo, '∅'), IFNULL(mes_periodo_int, '∅'));

CREATE TABLE IF NOT EXISTS reportes_cambios (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_revision BLOB NOT NULL,
    id_reporte_liquidacion BLOB,
    lote_id BLOB NOT NULL,
    accion TEXT NOT NULL,
    antes TEXT,
    despues TEXT,
    usuario TEXT,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    deshecho_por BLOB,
    id_registro_obra BLOB,
    id_analista BLOB,
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (id_reporte_liquidacion) REFERENCES reportes_liquidaciones(id) ON UPDATE CASCADE ON DELETE SET NULL,
    FOREIGN KEY (id_analista) REFERENCES analistas(id) ON UPDATE CASCADE ON DELETE SET NULL,
    FOREIGN KEY (id_revision) REFERENCES revisiones(id) ON UPDATE CASCADE ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_reportes_cambios_lote ON reportes_cambios(lote_id);
CREATE INDEX IF NOT EXISTS idx_reportes_cambios_rev ON reportes_cambios(id_revision, created_at DESC);

CREATE TABLE IF NOT EXISTS reportes_detalles_liquidaciones (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_reporte_liquidacion BLOB NOT NULL,
    clave TEXT,
    fecha TEXT,
    dias INTEGER,
    sdi REAL,
    lic REAL,
    inc REAL,
    aus REAL,
    cf REAL,
    exc_pat REAL,
    exc_obr REAL,
    pd_pat REAL,
    pd_obr REAL,
    gmp_pat REAL,
    gmp_obr REAL,
    rt REAL,
    iv_pat REAL,
    iv_obr REAL,
    gps REAL,
    patronal REAL,
    obrera REAL,
    subtotal REAL,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    id_registro_obra BLOB,
    dias_registro_obra INTEGER,
    tiene_inconsistencia INTEGER NOT NULL DEFAULT 0,
    observacion_validacion TEXT,
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (id_reporte_liquidacion) REFERENCES reportes_liquidaciones(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_registro_obra) REFERENCES registros_obras(id) ON UPDATE CASCADE ON DELETE SET NULL
);
CREATE INDEX IF NOT EXISTS idx_reportes_detalles_liq_combo ON reportes_detalles_liquidaciones(id_reporte_liquidacion, id_registro_obra);
CREATE INDEX IF NOT EXISTS idx_reportes_detalles_liq_id_clave_fecha ON reportes_detalles_liquidaciones(id_reporte_liquidacion, clave, fecha);
CREATE INDEX IF NOT EXISTS idx_reportes_detalles_liq_id_obra ON reportes_detalles_liquidaciones(id_registro_obra);
CREATE INDEX IF NOT EXISTS idx_reportes_detalles_liq_id_rep ON reportes_detalles_liquidaciones(id_reporte_liquidacion);

CREATE TABLE IF NOT EXISTS reportes_nominas (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_nomina BLOB,
    id_revision BLOB,
    id_empleado BLOB NOT NULL,
    version_nomina TEXT,
    tipo_nomina TEXT,
    fecha_pago TEXT,
    fecha_inicial_pago TEXT,
    fecha_final_pago TEXT,
    num_dias_pagados REAL,
    total_sueldos REAL,
    total_gravado REAL,
    total_exento REAL,
    total_otras_deducciones REAL,
    total_impuestos_retenidos REAL,
    salario_base_cotizacion_aportacion REAL,
    salario_diario_integrado REAL,
    salario_diario_calculado REAL,
    salario_base_cotizacion_aportacion_calculado REAL,
    salario_diario_integrado_calculado REAL,
    timbre_version TEXT,
    timbre_numero_cert_sat TEXT,
    timbre_rfc_proveedor_cert TEXT,
    timbre_uuid BLOB,
    timbre_fecha TEXT,
    nombre_archivo TEXT,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    id_registro_patronal BLOB,
    estado TEXT NOT NULL DEFAULT 'ACTIVO',
    editado_usuario INTEGER NOT NULL DEFAULT 0,
    sintetica INTEGER NOT NULL DEFAULT 0,
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (id_empleado) REFERENCES empleados(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_nomina) REFERENCES nominas(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_revision) REFERENCES revisiones(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_registro_patronal) REFERENCES registros_patronales(id) ON UPDATE CASCADE ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_reportes_nominas_id_empleado ON reportes_nominas(id_empleado);
CREATE INDEX IF NOT EXISTS idx_reportes_nominas_id_nomina ON reportes_nominas(id_nomina);
CREATE INDEX IF NOT EXISTS idx_reportes_nominas_id_revision ON reportes_nominas(id_revision);
CREATE INDEX IF NOT EXISTS idx_reportes_nominas_id_rp ON reportes_nominas(id_registro_patronal);
CREATE INDEX IF NOT EXISTS idx_reportes_nominas_rev_estado ON reportes_nominas(id_revision, estado);
CREATE UNIQUE INDEX IF NOT EXISTS uq_reportes_nominas_rev_nomina ON reportes_nominas(id_revision, id_nomina) WHERE (id_nomina IS NOT NULL);

CREATE TABLE IF NOT EXISTS reportes_detalles_nominas (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_reporte_nomina BLOB NOT NULL,
    id_concepto BLOB NOT NULL,
    clave TEXT NOT NULL,
    concepto TEXT NOT NULL,
    importe_gravado REAL,
    importe_exento REAL,
    importe REAL,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (id_concepto) REFERENCES conceptos(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_reporte_nomina) REFERENCES reportes_nominas(id) ON UPDATE CASCADE ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_reportes_detalles_nom_rep ON reportes_detalles_nominas(id_reporte_nomina, id_concepto);
CREATE INDEX IF NOT EXISTS idx_reportes_detalles_nominas_id_rep ON reportes_detalles_nominas(id_reporte_nomina);

CREATE TABLE IF NOT EXISTS reportes_vinculaciones_obras_liquidaciones (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_registro_obra BLOB,
    id_reporte_liquidacion BLOB NOT NULL,
    dias_registro_obra INTEGER,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (id_registro_obra) REFERENCES registros_obras(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_reporte_liquidacion) REFERENCES reportes_liquidaciones(id) ON UPDATE CASCADE ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_reportes_vinc_obras_id_obra ON reportes_vinculaciones_obras_liquidaciones(id_registro_obra);
CREATE INDEX IF NOT EXISTS idx_reportes_vinc_obras_id_rep ON reportes_vinculaciones_obras_liquidaciones(id_reporte_liquidacion);

CREATE TABLE IF NOT EXISTS respaldo_depuracion (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    proceso TEXT NOT NULL,
    tabla TEXT NOT NULL,
    id_registro BLOB NOT NULL,
    id_sobreviviente BLOB,
    datos TEXT NOT NULL,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE INDEX IF NOT EXISTS idx_respaldo_depuracion_proceso ON respaldo_depuracion(proceso, tabla);

CREATE TABLE IF NOT EXISTS revisiones_fases (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_revision BLOB NOT NULL,
    tipo TEXT NOT NULL,
    id_estatus BLOB NOT NULL,
    id_estatus_anterior BLOB,
    movimiento TEXT NOT NULL,
    cambiado_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    id_analista BLOB,
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (id_analista) REFERENCES analistas(id) ON UPDATE CASCADE ON DELETE SET NULL,
    FOREIGN KEY (id_estatus_anterior) REFERENCES estatus(id) ON UPDATE CASCADE ON DELETE RESTRICT,
    FOREIGN KEY (id_estatus) REFERENCES estatus(id) ON UPDATE CASCADE ON DELETE RESTRICT,
    FOREIGN KEY (id_revision) REFERENCES revisiones(id) ON UPDATE CASCADE ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_revisiones_fases_rev_tipo_fecha ON revisiones_fases(id_revision, tipo, cambiado_at);

CREATE TABLE IF NOT EXISTS revisiones_permisos (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_revision BLOB NOT NULL,
    id_analista_dueno BLOB NOT NULL,
    id_analista_solicitante BLOB NOT NULL,
    tipo TEXT NOT NULL,
    estado TEXT NOT NULL DEFAULT 'PENDIENTE',
    vigencia_horas INTEGER,
    aprobado_at TEXT,
    expira_at TEXT,
    motivo TEXT,
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inicia_at TEXT,
    revocado_at TEXT,
    id_registro_obra BLOB,
    FOREIGN KEY (id_analista_dueno) REFERENCES analistas(id) ON UPDATE CASCADE ON DELETE NO ACTION,
    FOREIGN KEY (id_analista_solicitante) REFERENCES analistas(id) ON UPDATE CASCADE ON DELETE NO ACTION,
    FOREIGN KEY (id_registro_obra) REFERENCES registros_obras(id) ON UPDATE CASCADE ON DELETE SET NULL,
    FOREIGN KEY (id_revision) REFERENCES revisiones(id) ON UPDATE CASCADE ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_revisiones_permisos_revision ON revisiones_permisos(id_revision, estado);

CREATE TABLE IF NOT EXISTS subdelegacion (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);

CREATE TABLE IF NOT EXISTS vinculaciones_obras_liquidaciones (
    id BLOB PRIMARY KEY NOT NULL DEFAULT (unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || hex(randomblob(6)))),
    id_registro_obra BLOB NOT NULL,
    id_liquidacion BLOB NOT NULL,
    dias_registro_obra INTEGER,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    inserted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    FOREIGN KEY (id_liquidacion) REFERENCES liquidaciones(id) ON UPDATE CASCADE ON DELETE CASCADE,
    FOREIGN KEY (id_registro_obra) REFERENCES registros_obras(id) ON UPDATE CASCADE ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_vinculaciones_obras_id_liq ON vinculaciones_obras_liquidaciones(id_liquidacion);
CREATE INDEX IF NOT EXISTS idx_vinculaciones_obras_id_obra ON vinculaciones_obras_liquidaciones(id_registro_obra);
CREATE UNIQUE INDEX IF NOT EXISTS uq_vol_liq_obra_id ON vinculaciones_obras_liquidaciones(id_liquidacion, id_registro_obra);
