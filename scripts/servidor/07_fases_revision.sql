-- Servidor central DocUpload — paso 7: fases con historial en las revisiones.
--
-- Ejecutar con docu_admin_temporal (o un superusuario) contra firma_fiscal_acd, después de 06_permisos_tiempo_real.sql:
--   psql -h <host> -U docu_admin_temporal -d firma_fiscal_acd -f 07_fases_revision.sql
-- Idempotente y aditivo: no borra estatus anteriores ni datos existentes.
-- Los triggers de sincronización permanecen activos para que los equipos bajen los cambios sin provocar alertas.
\set ON_ERROR_STOP on
BEGIN;
SET LOCAL ROLE docu_owner;

-- ---------------------------------------------------------------------------
-- 1. Tabla public.revisiones_fases, índice y comentarios
-- ---------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS public.revisiones_fases (
    id                  uuid PRIMARY KEY DEFAULT uuidv7(),
    id_revision         uuid NOT NULL REFERENCES public.revisiones(id) ON UPDATE CASCADE ON DELETE CASCADE,
    tipo                varchar(20) NOT NULL CHECK (tipo IN ('REVISION', 'DICTAMEN_IMSS')),
    id_estatus          uuid NOT NULL REFERENCES public.estatus(id) ON UPDATE CASCADE ON DELETE RESTRICT,
    id_estatus_anterior uuid NULL REFERENCES public.estatus(id) ON UPDATE CASCADE ON DELETE RESTRICT,
    movimiento          varchar(15) NOT NULL CHECK (movimiento IN ('INICIO', 'AVANCE', 'RETROCESO', 'CONVERSION')),
    cambiado_at         timestamptz NOT NULL DEFAULT CURRENT_TIMESTAMP,
    id_analista         uuid NULL REFERENCES public.analistas(id) ON UPDATE CASCADE ON DELETE SET NULL,
    inserted_at         timestamptz NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at          timestamptz NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE INDEX IF NOT EXISTS idx_revisiones_fases_rev_tipo_fecha
    ON public.revisiones_fases (id_revision, tipo, cambiado_at);

COMMENT ON TABLE public.revisiones_fases IS
    'Historial de movimientos de fase (estatus de revisión y dictamen IMSS) de cada revisión.';
COMMENT ON COLUMN public.revisiones_fases.id IS
    'Identificador único (UUIDv7) del evento de fase.';
COMMENT ON COLUMN public.revisiones_fases.id_revision IS
    'Revisión a la que pertenece el movimiento de fase.';
COMMENT ON COLUMN public.revisiones_fases.tipo IS
    'Línea de avance: REVISION (estatus de la revisión) o DICTAMEN_IMSS (estatus del dictamen IMSS).';
COMMENT ON COLUMN public.revisiones_fases.id_estatus IS
    'Estatus al que quedó la revisión tras este movimiento.';
COMMENT ON COLUMN public.revisiones_fases.id_estatus_anterior IS
    'Estatus previo al movimiento (NULL en INICIO o en la primera fase de CONVERSION).';
COMMENT ON COLUMN public.revisiones_fases.movimiento IS
    'Tipo de movimiento: INICIO, AVANCE, RETROCESO o CONVERSION (migración de datos previos).';
COMMENT ON COLUMN public.revisiones_fases.cambiado_at IS
    'Fecha y hora en que ocurrió el cambio de fase.';
COMMENT ON COLUMN public.revisiones_fases.id_analista IS
    'Analista que realizó el cambio (o responsable de la revisión en la conversión inicial).';
COMMENT ON COLUMN public.revisiones_fases.inserted_at IS
    'Fecha y hora de inserción del registro para sincronización.';
COMMENT ON COLUMN public.revisiones_fases.updated_at IS
    'Fecha y hora de última modificación del registro para sincronización.';

-- ---------------------------------------------------------------------------
-- 2. Espejo en revision_history y triggers (updated_at, sync, history)
-- ---------------------------------------------------------------------------
DO $$
DECLARE col text;
BEGIN
    IF to_regclass('revision_history.revisiones_fases') IS NULL THEN
        CREATE TABLE revision_history.revisiones_fases (LIKE public.revisiones_fases);
        ALTER TABLE revision_history.revisiones_fases
            ADD COLUMN modified_at timestamptz DEFAULT CURRENT_TIMESTAMP,
            ADD COLUMN event_name char(10);
        CREATE INDEX ON revision_history.revisiones_fases (id);
    END IF;
    -- El historial no lleva restricciones NOT NULL (guarda también filas borradas).
    FOR col IN
        SELECT a.attname
        FROM pg_attribute a
        WHERE a.attrelid = 'revision_history.revisiones_fases'::regclass
          AND a.attnum > 0 AND NOT a.attisdropped AND a.attnotnull
    LOOP
        EXECUTE format('ALTER TABLE revision_history.revisiones_fases ALTER COLUMN %I DROP NOT NULL', col);
    END LOOP;
END $$;

DROP TRIGGER IF EXISTS trg_revisiones_fases_updated_at ON public.revisiones_fases;
CREATE TRIGGER trg_revisiones_fases_updated_at
    BEFORE UPDATE ON public.revisiones_fases
    FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();

DROP TRIGGER IF EXISTS trg_revisiones_fases_sync ON public.revisiones_fases;
CREATE TRIGGER trg_revisiones_fases_sync
    AFTER INSERT OR UPDATE OR DELETE ON public.revisiones_fases
    FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();

DROP TRIGGER IF EXISTS trg_revisiones_fases_history ON public.revisiones_fases;
CREATE TRIGGER trg_revisiones_fases_history
    AFTER INSERT OR UPDATE OR DELETE ON public.revisiones_fases
    FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();

-- ---------------------------------------------------------------------------
-- 3. Protección de FK en revisiones.id_estatus / id_estatus_imss (RESTRICT)
-- ---------------------------------------------------------------------------
-- Antes eran ON DELETE CASCADE: borrar un estatus eliminaba revisiones completas.
DO $$
DECLARE
    r record;
    -- Recrear una llave borra su comentario: se guardan antes y se devuelven al final.
    v_com_estatus text := (SELECT obj_description(oid, 'pg_constraint') FROM pg_constraint
                            WHERE conrelid = 'public.revisiones'::regclass AND conname = 'fk_revisiones_id_estatus');
    v_com_imss    text := (SELECT obj_description(oid, 'pg_constraint') FROM pg_constraint
                            WHERE conrelid = 'public.revisiones'::regclass AND conname = 'fk_revisiones_id_estatus_imss');
BEGIN
    FOR r IN
        SELECT conname
        FROM pg_constraint
        WHERE conrelid = 'public.revisiones'::regclass
          AND contype = 'f'
          AND confrelid = 'public.estatus'::regclass
          AND array_length(conkey, 1) = 1
          AND (SELECT attname FROM pg_attribute WHERE attrelid = conrelid AND attnum = conkey[1])
              IN ('id_estatus', 'id_estatus_imss')
          AND NOT (
              conname IN ('fk_revisiones_id_estatus', 'fk_revisiones_id_estatus_imss')
              AND confupdtype = 'c'
              AND confdeltype = 'r'
          )
    LOOP
        EXECUTE format('ALTER TABLE public.revisiones DROP CONSTRAINT %I', r.conname);
    END LOOP;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'public.revisiones'::regclass
          AND conname = 'fk_revisiones_id_estatus'
    ) THEN
        ALTER TABLE public.revisiones
            ADD CONSTRAINT fk_revisiones_id_estatus
            FOREIGN KEY (id_estatus) REFERENCES public.estatus(id)
            ON UPDATE CASCADE ON DELETE RESTRICT;
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'public.revisiones'::regclass
          AND conname = 'fk_revisiones_id_estatus_imss'
    ) THEN
        ALTER TABLE public.revisiones
            ADD CONSTRAINT fk_revisiones_id_estatus_imss
            FOREIGN KEY (id_estatus_imss) REFERENCES public.estatus(id)
            ON UPDATE CASCADE ON DELETE RESTRICT;
    END IF;

    IF v_com_estatus IS NOT NULL THEN
        EXECUTE format('COMMENT ON CONSTRAINT fk_revisiones_id_estatus ON public.revisiones IS %L', v_com_estatus);
    END IF;
    IF v_com_imss IS NOT NULL THEN
        EXECUTE format('COMMENT ON CONSTRAINT fk_revisiones_id_estatus_imss ON public.revisiones IS %L', v_com_imss);
    END IF;
END $$;

-- ---------------------------------------------------------------------------
-- 4. Registro en sincronización y permisos
-- ---------------------------------------------------------------------------
INSERT INTO public.sync_tablas_revision (tabla, via_columna, via_tabla)
VALUES ('revisiones_fases', 'id_revision', NULL)
ON CONFLICT (tabla) DO UPDATE SET via_columna = excluded.via_columna, via_tabla = excluded.via_tabla;

GRANT SELECT ON public.revisiones_fases TO docu_analistas;

-- ---------------------------------------------------------------------------
-- 5. Catálogo canónico de estatus y conversión idempotente de revisiones previas
-- ---------------------------------------------------------------------------
INSERT INTO public.estatus (nombre) VALUES
    ('INICIADA'),
    ('EN REVISIÓN'),
    ('FINALIZADA'),
    ('CORP 01'),
    ('CORP 02'),
    ('CORP 03')
ON CONFLICT (nombre) DO NOTHING;

DO $$
DECLARE
    v_ahora           timestamptz := CURRENT_TIMESTAMP;
    v_id_iniciada     uuid;
    v_id_en_revision  uuid;
    v_id_finalizada   uuid;
    v_id_corp01       uuid;
    v_id_corp02       uuid;
    v_id_corp03       uuid;
    r                 record;
    v_norm            text;
    v_idx             int;
    v_dest            uuid;
    v_f0              timestamptz;
    v_f1              timestamptz;
    v_f2              timestamptz;
BEGIN
    SELECT id INTO STRICT v_id_iniciada    FROM public.estatus WHERE nombre = 'INICIADA';
    SELECT id INTO STRICT v_id_en_revision FROM public.estatus WHERE nombre = 'EN REVISIÓN';
    SELECT id INTO STRICT v_id_finalizada  FROM public.estatus WHERE nombre = 'FINALIZADA';
    SELECT id INTO STRICT v_id_corp01      FROM public.estatus WHERE nombre = 'CORP 01';
    SELECT id INTO STRICT v_id_corp02      FROM public.estatus WHERE nombre = 'CORP 02';
    SELECT id INTO STRICT v_id_corp03      FROM public.estatus WHERE nombre = 'CORP 03';

    -- Conversión de tipo REVISION (solo revisiones sin historial de REVISION).
    FOR r IN
        SELECT rev.id,
               rev.id_estatus,
               rev.created_at,
               rev.id_analista_responsable,
               e.nombre AS estatus_nombre
        FROM public.revisiones rev
        LEFT JOIN public.estatus e ON e.id = rev.id_estatus
        WHERE NOT EXISTS (
            SELECT 1 FROM public.revisiones_fases f
            WHERE f.id_revision = rev.id AND f.tipo = 'REVISION'
        )
        ORDER BY rev.created_at NULLS FIRST, rev.id
    LOOP
        v_norm := translate(
            upper(regexp_replace(btrim(COALESCE(r.estatus_nombre, '')), '\s+', ' ', 'g')),
            'ÁÉÍÓÚÜÀÈÌÒÙÂÊÎÔÛÃÕ',
            'AEIOUUAEIOUAEIOUAO'
        );
        IF v_norm = 'FINALIZADA' THEN
            v_idx := 2;
            v_dest := v_id_finalizada;
        ELSIF v_norm = '' OR v_norm = 'INICIADA' THEN
            v_idx := 0;
            v_dest := v_id_iniciada;
        ELSE
            v_idx := 1;
            v_dest := v_id_en_revision;
        END IF;

        IF r.id_estatus IS DISTINCT FROM v_dest THEN
            UPDATE public.revisiones SET id_estatus = v_dest WHERE id = r.id;
        END IF;

        v_f0 := COALESCE(r.created_at, v_ahora);
        INSERT INTO public.revisiones_fases
            (id_revision, tipo, id_estatus, id_estatus_anterior, movimiento, cambiado_at, id_analista)
        VALUES
            (r.id, 'REVISION', v_id_iniciada, NULL, 'CONVERSION', v_f0, r.id_analista_responsable);

        IF v_idx >= 1 THEN
            v_f1 := GREATEST(v_f0, v_ahora);
            INSERT INTO public.revisiones_fases
                (id_revision, tipo, id_estatus, id_estatus_anterior, movimiento, cambiado_at, id_analista)
            VALUES
                (r.id, 'REVISION', v_id_en_revision, v_id_iniciada, 'CONVERSION', v_f1, r.id_analista_responsable);
        END IF;

        IF v_idx >= 2 THEN
            v_f2 := GREATEST(v_f1, v_ahora);
            INSERT INTO public.revisiones_fases
                (id_revision, tipo, id_estatus, id_estatus_anterior, movimiento, cambiado_at, id_analista)
            VALUES
                (r.id, 'REVISION', v_id_finalizada, v_id_en_revision, 'CONVERSION', v_f2, r.id_analista_responsable);
        END IF;
    END LOOP;

    -- Conversión de tipo DICTAMEN_IMSS (solo revisiones sin historial de DICTAMEN_IMSS).
    FOR r IN
        SELECT rev.id,
               rev.id_estatus_imss,
               rev.created_at,
               rev.fecha_entrega_imss,
               rev.fecha_aprobacion_imss,
               rev.id_analista_responsable,
               e.nombre AS estatus_imss_nombre
        FROM public.revisiones rev
        LEFT JOIN public.estatus e ON e.id = rev.id_estatus_imss
        WHERE NOT EXISTS (
            SELECT 1 FROM public.revisiones_fases f
            WHERE f.id_revision = rev.id AND f.tipo = 'DICTAMEN_IMSS'
        )
        ORDER BY rev.created_at NULLS FIRST, rev.id
    LOOP
        v_norm := translate(
            upper(regexp_replace(btrim(COALESCE(r.estatus_imss_nombre, '')), '\s+', ' ', 'g')),
            'ÁÉÍÓÚÜÀÈÌÒÙÂÊÎÔÛÃÕ',
            'AEIOUUAEIOUAEIOUAO'
        );
        IF v_norm IN ('APROBADA POR IMSS', 'CORP 02', 'CORP02') THEN
            v_idx := 1;
            v_dest := v_id_corp02;
        ELSIF v_norm IN ('CORP 03', 'CORP03') THEN
            v_idx := 2;
            v_dest := v_id_corp03;
        ELSE
            v_idx := 0;
            v_dest := v_id_corp01;
        END IF;

        IF r.id_estatus_imss IS DISTINCT FROM v_dest THEN
            UPDATE public.revisiones SET id_estatus_imss = v_dest WHERE id = r.id;
        END IF;

        -- La captura en el sistema (created_at) puede ser posterior a la entrega o a la aprobación reales, por eso
        -- la primera fase toma la fecha más antigua conocida y CORP 02 conserva la fecha de aprobación.
        v_f0 := COALESCE(
            LEAST(
                r.created_at,
                (r.fecha_entrega_imss + time '12:00:00') AT TIME ZONE 'America/Monterrey',
                CASE WHEN v_idx >= 1
                     THEN (r.fecha_aprobacion_imss + time '12:00:00') AT TIME ZONE 'America/Monterrey' END
            ),
            v_ahora
        );
        INSERT INTO public.revisiones_fases
            (id_revision, tipo, id_estatus, id_estatus_anterior, movimiento, cambiado_at, id_analista)
        VALUES
            (r.id, 'DICTAMEN_IMSS', v_id_corp01, NULL, 'CONVERSION', v_f0, r.id_analista_responsable);

        IF v_idx >= 1 THEN
            v_f1 := GREATEST(
                v_f0,
                COALESCE(
                    (r.fecha_aprobacion_imss + time '12:00:00') AT TIME ZONE 'America/Monterrey',
                    v_ahora
                )
            );
            INSERT INTO public.revisiones_fases
                (id_revision, tipo, id_estatus, id_estatus_anterior, movimiento, cambiado_at, id_analista)
            VALUES
                (r.id, 'DICTAMEN_IMSS', v_id_corp02, v_id_corp01, 'CONVERSION', v_f1, r.id_analista_responsable);
        END IF;

        IF v_idx >= 2 THEN
            v_f2 := GREATEST(v_f1, v_ahora);
            INSERT INTO public.revisiones_fases
                (id_revision, tipo, id_estatus, id_estatus_anterior, movimiento, cambiado_at, id_analista)
            VALUES
                (r.id, 'DICTAMEN_IMSS', v_id_corp03, v_id_corp02, 'CONVERSION', v_f2, r.id_analista_responsable);
        END IF;
    END LOOP;
END $$;

-- ---------------------------------------------------------------------------
-- 6. Registro de migración
-- ---------------------------------------------------------------------------
INSERT INTO public.migraciones_aplicadas (nombre)
VALUES ('servidor_v2_fases_revision')
ON CONFLICT DO NOTHING;

COMMIT;
