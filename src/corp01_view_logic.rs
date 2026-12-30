//! Lógica de interfaz del modal «Solicitud CORP-01» (vista de Revisiones).
//!
//! Es el primer trámite ante el IMSS: debe abrir y generar la hoja 1 aunque la revisión
//! todavía no tenga nóminas, cédulas, obras ni folio asignado.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use chrono::{Datelike, NaiveDate};
use rust_decimal::{Decimal, RoundingStrategy};
use slint::{ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel};
use uuid::Uuid;

use crate::corp01::{self, DatosCorp01};
use crate::corp01_escrito::{self, DatosEscritoCorp01, ObraEscritoCorp01};
use crate::corp01_pdf;
use crate::corp02::{self, Domicilio};
use crate::corp02_view_logic::{
    construir_subtitulo, correo_valido, exigir_cp, formatear_fecha_dmy, limpiar_folio_archivo,
    lugar_por_defecto, parsear_fecha_dmy, solo_si_difiere,
};
use crate::db::corp02_datos::{
    self, Corp01RegistroGuardado, Corp01RevisionGuardada, Corp02RegistroGuardado,
    Corp02RevisionGuardada, DespachoContacto,
};
use crate::db::entregables::{fetch_reporte_header_y_periodo, formatear_periodo};
use crate::db::prorrateo::decimal_desde_f64;
use crate::db::reporte_liquidaciones::{fetch_reporte_liquidaciones, ReporteFinalHeaderMeta};
use crate::db::DbPool;
use crate::form_errors::{self, ErroresFormulario};
use crate::operacion_ui::ejecutar_con_avance;
use crate::temporales;
use crate::{AppData, AppLogic, MainWindow};

const FILTRO_PDF: (&str, &[&str]) = ("Documento PDF (*.pdf)", &["pdf"]);
const FILTRO_WORD: (&str, &[&str]) = ("Documento de Word (*.docx)", &["docx"]);
const ESCALA_VISTA_PREVIA: f32 = 2.0;

#[derive(Clone, Debug, Default)]
struct ObraUbicacion {
    etiqueta: String,
    registro: String,
    ubicacion: String,
    fecha_inicio: Option<NaiveDate>,
    fecha_fin: Option<NaiveDate>,
    monto: Option<Decimal>,
}

#[derive(Clone, Debug, Default)]
struct CatalogoCorp01 {
    subdelegacion: String,
    actividad: String,
    clase: String,
    fraccion: String,
    prima: String,
    entidad_registro: String,
    prefijo_folio: String,
}

#[derive(Default)]
struct Corp01SessionState {
    id_revision: Option<Uuid>,
    id_registro_patronal: Option<Uuid>,
    id_cliente: Option<Uuid>,
    nombre_revision: String,
    meta: ReporteFinalHeaderMeta,
    periodo: Option<(NaiveDate, NaiveDate)>,
    curp: String,
    catalogo: CatalogoCorp01,
    fiscal_propuesto: Domicilio,
    centro_propuesto: Domicilio,
    lugar_propuesto: String,
    obras: Vec<ObraUbicacion>,
    trabajadores_auto: u32,
    /// «Espontánea» como estaba al abrir la ventana (o en el último guardado desde ella).
    espontanea_al_abrir: std::cell::Cell<Option<bool>>,
    fecha_solicitud: Option<NaiveDate>,
    despacho_contacto: DespachoContacto,
}

struct DatosAperturaDb {
    id_revision: Uuid,
    id_registro_patronal: Option<Uuid>,
    id_cliente: Option<Uuid>,
    tiene_membrete: bool,
    nombre_revision: String,
    meta: ReporteFinalHeaderMeta,
    periodo: Option<(NaiveDate, NaiveDate)>,
    curp: String,
    rp_domicilio: String,
    rp_cp: String,
    catalogo: CatalogoCorp01,
    obras: Vec<ObraUbicacion>,
    trabajadores_auto: u32,
    fecha_solicitud: Option<NaiveDate>,
    c02_reg: Option<Corp02RegistroGuardado>,
    c02_rev: Option<Corp02RevisionGuardada>,
    c01_reg: Option<Corp01RegistroGuardado>,
    c01_rev: Option<Corp01RevisionGuardada>,
    espontanea: bool,
    despacho_guardado: Option<DespachoContacto>,
    otros_registros: Vec<Corp02RegistroGuardado>,
}

fn nombre_archivo_corp01(
    folio: &str,
    folio_revision: &str,
    nombre_revision: &str,
    fecha: NaiveDate,
) -> String {
    let base = if !folio.trim().is_empty() {
        limpiar_folio_archivo(folio)
    } else if !folio_revision.trim().is_empty() {
        limpiar_folio_archivo(folio_revision)
    } else if !nombre_revision.trim().is_empty() {
        limpiar_folio_archivo(nombre_revision)
    } else {
        "Revision".to_string()
    };
    format!("CORP-01_{base}_{}.pdf", fecha.format("%Y-%m-%d"))
}

fn armar_datos_iniciales(
    meta: &ReporteFinalHeaderMeta,
    periodo: Option<(NaiveDate, NaiveDate)>,
    curp: &str,
    rp_domicilio: &str,
    rp_cp: &str,
    catalogo: &CatalogoCorp01,
    primera_obra_ubicacion: &str,
    trabajadores_auto: u32,
    hoy: NaiveDate,
    espontanea: bool,
    c02_reg: Option<&Corp02RegistroGuardado>,
    c02_rev: Option<&Corp02RevisionGuardada>,
    c01_reg: Option<&Corp01RegistroGuardado>,
    c01_rev: Option<&Corp01RevisionGuardada>,
) -> DatosCorp01 {
    let fiscal = match c02_reg {
        Some(g) if !g.fiscal.calle.trim().is_empty() => g.fiscal.clone(),
        _ => crate::corp02_view_logic::propuesta_fiscal(rp_domicilio, rp_cp, &catalogo.entidad_registro),
    };

    let centro = match c02_rev {
        Some(g) if !g.centro.calle.trim().is_empty() => g.centro.clone(),
        _ => crate::corp02_view_logic::propuesta_centro(primera_obra_ubicacion),
    };

    let folio = c01_rev
        .map(|g| g.folio.trim().to_string())
        .unwrap_or_default();

    let subdelegacion_fiscal = c01_reg
        .map(|g| g.subdelegacion_fiscal.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| catalogo.subdelegacion.trim().to_string());

    let actividad = c01_reg
        .map(|g| g.actividad.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| catalogo.actividad.clone());

    let clase = c01_reg
        .map(|g| g.clase.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| catalogo.clase.clone());

    let fraccion = c01_reg
        .map(|g| g.fraccion.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| catalogo.fraccion.clone());

    let prima = c01_reg
        .map(|g| g.prima.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| catalogo.prima.clone());

    let trabajadores = match c01_rev {
        Some(g) if g.trabajadores > 0 => g.trabajadores,
        _ => trabajadores_auto,
    };

    let lugar = c02_reg
        .map(|g| g.lugar.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| lugar_por_defecto(&catalogo.subdelegacion, &catalogo.entidad_registro));

    let fecha_oficio = if espontanea {
        None
    } else {
        c01_rev.and_then(|g| g.fecha_oficio)
    };

    DatosCorp01 {
        subdelegacion: meta.subdelegacion.trim().to_string(),
        razon_social: meta.cliente_nombre.trim().to_string(),
        folio,
        registro: meta.rp_registro.trim().to_string(),
        curp: curp.trim().to_string(),
        rfc: meta.rfc.trim().to_string(),
        fiscal,
        telefono: c02_reg
            .map(|g| g.telefono.trim().to_string())
            .unwrap_or_default(),
        correo: c02_reg
            .map(|g| g.correo.trim().to_string())
            .unwrap_or_default(),
        subdelegacion_fiscal,
        espontanea,
        fecha_oficio,
        periodo_inicio: periodo.map(|(i, _)| i),
        periodo_fin: periodo.map(|(_, f)| f),
        trabajadores,
        centro,
        actividad,
        clase,
        fraccion,
        prima,
        representante: meta.representante_legal.trim().to_string(),
        lugar,
        fecha: c01_rev.and_then(|g| g.fecha).or(Some(hoy)),
    }
}

fn leer_datos_de_ui(win: &MainWindow, st: &Corp01SessionState) -> DatosCorp01 {
    let d = win.global::<AppData>();
    let trabajadores = d
        .get_corp01_trabajadores()
        .trim()
        .parse::<u32>()
        .unwrap_or(0);
    let espontanea = d.get_corp01_espontanea();
    DatosCorp01 {
        subdelegacion: st.meta.subdelegacion.trim().to_string(),
        razon_social: st.meta.cliente_nombre.trim().to_string(),
        folio: d.get_corp01_folio().trim().to_string(),
        registro: st.meta.rp_registro.trim().to_string(),
        curp: st.curp.trim().to_string(),
        rfc: st.meta.rfc.trim().to_string(),
        fiscal: Domicilio {
            calle: d.get_corp01_fiscal_calle().to_string(),
            num_ext: d.get_corp01_fiscal_num_ext().to_string(),
            num_int: d.get_corp01_fiscal_num_int().to_string(),
            colonia: d.get_corp01_fiscal_colonia().to_string(),
            municipio: d.get_corp01_fiscal_municipio().to_string(),
            localidad: d.get_corp01_fiscal_localidad().to_string(),
            entidad: d.get_corp01_fiscal_entidad().to_string(),
            cp: d.get_corp01_fiscal_cp().to_string(),
        },
        telefono: d.get_corp01_telefono().to_string(),
        correo: d.get_corp01_correo().to_string(),
        subdelegacion_fiscal: d.get_corp01_subdelegacion_fiscal().to_string(),
        espontanea,
        fecha_oficio: if espontanea {
            None
        } else {
            parsear_fecha_dmy(&d.get_corp01_fecha_oficio())
        },
        periodo_inicio: st.periodo.map(|(i, _)| i),
        periodo_fin: st.periodo.map(|(_, f)| f),
        trabajadores,
        centro: Domicilio {
            calle: d.get_corp01_centro_calle().to_string(),
            num_ext: d.get_corp01_centro_num_ext().to_string(),
            num_int: d.get_corp01_centro_num_int().to_string(),
            colonia: d.get_corp01_centro_colonia().to_string(),
            municipio: d.get_corp01_centro_municipio().to_string(),
            localidad: d.get_corp01_centro_localidad().to_string(),
            entidad: d.get_corp01_centro_entidad().to_string(),
            cp: d.get_corp01_centro_cp().to_string(),
        },
        actividad: d.get_corp01_actividad().to_string(),
        clase: d.get_corp01_clase().to_string(),
        fraccion: d.get_corp01_fraccion().to_string(),
        prima: d.get_corp01_prima().to_string(),
        representante: st.meta.representante_legal.trim().to_string(),
        lugar: d.get_corp01_lugar().to_string(),
        fecha: parsear_fecha_dmy(&d.get_corp01_fecha()),
    }
}

fn validar_campos(
    datos: &DatosCorp01,
    trabajadores_txt: &str,
    fecha_txt: &str,
    fecha_oficio_txt: &str,
) -> ErroresFormulario {
    let mut e = ErroresFormulario::new();
    e.requerido("corp01_fiscal_calle", &datos.fiscal.calle, "La calle del domicilio fiscal");
    e.requerido("corp01_fiscal_colonia", &datos.fiscal.colonia, "La colonia del domicilio fiscal");
    e.requerido("corp01_fiscal_municipio", &datos.fiscal.municipio, "El municipio del domicilio fiscal");
    e.requerido("corp01_fiscal_entidad", &datos.fiscal.entidad, "La entidad del domicilio fiscal");
    exigir_cp(&mut e, "corp01_fiscal_cp", &datos.fiscal.cp, "El código postal del domicilio fiscal");

    e.requerido("corp01_telefono", &datos.telefono, "El teléfono");
    if e.requerido("corp01_correo", &datos.correo, "El correo electrónico")
        && !correo_valido(&datos.correo)
    {
        e.agregar(
            "corp01_correo",
            "Escribe un correo válido, por ejemplo nombre@empresa.com.",
        );
    }
    e.requerido(
        "corp01_subdelegacion_fiscal",
        &datos.subdelegacion_fiscal,
        "La subdelegación del domicilio fiscal",
    );

    if fecha_txt.trim().is_empty() {
        e.agregar("corp01_fecha", "La fecha es obligatoria.");
    } else if datos.fecha.is_none() {
        e.agregar("corp01_fecha", "Formato de fecha inválido (usa DD/MM/AAAA).");
    }

    if !datos.espontanea {
        if fecha_oficio_txt.trim().is_empty() {
            e.agregar(
                "corp01_fecha_oficio",
                "La fecha de recepción del oficio es obligatoria cuando es por invitación.",
            );
        } else if let Some(f_of) = datos.fecha_oficio {
            if let Some(f_sol) = datos.fecha {
                if f_of > f_sol {
                    e.agregar(
                        "corp01_fecha_oficio",
                        "La fecha de recepción del oficio no puede ser posterior a la fecha de la solicitud.",
                    );
                }
            }
        } else {
            e.agregar(
                "corp01_fecha_oficio",
                "Formato de fecha inválido (usa DD/MM/AAAA).",
            );
        }
    }

    match trabajadores_txt.trim().parse::<u32>() {
        Ok(n) if n > 0 => {}
        _ => e.agregar(
            "corp01_trabajadores",
            "Indica un número entero mayor a cero de trabajadores.",
        ),
    }

    e.requerido("corp01_centro_calle", &datos.centro.calle, "La calle del centro de trabajo");
    e.requerido("corp01_centro_colonia", &datos.centro.colonia, "La colonia del centro de trabajo");
    e.requerido("corp01_centro_municipio", &datos.centro.municipio, "El municipio del centro de trabajo");
    e.requerido("corp01_centro_entidad", &datos.centro.entidad, "La entidad del centro de trabajo");
    exigir_cp(&mut e, "corp01_centro_cp", &datos.centro.cp, "El código postal del centro de trabajo");

    e.requerido("corp01_actividad", &datos.actividad, "La actividad");
    e.requerido("corp01_clase", &datos.clase, "La clase");
    e.requerido("corp01_fraccion", &datos.fraccion, "La fracción");
    e.requerido("corp01_prima", &datos.prima, "La prima");
    e.requerido("corp01_lugar", &datos.lugar, "El lugar");

    e
}

fn armar_datos_escrito(st: &Corp01SessionState, datos: &DatosCorp01) -> DatosEscritoCorp01 {
    let obras = st
        .obras
        .iter()
        .map(|o| ObraEscritoCorp01 {
            registro: o.registro.clone(),
            fecha_inicio: o.fecha_inicio,
            fecha_fin: o.fecha_fin,
            monto: o.monto,
            domicilio: o.ubicacion.clone(),
        })
        .collect();
    DatosEscritoCorp01 {
        delegacion: st.meta.delegacion.trim().to_string(),
        subdelegacion: datos.subdelegacion.trim().to_string(),
        razon_social: datos.razon_social.trim().to_string(),
        registro: datos.registro.trim().to_string(),
        folio: datos.folio.trim().to_string(),
        representante: datos.representante.trim().to_string(),
        fiscal: datos.fiscal.clone(),
        centro: datos.centro.clone(),
        lugar: datos.lugar.trim().to_string(),
        fecha: datos.fecha,
        obras,
    }
}

fn avisos_periodo_y_fiscalizacion(
    periodo: Option<(NaiveDate, NaiveDate)>,
    espontanea: bool,
    fecha_formato: Option<NaiveDate>,
    fecha_solicitud_db: Option<NaiveDate>,
    fecha_oficio: Option<NaiveDate>,
    obras: &[ObraUbicacion],
    sin_fiscalizacion: bool,
) -> Vec<String> {
    let fecha_solicitud = fecha_formato.or(fecha_solicitud_db);
    let obras_resumen: Vec<(String, Option<NaiveDate>, Option<NaiveDate>)> = obras
        .iter()
        .map(|o| {
            let nombre = if !o.registro.trim().is_empty() {
                o.registro.trim().to_string()
            } else {
                o.etiqueta.trim().to_string()
            };
            (nombre, o.fecha_inicio, o.fecha_fin)
        })
        .collect();
    let mut out = corp01::avisos_periodo(
        periodo,
        espontanea,
        fecha_solicitud,
        fecha_oficio,
        &obras_resumen,
    );
    if !sin_fiscalizacion {
        out.push(
            "Confirma con el patrón que no hay fiscalización previa por este periodo: es requisito de la solicitud."
                .to_string(),
        );
    }
    out
}

fn publicar_avisos(win: &MainWindow, st: &Corp01SessionState, datos: &DatosCorp01) {
    let anio_sol = st.fecha_solicitud.map(|f| f.year());
    let trab_rev = (st.trabajadores_auto > 0).then_some(st.trabajadores_auto);
    let mut lista = datos.avisos_con_contexto(
        &st.catalogo.entidad_registro,
        &st.catalogo.prefijo_folio,
        anio_sol,
        trab_rev,
    );
    if let Some(aviso_prima) = corp01::aviso_prima_difiere(&datos.prima, &st.catalogo.prima) {
        lista.push(aviso_prima);
    }
    lista.extend(armar_datos_escrito(st, datos).avisos());
    let sin_fiscalizacion = win.global::<AppData>().get_corp01_sin_fiscalizacion();
    lista.extend(avisos_periodo_y_fiscalizacion(
        st.periodo,
        datos.espontanea,
        datos.fecha,
        st.fecha_solicitud,
        datos.fecha_oficio,
        &st.obras,
        sin_fiscalizacion,
    ));
    let avisos: Vec<SharedString> = lista.into_iter().map(Into::into).collect();
    win.global::<AppData>()
        .set_corp01_avisos(ModelRc::new(VecModel::from(avisos)));
}

fn publicar_datos_ui(
    win: &MainWindow,
    datos: &DatosCorp01,
    meta: &ReporteFinalHeaderMeta,
    periodo: Option<(NaiveDate, NaiveDate)>,
) {
    let d = win.global::<AppData>();
    d.set_corp01_razon_social(datos.razon_social.as_str().into());
    d.set_corp01_folio(datos.folio.as_str().into());
    d.set_corp01_registro(datos.registro.as_str().into());
    d.set_corp01_rfc(datos.rfc.as_str().into());
    d.set_corp01_curp(datos.curp.as_str().into());
    d.set_corp01_subdelegacion(datos.subdelegacion.as_str().into());
    let periodo_txt = if !meta.periodo_obra.trim().is_empty() {
        meta.periodo_obra.trim().to_string()
    } else if let Some((i, f)) = periodo {
        formatear_periodo(Some(i), Some(f))
    } else {
        String::new()
    };
    d.set_corp01_periodo(periodo_txt.into());
    d.set_corp01_representante(datos.representante.as_str().into());

    d.set_corp01_fiscal_calle(datos.fiscal.calle.as_str().into());
    d.set_corp01_fiscal_num_ext(datos.fiscal.num_ext.as_str().into());
    d.set_corp01_fiscal_num_int(datos.fiscal.num_int.as_str().into());
    d.set_corp01_fiscal_colonia(datos.fiscal.colonia.as_str().into());
    d.set_corp01_fiscal_municipio(datos.fiscal.municipio.as_str().into());
    d.set_corp01_fiscal_localidad(datos.fiscal.localidad.as_str().into());
    d.set_corp01_fiscal_entidad(datos.fiscal.entidad.as_str().into());
    d.set_corp01_fiscal_cp(datos.fiscal.cp.as_str().into());

    d.set_corp01_telefono(datos.telefono.as_str().into());
    d.set_corp01_correo(datos.correo.as_str().into());
    d.set_corp01_subdelegacion_fiscal(datos.subdelegacion_fiscal.as_str().into());
    d.set_corp01_espontanea(datos.espontanea);
    d.set_corp01_fecha_oficio(formatear_fecha_dmy(datos.fecha_oficio).into());

    let trab_txt = if datos.trabajadores > 0 {
        datos.trabajadores.to_string()
    } else {
        String::new()
    };
    d.set_corp01_trabajadores(trab_txt.into());

    d.set_corp01_centro_calle(datos.centro.calle.as_str().into());
    d.set_corp01_centro_num_ext(datos.centro.num_ext.as_str().into());
    d.set_corp01_centro_num_int(datos.centro.num_int.as_str().into());
    d.set_corp01_centro_colonia(datos.centro.colonia.as_str().into());
    d.set_corp01_centro_municipio(datos.centro.municipio.as_str().into());
    d.set_corp01_centro_localidad(datos.centro.localidad.as_str().into());
    d.set_corp01_centro_entidad(datos.centro.entidad.as_str().into());
    d.set_corp01_centro_cp(datos.centro.cp.as_str().into());

    d.set_corp01_actividad(datos.actividad.as_str().into());
    d.set_corp01_clase(datos.clase.as_str().into());
    d.set_corp01_fraccion(datos.fraccion.as_str().into());
    d.set_corp01_prima(datos.prima.as_str().into());

    d.set_corp01_lugar(datos.lugar.as_str().into());
    d.set_corp01_fecha(formatear_fecha_dmy(datos.fecha).into());
}

fn recordar_en(
    client: &mut crate::db::local::Client,
    st: &Corp01SessionState,
    datos: &DatosCorp01,
    sin_fiscalizacion: bool,
    hoy: NaiveDate,
) -> crate::corp02_view_logic::CambioEspontanea {
    let mut despacho_efectivo = match corp02_datos::leer_despacho_contacto(client) {
        Ok(Some(c)) => c.recortado(),
        Ok(None) => DespachoContacto::default(),
        Err(e) => {
            log::warn!("CORP-01: no se pudo leer el contacto del despacho: {e}");
            st.despacho_contacto.recortado()
        }
    };
    let capturado = DespachoContacto {
        telefono: datos.telefono.trim().to_string(),
        correo: datos.correo.trim().to_string(),
    };
    if !capturado.esta_vacio() && despacho_efectivo.esta_vacio() {
        match corp02_datos::guardar_despacho_contacto(client, &capturado) {
            Ok(()) => despacho_efectivo = capturado,
            Err(e) => {
                log::warn!("CORP-01: no se pudo recordar el contacto del despacho: {e}");
            }
        }
    }

    if let Some(rp) = st.id_registro_patronal {
        let fiscal = crate::corp02_view_logic::domicilio_si_difiere(&datos.fiscal, &st.fiscal_propuesto);
        let lugar = solo_si_difiere(&datos.lugar, &st.lugar_propuesto);
        let (telefono, correo) = crate::corp02_view_logic::contacto_si_difiere(
            &datos.telefono,
            &datos.correo,
            &despacho_efectivo,
        );
        if let Err(e) = corp02_datos::guardar_registro_compartido_corp01(
            client,
            rp,
            &fiscal,
            &telefono,
            &correo,
            &lugar,
        ) {
            log::warn!("CORP-01: no se pudo recordar datos compartidos del registro: {e}");
        }
        let reg_c01 = Corp01RegistroGuardado {
            subdelegacion_fiscal: solo_si_difiere(&datos.subdelegacion_fiscal, &st.catalogo.subdelegacion),
            actividad: solo_si_difiere(&datos.actividad, &st.catalogo.actividad),
            clase: solo_si_difiere(&datos.clase, &st.catalogo.clase),
            fraccion: solo_si_difiere(&datos.fraccion, &st.catalogo.fraccion),
            prima: solo_si_difiere(&datos.prima, &st.catalogo.prima),
        };
        if let Err(e) = corp02_datos::guardar_corp01_registro(client, rp, &reg_c01) {
            log::warn!("CORP-01: no se pudo recordar datos CORP-01 del registro: {e}");
        }
    }

    let mut cambio_espontanea = crate::corp02_view_logic::CambioEspontanea::Ninguno;
    if let Some(rev) = st.id_revision {
        let (espontanea, movida) = crate::corp02_view_logic::espontanea_por_guardar(client, rev, &st.espontanea_al_abrir, datos.espontanea);
        let centro = crate::corp02_view_logic::domicilio_si_difiere(&datos.centro, &st.centro_propuesto);
        match corp02_datos::guardar_revision_compartida_corp01(
            client,
            rev,
            &centro,
            espontanea,
        ) {
            Ok(escrito) => {
                cambio_espontanea = crate::corp02_view_logic::cerrar_cambio_espontanea(
                    client,
                    &st.espontanea_al_abrir,
                    st.id_registro_patronal,
                    rev,
                    escrito,
                    movida,
                    datos.espontanea,
                );
            }
            Err(e) => {
                log::warn!("CORP-01: no se pudo recordar datos compartidos de la revisión: {e}");
            }
        }
        let rev_c01 = Corp01RevisionGuardada {
            folio: datos.folio.trim().to_string(),
            trabajadores: if datos.trabajadores == st.trabajadores_auto {
                0
            } else {
                datos.trabajadores
            },
            fecha: datos.fecha.filter(|f| *f != hoy),
            fecha_oficio: if datos.espontanea {
                None
            } else {
                datos.fecha_oficio
            },
            sin_fiscalizacion,
        };
        if let Err(e) = corp02_datos::guardar_corp01_revision(client, rev, &rev_c01) {
            log::warn!("CORP-01: no se pudo recordar datos CORP-01 de la revisión: {e}");
        }
    }
    cambio_espontanea
}

fn recordar(
    pool: &Option<Arc<DbPool>>,
    st: &Corp01SessionState,
    datos: &DatosCorp01,
    sin_fiscalizacion: bool,
) -> crate::corp02_view_logic::CambioEspontanea {
    let Some(pool) = pool else { return crate::corp02_view_logic::CambioEspontanea::Ninguno };
    let Ok(mut client) = pool.get() else {
        log::warn!("CORP-01: sin conexión para recordar datos locales.");
        return crate::corp02_view_logic::CambioEspontanea::Ninguno;
    };
    recordar_en(
        &mut client,
        st,
        datos,
        sin_fiscalizacion,
        chrono::Local::now().date_naive(),
    )
}

fn catalogo_completo(win: &MainWindow, datos: &DatosCorp01) -> bool {
    let faltan = datos.faltantes_catalogo();
    if faltan.is_empty() {
        return true;
    }
    form_errors::mostrar_error_general(
        win,
        "Faltan datos del cliente o de la revisión",
        &format!(
            "Captura en Clientes, Registros patronales o Revisiones: {}.",
            faltan.join(", ")
        ),
    );
    false
}

/// Conecta los callbacks del modal «Solicitud CORP-01».
pub fn wire_corp01_callbacks(main_window: &MainWindow, db_pool: Option<Arc<DbPool>>) {
    let session = Arc::new(Mutex::new(Corp01SessionState::default()));
    let app_logic = main_window.global::<AppLogic>();

    // Abrir modal desde la tarjeta de una revisión.
    let ui_weak_open = main_window.as_weak();
    let pool_open = db_pool.clone();
    let sess_open = session.clone();
    app_logic.on_corp01_abrir(move |rev_id_str| {
        let Some(win) = ui_weak_open.upgrade() else { return };
        let Ok(id_rev) = Uuid::parse_str(rev_id_str.trim()) else {
            crate::show_toast_message(&win, "Selecciona una revisión válida para abrir la solicitud CORP-01.");
            return;
        };
        let Some(pool) = pool_open.clone() else {
            crate::show_toast_message(&win, "Sin conexión con la base de datos.");
            return;
        };

        let sess = sess_open.clone();
        ejecutar_con_avance(
            &win,
            "Cargando Solicitud CORP-01",
            "Consultando datos de la revisión y del registro patronal…",
            move || -> Result<DatosAperturaDb, String> {
                let mut client = pool
                    .get()
                    .map_err(|e| format!("Error de conexión a la base de datos: {e}"))?;

                let (meta, periodo) = fetch_reporte_header_y_periodo(&mut client, id_rev)?;

                let fila_cat = client
                    .query_opt(
                        "SELECT r.id_registro_patronal, \
                         COALESCE(r.nombre, ''), \
                         COALESCE(rp.domicilio, ''), \
                         COALESCE(rp.codigo_postal, ''), \
                         COALESCE(rp.entidad, ''), \
                         COALESCE(rp.subdelegacion, ''), \
                         COALESCE(rp.codigo_delegacion, ''), \
                         COALESCE(rp.codigo_subdelegacion, ''), \
                         COALESCE(rp.actividad, ''), \
                         COALESCE(rp.prima_riesgo, 0.0), \
                         COALESCE(TRIM(cl.nombre), ''), \
                         COALESCE(TRIM(f.codigo), ''), \
                         COALESCE(TRIM(f.actividad), ''), \
                         COALESCE(c.curp, ''), \
                         r.fecha_aprobacion_imss, \
                         r.fecha_entrega_imss, \
                         rp.id_cliente \
                         FROM revisiones r \
                         LEFT JOIN registros_patronales rp ON rp.id = r.id_registro_patronal \
                         LEFT JOIN clientes c ON c.id = rp.id_cliente \
                         LEFT JOIN clasificaciones_registros_patronales crp ON rp.id_clasificacion_regimen_persona = crp.id \
                         LEFT JOIN clases cl ON crp.id_clase = cl.id \
                         LEFT JOIN fracciones f ON crp.id_fraccion = f.id \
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
                    cod_del,
                    cod_sub,
                    rp_actividad,
                    prima_num,
                    clase_nombre,
                    fraccion_codigo,
                    fraccion_actividad,
                    curp,
                    fecha_aprobacion_imss,
                    fecha_entrega_imss,
                    id_cliente,
                ) = match fila_cat {
                    Some(f) => (
                        f.get::<_, Option<Uuid>>(0),
                        f.get::<_, String>(1),
                        f.get::<_, String>(2),
                        f.get::<_, String>(3),
                        f.get::<_, String>(4),
                        f.get::<_, String>(5),
                        f.get::<_, String>(6),
                        f.get::<_, String>(7),
                        f.get::<_, String>(8),
                        f.get::<_, f64>(9),
                        f.get::<_, String>(10),
                        f.get::<_, String>(11),
                        f.get::<_, String>(12),
                        f.get::<_, String>(13),
                        f.get::<_, Option<NaiveDate>>(14),
                        f.get::<_, Option<NaiveDate>>(15),
                        f.get::<_, Option<Uuid>>(16),
                    ),
                    None => (
                        None,
                        String::new(),
                        String::new(),
                        String::new(),
                        String::new(),
                        String::new(),
                        String::new(),
                        String::new(),
                        String::new(),
                        0.0,
                        String::new(),
                        String::new(),
                        String::new(),
                        String::new(),
                        None,
                        None,
                        None,
                    ),
                };
                let fecha_solicitud = fecha_aprobacion_imss.or(fecha_entrega_imss);

                let tiene_membrete = match id_cliente {
                    Some(id) => match crate::membrete::existe(id) {
                        Ok(v) => v,
                        Err(e) => {
                            log::warn!("CORP-01: no se pudo verificar membrete del cliente {id}: {e}");
                            false
                        }
                    },
                    None => false,
                };

                let actividad = if !rp_actividad.trim().is_empty() {
                    rp_actividad.trim().to_string()
                } else {
                    fraccion_actividad.trim().to_string()
                };
                let catalogo = CatalogoCorp01 {
                    subdelegacion: if !rp_subdel.trim().is_empty() {
                        rp_subdel.trim().to_string()
                    } else {
                        meta.subdelegacion.trim().to_string()
                    },
                    actividad,
                    clase: clase_nombre.trim().to_string(),
                    fraccion: fraccion_codigo.trim().to_string(),
                    prima: corp01::prima_desde_catalogo(prima_num),
                    entidad_registro: rp_entidad.trim().to_string(),
                    prefijo_folio: corp01::prefijo_folio(&cod_del, &cod_sub),
                };

                let filas_obras = client
                    .query(
                        "SELECT COALESCE(numero, ''), COALESCE(tipo_obra, ''), COALESCE(ubicacion, ''), \
                         fecha_inicio, fecha_fin, monto \
                         FROM registros_obras \
                         WHERE id_revision = $1 AND creado_usuario = 1 AND activa = 1 \
                         ORDER BY numero",
                        &[&id_rev],
                    )
                    .map_err(|e| crate::db::schema::format_pg_error(&e))?;

                let obras: Vec<ObraUbicacion> = filas_obras
                    .into_iter()
                    .map(|f| {
                        let numero: String = f.get(0);
                        let tipo: String = f.get(1);
                        let ubicacion: String = f.get(2);
                        let fecha_inicio: Option<NaiveDate> = f.get(3);
                        let fecha_fin: Option<NaiveDate> = f.get(4);
                        let monto_db: Option<f64> = f.get(5);
                        let monto = monto_db
                            .filter(|m| m.is_finite() && *m > 0.0)
                            .map(|m| {
                                decimal_desde_f64(m)
                                    .round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
                            });
                        let registro = numero.trim().to_string();
                        let etiqueta = if registro.is_empty() {
                            ubicacion.trim().to_string()
                        } else if tipo.trim().is_empty() {
                            registro.clone()
                        } else {
                            format!("{registro} · {}", tipo.trim())
                        };
                        ObraUbicacion {
                            etiqueta,
                            registro,
                            ubicacion,
                            fecha_inicio,
                            fecha_fin,
                            monto,
                        }
                    })
                    .collect();

                // Si la revisión aún no tiene cédulas/liquidaciones, el conteo simplemente es 0.
                let liquidaciones = fetch_reporte_liquidaciones(&mut client, id_rev).unwrap_or_default();
                let trabajadores_auto = liquidaciones
                    .iter()
                    .filter(|l| l.obra_creado_usuario && l.dias_obra > 0)
                    .map(|l| l.id_empleado)
                    .collect::<HashSet<_>>()
                    .len() as u32;

                let c02_reg = id_registro_patronal
                    .and_then(|rp| corp02_datos::leer_registro(&mut client, rp).ok().flatten());
                let c02_rev = corp02_datos::leer_revision(&mut client, id_rev).ok().flatten();
                let espontanea = corp02_datos::leer_espontanea(&mut client, id_rev);
                let c01_reg = id_registro_patronal
                    .and_then(|rp| corp02_datos::leer_corp01_registro(&mut client, rp).ok().flatten());
                let c01_rev = corp02_datos::leer_corp01_revision(&mut client, id_rev).ok().flatten();
                let despacho_guardado = corp02_datos::leer_despacho_contacto(&mut client).ok().flatten();
                let clave_actual = id_registro_patronal.map(|rp| format!("corp02_registro:{rp}"));
                let otros_registros: Vec<Corp02RegistroGuardado> =
                    corp02_datos::leer_todos_los_registros(&mut client)
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|(clave, _)| clave_actual.as_deref() != Some(clave.as_str()))
                        .map(|(_, reg)| reg)
                        .collect();

                Ok(DatosAperturaDb {
                    id_revision: id_rev,
                    id_registro_patronal,
                    id_cliente,
                    tiene_membrete,
                    nombre_revision,
                    meta,
                    periodo,
                    curp,
                    rp_domicilio,
                    rp_cp,
                    catalogo,
                    obras,
                    trabajadores_auto,
                    fecha_solicitud,
                    c02_reg,
                    c02_rev,
                    c01_reg,
                    c01_rev,
                    espontanea,
                    despacho_guardado,
                    otros_registros,
                })
            },
            move |win, resultado| match resultado {
                Ok(datos_db) => {
                    let hoy = chrono::Local::now().date_naive();
                    let primera_ubi = datos_db
                        .obras
                        .first()
                        .map(|o| o.ubicacion.as_str())
                        .unwrap_or("");
                    let mut datos_init = armar_datos_iniciales(
                        &datos_db.meta,
                        datos_db.periodo,
                        &datos_db.curp,
                        &datos_db.rp_domicilio,
                        &datos_db.rp_cp,
                        &datos_db.catalogo,
                        primera_ubi,
                        datos_db.trabajadores_auto,
                        hoy,
                        datos_db.espontanea,
                        datos_db.c02_reg.as_ref(),
                        datos_db.c02_rev.as_ref(),
                        datos_db.c01_reg.as_ref(),
                        datos_db.c01_rev.as_ref(),
                    );
                    let contacto = corp02_datos::resolver_contacto(
                        datos_db.c02_reg.as_ref(),
                        datos_db.despacho_guardado.as_ref(),
                        &datos_db.otros_registros,
                    );
                    datos_init.telefono = contacto.telefono;
                    datos_init.correo = contacto.correo;
                    let despacho_actual = datos_db
                        .despacho_guardado
                        .unwrap_or_default()
                        .recortado();
                    let obras_opciones: Vec<SharedString> = datos_db
                        .obras
                        .iter()
                        .map(|o| o.etiqueta.as_str().into())
                        .collect();
                    let subtitulo = construir_subtitulo(&datos_db.meta);

                    let fiscal_prop = crate::corp02_view_logic::propuesta_fiscal(
                        &datos_db.rp_domicilio,
                        &datos_db.rp_cp,
                        &datos_db.catalogo.entidad_registro,
                    );
                    let centro_prop = crate::corp02_view_logic::propuesta_centro(primera_ubi);
                    let lugar_prop = lugar_por_defecto(
                        &datos_db.catalogo.subdelegacion,
                        &datos_db.catalogo.entidad_registro,
                    );

                    let Ok(mut st) = sess.lock() else { return };
                    st.id_revision = Some(datos_db.id_revision);
                    st.id_registro_patronal = datos_db.id_registro_patronal;
                    st.id_cliente = datos_db.id_cliente;
                    st.nombre_revision = datos_db.nombre_revision;
                    st.meta = datos_db.meta;
                    st.periodo = datos_db.periodo;
                    st.curp = datos_db.curp;
                    st.catalogo = datos_db.catalogo;
                    st.fiscal_propuesto = fiscal_prop;
                    st.centro_propuesto = centro_prop;
                    st.lugar_propuesto = lugar_prop;
                    st.obras = datos_db.obras;
                    st.trabajadores_auto = datos_db.trabajadores_auto;
                    st.espontanea_al_abrir.set(Some(datos_db.espontanea));
                    st.fecha_solicitud = datos_db.fecha_solicitud;
                    st.despacho_contacto = despacho_actual.clone();

                    form_errors::limpiar(win);
                    let d = win.global::<AppData>();
                    d.set_corp01_subtitulo(subtitulo.into());
                    d.set_corp01_paso(0);
                    d.set_corp01_obras_opciones(ModelRc::new(VecModel::from(obras_opciones)));
                    d.set_corp01_obra_idx(0);
                    d.set_corp01_despacho_telefono(despacho_actual.telefono.into());
                    d.set_corp01_despacho_correo(despacho_actual.correo.into());
                    d.set_corp01_tiene_membrete(datos_db.tiene_membrete);
                    d.set_corp01_usar_membrete(true);
                    d.set_corp01_sin_fiscalizacion(
                        datos_db
                            .c01_rev
                            .as_ref()
                            .is_some_and(|g| g.sin_fiscalizacion),
                    );
                    d.set_corp01_ajustados(ModelRc::default());
                    d.set_corp01_preview_cargando(false);
                    d.set_corp01_preview_error("".into());
                    d.set_corp01_preview_imagen(Image::default());
                    d.set_corp01_preview_ancho(0);
                    d.set_corp01_preview_alto(0);
                    publicar_datos_ui(win, &datos_init, &st.meta, st.periodo);
                    publicar_avisos(win, &st, &datos_init);
                    d.set_corp01_mostrar(true);
                }
                Err(e) => {
                    log::error!("CORP-01: error al abrir: {e}");
                    crate::show_toast_message(win, &format!("No se pudo abrir Solicitud CORP-01: {e}"));
                }
            },
        );
    });

    // Cerrar modal recordando lo capturado.
    let ui_weak_close = main_window.as_weak();
    let pool_close = db_pool.clone();
    let sess_close = session.clone();
    app_logic.on_corp01_cerrar(move || {
        let Some(win) = ui_weak_close.upgrade() else { return };
        let (cambio, id_rp) = if let Ok(st) = sess_close.lock() {
            let sin_fisc = win.global::<AppData>().get_corp01_sin_fiscalizacion();
            (
                recordar(&pool_close, &st, &leer_datos_de_ui(&win, &st), sin_fisc),
                st.id_registro_patronal,
            )
        } else {
            (crate::corp02_view_logic::CambioEspontanea::Ninguno, None)
        };
        crate::corp02_view_logic::avisar_cambio_espontanea(&win, &pool_close, id_rp, cambio);
        form_errors::limpiar(&win);
        win.global::<AppData>().set_corp01_mostrar(false);
    });

    // Recalcular avisos al editar campos que influyen en ellos.
    let ui_weak_av = main_window.as_weak();
    let sess_av = session.clone();
    app_logic.on_corp01_refrescar_avisos(move || {
        let Some(win) = ui_weak_av.upgrade() else { return };
        let Ok(st) = sess_av.lock() else { return };
        let datos = leer_datos_de_ui(&win, &st);
        publicar_avisos(&win, &st, &datos);
    });

    // Selector de obra para llenar el domicilio del centro de trabajo.
    let ui_weak_obra = main_window.as_weak();
    let sess_obra = session.clone();
    app_logic.on_corp01_seleccionar_obra(move |idx| {
        let Some(win) = ui_weak_obra.upgrade() else { return };
        let ubicacion = {
            let Ok(st) = sess_obra.lock() else { return };
            st.obras.get(idx.max(0) as usize).map(|o| o.ubicacion.clone())
        };
        if let Some(ubi) = ubicacion {
            let dom = corp02::partir_domicilio(&ubi, "", "", "");
            let d = win.global::<AppData>();
            d.set_corp01_centro_calle(dom.calle.into());
            d.set_corp01_centro_num_ext(dom.num_ext.into());
            d.set_corp01_centro_num_int(dom.num_int.into());
            d.set_corp01_centro_colonia(dom.colonia.into());
            d.set_corp01_centro_municipio(dom.municipio.into());
            d.set_corp01_centro_localidad(dom.localidad.into());
            d.set_corp01_centro_entidad(dom.entidad.into());
            d.set_corp01_centro_cp(dom.cp.into());
            for campo in [
                "corp01_centro_calle",
                "corp01_centro_colonia",
                "corp01_centro_municipio",
                "corp01_centro_entidad",
                "corp01_centro_cp",
            ] {
                win.global::<AppLogic>().invoke_limpiar_error_campo(campo.into());
            }
        }
    });

    // Usar teléfono y correo actuales como contacto predeterminado del despacho.
    let ui_weak_ct = main_window.as_weak();
    let pool_ct = db_pool.clone();
    let sess_ct = session.clone();
    app_logic.on_corp01_usar_contacto_en_todos(move || {
        let Some(win) = ui_weak_ct.upgrade() else { return };
        let d = win.global::<AppData>();
        let contacto = DespachoContacto {
            telefono: d.get_corp01_telefono().trim().to_string(),
            correo: d.get_corp01_correo().trim().to_string(),
        };
        let mut errores = ErroresFormulario::new();
        errores.requerido("corp01_telefono", &contacto.telefono, "El teléfono");
        if errores.requerido("corp01_correo", &contacto.correo, "El correo electrónico")
            && !correo_valido(&contacto.correo)
        {
            errores.agregar(
                "corp01_correo",
                "Escribe un correo válido, por ejemplo nombre@empresa.com.",
            );
        }
        if !errores.is_empty() {
            form_errors::mostrar_errores(&win, &errores);
            return;
        }
        form_errors::limpiar(&win);

        let Some(pool) = pool_ct.clone() else {
            crate::show_toast_message(&win, "Sin conexión con la base de datos.");
            return;
        };
        let sess_w = sess_ct.clone();
        ejecutar_con_avance(
            &win,
            "Guardando contacto del despacho",
            "Actualizando el teléfono y correo predeterminados…",
            move || -> Result<usize, String> {
                let mut client = pool
                    .get()
                    .map_err(|e| format!("Error de conexión a la base de datos: {e}"))?;
                corp02_datos::aplicar_contacto_despacho_en_todos(&mut client, &contacto)
            },
            move |win, resultado| match resultado {
                Ok(limpiados) => {
                    let d = win.global::<AppData>();
                    let tel = d.get_corp01_telefono().trim().to_string();
                    let cor = d.get_corp01_correo().trim().to_string();
                    if let Ok(mut st) = sess_w.lock() {
                        st.despacho_contacto = DespachoContacto {
                            telefono: tel.clone(),
                            correo: cor.clone(),
                        };
                    }
                    d.set_corp01_telefono(tel.clone().into());
                    d.set_corp01_correo(cor.clone().into());
                    d.set_corp01_despacho_telefono(tel.into());
                    d.set_corp01_despacho_correo(cor.into());
                    let msg = if limpiados == 0 {
                        "Contacto del despacho guardado para todos los registros.".to_string()
                    } else {
                        format!(
                            "Contacto del despacho actualizado (se quitó el valor propio en {limpiados} registro(s))."
                        )
                    };
                    crate::show_toast_message(win, &msg);
                }
                Err(e) => {
                    form_errors::mostrar_error_general(
                        win,
                        "No se pudo actualizar el contacto del despacho",
                        &e,
                    );
                }
            },
        );
    });

    // Generar vista previa en segundo plano (permitida aunque falten datos).
    let ui_weak_prev = main_window.as_weak();
    let sess_prev = session.clone();
    app_logic.on_corp01_generar_vista_previa(move || {
        let Some(win) = ui_weak_prev.upgrade() else { return };
        let datos = {
            let Ok(st) = sess_prev.lock() else { return };
            let datos = leer_datos_de_ui(&win, &st);
            publicar_avisos(&win, &st, &datos);
            datos
        };
        let d = win.global::<AppData>();
        d.set_corp01_paso(1);
        d.set_corp01_preview_cargando(true);
        d.set_corp01_preview_error("".into());
        d.set_corp01_ajustados(ModelRc::default());

        let ui_weak_fin = win.as_weak();
        std::thread::spawn(move || {
            let resultado = corp01_pdf::generar(&datos).and_then(|pdf| {
                let (w, h, rgba) = corp01_pdf::vista_previa(&pdf.bytes, ESCALA_VISTA_PREVIA)?;
                Ok((w, h, rgba, pdf.ajustados))
            });
            let _ = slint::invoke_from_event_loop(move || {
                let Some(win) = ui_weak_fin.upgrade() else { return };
                let d = win.global::<AppData>();
                d.set_corp01_preview_cargando(false);
                match resultado {
                    Ok((w, h, rgba, ajustados)) => {
                        let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&rgba, w, h);
                        d.set_corp01_preview_imagen(Image::from_rgba8(buf));
                        d.set_corp01_preview_ancho(w as i32);
                        d.set_corp01_preview_alto(h as i32);
                        d.set_corp01_ajustados(ModelRc::new(VecModel::from(
                            ajustados.into_iter().map(Into::into).collect::<Vec<SharedString>>(),
                        )));
                        d.set_corp01_preview_error("".into());
                    }
                    Err(e) => {
                        log::error!("CORP-01: error generando vista previa: {e}");
                        d.set_corp01_preview_error(e.into());
                    }
                }
            });
        });
    });

    // Validar, recordar y guardar el PDF oficial.
    let ui_weak_save = main_window.as_weak();
    let pool_save = db_pool.clone();
    let sess_save = session.clone();
    app_logic.on_corp01_guardar_pdf(move || {
        let Some(win) = ui_weak_save.upgrade() else { return };
        let (datos, out_file, cambio_esp, id_rp) = {
            let Ok(st) = sess_save.lock() else { return };
            let datos = leer_datos_de_ui(&win, &st);
            let d = win.global::<AppData>();
            form_errors::limpiar(&win);
            publicar_avisos(&win, &st, &datos);

            if !catalogo_completo(&win, &datos) {
                d.set_corp01_paso(0);
                return;
            }
            let errores = validar_campos(
                &datos,
                &d.get_corp01_trabajadores(),
                &d.get_corp01_fecha(),
                &d.get_corp01_fecha_oficio(),
            );
            if !errores.is_empty() {
                d.set_corp01_paso(0);
                form_errors::mostrar_errores(&win, &errores);
                return;
            }
            let cambio_esp = recordar(&pool_save, &st, &datos, d.get_corp01_sin_fiscalizacion());
            let fecha = chrono::Local::now().date_naive();
            let nombre = nombre_archivo_corp01(
                &datos.folio,
                &st.meta.revision_folio,
                &st.nombre_revision,
                fecha,
            );
            let out_file = temporales::subdir("reportes").join(nombre);
            (datos, out_file, cambio_esp, st.id_registro_patronal)
        };
        crate::corp02_view_logic::avisar_cambio_espontanea(&win, &pool_save, id_rp, cambio_esp);

        ejecutar_con_avance(
            &win,
            "Generando Solicitud CORP-01",
            "Llenando el formato oficial del IMSS…",
            move || -> Result<(PathBuf, Vec<String>), String> {
                let pdf = corp01_pdf::generar(&datos)?;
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
                    win.global::<AppData>().set_corp01_ajustados(ModelRc::new(VecModel::from(
                        ajustados.iter().cloned().map(Into::into).collect::<Vec<SharedString>>(),
                    )));
                    match temporales::guardar_como(
                        &out_file,
                        "Guardar Solicitud CORP-01",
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
                                    "PDF guardado: {}. Imprímela por duplicado.{aviso_aj}",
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
                    form_errors::mostrar_error_general(win, "No se pudo generar el PDF", &e);
                }
            },
        );
    });

    // Validar, recordar y exportar el escrito de solicitud en Word (.docx).
    let ui_weak_word = main_window.as_weak();
    let pool_word = db_pool.clone();
    let sess_word = session.clone();
    app_logic.on_corp01_exportar_word(move || {
        let Some(win) = ui_weak_word.upgrade() else { return };
        let (escrito, avisos_escrito, out_file, usar_membrete, id_cliente, cambio_esp, id_rp) = {
            let Ok(st) = sess_word.lock() else { return };
            let datos = leer_datos_de_ui(&win, &st);
            let d = win.global::<AppData>();
            form_errors::limpiar(&win);
            publicar_avisos(&win, &st, &datos);

            if !catalogo_completo(&win, &datos) {
                d.set_corp01_paso(0);
                return;
            }
            let errores = validar_campos(
                &datos,
                &d.get_corp01_trabajadores(),
                &d.get_corp01_fecha(),
                &d.get_corp01_fecha_oficio(),
            );
            if !errores.is_empty() {
                d.set_corp01_paso(0);
                form_errors::mostrar_errores(&win, &errores);
                return;
            }

            let escrito = armar_datos_escrito(&st, &datos);
            if escrito.obras.is_empty() {
                form_errors::mostrar_error_general(
                    &win,
                    "No hay obras para el escrito",
                    "La revisión no tiene obras activas registradas. Agrega al menos un registro de obra antes de generar el escrito de la CORP-01.",
                );
                return;
            }

            let cambio_esp = recordar(&pool_word, &st, &datos, d.get_corp01_sin_fiscalizacion());
            let avisos_escrito = escrito.avisos();
            let nombre = corp01_escrito::nombre_archivo(&escrito.folio, &escrito.obras);
            let out_file = temporales::subdir("reportes").join(nombre);
            let usar_membrete = d.get_corp01_tiene_membrete() && d.get_corp01_usar_membrete();
            (escrito, avisos_escrito, out_file, usar_membrete, st.id_cliente, cambio_esp, st.id_registro_patronal)
        };
        crate::corp02_view_logic::avisar_cambio_espontanea(&win, &pool_word, id_rp, cambio_esp);

        ejecutar_con_avance(
            &win,
            "Generando escrito CORP-01",
            "Construyendo documento Word…",
            move || -> Result<PathBuf, String> {
                let memb = if usar_membrete {
                    let Some(id_cli) = id_cliente else {
                        return Err("No se identificó el cliente para leer su membrete. Desmarca «Usar membrete del cliente» para generar el escrito sin encabezado.".to_string());
                    };
                    match crate::membrete::leer(id_cli) {
                        Ok(Some(m)) => Some(m),
                        Ok(None) => {
                            return Err("El cliente ya no tiene membrete disponible. Desmarca «Usar membrete del cliente» para generar el escrito sin encabezado.".to_string());
                        }
                        Err(e) => {
                            return Err(format!("No se pudo leer el membrete del cliente: {e}. Puedes desmarcar «Usar membrete del cliente» para generar el escrito sin encabezado."));
                        }
                    }
                } else {
                    None
                };
                corp01_escrito::exportar(&out_file, &escrito, memb.as_ref())?;
                Ok(out_file)
            },
            move |win, resultado| match resultado {
                Ok(out_file) => match temporales::guardar_como(
                    &out_file,
                    "Guardar escrito CORP-01",
                    FILTRO_WORD,
                ) {
                    Ok(Some(destino)) => {
                        let _ = std::fs::remove_file(&out_file);
                        let nota_avisos = if avisos_escrito.is_empty() {
                            String::new()
                        } else {
                            " Revisa los avisos de obras sin fecha o sin monto.".to_string()
                        };
                        crate::show_toast_message(
                            win,
                            &format!("Escrito Word guardado: {}.{nota_avisos}", destino.display()),
                        );
                        if let Some(carpeta) = destino.parent() {
                            crate::open_folder_in_os(carpeta);
                        }
                    }
                    Ok(None) => {
                        let _ = std::fs::remove_file(&out_file);
                        crate::show_toast_message(win, "No se guardó el escrito Word.");
                    }
                    Err(e) => {
                        let _ = std::fs::remove_file(&out_file);
                        form_errors::mostrar_error_general(win, "No se pudo guardar el Word", &e);
                    }
                },
                Err(e) => {
                    form_errors::mostrar_error_general(win, "No se pudo generar el Word", &e);
                }
            },
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nombre_archivo_usa_folio_escrito_luego_revision_luego_nombre() {
        let hoy = NaiveDate::from_ymd_opt(2026, 12, 23).unwrap();
        assert_eq!(
            nombre_archivo_corp01("0503/CCE/2026/0001", "0503/CCE/2026/9999", "Revisión Prueba", hoy),
            "CORP-01_0503_CCE_2026_0001_2026-12-23.pdf"
        );
        assert_eq!(
            nombre_archivo_corp01("", "0503/CCE/2026/9999", "Obra Norte 2026", hoy),
            "CORP-01_0503_CCE_2026_9999_2026-12-23.pdf"
        );
        assert_eq!(
            nombre_archivo_corp01("", "  ", "Obra Norte 2026", hoy),
            "CORP-01_Obra_Norte_2026_2026-12-23.pdf"
        );
        assert_eq!(
            nombre_archivo_corp01("  ", "", "  ", hoy),
            "CORP-01_Revision_2026-12-23.pdf"
        );
    }

    #[test]
    fn valida_fecha_oficio_solo_en_invitacion_y_no_posterior() {
        let mut d = DatosCorp01 {
            fiscal: Domicilio {
                calle: "CALLE 1".into(),
                colonia: "CENTRO".into(),
                municipio: "SALTILLO".into(),
                entidad: "COAHUILA".into(),
                cp: "25000".into(),
                ..Default::default()
            },
            telefono: "8440000000".into(),
            correo: "correo@ejemplo.com".into(),
            subdelegacion_fiscal: "SALTILLO".into(),
            espontanea: true,
            fecha_oficio: None,
            trabajadores: 2,
            centro: Domicilio {
                calle: "CALLE 2".into(),
                colonia: "NORTE".into(),
                municipio: "SALTILLO".into(),
                entidad: "COAHUILA".into(),
                cp: "25200".into(),
                ..Default::default()
            },
            actividad: "OBRA CIVIL".into(),
            clase: "V".into(),
            fraccion: "412".into(),
            prima: "7.58875".into(),
            lugar: "SALTILLO, COAHUILA".into(),
            fecha: NaiveDate::from_ymd_opt(2026, 12, 23),
            ..Default::default()
        };

        assert!(validar_campos(&d, "2", "23/12/2026", "").is_empty());

        d.espontanea = false;
        let e_falta = validar_campos(&d, "2", "23/12/2026", "");
        assert!(e_falta.tiene("corp01_fecha_oficio"));

        d.fecha_oficio = NaiveDate::from_ymd_opt(2026, 12, 24);
        let e_post = validar_campos(&d, "2", "23/12/2026", "24/12/2026");
        assert!(e_post.tiene("corp01_fecha_oficio"));
        assert!(e_post.mensaje("corp01_fecha_oficio").unwrap().contains("posterior"));

        d.fecha_oficio = NaiveDate::from_ymd_opt(2026, 12, 20);
        assert!(validar_campos(&d, "2", "23/12/2026", "20/12/2026").is_empty());
    }

    #[test]
    fn armar_datos_iniciales_prioriza_guardado_y_cae_a_catalogo() {
        let meta = ReporteFinalHeaderMeta {
            delegacion: "COAHUILA".into(),
            subdelegacion: "SALTILLO".into(),
            cliente_nombre: "EMPRESA DE PRUEBA SA DE CV".into(),
            rp_registro: "A0000000101".into(),
            rfc: "ABC010101AB1".into(),
            periodo_obra: "01/01/2026 AL 31/03/2026".into(),
            representante_legal: "REPRESENTANTE PRUEBA".into(),
            revision_folio: String::new(),
        };
        let cat = CatalogoCorp01 {
            subdelegacion: "SALTILLO".into(),
            actividad: "CONSTRUCCIÓN".into(),
            clase: "V".into(),
            fraccion: "412".into(),
            prima: "7.58875".into(),
            entidad_registro: "COAHUILA".into(),
            prefijo_folio: "0501".into(),
        };
        let hoy = NaiveDate::from_ymd_opt(2026, 12, 23).unwrap();
        let d = armar_datos_iniciales(
            &meta,
            None,
            "",
            "AV. EJEMPLO 100 COL. CENTRO",
            "25000",
            &cat,
            "",
            0,
            hoy,
            false,
            None,
            None,
            None,
            None,
        );
        assert!(!d.espontanea, "sin JSON debe mostrar lo compartido");
        assert_eq!(d.subdelegacion_fiscal, "SALTILLO");
        assert_eq!(d.lugar, "SALTILLO, COAHUILA");
        assert_eq!(d.actividad, "CONSTRUCCIÓN");
        assert_eq!(d.clase, "V");
        assert_eq!(d.fraccion, "412");
        assert_eq!(d.prima, "7.58875");
        assert_eq!(d.trabajadores, 0);
        assert_eq!(d.folio, "");
        assert_eq!(d.fecha, Some(hoy));

        // Revisión con folio y sin nada guardado: el folio sale vacío (no se propone).
        let meta_con_folio = ReporteFinalHeaderMeta {
            revision_folio: "0501/CCE/2026/0123".into(),
            ..meta.clone()
        };
        let d_sin_guardado = armar_datos_iniciales(
            &meta_con_folio,
            None,
            "",
            "AV. EJEMPLO 100 COL. CENTRO",
            "25000",
            &cat,
            "",
            0,
            hoy,
            true,
            None,
            None,
            None,
            None,
        );
        assert_eq!(d_sin_guardado.folio, "");

        // Con folio guardado en CORP-01: conserva exactamente ese valor.
        let guardado = Corp01RevisionGuardada {
            folio: "0501/CCE/2026/0456".into(),
            ..Default::default()
        };
        let d_con_guardado = armar_datos_iniciales(
            &meta_con_folio,
            None,
            "",
            "AV. EJEMPLO 100 COL. CENTRO",
            "25000",
            &cat,
            "",
            0,
            hoy,
            true,
            None,
            None,
            None,
            Some(&guardado),
        );
        assert_eq!(d_con_guardado.folio, "0501/CCE/2026/0456");

        // Con registro guardado pero folio vacío (borrado): sigue vacío.
        let guardado_vacio = Corp01RevisionGuardada::default();
        let d_borrado = armar_datos_iniciales(
            &meta_con_folio,
            None,
            "",
            "AV. EJEMPLO 100 COL. CENTRO",
            "25000",
            &cat,
            "",
            0,
            hoy,
            true,
            None,
            None,
            None,
            Some(&guardado_vacio),
        );
        assert_eq!(d_borrado.folio, "");
    }

    #[test]
    fn recordar_solo_guarda_campos_distintos_del_catalogo_y_conserva_corp02() {
        use crate::cuotas_diferencias::{CuotaMes, Rama};
        use rust_decimal::Decimal;
        use std::str::FromStr;

        let mut c = crate::db::local::pruebas::conectar();
        let id_rp = Uuid::now_v7();
        let id_rev = Uuid::now_v7();
        let hoy = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap();
        let meta = ReporteFinalHeaderMeta {
            delegacion: "COAHUILA".into(),
            subdelegacion: "SALTILLO".into(),
            cliente_nombre: "EMPRESA PRUEBA SA DE CV".into(),
            rp_registro: "A0000000101".into(),
            rfc: "ABC010101AB1".into(),
            periodo_obra: "01/01/2026 AL 31/03/2026".into(),
            representante_legal: "REPRESENTANTE PRUEBA".into(),
            revision_folio: String::new(),
        };
        let cat = CatalogoCorp01 {
            subdelegacion: "SALTILLO".into(),
            actividad: "CONSTRUCCIÓN".into(),
            clase: "V".into(),
            fraccion: "412".into(),
            prima: "7.58875".into(),
            entidad_registro: "COAHUILA".into(),
            prefijo_folio: "0501".into(),
        };

        // Preexistencia de cuotas, trabajadores y fecha en CORP-02.
        let cuota = CuotaMes {
            anio: 2026,
            mes: 1,
            imss: Rama {
                cuotas: Decimal::from_str("123.45").unwrap(),
                actualizacion: Decimal::ZERO,
                recargos: Decimal::ZERO,
            },
            ..Default::default()
        };
        let rev_previa = Corp02RevisionGuardada {
            centro: Domicilio::default(),
            trabajadores: 8,
            espontanea: true,
            cuotas: vec![cuota.clone()],
            fecha: NaiveDate::from_ymd_opt(2026, 12, 10),
            ..Default::default()
        };
        corp02_datos::guardar_revision(&mut c, id_rev, &rev_previa).unwrap();

        let st = Corp01SessionState {
            id_revision: Some(id_rev),
            id_registro_patronal: Some(id_rp),
            meta: meta.clone(),
            catalogo: cat.clone(),
            fiscal_propuesto: crate::corp02_view_logic::propuesta_fiscal(
                "AV. VIEJA 10 COL. CENTRO",
                "25000",
                "COAHUILA",
            ),
            centro_propuesto: crate::corp02_view_logic::propuesta_centro("CALLE OBRA 5 COL. SUR"),
            lugar_propuesto: lugar_por_defecto(&cat.subdelegacion, &cat.entidad_registro),
            trabajadores_auto: 2,
            ..Default::default()
        };

        // 1) Sin editar: fiscal, centro y lugar se guardan vacíos/default.
        let sin_editar = armar_datos_iniciales(
            &meta,
            None,
            "",
            "AV. VIEJA 10 COL. CENTRO",
            "25000",
            &cat,
            "CALLE OBRA 5 COL. SUR",
            2,
            hoy,
            true,
            None,
            Some(&rev_previa),
            None,
            None,
        );
        recordar_en(&mut c, &st, &sin_editar, false, hoy);
        let reg1 = corp02_datos::leer_registro(&mut c, id_rp).unwrap().unwrap();
        let rev1 = corp02_datos::leer_revision(&mut c, id_rev).unwrap().unwrap();
        assert_eq!(reg1.fiscal, Domicilio::default());
        assert_eq!(reg1.lugar, "");
        assert_eq!(rev1.centro, Domicilio::default());
        // Datos de CORP-02 intactos.
        assert_eq!(rev1.cuotas, vec![cuota.clone()]);
        assert_eq!(rev1.trabajadores, 8);
        assert_eq!(rev1.fecha, NaiveDate::from_ymd_opt(2026, 12, 10));

        // Cambio posterior en catálogo sí se ve.
        let cat_nuevo = CatalogoCorp01 {
            subdelegacion: "TORREÓN".into(),
            ..cat.clone()
        };
        let reabierto = armar_datos_iniciales(
            &meta,
            None,
            "",
            "AV. CORREGIDA 50 COL. NUEVA",
            "27000",
            &cat_nuevo,
            "CALLE OBRA NUEVA 88 COL. NORTE",
            2,
            hoy,
            true,
            Some(&reg1),
            Some(&rev1),
            None,
            None,
        );
        assert_eq!(reabierto.fiscal.calle, "AV. CORREGIDA");
        assert_eq!(reabierto.centro.calle, "CALLE OBRA NUEVA");
        assert_eq!(reabierto.lugar, "TORREÓN, COAHUILA");

        // 2) Editado manualmente: sí se conserva aunque cambie el catálogo.
        let mut editado = sin_editar;
        editado.fiscal.calle = "CALLE PROPIA".into();
        editado.centro.calle = "OBRA PROPIA".into();
        editado.lugar = "RAMOS ARIZPE, COAHUILA".into();
        recordar_en(&mut c, &st, &editado, true, hoy);
        let reg2 = corp02_datos::leer_registro(&mut c, id_rp).unwrap().unwrap();
        let rev2 = corp02_datos::leer_revision(&mut c, id_rev).unwrap().unwrap();
        let rev2_c01 = corp02_datos::leer_corp01_revision(&mut c, id_rev).unwrap().unwrap();
        assert!(rev2_c01.sin_fiscalizacion);
        assert_eq!(reg2.fiscal.calle, "CALLE PROPIA");
        assert_eq!(reg2.lugar, "RAMOS ARIZPE, COAHUILA");
        assert_eq!(rev2.centro.calle, "OBRA PROPIA");
        assert_eq!(rev2.cuotas, vec![cuota]);
        assert_eq!(rev2.trabajadores, 8);
        assert_eq!(rev2.fecha, NaiveDate::from_ymd_opt(2026, 12, 10));
    }

    #[test]
    fn recordar_contacto_solo_si_difiere_del_despacho() {
        let mut c = crate::db::local::pruebas::conectar();
        let (rp1, rp2, rp3) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let hoy = NaiveDate::from_ymd_opt(2026, 12, 29).unwrap();

        let base_st = |id_rp: Uuid| Corp01SessionState {
            id_registro_patronal: Some(id_rp),
            ..Default::default()
        };

        // 1) Sin contacto general previo: el primero se guarda como contacto del despacho
        //    y el registro patronal queda vacío para heredar cambios futuros.
        let datos1 = DatosCorp01 {
            telefono: "8441000001".into(),
            correo: "despacho@prueba.example".into(),
            ..Default::default()
        };
        recordar_en(&mut c, &base_st(rp1), &datos1, false, hoy);
        let desp1 = corp02_datos::leer_despacho_contacto(&mut c).unwrap().unwrap();
        assert_eq!(desp1.telefono, "8441000001");
        assert_eq!(desp1.correo, "despacho@prueba.example");
        let reg1 = corp02_datos::leer_registro(&mut c, rp1).unwrap().unwrap();
        assert_eq!(reg1.telefono, "");
        assert_eq!(reg1.correo, "");

        // 2) Segundo registro con el mismo contacto (ignorando mayúsculas en correo): queda vacío.
        let datos2 = DatosCorp01 {
            telefono: " 8441000001 ".into(),
            correo: "DESPACHO@PRUEBA.EXAMPLE".into(),
            ..Default::default()
        };
        recordar_en(&mut c, &base_st(rp2), &datos2, false, hoy);
        let reg2 = corp02_datos::leer_registro(&mut c, rp2).unwrap().unwrap();
        assert_eq!(reg2.telefono, "");
        assert_eq!(reg2.correo, "");

        // 3) Tercer registro con teléfono propio y correo general: solo guarda el teléfono.
        let datos3 = DatosCorp01 {
            telefono: "8449990003".into(),
            correo: "despacho@prueba.example".into(),
            ..Default::default()
        };
        recordar_en(&mut c, &base_st(rp3), &datos3, false, hoy);
        let reg3 = corp02_datos::leer_registro(&mut c, rp3).unwrap().unwrap();
        assert_eq!(reg3.telefono, "8449990003");
        assert_eq!(reg3.correo, "");

        // 4) Al cambiar el contacto general del despacho, rp1 y rp2 toman el nuevo;
        //    rp3 conserva su teléfono propio y recibe el nuevo correo general.
        let desp_nuevo = DespachoContacto {
            telefono: "8442000002".into(),
            correo: "nuevo@prueba.example".into(),
        };
        corp02_datos::guardar_despacho_contacto(&mut c, &desp_nuevo).unwrap();
        let res1 = corp02_datos::resolver_contacto(Some(&reg1), Some(&desp_nuevo), &[]);
        assert_eq!(res1.telefono, "8442000002");
        assert_eq!(res1.correo, "nuevo@prueba.example");
        let res3 = corp02_datos::resolver_contacto(Some(&reg3), Some(&desp_nuevo), &[]);
        assert_eq!(res3.telefono, "8449990003");
        assert_eq!(res3.correo, "nuevo@prueba.example");

        // 5) Si rp3 vuelve a usar el contacto general actual, se limpia a vacío.
        let datos3_gen = DatosCorp01 {
            telefono: "8442000002".into(),
            correo: "nuevo@prueba.example".into(),
            ..Default::default()
        };
        recordar_en(&mut c, &base_st(rp3), &datos3_gen, false, hoy);
        let reg3_limpio = corp02_datos::leer_registro(&mut c, rp3).unwrap().unwrap();
        assert_eq!(reg3_limpio.telefono, "");
        assert_eq!(reg3_limpio.correo, "");
    }

    #[test]
    fn avisos_periodo_y_fiscalizacion_prioriza_fecha_formato_y_valida_casilla() {
        let per = Some((
            NaiveDate::from_ymd_opt(2024, 12, 31).unwrap(),
            NaiveDate::from_ymd_opt(2026, 3, 31).unwrap(),
        ));
        let fecha_formato = NaiveDate::from_ymd_opt(2026, 6, 15);
        let fecha_db = NaiveDate::from_ymd_opt(2025, 2, 10);

        // Con fecha en formato (2026) y sin marcar casilla: avisa art. 179 y fiscalización.
        let av_sin = avisos_periodo_y_fiscalizacion(per, true, fecha_formato, fecha_db, None, &[], false);
        assert_eq!(av_sin.len(), 2);
        assert!(av_sin[0].contains("artículo 179"));
        assert_eq!(
            av_sin[1],
            "Confirma con el patrón que no hay fiscalización previa por este periodo: es requisito de la solicitud."
        );

        // Sin fecha en formato cae a fecha_solicitud de la BD (2025-02-10): 2024-12-31 sí cabe,
        // pero 2026-03-31 termina después de 10/02/2025; con casilla marcada no avisa fiscalización.
        let av_db = avisos_periodo_y_fiscalizacion(per, true, None, fecha_db, None, &[], true);
        assert_eq!(
            av_db,
            vec!["El periodo termina el 31/03/2026, después de la solicitud (10/02/2025)."]
        );

        // Con obras, propaga el registro de obra y omite el aviso de ejercicio.
        let obras = vec![ObraUbicacion {
            etiqueta: "OBRA-DEMO · Civil".into(),
            registro: "OBRA-DEMO".into(),
            ubicacion: String::new(),
            fecha_inicio: NaiveDate::from_ymd_opt(2024, 1, 1),
            fecha_fin: NaiveDate::from_ymd_opt(2025, 12, 31),
            monto: None,
        }];
        let av_obras = avisos_periodo_y_fiscalizacion(per, true, fecha_formato, fecha_db, None, &obras, true);
        assert_eq!(
            av_obras,
            vec!["La obra OBRA-DEMO (01/01/2024 a 31/12/2025) no cabe completa en el periodo de la revisión."]
        );
    }
}
