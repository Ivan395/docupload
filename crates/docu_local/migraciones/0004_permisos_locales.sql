-- Permisos de edición por revisión (9.1, 9.3), con la misma regla que `sync_puede_editar` del servidor.
--
-- El analista en sesión se guarda en `sync_estado.analista_actual` (UUID en hex; lo escribe la app al elegirlo).
-- Una revisión está bloqueada si tiene dueño, el dueño es otro y no hay permiso APROBADO vigente (PERMANENTE, o
-- TEMPORAL dentro de su vigencia) para el analista en sesión. Una TRANSFERENCIA_PERMANENTE no da edición: el
-- beneficiario ya es el dueño, y si después transfiere la revisión su fila vieja no debe seguir valiendo. Escribir en ella (o en sus tablas hijas) aborta con `SOLO_LECTURA: ...`.
-- Las bajadas del servidor no se bloquean (`aplicando_bajada`), ni tampoco si no hay analista en sesión.
-- Los disparadores de UPDATE listan las columnas (sin `updated_at` ni `inserted_at`): el `UPDATE ... SET updated_at`
-- anidado de la captura de sincronización no debe volver a evaluar el permiso (p. ej. tras transferir la revisión,
-- el dueño ya es otro y la sesión aún es el dueño anterior).
-- Idempotente (se reaplica al subir `VERSION_ESQUEMA`); si cambian las columnas de estas tablas, actualizar las listas.

DROP VIEW IF EXISTS revisiones_bloqueadas;
CREATE VIEW revisiones_bloqueadas AS
SELECT r.id
  FROM revisiones r,
       (SELECT unhex(valor) AS a FROM sync_estado WHERE clave = 'analista_actual' AND valor IS NOT NULL AND valor <> '') yo
 WHERE r.id_analista_responsable IS NOT NULL
   AND r.id_analista_responsable <> yo.a
   AND NOT EXISTS (
       SELECT 1 FROM revisiones_permisos p
        WHERE p.id_revision = r.id
          AND p.id_analista_solicitante = yo.a
          AND p.estado = 'APROBADO'
          AND p.aprobado_at IS NOT NULL
          AND p.revocado_at IS NULL
          AND (
              p.tipo = 'PERMANENTE'
              OR (
                  p.tipo = 'TEMPORAL'
                  AND COALESCE(julianday(p.inicia_at), 0) <= julianday('now')
                  AND julianday(p.expira_at) > julianday('now')
              )
          ));

-- registros_obras

DROP TRIGGER IF EXISTS permiso_registros_obras_ins;
CREATE TRIGGER permiso_registros_obras_ins BEFORE INSERT ON registros_obras
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = NEW.id_revision))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

DROP TRIGGER IF EXISTS permiso_registros_obras_upd;
CREATE TRIGGER permiso_registros_obras_upd BEFORE UPDATE OF id, id_revision, id_registro_patronal, numero, clase, tipo_obra, fecha_inicio, fecha_fin, ubicacion, superficie_construido, monto, delegacion, subdelegacion, created_at, creado_usuario, activa, desactivada_at, created_by, updated_by, fecha_registro_siroc ON registros_obras
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = OLD.id_revision) OR EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = NEW.id_revision))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

DROP TRIGGER IF EXISTS permiso_registros_obras_del;
CREATE TRIGGER permiso_registros_obras_del BEFORE DELETE ON registros_obras
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = OLD.id_revision))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

-- revisiones_fases

DROP TRIGGER IF EXISTS permiso_revisiones_fases_ins;
CREATE TRIGGER permiso_revisiones_fases_ins BEFORE INSERT ON revisiones_fases
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = NEW.id_revision))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

DROP TRIGGER IF EXISTS permiso_revisiones_fases_upd;
CREATE TRIGGER permiso_revisiones_fases_upd BEFORE UPDATE OF id, id_revision, tipo, id_estatus, id_estatus_anterior, movimiento, cambiado_at, id_analista ON revisiones_fases
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = OLD.id_revision) OR EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = NEW.id_revision))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

DROP TRIGGER IF EXISTS permiso_revisiones_fases_del;
CREATE TRIGGER permiso_revisiones_fases_del BEFORE DELETE ON revisiones_fases
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = OLD.id_revision))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

-- exportaciones_reportes

DROP TRIGGER IF EXISTS permiso_exportaciones_reportes_ins;
CREATE TRIGGER permiso_exportaciones_reportes_ins BEFORE INSERT ON exportaciones_reportes
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = NEW.id_revision))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

DROP TRIGGER IF EXISTS permiso_exportaciones_reportes_upd;
CREATE TRIGGER permiso_exportaciones_reportes_upd BEFORE UPDATE OF id, id_revision, tipo, version, sha256, rustfs_key, resumen, created_at ON exportaciones_reportes
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = OLD.id_revision) OR EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = NEW.id_revision))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

DROP TRIGGER IF EXISTS permiso_exportaciones_reportes_del;
CREATE TRIGGER permiso_exportaciones_reportes_del BEFORE DELETE ON exportaciones_reportes
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = OLD.id_revision))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

-- reportes_cambios

DROP TRIGGER IF EXISTS permiso_reportes_cambios_ins;
CREATE TRIGGER permiso_reportes_cambios_ins BEFORE INSERT ON reportes_cambios
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = NEW.id_revision))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

DROP TRIGGER IF EXISTS permiso_reportes_cambios_upd;
CREATE TRIGGER permiso_reportes_cambios_upd BEFORE UPDATE OF id, id_revision, id_reporte_liquidacion, lote_id, accion, antes, despues, usuario, created_at, deshecho_por, id_registro_obra, id_analista ON reportes_cambios
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = OLD.id_revision) OR EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = NEW.id_revision))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

DROP TRIGGER IF EXISTS permiso_reportes_cambios_del;
CREATE TRIGGER permiso_reportes_cambios_del BEFORE DELETE ON reportes_cambios
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = OLD.id_revision))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

-- reportes_liquidaciones

DROP TRIGGER IF EXISTS permiso_reportes_liquidaciones_ins;
CREATE TRIGGER permiso_reportes_liquidaciones_ins BEFORE INSERT ON reportes_liquidaciones
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = NEW.id_revision))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

DROP TRIGGER IF EXISTS permiso_reportes_liquidaciones_upd;
CREATE TRIGGER permiso_reportes_liquidaciones_upd BEFORE UPDATE OF id, id_liquidacion, id_empleado, mes_periodo, anio_periodo, nombre_archivo, created_at, id_registro_patronal, id_revision, mes_periodo_int, estado, editado_usuario, cedula_actualizada, version ON reportes_liquidaciones
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = OLD.id_revision) OR EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = NEW.id_revision))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

DROP TRIGGER IF EXISTS permiso_reportes_liquidaciones_del;
CREATE TRIGGER permiso_reportes_liquidaciones_del BEFORE DELETE ON reportes_liquidaciones
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = OLD.id_revision))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

-- reportes_nominas

DROP TRIGGER IF EXISTS permiso_reportes_nominas_ins;
CREATE TRIGGER permiso_reportes_nominas_ins BEFORE INSERT ON reportes_nominas
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = NEW.id_revision))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

DROP TRIGGER IF EXISTS permiso_reportes_nominas_upd;
CREATE TRIGGER permiso_reportes_nominas_upd BEFORE UPDATE OF id, id_nomina, id_revision, id_empleado, version_nomina, tipo_nomina, fecha_pago, fecha_inicial_pago, fecha_final_pago, num_dias_pagados, total_sueldos, total_gravado, total_exento, total_otras_deducciones, total_impuestos_retenidos, salario_base_cotizacion_aportacion, salario_diario_integrado, salario_diario_calculado, salario_base_cotizacion_aportacion_calculado, salario_diario_integrado_calculado, timbre_version, timbre_numero_cert_sat, timbre_rfc_proveedor_cert, timbre_uuid, timbre_fecha, nombre_archivo, created_at, id_registro_patronal, estado, editado_usuario, sintetica ON reportes_nominas
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = OLD.id_revision) OR EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = NEW.id_revision))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

DROP TRIGGER IF EXISTS permiso_reportes_nominas_del;
CREATE TRIGGER permiso_reportes_nominas_del BEFORE DELETE ON reportes_nominas
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = OLD.id_revision))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

-- reportes_detalles_liquidaciones

DROP TRIGGER IF EXISTS permiso_reportes_detalles_liquidaciones_ins;
CREATE TRIGGER permiso_reportes_detalles_liquidaciones_ins BEFORE INSERT ON reportes_detalles_liquidaciones
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = (SELECT id_revision FROM reportes_liquidaciones WHERE id = NEW.id_reporte_liquidacion)))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

DROP TRIGGER IF EXISTS permiso_reportes_detalles_liquidaciones_upd;
CREATE TRIGGER permiso_reportes_detalles_liquidaciones_upd BEFORE UPDATE OF id, id_reporte_liquidacion, clave, fecha, dias, sdi, lic, inc, aus, cf, exc_pat, exc_obr, pd_pat, pd_obr, gmp_pat, gmp_obr, rt, iv_pat, iv_obr, gps, patronal, obrera, subtotal, created_at, id_registro_obra, dias_registro_obra, tiene_inconsistencia, observacion_validacion ON reportes_detalles_liquidaciones
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = (SELECT id_revision FROM reportes_liquidaciones WHERE id = OLD.id_reporte_liquidacion)) OR EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = (SELECT id_revision FROM reportes_liquidaciones WHERE id = NEW.id_reporte_liquidacion)))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

DROP TRIGGER IF EXISTS permiso_reportes_detalles_liquidaciones_del;
CREATE TRIGGER permiso_reportes_detalles_liquidaciones_del BEFORE DELETE ON reportes_detalles_liquidaciones
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = (SELECT id_revision FROM reportes_liquidaciones WHERE id = OLD.id_reporte_liquidacion)))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

-- reportes_vinculaciones_obras_liquidaciones

DROP TRIGGER IF EXISTS permiso_reportes_vinculaciones_obras_liquidaciones_ins;
CREATE TRIGGER permiso_reportes_vinculaciones_obras_liquidaciones_ins BEFORE INSERT ON reportes_vinculaciones_obras_liquidaciones
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = (SELECT id_revision FROM reportes_liquidaciones WHERE id = NEW.id_reporte_liquidacion)))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

DROP TRIGGER IF EXISTS permiso_reportes_vinculaciones_obras_liquidaciones_upd;
CREATE TRIGGER permiso_reportes_vinculaciones_obras_liquidaciones_upd BEFORE UPDATE OF id, id_registro_obra, id_reporte_liquidacion, dias_registro_obra, created_at ON reportes_vinculaciones_obras_liquidaciones
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = (SELECT id_revision FROM reportes_liquidaciones WHERE id = OLD.id_reporte_liquidacion)) OR EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = (SELECT id_revision FROM reportes_liquidaciones WHERE id = NEW.id_reporte_liquidacion)))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

DROP TRIGGER IF EXISTS permiso_reportes_vinculaciones_obras_liquidaciones_del;
CREATE TRIGGER permiso_reportes_vinculaciones_obras_liquidaciones_del BEFORE DELETE ON reportes_vinculaciones_obras_liquidaciones
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = (SELECT id_revision FROM reportes_liquidaciones WHERE id = OLD.id_reporte_liquidacion)))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

-- reportes_detalles_nominas

DROP TRIGGER IF EXISTS permiso_reportes_detalles_nominas_ins;
CREATE TRIGGER permiso_reportes_detalles_nominas_ins BEFORE INSERT ON reportes_detalles_nominas
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = (SELECT id_revision FROM reportes_nominas WHERE id = NEW.id_reporte_nomina)))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

DROP TRIGGER IF EXISTS permiso_reportes_detalles_nominas_upd;
CREATE TRIGGER permiso_reportes_detalles_nominas_upd BEFORE UPDATE OF id, id_reporte_nomina, id_concepto, clave, concepto, importe_gravado, importe_exento, importe, created_at ON reportes_detalles_nominas
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = (SELECT id_revision FROM reportes_nominas WHERE id = OLD.id_reporte_nomina)) OR EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = (SELECT id_revision FROM reportes_nominas WHERE id = NEW.id_reporte_nomina)))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

DROP TRIGGER IF EXISTS permiso_reportes_detalles_nominas_del;
CREATE TRIGGER permiso_reportes_detalles_nominas_del BEFORE DELETE ON reportes_detalles_nominas
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = (SELECT id_revision FROM reportes_nominas WHERE id = OLD.id_reporte_nomina)))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

-- revisiones: crear una revisión siempre se permite; editarla o borrarla, solo si no está bloqueada.

DROP TRIGGER IF EXISTS permiso_revisiones_upd;
CREATE TRIGGER permiso_revisiones_upd BEFORE UPDATE OF id, id_registro_patronal, id_concepto_diferencia, id_estatus_imss, id_estatus, nombre, folio, fecha_entrega_imss, fecha_aprobacion_imss, fecha_maxima_aprobacion_imss, fecha_maxima_entrega_revision, fecha_maxima_entrega_imss, fecha_entrega_revision, fecha_aprobacion_prorroga, fecha_entrega_con_prorroga, pidio_prorroga, created_at, periodo_inicio, periodo_fin, created_by, id_analista_responsable, fecha_notificacion_invitacion, fecha_solicitud_prorroga, fecha_notificacion_complementaria, fecha_entrega_complementaria, fecha_notificacion_diferencias, fecha_respuesta_diferencias, fecha_conclusion_imss, fecha_notificacion_no_validacion, fecha_entrega_retomar, correccion_espontanea ON revisiones
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = OLD.id))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

DROP TRIGGER IF EXISTS permiso_revisiones_del;
CREATE TRIGGER permiso_revisiones_del BEFORE DELETE ON revisiones
WHEN (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1' AND (EXISTS (SELECT 1 FROM revisiones_bloqueadas b WHERE b.id = OLD.id))
BEGIN
    SELECT RAISE(ABORT, 'SOLO_LECTURA: la revisión es de otro analista y no tienes permiso vigente para editarla. Solicita permiso a su dueño.');
END;

-- Dueño de las revisiones nuevas (2026-12-09): una revisión creada en este equipo sin dueño queda a nombre del
-- analista asignado a la computadora (y como su autora si no la tiene). No aplica a las bajadas del servidor.
DROP TRIGGER IF EXISTS dueno_revision_nueva;
CREATE TRIGGER dueno_revision_nueva AFTER INSERT ON revisiones
WHEN NEW.id_analista_responsable IS NULL
 AND (SELECT valor FROM sync_estado WHERE clave = 'aplicando_bajada') IS NOT '1'
 AND EXISTS (SELECT 1 FROM sync_estado WHERE clave = 'analista_actual' AND valor IS NOT NULL AND valor <> '')
BEGIN
    UPDATE revisiones
       SET id_analista_responsable = (SELECT unhex(valor) FROM sync_estado WHERE clave = 'analista_actual'),
           created_by = COALESCE(created_by, (SELECT unhex(valor) FROM sync_estado WHERE clave = 'analista_actual'))
     WHERE id = NEW.id;
END;
