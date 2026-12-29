#!/usr/bin/env bash
# Prepara un servidor central de PRUEBA (PostgreSQL 19 desechable) con el mismo esquema que el real,
# para las pruebas de punta a punta de crates/docu_local (las ignoradas) y para el CI.
#
# Uso:
#   scripts/desarrollo/servidor_de_prueba.sh <url_superusuario>
#   scripts/desarrollo/servidor_de_prueba.sh postgres://postgres:prueba@127.0.0.1:55441/postgres
#
# La URL debe ser de un superusuario (solo host, puerto, usuario y contraseña; sin codificar por %).
# Solo acepta servidores locales (127.0.0.1 o localhost): el paso 0 borra la base firma_fiscal_acd.
#
# Pasos:
#   0. Borra la base firma_fiscal_acd (si existe) y la recrea: cada ejecución parte de cero.
#   1. 01_roles_y_base.sql contra la base postgres (roles y base; DOCU_ADMIN_PW de prueba).
#   2. 00_esquema_base.sql (esquema sin datos) contra firma_fiscal_acd, como dueño docu_owner.
#   3. 02, 03, 04, 05, 06, 07, 10, 08 y 09 dos veces seguidas, para comprobar que son idempotentes.
#   4. Crea (o actualiza) los analistas de prueba analista_prueba_a y analista_prueba_b.
#   5. Imprime las líneas export para las pruebas ignoradas de docu_local.
#
# Se usa psql del sistema si existe (versión 16 o mayor); si no, `docker run --network host postgres:19 psql`.
# Requisitos: bash, y psql o docker.
set -euo pipefail

if [ $# -ne 1 ]; then
    echo "Uso: $0 <url_superusuario>" >&2
    exit 2
fi
URL="$1"
re='^postgres(ql)?://([^:/@]+)(:([^@/]*))?@([^:/]+)(:([0-9]+))?(/.*)?$'
if ! [[ "$URL" =~ $re ]]; then
    echo "La URL debe tener la forma postgres://usuario:contraseña@host:puerto/base" >&2
    exit 2
fi
USUARIO="${BASH_REMATCH[2]}"
export PGPASSWORD="${BASH_REMATCH[4]}"
HOST="${BASH_REMATCH[5]}"
PUERTO="${BASH_REMATCH[7]:-5432}"
# El paso 0 BORRA la base: solo se permite contra un servidor local (el contenedor de prueba o el servicio del CI).
case "$HOST" in
    127.0.0.1|localhost|::1) ;;
    *)
        echo "Por seguridad solo se aceptan servidores locales (127.0.0.1 o localhost), no '$HOST':" >&2
        echo "este script borra y recrea firma_fiscal_acd." >&2
        exit 2
        ;;
esac

# Contraseñas de prueba fijas (solo para servidores de prueba).
export DOCU_ADMIN_PW="prueba-admin-2026"
CONTRASENA_A="prueba-analista-a-2026"
CONTRASENA_B="prueba-analista-b-2026"

DIR="$(cd "$(dirname "$0")" && pwd)"
SQL_DIR="$(cd "$DIR/../servidor" && pwd)"
IMG="postgres:19"

if command -v psql >/dev/null 2>&1 && [ "$(psql --version | grep -o '[0-9]\+' | head -1)" -ge 16 ]; then
    MODO=local
elif command -v docker >/dev/null 2>&1; then
    MODO=docker
else
    echo "Se necesita psql (16 o mayor) o docker." >&2
    exit 1
fi

# psql_srv <base> <args...>: ejecuta psql contra el servidor de prueba.
psql_srv() {
    local base=$1; shift
    if [ "$MODO" = local ]; then
        psql -X -v ON_ERROR_STOP=1 -h "$HOST" -p "$PUERTO" -U "$USUARIO" -d "$base" "$@"
    else
        # Los scripts se montan en solo lectura en /scripts; PGPASSWORD y DOCU_ADMIN_PW llegan por entorno.
        docker run --rm -i --network host -e PGPASSWORD -e DOCU_ADMIN_PW -e PGOPTIONS \
            -v "$SQL_DIR":/scripts:ro "$IMG" \
            psql -X -v ON_ERROR_STOP=1 -h "$HOST" -p "$PUERTO" -U "$USUARIO" -d "$base" "$@"
    fi
}

# ruta_sql <archivo>: ruta del script SQL vista desde psql (local o dentro del contenedor).
ruta_sql() {
    if [ "$MODO" = local ]; then echo "$SQL_DIR/$1"; else echo "/scripts/$1"; fi
}

echo "== 0. Base de prueba desde cero (modo: $MODO)"
psql_srv postgres -c "DROP DATABASE IF EXISTS firma_fiscal_acd WITH (FORCE)"

echo "== 1. Roles y base (01)"
psql_srv postgres -f "$(ruta_sql 01_roles_y_base.sql)"

# El esquema base lo crea docu_owner (como la restauración del proyecto con --role=docu_owner).
echo "== 2. Esquema base sin datos (00)"
(export PGOPTIONS="-c role=docu_owner"; psql_srv firma_fiscal_acd -f "$(ruta_sql 00_esquema_base.sql)")

# 02–10 los aplica un superusuario, igual que en el servidor real (02 usa session_replication_role).
# client_min_messages evita el ruido de los NOTICE de «ya existe» en la segunda pasada.
for pasada in 1 2; do
    echo "== 3.$pasada Preparación, huella, metadatos, sincronización, permisos, fases, fechas de trámite, comentarios y duplicados (02–10, pasada $pasada)"
    for archivo in 02_preparar_servidor_v2.sql 03_huella_tablas.sql 04_metadatos_esquema.sql 05_funciones_sync.sql 06_permisos_tiempo_real.sql 07_fases_revision.sql 10_fechas_tramite.sql 08_comentarios.sql 09_quitar_duplicados.sql; do
        (export PGOPTIONS="-c client_min_messages=warning"; psql_srv firma_fiscal_acd -f "$(ruta_sql "$archivo")" > /dev/null)
    done
done

echo "== 4. Datos mínimos y analistas de prueba"
# Un cliente que ven ambos analistas (dos_equipos_convergen lo edita). El esquema base no trae datos.
psql_srv firma_fiscal_acd -q -c "INSERT INTO public.clientes (nombre, rfc) VALUES ('CLIENTE DE PRUEBA SYNC', 'CPR010101AAA') ON CONFLICT DO NOTHING"
crear_analista() { # crear_analista <usuario> <contraseña> <nombre>
    psql_srv firma_fiscal_acd -q <<SQL
\\set ON_ERROR_STOP on
DO \$\$
BEGIN
  IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = '$1') THEN
    CREATE ROLE $1 LOGIN;
  END IF;
END \$\$;
ALTER ROLE $1 LOGIN PASSWORD '$2';
GRANT docu_analistas TO $1;
UPDATE public.analistas SET nombre = '$3' WHERE usuario_pg = '$1';
INSERT INTO public.analistas (nombre, usuario_pg)
SELECT '$3', '$1'
 WHERE NOT EXISTS (SELECT 1 FROM public.analistas WHERE usuario_pg = '$1');
SQL
}
crear_analista analista_prueba_a "$CONTRASENA_A" "Analista de prueba A"
crear_analista analista_prueba_b "$CONTRASENA_B" "Analista de prueba B"

echo "== 5. Listo. Variables para las pruebas ignoradas:"
echo "export DOCU_PRUEBA_PG_URL=postgres://analista_prueba_a:$CONTRASENA_A@$HOST:$PUERTO/firma_fiscal_acd"
echo "export DOCU_PRUEBA_PG_URL_A=postgres://analista_prueba_a:$CONTRASENA_A@$HOST:$PUERTO/firma_fiscal_acd"
echo "export DOCU_PRUEBA_PG_URL_B=postgres://analista_prueba_b:$CONTRASENA_B@$HOST:$PUERTO/firma_fiscal_acd"
echo "export DOCU_PRUEBA_PG_ADMIN_URL=postgres://$USUARIO:$PGPASSWORD@$HOST:$PUERTO/postgres"
