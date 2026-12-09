# Análisis de migración a operación 100 % local (SQLite cifrado + bóveda cifrada) con sincronización horaria de dos vías a PostgreSQL y RustFS

> **Versión 2 — 2026-12-07.** Reemplaza la versión 1 (generada con Gemini). Incorpora las tres rondas de decisiones del usuario, corrige los fallos de lógica detectados en la v1 (sección 16) y verifica las cifras contra el código de `v0.6.2`. Agrega D36 (creación automática de la base, 12.2).
>
> Las credenciales (contraseñas, llaves) **nunca** se escriben en este documento: es un archivo del repositorio.

---

## 1. Resumen ejecutivo

DocUpload dejará de depender de PostgreSQL y RustFS para trabajar. Cada equipo tendrá:

- Una **base SQLite cifrada** (motor `sqlx`) con **la copia completa** de la información de todos los analistas.
- Una **bóveda local cifrada** con todos los archivos (cédulas, nóminas, entregables Excel), con nombres ofuscados.
- **Logs cifrados**, que se leen con un comando.

Un **servicio del sistema** sincroniza cada hora, **en las dos direcciones**, contra el servidor propio del usuario (PostgreSQL 19 + RustFS, accesibles por VPN):

- **Subida:** cambios locales → servidor.
- **Bajada:** cambios de otros analistas → equipo.
- **Conflictos:** se resuelven **campo por campo** (gana el más reciente) y se avisa al dueño de la revisión con el detalle de qué cambió.
- **Duplicados:** registros que dos equipos crearon por separado con la misma clave natural (mismo RFC, NSS, nombre...) se **fusionan automáticamente**.

Hoy cada equipo tiene **su propio PostgreSQL y su propio RustFS locales** (`127.0.0.1`). La migración consolida primero las dos bases y los dos buckets en el servidor, y después cada equipo descarga todo.

---

## 2. Decisiones del usuario (fuente de verdad)

| # | Tema | Decisión |
|---|---|---|
| D1 | Protección | Cifrado real en reposo + permisos restrictivos del sistema operativo |
| D2 | Contraseña maestra | Fija, la define el administrador, **la misma en todos los equipos**. Se guarda protegida en el equipo; no se pide al abrir la app |
| D3 | Olvido de contraseña | Se recupera rehidratando desde el servidor |
| D4 | Carpeta de archivos | Bóveda cifrada archivo por archivo, nombres ofuscados por UUID |
| D5 | Ubicación de datos | Directorio de datos por usuario del sistema operativo (`data_dir()`); el portable guarda junto al ejecutable |
| D6 | Equipos compartidos | Raro; si ocurre, **cada analista usa su propia cuenta del sistema operativo** |
| D7 | Analistas | 2 actualmente; cada uno es dueño de revisiones distintas; **un mismo RP puede tener revisiones de los dos** |
| D8 | Lectura | B puede ver **en solo lectura** las revisiones de A sin pedir permiso |
| D9 | Edición ajena | B pide permiso temporal (el dueño fija la duración al aprobar) o transferencia permanente. **A sigue editando** durante el permiso y recibe los cambios de B. Los cambios hechos con permiso vigente se aceptan aunque se suban después de que venza |
| D10 | Conflictos | Gana el más reciente, **por campo**, con alerta detallada al dueño. Los borrados lógicos y físicos se replican |
| D11 | Duplicados | Mismo cliente (RFC), empleado (NSS) u otra clave natural con IDs distintos → **fusión automática**. Sin RFC → se fusiona **por nombre** |
| D12 | Cédulas y nóminas de un RP compartido | Cualquiera de los dos analistas puede cargarlas o borrarlas, **con alerta al otro analista** |
| D13 | Catálogos | Los administra el servidor y los bajan los equipos. Los que la app crea al cargar se **crean localmente y se fusionan en el servidor** |
| D14 | Llaves | **UUIDv7 como llave primaria también en SQLite**; cada tabla con `inserted_at` y `updated_at` |
| D15 | Motor | **`sqlx` obligatorio** |
| D16 | Sincronización | Cada hora, **siempre** (servicio del sistema, aun sin sesión). Si no hay red, se acumula y se reintenta cada hora indefinidamente |
| D17 | Interfaz de sync | Ninguna, salvo **aviso después de 2 días sin sincronizar**. Log propio de sincronización |
| D18 | Instalación | Se aceptan permisos de administrador y el instalador `.pkg` en macOS. AppImage y portable solo sincronizan con la sesión iniciada |
| D19 | Servidor | Propio, **PostgreSQL 19** + **RustFS**, por **VPN**: host `angelivan395-himalayas.nord`, puertos por defecto (5432 y 9000) |
| D20 | Usuarios del servidor | **Un usuario de PostgreSQL por analista**, sin permisos para desactivar triggers ni crear esquemas. Solo el administrador o desarrollador crean usuarios; los analistas pueden cambiar su contraseña |
| D21 | Administrador | Usuario administrador **temporal** para preparar el servidor; usuario y contraseña cambiables cuando se quiera |
| D22 | RustFS remoto | Archivos **en claro**, preservando la jerarquía `<Cliente>/<RP>/<Revisión>/<Subcarpeta>/...` |
| D23 | Archivos locales | Los ya sincronizados **permanecen siempre** en local (limpieza en un programa futuro) |
| D24 | Excel | Se guardan cifrados; **"Guardar como..."** genera la copia en claro para entregar |
| D25 | Logs | Log general y log de sincronización **cifrados**; se leen con un comando que los descifra |
| D26 | Historial | `revision_history` **de todas las tablas**, solo en el servidor |
| D27 | Mantenimiento | Las herramientas siguen en local, pero **requieren internet y un candado en el servidor** |
| D28 | Migración | Fusionar las 2 bases locales actuales en el servidor; cada equipo baja todo. Ambos migran el mismo día, pero debe funcionar si uno migra después |
| D29 | Externos | SAT (SOAP) y actualizador siguen funcionando cuando haya internet. Nada más lee el PostgreSQL central |
| D30 | Volumen | 5–15 clientes, más de 100 empleados por empresa, cédulas mensuales y bimestrales (12–18 PDF por RP al año) |

---

## 3. Situación actual (verificada en el código de v0.6.2)

### 3.1 Despliegue

- `db_config.json` apunta a `127.0.0.1:5432` con `sslmode=disable`, y `src/rustfs.rs:13` fija RustFS en `http://127.0.0.1:9000` (credenciales fijas en el código, bucket `correciones`). En la práctica, **toda la información está en el equipo del dueño** (PostgreSQL 18 y RustFS en Docker); los analistas no tienen datos. El 2026-12-07 se copió al servidor central (sección 17).
- Las claves de RustFS usan nombres mutables: `Cliente/RP/Revisión/{Cedulas_de_cuotas|Nominas|Entregables}/...`, con `Trash/` y `.staging_<lote>/`.

### 3.2 Base de datos

- `src/db/`: 36 archivos, 28 847 líneas (25 020 sin contar pruebas). Unas 570 llamadas SQL de producción y 130 en pruebas.
- **41 tablas** en `public` (la v1 decía 39). Incluye `migraciones_aplicadas` (no se sincroniza) y `empleados_duplicados_descartados` (creada en `duplicados_empleados.rs`).
- Todas las llaves primarias son `uuid DEFAULT uuidv7()`. Ninguna tabla tiene `updated_at`. Hay 115 `DELETE FROM` físicos y 63 `ON DELETE CASCADE`.
- **Triggers:** 5 funciones PL/pgSQL y 11 triggers:
  - `clean_and_uppercase_entity_fields` (empleados, clientes, registros_patronales, registros_obras, revisiones).
  - `normalizar_rp_obra` (registros_obras).
  - `check_reportes_detalles_liquidaciones_tope_dias` (~200 líneas).
  - `log_revision_history`. El código actual solo lo declara para 4 catálogos (`schema.rs:1147-1165`), pero **la base real tiene 33 tablas de historial con su trigger**, creadas por versiones anteriores. Faltaban 8 (`analistas`, `archivos_cedulas`, `empleados_duplicados_descartados`, `empleados_nss_equivalencias`, `exportaciones_reportes`, `reportes_cambios`, `respaldo_depuracion`, `subdelegacion`); se agregaron en el servidor (sección 17).
- La app **crea filas de catálogo mientras carga archivos**: `conceptos` y `tipos_conceptos` (`nominas.rs`), `tipos_personas` y `clasificaciones_clientes` (`cedulas.rs`), `clasificaciones_registros_patronales` (`catalogos.rs`). El calendario permite agregar y borrar días inhábiles (`calendario.rs`).
- `cfdis`, `contratos`, `conceptos_cfdis` y `lista_conceptos_cfdis` **no son catálogos**: son datos de cada nómina.
- **El recálculo de reportes borra y vuelve a insertar**: `sync_reportes_liquidaciones_for_revision_tx` (8 llamadas) recrea `reportes_detalles_liquidaciones` con UUID nuevos (`reporte_liquidaciones.rs:910-1213`).
- Hay concurrencia de escritura: `save_nominas_concurrent` (`nominas.rs:841`) usa `par_iter` y un pool de 16 a 32 conexiones.
- **Redondeo exacto:** `prorrateo.rs` usa `rust_decimal` para reproducir `ROUND(numeric, 2)` de PostgreSQL (unas 40 conversiones `::numeric` en SQL).

### 3.3 SQL propio de PostgreSQL a traducir

| Construcción | Usos | En SQLite |
|---|---|---|
| Prefijo `public.` | ~1 770 | Se elimina |
| `= ANY($1)` (arreglos) | 73 | `IN (...)` con `QueryBuilder` o `json_each(?)` |
| Conversiones `::uuid/::text/::int/...` | ~500 | Se quitan o se cambian por `CAST` |
| `BTRIM` | 96 | `TRIM` |
| `~*` y `regexp_replace` | 43 | `REGEXP` de sqlx (feature `regexp`) o lógica en Rust |
| `jsonb_*`, `to_jsonb` | ~26 | `json_object/json_group_array`, o mejor `serde_json` en Rust |
| `JOIN LATERAL` | 10 | No existe: subconsulta correlacionada, CTE con `ROW_NUMBER()` o Rust |
| `DISTINCT ON` | 7 | `ROW_NUMBER() OVER (PARTITION BY ...) = 1` |
| `ON CONFLICT ON CONSTRAINT nombre` | 5 | `ON CONFLICT (columnas)` |
| `UNIQUE NULLS NOT DISTINCT` | 3 | Índice único sobre `COALESCE(...)` |
| `FOR UPDATE` / `LOCK TABLE` | 5 | `BEGIN IMMEDIATE` (un solo escritor) |
| `DELETE ... USING` | ~5 | `DELETE ... WHERE EXISTS (...)` |
| `to_char`, `date_trunc`, `make_date`, `interval` | ~80 | `strftime/date/julianday` o `chrono` |
| `ROUND(x::numeric, 2)` | ~40 | **Redondeo en Rust con `rust_decimal`** (SQLite usa `REAL`) |
| `information_schema`, `pg_constraint`, `pg_indexes` | ~25 | `pragma_table_info`, `sqlite_master` |
| `UPPER`, `ILIKE` con Ñ y acentos | — | SQLite solo maneja ASCII: normalizar en Rust y usar columna normalizada para búsquedas |
| `char(N)` | — | PostgreSQL rellena con espacios; en SQLite se guarda recortado |

### 3.4 Datos en claro en el disco (todos deben quedar cifrados)

- Caché `temp_dir()/docu_ffacd_rustfs_cache` (`main.rs:2090`).
- Directorios temporales donde se descomprimen ZIP y RAR (`main.rs:1239, 1446, 2049`).
- Excel generados en `current_dir()/output` (`reporte_view_logic.rs:2048`). En una instalación en Program Files esa ruta además falla.
- El log general, que contiene nombres, NSS y RFC.

---

## 4. Arquitectura objetivo

```mermaid
flowchart TD
    subgraph Equipo["Equipo del analista (Windows / macOS / Linux)"]
        UI["App DocUpload (Slint)"]
        DB[("SQLite cifrado<br/>docupload.db")]
        VAULT["Bóveda cifrada<br/>vault/objects/xx/yy/&lt;uuid&gt;.enc"]
        LOGS["Logs cifrados<br/>app.log.enc / sync.log.enc"]
        SVC["Servicio de sincronización<br/>docu_ffacd --sync-once"]
        KEY["Llave maestra protegida<br/>(almacén seguro de máquina)"]
        UI --> DB
        UI --> VAULT
        UI --> LOGS
        SVC --> KEY
        SVC --> DB
        SVC --> VAULT
        SVC --> LOGS
    end
    subgraph VPN["VPN → angelivan395-himalayas.nord"]
        PG[("PostgreSQL 19<br/>datos + sync_cambios + revision_history")]
        S3[("RustFS :9000<br/>bucket correciones (en claro)")]
    end
    SVC -- "cada hora: subir y bajar cambios por campo" --> PG
    SVC -- "cada hora: subir archivos, papelera y borrados" --> S3
    PG -. "migración inicial / rehidratación" .-> DB
    S3 -. "migración inicial / rehidratación" .-> VAULT
```

**Principios:**
1. La app nunca espera al servidor: toda operación de negocio es local, salvo el mantenimiento (D27).
2. Cada equipo tiene la copia completa de todos los datos (D8). La propiedad de revisiones limita **qué se puede editar**, no qué se puede ver.
3. El servidor es el punto de encuentro: aplica los cambios por campo, numera los cambios para que los equipos los bajen, fusiona duplicados, genera alertas y lleva el historial.

---

## 5. Seguridad y manejo de llaves

### 5.1 Jerarquía de llaves (corrige F6)

```
Contraseña maestra (admin, igual en todos los equipos)
   └─ Argon2id(contraseña, sal) → KEK (llave de cifrado de llaves)
         └─ envuelve → DEK (32 bytes aleatorios, una por perfil de usuario)
               ├─ HKDF(DEK, "docupload-v2-sqlite")  → llave de SQLite (PRAGMA key, llave cruda)
               ├─ HKDF(DEK, "docupload-v2-vault")   → llave raíz de la bóveda
               ├─ HKDF(DEK, "docupload-v2-logs")    → llave de logs
               └─ HKDF(DEK, "docupload-v2-cred")    → llave de las credenciales del analista
Configuración de máquina (remote_config.enc) → cifrada con HKDF(KEK, "docupload-v2-machine-config")
```

- **La DEK es aleatoria** y se guarda en dos formas:
  - Envuelta por la KEK, en `llave.enc` dentro del perfil.
  - Protegida en el almacén seguro de la máquina, para el servicio (5.2).
- **Cambiar la contraseña maestra** solo vuelve a envolver 32 bytes por perfil y vuelve a cifrar `remote_config.enc`. No se recifran la BD ni la bóveda.
- **Sal y parámetros de Argon2id** (por ejemplo `m=64 MiB, t=3, p=1`) van en el encabezado de cada archivo envuelto. Así, un `remote_config.enc` preparado en otro equipo se puede abrir con la contraseña (corrige la inconsistencia de las dos sales de la v1).
- `zeroize` para borrar de memoria la contraseña, la KEK y la DEK.
- Las etiquetas AEAD (Poly1305) detectan cualquier alteración de los archivos cifrados.

### 5.2 Llave disponible sin sesión (D16, D18)

El servicio corre a nivel de sistema, así que la DEK de cada perfil se protege en un almacén **de máquina**, accesible solo para el servicio y los administradores:

| SO | Servicio | Almacén de la DEK |
|---|---|---|
| Windows | Tarea programada como `SYSTEM`, cada hora, `StartWhenAvailable` | Llave privada del equipo con DPAPI de máquina en `C:\ProgramData\DocUpload\llaves\maquina.dpapi`, con ACL solo para `SYSTEM` y Administradores |
| macOS | `LaunchDaemon` (`/Library/LaunchDaemons/com.docuffacd.sync.plist`, `StartInterval 3600`), instalado por el `.pkg` | Llave privada del equipo en `/Library/Application Support/DocUpload/llaves/maquina.key`, `0600 root` (el disco lo protege FileVault) |
| Linux (.deb/.rpm/Arch) | `docu-ffacd-sync.service` + `.timer` del sistema (`OnCalendar=hourly`, `Persistent=true`) | Llave privada del equipo con `systemd-creds encrypt` (TPM2 si existe, si no la llave del host) en `/var/lib/docu_ffacd/llaves/maquina.cred`, `0600 root`; sin `systemd-creds`, `maquina.key` `0600 root` |
| AppImage / portable | Temporizador de usuario (`systemd --user`) o hilo interno con la app abierta | Llavero del usuario (Secret Service / Credential Manager): **solo sincroniza con sesión iniciada** (D18) |

**Consecuencia aceptada:** un administrador del equipo puede obtener la llave. El cifrado protege contra robo del disco, copia de la carpeta y otros usuarios no administradores.

**Llave de máquina y registro de perfiles (implementado el 2026-12-08, `crates/docu_local/src/maquina.rs`):**

La app corre como el usuario y no puede escribir en un almacén de administradores, y el servicio no puede leer el llavero de cada usuario. Por eso la DEK de cada perfil no se guarda en un almacén de máquina, sino **sellada** para una llave del equipo:

- **Llave del equipo:** par X25519 que crea el instalador con `docu_ffacd --preparar-maquina`, como administrador. Si falta, la crea el servicio en su primera ejecución. La privada se guarda como dice la tabla. La pública queda en `maquina.pub`, legible por todos, en la carpeta de máquina (`/var/lib/docu_ffacd`, `/Library/Application Support/DocUpload` o `C:\ProgramData\DocUpload`).
- **Registro:** cada vez que la app abre la DEK del perfil instalado (al importar el archivo de conexión y en cada sincronización), escribe `perfiles/<uid>.json` (en Windows, `perfiles/perfil-<hash>.json`). Ese archivo lleva la ruta de datos, el UID y la DEK sellada para la llave pública (X25519 efímera + HKDF-SHA256 + XChaCha20-Poly1305). Solo vuelve a escribirlo si cambian la ruta, la DEK o la llave del equipo. El perfil portable y la AppImage no se registran (D18).
- **Servicio** (`--sync-once --todos-los-perfiles`): abre cada DEK con la llave privada. En Linux y macOS lanza, por cada perfil, `docu_ffacd --sync-once --perfil <ruta> --llave-stdin` con el UID y el grupo del dueño; la DEK viaja por stdin y los archivos nuevos quedan a nombre del usuario. En Windows sincroniza en el mismo proceso (las ACL se heredan de la carpeta del usuario).
- **Protecciones (Unix):** `perfiles/` es `1733`: cada cuenta crea su archivo, pero no puede listar ni leer los de otras. El servicio descarta un registro si el archivo, su nombre o la carpeta de datos no pertenecen al UID que declara, o si es un enlace simbólico.
- **Turnos:** el servicio sincroniza si ya pasó el intervalo menos 10 minutos. Así, un retraso aleatorio del temporizador no hace saltar una hora completa. Si la app está abierta, sincroniza ella misma; el candado del perfil evita que ambos lo hagan a la vez.
- Si la llave del equipo cambia (TPM reiniciado, carpeta borrada), los registros viejos se reconocen por su huella y la app los rehace la siguiente vez que se abre. Una llave privada que existe pero no se puede abrir no se reemplaza sola.

**VPN:**
- El servicio solo llega al servidor si la VPN está activa.
- Hay que verificar en la Fase 0 que la VPN (NordVPN Meshnet, dominio `.nord`) siga conectada **sin sesión iniciada** en cada SO. Si no lo está, la sincronización sin sesión simplemente encontrará "sin conexión" y reintentará; con el aviso de 2 días (D17) el usuario se entera.

### 5.3 Configuración dividida (corrige F13 y N6)

| Archivo | Ubicación | Contenido | Cifrado con |
|---|---|---|---|
| `remote_config.enc` | Carpeta de instalación (Windows), `/Library/Application Support/DocUpload/` (macOS, fuera del `.app` firmado), `/etc/docu_ffacd/` (Linux) | Host, puertos, base, bucket, credencial de servicio de RustFS, intervalo y timeouts | KEK (contraseña maestra) |
| `credenciales.enc` | `config_dir()` de cada usuario del SO | Usuario y contraseña de PostgreSQL **del analista** | DEK del perfil |

- La configuración de máquina **no** vive dentro del `.app` ni en la AppImage: el actualizador las reemplaza completas.
- El actualizador de Windows (Inno Setup) conserva los archivos que no instaló.
- Cuando el analista cambia su contraseña (sección 11.4), solo se reescribe su `credenciales.enc`. El instalador no necesita permisos de escritura de usuario en la carpeta de instalación.
- **RustFS** usa una sola credencial de servicio de máquina. Los archivos van en claro (D22) y la autoría queda registrada en PostgreSQL.

### 5.4 Permisos del sistema operativo

- **Linux/macOS:** directorios `0700`; archivos `0600` (`.db`, `-wal`, `-shm`, `.enc`, logs).
- **Windows:** ACL sin herencia, con Control total para el SID del usuario, `SYSTEM` y Administradores (que el servicio necesita).

### 5.5 Logs cifrados (D25)

- **Formato de anexado:** cada registro es un marco independiente `[longitud u32][nonce 24B][texto cifrado + tag]` cifrado con XChaCha20-Poly1305. Un corte de luz solo puede dañar el último marco, que se descarta al leer.
- **Archivos:** `logs/app.log.enc` (general) y `logs/sync.log.enc` (sincronización). Rotación de 5 × 10 MB cada uno.
- **Lectura:** `docu_ffacd logs --descifrar [--sync] [--desde 2026-12-01] [--salida archivo.txt]`. Usa la llave del almacén de máquina (requiere administrador) o pide la contraseña maestra.
- Los mensajes generados antes de tener la llave (fallas al arrancar) se guardan en memoria y se escriben cifrados en cuanto la llave está disponible.
- **Nunca se registran** contraseñas, llaves, `PRAGMA key` ni cadenas de conexión completas.

### 5.6 Recuperación (D3)

- Con olvido de contraseña pero el almacén de máquina intacto, **no se pierde nada**: `docu_ffacd admin cambiar-contrasena-maestra` (con permisos de administrador del SO) toma la DEK del almacén y la vuelve a envolver con la contraseña nueva.
- Si se perdió también el almacén (disco nuevo, reinstalación del SO): al no poder abrir la base, la app la aparta, crea un perfil nuevo y baja todo del servidor (12.2, D36). `docu_ffacd rehidratar` lo fuerza a mano. **Se pierde lo que no se haya sincronizado.** El aviso de 2 días limita esa pérdida.

---

## 6. Ubicación de los datos por sistema operativo

| Componente | Windows | macOS | Linux |
|---|---|---|---|
| Programa | `C:\Program Files\Firma Fiscal ACD\DocUpload\docu_ffacd.exe` | `/Applications/DocUpload.app` | `/usr/bin/docu_ffacd` o la AppImage |
| Configuración de máquina | `C:\Program Files\Firma Fiscal ACD\DocUpload\remote_config.enc` | `/Library/Application Support/DocUpload/remote_config.enc` | `/etc/docu_ffacd/remote_config.enc` |
| Perfiles y llaves de máquina | `C:\ProgramData\DocUpload\` | `/Library/Application Support/DocUpload/` + llavero del sistema | `/var/lib/docu_ffacd/` |
| Credenciales del analista | `%APPDATA%\DocUpload\credenciales.enc` | `~/Library/Application Support/DocUpload/credenciales.enc` | `~/.config/docu_ffacd/credenciales.enc` |
| Base SQLite | `%LOCALAPPDATA%\DocUpload\db\docupload.db` | `~/Library/Application Support/DocUpload/db/docupload.db` | `~/.local/share/docu_ffacd/db/docupload.db` |
| Bóveda | `%LOCALAPPDATA%\DocUpload\vault\` | `~/Library/Application Support/DocUpload/vault/` | `~/.local/share/docu_ffacd/vault/` |
| Logs | `%LOCALAPPDATA%\DocUpload\logs\` | `~/Library/Application Support/DocUpload/logs/` | `~/.local/share/docu_ffacd/logs/` |
| Temporales | `%LOCALAPPDATA%\DocUpload\tmp\` (se limpia al arrancar) | `.../DocUpload/tmp/` | `~/.local/share/docu_ffacd/tmp/` |
| Portable | `<carpeta del ZIP>\data\...` (marcador `portable.mode`) | — | `<carpeta>/data/...` |

**Cómo encontrarlas:**
- **Windows:** `Win + R` → `%LOCALAPPDATA%\DocUpload`.
- **macOS:** Finder → `Cmd + Shift + G` → `~/Library/Application Support/DocUpload`.
- **Linux:** `xdg-open ~/.local/share/docu_ffacd`.

Lo que se ve son archivos `.enc` con nombres UUID: no se pueden leer sin la app.

**Verificar en la Fase 0:** que el `LaunchDaemon` (root) pueda leer `~/Library/Application Support` sin bloqueo de TCC.

---

## 7. SQLite cifrado con `sqlx`

### 7.1 Motor de cifrado (Fase 0, prueba de compilación en CI)

Restricciones del CI actual (`release.yml`):
- Linux `manylinux_2_28` sin `libssl`/`libcrypto` en `NEEDED` y sin símbolos de glibc posteriores a 2.28.
- Windows con `+crt-static` y `/MT`, sin `VCRUNTIME`.
- macOS universal con `lipo`, sin rutas de Homebrew.

| Opción | Cómo se integra con sqlx 0.8 | Riesgo |
|---|---|---|
| **A (primera a probar).** `sqlx` con `sqlite-unbundled` + `libsqlite3-sys` (misma versión que usa sqlx) con `bundled-sqlcipher-vendored-openssl` | Vía soportada por `libsqlite3-sys`: Cargo unifica las features y compila SQLCipher con OpenSSL estático | Compilar OpenSSL en Windows `/MT` (perl y NASM) y en las 2 arquitecturas de macOS |
| B. `sqlite-unbundled` + SQLite3MultipleCiphers compilado con `cc` y enlazado con `SQLITE3_LIB_DIR`/`SQLITE3_STATIC` | Integración manual: `libsqlite3-sys` no tiene feature para sqlite3mc | Sin OpenSSL, pero el enlace a mano en 3 SO y la alineación de versiones son trabajo propio (la v1 lo subestimaba como "complejidad baja") |
| C. SQLCipher del sistema | — | Descartada: rompe la verificación de `NEEDED` |

**Prueba obligatoria:** abrir el `.db` sin llave debe fallar, y sus primeros 16 bytes **no** deben ser `SQLite format 3\0`. Esto evita que Cargo enlace por error un SQLite sin cifrado.

### 7.2 Uso de `sqlx` en una app síncrona

- Un runtime Tokio global (`OnceLock<Runtime>`, multi-thread). Los hilos de trabajo actuales (`proteccion::lanzar_hilo`, rayon) llaman a la capa de datos con `RT.block_on(...)`. **Nunca desde el hilo de Slint.**
- Así la migración de `postgres::Client` a `sqlx` no exige reescribir toda la app como asíncrona; se puede pasar a `async` módulo por módulo.
- `sqlx::query`/`query_as` (no `query!`, que necesita conectarse a la BD al compilar).
- **También PostgreSQL usa `sqlx`** (con `runtime-tokio` + `tls-rustls`). Se eliminan `postgres`, `r2d2`, `r2d2_postgres` y `tokio-postgres-rustls`.
- **Pools:**
  - Escritura con **1 conexión**.
  - Lectura con 4 a 8 conexiones.
  - `PRAGMA journal_mode=WAL; synchronous=NORMAL; foreign_keys=ON; busy_timeout=15000; temp_store=MEMORY`.
- **Funciones en SQL:**
  - `REGEXP` con la feature `regexp` de sqlx.
  - Mayúsculas Unicode, redondeo decimal y la generación del reloj de sincronización (HLC) se hacen en Rust, o como funciones propias registradas en `after_connect` con el handle crudo (`lock_handle().as_raw_handle()`, código `unsafe` acotado).
- **`save_nominas_concurrent`:** el parseo, la validación y los hashes siguen en paralelo con rayon; la escritura pasa a lotes de 500 a 1 000 filas en una transacción del escritor único.
- No mantener transacciones abiertas mientras `carga_revision_ui::solicitar_decision` espera al usuario: bloquearían a todos los escritores, incluido el servicio de sincronización.

### 7.3 Esquema SQLite (D14)

En cada tabla sincronizada:

```sql
id           BLOB PRIMARY KEY,          -- UUIDv7 (16 bytes; sqlx codifica Uuid como BLOB). Mismo valor que en PostgreSQL
inserted_at  TEXT NOT NULL,             -- ISO-8601 UTC con microsegundos
updated_at   TEXT NOT NULL,             -- ISO-8601 UTC con microsegundos, se actualiza en cada UPDATE
```

- Los UUID se generan en Rust (`Uuid::now_v7()`) en la capa `sqlx`. `remote_uuid` deja de existir: el `id` **es** el UUID del servidor.
- Dentro de los JSON (`reportes_cambios.antes/despues`, `respaldo_depuracion.datos`, `exportaciones_reportes.resumen`) los UUID van como texto canónico.
- **Todas las llaves foráneas con `ON UPDATE CASCADE`**: lo exige la fusión automática (9.4).
- `UNIQUE NULLS NOT DISTINCT` se emula con índices únicos sobre `COALESCE`.
- Se agregan columnas normalizadas (`nombre_norm`, `rfc_norm`) para búsquedas insensibles a acentos y a la Ñ.
- `revision_history` **no existe en local** (D26). `diagnostico_integridad.rs` y `depuracion_fase1.rs` se adaptan: lo que dependa del historial se consulta en el servidor (en mantenimiento ya hay conexión, D27).

### 7.4 Triggers de PostgreSQL migrados a Rust

| Trigger | En local | En el servidor |
|---|---|---|
| `clean_and_uppercase_entity_fields` | Función pura `normalizar_*` en Rust (Unicode real) antes de cada escritura | Se conserva, pero **no hace nada si la fila viene de la sincronización** (11.2) |
| `normalizar_rp_obra` | Rust: al crear o mover una obra se toma el RP de su revisión | Igual que arriba |
| `check_reportes_detalles_liquidaciones_tope_dias` | Función pura en Rust (lógica de traslapes ALTA/BAJA/REING), probada contra el SQL actual con las mismas entradas | Igual que arriba |
| `log_revision_history` | No existe | **Se conecta a todas las tablas** (D26) y **sí** se ejecuta con la sincronización |

---

## 8. Bóveda local cifrada

### 8.1 Disco

```
vault/
├── objects/01/94/<uuid>.enc      # reparto en carpetas por los primeros 2+2 caracteres
└── staging/<lote>/<uuid>.enc.tmp
```

### 8.2 Formato `.enc` (streaming AEAD en bloques de 64 KiB)

- **Encabezado de 44 bytes** (la v1 decía 48): `magic "DCV1"` (4), `cipher_id` (1), `chunk_size u32` (4), `file_salt` (16), `nonce_prefix` (19).
- **Nonce por bloque:** `nonce_prefix || chunk_index u32 || is_final u8` (24 bytes).
- **Llave por archivo:** `K_file = HKDF(K_vault, file_salt || uuid)`.
- **AAD:** `magic || uuid || chunk_index || is_final`. Detecta truncamiento, reordenamiento de bloques y archivos intercambiados.
- La escritura es atómica: `.tmp` → `sync_all()` → `rename()`.

### 8.3 Tabla `vault_objects` (no se sincroniza como tabla: es el índice local de RustFS)

```sql
CREATE TABLE vault_objects (
    id               BLOB PRIMARY KEY,            -- UUIDv7 = nombre del .enc
    s3_key           TEXT NOT NULL UNIQUE,        -- <Cliente>/<RP>/<Revisión>/<Subcarpeta>/<rel>
    categoria        TEXT NOT NULL,               -- Cedulas_de_cuotas | Nominas | Entregables
    sha256           TEXT NOT NULL,               -- del archivo en claro
    size_bytes       INTEGER NOT NULL,
    nombre_original  TEXT NOT NULL,
    estado           TEXT NOT NULL CHECK (estado IN ('STAGED','ACTIVO','TRASH','ELIMINADO')),
    trash_s3_key     TEXT,
    sync_state       TEXT NOT NULL DEFAULT 'PENDIENTE_SUBIDA'
                     CHECK (sync_state IN ('PENDIENTE_SUBIDA','SINCRONIZADO','PENDIENTE_TRASH','PENDIENTE_BORRADO','PENDIENTE_BAJADA','ERROR')),
    remote_synced_at TEXT,
    sync_attempts    INTEGER NOT NULL DEFAULT 0,
    last_sync_error  TEXT,
    local_present    INTEGER NOT NULL DEFAULT 1,  -- para el futuro programa de limpieza (D23)
    last_accessed_at TEXT,
    inserted_at      TEXT NOT NULL,
    updated_at       TEXT NOT NULL
);
```

- `archivos_cedulas.rustfs_key` y `exportaciones_reportes.rustfs_key` apuntan a `s3_key`.
- `PENDIENTE_BAJADA`: archivo que subió el otro analista y que este equipo todavía no descarga.

### 8.4 Lectura, Excel y temporales

- **Descifrado en memoria siempre que se pueda:** `mupdf::Document::from_bytes`, `zip::ZipArchive::new(Cursor)`, `roxmltree`, `calamine`. Hoy `pdf_extractor.rs:175` abre por ruta: hay que cambiarlo.
- Cuando una biblioteca exige ruta (`unrar`), se usa un temporal `0600` en `<data_dir>/tmp/` que se borra al salir del alcance y al arrancar la app.
- **Excel (D24):**
  - `rust_xlsxwriter` genera en un búfer (`save_to_buffer`) y el Excel se guarda directamente en la bóveda (`Entregables`).
  - **"Guardar como..."** escribe la copia en claro donde el usuario elija. Esa copia queda fuera de la protección a propósito, porque es para entregar.
  - Lo mismo aplica a los SUA exportados (`sua_export.rs`).
  - Desaparece `current_dir()/output`.
- **Papelera:** mover a `Trash` cambia `estado` y `sync_state` en `vault_objects`, sin copiar bytes. El servicio replica el movimiento en RustFS.

---

## 9. Datos compartidos, propiedad, permisos y alertas

### 9.1 Qué es de quién

| Nivel | Tablas | Quién edita |
|---|---|---|
| Revisión | `revisiones`, `reportes_*`, `registros_obras`, `exportaciones_reportes`, `reportes_cambios` | El dueño (`revisiones.id_analista_responsable`), o quien tenga permiso vigente |
| Registro patronal (compartido) | `liquidaciones`, `detalles_liquidaciones`, `vinculaciones_obras_liquidaciones`, `archivos_cedulas`, `nominas` y sus detalles, `cfdis`, `contratos` | **Cualquiera de los dos**, con alerta al otro analista que tenga revisiones en ese RP (D12) |
| Cliente | `clientes`, `registros_patronales`, `empleados`, `empleados_nss_equivalencias` | Cualquiera; se fusionan por clave natural |
| Catálogos | `delegaciones`, `subdelegaciones`, `rel_delegacion_subdelegacion`, `entidades_federativas`, `imss_inhabiles`, `conceptos`, `tipos_conceptos`, `clases`, `fracciones`, `tipos_personas`, `regimenes_fiscales`, `clasificaciones_clientes`, `clasificaciones_registros_patronales`, `estatus` | Los administra el servidor. Los que la app crea al cargar se crean localmente y se fusionan (D13). El calendario de inhábiles se edita localmente y se fusiona por `fecha` |

Todo se **ve** en todos los equipos (D8). La interfaz muestra en solo lectura las revisiones ajenas sin permiso vigente.

### 9.2 Recálculo de reportes (corrige N4)

- Al cargar o borrar cédulas o nóminas de un RP, **cada equipo recalcula solo las revisiones de las que es dueño o tiene permiso vigente**.
- Las revisiones del otro analista se recalculan **en su equipo**, cuando el servicio baja esas cédulas: después de aplicar la bajada, el servicio recalcula las revisiones propias afectadas.
- `sync_reportes_liquidaciones_for_revision_tx` se reescribe para **actualizar en su lugar**, usando la clave natural (revisión, empleado, periodo, clave, fecha), en lugar de borrar y volver a insertar. Así los IDs se mantienen, el servidor no recibe miles de borrados e inserciones por hora y no aparecen alertas falsas.

### 9.3 Permisos (D9)

Tabla `revisiones_permisos` (en el servidor y en SQLite, sincronizada como cualquier otra):

```sql
id uuid PRIMARY KEY, id_revision uuid NOT NULL, id_analista_dueno uuid NOT NULL,
id_analista_solicitante uuid NOT NULL,
tipo varchar(25) CHECK (tipo IN ('TEMPORAL','TRANSFERENCIA_PERMANENTE')),
estado varchar(20) CHECK (estado IN ('PENDIENTE','APROBADO','RECHAZADO','REVOCADO','EXPIRADO')),
vigencia_horas integer,             -- la fija el dueño al aprobar
aprobado_at timestamptz, expira_at timestamptz,
motivo text, inserted_at timestamptz, updated_at timestamptz
```

- **Envío inmediato:** si hay conexión, las solicitudes y aprobaciones se envían y consultan al momento. Sin conexión, viajan con la sincronización horaria.
- **Aceptación de cambios tardíos:**
  - Un cambio de B se acepta si su reloj de sincronización (HLC) es anterior a `expira_at`, aunque llegue al servidor después.
  - El servidor lo valida en la función de aplicación (10.4).
  - Los cambios con HLC posterior al vencimiento se rechazan y generan alerta al autor.
- **Transferencia permanente:** cambia `revisiones.id_analista_responsable`. No hace falta descargar nada, porque el equipo ya tiene todo.

### 9.4 Fusión automática por clave natural (D11, corrige F4 y F5)

| Tabla | Clave natural |
|---|---|
| `clientes` | RFC normalizado; si no hay RFC, nombre normalizado |
| `empleados` | (cliente, NSS); también se consulta `empleados_nss_equivalencias` |
| `registros_patronales` | (cliente, registro) |
| `revisiones` | (RP, nombre normalizado) |
| `registros_obras` | (revisión, número) |
| `liquidaciones` | (RP, empleado, año, mes) |
| `reportes_liquidaciones` | (revisión, empleado, año, mes) |
| `nominas` | `timbre_uuid` |
| `archivos_cedulas` | (RP, sha256) |
| `empleados_nss_equivalencias` | (cliente, NSS alterno) |
| `analistas` | nombre |
| Catálogos | su `UNIQUE` actual (`clave`, `tipo`, `nombre`, `fecha`, `(id_tipo_concepto, tipo)`, `(id_clase, id_fraccion)`, ...) |

**Procedimiento:**
1. Al subir una fila nueva cuya clave natural ya existe en el servidor con otro `id`, **gana el `id` del servidor**. Los campos se combinan por campo, y gana el más reciente.
2. El servidor responde `fusionado: {local → servidor}`. El equipo, en una transacción local:
   - `UPDATE tabla SET id = :servidor WHERE id = :local`; el `ON UPDATE CASCADE` mueve a los hijos.
   - Reescribe los UUID dentro de los JSON.
   - Actualiza las entradas pendientes de la cola de salida.
3. Si el equipo ya tenía las dos filas (la bajó del servidor y además la había creado), es una **fusión de dos filas locales**. Se reutiliza la lógica de `duplicados_empleados.rs`: mover hijos y borrar el duplicado. Es recursiva: los hijos que también choquen por clave natural se fusionan igual.
4. **Detalles de una cédula cargada en los dos equipos:** al fusionar `archivos_cedulas` por sha256 y `liquidaciones` por periodo, los `detalles_liquidaciones` llegan duplicados. Regla: los detalles de una misma liquidación y del mismo archivo se tratan **como bloque** y se conserva el bloque del servidor.
5. **Es seguro remapear:** la fusión ocurre la primera vez que la fila llega al servidor. Los padres siempre se suben antes que los hijos en la misma transacción, así que ningún hijo pudo haberse subido con el `id` viejo.
6. **Excepción, `exportaciones_reportes (revisión, tipo, versión)`:** dos equipos que generan la "versión 3" de la misma revisión son archivos distintos y **no** se fusionan. El servidor asigna el siguiente número de versión libre y avisa.
7. Toda fusión genera una alerta `FUSION_AUTOMATICA` con el detalle.

### 9.5 Alertas (D10, D12)

Tabla `alertas` (servidor → equipos): `id, tipo ('CAMBIO_AJENO','CONFLICTO_CAMPO','FUSION_AUTOMATICA','CARGA_EN_RP_COMPARTIDO','BORRADO_AJENO','CAMBIO_RECHAZADO'), id_analista_destino, id_analista_autor, id_revision, id_registro_patronal, resumen, detalle jsonb, leida boolean, inserted_at`.

- Las genera **el servidor**, dentro de la función que aplica los cambios: ahí tiene el valor anterior y el nuevo de cada campo, así que no hace falta una consulta extra por fila.
- **A quién llegan:**
  - Cambios en una revisión, a su dueño si el autor es otro.
  - Cargas o borrados de cédulas y nóminas, a los otros analistas con revisiones en ese RP.
- **Formato del detalle:** `{tabla, id, contexto: "PEREZ GONZALEZ JUAN (NSS ...) - MAYO 2025", campos: [{campo, antes, despues, perdio: true|false}]}`.
- La app las muestra al abrir la revisión afectada y en un listado de alertas no leídas.

### 9.6 Herramientas de mantenimiento (D27, corrige N10)

La depuración de la fase 1, la fusión de duplicados y el diagnóstico de integridad:
1. Requieren conexión.
2. Hacen una **sincronización completa antes** de empezar.
3. Toman `pg_try_advisory_lock(<id herramienta>)` en el servidor (no requiere permisos especiales). Si otro equipo lo tiene, avisan y no corren.
4. Trabajan en local.
5. **Suben de inmediato** el resultado.
6. Liberan el candado.

---

## 10. Motor de sincronización de dos vías

### 10.1 Reloj (corrige F7)

- Cada cambio lleva un **HLC** (reloj lógico híbrido): `(milisegundos físicos, contador, id_dispositivo)`, guardado como texto ordenable.
- El HLC nunca retrocede y se adelanta al recibir un HLC mayor del servidor, así que un reloj del sistema desfasado no rompe el orden.
- `updated_at` (D14) se sigue llenando para consulta humana. **Las decisiones se toman con el HLC.**
- Cada sincronización compara el reloj local con `now()` del servidor y lo anota en el log si se desfasa más de 30 s.

### 10.2 Captura de cambios local (corrige F9)

**Triggers de SQLite** generados desde Rust para cada tabla sincronizada, de modo que capturan **todo**, incluidos los `UPDATE`/`DELETE` masivos y las cascadas:
- `AFTER INSERT`: una entrada con todos los campos.
- `AFTER UPDATE`: una entrada **solo con los campos que cambiaron** (compara `OLD.col IS NOT NEW.col` columna por columna) y actualiza `updated_at`.
- `AFTER DELETE`: una entrada de borrado.

```sql
CREATE TABLE sync_salida (
    seq        INTEGER PRIMARY KEY AUTOINCREMENT,
    tabla      TEXT NOT NULL,
    id         BLOB NOT NULL,
    op         TEXT NOT NULL CHECK (op IN ('INSERT','UPDATE','DELETE')),
    campos     TEXT,                 -- JSON {campo: valor} (solo los que cambiaron en UPDATE)
    hlc        TEXT NOT NULL,
    analista   BLOB,
    estado     TEXT NOT NULL DEFAULT 'PENDIENTE' CHECK (estado IN ('PENDIENTE','ENVIADO','ERROR')),
    intentos   INTEGER NOT NULL DEFAULT 0,
    ultimo_error TEXT
);
CREATE TABLE sync_versiones_campo (   -- última versión conocida de cada campo
    tabla TEXT, id BLOB, campo TEXT, hlc TEXT NOT NULL,
    PRIMARY KEY (tabla, id, campo)
) WITHOUT ROWID;
CREATE TABLE sync_estado (clave TEXT PRIMARY KEY, valor TEXT);  -- cursor de bajada, última sync, dispositivo
```

- El HLC lo pone una función `docu_hlc()` registrada en cada conexión (la app y el servicio).
- Mientras se aplican cambios bajados del servidor, una marca de sesión (`sync_estado.aplicando_bajada = 1`) hace que los triggers **no** vuelvan a encolarlos.

### 10.3 Ciclo horario (`docu_ffacd --sync-once --perfil <ruta>`)

1. **Exclusión:** candado `sync.lock` por perfil. Si ya hay una corrida, se anota y se sale.
2. **Llaves:** DEK desde el almacén de máquina; descifrar `remote_config.enc` y `credenciales.enc`; abrir SQLite.
3. **Conectividad:** conectar a PostgreSQL y RustFS con timeout de 10 s. Si no responde, se anota `SIN_CONEXION` y se termina; se reintenta en una hora.
4. **Compactar la cola:** varias entradas de la misma fila se combinan; la última versión de cada campo gana. Un INSERT seguido de un DELETE en la misma ventana se cancela.
5. **Subir archivos primero** (corrige F8):
   - `vault_objects` con `PENDIENTE_SUBIDA`: se descifran en streaming y se suben a `s3_key` (multipart si pasan de 8 MiB), verificando el sha256.
   - Después, la papelera y los borrados.
6. **Subir datos:** en lotes de hasta 1 000 cambios, en orden de llaves foráneas (padres antes que hijos; los borrados al final, en orden inverso). Cada lote se envía a la función del servidor `sync_aplicar_lote(dispositivo, lote jsonb)` en **una transacción**. La respuesta trae, por cambio:
   - aplicado o descartado por ser más viejo (por campo);
   - fusionado con su remapeo;
   - rechazado por permiso.
   El equipo aplica los remapeos y marca las entradas como `ENVIADO`. Si el proceso se interrumpe entre el `COMMIT` del servidor y la marca local, se reenvía, y la función es idempotente porque compara HLC.
7. **Bajar datos:** `sync_cambios_desde(cursor)` devuelve los cambios confirmados por otros dispositivos (10.4). Se aplican campo por campo en una transacción local (gana el HLC mayor; se actualiza `sync_versiones_campo`). Después:
   - se recalculan las revisiones propias afectadas (9.2);
   - los archivos nuevos se marcan `PENDIENTE_BAJADA` y se descargan, cifrándolos en la bóveda.
8. **Bajar alertas y permisos** del analista.
9. **Cerrar:** guardar `ultima_sync_ok`, escribir el resumen en `sync.log.enc` y liberar el candado.

**Aviso de 2 días (D17):** al abrir y cada hora, la app revisa `ultima_sync_ok`. Si pasaron más de 48 h, muestra un aviso persistente con la causa del último intento (sin VPN, credenciales rechazadas, error del servidor).

### 10.4 Del lado del servidor

- **Bitácora de cambios del servidor** `public.sync_cambios (seq bigserial, xid xid8 DEFAULT pg_current_xact_id(), tabla, id, op, campos jsonb, hlc, dispositivo, analista, inserted_at)`. La llena un trigger `AFTER INSERT/UPDATE/DELETE` en cada tabla, con los campos que cambiaron.
- **Cursor de bajada por `xid8`** (no por `seq` ni `updated_at`): se leen las filas con `xid >= cursor` y `xid < pg_snapshot_xmin(pg_current_snapshot())`, y el cursor nuevo es ese `xmin`. Así nunca se salta un cambio de una transacción que confirmó tarde.
- **Versiones por campo:** `public.sync_versiones_campo (tabla, id, campo, hlc, analista)`.
- **`sync_aplicar_lote(...)`:**
  - Función `SECURITY DEFINER` del administrador; los analistas solo tienen `EXECUTE` sobre ella.
  - Con `SET LOCAL docu.origen = 'sync'`, aplica cada campo solo si su HLC es mayor que el guardado.
  - Detecta las claves naturales y fusiona.
  - Valida los permisos de edición contra `revisiones_permisos` usando el HLC del cambio.
  - Genera alertas.
  - Asigna versiones de exportación.
  - Devuelve el resultado por cambio.
- **Borrados contra ediciones:** un borrado gana si su HLC es mayor que el de todos los campos de la fila. Si alguien editó la fila después, la fila se conserva y se genera alerta `BORRADO_AJENO`.
- **Triggers de negocio** (`clean_and_uppercase`, `normalizar_rp_obra`, tope de días): el administrador los modifica una vez para que empiecen con `IF current_setting('docu.origen', true) = 'sync' THEN RETURN NEW; END IF;`. Así los datos sincronizados llegan tal cual se calcularon en el equipo y no se reescriben en silencio (corrige F10). Cualquier usuario puede fijar una variable propia como `docu.origen`, así que no hace falta desactivar triggers.
- **`revision_history`** (D26): un trigger de historial en **todas** las tablas, que sí se ejecuta con la sincronización y guarda `current_user` (el analista) y el dispositivo.

### 10.5 Logs de sincronización

Por corrida, en `sync.log.enc`:
- inicio, fin y duración;
- estado de PostgreSQL, RustFS y VPN, y desfase de reloj;
- conteos por tabla (subidos, bajados, descartados por ser más viejos, fusionados, rechazados);
- archivos y bytes;
- alertas generadas;
- errores con código SQLSTATE o HTTP;
- pendientes para la siguiente hora.

---

## 11. Servidor: roles, preparación y administración

### 11.1 Roles

| Rol | Permisos | Uso |
|---|---|---|
| `docu_admin_temporal` | `LOGIN`, `CREATEROLE`, miembro del rol dueño de la base; `VALID UNTIL` con fecha | Preparar el servidor y crear analistas. Su contraseña se cambia cuando el dueño quiera |
| `docu_analistas` (grupo) | `SELECT` en las tablas; `EXECUTE` en `sync_aplicar_lote`, `sync_cambios_desde`, permisos y alertas; **sin DDL ni DML directo** | Lo heredan los analistas |
| `analista_<nombre>` | `LOGIN`, miembro de `docu_analistas` | Uno por analista (D20) |

**Creación del administrador temporal** (la corre el dueño con el superusuario `postgres` en el servidor). La contraseña **no** va en este documento:

```sql
CREATE ROLE docu_admin_temporal LOGIN CREATEROLE PASSWORD '<contraseña>' VALID UNTIL '2027-01-31';
GRANT <rol_dueño_de_la_base> TO docu_admin_temporal;
-- Cambiar la contraseña cuando quieras:
ALTER ROLE docu_admin_temporal PASSWORD '<nueva>';
-- Extender o terminar la vigencia:
ALTER ROLE docu_admin_temporal VALID UNTIL '2027-03-31';   -- o: DROP ROLE docu_admin_temporal;
```

Con autenticación SCRAM (la predeterminada en PostgreSQL 19) el rol también se puede renombrar (`ALTER ROLE ... RENAME TO ...`) sin perder la contraseña.

### 11.2 Preparación única del servidor

`docu_ffacd admin preparar-servidor`: pide las credenciales del administrador en ese momento y **no las guarda**. Es idempotente y no destructivo:

1. `inserted_at`/`updated_at` en todas las tablas (con valores iniciales tomados de `created_at`) y un trigger que actualiza `updated_at` en cada `UPDATE`.
2. Tablas `sync_cambios`, `sync_versiones_campo`, `sync_dispositivos`, `revisiones_permisos`, `alertas`, `analistas.usuario_pg`.
3. Funciones `sync_aplicar_lote`, `sync_cambios_desde` y las de permisos y alertas.
4. Triggers de bitácora de cambios y de historial en **todas** las tablas. Crea las tablas de `revision_history` que falten; el esquema ya existe, así que no hace falta crear esquemas.
5. Triggers de negocio con la condición `docu.origen` (10.4).
6. Rol `docu_analistas` y sus permisos.
7. Registro de la versión del esquema en `migraciones_aplicadas`. La app no sincroniza si su versión de esquema no coincide con la del servidor.

### 11.3 Alta de analistas (solo administrador o desarrollador)

`docu_ffacd admin crear-analista`, o el menú de administración en la app (pide las credenciales del administrador, no las guarda):
- crea `analista_<nombre>` con una contraseña inicial;
- crea o enlaza su fila en `analistas` (`usuario_pg`);
- muestra la credencial una sola vez para entregarla al analista.

Con `docu_ffacd admin restablecer-contrasena <analista>` se resetea la contraseña de un analista.

### 11.4 Cambio de contraseña del analista

- Desde la app (requiere conexión): `ALTER ROLE CURRENT_USER PASSWORD ...`, y se reescribe su `credenciales.enc` local.
- Si el analista trabaja en otro equipo, allí la sincronización empezará a fallar por credenciales y el aviso de 2 días lo indicará. Bastará con escribir la contraseña nueva en ese equipo.

---

## 12. Migración

### 12.1 Consolidación (por cada equipo, en v0.6.2 o con la herramienta nueva)

`docu_ffacd admin consolidar --origen-pg <local> --origen-rustfs <local>`:
1. Prepara el servidor si hace falta (11.2).
2. Lee la base local en orden de llaves foráneas y sube cada fila con `sync_aplicar_lote`, con fusión por clave natural. Las filas antiguas no tienen HLC: se usa `created_at` como reloj inicial.
3. Sube los objetos del RustFS local al RustFS central con la misma clave. Si la clave ya existe con otro sha256, sube con sufijo `__<sha12>` y reporta.
4. Emite un reporte con filas por tabla, fusiones, conflictos, archivos y huérfanos.

### 12.2 Instalación local y creación automática de la base (D36)

No hay un comando manual de migración: **cada vez que se instala el programa, o si por cualquier razón falta la base SQLite, la app la crea sola y la llena con los datos del servidor** la primera vez. La misma rutina (`inicializar_base_local()`) cubre la instalación nueva, un perfil de usuario nuevo en un equipo compartido (D6), la base borrada y la rehidratación (5.6).

**Orden del primer arranque:**
1. **Conexión.** Si falta la configuración, se importa el archivo `conexion_docu_<analista>.json` (sección 17.4): el instalador de Windows lo toma de la carpeta del instalador y la app lo busca en Descargas, Escritorio, Documentos y junto al ejecutable, o pide seleccionarlo. En la versión SQLite el importador escribe `remote_config.enc` y `credenciales.enc` (5.3) en lugar de los JSON actuales.
2. **Llaves.** Se crea o se recupera la DEK del perfil (5.1, 5.2) y se registra el perfil para el servicio.
3. **Base.** Se revisa `db/docupload.db`:

| Estado encontrado | Qué hace |
|---|---|
| Existe, abre con la llave y `sync_estado.hidratacion = 'COMPLETA'` | Arranque normal. Si su versión de esquema es menor que la de la app, aplica las migraciones locales en su lugar (no rehidrata) |
| No existe | La crea y la hidrata (abajo) |
| Existe pero no abre con la llave, está dañada o su hidratación quedó incompleta | La **mueve a un lado** (`docupload.db.danada-<fecha>`, nunca se borra: puede tener cambios sin subir que se recuperen con la contraseña maestra, 5.6), avisa al usuario y crea una nueva |

4. **Hidratación inicial** (una sola vez por base):
   - Comprueba que la versión de esquema del servidor (`migraciones_aplicadas`) sea la que espera la app. Si no coincide, no descarga nada y pide actualizar la app.
   - Crea `db/docupload.db.nueva` cifrada, con el esquema embebido en el programa, un **dispositivo nuevo** y `hidratacion = 'PENDIENTE'`.
   - En el servidor abre **una** transacción `REPEATABLE READ READ ONLY`; dentro, toma el cursor `pg_snapshot_xmin(pg_current_snapshot())` y lee todas las tablas en orden de llaves foráneas, en lotes por `id`, más `sync_versiones_campo`. Con la misma foto, nada queda a medias y los cambios hechos durante la descarga llegan en la primera sincronización normal (cursor `xid8`, 10.4). Basta el permiso de lectura que ya tiene `docu_analistas`.
   - Inserta en local con `aplicando_bajada = 1`, así los triggers de captura no encolan nada para subir (10.2).
   - Verifica los conteos por tabla contra los del servidor en la misma foto.
   - Guarda el cursor, `hidratacion = 'COMPLETA'` y la fecha; cierra, sincroniza a disco y **renombra de forma atómica** `docupload.db.nueva` → `docupload.db`. Si algo se interrumpe (corte de luz, sin red, app cerrada), solo queda la `.nueva`, que se descarta y se repite desde cero en el siguiente arranque; con el volumen esperado (D30) son minutos.
   - Un candado `hidratacion.lock` por perfil evita que la app y el servicio hidraten a la vez.
5. **Archivos.** Los registros de `vault_objects` se crean como `PENDIENTE_BAJADA` y se descargan **en segundo plano** con la app ya en uso; si el analista abre uno que aún no baja, se descarga en ese momento. Si la bóveda conserva un `.enc` con el mismo sha256 (reinstalación con la bóveda intacta), se reutiliza.
6. **Servicio.** Se registra (o se confirma) la sincronización horaria.

**Interfaz durante la hidratación:** pantalla "Preparando la base local" con la tabla en curso y el avance. **La app no abre con la base vacía:** capturar sin los clientes y catálogos del servidor crearía duplicados que después habría que fusionar. Sin conexión, la pantalla muestra la causa (sin VPN, credenciales rechazadas, servidor caído, versión distinta) y un botón **Reintentar**; no hay modo sin conexión hasta la primera hidratación completa. Desde ahí la app trabaja sin el servidor (principio 1).

**El servicio sin sesión** usa la misma rutina: si un perfil registrado no tiene base, la crea e hidrata, para que esté lista cuando el analista abra la app.

**Consecuencias:**
- Se pierde lo que la base borrada o dañada no haya subido (riesgo 7). Por eso la base dañada se aparta en lugar de borrarse.
- Cada base nueva es un dispositivo nuevo en `sync_dispositivos`. Los dispositivos que no sincronizan en 30 días se marcan inactivos para que no detengan la purga de `sync_cambios` (riesgo 8).
- `docu_ffacd rehidratar` queda como forma de forzar lo mismo: aparta la base actual y vuelve a crearla.
- La versión actual (PostgreSQL local) ya crea su esquema sola al arrancar (`ensure_schema`); eso se conserva hasta el cambio a SQLite.

### 12.3 Migración en días distintos (D28)

- **Día 1 (equipo A):** consolida su base y su RustFS locales → instala la versión nueva → baja todo. Desde ese momento A trabaja y sincroniza.
- **Mientras tanto, B** sigue con v0.6.2 contra **su** PostgreSQL y RustFS locales. No toca el servidor, así que no puede deshacer su preparación: el riesgo N8 desaparece porque la v0.6.2 apunta a `127.0.0.1`.
- **Día N (equipo B):** consolida su base local en el servidor (con fusión contra lo que A ya subió) → instala la versión nueva → baja todo, incluido lo de A.
- **Regla para datos antiguos en conflicto** (misma clave natural en las dos bases, con campos distintos): gana el más reciente por `created_at` y se genera alerta `FUSION_AUTOMATICA` con cada diferencia. *(Pendiente de confirmar, P1.)*
- Hasta que B consolida, ninguno de los dos ve los datos del otro. Antes eso tampoco pasaba.

---

## 13. Riesgos

| # | Riesgo | Impacto | Mitigación |
|---|---|---|---|
| 1 | Se enlaza SQLite sin cifrado | Crítico | Prueba de encabezado en CI y al abrir la BD |
| 2 | SQLCipher u OpenSSL rompen el CI (Windows `/MT`, macOS universal) | Alto | Fase 0 antes de tocar `src/db` |
| 3 | Regresiones en cálculos del IMSS al portar unas 570 consultas | Alto | Pruebas de integración en SQLite temporal, `pruebas_golden_excel.rs`, redondeo con `rust_decimal`, comparación de los dos motores durante el puerto |
| 4 | Fusión recursiva incorrecta | Alto | Pruebas con bases reales anonimizadas de los dos equipos, y modo `--dry-run` en la consolidación |
| 5 | Sin VPN cuando no hay sesión | Medio | Verificar en la Fase 0; aviso de 2 días |
| 6 | Un administrador del equipo puede obtener la llave | Aceptado (D18) | ACL y servicio a nivel de máquina |
| 7 | Rehidratar pierde lo no sincronizado | Medio | Aviso de 2 días; recuperación con el almacén de máquina (5.6) |
| 8 | Crecimiento de `sync_cambios` y `revision_history` | Bajo-medio | Purga de `sync_cambios` cuando todos los dispositivos pasaron el cursor; partición de `revision_history` por año |
| 9 | TCC de macOS bloquea al daemon | Medio | Verificar en la Fase 0; alternativa: datos del perfil en `/Library/Application Support/DocUpload/<uid>/` |

---

## 14. Fases (estimación para 1 desarrollador)

| Fase | Contenido | Duración |
|---|---|---|
| 0 | Pruebas de concepto: `sqlx` + SQLCipher en CI de los 3 SO; servicio del sistema + llave de máquina + VPN sin sesión; acceso del LaunchDaemon | 1–2 sem |
| 1 | `crypto.rs` (Argon2id, DEK/KEK, HKDF, streaming AEAD), configuración dividida, logs cifrados con comando de lectura | 1–2 sem |
| 2 | Bóveda: `vault_objects`, lectura en memoria, Excel/SUA a la bóveda con "Guardar como...", fin de los temporales en claro | 1–2 sem |
| 3 | Esquema SQLite (UUID BLOB, timestamps, `ON UPDATE CASCADE`, índices), pools, triggers de captura, HLC | 2 sem |
| 4 | Puerto de `src/db` a sqlx/SQLite por módulo, triggers a Rust, recálculo de reportes en su lugar | 5–7 sem |
| 5 | Servidor: roles, `preparar-servidor`, funciones de sync, bitácora, historial, alertas | 2–3 sem |
| 6 | Motor de sync de dos vías, fusión recursiva, permisos, alertas en UI, aviso de 2 días | 3–4 sem |
| 7 | Consolidación, creación automática de la base e hidratación inicial (D36), rehidratación, administración de analistas | 2 sem |
| 8 | Instaladores (`.pkg` en macOS, servicios en Inno/deb/rpm/Arch), pruebas de punta a punta con y sin conexión en los 3 SO | 2 sem |
| | **Total estimado** | **19–26 sem** |

---

## 15. Decisiones finales confirmadas (2026-12-07)

- **D31.** Datos antiguos en conflicto durante la consolidación (12.3): gana el más reciente por `created_at`, con alerta `FUSION_AUTOMATICA` que detalla cada diferencia.
- **D32.** Los reportes de una revisión solo los recalcula el equipo de su dueño o de quien tenga permiso vigente (9.2).
- **D33.** RustFS usa una sola credencial de servicio por equipo (5.3); la autoría queda en PostgreSQL.
- **D34.** "Usuario de la aplicación" = rol de PostgreSQL del analista. No se pide inicio de sesión al abrir la app; la protege la cuenta del sistema operativo.
- **D35.** El administrador temporal `docu_admin_temporal` vence el 2027-01-31 (prorrogable con `ALTER ROLE ... VALID UNTIL`). Lo crea el dueño del servidor con el superusuario `postgres` (11.1).
- **D36.** Cada vez que se instala el programa, o si por cualquier razón la base SQLite no existe, la app la crea automáticamente y la primera vez la llena con los datos del servidor (12.2). Sin intervención del usuario ni comando de migración.

No quedan decisiones abiertas. El servidor ya quedó preparado (sección 17). Lo siguiente es la **Fase 0** (sección 14).

---

## 16. Fallos de la versión 1 y cómo quedan

| Id | Fallo en la v1 | Estado |
|---|---|---|
| F1 | Solo se bajaban permisos y alertas: copias divergentes y pérdida del trabajo del otro | Resuelto: dos vías (10.3) + LWW por campo |
| F2 | La propiedad por revisión chocaba con datos que pertenecen al RP | Resuelto: niveles de propiedad (9.1) + fusión (9.4) |
| F3 | B no tenía los datos de A para pedir permiso | Resuelto: cada equipo tiene todo (D8) |
| F4 | Catálogos con UUID distintos por instalación | Resuelto: los catálogos bajan del servidor; los creados al cargar se fusionan (9.4) |
| F5 | Remapear rompía referencias | Resuelto: remapeo en la primera subida, cascada local y reescritura de JSON (9.4) |
| F6 | Llaves derivadas de la contraseña: cambiarla exigía recifrar todo; dos sales inconsistentes | Resuelto: DEK/KEK (5.1) |
| F7 | LWW con reloj local y sin versión base; borrados sin verificar | Resuelto: HLC + versiones por campo + regla de borrado (10.1, 10.4) |
| F8 | Datos antes que archivos | Resuelto: archivos primero (10.3, paso 5) |
| F9 | Cola llenada desde la app: no capturaba cambios masivos ni cascadas | Resuelto: triggers de captura (10.2) |
| F10 | Triggers de negocio del servidor reescribían los datos sincronizados | Resuelto: `docu.origen` (10.4) |
| F11 | Historial incompleto. (La v2 decía "solo 4 catálogos"; eso es lo que declara el código, pero la base real tenía 33 de 41 tablas) | Resuelto: historial de todas las tablas en el servidor (D26, sección 17) |
| F12 | "App cerrada" dependía de la sesión del usuario | Resuelto: servicio de sistema + llave de máquina (5.2) |
| F13 | Configuración dentro del `.app` o de la AppImage se perdía al actualizar | Resuelto: configuración dividida fuera del paquete (5.3) |
| F14 | Excel, log general y temporales en claro | Resuelto: 5.5 y 8.4 |
| F15 | Sin aviso de fallas de sync | Resuelto: aviso de 48 h (10.3) |
| F16 | Faltaba el redondeo decimal | Resuelto: `rust_decimal` (3.3) |
| F17 | `sqlx` asíncrono como reescritura total | Mitigado: runtime global + `block_on` (7.2) |
| F18 | IDs numéricos locales | Eliminado: UUIDv7 como llave (D14) |
| F19 | Convivencia con la v0.6.2 sin plan | Resuelto: la v0.6.2 usa bases locales; consolidación por equipo (12.3) |
| N2 | La app crea catálogos al cargar | Resuelto (9.1, 9.4) |
| N4 | El recálculo de reportes borraba y reinsertaba, y tocaba revisiones ajenas | Resuelto: recálculo en su lugar y solo de revisiones propias (9.2) |
| N9 | Un Excel cifrado no se puede entregar | Resuelto: "Guardar como..." (8.4) |
| N10 | Mantenimiento simultáneo | Resuelto: candado en el servidor (9.6) |
| — | Errores menores de la v1 | Corregidos: 41 tablas (no 39), encabezado de 44 bytes, `cfdis/contratos` no son catálogos, `empleados_duplicados_descartados`, decisiones incluidas en la sección 2 |

---

## 17. Estado del servidor central (ejecutado el 2026-12-07)

### 17.1 Qué se hizo

Scripts en `scripts/servidor/`. Las contraseñas se leen de variables de entorno o de `credenciales.env` en la raíz (ignorado por git):

| Script | Qué hace |
|---|---|
| `01_roles_y_base.sql` | Roles `docu_owner` (dueño, sin login), `docu_analistas` (grupo de solo lectura) y `docu_admin_temporal` (`CREATEROLE`, miembro de `docu_owner`, **no** superusuario, vence el 2027-01-31). Crea la base `firma_fiscal_acd` con dueño `docu_owner`; solo esos roles pueden conectarse |
| `02_preparar_servidor_v2.sql` | Tablas `sync_dispositivos`, `sync_cambios` (cursor `xid8`), `sync_versiones_campo`, `revisiones_permisos`, `alertas`, columna `analistas.usuario_pg`. Agrega `inserted_at`/`updated_at` a todas las tablas, con valores iniciales de `created_at`. En cada una de las 43 tablas crea 3 triggers: `updated_at`, bitácora de cambios e historial. Agrega la excepción `docu.origen = 'sync'` a los 3 triggers de negocio. Da permisos de lectura al grupo de analistas |
| `03_huella_tablas.sql` | Conteo + MD5 por tabla para comparar origen y destino |
| `migrar_local_a_servidor.sh` | Respaldo → roles y base → `pg_restore` (PG18 → PG19) → verificación de huellas → copia de RustFS → preparación. Se niega a correr si el servidor ya tiene datos. `REEMPLAZAR=1` vuelve a copiar solo si `sync_cambios` está vacía |

**Resultados verificados:**
- Las huellas (conteo + MD5) de las 75 tablas coinciden entre el local y el servidor.
- RustFS: 28 de 28 archivos idénticos (2,24 MiB).
- 90 tablas con dueño `docu_owner`; 43 × 3 triggers.
- Prueba funcional dentro de una transacción deshecha: `updated_at` se actualiza, `sync_cambios` y `revision_history` registran el cambio, y con `docu.origen = 'sync'` no se aplican las mayúsculas automáticas.
- Antes se ensayó todo contra un PostgreSQL 19 desechable, incluida una segunda ejecución del paso 2 (es idempotente).

**Respaldo previo:** `~/respaldos_docupload/2026-12-07/` (dump de la base local, roles, copia del bucket y huellas).

### 17.4 Archivo de conexión por analista

Las credenciales no viajan dentro del instalador (es público). El administrador genera un archivo por analista y se lo entrega por un canal privado:

```bash
./scripts/servidor/nuevo_analista.sh ana "Ana Pérez"        # alta: crea analista_ana y lo enlaza en analistas.usuario_pg
RESTABLECER=1 ./scripts/servidor/nuevo_analista.sh ana "Ana Pérez"   # contraseña nueva para un rol existente
```

- Usa `docu_admin_temporal` y la credencial de servicio de RustFS de `credenciales.env`. La contraseña se genera al momento, viaja a `psql` solo por variable de entorno y queda únicamente en `~/conexiones_docupload/conexion_docu_<usuario>.json` (permisos 600).
- La app (v0.6.3 en adelante) lo importa con `docu_ffacd --importar-conexion <archivo>` (lo hace el instalador de Windows si el archivo está junto al `setup.exe`) o, en el primer arranque sin `db_config.json`, lo busca en las carpetas habituales o pide seleccionarlo. Escribe `db_config.json` y `rustfs_config.json` con permisos solo para el usuario.
- Con la v0.6.x, el rol del analista solo puede **leer** el servidor (la escritura llegará con `sync_aplicar_lote`). La app detecta el servidor central (`sync_cambios`) y no modifica su esquema.

**Fase 5 (funciones de sincronización):** escritas en `05_funciones_sync.sql` (`sync_aplicar_lote`, `sync_cambios_desde`, `sync_cursor_inicial` y el `EXECUTE` de los analistas). **Probadas el 2026-12-07 en un PostgreSQL 19 desechable con una copia del servidor; aún no aplicadas al servidor real.** Resultados con dos analistas:

- Alta, LWW por campo (gana el HLC mayor; el que pierde recibe `CONFLICTO_CAMPO`), rechazo sin permiso sobre la revisión (`CAMBIO_RECHAZADO`), borrado más viejo que la última edición descartado (`BORRADO_AJENO` al autor), borrado posterior aplicado.
- Fusión por clave natural **normalizada** (mayúsculas, sin espacios sobrantes; 9.4): RFC en minúsculas y cliente sin RFC por nombre. El hijo subido con el id local queda apuntando al id del servidor. La alerta `FUSION_AUTOMATICA` trae cada diferencia con `antes`, `despues` y `perdio` (D31).
- Una fila fusionada siempre responde `estado: fusionado` con `id_servidor`, aunque todos sus campos pierdan por LWW (antes respondía `descartado` sin el id y el equipo no podía remapear).
- La bajada excluye los cambios del propio dispositivo; un analista no puede escribir directo en las tablas; el script es idempotente.
- Hidratación de punta a punta con `docu_local` (prueba `hidrata_desde_servidor_de_prueba`, ignorada por defecto): 28 911 filas en ~7 s, conteos iguales al servidor, sin llaves foráneas rotas, cola de salida vacía.

Para aplicarlo al servidor: `psql -h <host> -U docu_admin_temporal -d firma_fiscal_acd -f scripts/servidor/05_funciones_sync.sql`.

### 17.2 La copia del servidor es una foto del 2026-12-07

La v0.6.2 sigue trabajando contra el PostgreSQL y el RustFS locales. Lo que se capture localmente después de esta fecha no está en el servidor.

El día de la migración, antes de instalar la versión nueva, se vuelve a copiar con `REEMPLAZAR=1 ./migrar_local_a_servidor.sh`. Solo procede si nadie ha escrito en el servidor desde la copia (`sync_cambios` vacía).

**No apuntar la v0.6.2 al servidor central:** su `ensure_schema` reescribiría al arrancar los triggers de negocio, quitando la excepción de sincronización. Además, su RustFS está fijo en `127.0.0.1`.

### 17.3 Hallazgos de seguridad del servidor (requieren acción del dueño)

| # | Hallazgo | Riesgo | Acción |
|---|---|---|---|
| S1 | La contraseña del superusuario `ivan395` era la misma que el valor por defecto escrito en `src/db/config.rs`, y el repositorio `Ivan395/docupload` es **público** | Crítico | **Resuelto (2026-12-07):** contraseña cambiada (enviada como hash SCRAM) y credenciales fuera del código. Siguen en el historial de git, pero ya no son válidas en el servidor |
| S2 | `pg_hba.conf` aceptaba `host all all all scram-sha-256` con `listen_addresses = '*'` y `ssl = off` | Alto si el servidor tiene una interfaz pública | **Parcial (2026-12-07):** la regla abierta se cambió por `100.64.0.0/10` (VPN) y `172.16.0.0/12` (puentes de Docker), respaldo en `pg_hba.conf.bak-2026-12-07`. **No basta:** Docker 29 publica el puerto con `docker-proxy`, así que PostgreSQL ve toda conexión externa como `172.18.0.1` y no distingue VPN de LAN. Falta, con `sudo`: (a) `network_mode: host` en el compose de PostgreSQL, quitar la regla `172.16.0.0/12` y pasar `127.0.0.1`/`::1` de `trust` a `scram-sha-256`, después de asignar `nordlynx` a la zona `trusted` de firewalld (la zona `FedoraServer` de `enp3s0` solo deja pasar ssh/cockpit); o (b) bloquear 5432 desde `enp3s0` en la cadena `DOCKER-USER`. El tráfico ya va cifrado por WireGuard (Meshnet), por eso `ssl = off` no es urgente |
| S3 | RustFS remoto con las credenciales por defecto | **Crítico**: acceso total al bucket | **Resuelto (2026-12-07):** llaves nuevas en `~/Development/Docker/Rustfs/.env` (600) del servidor; el compose (también `init-rustfs`) las lee de ahí. Comprobado por la VPN: la llave nueva ve los 28 archivos y la vieja es rechazada. `credenciales.env` ya usa la nueva. Respaldo del volumen en `~/respaldos/2026-12-07/` del servidor |


### 17.5 Instaladores: dependencias y servicios del sistema (2026-12-08)

Cada instalador deja el equipo listo para la versión nueva: carpetas de máquina (perfiles y llaves, 5.2), sincronización cada hora sin sesión iniciada (10.3) y NordVPN, sin el cual no se llega al servidor central. Desde el 2026-12-08 el servicio sincroniza de verdad cada perfil registrado (ver 5.2 y 17.6), y los instaladores crean la llave del equipo con `--preparar-maquina`.

| Sistema | Paquete | Sincronización cada hora | NordVPN |
|---|---|---|---|
| Windows | `setup.exe` (Inno Setup) | Tarea programada `\DocUpload\Sincronizacion` como SYSTEM | Tarea marcada por defecto: descarga el instalador oficial, comprueba su firma Authenticode de Nord y lo instala (si la instalación sin ventanas falla, abre el instalador normal) |
| macOS | `.pkg` nuevo (el `.dmg` sigue para el actualizador) | LaunchDaemon `com.docuffacd.sync` | LaunchDaemon de un solo uso: descarga `NordVPN.pkg`, comprueba la firma de Apple/Nord y lo instala al terminar la instalación de DocUpload |
| Debian/Ubuntu, Fedora | `.deb`, `.rpm` | `docu-ffacd-sync.timer` (systemd) | `docu-ffacd-dependencias.service` en segundo plano, con el instalador oficial (repositorio firmado); reintenta mientras el gestor de paquetes esté ocupado |
| Arch | `.pkg.tar.zst`, PKGBUILD | `docu-ffacd-sync.timer` | Igual, desde AUR (`nordvpn-bin`): con `paru`/`yay` si existen; si no, `makepkg` con una cuenta normal y `pacman -U` |
| AppImage | — | Solo con sesión iniciada (D18) | La app lo ofrece al abrir (con `pkexec`); si la persona dice que no, no vuelve a preguntar |

En Linux el instalador agrega las cuentas de usuario al grupo `nordvpn`. Lo que sigue siendo manual en cada cuenta: cerrar sesión y volver a entrar, iniciar sesión en NordVPN y activar Meshnet.

Probado el 2026-12-08 en contenedores limpios: `instalar-dependencias` instala NordVPN 6.1.1 en Debian 13, Fedora y Arch (en Arch sin ayudante de AUR) y agrega la cuenta al grupo. Sin probar todavía: el instalador de Windows (en particular, si NordVPN acepta `/VERYSILENT`) y el `.pkg` de macOS. Ambos se arman en el CI.

### 17.6 Ciclo de sincronización y servicio sin sesión (2026-12-08)

**Hecho:**
- `crates/docu_local/src/sync.rs`: ciclo de dos vías. Sube la cola `sync_salida` en lotes a `sync_aplicar_lote`, aplica el resultado de cada fila (fusionado con remapeo al `id_servidor`, rechazado o descartado) y baja con `sync_cambios_desde`. Sube y baja los archivos de la bóveda.
- `motor.rs`: importación del archivo de conexión y ciclo completo, que crea e hidrata la base si falta (D36). También el intervalo, con 60 min por defecto (`--intervalo-sync <min>`, entre 5 y 1440, o `DOCU_SYNC_INTERVALO_MIN`), la fecha de la última sincronización y el aviso de 2 días (D17).
- `maquina.rs` y el servicio sin sesión, descritos en 5.2.
- App (`src/sync_local.rs`, `src/conexion.rs`, `src/main.rs`): hilo de sincronización mientras la app está abierta, aviso de días sin sincronizar y estos argumentos: `--sync-once [--forzar]`, `--sync-once --todos-los-perfiles`, `--sync-once --perfil <ruta> --llave-stdin`, `--preparar-maquina` e `--intervalo-sync`. El archivo de conexión ya configura la capa local cifrada en lugar de `db_config.json`.

**Pruebas:**
- `dos_equipos_convergen` (ignorada por defecto) contra un PostgreSQL 19 desechable con `05_funciones_sync.sql`: dos analistas suben y bajan, un alta duplicada se fusiona y el segundo ciclo de A recibe los cambios de B.
- De punta a punta en un contenedor Fedora 45 limpio, como root, con un RustFS desechable:
  - `postinstalar.sh` creó la llave del equipo con `systemd-creds`.
  - La cuenta `ana` importó su archivo y quedó registrada.
  - El servicio creó su base (28 908 filas, 7 s) en un proceso que corría como `ana`, sin ningún archivo de root en su perfil. La segunda pasada no sincronizó porque no tocaba.
  - La cuenta `beto` no pudo leer el registro de `ana`, ni sobrescribirlo, ni hacerse pasar por ella.
- `docu_local` compila para Windows (`x86_64-pc-windows-gnu`, incluida la parte de DPAPI).

**Pendiente:**
- La app todavía lee y escribe en PostgreSQL (Fase 4). La base local se crea y sincroniza, pero la interfaz aún no la usa.
- Faltan las alertas en la interfaz y las solicitudes de permiso (Fase 6, parte visible).
- Sin probar en equipos reales: Windows (DPAPI y tarea de SYSTEM) y macOS (LaunchDaemon y TCC).

### 17.7 Fase 4: la app usa la base local (2026-12-08)

- `src/db/local.rs` es una fachada síncrona con la interfaz que usaba la app del crate `postgres` (`Client`, `Transaction` con `BEGIN IMMEDIATE`/`SAVEPOINT`, `GenericClient`, `ToSql`/`FromSql`, `SqlState`) sobre el pool `sqlx` de la base cifrada. Los arreglos viajan como JSON (`json_each`), los UUID como BLOB(16), las fechas como texto ISO y los booleanos como enteros.
- `src/db/client.rs` abre la base del perfil con la llave del llavero (o la contraseña del archivo de conexión). Si la base no existe, la crea con una sincronización. Si otra parte ya la está creando, espera a que aparezca: la base se hidrata en un archivo aparte y luego se renombra. La app cierra el pool antes de salir.
- Funciones SQL propias en `crates/docu_local/src/funciones.rs`, registradas en cada conexión:
  - Las que imitan la semántica de PG: `upper`/`lower` Unicode, `like` sin mayúsculas, `round` decimal, `regexp_replace`, `btrim`, `greatest`/`least`, `now`, `uuidv7`, `to_char`, `make_date`, `array_agg`, `bool_or`/`bool_and`.
  - `validar_tope_obra`, con la regla de `check_reportes_detalles_liquidaciones_tope_dias`.
- `0003_reglas_locales.sql` sustituye los disparadores BEFORE de PG con disparadores AFTER (mayúsculas, RP de la obra, tope de días de obra). Ninguno actúa mientras se aplica una bajada del servidor.
- El SQL de la app se tradujo con `scripts/desarrollo/traducir_sql_pg_a_sqlite.py` y se revisa con `scripts/desarrollo/lint_sql.py`, que hace `EXPLAIN` contra el esquema local sin compilar. Lo que el lint sigue marcando son etiquetas de log y plantillas que se arman en tiempo de ejecución.
- Reescritos a mano:
  - `DISTINCT ON` → `ROW_NUMBER()`.
  - `LATERAL` → subconsulta correlacionada.
  - `DELETE … USING` → `EXISTS`.
  - `EXCEPT ALL` → suma por renglón JSON.
  - `xmax = 0` → comparar el id devuelto con el enviado.
  - `ON CONFLICT ON CONSTRAINT` → las expresiones del índice único.
  - El prorrateo en BD ahora se calcula en Rust (`recalcular_prorrateo_tx`), porque en SQLite los importes son REAL.
- Se quitaron `depuracion_fase1.rs` y las dependencias `postgres`, `r2d2`, `r2d2_postgres`, `tokio-postgres-rustls`, `rustls` y `webpki-roots`.
- Verificado solo con `cargo check`/`cargo clippy` y el lint SQL; las pruebas (`cargo test`) no se corrieron en esta fase.

### 17.8 Fase 2: la app usa la bóveda cifrada (2026-12-08)

- `src/db/client.rs` guarda la bóveda del perfil (`crate::db::client::boveda()`) junto con la llave de datos y las rutas del perfil. La bóveda se abre al abrir la base, con la misma DEK.
- `src/rustfs.rs` conserva los nombres y firmas que usa la app, pero ya no habla con RustFS: cifra en `<perfil>/vault/` y registra cada archivo en `vault_objects` con su clave de siempre (`<Cliente>/<RP>/<Revisión>/<Subcarpeta>/...`).
  - Staging de una carga: estado `STAGED` (no se sube). Promover lo pasa a `ACTIVO` y `PENDIENTE_SUBIDA`; el rollback borra la fila y la copia cifrada.
  - Papelera: `s3_key` pasa a la ubicación `Trash` de siempre y `trash_s3_key` guarda la anterior, así que la clave original queda libre. Si el lugar en la papelera ya está ocupado, se añade `~<id>`.
  - Leer un archivo que subió el otro equipo y aún no se baja (`PENDIENTE_BAJADA`) lo baja en el momento con la conexión del perfil.
  - `ensure_*` ya no crean carpetas. La conexión a RustFS (`rustfs_config.json`, `RUSTFS_*`) y la dependencia `rust-s3` se quitaron de la app; solo `docu_local` habla con RustFS.
- `AlmacenRustfs` (cédulas) se reemplazó por `AlmacenBoveda`. `descartar` borra aquí lo que nunca se subió y marca `ELIMINADO`/`PENDIENTE_BORRADO` lo que ya está en el servidor.
- `docu_local::sync::sincronizar_archivos`:
  - Antes de subir, replica la papelera (`mover`; si el original nunca llegó, sube la copia local directo a la papelera) y los borrados.
  - Ignora `.keep`, `Trash/` y `.staging_` al listar.
  - Un archivo sincronizado que desaparece de RustFS lo retiró el otro equipo: aquí pasa a la papelera local (la copia cifrada se conserva). Un pendiente de bajar que desaparece se olvida.
- Temporales protegidos (`src/temporales.rs`): `<perfil>/tmp/`, `0700` en Unix, se vacía al arrancar y al salir.
  - Ahí van los extraídos de ZIP/RAR, la caché de cédulas de la vista y los Excel generados.
  - Ya no se usa la carpeta temporal del sistema ni `./output` fuera de las pruebas.
  - Los Excel (nóminas, liquidaciones, entregables y borradores) se entregan con "Guardar como". El entregable registrado queda además en la bóveda (categoría `Entregables`).
  - Los botones "Abrir carpeta" solo abren la carpeta donde el usuario guardó la copia.
- La reconciliación y la limpieza de cédulas leen los PDF de la bóveda y extraen el texto en memoria (`extract_with_layout_bytes`, MuPDF desde bytes), sin escribirlos en disco.
- Pendiente fuera de esta fase: la exportación SUA sigue escribiendo directo en la carpeta que elige el usuario (ya es un "Guardar como").
- Pruebas nuevas:
  - Bóveda de la app: guardar/listar/leer/reemplazar, staging, papelera, descartar y bajada en el momento.
  - `docu_local`: sincronización de archivos entre dos equipos con RustFS en memoria.

### 17.9 Fase 6: permisos, alertas, recálculo y candado de mantenimiento (2026-12-08)

- **Solo lectura en la propia base** (`crates/docu_local/migraciones/0004_permisos_locales.sql`, esquema local 2).
  - La vista `revisiones_bloqueadas` aplica la misma regla que `sync_puede_editar` del servidor: una revisión está bloqueada si tiene dueño, el dueño es otro y no hay permiso `APROBADO` vigente (temporal no vencido o transferencia).
  - Disparadores BEFORE en `revisiones` y en sus tablas de revisión (las de `sync_tablas_revision`) abortan con `SOLO_LECTURA: ...`. Así ningún camino de la app escribe en una revisión ajena por descuido.
  - Los de UPDATE listan las columnas (sin `updated_at`/`inserted_at`), para que el `UPDATE ... SET updated_at` anidado de la captura no vuelva a evaluar el permiso.
  - No actúan durante una bajada del servidor ni sin analista en sesión. El analista en sesión se guarda en `sync_estado.analista_actual` al elegirlo.
  - `DbPool::abrir` aplica el esquema nuevo a las bases ya creadas.
- **Permisos** (`src/db/permisos.rs`): estado de edición, solicitar (temporal o transferencia), aprobar con vigencia en horas (la transferencia cambia `id_analista_responsable`), rechazar, revocar, cancelar y listar (el estado `EXPIRADO` se calcula). Cada acción sincroniza de inmediato en segundo plano.
- **Alertas** (`src/db/alertas.rs`): listado (todas o no leídas, por revisión), conteo y marcar como leídas. El detalle JSON se muestra como texto legible.
- **Interfaz** (`ui/colaboracion_modal.slint`, `src/colaboracion_view_logic.rs`):
  - Botón con insignia en la barra superior que abre "Permisos y alertas" (alertas no leídas y solicitudes por responder).
  - Franja de solo lectura con "Solicitar permiso", o de "editando con permiso hasta ...".
  - Al abrir una revisión con alertas no leídas, se muestran filtradas a esa revisión.
  - Los contadores se refrescan cada minuto.
- **Recálculo (9.2):**
  - Al bajar cambios de cédulas, `docu_local` anota los RP afectados en `sync_estado.rp_por_recalcular`. Tras cada sincronización, la app recalcula solo las revisiones editables de esos RP (`src/db/recalculo_sync.rs`).
  - Cargar cédulas en una revisión ajena guarda las cédulas (son del RP) pero no recalcula sus reportes.
  - La reparación de cédulas solo recalcula las revisiones editables.
- **Candado de mantenimiento (9.6):**
  - `sync_local::con_candado_mantenimiento` exige conexión, toma `pg_try_advisory_lock` en una conexión propia, sincroniza antes, ejecuta, sincroniza después y suelta el candado siempre.
  - Lo usan la reparación de cédulas y la fusión de empleados duplicados.
  - Limitación: si otra parte del programa ya está sincronizando, la sincronización previa no espera a que termine.

### 17.10 Fase 7: rehidratación y contraseña del analista (2026-12-08)

- **Rehidratación** (`docu_ffacd --rehidratar [--forzar]`, `docu_local::motor::rehidratar`):
  1. Primero sincroniza para subir lo pendiente.
  2. Cuenta lo que sigue sin subir (`sync_salida` no enviado y archivos de la bóveda pendientes de subir, papelera o borrado). Si hay algo, o si la subida falló, se niega salvo con `--forzar`.
  3. Con el candado de sincronización, aparta la base (`docupload.db.rehidratada-<fecha>`; nunca se borra).
  4. La vuelve a crear e hidratar desde el servidor.
  - Se corre con la app cerrada: la app no toma el candado de sincronización mientras tiene la base abierta.
- **Cambio de contraseña (11.4):**
  - En el selector de analista, botón "Contraseña del servidor" (`ui/contrasena_modal.slint`, `src/contrasena_view_logic.rs`).
  - "Cambiar en el servidor" (`motor::cambiar_contrasena`) se conecta con la contraseña actual y ejecuta `ALTER ROLE CURRENT_USER PASSWORD '<verificador SCRAM-SHA-256>'`. El verificador se calcula en el equipo (`docu_local::scram`), así que la contraseña en claro no viaja ni queda en los registros del servidor. Después reescribe `credenciales.enc`.
  - "Solo actualizar este equipo" (`motor::actualizar_contrasena_local`) es para cuando se cambió en otro equipo: comprueba que el servidor acepte la contraseña nueva antes de guardarla.
  - Mínimo 12 caracteres.
  - Probado contra PostgreSQL 19 desechable (prueba ignorada `remoto::tests::cambia_la_contrasena_con_scram`).
- **Alta de analistas y consolidación** (11.3 y 12.1): quedan en `scripts/servidor/nuevo_analista.sh` (alta y `RESTABLECER=1`) y `scripts/servidor/migrar_local_a_servidor.sh`, que corre el administrador. La app no guarda credenciales de administrador.

### 17.11 Fase 8: servidor de prueba, CI y pruebas de punta a punta (2026-12-08)

- **`scripts/servidor/00_esquema_base.sql`** (solo para pruebas y CI): esquema del servidor sin datos, dueños ni permisos, volcado de la copia desechable. 01–05 se aplican encima y mandan las versiones del repositorio.
- **`scripts/desarrollo/servidor_de_prueba.sh <url_superusuario>`** prepara desde cero un servidor de prueba:
  1. Borra y recrea `firma_fiscal_acd`. Por eso solo acepta `127.0.0.1` o `localhost`.
  2. Aplica 01 y 00, y luego 02–05 dos veces, para comprobar que son idempotentes.
  3. Siembra un cliente y crea `analista_prueba_a` y `analista_prueba_b`.
  4. Imprime los `export DOCU_PRUEBA_*` de las pruebas ignoradas.
  - Usa `psql` 16+ o `docker run postgres:19 psql`.
- **`.github/workflows/pruebas.yml`** (ramas distintas de master, PR y manual):
  - `compilar`, en Linux, Windows y macOS: check del workspace, clippy de `docu_local` con `-D warnings` y sus pruebas; en Linux, también las del binario.
  - `punta_a_punta`: PostgreSQL 19 como servicio, `servidor_de_prueba.sh` y las tres pruebas ignoradas (`hidrata_desde_servidor_de_prueba`, `dos_equipos_convergen`, `cambia_la_contrasena_con_scram`).
  - Aún no se ha ejecutado en GitHub.
- **Error encontrado por las pruebas de punta a punta y corregido:**
  - 57 columnas del servidor son `character(n)` (RFC, CURP, NSS, folio, `mes_periodo`, registro patronal…). PostgreSQL las rellena con espacios y los ignora al comparar; SQLite no.
  - Efecto: un RFC de 12 caracteres llegaba como `'CPR010101AAA '`. Las búsquedas exactas locales no lo encontraban, y la regla de mayúsculas encolaba una "corrección" en cada edición.
  - Corrección: `valores::desde_pg` quita los espacios finales de esas columnas (como el cast `bpchar → text`). Esquema local versión 3: limpia una sola vez las bases ya hidratadas, sin encolar cambios ni disparar reglas o permisos.
- **Ajustes de `dos_equipos_convergen`:** valores en mayúsculas, como los manda la interfaz. La fusión de B cuenta 2 filas: su alta y la corrección a mayúsculas de la regla local.
- **Resultado contra un PostgreSQL 19 nuevo** (contenedor desechable, borrado al terminar): las tres pruebas de punta a punta pasan. `docu_local` 54 ok, app 442 ok.

**Pendiente fuera de este equipo** (no se puede probar aquí):
- Primera ejecución del flujo de CI en GitHub.
- Windows real: DPAPI, tarea programada de SYSTEM e instalador.
- macOS real: LaunchDaemon, llavero y TCC.
- Rehidratación de punta a punta con datos reales y un RustFS de prueba.
- Consolidación real con `migrar_local_a_servidor.sh` en el servidor central.

### 17.12 Correcciones finales y verificación con el binario (v0.6.5, 2026-12-08)

- **Limpieza:**
  - clippy de la app sin advertencias (antes 16, todas de estilo).
  - Fuera las funciones sin efecto `ensure_bucket_exists`, `ensure_revision_structure` y `ensure_all_existing_structures_in_rustfs` y los hilos que las llamaban.
  - Fuera el `allow(dead_code)` de `entregable_logic`.
  - El texto de registro de `cedulas.rs` ahora coincide con la consulta real.
  - `lint_sql.py` ya no cuenta como errores las etiquetas de registro, mensajes y palabras sueltas: 0 errores y 809 sentencias revisadas.
- **Llavero en Linux (error real):**
  - El Secret Service rechazaba la DEK guardada como 32 bytes binarios ("invalid UTF-8 … use application/octet-stream"), y `--sync-once` no podía abrir el perfil sin pedir la contraseña.
  - Ahora se guarda como hexadecimal en texto. Las entradas binarias antiguas (Windows/macOS) se siguen leyendo, y una entrada ilegible se ignora y se reescribe.
- **Registro de la app:** se descartan los INFO/DEBUG de bibliotecas ruidosas (`zbus`, `tracing`, …). En 30 s eran 195 de 202 líneas.
- **Verificación con `cargo build`**, perfil portable con PostgreSQL 19 y RustFS desechables:
  - `--importar-conexion` y `--sync-once` crean `docupload.db` cifrada en disco (sin cabecera `SQLite format 3`) e hidratada.
  - Un cliente creado en el servidor baja y queda en la SQLite local; el RFC de 12 caracteres llega sin relleno.
  - Un cliente creado con la capa de la app (`create_cliente`) queda en SQLite y sube al servidor en la siguiente sincronización.
  - La app gráfica arranca con la base local sin errores.
  - Un proceso que termina sin cerrar el pool da SIGSEGV (ya documentado en `DbPool::cerrar`). La app cierra el pool global al salir y `--sync-once` termina limpio.
