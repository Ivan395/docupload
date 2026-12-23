#!/usr/bin/env python3
"""Genera los comentarios de la base: `08_comentarios.sql` (PostgreSQL) y `0005_diccionario.sql` (SQLite).

Entrada: el JSON de `objetos_comentarios.sql` y `comentarios.json` (textos escritos a mano para tablas, columnas,
funciones, CHECK, UNIQUE e índices). Lo estructural (llaves, disparadores, índices de restricciones, espejo del
historial, inserted_at/updated_at) se redacta aquí con reglas, para que siempre coincida con la definición.

- PostgreSQL: solo se comenta lo que no tiene comentario; los existentes no se tocan.
- SQLite no tiene COMMENT ON: los textos van a la tabla local `diccionario_datos`, dentro de cada base.

Uso: python3 -I generar_comentarios.py objetos.json   (desde scripts/servidor)
"""
import json
import re
import sqlite3
import sys
from pathlib import Path

AQUI = Path(__file__).resolve().parent
MIGRACIONES = AQUI / "../../crates/docu_local/migraciones"
UUID = "01912f6e-7c1a-7b3e-9d20-5e8f6a1b2c3d"
AL_BORRAR = {
    "CASCADE": "al borrar la fila referida se borran también las que dependen de ella",
    "RESTRICT": "no se puede borrar la fila referida mientras alguna la use",
    "SET NULL": "al borrar la fila referida este campo queda vacío, sin perder la fila",
    "SET DEFAULT": "al borrar la fila referida este campo vuelve a su valor por defecto",
    "NO ACTION": "no se puede borrar la fila referida mientras alguna la use",
}


def frase(texto):
    """Primera oración, sin punto final."""
    return re.split(r"(?<=[^.])\.\s", (texto or "").strip() + " ", maxsplit=1)[0].strip().rstrip(".")


def columnas_de(definicion):
    return [c.strip().strip('"') for c in re.search(r"\(([^)]*)\)", definicion).group(1).split(",")]


def comentario_pk(tabla, cols):
    if cols == ["id"]:
        return (f"Llave primaria de «{tabla}»: garantiza que cada fila tenga un id único. Sirve para localizar una fila "
                f"directamente y para que otras tablas, el historial y la sincronización la identifiquen igual en todos "
                f"los equipos. Ejemplo: SELECT * FROM {tabla} WHERE id = '{UUID}'; repetir ese id se rechaza.")
    lista = ", ".join(cols)
    return (f"Llave primaria de «{tabla}» formada por ({lista}): no puede haber dos filas con la misma combinación. Sirve "
            f"para localizar una fila directamente y para actualizarla en vez de duplicarla. Ejemplo: "
            f"INSERT ... ON CONFLICT ({lista}) DO UPDATE actualiza la fila que ya existe.")


def comentario_fk(tabla, definicion):
    m = re.match(r"FOREIGN KEY \(([^)]*)\) REFERENCES ([\w.\"]+)\(([^)]*)\)(.*)", definicion)
    cols, ref, refcols, resto = m.group(1), m.group(2).replace("public.", "").strip('"'), m.group(3), m.group(4)
    b = re.search(r"ON DELETE (CASCADE|RESTRICT|SET NULL|SET DEFAULT|NO ACTION)", resto)
    borrar = AL_BORRAR[b.group(1) if b else "NO ACTION"]
    cambio = " Si cambia el id referido (fusión de duplicados), se actualiza solo." if "ON UPDATE CASCADE" in resto else ""
    return (f"Llave foránea de «{tabla}.{cols}» hacia «{ref}.{refcols}»: obliga a que el valor exista en «{ref}». Sirve para "
            f"no dejar filas huérfanas; {borrar}.{cambio} Ejemplo: guardar en «{tabla}» un {cols} que no está en «{ref}» "
            f"se rechaza con error de llave foránea.")


def comentario_indice_restriccion(nombre, tabla, definicion):
    cols = re.search(r"USING \w+ \((.*?)\)(?: |$)", definicion + " ").group(1)
    return (f"Índice único que sostiene la restricción «{nombre}» de «{tabla}» sobre ({cols}). PostgreSQL lo usa para "
            f"rechazar valores repetidos y para encontrar la fila sin recorrer la tabla. Ejemplo: "
            f"SELECT * FROM {tabla} WHERE {cols.split(',')[0].strip()} = ... usa este índice.")


def comentario_disparador(nombre, tabla, definicion):
    f = re.search(r"EXECUTE FUNCTION (?:public\.)?(\w+)", definicion).group(1)
    textos = {
        "log_revision_history": (
            f"Después de insertar, cambiar o borrar una fila de «{tabla}», guarda una copia en «revision_history.{tabla}» "
            f"con la fecha y el tipo de evento. Sirve para auditar y recuperar datos anteriores. Ejemplo: "
            f"UPDATE {tabla} ... WHERE id = '{UUID}' deja una copia con event_name = 'UPDATE'."),
        "docu_registrar_cambio": (
            f"Después de insertar, cambiar o borrar una fila de «{tabla}», anota el cambio en «sync_cambios» y la versión de "
            f"cada campo en «sync_versiones_campo». Sirve para que las demás computadoras lo bajen y se resuelvan los "
            f"conflictos por campo. Ejemplo: al cambiar un dato de «{tabla}» en un equipo, los otros lo reciben en su "
            f"siguiente sincronización."),
        "docu_actualizar_updated_at": (
            f"Antes de cambiar una fila de «{tabla}», pone la fecha y hora actuales en updated_at. Sirve para saber cuándo se "
            f"modificó por última vez; durante la sincronización respeta la fecha que trae el equipo. Ejemplo: "
            f"UPDATE {tabla} ... a las 10:15 deja updated_at en 10:15."),
        "clean_and_uppercase_entity_fields": (
            f"Antes de guardar en «{tabla}», pasa los textos a mayúsculas y quita guiones y espacios de los identificadores. "
            f"Sirve para que el mismo dato no quede escrito de dos formas y se creen duplicados. Ejemplo: "
            f"«xaxx-010101-000» se guarda como «XAXX010101000»."),
        "normalizar_rp_obra": (
            f"Antes de guardar en «{tabla}», copia el registro patronal de la revisión a la que pertenece la obra. Sirve para "
            f"que obra y revisión nunca apunten a registros patronales distintos. Ejemplo: si la revisión es del RP "
            f"Y5839210104 y la obra llega con otro, se guarda con Y5839210104."),
        "check_reportes_detalles_liquidaciones_tope_dias": (
            f"Antes de guardar en «{tabla}», revisa que los días asignados a la obra quepan en sus fechas dentro del mes. No "
            f"rechaza: marca tiene_inconsistencia y explica el motivo en observacion_validacion. Ejemplo: 20 días en una obra "
            f"que solo estuvo vigente 15 días de marzo queda marcado."),
        "docu_notificar_permiso": (
            f"Después de crear o cambiar un permiso en «{tabla}», avisa con NOTIFY a los equipos conectados. Sirve para que el "
            f"permiso de edición aparezca al momento, sin esperar la siguiente sincronización. Ejemplo: al aprobar una "
            f"solicitud, el solicitante puede editar en segundos."),
    }
    return textos[f]


def comentario_fecha(tabla, col):
    if col == "inserted_at":
        return (f"Fecha y hora (con zona horaria) en que la fila de «{tabla}» entró a la base. Se llena sola y no cambia "
                f"después. Sirve para auditoría y para ordenar por antigüedad. Ejemplo: 2026-12-22 10:15:00-06.")
    return (f"Fecha y hora (con zona horaria) del último cambio de la fila de «{tabla}». La mantiene un disparador, nadie la "
            f"captura. Sirve para saber qué dato es más reciente al sincronizar o revisar. Ejemplo: 2026-12-22 16:40:00-06.")


def comentario_historial(o, publicos):
    t, n = o["tabla"], o["nombre"]
    if o["tipo"] == "TABLE":
        base = publicos.get(("TABLE", t, t))
        return (f"Historial de «public.{t}»: cada inserción, cambio o borrado deja aquí una copia de la fila. Sirve para "
                f"auditar quién perdió qué dato y recuperarlo; la llena el disparador del historial, nunca se edita. "
                f"La tabla original es: {frase(base)}. Ejemplo: SELECT * FROM revision_history.{t} WHERE id = '{UUID}' "
                f"ORDER BY modified_at.")
    if o["tipo"] == "INDEX":
        return (f"Índice por id en el historial de «{t}». Sirve para reunir rápido todas las versiones de una misma fila; no es "
                f"único porque cada cambio agrega otra copia. Ejemplo: SELECT * FROM revision_history.{t} "
                f"WHERE id = '{UUID}' ORDER BY modified_at.")
    if n == "modified_at":
        return (f"Fecha y hora en que ocurrió el cambio que guardó esta copia de «{t}». Sirve para reconstruir cómo estaba la "
                f"fila en un momento dado. Ejemplo: 2026-12-22 16:40:00-06; la copia con la fecha mayor es la más reciente.")
    if n == "event_name":
        return (f"Operación que originó esta copia de «{t}»: INSERT (alta), UPDATE (cambio) o DELETE (borrado). Sirve para "
                f"distinguir una modificación de una eliminación al auditar. Ejemplo: DELETE indica que la fila ya no existe "
                f"en «public.{t}» y esta es su última copia.")
    base = publicos.get(("COLUMN", t, n))
    if base is None:
        raise SystemExit(f"Falta el comentario público de {t}.{n}")
    return f"Copia de «public.{t}.{n}» al momento del cambio. {base}"


def cargar():
    objetos = json.loads(Path(sys.argv[1]).read_text())
    manual = json.loads((AQUI / "comentarios.json").read_text())
    restricciones = {(o["tabla"], o["nombre"]) for o in objetos if o["tipo"] == "CONSTRAINT"}
    publicos, nuevos, faltan = {}, [], []
    for o in sorted(objetos, key=lambda o: o["esq"] != "public"):
        tipo, tabla, nombre, com = o["tipo"], o["tabla"], o["nombre"], o["com"]
        if not com:
            clave = "|".join([tipo] + ([tabla] if tabla and tipo not in ("TABLE", "SEQUENCE") else []) + [nombre])
            if o["esq"] == "revision_history":
                com = comentario_historial(o, publicos)
            elif clave in manual:
                com = manual[clave]
            elif tipo == "COLUMN" and nombre in ("inserted_at", "updated_at"):
                com = comentario_fecha(tabla, nombre)
            elif tipo == "CONSTRAINT" and o["def"].startswith("PRIMARY"):
                com = comentario_pk(tabla, columnas_de(o["def"]))
            elif tipo == "CONSTRAINT" and o["def"].startswith("FOREIGN"):
                com = comentario_fk(tabla, o["def"])
            elif tipo == "INDEX" and (tabla, nombre) in restricciones:
                com = comentario_indice_restriccion(nombre, tabla, o["def"])
            elif tipo == "TRIGGER":
                com = comentario_disparador(nombre, tabla, o["def"])
            else:
                faltan.append(clave)
                continue
            nuevos.append({**o, "com": com})
        if o["esq"] == "public":
            publicos[(tipo, tabla, nombre)] = com
    if faltan:
        raise SystemExit("Sin texto en comentarios.json:\n  " + "\n  ".join(faltan))
    return publicos, nuevos, manual


def lit(s):
    return "'" + s.replace("'", "''") + "'"


def escribir_pg(nuevos):
    filas = ",\n".join(
        f"    ({lit(o['tipo'])}, {lit(o['esq'])}, {lit(o['tabla'] or '')}, {lit(o['nombre'])}, {lit(o['com'])})" for o in nuevos
    )
    (AQUI / "08_comentarios.sql").write_text(f"""-- Servidor central DocUpload — paso 8: comentarios de tablas, columnas, llaves, índices, disparadores y funciones.
-- GENERADO por generar_comentarios.py: no editar a mano (los textos están en comentarios.json).
--
--   psql -h <host> -U docu_admin_temporal -d firma_fiscal_acd -f 08_comentarios.sql
-- Idempotente: solo comenta lo que no tiene comentario; los existentes no se tocan. No cambia datos ni estructura.
\\set ON_ERROR_STOP on
BEGIN;
SET LOCAL lock_timeout = '10s';
CREATE TEMP TABLE _comentarios (tipo text, esq text, tabla text, nombre text, texto text) ON COMMIT DROP;
INSERT INTO _comentarios VALUES
{filas};

DO $$
DECLARE
    r record;
    v_rel oid;
    v_objeto text;
    v_actual text;
    v_n int := 0;
BEGIN
    FOR r IN SELECT * FROM _comentarios LOOP
        v_objeto := NULL;
        v_actual := NULL;
        v_rel := to_regclass(format('%I.%I', r.esq, CASE WHEN r.tipo IN ('TABLE', 'SEQUENCE', 'INDEX') THEN r.nombre ELSE r.tabla END));
        IF r.tipo IN ('TABLE', 'SEQUENCE', 'INDEX') AND v_rel IS NOT NULL THEN
            v_objeto := format('%s %I.%I', r.tipo, r.esq, r.nombre);
            v_actual := obj_description(v_rel, 'pg_class');
        ELSIF r.tipo = 'COLUMN' THEN
            SELECT format('COLUMN %I.%I.%I', r.esq, r.tabla, r.nombre), col_description(v_rel, attnum) INTO v_objeto, v_actual
              FROM pg_attribute WHERE attrelid = v_rel AND attname = r.nombre AND NOT attisdropped;
        ELSIF r.tipo = 'CONSTRAINT' THEN
            SELECT format('CONSTRAINT %I ON %I.%I', r.nombre, r.esq, r.tabla), obj_description(oid, 'pg_constraint') INTO v_objeto, v_actual
              FROM pg_constraint WHERE conrelid = v_rel AND conname = r.nombre;
        ELSIF r.tipo = 'TRIGGER' THEN
            SELECT format('TRIGGER %I ON %I.%I', r.nombre, r.esq, r.tabla), obj_description(oid, 'pg_trigger') INTO v_objeto, v_actual
              FROM pg_trigger WHERE tgrelid = v_rel AND tgname = r.nombre;
        ELSIF r.tipo = 'FUNCTION' THEN
            SELECT 'FUNCTION ' || p.oid::regprocedure::text, obj_description(p.oid, 'pg_proc') INTO v_objeto, v_actual
              FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace
             WHERE n.nspname = r.esq AND p.proname || '(' || pg_get_function_identity_arguments(p.oid) || ')' = r.nombre;
        END IF;
        IF v_objeto IS NULL THEN
            RAISE WARNING 'No existe % %.% (%)', r.tipo, r.esq, r.nombre, r.tabla;
        ELSIF v_actual IS NULL THEN
            EXECUTE format('COMMENT ON %s IS %L', v_objeto, r.texto);
            v_n := v_n + 1;
        END IF;
    END LOOP;
    RAISE NOTICE 'Comentarios agregados: %', v_n;
END $$;
INSERT INTO public.migraciones_aplicadas (nombre) VALUES ('servidor_v2_comentarios') ON CONFLICT DO NOTHING;
COMMIT;
""")


def escribir_sqlite(publicos, manual):
    con = sqlite3.connect(":memory:")
    for a in ("0001_esquema_base.sql", "0002_sync_local.sql", "0003_reglas_locales.sql", "0004_permisos_locales.sql"):
        con.executescript((MIGRACIONES / a).read_text())
    sincronizadas = [t["tabla"] for t in json.loads((MIGRACIONES / "tablas.json").read_text())["tablas"]]
    filas, faltan = [], []

    def agregar(tipo, tabla, nombre, texto):
        if texto:
            filas.append((tipo, tabla, nombre, texto))
        else:
            faltan.append((tipo, tabla, nombre))

    def texto_de(tipo, tabla, nombre):
        clave = f"{tipo}|{tabla}" if tipo in ("TABLE", "VIEW") else f"{tipo}|{tabla}|{nombre}"
        if tabla not in sincronizadas:
            return manual.get("LOCAL|" + clave) or manual.get(clave)
        return publicos.get((tipo, tabla, nombre)) or manual.get(clave)

    agregar("TABLE", "diccionario_datos", "diccionario_datos",
            "Diccionario de esta base local: explica cada tabla, columna, llave, índice, vista y disparador. SQLite no tiene "
            "COMMENT ON, por eso los textos viven aquí. La escribe solo la migración del programa. Ejemplo: SELECT comentario "
            "FROM diccionario_datos WHERE tabla = 'revisiones' AND nombre = 'folio'.")
    for col, texto in {
        "tipo": "Clase de objeto descrito: TABLE, VIEW, COLUMN, PRIMARY KEY, FOREIGN KEY, INDEX o TRIGGER. Sirve para distinguir una columna de un índice con el mismo nombre. Ejemplo: COLUMN.",
        "tabla": "Tabla o vista a la que pertenece el objeto; si se describe la propia tabla, su nombre. Sirve para listar todo lo de una tabla. Ejemplo: revisiones.",
        "nombre": "Nombre del objeto descrito; en llaves, las columnas que la forman. Sirve para buscar un objeto exacto. Ejemplo: folio, o id_revision en una llave foránea.",
        "comentario": "Explicación del objeto: qué es, para qué sirve y un ejemplo. Sirve de documentación para quien consulte la base sin el programa. Ejemplo: «Folio del expediente ante el IMSS…».",
    }.items():
        agregar("COLUMN", "diccionario_datos", col, texto)
    agregar("PRIMARY KEY", "diccionario_datos", "tipo, tabla, nombre",
            comentario_pk("diccionario_datos", ["tipo", "tabla", "nombre"]))

    for tipo, tabla in con.execute(
        "SELECT type, name FROM sqlite_master WHERE type IN ('table','view') AND name NOT LIKE 'sqlite_%' ORDER BY name"
    ).fetchall():
        tipo = tipo.upper()
        agregar(tipo, tabla, tabla, texto_de(tipo, tabla, tabla))
        pk = []
        for _, col, _, _, _, es_pk in con.execute(f'PRAGMA table_info("{tabla}")').fetchall():
            agregar("COLUMN", tabla, col, texto_de("COLUMN", tabla, col))
            if es_pk:
                pk.append((es_pk, col))
        if pk:
            cols = [c for _, c in sorted(pk)]
            agregar("PRIMARY KEY", tabla, ", ".join(cols), comentario_pk(tabla, cols))
        for _, _, ref, col, refcol, al_cambiar, al_borrar, _ in con.execute(f'PRAGMA foreign_key_list("{tabla}")').fetchall():
            agregar("FOREIGN KEY", tabla, col, comentario_fk(
                tabla, f"FOREIGN KEY ({col}) REFERENCES {ref}({refcol or 'id'}) ON UPDATE {al_cambiar} ON DELETE {al_borrar}"))
    for nombre, tabla, sql in con.execute(
        "SELECT name, tbl_name, sql FROM sqlite_master WHERE type = 'index' AND sql IS NOT NULL ORDER BY name").fetchall():
        # Las UNIQUE del servidor son aquí índices únicos con el mismo nombre.
        agregar("INDEX", tabla, nombre, texto_de("INDEX", tabla, nombre) if tabla not in sincronizadas
                else publicos.get(("CONSTRAINT", tabla, nombre)) or publicos.get(("INDEX", tabla, nombre)))
    momentos = {"ins": "insertar", "upd": "cambiar", "del": "borrar"}
    for nombre, tabla in con.execute("SELECT name, tbl_name FROM sqlite_master WHERE type = 'trigger' ORDER BY name").fetchall():
        m = momentos.get(nombre.rsplit("_", 1)[-1])
        if nombre.startswith("permiso_"):
            t = (f"Antes de {m} en «{tabla}», rechaza el movimiento si la revisión es de otro analista y no hay permiso vigente. "
                 f"Sirve para proteger el trabajo ajeno aun sin conexión; no actúa al bajar datos del servidor. Ejemplo: sin "
                 f"permiso, la operación termina con el error SOLO_LECTURA.")
        elif nombre.startswith("regla_mayusculas_"):
            t = (f"Después de {m} en «{tabla}», pasa los textos a mayúsculas y limpia los identificadores, igual que el "
                 f"servidor. Sirve para que el mismo dato no se escriba de dos formas. Ejemplo: «xaxx-010101-000» queda como "
                 f"«XAXX010101000».")
        elif nombre.startswith("regla_rp_obra_"):
            t = (f"Después de {m} una obra en «{tabla}», le pone el registro patronal de su revisión. Sirve para que obra y "
                 f"revisión nunca apunten a registros distintos. Ejemplo: si la revisión es del RP Y5839210104, la obra queda "
                 f"con ese mismo RP.")
        elif nombre.startswith("regla_tope_obra_"):
            t = (f"Después de {m} días en «{tabla}», comprueba que quepan en las fechas de la obra dentro del mes. No rechaza: "
                 f"marca tiene_inconsistencia y explica el motivo en observacion_validacion. Ejemplo: 20 días en una obra "
                 f"vigente 15 días de marzo queda marcado.")
        elif nombre == "dueno_revision_nueva":
            t = ("Después de crear una revisión sin responsable, la asigna al analista en sesión. Sirve para que siempre tenga "
                 "dueño y los permisos funcionen. Ejemplo: la revisión que crea ANALISTA EJEMPLO queda a su nombre.")
        else:
            t = None
        agregar("TRIGGER", tabla, nombre, t)
    for tabla in sincronizadas:
        for suf, m in momentos.items():
            agregar("TRIGGER", tabla, f"sync_{tabla}_{suf}", (
                f"Después de {m} una fila de «{tabla}», anota el cambio en la cola «sync_salida» con su reloj lógico. Sirve para "
                f"trabajar sin conexión y subirlo después al servidor; no actúa sobre lo que viene de él. Ejemplo: {m} una fila "
                f"sin red deja un pendiente que se envía en la siguiente sincronización."))
    if faltan:
        raise SystemExit("Sin texto para SQLite:\n  " + "\n  ".join(map(str, faltan)))
    vistos = set()
    unicas = [f for f in filas if not (f[:3] in vistos or vistos.add(f[:3]))]
    valores = ",\n".join("(" + ", ".join(map(lit, f)) + ")" for f in unicas)
    (MIGRACIONES / "0005_diccionario.sql").write_text(f"""-- Diccionario de datos local. GENERADO por scripts/servidor/generar_comentarios.py: no editar a mano.
-- SQLite no tiene COMMENT ON; esta tabla explica cada objeto de la base. No se sincroniza.
CREATE TABLE IF NOT EXISTS diccionario_datos (
    tipo TEXT NOT NULL,
    tabla TEXT NOT NULL,
    nombre TEXT NOT NULL,
    comentario TEXT NOT NULL,
    PRIMARY KEY (tipo, tabla, nombre)
) WITHOUT ROWID;
DELETE FROM diccionario_datos;
INSERT INTO diccionario_datos (tipo, tabla, nombre, comentario) VALUES
{valores};
""")
    return len(unicas)


def main():
    publicos, nuevos, manual = cargar()
    escribir_pg(nuevos)
    n = escribir_sqlite(publicos, manual)
    print(f"PostgreSQL: {len(nuevos)} comentarios nuevos → 08_comentarios.sql · SQLite: {n} entradas → 0005_diccionario.sql")


main()
