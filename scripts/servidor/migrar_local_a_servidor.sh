#!/usr/bin/env bash
# Copia la base y el bucket locales (PostgreSQL 18 + RustFS en Docker) al servidor central
# (PostgreSQL 19 + RustFS) y prepara el servidor para la sincronización de dos vías.
#
# Variables requeridas: se toman de credenciales.env (raíz del proyecto, no versionado) o del entorno:
#   LOCAL_PGPASSWORD    contraseña del PostgreSQL local (usuario LOCAL_PGUSER)
#   REMOTO_PGPASSWORD   contraseña del superusuario del servidor (usuario REMOTO_PGUSER)
#   DOCU_ADMIN_PW       contraseña inicial de docu_admin_temporal
#   RUSTFS_LOCAL_KEY / RUSTFS_LOCAL_SECRET     credenciales del RustFS local
#   RUSTFS_REMOTO_KEY / RUSTFS_REMOTO_SECRET   credenciales del RustFS del servidor
# Opcionales: REMOTO_HOST, REMOTO_PGPORT, LOCAL_PGUSER, REMOTO_PGUSER, RESPALDO_DIR,
#             SOLO_BD=1 (omite RustFS; para ensayos).
#             REEMPLAZAR=1 vuelve a copiar todo encima de una copia anterior. Solo se permite si
#             public.sync_cambios está vacía, es decir, si nadie ha escrito en el servidor desde la copia.
#
# Se niega a continuar si la base remota ya contiene clientes (evita pisar datos reales).
set -euo pipefail

REMOTO_HOST="${REMOTO_HOST:-angelivan395-himalayas.nord}"
REMOTO_PGPORT="${REMOTO_PGPORT:-5432}"
SOLO_BD="${SOLO_BD:-0}"
REEMPLAZAR="${REEMPLAZAR:-0}"
LOCAL_PGUSER="${LOCAL_PGUSER:-ivan395}"
REMOTO_PGUSER="${REMOTO_PGUSER:-ivan395}"
RESPALDO_DIR="${RESPALDO_DIR:-$HOME/respaldos_docupload/$(date +%F)}"
DIR="$(cd "$(dirname "$0")" && pwd)"
# Credenciales: si existe credenciales.env en la raíz del proyecto (no versionado), se cargan de ahí.
CRED="$DIR/../../credenciales.env"
if [ -f "$CRED" ]; then set -a; . "$CRED"; set +a; fi
IMG="postgres:19"

: "${LOCAL_PGPASSWORD:?falta}" "${REMOTO_PGPASSWORD:?falta}" "${DOCU_ADMIN_PW:?falta}"
if [ "$SOLO_BD" != 1 ]; then
    : "${RUSTFS_LOCAL_KEY:?falta}" "${RUSTFS_LOCAL_SECRET:?falta}" "${RUSTFS_REMOTO_KEY:?falta}" "${RUSTFS_REMOTO_SECRET:?falta}"
fi

mkdir -p "$RESPALDO_DIR"; chmod 700 "$RESPALDO_DIR"

pg() { # pg <local|remoto> <base> <args psql...>
    local lado=$1 base=$2; shift 2
    local host user pw port=5432
    if [ "$lado" = local ]; then host=127.0.0.1; user=$LOCAL_PGUSER; pw=$LOCAL_PGPASSWORD
    else host=$REMOTO_HOST; user=$REMOTO_PGUSER; pw=$REMOTO_PGPASSWORD; port=$REMOTO_PGPORT; fi
    docker run --rm -i --network host -e PGPASSWORD="$pw" -e DOCU_ADMIN_PW="$DOCU_ADMIN_PW" \
        -v "$DIR":/scripts:ro -v "$RESPALDO_DIR":/respaldo "$IMG" \
        psql -h "$host" -p "$port" -U "$user" -d "$base" -X "$@"
}

s3() { # s3 <args rclone...> ; remotos L: y R:
    RCLONE_CONFIG_L_TYPE=s3 RCLONE_CONFIG_L_PROVIDER=Other RCLONE_CONFIG_L_ENDPOINT=http://127.0.0.1:9000 \
    RCLONE_CONFIG_L_ACCESS_KEY_ID="$RUSTFS_LOCAL_KEY" RCLONE_CONFIG_L_SECRET_ACCESS_KEY="$RUSTFS_LOCAL_SECRET" \
    RCLONE_CONFIG_L_FORCE_PATH_STYLE=true RCLONE_CONFIG_L_REGION=us-east-1 \
    RCLONE_CONFIG_R_TYPE=s3 RCLONE_CONFIG_R_PROVIDER=Other RCLONE_CONFIG_R_ENDPOINT="http://$REMOTO_HOST:9000" \
    RCLONE_CONFIG_R_ACCESS_KEY_ID="$RUSTFS_REMOTO_KEY" RCLONE_CONFIG_R_SECRET_ACCESS_KEY="$RUSTFS_REMOTO_SECRET" \
    RCLONE_CONFIG_R_FORCE_PATH_STYLE=true RCLONE_CONFIG_R_REGION=us-east-1 \
    rclone "$@"
}

echo "== 0. Seguridad: la base remota no debe tener datos"
existe=$(pg remoto postgres -Atc "select count(*) from pg_database where datname='firma_fiscal_acd'")
if [ "$existe" = 1 ]; then
    n=$(pg remoto firma_fiscal_acd -Atc "select count(*) from public.clientes" 2>/dev/null || echo 0)
    if [ "$n" != 0 ]; then
        if [ "$REEMPLAZAR" != 1 ]; then echo "La base remota ya tiene $n clientes. Abortando (usa REEMPLAZAR=1 para recopiar)."; exit 1; fi
        cambios=$(pg remoto firma_fiscal_acd -Atc "select count(*) from public.sync_cambios" 2>/dev/null || echo 0)
        if [ "$cambios" != 0 ]; then echo "Hay $cambios cambios hechos en el servidor desde la copia. No se reemplaza. Abortando."; exit 1; fi
        echo "Reemplazando la copia anterior (sin cambios en el servidor desde entonces)."
        pg remoto postgres -c "DROP DATABASE firma_fiscal_acd WITH (FORCE)"
    fi
fi

echo "== 1. Respaldo local"
docker run --rm --network host -u "$(id -u):$(id -g)" -e PGPASSWORD="$LOCAL_PGPASSWORD" -v "$RESPALDO_DIR":/respaldo "$IMG" \
    pg_dump -h 127.0.0.1 -U "$LOCAL_PGUSER" -d firma_fiscal_acd -Fc -f /respaldo/firma_fiscal_acd_local.dump
[ "$SOLO_BD" = 1 ] || s3 copy L:correciones "$RESPALDO_DIR/rustfs_correciones"
chmod -R go-rwx "$RESPALDO_DIR"

echo "== 2. Roles y base remota"
pg remoto postgres -f /scripts/01_roles_y_base.sql

echo "== 3. Restauración en el servidor (dueño docu_owner)"
docker run --rm --network host -e PGPASSWORD="$REMOTO_PGPASSWORD" -v "$RESPALDO_DIR":/respaldo:ro "$IMG" \
    pg_restore -h "$REMOTO_HOST" -p "$REMOTO_PGPORT" -U "$REMOTO_PGUSER" -d firma_fiscal_acd --no-owner --no-acl --role=docu_owner \
    --exit-on-error /respaldo/firma_fiscal_acd_local.dump

echo "== 4. Verificación de datos (conteo + MD5 por tabla)"
pg local firma_fiscal_acd -f /scripts/03_huella_tablas.sql > "$RESPALDO_DIR/huella_local.txt"
pg remoto firma_fiscal_acd -f /scripts/03_huella_tablas.sql > "$RESPALDO_DIR/huella_remoto.txt"
diff "$RESPALDO_DIR/huella_local.txt" "$RESPALDO_DIR/huella_remoto.txt" && echo "Datos idénticos."

echo "== 5. Archivos al RustFS del servidor"
if [ "$SOLO_BD" = 1 ]; then echo "(omitido: SOLO_BD=1)"; else
    if [ "$REEMPLAZAR" = 1 ]; then s3 sync L:correciones R:correciones; else s3 copy L:correciones R:correciones; fi
    s3 check L:correciones R:correciones --one-way
fi

echo "== 6. Preparación del servidor"
pg remoto firma_fiscal_acd -f /scripts/02_preparar_servidor_v2.sql
echo "Listo."
