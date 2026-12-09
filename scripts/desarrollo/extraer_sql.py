#!/usr/bin/env python3
"""Extrae los literales SQL del código Rust para revisarlos contra el esquema SQLite local (Fase 4).

Salida: JSON con [{archivo, linea, sql, dinamico, contexto}] (dinamico = cadena de format!, con {…} sin resolver;
contexto = hasta 300 caracteres de código justo antes del literal, para que lint_sql distinga SQL de mensajes).
`scripts/desarrollo/lint_sql.py` prepara cada sentencia contra una base temporal con el esquema local.

Uso: python3 -I scripts/desarrollo/extraer_sql.py <salida.json> [archivos .rs...]
"""
import json
import re
import sys
from pathlib import Path

INICIO = re.compile(r"^\s*(SELECT|INSERT|UPDATE|DELETE|WITH|CREATE|ALTER|DROP|LOCK|TRUNCATE|SAVEPOINT|RELEASE|PRAGMA)\b", re.I)


def literales(texto):
    i, n, linea = 0, len(texto), 1
    while i < n:
        c = texto[i]
        if c == "\n":
            linea += 1
            i += 1
        elif texto.startswith("//", i):
            j = texto.find("\n", i)
            i = n if j < 0 else j
        elif texto.startswith("/*", i):
            j = texto.find("*/", i)
            j = n if j < 0 else j + 2
            linea += texto.count("\n", i, j)
            i = j
        elif c in "rb" and re.match(r'b?r(#*)"', texto[i:]) and (i == 0 or not (texto[i - 1].isalnum() or texto[i - 1] == "_")):
            m = re.match(r'b?r(#*)"', texto[i:])
            fin = '"' + m.group(1)
            ini = i + len(m.group(0))
            j = texto.find(fin, ini)
            j = n if j < 0 else j
            yield linea, texto[ini:j], texto[max(0, i - 300):i]
            linea += texto.count("\n", i, j)
            i = j + len(fin)
        elif c == "'" :
            # carácter o lifetime
            m = re.match(r"'(\\.|[^\\'])'", texto[i:])
            i += len(m.group(0)) if m else 1
        elif c == '"':
            j, buf, ini_linea = i + 1, [], linea
            while j < n and texto[j] != '"':
                if texto[j] == "\\":
                    s = texto[j + 1]
                    if s == "\n":
                        j += 2
                        linea += 1
                        while j < n and texto[j] in " \t\n\r":
                            if texto[j] == "\n":
                                linea += 1
                            j += 1
                        continue
                    buf.append({"n": "\n", "t": "\t", "r": "\r", "0": "\0"}.get(s, s))
                    j += 2
                else:
                    if texto[j] == "\n":
                        linea += 1
                    buf.append(texto[j])
                    j += 1
            yield ini_linea, "".join(buf), texto[max(0, i - 300):i]
            i = j + 1
        else:
            i += 1


def main():
    salida = sys.argv[1]
    archivos = sys.argv[2:] or [str(p) for p in Path("src").rglob("*.rs")]
    res = []
    for a in sorted(archivos):
        texto = Path(a).read_text(encoding="utf-8")
        for linea, s, antes in literales(texto):
            if not INICIO.match(s):
                continue
            dinamico = bool(re.search(r"format!\s*\(\s*$|format!\(\s*r?#*$|write!\(|concat!\(", antes.rstrip())) or bool(
                re.search(r"\{[a-z_0-9:.?]*\}", s)
            )
            res.append({"archivo": a, "linea": linea, "sql": s, "dinamico": dinamico, "contexto": antes})
    Path(salida).write_text(json.dumps(res, ensure_ascii=False, indent=1), encoding="utf-8")
    print(f"{len(res)} sentencias ({sum(r['dinamico'] for r in res)} dinámicas) en {salida}")


if __name__ == "__main__":
    main()
