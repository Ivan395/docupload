#!/usr/bin/env bash
# Da de alta (o restablece) a un analista en el servidor central y genera su archivo de conexión
# conexion_docu_<usuario>.json, que se entrega al analista por un canal privado (nunca por el repositorio
# ni dentro del instalador).
#
# Uso:
#   ./nuevo_analista.sh <usuario> "<Nombre del analista>"
#     <usuario>  letras minúsculas, dígitos y '_'; el rol de PostgreSQL será analista_<usuario>.
#     <Nombre>   nombre en la tabla analistas (se enlaza si ya existe, sin distinguir mayúsculas; si no, se crea).
#
# Variables (de credenciales.env en la raíz del proyecto, no versionado, o del entorno):
#   DOCU_ADMIN_USER / DOCU_ADMIN_PW            administrador temporal (no superusuario)
#   RUSTFS_REMOTO_KEY / RUSTFS_REMOTO_SECRET   credencial de servicio de RustFS (una por equipo, D33)
# Opcionales: REMOTO_HOST, REMOTO_PGPORT, RUSTFS_ENDPOINT, SALIDA_DIR (carpeta del archivo generado),
#             ARCHIVO_SALIDA (ruta completa; por defecto $SALIDA_DIR/conexion_docu_<usuario>.json),
#             RESTABLECER=1 (si el rol ya existe, le asigna una contraseña nueva; sin esto, se niega),
#             NOMBRE_ACTUAL="<nombre>" (enlaza la fila de analistas que hoy se llama así y la renombra a <Nombre>),
#             DOCU_CONTRASENA_MAESTRA (D2: si está, el archivo es versión 2 y la incluye; así el equipo no la pide).
#
# La contraseña nueva se genera aquí, viaja a psql solo por variable de entorno y queda únicamente en el
# archivo generado (permisos 600).
set -euo pipefail

if [ $# -ne 2 ]; then
    echo "Uso: $0 <usuario> \"<Nombre del analista>\"" >&2
    exit 2
fi
USUARIO="$1"
NOMBRE="$2"
if ! [[ "$USUARIO" =~ ^[a-z][a-z0-9_]{0,40}$ ]]; then
    echo "El usuario debe empezar con letra y tener solo minúsculas, dígitos o '_' (máx. 41)." >&2
    exit 2
fi
if [ -z "${NOMBRE// }" ]; then
    echo "El nombre del analista no puede ir vacío." >&2
    exit 2
fi

DIR="$(cd "$(dirname "$0")" && pwd)"
CRED="$DIR/../../credenciales.env"
if [ -f "$CRED" ]; then set -a; . "$CRED"; set +a; fi

REMOTO_HOST="${REMOTO_HOST:-angelivan395-himalayas.nord}"
REMOTO_PGPORT="${REMOTO_PGPORT:-5432}"
RUSTFS_ENDPOINT="${RUSTFS_ENDPOINT:-http://$REMOTO_HOST:9000}"
SALIDA_DIR="${SALIDA_DIR:-$HOME/conexiones_docupload}"
RESTABLECER="${RESTABLECER:-0}"
NOMBRE_ACTUAL="${NOMBRE_ACTUAL:-$NOMBRE}"
ROL="analista_$USUARIO"
IMG="postgres:19"

: "${DOCU_ADMIN_USER:?falta}" "${DOCU_ADMIN_PW:?falta}" "${RUSTFS_REMOTO_KEY:?falta}" "${RUSTFS_REMOTO_SECRET:?falta}"

NUEVO_PW="$(openssl rand -base64 48 | tr -dc 'A-Za-z0-9' | head -c 32)"
export NUEVO_PW NOMBRE NOMBRE_ACTUAL ROL RESTABLECER

psql_admin() {
    # Las contraseñas y el nombre pasan como variables de entorno (-e VAR sin valor): no aparecen en `ps`.
    PGPASSWORD="$DOCU_ADMIN_PW" docker run --rm -i --network host \
        -e PGPASSWORD -e NUEVO_PW -e NOMBRE -e NOMBRE_ACTUAL -e ROL -e RESTABLECER "$IMG" \
        psql -h "$REMOTO_HOST" -p "$REMOTO_PGPORT" -U "$DOCU_ADMIN_USER" -d firma_fiscal_acd -X -q -At "$@"
}

psql_admin <<'SQL'
\set ON_ERROR_STOP on
\getenv nuevo_pw NUEVO_PW
\getenv nombre NOMBRE
\getenv nombre_actual NOMBRE_ACTUAL
\getenv rol ROL
\getenv restablecer RESTABLECER
BEGIN;
SELECT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = :'rol') AS rol_existe \gset
\if :rol_existe
  \if :restablecer
    SELECT format('ALTER ROLE %I LOGIN PASSWORD %L', :'rol', :'nuevo_pw') \gexec
  \else
    DO $$ BEGIN RAISE EXCEPTION 'El rol ya existe. Usa RESTABLECER=1 para asignarle una contraseña nueva.'; END $$;
  \endif
\else
  SELECT format('CREATE ROLE %I LOGIN PASSWORD %L', :'rol', :'nuevo_pw') \gexec
\endif
SELECT format('GRANT docu_analistas TO %I', :'rol') \gexec

-- Enlace con la tabla analistas (sin distinguir mayúsculas ni espacios de más). Con NOMBRE_ACTUAL se
-- enlaza la fila que hoy tiene ese nombre y se renombra.
UPDATE public.analistas SET usuario_pg = NULL
 WHERE usuario_pg = :'rol' AND upper(btrim(nombre)) <> upper(btrim(:'nombre_actual'));
UPDATE public.analistas SET usuario_pg = :'rol', nombre = btrim(:'nombre')
 WHERE upper(btrim(nombre)) = upper(btrim(:'nombre_actual'));
INSERT INTO public.analistas (nombre, usuario_pg)
SELECT btrim(:'nombre'), :'rol'
 WHERE NOT EXISTS (SELECT 1 FROM public.analistas WHERE upper(btrim(nombre)) = upper(btrim(:'nombre')));
COMMIT;
SQL

mkdir -p "$SALIDA_DIR"; chmod 700 "$SALIDA_DIR"
SALIDA="${ARCHIVO_SALIDA:-$SALIDA_DIR/conexion_docu_$USUARIO.json}"
mkdir -p "$(dirname "$SALIDA")"
umask 077
VERSION_ARCHIVO=1
[ -n "${DOCU_CONTRASENA_MAESTRA:-}" ] && VERSION_ARCHIVO=2
jq -n \
    --argjson version "$VERSION_ARCHIVO" --arg maestra "${DOCU_CONTRASENA_MAESTRA:-}" \
    --arg analista "$NOMBRE" --arg host "$REMOTO_HOST" --argjson port "$REMOTO_PGPORT" \
    --arg user "$ROL" --arg password "$NUEVO_PW" \
    --arg endpoint "$RUSTFS_ENDPOINT" --arg ak "$RUSTFS_REMOTO_KEY" --arg sk "$RUSTFS_REMOTO_SECRET" \
    '{formato: "docupload-conexion", version: $version, analista: $analista}
     + (if $maestra != "" then {contrasena_maestra: $maestra} else {} end)
     + {
      postgres: {host: $host, port: $port, database: "firma_fiscal_acd", user: $user,
                 password: $password, ssl_mode: "disable"},
      rustfs: {endpoint: $endpoint, access_key: $ak, secret_key: $sk, bucket: "correciones"}}' > "$SALIDA"
chmod 600 "$SALIDA"

echo "Analista listo: rol $ROL enlazado a «$NOMBRE»."
echo "Archivo de conexión: $SALIDA"
echo "Entrégalo por un canal privado. Al instalar, colócalo junto al instalador o en Descargas/Escritorio;"
echo "la app lo importa sola en el primer arranque (o: docu_ffacd --importar-conexion <archivo>)."
