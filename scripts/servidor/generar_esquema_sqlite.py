#!/usr/bin/env python3
"""Genera el esquema SQLite local (sección 7.3) a partir del esquema real del servidor central.

Entrada: JSON de metadatos producido por `04_metadatos_esquema.sql` (tablas, columnas, restricciones e índices).
Salida (en crates/docu_local/migraciones/):
  - 0001_esquema_base.sql: CREATE TABLE/INDEX de las tablas sincronizadas, más las tablas locales.
  - tablas.json: catálogo para la hidratación y la sincronización (orden por llaves foráneas, columnas y tipos).

Reglas de traducción:
  uuid → BLOB (16 bytes, como lo codifica sqlx) · varchar/text/char → TEXT · enteros → INTEGER ·
  double precision → REAL · boolean → INTEGER 0/1 · date → TEXT 'YYYY-MM-DD' ·
  timestamptz → TEXT ISO-8601 UTC · jsonb → TEXT.
  Todas las llaves foráneas llevan ON UPDATE CASCADE (lo exige la fusión, 9.4).
  UNIQUE ... NULLS NOT DISTINCT → índice único sobre IFNULL(col, '∅').
  Los CHECK no se copian: los valida el servidor al aplicar y la app antes de escribir.

Uso:
  python3 -I generar_esquema_sqlite.py <metadatos.json> <carpeta_salida>
"""
import json
import re
import sys
from collections import OrderedDict

EXCLUIR = {"migraciones_aplicadas", "sync_cambios", "sync_versiones_campo", "sync_dispositivos"}


def tipo_logico(t):
    base = t.split("(")[0].strip()
    return {
        "uuid": "uuid",
        "character varying": "text",
        "text": "text",
        "character": "text",
        "integer": "int",
        "smallint": "int",
        "bigint": "int",
        "double precision": "real",
        "boolean": "bool",
        "date": "date",
        "timestamp with time zone": "timestamptz",
        "jsonb": "json",
        "json": "json",
    }[base]


AFINIDAD = {
    "uuid": "BLOB",
    "text": "TEXT",
    "int": "INTEGER",
    "real": "REAL",
    "bool": "INTEGER",
    "date": "TEXT",
    "timestamptz": "TEXT",
    "json": "TEXT",
}

AHORA = "(strftime('%Y-%m-%dT%H:%M:%fZ','now'))"

# UUIDv7 en SQL puro (48 bits de milisegundos, versión 7, variante 10 y 74 bits aleatorios): la app inserta sin
# `id` y lee `RETURNING id`, como con `DEFAULT uuidv7()` en PostgreSQL. La capa de datos puede seguir dándolo.
UUID7 = (
    "(unhex(printf('%012X', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)) || '7' || "
    "substr(hex(randomblob(2)), 2) || substr('89AB', 1 + (abs(random()) % 4), 1) || "
    "substr(hex(randomblob(2)), 2) || hex(randomblob(6))))"
)


def defecto_sqlite(d, logico):
    if d is None:
        return None
    d = d.strip()
    if d in ("CURRENT_TIMESTAMP", "now()", "clock_timestamp()"):
        return AHORA
    if d in ("true", "false"):
        return "1" if d == "true" else "0"
    if re.fullmatch(r"-?\d+(\.\d+)?", d):
        return d
    m = re.fullmatch(r"('(?:[^']|'')*')(::[a-z ]+(\(\d+\))?)*", d)
    if m:
        return m.group(1)
    # uuidv7(), SESSION_USER, secuencias: los pone la capa de datos en Rust.
    return None


def quitar_casts(expr):
    expr = re.sub(r"::[a-z][a-z ]*(\[\])?(\(\d+\))?", "", expr)
    expr = expr.replace("btrim(", "trim(")
    return expr


def columnas_indice(defi):
    """'CREATE UNIQUE INDEX x ON public.t USING btree (a, b) NULLS NOT DISTINCT WHERE (...)'."""
    m = re.search(r"USING btree \((.*?)\)( NULLS NOT DISTINCT)?( WHERE (.*))?$", defi)
    if not m:
        raise ValueError(defi)
    cols = [c.strip() for c in m.group(1).split(",")]
    return cols, bool(m.group(2)), m.group(4)


def ident(c):
    return c if re.fullmatch(r"[a-z_][a-z0-9_]*", c) else '"' + c.replace('"', '""') + '"'


def orden_topologico(tablas):
    deps = {t["tabla"]: set() for t in tablas}
    for t in tablas:
        for fk in t["fks"]:
            if fk["tabla_ref"] in deps and fk["tabla_ref"] != t["tabla"]:
                deps[t["tabla"]].add(fk["tabla_ref"])
    orden, visit, en_curso = [], set(), set()

    def v(n):
        if n in visit:
            return
        if n in en_curso:
            return  # ciclo: se resuelve con defer_foreign_keys al hidratar
        en_curso.add(n)
        for d in sorted(deps[n]):
            v(d)
        en_curso.discard(n)
        visit.add(n)
        orden.append(n)

    for n in sorted(deps):
        v(n)
    return orden


def main(entrada, salida):
    meta = json.load(open(entrada, encoding="utf-8"))
    tablas = []
    for t in meta:
        if t["tabla"] in EXCLUIR or not t["sync"]:
            continue
        cols = []
        for c in t["columnas"]:
            lg = tipo_logico(c["tipo"])
            cols.append(
                OrderedDict(
                    nombre=c["nombre"],
                    tipo=lg,
                    tipo_pg=c["tipo"],
                    nulo=c["nulo"],
                    defecto=defecto_sqlite(c["defecto"], lg),
                )
            )
        fks = []
        for k in t["restricciones"] or []:
            if k["tipo"] != "f":
                continue
            m = re.match(r"FOREIGN KEY \((.*?)\) REFERENCES (?:public\.)?(\w+)\((.*?)\)(.*)", k["def"])
            on_delete = re.search(r"ON DELETE (CASCADE|SET NULL|RESTRICT|SET DEFAULT|NO ACTION)", m.group(4))
            fks.append(
                OrderedDict(
                    columnas=[x.strip() for x in m.group(1).split(",")],
                    tabla_ref=m.group(2),
                    columnas_ref=[x.strip() for x in m.group(3).split(",")],
                    on_delete=on_delete.group(1) if on_delete else "NO ACTION",
                )
            )
        indices = []
        for i in t["indices"] or []:
            if i["pk"]:
                continue
            c, nnd, where = columnas_indice(i["def"])
            indices.append(
                OrderedDict(nombre=i["nombre"], unico=i["unico"], columnas=c, nulls_not_distinct=nnd, where=where)
            )
        tablas.append(OrderedDict(tabla=t["tabla"], columnas=cols, fks=fks, indices=indices))

    orden = orden_topologico(tablas)
    por_nombre = {t["tabla"]: t for t in tablas}
    lineas = [
        "-- Esquema SQLite local de DocUpload. GENERADO por scripts/servidor/generar_esquema_sqlite.py",
        "-- a partir del esquema del servidor central. No editar a mano: regenerar.",
        "",
    ]
    for nombre in orden:
        t = por_nombre[nombre]
        defs = []
        for c in t["columnas"]:
            d = f"    {ident(c['nombre'])} {AFINIDAD[c['tipo']]}"
            if c["nombre"] == "id":
                d += " PRIMARY KEY NOT NULL"
                if c["tipo"] == "uuid":
                    d += f" DEFAULT {UUID7}"
            elif not c["nulo"]:
                d += " NOT NULL"
            if c["defecto"] is not None:
                d += f" DEFAULT {c['defecto']}"
            defs.append(d)
        for fk in t["fks"]:
            defs.append(
                "    FOREIGN KEY ({}) REFERENCES {}({}) ON UPDATE CASCADE ON DELETE {}".format(
                    ", ".join(map(ident, fk["columnas"])),
                    fk["tabla_ref"],
                    ", ".join(map(ident, fk["columnas_ref"])),
                    fk["on_delete"],
                )
            )
        lineas.append(f"CREATE TABLE IF NOT EXISTS {nombre} (\n" + ",\n".join(defs) + "\n);")
        vistos = set()
        for i in t["indices"]:
            cols = []
            for c in i["columnas"]:
                c = re.sub(r"\s+NULLS (FIRST|LAST)$", "", c)
                cols.append(f"IFNULL({c}, '∅')" if i["nulls_not_distinct"] else c)
            clave = (i["unico"], tuple(cols), i["where"])
            if clave in vistos:
                continue
            vistos.add(clave)
            sql = "CREATE {}INDEX IF NOT EXISTS {} ON {}({})".format(
                "UNIQUE " if i["unico"] else "", i["nombre"], nombre, ", ".join(cols)
            )
            if i["where"]:
                sql += " WHERE " + quitar_casts(i["where"])
            lineas.append(sql + ";")
        lineas.append("")
    open(f"{salida}/0001_esquema_base.sql", "w", encoding="utf-8").write("\n".join(lineas))
    catalogo = OrderedDict(
        generado_desde="servidor central (scripts/servidor/04_metadatos_esquema.sql)",
        orden=orden,
        tablas=[por_nombre[n] for n in orden],
    )
    json.dump(catalogo, open(f"{salida}/tablas.json", "w", encoding="utf-8"), ensure_ascii=False, indent=1)
    print(f"{len(orden)} tablas → {salida}")


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
