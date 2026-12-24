//! Lógica de interfaz del modal «Papel de trabajo» (vista de Nóminas).
//!
//! Carga en segundo plano las liquidaciones, nóminas, percepciones y encabezado de la revisión
//! elegida, recalcula en vivo al editar el SDI propuesto o el factor de integración y exporta
//! el libro Excel con fórmulas vivas fuera del hilo de la interfaz.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use chrono::NaiveDate;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use uuid::Uuid;

use crate::db::corp02_datos::{self, PapelSdiGuardado};
use crate::db::entregables::fetch_reporte_header_y_periodo;
use crate::db::nominas_reporte::{
    fetch_nominas_reporte, fetch_percepciones_por_nomina, sync_reportes_nominas_revision,
    AlcanceNominas, NominaReporteRowDb,
};
use crate::db::reporte_liquidaciones::{
    fetch_reporte_liquidaciones, ReporteFinalHeaderMeta, ReporteLiquidacionRowDb,
};
use crate::db::DbPool;
use crate::form_errors::{self, ErroresFormulario};
use crate::nominas_view_logic::{fmt_dias, fmt_money};
use crate::operacion_ui::ejecutar_con_avance;
use crate::papel_trabajo::{self, PapelTrabajo, FACTOR_INTEGRACION_MINIMO};
use crate::papel_trabajo_excel;
use crate::temporales;
use crate::{AppData, AppLogic, MainWindow};

/// Estado en memoria del modal de Papel de trabajo para la revisión cargada.
#[derive(Default)]
struct PapelTrabajoSessionState {
    id_revision: Option<Uuid>,
    meta: ReporteFinalHeaderMeta,
    periodo: Option<(NaiveDate, NaiveDate)>,
    liquidaciones: Vec<ReporteLiquidacionRowDb>,
    nominas: Vec<NominaReporteRowDb>,
    percepcion_headers: Vec<String>,
    percepciones_por_nomina: HashMap<Uuid, Vec<f64>>,
    sdi_input: String,
    factor_input: String,
    sdi_por_persona: BTreeMap<String, String>,
}

/// Datos cargados desde la BD en el hilo de trabajo al abrir el modal.
struct DatosPapelTrabajoDb {
    id_revision: Uuid,
    meta: ReporteFinalHeaderMeta,
    periodo: Option<(NaiveDate, NaiveDate)>,
    liquidaciones: Vec<ReporteLiquidacionRowDb>,
    nominas: Vec<NominaReporteRowDb>,
    percepcion_headers: Vec<String>,
    percepciones_por_nomina: HashMap<Uuid, Vec<f64>>,
    sdi_guardado: Option<PapelSdiGuardado>,
}

fn persistir_sdi_factor(pool: &DbPool, id_rev: Uuid, sdi: &str, factor: &str) {
    match pool.get() {
        Ok(mut client) => {
            let mut datos = corp02_datos::leer_papel_sdi(&mut client, id_rev)
                .ok()
                .flatten()
                .unwrap_or_default();
            datos.sdi_input = sdi.trim().to_string();
            datos.factor_input = factor.trim().to_string();
            if let Err(e) = corp02_datos::guardar_papel_sdi(&mut client, id_rev, &datos) {
                log::warn!("Papel de trabajo: no se pudo recordar SDI/factor: {e}");
            }
        }
        Err(e) => log::warn!("Papel de trabajo: sin conexión para recordar SDI/factor: {e}"),
    }
}

/// Interpreta el mapa guardado NSS → SDI usando [`parsear_sdi_propuesto`], ignorando vacíos, ceros o inválidos.
pub fn parsear_sdi_por_persona(mapa: &BTreeMap<String, String>) -> HashMap<String, f64> {
    mapa.iter()
        .filter_map(|(nss, texto)| {
            let v = parsear_sdi_propuesto(texto).ok()?;
            if v <= 0.0 {
                return None;
            }
            let digitos: String = nss.chars().filter(|c| c.is_ascii_digit()).collect();
            let clave = if digitos.len() == 11 {
                digitos
            } else {
                nss.trim().to_string()
            };
            (!clave.is_empty()).then_some((clave, v))
        })
        .collect()
}

/// Parsea el campo opcional de salario diario integrado propuesto.
/// Vacío equivale a `0.0` (sin propuesta de aumento).
pub fn parsear_sdi_propuesto(texto: &str) -> Result<f64, String> {
    let limpio = texto.replace(['$', ',', ' '], "");
    if limpio.is_empty() {
        return Ok(0.0);
    }
    match limpio.parse::<f64>() {
        Ok(v) if v.is_finite() && v >= 0.0 => Ok(v),
        Ok(_) => Err("El salario diario integrado no puede ser negativo.".to_string()),
        Err(_) => Err("Formato inválido: escribe un número, por ejemplo 350 o 350.50.".to_string()),
    }
}

/// Parsea el campo obligatorio de factor de integración.
pub fn parsear_factor_integracion(texto: &str) -> Result<f64, String> {
    let limpio = texto.replace([' ', ','], "");
    if limpio.is_empty() {
        return Err("El factor de integración es obligatorio.".to_string());
    }
    match limpio.parse::<f64>() {
        Ok(v) if v.is_finite() && v >= 1.0 => Ok(v),
        Ok(_) => Err(
            "El factor de integración debe ser mayor o igual a 1.0 (por ejemplo 1.04931507)."
                .to_string(),
        ),
        Err(_) => Err("Formato inválido: escribe un número, por ejemplo 1.04931507.".to_string()),
    }
}

/// Construye el nombre sugerido del archivo: `Papel_Trabajo_<folio>_<fecha>.xlsx`.
pub fn nombre_archivo_papel_trabajo(folio: &str, fecha: NaiveDate) -> String {
    let limpio: String = folio
        .trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' })
        .collect();
    let limpio = limpio.trim_matches('_');
    let segmento = if limpio.is_empty() { "Revision" } else { limpio };
    format!("Papel_Trabajo_{}_{}.xlsx", segmento, fecha.format("%Y-%m-%d"))
}

fn construir_subtitulo(meta: &ReporteFinalHeaderMeta) -> String {
    let mut partes = Vec::new();
    if !meta.cliente_nombre.trim().is_empty() {
        partes.push(meta.cliente_nombre.trim());
    }
    if !meta.revision_folio.trim().is_empty() {
        partes.push(meta.revision_folio.trim());
    }
    if !meta.periodo_obra.trim().is_empty() {
        partes.push(meta.periodo_obra.trim());
    }
    partes.join(" · ")
}

fn calcular_en_vivo(st: &PapelTrabajoSessionState) -> PapelTrabajo {
    let sdi = parsear_sdi_propuesto(&st.sdi_input).unwrap_or(0.0);
    let sdi_por_persona = parsear_sdi_por_persona(&st.sdi_por_persona);
    let factor = parsear_factor_integracion(&st.factor_input).unwrap_or(FACTOR_INTEGRACION_MINIMO);
    papel_trabajo::calcular(
        &st.liquidaciones,
        &st.nominas,
        &st.percepcion_headers,
        &st.percepciones_por_nomina,
        sdi,
        &sdi_por_persona,
        factor,
    )
}

/// Avisos por lo que está escrito: con un dato no válido las cifras se calculan sin él y hay que decirlo.
fn avisos_de_captura(sdi: &str, factor: &str) -> Vec<String> {
    let mut avisos = Vec::new();
    if parsear_sdi_propuesto(sdi).is_err() {
        avisos.push("El salario propuesto no es un número válido: las cifras no lo toman en cuenta.".to_string());
    }
    if parsear_factor_integracion(factor).is_err() {
        avisos.push(format!(
            "El factor de integración no es válido: las cifras usan el mínimo de ley ({FACTOR_INTEGRACION_MINIMO})."
        ));
    }
    avisos
}

fn publicar_resumen_ui(ui: &MainWindow, p: &PapelTrabajo, personas_sdi_propio: usize) {
    let d = ui.global::<AppData>();
    d.set_papel_trabajo_dias_cedula_str(p.dias_cedula.to_string().into());
    d.set_papel_trabajo_dias_nomina_str(fmt_dias(p.dias_nomina).into());
    d.set_papel_trabajo_base_pagada_str(fmt_money(p.base_pagada).into());
    d.set_papel_trabajo_nomina_obra_str(fmt_money(p.nomina_obra).into());
    d.set_papel_trabajo_nomina_integrada_str(fmt_money(p.nomina_integrada).into());
    d.set_papel_trabajo_diferencia_salario_str(fmt_money(p.diferencia_salario).into());
    d.set_papel_trabajo_base_omitida_str(fmt_money(p.base_omitida).into());
    let sdi_nec = p
        .sdi_necesario()
        .map(fmt_money)
        .unwrap_or_else(|| "-".to_string());
    d.set_papel_trabajo_sdi_necesario_str(sdi_nec.into());
    d.set_papel_trabajo_otras_percepciones_str(fmt_money(p.otras_percepciones).into());

    let aviso_propio = match personas_sdi_propio {
        0 => String::new(),
        1 => "1 persona tiene un salario propuesto propio (se edita en Movimientos ASC/DESC).".to_string(),
        n => format!("{n} personas tienen un salario propuesto propio (se edita en Movimientos ASC/DESC)."),
    };
    d.set_papel_trabajo_aviso_sdi_propio(aviso_propio.into());

    let captura = avisos_de_captura(&d.get_papel_trabajo_sdi_input(), &d.get_papel_trabajo_factor_input());
    let avisos: Vec<SharedString> = captura.into_iter().chain(p.avisos()).map(Into::into).collect();
    d.set_papel_trabajo_avisos(ModelRc::new(VecModel::from(avisos)));
}

/// Conecta los callbacks del modal de Papel de trabajo.
pub fn wire_papel_trabajo_callbacks(
    main_window: &MainWindow,
    db_pool: Option<Arc<DbPool>>,
) {
    let session = Arc::new(Mutex::new(PapelTrabajoSessionState::default()));
    let app_logic = main_window.global::<AppLogic>();

    // Abrir modal: carga datos de la revisión fuera del hilo de la interfaz
    let ui_weak_open = main_window.as_weak();
    let pool_open = db_pool.clone();
    let sess_open = session.clone();
    app_logic.on_papel_trabajo_abrir(move || {
        let Some(win) = ui_weak_open.upgrade() else { return };
        let rev_str = win.global::<AppData>().get_selected_revision_id().to_string();
        let Ok(id_rev) = Uuid::parse_str(rev_str.trim()) else {
            crate::show_toast_message(&win, "Selecciona una revisión para generar el papel de trabajo.");
            return;
        };
        let Some(pool) = pool_open.clone() else {
            crate::show_toast_message(&win, "Sin conexión con la base de datos.");
            return;
        };

        let sess = sess_open.clone();
        ejecutar_con_avance(
            &win,
            "Cargando papel de trabajo",
            "Consultando liquidaciones y nóminas de la revisión…",
            move || -> Result<DatosPapelTrabajoDb, String> {
                let mut client = pool
                    .get()
                    .map_err(|e| format!("Error de conexión a la base de datos: {e}"))?;

                // Sincroniza nóminas de la revisión antes de leer, tolerando modo solo lectura
                if let Err(e) = sync_reportes_nominas_revision(&mut client, id_rev) {
                    if e.contains("SOLO_LECTURA") {
                        log::warn!(
                            "Papel de trabajo: revisión en solo lectura, se omite sincronización de nóminas: {e}"
                        );
                    } else {
                        log::error!("Papel de trabajo: no se pudo sincronizar nóminas: {e}");
                    }
                }

                let alcance = AlcanceNominas::Revision(id_rev);
                let liquidaciones = fetch_reporte_liquidaciones(&mut client, id_rev)?;
                let nominas = fetch_nominas_reporte(&mut client, alcance)?;
                let (percepcion_headers, percepciones_por_nomina) =
                    fetch_percepciones_por_nomina(&mut client, alcance)?;
                let (meta, periodo) = fetch_reporte_header_y_periodo(&mut client, id_rev)?;
                let sdi_guardado = match corp02_datos::leer_papel_sdi(&mut client, id_rev) {
                    Ok(v) => v,
                    Err(e) => {
                        log::warn!("Papel de trabajo: no se pudo leer SDI/factor recordado: {e}");
                        None
                    }
                };

                Ok(DatosPapelTrabajoDb {
                    id_revision: id_rev,
                    meta,
                    periodo,
                    liquidaciones,
                    nominas,
                    percepcion_headers,
                    percepciones_por_nomina,
                    sdi_guardado,
                })
            },
            move |win, resultado| match resultado {
                Ok(datos) => {
                    let factor_def = format!("{:.8}", FACTOR_INTEGRACION_MINIMO);
                    let sdi_init = datos
                        .sdi_guardado
                        .as_ref()
                        .map(|g| g.sdi_input.clone())
                        .unwrap_or_default();
                    let sdi_por_persona_init = datos
                        .sdi_guardado
                        .as_ref()
                        .map(|g| g.sdi_por_persona.clone())
                        .unwrap_or_default();
                    let factor_init = datos
                        .sdi_guardado
                        .as_ref()
                        .map(|g| g.factor_input.clone())
                        .filter(|f| !f.trim().is_empty())
                        .unwrap_or(factor_def);
                    let (subtitulo, papel, n_propios) = {
                        let Ok(mut st) = sess.lock() else { return };
                        st.id_revision = Some(datos.id_revision);
                        st.meta = datos.meta;
                        st.periodo = datos.periodo;
                        st.liquidaciones = datos.liquidaciones;
                        st.nominas = datos.nominas;
                        st.percepcion_headers = datos.percepcion_headers;
                        st.percepciones_por_nomina = datos.percepciones_por_nomina;
                        st.sdi_input = sdi_init.clone();
                        st.factor_input = factor_init.clone();
                        st.sdi_por_persona = sdi_por_persona_init;
                        let n_propios = parsear_sdi_por_persona(&st.sdi_por_persona).len();
                        (construir_subtitulo(&st.meta), calcular_en_vivo(&st), n_propios)
                    };
                    form_errors::limpiar(win);
                    let d = win.global::<AppData>();
                    d.set_papel_trabajo_subtitulo(subtitulo.into());
                    d.set_papel_trabajo_sdi_input(sdi_init.into());
                    d.set_papel_trabajo_factor_input(factor_init.into());
                    publicar_resumen_ui(win, &papel, n_propios);
                    d.set_papel_trabajo_mostrar(true);
                }
                Err(e) => {
                    log::error!("Error cargando papel de trabajo: {e}");
                    crate::show_toast_message(win, &format!("No se pudo cargar el papel de trabajo: {e}"));
                }
            },
        );
    });

    // Cerrar modal (recuerda SDI y factor para la próxima apertura)
    let ui_weak_close = main_window.as_weak();
    let pool_close = db_pool.clone();
    let sess_close = session.clone();
    app_logic.on_papel_trabajo_cerrar(move || {
        if let (Some(pool), Ok(st)) = (pool_close.as_ref(), sess_close.lock()) {
            if let Some(id_rev) = st.id_revision {
                persistir_sdi_factor(pool, id_rev, &st.sdi_input, &st.factor_input);
            }
        }
        if let Some(win) = ui_weak_close.upgrade() {
            form_errors::limpiar(&win);
            win.global::<AppData>().set_papel_trabajo_mostrar(false);
        }
    });

    // Cambio en SDI propuesto: recalcula al escribir
    let ui_weak_sdi = main_window.as_weak();
    let sess_sdi = session.clone();
    app_logic.on_papel_trabajo_cambiar_sdi(move |txt| {
        let Some(win) = ui_weak_sdi.upgrade() else { return };
        let (papel, n_propios) = {
            let Ok(mut st) = sess_sdi.lock() else { return };
            st.sdi_input = txt.to_string();
            (calcular_en_vivo(&st), parsear_sdi_por_persona(&st.sdi_por_persona).len())
        };
        win.global::<AppData>().set_papel_trabajo_sdi_input(txt);
        publicar_resumen_ui(&win, &papel, n_propios);
    });

    // Cambio en factor de integración: recalcula al escribir
    let ui_weak_fac = main_window.as_weak();
    let sess_fac = session.clone();
    app_logic.on_papel_trabajo_cambiar_factor(move |txt| {
        let Some(win) = ui_weak_fac.upgrade() else { return };
        let (papel, n_propios) = {
            let Ok(mut st) = sess_fac.lock() else { return };
            st.factor_input = txt.to_string();
            (calcular_en_vivo(&st), parsear_sdi_por_persona(&st.sdi_por_persona).len())
        };
        win.global::<AppData>().set_papel_trabajo_factor_input(txt);
        publicar_resumen_ui(&win, &papel, n_propios);
    });

    // Exportar Excel: valida con form_errors, genera el archivo en segundo plano y guarda con guardar_como
    let ui_weak_exp = main_window.as_weak();
    let pool_exp = db_pool.clone();
    let sess_exp = session.clone();
    app_logic.on_papel_trabajo_exportar(move || {
        let Some(win) = ui_weak_exp.upgrade() else { return };

        let (id_revision, sdi_raw, factor_raw, meta, periodo, papel, out_file) = {
            let Ok(st) = sess_exp.lock() else { return };
            let mut errores = ErroresFormulario::new();
            let sdi = match parsear_sdi_propuesto(&st.sdi_input) {
                Ok(v) => v,
                Err(msg) => {
                    errores.agregar("sdi_propuesto", msg);
                    0.0
                }
            };
            let factor = match parsear_factor_integracion(&st.factor_input) {
                Ok(v) => v,
                Err(msg) => {
                    errores.agregar("factor_integracion", msg);
                    FACTOR_INTEGRACION_MINIMO
                }
            };
            if !errores.is_empty() {
                form_errors::mostrar_errores(&win, &errores);
                return;
            }
            form_errors::limpiar(&win);

            let sdi_por_persona = parsear_sdi_por_persona(&st.sdi_por_persona);
            let papel = papel_trabajo::calcular(
                &st.liquidaciones,
                &st.nominas,
                &st.percepcion_headers,
                &st.percepciones_por_nomina,
                sdi,
                &sdi_por_persona,
                factor,
            );
            let output_dir = temporales::subdir("reportes");
            let fecha = chrono::Local::now().date_naive();
            let filename = nombre_archivo_papel_trabajo(&st.meta.revision_folio, fecha);
            let out_file = output_dir.join(filename);
            (
                st.id_revision,
                st.sdi_input.clone(),
                st.factor_input.clone(),
                st.meta.clone(),
                st.periodo,
                papel,
                out_file,
            )
        };

        if let (Some(pool), Some(id_rev)) = (pool_exp.as_ref(), id_revision) {
            persistir_sdi_factor(pool, id_rev, &sdi_raw, &factor_raw);
        }

        ejecutar_con_avance(
            &win,
            "Generando papel de trabajo",
            "Construyendo libro de Excel con fórmulas vivas…",
            move || -> Result<PathBuf, String> {
                papel_trabajo_excel::exportar(&out_file, &meta, periodo, &papel)?;
                Ok(out_file)
            },
            move |win, resultado| match resultado {
                Ok(out_file) => {
                    match temporales::guardar_como(
                        &out_file,
                        "Guardar Papel de Trabajo",
                        temporales::FILTRO_EXCEL,
                    ) {
                        Ok(Some(destino)) => {
                            let _ = std::fs::remove_file(&out_file);
                            win.global::<AppData>().set_papel_trabajo_mostrar(false);
                            crate::show_toast_message(
                                win,
                                &format!("Papel de trabajo guardado: {}", destino.display()),
                            );
                            if let Some(carpeta) = destino.parent() {
                                crate::open_folder_in_os(carpeta);
                            }
                        }
                        Ok(None) => {
                            let _ = std::fs::remove_file(&out_file);
                            crate::show_toast_message(win, "No se guardó el papel de trabajo.");
                        }
                        Err(e) => {
                            log::error!("{e}");
                            form_errors::mostrar_error_general(
                                win,
                                "No se pudo guardar el papel de trabajo",
                                &e,
                            );
                        }
                    }
                }
                Err(e) => {
                    log::error!("Error exportando papel de trabajo: {e}");
                    form_errors::mostrar_error_general(
                        win,
                        "No se pudo generar el papel de trabajo",
                        &e,
                    );
                }
            },
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn papel_trabajo_avisa_de_datos_no_validos() {
        assert!(avisos_de_captura("", "1.04931507").is_empty());
        assert!(avisos_de_captura("350", "1.05").is_empty());
        assert_eq!(avisos_de_captura("abc", "xyz").len(), 2);
    }

    #[test]
    fn papel_trabajo_parsea_sdi_y_factor() {
        assert_eq!(parsear_sdi_propuesto("").unwrap(), 0.0);
        assert_eq!(parsear_sdi_propuesto("  ").unwrap(), 0.0);
        assert_eq!(parsear_sdi_propuesto("$1,250.50").unwrap(), 1250.5);
        assert!(parsear_sdi_propuesto("-10").is_err());
        assert!(parsear_sdi_propuesto("abc").is_err());

        assert_eq!(parsear_factor_integracion("1.04931507").unwrap(), 1.04931507);
        assert!(parsear_factor_integracion("").is_err());
        assert!(parsear_factor_integracion("0.5").is_err());
        assert!(parsear_factor_integracion("xyz").is_err());
    }

    #[test]
    fn papel_trabajo_nombre_archivo_limpia_folio() {
        let fecha = NaiveDate::from_ymd_opt(2026, 4, 15).unwrap();
        assert_eq!(
            nombre_archivo_papel_trabajo("0000/PRU/2026/0001", fecha),
            "Papel_Trabajo_0000_PRU_2026_0001_2026-04-15.xlsx"
        );
        assert_eq!(
            nombre_archivo_papel_trabajo("  ", fecha),
            "Papel_Trabajo_Revision_2026-04-15.xlsx"
        );
    }
}
