-- Servidor central DocUpload — paso 5: funciones de sincronización de dos vías (análisis v2, 10.4, 9.3–9.5).
-- Ejecutar con docu_admin_temporal (o un superusuario) contra firma_fiscal_acd, después de 02:
--   psql -h <host> -U docu_admin_temporal -d firma_fiscal_acd -f 05_funciones_sync.sql
-- Idempotente (CREATE OR REPLACE / IF NOT EXISTS). No borra datos.
--
-- Protocolo:
--   * Los equipos suben lotes con sync_aplicar_lote(dispositivo, lote) y bajan con sync_cambios_desde(...).
--   * HLC = lpad(ms, 15, '0') || '-' || dispositivo (32 hex). Se comparan como texto.
--   * LWW por campo: un campo se aplica solo si su HLC es mayor que la versión guardada (la del campo o, si no
--     tiene, la de la fila '*').
--   * Fusión por clave natural (9.4): si llega un alta cuya clave natural ya existe con otro id, gana el id del
--     servidor; se guarda en sync_fusiones y se responde {fusionado: id_servidor}. Las referencias a ids
--     fusionados se reescriben al llegar.
--   * Permisos (9.3): las tablas de revisión solo las edita el dueño o quien tenga permiso vigente según el HLC.
--   * Alertas (9.5): CAMBIO_AJENO, CONFLICTO_CAMPO, FUSION_AUTOMATICA, CARGA_EN_RP_COMPARTIDO, BORRADO_AJENO,
--     CAMBIO_RECHAZADO.
\set ON_ERROR_STOP on
BEGIN;
SET LOCAL ROLE docu_owner;

-- ---------------------------------------------------------------------------
-- 1. Tablas de apoyo
-- ---------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS public.sync_fusiones (
    tabla       varchar(63) NOT NULL,
    id_local    uuid NOT NULL,
    id_servidor uuid NOT NULL,
    dispositivo uuid,
    inserted_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (tabla, id_local)
);
CREATE INDEX IF NOT EXISTS idx_sync_fusiones_local ON public.sync_fusiones(id_local);

-- Claves naturales por tabla (9.4). Se prueban por prioridad; una clave aplica si todas sus columnas traen valor.
CREATE TABLE IF NOT EXISTS public.sync_claves_naturales (
    tabla     varchar(63) NOT NULL,
    prioridad smallint NOT NULL,
    columnas  text[] NOT NULL,
    PRIMARY KEY (tabla, prioridad)
);
INSERT INTO public.sync_claves_naturales (tabla, prioridad, columnas) VALUES
    ('clientes', 1, ARRAY['rfc']),
    ('clientes', 2, ARRAY['nombre']),
    ('empleados', 1, ARRAY['id_cliente', 'nss']),
    ('registros_patronales', 1, ARRAY['id_cliente', 'registro']),
    ('revisiones', 1, ARRAY['id_registro_patronal', 'nombre']),
    ('registros_obras', 1, ARRAY['id_revision', 'numero']),
    ('liquidaciones', 1, ARRAY['id_registro_patronal', 'id_empleado', 'anio_periodo', 'mes_periodo_int']),
    ('reportes_liquidaciones', 1, ARRAY['id_revision', 'id_empleado', 'anio_periodo', 'mes_periodo_int']),
    ('nominas', 1, ARRAY['timbre_uuid']),
    ('archivos_cedulas', 1, ARRAY['id_registro_patronal', 'sha256']),
    ('empleados_nss_equivalencias', 1, ARRAY['id_cliente', 'nss_alterno']),
    ('empleados_duplicados_descartados', 1, ARRAY['id_empleado_a', 'id_empleado_b']),
    ('vinculaciones_obras_liquidaciones', 1, ARRAY['id_liquidacion', 'id_registro_obra']),
    ('analistas', 1, ARRAY['nombre']),
    ('clases', 1, ARRAY['nombre']),
    ('fracciones', 1, ARRAY['codigo']),
    ('regimenes_fiscales', 1, ARRAY['clave']),
    ('tipos_personas', 1, ARRAY['tipo']),
    ('clasificaciones_clientes', 1, ARRAY['id_regimen_fiscal', 'id_tipo_persona']),
    ('clasificaciones_registros_patronales', 1, ARRAY['id_clase', 'id_fraccion']),
    ('delegaciones', 1, ARRAY['clave']),
    ('subdelegaciones', 1, ARRAY['clave']),
    ('tipos_conceptos', 1, ARRAY['nombre']),
    ('conceptos', 1, ARRAY['id_tipo_concepto', 'tipo']),
    ('estatus', 1, ARRAY['nombre']),
    ('imss_inhabiles', 1, ARRAY['fecha'])
ON CONFLICT (tabla, prioridad) DO UPDATE SET columnas = excluded.columnas;

-- Tablas cuya edición depende del dueño de la revisión (9.1).
CREATE TABLE IF NOT EXISTS public.sync_tablas_revision (
    tabla       varchar(63) PRIMARY KEY,
    via_columna varchar(63),       -- columna que apunta a la revisión, o al padre
    via_tabla   varchar(63)        -- NULL: via_columna ES id_revision; si no, tabla padre con id_revision
);
INSERT INTO public.sync_tablas_revision VALUES
    ('revisiones', 'id', NULL),
    ('registros_obras', 'id_revision', NULL),
    ('exportaciones_reportes', 'id_revision', NULL),
    ('reportes_cambios', 'id_revision', NULL),
    ('reportes_liquidaciones', 'id_revision', NULL),
    ('reportes_nominas', 'id_revision', NULL),
    ('reportes_detalles_liquidaciones', 'id_reporte_liquidacion', 'reportes_liquidaciones'),
    ('reportes_vinculaciones_obras_liquidaciones', 'id_reporte_liquidacion', 'reportes_liquidaciones'),
    ('reportes_detalles_nominas', 'id_reporte_nomina', 'reportes_nominas')
ON CONFLICT (tabla) DO UPDATE SET via_columna = excluded.via_columna, via_tabla = excluded.via_tabla;

-- ---------------------------------------------------------------------------
-- 2. Reloj y versiones por campo
-- ---------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION public.sync_hlc_servidor() RETURNS varchar
LANGUAGE sql VOLATILE AS $$
    SELECT lpad(floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint::text, 15, '0')
           || '-00000000000000000000000000000000'
$$;

CREATE OR REPLACE FUNCTION public.sync_hlc_a_fecha(p_hlc varchar) RETURNS timestamptz
LANGUAGE sql IMMUTABLE AS $$
    SELECT to_timestamp(split_part(p_hlc, '-', 1)::bigint / 1000.0)
$$;

CREATE OR REPLACE FUNCTION public.sync_version_campo(p_tabla varchar, p_id uuid, p_campo varchar) RETURNS varchar
LANGUAGE sql STABLE AS $$
    SELECT COALESCE(
        (SELECT hlc FROM public.sync_versiones_campo WHERE tabla = p_tabla AND id = p_id AND campo = p_campo),
        (SELECT hlc FROM public.sync_versiones_campo WHERE tabla = p_tabla AND id = p_id AND campo = '*'),
        '')
$$;

-- La bitácora ahora también lleva las versiones por campo y un HLC del servidor para cambios hechos aquí.
CREATE OR REPLACE FUNCTION public.docu_registrar_cambio() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
    v_campos jsonb;
    v_hlc    varchar(64) := NULLIF(current_setting('docu.hlc', true), '');
    v_disp   uuid;
BEGIN
    BEGIN
        v_disp := NULLIF(current_setting('docu.dispositivo', true), '')::uuid;
    EXCEPTION WHEN others THEN
        v_disp := NULL;
    END;
    IF v_hlc IS NULL THEN
        v_hlc := public.sync_hlc_servidor();
    END IF;

    IF TG_OP = 'INSERT' THEN
        INSERT INTO public.sync_cambios (tabla, id, op, campos, hlc, dispositivo)
        VALUES (TG_TABLE_NAME, NEW.id, 'INSERT', to_jsonb(NEW), v_hlc, v_disp);
        INSERT INTO public.sync_versiones_campo (tabla, id, campo, hlc, usuario_pg)
        VALUES (TG_TABLE_NAME, NEW.id, '*', v_hlc, session_user)
        ON CONFLICT (tabla, id, campo) DO UPDATE SET hlc = excluded.hlc, usuario_pg = excluded.usuario_pg;
    ELSIF TG_OP = 'UPDATE' THEN
        IF NEW.id IS DISTINCT FROM OLD.id THEN
            INSERT INTO public.sync_cambios (tabla, id, op, campos, hlc, dispositivo)
            VALUES (TG_TABLE_NAME, OLD.id, 'DELETE', jsonb_build_object('fusionado_en', NEW.id), v_hlc, v_disp),
                   (TG_TABLE_NAME, NEW.id, 'INSERT', to_jsonb(NEW), v_hlc, v_disp);
            UPDATE public.sync_versiones_campo SET id = NEW.id WHERE tabla = TG_TABLE_NAME AND id = OLD.id;
        ELSE
            SELECT jsonb_object_agg(n.key, n.value) INTO v_campos
            FROM jsonb_each(to_jsonb(NEW)) n
            WHERE (to_jsonb(OLD) -> n.key) IS DISTINCT FROM n.value
              AND n.key NOT IN ('updated_at', 'inserted_at');
            IF v_campos IS NOT NULL THEN
                INSERT INTO public.sync_versiones_campo (tabla, id, campo, hlc, usuario_pg)
                SELECT TG_TABLE_NAME, NEW.id, k, v_hlc, session_user FROM jsonb_object_keys(v_campos) k
                ON CONFLICT (tabla, id, campo) DO UPDATE SET hlc = excluded.hlc, usuario_pg = excluded.usuario_pg;
                v_campos := v_campos || jsonb_build_object('updated_at', to_jsonb(NEW) -> 'updated_at');
                INSERT INTO public.sync_cambios (tabla, id, op, campos, hlc, dispositivo)
                VALUES (TG_TABLE_NAME, NEW.id, 'UPDATE', v_campos, v_hlc, v_disp);
            END IF;
        END IF;
    ELSE
        INSERT INTO public.sync_cambios (tabla, id, op, campos, hlc, dispositivo)
        VALUES (TG_TABLE_NAME, OLD.id, 'DELETE', NULL, v_hlc, v_disp);
        DELETE FROM public.sync_versiones_campo WHERE tabla = TG_TABLE_NAME AND id = OLD.id;
    END IF;
    RETURN NULL;
END $$;
REVOKE EXECUTE ON FUNCTION public.docu_registrar_cambio() FROM PUBLIC;

-- ---------------------------------------------------------------------------
-- 3. Auxiliares
-- ---------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION public.sync_es_tabla(p_tabla varchar) RETURNS boolean
LANGUAGE sql STABLE AS $$
    SELECT EXISTS (SELECT 1 FROM pg_trigger g
                   WHERE g.tgrelid = to_regclass(format('public.%I', p_tabla))
                     AND g.tgname = 'trg_' || p_tabla || '_sync')
$$;

CREATE OR REPLACE FUNCTION public.sync_analista_actual() RETURNS uuid
LANGUAGE sql STABLE AS $$
    SELECT id FROM public.analistas WHERE usuario_pg = session_user
$$;

-- Reescribe en `p_campos` toda referencia a un id que este servidor ya fusionó (por cualquier equipo).
CREATE OR REPLACE FUNCTION public.sync_remapear(p_campos jsonb) RETURNS jsonb
LANGUAGE plpgsql STABLE AS $$
DECLARE r record; v jsonb := p_campos; v_srv uuid;
BEGIN
    IF p_campos IS NULL OR jsonb_typeof(p_campos) <> 'object' THEN
        RETURN p_campos;
    END IF;
    FOR r IN SELECT key, value FROM jsonb_each(p_campos)
             WHERE jsonb_typeof(value) = 'string'
               AND value #>> '{}' ~* '^[0-9a-f]{8}-?[0-9a-f]{4}-?[0-9a-f]{4}-?[0-9a-f]{4}-?[0-9a-f]{12}$'
               AND key <> 'id'
    LOOP
        SELECT f.id_servidor INTO v_srv FROM public.sync_fusiones f WHERE f.id_local = (r.value #>> '{}')::uuid LIMIT 1;
        IF v_srv IS NOT NULL THEN
            v := jsonb_set(v, ARRAY[r.key], to_jsonb(v_srv::text));
        END IF;
    END LOOP;
    RETURN v;
END $$;

-- Revisión a la que pertenece una fila de una tabla de revisión (NULL si la tabla no lo es).
CREATE OR REPLACE FUNCTION public.sync_revision_de(p_tabla varchar, p_fila jsonb) RETURNS uuid
LANGUAGE plpgsql STABLE AS $$
DECLARE d record; v uuid;
BEGIN
    SELECT * INTO d FROM public.sync_tablas_revision WHERE tabla = p_tabla;
    IF NOT FOUND OR p_fila IS NULL THEN
        RETURN NULL;
    END IF;
    IF d.via_tabla IS NULL THEN
        RETURN NULLIF(p_fila ->> d.via_columna, '')::uuid;
    END IF;
    EXECUTE format('SELECT id_revision FROM public.%I WHERE id = $1', d.via_tabla)
        INTO v USING NULLIF(p_fila ->> d.via_columna, '')::uuid;
    RETURN v;
END $$;

-- ¿Puede `p_analista` editar la revisión `p_revision` con un cambio hecho en `p_hlc`? (D9)
CREATE OR REPLACE FUNCTION public.sync_puede_editar(p_analista uuid, p_revision uuid, p_hlc varchar) RETURNS boolean
LANGUAGE sql STABLE AS $$
    SELECT p_revision IS NULL
        OR NOT EXISTS (SELECT 1 FROM public.revisiones r WHERE r.id = p_revision)
        OR EXISTS (SELECT 1 FROM public.revisiones r WHERE r.id = p_revision
                     AND (r.id_analista_responsable IS NULL OR r.id_analista_responsable = p_analista))
        OR EXISTS (SELECT 1 FROM public.revisiones_permisos p
                   WHERE p.id_revision = p_revision AND p.id_analista_solicitante = p_analista
                     AND p.estado IN ('APROBADO', 'EXPIRADO', 'REVOCADO')
                     AND p.aprobado_at IS NOT NULL
                     AND (
                         -- Una transferencia no da edición: el beneficiario ya edita como dueño, y si la pasa
                         -- a otro, su fila vieja no debe seguir valiendo (nadie podría revocarla).
                         p.tipo = 'PERMANENTE'
                         OR (
                             p.tipo = 'TEMPORAL'
                             AND (p.inicia_at IS NULL OR public.sync_hlc_a_fecha(p_hlc) >= p.inicia_at)
                             AND public.sync_hlc_a_fecha(p_hlc) < p.expira_at
                         )
                     )
                     AND (p.estado <> 'REVOCADO' OR public.sync_hlc_a_fecha(p_hlc) < COALESCE(p.revocado_at, p.updated_at)))
$$;

-- Forma normalizada de un texto de clave natural (9.4): sin espacios al inicio ni al final, espacios internos
-- colapsados y en mayúsculas ("Juan  Pérez " = "JUAN PÉREZ").
CREATE OR REPLACE FUNCTION public.sync_normalizar(p_texto text) RETURNS text
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
    SELECT upper(regexp_replace(btrim(p_texto), '\s+', ' ', 'g'))
$$;

-- Id existente con la misma clave natural (o NULL). Las columnas de texto se comparan normalizadas; las demás
-- (uuid, números, fechas) tal cual, así que en las claves compuestas sigue usándose el índice de la columna uuid.
CREATE OR REPLACE FUNCTION public.sync_buscar_clave_natural(p_tabla varchar, p_id uuid, p_fila jsonb) RETURNS uuid
LANGUAGE plpgsql STABLE AS $$
DECLARE k record; cond text; v uuid; col text; completa boolean; es_texto boolean;
BEGIN
    FOR k IN SELECT columnas FROM public.sync_claves_naturales WHERE tabla = p_tabla ORDER BY prioridad LOOP
        completa := true;
        cond := '';
        FOREACH col IN ARRAY k.columnas LOOP
            IF p_fila -> col IS NULL OR jsonb_typeof(p_fila -> col) = 'null' OR btrim(p_fila ->> col) = '' THEN
                completa := false;
                EXIT;
            END IF;
            SELECT a.atttypid IN ('text'::regtype, 'varchar'::regtype, 'bpchar'::regtype) INTO es_texto
            FROM pg_attribute a
            WHERE a.attrelid = format('public.%I', p_tabla)::regclass AND a.attname = col AND NOT a.attisdropped;
            IF es_texto THEN
                cond := cond || format(' AND public.sync_normalizar(t.%1$I) = public.sync_normalizar(r.%1$I)', col);
            ELSE
                cond := cond || format(' AND t.%1$I = r.%1$I', col);
            END IF;
        END LOOP;
        CONTINUE WHEN NOT completa;
        EXECUTE format('SELECT t.id FROM public.%1$I t, jsonb_populate_record(NULL::public.%1$I, $1) r WHERE t.id <> $2 %2$s LIMIT 1',
                       p_tabla, cond)
            INTO v USING p_fila, p_id;
        IF v IS NOT NULL THEN
            RETURN v;
        END IF;
    END LOOP;
    RETURN NULL;
END $$;

CREATE OR REPLACE FUNCTION public.sync_alerta(p_tipo varchar, p_destino uuid, p_autor uuid, p_revision uuid,
                                              p_rp uuid, p_resumen text, p_detalle jsonb) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE v_disp text := current_setting('docu.dispositivo', true); v_hlc text := current_setting('docu.hlc', true);
BEGIN
    IF p_destino IS NULL OR p_destino IS NOT DISTINCT FROM p_autor THEN
        RETURN;
    END IF;
    -- La alerta es un cambio del servidor: sin dispositivo (así también la baja el equipo que subió el lote).
    PERFORM set_config('docu.dispositivo', '', true);
    PERFORM set_config('docu.hlc', '', true);
    INSERT INTO public.alertas (tipo, id_analista_destino, id_analista_autor, id_revision, id_registro_patronal, resumen, detalle)
    VALUES (p_tipo, p_destino, p_autor, p_revision, p_rp, p_resumen, p_detalle);
    PERFORM set_config('docu.dispositivo', COALESCE(v_disp, ''), true);
    PERFORM set_config('docu.hlc', COALESCE(v_hlc, ''), true);
END $$;

-- Aplica `p_campos` (ya filtrados) a una fila existente.
CREATE OR REPLACE FUNCTION public.sync_actualizar_fila(p_tabla varchar, p_id uuid, p_campos jsonb) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE cols text;
BEGIN
    SELECT string_agg(format('%I', a.attname), ', ' ORDER BY a.attnum) INTO cols
    FROM pg_attribute a
    WHERE a.attrelid = format('public.%I', p_tabla)::regclass AND a.attnum > 0 AND NOT a.attisdropped
      AND a.attname <> 'id' AND p_campos ? a.attname;
    IF cols IS NULL THEN
        RETURN;
    END IF;
    EXECUTE format('UPDATE public.%1$I t SET (%2$s) = (SELECT %3$s FROM jsonb_populate_record(NULL::public.%1$I, $1) r) WHERE t.id = $2',
                   p_tabla, cols, (SELECT string_agg('r.' || x, ', ') FROM unnest(string_to_array(cols, ', ')) x))
        USING p_campos, p_id;
END $$;

CREATE OR REPLACE FUNCTION public.sync_insertar_fila(p_tabla varchar, p_campos jsonb) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE cols text;
BEGIN
    SELECT string_agg(format('%I', a.attname), ', ' ORDER BY a.attnum) INTO cols
    FROM pg_attribute a
    WHERE a.attrelid = format('public.%I', p_tabla)::regclass AND a.attnum > 0 AND NOT a.attisdropped
      AND p_campos ? a.attname AND jsonb_typeof(p_campos -> a.attname) <> 'null';
    EXECUTE format('INSERT INTO public.%1$I (%2$s) SELECT %3$s FROM jsonb_populate_record(NULL::public.%1$I, $1) r',
                   p_tabla, cols, (SELECT string_agg('r.' || x, ', ') FROM unnest(string_to_array(cols, ', ')) x))
        USING p_campos;
END $$;

-- ¿Cambia la clave `p_clave` de un permiso al aplicar `p_campos` sobre la fila `p_actual`? Las fechas se comparan
-- como timestamptz: un reintento con '...Z' y otro con '...+00:00' son el mismo valor, no un cambio.
CREATE OR REPLACE FUNCTION public.sync_permiso_cambia(p_actual jsonb, p_campos jsonb, p_clave text) RETURNS boolean
LANGUAGE sql STABLE AS $$
    SELECT CASE WHEN p_clave IN ('aprobado_at', 'inicia_at', 'expira_at', 'revocado_at')
        THEN NULLIF(p_actual ->> p_clave, '')::timestamptz IS DISTINCT FROM NULLIF(p_campos ->> p_clave, '')::timestamptz
        ELSE (p_actual -> p_clave) IS DISTINCT FROM (p_campos -> p_clave)
    END
$$;

-- ---------------------------------------------------------------------------
-- 4. Subida: sync_aplicar_lote
-- ---------------------------------------------------------------------------
-- p_lote: [{"tabla","id","op":"INSERT|UPDATE|DELETE","campos":{...},"hlc"}, ...] en orden de llaves foráneas.
-- Devuelve {"resultados":[{"i":n,"estado":"aplicado|parcial|descartado|fusionado|rechazado|error",
--           "id_servidor":..., "campos_descartados":[...], "mensaje":...}], "hlc_servidor": ...}
-- "fusionado" siempre trae id_servidor (el equipo remapea su id local) y puede traer campos_descartados.
CREATE OR REPLACE FUNCTION public.sync_aplicar_lote(p_dispositivo uuid, p_lote jsonb) RETURNS jsonb
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
    v_analista uuid := public.sync_analista_actual();
    c jsonb; i int := 0;
    v_tabla varchar; v_id uuid; v_op varchar; v_hlc varchar; v_campos jsonb;
    v_actual jsonb; v_aceptados jsonb; v_descartados text[]; k text;
    v_srv uuid; v_rev uuid; v_rp uuid; v_estado text; v_dueno uuid; v_max varchar;
    v_res jsonb := '[]'::jsonb; v_msg text;
    v_ajenos jsonb := '{}'::jsonb;
    v_fusion boolean;
BEGIN
    IF v_analista IS NULL THEN
        RAISE EXCEPTION 'El usuario % no está enlazado a ningún analista (analistas.usuario_pg).', session_user
            USING ERRCODE = 'insufficient_privilege';
    END IF;
    PERFORM set_config('docu.origen', 'sync', true);
    PERFORM set_config('docu.dispositivo', p_dispositivo::text, true);
    INSERT INTO public.sync_dispositivos (id, id_analista, ultimo_contacto)
    VALUES (p_dispositivo, v_analista, clock_timestamp())
    ON CONFLICT (id) DO UPDATE SET id_analista = excluded.id_analista, ultimo_contacto = excluded.ultimo_contacto;

    FOR c IN SELECT * FROM jsonb_array_elements(COALESCE(p_lote, '[]'::jsonb)) LOOP
        i := i + 1;
        v_tabla := c ->> 'tabla';
        v_op := upper(c ->> 'op');
        v_hlc := c ->> 'hlc';
        v_descartados := ARRAY[]::text[];
        v_estado := 'aplicado';
        v_msg := NULL;
        v_srv := NULL;
        v_fusion := false;
        BEGIN
            IF NOT public.sync_es_tabla(v_tabla) THEN
                RAISE EXCEPTION 'Tabla no sincronizable: %', v_tabla;
            END IF;
            IF v_hlc IS NULL OR v_hlc !~ '^[0-9]{15}-' THEN
                RAISE EXCEPTION 'HLC inválido';
            END IF;
            v_id := (c ->> 'id')::uuid;
            -- Un id que ya se fusionó se redirige al del servidor (reintentos e hijos posteriores).
            SELECT f.id_servidor INTO v_srv FROM public.sync_fusiones f WHERE f.tabla = v_tabla AND f.id_local = v_id;
            IF v_srv IS NOT NULL THEN
                v_id := v_srv;
                v_fusion := true;
            END IF;
            -- Un borrado llega sin campos, con {} o con el JSON null (equipos anteriores a 0.6.15): el JSON null no es
            -- un objeto y `v_campos - 'id'` fallaba con «cannot delete from scalar», así que ningún borrado se aplicaba.
            v_campos := public.sync_remapear(NULLIF(c -> 'campos', 'null'::jsonb));
            IF v_campos IS NOT NULL THEN
                v_campos := v_campos - 'id';
            END IF;
            PERFORM set_config('docu.hlc', v_hlc, true);
            EXECUTE format('SELECT to_jsonb(t) FROM public.%I t WHERE t.id = $1', v_tabla) INTO v_actual USING v_id;

            -- Alta de una fila que no existe: ¿choca por clave natural?
            IF v_op = 'INSERT' AND v_actual IS NULL THEN
                v_srv := public.sync_buscar_clave_natural(v_tabla, v_id, v_campos || jsonb_build_object('id', v_id));
                IF v_srv IS NOT NULL THEN
                    INSERT INTO public.sync_fusiones (tabla, id_local, id_servidor, dispositivo)
                    VALUES (v_tabla, v_id, v_srv, p_dispositivo) ON CONFLICT (tabla, id_local) DO NOTHING;
                    EXECUTE format('SELECT to_jsonb(t) FROM public.%I t WHERE t.id = $1', v_tabla) INTO v_actual USING v_srv;
                    -- Detalle de cada diferencia (D31): "perdio" = el valor subido no queda (el del servidor es
                    -- más reciente). Se calcula con la misma regla que el LWW de abajo.
                    PERFORM public.sync_alerta('FUSION_AUTOMATICA', v_analista, NULL, NULL, NULL,
                        format('Se fusionó un registro de %s con uno existente en el servidor.', v_tabla),
                        jsonb_build_object('tabla', v_tabla, 'id_local', v_id, 'id_servidor', v_srv, 'campos',
                            (SELECT jsonb_agg(jsonb_build_object('campo', x.key, 'antes', v_actual -> x.key,
                                                                 'despues', x.value,
                                                                 'perdio', public.sync_version_campo(v_tabla, v_srv, x.key) >= v_hlc)
                                              ORDER BY x.key)
                             FROM jsonb_each(v_campos) x
                             WHERE v_actual ? x.key AND x.key NOT IN ('id', 'inserted_at', 'updated_at', 'created_at')
                               AND (v_actual -> x.key) IS DISTINCT FROM x.value)));
                    v_id := v_srv;
                    v_fusion := true;
                    -- Detalles de una cédula cargada en los dos equipos: se conserva el bloque del servidor (9.4.4).
                END IF;
            END IF;
            IF v_tabla = 'detalles_liquidaciones' AND v_op = 'INSERT' AND v_actual IS NULL
               AND EXISTS (SELECT 1 FROM public.sync_fusiones f
                           WHERE f.tabla = 'liquidaciones' AND f.id_servidor = (v_campos ->> 'id_liquidacion')::uuid) THEN
                v_res := v_res || jsonb_build_object('i', i, 'estado', 'descartado', 'eliminar_local', true,
                                                     'mensaje', 'La liquidación ya tenía sus detalles en el servidor.');
                CONTINUE;
            END IF;
            -- exportaciones_reportes: misma (revisión, tipo, versión) de otro equipo → siguiente versión libre (9.4.6).
            IF v_tabla = 'exportaciones_reportes' AND v_op = 'INSERT' AND v_actual IS NULL
               AND EXISTS (SELECT 1 FROM public.exportaciones_reportes e
                           WHERE e.id_revision = (v_campos ->> 'id_revision')::uuid AND e.tipo = v_campos ->> 'tipo'
                             AND e.version = (v_campos ->> 'version')::int) THEN
                v_campos := jsonb_set(v_campos, '{version}', to_jsonb(
                    (SELECT max(e.version) + 1 FROM public.exportaciones_reportes e
                     WHERE e.id_revision = (v_campos ->> 'id_revision')::uuid AND e.tipo = v_campos ->> 'tipo')));
                v_msg := 'Versión renumerada a ' || (v_campos ->> 'version');
            END IF;

            -- Permisos de edición (9.3).
            v_rev := public.sync_revision_de(v_tabla, COALESCE(v_actual, '{}'::jsonb) || COALESCE(v_campos, '{}'::jsonb)
                                                      || jsonb_build_object('id', v_id));
            IF v_tabla = 'revisiones' AND v_actual IS NULL THEN
                v_rev := NULL;   -- revisión nueva: la crea quien la sube
            END IF;
            -- Robo de dueño: quien tiene un permiso no puede quedarse con la revisión subiendo su propio nombre como
            -- responsable. Sin dueño, cualquiera puede asignársela (como hoy). Una fusión por clave natural (INSERT)
            -- no se rechaza: se quita el responsable y se conserva el del servidor.
            IF v_tabla = 'revisiones' AND v_actual IS NOT NULL AND v_campos ? 'id_analista_responsable'
               AND (v_actual ->> 'id_analista_responsable') IS NOT NULL
               AND (v_campos ->> 'id_analista_responsable')::uuid IS DISTINCT FROM (v_actual ->> 'id_analista_responsable')::uuid
               AND (v_actual ->> 'id_analista_responsable')::uuid <> v_analista THEN
                IF v_op = 'UPDATE' THEN
                    RAISE EXCEPTION 'insufficient_privilege: solo el dueño de la revisión puede cambiar su dueño';
                END IF;
                v_campos := v_campos - 'id_analista_responsable';
            END IF;
            IF v_tabla = 'revisiones_permisos' THEN
                -- Reglas de permisos. Cada incumplimiento aborta el cambio con «insufficient_privilege» (el equipo lo
                -- registra como rechazado). El dueño real es el de la revisión en el servidor, no el que diga la fila.
                SELECT r.id_analista_responsable INTO v_dueno FROM public.revisiones r
                 WHERE r.id = COALESCE((v_actual ->> 'id_revision')::uuid, (v_campos ->> 'id_revision')::uuid);
                IF v_op = 'DELETE' AND v_actual IS NULL THEN
                    NULL;   -- ya no existe: borrar otra vez no hace nada (idempotente)
                ELSIF v_actual IS NULL AND v_op = 'UPDATE' THEN
                    NULL;   -- la fila ya no existe: más abajo se descarta sin aplicar nada
                ELSIF v_actual IS NULL THEN
                    -- Alta. El solicitante crea su propia solicitud PENDIENTE, o el dueño ACTUAL de la revisión concede un
                    -- permiso. Nadie puede darse un permiso aprobado a sí mismo (solicitante = dueño no se admite).
                    IF (v_campos ->> 'id_analista_solicitante') IS NULL OR (v_campos ->> 'id_analista_dueno') IS NULL
                       OR (v_campos ->> 'id_analista_solicitante')::uuid = (v_campos ->> 'id_analista_dueno')::uuid THEN
                        RAISE EXCEPTION 'insufficient_privilege: el solicitante y el dueño de un permiso deben ser analistas distintos';
                    END IF;
                    IF (v_campos ->> 'id_analista_dueno')::uuid IS DISTINCT FROM v_dueno THEN
                        RAISE EXCEPTION 'insufficient_privilege: el dueño del permiso debe ser el dueño actual de la revisión';
                    END IF;
                    IF NOT (
                        (v_analista = (v_campos ->> 'id_analista_solicitante')::uuid
                         AND COALESCE(v_campos ->> 'estado', 'PENDIENTE') = 'PENDIENTE')
                        OR v_analista = (v_campos ->> 'id_analista_dueno')::uuid
                    ) THEN
                        RAISE EXCEPTION 'insufficient_privilege: solo el solicitante pide permiso y solo el dueño lo concede';
                    END IF;
                ELSE
                    -- Fila existente (INSERT, UPDATE o DELETE): solo la tocan su dueño o su solicitante.
                    IF v_analista NOT IN ((v_actual ->> 'id_analista_dueno')::uuid, (v_actual ->> 'id_analista_solicitante')::uuid) THEN
                        RAISE EXCEPTION 'insufficient_privilege: permiso ajeno';
                    END IF;
                    IF v_op <> 'DELETE' THEN
                        -- La revisión y los analistas de un permiso no cambian después de creado.
                        IF (COALESCE(v_campos ? 'id_revision', false)
                            AND (v_campos ->> 'id_revision')::uuid IS DISTINCT FROM (v_actual ->> 'id_revision')::uuid)
                           OR (COALESCE(v_campos ? 'id_analista_dueno', false)
                            AND (v_campos ->> 'id_analista_dueno')::uuid IS DISTINCT FROM (v_actual ->> 'id_analista_dueno')::uuid)
                           OR (COALESCE(v_campos ? 'id_analista_solicitante', false)
                            AND (v_campos ->> 'id_analista_solicitante')::uuid IS DISTINCT FROM (v_actual ->> 'id_analista_solicitante')::uuid) THEN
                            RAISE EXCEPTION 'insufficient_privilege: la revisión y los analistas de un permiso no cambian';
                        END IF;
                        IF v_analista = (v_actual ->> 'id_analista_dueno')::uuid THEN
                            -- Dueño del permiso. Aprobar (o cambiar una aprobación) exige seguir siendo el dueño actual de la
                            -- revisión: así el dueño anterior de una transferencia no puede reactivar nada. Revocar y
                            -- rechazar siguen permitidos. Un reintento idéntico no cuenta como cambio (fechas como timestamptz).
                            IF COALESCE(v_campos ->> 'estado', v_actual ->> 'estado') = 'APROBADO'
                               AND v_dueno IS DISTINCT FROM v_analista
                               AND EXISTS (SELECT 1 FROM jsonb_object_keys(COALESCE(v_campos, '{}'::jsonb)) x
                                           WHERE x NOT IN ('updated_at', 'inserted_at', 'motivo', 'id_registro_obra')
                                             AND public.sync_permiso_cambia(v_actual, v_campos, x)) THEN
                                RAISE EXCEPTION 'insufficient_privilege: solo el dueño actual de la revisión aprueba permisos';
                            END IF;
                        ELSE
                            -- Solicitante. Solo edita su solicitud PENDIENTE (motivo, tipo, obra). Nunca toca estado, fechas
                            -- ni vigencia: así no puede alargar un permiso, cambiarlo a permanente ni mover una revocación.
                            IF EXISTS (SELECT 1 FROM jsonb_object_keys(COALESCE(v_campos, '{}'::jsonb)) x
                                       WHERE x NOT IN ('updated_at', 'inserted_at', 'motivo', 'tipo', 'id_registro_obra')
                                         AND public.sync_permiso_cambia(v_actual, v_campos, x))
                               OR (v_actual ->> 'estado' <> 'PENDIENTE'
                                   AND EXISTS (SELECT 1 FROM jsonb_object_keys(COALESCE(v_campos, '{}'::jsonb)) x
                                               WHERE x IN ('motivo', 'tipo', 'id_registro_obra')
                                                 AND public.sync_permiso_cambia(v_actual, v_campos, x))) THEN
                                RAISE EXCEPTION 'insufficient_privilege: el solicitante solo cambia su solicitud pendiente';
                            END IF;
                        END IF;
                    END IF;
                END IF;
            ELSIF v_tabla = 'alertas' THEN
                IF v_op <> 'UPDATE' OR v_actual IS NULL OR (v_actual ->> 'id_analista_destino')::uuid IS DISTINCT FROM v_analista
                   OR EXISTS (SELECT 1 FROM jsonb_object_keys(v_campos) x WHERE x NOT IN ('leida', 'updated_at')) THEN
                    RAISE EXCEPTION 'insufficient_privilege: las alertas solo se marcan como leídas por su destinatario';
                END IF;
            ELSIF v_rev IS NOT NULL AND NOT public.sync_puede_editar(v_analista, v_rev, v_hlc) THEN
                PERFORM public.sync_alerta('CAMBIO_RECHAZADO', v_analista, NULL, v_rev, NULL,
                    format('Un cambio en %s se rechazó: no tienes permiso vigente sobre la revisión.', v_tabla),
                    jsonb_build_object('tabla', v_tabla, 'id', v_id, 'op', v_op, 'hlc', v_hlc));
                v_res := v_res || jsonb_build_object('i', i, 'estado', 'rechazado',
                                                     'mensaje', 'Sin permiso vigente sobre la revisión');
                CONTINUE;
            END IF;

            IF v_op = 'DELETE' THEN
                IF v_actual IS NULL THEN
                    v_estado := 'aplicado';   -- ya no existe (idempotente)
                ELSE
                    SELECT max(hlc) INTO v_max FROM public.sync_versiones_campo WHERE tabla = v_tabla AND id = v_id;
                    IF COALESCE(v_max, '') < v_hlc THEN
                        EXECUTE format('DELETE FROM public.%I WHERE id = $1', v_tabla) USING v_id;
                    ELSE
                        v_estado := 'descartado';
                        v_msg := 'La fila se editó después del borrado; se conserva';
                        SELECT r.id_analista_responsable INTO v_dueno FROM public.revisiones r WHERE r.id = v_rev;
                        PERFORM public.sync_alerta('BORRADO_AJENO', v_analista, NULL, v_rev, NULL,
                            format('No se borró un registro de %s porque alguien lo editó después.', v_tabla),
                            jsonb_build_object('tabla', v_tabla, 'id', v_id));
                    END IF;
                END IF;
            ELSIF v_actual IS NULL AND v_op = 'UPDATE' THEN
                -- La fila ya no existe en el servidor (la borró otro equipo y su borrado ganó): el equipo la
                -- quitará al bajar el DELETE.
                v_estado := 'descartado';
                v_msg := 'La fila ya no existe en el servidor';
            ELSIF v_actual IS NULL THEN
                PERFORM public.sync_insertar_fila(v_tabla, v_campos || jsonb_build_object('id', v_id));
            ELSE
                -- LWW por campo.
                v_aceptados := '{}'::jsonb;
                FOR k IN SELECT jsonb_object_keys(COALESCE(v_campos, '{}'::jsonb)) LOOP
                    CONTINUE WHEN k IN ('inserted_at') OR NOT (v_actual ? k);
                    IF k = 'updated_at' OR public.sync_version_campo(v_tabla, v_id, k) < v_hlc THEN
                        IF k = 'updated_at' OR (v_actual -> k) IS DISTINCT FROM (v_campos -> k) THEN
                            v_aceptados := v_aceptados || jsonb_build_object(k, v_campos -> k);
                        END IF;
                    ELSIF (v_actual -> k) IS DISTINCT FROM (v_campos -> k) THEN
                        v_descartados := v_descartados || k;
                    END IF;
                END LOOP;
                IF v_aceptados - 'updated_at' <> '{}'::jsonb THEN
                    PERFORM public.sync_actualizar_fila(v_tabla, v_id, v_aceptados);
                END IF;
                IF cardinality(v_descartados) > 0 THEN
                    v_estado := CASE WHEN v_aceptados - 'updated_at' = '{}'::jsonb THEN 'descartado' ELSE 'parcial' END;
                    PERFORM public.sync_alerta('CONFLICTO_CAMPO', v_analista, NULL, v_rev, NULL,
                        format('Cambios tuyos en %s quedaron atrás de cambios más recientes.', v_tabla),
                        jsonb_build_object('tabla', v_tabla, 'id', v_id, 'campos',
                            (SELECT jsonb_agg(jsonb_build_object('campo', x, 'tuyo', v_campos -> x,
                                                                 'vigente', v_actual -> x, 'perdio', true))
                             FROM unnest(v_descartados) x)));
                END IF;
            END IF;

            -- Alertas persistidas por cambios en revisiones_permisos (solicitud, aprobación, rechazo, revocación).
            IF v_tabla = 'revisiones_permisos' AND v_op IN ('INSERT', 'UPDATE') AND v_estado IN ('aplicado', 'parcial') THEN
                DECLARE
                    v_p_dueno uuid := COALESCE(NULLIF(v_campos ->> 'id_analista_dueno', '')::uuid, (v_actual ->> 'id_analista_dueno')::uuid);
                    v_p_sol   uuid := COALESCE(NULLIF(v_campos ->> 'id_analista_solicitante', '')::uuid, (v_actual ->> 'id_analista_solicitante')::uuid);
                    v_p_rev   uuid := COALESCE(NULLIF(v_campos ->> 'id_revision', '')::uuid, (v_actual ->> 'id_revision')::uuid);
                    v_p_obra  uuid := COALESCE(NULLIF(v_campos ->> 'id_registro_obra', '')::uuid, (v_actual ->> 'id_registro_obra')::uuid);
                    v_p_tipo  text := COALESCE(v_campos ->> 'tipo', v_actual ->> 'tipo');
                    v_p_est   text := COALESCE(v_campos ->> 'estado', v_actual ->> 'estado', 'PENDIENTE');
                    v_p_prev  text := CASE WHEN v_actual IS NULL THEN NULL ELSE v_actual ->> 'estado' END;
                    v_p_det   jsonb := jsonb_strip_nulls(jsonb_build_object(
                        'id_permiso', v_id,
                        'id_revision', v_p_rev,
                        'id_registro_obra', v_p_obra,
                        'tipo', v_p_tipo,
                        'estado', v_p_est
                    ));
                BEGIN
                    IF v_actual IS NULL AND v_p_est = 'PENDIENTE' THEN
                        PERFORM public.sync_alerta('PERMISO_SOLICITADO', v_p_dueno, v_analista, v_p_rev, NULL,
                            'Recibiste una nueva solicitud de permiso de edición.', v_p_det);
                    ELSIF v_p_est IS DISTINCT FROM v_p_prev THEN
                        IF v_p_est = 'APROBADO' THEN
                            PERFORM public.sync_alerta('PERMISO_APROBADO', v_p_sol, v_analista, v_p_rev, NULL,
                                CASE WHEN v_p_tipo = 'PERMANENTE' THEN 'Te otorgaron un permiso permanente de edición.'
                                     WHEN v_p_tipo = 'TRANSFERENCIA_PERMANENTE' THEN 'Te transfirieron la titularidad de la revisión.'
                                     ELSE 'Tu permiso temporal de edición fue aprobado.' END,
                                v_p_det);
                        ELSIF v_p_est = 'RECHAZADO' THEN
                            PERFORM public.sync_alerta('PERMISO_RECHAZADO', v_p_sol, v_analista, v_p_rev, NULL,
                                'Tu solicitud de permiso de edición fue rechazada.', v_p_det);
                        ELSIF v_p_est = 'REVOCADO' THEN
                            PERFORM public.sync_alerta('PERMISO_REVOCADO', v_p_sol, v_analista, v_p_rev, NULL,
                                'Tu permiso de edición fue revocado por el dueño de la revisión.', v_p_det);
                        END IF;
                    END IF;
                END;
            END IF;

            -- Cambio en revisión ajena (con permiso): una alerta por revisión y lote (9.5).
            IF v_rev IS NOT NULL AND v_estado <> 'descartado' THEN
                SELECT r.id_analista_responsable INTO v_dueno FROM public.revisiones r WHERE r.id = v_rev;
                IF v_dueno IS NOT NULL AND v_dueno <> v_analista THEN
                    v_ajenos := jsonb_set(v_ajenos, ARRAY[v_rev::text],
                        COALESCE(v_ajenos -> v_rev::text, '[]'::jsonb)
                        || jsonb_build_object('tabla', v_tabla, 'id', v_id, 'op', v_op,
                                              'campos', CASE WHEN v_op = 'UPDATE' THEN v_campos - 'updated_at' END));
                END IF;
            END IF;
            -- Cargas y borrados de cédulas y nóminas en un RP compartido (D12).
            IF v_tabla IN ('archivos_cedulas', 'nominas') AND v_op IN ('INSERT', 'DELETE') AND v_estado = 'aplicado'
               AND NOT v_fusion THEN   -- una fusión es el mismo archivo ya cargado: no es carga nueva
                v_rp := COALESCE(v_campos ->> 'id_registro_patronal', v_actual ->> 'id_registro_patronal')::uuid;
                PERFORM public.sync_alerta('CARGA_EN_RP_COMPARTIDO', d.id_analista_responsable, v_analista, NULL, v_rp,
                    format('%s %s en un registro patronal donde tienes revisiones.',
                           CASE v_tabla WHEN 'archivos_cedulas' THEN 'Cédula' ELSE 'Nómina' END,
                           CASE v_op WHEN 'INSERT' THEN 'cargada' ELSE 'borrada' END),
                    jsonb_build_object('tabla', v_tabla, 'id', v_id, 'op', v_op))
                FROM (SELECT DISTINCT r.id_analista_responsable FROM public.revisiones r
                      WHERE r.id_registro_patronal = v_rp AND r.id_analista_responsable IS NOT NULL) d;
            END IF;

            -- Una fila fusionada siempre responde "fusionado" con el id del servidor (el equipo debe remapear su
            -- id local aunque todos sus campos hayan perdido por LWW; esos van en campos_descartados).
            v_res := v_res || jsonb_strip_nulls(jsonb_build_object('i', i,
                'estado', CASE WHEN v_fusion THEN 'fusionado' ELSE v_estado END,
                'id_servidor', CASE WHEN v_fusion THEN v_id END,
                'campos_descartados', CASE WHEN cardinality(v_descartados) > 0 THEN to_jsonb(v_descartados) END,
                'version', CASE WHEN v_tabla = 'exportaciones_reportes' AND v_msg IS NOT NULL THEN v_campos -> 'version' END,
                'mensaje', v_msg));
        EXCEPTION WHEN others THEN
            v_res := v_res || jsonb_build_object('i', i, 'estado',
                CASE WHEN SQLERRM LIKE 'insufficient_privilege%' THEN 'rechazado' ELSE 'error' END,
                'mensaje', SQLERRM, 'sqlstate', SQLSTATE);
        END;
    END LOOP;

    FOR k IN SELECT jsonb_object_keys(v_ajenos) LOOP
        SELECT r.id_analista_responsable INTO v_dueno FROM public.revisiones r WHERE r.id = k::uuid;
        PERFORM public.sync_alerta('CAMBIO_AJENO', v_dueno, v_analista, k::uuid, NULL,
            format('%s cambio(s) en tu revisión hechos por otro analista con permiso.', jsonb_array_length(v_ajenos -> k)),
            jsonb_build_object('cambios', v_ajenos -> k));
    END LOOP;

    RETURN jsonb_build_object('resultados', v_res, 'hlc_servidor', public.sync_hlc_servidor());
END $$;

-- ---------------------------------------------------------------------------
-- 5. Bajada: sync_cambios_desde
-- ---------------------------------------------------------------------------
-- Cambios confirmados con (xid, seq) > (p_xid, p_seq) y xid < xmin de la foto actual (nunca se salta una
-- transacción que confirmó tarde). Excluye los del propio dispositivo (ya están en el equipo).
-- Devuelve {"cambios":[{seq,xid,tabla,id,op,campos,hlc}], "cursor_xid", "cursor_seq", "hay_mas"}.
CREATE OR REPLACE FUNCTION public.sync_cambios_desde(p_xid xid8, p_seq bigint, p_dispositivo uuid, p_limite int DEFAULT 1000)
RETURNS jsonb
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
    v_tope xid8 := pg_snapshot_xmin(pg_current_snapshot());
    v_filas jsonb; v_ult record; v_n int; v_lim int := LEAST(GREATEST(COALESCE(p_limite, 1000), 1), 5000);
BEGIN
    IF public.sync_analista_actual() IS NULL THEN
        RAISE EXCEPTION 'El usuario % no está enlazado a ningún analista.', session_user USING ERRCODE = 'insufficient_privilege';
    END IF;
    WITH sel AS (
        SELECT c.seq, c.xid, c.tabla, c.id, c.op, c.campos, c.hlc, c.dispositivo
        FROM public.sync_cambios c
        WHERE c.xid < v_tope AND (c.xid, c.seq) > (p_xid, p_seq)
        ORDER BY c.xid, c.seq
        LIMIT v_lim
    )
    SELECT COALESCE(jsonb_agg(jsonb_build_object('seq', seq, 'xid', xid::text, 'tabla', tabla, 'id', id, 'op', op,
                                                 'campos', campos, 'hlc', hlc)
                              ORDER BY xid, seq) FILTER (WHERE dispositivo IS DISTINCT FROM p_dispositivo), '[]'::jsonb),
           count(*)
    INTO v_filas, v_n FROM sel;
    SELECT c.xid, c.seq INTO v_ult FROM public.sync_cambios c
    WHERE c.xid < v_tope AND (c.xid, c.seq) > (p_xid, p_seq)
    ORDER BY c.xid, c.seq OFFSET GREATEST(v_n - 1, 0) LIMIT 1;
    IF v_n = 0 THEN
        RETURN jsonb_build_object('cambios', '[]'::jsonb, 'cursor_xid', p_xid::text, 'cursor_seq', p_seq, 'hay_mas', false,
                                  'tope_xid', v_tope::text);
    END IF;
    UPDATE public.sync_dispositivos SET ultimo_contacto = clock_timestamp() WHERE id = p_dispositivo;
    RETURN jsonb_build_object('cambios', v_filas, 'cursor_xid', v_ult.xid::text, 'cursor_seq', v_ult.seq,
                              'hay_mas', v_n = v_lim, 'tope_xid', v_tope::text);
END $$;

-- Cursor inicial para una base recién hidratada: se llama dentro de la MISMA transacción REPEATABLE READ
-- con la que se leyeron las tablas. Todo cambio con xid >= xmin no estaba en la foto o se vuelve a aplicar
-- (aplicar es idempotente por HLC).
CREATE OR REPLACE FUNCTION public.sync_cursor_inicial() RETURNS jsonb
LANGUAGE sql STABLE AS $$
    SELECT jsonb_build_object('cursor_xid', (pg_snapshot_xmin(pg_current_snapshot())::text::numeric - 1)::text,
                              'cursor_seq', 9223372036854775807::bigint,
                              'version_esquema', (SELECT m.nombre FROM public.migraciones_aplicadas m
                                                  ORDER BY m.aplicada_at DESC, m.nombre DESC LIMIT 1))
$$;

-- ---------------------------------------------------------------------------
-- 6. Restricciones de alertas y permisos de ejecución
-- ---------------------------------------------------------------------------
ALTER TABLE public.alertas DROP CONSTRAINT IF EXISTS alertas_tipo_check;
ALTER TABLE public.alertas
    ADD CONSTRAINT alertas_tipo_check
    CHECK (tipo::text = ANY (ARRAY[
        'CAMBIO_AJENO'::character varying::text,
        'CONFLICTO_CAMPO'::character varying::text,
        'FUSION_AUTOMATICA'::character varying::text,
        'CARGA_EN_RP_COMPARTIDO'::character varying::text,
        'BORRADO_AJENO'::character varying::text,
        'CAMBIO_RECHAZADO'::character varying::text,
        'PERMISO_SOLICITADO'::character varying::text,
        'PERMISO_APROBADO'::character varying::text,
        'PERMISO_RECHAZADO'::character varying::text,
        'PERMISO_REVOCADO'::character varying::text
    ]));

REVOKE ALL ON FUNCTION public.sync_aplicar_lote(uuid, jsonb) FROM PUBLIC;
REVOKE ALL ON FUNCTION public.sync_cambios_desde(xid8, bigint, uuid, int) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.sync_aplicar_lote(uuid, jsonb) TO docu_analistas;
GRANT EXECUTE ON FUNCTION public.sync_cambios_desde(xid8, bigint, uuid, int) TO docu_analistas;
GRANT EXECUTE ON FUNCTION public.sync_cursor_inicial() TO docu_analistas;
GRANT SELECT ON public.sync_fusiones, public.sync_claves_naturales, public.sync_tablas_revision TO docu_analistas;

INSERT INTO public.migraciones_aplicadas (nombre) VALUES ('servidor_v2_funciones_sync') ON CONFLICT DO NOTHING;

COMMIT;
