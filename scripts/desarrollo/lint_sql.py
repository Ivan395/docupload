#!/usr/bin/env python3
"""Prepara cada sentencia SQL del código contra el esquema SQLite local, sin compilar la app (Fase 4).

- Esquema: crates/docu_local/migraciones/0001 a 0004 (los disparadores de captura no hacen falta).
- Registra las mismas funciones (nombre y número de argumentos) que `docu_local::funciones` y `REGEXP`:
  aquí solo importa que existan, no su resultado.
- `prepare` detecta errores de sintaxis, tablas, columnas, funciones y destinos de ON CONFLICT; no detecta
  diferencias de semántica (fechas, UUID BLOB contra texto): esas se revisan con pruebas.
- Los literales que no son SQL ejecutable se omiten (se cuentan por motivo al final):
  * argumentos de `log_db_*(`: la etiqueta (primer argumento) y el texto de registro `query_sql`, que describe
    la sentencia ejecutada; esa sentencia se revisa en su propio literal;
  * mensajes: argumento de `.expect(` y literales dentro de `assert*!`, `panic!`, `log::*!`, `println!`
    y similares (salvo que sean la sentencia que se ejecuta, p. ej. `client.query_one("SELECT …")`);
  * `format!` que se asigna a `msg`/`mensaje` (línea de registro, no SQL);
  * textos que no son una sentencia completa: una sola palabra (`"DELETE"`) o con elipsis `...`
    (descripción abreviada, p. ej. `"UPDATE tabla SET ... WHERE ..."`).
- Los marcadores `$NOMBRE` (p. ej. `$S` y `$X` de src/db/duplicados_empleados.rs, que el código Rust
  reemplaza antes de ejecutar) se sustituyen por parámetros numerados al preparar.

Uso: python3 -I scripts/desarrollo/lint_sql.py [archivos .rs...]   (por defecto, todo src/)
"""
import collections
import json
import re
import sqlite3
import subprocess
import sys
import tempfile
from pathlib import Path

RAIZ = Path(__file__).resolve().parents[2]
MIG = RAIZ / "crates/docu_local/migraciones"
FUNCIONES = {
    "upper": [1], "lower": [1], "like": [2, 3], "round": [1, 2], "regexp_replace": [3, 4], "btrim": [1, 2],
    "left": [2], "right": [2], "strpos": [2], "lpad": [2, 3], "rpad": [2, 3], "split_part": [3],
    "greatest": [-1], "least": [-1], "now": [0], "regexp": [2], "uuidv7": [0], "to_char": [2], "make_date": [3], "validar_tope_obra": [11],
}
AGREGADOS = ["array_agg", "bool_or", "bool_and"]

# Motivos para omitir un literal que no es SQL ejecutable (ver la documentación del módulo).
LLAMADA_LOG = re.compile(r"log_db_(op|error|read|write|query)\(")
# Posición (desde 0) del argumento query_sql de cada función de registro: es el texto que describe la
# sentencia ejecutada; la sentencia real se revisa en su propio literal.
POS_QUERY_SQL = {"op": 2, "error": 2, "read": 1, "write": 3, "query": 1}
MENSAJE_EXPECT = re.compile(r"\.expect\(\s*$")
EJECUTA_SQL = re.compile(r"\.(query|query_one|query_opt|execute|prepare|batch_execute|simple_query|query_raw)\(\s*$")
MACRO_MENSAJE = re.compile(r"(assert\w*!|panic!|log::\w+!|println!|eprintln!|print!|eprint!)\(")
FORMAT_REGISTRO = re.compile(r"let\s+(msg|mensaje)\s*=\s*format!\(\s*$")
MARCADOR = re.compile(r"\$[A-Z]\w*")


class Agregado:
    def step(self, v):
        pass

    def finalize(self):
        return None


def base():
    con = sqlite3.connect(":memory:")
    for nombre, aridades in FUNCIONES.items():
        for n in aridades:
            con.create_function(nombre, n, lambda *a: None)
    for nombre in AGREGADOS:
        con.create_aggregate(nombre, 1, Agregado)
    for f in ("0001_esquema_base.sql", "0002_sync_local.sql", "0003_reglas_locales.sql", "0004_permisos_locales.sql"):
        con.executescript((MIG / f).read_text(encoding="utf-8"))
    return con


def posicion_en_llamada_log(ctx):
    """Si el literal es argumento de log_db_*(…), devuelve (nombre de la función, posición del argumento)."""
    m = list(LLAMADA_LOG.finditer(ctx))
    if not m:
        return None
    llamada = m[-1]
    profundidad, posicion, en_cadena = 0, 0, False
    for c in ctx[llamada.end():]:
        if c == '"':
            en_cadena = not en_cadena
        elif en_cadena:
            continue
        elif c in "([{":
            profundidad += 1
        elif c in ")]}":
            if profundidad == 0:
                return None  # la llamada ya se cerró antes del literal
            profundidad -= 1
        elif c == "," and profundidad == 0:
            posicion += 1
        elif c == ";" and profundidad == 0:
            return None
    return llamada.group(1), posicion


def motivo_omitido(e):
    """Devuelve (motivo, comprobar) si el literal no es SQL ejecutable, o (None, True) si hay que prepararlo.

    comprobar=True: el literal es texto de registro o de mensaje. Si aun así prepara bien, cuenta como
    sentencia correcta; si no, se omite (no se ejecuta, así que no es un error).
    comprobar=False: se omite sin prepararlo (etiqueta, palabra suelta, descripción con '...').
    """
    sql = e["sql"].strip()
    ctx = e.get("contexto", "")
    inmediato = ctx.rstrip()
    # Las sentencias empiezan después del último ';', '{' o '}' del código anterior.
    sentencia = re.split(r"[;{}]", ctx)[-1]
    llamada = posicion_en_llamada_log(ctx)
    if llamada:
        nombre, pos = llamada
        if pos == 0:
            return "primer argumento (etiqueta) de log_db_*", False
        if POS_QUERY_SQL[nombre] == pos:
            return "texto de registro (query_sql) de log_db_*", True
    if MENSAJE_EXPECT.search(inmediato):
        return "mensaje de .expect()", True
    if e["dinamico"] and FORMAT_REGISTRO.search(inmediato):
        return "format! de línea de registro", False
    if MACRO_MENSAJE.search(sentencia) and not EJECUTA_SQL.search(inmediato):
        return "literal dentro de assert/panic/log/println", True
    if len(sql.split()) <= 1:
        return "una sola palabra (no es sentencia)", False
    if "..." in sql:
        return "descripción abreviada con '...'", False
    return None, True


def numerar_marcadores(sql):
    """Sustituye $NOMBRE por $900, $901… (solo para comprobar la sintaxis)."""
    nombres = {}

    def rep(m):
        nombres.setdefault(m.group(0), 900 + len(nombres))
        return f"${nombres[m.group(0)]}"

    return MARCADOR.sub(rep, sql)


def preparar(con, sql):
    # EXPLAIN compila la sentencia sin ejecutarla; los parámetros $n se dejan sin enlazar (valen NULL).
    sql = numerar_marcadores(sql)
    params = {x: None for x in re.findall(r"\$(\d+)", sql)}
    try:
        con.execute("EXPLAIN " + sql, params)
        return None
    except sqlite3.Error as e:
        return str(e)


def main():
    archivos = sys.argv[1:]
    with tempfile.NamedTemporaryFile(suffix=".json") as t:
        subprocess.run(
            [sys.executable, "-I", str(RAIZ / "scripts/desarrollo/extraer_sql.py"), t.name, *archivos],
            check=True, cwd=RAIZ, stdout=subprocess.DEVNULL,
        )
        lista = json.loads(Path(t.name).read_text(encoding="utf-8"))
    con = base()
    ok = mal = din = 0
    omitidas = collections.Counter()
    for e in lista:
        motivo, comprobar = motivo_omitido(e)
        if motivo and not comprobar:
            omitidas[motivo] += 1
            continue
        sql = e["sql"].strip().rstrip(";")
        if e["dinamico"]:
            # Aproximación: cada {…} de format! se cambia por NULL. Un error aquí puede ser falso positivo.
            din += 1
            prueba = re.sub(r"\{[A-Za-z_0-9:.?]*\}", "NULL", sql)
            err = preparar(con, prueba)
            if err:
                print(f"{e['archivo']}:{e['linea']}: (dinámica) {err}\n    {' '.join(prueba.split())[:170]}")
            continue
        # Varias sentencias (batch_execute): se revisa cada una.
        partes = [p for p in re.split(r";\s*\n", sql) if p.strip()] if ";" in sql else [sql]
        errores = [x for x in (preparar(con, p) for p in partes) if x]
        if motivo:
            # Texto de registro o de mensaje: correcto -> bien; incorrecto -> omitido (no se ejecuta).
            if errores:
                omitidas[motivo] += 1
            else:
                ok += 1
            continue
        if errores:
            mal += 1
            corto = " ".join(sql.split())[:170]
            print(f"{e['archivo']}:{e['linea']}: {errores[0]}\n    {corto}")
        else:
            ok += 1
    for motivo, n in omitidas.most_common():
        print(f"omitidas ({n}): {motivo}")
    print(f"\nlint_sql: {ok} bien, {mal} con error, {din} dinámicas (revisadas con NULL en cada {{}}), "
          f"{sum(omitidas.values())} literales omitidos (no son SQL)")
    return 1 if mal else 0


if __name__ == "__main__":
    sys.exit(main())
