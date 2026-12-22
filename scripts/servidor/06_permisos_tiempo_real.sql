-- Servidor central DocUpload — paso 6: permisos con vigencia/permanentes revocables, canal en tiempo real
-- (LISTEN/NOTIFY docu_permisos) y regla exacta de discrepancias por fechas de obra.
--
-- Ejecutar con docu_admin_temporal (o un superusuario) contra firma_fiscal_acd, después de 05_funciones_sync.sql:
--   psql -h <host> -U docu_admin_temporal -d firma_fiscal_acd -f 06_permisos_tiempo_real.sql
-- Idempotente y aditivo: no borra datos existentes.
\set ON_ERROR_STOP on
BEGIN;
SET LOCAL ROLE docu_owner;

-- ---------------------------------------------------------------------------
-- 1. Nuevas columnas y restricciones en public.revisiones_permisos
-- ---------------------------------------------------------------------------
ALTER TABLE public.revisiones_permisos
    ADD COLUMN IF NOT EXISTS inicia_at timestamptz,
    ADD COLUMN IF NOT EXISTS revocado_at timestamptz,
    ADD COLUMN IF NOT EXISTS id_registro_obra uuid;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'public.revisiones_permisos'::regclass
          AND conname = 'revisiones_permisos_id_registro_obra_fkey'
    ) THEN
        ALTER TABLE public.revisiones_permisos
            ADD CONSTRAINT revisiones_permisos_id_registro_obra_fkey
            FOREIGN KEY (id_registro_obra) REFERENCES public.registros_obras(id)
            ON UPDATE CASCADE ON DELETE SET NULL;
    END IF;
END $$;

ALTER TABLE public.revisiones_permisos DROP CONSTRAINT IF EXISTS revisiones_permisos_tipo_check;
ALTER TABLE public.revisiones_permisos
    ADD CONSTRAINT revisiones_permisos_tipo_check
    CHECK (tipo::text = ANY (ARRAY[
        'TEMPORAL'::character varying::text,
        'PERMANENTE'::character varying::text,
        'TRANSFERENCIA_PERMANENTE'::character varying::text
    ]));

ALTER TABLE public.revisiones_permisos DROP CONSTRAINT IF EXISTS chk_permiso_temporal_vigencia;
ALTER TABLE public.revisiones_permisos
    ADD CONSTRAINT chk_permiso_temporal_vigencia
    CHECK (tipo::text <> 'TEMPORAL'::text OR estado::text <> 'APROBADO'::text OR expira_at IS NOT NULL);

-- Mantener sincronizado el historial para que trg_revisiones_permisos_history nunca falle.
DO $$
BEGIN
    IF to_regclass('revision_history.revisiones_permisos') IS NOT NULL THEN
        ALTER TABLE revision_history.revisiones_permisos
            ADD COLUMN IF NOT EXISTS inicia_at timestamptz,
            ADD COLUMN IF NOT EXISTS revocado_at timestamptz,
            ADD COLUMN IF NOT EXISTS id_registro_obra uuid;
    END IF;
END $$;

-- Tipos de alertas adicionales para eventos de permisos.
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

-- ---------------------------------------------------------------------------
-- 2. Regla exacta de permisos en sync_puede_editar
-- ---------------------------------------------------------------------------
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

-- ---------------------------------------------------------------------------
-- 3. Notificación en tiempo real (LISTEN/NOTIFY docu_permisos)
-- ---------------------------------------------------------------------------
CREATE OR REPLACE FUNCTION public.docu_notificar_permiso() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
BEGIN
    PERFORM pg_notify(
        'docu_permisos',
        json_build_object(
            'id', NEW.id,
            'id_revision', NEW.id_revision,
            'id_registro_obra', NEW.id_registro_obra,
            'dueno', NEW.id_analista_dueno,
            'solicitante', NEW.id_analista_solicitante,
            'tipo', NEW.tipo,
            'estado', NEW.estado
        )::text
    );
    RETURN NULL;
END $$;

REVOKE EXECUTE ON FUNCTION public.docu_notificar_permiso() FROM PUBLIC;

DROP TRIGGER IF EXISTS trg_revisiones_permisos_notify ON public.revisiones_permisos;
CREATE TRIGGER trg_revisiones_permisos_notify
    AFTER INSERT OR UPDATE ON public.revisiones_permisos
    FOR EACH ROW EXECUTE FUNCTION public.docu_notificar_permiso();

-- ---------------------------------------------------------------------------
-- 4. Regla exacta de discrepancias por fechas de obra (Módulo A.1)
-- ---------------------------------------------------------------------------
-- Únicamente marca discrepancia cuando los días de obra son negativos o cuando una obra asignada
-- no abarca los días de obra dentro de sus fechas de vigencia en el mes del periodo.
CREATE OR REPLACE FUNCTION public.check_reportes_detalles_liquidaciones_tope_dias() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    v_obra_ini DATE;
    v_obra_fin DATE;
    v_mes VARCHAR(15);
    v_anio SMALLINT;
    v_mes_num INT;
    v_month_start DATE;
    v_month_end DATE;
    v_obra_start DATE;
    v_obra_end DATE;
    v_dias_obra_mes INT;
    v_obs TEXT := NULL;
BEGIN
    IF current_setting('docu.origen', true) = 'sync' THEN RETURN NEW; END IF;

    NEW.tiene_inconsistencia := FALSE;
    NEW.observacion_validacion := NULL;

    IF NEW.dias_registro_obra IS NOT NULL AND NEW.dias_registro_obra < 0 THEN
        NEW.tiene_inconsistencia := TRUE;
        NEW.observacion_validacion := format('Los días de obra no pueden ser negativos (%s).', NEW.dias_registro_obra);
        RETURN NEW;
    END IF;

    IF NEW.id_registro_obra IS NOT NULL AND NEW.dias_registro_obra IS NOT NULL AND NEW.dias_registro_obra > 0 THEN
        SELECT fecha_inicio, fecha_fin INTO v_obra_ini, v_obra_fin
        FROM public.registros_obras
        WHERE id = NEW.id_registro_obra;

        SELECT UPPER(TRIM(rl.mes_periodo)), rl.anio_periodo
        INTO v_mes, v_anio
        FROM public.reportes_liquidaciones rl
        WHERE rl.id = NEW.id_reporte_liquidacion;

        IF v_mes IS NOT NULL AND v_anio IS NOT NULL THEN
            v_mes_num := CASE v_mes
                WHEN 'ENERO' THEN 1 WHEN 'FEBRERO' THEN 2 WHEN 'MARZO' THEN 3
                WHEN 'ABRIL' THEN 4 WHEN 'MAYO' THEN 5 WHEN 'JUNIO' THEN 6
                WHEN 'JULIO' THEN 7 WHEN 'AGOSTO' THEN 8 WHEN 'SEPTIEMBRE' THEN 9 WHEN 'SETIEMBRE' THEN 9
                WHEN 'OCTUBRE' THEN 10 WHEN 'NOVIEMBRE' THEN 11 WHEN 'DICIEMBRE' THEN 12
                WHEN '1' THEN 1 WHEN '01' THEN 1 WHEN '2' THEN 2 WHEN '02' THEN 2
                WHEN '3' THEN 3 WHEN '03' THEN 3 WHEN '4' THEN 4 WHEN '04' THEN 4
                WHEN '5' THEN 5 WHEN '05' THEN 5 WHEN '6' THEN 6 WHEN '06' THEN 6
                WHEN '7' THEN 7 WHEN '07' THEN 7 WHEN '8' THEN 8 WHEN '08' THEN 8
                WHEN '9' THEN 9 WHEN '09' THEN 9 WHEN '10' THEN 10 WHEN '11' THEN 11 WHEN '12' THEN 12
                ELSE NULL
            END;

            IF v_mes_num IS NOT NULL THEN
                v_month_start := make_date(v_anio::int, v_mes_num, 1);
                v_month_end := (v_month_start + interval '1 month' - interval '1 day')::date;
                v_obra_start := GREATEST(v_month_start, COALESCE(v_obra_ini, v_month_start));
                v_obra_end := LEAST(v_month_end, COALESCE(v_obra_fin, v_month_end));

                IF v_obra_start <= v_obra_end THEN
                    v_dias_obra_mes := (v_obra_end - v_obra_start) + 1;
                ELSE
                    v_dias_obra_mes := 0;
                END IF;

                IF v_dias_obra_mes = 0 THEN
                    NEW.tiene_inconsistencia := TRUE;
                    v_obs := format('La obra no tiene vigencia en el periodo %s/%s (0 días cubiertos).', v_mes, v_anio);
                ELSIF NEW.dias_registro_obra > v_dias_obra_mes THEN
                    NEW.tiene_inconsistencia := TRUE;
                    v_obs := format('Días de obra (%s) exceden los días que abarca la obra en %s/%s (%s días).', NEW.dias_registro_obra, v_mes, v_anio, v_dias_obra_mes);
                END IF;
            END IF;
        END IF;
    END IF;

    NEW.observacion_validacion := v_obs;
    RETURN NEW;
END $$;

-- ---------------------------------------------------------------------------
-- 5. Permisos y registro de migración
-- ---------------------------------------------------------------------------
GRANT SELECT ON public.revisiones_permisos, public.alertas TO docu_analistas;

INSERT INTO public.migraciones_aplicadas (nombre) VALUES ('servidor_v2_permisos_tiempo_real') ON CONFLICT DO NOTHING;

COMMIT;
