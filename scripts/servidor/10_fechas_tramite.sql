-- Servidor central DocUpload — paso 10: columnas de fechas y plazos del trámite en revisiones y obras.
--
-- Ejecutar con docu_admin_temporal (o un superusuario) contra firma_fiscal_acd, después de 07_fases_revision.sql:
--   psql -h <host> -U docu_admin_temporal -d firma_fiscal_acd -f 10_fechas_tramite.sql
-- Idempotente y solo aditivo: agrega columnas NULL (fechas y si la corrección es espontánea) sin modificar datos, llaves, triggers ni funciones.
\set ON_ERROR_STOP on
BEGIN;
SET LOCAL ROLE docu_owner;
SET LOCAL lock_timeout = '5s';

-- ---------------------------------------------------------------------------
-- 1. Columnas en public.revisiones y public.registros_obras
-- ---------------------------------------------------------------------------
ALTER TABLE public.revisiones
    ADD COLUMN IF NOT EXISTS fecha_notificacion_invitacion date NULL,
    ADD COLUMN IF NOT EXISTS fecha_solicitud_prorroga date NULL,
    ADD COLUMN IF NOT EXISTS fecha_notificacion_complementaria date NULL,
    ADD COLUMN IF NOT EXISTS fecha_entrega_complementaria date NULL,
    ADD COLUMN IF NOT EXISTS fecha_notificacion_diferencias date NULL,
    ADD COLUMN IF NOT EXISTS fecha_respuesta_diferencias date NULL,
    ADD COLUMN IF NOT EXISTS fecha_conclusion_imss date NULL,
    ADD COLUMN IF NOT EXISTS fecha_notificacion_no_validacion date NULL,
    ADD COLUMN IF NOT EXISTS fecha_entrega_retomar date NULL,
    ADD COLUMN IF NOT EXISTS correccion_espontanea boolean NULL;

ALTER TABLE public.registros_obras
    ADD COLUMN IF NOT EXISTS fecha_registro_siroc date NULL;

-- ---------------------------------------------------------------------------
-- 2. Columnas espejo en revision_history (si la tabla existe; sin NOT NULL)
-- ---------------------------------------------------------------------------
DO $$
BEGIN
    IF to_regclass('revision_history.revisiones') IS NOT NULL THEN
        ALTER TABLE revision_history.revisiones
            ADD COLUMN IF NOT EXISTS fecha_notificacion_invitacion date,
            ADD COLUMN IF NOT EXISTS fecha_solicitud_prorroga date,
            ADD COLUMN IF NOT EXISTS fecha_notificacion_complementaria date,
            ADD COLUMN IF NOT EXISTS fecha_entrega_complementaria date,
            ADD COLUMN IF NOT EXISTS fecha_notificacion_diferencias date,
            ADD COLUMN IF NOT EXISTS fecha_respuesta_diferencias date,
            ADD COLUMN IF NOT EXISTS fecha_conclusion_imss date,
            ADD COLUMN IF NOT EXISTS fecha_notificacion_no_validacion date,
            ADD COLUMN IF NOT EXISTS fecha_entrega_retomar date,
            ADD COLUMN IF NOT EXISTS correccion_espontanea boolean;
    END IF;

    IF to_regclass('revision_history.registros_obras') IS NOT NULL THEN
        ALTER TABLE revision_history.registros_obras
            ADD COLUMN IF NOT EXISTS fecha_registro_siroc date;
    END IF;
END $$;

-- ---------------------------------------------------------------------------
-- 3. Comentarios de las columnas nuevas
-- ---------------------------------------------------------------------------
COMMENT ON COLUMN public.revisiones.fecha_notificacion_invitacion IS
    'Fecha opcional (tipo date) en que el patrón recibió la notificación de la invitación o requerimiento del IMSS. Se captura y sincroniza desde el modal Fechas y plazos como referencia inicial del trámite. Ejemplo: 2025-04-02.';
COMMENT ON COLUMN public.revisiones.fecha_solicitud_prorroga IS
    'Fecha opcional (tipo date) en que se presentó ante el IMSS la solicitud de prórroga para entregar la revisión patronal. Se captura y sincroniza desde el modal Fechas y plazos. Ejemplo: 2025-04-20.';
COMMENT ON COLUMN public.revisiones.fecha_notificacion_complementaria IS
    'Fecha opcional (tipo date) en que el IMSS notificó el requerimiento de información complementaria de la revisión. Sirve de base para calcular el límite de entrega complementaria en el calendario y en el modal Fechas y plazos. Ejemplo: 2025-07-01.';
COMMENT ON COLUMN public.revisiones.fecha_entrega_complementaria IS
    'Fecha opcional (tipo date) en que se entregó al IMSS la información complementaria requerida. Sirve para reiniciar el cómputo de los 120 días hábiles del IMSS en el calendario y en el modal Fechas y plazos. Ejemplo: 2025-07-15.';
COMMENT ON COLUMN public.revisiones.fecha_notificacion_diferencias IS
    'Fecha opcional (tipo date) en que se notificó el oficio de diferencias emitido por el IMSS tras revisar el trámite. Se usa para calcular la fecha límite de atención del oficio en el calendario y en el modal Fechas y plazos. Ejemplo: 2025-08-12.';
COMMENT ON COLUMN public.revisiones.fecha_respuesta_diferencias IS
    'Fecha opcional (tipo date) en que se presentó la respuesta o aclaración al oficio de diferencias del IMSS. Se captura y sincroniza desde el modal Fechas y plazos. Ejemplo: 2025-08-29.';
COMMENT ON COLUMN public.revisiones.fecha_conclusion_imss IS
    'Fecha opcional (tipo date) de conclusión del trámite ante el IMSS (oficio de conclusión o cierre de la revisión). Se captura y sincroniza desde el modal Fechas y plazos. Ejemplo: 2025-11-20.';
COMMENT ON COLUMN public.revisiones.fecha_notificacion_no_validacion IS
    'Fecha opcional (tipo date) en que el IMSS notificó la no validación de la corrección. Inicia el cómputo de 60 días naturales del criterio del despacho para retomar el trámite. Ejemplo: 2025-08-20.';
COMMENT ON COLUMN public.revisiones.fecha_entrega_retomar IS
    'Fecha opcional (tipo date) en que se entregó el escrito para retomar una corrección previamente no validada por el IMSS. Permite marcar como cumplido el plazo de seguimiento del despacho en el modal Fechas y plazos. Ejemplo: 2025-10-05.';
COMMENT ON COLUMN public.revisiones.correccion_espontanea IS
    'Indicador booleano opcional de si la corrección patronal es espontánea (true) o por invitación del IMSS (false). NULL significa que no se ha capturado y se trata como espontánea. Se elige en CORP-01 o CORP-02 y decide si aplica la aceptación por falta de respuesta en 15 días hábiles. Ejemplo: false si el patrón corrige porque recibió una invitación.';
COMMENT ON COLUMN public.registros_obras.fecha_registro_siroc IS
    'Fecha opcional (tipo date) en que la obra quedó registrada en el sistema SIROC del IMSS. Permite evaluar la oportunidad del registro frente a la fecha de inicio de obra en el modal Fechas y plazos. Ejemplo: 2025-03-10.';

DO $$
DECLARE
    c record;
BEGIN
    -- El historial lleva el mismo texto, como copia.
    FOR c IN
        SELECT t.relname AS tabla, a.attname AS columna, col_description(t.oid, a.attnum) AS texto
          FROM pg_class t JOIN pg_attribute a ON a.attrelid = t.oid
         WHERE t.oid IN ('public.revisiones'::regclass, 'public.registros_obras'::regclass)
           AND a.attname IN ('fecha_notificacion_invitacion', 'fecha_solicitud_prorroga', 'fecha_notificacion_complementaria', 'fecha_entrega_complementaria', 'fecha_notificacion_diferencias', 'fecha_respuesta_diferencias', 'fecha_conclusion_imss', 'fecha_notificacion_no_validacion', 'fecha_entrega_retomar', 'correccion_espontanea', 'fecha_registro_siroc')
    LOOP
        IF to_regclass('revision_history.' || c.tabla) IS NOT NULL THEN
            EXECUTE format('COMMENT ON COLUMN revision_history.%I.%I IS %L', c.tabla, c.columna,
                format('Copia de «public.%s.%s» al momento del cambio. %s', c.tabla, c.columna, c.texto));
        END IF;
    END LOOP;
END $$;

-- ---------------------------------------------------------------------------
-- 4. Registro de migración
-- ---------------------------------------------------------------------------
INSERT INTO public.migraciones_aplicadas (nombre)
VALUES ('servidor_v2_fechas_tramite')
ON CONFLICT DO NOTHING;

COMMIT;
