-- Servidor central DocUpload — paso 9: quita dos índices y una llave foránea repetidos.
--
-- Ejecutar con docu_admin_temporal (o un superusuario) contra firma_fiscal_acd, después de 08_comentarios.sql:
--   psql -h <host> -U docu_admin_temporal -d firma_fiscal_acd -f 09_quitar_duplicados.sql
-- Idempotente. No cambia datos. Solo quita un objeto si existe su gemelo con la misma definición; si no, se detiene.
\set ON_ERROR_STOP on
BEGIN;
SET LOCAL lock_timeout = '10s';

DO $$
DECLARE
    r record;
    v_sobra text;
    v_queda text;
BEGIN
    -- Índices: misma tabla, columnas, tipo y condición; solo cambia el nombre
    FOR r IN SELECT * FROM (VALUES
        ('idx_liquidaciones_empleado', 'idx_liquidaciones_id_empleado'),
        ('idx_vinculaciones_obras_id_obra', 'idx_vinculaciones_obras_id_registro_obra')
    ) AS t(sobra, queda) LOOP
        CONTINUE WHEN to_regclass('public.' || r.sobra) IS NULL;
        v_sobra := replace(pg_get_indexdef(to_regclass('public.' || r.sobra)), r.sobra, '#');
        v_queda := replace(pg_get_indexdef(to_regclass('public.' || r.queda)), r.queda, '#');
        IF v_sobra IS DISTINCT FROM v_queda THEN
            RAISE EXCEPTION 'No se quita %: % no existe o no es igual', r.sobra, r.queda;
        END IF;
        EXECUTE format('DROP INDEX public.%I', r.sobra);
        RAISE NOTICE 'Índice repetido quitado: %', r.sobra;
    END LOOP;

    -- Llave foránea de reportes_liquidaciones.id_revision
    SELECT pg_get_constraintdef(oid) INTO v_sobra FROM pg_constraint
     WHERE conrelid = 'public.reportes_liquidaciones'::regclass AND conname = 'fk_reportes_liquidaciones_revision';
    IF v_sobra IS NOT NULL THEN
        SELECT pg_get_constraintdef(oid) INTO v_queda FROM pg_constraint
         WHERE conrelid = 'public.reportes_liquidaciones'::regclass AND conname = 'fk_reportes_liquidaciones_id_revision' AND convalidated;
        IF v_sobra IS DISTINCT FROM v_queda THEN
            RAISE EXCEPTION 'No se quita fk_reportes_liquidaciones_revision: su gemela no existe o no es igual';
        END IF;
        ALTER TABLE public.reportes_liquidaciones DROP CONSTRAINT fk_reportes_liquidaciones_revision;
        RAISE NOTICE 'Llave repetida quitada: fk_reportes_liquidaciones_revision';
    END IF;
END $$;

INSERT INTO public.migraciones_aplicadas (nombre) VALUES ('servidor_v2_quitar_duplicados') ON CONFLICT DO NOTHING;
COMMIT;
