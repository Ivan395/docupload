#!/usr/bin/env python3
"""Traducción mecánica (Fase 4) del SQL de PostgreSQL en el código Rust al dialecto SQLite local.

Solo toca literales de cadena con aspecto de SQL. Cambia:
  - el prefijo `public.`;
  - las conversiones `::tipo` que no cambian el resultado en SQLite (deja `::text` sobre columnas UUID, `::date`
    y `::regclass` para revisarlas a mano: el linter `db::local::tests::lint_sql` las marca);
  - `col = ANY($n)` / `col <> ALL($n)` → `IN`/`NOT IN (SELECT … FROM json_each($n))` (UUID si la columna es id/id_*);
  - `ILIKE` → `LIKE` (el `like` registrado no distingue mayúsculas en Unicode);
  - `NOW()`/`CURRENT_TIMESTAMP` → `now()` (ISO-8601 UTC) y `CURRENT_DATE` → `date('now','localtime')`;
  - `FOR UPDATE [OF …] [SKIP LOCKED|NOWAIT]`: SQLite serializa los escritores con `BEGIN IMMEDIATE`;
  - `UPDATE t x SET` / `DELETE FROM t x` → `… t AS x …` (SQLite exige `AS`).

Uso: python3 -I scripts/desarrollo/traducir_sql_pg_a_sqlite.py archivo.rs [...]
"""
import re
import sys
from pathlib import Path

TIPOS = (
    r"uuid|text|bigint|smallint|numeric(?:\s*\(\s*\d+\s*,\s*\d+\s*\))?|int[248]?|integer|float[48]?|"
    r"double precision|real|varchar(?:\s*\(\s*\d+\s*\))?|character varying|boolean|bool|jsonb|json|timestamptz|timestamp"
)
CAST = re.compile(r"(?P<op>(?:[\w$]+\.)?[\w$]+\)*|\))?\s*::\s*(?P<t>" + TIPOS + r")(?!\w)(?P<arr>\[\])?", re.I)
ES_SQL = re.compile(
    r"^\s*(SELECT|INSERT|UPDATE|DELETE|WITH|CREATE|ALTER|DROP|LOCK|TRUNCATE)\b|public\.|::\s*(" + TIPOS + r")\b|= ?ANY\s*\(|\bILIKE\b|\bNOW\(\)",
    re.I,
)
ID_COL = re.compile(r"^(?:\w+\.)?id(?:_\w+)?$", re.I)


def quitar_cast(m):
    op, t = m.group("op") or "", m.group("t").lower()
    if t == "text" and ID_COL.match(op.rstrip(")")):
        return m.group(0)  # uuid → texto: a mano (uuid_texto)
    return op


def any_a_in(s):
    def rep(m):
        col, neg, n = m.group(1), m.group(2), m.group(3)
        es_id = ID_COL.match(col) is not None
        val = "unhex(replace(value, '-', ''))" if es_id else "value"
        return f"{col} {'NOT IN' if neg else 'IN'} (SELECT {val} FROM json_each({n}))"

    s = re.sub(r"((?:\w+\.)?\w+)\s*(?:=\s*ANY|(<>|!=)\s*ALL)\s*\(\s*(\$\d+)\s*\)", rep, s, flags=re.I)
    return s


RESERVADAS = {"SET", "WHERE", "USING", "AS", "FROM", "RETURNING", "INDEXED", "NOT", "ON"}


def alias_con_as(s):
    """SQLite exige `AS` en el alias de la tabla de UPDATE/DELETE (`UPDATE t AS x SET`)."""
    def rep(m):
        if m.group(2).upper() in RESERVADAS or m.group(3).upper() in RESERVADAS:
            return m.group(0)
        return f"{m.group(1)}{m.group(2)} AS {m.group(3)}"

    return re.sub(r"\b(UPDATE\s+|DELETE\s+FROM\s+)(\w+)\s+(\w+)(?=\s)", rep, s, flags=re.I)


def traducir(sql):
    s = re.sub(r"\bpublic\.", "", sql)
    s = alias_con_as(s)
    s = CAST.sub(quitar_cast, s)
    s = any_a_in(s)
    s = re.sub(r"\bNOT\s+ILIKE\b", "NOT LIKE", s, flags=re.I)
    s = re.sub(r"\bILIKE\b", "LIKE", s, flags=re.I)
    s = re.sub(r"\bNOW\(\)", "now()", s, flags=re.I)
    s = re.sub(r"\bCURRENT_TIMESTAMP\b", "now()", s)
    s = re.sub(r"\bCURRENT_DATE\b", "date('now','localtime')", s)
    s = re.sub(r"\s+FOR\s+(?:NO\s+KEY\s+)?UPDATE(?:\s+OF\s+\w+(?:\s*,\s*\w+)*)?(?:\s+(?:SKIP\s+LOCKED|NOWAIT))?", "", s, flags=re.I)
    return s


def spans(texto):
    """(inicio, fin) del contenido de cada literal de cadena (normales y crudos)."""
    i, n = 0, len(texto)
    while i < n:
        c = texto[i]
        if texto.startswith("//", i):
            j = texto.find("\n", i)
            i = n if j < 0 else j
        elif texto.startswith("/*", i):
            j = texto.find("*/", i)
            i = n if j < 0 else j + 2
        elif c in "rb" and re.match(r'b?r(#*)"', texto[i:]) and (i == 0 or not (texto[i - 1].isalnum() or texto[i - 1] == "_")):
            m = re.match(r'b?r(#*)"', texto[i:])
            fin = '"' + m.group(1)
            ini = i + len(m.group(0))
            j = texto.find(fin, ini)
            j = n if j < 0 else j
            yield ini, j
            i = j + len(fin)
        elif c == "'":
            m = re.match(r"'(\\.|[^\\'])'", texto[i:])
            i += len(m.group(0)) if m else 1
        elif c == '"':
            j = i + 1
            while j < n and texto[j] != '"':
                j += 2 if texto[j] == "\\" else 1
            yield i + 1, j
            i = j + 1
        else:
            i += 1


def procesar(ruta):
    texto = Path(ruta).read_text(encoding="utf-8")
    partes, ult, cambios = [], 0, 0
    for a, b in spans(texto):
        lit = texto[a:b]
        if not ES_SQL.search(lit):
            continue
        nuevo = traducir(lit)
        if nuevo != lit:
            partes.append(texto[ult:a])
            partes.append(nuevo)
            ult = b
            cambios += 1
    if cambios:
        partes.append(texto[ult:])
        Path(ruta).write_text("".join(partes), encoding="utf-8")
    return cambios


if __name__ == "__main__":
    total = 0
    for r in sys.argv[1:]:
        c = procesar(r)
        if c:
            print(f"{r}: {c} literales")
        total += c
    print(f"total: {total}")
