#!/usr/bin/env python3
"""Prepara cada sentencia SQL del código contra el esquema SQLite local, sin compilar la app (Fase 4).

- Esquema: crates/docu_local/migraciones/0001 a 0004 (los disparadores de captura no hacen falta).
- Registra las mismas funciones (nombre y número de argumentos) que `docu_local::funciones` y `REGEXP`:
  aquí solo importa que existan, no su resultado.
- `prepare` detecta errores de sintaxis, tablas, columnas, funciones y destinos de ON CONFLICT; no detecta
  diferencias de semántica (fechas, UUID BLOB contra texto): esas se revisan con pruebas.

Uso: python3 -I scripts/desarrollo/lint_sql.py [archivos .rs...]   (por defecto, todo src/)
"""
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


def preparar(con, sql):
    # EXPLAIN compila la sentencia sin ejecutarla; los parámetros $n se dejan sin enlazar (valen NULL).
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
    for e in lista:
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
        if errores:
            mal += 1
            corto = " ".join(sql.split())[:170]
            print(f"{e['archivo']}:{e['linea']}: {errores[0]}\n    {corto}")
        else:
            ok += 1
    print(f"\nlint_sql: {ok} bien, {mal} con error, {din} dinámicas (revisadas con NULL en cada {{}})")
    return 1 if mal else 0


if __name__ == "__main__":
    sys.exit(main())
