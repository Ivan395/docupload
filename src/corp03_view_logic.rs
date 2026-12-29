//! Lógica de interfaz del modal «Prórroga CORP-03» (vista de Revisiones).
//!
//! Es estrictamente de solo lectura respecto a la base de datos: lee el domicilio fiscal,
//! contacto y fechas de la revisión para llenar el PDF oficial sin escribir nada al guardar.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use chrono::{Datelike, NaiveDate};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use uuid::Uuid;

use crate::corp01;
use crate::corp02::Domicilio;
use crate::corp02_view_logic::{
    construir_subtitulo, correo_valido, formatear_fecha_dmy, limpiar_folio_archivo,
    lugar_por_defecto, parsear_fecha_dmy,
};
use crate::corp03_pdf::{self, DatosCorp03};
use crate::db::corp02_datos::{self, Corp02RegistroGuardado, DespachoContacto};
use crate::db::entregables::fetch_reporte_header_y_periodo;
use crate::db::reporte_liquidaciones::ReporteFinalHeaderMeta;
use crate::db::revisiones::{add_business_days, fetch_imss_inhabiles};
use crate::db::DbPool;
use crate::form_errors::{self, ErroresFormulario};
use crate::operacion_ui::ejecutar_con_avance;
use crate::temporales;
use crate::{AppData, AppLogic, MainWindow};

const FILTRO_PDF: (&str, &[&str]) = ("Documento PDF (*.pdf)", &["pdf"]);
const MOTIVO_PROPUESTO: &str = "RECOPILACIÓN DE INFORMACIÓN";

#[derive(Default)]
struct Corp03SessionState {
    nombre_revision: String,
    meta: ReporteFinalHeaderMeta,
    subdelegacion: String,
    curp: String,
    fiscal: Domicilio,
    fecha_aprobacion_imss: Option<NaiveDate>,
    fecha_entrega_imss: Option<NaiveDate>,
    fecha_entrega_revision: Option<NaiveDate>,
    pidio_prorroga: bool,
    fecha_aprobacion_prorroga: Option<NaiveDate>,
    inhabiles: HashSet<NaiveDate>,
    prefijo_folio: String,
}

struct DatosAperturaDb {
    nombre_revision: String,
    meta: ReporteFinalHeaderMeta,
    subdelegacion: String,
    curp: String,
    rp_domicilio: String,
    rp_cp: String,
    rp_entidad: String,
    fecha_aprobacion_imss: Option<NaiveDate>,
    fecha_entrega_imss: Option<NaiveDate>,
    fecha_entrega_revision: Option<NaiveDate>,
    pidio_prorroga: bool,
    fecha_aprobacion_prorroga: Option<NaiveDate>,
    inhabiles: HashSet<NaiveDate>,
    prefijo_folio: String,
    c02_reg: Option<Corp02RegistroGuardado>,
    despacho_guardado: Option<DespachoContacto>,
    otros_registros: Vec<Corp02RegistroGuardado>,
}

fn nombre_archivo_corp03(folio: &str, nombre_revision: &str, fecha: NaiveDate) -> String {
    let base = if !folio.trim().is_empty() && !folio.trim().eq_ignore_ascii_case("S/F") {
        limpiar_folio_archivo(folio)
    } else if !nombre_revision.trim().is_empty() {
        limpiar_folio_archivo(nombre_revision)
    } else {
        "Revision".to_string()
    };
    format!("CORP-03_{base}_{}.pdf", fecha.format("%Y-%m-%d"))
}

fn leer_datos_de_ui(win: &MainWindow, st: &Corp03SessionState) -> DatosCorp03 {
    let d = win.global::<AppData>();
    DatosCorp03 {
        subdelegacion: st.subdelegacion.trim().to_string(),
        razon_social: st.meta.cliente_nombre.trim().to_string(),
        folio: st.meta.revision_folio.trim().to_string(),
        registro: st.meta.rp_registro.trim().to_string(),
        curp: st.curp.trim().to_string(),
        rfc: st.meta.rfc.trim().to_string(),
        fiscal: st.fiscal.clone(),
        telefono: d.get_corp03_telefono().to_string(),
        correo: d.get_corp03_correo().to_string(),
        motivo: d.get_corp03_motivo().to_string(),
        representante: st.meta.representante_legal.trim().to_string(),
        lugar: d.get_corp03_lugar().to_string(),
        fecha: parsear_fecha_dmy(&d.get_corp03_fecha()),
    }
}

/// Calcula los avisos informativos (no bloqueantes) de la solicitud de prórroga,
/// incluyendo los avisos de RFC y folio reutilizados de CORP-01.
#[allow(clippy::too_many_arguments)]
pub(crate) fn calcular_avisos_completo(
    rfc: &str,
    prefijo_folio_esperado: &str,
    folio: &str,
    fecha_solicitud: Option<NaiveDate>,
    fecha_aprobacion_imss: Option<NaiveDate>,
    fecha_entrega_imss: Option<NaiveDate>,
    fecha_entrega_revision: Option<NaiveDate>,
    pidio_prorroga: bool,
    fecha_aprobacion_prorroga: Option<NaiveDate>,
    inhabiles: &HashSet<NaiveDate>,
) -> Vec<String> {
    let mut avisos = Vec::new();

    match fecha_aprobacion_imss {
        None => {
            avisos.push(
                "La revisión no tiene fecha de aceptación capturada; no se puede comprobar el plazo"
                    .to_string(),
            );
        }
        Some(aprob) => {
            if let Some(f_sol) = fecha_solicitud {
                let vence = add_business_days(aprob, 40, Some(inhabiles));
                if f_sol > vence {
                    avisos.push(format!(
                        "El plazo de 40 días hábiles venció el {}; la prórroga se pide antes de que venza",
                        formatear_fecha_dmy(Some(vence))
                    ));
                }
            }
        }
    }

    if pidio_prorroga || fecha_aprobacion_prorroga.is_some() {
        avisos.push("Solo se permite una prórroga por corrección".to_string());
    }

    if fecha_entrega_revision.is_some() {
        avisos.push(
            "La revisión ya tiene fecha de entrega capturada; verifica si aún corresponde pedir prórroga"
                .to_string(),
        );
    }

    if let Some(aviso) = crate::cedulas::rfc_sat::aviso_rfc(rfc) {
        avisos.push(aviso);
    }

    if let Some(aviso) = corp01::aviso_prefijo_folio(folio, prefijo_folio_esperado) {
        avisos.push(aviso);
    }

    let anio_sol = fecha_aprobacion_imss.or(fecha_entrega_imss).map(|f| f.year());
    if let Some(aviso) = corp01::aviso_anio_folio(folio, anio_sol) {
        avisos.push(aviso);
    }

    avisos
}

/// Avisos sin RFC ni prefijo de folio, para probar solo los de plazo.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn calcular_avisos(
    folio: &str,
    fecha_solicitud: Option<NaiveDate>,
    fecha_aprobacion_imss: Option<NaiveDate>,
    fecha_entrega_imss: Option<NaiveDate>,
    fecha_entrega_revision: Option<NaiveDate>,
    pidio_prorroga: bool,
    fecha_aprobacion_prorroga: Option<NaiveDate>,
    inhabiles: &HashSet<NaiveDate>,
) -> Vec<String> {
    calcular_avisos_completo(
        "",
        "",
        folio,
        fecha_solicitud,
        fecha_aprobacion_imss,
        fecha_entrega_imss,
        fecha_entrega_revision,
        pidio_prorroga,
        fecha_aprobacion_prorroga,
        inhabiles,
    )
}

fn publicar_avisos(win: &MainWindow, st: &Corp03SessionState, datos: &DatosCorp03) {
    let lista = calcular_avisos_completo(
        &datos.rfc,
        &st.prefijo_folio,
        &datos.folio,
        datos.fecha,
        st.fecha_aprobacion_imss,
        st.fecha_entrega_imss,
        st.fecha_entrega_revision,
        st.pidio_prorroga,
        st.fecha_aprobacion_prorroga,
        &st.inhabiles,
    );
    let avisos: Vec<SharedString> = lista.into_iter().map(Into::into).collect();
    win.global::<AppData>()
        .set_corp03_avisos(ModelRc::new(VecModel::from(avisos)));
}

/// Valida los campos obligatorios y de formato del modal CORP-03.
pub(crate) fn validar_campos(datos: &DatosCorp03, fecha_txt: &str) -> ErroresFormulario {
    let mut e = ErroresFormulario::new();

    let folio = datos.folio.trim();
    if folio.is_empty() || folio.eq_ignore_ascii_case("S/F") {
        e.agregar(
            "corp03_folio",
            "El folio de la revisión está vacío o es «S/F». Captúralo en la revisión antes de generar la prórroga.",
        );
    }

    if datos.representante.trim().is_empty() {
        e.agregar(
            "corp03_representante",
            "El representante legal es obligatorio. Captúralo en el catálogo de Clientes.",
        );
    }

    let f = &datos.fiscal;
    let faltan_dom: Vec<&str> = [
        (&f.calle, "calle"),
        (&f.colonia, "colonia"),
        (&f.municipio, "municipio"),
        (&f.entidad, "entidad"),
        (&f.cp, "C.P."),
    ]
    .into_iter()
    .filter(|(valor, _)| valor.trim().is_empty())
    .map(|(_, etiqueta)| etiqueta)
    .collect();

    if !faltan_dom.is_empty() {
        e.agregar(
            "corp03_domicilio",
            format!(
                "Falta en el domicilio fiscal: {}. Captúralo en la Solicitud CORP-01.",
                faltan_dom.join(", ")
            ),
        );
    } else {
        let cp = f.cp.trim();
        if cp.len() != 5 || !cp.bytes().all(|b| b.is_ascii_digit()) {
            e.agregar(
                "corp03_domicilio",
                "El código postal del domicilio fiscal lleva 5 dígitos. Corrígelo en la Solicitud CORP-01.",
            );
        }
    }

    e.requerido("corp03_telefono", &datos.telefono, "El teléfono");
    if e.requerido("corp03_correo", &datos.correo, "El correo electrónico")
        && !correo_valido(&datos.correo)
    {
        e.agregar(
            "corp03_correo",
            "Escribe un correo válido, por ejemplo nombre@empresa.com.",
        );
    }
    e.requerido("corp03_motivo", &datos.motivo, "El motivo de la prórroga");
    e.requerido("corp03_lugar", &datos.lugar, "El lugar");

    if fecha_txt.trim().is_empty() {
        e.agregar("corp03_fecha", "La fecha es obligatoria.");
    } else if datos.fecha.is_none() {
        e.agregar("corp03_fecha", "Formato de fecha inválido (usa DD/MM/AAAA).");
    }

    e
}

/// Conecta los callbacks del modal «Prórroga CORP-03».
pub fn wire_corp03_callbacks(main_window: &MainWindow, db_pool: Option<Arc<DbPool>>) {
    let session = Arc::new(Mutex::new(Corp03SessionState::default()));
    let app_logic = main_window.global::<AppLogic>();

    // Abrir modal desde la tarjeta de una revisión.
    let ui_weak_open = main_window.as_weak();
    let pool_open = db_pool;
    let sess_open = session.clone();
    app_logic.on_corp03_abrir(move |rev_id_str| {
        let Some(win) = ui_weak_open.upgrade() else { return };
        let Ok(id_rev) = Uuid::parse_str(rev_id_str.trim()) else {
            crate::show_toast_message(&win, "Selecciona una revisión válida para abrir la prórroga CORP-03.");
            return;
        };
        let Some(pool) = pool_open.clone() else {
            crate::show_toast_message(&win, "Sin conexión con la base de datos.");
            return;
        };

        let sess = sess_open.clone();
        ejecutar_con_avance(
            &win,
            "Cargando Prórroga CORP-03",
            "Consultando datos de la revisión y del registro patronal…",
            move || -> Result<DatosAperturaDb, String> {
                let mut client = pool
                    .get()
                    .map_err(|e| format!("Error de conexión a la base de datos: {e}"))?;

                let (meta, _periodo) = fetch_reporte_header_y_periodo(&mut client, id_rev)?;

                let fila = client
                    .query_opt(
                        "SELECT r.id_registro_patronal, \
                         COALESCE(r.nombre, ''), \
                         COALESCE(rp.domicilio, ''), \
                         COALESCE(rp.codigo_postal, ''), \
                         COALESCE(rp.entidad, ''), \
                         COALESCE(rp.subdelegacion, ''), \
                         COALESCE(c.curp, ''), \
                         r.fecha_aprobacion_imss, \
                         r.fecha_entrega_imss, \
                         r.fecha_entrega_revision, \
                         COALESCE(r.pidio_prorroga, false), \
                         r.fecha_aprobacion_prorroga, \
                         COALESCE(rp.codigo_delegacion, ''), \
                         COALESCE(rp.codigo_subdelegacion, '') \
                         FROM revisiones r \
                         LEFT JOIN registros_patronales rp ON rp.id = r.id_registro_patronal \
                         LEFT JOIN clientes c ON c.id = rp.id_cliente \
                         WHERE r.id = $1",
                        &[&id_rev],
                    )
                    .map_err(|e| crate::db::schema::format_pg_error(&e))?;

                let (
                    id_registro_patronal,
                    nombre_revision,
                    rp_domicilio,
                    rp_cp,
                    rp_entidad,
                    rp_subdel,
                    curp,
                    fecha_aprobacion_imss,
                    fecha_entrega_imss,
                    fecha_entrega_revision,
                    pidio_prorroga,
                    fecha_aprobacion_prorroga,
                    cod_del,
                    cod_sub,
                ) = match fila {
                    Some(f) => (
                        f.get::<_, Option<Uuid>>(0),
                        f.get::<_, String>(1),
                        f.get::<_, String>(2),
                        f.get::<_, String>(3),
                        f.get::<_, String>(4),
                        f.get::<_, String>(5),
                        f.get::<_, String>(6),
                        f.get::<_, Option<NaiveDate>>(7),
                        f.get::<_, Option<NaiveDate>>(8),
                        f.get::<_, Option<NaiveDate>>(9),
                        f.get::<_, bool>(10),
                        f.get::<_, Option<NaiveDate>>(11),
                        f.get::<_, String>(12),
                        f.get::<_, String>(13),
                    ),
                    None => (
                        None,
                        String::new(),
                        String::new(),
                        String::new(),
                        String::new(),
                        String::new(),
                        String::new(),
                        None,
                        None,
                        None,
                        false,
                        None,
                        String::new(),
                        String::new(),
                    ),
                };
                let prefijo_folio = corp01::prefijo_folio(&cod_del, &cod_sub);

                let subdelegacion = if !rp_subdel.trim().is_empty() {
                    rp_subdel.trim().to_string()
                } else {
                    meta.subdelegacion.trim().to_string()
                };

                let inhabiles = fetch_imss_inhabiles(&mut client).unwrap_or_default();

                let c02_reg = id_registro_patronal
                    .and_then(|rp| corp02_datos::leer_registro(&mut client, rp).ok().flatten());
                let despacho_guardado =
                    corp02_datos::leer_despacho_contacto(&mut client).ok().flatten();
                let clave_actual = id_registro_patronal.map(|rp| format!("corp02_registro:{rp}"));
                let otros_registros: Vec<Corp02RegistroGuardado> =
                    corp02_datos::leer_todos_los_registros(&mut client)
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|(clave, _)| clave_actual.as_deref() != Some(clave.as_str()))
                        .map(|(_, reg)| reg)
                        .collect();

                Ok(DatosAperturaDb {
                    nombre_revision,
                    meta,
                    subdelegacion,
                    curp,
                    rp_domicilio,
                    rp_cp,
                    rp_entidad,
                    fecha_aprobacion_imss,
                    fecha_entrega_imss,
                    fecha_entrega_revision,
                    pidio_prorroga,
                    fecha_aprobacion_prorroga,
                    inhabiles,
                    prefijo_folio,
                    c02_reg,
                    despacho_guardado,
                    otros_registros,
                })
            },
            move |win, resultado| match resultado {
                Ok(datos_db) => {
                    let hoy = chrono::Local::now().date_naive();
                    let fiscal = match datos_db.c02_reg.as_ref() {
                        Some(g) if !g.fiscal.calle.trim().is_empty() => g.fiscal.clone(),
                        _ => crate::corp02_view_logic::propuesta_fiscal(
                            &datos_db.rp_domicilio,
                            &datos_db.rp_cp,
                            &datos_db.rp_entidad,
                        ),
                    };
                    let contacto = corp02_datos::resolver_contacto(
                        datos_db.c02_reg.as_ref(),
                        datos_db.despacho_guardado.as_ref(),
                        &datos_db.otros_registros,
                    );
                    let lugar = datos_db
                        .c02_reg
                        .as_ref()
                        .map(|g| g.lugar.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| {
                            lugar_por_defecto(&datos_db.subdelegacion, &datos_db.rp_entidad)
                        });
                    let subtitulo = construir_subtitulo(&datos_db.meta);
                    let domicilio_txt = fiscal.en_mayusculas().en_linea();

                    let Ok(mut st) = sess.lock() else { return };
                    st.nombre_revision = datos_db.nombre_revision;
                    st.meta = datos_db.meta;
                    st.subdelegacion = datos_db.subdelegacion;
                    st.curp = datos_db.curp;
                    st.fiscal = fiscal;
                    st.fecha_aprobacion_imss = datos_db.fecha_aprobacion_imss;
                    st.fecha_entrega_imss = datos_db.fecha_entrega_imss;
                    st.fecha_entrega_revision = datos_db.fecha_entrega_revision;
                    st.pidio_prorroga = datos_db.pidio_prorroga;
                    st.fecha_aprobacion_prorroga = datos_db.fecha_aprobacion_prorroga;
                    st.inhabiles = datos_db.inhabiles;
                    st.prefijo_folio = datos_db.prefijo_folio;

                    form_errors::limpiar(win);
                    let d = win.global::<AppData>();
                    d.set_corp03_subtitulo(subtitulo.into());
                    d.set_corp03_razon_social(st.meta.cliente_nombre.trim().into());
                    d.set_corp03_registro(st.meta.rp_registro.trim().into());
                    d.set_corp03_rfc(st.meta.rfc.trim().into());
                    d.set_corp03_folio(st.meta.revision_folio.trim().into());
                    d.set_corp03_domicilio(domicilio_txt.into());
                    d.set_corp03_representante(st.meta.representante_legal.trim().into());
                    d.set_corp03_telefono(contacto.telefono.into());
                    d.set_corp03_correo(contacto.correo.into());
                    d.set_corp03_motivo(MOTIVO_PROPUESTO.into());
                    d.set_corp03_lugar(lugar.into());
                    d.set_corp03_fecha(formatear_fecha_dmy(Some(hoy)).into());

                    let datos_init = leer_datos_de_ui(win, &st);
                    publicar_avisos(win, &st, &datos_init);
                    d.set_corp03_mostrar(true);
                }
                Err(e) => {
                    log::error!("CORP-03: error al abrir: {e}");
                    crate::show_toast_message(
                        win,
                        &format!("No se pudo abrir Prórroga CORP-03: {e}"),
                    );
                }
            },
        );
    });

    // Cerrar modal sin escribir nada en la base de datos.
    let ui_weak_close = main_window.as_weak();
    app_logic.on_corp03_cerrar(move || {
        let Some(win) = ui_weak_close.upgrade() else { return };
        form_errors::limpiar(&win);
        win.global::<AppData>().set_corp03_mostrar(false);
    });

    // Validar, recalcular avisos y guardar el PDF oficial sin modificar la base de datos.
    let ui_weak_save = main_window.as_weak();
    let sess_save = session;
    app_logic.on_corp03_guardar_pdf(move || {
        let Some(win) = ui_weak_save.upgrade() else { return };
        let (datos, out_file) = {
            let Ok(st) = sess_save.lock() else { return };
            let datos = leer_datos_de_ui(&win, &st);
            let d = win.global::<AppData>();
            form_errors::limpiar(&win);
            publicar_avisos(&win, &st, &datos);

            let errores = validar_campos(&datos, &d.get_corp03_fecha());
            if !errores.is_empty() {
                form_errors::mostrar_errores(&win, &errores);
                return;
            }
            let fecha = datos.fecha.unwrap_or_else(|| chrono::Local::now().date_naive());
            let nombre = nombre_archivo_corp03(&datos.folio, &st.nombre_revision, fecha);
            let out_file = temporales::subdir("reportes").join(nombre);
            (datos, out_file)
        };

        ejecutar_con_avance(
            &win,
            "Generando Prórroga CORP-03",
            "Llenando el formato oficial del IMSS…",
            move || -> Result<(PathBuf, Vec<String>), String> {
                let pdf = corp03_pdf::generar(&datos)?;
                if let Some(parent) = out_file.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("No se pudo crear la carpeta temporal: {e}"))?;
                }
                std::fs::write(&out_file, &pdf.bytes)
                    .map_err(|e| format!("No se pudo escribir el archivo temporal: {e}"))?;
                Ok((out_file, pdf.ajustados))
            },
            move |win, resultado| match resultado {
                Ok((out_file, ajustados)) => {
                    // Un motivo que no cabe se encimaría con la firma: se pide acortarlo en vez de guardarlo.
                    if ajustados.iter().any(|c| c == "motivo") {
                        let _ = std::fs::remove_file(&out_file);
                        let mut e = ErroresFormulario::new();
                        e.agregar(
                            "corp03_motivo",
                            "El motivo no cabe en los 7 renglones del formato. Acórtalo o ponlo en un escrito aparte.",
                        );
                        form_errors::mostrar_errores(win, &e);
                        return;
                    }
                    match temporales::guardar_como(
                        &out_file,
                        "Guardar Prórroga CORP-03",
                        FILTRO_PDF,
                    ) {
                        Ok(Some(destino)) => {
                            let _ = std::fs::remove_file(&out_file);
                            let aviso_aj = if ajustados.is_empty() {
                                String::new()
                            } else {
                                format!(" Revisa: {}.", ajustados.join(", "))
                            };
                            crate::show_toast_message(
                                win,
                                &format!(
                                    "PDF guardado: {}. Cuando la entregues, recuerda marcar «Pidió prórroga» en la revisión.{aviso_aj}",
                                    destino.display()
                                ),
                            );
                            if let Some(carpeta) = destino.parent() {
                                crate::open_folder_in_os(carpeta);
                            }
                        }
                        Ok(None) => {
                            let _ = std::fs::remove_file(&out_file);
                            crate::show_toast_message(win, "No se guardó el archivo PDF.");
                        }
                        Err(e) => {
                            let _ = std::fs::remove_file(&out_file);
                            form_errors::mostrar_error_general(win, "No se pudo guardar el PDF", &e);
                        }
                    }
                }
                Err(e) => {
                    if e.contains("motivo es demasiado largo") {
                        let mut errs = ErroresFormulario::new();
                        errs.agregar("corp03_motivo", e);
                        form_errors::mostrar_errores(win, &errs);
                    } else {
                        form_errors::mostrar_error_general(win, "No se pudo generar el PDF", &e);
                    }
                }
            },
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn datos_validos() -> DatosCorp03 {
        DatosCorp03 {
            subdelegacion: "TORREÓN".into(),
            razon_social: "CONSTRUCTORA DE PRUEBA SA DE CV".into(),
            folio: "0503/CCE/2026/0015".into(),
            registro: "A0000000101".into(),
            curp: String::new(),
            rfc: "CPR010101AB4".into(),
            fiscal: Domicilio {
                calle: "CALLE 1".into(),
                num_ext: "100".into(),
                num_int: String::new(),
                colonia: "CENTRO".into(),
                municipio: "TORREÓN".into(),
                localidad: "TORREÓN".into(),
                entidad: "COAHUILA".into(),
                cp: "27000".into(),
            },
            telefono: "8710000000".into(),
            correo: "contacto@ejemplo.com".into(),
            motivo: MOTIVO_PROPUESTO.into(),
            representante: "MARÍA JOSÉ PEÑA".into(),
            lugar: "TORREÓN, COAHUILA".into(),
            fecha: NaiveDate::from_ymd_opt(2026, 12, 28),
        }
    }

    #[test]
    fn validacion_exige_folio_real_domicilio_y_campos_editables() {
        let ok = datos_validos();
        assert!(validar_campos(&ok, "28/12/2026").is_empty());

        let mut vacio = ok.clone();
        vacio.folio = "".into();
        let e = validar_campos(&vacio, "28/12/2026");
        assert!(e.tiene("corp03_folio"));
        assert!(e.mensaje("corp03_folio").unwrap().contains("S/F"));

        let mut sf = ok.clone();
        sf.folio = "s/f".into();
        assert!(validar_campos(&sf, "28/12/2026").tiene("corp03_folio"));

        let mut sin_dom = ok.clone();
        sin_dom.fiscal.colonia = "".into();
        sin_dom.fiscal.cp = "".into();
        let e_dom = validar_campos(&sin_dom, "28/12/2026");
        assert!(e_dom.tiene("corp03_domicilio"));
        let msg_dom = e_dom.mensaje("corp03_domicilio").unwrap();
        assert!(msg_dom.contains("CORP-01"));
        assert!(msg_dom.contains("colonia"));
        assert!(msg_dom.contains("C.P."));

        let mut mal_correo = ok.clone();
        mal_correo.correo = "no-es-correo".into();
        assert!(validar_campos(&mal_correo, "28/12/2026").tiene("corp03_correo"));

        let mut sin_motivo = ok.clone();
        sin_motivo.motivo = "  ".into();
        assert!(validar_campos(&sin_motivo, "28/12/2026").tiene("corp03_motivo"));

        let mut mala_fecha = ok;
        mala_fecha.fecha = None;
        assert!(validar_campos(&mala_fecha, "99/99/2026").tiene("corp03_fecha"));
    }

    #[test]
    fn avisos_de_plazo_en_los_limites_y_condiciones() {
        let aprob = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
        let mut inhabiles = HashSet::new();
        inhabiles.insert(NaiveDate::from_ymd_opt(2026, 2, 2).unwrap());
        let vence = add_business_days(aprob, 40, Some(&inhabiles));
        let dia_despues = vence.succ_opt().unwrap();

        // Exactamente el día de vencimiento: NO avisa vencido.
        let en_limite = calcular_avisos(
            "0503/CCE/2026/0015",
            Some(vence),
            Some(aprob),
            None,
            None,
            false,
            None,
            &inhabiles,
        );
        assert!(en_limite.is_empty(), "en el límite no debe avisar: {en_limite:?}");

        // Un día después del vencimiento: SÍ avisa vencido con la fecha DD/MM/AAAA.
        let vencido = calcular_avisos(
            "0503/CCE/2026/0015",
            Some(dia_despues),
            Some(aprob),
            None,
            None,
            false,
            None,
            &inhabiles,
        );
        let esperado = format!(
            "El plazo de 40 días hábiles venció el {}; la prórroga se pide antes de que venza",
            formatear_fecha_dmy(Some(vence))
        );
        assert!(vencido.contains(&esperado), "faltó aviso de plazo vencido: {vencido:?}");

        // Sin fecha de aceptación + prórroga previa + ya entregada + año anterior del folio.
        let todos = calcular_avisos(
            "0503/CCE/2025/0015",
            Some(dia_despues),
            None,
            Some(aprob),
            Some(aprob),
            true,
            None,
            &inhabiles,
        );
        assert!(todos.iter().any(|a| a.contains("no tiene fecha de aceptación")));
        assert!(todos.iter().any(|a| a.contains("Solo se permite una prórroga")));
        assert!(todos.iter().any(|a| a.contains("fecha de entrega")));
        assert!(todos.iter().any(|a| a.contains("2025") && a.contains("2026")));
    }

    #[test]
    fn aviso_de_prorroga_tambien_si_solo_tiene_fecha_aprobacion_prorroga() {
        let aprob = NaiveDate::from_ymd_opt(2026, 3, 2).unwrap();
        let avisos = calcular_avisos(
            "0503/CCE/2026/0015",
            Some(aprob),
            Some(aprob),
            None,
            None,
            false,
            Some(aprob),
            &HashSet::new(),
        );
        assert!(avisos.iter().any(|a| a == "Solo se permite una prórroga por corrección"));
    }

    #[test]
    fn avisos_completos_incluyen_rfc_prefijo_y_formato_de_folio() {
        let aprob = NaiveDate::from_ymd_opt(2026, 3, 2).unwrap();
        let avisos = calcular_avisos_completo(
            "CPR010101AB1",
            "0503",
            "0999/CCE/20260999S",
            Some(aprob),
            Some(aprob),
            None,
            None,
            false,
            None,
            &HashSet::new(),
        );
        assert!(avisos.iter().any(|a| a.contains("CPR010101AB1") && a.contains("SAT")));
        assert!(avisos.iter().any(|a| a.contains("«0503»")));
        assert!(avisos.iter().any(|a| a.contains("parece faltarle una diagonal después del año")));

        let sin_avisos = calcular_avisos_completo(
            "CPR010101AB4",
            "0503",
            "0503/CCE/2026/0015",
            Some(aprob),
            Some(aprob),
            None,
            None,
            false,
            None,
            &HashSet::new(),
        );
        assert!(sin_avisos.is_empty(), "datos válidos no deben avisar: {sin_avisos:?}");
    }
}
