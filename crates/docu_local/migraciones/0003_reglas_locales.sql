-- Reglas que en PostgreSQL hacían los disparadores BEFORE (sección 7.4). Mismo texto que
-- `clean_and_uppercase_entity_fields` y `normalizar_rp_obra` de src/db/schema.rs; usa las funciones propias de
-- `funciones.rs` (upper con Unicode, regexp_replace con banderas de PG).
--
-- SQLite no deja cambiar NEW en un BEFORE: estos disparadores son AFTER y corrigen la fila con un UPDATE.
-- - Se crean ANTES que los de captura (`sync_*`): SQLite ejecuta primero el disparador creado al último, así que
--   la cola de salida recibe el INSERT y después el UPDATE de la corrección (probado en `esquema::tests`).
-- - No actúan al aplicar una bajada: lo que viene del servidor ya está normalizado.
-- - `recursive_triggers` está apagado: el UPDATE interno no vuelve a disparar la misma regla.

DROP TRIGGER IF EXISTS regla_mayusculas_empleados_ins;
CREATE TRIGGER regla_mayusculas_empleados_ins AFTER INSERT ON empleados WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1'
BEGIN
    UPDATE empleados SET
        nss = upper(regexp_replace(nss, '[^A-Za-z0-9]', '', 'g')),
        rfc = upper(regexp_replace(rfc, '[^A-Za-z0-9&Ññ]', '', 'g')),
        curp = upper(regexp_replace(curp, '[^A-Za-z0-9]', '', 'g')),
        nombre = upper(nombre),
        pensionado = upper(pensionado),
        clave_ubicacion = upper(clave_ubicacion)
    WHERE id = NEW.id AND (
        nss IS NOT upper(regexp_replace(nss, '[^A-Za-z0-9]', '', 'g'))
        OR rfc IS NOT upper(regexp_replace(rfc, '[^A-Za-z0-9&Ññ]', '', 'g'))
        OR curp IS NOT upper(regexp_replace(curp, '[^A-Za-z0-9]', '', 'g'))
        OR nombre IS NOT upper(nombre)
        OR pensionado IS NOT upper(pensionado)
        OR clave_ubicacion IS NOT upper(clave_ubicacion)
    );
END;
DROP TRIGGER IF EXISTS regla_mayusculas_empleados_upd;
CREATE TRIGGER regla_mayusculas_empleados_upd AFTER UPDATE OF nss, rfc, curp, nombre, pensionado, clave_ubicacion ON empleados WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1'
BEGIN
    UPDATE empleados SET
        nss = upper(regexp_replace(nss, '[^A-Za-z0-9]', '', 'g')),
        rfc = upper(regexp_replace(rfc, '[^A-Za-z0-9&Ññ]', '', 'g')),
        curp = upper(regexp_replace(curp, '[^A-Za-z0-9]', '', 'g')),
        nombre = upper(nombre),
        pensionado = upper(pensionado),
        clave_ubicacion = upper(clave_ubicacion)
    WHERE id = NEW.id AND (
        nss IS NOT upper(regexp_replace(nss, '[^A-Za-z0-9]', '', 'g'))
        OR rfc IS NOT upper(regexp_replace(rfc, '[^A-Za-z0-9&Ññ]', '', 'g'))
        OR curp IS NOT upper(regexp_replace(curp, '[^A-Za-z0-9]', '', 'g'))
        OR nombre IS NOT upper(nombre)
        OR pensionado IS NOT upper(pensionado)
        OR clave_ubicacion IS NOT upper(clave_ubicacion)
    );
END;

DROP TRIGGER IF EXISTS regla_mayusculas_clientes_ins;
CREATE TRIGGER regla_mayusculas_clientes_ins AFTER INSERT ON clientes WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1'
BEGIN
    UPDATE clientes SET
        rfc = upper(regexp_replace(rfc, '[^A-Za-z0-9&Ññ]', '', 'g')),
        curp = upper(regexp_replace(curp, '[^A-Za-z0-9]', '', 'g')),
        nombre = upper(nombre),
        razon_social = upper(razon_social),
        representante_legal = upper(btrim(representante_legal))
    WHERE id = NEW.id AND (
        rfc IS NOT upper(regexp_replace(rfc, '[^A-Za-z0-9&Ññ]', '', 'g'))
        OR curp IS NOT upper(regexp_replace(curp, '[^A-Za-z0-9]', '', 'g'))
        OR nombre IS NOT upper(nombre)
        OR razon_social IS NOT upper(razon_social)
        OR representante_legal IS NOT upper(btrim(representante_legal))
    );
END;
DROP TRIGGER IF EXISTS regla_mayusculas_clientes_upd;
CREATE TRIGGER regla_mayusculas_clientes_upd AFTER UPDATE OF rfc, curp, nombre, razon_social, representante_legal ON clientes WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1'
BEGIN
    UPDATE clientes SET
        rfc = upper(regexp_replace(rfc, '[^A-Za-z0-9&Ññ]', '', 'g')),
        curp = upper(regexp_replace(curp, '[^A-Za-z0-9]', '', 'g')),
        nombre = upper(nombre),
        razon_social = upper(razon_social),
        representante_legal = upper(btrim(representante_legal))
    WHERE id = NEW.id AND (
        rfc IS NOT upper(regexp_replace(rfc, '[^A-Za-z0-9&Ññ]', '', 'g'))
        OR curp IS NOT upper(regexp_replace(curp, '[^A-Za-z0-9]', '', 'g'))
        OR nombre IS NOT upper(nombre)
        OR razon_social IS NOT upper(razon_social)
        OR representante_legal IS NOT upper(btrim(representante_legal))
    );
END;

DROP TRIGGER IF EXISTS regla_mayusculas_registros_patronales_ins;
CREATE TRIGGER regla_mayusculas_registros_patronales_ins AFTER INSERT ON registros_patronales WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1'
BEGIN
    UPDATE registros_patronales SET
        registro = upper(regexp_replace(registro, '[^A-Za-z0-9]', '', 'g')),
        actividad = upper(actividad),
        domicilio = upper(domicilio)
    WHERE id = NEW.id AND (
        registro IS NOT upper(regexp_replace(registro, '[^A-Za-z0-9]', '', 'g'))
        OR actividad IS NOT upper(actividad)
        OR domicilio IS NOT upper(domicilio)
    );
END;
DROP TRIGGER IF EXISTS regla_mayusculas_registros_patronales_upd;
CREATE TRIGGER regla_mayusculas_registros_patronales_upd AFTER UPDATE OF registro, actividad, domicilio ON registros_patronales WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1'
BEGIN
    UPDATE registros_patronales SET
        registro = upper(regexp_replace(registro, '[^A-Za-z0-9]', '', 'g')),
        actividad = upper(actividad),
        domicilio = upper(domicilio)
    WHERE id = NEW.id AND (
        registro IS NOT upper(regexp_replace(registro, '[^A-Za-z0-9]', '', 'g'))
        OR actividad IS NOT upper(actividad)
        OR domicilio IS NOT upper(domicilio)
    );
END;

DROP TRIGGER IF EXISTS regla_mayusculas_registros_obras_ins;
CREATE TRIGGER regla_mayusculas_registros_obras_ins AFTER INSERT ON registros_obras WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1'
BEGIN
    UPDATE registros_obras SET
        numero = upper(numero),
        tipo_obra = upper(tipo_obra)
    WHERE id = NEW.id AND (
        numero IS NOT upper(numero)
        OR tipo_obra IS NOT upper(tipo_obra)
    );
END;
DROP TRIGGER IF EXISTS regla_mayusculas_registros_obras_upd;
CREATE TRIGGER regla_mayusculas_registros_obras_upd AFTER UPDATE OF numero, tipo_obra ON registros_obras WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1'
BEGIN
    UPDATE registros_obras SET
        numero = upper(numero),
        tipo_obra = upper(tipo_obra)
    WHERE id = NEW.id AND (
        numero IS NOT upper(numero)
        OR tipo_obra IS NOT upper(tipo_obra)
    );
END;

DROP TRIGGER IF EXISTS regla_mayusculas_revisiones_ins;
CREATE TRIGGER regla_mayusculas_revisiones_ins AFTER INSERT ON revisiones WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1'
BEGIN
    UPDATE revisiones SET
        nombre = upper(nombre),
        folio = upper(folio)
    WHERE id = NEW.id AND (
        nombre IS NOT upper(nombre)
        OR folio IS NOT upper(folio)
    );
END;
DROP TRIGGER IF EXISTS regla_mayusculas_revisiones_upd;
CREATE TRIGGER regla_mayusculas_revisiones_upd AFTER UPDATE OF nombre, folio ON revisiones WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1'
BEGIN
    UPDATE revisiones SET
        nombre = upper(nombre),
        folio = upper(folio)
    WHERE id = NEW.id AND (
        nombre IS NOT upper(nombre)
        OR folio IS NOT upper(folio)
    );
END;

-- La obra lleva siempre el registro patronal de su revisión (normalizar_rp_obra).
DROP TRIGGER IF EXISTS regla_rp_obra_ins;
CREATE TRIGGER regla_rp_obra_ins AFTER INSERT ON registros_obras
WHEN NEW.id_revision IS NOT NULL AND (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1'
BEGIN
    UPDATE registros_obras
       SET id_registro_patronal = (SELECT r.id_registro_patronal FROM revisiones r WHERE r.id = NEW.id_revision)
     WHERE id = NEW.id
       AND EXISTS (SELECT 1 FROM revisiones r WHERE r.id = NEW.id_revision
                    AND r.id_registro_patronal IS NOT NULL AND r.id_registro_patronal IS NOT NEW.id_registro_patronal);
END;
DROP TRIGGER IF EXISTS regla_rp_obra_upd;
CREATE TRIGGER regla_rp_obra_upd AFTER UPDATE OF id_revision, id_registro_patronal ON registros_obras
WHEN NEW.id_revision IS NOT NULL AND (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1'
BEGIN
    UPDATE registros_obras
       SET id_registro_patronal = (SELECT r.id_registro_patronal FROM revisiones r WHERE r.id = NEW.id_revision)
     WHERE id = NEW.id
       AND EXISTS (SELECT 1 FROM revisiones r WHERE r.id = NEW.id_revision
                    AND r.id_registro_patronal IS NOT NULL AND r.id_registro_patronal IS NOT NEW.id_registro_patronal);
END;

-- Validación de días de obra por tramo (`check_reportes_detalles_liquidaciones_tope_dias` de PG): marca
-- `tiene_inconsistencia` y escribe `observacion_validacion`. El SQL junta los datos y la regla está en Rust
-- (`validar_tope_obra`, ver `funciones::observacion_tope_obra`). Como el BEFORE original, los movimientos del mes
-- no incluyen la fila nueva al insertar y sí su versión anterior al actualizar; se recalcula con cualquier cambio
-- de la fila salvo de las dos columnas que escribe y de `inserted_at`/`updated_at` (si no, el UPDATE del
-- disparador de inserción, o el de `updated_at` de la sincronización, dispararía el de actualización:
-- `recursive_triggers` solo impide que un disparador se dispare a sí mismo).
DROP TRIGGER IF EXISTS regla_tope_obra_ins;
CREATE TRIGGER regla_tope_obra_ins AFTER INSERT ON reportes_detalles_liquidaciones
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1'
BEGIN
    UPDATE reportes_detalles_liquidaciones AS t
       SET tiene_inconsistencia = (v.obs IS NOT NULL), observacion_validacion = v.obs
      FROM (
        SELECT validar_tope_obra(
            NEW.dias_registro_obra, NEW.dias, NEW.id_registro_obra IS NOT NULL, ro.fecha_inicio, ro.fecha_fin,
            upper(trim(rl.mes_periodo)), rl.anio_periodo, rl.id_empleado IS NOT NULL,
            CASE WHEN NEW.id_registro_obra IS NOT NULL AND NEW.dias_registro_obra > 0 THEN (
                SELECT json_group_array(json_array(CASE WHEN lower(trim(m.clave)) LIKE '%baja%' THEN 1 ELSE 0 END, m.fecha))
                FROM (
                  SELECT rdl2.clave, rdl2.fecha
                    FROM reportes_detalles_liquidaciones rdl2
                    JOIN reportes_liquidaciones rl2 ON rl2.id = rdl2.id_reporte_liquidacion
                   WHERE rdl2.id <> NEW.id AND rl2.id_empleado = rl.id_empleado
                     AND upper(trim(rl2.mes_periodo)) = upper(trim(rl.mes_periodo)) AND rl2.anio_periodo = rl.anio_periodo
                     AND rdl2.fecha IS NOT NULL AND (lower(trim(rdl2.clave)) LIKE '%baja%' OR lower(trim(rdl2.clave)) LIKE '%alta%' OR lower(trim(rdl2.clave)) LIKE '%reing%')
                ) m) END,
            CASE WHEN NEW.id_registro_obra IS NOT NULL AND NEW.dias_registro_obra > 0 THEN (
                SELECT COALESCE(SUM(o.dias_registro_obra), 0)
                  FROM reportes_detalles_liquidaciones o
                 WHERE o.id_reporte_liquidacion = NEW.id_reporte_liquidacion AND o.id <> NEW.id
                   AND o.id_registro_obra IS NOT NULL
                   AND COALESCE(upper(trim(o.clave)), '') = COALESCE(upper(trim(NEW.clave)), '')
                   AND o.fecha IS NEW.fecha) END,
            CASE WHEN NEW.id_registro_obra IS NOT NULL AND NEW.dias_registro_obra > 0 THEN (
                SELECT json_group_array(ro2.numero)
                  FROM reportes_detalles_liquidaciones o
                  JOIN registros_obras ro2 ON ro2.id = o.id_registro_obra
                 WHERE o.id_reporte_liquidacion = NEW.id_reporte_liquidacion AND o.id <> NEW.id
                   AND o.id_registro_obra = NEW.id_registro_obra AND o.dias_registro_obra > 0
                   AND COALESCE(upper(trim(o.clave)), '') = COALESCE(upper(trim(NEW.clave)), '')
                   AND o.fecha IS NEW.fecha) END
        ) AS obs
        FROM (SELECT 1) AS uno
        LEFT JOIN registros_obras ro ON ro.id = NEW.id_registro_obra
        LEFT JOIN reportes_liquidaciones rl ON rl.id = NEW.id_reporte_liquidacion
      ) AS v
     WHERE t.id = NEW.id
       AND (t.observacion_validacion IS NOT v.obs OR t.tiene_inconsistencia IS NOT (v.obs IS NOT NULL));
END;
DROP TRIGGER IF EXISTS regla_tope_obra_upd;
CREATE TRIGGER regla_tope_obra_upd AFTER UPDATE OF
    id, id_reporte_liquidacion, clave, fecha, dias, sdi, lic, inc, aus, cf, exc_pat, exc_obr, pd_pat, pd_obr,
    gmp_pat, gmp_obr, rt, iv_pat, iv_obr, gps, patronal, obrera, subtotal, created_at, id_registro_obra,
    dias_registro_obra
    ON reportes_detalles_liquidaciones
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1'
BEGIN
    UPDATE reportes_detalles_liquidaciones AS t
       SET tiene_inconsistencia = (v.obs IS NOT NULL), observacion_validacion = v.obs
      FROM (
        SELECT validar_tope_obra(
            NEW.dias_registro_obra, NEW.dias, NEW.id_registro_obra IS NOT NULL, ro.fecha_inicio, ro.fecha_fin,
            upper(trim(rl.mes_periodo)), rl.anio_periodo, rl.id_empleado IS NOT NULL,
            CASE WHEN NEW.id_registro_obra IS NOT NULL AND NEW.dias_registro_obra > 0 THEN (
                SELECT json_group_array(json_array(CASE WHEN lower(trim(m.clave)) LIKE '%baja%' THEN 1 ELSE 0 END, m.fecha))
                FROM (
                  SELECT rdl2.clave, rdl2.fecha
                    FROM reportes_detalles_liquidaciones rdl2
                    JOIN reportes_liquidaciones rl2 ON rl2.id = rdl2.id_reporte_liquidacion
                   WHERE rdl2.id <> NEW.id AND rl2.id_empleado = rl.id_empleado
                     AND upper(trim(rl2.mes_periodo)) = upper(trim(rl.mes_periodo)) AND rl2.anio_periodo = rl.anio_periodo
                     AND rdl2.fecha IS NOT NULL AND (lower(trim(rdl2.clave)) LIKE '%baja%' OR lower(trim(rdl2.clave)) LIKE '%alta%' OR lower(trim(rdl2.clave)) LIKE '%reing%')
                  UNION ALL
                  SELECT OLD.clave, OLD.fecha
                    FROM reportes_liquidaciones rl2
                   WHERE rl2.id = OLD.id_reporte_liquidacion AND rl2.id_empleado = rl.id_empleado
                     AND upper(trim(rl2.mes_periodo)) = upper(trim(rl.mes_periodo)) AND rl2.anio_periodo = rl.anio_periodo
                     AND OLD.fecha IS NOT NULL AND (lower(trim(OLD.clave)) LIKE '%baja%' OR lower(trim(OLD.clave)) LIKE '%alta%' OR lower(trim(OLD.clave)) LIKE '%reing%')
                ) m) END,
            CASE WHEN NEW.id_registro_obra IS NOT NULL AND NEW.dias_registro_obra > 0 THEN (
                SELECT COALESCE(SUM(o.dias_registro_obra), 0)
                  FROM reportes_detalles_liquidaciones o
                 WHERE o.id_reporte_liquidacion = NEW.id_reporte_liquidacion AND o.id <> NEW.id
                   AND o.id_registro_obra IS NOT NULL
                   AND COALESCE(upper(trim(o.clave)), '') = COALESCE(upper(trim(NEW.clave)), '')
                   AND o.fecha IS NEW.fecha) END,
            CASE WHEN NEW.id_registro_obra IS NOT NULL AND NEW.dias_registro_obra > 0 THEN (
                SELECT json_group_array(ro2.numero)
                  FROM reportes_detalles_liquidaciones o
                  JOIN registros_obras ro2 ON ro2.id = o.id_registro_obra
                 WHERE o.id_reporte_liquidacion = NEW.id_reporte_liquidacion AND o.id <> NEW.id
                   AND o.id_registro_obra = NEW.id_registro_obra AND o.dias_registro_obra > 0
                   AND COALESCE(upper(trim(o.clave)), '') = COALESCE(upper(trim(NEW.clave)), '')
                   AND o.fecha IS NEW.fecha) END
        ) AS obs
        FROM (SELECT 1) AS uno
        LEFT JOIN registros_obras ro ON ro.id = NEW.id_registro_obra
        LEFT JOIN reportes_liquidaciones rl ON rl.id = NEW.id_reporte_liquidacion
      ) AS v
     WHERE t.id = NEW.id
       AND (t.observacion_validacion IS NOT v.obs OR t.tiene_inconsistencia IS NOT (v.obs IS NOT NULL));
END;
