# Revisión de los cambios de Gemini del 22/12/2026 (v0.6.16)

Alcance pedido: discrepancias del Reporte Liquidaciones, carga de nóminas en Windows y permisos de edición en tiempo real.

## Decisiones del usuario
- **Discrepancia:** se marca solo cuando los días asignados a las obras superan los que abarcan sus fechas en el mes.
  No se compara contra los días de la cédula.
- **Permisos:** temporal (rango de fechas), de por vida (revocable) y transferencia de la revisión.

## Problemas encontrados y corregidos
| Área | Problema | Corrección |
|---|---|---|
| Servidor (`05`) | Un analista podía crear un permiso APROBADO para sí mismo, alargar o reactivar uno ya respondido | Reglas por rol y estado en `sync_aplicar_lote` |
| Servidor (`05`) | Con un permiso temporal se podía cambiar el dueño de la revisión | Solo el dueño actual cambia `id_analista_responsable` |
| Servidor, local y app | Quien recibía una revisión y luego la transfería seguía editándola | La transferencia ya no da edición por sí misma (`VERSION_ESQUEMA` 6) |
| App | Al transferir, los permisos dados por el dueño anterior seguían vivos y nadie podía revocarlos | Se revocan en la misma transacción |
| App | Se había perdido la transferencia; aprobar una la convertía en temporal | Tercera opción en los tres modales y aprobación propia |
| App | La escucha quedaba muda si la VPN se cortaba sin cerrar la conexión | Comprobación tras 30 s de silencio y reconexión |
| App | Una revocación podía esperar al siguiente ciclo si había otra sincronización en curso | Reintento de hasta 15 s |
| App | Las listas se redibujaban cada 3 s; faltaban avisos de rechazo y de permiso programado | Solo se publican si cambian; avisos agregados |
| App | La obra de la solicitud se deducía de otra pantalla | Se elige en el modal |
| Windows | El selector de archivos se abría sin ventana dueña y siempre en Documentos | Ventana dueña y última carpeta usada |
| Entregable | La advertencia usaba la bandera guardada con la regla anterior | Usa la misma regla que la pantalla |
| Interfaz | En el detalle por empleado los meses se encimaban; en pantallas chicas no se alcanzaban los botones de los modales | Altura por contenido y desplazamiento |
| Código | `motor.rs` duplicaba unas 370 líneas de `sync.rs` | `sync::sincronizar_solo_bd` |

## Pruebas
- `cargo test -p docu_local` y `cargo test --bin docu_ffacd` (con `--test-threads=1`), `cargo clippy --workspace --tests -- -D warnings`.
- De punta a punta contra PostgreSQL 19 desechable (`scripts/desarrollo/servidor_de_prueba.sh`):
  `permisos_no_se_pueden_falsificar` y `dueno_concede_permiso_sin_solicitud`, ahora también en el CI.
- `cargo check --target x86_64-pc-windows-gnu`.
- Capturas a seis tamaños de pantalla: `captura_vistas_ui::captura_vistas` incluye permisos, modales y discrepancias.

## Servidor
`06` y `05` se habían aplicado en producción sin respaldo previo. Antes de aplicar la versión corregida se tomó un respaldo
con `pg_dump` y después se comprobó que las funciones son idénticas a las probadas.
