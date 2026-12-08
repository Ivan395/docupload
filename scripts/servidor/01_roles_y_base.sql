-- Servidor central DocUpload — paso 1: roles y base de datos.
-- Ejecutar con un superusuario contra la base "postgres":
--   DOCU_ADMIN_PW='...' psql -h <host> -U <superusuario> -d postgres -f 01_roles_y_base.sql
-- Idempotente: no recrea lo que ya existe. La contraseña se lee de la variable de entorno DOCU_ADMIN_PW.
\set ON_ERROR_STOP on
\getenv admin_pw DOCU_ADMIN_PW

-- Dueño de todos los objetos de la base (sin login ni superusuario).
SELECT 'CREATE ROLE docu_owner NOLOGIN'
WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'docu_owner') \gexec

-- Grupo de los analistas: solo lectura y, más adelante, EXECUTE de las funciones de sincronización.
SELECT 'CREATE ROLE docu_analistas NOLOGIN'
WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'docu_analistas') \gexec

-- Administrador temporal: prepara el servidor y da de alta analistas. Vence el 2027-01-31.
SELECT format('CREATE ROLE docu_admin_temporal LOGIN CREATEROLE PASSWORD %L VALID UNTIL %L', :'admin_pw', '2027-01-31')
WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'docu_admin_temporal') \gexec

-- Puede actuar como dueño de los objetos, pero no como superusuario.
GRANT docu_owner TO docu_admin_temporal WITH INHERIT TRUE, SET TRUE;
-- Puede agregar o quitar analistas del grupo, sin heredar sus permisos.
GRANT docu_analistas TO docu_admin_temporal WITH ADMIN OPTION, INHERIT FALSE, SET FALSE;

SELECT 'CREATE DATABASE firma_fiscal_acd OWNER docu_owner TEMPLATE template0 ENCODING ''UTF8'' LOCALE ''en_US.utf8'''
WHERE NOT EXISTS (SELECT 1 FROM pg_database WHERE datname = 'firma_fiscal_acd') \gexec

-- Solo se conectan los roles autorizados.
REVOKE CONNECT, TEMPORARY ON DATABASE firma_fiscal_acd FROM PUBLIC;
GRANT CONNECT ON DATABASE firma_fiscal_acd TO docu_owner, docu_analistas, docu_admin_temporal;
