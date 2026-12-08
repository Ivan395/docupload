-- Servidor central DocUpload — paso 0 (solo para servidores de PRUEBA y CI): esquema base sin datos.
--
-- Volcado con `pg_dump --schema-only --no-owner --no-privileges -n public -n revision_history` de una copia
-- desechable del servidor ya preparado (2026-12-08), más las filas de `migraciones_aplicadas`. No contiene datos,
-- dueños ni permisos: los ponen 01–05, que se vuelven a aplicar encima (son idempotentes) para que manden siempre
-- las versiones del repositorio. Lo usa `scripts/desarrollo/servidor_de_prueba.sh`.
-- El servidor real NO se crea con este archivo: su base viene de la consolidación (`migrar_local_a_servidor.sh`).
--
--



SET statement_timeout = 0;
SET lock_timeout = 0;
SET idle_in_transaction_session_timeout = 0;
SET transaction_timeout = 0;
SET client_encoding = 'UTF8';
SET standard_conforming_strings = on;
SELECT pg_catalog.set_config('search_path', '', false);
SET check_function_bodies = false;
SET xmloption = content;
SET client_min_messages = warning;
SET row_security = off;

--
-- Name: public; Type: SCHEMA; Schema: -; Owner: -
--

-- IF NOT EXISTS: una base creada desde template0 ya trae el esquema public (si no, falla sobre base nueva).
CREATE SCHEMA IF NOT EXISTS public;


--
-- Name: revision_history; Type: SCHEMA; Schema: -; Owner: -
--

CREATE SCHEMA revision_history;


--
-- Name: check_reportes_detalles_liquidaciones_tope_dias(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.check_reportes_detalles_liquidaciones_tope_dias() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
        DECLARE
            v_obra_ini DATE;
            v_obra_fin DATE;
            v_id_empleado UUID;
            v_mes VARCHAR(15);
            v_anio SMALLINT;
            v_mes_num INT;
            v_month_start DATE;
            v_month_end DATE;
            v_obra_start DATE;
            v_obra_end DATE;
            v_current_start DATE;
            v_overlap_days INT := 0;
            r_mov RECORD;
            v_first_kind TEXT := NULL;
            v_has_movements BOOLEAN := FALSE;
            v_inter_start DATE;
            v_inter_end DATE;
            v_ov_s DATE;
            v_ov_e DATE;
            v_obs TEXT := NULL;
        BEGIN
    IF current_setting('docu.origen', true) = 'sync' THEN RETURN NEW; END IF;
            -- Reiniciar estado de inconsistencia por defecto
            NEW.tiene_inconsistencia := FALSE;
            NEW.observacion_validacion := NULL;

            -- Validar límites básicos de días (sin abortar transacción)
            IF NEW.dias_registro_obra IS NOT NULL THEN
                IF NEW.dias_registro_obra < 0 THEN
                    NEW.tiene_inconsistencia := TRUE;
                    v_obs := format('Los días de obra no pueden ser negativos (%s).', NEW.dias_registro_obra);
                ELSIF NEW.dias_registro_obra > 31 THEN
                    NEW.tiene_inconsistencia := TRUE;
                    v_obs := format('Los días de obra (%s) exceden el tope mensual de 31 días.', NEW.dias_registro_obra);
                END IF;
            END IF;

            -- Validar compatibilidad de obra y movimientos si hay obra asignada con días > 0
            IF NEW.id_registro_obra IS NOT NULL AND NEW.dias_registro_obra IS NOT NULL AND NEW.dias_registro_obra > 0 THEN
                -- Obtener fechas de la obra
                SELECT fecha_inicio, fecha_fin INTO v_obra_ini, v_obra_fin
                FROM public.registros_obras
                WHERE id = NEW.id_registro_obra;

                -- Obtener datos del empleado y periodo
                SELECT rl.id_empleado, UPPER(TRIM(rl.mes_periodo)), rl.anio_periodo
                INTO v_id_empleado, v_mes, v_anio
                FROM public.reportes_liquidaciones rl
                WHERE rl.id = NEW.id_reporte_liquidacion;

                IF v_id_empleado IS NOT NULL AND v_mes IS NOT NULL AND v_anio IS NOT NULL THEN
                    v_mes_num := CASE v_mes
                        WHEN 'ENERO' THEN 1 WHEN 'FEBRERO' THEN 2 WHEN 'MARZO' THEN 3
                        WHEN 'ABRIL' THEN 4 WHEN 'MAYO' THEN 5 WHEN 'JUNIO' THEN 6
                        WHEN 'JULIO' THEN 7 WHEN 'AGOSTO' THEN 8 WHEN 'SEPTIEMBRE' THEN 9
                        WHEN 'OCTUBRE' THEN 10 WHEN 'NOVIEMBRE' THEN 11 WHEN 'DICIEMBRE' THEN 12
                        ELSE NULL
                    END;

                    IF v_mes_num IS NOT NULL THEN
                        v_month_start := make_date(v_anio::int, v_mes_num, 1);
                        v_month_end := (v_month_start + interval '1 month' - interval '1 day')::date;
                        v_obra_start := GREATEST(v_month_start, COALESCE(v_obra_ini, v_month_start));
                        v_obra_end := LEAST(v_month_end, COALESCE(v_obra_fin, v_month_end));

                        IF v_obra_ini IS NOT NULL OR v_obra_fin IS NOT NULL THEN
                            IF v_obra_start > v_month_end OR v_obra_end < v_month_start OR v_obra_start > v_obra_end THEN
                                NEW.tiene_inconsistencia := TRUE;
                                v_obs := COALESCE(v_obs || ' | ', '') || format('La obra no tiene vigencia en el periodo %s/%s.', v_mes, v_anio);
                            END IF;
                        END IF;

                        -- Determinar primer movimiento del empleado en este mes
                        SELECT CASE WHEN LOWER(TRIM(rdl2.clave)) LIKE '%baja%' THEN 'BAJA' ELSE 'ALTA' END
                        INTO v_first_kind
                        FROM public.reportes_detalles_liquidaciones rdl2
                        JOIN public.reportes_liquidaciones rl2 ON rdl2.id_reporte_liquidacion = rl2.id
                        WHERE rl2.id_empleado = v_id_empleado
                          AND UPPER(TRIM(rl2.mes_periodo)) = v_mes
                          AND rl2.anio_periodo = v_anio
                          AND rdl2.fecha IS NOT NULL
                          AND (LOWER(TRIM(rdl2.clave)) LIKE '%baja%' OR LOWER(TRIM(rdl2.clave)) LIKE '%alta%' OR LOWER(TRIM(rdl2.clave)) LIKE '%reing%')
                        ORDER BY rdl2.fecha ASC, (CASE WHEN LOWER(TRIM(rdl2.clave)) LIKE '%baja%' THEN 0 ELSE 1 END) ASC
                        LIMIT 1;

                        IF v_first_kind IS NOT NULL THEN
                            v_has_movements := TRUE;
                            IF v_first_kind = 'BAJA' THEN
                                v_current_start := v_month_start;
                            ELSE
                                v_current_start := NULL;
                            END IF;

                            FOR r_mov IN
                                SELECT
                                    CASE WHEN LOWER(TRIM(rdl2.clave)) LIKE '%baja%' THEN 'BAJA' ELSE 'ALTA' END AS mov_tipo,
                                    rdl2.fecha AS mov_fecha
                                FROM public.reportes_detalles_liquidaciones rdl2
                                JOIN public.reportes_liquidaciones rl2 ON rdl2.id_reporte_liquidacion = rl2.id
                                WHERE rl2.id_empleado = v_id_empleado
                                  AND UPPER(TRIM(rl2.mes_periodo)) = v_mes
                                  AND rl2.anio_periodo = v_anio
                                  AND rdl2.fecha IS NOT NULL
                                  AND (LOWER(TRIM(rdl2.clave)) LIKE '%baja%' OR LOWER(TRIM(rdl2.clave)) LIKE '%alta%' OR LOWER(TRIM(rdl2.clave)) LIKE '%reing%')
                                ORDER BY rdl2.fecha ASC, (CASE WHEN LOWER(TRIM(rdl2.clave)) LIKE '%baja%' THEN 0 ELSE 1 END) ASC
                            LOOP
                                IF r_mov.mov_tipo = 'BAJA' THEN
                                    IF v_current_start IS NOT NULL THEN
                                        v_inter_start := v_current_start;
                                        v_inter_end := LEAST(r_mov.mov_fecha, v_month_end);
                                        IF v_inter_end >= v_inter_start THEN
                                            v_ov_s := GREATEST(v_inter_start, v_obra_start);
                                            v_ov_e := LEAST(v_inter_end, v_obra_end);
                                            IF v_ov_s <= v_ov_e THEN
                                                v_overlap_days := v_overlap_days + (v_ov_e - v_ov_s + 1);
                                            END IF;
                                        END IF;
                                        v_current_start := NULL;
                                    END IF;
                                ELSE -- ALTA / REING
                                    IF v_current_start IS NULL THEN
                                        v_current_start := GREATEST(r_mov.mov_fecha, v_month_start);
                                    END IF;
                                END IF;
                            END LOOP;

                            IF v_current_start IS NOT NULL AND v_month_end >= v_current_start THEN
                                v_inter_start := v_current_start;
                                v_inter_end := v_month_end;
                                v_ov_s := GREATEST(v_inter_start, v_obra_start);
                                v_ov_e := LEAST(v_inter_end, v_obra_end);
                                IF v_ov_s <= v_ov_e THEN
                                    v_overlap_days := v_overlap_days + (v_ov_e - v_ov_s + 1);
                                END IF;
                            END IF;
                        ELSE
                            v_ov_s := GREATEST(v_month_start, v_obra_start);
                            v_ov_e := LEAST(v_month_end, v_obra_end);
                            IF v_ov_s <= v_ov_e THEN
                                v_overlap_days := (v_ov_e - v_ov_s + 1);
                            ELSE
                                v_overlap_days := 0;
                            END IF;
                        END IF;

                        IF (v_has_movements OR v_obra_ini IS NOT NULL OR v_obra_fin IS NOT NULL) AND v_overlap_days = 0 THEN
                            NEW.tiene_inconsistencia := TRUE;
                            v_obs := COALESCE(v_obs || ' | ', '') || format('Fechas de obra no coinciden con periodos activos del trabajador en %s/%s (vigencia: 0 días).', v_mes, v_anio);
                        END IF;

                        IF (v_has_movements OR v_obra_ini IS NOT NULL OR v_obra_fin IS NOT NULL) AND NEW.dias_registro_obra > v_overlap_days THEN
                            NEW.tiene_inconsistencia := TRUE;
                            v_obs := COALESCE(v_obs || ' | ', '') || format('Días de obra (%s) exceden los días de vigencia de obra (%s).', NEW.dias_registro_obra, v_overlap_days);
                        END IF;

                        -- Validar suma total de días entre todas las obras del MISMO renglón de movimiento
                        DECLARE
                            v_other_days INT := 0;
                            r_other RECORD;
                        BEGIN
                            SELECT COALESCE(SUM(rdl_other.dias_registro_obra), 0) INTO v_other_days
                            FROM public.reportes_detalles_liquidaciones rdl_other
                            WHERE rdl_other.id_reporte_liquidacion = NEW.id_reporte_liquidacion
                              AND rdl_other.id != NEW.id
                              AND rdl_other.id_registro_obra IS NOT NULL
                              AND COALESCE(UPPER(TRIM(rdl_other.clave)), '') = COALESCE(UPPER(TRIM(NEW.clave)), '')
                              AND rdl_other.fecha IS NOT DISTINCT FROM NEW.fecha;

                            IF NEW.dias IS NOT NULL AND (v_other_days + NEW.dias_registro_obra) > NEW.dias THEN
                                NEW.tiene_inconsistencia := TRUE;
                                v_obs := COALESCE(v_obs || ' | ', '') || format('La suma de días de obra (%s + %s) supera los días de cédula del empleado (%s).', v_other_days, NEW.dias_registro_obra, NEW.dias);
                            END IF;

                            FOR r_other IN
                                SELECT ro_other.numero, ro_other.fecha_inicio, ro_other.fecha_fin, rdl_other.id_registro_obra
                                FROM public.reportes_detalles_liquidaciones rdl_other
                                JOIN public.registros_obras ro_other ON ro_other.id = rdl_other.id_registro_obra
                                WHERE rdl_other.id_reporte_liquidacion = NEW.id_reporte_liquidacion
                                  AND rdl_other.id != NEW.id
                                  AND rdl_other.id_registro_obra IS NOT NULL
                                  AND rdl_other.dias_registro_obra > 0
                                  AND COALESCE(UPPER(TRIM(rdl_other.clave)), '') = COALESCE(UPPER(TRIM(NEW.clave)), '')
                                  AND rdl_other.fecha IS NOT DISTINCT FROM NEW.fecha
                            LOOP
                                IF r_other.id_registro_obra = NEW.id_registro_obra THEN
                                    NEW.tiene_inconsistencia := TRUE;
                                    v_obs := COALESCE(v_obs || ' | ', '') || format('El trabajador ya se encuentra vinculado a la obra %s en este periodo.', r_other.numero);
                                END IF;
                            END LOOP;
                        END;
                    END IF;
                END IF;
            END IF;

            NEW.observacion_validacion := v_obs;
            RETURN NEW;
        END;
        $$;


--
-- Name: clean_and_uppercase_entity_fields(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.clean_and_uppercase_entity_fields() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
        BEGIN
    IF current_setting('docu.origen', true) = 'sync' THEN RETURN NEW; END IF;
            IF TG_TABLE_NAME = 'empleados' THEN
                IF NEW.nss IS NOT NULL THEN
                    NEW.nss := UPPER(REGEXP_REPLACE(NEW.nss, '[^A-Za-z0-9]', '', 'g'));
                END IF;
                IF NEW.rfc IS NOT NULL THEN
                    NEW.rfc := UPPER(REGEXP_REPLACE(NEW.rfc, '[^A-Za-z0-9&Ññ]', '', 'g'));
                END IF;
                IF NEW.curp IS NOT NULL THEN
                    NEW.curp := UPPER(REGEXP_REPLACE(NEW.curp, '[^A-Za-z0-9]', '', 'g'));
                END IF;
                IF NEW.nombre IS NOT NULL THEN
                    NEW.nombre := UPPER(NEW.nombre);
                END IF;
                IF NEW.pensionado IS NOT NULL THEN
                    NEW.pensionado := UPPER(NEW.pensionado);
                END IF;
                IF NEW.clave_ubicacion IS NOT NULL THEN
                    NEW.clave_ubicacion := UPPER(NEW.clave_ubicacion);
                END IF;
            ELSIF TG_TABLE_NAME = 'clientes' THEN
                IF NEW.rfc IS NOT NULL THEN
                    NEW.rfc := UPPER(REGEXP_REPLACE(NEW.rfc, '[^A-Za-z0-9&Ññ]', '', 'g'));
                END IF;
                IF NEW.curp IS NOT NULL THEN
                    NEW.curp := UPPER(REGEXP_REPLACE(NEW.curp, '[^A-Za-z0-9]', '', 'g'));
                END IF;
                IF NEW.nombre IS NOT NULL THEN
                    NEW.nombre := UPPER(NEW.nombre);
                END IF;
                IF NEW.razon_social IS NOT NULL THEN
                    NEW.razon_social := UPPER(NEW.razon_social);
                END IF;
                IF NEW.representante_legal IS NOT NULL THEN
                    NEW.representante_legal := UPPER(BTRIM(NEW.representante_legal));
                END IF;
            ELSIF TG_TABLE_NAME = 'registros_patronales' THEN
                IF NEW.registro IS NOT NULL THEN
                    NEW.registro := UPPER(REGEXP_REPLACE(NEW.registro, '[^A-Za-z0-9]', '', 'g'));
                END IF;
                IF NEW.actividad IS NOT NULL THEN
                    NEW.actividad := UPPER(NEW.actividad);
                END IF;
                IF NEW.domicilio IS NOT NULL THEN
                    NEW.domicilio := UPPER(NEW.domicilio);
                END IF;
            ELSIF TG_TABLE_NAME = 'registros_obras' THEN
                IF NEW.numero IS NOT NULL THEN
                    NEW.numero := UPPER(NEW.numero);
                END IF;
                IF NEW.tipo_obra IS NOT NULL THEN
                    NEW.tipo_obra := UPPER(NEW.tipo_obra);
                END IF;
            ELSIF TG_TABLE_NAME = 'revisiones' THEN
                IF NEW.nombre IS NOT NULL THEN
                    NEW.nombre := UPPER(NEW.nombre);
                END IF;
                IF NEW.folio IS NOT NULL THEN
                    NEW.folio := UPPER(NEW.folio);
                END IF;
            END IF;
            RETURN NEW;
        END;
        $$;


--
-- Name: docu_actualizar_updated_at(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.docu_actualizar_updated_at() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    IF current_setting('docu.origen', true) IS DISTINCT FROM 'sync'
       OR NEW.updated_at IS NOT DISTINCT FROM OLD.updated_at THEN
        NEW.updated_at := clock_timestamp();
    END IF;
    RETURN NEW;
END $$;


--
-- Name: docu_registrar_cambio(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.docu_registrar_cambio() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog', 'public'
    AS $$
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


--
-- Name: log_revision_history(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.log_revision_history() RETURNS trigger
    LANGUAGE plpgsql
    AS $_$
        DECLARE
            cols TEXT;
            select_cols TEXT;
            statement TEXT;
        BEGIN
            BEGIN
                SELECT 
                    string_agg(quote_ident(a.attname), ', ' ORDER BY a.attnum),
                    string_agg(format('($1).%I', a.attname), ', ' ORDER BY a.attnum)
                INTO cols, select_cols
                FROM pg_attribute a
                JOIN pg_class c ON c.oid = a.attrelid
                JOIN pg_namespace n ON n.oid = c.relnamespace
                JOIN pg_class ch ON ch.relname = c.relname
                JOIN pg_namespace nh ON nh.oid = ch.relnamespace AND nh.nspname = 'revision_history'
                JOIN pg_attribute h ON h.attrelid = ch.oid AND h.attname = a.attname AND h.attnum > 0 AND NOT h.attisdropped
                WHERE n.nspname = 'public' AND c.relname = TG_TABLE_NAME AND a.attnum > 0 AND NOT a.attisdropped;

                IF cols IS NOT NULL AND select_cols IS NOT NULL THEN
                    statement := format(
                        'INSERT INTO revision_history.%I (%s, modified_at, event_name) SELECT %s, NOW(), $2',
                        TG_TABLE_NAME,
                        cols,
                        select_cols
                    );
                    IF (TG_OP = 'DELETE') THEN
                        EXECUTE statement USING OLD, TG_OP;
                    ELSE
                        EXECUTE statement USING NEW, TG_OP;
                    END IF;
                END IF;
            EXCEPTION WHEN OTHERS THEN
                NULL;
            END;

            IF (TG_OP = 'DELETE') THEN
                RETURN OLD;
            ELSE
                RETURN NEW;
            END IF;
        END;
        $_$;


--
-- Name: normalizar_rp_obra(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.normalizar_rp_obra() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE rp_rev uuid;
BEGIN
    IF current_setting('docu.origen', true) = 'sync' THEN RETURN NEW; END IF;
    IF NEW.id_revision IS NOT NULL THEN
        SELECT id_registro_patronal INTO rp_rev FROM public.revisiones WHERE id = NEW.id_revision;
        IF rp_rev IS NOT NULL AND NEW.id_registro_patronal IS DISTINCT FROM rp_rev THEN
            NEW.id_registro_patronal := rp_rev;
        END IF;
    END IF;
    RETURN NEW;
END $$;


--
-- Name: sync_actualizar_fila(character varying, uuid, jsonb); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.sync_actualizar_fila(p_tabla character varying, p_id uuid, p_campos jsonb) RETURNS void
    LANGUAGE plpgsql
    AS $_$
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
END $_$;


--
-- Name: sync_alerta(character varying, uuid, uuid, uuid, uuid, text, jsonb); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.sync_alerta(p_tipo character varying, p_destino uuid, p_autor uuid, p_revision uuid, p_rp uuid, p_resumen text, p_detalle jsonb) RETURNS void
    LANGUAGE plpgsql
    AS $$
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


--
-- Name: sync_analista_actual(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.sync_analista_actual() RETURNS uuid
    LANGUAGE sql STABLE
    AS $$
    SELECT id FROM public.analistas WHERE usuario_pg = session_user
$$;


--
-- Name: sync_aplicar_lote(uuid, jsonb); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.sync_aplicar_lote(p_dispositivo uuid, p_lote jsonb) RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog', 'public'
    AS $_$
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
            v_campos := public.sync_remapear(c -> 'campos');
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
            IF v_tabla = 'revisiones_permisos' THEN
                IF v_actual IS NULL AND (v_campos ->> 'id_analista_solicitante')::uuid IS DISTINCT FROM v_analista THEN
                    RAISE EXCEPTION 'insufficient_privilege: solo el solicitante crea su solicitud';
                ELSIF v_actual IS NOT NULL AND v_analista NOT IN ((v_actual ->> 'id_analista_dueno')::uuid,
                                                                  (v_actual ->> 'id_analista_solicitante')::uuid) THEN
                    RAISE EXCEPTION 'insufficient_privilege: permiso ajeno';
                ELSIF v_actual IS NOT NULL AND v_analista = (v_actual ->> 'id_analista_solicitante')::uuid
                      AND v_analista <> (v_actual ->> 'id_analista_dueno')::uuid
                      AND COALESCE(v_campos ->> 'estado', v_actual ->> 'estado') NOT IN ('PENDIENTE', v_actual ->> 'estado') THEN
                    RAISE EXCEPTION 'insufficient_privilege: solo el dueño aprueba o revoca';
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
END $_$;


--
-- Name: sync_buscar_clave_natural(character varying, uuid, jsonb); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.sync_buscar_clave_natural(p_tabla character varying, p_id uuid, p_fila jsonb) RETURNS uuid
    LANGUAGE plpgsql STABLE
    AS $_$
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
END $_$;


--
-- Name: sync_cambios_desde(xid8, bigint, uuid, integer); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.sync_cambios_desde(p_xid xid8, p_seq bigint, p_dispositivo uuid, p_limite integer DEFAULT 1000) RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog', 'public'
    AS $$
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


--
-- Name: sync_cursor_inicial(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.sync_cursor_inicial() RETURNS jsonb
    LANGUAGE sql STABLE
    AS $$
    SELECT jsonb_build_object('cursor_xid', (pg_snapshot_xmin(pg_current_snapshot())::text::numeric - 1)::text,
                              'cursor_seq', 9223372036854775807::bigint,
                              'version_esquema', (SELECT m.nombre FROM public.migraciones_aplicadas m
                                                  ORDER BY m.aplicada_at DESC, m.nombre DESC LIMIT 1))
$$;


--
-- Name: sync_es_tabla(character varying); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.sync_es_tabla(p_tabla character varying) RETURNS boolean
    LANGUAGE sql STABLE
    AS $$
    SELECT EXISTS (SELECT 1 FROM pg_trigger g
                   WHERE g.tgrelid = to_regclass(format('public.%I', p_tabla))
                     AND g.tgname = 'trg_' || p_tabla || '_sync')
$$;


--
-- Name: sync_hlc_a_fecha(character varying); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.sync_hlc_a_fecha(p_hlc character varying) RETURNS timestamp with time zone
    LANGUAGE sql IMMUTABLE
    AS $$
    SELECT to_timestamp(split_part(p_hlc, '-', 1)::bigint / 1000.0)
$$;


--
-- Name: sync_hlc_servidor(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.sync_hlc_servidor() RETURNS character varying
    LANGUAGE sql
    AS $$
    SELECT lpad(floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint::text, 15, '0')
           || '-00000000000000000000000000000000'
$$;


--
-- Name: sync_insertar_fila(character varying, jsonb); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.sync_insertar_fila(p_tabla character varying, p_campos jsonb) RETURNS void
    LANGUAGE plpgsql
    AS $_$
DECLARE cols text;
BEGIN
    SELECT string_agg(format('%I', a.attname), ', ' ORDER BY a.attnum) INTO cols
    FROM pg_attribute a
    WHERE a.attrelid = format('public.%I', p_tabla)::regclass AND a.attnum > 0 AND NOT a.attisdropped
      AND p_campos ? a.attname AND jsonb_typeof(p_campos -> a.attname) <> 'null';
    EXECUTE format('INSERT INTO public.%1$I (%2$s) SELECT %3$s FROM jsonb_populate_record(NULL::public.%1$I, $1) r',
                   p_tabla, cols, (SELECT string_agg('r.' || x, ', ') FROM unnest(string_to_array(cols, ', ')) x))
        USING p_campos;
END $_$;


--
-- Name: sync_normalizar(text); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.sync_normalizar(p_texto text) RETURNS text
    LANGUAGE sql IMMUTABLE PARALLEL SAFE
    AS $$
    SELECT upper(regexp_replace(btrim(p_texto), '\s+', ' ', 'g'))
$$;


--
-- Name: sync_puede_editar(uuid, uuid, character varying); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.sync_puede_editar(p_analista uuid, p_revision uuid, p_hlc character varying) RETURNS boolean
    LANGUAGE sql STABLE
    AS $$
    SELECT p_revision IS NULL
        OR NOT EXISTS (SELECT 1 FROM public.revisiones r WHERE r.id = p_revision)
        OR EXISTS (SELECT 1 FROM public.revisiones r WHERE r.id = p_revision
                     AND (r.id_analista_responsable IS NULL OR r.id_analista_responsable = p_analista))
        OR EXISTS (SELECT 1 FROM public.revisiones_permisos p
                   WHERE p.id_revision = p_revision AND p.id_analista_solicitante = p_analista
                     AND p.estado IN ('APROBADO', 'EXPIRADO', 'REVOCADO')
                     AND p.aprobado_at IS NOT NULL
                     AND (p.tipo = 'TRANSFERENCIA_PERMANENTE' OR public.sync_hlc_a_fecha(p_hlc) < p.expira_at)
                     AND (p.estado <> 'REVOCADO' OR public.sync_hlc_a_fecha(p_hlc) < p.updated_at))
$$;


--
-- Name: sync_remapear(jsonb); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.sync_remapear(p_campos jsonb) RETURNS jsonb
    LANGUAGE plpgsql STABLE
    AS $_$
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
END $_$;


--
-- Name: sync_revision_de(character varying, jsonb); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.sync_revision_de(p_tabla character varying, p_fila jsonb) RETURNS uuid
    LANGUAGE plpgsql STABLE
    AS $_$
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
END $_$;


--
-- Name: sync_version_campo(character varying, uuid, character varying); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.sync_version_campo(p_tabla character varying, p_id uuid, p_campo character varying) RETURNS character varying
    LANGUAGE sql STABLE
    AS $$
    SELECT COALESCE(
        (SELECT hlc FROM public.sync_versiones_campo WHERE tabla = p_tabla AND id = p_id AND campo = p_campo),
        (SELECT hlc FROM public.sync_versiones_campo WHERE tabla = p_tabla AND id = p_id AND campo = '*'),
        '')
$$;


SET default_tablespace = '';

SET default_table_access_method = heap;

--
-- Name: alertas; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.alertas (
    id uuid DEFAULT uuidv7() NOT NULL,
    tipo character varying(30) NOT NULL,
    id_analista_destino uuid,
    id_analista_autor uuid,
    id_revision uuid,
    id_registro_patronal uuid,
    resumen text NOT NULL,
    detalle jsonb,
    leida boolean DEFAULT false NOT NULL,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    CONSTRAINT alertas_tipo_check CHECK (((tipo)::text = ANY (ARRAY[('CAMBIO_AJENO'::character varying)::text, ('CONFLICTO_CAMPO'::character varying)::text, ('FUSION_AUTOMATICA'::character varying)::text, ('CARGA_EN_RP_COMPARTIDO'::character varying)::text, ('BORRADO_AJENO'::character varying)::text, ('CAMBIO_RECHAZADO'::character varying)::text])))
);


--
-- Name: analistas; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.analistas (
    id uuid DEFAULT uuidv7() NOT NULL,
    nombre character varying(150) NOT NULL,
    activo boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    usuario_pg character varying(63),
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: archivos_cedulas; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.archivos_cedulas (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_registro_patronal uuid NOT NULL,
    id_revision_carga uuid,
    sha256 character(64) NOT NULL,
    nombre_original character varying(350) NOT NULL,
    rustfs_key character varying(700),
    tipo character varying(10) NOT NULL,
    anio_periodo smallint NOT NULL,
    mes_periodo_int smallint NOT NULL,
    paginas smallint,
    trabajadores integer,
    estado character varying(20) DEFAULT 'STAGED'::character varying NOT NULL,
    reemplazado_por uuid,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    staging_key character varying(700),
    created_by uuid,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    CONSTRAINT archivos_cedulas_estado_check CHECK (((estado)::text = ANY (ARRAY[('STAGED'::character varying)::text, ('ACTIVO'::character varying)::text, ('REEMPLAZADO'::character varying)::text, ('PAPELERA'::character varying)::text]))),
    CONSTRAINT archivos_cedulas_mes_periodo_int_check CHECK (((mes_periodo_int >= 1) AND (mes_periodo_int <= 12))),
    CONSTRAINT archivos_cedulas_tipo_check CHECK (((tipo)::text = ANY (ARRAY[('SUA'::character varying)::text, ('EMA'::character varying)::text])))
);


--
-- Name: cfdis; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.cfdis (
    id uuid DEFAULT uuidv7() NOT NULL,
    version_cfdi character(5),
    fecha_emision timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    numero_certificado character varying(50),
    moneda character(3),
    tipo_comprobante character(1),
    exportacion character(2),
    metodo_pago character(3),
    serie character(5),
    folio character varying(20),
    lugar_expedicion character(20),
    subtotal double precision,
    descuento double precision,
    total double precision,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: clases; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.clases (
    id uuid DEFAULT uuidv7() NOT NULL,
    nombre character(3) NOT NULL,
    descripcion character(9) NOT NULL,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: clasificaciones_clientes; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.clasificaciones_clientes (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_regimen_fiscal uuid NOT NULL,
    id_tipo_persona uuid NOT NULL,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: clasificaciones_registros_patronales; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.clasificaciones_registros_patronales (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_clase uuid NOT NULL,
    id_fraccion uuid NOT NULL,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: clientes; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.clientes (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_clasificacion_cliente uuid,
    nombre character varying(300) NOT NULL,
    razon_social character varying(300),
    rfc character(13),
    curp character(18),
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    representante_legal character varying(150),
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: conceptos; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.conceptos (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_tipo_concepto uuid NOT NULL,
    tipo character(3) NOT NULL,
    nombre character varying(250) NOT NULL,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: conceptos_cfdis; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.conceptos_cfdis (
    id uuid DEFAULT uuidv7() NOT NULL,
    clave_prod_serv character(8),
    clave_unidad character(5),
    descripcion character varying(150),
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: contratos; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.contratos (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_cfdi uuid NOT NULL,
    domicilio_fiscal character varying(300),
    regimen_fiscal character(3),
    uso_cfdi character(5),
    fecha_inicio_relacion_laboral date,
    antiguedad smallint,
    cod_antiguedad character(10),
    tipo_contrato character(5),
    es_sindicalizado boolean,
    tipo_jornada character(2),
    tipo_regimen character(5),
    num_empleado character(20),
    departamento character varying(100),
    puesto character varying(100),
    riesgo_puesto character(2),
    periodicidad_pago character(2),
    clave_entidad_federativa character(3),
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: delegaciones; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.delegaciones (
    id uuid DEFAULT uuidv7() NOT NULL,
    clave character(2) NOT NULL,
    nombre character varying(150) NOT NULL,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: detalles_liquidaciones; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.detalles_liquidaciones (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_liquidacion uuid NOT NULL,
    clave character(17),
    fecha date,
    dias smallint,
    sdi double precision,
    lic double precision,
    inc double precision,
    aus double precision,
    cf double precision,
    exc_pat double precision,
    exc_obr double precision,
    pd_pat double precision,
    pd_obr double precision,
    gmp_pat double precision,
    gmp_obr double precision,
    rt double precision,
    iv_pat double precision,
    iv_obr double precision,
    gps double precision,
    patronal double precision,
    obrera double precision,
    subtotal double precision,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: detalles_nominas; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.detalles_nominas (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_nomina uuid NOT NULL,
    id_concepto uuid NOT NULL,
    clave character(10) NOT NULL,
    concepto character varying(250) NOT NULL,
    importe_gravado double precision,
    importe_exento double precision,
    importe double precision,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: empleados; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.empleados (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_cliente uuid NOT NULL,
    nombre character varying(100),
    rfc character(13),
    curp character(18),
    nss character(11),
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    esta_activo boolean,
    clave_ubicacion character varying(50),
    pensionado character(10),
    estado_manual boolean DEFAULT false NOT NULL,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: empleados_duplicados_descartados; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.empleados_duplicados_descartados (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_cliente uuid NOT NULL,
    id_empleado_a uuid NOT NULL,
    id_empleado_b uuid NOT NULL,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: empleados_nss_equivalencias; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.empleados_nss_equivalencias (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_cliente uuid NOT NULL,
    nss_alterno character varying(11) NOT NULL,
    id_empleado uuid NOT NULL,
    motivo text,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    CONSTRAINT empleados_nss_equivalencias_nss_alterno_check CHECK (((nss_alterno)::text ~ '^[0-9]{11}$'::text))
);


--
-- Name: entidades_federativas; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.entidades_federativas (
    id uuid DEFAULT uuidv7() NOT NULL,
    nombre character varying(150) NOT NULL,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: estatus; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.estatus (
    id uuid DEFAULT uuidv7() NOT NULL,
    nombre character varying(150) NOT NULL,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: exportaciones_reportes; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.exportaciones_reportes (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_revision uuid NOT NULL,
    tipo character varying(10) NOT NULL,
    version integer NOT NULL,
    sha256 character(64) NOT NULL,
    rustfs_key character varying(700) NOT NULL,
    resumen jsonb,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    CONSTRAINT exportaciones_reportes_tipo_check CHECK (((tipo)::text = ANY (ARRAY[('XLSX'::character varying)::text, ('SUA'::character varying)::text])))
);


--
-- Name: fracciones; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.fracciones (
    id uuid DEFAULT uuidv7() NOT NULL,
    codigo character(4) NOT NULL,
    actividad character varying(60) NOT NULL,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: imss_inhabiles; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.imss_inhabiles (
    id uuid DEFAULT uuidv7() NOT NULL,
    fecha date NOT NULL,
    dia character(9) NOT NULL,
    motivo character varying(100) NOT NULL,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    es_sistema boolean DEFAULT false,
    creado_sistema boolean DEFAULT true,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    CONSTRAINT chk_imss_inhabiles_dia CHECK ((dia = ANY (ARRAY['LUNES'::bpchar, 'MARTES'::bpchar, 'MIÉRCOLES'::bpchar, 'JUEVES'::bpchar, 'VIERNES'::bpchar, 'SÁBADO'::bpchar, 'DOMINGO'::bpchar])))
);


--
-- Name: liquidaciones; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.liquidaciones (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_empleado uuid NOT NULL,
    mes_periodo character(15),
    anio_periodo smallint,
    nombre_archivo character varying(350),
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    id_registro_patronal uuid NOT NULL,
    mes_periodo_int smallint,
    id_archivo uuid,
    origen character varying(5),
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    CONSTRAINT chk_liquidaciones_anio_periodo CHECK (((anio_periodo >= 2000) AND ((anio_periodo)::numeric <= EXTRACT(year FROM now())))),
    CONSTRAINT chk_liquidaciones_mes_periodo CHECK ((mes_periodo = ANY (ARRAY['ENERO'::bpchar, 'FEBRERO'::bpchar, 'MARZO'::bpchar, 'ABRIL'::bpchar, 'MAYO'::bpchar, 'JUNIO'::bpchar, 'JULIO'::bpchar, 'AGOSTO'::bpchar, 'SEPTIEMBRE'::bpchar, 'OCTUBRE'::bpchar, 'NOVIEMBRE'::bpchar, 'DICIEMBRE'::bpchar]))),
    CONSTRAINT chk_liquidaciones_mes_periodo_int CHECK (((mes_periodo_int >= 1) AND (mes_periodo_int <= 12))),
    CONSTRAINT chk_liquidaciones_origen CHECK (((origen IS NULL) OR ((origen)::text = ANY (ARRAY[('SUA'::character varying)::text, ('EMA'::character varying)::text]))))
);


--
-- Name: lista_conceptos_cfdis; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.lista_conceptos_cfdis (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_cfdi uuid,
    id_concepto_cfdi uuid,
    cantidad smallint,
    valor_unitario double precision,
    importe double precision,
    descuento double precision,
    objeto_imp character(5),
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: migraciones_aplicadas; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.migraciones_aplicadas (
    nombre character varying(120) NOT NULL,
    aplicada_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: nominas; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.nominas (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_cfdi uuid NOT NULL,
    id_revision uuid,
    id_empleado uuid NOT NULL,
    version_nomina character(5),
    tipo_nomina character(3),
    fecha_pago date,
    fecha_inicial_pago date,
    fecha_final_pago date,
    num_dias_pagados double precision,
    total_sueldos double precision,
    total_gravado double precision,
    total_exento double precision,
    total_otras_deducciones double precision,
    total_impuestos_retenidos double precision,
    salario_base_cotizacion_aportacion double precision,
    salario_diario_integrado double precision,
    salario_diario_calculado double precision,
    salario_base_cotizacion_aportacion_calculado double precision,
    salario_diario_integrado_calculado double precision,
    timbre_version character(5),
    timbre_numero_cert_sat character varying(50),
    timbre_rfc_proveedor_cert character(13),
    timbre_uuid uuid,
    timbre_fecha timestamp with time zone,
    nombre_archivo character varying(350),
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    id_registro_patronal uuid NOT NULL,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: regimenes_fiscales; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.regimenes_fiscales (
    id uuid DEFAULT uuidv7() NOT NULL,
    clave character(3) NOT NULL,
    nombre character varying(100) NOT NULL,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: registros_obras; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.registros_obras (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_revision uuid NOT NULL,
    id_registro_patronal uuid NOT NULL,
    numero character(15),
    clase character(15),
    tipo_obra character varying(150),
    fecha_inicio date NOT NULL,
    fecha_fin date NOT NULL,
    ubicacion character varying(500),
    superficie_construido double precision,
    monto double precision,
    delegacion character varying(100),
    subdelegacion character varying(100),
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    creado_usuario boolean DEFAULT false,
    activa boolean DEFAULT true NOT NULL,
    desactivada_at timestamp with time zone,
    created_by uuid,
    updated_by uuid,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    CONSTRAINT chk_registros_obras_fechas CHECK ((fecha_fin >= fecha_inicio))
);


--
-- Name: registros_patronales; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.registros_patronales (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_cliente uuid NOT NULL,
    id_clasificacion_regimen_persona uuid,
    registro character(11) NOT NULL,
    actividad character varying(300),
    domicilio character varying(500),
    codigo_postal character(5),
    entidad character varying(100),
    area_geografica character(5),
    delegacion character varying(100),
    subdelegacion character varying(100),
    prima_riesgo double precision,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    codigo_delegacion character varying(10),
    codigo_subdelegacion character varying(10),
    id_rel_del_sub uuid,
    id_entidad_federativa uuid,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: rel_delegacion_subdelegacion; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.rel_delegacion_subdelegacion (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_delegacion uuid,
    id_subdelegacion uuid,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: reportes_cambios; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.reportes_cambios (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_revision uuid NOT NULL,
    id_reporte_liquidacion uuid,
    lote_id uuid NOT NULL,
    accion character varying(30) NOT NULL,
    antes jsonb,
    despues jsonb,
    usuario character varying(100),
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    deshecho_por uuid,
    id_registro_obra uuid,
    id_analista uuid,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: reportes_detalles_liquidaciones; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.reportes_detalles_liquidaciones (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_reporte_liquidacion uuid NOT NULL,
    clave character(17),
    fecha date,
    dias smallint,
    sdi double precision,
    lic double precision,
    inc double precision,
    aus double precision,
    cf double precision,
    exc_pat double precision,
    exc_obr double precision,
    pd_pat double precision,
    pd_obr double precision,
    gmp_pat double precision,
    gmp_obr double precision,
    rt double precision,
    iv_pat double precision,
    iv_obr double precision,
    gps double precision,
    patronal double precision,
    obrera double precision,
    subtotal double precision,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    id_registro_obra uuid,
    dias_registro_obra smallint,
    tiene_inconsistencia boolean DEFAULT false NOT NULL,
    observacion_validacion text,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: reportes_detalles_nominas; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.reportes_detalles_nominas (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_reporte_nomina uuid NOT NULL,
    id_concepto uuid NOT NULL,
    clave character(10) NOT NULL,
    concepto character varying(250) NOT NULL,
    importe_gravado double precision,
    importe_exento double precision,
    importe double precision,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: reportes_liquidaciones; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.reportes_liquidaciones (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_liquidacion uuid,
    id_empleado uuid NOT NULL,
    mes_periodo character(15),
    anio_periodo smallint,
    nombre_archivo character varying(350),
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    id_registro_patronal uuid NOT NULL,
    id_revision uuid NOT NULL,
    mes_periodo_int smallint,
    estado character varying(20) DEFAULT 'ACTIVO'::character varying NOT NULL,
    editado_usuario boolean DEFAULT false NOT NULL,
    cedula_actualizada boolean DEFAULT false NOT NULL,
    version integer DEFAULT 0 NOT NULL,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    CONSTRAINT chk_reportes_liquidaciones_anio_periodo CHECK (((anio_periodo >= 2000) AND ((anio_periodo)::numeric <= EXTRACT(year FROM now())))),
    CONSTRAINT chk_reportes_liquidaciones_estado CHECK (((estado)::text = ANY (ARRAY[('ACTIVO'::character varying)::text, ('FUERA_PERIODO'::character varying)::text, ('EXCLUIDO'::character varying)::text]))),
    CONSTRAINT chk_reportes_liquidaciones_mes_periodo CHECK ((mes_periodo = ANY (ARRAY['ENERO'::bpchar, 'FEBRERO'::bpchar, 'MARZO'::bpchar, 'ABRIL'::bpchar, 'MAYO'::bpchar, 'JUNIO'::bpchar, 'JULIO'::bpchar, 'AGOSTO'::bpchar, 'SEPTIEMBRE'::bpchar, 'OCTUBRE'::bpchar, 'NOVIEMBRE'::bpchar, 'DICIEMBRE'::bpchar])))
);


--
-- Name: reportes_nominas; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.reportes_nominas (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_nomina uuid,
    id_revision uuid,
    id_empleado uuid NOT NULL,
    version_nomina character(5),
    tipo_nomina character(3),
    fecha_pago date,
    fecha_inicial_pago date,
    fecha_final_pago date,
    num_dias_pagados double precision,
    total_sueldos double precision,
    total_gravado double precision,
    total_exento double precision,
    total_otras_deducciones double precision,
    total_impuestos_retenidos double precision,
    salario_base_cotizacion_aportacion double precision,
    salario_diario_integrado double precision,
    salario_diario_calculado double precision,
    salario_base_cotizacion_aportacion_calculado double precision,
    salario_diario_integrado_calculado double precision,
    timbre_version character(5),
    timbre_numero_cert_sat character varying(50),
    timbre_rfc_proveedor_cert character(13),
    timbre_uuid uuid,
    timbre_fecha timestamp with time zone,
    nombre_archivo character varying(350),
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    id_registro_patronal uuid,
    estado character varying(20) DEFAULT 'ACTIVO'::character varying NOT NULL,
    editado_usuario boolean DEFAULT false NOT NULL,
    sintetica boolean DEFAULT false NOT NULL,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    CONSTRAINT chk_reportes_nominas_estado CHECK (((estado)::text = ANY (ARRAY[('ACTIVO'::character varying)::text, ('FUERA_ALCANCE'::character varying)::text])))
);


--
-- Name: reportes_vinculaciones_obras_liquidaciones; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.reportes_vinculaciones_obras_liquidaciones (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_registro_obra uuid,
    id_reporte_liquidacion uuid CONSTRAINT reportes_vinculaciones_obras_li_id_reporte_liquidacion_not_null NOT NULL,
    dias_registro_obra smallint,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    CONSTRAINT chk_rvol_dias_registro_obra CHECK (((dias_registro_obra IS NULL) OR ((dias_registro_obra >= 0) AND (dias_registro_obra <= 31))))
);


--
-- Name: respaldo_depuracion; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.respaldo_depuracion (
    id uuid DEFAULT uuidv7() NOT NULL,
    proceso character varying(60) NOT NULL,
    tabla character varying(80) NOT NULL,
    id_registro uuid NOT NULL,
    id_sobreviviente uuid,
    datos jsonb NOT NULL,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: revisiones; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.revisiones (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_registro_patronal uuid NOT NULL,
    id_concepto_diferencia uuid,
    id_estatus_imss uuid,
    id_estatus uuid,
    nombre character varying(150),
    folio character(20),
    fecha_entrega_imss date,
    fecha_aprobacion_imss date,
    fecha_maxima_aprobacion_imss date,
    fecha_maxima_entrega_revision date,
    fecha_maxima_entrega_imss date,
    fecha_entrega_revision date,
    fecha_aprobacion_prorroga date,
    fecha_entrega_con_prorroga date,
    pidio_prorroga boolean,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    periodo_inicio date,
    periodo_fin date,
    created_by uuid,
    id_analista_responsable uuid,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    CONSTRAINT chk_revisiones_periodo CHECK (((periodo_inicio IS NULL) OR (periodo_fin IS NULL) OR (periodo_inicio <= periodo_fin)))
);


--
-- Name: revisiones_permisos; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.revisiones_permisos (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_revision uuid NOT NULL,
    id_analista_dueno uuid NOT NULL,
    id_analista_solicitante uuid NOT NULL,
    tipo character varying(25) NOT NULL,
    estado character varying(20) DEFAULT 'PENDIENTE'::character varying NOT NULL,
    vigencia_horas integer,
    aprobado_at timestamp with time zone,
    expira_at timestamp with time zone,
    motivo text,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    CONSTRAINT chk_permiso_temporal_vigencia CHECK ((((tipo)::text <> 'TEMPORAL'::text) OR ((estado)::text <> 'APROBADO'::text) OR (expira_at IS NOT NULL))),
    CONSTRAINT revisiones_permisos_estado_check CHECK (((estado)::text = ANY (ARRAY[('PENDIENTE'::character varying)::text, ('APROBADO'::character varying)::text, ('RECHAZADO'::character varying)::text, ('REVOCADO'::character varying)::text, ('EXPIRADO'::character varying)::text]))),
    CONSTRAINT revisiones_permisos_tipo_check CHECK (((tipo)::text = ANY (ARRAY[('TEMPORAL'::character varying)::text, ('TRANSFERENCIA_PERMANENTE'::character varying)::text]))),
    CONSTRAINT revisiones_permisos_vigencia_horas_check CHECK (((vigencia_horas IS NULL) OR (vigencia_horas > 0)))
);


--
-- Name: subdelegacion; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.subdelegacion (
    id uuid DEFAULT uuidv7() NOT NULL,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: subdelegaciones; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.subdelegaciones (
    id uuid DEFAULT uuidv7() NOT NULL,
    clave character(2) NOT NULL,
    nombre character varying(150) NOT NULL,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: sync_cambios; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.sync_cambios (
    seq bigint NOT NULL,
    xid xid8 DEFAULT pg_current_xact_id() NOT NULL,
    tabla character varying(63) NOT NULL,
    id uuid NOT NULL,
    op character varying(6) NOT NULL,
    campos jsonb,
    hlc character varying(64),
    dispositivo uuid,
    usuario_pg character varying(63) DEFAULT SESSION_USER NOT NULL,
    inserted_at timestamp with time zone DEFAULT clock_timestamp() NOT NULL,
    CONSTRAINT sync_cambios_op_check CHECK (((op)::text = ANY (ARRAY[('INSERT'::character varying)::text, ('UPDATE'::character varying)::text, ('DELETE'::character varying)::text])))
);


--
-- Name: sync_cambios_seq_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.sync_cambios_seq_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;


--
-- Name: sync_cambios_seq_seq; Type: SEQUENCE OWNED BY; Schema: public; Owner: -
--

ALTER SEQUENCE public.sync_cambios_seq_seq OWNED BY public.sync_cambios.seq;


--
-- Name: sync_claves_naturales; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.sync_claves_naturales (
    tabla character varying(63) NOT NULL,
    prioridad smallint NOT NULL,
    columnas text[] NOT NULL
);


--
-- Name: sync_dispositivos; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.sync_dispositivos (
    id uuid NOT NULL,
    id_analista uuid,
    nombre character varying(150),
    sistema character varying(50),
    version_app character varying(30),
    ultimo_contacto timestamp with time zone,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: sync_fusiones; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.sync_fusiones (
    tabla character varying(63) NOT NULL,
    id_local uuid NOT NULL,
    id_servidor uuid NOT NULL,
    dispositivo uuid,
    inserted_at timestamp with time zone DEFAULT clock_timestamp() NOT NULL
);


--
-- Name: sync_tablas_revision; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.sync_tablas_revision (
    tabla character varying(63) NOT NULL,
    via_columna character varying(63),
    via_tabla character varying(63)
);


--
-- Name: sync_versiones_campo; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.sync_versiones_campo (
    tabla character varying(63) NOT NULL,
    id uuid NOT NULL,
    campo character varying(63) NOT NULL,
    hlc character varying(64) NOT NULL,
    usuario_pg character varying(63)
);


--
-- Name: tipos_conceptos; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.tipos_conceptos (
    id uuid DEFAULT uuidv7() NOT NULL,
    nombre character(12) NOT NULL,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: tipos_personas; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.tipos_personas (
    id uuid DEFAULT uuidv7() NOT NULL,
    tipo character(6) NOT NULL,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL
);


--
-- Name: vinculaciones_obras_liquidaciones; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.vinculaciones_obras_liquidaciones (
    id uuid DEFAULT uuidv7() NOT NULL,
    id_registro_obra uuid NOT NULL,
    id_liquidacion uuid NOT NULL,
    dias_registro_obra smallint,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    inserted_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    updated_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP NOT NULL,
    CONSTRAINT chk_vinculaciones_obras_liquidaciones_dias_registro_obra CHECK (((dias_registro_obra IS NULL) OR ((dias_registro_obra >= 0) AND (dias_registro_obra <= 31))))
);


--
-- Name: alertas; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.alertas (
    id uuid,
    tipo character varying(30),
    id_analista_destino uuid,
    id_analista_autor uuid,
    id_revision uuid,
    id_registro_patronal uuid,
    resumen text,
    detalle jsonb,
    leida boolean,
    inserted_at timestamp with time zone,
    updated_at timestamp with time zone,
    modified_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    event_name character(10)
);


--
-- Name: analistas; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.analistas (
    id uuid,
    nombre character varying(150),
    activo boolean,
    created_at timestamp with time zone,
    usuario_pg character varying(63),
    inserted_at timestamp with time zone,
    updated_at timestamp with time zone,
    modified_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    event_name character(10)
);


--
-- Name: archivos_cedulas; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.archivos_cedulas (
    id uuid,
    id_registro_patronal uuid,
    id_revision_carga uuid,
    sha256 character(64),
    nombre_original character varying(350),
    rustfs_key character varying(700),
    tipo character varying(10),
    anio_periodo smallint,
    mes_periodo_int smallint,
    paginas smallint,
    trabajadores integer,
    estado character varying(20),
    reemplazado_por uuid,
    created_at timestamp with time zone,
    staging_key character varying(700),
    created_by uuid,
    inserted_at timestamp with time zone,
    updated_at timestamp with time zone,
    modified_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    event_name character(10)
);


--
-- Name: cfdis; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.cfdis (
    id uuid DEFAULT uuidv7(),
    version_cfdi character(5),
    fecha_emision timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    numero_certificado character varying(50),
    moneda character(3),
    tipo_comprobante character(1),
    exportacion character(2),
    metodo_pago character(3),
    serie character(5),
    folio character varying(20),
    lugar_expedicion character(20),
    subtotal double precision,
    descuento double precision,
    total double precision,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    modified_at timestamp with time zone,
    event_name character(10),
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: clases; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.clases (
    id uuid,
    nombre character(3),
    descripcion character(9),
    created_at timestamp with time zone,
    modified_at timestamp with time zone,
    event_name character(10),
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: clasificaciones_clientes; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.clasificaciones_clientes (
    id uuid,
    id_regimen_fiscal uuid,
    id_tipo_persona uuid,
    created_at timestamp with time zone,
    modified_at timestamp with time zone,
    event_name character(10),
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: clasificaciones_registros_patronales; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.clasificaciones_registros_patronales (
    id uuid,
    id_clase uuid,
    id_fraccion uuid,
    created_at timestamp with time zone,
    modified_at timestamp with time zone,
    event_name character(10),
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: clientes; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.clientes (
    id uuid,
    id_clasificacion_cliente uuid,
    nombre character varying(300),
    razon_social character varying(300),
    rfc character(13),
    curp character(18),
    created_at timestamp with time zone,
    modified_at timestamp with time zone,
    event_name character(10),
    representante_legal character varying(150),
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: conceptos; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.conceptos (
    id uuid DEFAULT uuidv7(),
    id_tipo_concepto uuid,
    tipo character(3),
    nombre character varying(250),
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    modified_at timestamp with time zone,
    event_name character(10),
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: conceptos_cfdis; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.conceptos_cfdis (
    id uuid DEFAULT uuidv7(),
    clave_prod_serv character(8),
    clave_unidad character(5),
    descripcion character varying(150),
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    modified_at timestamp with time zone,
    event_name character(10),
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: contratos; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.contratos (
    id uuid DEFAULT uuidv7(),
    id_cfdi uuid,
    domicilio_fiscal character varying(300),
    regimen_fiscal character(3),
    uso_cfdi character(5),
    fecha_inicio_relacion_laboral date,
    antiguedad smallint,
    cod_antiguedad character(10),
    tipo_contrato character(5),
    es_sindicalizado boolean,
    tipo_jornada character(2),
    tipo_regimen character(5),
    num_empleado character(20),
    departamento character varying(100),
    puesto character varying(100),
    riesgo_puesto character(2),
    periodicidad_pago character(2),
    clave_entidad_federativa character(3),
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    modified_at timestamp with time zone,
    event_name character(10),
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: delegaciones; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.delegaciones (
    id uuid,
    clave character(2),
    nombre character varying(150),
    created_at timestamp with time zone,
    modified_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    event_name character varying(10),
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: detalles_liquidaciones; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.detalles_liquidaciones (
    id uuid DEFAULT uuidv7(),
    id_liquidacion uuid,
    clave character(17),
    fecha date,
    dias smallint,
    sdi double precision,
    lic double precision,
    inc double precision,
    aus double precision,
    cf double precision,
    exc_pat double precision,
    exc_obr double precision,
    pd_pat double precision,
    pd_obr double precision,
    gmp_pat double precision,
    gmp_obr double precision,
    rt double precision,
    iv_pat double precision,
    iv_obr double precision,
    gps double precision,
    patronal double precision,
    obrera double precision,
    subtotal double precision,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    modified_at timestamp with time zone,
    event_name character(10),
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: detalles_nominas; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.detalles_nominas (
    id uuid DEFAULT uuidv7(),
    id_nomina uuid,
    id_concepto uuid,
    clave character(10),
    concepto character varying(250),
    importe_gravado double precision,
    importe_exento double precision,
    importe double precision,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    modified_at timestamp with time zone,
    event_name character(10),
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: empleados; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.empleados (
    id uuid,
    id_cliente uuid,
    nombre character varying(150),
    rfc character(13),
    curp character(18),
    nss character(11),
    created_at timestamp with time zone,
    modified_at timestamp with time zone,
    event_name character(10),
    clave_ubicacion character varying(50),
    esta_activo boolean DEFAULT true,
    pensionado character varying(10),
    estado_manual boolean,
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: empleados_duplicados_descartados; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.empleados_duplicados_descartados (
    id uuid,
    id_cliente uuid,
    id_empleado_a uuid,
    id_empleado_b uuid,
    created_at timestamp with time zone,
    inserted_at timestamp with time zone,
    updated_at timestamp with time zone,
    modified_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    event_name character(10)
);


--
-- Name: empleados_nss_equivalencias; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.empleados_nss_equivalencias (
    id uuid,
    id_cliente uuid,
    nss_alterno character varying(11),
    id_empleado uuid,
    motivo text,
    created_at timestamp with time zone,
    inserted_at timestamp with time zone,
    updated_at timestamp with time zone,
    modified_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    event_name character(10)
);


--
-- Name: entidades_federativas; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.entidades_federativas (
    id uuid,
    nombre character varying(150),
    created_at timestamp with time zone,
    modified_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    event_name character varying(10),
    inserted_at timestamp with time zone,
    updated_at timestamp with time zone
);


--
-- Name: estatus; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.estatus (
    id uuid,
    nombre character varying(150),
    created_at timestamp with time zone,
    modified_at timestamp with time zone,
    event_name character(10),
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: exportaciones_reportes; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.exportaciones_reportes (
    id uuid,
    id_revision uuid,
    tipo character varying(10),
    version integer,
    sha256 character(64),
    rustfs_key character varying(700),
    resumen jsonb,
    created_at timestamp with time zone,
    inserted_at timestamp with time zone,
    updated_at timestamp with time zone,
    modified_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    event_name character(10)
);


--
-- Name: fracciones; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.fracciones (
    id uuid,
    codigo character(4),
    actividad character varying(60),
    created_at timestamp with time zone,
    modified_at timestamp with time zone,
    event_name character(10),
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: imss_inhabiles; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.imss_inhabiles (
    id uuid DEFAULT uuidv7(),
    fecha date,
    dia character(9),
    motivo character varying(100),
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    modified_at timestamp with time zone,
    event_name character(10),
    es_sistema boolean DEFAULT false,
    creado_sistema boolean DEFAULT true,
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: liquidaciones; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.liquidaciones (
    id uuid DEFAULT uuidv7(),
    id_revision uuid,
    id_empleado uuid,
    mes_periodo character(15),
    anio_periodo smallint,
    nombre_archivo character varying(350),
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    modified_at timestamp with time zone,
    event_name character(10),
    id_registro_patronal uuid,
    mes_periodo_int smallint,
    id_archivo uuid,
    origen character varying(5),
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: lista_conceptos_cfdis; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.lista_conceptos_cfdis (
    id uuid DEFAULT uuidv7(),
    id_cfdi uuid,
    id_concepto_cfdi uuid,
    cantidad smallint,
    valor_unitario double precision,
    importe double precision,
    descuento double precision,
    objeto_imp character(5),
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    modified_at timestamp with time zone,
    event_name character(10),
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: nominas; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.nominas (
    id uuid DEFAULT uuidv7(),
    id_cfdi uuid,
    id_revision uuid,
    id_empleado uuid,
    version_nomina character(5),
    tipo_nomina character(3),
    fecha_pago date,
    fecha_inicial_pago date,
    fecha_final_pago date,
    num_dias_pagados double precision,
    total_sueldos double precision,
    total_gravado double precision,
    total_exento double precision,
    total_otras_deducciones double precision,
    total_impuestos_retenidos double precision,
    salario_base_cotizacion_aportacion double precision,
    salario_diario_integrado double precision,
    salario_diario_calculado double precision,
    salario_base_cotizacion_aportacion_calculado double precision,
    salario_diario_integrado_calculado double precision,
    timbre_version character(5),
    timbre_numero_cert_sat character varying(50),
    timbre_rfc_proveedor_cert character(13),
    timbre_uuid uuid,
    timbre_fecha timestamp with time zone,
    nombre_archivo character varying(350),
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    modified_at timestamp with time zone,
    event_name character(10),
    id_registro_patronal uuid,
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: regimenes_fiscales; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.regimenes_fiscales (
    id uuid,
    clave character(3),
    nombre character varying(100),
    created_at timestamp with time zone,
    modified_at timestamp with time zone,
    event_name character(10),
    inserted_at timestamp with time zone,
    updated_at timestamp with time zone
);


--
-- Name: registros_obras; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.registros_obras (
    id uuid DEFAULT uuidv7(),
    id_revision uuid,
    id_registro_patronal uuid,
    numero character(15),
    clase character(15),
    tipo_obra character varying(150),
    fecha_inicio date,
    fecha_fin date,
    ubicacion character varying(500),
    superficie_construido double precision,
    monto double precision,
    delegacion character varying(100),
    subdelegacion character varying(100),
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    modified_at timestamp with time zone,
    event_name character(10),
    creado_usuario boolean,
    activa boolean,
    desactivada_at timestamp with time zone,
    created_by uuid,
    updated_by uuid,
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: registros_patronales; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.registros_patronales (
    id uuid,
    id_clasificacion_regimen_persona uuid,
    id_cliente uuid,
    registro character(11),
    actividad character varying(300),
    domicilio character varying(500),
    codigo_postal character(5),
    entidad character varying(100),
    area_geografica character(5),
    delegacion character varying(100),
    subdelegacion character varying(100),
    prima_riesgo double precision,
    created_at timestamp with time zone,
    modified_at timestamp with time zone,
    event_name character(10),
    codigo_delegacion character varying(10),
    codigo_subdelegacion character varying(10),
    id_rel_del_sub uuid,
    id_entidad_federativa uuid,
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: rel_delegacion_subdelegacion; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.rel_delegacion_subdelegacion (
    id uuid,
    id_delegacion uuid,
    id_subdelegacion uuid,
    created_at timestamp with time zone,
    modified_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    event_name character varying(10),
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: reportes_cambios; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.reportes_cambios (
    id uuid,
    id_revision uuid,
    id_reporte_liquidacion uuid,
    lote_id uuid,
    accion character varying(30),
    antes jsonb,
    despues jsonb,
    usuario character varying(100),
    created_at timestamp with time zone,
    deshecho_por uuid,
    id_registro_obra uuid,
    id_analista uuid,
    inserted_at timestamp with time zone,
    updated_at timestamp with time zone,
    modified_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    event_name character(10)
);


--
-- Name: reportes_detalles_liquidaciones; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.reportes_detalles_liquidaciones (
    id uuid DEFAULT uuidv7(),
    id_reporte_liquidacion uuid,
    clave character(17),
    fecha date,
    dias smallint,
    sdi double precision,
    lic double precision,
    inc double precision,
    aus double precision,
    cf double precision,
    exc_pat double precision,
    exc_obr double precision,
    pd_pat double precision,
    pd_obr double precision,
    gmp_pat double precision,
    gmp_obr double precision,
    rt double precision,
    iv_pat double precision,
    iv_obr double precision,
    gps double precision,
    patronal double precision,
    obrera double precision,
    subtotal double precision,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    modified_at timestamp with time zone,
    event_name character(10),
    id_registro_obra uuid,
    dias_registro_obra smallint,
    tiene_inconsistencia boolean DEFAULT false,
    observacion_validacion text,
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: reportes_detalles_nominas; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.reportes_detalles_nominas (
    id uuid DEFAULT uuidv7(),
    id_reporte_nomina uuid,
    id_concepto uuid,
    clave character(10),
    concepto character varying(250),
    importe_gravado double precision,
    importe_exento double precision,
    importe double precision,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    modified_at timestamp with time zone,
    event_name character(10),
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: reportes_liquidaciones; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.reportes_liquidaciones (
    id uuid DEFAULT uuidv7(),
    id_liquidacion uuid,
    id_revision uuid,
    id_empleado uuid,
    mes_periodo character(15),
    anio_periodo smallint,
    nombre_archivo character varying(350),
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    modified_at timestamp with time zone,
    event_name character(10),
    id_registro_patronal uuid,
    mes_periodo_int smallint,
    estado character varying(20),
    editado_usuario boolean,
    cedula_actualizada boolean,
    version integer,
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: reportes_nominas; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.reportes_nominas (
    id uuid DEFAULT uuidv7(),
    id_nomina uuid,
    id_revision uuid,
    id_empleado uuid,
    version_nomina character(5),
    tipo_nomina character(3),
    fecha_pago date,
    fecha_inicial_pago date,
    fecha_final_pago date,
    num_dias_pagados double precision,
    total_sueldos double precision,
    total_gravado double precision,
    total_exento double precision,
    total_otras_deducciones double precision,
    total_impuestos_retenidos double precision,
    salario_base_cotizacion_aportacion double precision,
    salario_diario_integrado double precision,
    salario_diario_calculado double precision,
    salario_base_cotizacion_aportacion_calculado double precision,
    salario_diario_integrado_calculado double precision,
    timbre_version character(5),
    timbre_numero_cert_sat character varying(50),
    timbre_rfc_proveedor_cert character(13),
    timbre_uuid uuid,
    timbre_fecha timestamp with time zone,
    nombre_archivo character varying(350),
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    modified_at timestamp with time zone,
    event_name character(10),
    id_registro_patronal uuid,
    estado character varying(20),
    editado_usuario boolean,
    sintetica boolean,
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: reportes_vinculaciones_obras_liquidaciones; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.reportes_vinculaciones_obras_liquidaciones (
    id uuid DEFAULT uuidv7(),
    id_registro_obra uuid,
    id_reporte_liquidacion uuid,
    dias_registro_obra smallint,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    modified_at timestamp with time zone,
    event_name character(10),
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: respaldo_depuracion; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.respaldo_depuracion (
    id uuid,
    proceso character varying(60),
    tabla character varying(80),
    id_registro uuid,
    id_sobreviviente uuid,
    datos jsonb,
    created_at timestamp with time zone,
    inserted_at timestamp with time zone,
    updated_at timestamp with time zone,
    modified_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    event_name character(10)
);


--
-- Name: revisiones; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.revisiones (
    id uuid DEFAULT uuidv7(),
    id_registro_patronal uuid,
    id_concepto_diferencia uuid,
    id_estatus_imss uuid,
    id_estatus uuid,
    nombre character varying(150),
    folio character(20),
    fecha_entrega_imss date,
    fecha_aprobacion_imss date,
    fecha_maxima_aprobacion_imss date,
    fecha_maxima_entrega_revision date,
    fecha_maxima_entrega_imss date,
    fecha_entrega_revision date,
    fecha_aprobacion_prorroga date,
    fecha_entrega_con_prorroga date,
    pidio_prorroga boolean,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    modified_at timestamp with time zone,
    event_name character(10),
    periodo_inicio date,
    periodo_fin date,
    created_by uuid,
    id_analista_responsable uuid,
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: revisiones_permisos; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.revisiones_permisos (
    id uuid,
    id_revision uuid,
    id_analista_dueno uuid,
    id_analista_solicitante uuid,
    tipo character varying(25),
    estado character varying(20),
    vigencia_horas integer,
    aprobado_at timestamp with time zone,
    expira_at timestamp with time zone,
    motivo text,
    inserted_at timestamp with time zone,
    updated_at timestamp with time zone,
    modified_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    event_name character(10)
);


--
-- Name: subdelegacion; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.subdelegacion (
    id uuid,
    inserted_at timestamp with time zone,
    updated_at timestamp with time zone,
    modified_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    event_name character(10)
);


--
-- Name: subdelegaciones; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.subdelegaciones (
    id uuid,
    clave character(2),
    nombre character varying(150),
    created_at timestamp with time zone,
    modified_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    event_name character varying(10),
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: tipos_conceptos; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.tipos_conceptos (
    id uuid DEFAULT uuidv7(),
    nombre character(12),
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    modified_at timestamp with time zone,
    event_name character(10),
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: tipos_personas; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.tipos_personas (
    id uuid,
    tipo character(6),
    created_at timestamp with time zone,
    modified_at timestamp with time zone,
    event_name character(10),
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: vinculaciones_obras_liquidaciones; Type: TABLE; Schema: revision_history; Owner: -
--

CREATE TABLE revision_history.vinculaciones_obras_liquidaciones (
    id uuid DEFAULT uuidv7(),
    id_registro_obra uuid,
    id_liquidacion uuid,
    dias_registro_obra smallint,
    created_at timestamp with time zone DEFAULT CURRENT_TIMESTAMP,
    modified_at timestamp with time zone,
    event_name character(10),
    updated_at timestamp with time zone,
    inserted_at timestamp with time zone
);


--
-- Name: sync_cambios seq; Type: DEFAULT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sync_cambios ALTER COLUMN seq SET DEFAULT nextval('public.sync_cambios_seq_seq'::regclass);


--
-- Name: alertas alertas_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.alertas
    ADD CONSTRAINT alertas_pkey PRIMARY KEY (id);


--
-- Name: analistas analistas_nombre_key; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.analistas
    ADD CONSTRAINT analistas_nombre_key UNIQUE (nombre);


--
-- Name: analistas analistas_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.analistas
    ADD CONSTRAINT analistas_pkey PRIMARY KEY (id);


--
-- Name: archivos_cedulas archivos_cedulas_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.archivos_cedulas
    ADD CONSTRAINT archivos_cedulas_pkey PRIMARY KEY (id);


--
-- Name: empleados_duplicados_descartados empleados_duplicados_descartados_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.empleados_duplicados_descartados
    ADD CONSTRAINT empleados_duplicados_descartados_pkey PRIMARY KEY (id);


--
-- Name: empleados_nss_equivalencias empleados_nss_equivalencias_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.empleados_nss_equivalencias
    ADD CONSTRAINT empleados_nss_equivalencias_pkey PRIMARY KEY (id);


--
-- Name: exportaciones_reportes exportaciones_reportes_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.exportaciones_reportes
    ADD CONSTRAINT exportaciones_reportes_pkey PRIMARY KEY (id);


--
-- Name: migraciones_aplicadas migraciones_aplicadas_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.migraciones_aplicadas
    ADD CONSTRAINT migraciones_aplicadas_pkey PRIMARY KEY (nombre);


--
-- Name: cfdis pk_cfdis_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.cfdis
    ADD CONSTRAINT pk_cfdis_id PRIMARY KEY (id);


--
-- Name: clases pk_clases_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.clases
    ADD CONSTRAINT pk_clases_id PRIMARY KEY (id);


--
-- Name: clasificaciones_clientes pk_clasificaciones_regimenes_personas; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.clasificaciones_clientes
    ADD CONSTRAINT pk_clasificaciones_regimenes_personas PRIMARY KEY (id);


--
-- Name: clasificaciones_registros_patronales pk_clasificaciones_riesgos_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.clasificaciones_registros_patronales
    ADD CONSTRAINT pk_clasificaciones_riesgos_id PRIMARY KEY (id);


--
-- Name: clientes pk_clientes_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.clientes
    ADD CONSTRAINT pk_clientes_id PRIMARY KEY (id);


--
-- Name: conceptos_cfdis pk_conceptos_cfdis_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.conceptos_cfdis
    ADD CONSTRAINT pk_conceptos_cfdis_id PRIMARY KEY (id);


--
-- Name: conceptos pk_conceptos_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.conceptos
    ADD CONSTRAINT pk_conceptos_id PRIMARY KEY (id);


--
-- Name: contratos pk_contratos_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.contratos
    ADD CONSTRAINT pk_contratos_id PRIMARY KEY (id);


--
-- Name: delegaciones pk_delegaciones_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.delegaciones
    ADD CONSTRAINT pk_delegaciones_id PRIMARY KEY (id);


--
-- Name: detalles_liquidaciones pk_detalles_liquidaciones_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.detalles_liquidaciones
    ADD CONSTRAINT pk_detalles_liquidaciones_id PRIMARY KEY (id);


--
-- Name: detalles_nominas pk_detalles_nominas_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.detalles_nominas
    ADD CONSTRAINT pk_detalles_nominas_id PRIMARY KEY (id);


--
-- Name: empleados pk_empleados_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.empleados
    ADD CONSTRAINT pk_empleados_id PRIMARY KEY (id);


--
-- Name: entidades_federativas pk_entidades_federativas_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.entidades_federativas
    ADD CONSTRAINT pk_entidades_federativas_id PRIMARY KEY (id);


--
-- Name: estatus pk_estatus_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.estatus
    ADD CONSTRAINT pk_estatus_id PRIMARY KEY (id);


--
-- Name: fracciones pk_fracciones_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.fracciones
    ADD CONSTRAINT pk_fracciones_id PRIMARY KEY (id);


--
-- Name: imss_inhabiles pk_imss_inhabiles; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.imss_inhabiles
    ADD CONSTRAINT pk_imss_inhabiles PRIMARY KEY (id);


--
-- Name: liquidaciones pk_liquidaciones_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.liquidaciones
    ADD CONSTRAINT pk_liquidaciones_id PRIMARY KEY (id);


--
-- Name: lista_conceptos_cfdis pk_lista_conceptos_cfdis_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.lista_conceptos_cfdis
    ADD CONSTRAINT pk_lista_conceptos_cfdis_id PRIMARY KEY (id);


--
-- Name: nominas pk_nominas_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.nominas
    ADD CONSTRAINT pk_nominas_id PRIMARY KEY (id);


--
-- Name: regimenes_fiscales pk_regimenes_fiscales_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.regimenes_fiscales
    ADD CONSTRAINT pk_regimenes_fiscales_id PRIMARY KEY (id);


--
-- Name: registros_obras pk_registros_obras_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.registros_obras
    ADD CONSTRAINT pk_registros_obras_id PRIMARY KEY (id);


--
-- Name: registros_patronales pk_registros_patronales_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.registros_patronales
    ADD CONSTRAINT pk_registros_patronales_id PRIMARY KEY (id);


--
-- Name: rel_delegacion_subdelegacion pk_rel_delegacion_subdelegacion; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.rel_delegacion_subdelegacion
    ADD CONSTRAINT pk_rel_delegacion_subdelegacion PRIMARY KEY (id);


--
-- Name: reportes_detalles_liquidaciones pk_reportes_detalles_liquidaciones_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.reportes_detalles_liquidaciones
    ADD CONSTRAINT pk_reportes_detalles_liquidaciones_id PRIMARY KEY (id);


--
-- Name: reportes_detalles_nominas pk_reportes_detalles_nominas_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.reportes_detalles_nominas
    ADD CONSTRAINT pk_reportes_detalles_nominas_id PRIMARY KEY (id);


--
-- Name: reportes_liquidaciones pk_reportes_liquidaciones_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.reportes_liquidaciones
    ADD CONSTRAINT pk_reportes_liquidaciones_id PRIMARY KEY (id);


--
-- Name: reportes_nominas pk_reportes_nominas_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.reportes_nominas
    ADD CONSTRAINT pk_reportes_nominas_id PRIMARY KEY (id);


--
-- Name: reportes_vinculaciones_obras_liquidaciones pk_reportes_vinculaciones_obras_liquidaciones; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.reportes_vinculaciones_obras_liquidaciones
    ADD CONSTRAINT pk_reportes_vinculaciones_obras_liquidaciones PRIMARY KEY (id);


--
-- Name: revisiones pk_revisiones_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.revisiones
    ADD CONSTRAINT pk_revisiones_id PRIMARY KEY (id);


--
-- Name: subdelegacion pk_subdelegacion_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.subdelegacion
    ADD CONSTRAINT pk_subdelegacion_id PRIMARY KEY (id);


--
-- Name: subdelegaciones pk_subdelegaciones_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.subdelegaciones
    ADD CONSTRAINT pk_subdelegaciones_id PRIMARY KEY (id);


--
-- Name: tipos_conceptos pk_tipos_conceptos_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.tipos_conceptos
    ADD CONSTRAINT pk_tipos_conceptos_id PRIMARY KEY (id);


--
-- Name: tipos_personas pk_tipos_personas_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.tipos_personas
    ADD CONSTRAINT pk_tipos_personas_id PRIMARY KEY (id);


--
-- Name: vinculaciones_obras_liquidaciones pk_vinculaciones_obras_liquidaciones; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.vinculaciones_obras_liquidaciones
    ADD CONSTRAINT pk_vinculaciones_obras_liquidaciones PRIMARY KEY (id);


--
-- Name: reportes_cambios reportes_cambios_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.reportes_cambios
    ADD CONSTRAINT reportes_cambios_pkey PRIMARY KEY (id);


--
-- Name: respaldo_depuracion respaldo_depuracion_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.respaldo_depuracion
    ADD CONSTRAINT respaldo_depuracion_pkey PRIMARY KEY (id);


--
-- Name: revisiones_permisos revisiones_permisos_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.revisiones_permisos
    ADD CONSTRAINT revisiones_permisos_pkey PRIMARY KEY (id);


--
-- Name: sync_cambios sync_cambios_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sync_cambios
    ADD CONSTRAINT sync_cambios_pkey PRIMARY KEY (seq);


--
-- Name: sync_claves_naturales sync_claves_naturales_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sync_claves_naturales
    ADD CONSTRAINT sync_claves_naturales_pkey PRIMARY KEY (tabla, prioridad);


--
-- Name: sync_dispositivos sync_dispositivos_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sync_dispositivos
    ADD CONSTRAINT sync_dispositivos_pkey PRIMARY KEY (id);


--
-- Name: sync_fusiones sync_fusiones_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sync_fusiones
    ADD CONSTRAINT sync_fusiones_pkey PRIMARY KEY (tabla, id_local);


--
-- Name: sync_tablas_revision sync_tablas_revision_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sync_tablas_revision
    ADD CONSTRAINT sync_tablas_revision_pkey PRIMARY KEY (tabla);


--
-- Name: sync_versiones_campo sync_versiones_campo_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sync_versiones_campo
    ADD CONSTRAINT sync_versiones_campo_pkey PRIMARY KEY (tabla, id, campo);


--
-- Name: archivos_cedulas uq_archivos_cedulas_rp_sha; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.archivos_cedulas
    ADD CONSTRAINT uq_archivos_cedulas_rp_sha UNIQUE (id_registro_patronal, sha256);


--
-- Name: clases uq_clases_nombre; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.clases
    ADD CONSTRAINT uq_clases_nombre UNIQUE (nombre);


--
-- Name: clasificaciones_registros_patronales uq_clasificacion_riesgos_id_clase_id_fraccion; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.clasificaciones_registros_patronales
    ADD CONSTRAINT uq_clasificacion_riesgos_id_clase_id_fraccion UNIQUE (id_clase, id_fraccion);


--
-- Name: clientes uq_clientes_curp; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.clientes
    ADD CONSTRAINT uq_clientes_curp UNIQUE (curp);


--
-- Name: clientes uq_clientes_nombre; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.clientes
    ADD CONSTRAINT uq_clientes_nombre UNIQUE (nombre);


--
-- Name: clientes uq_clientes_rfc; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.clientes
    ADD CONSTRAINT uq_clientes_rfc UNIQUE (rfc);


--
-- Name: conceptos uq_conceptos_id_tipo_concepto_tipo; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.conceptos
    ADD CONSTRAINT uq_conceptos_id_tipo_concepto_tipo UNIQUE (id_tipo_concepto, tipo);


--
-- Name: clasificaciones_clientes uq_crps_id_regimen_fiscal_id_tipo_persona; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.clasificaciones_clientes
    ADD CONSTRAINT uq_crps_id_regimen_fiscal_id_tipo_persona UNIQUE (id_regimen_fiscal, id_tipo_persona);


--
-- Name: delegaciones uq_delegaciones_clave; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.delegaciones
    ADD CONSTRAINT uq_delegaciones_clave UNIQUE (clave);


--
-- Name: empleados_duplicados_descartados uq_empleados_duplicados_descartados; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.empleados_duplicados_descartados
    ADD CONSTRAINT uq_empleados_duplicados_descartados UNIQUE (id_empleado_a, id_empleado_b);


--
-- Name: empleados_nss_equivalencias uq_empleados_nss_equivalencias_cliente_nss; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.empleados_nss_equivalencias
    ADD CONSTRAINT uq_empleados_nss_equivalencias_cliente_nss UNIQUE (id_cliente, nss_alterno);


--
-- Name: estatus uq_estatus_nombre; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.estatus
    ADD CONSTRAINT uq_estatus_nombre UNIQUE (nombre);


--
-- Name: exportaciones_reportes uq_export_rev_tipo_version; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.exportaciones_reportes
    ADD CONSTRAINT uq_export_rev_tipo_version UNIQUE (id_revision, tipo, version);


--
-- Name: fracciones uq_fracciones_codigo; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.fracciones
    ADD CONSTRAINT uq_fracciones_codigo UNIQUE (codigo);


--
-- Name: imss_inhabiles uq_imss_inhabiles_fecha; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.imss_inhabiles
    ADD CONSTRAINT uq_imss_inhabiles_fecha UNIQUE (fecha);


--
-- Name: liquidaciones uq_liquidaciones_rp_emp_periodo; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.liquidaciones
    ADD CONSTRAINT uq_liquidaciones_rp_emp_periodo UNIQUE NULLS NOT DISTINCT (id_registro_patronal, id_empleado, anio_periodo, mes_periodo_int);


--
-- Name: regimenes_fiscales uq_regimenes_fiscales_clave; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.regimenes_fiscales
    ADD CONSTRAINT uq_regimenes_fiscales_clave UNIQUE (clave);


--
-- Name: registros_obras uq_registros_obras_id_revision_numero; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.registros_obras
    ADD CONSTRAINT uq_registros_obras_id_revision_numero UNIQUE (id_revision, numero);


--
-- Name: registros_patronales uq_registros_patronales_id_cliente_registro; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.registros_patronales
    ADD CONSTRAINT uq_registros_patronales_id_cliente_registro UNIQUE (id_cliente, registro);


--
-- Name: registros_patronales uq_registros_patronales_id_rel_del_sub; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.registros_patronales
    ADD CONSTRAINT uq_registros_patronales_id_rel_del_sub UNIQUE (id, id_rel_del_sub);


--
-- Name: revisiones uq_revisiones_id_registro_patronal_folio; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.revisiones
    ADD CONSTRAINT uq_revisiones_id_registro_patronal_folio UNIQUE (id_registro_patronal, folio);


--
-- Name: revisiones uq_revisiones_id_registro_patronal_nombre; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.revisiones
    ADD CONSTRAINT uq_revisiones_id_registro_patronal_nombre UNIQUE (id_registro_patronal, nombre);


--
-- Name: reportes_liquidaciones uq_rl_rev_emp_periodo; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.reportes_liquidaciones
    ADD CONSTRAINT uq_rl_rev_emp_periodo UNIQUE NULLS NOT DISTINCT (id_revision, id_empleado, anio_periodo, mes_periodo_int);


--
-- Name: subdelegaciones uq_subdelegaciones_clave; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.subdelegaciones
    ADD CONSTRAINT uq_subdelegaciones_clave UNIQUE (clave);


--
-- Name: tipos_conceptos uq_tipos_conceptos_nombre; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.tipos_conceptos
    ADD CONSTRAINT uq_tipos_conceptos_nombre UNIQUE (nombre);


--
-- Name: tipos_personas uq_tipos_personas_tipo; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.tipos_personas
    ADD CONSTRAINT uq_tipos_personas_tipo UNIQUE (tipo);


--
-- Name: idx_alertas_destino_no_leidas; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_alertas_destino_no_leidas ON public.alertas USING btree (id_analista_destino) WHERE (NOT leida);


--
-- Name: idx_archivos_cedulas_rp_periodo; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_archivos_cedulas_rp_periodo ON public.archivos_cedulas USING btree (id_registro_patronal, anio_periodo, mes_periodo_int) WHERE ((estado)::text = 'ACTIVO'::text);


--
-- Name: idx_archivos_cedulas_staged; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_archivos_cedulas_staged ON public.archivos_cedulas USING btree (created_at) WHERE ((estado)::text = 'STAGED'::text);


--
-- Name: idx_contratos_id_cfdi; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_contratos_id_cfdi ON public.contratos USING btree (id_cfdi);


--
-- Name: idx_detalles_liq_id_clave_fecha; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_detalles_liq_id_clave_fecha ON public.detalles_liquidaciones USING btree (id_liquidacion, clave, fecha);


--
-- Name: idx_detalles_liquidaciones_id_liquidacion; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_detalles_liquidaciones_id_liquidacion ON public.detalles_liquidaciones USING btree (id_liquidacion);


--
-- Name: idx_detalles_nominas_id_concepto; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_detalles_nominas_id_concepto ON public.detalles_nominas USING btree (id_concepto);


--
-- Name: idx_detalles_nominas_id_nomina; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_detalles_nominas_id_nomina ON public.detalles_nominas USING btree (id_nomina);


--
-- Name: idx_empleados_cliente_curp; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_empleados_cliente_curp ON public.empleados USING btree (id_cliente, curp);


--
-- Name: idx_empleados_cliente_nombre; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_empleados_cliente_nombre ON public.empleados USING btree (id_cliente, nombre);


--
-- Name: idx_empleados_cliente_nss; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_empleados_cliente_nss ON public.empleados USING btree (id_cliente, nss);


--
-- Name: idx_empleados_cliente_rfc; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_empleados_cliente_rfc ON public.empleados USING btree (id_cliente, rfc);


--
-- Name: idx_empleados_curp; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_empleados_curp ON public.empleados USING btree (curp);


--
-- Name: idx_empleados_duplicados_descartados_cliente; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_empleados_duplicados_descartados_cliente ON public.empleados_duplicados_descartados USING btree (id_cliente);


--
-- Name: idx_empleados_id_cliente; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_empleados_id_cliente ON public.empleados USING btree (id_cliente);


--
-- Name: idx_empleados_nombre; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_empleados_nombre ON public.empleados USING btree (nombre);


--
-- Name: idx_empleados_nss; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_empleados_nss ON public.empleados USING btree (nss);


--
-- Name: idx_empleados_nss_equivalencias_empleado; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_empleados_nss_equivalencias_empleado ON public.empleados_nss_equivalencias USING btree (id_empleado);


--
-- Name: idx_empleados_rfc; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_empleados_rfc ON public.empleados USING btree (rfc);


--
-- Name: idx_liquidaciones_emp_rp; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_liquidaciones_emp_rp ON public.liquidaciones USING btree (id_empleado, id_registro_patronal);


--
-- Name: idx_liquidaciones_empleado; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_liquidaciones_empleado ON public.liquidaciones USING btree (id_empleado);


--
-- Name: idx_liquidaciones_id_empleado; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_liquidaciones_id_empleado ON public.liquidaciones USING btree (id_empleado);


--
-- Name: idx_liquidaciones_id_rp; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_liquidaciones_id_rp ON public.liquidaciones USING btree (id_registro_patronal);


--
-- Name: idx_liquidaciones_rp_periodo; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_liquidaciones_rp_periodo ON public.liquidaciones USING btree (id_registro_patronal, anio_periodo, mes_periodo);


--
-- Name: idx_liquidaciones_rp_periodo_int; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_liquidaciones_rp_periodo_int ON public.liquidaciones USING btree (id_registro_patronal, anio_periodo, mes_periodo_int);


--
-- Name: idx_lista_conceptos_cfdis_id_cfdi; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_lista_conceptos_cfdis_id_cfdi ON public.lista_conceptos_cfdis USING btree (id_cfdi);


--
-- Name: idx_lista_conceptos_cfdis_id_concepto_cfdi; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_lista_conceptos_cfdis_id_concepto_cfdi ON public.lista_conceptos_cfdis USING btree (id_concepto_cfdi);


--
-- Name: idx_nominas_emp_fecha; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_nominas_emp_fecha ON public.nominas USING btree (id_empleado, fecha_pago DESC NULLS LAST);


--
-- Name: idx_nominas_emp_rev; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_nominas_emp_rev ON public.nominas USING btree (id_empleado, id_revision);


--
-- Name: idx_nominas_emp_rp; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_nominas_emp_rp ON public.nominas USING btree (id_empleado, id_registro_patronal);


--
-- Name: idx_nominas_id_cfdi; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_nominas_id_cfdi ON public.nominas USING btree (id_cfdi);


--
-- Name: idx_nominas_id_empleado; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_nominas_id_empleado ON public.nominas USING btree (id_empleado);


--
-- Name: idx_nominas_id_registro_patronal; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_nominas_id_registro_patronal ON public.nominas USING btree (id_registro_patronal);


--
-- Name: idx_nominas_id_revision; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_nominas_id_revision ON public.nominas USING btree (id_revision);


--
-- Name: idx_registros_obras_id_registro_patronal; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_registros_obras_id_registro_patronal ON public.registros_obras USING btree (id_registro_patronal);


--
-- Name: idx_registros_obras_id_revision; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_registros_obras_id_revision ON public.registros_obras USING btree (id_revision);


--
-- Name: idx_registros_obras_rev_activa; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_registros_obras_rev_activa ON public.registros_obras USING btree (id_revision) WHERE activa;


--
-- Name: idx_registros_patronales_id_cliente; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_registros_patronales_id_cliente ON public.registros_patronales USING btree (id_cliente);


--
-- Name: idx_registros_patronales_id_entidad_fed; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_registros_patronales_id_entidad_fed ON public.registros_patronales USING btree (id_entidad_federativa);


--
-- Name: idx_registros_patronales_id_rel_del_sub; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_registros_patronales_id_rel_del_sub ON public.registros_patronales USING btree (id_rel_del_sub);


--
-- Name: idx_registros_patronales_registro; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_registros_patronales_registro ON public.registros_patronales USING btree (registro);


--
-- Name: idx_rel_del_sub_id_del; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_rel_del_sub_id_del ON public.rel_delegacion_subdelegacion USING btree (id_delegacion);


--
-- Name: idx_rel_del_sub_id_subdel; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_rel_del_sub_id_subdel ON public.rel_delegacion_subdelegacion USING btree (id_subdelegacion);


--
-- Name: idx_reportes_cambios_lote; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_reportes_cambios_lote ON public.reportes_cambios USING btree (lote_id);


--
-- Name: idx_reportes_cambios_rev; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_reportes_cambios_rev ON public.reportes_cambios USING btree (id_revision, created_at DESC);


--
-- Name: idx_reportes_detalles_liq_combo; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_reportes_detalles_liq_combo ON public.reportes_detalles_liquidaciones USING btree (id_reporte_liquidacion, id_registro_obra);


--
-- Name: idx_reportes_detalles_liq_id_clave_fecha; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_reportes_detalles_liq_id_clave_fecha ON public.reportes_detalles_liquidaciones USING btree (id_reporte_liquidacion, clave, fecha);


--
-- Name: idx_reportes_detalles_liq_id_obra; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_reportes_detalles_liq_id_obra ON public.reportes_detalles_liquidaciones USING btree (id_registro_obra);


--
-- Name: idx_reportes_detalles_liq_id_rep; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_reportes_detalles_liq_id_rep ON public.reportes_detalles_liquidaciones USING btree (id_reporte_liquidacion);


--
-- Name: idx_reportes_detalles_nom_rep; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_reportes_detalles_nom_rep ON public.reportes_detalles_nominas USING btree (id_reporte_nomina, id_concepto);


--
-- Name: idx_reportes_detalles_nominas_id_rep; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_reportes_detalles_nominas_id_rep ON public.reportes_detalles_nominas USING btree (id_reporte_nomina);


--
-- Name: idx_reportes_liquidaciones_empleado; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_reportes_liquidaciones_empleado ON public.reportes_liquidaciones USING btree (id_empleado);


--
-- Name: idx_reportes_liquidaciones_id_liq; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_reportes_liquidaciones_id_liq ON public.reportes_liquidaciones USING btree (id_liquidacion);


--
-- Name: idx_reportes_liquidaciones_id_revision; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_reportes_liquidaciones_id_revision ON public.reportes_liquidaciones USING btree (id_revision);


--
-- Name: idx_reportes_liquidaciones_id_rp; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_reportes_liquidaciones_id_rp ON public.reportes_liquidaciones USING btree (id_registro_patronal);


--
-- Name: idx_reportes_liquidaciones_rp_emp; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_reportes_liquidaciones_rp_emp ON public.reportes_liquidaciones USING btree (id_registro_patronal, id_empleado);


--
-- Name: idx_reportes_liquidaciones_rp_periodo; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_reportes_liquidaciones_rp_periodo ON public.reportes_liquidaciones USING btree (id_registro_patronal, anio_periodo, mes_periodo);


--
-- Name: idx_reportes_liquidaciones_rp_rev_periodo_int; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_reportes_liquidaciones_rp_rev_periodo_int ON public.reportes_liquidaciones USING btree (id_registro_patronal, id_revision, anio_periodo, mes_periodo_int);


--
-- Name: idx_reportes_nominas_id_empleado; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_reportes_nominas_id_empleado ON public.reportes_nominas USING btree (id_empleado);


--
-- Name: idx_reportes_nominas_id_nomina; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_reportes_nominas_id_nomina ON public.reportes_nominas USING btree (id_nomina);


--
-- Name: idx_reportes_nominas_id_revision; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_reportes_nominas_id_revision ON public.reportes_nominas USING btree (id_revision);


--
-- Name: idx_reportes_nominas_id_rp; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_reportes_nominas_id_rp ON public.reportes_nominas USING btree (id_registro_patronal);


--
-- Name: idx_reportes_nominas_rev_estado; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_reportes_nominas_rev_estado ON public.reportes_nominas USING btree (id_revision, estado);


--
-- Name: idx_reportes_vinc_obras_id_obra; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_reportes_vinc_obras_id_obra ON public.reportes_vinculaciones_obras_liquidaciones USING btree (id_registro_obra);


--
-- Name: idx_reportes_vinc_obras_id_rep; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_reportes_vinc_obras_id_rep ON public.reportes_vinculaciones_obras_liquidaciones USING btree (id_reporte_liquidacion);


--
-- Name: idx_respaldo_depuracion_proceso; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_respaldo_depuracion_proceso ON public.respaldo_depuracion USING btree (proceso, tabla);


--
-- Name: idx_revisiones_id_concepto_diferencia; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_revisiones_id_concepto_diferencia ON public.revisiones USING btree (id_concepto_diferencia);


--
-- Name: idx_revisiones_id_registro_patronal; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_revisiones_id_registro_patronal ON public.revisiones USING btree (id_registro_patronal);


--
-- Name: idx_revisiones_permisos_revision; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_revisiones_permisos_revision ON public.revisiones_permisos USING btree (id_revision, estado);


--
-- Name: idx_sync_cambios_tabla_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_sync_cambios_tabla_id ON public.sync_cambios USING btree (tabla, id);


--
-- Name: idx_sync_cambios_xid; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_sync_cambios_xid ON public.sync_cambios USING btree (xid);


--
-- Name: idx_sync_fusiones_local; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_sync_fusiones_local ON public.sync_fusiones USING btree (id_local);


--
-- Name: idx_vinculaciones_obras_id_liq; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_vinculaciones_obras_id_liq ON public.vinculaciones_obras_liquidaciones USING btree (id_liquidacion);


--
-- Name: idx_vinculaciones_obras_id_obra; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_vinculaciones_obras_id_obra ON public.vinculaciones_obras_liquidaciones USING btree (id_registro_obra);


--
-- Name: idx_vinculaciones_obras_id_registro_obra; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_vinculaciones_obras_id_registro_obra ON public.vinculaciones_obras_liquidaciones USING btree (id_registro_obra);


--
-- Name: uq_analistas_usuario_pg; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX uq_analistas_usuario_pg ON public.analistas USING btree (usuario_pg) WHERE (usuario_pg IS NOT NULL);


--
-- Name: uq_empleados_cliente_nss; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX uq_empleados_cliente_nss ON public.empleados USING btree (id_cliente, nss) WHERE ((nss IS NOT NULL) AND (btrim((nss)::text) <> ''::text));


--
-- Name: uq_nominas_timbre_uuid; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX uq_nominas_timbre_uuid ON public.nominas USING btree (timbre_uuid) WHERE (timbre_uuid IS NOT NULL);


--
-- Name: uq_reportes_nominas_rev_nomina; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX uq_reportes_nominas_rev_nomina ON public.reportes_nominas USING btree (id_revision, id_nomina) WHERE (id_nomina IS NOT NULL);


--
-- Name: uq_vol_liq_obra_id; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX uq_vol_liq_obra_id ON public.vinculaciones_obras_liquidaciones USING btree (id_liquidacion, id_registro_obra);


--
-- Name: alertas_id_idx; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX alertas_id_idx ON revision_history.alertas USING btree (id);


--
-- Name: analistas_id_idx; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX analistas_id_idx ON revision_history.analistas USING btree (id);


--
-- Name: archivos_cedulas_id_idx; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX archivos_cedulas_id_idx ON revision_history.archivos_cedulas USING btree (id);


--
-- Name: empleados_duplicados_descartados_id_idx; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX empleados_duplicados_descartados_id_idx ON revision_history.empleados_duplicados_descartados USING btree (id);


--
-- Name: empleados_nss_equivalencias_id_idx; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX empleados_nss_equivalencias_id_idx ON revision_history.empleados_nss_equivalencias USING btree (id);


--
-- Name: exportaciones_reportes_id_idx; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX exportaciones_reportes_id_idx ON revision_history.exportaciones_reportes USING btree (id);


--
-- Name: idx_clases_id; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX idx_clases_id ON revision_history.clases USING btree (id);


--
-- Name: idx_clasificaciones_clientes_id; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX idx_clasificaciones_clientes_id ON revision_history.clasificaciones_registros_patronales USING btree (id);


--
-- Name: idx_clasificaciones_clientes_id_clase; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX idx_clasificaciones_clientes_id_clase ON revision_history.clasificaciones_registros_patronales USING btree (id_clase);


--
-- Name: idx_clasificaciones_clientes_id_fraccion; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX idx_clasificaciones_clientes_id_fraccion ON revision_history.clasificaciones_registros_patronales USING btree (id_fraccion);


--
-- Name: idx_clasificaciones_regimenes_personas_id_regimen_persona; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX idx_clasificaciones_regimenes_personas_id_regimen_persona ON revision_history.clasificaciones_clientes USING btree (id_regimen_fiscal);


--
-- Name: idx_clasificaciones_regimenes_personas_id_tipo_persona; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX idx_clasificaciones_regimenes_personas_id_tipo_persona ON revision_history.clasificaciones_clientes USING btree (id_tipo_persona);


--
-- Name: idx_clasificaciones_regimenes_personas_is; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX idx_clasificaciones_regimenes_personas_is ON revision_history.clasificaciones_clientes USING btree (id);


--
-- Name: idx_clientes_curp; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX idx_clientes_curp ON revision_history.clientes USING btree (curp);


--
-- Name: idx_clientes_id; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX idx_clientes_id ON revision_history.clientes USING btree (id);


--
-- Name: idx_clientes_id_clasificacion_cliente; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX idx_clientes_id_clasificacion_cliente ON revision_history.clientes USING btree (id_clasificacion_cliente);


--
-- Name: idx_clientes_nombre; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX idx_clientes_nombre ON revision_history.clientes USING btree (nombre);


--
-- Name: idx_clientes_rfc; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX idx_clientes_rfc ON revision_history.clientes USING btree (rfc);


--
-- Name: idx_empleados; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX idx_empleados ON revision_history.empleados USING btree (nss);


--
-- Name: idx_empleados_curp; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX idx_empleados_curp ON revision_history.empleados USING btree (curp);


--
-- Name: idx_empleados_id; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX idx_empleados_id ON revision_history.empleados USING btree (id);


--
-- Name: idx_empleados_id_cliente; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX idx_empleados_id_cliente ON revision_history.empleados USING btree (id_cliente);


--
-- Name: idx_empleados_nombre; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX idx_empleados_nombre ON revision_history.empleados USING btree (nombre);


--
-- Name: idx_empleados_rfc; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX idx_empleados_rfc ON revision_history.empleados USING btree (rfc);


--
-- Name: idx_fracciones_id; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX idx_fracciones_id ON revision_history.fracciones USING btree (id);


--
-- Name: idx_regimenes_fiscales_id; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX idx_regimenes_fiscales_id ON revision_history.regimenes_fiscales USING btree (id);


--
-- Name: idx_registros_patronales_id; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX idx_registros_patronales_id ON revision_history.registros_patronales USING btree (id);


--
-- Name: idx_registros_patronales_id_clasificacion_regimen_persona; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX idx_registros_patronales_id_clasificacion_regimen_persona ON revision_history.registros_patronales USING btree (id_clasificacion_regimen_persona);


--
-- Name: idx_registros_patronales_id_cliente_registro; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX idx_registros_patronales_id_cliente_registro ON revision_history.registros_patronales USING btree (id_cliente, registro);


--
-- Name: idx_registros_patronales_registro; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX idx_registros_patronales_registro ON revision_history.registros_patronales USING btree (registro);


--
-- Name: idx_tipos_personas_id; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX idx_tipos_personas_id ON revision_history.tipos_personas USING btree (id);


--
-- Name: reportes_cambios_id_idx; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX reportes_cambios_id_idx ON revision_history.reportes_cambios USING btree (id);


--
-- Name: respaldo_depuracion_id_idx; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX respaldo_depuracion_id_idx ON revision_history.respaldo_depuracion USING btree (id);


--
-- Name: revisiones_permisos_id_idx; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX revisiones_permisos_id_idx ON revision_history.revisiones_permisos USING btree (id);


--
-- Name: subdelegacion_id_idx; Type: INDEX; Schema: revision_history; Owner: -
--

CREATE INDEX subdelegacion_id_idx ON revision_history.subdelegacion USING btree (id);


--
-- Name: alertas trg_alertas_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_alertas_history AFTER INSERT OR DELETE OR UPDATE ON public.alertas FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: alertas trg_alertas_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_alertas_sync AFTER INSERT OR DELETE OR UPDATE ON public.alertas FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: alertas trg_alertas_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_alertas_updated_at BEFORE UPDATE ON public.alertas FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: analistas trg_analistas_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_analistas_history AFTER INSERT OR DELETE OR UPDATE ON public.analistas FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: analistas trg_analistas_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_analistas_sync AFTER INSERT OR DELETE OR UPDATE ON public.analistas FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: analistas trg_analistas_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_analistas_updated_at BEFORE UPDATE ON public.analistas FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: archivos_cedulas trg_archivos_cedulas_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_archivos_cedulas_history AFTER INSERT OR DELETE OR UPDATE ON public.archivos_cedulas FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: archivos_cedulas trg_archivos_cedulas_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_archivos_cedulas_sync AFTER INSERT OR DELETE OR UPDATE ON public.archivos_cedulas FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: archivos_cedulas trg_archivos_cedulas_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_archivos_cedulas_updated_at BEFORE UPDATE ON public.archivos_cedulas FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: cfdis trg_cfdis_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_cfdis_history AFTER INSERT OR DELETE OR UPDATE ON public.cfdis FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: cfdis trg_cfdis_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_cfdis_sync AFTER INSERT OR DELETE OR UPDATE ON public.cfdis FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: cfdis trg_cfdis_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_cfdis_updated_at BEFORE UPDATE ON public.cfdis FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: reportes_detalles_liquidaciones trg_check_reportes_detalles_liquidaciones_tope; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_check_reportes_detalles_liquidaciones_tope BEFORE INSERT OR UPDATE ON public.reportes_detalles_liquidaciones FOR EACH ROW EXECUTE FUNCTION public.check_reportes_detalles_liquidaciones_tope_dias();


--
-- Name: clases trg_clases_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_clases_history AFTER INSERT OR DELETE OR UPDATE ON public.clases FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: clases trg_clases_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_clases_sync AFTER INSERT OR DELETE OR UPDATE ON public.clases FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: clases trg_clases_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_clases_updated_at BEFORE UPDATE ON public.clases FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: clasificaciones_clientes trg_clasificaciones_clientes_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_clasificaciones_clientes_history AFTER INSERT OR DELETE OR UPDATE ON public.clasificaciones_clientes FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: clasificaciones_clientes trg_clasificaciones_clientes_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_clasificaciones_clientes_sync AFTER INSERT OR DELETE OR UPDATE ON public.clasificaciones_clientes FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: clasificaciones_clientes trg_clasificaciones_clientes_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_clasificaciones_clientes_updated_at BEFORE UPDATE ON public.clasificaciones_clientes FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: clasificaciones_registros_patronales trg_clasificaciones_registros_patronales_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_clasificaciones_registros_patronales_history AFTER INSERT OR DELETE OR UPDATE ON public.clasificaciones_registros_patronales FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: clasificaciones_registros_patronales trg_clasificaciones_registros_patronales_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_clasificaciones_registros_patronales_sync AFTER INSERT OR DELETE OR UPDATE ON public.clasificaciones_registros_patronales FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: clasificaciones_registros_patronales trg_clasificaciones_registros_patronales_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_clasificaciones_registros_patronales_updated_at BEFORE UPDATE ON public.clasificaciones_registros_patronales FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: clientes trg_clean_clientes; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_clean_clientes BEFORE INSERT OR UPDATE ON public.clientes FOR EACH ROW EXECUTE FUNCTION public.clean_and_uppercase_entity_fields();


--
-- Name: empleados trg_clean_empleados; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_clean_empleados BEFORE INSERT OR UPDATE ON public.empleados FOR EACH ROW EXECUTE FUNCTION public.clean_and_uppercase_entity_fields();


--
-- Name: registros_obras trg_clean_obras; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_clean_obras BEFORE INSERT OR UPDATE ON public.registros_obras FOR EACH ROW EXECUTE FUNCTION public.clean_and_uppercase_entity_fields();


--
-- Name: revisiones trg_clean_rev; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_clean_rev BEFORE INSERT OR UPDATE ON public.revisiones FOR EACH ROW EXECUTE FUNCTION public.clean_and_uppercase_entity_fields();


--
-- Name: registros_patronales trg_clean_rp; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_clean_rp BEFORE INSERT OR UPDATE ON public.registros_patronales FOR EACH ROW EXECUTE FUNCTION public.clean_and_uppercase_entity_fields();


--
-- Name: clientes trg_clientes_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_clientes_history AFTER INSERT OR DELETE OR UPDATE ON public.clientes FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: clientes trg_clientes_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_clientes_sync AFTER INSERT OR DELETE OR UPDATE ON public.clientes FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: clientes trg_clientes_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_clientes_updated_at BEFORE UPDATE ON public.clientes FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: conceptos_cfdis trg_conceptos_cfdis_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_conceptos_cfdis_history AFTER INSERT OR DELETE OR UPDATE ON public.conceptos_cfdis FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: conceptos_cfdis trg_conceptos_cfdis_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_conceptos_cfdis_sync AFTER INSERT OR DELETE OR UPDATE ON public.conceptos_cfdis FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: conceptos_cfdis trg_conceptos_cfdis_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_conceptos_cfdis_updated_at BEFORE UPDATE ON public.conceptos_cfdis FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: conceptos trg_conceptos_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_conceptos_history AFTER INSERT OR DELETE OR UPDATE ON public.conceptos FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: conceptos trg_conceptos_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_conceptos_sync AFTER INSERT OR DELETE OR UPDATE ON public.conceptos FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: conceptos trg_conceptos_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_conceptos_updated_at BEFORE UPDATE ON public.conceptos FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: contratos trg_contratos_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_contratos_history AFTER INSERT OR DELETE OR UPDATE ON public.contratos FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: contratos trg_contratos_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_contratos_sync AFTER INSERT OR DELETE OR UPDATE ON public.contratos FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: contratos trg_contratos_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_contratos_updated_at BEFORE UPDATE ON public.contratos FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: delegaciones trg_delegaciones_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_delegaciones_history AFTER INSERT OR DELETE OR UPDATE ON public.delegaciones FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: delegaciones trg_delegaciones_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_delegaciones_sync AFTER INSERT OR DELETE OR UPDATE ON public.delegaciones FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: delegaciones trg_delegaciones_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_delegaciones_updated_at BEFORE UPDATE ON public.delegaciones FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: detalles_liquidaciones trg_detalles_liquidaciones_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_detalles_liquidaciones_history AFTER INSERT OR DELETE OR UPDATE ON public.detalles_liquidaciones FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: detalles_liquidaciones trg_detalles_liquidaciones_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_detalles_liquidaciones_sync AFTER INSERT OR DELETE OR UPDATE ON public.detalles_liquidaciones FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: detalles_liquidaciones trg_detalles_liquidaciones_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_detalles_liquidaciones_updated_at BEFORE UPDATE ON public.detalles_liquidaciones FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: detalles_nominas trg_detalles_nominas_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_detalles_nominas_history AFTER INSERT OR DELETE OR UPDATE ON public.detalles_nominas FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: detalles_nominas trg_detalles_nominas_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_detalles_nominas_sync AFTER INSERT OR DELETE OR UPDATE ON public.detalles_nominas FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: detalles_nominas trg_detalles_nominas_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_detalles_nominas_updated_at BEFORE UPDATE ON public.detalles_nominas FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: empleados_duplicados_descartados trg_empleados_duplicados_descartados_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_empleados_duplicados_descartados_history AFTER INSERT OR DELETE OR UPDATE ON public.empleados_duplicados_descartados FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: empleados_duplicados_descartados trg_empleados_duplicados_descartados_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_empleados_duplicados_descartados_sync AFTER INSERT OR DELETE OR UPDATE ON public.empleados_duplicados_descartados FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: empleados_duplicados_descartados trg_empleados_duplicados_descartados_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_empleados_duplicados_descartados_updated_at BEFORE UPDATE ON public.empleados_duplicados_descartados FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: empleados trg_empleados_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_empleados_history AFTER INSERT OR DELETE OR UPDATE ON public.empleados FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: empleados_nss_equivalencias trg_empleados_nss_equivalencias_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_empleados_nss_equivalencias_history AFTER INSERT OR DELETE OR UPDATE ON public.empleados_nss_equivalencias FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: empleados_nss_equivalencias trg_empleados_nss_equivalencias_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_empleados_nss_equivalencias_sync AFTER INSERT OR DELETE OR UPDATE ON public.empleados_nss_equivalencias FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: empleados_nss_equivalencias trg_empleados_nss_equivalencias_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_empleados_nss_equivalencias_updated_at BEFORE UPDATE ON public.empleados_nss_equivalencias FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: empleados trg_empleados_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_empleados_sync AFTER INSERT OR DELETE OR UPDATE ON public.empleados FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: empleados trg_empleados_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_empleados_updated_at BEFORE UPDATE ON public.empleados FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: entidades_federativas trg_entidades_federativas_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_entidades_federativas_history AFTER INSERT OR DELETE OR UPDATE ON public.entidades_federativas FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: entidades_federativas trg_entidades_federativas_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_entidades_federativas_sync AFTER INSERT OR DELETE OR UPDATE ON public.entidades_federativas FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: entidades_federativas trg_entidades_federativas_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_entidades_federativas_updated_at BEFORE UPDATE ON public.entidades_federativas FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: estatus trg_estatus_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_estatus_history AFTER INSERT OR DELETE OR UPDATE ON public.estatus FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: estatus trg_estatus_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_estatus_sync AFTER INSERT OR DELETE OR UPDATE ON public.estatus FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: estatus trg_estatus_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_estatus_updated_at BEFORE UPDATE ON public.estatus FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: exportaciones_reportes trg_exportaciones_reportes_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_exportaciones_reportes_history AFTER INSERT OR DELETE OR UPDATE ON public.exportaciones_reportes FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: exportaciones_reportes trg_exportaciones_reportes_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_exportaciones_reportes_sync AFTER INSERT OR DELETE OR UPDATE ON public.exportaciones_reportes FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: exportaciones_reportes trg_exportaciones_reportes_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_exportaciones_reportes_updated_at BEFORE UPDATE ON public.exportaciones_reportes FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: fracciones trg_fracciones_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_fracciones_history AFTER INSERT OR DELETE OR UPDATE ON public.fracciones FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: fracciones trg_fracciones_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_fracciones_sync AFTER INSERT OR DELETE OR UPDATE ON public.fracciones FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: fracciones trg_fracciones_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_fracciones_updated_at BEFORE UPDATE ON public.fracciones FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: imss_inhabiles trg_imss_inhabiles_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_imss_inhabiles_history AFTER INSERT OR DELETE OR UPDATE ON public.imss_inhabiles FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: imss_inhabiles trg_imss_inhabiles_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_imss_inhabiles_sync AFTER INSERT OR DELETE OR UPDATE ON public.imss_inhabiles FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: imss_inhabiles trg_imss_inhabiles_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_imss_inhabiles_updated_at BEFORE UPDATE ON public.imss_inhabiles FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: liquidaciones trg_liquidaciones_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_liquidaciones_history AFTER INSERT OR DELETE OR UPDATE ON public.liquidaciones FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: liquidaciones trg_liquidaciones_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_liquidaciones_sync AFTER INSERT OR DELETE OR UPDATE ON public.liquidaciones FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: liquidaciones trg_liquidaciones_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_liquidaciones_updated_at BEFORE UPDATE ON public.liquidaciones FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: lista_conceptos_cfdis trg_lista_conceptos_cfdis_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_lista_conceptos_cfdis_history AFTER INSERT OR DELETE OR UPDATE ON public.lista_conceptos_cfdis FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: lista_conceptos_cfdis trg_lista_conceptos_cfdis_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_lista_conceptos_cfdis_sync AFTER INSERT OR DELETE OR UPDATE ON public.lista_conceptos_cfdis FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: lista_conceptos_cfdis trg_lista_conceptos_cfdis_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_lista_conceptos_cfdis_updated_at BEFORE UPDATE ON public.lista_conceptos_cfdis FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: nominas trg_nominas_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_nominas_history AFTER INSERT OR DELETE OR UPDATE ON public.nominas FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: nominas trg_nominas_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_nominas_sync AFTER INSERT OR DELETE OR UPDATE ON public.nominas FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: nominas trg_nominas_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_nominas_updated_at BEFORE UPDATE ON public.nominas FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: registros_obras trg_normalizar_rp_obra; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_normalizar_rp_obra BEFORE INSERT OR UPDATE OF id_revision, id_registro_patronal ON public.registros_obras FOR EACH ROW EXECUTE FUNCTION public.normalizar_rp_obra();


--
-- Name: regimenes_fiscales trg_regimenes_fiscales_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_regimenes_fiscales_history AFTER INSERT OR DELETE OR UPDATE ON public.regimenes_fiscales FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: regimenes_fiscales trg_regimenes_fiscales_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_regimenes_fiscales_sync AFTER INSERT OR DELETE OR UPDATE ON public.regimenes_fiscales FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: regimenes_fiscales trg_regimenes_fiscales_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_regimenes_fiscales_updated_at BEFORE UPDATE ON public.regimenes_fiscales FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: registros_obras trg_registros_obras_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_registros_obras_history AFTER INSERT OR DELETE OR UPDATE ON public.registros_obras FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: registros_obras trg_registros_obras_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_registros_obras_sync AFTER INSERT OR DELETE OR UPDATE ON public.registros_obras FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: registros_obras trg_registros_obras_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_registros_obras_updated_at BEFORE UPDATE ON public.registros_obras FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: registros_patronales trg_registros_patronales_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_registros_patronales_history AFTER INSERT OR DELETE OR UPDATE ON public.registros_patronales FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: registros_patronales trg_registros_patronales_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_registros_patronales_sync AFTER INSERT OR DELETE OR UPDATE ON public.registros_patronales FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: registros_patronales trg_registros_patronales_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_registros_patronales_updated_at BEFORE UPDATE ON public.registros_patronales FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: rel_delegacion_subdelegacion trg_rel_del_sub_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_rel_del_sub_history AFTER INSERT OR DELETE OR UPDATE ON public.rel_delegacion_subdelegacion FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: rel_delegacion_subdelegacion trg_rel_delegacion_subdelegacion_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_rel_delegacion_subdelegacion_sync AFTER INSERT OR DELETE OR UPDATE ON public.rel_delegacion_subdelegacion FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: rel_delegacion_subdelegacion trg_rel_delegacion_subdelegacion_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_rel_delegacion_subdelegacion_updated_at BEFORE UPDATE ON public.rel_delegacion_subdelegacion FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: reportes_cambios trg_reportes_cambios_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_reportes_cambios_history AFTER INSERT OR DELETE OR UPDATE ON public.reportes_cambios FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: reportes_cambios trg_reportes_cambios_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_reportes_cambios_sync AFTER INSERT OR DELETE OR UPDATE ON public.reportes_cambios FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: reportes_cambios trg_reportes_cambios_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_reportes_cambios_updated_at BEFORE UPDATE ON public.reportes_cambios FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: reportes_detalles_liquidaciones trg_reportes_detalles_liquidaciones_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_reportes_detalles_liquidaciones_history AFTER INSERT OR DELETE OR UPDATE ON public.reportes_detalles_liquidaciones FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: reportes_detalles_liquidaciones trg_reportes_detalles_liquidaciones_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_reportes_detalles_liquidaciones_sync AFTER INSERT OR DELETE OR UPDATE ON public.reportes_detalles_liquidaciones FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: reportes_detalles_liquidaciones trg_reportes_detalles_liquidaciones_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_reportes_detalles_liquidaciones_updated_at BEFORE UPDATE ON public.reportes_detalles_liquidaciones FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: reportes_detalles_nominas trg_reportes_detalles_nominas_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_reportes_detalles_nominas_history AFTER INSERT OR DELETE OR UPDATE ON public.reportes_detalles_nominas FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: reportes_detalles_nominas trg_reportes_detalles_nominas_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_reportes_detalles_nominas_sync AFTER INSERT OR DELETE OR UPDATE ON public.reportes_detalles_nominas FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: reportes_detalles_nominas trg_reportes_detalles_nominas_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_reportes_detalles_nominas_updated_at BEFORE UPDATE ON public.reportes_detalles_nominas FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: reportes_liquidaciones trg_reportes_liquidaciones_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_reportes_liquidaciones_history AFTER INSERT OR DELETE OR UPDATE ON public.reportes_liquidaciones FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: reportes_liquidaciones trg_reportes_liquidaciones_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_reportes_liquidaciones_sync AFTER INSERT OR DELETE OR UPDATE ON public.reportes_liquidaciones FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: reportes_liquidaciones trg_reportes_liquidaciones_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_reportes_liquidaciones_updated_at BEFORE UPDATE ON public.reportes_liquidaciones FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: reportes_nominas trg_reportes_nominas_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_reportes_nominas_history AFTER INSERT OR DELETE OR UPDATE ON public.reportes_nominas FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: reportes_nominas trg_reportes_nominas_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_reportes_nominas_sync AFTER INSERT OR DELETE OR UPDATE ON public.reportes_nominas FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: reportes_nominas trg_reportes_nominas_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_reportes_nominas_updated_at BEFORE UPDATE ON public.reportes_nominas FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: reportes_vinculaciones_obras_liquidaciones trg_reportes_vinculaciones_obras_liquidaciones_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_reportes_vinculaciones_obras_liquidaciones_history AFTER INSERT OR DELETE OR UPDATE ON public.reportes_vinculaciones_obras_liquidaciones FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: reportes_vinculaciones_obras_liquidaciones trg_reportes_vinculaciones_obras_liquidaciones_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_reportes_vinculaciones_obras_liquidaciones_sync AFTER INSERT OR DELETE OR UPDATE ON public.reportes_vinculaciones_obras_liquidaciones FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: reportes_vinculaciones_obras_liquidaciones trg_reportes_vinculaciones_obras_liquidaciones_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_reportes_vinculaciones_obras_liquidaciones_updated_at BEFORE UPDATE ON public.reportes_vinculaciones_obras_liquidaciones FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: respaldo_depuracion trg_respaldo_depuracion_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_respaldo_depuracion_history AFTER INSERT OR DELETE OR UPDATE ON public.respaldo_depuracion FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: respaldo_depuracion trg_respaldo_depuracion_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_respaldo_depuracion_sync AFTER INSERT OR DELETE OR UPDATE ON public.respaldo_depuracion FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: respaldo_depuracion trg_respaldo_depuracion_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_respaldo_depuracion_updated_at BEFORE UPDATE ON public.respaldo_depuracion FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: revisiones trg_revisiones_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_revisiones_history AFTER INSERT OR DELETE OR UPDATE ON public.revisiones FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: revisiones_permisos trg_revisiones_permisos_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_revisiones_permisos_history AFTER INSERT OR DELETE OR UPDATE ON public.revisiones_permisos FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: revisiones_permisos trg_revisiones_permisos_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_revisiones_permisos_sync AFTER INSERT OR DELETE OR UPDATE ON public.revisiones_permisos FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: revisiones_permisos trg_revisiones_permisos_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_revisiones_permisos_updated_at BEFORE UPDATE ON public.revisiones_permisos FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: revisiones trg_revisiones_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_revisiones_sync AFTER INSERT OR DELETE OR UPDATE ON public.revisiones FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: revisiones trg_revisiones_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_revisiones_updated_at BEFORE UPDATE ON public.revisiones FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: subdelegacion trg_subdelegacion_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_subdelegacion_history AFTER INSERT OR DELETE OR UPDATE ON public.subdelegacion FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: subdelegacion trg_subdelegacion_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_subdelegacion_sync AFTER INSERT OR DELETE OR UPDATE ON public.subdelegacion FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: subdelegacion trg_subdelegacion_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_subdelegacion_updated_at BEFORE UPDATE ON public.subdelegacion FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: subdelegaciones trg_subdelegaciones_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_subdelegaciones_history AFTER INSERT OR DELETE OR UPDATE ON public.subdelegaciones FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: subdelegaciones trg_subdelegaciones_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_subdelegaciones_sync AFTER INSERT OR DELETE OR UPDATE ON public.subdelegaciones FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: subdelegaciones trg_subdelegaciones_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_subdelegaciones_updated_at BEFORE UPDATE ON public.subdelegaciones FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: tipos_conceptos trg_tipos_conceptos_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_tipos_conceptos_history AFTER INSERT OR DELETE OR UPDATE ON public.tipos_conceptos FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: tipos_conceptos trg_tipos_conceptos_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_tipos_conceptos_sync AFTER INSERT OR DELETE OR UPDATE ON public.tipos_conceptos FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: tipos_conceptos trg_tipos_conceptos_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_tipos_conceptos_updated_at BEFORE UPDATE ON public.tipos_conceptos FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: tipos_personas trg_tipos_personas_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_tipos_personas_history AFTER INSERT OR DELETE OR UPDATE ON public.tipos_personas FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: tipos_personas trg_tipos_personas_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_tipos_personas_sync AFTER INSERT OR DELETE OR UPDATE ON public.tipos_personas FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: tipos_personas trg_tipos_personas_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_tipos_personas_updated_at BEFORE UPDATE ON public.tipos_personas FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: vinculaciones_obras_liquidaciones trg_vinculaciones_obras_liquidaciones_history; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_vinculaciones_obras_liquidaciones_history AFTER INSERT OR DELETE OR UPDATE ON public.vinculaciones_obras_liquidaciones FOR EACH ROW EXECUTE FUNCTION public.log_revision_history();


--
-- Name: vinculaciones_obras_liquidaciones trg_vinculaciones_obras_liquidaciones_sync; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_vinculaciones_obras_liquidaciones_sync AFTER INSERT OR DELETE OR UPDATE ON public.vinculaciones_obras_liquidaciones FOR EACH ROW EXECUTE FUNCTION public.docu_registrar_cambio();


--
-- Name: vinculaciones_obras_liquidaciones trg_vinculaciones_obras_liquidaciones_updated_at; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_vinculaciones_obras_liquidaciones_updated_at BEFORE UPDATE ON public.vinculaciones_obras_liquidaciones FOR EACH ROW EXECUTE FUNCTION public.docu_actualizar_updated_at();


--
-- Name: alertas alertas_id_analista_autor_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.alertas
    ADD CONSTRAINT alertas_id_analista_autor_fkey FOREIGN KEY (id_analista_autor) REFERENCES public.analistas(id) ON UPDATE CASCADE ON DELETE SET NULL;


--
-- Name: alertas alertas_id_analista_destino_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.alertas
    ADD CONSTRAINT alertas_id_analista_destino_fkey FOREIGN KEY (id_analista_destino) REFERENCES public.analistas(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: alertas alertas_id_registro_patronal_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.alertas
    ADD CONSTRAINT alertas_id_registro_patronal_fkey FOREIGN KEY (id_registro_patronal) REFERENCES public.registros_patronales(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: alertas alertas_id_revision_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.alertas
    ADD CONSTRAINT alertas_id_revision_fkey FOREIGN KEY (id_revision) REFERENCES public.revisiones(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: archivos_cedulas archivos_cedulas_created_by_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.archivos_cedulas
    ADD CONSTRAINT archivos_cedulas_created_by_fkey FOREIGN KEY (created_by) REFERENCES public.analistas(id) ON DELETE SET NULL;


--
-- Name: archivos_cedulas archivos_cedulas_id_registro_patronal_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.archivos_cedulas
    ADD CONSTRAINT archivos_cedulas_id_registro_patronal_fkey FOREIGN KEY (id_registro_patronal) REFERENCES public.registros_patronales(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: archivos_cedulas archivos_cedulas_id_revision_carga_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.archivos_cedulas
    ADD CONSTRAINT archivos_cedulas_id_revision_carga_fkey FOREIGN KEY (id_revision_carga) REFERENCES public.revisiones(id) ON UPDATE CASCADE ON DELETE SET NULL;


--
-- Name: archivos_cedulas archivos_cedulas_reemplazado_por_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.archivos_cedulas
    ADD CONSTRAINT archivos_cedulas_reemplazado_por_fkey FOREIGN KEY (reemplazado_por) REFERENCES public.archivos_cedulas(id) ON DELETE SET NULL;


--
-- Name: empleados_duplicados_descartados empleados_duplicados_descartados_id_cliente_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.empleados_duplicados_descartados
    ADD CONSTRAINT empleados_duplicados_descartados_id_cliente_fkey FOREIGN KEY (id_cliente) REFERENCES public.clientes(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: empleados_duplicados_descartados empleados_duplicados_descartados_id_empleado_a_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.empleados_duplicados_descartados
    ADD CONSTRAINT empleados_duplicados_descartados_id_empleado_a_fkey FOREIGN KEY (id_empleado_a) REFERENCES public.empleados(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: empleados_duplicados_descartados empleados_duplicados_descartados_id_empleado_b_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.empleados_duplicados_descartados
    ADD CONSTRAINT empleados_duplicados_descartados_id_empleado_b_fkey FOREIGN KEY (id_empleado_b) REFERENCES public.empleados(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: empleados_nss_equivalencias empleados_nss_equivalencias_id_cliente_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.empleados_nss_equivalencias
    ADD CONSTRAINT empleados_nss_equivalencias_id_cliente_fkey FOREIGN KEY (id_cliente) REFERENCES public.clientes(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: empleados_nss_equivalencias empleados_nss_equivalencias_id_empleado_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.empleados_nss_equivalencias
    ADD CONSTRAINT empleados_nss_equivalencias_id_empleado_fkey FOREIGN KEY (id_empleado) REFERENCES public.empleados(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: exportaciones_reportes exportaciones_reportes_id_revision_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.exportaciones_reportes
    ADD CONSTRAINT exportaciones_reportes_id_revision_fkey FOREIGN KEY (id_revision) REFERENCES public.revisiones(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: clasificaciones_clientes fk_clasificaciones_regimenes_personas_id_regimen_fiscal; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.clasificaciones_clientes
    ADD CONSTRAINT fk_clasificaciones_regimenes_personas_id_regimen_fiscal FOREIGN KEY (id_regimen_fiscal) REFERENCES public.regimenes_fiscales(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: clasificaciones_clientes fk_clasificaciones_regimenes_personas_id_tipo_persona; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.clasificaciones_clientes
    ADD CONSTRAINT fk_clasificaciones_regimenes_personas_id_tipo_persona FOREIGN KEY (id_tipo_persona) REFERENCES public.tipos_personas(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: clasificaciones_registros_patronales fk_clasificaciones_riesgos_id_clase; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.clasificaciones_registros_patronales
    ADD CONSTRAINT fk_clasificaciones_riesgos_id_clase FOREIGN KEY (id_clase) REFERENCES public.clases(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: clasificaciones_registros_patronales fk_clasificaciones_riesgos_id_fraccion; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.clasificaciones_registros_patronales
    ADD CONSTRAINT fk_clasificaciones_riesgos_id_fraccion FOREIGN KEY (id_fraccion) REFERENCES public.fracciones(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: clientes fk_clientes_id_clasificacion_cliente; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.clientes
    ADD CONSTRAINT fk_clientes_id_clasificacion_cliente FOREIGN KEY (id_clasificacion_cliente) REFERENCES public.clasificaciones_clientes(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: conceptos fk_conceptos_id_tipo_concepto; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.conceptos
    ADD CONSTRAINT fk_conceptos_id_tipo_concepto FOREIGN KEY (id_tipo_concepto) REFERENCES public.tipos_conceptos(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: contratos fk_contratos_id_cfdi; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.contratos
    ADD CONSTRAINT fk_contratos_id_cfdi FOREIGN KEY (id_cfdi) REFERENCES public.cfdis(id) ON UPDATE CASCADE ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED;


--
-- Name: detalles_liquidaciones fk_detalles_liquidaciones_id_liquidacion; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.detalles_liquidaciones
    ADD CONSTRAINT fk_detalles_liquidaciones_id_liquidacion FOREIGN KEY (id_liquidacion) REFERENCES public.liquidaciones(id) ON UPDATE CASCADE ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED;


--
-- Name: detalles_nominas fk_detalles_nominas_id_concepto; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.detalles_nominas
    ADD CONSTRAINT fk_detalles_nominas_id_concepto FOREIGN KEY (id_concepto) REFERENCES public.conceptos(id) ON UPDATE CASCADE ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED;


--
-- Name: detalles_nominas fk_detalles_nominas_id_nomina; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.detalles_nominas
    ADD CONSTRAINT fk_detalles_nominas_id_nomina FOREIGN KEY (id_nomina) REFERENCES public.nominas(id) ON UPDATE CASCADE ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED;


--
-- Name: empleados fk_empleados_id_cliente; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.empleados
    ADD CONSTRAINT fk_empleados_id_cliente FOREIGN KEY (id_cliente) REFERENCES public.clientes(id) ON UPDATE CASCADE ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED;


--
-- Name: liquidaciones fk_liquidaciones_id_empleado; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.liquidaciones
    ADD CONSTRAINT fk_liquidaciones_id_empleado FOREIGN KEY (id_empleado) REFERENCES public.empleados(id) ON UPDATE CASCADE ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED;


--
-- Name: liquidaciones fk_liquidaciones_registro_patronal; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.liquidaciones
    ADD CONSTRAINT fk_liquidaciones_registro_patronal FOREIGN KEY (id_registro_patronal) REFERENCES public.registros_patronales(id) ON UPDATE CASCADE ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED;


--
-- Name: lista_conceptos_cfdis fk_lista_conceptos_cfdis_id_cfdi; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.lista_conceptos_cfdis
    ADD CONSTRAINT fk_lista_conceptos_cfdis_id_cfdi FOREIGN KEY (id_cfdi) REFERENCES public.cfdis(id) ON UPDATE CASCADE ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED;


--
-- Name: lista_conceptos_cfdis fk_lista_conceptos_cfdis_id_concepto_cfdi; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.lista_conceptos_cfdis
    ADD CONSTRAINT fk_lista_conceptos_cfdis_id_concepto_cfdi FOREIGN KEY (id_concepto_cfdi) REFERENCES public.conceptos_cfdis(id) ON UPDATE CASCADE ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED;


--
-- Name: nominas fk_nominas_id_cfdi; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.nominas
    ADD CONSTRAINT fk_nominas_id_cfdi FOREIGN KEY (id_cfdi) REFERENCES public.cfdis(id) ON UPDATE CASCADE ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED;


--
-- Name: nominas fk_nominas_id_empleado; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.nominas
    ADD CONSTRAINT fk_nominas_id_empleado FOREIGN KEY (id_empleado) REFERENCES public.empleados(id) ON UPDATE CASCADE ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED;


--
-- Name: nominas fk_nominas_revision; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.nominas
    ADD CONSTRAINT fk_nominas_revision FOREIGN KEY (id_revision) REFERENCES public.revisiones(id) ON UPDATE CASCADE ON DELETE SET NULL;


--
-- Name: registros_obras fk_registros_obras_id_registro_patronal; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.registros_obras
    ADD CONSTRAINT fk_registros_obras_id_registro_patronal FOREIGN KEY (id_registro_patronal) REFERENCES public.registros_patronales(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: registros_obras fk_registros_obras_id_revision; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.registros_obras
    ADD CONSTRAINT fk_registros_obras_id_revision FOREIGN KEY (id_revision) REFERENCES public.revisiones(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: registros_patronales fk_registros_patronales_id_clasificacion_regimen_persona; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.registros_patronales
    ADD CONSTRAINT fk_registros_patronales_id_clasificacion_regimen_persona FOREIGN KEY (id_clasificacion_regimen_persona) REFERENCES public.clasificaciones_registros_patronales(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: registros_patronales fk_registros_patronales_id_cliente; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.registros_patronales
    ADD CONSTRAINT fk_registros_patronales_id_cliente FOREIGN KEY (id_cliente) REFERENCES public.clientes(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: registros_patronales fk_registros_patronales_id_delegacion; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.registros_patronales
    ADD CONSTRAINT fk_registros_patronales_id_delegacion FOREIGN KEY (id_rel_del_sub) REFERENCES public.rel_delegacion_subdelegacion(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: registros_patronales fk_registros_patronales_id_entidad_federativa; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.registros_patronales
    ADD CONSTRAINT fk_registros_patronales_id_entidad_federativa FOREIGN KEY (id_entidad_federativa) REFERENCES public.entidades_federativas(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: rel_delegacion_subdelegacion fk_rel_del_sub_id_delegacion; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.rel_delegacion_subdelegacion
    ADD CONSTRAINT fk_rel_del_sub_id_delegacion FOREIGN KEY (id_delegacion) REFERENCES public.delegaciones(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: rel_delegacion_subdelegacion fk_rel_del_sub_id_subdelegacion; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.rel_delegacion_subdelegacion
    ADD CONSTRAINT fk_rel_del_sub_id_subdelegacion FOREIGN KEY (id_subdelegacion) REFERENCES public.subdelegaciones(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: reportes_cambios fk_reportes_cambios_reporte; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.reportes_cambios
    ADD CONSTRAINT fk_reportes_cambios_reporte FOREIGN KEY (id_reporte_liquidacion) REFERENCES public.reportes_liquidaciones(id) ON UPDATE CASCADE ON DELETE SET NULL;


--
-- Name: reportes_detalles_liquidaciones fk_reportes_detalles_liquidaciones_id_liquidacion; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.reportes_detalles_liquidaciones
    ADD CONSTRAINT fk_reportes_detalles_liquidaciones_id_liquidacion FOREIGN KEY (id_reporte_liquidacion) REFERENCES public.reportes_liquidaciones(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: reportes_detalles_nominas fk_reportes_detalles_nominas_id_concepto; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.reportes_detalles_nominas
    ADD CONSTRAINT fk_reportes_detalles_nominas_id_concepto FOREIGN KEY (id_concepto) REFERENCES public.conceptos(id) ON UPDATE CASCADE ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED;


--
-- Name: reportes_detalles_nominas fk_reportes_detalles_nominas_id_reporte_nomina; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.reportes_detalles_nominas
    ADD CONSTRAINT fk_reportes_detalles_nominas_id_reporte_nomina FOREIGN KEY (id_reporte_nomina) REFERENCES public.reportes_nominas(id) ON UPDATE CASCADE ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED;


--
-- Name: reportes_liquidaciones fk_reportes_liquidaciones_id_empleado; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.reportes_liquidaciones
    ADD CONSTRAINT fk_reportes_liquidaciones_id_empleado FOREIGN KEY (id_empleado) REFERENCES public.empleados(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: reportes_liquidaciones fk_reportes_liquidaciones_id_liquidacion; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.reportes_liquidaciones
    ADD CONSTRAINT fk_reportes_liquidaciones_id_liquidacion FOREIGN KEY (id_liquidacion) REFERENCES public.liquidaciones(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: reportes_liquidaciones fk_reportes_liquidaciones_id_revision; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.reportes_liquidaciones
    ADD CONSTRAINT fk_reportes_liquidaciones_id_revision FOREIGN KEY (id_revision) REFERENCES public.revisiones(id) ON UPDATE CASCADE ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED;


--
-- Name: reportes_liquidaciones fk_reportes_liquidaciones_registro_patronal; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.reportes_liquidaciones
    ADD CONSTRAINT fk_reportes_liquidaciones_registro_patronal FOREIGN KEY (id_registro_patronal) REFERENCES public.registros_patronales(id) ON UPDATE CASCADE ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED;


--
-- Name: reportes_liquidaciones fk_reportes_liquidaciones_revision; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.reportes_liquidaciones
    ADD CONSTRAINT fk_reportes_liquidaciones_revision FOREIGN KEY (id_revision) REFERENCES public.revisiones(id) ON UPDATE CASCADE ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED;


--
-- Name: reportes_nominas fk_reportes_nominas_id_empleado; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.reportes_nominas
    ADD CONSTRAINT fk_reportes_nominas_id_empleado FOREIGN KEY (id_empleado) REFERENCES public.empleados(id) ON UPDATE CASCADE ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED;


--
-- Name: reportes_nominas fk_reportes_nominas_id_nomina; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.reportes_nominas
    ADD CONSTRAINT fk_reportes_nominas_id_nomina FOREIGN KEY (id_nomina) REFERENCES public.nominas(id) ON UPDATE CASCADE ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED;


--
-- Name: reportes_nominas fk_reportes_nominas_id_revision; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.reportes_nominas
    ADD CONSTRAINT fk_reportes_nominas_id_revision FOREIGN KEY (id_revision) REFERENCES public.revisiones(id) ON UPDATE CASCADE ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED;


--
-- Name: revisiones fk_revisiones_id_concepto_diferencia; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.revisiones
    ADD CONSTRAINT fk_revisiones_id_concepto_diferencia FOREIGN KEY (id_concepto_diferencia) REFERENCES public.conceptos(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: revisiones fk_revisiones_id_estatus; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.revisiones
    ADD CONSTRAINT fk_revisiones_id_estatus FOREIGN KEY (id_estatus) REFERENCES public.estatus(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: revisiones fk_revisiones_id_estatus_imss; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.revisiones
    ADD CONSTRAINT fk_revisiones_id_estatus_imss FOREIGN KEY (id_estatus_imss) REFERENCES public.estatus(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: revisiones fk_revisiones_registro_patronal; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.revisiones
    ADD CONSTRAINT fk_revisiones_registro_patronal FOREIGN KEY (id_registro_patronal) REFERENCES public.registros_patronales(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: reportes_vinculaciones_obras_liquidaciones fk_rvol_id_registro_obra; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.reportes_vinculaciones_obras_liquidaciones
    ADD CONSTRAINT fk_rvol_id_registro_obra FOREIGN KEY (id_registro_obra) REFERENCES public.registros_obras(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: reportes_vinculaciones_obras_liquidaciones fk_rvol_id_reporte_liquidacion; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.reportes_vinculaciones_obras_liquidaciones
    ADD CONSTRAINT fk_rvol_id_reporte_liquidacion FOREIGN KEY (id_reporte_liquidacion) REFERENCES public.reportes_liquidaciones(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: vinculaciones_obras_liquidaciones fk_vinculaciones_obras_liquidaciones_id_liquidacion; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.vinculaciones_obras_liquidaciones
    ADD CONSTRAINT fk_vinculaciones_obras_liquidaciones_id_liquidacion FOREIGN KEY (id_liquidacion) REFERENCES public.liquidaciones(id) ON UPDATE CASCADE ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED;


--
-- Name: vinculaciones_obras_liquidaciones fk_vinculaciones_obras_liquidaciones_id_registro_obra; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.vinculaciones_obras_liquidaciones
    ADD CONSTRAINT fk_vinculaciones_obras_liquidaciones_id_registro_obra FOREIGN KEY (id_registro_obra) REFERENCES public.registros_obras(id) ON UPDATE CASCADE ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED;


--
-- Name: liquidaciones liquidaciones_id_archivo_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.liquidaciones
    ADD CONSTRAINT liquidaciones_id_archivo_fkey FOREIGN KEY (id_archivo) REFERENCES public.archivos_cedulas(id) ON UPDATE CASCADE ON DELETE SET NULL;


--
-- Name: nominas nominas_id_registro_patronal_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.nominas
    ADD CONSTRAINT nominas_id_registro_patronal_fkey FOREIGN KEY (id_registro_patronal) REFERENCES public.registros_patronales(id) ON UPDATE CASCADE ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED;


--
-- Name: registros_obras registros_obras_created_by_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.registros_obras
    ADD CONSTRAINT registros_obras_created_by_fkey FOREIGN KEY (created_by) REFERENCES public.analistas(id) ON DELETE SET NULL;


--
-- Name: registros_obras registros_obras_updated_by_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.registros_obras
    ADD CONSTRAINT registros_obras_updated_by_fkey FOREIGN KEY (updated_by) REFERENCES public.analistas(id) ON DELETE SET NULL;


--
-- Name: reportes_cambios reportes_cambios_id_analista_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.reportes_cambios
    ADD CONSTRAINT reportes_cambios_id_analista_fkey FOREIGN KEY (id_analista) REFERENCES public.analistas(id) ON DELETE SET NULL;


--
-- Name: reportes_cambios reportes_cambios_id_revision_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.reportes_cambios
    ADD CONSTRAINT reportes_cambios_id_revision_fkey FOREIGN KEY (id_revision) REFERENCES public.revisiones(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: reportes_detalles_liquidaciones reportes_detalles_liquidaciones_id_registro_obra_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.reportes_detalles_liquidaciones
    ADD CONSTRAINT reportes_detalles_liquidaciones_id_registro_obra_fkey FOREIGN KEY (id_registro_obra) REFERENCES public.registros_obras(id) ON UPDATE CASCADE ON DELETE SET NULL;


--
-- Name: reportes_nominas reportes_nominas_id_registro_patronal_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.reportes_nominas
    ADD CONSTRAINT reportes_nominas_id_registro_patronal_fkey FOREIGN KEY (id_registro_patronal) REFERENCES public.registros_patronales(id) ON UPDATE CASCADE ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED;


--
-- Name: revisiones revisiones_created_by_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.revisiones
    ADD CONSTRAINT revisiones_created_by_fkey FOREIGN KEY (created_by) REFERENCES public.analistas(id) ON DELETE SET NULL;


--
-- Name: revisiones revisiones_id_analista_responsable_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.revisiones
    ADD CONSTRAINT revisiones_id_analista_responsable_fkey FOREIGN KEY (id_analista_responsable) REFERENCES public.analistas(id) ON DELETE SET NULL;


--
-- Name: revisiones_permisos revisiones_permisos_id_analista_dueno_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.revisiones_permisos
    ADD CONSTRAINT revisiones_permisos_id_analista_dueno_fkey FOREIGN KEY (id_analista_dueno) REFERENCES public.analistas(id) ON UPDATE CASCADE;


--
-- Name: revisiones_permisos revisiones_permisos_id_analista_solicitante_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.revisiones_permisos
    ADD CONSTRAINT revisiones_permisos_id_analista_solicitante_fkey FOREIGN KEY (id_analista_solicitante) REFERENCES public.analistas(id) ON UPDATE CASCADE;


--
-- Name: revisiones_permisos revisiones_permisos_id_revision_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.revisiones_permisos
    ADD CONSTRAINT revisiones_permisos_id_revision_fkey FOREIGN KEY (id_revision) REFERENCES public.revisiones(id) ON UPDATE CASCADE ON DELETE CASCADE;


--
-- Name: sync_dispositivos sync_dispositivos_id_analista_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sync_dispositivos
    ADD CONSTRAINT sync_dispositivos_id_analista_fkey FOREIGN KEY (id_analista) REFERENCES public.analistas(id) ON UPDATE CASCADE ON DELETE SET NULL;


--
--


INSERT INTO public.migraciones_aplicadas VALUES ('fase3_reportes_historicos_editados', '2026-11-12 16:59:35.972232+00') ON CONFLICT DO NOTHING;
INSERT INTO public.migraciones_aplicadas VALUES ('f0_reportes_nominas_marcas', '2026-11-13 03:02:19.314298+00') ON CONFLICT DO NOTHING;
INSERT INTO public.migraciones_aplicadas VALUES ('servidor_v2_preparacion', '2026-12-07 21:25:05.449475+00') ON CONFLICT DO NOTHING;
INSERT INTO public.migraciones_aplicadas VALUES ('servidor_v2_funciones_sync', '2026-12-08 07:51:47.942215+00') ON CONFLICT DO NOTHING;
