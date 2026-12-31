//! Lógica de interfaz del modal «Documentos» (por revisión y por cliente).
//!
//! - Toda lectura, cifrado, descarga, cambio de tipo o envío a papelera corre en segundo plano.
//! - Un contador de apertura/contexto (`generacion`) junto con los UUID de revisión y cliente
//!   descarta cualquier resultado que llegue tarde tras cerrar el modal o cambiar de revisión.
//! - En una revisión de otro analista (sin permiso vigente), solo se puede ver, abrir y guardar
//!   copia; la validación se aplica tanto en la interfaz como en cada acción del núcleo.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use uuid::Uuid;

use crate::db::analistas::id_analista_actual;
use crate::db::permisos;
use crate::db::DbPool;
use crate::documentos::{
    self, AmbitoDocumento, DocumentoInfo, ResultadoAgregar, TipoDocumento, TipoDocumentoCliente,
    TipoDocumentoRevision,
};
use crate::expediente::{self, EstadoControl, EtapaControl, FilaControl};
use crate::file_dialog::{self, DialogResult, FiltroArchivo};
use crate::operacion_ui::ejecutar_con_avance;
use crate::temporales;
use crate::{AppData, AppLogic, DocumentoUi, ItemControlUi, MainWindow};

const AVISO_COPIA_ABIERTA: &str =
    "Se abrió una copia: los cambios que hagas no se guardan aquí.";

const FILTROS_DOCUMENTOS: [FiltroArchivo<'static>; 2] = [
    FiltroArchivo {
        nombre: "Documentos",
        extensiones: &documentos::EXTENSIONES_PERMITIDAS,
    },
    FiltroArchivo {
        nombre: "Todos los archivos",
        extensiones: &[],
    },
];

#[derive(Debug, Default)]
pub struct EstadoDocumentos {
    pub generacion: u64,
    pub id_revision: Option<Uuid>,
    pub id_cliente: Option<Uuid>,
    pub tab: i32,
    pub solo_lectura: bool,
    pub dueno_nombre: String,
    pub titulo_expediente: String,
    pub docs_revision: Vec<DocumentoInfo>,
    pub docs_cliente: Vec<DocumentoInfo>,
    pub marcas_control: BTreeMap<String, EstadoControl>,
    pub pendientes_grandes: Option<(AmbitoDocumento, TipoDocumento, Vec<PathBuf>, Vec<String>)>,
}

pub type DocumentosSession = Arc<Mutex<EstadoDocumentos>>;

pub fn nuevo_estado() -> DocumentosSession {
    Arc::new(Mutex::new(EstadoDocumentos::default()))
}

fn opciones_tipos(tab: i32) -> ModelRc<SharedString> {
    let lista: Vec<SharedString> = if tab == 1 {
        TipoDocumentoCliente::TODOS
            .iter()
            .map(|t| t.etiqueta().into())
            .collect()
    } else {
        TipoDocumentoRevision::TODOS
            .iter()
            .map(|t| t.etiqueta().into())
            .collect()
    };
    ModelRc::new(VecModel::from(lista))
}

fn a_modelo_ui(docs: &[DocumentoInfo]) -> ModelRc<DocumentoUi> {
    let filas: Vec<DocumentoUi> = docs
        .iter()
        .map(|d| DocumentoUi {
            clave: d.clave.clone().into(),
            nombre: d.nombre.clone().into(),
            tipo_etiqueta: d.tipo.etiqueta().into(),
            tipo_idx: d.tipo.indice() as i32,
            tamano: documentos::formatear_tamano(d.size_bytes).into(),
            fecha: documentos::formatear_fecha(&d.inserted_at).into(),
            local_present: d.local_present,
        })
        .collect();
    ModelRc::new(VecModel::from(filas))
}

fn filas_control_ui(filas: &[FilaControl]) -> Vec<ItemControlUi> {
    let mut salida: Vec<ItemControlUi> = Vec::with_capacity(filas.len() + 6);
    let mut etapa_actual: Option<EtapaControl> = None;

    for fila in filas {
        if etapa_actual != Some(fila.item.etapa) {
            etapa_actual = Some(fila.item.etapa);
            salida.push(ItemControlUi {
                id: "".into(),
                encabezado: true,
                nombre: fila.item.etapa.etiqueta().into(),
                nota: "".into(),
                archivo: "".into(),
                estado: 0,
                automatico: false,
            });
        }
        let archivo = match fila.documentos.len() {
            0 => SharedString::default(),
            1 => fila.documentos[0].nombre.clone().into(),
            n => format!("{} (+{} más)", fila.documentos[0].nombre, n - 1).into(),
        };
        salida.push(ItemControlUi {
            id: fila.item.id.into(),
            encabezado: false,
            nombre: fila.item.nombre.into(),
            nota: if fila.item.en_su_caso {
                "En su caso".into()
            } else {
                "".into()
            },
            archivo,
            estado: fila.estado.a_i32(),
            automatico: fila.automatico,
        });
    }

    salida
}

/// Publica la lista de control. Si ya está en pantalla solo cambia los renglones distintos: así no se pierde el
/// desplazamiento ni se destruye la lista desplegable que se está usando.
fn publicar_control(d: &AppData, filas: &[FilaControl]) {
    let nuevas = filas_control_ui(filas);
    let actual = d.get_doc_control_lista();
    if actual.row_count() == nuevas.len() {
        for (i, fila) in nuevas.into_iter().enumerate() {
            if actual.row_data(i).as_ref() != Some(&fila) {
                actual.set_row_data(i, fila);
            }
        }
    } else {
        d.set_doc_control_lista(ModelRc::new(VecModel::from(nuevas)));
    }
    d.set_doc_control_resumen(expediente::resumen(filas).into());
}

/// Turno de cada marca, para que dos guardados seguidos en segundo plano no se escriban al revés.
static TURNO_MARCA: AtomicU64 = AtomicU64::new(0);
static ULTIMA_MARCA: Mutex<BTreeMap<Uuid, u64>> = Mutex::new(BTreeMap::new());

fn limpiar_ui_modales_internos(d: &AppData) {
    d.set_doc_confirmar_quitar_clave("".into());
    d.set_doc_confirmar_quitar_nombre("".into());
    d.set_doc_cambiar_clave("".into());
    d.set_doc_cambiar_nombre("".into());
    d.set_doc_cambiar_tipo_idx(0);
    d.set_doc_confirmar_grande_visible(false);
    d.set_doc_confirmar_grande_texto("".into());
}

fn limpiar_ui_completa(win: &MainWindow) {
    let d = win.global::<AppData>();
    d.set_doc_mostrar(false);
    d.set_doc_subtitulo("".into());
    d.set_doc_tab(0);
    d.set_doc_solo_lectura(false);
    d.set_doc_dueno_nombre("".into());
    d.set_doc_cargando(false);
    d.set_doc_count_revision(0);
    d.set_doc_count_cliente(0);
    d.set_doc_tipos_opciones(opciones_tipos(0));
    d.set_doc_tipo_seleccionado(0);
    d.set_doc_lista(ModelRc::default());
    d.set_doc_control_lista(ModelRc::default());
    d.set_doc_control_resumen("".into());
    d.set_doc_aviso("".into());
    d.set_doc_error("".into());
    d.set_doc_resultados(ModelRc::default());
    limpiar_ui_modales_internos(&d);
}

fn sigue_vigente(
    sess: &DocumentosSession,
    win: &MainWindow,
    generacion: u64,
    id_revision: Uuid,
    id_cliente: Uuid,
) -> bool {
    if !win.global::<AppData>().get_doc_mostrar() {
        return false;
    }
    let Ok(st) = sess.lock() else {
        return false;
    };
    st.generacion == generacion
        && st.id_revision == Some(id_revision)
        && st.id_cliente == Some(id_cliente)
}

fn mensaje_error_lectura(err: &str, local_present: bool) -> String {
    if !local_present
        || err.contains("aún no está en este equipo")
        || err.contains("no se pudo bajar")
    {
        log::warn!("No se pudo descargar un documento: {err}");
        "Este archivo aún no está en este equipo y no se pudo descargar del servidor. Revisa la conexión e inténtalo de nuevo."
            .to_string()
    } else {
        err.to_string()
    }
}

/// Valida en la base que el analista de la sesión pueda editar los documentos de `id_revision`.
fn verificar_edicion_revision(pool: &DbPool, id_revision: Uuid) -> Result<(), String> {
    let mut client = pool
        .get()
        .map_err(|e| format!("No se pudo verificar el permiso de edición: {e}"))?;
    let analista = id_analista_actual();
    let estado = permisos::estado_edicion(&mut client, id_revision, analista)?;
    if estado.editable {
        Ok(())
    } else {
        let dueno = estado
            .dueno
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("otro analista");
        Err(format!(
            "Solo lectura: esta revisión es de {dueno}. Solo puedes ver, abrir y guardar copia."
        ))
    }
}

fn ambito_activo(st: &EstadoDocumentos) -> Option<AmbitoDocumento> {
    match st.tab {
        0 => st.id_revision.map(AmbitoDocumento::Revision),
        1 => st.id_cliente.map(AmbitoDocumento::Cliente),
        _ => None,
    }
}

fn buscar_doc(st: &EstadoDocumentos, clave: &str) -> Option<DocumentoInfo> {
    st.docs_revision
        .iter()
        .chain(st.docs_cliente.iter())
        .find(|d| d.clave == clave)
        .cloned()
}

fn publicar_listas(win: &MainWindow, sess: &DocumentosSession) {
    let (tab, docs_rev, docs_cli, marcas) = {
        let Ok(st) = sess.lock() else { return };
        (
            st.tab,
            st.docs_revision.clone(),
            st.docs_cliente.clone(),
            st.marcas_control.clone(),
        )
    };
    let d = win.global::<AppData>();
    d.set_doc_count_revision(docs_rev.len() as i32);
    d.set_doc_count_cliente(docs_cli.len() as i32);
    if tab == 1 {
        d.set_doc_lista(a_modelo_ui(&docs_cli));
    } else if tab == 0 {
        d.set_doc_lista(a_modelo_ui(&docs_rev));
    }
    let filas = expediente::evaluar(&docs_rev, &docs_cli, &marcas);
    publicar_control(&d, &filas);
}

fn refrescar_en_hilo(
    win: &MainWindow,
    sess: &DocumentosSession,
    pool_opt: Option<Arc<DbPool>>,
    id_revision: Uuid,
    id_cliente: Uuid,
    generacion: u64,
) {
    let ui_weak = win.as_weak();
    let sess_w = sess.clone();
    thread::spawn(move || {
        let res = (|| -> Result<
            (
                Vec<DocumentoInfo>,
                Vec<DocumentoInfo>,
                BTreeMap<String, EstadoControl>,
            ),
            String,
        > {
            let rev = documentos::listar(AmbitoDocumento::Revision(id_revision))?;
            let cli = documentos::listar(AmbitoDocumento::Cliente(id_cliente))?;
            let marcas = match pool_opt.or_else(crate::db::get_global_pool) {
                Some(pool) => match pool.get() {
                    Ok(mut c) => match expediente::leer_marcas(&mut c, id_revision) {
                        Ok(m) => m,
                        Err(e) => {
                            log::warn!("No se pudieron leer las marcas de la lista de control: {e}");
                            BTreeMap::new()
                        }
                    },
                    Err(e) => {
                        log::warn!("No se pudo abrir la base local para leer marcas de control: {e}");
                        BTreeMap::new()
                    }
                },
                None => BTreeMap::new(),
            };
            Ok((rev, cli, marcas))
        })();

        let _ = slint::invoke_from_event_loop(move || {
            let Some(win) = ui_weak.upgrade() else { return };
            if !sigue_vigente(&sess_w, &win, generacion, id_revision, id_cliente) {
                return;
            }
            let d = win.global::<AppData>();
            d.set_doc_cargando(false);
            match res {
                Ok((rev, cli, marcas)) => {
                    if let Ok(mut st) = sess_w.lock() {
                        st.docs_revision = rev;
                        st.docs_cliente = cli;
                        st.marcas_control = marcas;
                    }
                    publicar_listas(&win, &sess_w);
                }
                Err(e) => {
                    d.set_doc_error(e.into());
                }
            }
        });
    });
}

fn ejecutar_agregar_lote(
    win: &MainWindow,
    sess: &DocumentosSession,
    pool_opt: Option<Arc<DbPool>>,
    ambito: AmbitoDocumento,
    tipo: TipoDocumento,
    rutas: Vec<PathBuf>,
    mut resultados_previos: Vec<String>,
) {
    let (generacion, id_revision, id_cliente) = {
        let Ok(st) = sess.lock() else { return };
        let (Some(rev), Some(cli)) = (st.id_revision, st.id_cliente) else {
            return;
        };
        (st.generacion, rev, cli)
    };

    let sess_w = sess.clone();
    let total = rutas.len();
    let detalle = if total == 1 {
        "Cifrando y guardando 1 archivo en la bóveda…".to_string()
    } else {
        format!("Cifrando y guardando {total} archivos en la bóveda…")
    };

    ejecutar_con_avance(
        win,
        "Agregando documentos",
        &detalle,
        move || -> Result<(usize, usize, Vec<String>, Vec<DocumentoInfo>, Vec<DocumentoInfo>), String> {
            if let AmbitoDocumento::Revision(rev_id) = ambito {
                let pool = pool_opt
                    .as_ref()
                    .ok_or_else(|| "Base de datos no disponible para validar permisos.".to_string())?;
                verificar_edicion_revision(pool, rev_id)?;
            }

            let mut agregados = 0usize;
            let mut ya_existian = 0usize;
            let mut detalles = std::mem::take(&mut resultados_previos);

            for ruta in &rutas {
                let nombre = ruta
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| ruta.display().to_string());
                match documentos::agregar(ambito, tipo, ruta) {
                    Ok(ResultadoAgregar::Agregado(_)) => {
                        agregados += 1;
                    }
                    Ok(ResultadoAgregar::YaExistia(info)) => {
                        ya_existian += 1;
                        detalles.push(format!(
                            "«{}»: ya existe en «{}» con el mismo contenido (no se duplicó).",
                            info.nombre,
                            info.tipo.etiqueta()
                        ));
                    }
                    Err(e) => {
                        detalles.push(format!("«{nombre}»: {e}"));
                    }
                }
            }

            let rev_lista = documentos::listar(AmbitoDocumento::Revision(id_revision))?;
            let cli_lista = documentos::listar(AmbitoDocumento::Cliente(id_cliente))?;
            Ok((agregados, ya_existian, detalles, rev_lista, cli_lista))
        },
        move |win, res| {
            if !sigue_vigente(&sess_w, win, generacion, id_revision, id_cliente) {
                return;
            }
            let d = win.global::<AppData>();
            match res {
                Ok((agregados, ya_existian, detalles, rev_lista, cli_lista)) => {
                    if let Ok(mut st) = sess_w.lock() {
                        st.docs_revision = rev_lista;
                        st.docs_cliente = cli_lista;
                    }
                    publicar_listas(win, &sess_w);
                    let mut resumen = Vec::new();
                    if agregados > 0 {
                        resumen.push(if agregados == 1 {
                            "1 documento agregado".to_string()
                        } else {
                            format!("{agregados} documentos agregados")
                        });
                    }
                    if ya_existian > 0 {
                        resumen.push(if ya_existian == 1 {
                            "1 ya existía".to_string()
                        } else {
                            format!("{ya_existian} ya existían")
                        });
                    }
                    let rechazados = detalles.len().saturating_sub(ya_existian);
                    if rechazados > 0 {
                        resumen.push(if rechazados == 1 {
                            "1 rechazado".to_string()
                        } else {
                            format!("{rechazados} rechazados")
                        });
                    }
                    if !resumen.is_empty() {
                        d.set_doc_aviso(format!("{}.", resumen.join(" · ")).into());
                    }
                    d.set_doc_error("".into());
                    let items: Vec<SharedString> = detalles.into_iter().map(Into::into).collect();
                    d.set_doc_resultados(ModelRc::new(VecModel::from(items)));
                }
                Err(e) => {
                    d.set_doc_error(e.into());
                }
            }
        },
    );
}

/// Abre una ruta con la aplicación predeterminada del sistema operativo.
/// En Windows usa `ShellExecuteW` (evita los fallos de `explorer` con comas en el nombre).
pub fn abrir_archivo_en_sistema(ruta: &Path) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let abs = if ruta.is_relative() {
            std::env::current_dir().unwrap_or_default().join(ruta)
        } else {
            ruta.to_path_buf()
        };
        let ruta_str = abs.to_string_lossy();
        let limpia = ruta_str.strip_prefix(r"\\?\").unwrap_or(&ruta_str);
        let op: Vec<u16> = "open\0".encode_utf16().collect();
        let archivo: Vec<u16> = std::ffi::OsStr::new(limpia)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let code = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                archivo.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        } as isize;
        if code <= 32 {
            return Err(format!("No se pudo abrir el archivo con el programa del sistema (código {code})."));
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg(ruta)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("No se pudo abrir el archivo: {e}"))
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(ruta)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("No se pudo abrir el archivo: {e}"))
    }
}

/// Conecta todos los callbacks del modal «Documentos».
pub fn wire_documentos_callbacks(main_window: &MainWindow, db_pool: Option<Arc<DbPool>>) {
    let sess = nuevo_estado();
    let app_logic = main_window.global::<AppLogic>();

    // Abrir modal desde una tarjeta de revisión
    {
        let ui_weak = main_window.as_weak();
        let pool_open = db_pool.clone();
        let sess_open = sess.clone();
        app_logic.on_documentos_abrir(move |rev_id_str| {
            let Some(win) = ui_weak.upgrade() else { return };
            let Ok(id_revision) = Uuid::parse_str(rev_id_str.as_str()) else {
                crate::show_toast_message(&win, "Identificador de revisión inválido.");
                return;
            };
            let pool_opt = crate::db::get_global_pool().or_else(|| pool_open.clone());
            let Some(pool) = pool_opt else {
                crate::show_toast_message(&win, "Base de datos no disponible.");
                return;
            };

            let (id_cliente, subtitulo, titulo_exp, solo_lectura, dueno_nombre) = match pool.get() {
                Ok(mut c) => {
                    let fila = c.query_opt(
                        "SELECT cl.id, COALESCE(cl.nombre, ''), COALESCE(r.folio, ''), COALESCE(r.nombre, '')
                           FROM revisiones r
                           JOIN registros_patronales rp ON rp.id = r.id_registro_patronal
                           JOIN clientes cl ON cl.id = rp.id_cliente
                          WHERE r.id = $1",
                        &[&id_revision],
                    );
                    let Ok(Some(row)) = fila else {
                        crate::show_toast_message(&win, "No se encontró la revisión seleccionada.");
                        return;
                    };
                    let cli_id: Uuid = row.get(0);
                    let cli_nom: String = row.get(1);
                    let folio: String = row.get(2);
                    let rev_nom: String = row.get(3);
                    let ref_rev = if !folio.trim().is_empty() && !folio.trim().eq_ignore_ascii_case("S/F") {
                        folio.trim().to_string()
                    } else {
                        rev_nom.trim().to_string()
                    };
                    let titulo_exp = if !ref_rev.is_empty() {
                        ref_rev.clone()
                    } else if !cli_nom.trim().is_empty() {
                        cli_nom.trim().to_string()
                    } else {
                        "Expediente".to_string()
                    };
                    let sub = if ref_rev.is_empty() {
                        cli_nom
                    } else {
                        format!("{cli_nom} · {ref_rev}")
                    };
                    let est = permisos::estado_edicion(&mut c, id_revision, id_analista_actual())
                        .unwrap_or_default();
                    let dueno = est.dueno.unwrap_or_default();
                    (cli_id, sub, titulo_exp, !est.editable, dueno)
                }
                Err(e) => {
                    crate::show_toast_message(&win, &format!("No se pudo abrir la base local: {e}"));
                    return;
                }
            };

            let generacion = {
                let Ok(mut st) = sess_open.lock() else { return };
                st.generacion = st.generacion.wrapping_add(1);
                st.id_revision = Some(id_revision);
                st.id_cliente = Some(id_cliente);
                st.tab = 0;
                st.solo_lectura = solo_lectura;
                st.dueno_nombre = dueno_nombre.clone();
                st.titulo_expediente = titulo_exp;
                st.docs_revision.clear();
                st.docs_cliente.clear();
                st.marcas_control.clear();
                st.pendientes_grandes = None;
                st.generacion
            };

            let d = win.global::<AppData>();
            limpiar_ui_modales_internos(&d);
            d.set_doc_subtitulo(subtitulo.into());
            d.set_doc_tab(0);
            d.set_doc_solo_lectura(solo_lectura);
            d.set_doc_dueno_nombre(dueno_nombre.into());
            d.set_doc_tipos_opciones(opciones_tipos(0));
            d.set_doc_tipo_seleccionado(0);
            d.set_doc_count_revision(0);
            d.set_doc_count_cliente(0);
            d.set_doc_lista(ModelRc::default());
            d.set_doc_control_lista(ModelRc::default());
            d.set_doc_control_resumen("".into());
            d.set_doc_aviso("".into());
            d.set_doc_error("".into());
            d.set_doc_resultados(ModelRc::default());
            d.set_doc_cargando(true);
            d.set_doc_mostrar(true);

            refrescar_en_hilo(&win, &sess_open, Some(pool), id_revision, id_cliente, generacion);
        });
    }

    // Cerrar modal
    {
        let ui_weak = main_window.as_weak();
        let sess_close = sess.clone();
        app_logic.on_documentos_cerrar(move || {
            let Some(win) = ui_weak.upgrade() else { return };
            if let Ok(mut st) = sess_close.lock() {
                st.generacion = st.generacion.wrapping_add(1);
                st.id_revision = None;
                st.id_cliente = None;
                st.titulo_expediente.clear();
                st.docs_revision.clear();
                st.docs_cliente.clear();
                st.marcas_control.clear();
                st.pendientes_grandes = None;
            }
            limpiar_ui_completa(&win);
        });
    }

    // Cambiar pestaña
    {
        let ui_weak = main_window.as_weak();
        let sess_tab = sess.clone();
        app_logic.on_documentos_cambiar_tab(move |tab| {
            let Some(win) = ui_weak.upgrade() else { return };
            let tab = match tab {
                1 => 1,
                2 => 2,
                _ => 0,
            };
            if let Ok(mut st) = sess_tab.lock() {
                st.tab = tab;
                st.pendientes_grandes = None;
            }
            let d = win.global::<AppData>();
            limpiar_ui_modales_internos(&d);
            d.set_doc_tab(tab);
            if tab == 0 || tab == 1 {
                d.set_doc_tipos_opciones(opciones_tipos(tab));
                d.set_doc_tipo_seleccionado(0);
            }
            d.set_doc_error("".into());
            d.set_doc_aviso("".into());
            d.set_doc_resultados(ModelRc::default());
            publicar_listas(&win, &sess_tab);
        });
    }

    // Agregar archivos (selección múltiple)
    {
        let ui_weak = main_window.as_weak();
        let pool_add = db_pool.clone();
        let sess_add = sess.clone();
        app_logic.on_documentos_agregar(move || {
            let Some(win) = ui_weak.upgrade() else { return };
            let (generacion, id_revision, id_cliente, ambito, solo_lectura) = {
                let Ok(st) = sess_add.lock() else { return };
                let (Some(rev), Some(cli), Some(amb)) = (st.id_revision, st.id_cliente, ambito_activo(&st)) else {
                    return;
                };
                (st.generacion, rev, cli, amb, st.solo_lectura)
            };
            if ambito.es_revision() && solo_lectura {
                win.global::<AppData>().set_doc_error(
                    "Solo lectura: esta revisión es de otro analista.".into(),
                );
                return;
            }

            let tipo_idx = win.global::<AppData>().get_doc_tipo_seleccionado().max(0) as usize;
            let tipo = TipoDocumento::desde_indice(ambito, tipo_idx);

            let rutas = match file_dialog::pick_files("Agregar documentos", &FILTROS_DOCUMENTOS) {
                DialogResult::Seleccionado(paths) if !paths.is_empty() => paths,
                DialogResult::Seleccionado(_) | DialogResult::Cancelado => return,
                DialogResult::Error(e) => {
                    win.global::<AppData>()
                        .set_doc_error(format!("No se pudo abrir el selector de archivos: {e}").into());
                    return;
                }
            };

            let pool_opt = crate::db::get_global_pool().or_else(|| pool_add.clone());
            let sess_val = sess_add.clone();
            let pool_val = pool_opt.clone();

            // Primero se inspeccionan los tamaños y validaciones en hilo aparte para detectar
            // archivos > 25 MB sin congelar la interfaz.
            ejecutar_con_avance(
                &win,
                "Revisando archivos",
                "Verificando tipo, seguridad y tamaño de los archivos seleccionados…",
                move || -> Result<(Vec<PathBuf>, Vec<(String, u64)>, Vec<String>), String> {
                    if let AmbitoDocumento::Revision(rev_id) = ambito {
                        let pool = pool_val
                            .as_ref()
                            .ok_or_else(|| "Base de datos no disponible para validar permisos.".to_string())?;
                        verificar_edicion_revision(pool, rev_id)?;
                    }
                    let mut validos = Vec::new();
                    let mut grandes = Vec::new();
                    let mut rechazados = Vec::new();
                    for ruta in rutas {
                        let nombre = ruta
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| ruta.display().to_string());
                        match documentos::inspeccionar_archivo(&ruta) {
                            Ok((tamano, _sha, muestra)) => {
                                if let Err(motivo) = documentos::validar_archivo(&nombre, tamano, &muestra) {
                                    rechazados.push(format!("«{nombre}»: {motivo}"));
                                } else {
                                    if documentos::pide_confirmacion(tamano) {
                                        grandes.push((nombre, tamano));
                                    }
                                    validos.push(ruta);
                                }
                            }
                            Err(e) => rechazados.push(format!("«{nombre}»: {e}")),
                        }
                    }
                    Ok((validos, grandes, rechazados))
                },
                move |win, res| {
                    if !sigue_vigente(&sess_val, win, generacion, id_revision, id_cliente) {
                        return;
                    }
                    let d = win.global::<AppData>();
                    match res {
                        Ok((validos, grandes, rechazados)) => {
                            if validos.is_empty() {
                                d.set_doc_aviso("".into());
                                d.set_doc_error("No se agregó ningún archivo válido.".into());
                                let items: Vec<SharedString> = rechazados.into_iter().map(Into::into).collect();
                                d.set_doc_resultados(ModelRc::new(VecModel::from(items)));
                                return;
                            }
                            if let Some((prim_nom, prim_bytes)) = grandes.first() {
                                let mb = (*prim_bytes as f64 / (1024.0 * 1024.0)).round().max(1.0) as u64;
                                let texto = if grandes.len() == 1 {
                                    format!(
                                        "“{prim_nom}” pesa {mb} MB y se copiará a todas las computadoras. ¿Agregarlo?"
                                    )
                                } else {
                                    format!(
                                        "“{prim_nom}” pesa {mb} MB (y {} archivo(s) más superan 25 MB) y se copiarán a todas las computadoras. ¿Agregarlos?",
                                        grandes.len() - 1
                                    )
                                };
                                if let Ok(mut st) = sess_val.lock() {
                                    st.pendientes_grandes = Some((ambito, tipo, validos, rechazados));
                                }
                                d.set_doc_confirmar_grande_texto(texto.into());
                                d.set_doc_confirmar_grande_visible(true);
                                return;
                            }
                            // Ninguno rebasa 25 MB: se apaga la capa justo al terminar y lanzamos el guardado.
                            let sess_run = sess_val.clone();
                            let pool_run = pool_opt.clone();
                            let win_weak = win.as_weak();
                            slint::Timer::single_shot(std::time::Duration::from_millis(10), move || {
                                if let Some(win) = win_weak.upgrade() {
                                    ejecutar_agregar_lote(&win, &sess_run, pool_run, ambito, tipo, validos, rechazados);
                                }
                            });
                        }
                        Err(e) => d.set_doc_error(e.into()),
                    }
                },
            );
        });
    }

    // Confirmar / cancelar archivos mayores a 25 MB
    {
        let ui_weak = main_window.as_weak();
        let pool_conf = db_pool.clone();
        let sess_conf = sess.clone();
        app_logic.on_documentos_confirmar_grandes(move || {
            let Some(win) = ui_weak.upgrade() else { return };
            let pend = sess_conf.lock().ok().and_then(|mut st| st.pendientes_grandes.take());
            let d = win.global::<AppData>();
            d.set_doc_confirmar_grande_visible(false);
            d.set_doc_confirmar_grande_texto("".into());
            let Some((ambito, tipo, rutas, rechazados)) = pend else {
                return;
            };
            let pool_opt = crate::db::get_global_pool().or_else(|| pool_conf.clone());
            ejecutar_agregar_lote(&win, &sess_conf, pool_opt, ambito, tipo, rutas, rechazados);
        });
    }
    {
        let ui_weak = main_window.as_weak();
        let sess_can = sess.clone();
        app_logic.on_documentos_cancelar_grandes(move || {
            let Some(win) = ui_weak.upgrade() else { return };
            if let Ok(mut st) = sess_can.lock() {
                st.pendientes_grandes = None;
            }
            let d = win.global::<AppData>();
            d.set_doc_confirmar_grande_visible(false);
            d.set_doc_confirmar_grande_texto("".into());
        });
    }

    // Abrir copia temporal con el programa del sistema
    {
        let ui_weak = main_window.as_weak();
        let pool_open_file = db_pool.clone();
        let sess_open_file = sess.clone();
        app_logic.on_documentos_abrir_archivo(move |clave| {
            let Some(win) = ui_weak.upgrade() else { return };
            let clave_str = clave.to_string();
            let (generacion, id_revision, id_cliente, doc_opt) = {
                let Ok(st) = sess_open_file.lock() else { return };
                let (Some(rev), Some(cli)) = (st.id_revision, st.id_cliente) else {
                    return;
                };
                (st.generacion, rev, cli, buscar_doc(&st, &clave_str))
            };
            let Some(doc) = doc_opt else { return };
            let nombre_abrir = documentos::nombre_para_abrir(&doc.nombre);
            let local_present = doc.local_present;
            let sess_w = sess_open_file.clone();
            let pool_ref = crate::db::get_global_pool().or_else(|| pool_open_file.clone());

            ejecutar_con_avance(
                &win,
                "Abriendo documento",
                if local_present {
                    "Descifrando copia temporal…"
                } else {
                    "Descargando del servidor y descifrando copia temporal…"
                },
                move || -> Result<PathBuf, String> {
                    let bytes = documentos::leer(&clave_str)
                        .map_err(|e| mensaje_error_lectura(&e, local_present))?;
                    let sub = temporales::subdir("documentos").join(Uuid::now_v7().simple().to_string());
                    std::fs::create_dir_all(&sub)
                        .map_err(|e| format!("No se pudo preparar la carpeta temporal: {e}"))?;
                    let destino = sub.join(&nombre_abrir);
                    std::fs::write(&destino, &bytes)
                        .map_err(|e| format!("No se pudo escribir la copia temporal: {e}"))?;
                    abrir_archivo_en_sistema(&destino)?;
                    Ok(destino)
                },
                move |win, res| {
                    if !sigue_vigente(&sess_w, win, generacion, id_revision, id_cliente) {
                        return;
                    }
                    let d = win.global::<AppData>();
                    match res {
                        Ok(_) => {
                            d.set_doc_error("".into());
                            d.set_doc_aviso(AVISO_COPIA_ABIERTA.into());
                            // Si se bajó del servidor, refrescar el indicador de disponibilidad local.
                            if !local_present {
                                refrescar_en_hilo(
                                    win,
                                    &sess_w,
                                    pool_ref,
                                    id_revision,
                                    id_cliente,
                                    generacion,
                                );
                            }
                        }
                        Err(e) => {
                            d.set_doc_error(e.into());
                        }
                    }
                },
            );
        });
    }

    // Guardar copia donde elija el usuario (sin el prefijo <8 hex>_)
    {
        let ui_weak = main_window.as_weak();
        let pool_save = db_pool.clone();
        let sess_save = sess.clone();
        app_logic.on_documentos_guardar_copia(move |clave| {
            let Some(win) = ui_weak.upgrade() else { return };
            let clave_str = clave.to_string();
            let (generacion, id_revision, id_cliente, doc_opt) = {
                let Ok(st) = sess_save.lock() else { return };
                let (Some(rev), Some(cli)) = (st.id_revision, st.id_cliente) else {
                    return;
                };
                (st.generacion, rev, cli, buscar_doc(&st, &clave_str))
            };
            let Some(doc) = doc_opt else { return };
            let nombre_limpio = doc.nombre.clone();
            let local_present = doc.local_present;
            let sess_w = sess_save.clone();
            let pool_ref = crate::db::get_global_pool().or_else(|| pool_save.clone());

            ejecutar_con_avance(
                &win,
                "Preparando copia",
                if local_present {
                    "Descifrando el archivo seleccionado…"
                } else {
                    "Descargando del servidor…"
                },
                move || -> Result<Vec<u8>, String> {
                    documentos::leer(&clave_str)
                        .map_err(|e| mensaje_error_lectura(&e, local_present))
                },
                move |win, res| {
                    if !sigue_vigente(&sess_w, win, generacion, id_revision, id_cliente) {
                        return;
                    }
                    let d = win.global::<AppData>();
                    match res {
                        Ok(bytes) => {
                            if !local_present {
                                refrescar_en_hilo(
                                    win,
                                    &sess_w,
                                    pool_ref,
                                    id_revision,
                                    id_cliente,
                                    generacion,
                                );
                            }
                            let destino = match file_dialog::save_file(
                                "Guardar copia del documento",
                                &nombre_limpio,
                                None,
                                &[],
                            ) {
                                DialogResult::Seleccionado(ruta) => ruta,
                                DialogResult::Cancelado => return,
                                DialogResult::Error(e) => {
                                    d.set_doc_error(
                                        format!("No se pudo abrir el selector de archivos: {e}")
                                            .into(),
                                    );
                                    return;
                                }
                            };
                            match std::fs::write(&destino, &bytes) {
                                Ok(()) => {
                                    d.set_doc_error("".into());
                                    d.set_doc_aviso(
                                        format!("Copia guardada en {}", destino.display()).into(),
                                    );
                                }
                                Err(e) => {
                                    d.set_doc_error(
                                        format!("No se pudo guardar la copia en {}: {e}", destino.display()).into(),
                                    );
                                }
                            }
                        }
                        Err(e) => d.set_doc_error(e.into()),
                    }
                },
            );
        });
    }

    // Cambiar tipo (selector inline dentro de la ventana)
    {
        let ui_weak = main_window.as_weak();
        let sess_init_tipo = sess.clone();
        app_logic.on_documentos_iniciar_cambiar_tipo(move |clave, nombre, tipo_idx| {
            let Some(win) = ui_weak.upgrade() else { return };
            if let Ok(st) = sess_init_tipo.lock() {
                if st.tab == 2 || (st.tab == 0 && st.solo_lectura) {
                    return;
                }
            }
            let d = win.global::<AppData>();
            limpiar_ui_modales_internos(&d);
            d.set_doc_cambiar_clave(clave);
            d.set_doc_cambiar_nombre(nombre);
            d.set_doc_cambiar_tipo_idx(tipo_idx);
        });
    }
    {
        let ui_weak = main_window.as_weak();
        app_logic.on_documentos_cancelar_cambiar_tipo(move || {
            let Some(win) = ui_weak.upgrade() else { return };
            let d = win.global::<AppData>();
            d.set_doc_cambiar_clave("".into());
            d.set_doc_cambiar_nombre("".into());
        });
    }
    {
        let ui_weak = main_window.as_weak();
        let pool_tipo = db_pool.clone();
        let sess_tipo = sess.clone();
        app_logic.on_documentos_confirmar_cambiar_tipo(move |clave, tipo_idx| {
            let Some(win) = ui_weak.upgrade() else { return };
            let clave_str = clave.to_string();
            let (generacion, id_revision, id_cliente, ambito, solo_lectura) = {
                let Ok(st) = sess_tipo.lock() else { return };
                let (Some(rev), Some(cli), Some(amb)) = (st.id_revision, st.id_cliente, ambito_activo(&st)) else {
                    return;
                };
                (st.generacion, rev, cli, amb, st.solo_lectura)
            };
            let d = win.global::<AppData>();
            d.set_doc_cambiar_clave("".into());
            d.set_doc_cambiar_nombre("".into());

            if ambito.es_revision() && solo_lectura {
                d.set_doc_error("Solo lectura: esta revisión es de otro analista.".into());
                return;
            }
            let nuevo_tipo = TipoDocumento::desde_indice(ambito, tipo_idx.max(0) as usize);
            let pool_opt = crate::db::get_global_pool().or_else(|| pool_tipo.clone());
            let sess_w = sess_tipo.clone();

            ejecutar_con_avance(
                &win,
                "Cambiando tipo de documento",
                "Actualizando clasificación del documento…",
                move || -> Result<(Vec<DocumentoInfo>, Vec<DocumentoInfo>), String> {
                    if let AmbitoDocumento::Revision(rev_id) = ambito {
                        let pool = pool_opt
                            .as_ref()
                            .ok_or_else(|| "Base de datos no disponible para validar permisos.".to_string())?;
                        verificar_edicion_revision(pool, rev_id)?;
                    }
                    documentos::cambiar_tipo(&clave_str, nuevo_tipo)?;
                    let rev = documentos::listar(AmbitoDocumento::Revision(id_revision))?;
                    let cli = documentos::listar(AmbitoDocumento::Cliente(id_cliente))?;
                    Ok((rev, cli))
                },
                move |win, res| {
                    if !sigue_vigente(&sess_w, win, generacion, id_revision, id_cliente) {
                        return;
                    }
                    let d = win.global::<AppData>();
                    match res {
                        Ok((rev, cli)) => {
                            if let Ok(mut st) = sess_w.lock() {
                                st.docs_revision = rev;
                                st.docs_cliente = cli;
                            }
                            publicar_listas(win, &sess_w);
                            d.set_doc_error("".into());
                            d.set_doc_aviso(
                                format!("Documento movido a «{}».", nuevo_tipo.etiqueta()).into(),
                            );
                        }
                        Err(e) => d.set_doc_error(e.into()),
                    }
                },
            );
        });
    }

    // Quitar (con confirmación dentro de la misma ventana, envía a la papelera)
    {
        let ui_weak = main_window.as_weak();
        let sess_init_del = sess.clone();
        app_logic.on_documentos_pedir_quitar(move |clave, nombre| {
            let Some(win) = ui_weak.upgrade() else { return };
            if let Ok(st) = sess_init_del.lock() {
                if st.tab == 2 || (st.tab == 0 && st.solo_lectura) {
                    return;
                }
            }
            let d = win.global::<AppData>();
            limpiar_ui_modales_internos(&d);
            d.set_doc_confirmar_quitar_clave(clave);
            d.set_doc_confirmar_quitar_nombre(nombre);
        });
    }
    {
        let ui_weak = main_window.as_weak();
        app_logic.on_documentos_cancelar_quitar(move || {
            let Some(win) = ui_weak.upgrade() else { return };
            let d = win.global::<AppData>();
            d.set_doc_confirmar_quitar_clave("".into());
            d.set_doc_confirmar_quitar_nombre("".into());
        });
    }
    {
        let ui_weak = main_window.as_weak();
        let pool_del = db_pool.clone();
        let sess_del = sess.clone();
        app_logic.on_documentos_confirmar_quitar(move |clave| {
            let Some(win) = ui_weak.upgrade() else { return };
            let clave_str = clave.to_string();
            let (generacion, id_revision, id_cliente, ambito, solo_lectura) = {
                let Ok(st) = sess_del.lock() else { return };
                let (Some(rev), Some(cli), Some(amb)) = (st.id_revision, st.id_cliente, ambito_activo(&st)) else {
                    return;
                };
                (st.generacion, rev, cli, amb, st.solo_lectura)
            };
            let d = win.global::<AppData>();
            d.set_doc_confirmar_quitar_clave("".into());
            d.set_doc_confirmar_quitar_nombre("".into());

            if ambito.es_revision() && solo_lectura {
                d.set_doc_error("Solo lectura: esta revisión es de otro analista.".into());
                return;
            }
            let pool_opt = crate::db::get_global_pool().or_else(|| pool_del.clone());
            let sess_w = sess_del.clone();

            ejecutar_con_avance(
                &win,
                "Enviando a papelera",
                "Moviendo el documento a la papelera…",
                move || -> Result<(Vec<DocumentoInfo>, Vec<DocumentoInfo>), String> {
                    if let AmbitoDocumento::Revision(rev_id) = ambito {
                        let pool = pool_opt
                            .as_ref()
                            .ok_or_else(|| "Base de datos no disponible para validar permisos.".to_string())?;
                        verificar_edicion_revision(pool, rev_id)?;
                    }
                    documentos::quitar(&clave_str)?;
                    let rev = documentos::listar(AmbitoDocumento::Revision(id_revision))?;
                    let cli = documentos::listar(AmbitoDocumento::Cliente(id_cliente))?;
                    Ok((rev, cli))
                },
                move |win, res| {
                    if !sigue_vigente(&sess_w, win, generacion, id_revision, id_cliente) {
                        return;
                    }
                    let d = win.global::<AppData>();
                    match res {
                        Ok((rev, cli)) => {
                            if let Ok(mut st) = sess_w.lock() {
                                st.docs_revision = rev;
                                st.docs_cliente = cli;
                            }
                            publicar_listas(win, &sess_w);
                            d.set_doc_error("".into());
                            d.set_doc_aviso("El documento se envió a la papelera.".into());
                        }
                        Err(e) => d.set_doc_error(e.into()),
                    }
                },
            );
        });
    }

    // Limpiar detalle de resultados
    {
        let ui_weak = main_window.as_weak();
        app_logic.on_documentos_limpiar_resultados(move || {
            if let Some(win) = ui_weak.upgrade() {
                win.global::<AppData>().set_doc_resultados(ModelRc::default());
            }
        });
    }

    // Marcar manualmente un renglón de la lista de control (guardado local en sync_estado)
    {
        let ui_weak = main_window.as_weak();
        let pool_mark = db_pool.clone();
        let sess_mark = sess.clone();
        app_logic.on_documentos_control_marcar(move |id_str, estado_i32| {
            let Some(win) = ui_weak.upgrade() else { return };
            let id = id_str.to_string();
            let nuevo_estado = EstadoControl::desde_i32(estado_i32);
            let (generacion, id_revision, id_cliente, marcas_nuevas) = {
                let Ok(mut st) = sess_mark.lock() else { return };
                if st.solo_lectura {
                    return;
                }
                let (Some(rev), Some(cli)) = (st.id_revision, st.id_cliente) else {
                    return;
                };
                let filas = expediente::evaluar(&st.docs_revision, &st.docs_cliente, &st.marcas_control);
                let Some(fila) = filas.iter().find(|f| f.item.id == id) else {
                    return;
                };
                let tiene_archivo = !fila.documentos.is_empty();
                let mut nuevas = st.marcas_control.clone();
                expediente::aplicar_marca(&mut nuevas, &id, nuevo_estado, tiene_archivo);
                if nuevas == st.marcas_control {
                    return;
                }
                st.marcas_control = nuevas.clone();
                (st.generacion, rev, cli, nuevas)
            };

            publicar_listas(&win, &sess_mark);

            let pool_opt = crate::db::get_global_pool().or_else(|| pool_mark.clone());
            let ui_weak_bg = win.as_weak();
            let sess_bg = sess_mark.clone();
            let turno = TURNO_MARCA.fetch_add(1, Ordering::Relaxed);
            thread::spawn(move || {
                let res = (|| -> Result<(), String> {
                    let pool = pool_opt
                        .as_ref()
                        .ok_or_else(|| "Base de datos no disponible para guardar la marca.".to_string())?;
                    let mut client = pool
                        .get()
                        .map_err(|e| format!("No se pudo abrir la base local: {e}"))?;
                    let mut ultima = ULTIMA_MARCA.lock().unwrap_or_else(|e| e.into_inner());
                    if ultima.get(&id_revision).is_some_and(|t| *t > turno) {
                        return Ok(());
                    }
                    expediente::guardar_marcas(&mut client, id_revision, &marcas_nuevas)?;
                    ultima.insert(id_revision, turno);
                    Ok(())
                })();
                if let Err(e) = res {
                    log::warn!("No se pudo guardar la marca de control: {e}");
                    let _ = slint::invoke_from_event_loop(move || {
                        let Some(win) = ui_weak_bg.upgrade() else { return };
                        if !sigue_vigente(&sess_bg, &win, generacion, id_revision, id_cliente) {
                            return;
                        }
                        win.global::<AppData>()
                            .set_doc_error(format!("No se pudo guardar la marca: {e}").into());
                    });
                }
            });
        });
    }

    // Armar carpeta de expediente con anexos numerados y Relacion_de_anexos.docx (permitido en solo lectura)
    {
        let ui_weak = main_window.as_weak();
        let sess_exp = sess.clone();
        app_logic.on_documentos_armar_expediente(move || {
            let Some(win) = ui_weak.upgrade() else { return };
            let (generacion, id_revision, id_cliente, titulo, rev, cli, marcas) = {
                let Ok(st) = sess_exp.lock() else { return };
                let (Some(rev_id), Some(cli_id)) = (st.id_revision, st.id_cliente) else {
                    return;
                };
                (
                    st.generacion,
                    rev_id,
                    cli_id,
                    st.titulo_expediente.clone(),
                    st.docs_revision.clone(),
                    st.docs_cliente.clone(),
                    st.marcas_control.clone(),
                )
            };

            if rev.is_empty() && cli.is_empty() {
                win.global::<AppData>().set_doc_error(
                    "No hay documentos en la revisión ni en el cliente para armar el expediente."
                        .into(),
                );
                return;
            }

            let sess_exp_cb = sess_exp.clone();
            crate::explorador_carpeta::abrir_explorador_carpeta(
                &win,
                "Elegir carpeta donde armar el expediente",
                file_dialog::TipoCarpeta::Destino,
                move |win, destino, _escaneo| {
                    if !sigue_vigente(&sess_exp_cb, win, generacion, id_revision, id_cliente) {
                        return;
                    }
                    let filas = expediente::evaluar(&rev, &cli, &marcas);
                    let sess_w = sess_exp_cb.clone();

                    ejecutar_con_avance(
                        win,
                        "Armando expediente",
                        "Copiando documentos y generando relación de anexos…",
                        move || {
                            expediente::armar_expediente(
                                &destino,
                                &titulo,
                                &filas,
                                &rev,
                                &cli,
                                |doc| {
                                    documentos::leer(&doc.clave)
                                        .map_err(|e| mensaje_error_lectura(&e, doc.local_present))
                                },
                                |_, _| {},
                            )
                        },
                        move |win, res| {
                            if !sigue_vigente(&sess_w, win, generacion, id_revision, id_cliente) {
                                return;
                            }
                            let d = win.global::<AppData>();
                            match res {
                                Ok(resultado) => {
                                    let n = resultado.copiados;
                                    let aviso = if n == 1 {
                                        "Expediente armado: 1 documento".to_string()
                                    } else {
                                        format!("Expediente armado: {n} documentos")
                                    };
                                    d.set_doc_error("".into());
                                    d.set_doc_aviso(aviso.into());
                                    if resultado.fallidos.is_empty() {
                                        d.set_doc_resultados(ModelRc::default());
                                    } else {
                                        let items: Vec<SharedString> = resultado
                                            .fallidos
                                            .iter()
                                            .map(|(nombre, motivo)| format!("«{nombre}»: {motivo}").into())
                                            .collect();
                                        d.set_doc_resultados(ModelRc::new(VecModel::from(items)));
                                    }
                                    if let Err(e) = abrir_archivo_en_sistema(&resultado.carpeta) {
                                        log::warn!("No se pudo abrir la carpeta del expediente: {e}");
                                    }
                                }
                                Err(e) => {
                                    d.set_doc_error(e.into());
                                }
                            }
                        },
                    );
                },
                |_win, _ruta| {},
            );
        });
    }
}
