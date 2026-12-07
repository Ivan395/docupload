-- Servidor central DocUpload — paso 2: preparación para la sincronización de dos vías (análisis v2, sección 11.2).
-- Ejecutar con un superusuario contra firma_fiscal_acd, DESPUÉS de restaurar los datos:
--   psql -h <host> -U <superusuario> -d firma_fiscal_acd -f 02_preparar_servidor_v2.sql
-- Idempotente y aditivo: no borra datos ni columnas. Todo ocurre en una sola transacción.
-- Pendiente (Fase 5, junto con el cliente): funciones sync_aplicar_lote y sync_cambios_desde.
\set ON_ERROR_STOP on
BEGIN;
SET LOCAL ROLE docu_owner;

-- ---------------------------------------------------------------------------
-- 1. Tablas nuevas
-- ---------------------------------------------------------------------------
ALTER TABLE public.analistas ADD COLUMN IF NOT EXISTS usuario_pg varchar(63);
CREATE UNIQUE INDEX IF NOT EXISTS uq_analistas_usuario_pg ON public.analistas(usuario_pg) WHERE usuario_pg IS NOT NULL;

CREATE TABLE IF NOT EXISTS public.sync_dispositivos (
    id              uuid PRIMARY KEY,
    id_analista     uuid REFERENCES public.analistas(id) ON UPDATE CASCADE ON DELETE SET NULL,
    nombre          varchar(150),
    sistema         varchar(50),
    version_app     varchar(30),
    ultimo_contacto timestamptz,
    inserted_at     timestamptz NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at      timestamptz NOT NULL DEFAULT CURRENT_TIMESTAMP
);

-- Bitácora de cambios confirmados: la bajan los equipos con un cursor por xid8.
CREATE TABLE IF NOT EXISTS public.sync_cambios (
    seq         bigserial PRIMARY KEY,
    xid         xid8 NOT NULL DEFAULT pg_current_xact_id(),
    tabla       varchar(63) NOT NULL,
    id          uuid NOT NULL,
    op          varchar(6) NOT NULL CHECK (op IN ('INSERT','UPDATE','DELETE')),
    campos      jsonb,
    hlc         varchar(64),
    dispositivo uuid,
    usuario_pg  varchar(63) NOT NULL DEFAULT session_user,
    inserted_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX IF NOT EXISTS idx_sync_cambios_xid ON public.sync_cambios(xid);
CREATE INDEX IF NOT EXISTS idx_sync_cambios_tabla_id ON public.sync_cambios(tabla, id);

-- Versión (HLC) de cada campo: base del LWW por campo.
CREATE TABLE IF NOT EXISTS public.sync_versiones_campo (
    tabla      varchar(63) NOT NULL,
    id         uuid NOT NULL,
    campo      varchar(63) NOT NULL,
    hlc        varchar(64) NOT NULL,
    usuario_pg varchar(63),
    PRIMARY KEY (tabla, id, campo)
);

CREATE TABLE IF NOT EXISTS public.revisiones_permisos (
    id                      uuid PRIMARY KEY DEFAULT uuidv7(),
    id_revision             uuid NOT NULL REFERENCES public.revisiones(id) ON UPDATE CASCADE ON DELETE CASCADE,
    id_analista_dueno       uuid NOT NULL REFERENCES public.analistas(id) ON UPDATE CASCADE,
    id_analista_solicitante uuid NOT NULL REFERENCES public.analistas(id) ON UPDATE CASCADE,
    tipo                    varchar(25) NOT NULL CHECK (tipo IN ('TEMPORAL','TRANSFERENCIA_PERMANENTE')),
    estado                  varchar(20) NOT NULL DEFAULT 'PENDIENTE'
                            CHECK (estado IN ('PENDIENTE','APROBADO','RECHAZADO','REVOCADO','EXPIRADO')),
    vigencia_horas          integer CHECK (vigencia_horas IS NULL OR vigencia_horas > 0),
    aprobado_at             timestamptz,
    expira_at               timestamptz,
    motivo                  text,
    inserted_at             timestamptz NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at              timestamptz NOT NULL DEFAULT CURRENT_TIMESTAMP,
    CONSTRAINT chk_permiso_temporal_vigencia CHECK (tipo <> 'TEMPORAL' OR estado <> 'APROBADO' OR expira_at IS NOT NULL)
);
CREATE INDEX IF NOT EXISTS idx_revisiones_permisos_revision ON public.revisiones_permisos(id_revision, estado);

CREATE TABLE IF NOT EXISTS public.alertas (
    id                  uuid PRIMARY KEY DEFAULT uuidv7(),
    tipo                varchar(30) NOT NULL CHECK (tipo IN ('CAMBIO_AJENO','CONFLICTO_CAMPO','FUSION_AUTOMATICA',
                                                            'CARGA_EN_RP_COMPARTIDO','BORRADO_AJENO','CAMBIO_RECHAZADO')),
    id_analista_destino uuid REFERENCES public.analistas(id) ON UPDATE CASCADE ON DELETE CASCADE,
    id_analista_autor   uuid REFERENCES public.analistas(id) ON UPDATE CASCADE ON DELETE SET NULL,
    id_revision         uuid REFERENCES public.revisiones(id) ON UPDATE CASCADE ON DELETE CASCADE,
    id_registro_patronal uuid REFERENCES public.registros_patronales(id) ON UPDATE CASCADE ON DELETE CASCADE,
    resumen             text NOT NULL,
    detalle             jsonb,
    leida               boolean NOT NULL DEFAULT false,
    inserted_at         timestamptz NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at          timestamptz NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE INDEX IF NOT EXISTS idx_alertas_destino_no_leidas ON public.alertas(id_analista_destino) WHERE NOT leida;

-- ---------------------------------------------------------------------------
-- 2. inserted_at / updated_at en todas las tablas de negocio
-- ---------------------------------------------------------------------------
DO $$
DECLARE t text;
BEGIN
    FOR t IN SELECT c.relname FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
             WHERE n.nspname = 'public' AND c.relkind = 'r'
               AND c.relname <> 'migraciones_aplicadas' AND c.relname NOT LIKE 'sync\_%'
    LOOP
        EXECUTE format('ALTER TABLE public.%I ADD COLUMN IF NOT EXISTS inserted_at timestamptz', t);
        EXECUTE format('ALTER TABLE public.%I ADD COLUMN IF NOT EXISTS updated_at timestamptz', t);
    END LOOP;
END $$;

-- Valores iniciales tomados de created_at, sin disparar triggers de historial ni de negocio.
RESET ROLE;
SET LOCAL session_replication_role = replica;
DO $$
DECLARE t text; tiene_created boolean;
BEGIN
    FOR t IN SELECT c.relname FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
             WHERE n.nspname = 'public' AND c.relkind = 'r'
               AND c.relname <> 'migraciones_aplicadas' AND c.relname NOT LIKE 'sync\_%'
    LOOP
        SELECT EXISTS (SELECT 1 FROM information_schema.columns
                       WHERE table_schema = 'public' AND table_name = t AND column_name = 'created_at') INTO tiene_created;
        IF tiene_created THEN
            EXECUTE format('UPDATE public.%I SET inserted_at = COALESCE(inserted_at, created_at, CURRENT_TIMESTAMP),
                                                 updated_at  = COALESCE(updated_at,  created_at, CURRENT_TIMESTAMP)
                            WHERE inserted_at IS NULL OR updated_at IS NULL', t);
        ELSE
            EXECUTE format('UPDATE public.%I SET inserted_at = COALESCE(inserted_at, CURRENT_TIMESTAMP),
                                                 updated_at  = COALESCE(updated_at,  CURRENT_TIMESTAMP)
                            WHERE inserted_at IS NULL OR updated_at IS NULL', t);
        END IF;
    END LOOP;
END $$;
SET LOCAL session_replication_role = origin;
SET LOCAL ROLE docu_owner;

DO $$
DECLARE t text;
BEGIN
    FOR t IN SELECT c.relname FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
             WHERE n.nspname = 'public' AND c.relkind = 'r'
               AND c.relname <> 'migraciones_aplicadas' AND c.relname NOT LIKE 'sync\_%'
    LOOP
        EXECUTE format('ALTER TABLE public.%I ALTER COLUMN inserted_at SET DEFAULT CURRENT_TIMESTAMP,
                                              ALTER COLUMN inserted_at SET NOT NULL,
                                              ALTER COLUMN updated_at  SET DEFAULT CURRENT_TIMESTAMP,
                                              ALTER COLUMN updated_at  SET NOT NULL', t);
    END LOOP;
END $$;

-- updated_at se actualiza en cada UPDATE; en sesiones de sincronización se respeta el valor que envía el equipo.
CREATE OR REPLACE FUNCTION public.docu_actualizar_updated_at() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF current_setting('docu.origen', true) IS DISTINCT FROM 'sync'
       OR NEW.updated_at IS NOT DISTINCT FROM OLD.updated_at THEN
        NEW.updated_at := clock_timestamp();
    END IF;
    RETURN NEW;
END $$;

-- ---------------------------------------------------------------------------
-- 3. Bitácora de cambios (sync_cambios) para la bajada de los equipos
-- ---------------------------------------------------------------------------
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

    IF TG_OP = 'INSERT' THEN
        INSERT INTO public.sync_cambios (tabla, id, op, campos, hlc, dispositivo)
        VALUES (TG_TABLE_NAME, NEW.id, 'INSERT', to_jsonb(NEW), v_hlc, v_disp);
    ELSIF TG_OP = 'UPDATE' THEN
        IF NEW.id IS DISTINCT FROM OLD.id THEN
            -- Cambio de llave (fusión por clave natural): baja como borrado + alta.
            INSERT INTO public.sync_cambios (tabla, id, op, campos, hlc, dispositivo)
            VALUES (TG_TABLE_NAME, OLD.id, 'DELETE', jsonb_build_object('fusionado_en', NEW.id), v_hlc, v_disp),
                   (TG_TABLE_NAME, NEW.id, 'INSERT', to_jsonb(NEW), v_hlc, v_disp);
        ELSE
            SELECT jsonb_object_agg(n.key, n.value) INTO v_campos
            FROM jsonb_each(to_jsonb(NEW)) n
            WHERE (to_jsonb(OLD) -> n.key) IS DISTINCT FROM n.value
              AND n.key <> 'updated_at';
            IF v_campos IS NOT NULL THEN
                v_campos := v_campos || jsonb_build_object('updated_at', to_jsonb(NEW) -> 'updated_at');
                INSERT INTO public.sync_cambios (tabla, id, op, campos, hlc, dispositivo)
                VALUES (TG_TABLE_NAME, NEW.id, 'UPDATE', v_campos, v_hlc, v_disp);
            END IF;
        END IF;
    ELSE
        INSERT INTO public.sync_cambios (tabla, id, op, campos, hlc, dispositivo)
        VALUES (TG_TABLE_NAME, OLD.id, 'DELETE', NULL, v_hlc, v_disp);
    END IF;
    RETURN NULL;
END $$;

-- ---------------------------------------------------------------------------
-- 4. Historial (revision_history) de todas las tablas
-- ---------------------------------------------------------------------------
DO $$
DECLARE t text; col text;
BEGIN
    FOR t IN SELECT c.relname FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
             WHERE n.nspname = 'public' AND c.relkind = 'r'
               AND c.relname <> 'migraciones_aplicadas' AND c.relname NOT LIKE 'sync\_%'
    LOOP
        IF to_regclass(format('revision_history.%I', t)) IS NULL THEN
            EXECUTE format('CREATE TABLE revision_history.%I (LIKE public.%I)', t, t);
            EXECUTE format('ALTER TABLE revision_history.%I
                                ADD COLUMN modified_at timestamptz DEFAULT CURRENT_TIMESTAMP,
                                ADD COLUMN event_name char(10)', t);
            EXECUTE format('CREATE INDEX ON revision_history.%I (id)', t);
        END IF;
        -- Columnas que existan en public y falten en el historial (incluye inserted_at/updated_at).
        FOR col IN SELECT format('%I %s', a.attname, format_type(a.atttypid, a.atttypmod))
                   FROM pg_attribute a
                   WHERE a.attrelid = format('public.%I', t)::regclass AND a.attnum > 0 AND NOT a.attisdropped
                     AND NOT EXISTS (SELECT 1 FROM pg_attribute h
                                     WHERE h.attrelid = format('revision_history.%I', t)::regclass
                                       AND h.attname = a.attname AND NOT h.attisdropped)
        LOOP
            EXECUTE format('ALTER TABLE revision_history.%I ADD COLUMN %s', t, col);
        END LOOP;
        -- El historial no lleva restricciones NOT NULL (guarda también filas borradas).
        FOR col IN SELECT a.attname FROM pg_attribute a
                   WHERE a.attrelid = format('revision_history.%I', t)::regclass
                     AND a.attnum > 0 AND NOT a.attisdropped AND a.attnotnull
        LOOP
            EXECUTE format('ALTER TABLE revision_history.%I ALTER COLUMN %I DROP NOT NULL', t, col);
        END LOOP;
    END LOOP;
END $$;

-- ---------------------------------------------------------------------------
-- 5. Triggers por tabla: updated_at, bitácora de cambios e historial
-- ---------------------------------------------------------------------------
DO $$
DECLARE t text;
BEGIN
    FOR t IN SELECT c.relname FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
             WHERE n.nspname = 'public' AND c.relkind = 'r'
               AND c.relname <> 'migraciones_aplicadas' AND c.relname NOT LIKE 'sync\_%'
    LOOP
        EXECUTE format('DROP TRIGGER IF EXISTS %I ON public.%I', 'trg_' || t || '_updated_at', t);
        EXECUTE format('CREATE TRIGGER %I BEFORE UPDATE ON public.%I
                        FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at()', 'trg_' || t || '_updated_at', t);

        EXECUTE format('DROP TRIGGER IF EXISTS %I ON public.%I', 'trg_' || t || '_sync', t);
        EXECUTE format('CREATE TRIGGER %I AFTER INSERT OR UPDATE OR DELETE ON public.%I
                        FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio()', 'trg_' || t || '_sync', t);

        -- Historial: solo si la tabla aún no tiene un trigger que llame a log_revision_history.
        IF NOT EXISTS (SELECT 1 FROM pg_trigger g JOIN pg_proc p ON p.oid = g.tgfoid
                       WHERE g.tgrelid = format('public.%I', t)::regclass AND NOT g.tgisinternal
                         AND p.proname = 'log_revision_history') THEN
            EXECUTE format('CREATE TRIGGER %I AFTER INSERT OR UPDATE OR DELETE ON public.%I
                            FOR EACH ROW EXECUTE FUNCTION public.log_revision_history()', 'trg_' || t || '_history', t);
        END IF;
    END LOOP;
END $$;

-- ---------------------------------------------------------------------------
-- 6. Triggers de negocio: no reescriben filas que llegan de la sincronización
-- ---------------------------------------------------------------------------
DO $$
DECLARE f text; def text;
BEGIN
    FOREACH f IN ARRAY ARRAY['clean_and_uppercase_entity_fields', 'normalizar_rp_obra',
                             'check_reportes_detalles_liquidaciones_tope_dias']
    LOOP
        SELECT pg_get_functiondef(p.oid) INTO def
        FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace
        WHERE n.nspname = 'public' AND p.proname = f;
        IF def IS NULL THEN
            RAISE WARNING 'No existe la función public.%; se omite.', f;
        ELSIF position('docu.origen' IN def) = 0 THEN
            -- Primera palabra BEGIN = inicio del bloque principal (el encabezado no la contiene).
            def := regexp_replace(def, '\mBEGIN\M',
                    E'BEGIN\n    IF current_setting(''docu.origen'', true) = ''sync'' THEN RETURN NEW; END IF;', 'i');
            EXECUTE def;
        END IF;
    END LOOP;
END $$;

-- ---------------------------------------------------------------------------
-- 7. Permisos del grupo de analistas (solo lectura por ahora)
-- ---------------------------------------------------------------------------
GRANT USAGE ON SCHEMA public TO docu_analistas;
GRANT SELECT ON ALL TABLES IN SCHEMA public TO docu_analistas;
ALTER DEFAULT PRIVILEGES FOR ROLE docu_owner IN SCHEMA public GRANT SELECT ON TABLES TO docu_analistas;
REVOKE EXECUTE ON FUNCTION public.docu_registrar_cambio() FROM PUBLIC;

INSERT INTO public.migraciones_aplicadas (nombre) VALUES ('servidor_v2_preparacion') ON CONFLICT DO NOTHING;

COMMIT;
