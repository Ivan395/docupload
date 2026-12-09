#!/usr/bin/env bash
# Abre la base local de DocUpload (SQLite cifrado con SQLCipher) en modo SOLO LECTURA.
#
# La llave no se escribe en ningún lado: se toma del llavero de la sesión (el mismo que usa la app) y se deriva
# igual que en docu_local (HKDF-SHA256 de la llave de datos con la etiqueta "docupload-v2-sqlite").
#
# Requisitos (Fedora):  sudo dnf install sqlcipher libsecret
#
# Uso:
#   ver_base_local.sh                      consola interactiva (.tables, .schema clientes, SELECT …; .quit para salir)
#   ver_base_local.sh -c "SELECT …"        ejecuta una consulta y termina
#   ver_base_local.sh --resumen            cuenta las filas de cada tabla
#   ver_base_local.sh --exportar copia.db  copia SIN CIFRAR para abrirla con DBeaver o DB Browser (¡bórrala al terminar!)
#
# Otra carpeta de perfil: DOCU_PERFIL=/ruta/al/perfil ver_base_local.sh
set -euo pipefail

PERFIL="${DOCU_PERFIL:-${XDG_DATA_HOME:-$HOME/.local/share}/docu_ffacd}"
BASE="$PERFIL/db/docupload.db"

falla() { echo "Error: $*" >&2; exit 1; }

command -v sqlcipher >/dev/null || falla "falta sqlcipher. Instálalo con: sudo dnf install sqlcipher"
command -v secret-tool >/dev/null || falla "falta secret-tool. Instálalo con: sudo dnf install libsecret"
[[ -f "$BASE" ]] || falla "no existe la base $BASE (abre DocUpload una vez para crearla)"

# Mismo identificador que RutasPerfil::id_llavero: SHA-256 de la ruta canónica del perfil, 24 caracteres.
RAIZ=$(realpath "$PERFIL")
ID="perfil-$(printf '%s' "$RAIZ" | sha256sum | cut -c1-24)"
DEK=$(secret-tool lookup service DocUpload username "$ID" 2>/dev/null || true)
[[ ${#DEK} -eq 64 ]] || falla "el llavero de la sesión no tiene la llave de este perfil ($ID). Abre DocUpload una vez en esta sesión."

# HKDF-SHA256 sin sal (32 bytes): la llave cruda que recibe SQLCipher.
LLAVE=$(printf '%s' "$DEK" | python3 -I -c '
import sys, hmac, hashlib
ikm = bytes.fromhex(sys.stdin.read().strip())
prk = hmac.new(b"\0" * 32, ikm, hashlib.sha256).digest()
print(hmac.new(prk, b"docupload-v2-sqlite\x01", hashlib.sha256).hexdigest().upper())')
unset DEK

# La llave va en un archivo de arranque privado (no en la línea de comandos, que ve cualquier usuario con ps).
umask 077
INICIO=$(mktemp "${XDG_RUNTIME_DIR:-/tmp}/docu_base.XXXXXX")
# writable_schema: el sqlcipher de Fedora (SQLite 3.39) no entiende algunos triggers de la app (UPDATE … AS t … FROM,
# de SQLite 3.4x) y sin esto se niega a leer toda la base. Con la base abierta en solo lectura no se puede escribir.
cat >"$INICIO" <<EOF
.bail on
.output /dev/null
PRAGMA key = "x'$LLAVE'";
PRAGMA writable_schema = ON;
SELECT count(*) FROM sqlite_master;
.output stdout
.bail off
.headers on
.mode box
EOF
# Exportar: la copia nueva es la base principal (sin cifrar) y la cifrada se adjunta en solo lectura.
EXPORTAR=$(mktemp "${XDG_RUNTIME_DIR:-/tmp}/docu_exp.XXXXXX")
trap 'rm -f "$INICIO" "$EXPORTAR"' EXIT
cat >"$EXPORTAR" <<EOF
.bail on
.output /dev/null
PRAGMA writable_schema = ON;
ATTACH DATABASE 'file:$BASE?mode=ro' AS cifrada KEY "x'$LLAVE'";
SELECT sqlcipher_export('main', 'cifrada');
DELETE FROM main.sqlite_schema WHERE type = 'trigger';
DETACH DATABASE cifrada;
EOF
unset LLAVE

abrir() { sqlcipher -readonly -init "$INICIO" "$BASE" "$@" 2> >(grep -v "^-- Loading resources" >&2); }

case "${1:-}" in
  "")
    echo "Base: $BASE (solo lectura). Escribe .tables para ver las tablas y .quit para salir."
    abrir
    ;;
  -c)
    [[ -n "${2:-}" ]] || falla "falta la consulta: ver_base_local.sh -c \"SELECT …\""
    abrir "$2"
    ;;
  --resumen)
    tablas=$(abrir -cmd ".mode list" -cmd ".headers off" "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
    [[ -n "$tablas" ]] || falla "no se pudieron leer las tablas"
    consulta=$(for t in $tablas; do printf "SELECT '%s' AS tabla, count(*) AS filas FROM \"%s\" UNION ALL " "$t" "$t"; done)
    abrir "${consulta% UNION ALL } ORDER BY filas DESC;"
    ;;
  --exportar)
    destino="${2:-}"
    [[ -n "$destino" ]] || falla "falta el archivo de destino: ver_base_local.sh --exportar copia.db"
    [[ ! -e "$destino" ]] || falla "$destino ya existe; elige otro nombre"
    (umask 077; sqlcipher -batch -init "$EXPORTAR" "$destino" ".quit" 2> >(grep -v "^-- Loading resources" >&2)) \
      || { rm -f "$destino"; falla "no se pudo exportar"; }
    chmod 600 "$destino"
    echo "Copia sin cifrar: $destino (sin triggers: es solo para consultar)"
    echo "Contiene datos personales de los trabajadores: no la compartas y bórrala al terminar (rm \"$destino\")."
    ;;
  -h|--ayuda|--help)
    sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'
    ;;
  *)
    falla "opción desconocida: $1 (usa --ayuda)"
    ;;
esac
