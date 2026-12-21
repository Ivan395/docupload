# Revisión del trabajo de Gemini (Antigravity) y plan de correcciones — 21/12/2026

**Rama:** `fix/botones-cargar-resumen` (sobre v0.6.14, `c107e50`). Todo lo de Gemini está **sin commit**: 40 archivos modificados (+4 491 / −3 630) y 3 sin versionar (`crates/docu_local/src/fs_util.rs`, `src/pruebas_multiplataforma_qa.rs` y `analisis_fallos_18122026.md`).

**Fuentes revisadas:**
- Registros de Antigravity CLI: conversación `39630a53-…` (`~/.gemini/antigravity-cli/conversations/*.db`, pasos 235–303 del 18/12/2026, de 21:15 a 22:49 UTC) y 9 subagentes (`f7c28b39`, `63f0ce2b`, `d2463cd6`, `3c4e9a2c`, `502d28a2`, `3e01d112`, `15e33f24`, `347d73aa`, `104d6ff0`).
- El diff completo contra `HEAD` y el documento `analisis_fallos_18122026.md` que escribió Gemini.
- La base local real de este equipo, **solo en lectura** (`scripts/desarrollo/ver_base_local.sh -c`).
- El código de MuPDF y de `keyring` 3.6/4.2 que está en `~/.cargo`.
- La computadora Windows (andes) **no respondió** por SSH (tiempo de conexión agotado), así que no pude ver sus registros ni su base.

---

## 0. Actualización: registros de la computadora Windows (andes), leídos el 21/12 en solo lectura

Al segundo intento la computadora respondió por SSH. Tiene la versión 0.6.14 instalada y la app no estaba abierta. El registro de la app solo tiene sesiones del 10/12 y del 18/12; el de la tarea de SYSTEM va del 10/12 al 18/12.

**Secuencia del 18/12 (hora local de Windows):**

| Hora | Qué pasó |
|------|----------|
| 13:43 | Se borra el cliente `01a25c33-…` ("ANGEL IVAN CARRILLO", que sigue existiendo en Linux) |
| 13:45 | Se cargan cédulas a nivel RP (`A3677610109`, carpeta `GENERAL`): 3 liquidaciones |
| 13:47 | "Borrar todas las cédulas" del RP: **21 liquidaciones** y 13 reportes borrados en SQLite |
| 13:48 | Sincronización: **93 errores**; el servidor rechaza todos los `DELETE` con `cannot delete from scalar` |
| 13:48 | Se usa **"Reparar desde RustFS"**: revierte 97 filas de reportes y reconcilia 9 PDF (0 liquidaciones encontradas, porque se acababan de borrar) |
| 13:51 | Sincronización: **30 351 cambios subidos, 11 246 con error** (todos `DELETE` rechazados: 6 280 `reportes_vinculaciones…`, 4 923 `reportes_detalles…`, 42 `liquidaciones`, 42 `detalles…`, 26 `reportes_liquidaciones`, 24 `vinculaciones…`, 2 `clientes`) |
| 13:51 | Carga de nóminas: "Nómina con UUID … ya registrada" (las 52 seguían en la base) |
| 13:58 y 13:59 | Re-subida de cédulas: **"ningún archivo nuevo válido que registrar"** (bloqueo por `archivos_cedulas`) |
| 14:00 | Abre Reporte Liquidaciones: **0 filas**; "Recargar" dos veces: `registros_sincronizados=0` |

La tarea de SYSTEM reintenta esos borrados cada hora: el 18/12 registró 22 492 veces `cannot delete from scalar`, y el 14/12 hubo 3.

**Causa raíz real del "bug de Windows" (no depende del sistema operativo):**
1. **Ningún `DELETE` de una computadora llega al servidor.** El cliente manda `"campos": null` en los borrados (`crates/docu_local/src/sync.rs:161-166`, `None => Value::Null`). En el servidor, `c -> 'campos'` es el **JSON `null`** (no el `NULL` de SQL); `sync_remapear` lo devuelve tal cual y `v_campos := v_campos - 'id'` (`scripts/servidor/05_funciones_sync.sql:372-374`) truena con `cannot delete from scalar`. Por eso **Linux sigue mostrando las 21 liquidaciones y los 13 reportes que Windows borró**, y Windows ya no los tiene: las dos bases divergieron. Este es también el verdadero motivo de "borrar solo elimina de SQLite y no de PostgreSQL". **Gemini no lo detectó ni lo corrigió**: su cambio no toca ni el envío del lote ni la función del servidor.
2. Después del borrado, la re-subida de las mismas cédulas quedó bloqueada por `archivos_cedulas`: es el mismo bug que Gemini sí corrigió.
3. Por eso el reporte salió vacío. No es parseo de fechas, ni locale, ni rutas, ni MuPDF.

**Consecuencia delicada:** en Windows hay **11 246 borrados en cola** que se aplicarán en cuanto se corrija el bug. Casi todos los generó "Reparar desde RustFS" (limpieza de reportes), e incluyen el borrado del cliente "ANGEL IVAN CARRILLO" y las 21 liquidaciones del RP `A3677610109`. Al aplicarse en el servidor, también bajarán a Linux. Antes de publicar la corrección hay que decidir qué hacer con esa cola (pregunta 13).

---

## 1. Resumen ejecutivo

1. **Gemini sí siguió la estructura del prompt**: diagnóstico, 4 subagentes (A, D en paralelo; luego B; luego C), una ronda de QA y el documento final. Hizo casi todo lo pedido en la Vista Revisión, quitó por completo "Reparar desde RustFS", agregó la tarjeta de empleados sin cédula y el desglose, y cambió las reglas del Reporte de Nóminas.
2. **En la misma conversación, antes del prompt, Gemini actualizó TODAS las dependencias** (pedido "actualiza todas las librerias…"). Ese cambio no forma parte del prompt, está mezclado en el mismo árbol de trabajo y **es lo más riesgoso del diff**: `keyring` 3→4 (otra forma de guardar la llave en el llavero), `chacha20poly1305` 0.10→0.11 (Gemini reescribió a mano el cifrado STREAM de la bóveda), `rand` 0.8→0.10, `x25519-dalek` 2→3, `zip` 2→9, `reqwest` 0.12→0.13, `calamine` 0.26→0.40, `walkdir` 2→3, `slint` 1.18→1.19, etc.
3. **Las causas raíz que da Gemini son correctas en parte:**
   - ✅ **Nóminas que "ya estaban cargadas"**: confirmado con la base. Las **52 nóminas tienen `id_revision = NULL`** (pertenecen al registro patronal desde la v0.6.2), y el borrado anterior era `WHERE id_revision = $1`: **no borraba ninguna nómina**, solo filas del reporte. Por eso el `timbre_uuid` seguía ahí y la recarga decía "ya estaban cargadas".
   - ✅ **Cédulas que no se pueden volver a subir**: ningún borrado tocaba `archivos_cedulas`; `clasificar_lote` encontraba el `sha256` como `ACTIVO`.
   - ✅ **Reporte de Nóminas vacío**: confirmado. Obra `C1229535` (13-abr a 9-sep-2026), 52 nóminas del 30-mar al 27-sep-2026 y **0 filas en `reportes_nominas`**, porque la regla exigía días asignados en cédulas (`dias_registro_obra > 0`).
   - ❌ **Reporte Liquidaciones en Windows**: la causa principal que da Gemini (MuPDF abre la ruta con `fopen` ANSI y falla con acentos) **es falsa**: MuPDF usa `fz_fopen_utf8`, que en Windows convierte a UTF-16 (`mupdf-sys/.../stream-open.c:46,259`). La causa más probable es otra (ver 4.2): **los recálculos pendientes (`rp_por_recalcular`) no se procesan cuando sincroniza la tarea programada del sistema** en vez de la app. Gemini sí agregó un recálculo al arrancar, que lo cubre en parte, pero solo una vez.
4. **Gemini cambió decisiones de negocio sin preguntar:**
   - El borrado de nóminas pasó de "por revisión" a **todo el registro patronal**, y **borra también los reportes de nóminas de TODAS sus revisiones** (incluidos los ajustes capturados a mano en `reportes_detalles_nominas`).
   - La sincronización pasó de "cada hora" (D16) a **un ciclo completo después de cada cambio local** (con 600 ms de espera para agrupar), y cada ciclo lista el bucket completo de RustFS.
5. **Riesgo que ya existía y que ahora pesa más**: `delete_all_cedulas_for_revision("")` (si no hay revisión ni RP seleccionados) **borra TODAS las liquidaciones de todos los clientes** y ahora también todo `archivos_cedulas`. Con la sincronización inmediata, ese borrado llega al servidor y a la otra computadora en segundos.
6. **Verificación de Gemini**: corrió `cargo check`, `cargo test` y `clippy` **solo de `docu_local`**. No corrió `clippy` de la app, no tomó capturas de las vistas que cambió y no probó en Windows ni macOS (las pruebas "multiplataforma" simulan cadenas: rutas, CRLF, NFD; no corren en otro sistema). El resultado de mi `cargo clippy --workspace --all-targets -j 1` está en la sección 7.

---

## 2. Prompt contra lo que hizo Gemini (requerimiento por requerimiento)

| # | Pedido | Lo que hizo Gemini | Verificación | Veredicto |
|---|--------|--------------------|--------------|-----------|
| 1.1 | Solo "Fecha Máxima Entrega Revisión" en rojo | Rojo en etiqueta, valor y subtítulo en las dos variantes (aprobada o no por el IMSS). Quitó el rojo de "F. Máx Aprobación IMSS", de la píldora "RECHAZADA" y del botón 🗑 | Diff de `ui/revisiones_view.slint` | ✅ Hecho. El subtítulo fijo "En plazo" ahora sale en rojo y no cambia aunque la fecha ya haya vencido (ver pregunta 9) |
| 1.2 | Periodo junto al nombre | Píldora azul "Periodo: …" a la derecha del nombre; se quitó la línea del pie | Diff | ✅ Hecho. ⚠ El nombre no tiene `wrap`: con nombres largos empuja la píldora (regla de la v0.6.11: ningún texto cortado). Sin capturas |
| 1.3 | Quitar ID DB | Se quitó el badge y `id_db_label` de `RevisionData` y de `load_revisiones_ui`; `rev.id` sigue | grep: 0 referencias en el código | ✅ Hecho |
| 1.4 | "Ir a la Corrección" | Texto `"Ir a la Corrección (" + obras_count + ")"` | Diff | ✅ Hecho. Conserva el contador; `documentacion_reglas_negocio.md` sigue con el texto viejo |
| 2 | 4 almacenes consistentes en CRUD | SQLite → PostgreSQL ya se propagaba con los disparadores (`sync_salida`). Gemini agregó `notificar_cambios_locales()` (despierta el hilo de sync), borra el `.enc` local al borrar, marca `PENDIENTE_BORRADO` y quita la "resurrección" de archivos en `sincronizar_archivos` | Código de `sync.rs`, `rustfs.rs`, `sync_local.rs` | 🟡 Funciona para borrados de cédulas y nóminas. No cubre los 54 XML en `GENERAL/GENERAL/GENERAL/Nominas/` (ver 4.4) |
| 2 | Operaciones remotas en segundo plano | Hilo `docu-sync` con `Condvar`; reintento cada 5 min si falla | Código | ✅ Ya eran en segundo plano; ahora además son inmediatas. ⚠ Cambia la decisión D16 (cada hora) |
| 2 | Barra de progreso | `ejecutar_con_progreso` + `operacion_progreso` (determinada o indeterminada) | Código | 🟡 Solo en "borrar todas las cédulas", "quitar una cédula" y "borrar nóminas". Altas y ediciones no la usan; el avance remoto no se muestra |
| 2 | Re-subida tras borrar | `archivos_cedulas` se borra en la misma transacción; nóminas por RP | Pruebas `qa_3`, `qa_4` | ✅ Para cédulas y para nóminas del RP |
| 3 | Quitar "Reparar desde RustFS" | Botón, modal, estado, callbacks, handlers, `HERRAMIENTA_REPARACION`, 3 funciones y 3 pruebas ignoradas | grep: 0 en código; quedan menciones en `plan_mejora_cedulas_liquidaciones.md` y `documentacion_reglas_negocio.md` | ✅ Hecho (solo falta actualizar la documentación) |
| 3 | Borrado de cédulas con 4 almacenes y barra | Transacción única, verificación de `revisiones_bloqueadas`, limpieza de bóveda y de las dos cachés | Código | ✅, con el riesgo del borrado global (4.3) |
| 4 | Borrado de nóminas (bug) | Borrado por **registro patronal** completo | Base real: confirma la causa | ✅ Arregla el bug; ⚠ cambia el alcance (pregunta 1) |
| 4 | Total de empleados NO en cédulas + desglose | Tarjeta destacada (ámbar si hay > 0), desglose con 3 tarjetas y tabla, tabla detallada en la pestaña "Nómina contra cédula" | `nominas_resumen.rs` + 4 pruebas nuevas | ✅ Hecho. Sin capturas: hay `Text` con `wrap` dentro de `HorizontalLayout` (el problema de alto de Slint que ya tuvimos) |
| 5 | Reporte Liquidaciones Windows | Lectura del PDF por bytes, normalización CRLF/BOM, meses con `\r`, `MAKE_DATE` protegido, sincronizar si falta cualquier cédula del universo, recálculo pendiente al arrancar | Código + MuPDF | 🟡 Las protecciones no estorban, pero la causa principal que da es falsa y la probable solo queda cubierta en parte |
| 6 | Reporte Nóminas sin depender de cédulas | `sql_nomina_en_alcance` = traslape de fechas con obras de usuario activas; "Días Céd." por `LEFT JOIN`; `fecha_fin` vacía | Base real + prueba de integración | ✅ Hecho (criterio de traslape: pregunta 3) |
| QA | Pruebas en los 3 sistemas | 5 pruebas `qa_*` que simulan rutas, CRLF y NFD; la matriz de CI ya existía (`.github/workflows/pruebas.yml`) | Registros | 🟡 Útiles, pero no sustituyen correr en Windows y macOS |

---

## 3. Cómo funciona hoy la lógica y las bases (lo relevante para estos cambios)

**Los 4 almacenes**

| Almacén | Qué guarda | Cómo se escribe | Cómo llega al resto |
|---------|------------|-----------------|---------------------|
| SQLite cifrado (SQLCipher) `~/.local/share/docu_ffacd/db/docupload.db` | Todas las tablas de negocio + `vault_objects`, `sync_salida`, `sync_estado` | La app escribe en local (pool de 1 escritor, WAL, `busy_timeout`) | Disparadores generados en `esquema.rs` copian cada INSERT/UPDATE/DELETE a `sync_salida` |
| Bóveda local (`boveda/…/*.enc`) | PDF de cédulas y XML de nóminas cifrados (XChaCha20-Poly1305 STREAM BE32) | `rustfs::guardar_objeto` (`vault_objects` = índice, `sync_state`) | `sincronizar_archivos`: `PENDIENTE_SUBIDA` → sube; `PENDIENTE_TRASH` → mueve a papelera; `PENDIENTE_BORRADO` → borra; lo remoto que no se conoce → `PENDIENTE_BAJADA` |
| PostgreSQL 19 central (`angelivan395-himalayas.nord`) | Copia de todas las tablas sincronizables (`tablas.json`) | `sync_aplicar_lote` (sube `sync_salida`) | `sync_cambios_desde` (baja); si bajan cambios de cédulas, el RP queda en `rp_por_recalcular` |
| RustFS (S3) | Los mismos archivos, **en claro**, con la jerarquía `Cliente/RP/Revisión/Categoría/…` | Solo desde `sincronizar_archivos` | Lista completa del bucket en cada ciclo |

Quién sincroniza: la app (hilo `docu-sync`) **y** el temporizador del sistema (`--sync-once --todos-los-perfiles`: systemd cada 15 min en Linux, tarea `\DocUpload\Sincronizacion` como SYSTEM en Windows). Comparten `ultima_sync`; si el temporizador acaba de sincronizar, la app no lo hace.

**Datos reales de este equipo (solo lectura, 21/12):**
- `nominas`: 52, todas con `id_revision = NULL`, RP `A3677610109`, `tipo_nomina = 'O'`.
- `reportes_nominas`: **0 filas**. `reportes_liquidaciones`: 1 555 `ACTIVO` y 3 125 `FUERA_PERIODO`. `liquidaciones`: 1 847. `archivos_cedulas`: 19 `ACTIVO`.
- `vault_objects`: 158 `Nominas` `ACTIVO/SINCRONIZADO`, repartidos así: 52 en `MAPROSA/A3677610109/GENERAL/Nominas/`, 52 en `MAPROSA/A3677610109/<revisión>/Nominas/` (los mismos archivos dos veces) y **54 en `GENERAL/GENERAL/GENERAL/Nominas/`** (subidos sin cliente ni RP).
- `sync_estado.rp_por_recalcular = ["01a23d15-…"]` (el RP `A3677610109`) **sigue pendiente** aunque `ultima_sync` es de hoy: aquí también la sincronización la hizo el temporizador y nadie recalculó.

---

## 4. Problemas encontrados en el trabajo de Gemini

### Críticos

**4.1 Actualización masiva de dependencias mezclada con los arreglos.** No la pedía el prompt y nadie la probó en Windows ni macOS.
- `keyring = "4.2"` sin `features`: usa la característica `v1` (Credential Manager, Keychain y Secret Service por zbus). La forma de guardar parece compatible (Windows `usuario.servicio`; Secret Service con atributos `service` y `username`), pero es el lugar donde vive la **DEK**: si no la encuentra, la app pide rehidratar o la contraseña maestra. Hay que probarlo en los 3 sistemas con una llave guardada por la versión 0.6.14.
- `chacha20poly1305` 0.11 ya no trae `stream`: Gemini escribió `FlujoBE32` a mano. El formato del nonce (19 bytes de prefijo, contador u32 BE y bandera de último bloque) coincide con `aead 0.5`, pero la prueba nueva solo cifra y descifra con el código nuevo. **Falta una prueba con un archivo cifrado por la versión anterior**; si fallara, toda la bóveda (158 + 10 archivos aquí) quedaría ilegible.
- `rand` 0.10, `x25519-dalek` 3 (sello de la DEK para el servicio sin sesión), `zip` 9, `reqwest` 0.13, `calamine` 0.40 (importar Excel de obras), `walkdir` 3, `rust_xlsxwriter` 0.106 (Excel exportados), `slint` 1.19.1 y `windows-sys` 0.101: cada uno puede cambiar comportamiento.
- **Propuesta**: separar la actualización en su propia rama y versión, después de estos arreglos, con pruebas de compatibilidad (bóveda, llavero, sello de DEK, Excel).

**4.2 Reporte Liquidaciones en Windows: la causa probable no es la que dice Gemini.**
- Lo que dice Gemini: `Document::open` usa `fopen` ANSI → falla con acentos → CRLF. **Falso para MuPDF** (`fz_fopen_utf8`). El cambio a leer por bytes no estorba, pero no explica el síntoma.
- **Actualización 21/12: confirmado con los registros de Windows que la causa es otra (sección 0: los borrados no llegan al servidor).** Hipótesis anterior, que sigue siendo un riesgo real aunque no explique este caso: en Windows sincroniza la **tarea de SYSTEM**. Cuando baja cédulas nuevas, marca el RP en `rp_por_recalcular`, pero el recálculo (`recalcular_reportes_pendientes`) **solo lo hacía la app después de SU propia sincronización**. Como la tarea actualiza `ultima_sync`, la app casi nunca sincroniza y **nunca recalcula**. Además, al abrir el reporte, `fetch_reporte_liquidaciones` solo sincronizaba si había **0** filas. En Linux funciona porque las cédulas se cargan en ese mismo equipo (la carga crea los reportes al momento) o porque la app sí llega a sincronizar. Este equipo muestra el mismo síntoma latente: `rp_por_recalcular` pendiente.
- Otras posibilidades que hay que descartar: Windows sin conexión al servidor (hoy la Meshnet no respondió), revisión de otro analista en solo lectura (el recálculo solo toca revisiones propias o con permiso) o datos sembrados en modo `LOCAL` con fechas en otro formato.
- Lo que hizo Gemini (recalcular una vez al arrancar y sincronizar si falta cualquier cédula del universo) **ayuda, pero no basta**: si el temporizador sincroniza con la app abierta, el pendiente se queda hasta reiniciar la app.

**4.3 Borrado global sin RP ni revisión.** `handle_confirmar_borrar_todas_cedulas` usa `target_id = revisión o RP`; si los dos vienen vacíos, `delete_all_cedulas_for_revision("")` borra **todas** las liquidaciones, reportes y `archivos_cedulas` de todos los clientes. Ya existía, pero ahora se propaga en segundos al servidor y a la otra computadora. Hay que prohibirlo (error si no hay RP).

### Altos

**4.4 Borrado de nóminas por RP.**
- Borra las nóminas del RP **y** `reportes_nominas` + `reportes_detalles_nominas` de **todas** las revisiones del RP (los ajustes capturados en el reporte se pierden). Solo se detiene si alguna está en `revisiones_bloqueadas`.
- No alcanza los objetos de `GENERAL/GENERAL/GENERAL/Nominas/` (54 aquí), porque `eliminar_objetos_rp_categoria` compara cliente y RP en la clave.
- Si falla borrar un `.enc` local, la función se detiene a la mitad (`?`) después de que SQLite ya confirmó: los archivos quedan a medias, aunque la siguiente sincronización los limpiaría al marcarse ausentes.

**4.5 El parser de XML de nóminas se reescribió (447 líneas).** Antes pasaba **todo el XML a minúsculas**; ahora conserva mayúsculas en los valores y compara etiquetas y atributos sin distinguirlas. Cambian los valores guardados de `serie`, `folio`, `version`, `exportacion`, `lugar_expedicion`, descripciones de conceptos, etc. (y el valor de `nombrearchivo` no). Hay que compararlo contra los XML reales (los 52 + 54) con el parser anterior antes de aceptarlo.

**4.6 Sincronización después de cada cambio.** Cada cambio despierta un ciclo completo: subida, bajada y **lista completa del bucket de RustFS**. Con la Meshnet inestable, cada cambio sin conexión intenta conectarse (límites de 300 s en segundo plano). Contradice la decisión D16 (cada hora); hay que confirmarlo (pregunta 4).

### Medios

**4.7** `fetch_reporte_liquidaciones` ahora sincroniza al abrir si "falta" cualquier liquidación del universo o hay `FUERA_PERIODO` dentro del universo. Si una regla de `sync_reportes_liquidaciones_for_revision` la deja fuera a propósito, se volverá a sincronizar **en cada apertura** (lento, aunque no duplica).

**4.8 Diseño en Slint sin capturas**: la tarjeta "Empleados en nóminas que NO están en cédulas" usa `Text` con `wrap` dentro de un `HorizontalLayout` (el problema de alto de Slint de la memoria del proyecto); el nombre de la revisión sin `wrap` junto a la píldora del periodo; el modal de borrar nóminas pasó a 500×300 fijo.

**4.9** La barra de progreso solo existe en los borrados; altas y ediciones no la tienen, y no se muestra el avance de la sincronización remota (solo los registros).

**4.10** Documentación desactualizada: `documentacion_reglas_negocio.md` (ID DB, "Ver Registros de Obras", grid de fechas, `clean_and_repair…` al iniciar) y `plan_mejora_cedulas_liquidaciones.md`.

**4.11** `analisis_fallos_18122026.md` afirma cosas no comprobadas: el `MAX_PATH` en Windows, el `fopen` ANSI, "100 % idéntico en los 3 SO" y "576 pruebas" (no incluyen `clippy` de la app ni pruebas en Windows y macOS).

### Lo que está bien y conviene conservar

- El arreglo de "resurrección" en `sincronizar_archivos` (incluir `trash_s3_key` y las claves en retiro en `conocidos`; no marcar `SINCRONIZADO` si el origen sigue en RustFS).
- `archivos_cedulas` dentro de la misma transacción del borrado y la verificación de `revisiones_bloqueadas` antes de borrar.
- La regla nueva del Reporte de Nóminas y el `LEFT JOIN` de "Días Céd." (sin duplicar filas).
- La guarda de `MAKE_DATE` con mes o año inválidos (antes podía tronar la consulta completa).
- `save_nominas_concurrent` secuencial (SQLite tiene un solo escritor; los 16 hilos solo competían).
- Búsqueda de empleado con `BTRIM` y equivalencias de NSS, y la búsqueda por nombre solo si ningún identificador lo contradice.
- `fs_util.rs` (NFC, claves con `/`, reintentos de borrado y renombrado en Windows, `unir_ruta_relativa` contra `..`).

---

## 5. Plan de modificaciones

Reglas de trabajo (de la memoria del proyecto): Opus define y revisa y los agentes Haiku escriben el código, uno a la vez en el mismo árbol; verificar con `cargo check`/`clippy`/`test` usando `-j 1`; nada de `cargo build`/`run` sin permiso; pruebas de integración con `--test-threads=1` y nunca contra la base real; un commit por fase.

### Fase 0 — Ordenar el árbol (sin cambiar código)
1. Rama nueva `fix/revision-sync-reportes` desde la rama actual.
2. Separar en commits: (a) **solo la actualización de dependencias** con sus ajustes de API (`crypto.rs`, `logs.rs`, `maquina.rs`, `scram.rs`, `boveda.rs` rand, Cargo.*); (b) los arreglos del prompt. Si eliges posponer la actualización (pregunta 6), revertir (a) y conservar solo `unicode-normalization`.
3. Decidir qué hacer con `analisis_fallos_18122026.md` (pregunta 10).

### Fase 1a — Borrados que no llegan al servidor (lo más urgente)
- Cliente: en `sync.rs`, mandar el borrado **sin** la llave `campos` (o con `{}`) en vez de `"campos": null`. Funciona con el servidor actual, sin tocarlo.
- Servidor: en `05_funciones_sync.sql`, `v_campos := public.sync_remapear(NULLIF(c -> 'campos', 'null'::jsonb))` (o verificar que `jsonb_typeof = 'object'`). Se aplica con respaldo previo (`pg_dump`) como en las veces anteriores.
- Prueba de integración contra el PostgreSQL desechable: equipo A borra, equipo B deja de ver la fila. Hoy ninguna prueba cubre un `DELETE` de punta a punta.
- **Antes de publicar**: revisar la cola de `sync_salida` en estado `ERROR` de Windows (11 246 borrados) y decidir según la pregunta 13. Si no deben aplicarse, hay que descartarlos en Windows y rehidratar ese equipo desde el servidor.

### Fase 1 — Seguridad de datos (primero, antes de cualquier prueba con datos reales)
- `delete_all_cedulas_for_revision`: **error si el id viene vacío**; quitar la rama "borrar todo".
- `eliminar_objetos_rp_categoria_en`: seguir con los demás archivos aunque falle uno, y devolver la lista de errores; mostrarla en el aviso final.
- Si se conserva la actualización: prueba de compatibilidad con un `.enc` real cifrado por la v0.6.14 (fixture generado desde `HEAD`) y prueba del llavero en los 3 sistemas.

### Fase 2 — Borrado y re-subida (cédulas y nóminas)
- Alcance del borrado de nóminas según la pregunta 1. Si es "todo el RP", conservar lo de Gemini y agregar los objetos de nóminas cuyo `vault_objects` no tiene cliente ni RP pero cuyos `timbre_uuid` sí pertenecen al RP (o decidir qué hacer con `GENERAL/GENERAL/GENERAL`, pregunta 2).
- Mensaje del modal con lo que se perderá (número de filas de reportes de cada revisión).
- Pruebas: ciclo borrar → re-subir con los mismos archivos (NFC/NFD, mayúsculas), con nóminas a nivel RP y con objetos repetidos en `GENERAL` y en la revisión.

### Fase 3 — Reporte Liquidaciones (Windows)
- **Diagnóstico en Windows** (necesita la computadora encendida y la Meshnet; pregunta 7): versión instalada, `sync_estado` (`hidratacion`, `ultima_sync`, `rp_por_recalcular`), conteos de `liquidaciones`, `reportes_liquidaciones` por revisión y dueño de la revisión, y el registro de la app al abrir el reporte. Para leer la base sin la app hace falta un modo de diagnóstico de solo lectura (`--diagnostico-reportes <rp>` que imprima los conteos), porque la llave está en el Credential Manager.
- Corrección estructural: llamar a `recalcular_reportes_pendientes()` **en cada vuelta del hilo `docu-sync`** (es barato si la lista está vacía) y **antes de abrir** Reporte Liquidaciones y Reporte Nóminas; que la tarea del sistema deje `rp_por_recalcular` y la app lo vacíe siempre.
- Conservar las protecciones de Gemini (meses, `MAKE_DATE`, CRLF) y quitar del comentario la explicación falsa de `fopen` ANSI.
- Prueba: base con `rp_por_recalcular` pendiente y `ultima_sync` reciente → al abrir el reporte aparecen las cédulas nuevas.

### Fase 4 — Reporte Nóminas
- Conservar la regla nueva; ajustar el criterio de "pertenecer al periodo" según la pregunta 3.
- Al abrir el reporte, sincronizar `reportes_nominas` del RP (hoy hay 0 filas aquí: comprobar que tras el arreglo aparecen las 52, o las que entren por fechas).
- Prueba de integración ya agregada por Gemini + caso con la obra real (`C1229535`).

### Fase 5 — Sincronización inmediata
- Según la pregunta 4. Si se queda inmediata: no listar todo el bucket en los ciclos disparados por cambios locales (solo subir, bajar y borrar lo pendiente; la lista completa en el ciclo horario); no reintentar en cada cambio si el último intento fue "sin conexión" hace menos de N minutos.
- Barra de progreso: decidir si altas y ediciones la llevan (pregunta 5) y mostrar "pendiente de sincronizar: N" en algún lado.

### Fase 6 — UI
- Vista Revisión: `wrap` o `FlexboxLayout` para nombre + periodo; subtítulo de la fecha según la pregunta 9.
- Resumen Nóminas: revisar alturas con capturas (`captura_vistas_ui` a 6 tamaños, y el CI de capturas en Windows).

### Fase 7 — Parser XML
- Prueba "golden": parsear con el parser anterior (`git show HEAD:src/nominas/parser.rs` en un módulo de prueba) y con el nuevo los XML reales y comparar campo por campo; decidir mayúsculas y minúsculas de `serie` y `folio`.

### Fase 8 — Verificación y entrega
- `cargo check`, `cargo clippy --workspace --all-targets -j 1` (sin advertencias), `cargo test -p docu_local` y `cargo test --bin docu_ffacd -j 1`.
- CI `pruebas.yml` (ya es matriz `ubuntu/windows/macos`) + `capturas-ui.yml`.
- Actualizar `documentacion_reglas_negocio.md`, subir la versión a 0.6.15, PR en GitHub + MR en GitLab, instalador de prueba en Windows (con la analista sin trabajar en ese momento).
- Checklist manual: el de Gemini (sección 8 de su documento) es útil; agregar "abrir el reporte en Windows después de que la tarea del sistema bajó cédulas nuevas" y "borrar nóminas y comprobar que los reportes de otras revisiones del RP quedaron como se decidió".

---

## 6. Preguntas pendientes

1. **Alcance de "Borrar nóminas"**: las nóminas pertenecen al RP (no a la revisión). ¿Borrar debe quitar **todas las nóminas del RP** (y con ellas los reportes de nóminas de todas sus revisiones, incluidos los ajustes capturados), o prefieres borrar por **archivo/lote** o por **periodo**?
2. **Los 54 XML en `GENERAL/GENERAL/GENERAL/Nominas/`** (subidos sin cliente ni RP): ¿se borran junto con las nóminas de su RP, se dejan, o se limpian aparte?
3. **"Nóminas que pertenezcan al periodo de la obra"**: con la obra `C1229535` (inicia el 13-abr), una nómina del 10 al 16-abr **se traslapa** pero no está completa dentro. ¿Basta con el traslape (como lo dejó Gemini), la nómina debe estar **completa dentro** de la obra, o se decide por la **fecha de pago**?
4. **Sincronización**: ¿quieres que cada cambio (alta, edición o borrado) se suba **de inmediato** al servidor, o que siga **cada hora** y solo los borrados de cédulas y nóminas disparen una sincronización inmediata?
5. **Barra de progreso**: ¿solo en borrados (como quedó) o también en cargas y ediciones? ¿Debe mostrar el avance de la subida a PostgreSQL/RustFS o basta con la parte local?
6. **Actualización de dependencias** (keyring 4, chacha20poly1305 0.11, rand 0.10, zip 9, reqwest 0.13, calamine 0.40, slint 1.19…): ¿la conservamos en esta entrega (con pruebas de compatibilidad de bóveda y llavero) o la separamos para una versión posterior?
7. **Windows**: ¿puedes encender la computadora andes y su Meshnet (o decirme cuándo) para revisar su registro y su base en solo lectura? ¿En Windows las cédulas del reporte se cargaron ahí mismo o vienen de Linux por la sincronización? ¿La revisión es de la analista de ese equipo?
8. **macOS**: ¿hay un Mac real para probar, o basta con la matriz de CI?
9. **Vista Revisión**: el subtítulo de "F. Máx Entrega Rev." siempre dice "En plazo" (ahora en rojo). ¿Lo cambio a "Vencida" cuando ya pasó la fecha, o lo quito? ¿El rojo aplica también cuando la revisión ya está aprobada por el IMSS?
10. **Archivos de Gemini**: ¿borro `analisis_fallos_18122026.md` (tiene afirmaciones no comprobadas) o lo dejo como historial sin versionar? ¿Conservo `src/pruebas_multiplataforma_qa.rs`?
11. **Borrado de cédulas**: hoy borra las cédulas del **RP completo** y los reportes de liquidación de **todas** sus revisiones (con los días asignados a obras). ¿Es lo que quieres, o debe limitarse a la revisión en la que estás?
12. **Rama y versión**: ¿trabajo sobre la rama actual o creo `fix/revision-sync-reportes`? ¿Versión 0.6.15?
13. **Cola de 11 246 borrados en Windows** (casi todos de "Reparar desde RustFS" del 18/12, más el cliente "ANGEL IVAN CARRILLO" y las 21 liquidaciones del RP `A3677610109`): al corregir el bug se aplicarían en el servidor y en Linux. ¿Los dejamos pasar, los descartamos y rehidratamos Windows desde el servidor, o solo dejamos pasar algunos (por ejemplo, el borrado de las cédulas del RP y del cliente de prueba)?
14. El 18/12 en Windows se usó "Reparar desde RustFS" justo después de borrar las cédulas. ¿Eso lo hizo la analista para intentar recuperarlas? Sirve para saber si "Borrar todas las cédulas" fue intencional o un error.

---

## 7. Resultado de `cargo clippy --workspace --all-targets -j 1`

Compila (salida 0, 3 min 49 s) con **2 advertencias**, ambas en el código nuevo de Gemini: `clippy::chunks_exact_to_as_chunks` en `src/nominas/parser.rs:39` y `:45` (decodificación UTF-16 de los XML). Gemini no las vio porque solo corrió `clippy -p docu_local`. Se corrigen en la Fase 7 con `as_chunks::<2>()`. No corrí las pruebas (`cargo test`): Gemini reporta 493 + 82 + 1 aprobadas y quedan para la Fase 8.

## 8. Implementación de la v0.6.15 (21/12, rama `fix/revision-sync-reportes`)

Con las respuestas del 21/12 (sección 6), sobre el trabajo de Gemini:

| Tema | Cambio |
|------|--------|
| Borrados que no llegaban al servidor | El cliente manda `"campos": {}` en los borrados (`crates/docu_local/src/sync.rs`). El servidor acepta también el `null` de los equipos con v0.6.14 (`NULLIF(c -> 'campos', 'null'::jsonb)` en `05_funciones_sync.sql`). Prueba de punta a punta en `dos_equipos_convergen`: A borra, el servidor lo aplica, B lo recibe, y el formato viejo se acepta. |
| Cambios atorados en `ERROR` | Al abrir la app se devuelven a la cola los cambios que el servidor rechazó 5 veces, para que se reintenten (así se suben los 11 246 borrados de Windows en cuanto tenga la v0.6.15). |
| Sincronización inmediata | El hilo de la app sube en cuanto hay algo en la cola (aviso o revisión cada 3 s), baja cada minuto, reintenta cada 30 s si falla y deja el avance solo en el registro. Sin la app abierta, el servicio del sistema sincroniza cada 5 minutos (systemd, tarea de Windows, LaunchDaemon y temporizador del AppImage). |
| Archivos sin cliente ni RP | `guardar_objeto` rechaza claves `GENERAL/GENERAL/...`; al abrir la app se borran las que existan (local y, por la sincronización, RustFS). |
| Borrar todas las cédulas | Sin revisión ni RP ya no borra todo: devuelve error. Con revisión o RP borra el RP completo (como pediste). |
| Barra de progreso | Capa de avance en guardados de revisión, obra, cliente (alta y edición), registro patronal, nómina (edición, alta y faltantes), revisiones en lote, días inhábiles y equivalencias de NSS. Las cargas de cédulas y nóminas ya tenían su barra. |
| "F. Máx Entrega Rev." | "Vencida" desde el día siguiente a la fecha máxima (también en las revisiones aprobadas por el IMSS). |
| Librerías | Todas en su última versión mayor (ver tabla en el registro de la entrega); `cargo update` trae OpenSSL 4.1 para SQLCipher y tokio 1.55. Pruebas de compatibilidad con archivos generados por v0.6.14: bóveda (flujo), sobres, DEK envuelta, DEK sellada para la llave de máquina y base SQLCipher. |
| Versión | 0.6.15. |

Datos (servidor y RustFS, con respaldo previo): las 13 revisiones pasan a `analista_banana` (laptop andes); se aplican los 11 246 borrados de Windows (los que nadie editó después del 18/12 a las 20:00 UTC); se borran los 54 XML de `GENERAL/GENERAL/GENERAL/Nominas` en RustFS.
