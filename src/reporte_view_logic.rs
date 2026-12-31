use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use chrono::NaiveDate;
use uuid::Uuid;
use slint::{Model, ModelRc, VecModel, ComponentHandle, SharedString};

use crate::{
    MainWindow, AppData, AppLogic, ReporteLiquidacionRow, ReporteObraItem,
    ReporteFilterOptionItem, ReporteFiltroOpcion, ReporteFiltroEmpleado, ReporteMesTotalItem, ReporteGuarderiaObraItem,
    ReporteObraUsuarioItem, ReporteSuaObraItem, ReporteBatchWorkerItem,
    ReporteSelectedItem, ReporteBatchObraItem, ReporteEditObraItem,
    ReporteUniqueEmpleadoItem, InconsistenciaDetalle, EntregablePunto, EntregableVersion,
};
use crate::cedulas::business::{month_num_to_name, month_to_num};
use crate::db::DbPool;
use crate::db::reporte_liquidaciones::{
    ReporteLiquidacionRowDb, ObraOptionDb,
    fetch_reporte_liquidaciones, fetch_obras_for_revision, fetch_all_obras_for_revision,
    update_single_reporte_row, batch_save_reporte_row_updates,
    sync_reportes_liquidaciones_for_revision, revertir_reporte_liquidaciones_a_originales,
    export_reporte_liquidaciones_to_excel,
    compute_guarderias_kpis,
    extract_all_employee_movements, build_all_employee_movements_map,
    calculate_max_dias_obra_for_employee_movements, validate_obra_assignment_for_employee_movements,
    calculate_obra_days_in_month, parse_month_and_year, ReporteFinalHeaderMeta,
    ModoEntregable,
};
use crate::sua_export;
use crate::cedulas::almacen::sha256_hex;
use crate::db::entregables::{
    fetch_reporte_header_meta, listar_exportaciones, registrar_exportacion, siguiente_version,
    ExportacionInfo,
};
use crate::entregable_logic::{
    evaluar_lista_verificacion, resumen_json, ListaVerificacion, ResumenEntregable, Severidad,
};
use crate::rustfs::{download_rustfs_file, upload_file_to_rustfs};

/// Criterios del filtro avanzado. Conjunto vacío = sin restricción en ese criterio.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FiltroAvanzado {
    pub anios: BTreeSet<i16>,
    pub meses: BTreeSet<(i16, u32)>,
    pub obras: BTreeSet<String>,      // uuid de obra o "sin_asignar"
    pub empleados: BTreeSet<String>,  // clave única de empleado (ver `clave_empleado`)
}

#[derive(Clone)]
pub struct ReporteSessionState {
    pub current_revision_id: Option<String>,
    pub cliente_nombre: String,
    pub rp_registro: String,
    pub revision_nombre: String,
    pub revision_folio: String,
    /// Filas ACTIVO dentro del universo de la revisión (meses cubiertos por los Registros de Obra del usuario).
    pub all_rows: Vec<ReporteLiquidacionRowDb>,
    pub filtered_rows: Vec<ReporteLiquidacionRowDb>,
    pub selected_ids: HashSet<Uuid>,
    pub obras_options: Vec<ObraOptionDb>,
    pub all_obras_options: Vec<ObraOptionDb>,
    pub periodo_options: Vec<String>,
    pub periodo_values: Vec<String>,
    pub current_page: usize,
    pub page_size: usize,
    pub search_query: String,
    pub filter_obra_idx: usize,
    pub filter_periodo_idx: usize,
    pub filter_estado_idx: usize,
    pub filter_solo_discrepancias: bool,
    pub expanded_row_id: Option<Uuid>,

    // Ordenamiento multi-criterio
    pub sort_by_obra: bool,
    pub sort_obra_asc: bool,
    pub sort_by_anio: bool,
    pub sort_anio_asc: bool,
    pub sort_by_mes: bool,
    pub sort_mes_asc: bool,
    pub sort_by_rfc: bool,
    pub sort_rfc_asc: bool,

    // Filtro avanzado ("Filtrar…")
    /// Criterios del filtro aplicado.
    pub filtro: FiltroAvanzado,
    pub filtro_activo: bool,
    /// true si el filtro aplicado se creó en modo selección (false = general).
    pub filtro_aplicado_seleccion: bool,
    /// Borrador editado dentro del modal.
    pub filtro_borrador: FiltroAvanzado,
    /// true = sin selección (alcance: todas las filas); false = sobre la selección.
    pub filtro_modo_general: bool,
    /// Empleados del alcance en modo selección (vacío en modo general).
    pub filtro_alcance_empleados: BTreeSet<String>,
    pub filtro_busqueda_emp: String,
    pub quick_select_obras: Vec<(String, String, usize, bool)>,

    // Exportación SUA
    pub sua_selected_obra_ids: HashSet<Uuid>,
    pub sua_include_unassigned: bool,

    // Datos del modal individual de edición de obras y días
    pub edit_items: Vec<ReporteEditObraItem>,

    // Filtro multi-selección de empleados únicos (menú principal)
    pub unique_empleados: Vec<ReporteUniqueEmpleadoItem>,
    pub selected_unique_emp_ids: HashSet<String>,
    pub unique_emp_search_query: String,

    // Estado del Side Drawer de Registros de Obra
    pub is_drawer_open: bool,
}

impl Default for ReporteSessionState {
    fn default() -> Self {
        Self {
            current_revision_id: None,
            cliente_nombre: String::new(),
            rp_registro: String::new(),
            revision_nombre: String::new(),
            revision_folio: String::new(),
            all_rows: Vec::new(),
            filtered_rows: Vec::new(),
            selected_ids: HashSet::new(),
            obras_options: Vec::new(),
            all_obras_options: Vec::new(),
            periodo_options: Vec::new(),
            periodo_values: Vec::new(),
            current_page: 1,
            page_size: 100,
            search_query: String::new(),
            filter_obra_idx: 0,
            filter_periodo_idx: 0,
            filter_estado_idx: 0,
            filter_solo_discrepancias: false,
            expanded_row_id: None,

            sort_by_obra: false,
            sort_obra_asc: true,
            sort_by_anio: false,
            sort_anio_asc: true,
            sort_by_mes: false,
            sort_mes_asc: true,
            sort_by_rfc: false,
            sort_rfc_asc: true,

            filtro: FiltroAvanzado::default(),
            filtro_activo: false,
            filtro_aplicado_seleccion: false,
            filtro_borrador: FiltroAvanzado::default(),
            filtro_modo_general: true,
            filtro_alcance_empleados: BTreeSet::new(),
            filtro_busqueda_emp: String::new(),
            quick_select_obras: Vec::new(),

            sua_selected_obra_ids: HashSet::new(),
            sua_include_unassigned: false,

            edit_items: Vec::new(),

            unique_empleados: Vec::new(),
            selected_unique_emp_ids: HashSet::new(),
            unique_emp_search_query: String::new(),

            is_drawer_open: false,
        }
    }
}

/// Regla única de discrepancias del Reporte de Liquidaciones y Asignación:
/// marca discrepancia **solamente** cuando las fechas de vigencia de una o varias obras
/// asignadas en el mes `(anio, mes)` no abarcan los días asignados (o si hay días negativos).
///
/// Ignora cualquier otro criterio (como `total_dias_obras < dias_cedula`, movimientos ALTA/BAJA
/// del trabajador o banderas heredadas).
pub fn evaluar_discrepancia_fechas_obras(
    anio: i16,
    mes: i16,
    obras_asignadas: &[(String, Option<NaiveDate>, Option<NaiveDate>, i32)],
) -> Option<String> {
    let anio_i32 = i32::from(anio);
    let mes_u32 = u32::try_from(mes).ok()?;
    let month_start = NaiveDate::from_ymd_opt(anio_i32, mes_u32, 1)?;
    let month_end = if mes_u32 == 12 {
        NaiveDate::from_ymd_opt(anio_i32 + 1, 1, 1)?.pred_opt()?
    } else {
        NaiveDate::from_ymd_opt(anio_i32, mes_u32 + 1, 1)?.pred_opt()?
    };

    let mut observaciones: Vec<String> = Vec::new();
    let mut positivas: Vec<(&str, Option<NaiveDate>, Option<NaiveDate>, i32)> = Vec::new();

    for (num, fi, ff, dias) in obras_asignadas {
        let etiqueta = if num.trim().is_empty() { "S/N" } else { num.trim() };
        if *dias < 0 {
            observaciones.push(format!(
                "La obra {etiqueta} tiene días asignados negativos ({dias}) en {mes}/{anio}."
            ));
        } else if *dias > 0 {
            positivas.push((etiqueta, *fi, *ff, *dias));
        }
    }

    if positivas.is_empty() {
        return if observaciones.is_empty() {
            None
        } else {
            Some(observaciones.join(" "))
        };
    }

    let mut intervalos_validos: Vec<(NaiveDate, NaiveDate)> = Vec::new();
    let mut total_dias_asignados: i32 = 0;

    for (num, fi, ff, dias) in &positivas {
        total_dias_asignados += *dias;
        let s = fi.unwrap_or(month_start).max(month_start);
        let e = ff.unwrap_or(month_end).min(month_end);
        let cubiertos = if s <= e {
            intervalos_validos.push((s, e));
            (e - s).num_days() as i32 + 1
        } else {
            0
        };
        if cubiertos == 0 {
            observaciones.push(format!(
                "La obra {num} no tiene vigencia en {mes}/{anio} (0 días cubiertos), pero tiene {dias} días asignados."
            ));
        } else if *dias > cubiertos {
            observaciones.push(format!(
                "La obra {num} solo abarca {cubiertos} días en {mes}/{anio}, pero tiene {dias} días asignados."
            ));
        }
    }

    if positivas.len() >= 2 {
        intervalos_validos.sort_by_key(|&(s, e)| (s, e));
        let mut dias_union: i32 = 0;
        let mut cur: Option<(NaiveDate, NaiveDate)> = None;
        for (s, e) in intervalos_validos {
            match cur {
                None => cur = Some((s, e)),
                Some((cs, ce)) if s <= ce => {
                    cur = Some((cs, ce.max(e)));
                }
                Some((cs, ce)) => {
                    dias_union += (ce - cs).num_days() as i32 + 1;
                    cur = Some((s, e));
                }
            }
        }
        if let Some((cs, ce)) = cur {
            dias_union += (ce - cs).num_days() as i32 + 1;
        }
        if total_dias_asignados > dias_union {
            observaciones.push(format!(
                "Las obras asignadas abarcan en conjunto {dias_union} días en {mes}/{anio}, pero suman {total_dias_asignados} días."
            ));
        }
    }

    if observaciones.is_empty() {
        None
    } else {
        Some(observaciones.join(" "))
    }
}

/// Evalúa la discrepancia por fechas de obras para el conjunto de tramos de un empleado-mes.
pub(crate) fn evaluar_discrepancia_grupo_filas(
    anio: i16,
    mes: i16,
    filas_grupo: &[&ReporteLiquidacionRowDb],
    catalogo_principal: &[ObraOptionDb],
    catalogo_respaldo: &[ObraOptionDb],
) -> Option<String> {
    let mut por_obra: BTreeMap<Uuid, (String, Option<NaiveDate>, Option<NaiveDate>, i32)> = BTreeMap::new();
    for x in filas_grupo {
        let Some(oid) = x.id_registro_obra else {
            continue;
        };
        let entry = por_obra.entry(oid).or_insert_with(|| {
            let obra_opt = catalogo_principal
                .iter()
                .find(|o| o.id == oid)
                .or_else(|| catalogo_respaldo.iter().find(|o| o.id == oid));
            let numero = if !x.obra_numero.trim().is_empty() {
                x.obra_numero.trim().to_string()
            } else {
                obra_opt.map(|o| o.numero.trim().to_string()).unwrap_or_default()
            };
            let (fi, ff) = obra_opt.map_or((None, None), |o| (o.fecha_inicio, o.fecha_fin));
            (numero, fi, ff, 0)
        });
        entry.3 += i32::from(x.dias_obra);
    }

    let tuplas: Vec<(String, Option<NaiveDate>, Option<NaiveDate>, i32)> =
        por_obra.into_values().collect();
    evaluar_discrepancia_fechas_obras(anio, mes, &tuplas)
}

/// Etiqueta de la columna RFC/CURP.
///
/// Solo une los identificadores presentes, de modo que un RFC vacío nunca
/// produce una línea en blanco delante de la CURP. Cuando no hay ninguno se
/// devuelve un marcador visible en lugar de una celda en blanco.
pub fn build_rfc_curp_label(rfc: &str, curp: &str) -> String {
    let rfc = rfc.trim();
    let curp = curp.trim();

    if !curp.is_empty() && curp.eq_ignore_ascii_case(rfc) {
        return rfc.to_string();
    }

    let parts: Vec<&str> = [rfc, curp]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect();

    if parts.is_empty() {
        "SIN RFC/CURP".to_string()
    } else {
        parts.join("\n")
    }
}

pub fn get_clean_non_generic_rfc(rfc: &str) -> Option<String> {
    let trimmed = rfc.trim();
    if trimmed.is_empty() || crate::validation::is_generic_sat_identifier(trimmed) {
        None
    } else {
        Some(trimmed.to_uppercase())
    }
}

pub fn format_curr(val: f64) -> String {
    // Se redondea el importe completo en centavos: 94,511.999 es 94,512.00 y no 94,511.99.
    let centavos = (val.abs() * 100.0).round() as u64;
    let is_neg = val < 0.0 && centavos > 0;
    let int_part = centavos / 100;
    let frac_part = centavos % 100;

    let int_str = int_part.to_string();
    let mut formatted_int = String::new();
    let len = int_str.len();

    for (i, c) in int_str.chars().enumerate() {
        if i > 0 && (len - i) % 3 == 0 {
            formatted_int.push(',');
        }
        formatted_int.push(c);
    }

    if is_neg {
        format!("-${}.{:02}", formatted_int, frac_part)
    } else {
        format!("${}.{:02}", formatted_int, frac_part)
    }
}

pub fn get_obra_colors(index: usize) -> (slint::Color, slint::Color, slint::Color) {
    let palettes = [
        // 0: Esmeralda / Menta suave
        (slint::Color::from_argb_u8(255, 240, 253, 244), slint::Color::from_argb_u8(255, 220, 252, 231), slint::Color::from_argb_u8(255, 22, 163, 74)),
        // 1: Azul Cielo / Índigo suave
        (slint::Color::from_argb_u8(255, 239, 246, 255), slint::Color::from_argb_u8(255, 219, 234, 254), slint::Color::from_argb_u8(255, 37, 99, 235)),
        // 2: Lavanda / Púrpura suave
        (slint::Color::from_argb_u8(255, 250, 245, 255), slint::Color::from_argb_u8(255, 243, 232, 255), slint::Color::from_argb_u8(255, 147, 51, 234)),
        // 3: Ámbar / Arena suave
        (slint::Color::from_argb_u8(255, 255, 251, 235), slint::Color::from_argb_u8(255, 254, 243, 199), slint::Color::from_argb_u8(255, 217, 119, 6)),
        // 4: Rosa / Frambuesa suave
        (slint::Color::from_argb_u8(255, 255, 241, 242), slint::Color::from_argb_u8(255, 255, 228, 230), slint::Color::from_argb_u8(255, 225, 29, 72)),
        // 5: Teal / Turquesa suave
        (slint::Color::from_argb_u8(255, 240, 253, 250), slint::Color::from_argb_u8(255, 204, 251, 241), slint::Color::from_argb_u8(255, 13, 148, 136)),
        // 6: Fucsia suave
        (slint::Color::from_argb_u8(255, 253, 244, 255), slint::Color::from_argb_u8(255, 250, 232, 255), slint::Color::from_argb_u8(255, 192, 38, 211)),
        // 7: Cian hielo
        (slint::Color::from_argb_u8(255, 236, 254, 255), slint::Color::from_argb_u8(255, 207, 250, 254), slint::Color::from_argb_u8(255, 8, 145, 178)),
        // 8: Lima / Verde oliva suave
        (slint::Color::from_argb_u8(255, 254, 252, 232), slint::Color::from_argb_u8(255, 254, 249, 195), slint::Color::from_argb_u8(255, 202, 138, 4)),
        // 9: Naranja cálido suave
        (slint::Color::from_argb_u8(255, 255, 247, 237), slint::Color::from_argb_u8(255, 254, 237, 213), slint::Color::from_argb_u8(255, 234, 88, 12)),
    ];
    palettes[index % palettes.len()]
}

pub fn recalculate_row_in_memory(row: &mut ReporteLiquidacionRowDb) {
    use crate::db::prorrateo::{dias_efectivos, factor_prorrateo, prorratear, ImportesTramo};

    // Respaldo de seguridad: si los campos originales estaban en 0.0 pero la fila ya tenía importes, no perder la base
    if row.cf_orig == 0.0 && row.cf > 0.0 { row.cf_orig = row.cf; }
    if row.exc_pat_orig == 0.0 && row.exc_pat > 0.0 { row.exc_pat_orig = row.exc_pat; }
    if row.exc_obr_orig == 0.0 && row.exc_obr > 0.0 { row.exc_obr_orig = row.exc_obr; }
    if row.pd_pat_orig == 0.0 && row.pd_pat > 0.0 { row.pd_pat_orig = row.pd_pat; }
    if row.pd_obr_orig == 0.0 && row.pd_obr > 0.0 { row.pd_obr_orig = row.pd_obr; }
    if row.gmp_pat_orig == 0.0 && row.gmp_pat > 0.0 { row.gmp_pat_orig = row.gmp_pat; }
    if row.gmp_obr_orig == 0.0 && row.gmp_obr > 0.0 { row.gmp_obr_orig = row.gmp_obr; }
    if row.rt_orig == 0.0 && row.rt > 0.0 { row.rt_orig = row.rt; }
    if row.iv_pat_orig == 0.0 && row.iv_pat > 0.0 { row.iv_pat_orig = row.iv_pat; }
    if row.iv_obr_orig == 0.0 && row.iv_obr > 0.0 { row.iv_obr_orig = row.iv_obr; }
    if row.gps_orig == 0.0 && row.gps > 0.0 { row.gps_orig = row.gps; }
    if row.subtotal_orig == 0.0 && row.subtotal > 0.0 { row.subtotal_orig = row.subtotal; }

    let dias_cedula = row.dias_cedula as i32;

    // Restricción de UI: días obra no puede exceder los días efectivos de cédula (dias_cedula - LIC - INC - AUS)
    let efectivos = dias_efectivos(dias_cedula, row.lic, row.inc, row.aus);
    if (row.dias_obra as i32) > efectivos {
        row.dias_obra = efectivos as i16;
    }

    // Regla canónica de prorrateo (sin obra => factor 1; con obra => min(dias_obra, efectivos) / dias_cedula)
    let factor = factor_prorrateo(
        row.id_registro_obra.is_some(),
        dias_cedula,
        row.dias_obra as i32,
        row.lic,
        row.inc,
        row.aus,
    );

    let originales = ImportesTramo {
        cf: row.cf_orig,
        exc_pat: row.exc_pat_orig,
        exc_obr: row.exc_obr_orig,
        pd_pat: row.pd_pat_orig,
        pd_obr: row.pd_obr_orig,
        gmp_pat: row.gmp_pat_orig,
        gmp_obr: row.gmp_obr_orig,
        rt: row.rt_orig,
        iv_pat: row.iv_pat_orig,
        iv_obr: row.iv_obr_orig,
        gps: row.gps_orig,
        subtotal: row.subtotal_orig,
        ..Default::default()
    };
    let r = prorratear(&originales, factor);

    row.cf = r.cf;
    row.exc_pat = r.exc_pat;
    row.exc_obr = r.exc_obr;
    row.pd_pat = r.pd_pat;
    row.pd_obr = r.pd_obr;
    row.gmp_pat = r.gmp_pat;
    row.gmp_obr = r.gmp_obr;
    row.rt = r.rt;
    row.iv_pat = r.iv_pat;
    row.iv_obr = r.iv_obr;
    row.gps = r.gps;
    row.patronal = r.patronal;
    row.obrera = r.obrera;
    row.subtotal = r.subtotal;
}

/// Recalcula el Tope Máx dinámico para cada obra en el modal individual (o multi-obra).
/// Para cada obra seleccionada:
///   tope_max = min(dias_activos_mes, max(0, total_disponibles - suma_otras_obras_seleccionadas))
/// Validación Visual IMSS:
///   has_error = (dias_obra > tope_max) || (dias_obra < 0) || (total_selected_days > total_disponibles)
pub fn recalc_edit_obras_topes(items: &mut [ReporteEditObraItem], total_disponibles: i32) -> bool {
    let total_selected_days: i32 = items.iter().filter(|it| it.selected).map(|it| it.dias_obra).sum();
    let mut any_error = total_selected_days > total_disponibles;

    for i in 0..items.len() {
        if items[i].selected {
            let other_days = total_selected_days - items[i].dias_obra;
            let available_for_this = (total_disponibles - other_days).max(0);
            let active_limit = if items[i].dias_activos_mes > 0 { items[i].dias_activos_mes } else { total_disponibles };
            items[i].tope_max = active_limit.min(available_for_this);
            let has_err = items[i].dias_obra > items[i].tope_max
                || items[i].dias_obra < 0
                || total_selected_days > total_disponibles;
            items[i].has_error = has_err;
            if has_err {
                any_error = true;
            }
        } else {
            let available_for_this = (total_disponibles - total_selected_days).max(0);
            let active_limit = if items[i].dias_activos_mes > 0 { items[i].dias_activos_mes } else { total_disponibles };
            items[i].tope_max = active_limit.min(available_for_this);
            items[i].has_error = false;
        }
    }

    any_error
}

/// Extrae la lista de empleados únicos del conjunto de datos actual y sincroniza con el estado de sesión.
pub fn update_unique_empleados_catalog(state: &mut ReporteSessionState, app_data: &AppData) {
    let mut emp_map: HashMap<String, (String, String, String, usize)> = HashMap::new();
    for r in &state.all_rows {
        let key = if r.id_empleado != Uuid::nil() {
            r.id_empleado.to_string()
        } else if !r.rfc.trim().is_empty() {
            r.rfc.trim().to_uppercase()
        } else {
            r.nombre_trabajador.trim().to_uppercase()
        };

        let entry = emp_map.entry(key).or_insert_with(|| {
            (
                r.nombre_trabajador.clone(),
                r.rfc.clone(),
                r.nss.clone(),
                0,
            )
        });
        entry.3 += 1;
    }

    let mut list = Vec::new();
    for (id_key, (nombre, rfc, nss, count)) in emp_map {
        let is_sel = state.selected_unique_emp_ids.contains(&id_key);
        list.push(ReporteUniqueEmpleadoItem {
            id: id_key.into(),
            nombre: nombre.into(),
            rfc: rfc.into(),
            nss: nss.into(),
            selected: is_sel,
            periodos_count: count as i32,
        });
    }

    list.sort_by(|a, b| a.nombre.to_lowercase().cmp(&b.nombre.to_lowercase()));
    state.unique_empleados = list;
    sync_unique_empleados_to_ui(state, app_data);
}

/// Sincroniza el listado y métricas del filtro de empleados únicos con la interfaz Slint.
pub fn sync_unique_empleados_to_ui(state: &ReporteSessionState, app_data: &AppData) {
    let q = state.unique_emp_search_query.trim().to_lowercase();
    let filtered: Vec<ReporteUniqueEmpleadoItem> = state.unique_empleados.iter()
        .filter(|e| {
            if q.is_empty() {
                true
            } else {
                e.nombre.to_lowercase().contains(&q)
                    || e.rfc.to_lowercase().contains(&q)
                    || e.nss.to_lowercase().contains(&q)
            }
        })
        .cloned()
        .collect();

    let sel_count = state.selected_unique_emp_ids.len() as i32;
    let is_active = sel_count > 0;

    app_data.set_reporte_unique_empleados(ModelRc::new(VecModel::from(state.unique_empleados.clone())));
    app_data.set_reporte_unique_empleados_filtered(ModelRc::new(VecModel::from(filtered)));
    app_data.set_reporte_unique_empleados_selected_count(sel_count);
    app_data.set_reporte_unique_empleados_filter_active(is_active);
}

/// Algoritmo reactivo de redistribución de días al editar manualmente una obra (Regla Amaya Aranda):
/// Si el usuario reduce días en una obra (ej. de 7 a 5), los días liberados (2) se suman automáticamente
/// a la otra obra seleccionada (ej. de 9 a 11).
pub fn redistribute_edit_obras_days(
    items: &mut [ReporteEditObraItem],
    total_disponibles: i32,
    target_id: &str,
    new_days_raw: i32,
) {
    let target_idx = match items.iter().position(|it| it.id == target_id) {
        Some(idx) => idx,
        None => return,
    };

    let item = &items[target_idx];
    if !item.selected {
        return;
    }

    let dias_activos = if item.dias_activos_mes > 0 { item.dias_activos_mes } else { total_disponibles };
    let target_val = new_days_raw.clamp(0, dias_activos.min(total_disponibles));
    let old_val = item.dias_obra;
    let delta = target_val - old_val;

    if delta < 0 {
        // Se liberaron días (-delta). Asignar los días liberados a las otras obras seleccionadas.
        items[target_idx].dias_obra = target_val;
        items[target_idx].dias_obra_str = target_val.to_string().into();
        let mut freed = -delta;

        for (idx, other) in items.iter_mut().enumerate() {
            if idx != target_idx && other.selected && freed > 0 {
                let cap_limit = if other.dias_activos_mes > 0 { other.dias_activos_mes } else { total_disponibles };
                let capacity = (cap_limit - other.dias_obra).max(0);
                let to_add = freed.min(capacity);
                other.dias_obra += to_add;
                other.dias_obra_str = other.dias_obra.to_string().into();
                freed -= to_add;
            }
        }
    } else if delta > 0 {
        // El usuario incrementó días. Tomar primero de los días libres (no asignados).
        let current_allocated: i32 = items.iter().filter(|it| it.selected).map(|it| it.dias_obra).sum();
        let unallocated = (total_disponibles - current_allocated).max(0);

        if delta <= unallocated {
            items[target_idx].dias_obra = target_val;
            items[target_idx].dias_obra_str = target_val.to_string().into();
        } else {
            let mut needed = delta - unallocated;
            for (idx, other) in items.iter_mut().enumerate() {
                if idx != target_idx && other.selected && needed > 0 {
                    let can_take = other.dias_obra.min(needed);
                    other.dias_obra -= can_take;
                    other.dias_obra_str = other.dias_obra.to_string().into();
                    needed -= can_take;
                }
            }
            let final_target = target_val - needed;
            items[target_idx].dias_obra = final_target;
            items[target_idx].dias_obra_str = final_target.to_string().into();
        }
    } else {
        items[target_idx].dias_obra = target_val;
        items[target_idx].dias_obra_str = target_val.to_string().into();
    }

    recalc_edit_obras_topes(items, total_disponibles);
}

/// Alternar selección (checkbox) de un registro de obra en el modal individual.
pub fn toggle_edit_obra(
    items: &mut [ReporteEditObraItem],
    total_disponibles: i32,
    target_id: &str,
) {
    let target_idx = match items.iter().position(|it| it.id == target_id) {
        Some(idx) => idx,
        None => return,
    };

    let new_selected = !items[target_idx].selected;
    items[target_idx].selected = new_selected;

    if new_selected {
        // Al palomear: tomar de los días no asignados hasta el tope activo de la obra
        let current_allocated: i32 = items.iter().filter(|it| it.selected).map(|it| it.dias_obra).sum();
        let unallocated = (total_disponibles - current_allocated).max(0);
        let max_possible = if items[target_idx].dias_activos_mes > 0 {
            items[target_idx].dias_activos_mes
        } else {
            total_disponibles
        };
        let assign = unallocated.min(max_possible);
        items[target_idx].dias_obra = assign;
        items[target_idx].dias_obra_str = assign.to_string().into();
    } else {
        // Al despalomear: liberar días y redistribuirlos a las obras seleccionadas restantes
        let freed = items[target_idx].dias_obra;
        items[target_idx].dias_obra = 0;
        items[target_idx].dias_obra_str = "0".into();

        if freed > 0 {
            let mut remaining_freed = freed;
            for (idx, other) in items.iter_mut().enumerate() {
                if idx != target_idx && other.selected && remaining_freed > 0 {
                    let cap_limit = if other.dias_activos_mes > 0 { other.dias_activos_mes } else { total_disponibles };
                    let capacity = (cap_limit - other.dias_obra).max(0);
                    let to_add = remaining_freed.min(capacity);
                    other.dias_obra += to_add;
                    other.dias_obra_str = other.dias_obra.to_string().into();
                    remaining_freed -= to_add;
                }
            }
        }
    }

    recalc_edit_obras_topes(items, total_disponibles);
}

/// Sincroniza bidireccionalmente la lista completa del catálogo y la lista superior de obras seleccionadas.
pub fn sync_reporte_edit_modal_models(app_data: &AppData, items: &[ReporteEditObraItem], total_disponibles: i32) {
    let asignados: i32 = items.iter().filter(|it| it.selected).map(|it| it.dias_obra).sum();
    let restantes = (total_disponibles - asignados).max(0);
    let sel_count = items.iter().filter(|it| it.selected).count() as i32;

    let selected_only: Vec<ReporteEditObraItem> = items.iter().filter(|it| it.selected).cloned().collect();
    app_data.set_reporte_edit_selected_obras(ModelRc::new(VecModel::from(selected_only)));
    app_data.set_reporte_edit_obras_list(ModelRc::new(VecModel::from(items.to_vec())));
    app_data.set_reporte_edit_dias_asignados_sum(asignados);
    app_data.set_reporte_edit_dias_restantes(restantes);
    app_data.set_reporte_edit_selected_count(sel_count);
}

/// Algoritmo reactivo inline en la tabla del Modal Masivo:
/// Al editar directamente la celda de D. Obra de un trabajador en la tabla masiva,
/// busca las filas hermanas del mismo trabajador (mismo id_parent) y redistribuye los días
/// automáticamente para mantener el tope total disponible y reflejar en tiempo real los cambios.
pub fn redistribute_batch_workers_days(
    workers: &mut [ReporteBatchWorkerItem],
    target_id: &str,
    new_days_raw: i32,
) {
    let target_idx = match workers.iter().position(|w| w.id == target_id) {
        Some(idx) => idx,
        None => return,
    };

    let parent_id = workers[target_idx].id_parent.clone();
    let total_disponibles = workers[target_idx].total_disponibles;

    let sibling_indices: Vec<usize> = workers.iter().enumerate()
        .filter(|(_, w)| w.id_parent == parent_id)
        .map(|(i, _)| i)
        .collect();

    if sibling_indices.len() <= 1 {
        let target_val = new_days_raw.clamp(0, total_disponibles);
        workers[target_idx].dias_obra = target_val;
        workers[target_idx].dias_obra_str = target_val.to_string().into();
        workers[target_idx].has_error = target_val > workers[target_idx].tope_max;
        return;
    }

    let old_val = workers[target_idx].dias_obra;
    let target_val = new_days_raw.clamp(0, total_disponibles);
    let delta = target_val - old_val;

    if delta < 0 {
        workers[target_idx].dias_obra = target_val;
        workers[target_idx].dias_obra_str = target_val.to_string().into();
        let mut freed = -delta;

        for &sib_idx in &sibling_indices {
            if sib_idx != target_idx && freed > 0 {
                workers[sib_idx].dias_obra += freed;
                workers[sib_idx].dias_obra_str = workers[sib_idx].dias_obra.to_string().into();
                freed = 0;
            }
        }
    } else if delta > 0 {
        let mut needed = delta;
        for &sib_idx in &sibling_indices {
            if sib_idx != target_idx && needed > 0 {
                let can_take = workers[sib_idx].dias_obra.min(needed);
                workers[sib_idx].dias_obra -= can_take;
                workers[sib_idx].dias_obra_str = workers[sib_idx].dias_obra.to_string().into();
                needed -= can_take;
            }
        }
        let final_target = target_val - needed;
        workers[target_idx].dias_obra = final_target;
        workers[target_idx].dias_obra_str = final_target.to_string().into();
    } else {
        workers[target_idx].dias_obra = target_val;
        workers[target_idx].dias_obra_str = target_val.to_string().into();
    }

    let sum_siblings: i32 = sibling_indices.iter().map(|&idx| workers[idx].dias_obra).sum();
    for &sib_idx in &sibling_indices {
        let other_sum = sum_siblings - workers[sib_idx].dias_obra;
        workers[sib_idx].tope_max = (total_disponibles - other_sum).max(0);
        workers[sib_idx].has_error = sum_siblings > total_disponibles;
    }
}

/// Aplica la edición de días al modelo del modal por lote sin reemplazar el `ModelRc`:
/// escribe con `set_row_data` solo las filas que cambiaron para no destruir el `TextInput` con foco.
pub fn aplicar_dias_lote(modelo: &ModelRc<ReporteBatchWorkerItem>, id: &str, texto: &str) {
    let mut indices = Vec::with_capacity(modelo.row_count());
    let mut trabajadores = Vec::with_capacity(modelo.row_count());
    for i in 0..modelo.row_count() {
        if let Some(w) = modelo.row_data(i) {
            indices.push(i);
            trabajadores.push(w);
        }
    }
    let anteriores = trabajadores.clone();
    let valor = texto.trim().parse::<i32>().unwrap_or(0);
    redistribute_batch_workers_days(&mut trabajadores, id, valor);
    for ((i, antes), despues) in indices.into_iter().zip(anteriores).zip(trabajadores) {
        if antes != despues {
            modelo.set_row_data(i, despues);
        }
    }
}

/// Número de mes (1..=12) de una fila: usa el campo numérico y, si no es válido, el texto del mes.
pub(crate) fn mes_num(r: &ReporteLiquidacionRowDb) -> u32 {
    if (1..=12).contains(&r.mes_periodo_int) {
        r.mes_periodo_int as u32
    } else {
        month_to_num(&r.mes_periodo)
    }
}

/// Clave de empleado para el filtro: RFC limpio (agrupa duplicados con el mismo RFC),
/// luego el id del empleado y, en último caso, el nombre. Los RFC genéricos nunca son clave.
pub(crate) fn clave_empleado(r: &ReporteLiquidacionRowDb) -> String {
    if let Some(rfc) = get_clean_non_generic_rfc(&r.rfc) {
        rfc
    } else if !r.id_empleado.is_nil() {
        r.id_empleado.to_string()
    } else {
        r.nombre_trabajador.trim().to_uppercase()
    }
}

/// Clave de obra para el filtro: uuid de la obra o "sin_asignar".
pub(crate) fn clave_obra(r: &ReporteLiquidacionRowDb) -> String {
    r.id_registro_obra
        .map(|u| u.to_string())
        .unwrap_or_else(|| "sin_asignar".to_string())
}

/// Normaliza texto para comparar: sin acentos, en mayúsculas y sin espacios en los extremos.
pub(crate) fn normalizar(s: &str) -> String {
    unidecode::unidecode(s).to_uppercase().trim().to_string()
}

/// Busca un empleado por NSS (dígitos, ignorando guiones y espacios), nombre (todas las
/// palabras, sin acentos ni orden), RFC o CURP. Consulta vacía coincide con todo.
pub(crate) fn coincide_busqueda_empleado(r: &ReporteLiquidacionRowDb, consulta: &str) -> bool {
    let q = normalizar(consulta);
    if q.is_empty() {
        return true;
    }

    // Nombre: cada palabra de la consulta debe aparecer en el nombre
    let nombre = normalizar(&r.nombre_trabajador);
    if q.split_whitespace().all(|token| nombre.contains(token)) {
        return true;
    }

    // NSS: solo si la consulta tiene al menos 3 dígitos
    let digitos_q: String = consulta.chars().filter(|c| c.is_ascii_digit()).collect();
    if digitos_q.len() >= 3 {
        let digitos_nss: String = r.nss.chars().filter(|c| c.is_ascii_digit()).collect();
        if digitos_nss.contains(&digitos_q) {
            return true;
        }
    }

    // RFC y CURP: consulta sin espacios
    let q_sin_espacios: String = q.chars().filter(|c| !c.is_whitespace()).collect();
    if !q_sin_espacios.is_empty() {
        if r.rfc.to_uppercase().contains(&q_sin_espacios) || r.curp.to_uppercase().contains(&q_sin_espacios) {
            return true;
        }
    }

    false
}

/// Indica si una fila cumple el filtro avanzado: AND entre criterios, OR dentro de cada uno.
/// Un criterio vacío no restringe.
pub(crate) fn fila_pasa_filtro(f: &FiltroAvanzado, r: &ReporteLiquidacionRowDb) -> bool {
    if !f.anios.is_empty() && !f.anios.contains(&r.anio_periodo) {
        return false;
    }
    if !f.meses.is_empty() && !f.meses.contains(&(r.anio_periodo, mes_num(r))) {
        return false;
    }
    if !f.obras.is_empty() && !f.obras.contains(&clave_obra(r)) {
        return false;
    }
    if !f.empleados.is_empty() && !f.empleados.contains(&clave_empleado(r)) {
        return false;
    }
    true
}

/// Número de criterios no vacíos (año, mes, obra, empleado).
pub(crate) fn criterios_no_vacios(f: &FiltroAvanzado) -> i32 {
    [
        !f.anios.is_empty(),
        !f.meses.is_empty(),
        !f.obras.is_empty(),
        !f.empleados.is_empty(),
    ]
    .iter()
    .filter(|activo| **activo)
    .count() as i32
}

/// Interpreta una clave de mes "YYYY-MM". Mes 0 representa "sin mes" (texto no reconocible).
pub(crate) fn parsear_clave_mes(clave: &str) -> Option<(i16, u32)> {
    let (anio, mes) = clave.split_once('-')?;
    let anio: i16 = anio.trim().parse().ok()?;
    let mes: u32 = mes.trim().parse().ok()?;
    if mes <= 12 {
        Some((anio, mes))
    } else {
        None
    }
}

/// Alterna un valor en un conjunto del borrador.
fn toggle_en_conjunto<T: Ord>(conjunto: &mut BTreeSet<T>, valor: T) {
    if !conjunto.remove(&valor) {
        conjunto.insert(valor);
    }
}

/// Claves de empleado de las filas seleccionadas (vacío = modo general).
fn alcance_desde_seleccion(state: &ReporteSessionState) -> BTreeSet<String> {
    state
        .all_rows
        .iter()
        .filter(|r| state.selected_ids.contains(&r.id_reporte_liq))
        .map(|r| clave_empleado(r))
        .collect()
}

fn filtro_emp_item(r: &ReporteLiquidacionRowDb, conteo: usize, seleccionado: bool) -> ReporteFiltroEmpleado {
    ReporteFiltroEmpleado {
        clave: clave_empleado(r).into(),
        nombre: r.nombre_trabajador.as_str().into(),
        nss: r.nss.as_str().into(),
        rfc: r.rfc.as_str().into(),
        curp: r.curp.as_str().into(),
        conteo: conteo as i32,
        seleccionado,
    }
}

/// Empuja al modal "Filtrar…" sus opciones, selecciones y contadores. El alcance son todas
/// las filas en modo general, o las filas de los empleados seleccionados en modo selección.
pub(crate) fn render_filtro_modal(ui: &MainWindow, state: &ReporteSessionState) {
    let app_data = ui.global::<AppData>();
    let borrador = &state.filtro_borrador;

    let alcance: Vec<&ReporteLiquidacionRowDb> = state
        .all_rows
        .iter()
        .filter(|r| state.filtro_modo_general || state.filtro_alcance_empleados.contains(&clave_empleado(r)))
        .collect();

    // Conteos por año, mes, obra y empleado dentro del alcance
    let mut conteo_anios: BTreeMap<i16, usize> = BTreeMap::new();
    let mut conteo_meses: BTreeMap<(i16, u32), usize> = BTreeMap::new();
    let mut conteo_obras: HashMap<String, usize> = HashMap::new();
    let mut conteo_emp: HashMap<String, usize> = HashMap::new();
    for r in &alcance {
        *conteo_anios.entry(r.anio_periodo).or_insert(0) += 1;
        *conteo_meses.entry((r.anio_periodo, mes_num(r))).or_insert(0) += 1;
        *conteo_obras.entry(clave_obra(r)).or_insert(0) += 1;
        *conteo_emp.entry(clave_empleado(r)).or_insert(0) += 1;
    }

    // Años (ascendente)
    let anios: Vec<ReporteFiltroOpcion> = conteo_anios
        .iter()
        .map(|(anio, n)| ReporteFiltroOpcion {
            clave: anio.to_string().into(),
            etiqueta: anio.to_string().into(),
            grupo: "".into(),
            conteo: *n as i32,
            seleccionado: borrador.anios.contains(anio),
        })
        .collect();

    // Meses (año y mes ascendentes); grupo = año
    let meses: Vec<ReporteFiltroOpcion> = conteo_meses
        .iter()
        .map(|((anio, mes), n)| {
            let nombre_mes = if *mes == 0 { "SIN MES" } else { month_num_to_name(*mes) };
            ReporteFiltroOpcion {
                clave: format!("{}-{:02}", anio, mes).into(),
                etiqueta: format!("{} {}", nombre_mes, anio).into(),
                grupo: anio.to_string().into(),
                conteo: *n as i32,
                seleccionado: borrador.meses.contains(&(*anio, *mes)),
            }
        })
        .collect();

    // Obras: etiqueta desde all_obras_options; "sin_asignar" siempre al final
    let mut obras: Vec<(String, String, usize)> = Vec::new();
    for (clave, n) in &conteo_obras {
        if clave == "sin_asignar" {
            continue;
        }
        let etiqueta = state
            .all_obras_options
            .iter()
            .find(|o| o.id.to_string() == *clave)
            .map(|o| o.label.clone())
            .or_else(|| {
                alcance
                    .iter()
                    .find(|r| clave_obra(r) == *clave)
                    .map(|r| {
                        if r.obra_label.trim().is_empty() {
                            format!("Obra {}", r.obra_numero)
                        } else {
                            r.obra_label.clone()
                        }
                    })
            })
            .unwrap_or_else(|| format!("Obra {}", clave));
        obras.push((clave.clone(), etiqueta, *n));
    }
    if let Some(n) = conteo_obras.get("sin_asignar") {
        obras.push(("sin_asignar".to_string(), "Sin asignar (pendientes)".to_string(), *n));
    }
    obras.sort_by(|a, b| {
        (a.0 == "sin_asignar")
            .cmp(&(b.0 == "sin_asignar"))
            .then_with(|| a.1.cmp(&b.1))
    });
    let obras_items: Vec<ReporteFiltroOpcion> = obras
        .iter()
        .map(|(clave, etiqueta, n)| ReporteFiltroOpcion {
            clave: clave.as_str().into(),
            etiqueta: etiqueta.as_str().into(),
            grupo: "".into(),
            conteo: *n as i32,
            seleccionado: borrador.obras.contains(clave),
        })
        .collect();

    // Representante de cada empleado (primera fila de toda la revisión) para nombre, NSS, RFC y CURP
    let mut representante: HashMap<String, &ReporteLiquidacionRowDb> = HashMap::new();
    for r in &state.all_rows {
        representante.entry(clave_empleado(r)).or_insert(r);
    }

    // Empleados ya seleccionados en el borrador (ordenados por nombre)
    let mut emp_sel: Vec<(String, ReporteFiltroEmpleado)> = borrador
        .empleados
        .iter()
        .filter_map(|clave| {
            representante.get(clave).map(|r| {
                let conteo = *conteo_emp.get(clave).unwrap_or(&0);
                (r.nombre_trabajador.clone(), filtro_emp_item(r, conteo, true))
            })
        })
        .collect();
    emp_sel.sort_by(|a, b| a.0.cmp(&b.0));

    // Resultados de búsqueda: empleados únicos del alcance, máximo 50, ordenados por nombre
    let busqueda = state.filtro_busqueda_emp.trim().to_string();
    let mut emp_resultados: Vec<(String, ReporteFiltroEmpleado)> = Vec::new();
    if !busqueda.is_empty() {
        let mut vistos: HashSet<String> = HashSet::new();
        for r in &alcance {
            if !coincide_busqueda_empleado(r, &busqueda) {
                continue;
            }
            let clave = clave_empleado(r);
            if !vistos.insert(clave.clone()) {
                continue;
            }
            let conteo = *conteo_emp.get(&clave).unwrap_or(&0);
            let seleccionado = borrador.empleados.contains(&clave);
            emp_resultados.push((r.nombre_trabajador.clone(), filtro_emp_item(r, conteo, seleccionado)));
        }
        emp_resultados.sort_by(|a, b| a.0.cmp(&b.0));
        emp_resultados.truncate(50);
    }

    // Vista previa: filas del alcance que cumplen el borrador
    let coinciden = alcance
        .iter()
        .filter(|r| fila_pasa_filtro(borrador, r))
        .count();

    app_data.set_reporte_filtro_modo_general(state.filtro_modo_general);
    app_data.set_reporte_filtro_coinciden(coinciden as i32);
    app_data.set_reporte_filtro_aviso("".into());
    app_data.set_reporte_filtro_busqueda_emp(state.filtro_busqueda_emp.as_str().into());
    app_data.set_reporte_filtro_anios(ModelRc::new(VecModel::from(anios)));
    app_data.set_reporte_filtro_meses(ModelRc::new(VecModel::from(meses)));
    app_data.set_reporte_filtro_obras(ModelRc::new(VecModel::from(obras_items)));
    app_data.set_reporte_filtro_emp_seleccionados(ModelRc::new(VecModel::from(
        emp_sel.into_iter().map(|(_, e)| e).collect::<Vec<_>>(),
    )));
    app_data.set_reporte_filtro_emp_resultados(ModelRc::new(VecModel::from(
        emp_resultados.into_iter().map(|(_, e)| e).collect::<Vec<_>>(),
    )));
}

pub fn apply_reporte_filtering(state: &mut ReporteSessionState) {
    // El filtro "Fuera de periodo" ya no existe: un índice fuera de rango (opciones 0..=2) vuelve a "Todos"
    if state.filter_estado_idx > 2 {
        state.filter_estado_idx = 0;
    }
    // Filtrar obras_options: Solo conservar obras creadas por el usuario (creado_usuario = true)
    // o aquellas que se encuentran en la tabla de liquidaciones del reporte.
    state.obras_options.retain(|o| {
        o.creado_usuario
            || state.all_rows.iter().any(|r| {
                r.id_registro_obra == Some(o.id)
                    || (!r.obra_numero.trim().is_empty()
                        && r.obra_numero.trim().eq_ignore_ascii_case(o.numero.trim()))
            })
    });

    let q = state.search_query.trim().to_lowercase();
    let filter_obra_id = if state.filter_obra_idx > 0 && state.filter_obra_idx <= state.obras_options.len() {
        Some(state.obras_options[state.filter_obra_idx - 1].id)
    } else {
        None
    };

    let filter_periodo = if state.filter_periodo_idx > 0 && state.filter_periodo_idx < state.periodo_values.len() {
        let val = &state.periodo_values[state.filter_periodo_idx];
        if val.is_empty() {
            None
        } else {
            Some(val.clone())
        }
    } else if state.filter_periodo_idx > 0 && state.filter_periodo_idx < state.periodo_options.len() {
        Some(state.periodo_options[state.filter_periodo_idx].clone())
    } else {
        None
    };

    // Precalcular padres con discrepancia por fechas de obras si está activo el filtro rápido
    let padres_con_discrepancia: HashSet<Uuid> = if state.filter_solo_discrepancias {
        let mut por_padre: HashMap<Uuid, Vec<&ReporteLiquidacionRowDb>> = HashMap::new();
        for r in &state.all_rows {
            por_padre.entry(r.id_parent_reporte_liq).or_default().push(r);
        }
        por_padre
            .into_iter()
            .filter_map(|(parent_id, grupo)| {
                let primero = grupo.first()?;
                let mes = mes_num(primero) as i16;
                evaluar_discrepancia_grupo_filas(
                    primero.anio_periodo,
                    mes,
                    &grupo,
                    &state.all_obras_options,
                    &state.obras_options,
                )
                .map(|_| parent_id)
            })
            .collect()
    } else {
        HashSet::new()
    };

    state.filtered_rows = state
        .all_rows
        .iter()
        .filter(|r| {
            // Filtro rápido toggle: Solo discrepancias (exclusivamente por fechas de obras)
            if state.filter_solo_discrepancias && !padres_con_discrepancia.contains(&r.id_parent_reporte_liq) {
                return false;
            }

            // Filtro de búsqueda textual
            if !q.is_empty() {
                let matches_name = r.nombre_trabajador.to_lowercase().contains(&q);
                let matches_rfc = r.rfc.to_lowercase().contains(&q);
                let matches_curp = r.curp.to_lowercase().contains(&q);
                let matches_nss = r.nss.to_lowercase().contains(&q);
                let matches_periodo = r.periodo_str.to_lowercase().contains(&q);
                let matches_mes = r.mes_periodo.to_lowercase().contains(&q);
                let matches_anio = r.anio_periodo.to_string().contains(&q);
                let matches_rp = r.registro_patronal.to_lowercase().contains(&q);
                let matches_obra = r.obra_numero.to_lowercase().contains(&q);

                if !matches_name
                    && !matches_rfc
                    && !matches_curp
                    && !matches_nss
                    && !matches_periodo
                    && !matches_mes
                    && !matches_anio
                    && !matches_rp
                    && !matches_obra
                {
                    return false;
                }
            }

            // Filtro de Obra
            if let Some(obra_id) = filter_obra_id {
                if r.id_registro_obra != Some(obra_id) {
                    return false;
                }
            }

            // Filtro de Periodo
            if let Some(ref p) = filter_periodo {
                if &r.periodo_str != p {
                    return false;
                }
            }

            // Filtro de Estado
            if state.filter_estado_idx == 1 {
                // Solo Asignados
                if r.id_registro_obra.is_none() {
                    return false;
                }
            } else if state.filter_estado_idx == 2 {
                // Solo Sin Asignar
                if r.id_registro_obra.is_some() {
                    return false;
                }
            }

            // Filtro avanzado ("Filtrar…"): AND entre criterios, OR dentro de cada uno
            if state.filtro_activo && !fila_pasa_filtro(&state.filtro, r) {
                return false;
            }

            // Filtro Multi-Selección de Empleados Únicos (Menú Principal)
            if !state.selected_unique_emp_ids.is_empty() {
                let key = if r.id_empleado != Uuid::nil() {
                    r.id_empleado.to_string()
                } else if !r.rfc.trim().is_empty() {
                    r.rfc.trim().to_uppercase()
                } else {
                    r.nombre_trabajador.trim().to_uppercase()
                };

                let clean_rfc = get_clean_non_generic_rfc(&r.rfc);
                let is_match = state.selected_unique_emp_ids.contains(&key)
                    || (r.id_empleado != Uuid::nil() && state.selected_unique_emp_ids.contains(&r.id_empleado.to_string()))
                    || clean_rfc.map(|crfc| state.selected_unique_emp_ids.contains(&crfc)).unwrap_or(false);

                if !is_match {
                    return false;
                }
            }

            true
        })
        .cloned()
        .collect();

    // Ordenamiento multi-criterio
    let has_any_sort = state.sort_by_obra || state.sort_by_anio || state.sort_by_mes || state.sort_by_rfc;
    if has_any_sort {
        state.filtered_rows.sort_by(|a, b| {
            if state.sort_by_obra {
                let cmp = if state.sort_obra_asc {
                    a.obra_numero.cmp(&b.obra_numero).then_with(|| a.obra_label.cmp(&b.obra_label))
                } else {
                    b.obra_numero.cmp(&a.obra_numero).then_with(|| b.obra_label.cmp(&a.obra_label))
                };
                if cmp != std::cmp::Ordering::Equal {
                    return cmp;
                }
            }

            if state.sort_by_anio {
                let cmp = if state.sort_anio_asc {
                    a.anio_periodo.cmp(&b.anio_periodo)
                } else {
                    b.anio_periodo.cmp(&a.anio_periodo)
                };
                if cmp != std::cmp::Ordering::Equal {
                    return cmp;
                }
            }

            if state.sort_by_mes {
                let ma = month_to_num(&a.mes_periodo);
                let mb = month_to_num(&b.mes_periodo);
                let cmp = if state.sort_mes_asc {
                    ma.cmp(&mb)
                } else {
                    mb.cmp(&ma)
                };
                if cmp != std::cmp::Ordering::Equal {
                    return cmp;
                }
            }

            if state.sort_by_rfc {
                let cmp = if state.sort_rfc_asc {
                    a.rfc.cmp(&b.rfc).then_with(|| a.curp.cmp(&b.curp))
                } else {
                    b.rfc.cmp(&a.rfc).then_with(|| b.curp.cmp(&a.curp))
                };
                if cmp != std::cmp::Ordering::Equal {
                    return cmp;
                }
            }

            std::cmp::Ordering::Equal
        });
    }

    let total_pages = if state.filtered_rows.is_empty() {
        1
    } else {
        (state.filtered_rows.len() + state.page_size - 1) / state.page_size
    };
    if state.current_page > total_pages || state.current_page == 0 {
        state.current_page = 1;
    }
}

pub fn render_reporte_ui(ui: &MainWindow, state: &ReporteSessionState) {
    let app_data = ui.global::<AppData>();

    // 1. Obras opciones
    let mut obras_vec = Vec::with_capacity(state.obras_options.len());
    let mut filter_obras_labels: Vec<SharedString> = Vec::with_capacity(state.obras_options.len() + 1);
    let mut batch_obras_labels: Vec<SharedString> = Vec::with_capacity(state.obras_options.len() + 1);

    filter_obras_labels.push("Todas las obras".into());
    batch_obras_labels.push("-- Seleccionar Obra --".into());

    for o in &state.obras_options {
        obras_vec.push(ReporteObraItem {
            id: o.id.to_string().into(),
            numero: o.numero.clone().into(),
            label: o.label.clone().into(),
        });
        filter_obras_labels.push(o.label.clone().into());
        batch_obras_labels.push(o.label.clone().into());
    }
    let curr_filter_labels = app_data.get_reporte_obras_filter_labels();
    let filter_labels_differ = curr_filter_labels.row_count() != filter_obras_labels.len()
        || (0..filter_obras_labels.len()).any(|i| {
            curr_filter_labels.row_data(i).map(|s| s != filter_obras_labels[i]).unwrap_or(true)
        });
    if filter_labels_differ {
        app_data.set_reporte_obras_options(ModelRc::new(VecModel::from(obras_vec.clone())));
        app_data.set_reporte_picker_filtered_obras(ModelRc::new(VecModel::from(obras_vec)));
        app_data.set_reporte_obras_filter_labels(ModelRc::new(VecModel::from(filter_obras_labels)));
        app_data.set_reporte_obras_batch_labels(ModelRc::new(VecModel::from(batch_obras_labels)));
    }

    // 1.1 Obras creadas por el usuario para visualización rápida de vigencias y conteo de empleados
    let mut obras_usuario_vec = Vec::new();
    let current_filtered_obra_id = if state.filter_obra_idx > 0 && state.filter_obra_idx <= state.obras_options.len() {
        Some(state.obras_options[state.filter_obra_idx - 1].id)
    } else {
        None
    };

    for o in state.obras_options.iter().filter(|o| o.creado_usuario) {
        let fi_str = o.fecha_inicio.map(|d| d.format("%d/%m/%Y").to_string()).unwrap_or_else(|| "--/--/----".to_string());
        let ff_str = o.fecha_fin.map(|d| d.format("%d/%m/%Y").to_string()).unwrap_or_else(|| "--/--/----".to_string());
        let vigencia = format!("{} al {}", fi_str, ff_str);

        // Contar cuántos empleados únicos (por NSS distinto) tienen asignado actualmente este registro de obra
        let mut emp_set: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut row_count = 0;
        for r in &state.all_rows {
            if r.id_registro_obra == Some(o.id) {
                let nss_key = if !r.nss.trim().is_empty() { r.nss.trim().to_string() } else { r.id_empleado.to_string() };
                emp_set.insert(nss_key);
                row_count += 1;
            }
        }
        let emp_count = emp_set.len();
        let emp_count_str = if emp_count == 1 {
            if row_count > 1 {
                format!("1 emp. único ({} reg)", row_count)
            } else {
                "1 emp. único".to_string()
            }
        } else {
            if row_count > emp_count {
                format!("{} emps. únicos ({} reg)", emp_count, row_count)
            } else {
                format!("{} emps. únicos", emp_count)
            }
        };

        let is_selected = current_filtered_obra_id == Some(o.id);

        obras_usuario_vec.push(ReporteObraUsuarioItem {
            id: o.id.to_string().into(),
            numero: o.numero.clone().into(),
            tipo_obra: o.tipo_obra.clone().into(),
            fecha_inicio: fi_str.into(),
            fecha_fin: ff_str.into(),
            vigencia_str: vigencia.into(),
            empleados_count: emp_count as i32,
            empleados_count_str: emp_count_str.into(),
            selected: is_selected,
        });
    }
    let has_obras_usuario = !obras_usuario_vec.is_empty();
    app_data.set_reporte_has_obras_usuario(has_obras_usuario);
    app_data.set_reporte_obras_usuario(ModelRc::new(VecModel::from(obras_usuario_vec)));
    app_data.set_reporte_drawer_obras_open(state.is_drawer_open);

    // 2. Opciones de periodo
    let mut periodo_vec = Vec::with_capacity(state.periodo_options.len());
    for p in &state.periodo_options {
        periodo_vec.push(p.as_str().into());
    }
    app_data.set_reporte_periodo_options(ModelRc::new(VecModel::from(periodo_vec)));

    // 3. Subtítulo dinámico con obras y periodos
    let total_procesados = state.all_rows.len();
    let obras_str = if state.obras_options.is_empty() {
        "Sin obras registradas".to_string()
    } else {
        let nums: Vec<String> = state.obras_options.iter().map(|o| o.numero.clone()).collect();
        nums.join(", ")
    };
    let subtitle = if obras_str == "Sin obras registradas" {
        format!("Liquidaciones de la revisión activa. Total: {} registros cargados.", total_procesados)
    } else {
        format!("Liquidaciones de la revisión activa [{}]. Total: {} registros cargados.", obras_str, total_procesados)
    };
    app_data.set_reporte_subtitle(subtitle.into());

    // 4. KPIs globales
    let obras_count = state.obras_options.iter().filter(|o| o.creado_usuario).count();

    let mut total_cuotas_orig = 0.0;
    let mut total_prorrateado = 0.0;

    for r in &state.all_rows {
        total_cuotas_orig += r.subtotal_orig;
        total_prorrateado += r.subtotal;
    }
    let sin_obra: f64 = state.all_rows.iter().filter(|r| r.id_registro_obra.is_none()).map(|r| r.subtotal).sum();
    let con_obra = total_prorrateado - sin_obra;

    let diferencia = total_prorrateado - total_cuotas_orig;
    let dif_pct = if total_cuotas_orig > 0.0 {
        (diferencia / total_cuotas_orig) * 100.0
    } else {
        0.0
    };

    app_data.set_reporte_kpi_total_registros(total_procesados as i32);
    app_data.set_reporte_kpi_total_registros_str(format!("{} filas (100 en pág)", total_procesados).into());

    app_data.set_reporte_kpi_obras_count(obras_count as i32);
    app_data.set_reporte_kpi_obras_homologadas_str(if obras_count == 1 { "1 Homologada".to_string() } else { format!("{} Homologadas", obras_count) }.into());

    app_data.set_reporte_kpi_subtotal_imss_str(format_curr(total_cuotas_orig).into());
    app_data.set_reporte_kpi_prorrateado_str(format_curr(con_obra).into());
    app_data.set_reporte_kpi_sin_obra_str(if sin_obra > 0.0 { format!("Sin obra: {}", format_curr(sin_obra)).into() } else { "".into() });

    let dif_str = if diferencia < 0.0 {
        format!("{} ({:.1}%)", format_curr(diferencia), dif_pct)
    } else if diferencia > 0.0 {
        format!("+{} (+{:.1}%)", format_curr(diferencia), dif_pct)
    } else {
        "$0.00 (0.0%)".to_string()
    };
    app_data.set_reporte_kpi_diferencia_str(dif_str.into());

    // 5. Paginación y conteo de discrepancias (exclusivamente por fechas de obras)
    let mut discrepancias_por_padre: HashMap<Uuid, Option<String>> = HashMap::new();
    {
        let mut por_padre: HashMap<Uuid, Vec<&ReporteLiquidacionRowDb>> = HashMap::new();
        for r in &state.all_rows {
            por_padre.entry(r.id_parent_reporte_liq).or_default().push(r);
        }
        for (parent_id, grupo) in por_padre {
            if let Some(primero) = grupo.first() {
                let mes = mes_num(primero) as i16;
                let obs = evaluar_discrepancia_grupo_filas(
                    primero.anio_periodo,
                    mes,
                    &grupo,
                    &state.all_obras_options,
                    &state.obras_options,
                );
                discrepancias_por_padre.insert(parent_id, obs);
            }
        }
    }
    let discrepancias_count = state
        .all_rows
        .iter()
        .filter(|r| {
            discrepancias_por_padre
                .get(&r.id_parent_reporte_liq)
                .and_then(|o| o.as_ref())
                .is_some()
        })
        .count() as i32;
    app_data.set_reporte_discrepancias_count(discrepancias_count);
    app_data.set_reporte_filter_solo_discrepancias(state.filter_solo_discrepancias);

    let total_rows = state.filtered_rows.len();
    let page_size = if state.page_size == 0 { 100 } else { state.page_size };
    let total_pages = if total_rows == 0 { 1 } else { (total_rows + page_size - 1) / page_size };
    let cur_page = state.current_page.clamp(1, total_pages);

    let start_idx = if total_rows == 0 { 0 } else { (cur_page - 1) * page_size };
    let end_idx = (start_idx + page_size).min(total_rows);

    let start_row_num = if total_rows == 0 { 0 } else { start_idx + 1 };
    let end_row_num = end_idx;

    app_data.set_reporte_page_current(cur_page as i32);
    app_data.set_reporte_page_total(total_pages as i32);
    app_data.set_reporte_page_start_row(start_row_num as i32);
    app_data.set_reporte_page_end_row(end_row_num as i32);
    app_data.set_reporte_total_filtered(total_rows as i32);

    // 6. Filas paginadas para la tabla Slint
    let mut page_rows = Vec::with_capacity(end_idx - start_idx);
    let mut non_baja_in_page = 0;
    let mut selected_non_baja_in_page = 0;

    for (page_offset, r) in state.filtered_rows[start_idx..end_idx].iter().enumerate() {
        let is_baja = r.clave.trim().eq_ignore_ascii_case("baja");
        let is_selected = state.selected_ids.contains(&r.id_reporte_liq);
        if !is_baja {
            non_baja_in_page += 1;
            if is_selected {
                selected_non_baja_in_page += 1;
            }
        }

        let is_assigned = r.id_registro_obra.is_some();
        let rfc_curp_str = build_rfc_curp_label(&r.rfc, &r.curp);

        let (row_bg_color, row_hover_color, row_accent_color) = if let Some(oid) = r.id_registro_obra {
            let color_idx = state.obras_options.iter().position(|o| o.id == oid).unwrap_or(0);
            get_obra_colors(color_idx)
        } else {
            (
                slint::Color::from_argb_u8(255, 255, 255, 255),
                slint::Color::from_argb_u8(255, 248, 250, 252),
                slint::Color::from_argb_u8(0, 0, 0, 0),
            )
        };

        let has_prorrateo = is_assigned && (
            (r.subtotal - r.subtotal_orig).abs() > 0.009
            || (r.dias_obra != r.dias_cedula)
        );

        let fmt_days_or_dash = |v: f64| {
            if v > 0.001 {
                if (v.fract()).abs() < 0.001 {
                    format!("{:.0}", v)
                } else {
                    format!("{:.2}", v)
                }
            } else {
                "-".to_string()
            }
        };

        let sibling_rows: Vec<_> = state.all_rows.iter().filter(|x| x.id_parent_reporte_liq == r.id_parent_reporte_liq).collect();
        let parent_rows_count = sibling_rows.len();
        let can_delete_split = parent_rows_count > 1;
        let has_multi_obra = parent_rows_count > 1;

        let sibling_idx = sibling_rows.iter().position(|x| x.id_reporte_liq == r.id_reporte_liq).unwrap_or(0) + 1;
        let multi_obra_badge = if has_multi_obra {
            format!("Obra {}/{}", sibling_idx, parent_rows_count)
        } else {
            String::new()
        };

        let total_dias_obras: i32 = sibling_rows.iter().map(|x| x.dias_obra as i32).sum();

        let vinculaciones_resumen = sibling_rows.iter().map(|x| {
            let num = if x.obra_numero.trim().is_empty() {
                "S/O".to_string()
            } else {
                x.obra_numero.trim().to_string()
            };
            format!("{}-{}", num, x.dias_obra)
        }).collect::<Vec<_>>().join(" ");

        // Regla única de discrepancia: exclusivamente cuando las fechas de las obras asignadas
        // en el mes no abarcan los días asignados.
        let obs_fechas = discrepancias_por_padre
            .get(&r.id_parent_reporte_liq)
            .and_then(|o| o.clone());
        let tiene_inconsistencia = obs_fechas.is_some();
        let dias_mismatch = tiene_inconsistencia;
        let observacion_validacion = obs_fechas.unwrap_or_default();

        let is_expanded = state.expanded_row_id == Some(r.id_reporte_liq);
        let movimientos_resumen = if is_expanded {
            let mov_rows: Vec<&ReporteLiquidacionRowDb> = state.all_rows.iter().filter(|x| {
                x.id_empleado == r.id_empleado
                    && x.anio_periodo == r.anio_periodo
                    && x.mes_periodo.trim().eq_ignore_ascii_case(r.mes_periodo.trim())
            }).collect();

            let mut lines = Vec::new();
            for (m_idx, m) in mov_rows.iter().enumerate() {
                let clave_str = if m.clave.trim().is_empty() { "NORMAL / SIN MOVIMIENTO".to_string() } else { m.clave.trim().to_uppercase() };
                let fecha_str = if m.fecha_str.trim().is_empty() || m.fecha_str == "-" { "Sin fecha".to_string() } else { m.fecha_str.clone() };
                let sdi_str = if m.sdi > 0.001 { format_curr(m.sdi) } else { "$0.00".to_string() };
                let inc_sum = m.lic + m.inc + m.aus;
                let inc_str = if inc_sum > 0.001 {
                    format!(" | Incidencias: LIC: {:.0}, INC: {:.0}, AUS: {:.0} (Descontados: {:.0} días)", m.lic, m.inc, m.aus, inc_sum)
                } else {
                    " | Sin incidencias (0 días LIC/INC/AUS)".to_string()
                };
                let obra_info = if let Some(_) = m.id_registro_obra {
                    format!(" | Obra: {} ({} días obra)", m.obra_label, m.dias_obra)
                } else {
                    " | Obra: Sin asignar".to_string()
                };
                lines.push(format!(
                    "• Tramo {}: [{}] - Fecha: {} | SDI: {} | Días Cédula: {}{}{}",
                    m_idx + 1, clave_str, fecha_str, sdi_str, m.dias_cedula, inc_str, obra_info
                ));
            }
            if lines.is_empty() {
                format!("• [NORMAL] Sin movimientos registrados en el mes de {}. Días cotizados: {}.", r.mes_periodo, r.dias_cedula)
            } else {
                lines.join("\n")
            }
        } else {
            String::new()
        };

        page_rows.push(ReporteLiquidacionRow {
            selected: is_selected,
            can_delete_split,
            is_expanded,
            movimientos_resumen: movimientos_resumen.into(),
            tiene_inconsistencia,
            observacion_validacion: observacion_validacion.into(),
            cedula_actualizada: r.cedula_actualizada,
            is_baja,
            idx: (start_idx + page_offset + 1) as i32,
            id_reporte_liq: r.id_reporte_liq.to_string().into(),
            id_liquidacion: r.id_liquidacion.to_string().into(),
            periodo: r.periodo_str.as_str().into(),
            nss: r.nss.as_str().into(),
            rfc_curp: rfc_curp_str.into(),
            nombre_trabajador: r.nombre_trabajador.as_str().into(),
            pensionado: r.pensionado.as_str().into(),
            registro_patronal: r.registro_patronal.as_str().into(),
            id_registro_obra: r.id_registro_obra.map(|u| u.to_string()).unwrap_or_default().into(),
            obra_numero: r.obra_numero.as_str().into(),
            obra_label: r.obra_label.as_str().into(),
            vinculaciones_resumen: vinculaciones_resumen.into(),
            multi_obra_badge: multi_obra_badge.into(),
            has_multi_obra,
            dias_mismatch,
            total_dias_obras,
            is_assigned,
            dias_cedula: r.dias_cedula as i32,
            dias_obra: r.dias_obra as i32,
            clave: if r.clave.trim().is_empty() { "-".into() } else { r.clave.trim().into() },
            fecha: r.fecha_str.as_str().into(),
            sdi_str: if r.sdi > 0.001 { format_curr(r.sdi).into() } else { "-".into() },
            lic_str: fmt_days_or_dash(r.lic).into(),
            inc_str: fmt_days_or_dash(r.inc).into(),
            aus_str: fmt_days_or_dash(r.aus).into(),
            has_incidencias: r.lic > 0.001 || r.inc > 0.001 || r.aus > 0.001,
            lic_val: r.lic as f32,
            inc_val: r.inc as f32,
            aus_val: r.aus as f32,
            row_bg_color,
            row_hover_color,
            row_accent_color,
            has_prorrateo,
            total_prorrateado_str: format_curr(r.subtotal).into(),
            cf_str: format_curr(r.cf).into(),
            exc_pat_str: format_curr(r.exc_pat).into(),
            exc_obr_str: format_curr(r.exc_obr).into(),
            pd_pat_str: format_curr(r.pd_pat).into(),
            pd_obr_str: format_curr(r.pd_obr).into(),
            gmp_pat_str: format_curr(r.gmp_pat).into(),
            gmp_obr_str: format_curr(r.gmp_obr).into(),
            rt_str: format_curr(r.rt).into(),
            iv_pat_str: format_curr(r.iv_pat).into(),
            iv_obr_str: format_curr(r.iv_obr).into(),
            gps_str: format_curr(r.gps).into(),
            patronal_str: format_curr(r.patronal).into(),
            obrera_str: format_curr(r.obrera).into(),
            subtotal_str: format_curr(r.subtotal).into(),
            cf_orig_str: format_curr(r.cf_orig).into(),
            exc_pat_orig_str: format_curr(r.exc_pat_orig).into(),
            exc_obr_orig_str: format_curr(r.exc_obr_orig).into(),
            pd_pat_orig_str: format_curr(r.pd_pat_orig).into(),
            pd_obr_orig_str: format_curr(r.pd_obr_orig).into(),
            gmp_pat_orig_str: format_curr(r.gmp_pat_orig).into(),
            gmp_obr_orig_str: format_curr(r.gmp_obr_orig).into(),
            rt_orig_str: format_curr(r.rt_orig).into(),
            iv_pat_orig_str: format_curr(r.iv_pat_orig).into(),
            iv_obr_orig_str: format_curr(r.iv_obr_orig).into(),
            gps_orig_str: format_curr(r.gps_orig).into(),
            patronal_orig_str: format_curr(r.patronal_orig).into(),
            obrera_orig_str: format_curr(r.obrera_orig).into(),
            subtotal_orig_str: format_curr(r.subtotal_orig).into(),
        });
    }

    let all_page_selected = non_baja_in_page > 0 && selected_non_baja_in_page == non_baja_in_page;

    // Elementos seleccionados para el combobox desplegable
    let mut selected_items = Vec::new();
    for (i, r) in state.all_rows.iter().enumerate() {
        if state.selected_ids.contains(&r.id_reporte_liq) {
            selected_items.push(ReporteSelectedItem {
                id: r.id_reporte_liq.to_string().into(),
                idx: (i + 1) as i32,
                nombre_trabajador: r.nombre_trabajador.clone().into(),
                pensionado: r.pensionado.clone().into(),
                nss: r.nss.clone().into(),
                periodo: r.periodo_str.clone().into(),
                obra_label: if r.obra_label.trim().is_empty() {
                    "Sin asignar".into()
                } else {
                    r.obra_label.clone().into()
                },
            });
        }
    }

    app_data.set_reporte_liquidaciones_list(ModelRc::new(VecModel::from(page_rows)));
    app_data.set_reporte_selected_count(state.selected_ids.len() as i32);
    app_data.set_reporte_selected_items(ModelRc::new(VecModel::from(selected_items)));
    app_data.set_reporte_all_filter_selected(all_page_selected);
    app_data.set_reporte_filter_obra_idx(state.filter_obra_idx as i32);
    app_data.set_reporte_filter_periodo_idx(state.filter_periodo_idx as i32);
    app_data.set_reporte_filter_estado_idx(state.filter_estado_idx as i32);
    app_data.set_reporte_search_query(state.search_query.as_str().into());

    // Sincronizar estado de ordenamiento multi-criterio
    app_data.set_reporte_sort_by_obra(state.sort_by_obra);
    app_data.set_reporte_sort_obra_asc(state.sort_obra_asc);
    app_data.set_reporte_sort_by_anio(state.sort_by_anio);
    app_data.set_reporte_sort_anio_asc(state.sort_anio_asc);
    app_data.set_reporte_sort_by_mes(state.sort_by_mes);
    app_data.set_reporte_sort_mes_asc(state.sort_mes_asc);
    app_data.set_reporte_sort_by_rfc(state.sort_by_rfc);
    app_data.set_reporte_sort_rfc_asc(state.sort_rfc_asc);

    let mut active_sort_count = 0;
    if state.sort_by_obra { active_sort_count += 1; }
    if state.sort_by_anio { active_sort_count += 1; }
    if state.sort_by_mes { active_sort_count += 1; }
    if state.sort_by_rfc { active_sort_count += 1; }
    app_data.set_reporte_active_sort_count(active_sort_count);

    // Sincronizar estado del filtro avanzado ("Filtrar…")
    app_data.set_reporte_filtro_activo(state.filtro_activo);
    app_data.set_reporte_filtro_criterios(if state.filtro_activo { criterios_no_vacios(&state.filtro) } else { 0 });

    // 7. Totales para el Pie de Tabla Fijo (calculados sobre filtered_rows)
    let mut total_dias_ced: i32 = 0;
    let mut total_dias_obr: i32 = 0;
    let mut total_lic: f64 = 0.0;
    let mut total_inc: f64 = 0.0;
    let mut total_aus: f64 = 0.0;
    let mut total_cf: f64 = 0.0;
    let mut total_exc_pat: f64 = 0.0;
    let mut total_exc_obr: f64 = 0.0;
    let mut total_pd_pat: f64 = 0.0;
    let mut total_pd_obr: f64 = 0.0;
    let mut total_gmp_pat: f64 = 0.0;
    let mut total_gmp_obr: f64 = 0.0;
    let mut total_rt: f64 = 0.0;
    let mut total_iv_pat: f64 = 0.0;
    let mut total_iv_obr: f64 = 0.0;
    let mut total_gps: f64 = 0.0;
    let mut total_patronal: f64 = 0.0;
    let mut total_obrera: f64 = 0.0;
    let mut total_subtotal: f64 = 0.0;

    for r in &state.filtered_rows {
        total_dias_ced += r.dias_cedula as i32;
        total_dias_obr += if r.id_registro_obra.is_some() { r.dias_obra as i32 } else { 0 };
        total_lic += r.lic;
        total_inc += r.inc;
        total_aus += r.aus;
        total_cf += r.cf;
        total_exc_pat += r.exc_pat;
        total_exc_obr += r.exc_obr;
        total_pd_pat += r.pd_pat;
        total_pd_obr += r.pd_obr;
        total_gmp_pat += r.gmp_pat;
        total_gmp_obr += r.gmp_obr;
        total_rt += r.rt;
        total_iv_pat += r.iv_pat;
        total_iv_obr += r.iv_obr;
        total_gps += r.gps;
        total_patronal += r.patronal;
        total_obrera += r.obrera;
        total_subtotal += r.subtotal;
    }

    let fmt_days_or_dash = |v: f64| {
        if v > 0.001 {
            if (v.fract()).abs() < 0.001 {
                format!("{:.0}", v)
            } else {
                format!("{:.2}", v)
            }
        } else {
            "-".to_string()
        }
    };

    app_data.set_reporte_footer_total_dias_ced_str(total_dias_ced.to_string().into());
    app_data.set_reporte_footer_total_dias_obr_str(total_dias_obr.to_string().into());
    app_data.set_reporte_footer_total_lic_str(fmt_days_or_dash(total_lic).into());
    app_data.set_reporte_footer_total_inc_str(fmt_days_or_dash(total_inc).into());
    app_data.set_reporte_footer_total_aus_str(fmt_days_or_dash(total_aus).into());
    app_data.set_reporte_footer_total_cf_str(format_curr(total_cf).into());
    app_data.set_reporte_footer_total_exc_pat_str(format_curr(total_exc_pat).into());
    app_data.set_reporte_footer_total_exc_obr_str(format_curr(total_exc_obr).into());
    app_data.set_reporte_footer_total_pd_pat_str(format_curr(total_pd_pat).into());
    app_data.set_reporte_footer_total_pd_obr_str(format_curr(total_pd_obr).into());
    app_data.set_reporte_footer_total_gmp_pat_str(format_curr(total_gmp_pat).into());
    app_data.set_reporte_footer_total_gmp_obr_str(format_curr(total_gmp_obr).into());
    app_data.set_reporte_footer_total_rt_str(format_curr(total_rt).into());
    app_data.set_reporte_footer_total_iv_pat_str(format_curr(total_iv_pat).into());
    app_data.set_reporte_footer_total_iv_obr_str(format_curr(total_iv_obr).into());
    app_data.set_reporte_footer_total_gps_str(format_curr(total_gps).into());
    app_data.set_reporte_footer_total_patronal_str(format_curr(total_patronal).into());
    app_data.set_reporte_footer_total_obrera_str(format_curr(total_obrera).into());
    app_data.set_reporte_footer_total_subtotal_str(format_curr(total_subtotal).into());

    // 8. Resumen de Totales por Mes (calculados sobre all_rows cronológicamente)
    let mut mes_totales_map: std::collections::BTreeMap<(i16, u32, String), (usize, i32, i32, f64, f64, f64, f64)> = std::collections::BTreeMap::new();
    for r in &state.all_rows {
        let m_num = month_to_num(&r.mes_periodo);
        let entry = mes_totales_map.entry((r.anio_periodo, m_num, r.periodo_str.clone()))
            .or_insert((0, 0, 0, 0.0, 0.0, 0.0, 0.0));
        entry.0 += 1;
        entry.1 += r.dias_cedula as i32;
        entry.2 += if r.id_registro_obra.is_some() { r.dias_obra as i32 } else { 0 };
        entry.3 += r.cf;
        entry.4 += r.patronal;
        entry.5 += r.obrera;
        entry.6 += r.subtotal;
    }

    let mut totales_mes_vec = Vec::new();
    for ((_anio, _m_num, p_str), (count, d_ced, d_obr, cf, pat, obr, sub)) in mes_totales_map {
        totales_mes_vec.push(ReporteMesTotalItem {
            mes_label: p_str.into(),
            empleados_count: count as i32,
            dias_cedula: d_ced,
            dias_obra: d_obr,
            cf_str: format_curr(cf).into(),
            patronal_str: format_curr(pat).into(),
            obrera_str: format_curr(obr).into(),
            subtotal_str: format_curr(sub).into(),
        });
    }
    app_data.set_reporte_totales_por_mes(ModelRc::new(VecModel::from(totales_mes_vec)));

    // 9. Guarderías por Registro de Obra creado por el usuario (Tope 18%)
    let filter_obra_id = if state.filter_obra_idx > 0 && state.filter_obra_idx <= state.obras_options.len() {
        Some(state.obras_options[state.filter_obra_idx - 1].id)
    } else {
        None
    };

    let target_rows_for_kpis = if state.filtered_rows.is_empty() {
        &state.all_rows
    } else {
        &state.filtered_rows
    };
    let kpis = compute_guarderias_kpis(target_rows_for_kpis, &state.obras_options, filter_obra_id);
    let guarderias_vec: Vec<ReporteGuarderiaObraItem> = kpis.into_iter().map(|k| {
        ReporteGuarderiaObraItem {
            id_obra: k.id_obra.to_string().into(),
            obra_numero: k.obra_numero.into(),
            obra_label: k.obra_label.into(),
            registros_patronales_str: k.registros_patronales_str.into(),
            total_gps: k.total_gps as f32,
            total_gps_str: format_curr(k.total_gps).into(),
            valor_guarderias: k.valor_guarderias as f32,
            valor_guarderias_str: format_curr(k.valor_guarderias).into(),
            monto_obra: k.monto_obra as f32,
            monto_obra_str: if k.sin_monto { "Sin monto (N/D)".into() } else { format_curr(k.monto_obra).into() },
            limite_18_obra: k.limite_18_obra as f32,
            limite_18_obra_str: if k.sin_monto { "N/D".into() } else { format_curr(k.limite_18_obra).into() },
            supera_18: k.supera_18,
            sin_monto: k.sin_monto,
            empleados_count: k.empleados_count as i32,
        }
    }).collect();
    app_data.set_reporte_guarderias_obras(ModelRc::new(VecModel::from(guarderias_vec)));

    // Sincronizar estado del filtro multi-selección de empleados únicos
    sync_unique_empleados_to_ui(state, &app_data);

    // Pestaña "Asignación por empleado"
    crate::asignacion_view_logic::render_asignacion_ui(ui, state);
    // Pestaña "Asignación por obra"
    crate::asignacion_obra_logic::render_asignacion_obra_ui(ui, state);
}

/// Carga el reporte de la revisión. Solo sincroniza con las cédulas si `sincronizar` es true.
/// Sin sincronización completa, reevalúa antes el universo de la revisión (meses de los Registros de Obra).
/// Devuelve el número de filas sincronizadas (0 si no se sincronizó o falló).
pub fn sync_and_load_reporte_data(
    ui: &MainWindow,
    pool_opt: &Option<Arc<DbPool>>,
    session_arc: &Arc<Mutex<ReporteSessionState>>,
    revision_id_str: &str,
    sincronizar: bool,
) -> Option<usize> {
    let pool = pool_opt.as_ref()?;

    let rev_uuid = match Uuid::parse_str(revision_id_str) {
        Ok(u) => u,
        Err(_) => return None,
    };

    let mut client = match pool.get() {
        Ok(c) => c,
        Err(e) => {
            log::error!("Error obteniendo conexión a BD para reporte: {}", e);
            return None;
        }
    };

    // 1. Sincronizar liquidaciones hacia tablas de reportes (solo bajo solicitud explícita)
    // None = la sincronización falló (los datos se cargan igualmente); Some(n) = filas nuevas
    let filas_sincronizadas: Option<usize> = if sincronizar {
        match sync_reportes_liquidaciones_for_revision(&mut client, rev_uuid) {
            Ok(c) => {
                log::info!("Sincronizadas {} filas de reporte liquidaciones", c);
                Some(c)
            }
            Err(e) => {
                log::error!("Error sincronizando reporte liquidaciones: {}", e);
                None
            }
        }
    } else {
        // Sin sincronización completa: reevaluar ACTIVO/FUERA_PERIODO según los Registros de Obra actuales.
        // Un fallo no aborta la carga de la vista.
        match crate::db::reporte_liquidaciones::reevaluar_universo_revision(&mut client, rev_uuid) {
            Ok((fuera, activos)) => {
                if fuera > 0 || activos > 0 {
                    log::info!(
                        "Universo reevaluado: {} pasaron a fuera de periodo, {} regresaron",
                        fuera,
                        activos
                    );
                }
            }
            Err(e) => {
                if e.contains("SOLO_LECTURA") {
                    log::warn!("Revisión en solo lectura; se omite reevaluación de universo: {}", e);
                } else {
                    log::error!("Error reevaluando universo de la revisión: {}", e);
                }
            }
        }
        Some(0)
    };

    // 2. Consultar filas primero (puede ejecutar auto-sincronización de cédulas faltantes en el universo)
    // y luego cargar las obras en paralelo ya con el estado consistente en BD.
    let rows_res = fetch_reporte_liquidaciones(&mut client, rev_uuid);

    let (obras_res, all_obras_res) = std::thread::scope(|s| {
        let pool_ref2 = pool.clone();
        let pool_ref3 = pool.clone();

        let h2 = s.spawn(move || {
            let mut c = pool_ref2.get().map_err(|e| format!("Conexión pool: {}", e))?;
            fetch_obras_for_revision(&mut c, rev_uuid)
        });
        let h3 = s.spawn(move || {
            let mut c = pool_ref3.get().map_err(|e| format!("Conexión pool: {}", e))?;
            fetch_all_obras_for_revision(&mut c, rev_uuid)
        });

        (h2.join().unwrap(), h3.join().unwrap())
    });

    let rows = match rows_res {
        Ok(r) => r,
        Err(e) => {
            log::error!("Error cargando filas de reporte: {}", e);
            Vec::new()
        }
    };

    // fetch_reporte_liquidaciones ya devuelve solo filas ACTIVO dentro del universo de la revisión;
    // este filtro es únicamente una salvaguarda.
    let rows: Vec<_> = rows.into_iter().filter(|r| r.estado == "ACTIVO").collect();

    let obras = match obras_res {
        Ok(o) => o,
        Err(e) => {
            log::error!("Error cargando obras para reporte: {}", e);
            Vec::new()
        }
    };

    // Conservar en obras_options todos los registros de obras creados por el usuario (creado_usuario = true)
    let mut obras: Vec<crate::db::reporte_liquidaciones::ObraOptionDb> = obras
        .into_iter()
        .filter(|o| o.creado_usuario)
        .collect();

    let mut all_obras = match all_obras_res {
        Ok(o) => o,
        Err(e) => {
            log::error!("Error cargando todas las obras para reporte: {}", e);
            Vec::new()
        }
    };
    for r in &rows {
        if let Some(oid) = r.id_registro_obra {
            if !all_obras.iter().any(|o| o.id == oid) {
                all_obras.push(crate::db::reporte_liquidaciones::ObraOptionDb {
                    id: oid,
                    numero: r.obra_numero.clone(),
                    tipo_obra: String::new(),
                    fecha_inicio: None,
                    fecha_fin: None,
                    label: if !r.obra_label.is_empty() { r.obra_label.clone() } else { r.obra_numero.clone() },
                    creado_usuario: r.obra_creado_usuario,
                    monto: 0.0,
                });
            }
        }
    }

    // Incorporar cualquier obra creada por el usuario o vinculada en filas que provenga de all_obras
    for o in &all_obras {
        if (o.creado_usuario || rows.iter().any(|r| r.id_registro_obra == Some(o.id)))
            && !obras.iter().any(|existing| existing.id == o.id)
        {
            obras.push(o.clone());
        }
    }

    // 3. Obtener periodos únicos ordenados cronológicamente
    let mut periodos_map: std::collections::BTreeMap<(i16, u32), (String, usize)> = std::collections::BTreeMap::new();
    for r in &rows {
        let m_num = if (1..=12).contains(&r.mes_periodo_int) {
            r.mes_periodo_int as u32
        } else {
            month_to_num(&r.mes_periodo)
        };
        let entry = periodos_map.entry((r.anio_periodo, m_num)).or_insert_with(|| (r.periodo_str.clone(), 0));
        entry.1 += 1;
    }
    let mut periodo_options = vec![format!("Todos los meses ({})", rows.len())];
    let mut periodo_values = vec!["".to_string()];
    for (_, (p_str, count)) in periodos_map {
        periodo_options.push(format!("{} ({})", p_str, count));
        periodo_values.push(p_str);
    }

    let app_data = ui.global::<AppData>();
    let client_name = app_data.get_selected_cliente_nombre().to_string();
    let rp_name = app_data.get_selected_rp_registro().to_string();
    let rev_name = app_data.get_selected_revision_nombre().to_string();
    let rev_folio = app_data.get_selected_revision_folio().to_string();
    // 4. Calcular diagnóstico de meses requeridos de los ROs vs disponibles para warning
    let diag = crate::db::reporte_liquidaciones::check_missing_cedulas_for_revision(
        &mut client,
        rev_uuid,
    ).unwrap_or_default();

    let missing_slint: Vec<SharedString> = diag
        .missing_periods
        .iter()
        .map(|s| SharedString::from(s.as_str()))
        .collect();

    let inconsistencias_slint: Vec<InconsistenciaDetalle> = diag
        .inconsistencias
        .iter()
        .map(|it| InconsistenciaDetalle {
            periodo: SharedString::from(it.periodo.as_str()),
            mes_anio: SharedString::from(it.mes_anio.as_str()),
            obras_vinculadas: SharedString::from(it.obras_vinculadas.as_str()),
            obras_count: it.obras_count as i32,
        })
        .collect();

    app_data.set_reporte_has_missing_cedulas_warning(diag.has_missing);
    app_data.set_reporte_missing_cedulas_msg(SharedString::from(diag.summary_msg));
    app_data.set_reporte_missing_cedulas_reason(SharedString::from(diag.reason_msg));
    app_data.set_reporte_missing_cedulas_meses(ModelRc::new(VecModel::from(missing_slint)));
    app_data.set_reporte_inconsistencias_detalles(ModelRc::new(VecModel::from(inconsistencias_slint)));
    if !diag.has_missing {
        app_data.set_reporte_show_missing_cedulas_details(false);
    }

    app_data.set_reporte_estado_options(ModelRc::new(VecModel::from(vec![
        SharedString::from("Todos"),
        SharedString::from("Asignados"),
        SharedString::from("Sin Asignar (Pendiente)"),
    ])));

    // Estado vacío: sin Registros de Obra del usuario con fechas no hay meses en el universo del reporte
    let sin_ro = match crate::db::reporte_liquidaciones::revision_tiene_ro_usuario(&mut client, rev_uuid) {
        Ok(tiene) => !tiene,
        Err(e) => {
            log::error!("Error verificando Registros de Obra de la revisión: {}", e);
            false
        }
    };
    app_data.set_reporte_sin_ro(sin_ro);

    // 4. Actualizar estado de sesión
    {
        let mut state = session_arc.lock().unwrap();
        state.current_revision_id = Some(revision_id_str.to_string());
        state.cliente_nombre = client_name;
        state.rp_registro = rp_name;
        state.revision_nombre = rev_name;
        state.revision_folio = rev_folio;
        state.all_rows = rows;
        state.obras_options = obras;
        state.all_obras_options = all_obras;
        state.periodo_options = periodo_options;
        state.periodo_values = periodo_values;
        state.selected_ids.clear();
        state.current_page = 1;
        state.page_size = 100;
        state.search_query.clear();
        state.filter_obra_idx = 0;
        state.filter_periodo_idx = 0;
        state.filter_estado_idx = 0;
        state.filter_solo_discrepancias = false;

        // Reset del filtro avanzado y de su modal
        state.filtro = FiltroAvanzado::default();
        state.filtro_activo = false;
        state.filtro_aplicado_seleccion = false;
        state.filtro_borrador = FiltroAvanzado::default();
        state.filtro_modo_general = true;
        state.filtro_alcance_empleados.clear();
        state.filtro_busqueda_emp.clear();

        state.selected_unique_emp_ids.clear();
        state.unique_emp_search_query.clear();

        ui.global::<AppData>().set_show_reporte_sort_modal(false);
        ui.global::<AppData>().set_show_reporte_emp_modal(false);

        update_unique_empleados_catalog(&mut state, &ui.global::<AppData>());
        apply_reporte_filtering(&mut state);
        render_reporte_ui(ui, &state);
    }

    // «Deshacer» siempre corresponde a la revisión que se acaba de cargar.
    let ultimo = crate::db::bitacora_reportes::ultimo_lote_revision(&mut client, rev_uuid).unwrap_or_else(|e| {
        log::error!("Consulta del último cambio de la revisión: {e}");
        None
    });
    app_data.set_asig_puede_deshacer(ultimo.is_some());
    app_data.set_asig_ultimo_cambio(
        ultimo
            .map(|(_, accion)| crate::db::bitacora_reportes::nombre_accion(&accion).to_string())
            .unwrap_or_default()
            .into(),
    );

    // Tras renderizar, avisa a la vista (Slint) para devolver el foco a su FocusScope y que
    // los atajos sigan funcionando después de la recarga.
    let ad = ui.global::<AppData>();
    ad.set_reporte_focus_restaurar(ad.get_reporte_focus_restaurar().wrapping_add(1));

    filas_sincronizadas
}

pub fn refresh_sua_modal_ui(app_data: &AppData, state: &ReporteSessionState) {
    let mut sua_obras_vec = Vec::with_capacity(state.all_obras_options.len() + 1);
    let mut selected_count = 0;

    // 1. Opción para trabajadores sin obra asignada
    let mut unassigned_emp_ids = HashSet::new();
    for r in &state.all_rows {
        if r.id_registro_obra.is_none() {
            unassigned_emp_ids.insert(r.id_empleado);
        }
    }
    if state.sua_include_unassigned {
        selected_count += 1;
    }
    sua_obras_vec.push(ReporteSuaObraItem {
        id: "__SIN_OBRA__".into(),
        numero: "Sin Asignar (Sin Obra)".into(),
        tipo_obra: "Liquidaciones sin obra".into(),
        vigencia: "Trabajadores permanentes / sin obra".into(),
        selected: state.sua_include_unassigned,
        creado_usuario: false,
        empleados_count: unassigned_emp_ids.len() as i32,
    });

    // 2. Obras registradas (todas las obras creadas y no creadas por el usuario)
    for o in &state.all_obras_options {
        let is_selected = state.sua_selected_obra_ids.contains(&o.id);
        if is_selected {
            selected_count += 1;
        }
        let fi_str = o.fecha_inicio.map(|d| d.format("%d/%m/%Y").to_string()).unwrap_or_else(|| "--/--/----".to_string());
        let ff_str = o.fecha_fin.map(|d| d.format("%d/%m/%Y").to_string()).unwrap_or_else(|| "--/--/----".to_string());
        let vigencia = format!("{} al {}", fi_str, ff_str);

        let mut emp_ids_in_obra = HashSet::new();
        for r in &state.all_rows {
            if r.id_registro_obra == Some(o.id) {
                emp_ids_in_obra.insert(r.id_empleado);
            }
        }

        sua_obras_vec.push(ReporteSuaObraItem {
            id: o.id.to_string().into(),
            numero: o.numero.clone().into(),
            tipo_obra: o.tipo_obra.clone().into(),
            vigencia: vigencia.into(),
            selected: is_selected,
            creado_usuario: o.creado_usuario,
            empleados_count: emp_ids_in_obra.len() as i32,
        });
    }

    let mut filtered_workers = HashSet::new();
    for r in &state.all_rows {
        if let Some(oid) = r.id_registro_obra {
            if state.sua_selected_obra_ids.contains(&oid) {
                filtered_workers.insert(r.id_empleado);
            }
        } else if state.sua_include_unassigned {
            filtered_workers.insert(r.id_empleado);
        }
    }

    app_data.set_reporte_sua_obras(ModelRc::new(VecModel::from(sua_obras_vec)));
    app_data.set_reporte_sua_selected_count(selected_count);
    app_data.set_reporte_sua_total_empleados_filtrados(filtered_workers.len() as i32);
}

/// Copia plana del estado que usan las exportaciones de Excel, sin tipos de UI, para poder
/// generarlas en un hilo de fondo.
#[derive(Clone)]
struct ContextoEntregable {
    revision_id: Option<Uuid>,
    cliente_nombre: String,
    rp_registro: String,
    revision_nombre: String,
    all_rows: Vec<ReporteLiquidacionRowDb>,
    filtered_rows: Vec<ReporteLiquidacionRowDb>,
    obras_options: Vec<ObraOptionDb>,
    /// Obra elegida en el filtro de la vista; solo afecta a los KPIs del borrador.
    filter_obra_id: Option<Uuid>,
    /// `true` cuando la vista muestra menos filas que las activas.
    hay_filtros: bool,
}

impl ContextoEntregable {
    fn desde_estado(state: &ReporteSessionState) -> Self {
        let filter_obra_id = if state.filter_obra_idx > 0 && state.filter_obra_idx <= state.obras_options.len() {
            Some(state.obras_options[state.filter_obra_idx - 1].id)
        } else {
            None
        };
        Self {
            revision_id: revision_activa(state),
            cliente_nombre: state.cliente_nombre.clone(),
            rp_registro: state.rp_registro.clone(),
            revision_nombre: state.revision_nombre.clone(),
            all_rows: state.all_rows.clone(),
            filtered_rows: state.filtered_rows.clone(),
            obras_options: state.obras_options.clone(),
            filter_obra_id,
            hay_filtros: state.filtered_rows.len() != state.all_rows.len(),
        }
    }
}

/// Revisión seleccionada en la sesión, si su identificador es un UUID válido.
fn revision_activa(state: &ReporteSessionState) -> Option<Uuid> {
    state.current_revision_id.as_deref().and_then(|s| Uuid::parse_str(s).ok())
}

/// Carpeta donde se generan los Excel: los temporales protegidos del perfil (8.4). La copia para entregar se
/// guarda con "Guardar como" ([`ofrecer_guardar`]); el entregable registrado queda además en la bóveda cifrada.
fn directorio_salida() -> PathBuf {
    crate::temporales::subdir("entregables")
}

/// Convierte un texto en fragmento seguro para nombres de archivo; usa `vacio` si no queda nada.
fn fragmento_nombre(texto: &str, vacio: &str) -> String {
    let limpio: String = texto
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | ' ' => '_',
            otro if otro.is_control() => '_',
            otro => otro,
        })
        .collect();
    let recortado = limpio.trim_matches('_');
    if recortado.is_empty() {
        vacio.to_string()
    } else {
        recortado.to_string()
    }
}

/// Nombre del Excel: `<prefijo>Reporte_Liquidaciones_<folio>_<fecha>.xlsx`.
fn nombre_archivo_excel(prefijo: &str, folio: &str, fecha: &str) -> String {
    format!(
        "{prefijo}Reporte_Liquidaciones_{}_{fecha}.xlsx",
        fragmento_nombre(folio, "REVISION")
    )
}

/// Marca de tiempo local para los nombres de archivo.
fn marca_tiempo() -> String {
    chrono::Local::now().format("%Y%m%d_%H%M%S").to_string()
}

/// Texto de resumen de la verificación previa al entregable.
fn formato_resumen(r: &ResumenEntregable) -> String {
    format!(
        "{} filas activas · {} empleados · {} empleado-mes · Subtotal {}",
        r.filas,
        r.empleados,
        r.empleado_mes,
        format_curr(r.total_subtotal)
    )
}

/// Resumen breve de una versión del historial, a partir del JSON guardado con la exportación.
fn resumen_historial(resumen: Option<&serde_json::Value>) -> String {
    let Some(j) = resumen else {
        return String::new();
    };
    let filas = j.get("filas").and_then(|v| v.as_u64());
    let subtotal = j.get("total_subtotal").and_then(|v| v.as_f64());
    match (filas, subtotal) {
        (Some(f), Some(s)) => format!("{f} filas · Subtotal {}", format_curr(s)),
        (Some(f), None) => format!("{f} filas"),
        (None, Some(s)) => format!("Subtotal {}", format_curr(s)),
        (None, None) => String::new(),
    }
}

/// Primeros 12 caracteres del hash SHA-256, para mostrar en pantalla.
fn hash_corto(hash: &str) -> String {
    hash.chars().take(12).collect()
}

/// Código de severidad que consume la UI: 0 bloqueante, 1 advertencia, 2 informativo.
fn codigo_severidad(s: &Severidad) -> i32 {
    match s {
        Severidad::Bloqueante => 0,
        Severidad::Advertencia => 1,
        Severidad::Info => 2,
    }
}

/// Convierte la lista de verificación al modelo de la UI.
fn modelo_puntos(lista: &ListaVerificacion) -> ModelRc<EntregablePunto> {
    let puntos: Vec<EntregablePunto> = lista
        .puntos
        .iter()
        .map(|p| EntregablePunto {
            severidad: codigo_severidad(&p.severidad),
            titulo: p.titulo.as_str().into(),
            detalle: p.detalle.as_str().into(),
        })
        .collect();
    ModelRc::new(VecModel::from(puntos))
}

/// Mensaje al cancelar "Guardar como...". Si el Excel corresponde a una versión ya registrada, aclara que
/// quedó en "Entregables" y se puede descargar desde el historial sin generar otra.
fn mensaje_guardado_cancelado(version_registrada: Option<i32>) -> String {
    match version_registrada {
        Some(v) => format!(
            "No se guardó la copia local. La versión v{v} ya quedó guardada en \"Entregables\" y se puede descargar desde el historial sin generar otra."
        ),
        None => "No se guardó una copia del Excel.".to_string(),
    }
}

/// Mensaje cuando falla la escritura de "Guardar como...". Empieza con "Error" para que el toast se muestre
/// como error aunque el aviso mencione que la versión ya quedó guardada.
fn mensaje_error_guardado(error: &str, version_registrada: Option<i32>) -> String {
    match version_registrada {
        Some(v) => format!(
            "Error al guardar la copia ({error}). La versión v{v} ya quedó guardada en \"Entregables\" y se puede descargar desde el historial sin generar otra."
        ),
        None => format!("Error al guardar el Excel: {error}"),
    }
}

/// Aplica el resultado de [`crate::temporales::guardar_como`]: borra el temporal solo si se guardó o se canceló
/// (si la escritura falló, el temporal se conserva) y devuelve la ruta destino y el aviso para el usuario.
fn aplicar_resultado_guardado(
    ruta: &Path,
    resultado: Result<Option<PathBuf>, String>,
    version_registrada: Option<i32>,
) -> (Option<PathBuf>, String) {
    match resultado {
        Ok(Some(destino)) => {
            let _ = std::fs::remove_file(ruta);
            let msg = match version_registrada {
                Some(v) => format!("Entregable v{v} guardado en: {}", destino.display()),
                None => format!("Excel guardado en: {}", destino.display()),
            };
            (Some(destino), msg)
        }
        Ok(None) => {
            let _ = std::fs::remove_file(ruta);
            (None, mensaje_guardado_cancelado(version_registrada))
        }
        Err(e) => {
            log::error!("{e}");
            (None, mensaje_error_guardado(&e, version_registrada))
        }
    }
}

/// "Guardar como..." del Excel generado en los temporales; si el usuario lo guarda, abre la carpeta elegida.
/// No borra `ruta` si falla la escritura.
fn ofrecer_guardar(ui: &MainWindow, ruta: &Path, titulo: &str, version_registrada: Option<i32>) {
    let resultado = crate::temporales::guardar_como(ruta, titulo, crate::temporales::FILTRO_EXCEL);
    let (destino, mensaje) = aplicar_resultado_guardado(ruta, resultado, version_registrada);
    crate::show_toast_message(ui, &mensaje);
    if let Some(carpeta) = destino.as_deref().and_then(Path::parent) {
        crate::open_folder_in_os(carpeta);
    }
}

/// Genera el Excel en `out_file`. El borrador usa todas las filas activas, o solo la vista filtrada
/// si `solo_vista_filtrada` está activo; el entregable siempre usa todas las filas activas.
fn generar_excel(
    ctx: &ContextoEntregable,
    meta: &ReporteFinalHeaderMeta,
    modo: ModoEntregable,
    out_file: &Path,
) -> Result<(), String> {
    let valid_user_obra_ids: HashSet<Uuid> = ctx
        .obras_options
        .iter()
        .filter(|o| o.creado_usuario)
        .map(|o| o.id)
        .collect();
    let (filas, filtro_obra) = match modo {
        ModoEntregable::Borrador { solo_vista_filtrada: true } => {
            (ctx.filtered_rows.as_slice(), ctx.filter_obra_id)
        }
        ModoEntregable::Borrador { solo_vista_filtrada: false } => (ctx.all_rows.as_slice(), None),
        ModoEntregable::Entregable { .. } => (ctx.all_rows.as_slice(), None),
    };
    let guarderias_kpis = compute_guarderias_kpis(filas, &ctx.obras_options, filtro_obra);
    export_reporte_liquidaciones_to_excel(
        filas,
        &ctx.all_rows,
        Some(&valid_user_obra_ids),
        &guarderias_kpis,
        out_file,
        &meta.cliente_nombre,
        &meta.rp_registro,
        &meta.revision_folio,
        meta,
        modo,
    )
    .map_err(|e| format!("Error exportando Excel: {e}"))
}

/// Resultado de un entregable generado, guardado en la bóveda y registrado.
struct EntregableGenerado {
    ruta: PathBuf,
    version: i32,
    hash: String,
}

/// Obtiene la lista de verificación y la siguiente versión XLSX de la revisión activa.
fn preparar_verificacion(
    pool: &DbPool,
    ctx: &ContextoEntregable,
) -> Result<(ListaVerificacion, i32), String> {
    let rev = ctx
        .revision_id
        .ok_or_else(|| "No hay una revisión activa seleccionada.".to_string())?;
    let mut client = pool
        .get()
        .map_err(|e| format!("conexión a la base de datos: {e}"))?;
    let meta = fetch_reporte_header_meta(&mut client, rev)?;
    let lista = evaluar_lista_verificacion(&meta, &ctx.all_rows, &ctx.obras_options, ctx.hay_filtros);
    let version = siguiente_version(&mut client, rev, "XLSX")?;
    Ok((lista, version))
}

/// Genera el Excel de trabajo (borrador) en la carpeta de salida. No sube ni registra nada.
/// Nunca se bloquea: `solo_vista_filtrada` decide si incluye solo la vista filtrada o todas las filas activas.
fn generar_borrador(
    pool: &DbPool,
    ctx: &ContextoEntregable,
    solo_vista_filtrada: bool,
) -> Result<PathBuf, String> {
    let rev = ctx
        .revision_id
        .ok_or_else(|| "No hay una revisión activa seleccionada.".to_string())?;
    let mut client = pool
        .get()
        .map_err(|e| format!("conexión a la base de datos: {e}"))?;
    // El borrador se permite con encabezado incompleto: el Excel muestra "[FALTA: ...]" en los huecos.
    let meta = fetch_reporte_header_meta(&mut client, rev)?;
    let ruta = directorio_salida().join(nombre_archivo_excel(
        "BORRADOR_",
        &meta.revision_folio,
        &marca_tiempo(),
    ));
    generar_excel(ctx, &meta, ModoEntregable::Borrador { solo_vista_filtrada }, &ruta)?;
    Ok(ruta)
}

/// Genera la versión `version_esperada` del entregable con todas las filas activas, la guarda en la bóveda
/// y registra su hash. El registro solo ocurre si la subida fue correcta.
fn generar_entregable(
    pool: &DbPool,
    ctx: &ContextoEntregable,
    version_esperada: i32,
) -> Result<EntregableGenerado, String> {
    let rev = ctx
        .revision_id
        .ok_or_else(|| "No hay una revisión activa seleccionada.".to_string())?;
    let mut client = pool
        .get()
        .map_err(|e| format!("conexión a la base de datos: {e}"))?;
    let meta = fetch_reporte_header_meta(&mut client, rev)?;
    // Los campos faltantes del encabezado bloquean vía evaluar_lista_verificacion (criterio único).
    let lista = evaluar_lista_verificacion(&meta, &ctx.all_rows, &ctx.obras_options, ctx.hay_filtros);
    if !lista.puede_entregar {
        return Err("La verificación ya no permite entregar; revísala de nuevo.".to_string());
    }
    let version = siguiente_version(&mut client, rev, "XLSX")?;
    if version != version_esperada {
        return Err(format!(
            "La versión cambió (ahora corresponde v{version}); revisa la verificación de nuevo."
        ));
    }

    let nombre = nombre_archivo_excel(&format!("v{version}_"), &meta.revision_folio, &marca_tiempo());
    let ruta = directorio_salida().join(&nombre);
    generar_excel(ctx, &meta, ModoEntregable::Entregable { version }, &ruta)?;

    let bytes = std::fs::read(&ruta)
        .map_err(|e| format!("No se pudo leer el archivo generado ({}): {e}", ruta.display()))?;
    let hash = sha256_hex(&bytes);
    let clave = upload_file_to_rustfs(
        &ctx.cliente_nombre,
        &ctx.rp_registro,
        &ctx.revision_nombre,
        "Entregables",
        &nombre,
        &bytes,
    )
    .map_err(|e| {
        format!(
            "El archivo se generó, pero no se pudo guardar en la bóveda ({e}); la versión no quedó registrada."
        )
    })?;
    registrar_exportacion(
        &mut client,
        rev,
        "XLSX",
        version,
        &hash,
        &clave,
        &resumen_json(&lista),
    )
    .map_err(|e| {
        format!(
            "El archivo se generó y se guardó en la bóveda, pero no se pudo registrar la versión: {e}"
        )
    })?;

    Ok(EntregableGenerado { ruta, version, hash })
}

/// Lee una versión de la bóveda (la baja del servidor si aún no está en este equipo), la escribe en los
/// temporales y compara su hash con el registrado. Devuelve la ruta y si el hash coincide.
fn descargar_version(info: &ExportacionInfo) -> Result<(PathBuf, bool), String> {
    let bytes = download_rustfs_file(&info.rustfs_key)?;
    let coincide = sha256_hex(&bytes).eq_ignore_ascii_case(&info.sha256);
    let nombre = info
        .rustfs_key
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("entregable.xlsx");
    let ruta = directorio_salida().join(nombre);
    std::fs::write(&ruta, &bytes)
        .map_err(|e| format!("No se pudo guardar el archivo descargado: {e}"))?;
    Ok((ruta, coincide))
}

pub fn wire_reporte_liquidaciones_callbacks(
    main_window: &MainWindow,
    db_pool: Option<Arc<DbPool>>,
    reporte_session: Arc<Mutex<ReporteSessionState>>,
) {
    let app_logic = main_window.global::<AppLogic>();

    let edit_modal_sel_model: Rc<RefCell<Option<Rc<VecModel<ReporteEditObraItem>>>>> = Rc::new(RefCell::new(None));
    let edit_modal_cat_model: Rc<RefCell<Option<Rc<VecModel<ReporteEditObraItem>>>>> = Rc::new(RefCell::new(None));

    // 1. Abrir vista de Reporte Liquidaciones
    {
        let ui_weak = main_window.as_weak();
        let pool_clone = db_pool.clone();
        let session_clone = reporte_session.clone();
        app_logic.on_open_reporte_liquidaciones(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let app_data = ui.global::<AppData>();
                let rev_id = app_data.get_selected_revision_id().to_string();
                // El reporte siempre trabaja sobre una revisión seleccionada (nunca sobre el registro patronal)
                let target_id = rev_id.trim().to_string();
                crate::app_logger::log_ui_action(
                    "Reporte Liquidaciones",
                    "Navegación",
                    "Botón Abrir Reporte",
                    "Abrir vista de Reporte Liquidaciones",
                    &format!("target_id={}", target_id),
                );
                if target_id.is_empty() {
                    crate::app_logger::log_ui_error(
                        "Reporte Liquidaciones",
                        "Navegación",
                        "Validación",
                        "No hay revisión seleccionada",
                    );
                    // Sin revisión: se ofrece elegirla desde Revisiones (o Clientes si no hay Registro Patronal)
                    // y al elegirla se abre el reporte (ver navegacion_logic)
                    let rp_id = app_data.get_selected_rp_id().to_string();
                    if rp_id.trim().is_empty() {
                        let cliente_id = app_data.get_selected_cliente_id().to_string();
                        app_data.set_current_view(if cliente_id.trim().is_empty() { 1 } else { 2 });
                        crate::show_toast_message(&ui, "Selecciona un Registro Patronal y una revisión para ver el Reporte de Liquidaciones.");
                    } else {
                        crate::navegacion_logic::marcar_reporte_pendiente();
                        app_data.set_current_view(3);
                        crate::show_toast_message(&ui, "Elige la revisión cuyo Reporte de Liquidaciones quieres ver.");
                    }
                    return;
                }
                app_data.set_reporte_liquidaciones_access_allowed(true);
                app_data.set_current_view(7);
                sync_and_load_reporte_data(&ui, &pool_clone, &session_clone, &target_id, false);
            }
        });
    }

    // 2. Recargar reporte
    {
        let ui_weak = main_window.as_weak();
        let pool_clone = db_pool.clone();
        let session_clone = reporte_session.clone();
        app_logic.on_reload_reporte_liquidaciones(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let app_data = ui.global::<AppData>();
                let rev_id = app_data.get_selected_revision_id().to_string();
                // El reporte siempre trabaja sobre una revisión seleccionada (nunca sobre el registro patronal)
                let target_id = rev_id.trim().to_string();
                crate::app_logger::log_ui_action(
                    "Reporte Liquidaciones",
                    "Barra Superior",
                    "Botón Recargar",
                    "Recargar datos del reporte",
                    &format!("target_id={}", target_id),
                );
                if target_id.is_empty() {
                    crate::show_toast_message(&ui, "Selecciona primero una revisión para ver el Reporte de Liquidaciones.");
                    return;
                }
                let Ok(target_uuid) = Uuid::parse_str(&target_id) else {
                    crate::show_toast_message(&ui, "Seleccione una revisión antes de sincronizar.");
                    return;
                };
                let Some(pool) = pool_clone.clone() else {
                    crate::show_toast_message(&ui, "Sin conexión a la base de datos.");
                    return;
                };
                let pool_recarga = pool_clone.clone();
                let session_recarga = session_clone.clone();
                // La sincronización corre en segundo plano con capa de avance; la recarga de la vista,
                // al terminar, en el hilo de la interfaz.
                crate::operacion_ui::ejecutar_con_avance(
                    &ui,
                    "Sincronizando con las cédulas…",
                    "Incorporando cédulas nuevas y recalculando el prorrateo. Las ediciones del analista se conservan.",
                    move || -> Result<usize, String> {
                        let mut client = pool.get().map_err(|e| format!("conexión a la base de datos: {e}"))?;
                        sync_reportes_liquidaciones_for_revision(&mut client, target_uuid)
                    },
                    move |ui, resultado| {
                        sync_and_load_reporte_data(ui, &pool_recarga, &session_recarga, &target_id, false);
                        let mensaje = match resultado {
                            Ok(filas_nuevas) => format!(
                                "Sincronizado con las cédulas: {} filas nuevas; las ediciones del analista se conservaron.",
                                filas_nuevas
                            ),
                            Err(e) => {
                                log::error!("Error sincronizando reporte liquidaciones: {}", e);
                                "No se pudo sincronizar con las cédulas (ver log). Se muestran los datos actuales sin cambios.".to_string()
                            }
                        };
                        crate::show_toast_message(ui, &mensaje);
                    },
                );
            }
        });
    }

    // 3. Filtrar búsqueda textual
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_filtrar_busqueda(move |query| {
            if let Some(ui) = ui_weak.upgrade() {
                crate::app_logger::log_ui_input(
                    "Reporte Liquidaciones",
                    "Filtros",
                    "Textbox Búsqueda",
                    "query",
                    &query,
                );
                let mut state = session_clone.lock().unwrap();
                state.search_query = query.to_string();
                apply_reporte_filtering(&mut state);
                render_reporte_ui(&ui, &state);
            }
        });
    }

    // 4. Filtrar por Registro de Obra
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_filtrar_obra(move |idx| {
            if let Some(ui) = ui_weak.upgrade() {
                crate::app_logger::log_ui_input(
                    "Reporte Liquidaciones",
                    "Filtros",
                    "Combobox Obra",
                    "filter_obra_idx",
                    &format!("{}", idx),
                );
                let mut state = session_clone.lock().unwrap();
                let target_idx = idx as usize;
                if state.filter_obra_idx == target_idx {
                    return;
                }
                state.filter_obra_idx = target_idx;
                apply_reporte_filtering(&mut state);
                render_reporte_ui(&ui, &state);
            }
        });
    }

    // 4.1. Seleccionar / Filtrar por Registro de Obra creado por el usuario desde la tarjeta interactiva
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_seleccionar_obra_usuario(move |obra_id_str| {
            if let Some(ui) = ui_weak.upgrade() {
                crate::app_logger::log_ui_input(
                    "Reporte Liquidaciones",
                    "Panel Obras Usuario",
                    "Tarjeta Obra Clic",
                    "obra_id",
                    &obra_id_str,
                );
                let mut state = session_clone.lock().unwrap();
                let obra_id_str = obra_id_str.to_string();
                if let Ok(target_uuid) = Uuid::parse_str(&obra_id_str) {
                    if let Some(pos) = state.obras_options.iter().position(|o| o.id == target_uuid) {
                        let target_idx = pos + 1; // 0 is "Todas las obras"
                        if state.filter_obra_idx == target_idx {
                            // Toggle off: volver a todas las obras
                            state.filter_obra_idx = 0;
                        } else {
                            state.filter_obra_idx = target_idx;
                        }
                        apply_reporte_filtering(&mut state);
                        render_reporte_ui(&ui, &state);
                    }
                }
            }
        });
    }

    // 5. Filtrar por Periodo
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_filtrar_periodo(move |idx| {
            if let Some(ui) = ui_weak.upgrade() {
                crate::app_logger::log_ui_input(
                    "Reporte Liquidaciones",
                    "Filtros",
                    "Combobox Periodo",
                    "filter_periodo_idx",
                    &format!("{}", idx),
                );
                let mut state = session_clone.lock().unwrap();
                state.filter_periodo_idx = idx as usize;
                apply_reporte_filtering(&mut state);
                render_reporte_ui(&ui, &state);
            }
        });
    }

    // 6. Filtrar por Estado
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_filtrar_estado(move |idx| {
            if let Some(ui) = ui_weak.upgrade() {
                crate::app_logger::log_ui_input(
                    "Reporte Liquidaciones",
                    "Filtros",
                    "Combobox Estado",
                    "filter_estado_idx",
                    &format!("{}", idx),
                );
                let mut state = session_clone.lock().unwrap();
                state.filter_estado_idx = idx as usize;
                apply_reporte_filtering(&mut state);
                render_reporte_ui(&ui, &state);
            }
        });
    }

    // 6b. Filtro rápido toggle: Solo discrepancias
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_toggle_solo_discrepancias(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut state = session_clone.lock().unwrap();
                state.filter_solo_discrepancias = !state.filter_solo_discrepancias;
                state.current_page = 1;
                apply_reporte_filtering(&mut state);
                render_reporte_ui(&ui, &state);
            }
        });
    }

    // 7. Cambiar página
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_cambiar_pagina(move |page| {
            if let Some(ui) = ui_weak.upgrade() {
                crate::app_logger::log_ui_action(
                    "Reporte Liquidaciones",
                    "Paginación",
                    "Botón Cambiar Página",
                    "Navegación de página",
                    &format!("nueva_pagina={}", page),
                );
                let mut state = session_clone.lock().unwrap();
                state.current_page = page.max(1) as usize;
                render_reporte_ui(&ui, &state);
            }
        });
    }

    // 8. Toggle selección de fila individual
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_toggle_select_row(move |id_str| {
            if let Some(ui) = ui_weak.upgrade() {
                crate::app_logger::log_ui_action(
                    "Reporte Liquidaciones",
                    "Tabla Principal",
                    "Fila",
                    "Toggle Selección Individual",
                    &format!("id={}", id_str),
                );
                if let Ok(id) = Uuid::parse_str(&id_str) {
                    let mut state = session_clone.lock().unwrap();
                    if let Some(r) = state.all_rows.iter().find(|row| row.id_reporte_liq == id) {
                        if r.clave.trim().eq_ignore_ascii_case("baja") {
                            crate::show_toast_message(&ui, "Los registros dados de baja están bloqueados para edición.");
                            return;
                        }
                    }
                    if state.selected_ids.contains(&id) {
                        state.selected_ids.remove(&id);
                    } else {
                        state.selected_ids.insert(id);
                    }
                    render_reporte_ui(&ui, &state);
                }
            }
        });
    }

    // 9. Toggle seleccionar todos los filtrados
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_toggle_select_all(move |select_all| {
            if let Some(ui) = ui_weak.upgrade() {
                crate::app_logger::log_ui_action(
                    "Reporte Liquidaciones",
                    "Tabla Principal",
                    "Checkbox Seleccionar Todo",
                    "Alternar Selección Masiva",
                    &format!("select_all={}", select_all),
                );
                let mut state = session_clone.lock().unwrap();
                if select_all {
                    let ids: Vec<Uuid> = state.filtered_rows.iter()
                        .filter(|r| !r.clave.trim().eq_ignore_ascii_case("baja"))
                        .map(|r| r.id_reporte_liq)
                        .collect();
                    for id in ids {
                        state.selected_ids.insert(id);
                    }
                } else {
                    state.selected_ids.clear();
                }
                render_reporte_ui(&ui, &state);
            }
        });
    }

    // 9.1. Limpiar todos los seleccionados
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_limpiar_seleccion(move || {
            if let Some(ui) = ui_weak.upgrade() {
                crate::app_logger::log_ui_action(
                    "Reporte Liquidaciones",
                    "Tabla Principal",
                    "Botón Limpiar Selección",
                    "Limpiar registros seleccionados",
                    "",
                );
                let mut state = session_clone.lock().unwrap();
                state.selected_ids.clear();
                render_reporte_ui(&ui, &state);
            }
        });
    }

    // 9.2. Alternar expansión de fila para ver detalles de movimientos del empleado
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_toggle_expand_row(move |id_str| {
            if let Some(ui) = ui_weak.upgrade() {
                if let Ok(id) = Uuid::parse_str(&id_str) {
                    let mut state = session_clone.lock().unwrap();
                    if state.expanded_row_id == Some(id) {
                        state.expanded_row_id = None;
                    } else {
                        state.expanded_row_id = Some(id);
                    }
                    render_reporte_ui(&ui, &state);
                }
            }
        });
    }

    // 10. Helper interno para abrir modal unificado
    let open_unified_modal = {
        let session_clone = reporte_session.clone();
        let sel_holder = edit_modal_sel_model.clone();
        let cat_holder = edit_modal_cat_model.clone();
        move |ui: &crate::MainWindow, id_str: &str| {
            let app_data = ui.global::<AppData>();
            let mut state = session_clone.lock().unwrap();

            if let Ok(id) = Uuid::parse_str(id_str) {
                // Si hay múltiples empleados seleccionados y el clic fue en uno de ellos, abrir modal masivo
                if state.selected_ids.len() > 1 && state.selected_ids.contains(&id) {
                    drop(state);
                    let app_logic = ui.global::<AppLogic>();
                    app_logic.invoke_reporte_open_batch_edit_modal();
                    return;
                }
                let maybe_r = state.all_rows.iter().find(|row| row.id_reporte_liq == id).cloned();
                if let Some(r) = maybe_r {
                    crate::app_logger::log_ui_event(
                        "Reporte Liquidaciones",
                        "Tabla",
                        "Click Botón Editar Fila (Abrir Modal)",
                        &format!("id_reporte_liq={}, trabajador={}, periodo={}", id_str, r.nombre_trabajador, r.periodo_str),
                    );

                    // Validación: No permitir editar registros con clave "Baja"
                    if r.clave.trim().eq_ignore_ascii_case("baja") {
                        crate::app_logger::log_ui_error(
                            "Reporte Liquidaciones",
                            "Modal Edición",
                            "Validación Clave Baja",
                            "No se puede editar un registro con clave 'Baja'",
                        );
                        crate::show_toast_message(&ui, "No se puede editar un registro con clave 'Baja'.");
                        return;
                    }

                    app_data.set_reporte_edit_row_id(id_str.into());
                    app_data.set_reporte_edit_worker_name(r.nombre_trabajador.clone().into());
                    app_data.set_reporte_edit_periodo(r.periodo_str.clone().into());

                    let (obra_id_str, obra_label_str) = if let Some(oid) = r.id_registro_obra {
                        (oid.to_string(), r.obra_label.clone())
                    } else {
                        (String::new(), "⚠️ Sin Asignar (Pendiente)".to_string())
                    };

                    app_data.set_reporte_edit_selected_obra_id(obra_id_str.into());
                    app_data.set_reporte_edit_selected_obra_label(obra_label_str.clone().into());
                    app_data.set_reporte_edit_search_query(obra_label_str.into());

                    let lic_val = r.lic;
                    let inc_val = r.inc;
                    let aus_val = r.aus;

                    let (obra_ini, obra_fin, vigencia_str) = if let Some(oid) = r.id_registro_obra {
                        state.obras_options.iter().find(|o| o.id == oid)
                            .map(|o| {
                                let v = match (o.fecha_inicio, o.fecha_fin) {
                                    (Some(ini), Some(fin)) => format!("Vigencia: {} al {}", ini.format("%d/%m/%Y"), fin.format("%d/%m/%Y")),
                                    (Some(ini), None) => format!("Inicio: {}", ini.format("%d/%m/%Y")),
                                    (None, Some(fin)) => format!("Fin: {}", fin.format("%d/%m/%Y")),
                                    (None, None) => "Sin vigencia registrada".to_string(),
                                };
                                (o.fecha_inicio, o.fecha_fin, v)
                            })
                            .unwrap_or((None, None, String::new()))
                    } else {
                        (None, None, String::new())
                    };

                    let movs = extract_all_employee_movements(
                        r.id_empleado,
                        &r.mes_periodo,
                        r.anio_periodo,
                        &r.clave,
                        r.fecha,
                        &state.all_rows,
                    );

                    let (dias_max, dias_obra_en_mes) = calculate_max_dias_obra_for_employee_movements(
                        r.dias_cedula,
                        lic_val,
                        inc_val,
                        aus_val,
                        &r.mes_periodo,
                        r.anio_periodo,
                        &r.periodo_str,
                        obra_ini,
                        obra_fin,
                        &movs,
                    );

                    app_data.set_reporte_edit_lic_info(if lic_val > 0.001 { format!("{:.0}", lic_val) } else { "0".to_string() }.into());
                    app_data.set_reporte_edit_inc_info(if inc_val > 0.001 { format!("{:.0}", inc_val) } else { "0".to_string() }.into());
                    app_data.set_reporte_edit_aus_info(if aus_val > 0.001 { format!("{:.0}", aus_val) } else { "0".to_string() }.into());
                    app_data.set_reporte_edit_dias_max(dias_max as i32);

                    let info_msg = if r.id_registro_obra.is_some() {
                        if let Err(e) = validate_obra_assignment_for_employee_movements(
                            obra_ini,
                            obra_fin,
                            &movs,
                            &r.mes_periodo,
                            r.anio_periodo,
                            &r.periodo_str,
                        ) {
                            format!("⚠️ {}. Límite asignable: 0 días", e)
                        } else if let Some(d_obra) = dias_obra_en_mes {
                            format!(
                                "📅 Días activos en este mes: {} días ({}) • Límite asignable: {} días",
                                d_obra, vigencia_str, dias_max
                            )
                        } else {
                            format!("📅 {} • Límite asignable: {} días", vigencia_str, dias_max)
                        }
                    } else {
                        "⚠️ Selecciona un registro de obra para vincular al trabajador.".to_string()
                    };
                    app_data.set_reporte_edit_obra_vigencia_info(info_msg.into());

                    app_data.set_reporte_edit_dias_cedula_val(r.dias_cedula.to_string().into());
                    let default_dias_obra = if r.id_registro_obra.is_some() {
                        if (r.dias_obra as i32) <= (dias_max as i32) {
                            (r.dias_obra as i32).max(0)
                        } else {
                            dias_max as i32
                        }
                    } else {
                        0
                    };
                    app_data.set_reporte_edit_dias_obra_val(default_dias_obra.to_string().into());

                    let (m_num, y_num) = parse_month_and_year(&r.mes_periodo, r.anio_periodo, &r.periodo_str).unwrap_or((1, 2024));
                    let days_in_month = crate::db::reporte_liquidaciones::get_month_date_range(m_num, y_num as i32).map(|(_, _, d)| d as i32).unwrap_or(30);
                    let sum_incidencias = (r.lic + r.inc + r.aus).round() as i32;

                    let mut sorted_obras = state.obras_options.clone();
                    sorted_obras.sort_by(|a, b| {
                        let a_act = calculate_obra_days_in_month(m_num, y_num, a.fecha_inicio, a.fecha_fin).map(|d| d > 0).unwrap_or(true);
                        let b_act = calculate_obra_days_in_month(m_num, y_num, b.fecha_inicio, b.fecha_fin).map(|d| d > 0).unwrap_or(true);
                        (b.creado_usuario, b_act, &a.numero).cmp(&(a.creado_usuario, a_act, &b.numero))
                    });

                    let mut obras_vec = Vec::with_capacity(sorted_obras.len());
                    for o in &sorted_obras {
                        let is_act = calculate_obra_days_in_month(m_num, y_num, o.fecha_inicio, o.fecha_fin).map(|d| d > 0).unwrap_or(true);
                        let tag = if o.creado_usuario {
                            if is_act { "⭐ [Usuario - Vigente] " } else { "⭐ [Usuario] " }
                        } else {
                            if is_act { "📁 [Cédula - Vigente] " } else { "📁 [Cédula] " }
                        };
                        obras_vec.push(ReporteObraItem {
                            id: o.id.to_string().into(),
                            numero: o.numero.clone().into(),
                            label: format!("{}{}", tag, o.label).into(),
                        });
                    }

                    // Fórmula estricta Tope Máximo Total = (Días del Mes según periodo) - (LIC + INC + AUS)
                    // Si dias_cedula es menor que el mes (ej. alta/baja intermedia), se respeta dias_cedula - incidencias
                    let cedula_days = r.dias_cedula as i32;
                    let total_disp = if cedula_days > 0 && cedula_days < days_in_month {
                        (cedula_days - sum_incidencias).max(0)
                    } else {
                        (days_in_month - sum_incidencias).max(0)
                    };
                    app_data.set_reporte_edit_total_disponibles(total_disp);

                    // Buscar todos los registros hermanos de la liquidación en este mes/periodo
                    let sibling_rows: Vec<ReporteLiquidacionRowDb> = state.all_rows.iter().filter(|x| {
                        x.id_parent_reporte_liq == r.id_parent_reporte_liq
                    }).cloned().collect();

                    let mut edit_obras = Vec::with_capacity(sorted_obras.len());
                    for o in &sorted_obras {
                        let dias_act = match calculate_obra_days_in_month(m_num, y_num, o.fecha_inicio, o.fecha_fin) {
                            Some(d) => d as i32,
                            None => days_in_month, // Sin fechas registradas: activa todo el mes
                        };
                        let is_act = dias_act > 0;
                        let tag = if o.creado_usuario {
                            if is_act { "⭐ [Usuario - Vigente] " } else { "⭐ [Usuario] " }
                        } else {
                            if is_act { "📁 [Cédula - Vigente] " } else { "📁 [Cédula] " }
                        };
                        let vigencia_str = match (o.fecha_inicio, o.fecha_fin) {
                            (Some(ini), Some(fin)) => format!("Vigencia: {} al {}", ini.format("%d/%m/%Y"), fin.format("%d/%m/%Y")),
                            (Some(ini), None) => format!("Inicio: {}", ini.format("%d/%m/%Y")),
                            (None, Some(fin)) => format!("Fin: {}", fin.format("%d/%m/%Y")),
                            (None, None) => "Sin vigencia registrada".to_string(),
                        };

                        // Vincular por UUID o por número de registro patronal de obra
                        let maybe_sib = sibling_rows.iter().find(|s| {
                            s.id_registro_obra == Some(o.id)
                                || (!s.obra_numero.trim().is_empty() && s.obra_numero.trim().eq_ignore_ascii_case(o.numero.trim()))
                        });
                        let selected = maybe_sib.is_some();
                        let d_obra = maybe_sib.map(|s| s.dias_obra as i32).unwrap_or(0);

                        edit_obras.push(ReporteEditObraItem {
                            id: o.id.to_string().into(),
                            numero: o.numero.clone().into(),
                            label: format!("{}{}", tag, o.label).into(),
                            vigencia_str: vigencia_str.into(),
                            selected,
                            dias_obra: d_obra,
                            dias_obra_str: d_obra.to_string().into(),
                            tope_max: dias_act,
                            dias_activos_mes: dias_act,
                            has_error: false,
                        });
                    }

                    let any_error = recalc_edit_obras_topes(&mut edit_obras, total_disp);

                    let asignados: i32 = edit_obras.iter().filter(|it| it.selected).map(|it| it.dias_obra).sum();
                    let restantes = (total_disp - asignados).max(0);
                    let sel_count = edit_obras.iter().filter(|it| it.selected).count() as i32;

                    let selected_only: Vec<ReporteEditObraItem> = edit_obras.iter().filter(|it| it.selected).cloned().collect();
                    let sel_model = Rc::new(VecModel::from(selected_only));
                    let cat_model = Rc::new(VecModel::from(edit_obras.clone()));

                    *sel_holder.borrow_mut() = Some(sel_model.clone());
                    *cat_holder.borrow_mut() = Some(cat_model.clone());
                    state.edit_items = edit_obras;

                    app_data.set_reporte_edit_selected_obras(ModelRc::from(sel_model));
                    app_data.set_reporte_edit_obras_list(ModelRc::from(cat_model));
                    app_data.set_reporte_edit_dias_asignados_sum(asignados);
                    app_data.set_reporte_edit_dias_restantes(restantes);
                    app_data.set_reporte_edit_selected_count(sel_count);
                    app_data.set_reporte_edit_has_errors(any_error);

                    let total_dias_asignados: i32 = sibling_rows.iter().map(|x| x.dias_obra as i32).sum();
                    let mut vinc_lines = Vec::new();
                    vinc_lines.push(format!("Total días cédula: {} | Días vinculados a obras: {} / {}", r.dias_cedula, total_dias_asignados, r.dias_cedula));
                    for (s_idx, sib) in sibling_rows.iter().enumerate() {
                        let current_marker = if sib.id_reporte_liq == r.id_reporte_liq { " [Esta Fila]" } else { "" };
                        let obra_txt = if sib.obra_label.trim().is_empty() { "Sin asignar".to_string() } else { sib.obra_label.clone() };
                        vinc_lines.push(format!("• Obra {}: {} ({} días){}", s_idx + 1, obra_txt, sib.dias_obra, current_marker));
                    }
                    let info_vinc_str = vinc_lines.join("\n");
                    app_data.set_reporte_edit_vinculaciones_info(info_vinc_str.into());

                    app_data.set_reporte_edit_filtered_obras(ModelRc::new(VecModel::from(obras_vec)));
                    app_data.set_reporte_edit_dropdown_open(false);
                    app_data.set_reporte_edit_alert_show(false);
                    app_data.set_reporte_edit_alert_text("".into());
                    app_data.set_show_reporte_edit_modal(true);
                }
            }
        }
    };

    // 10. Abrir modal unificado (nuevo y retrocompatible)
    {
        let ui_weak = main_window.as_weak();
        let open_fn = open_unified_modal.clone();
        app_logic.on_reporte_open_unified_modal(move |id_str| {
            if let Some(ui) = ui_weak.upgrade() {
                open_fn(&ui, &id_str);
            }
        });
    }
    // Callbacks reactivos del Modal Multi-Obra
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        let sel_holder = edit_modal_sel_model.clone();
        let cat_holder = edit_modal_cat_model.clone();
        app_logic.on_reporte_edit_toggle_obra(move |obra_id_str| {
            if let Some(ui) = ui_weak.upgrade() {
                let app_data = ui.global::<AppData>();
                let total_disponibles = app_data.get_reporte_edit_total_disponibles();
                let mut state = session_clone.lock().unwrap();

                if let Some(pos) = state.edit_items.iter().position(|it| it.id == obra_id_str) {
                    let was_selected = state.edit_items[pos].selected;
                    let now_selected = !was_selected;
                    state.edit_items[pos].selected = now_selected;
                    if now_selected {
                        let current_allocated: i32 = state.edit_items.iter()
                            .enumerate()
                            .filter(|(idx, it)| it.selected && *idx != pos)
                            .map(|(_, it)| it.dias_obra)
                            .sum();
                        let unallocated = (total_disponibles - current_allocated).max(0);
                        let max_possible = if state.edit_items[pos].dias_activos_mes > 0 {
                            state.edit_items[pos].dias_activos_mes
                        } else {
                            total_disponibles
                        };
                        let assign = unallocated.min(max_possible);
                        state.edit_items[pos].dias_obra = assign;
                        state.edit_items[pos].dias_obra_str = assign.to_string().into();
                    } else {
                        state.edit_items[pos].dias_obra = 0;
                        state.edit_items[pos].dias_obra_str = "0".into();
                    }
                }

                let any_error = recalc_edit_obras_topes(&mut state.edit_items, total_disponibles);
                let asignados: i32 = state.edit_items.iter().filter(|it| it.selected).map(|it| it.dias_obra).sum();
                let restantes = (total_disponibles - asignados).max(0);
                let sel_count = state.edit_items.iter().filter(|it| it.selected).count() as i32;

                let selected_only: Vec<ReporteEditObraItem> = state.edit_items.iter().filter(|it| it.selected).cloned().collect();
                let sel_model = Rc::new(VecModel::from(selected_only));
                let cat_model = Rc::new(VecModel::from(state.edit_items.clone()));

                *sel_holder.borrow_mut() = Some(sel_model.clone());
                *cat_holder.borrow_mut() = Some(cat_model.clone());

                app_data.set_reporte_edit_selected_obras(ModelRc::from(sel_model));
                app_data.set_reporte_edit_obras_list(ModelRc::from(cat_model));
                app_data.set_reporte_edit_dias_asignados_sum(asignados);
                app_data.set_reporte_edit_dias_restantes(restantes);
                app_data.set_reporte_edit_selected_count(sel_count);
                app_data.set_reporte_edit_has_errors(any_error);

                if app_data.get_reporte_edit_alert_show() {
                    app_data.set_reporte_edit_alert_show(false);
                }
            }
        });
    }

    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        let sel_holder = edit_modal_sel_model.clone();
        let cat_holder = edit_modal_cat_model.clone();
        app_logic.on_reporte_edit_obra_dias_changed(move |obra_id_str, dias_str| {
            if let Some(ui) = ui_weak.upgrade() {
                let app_data = ui.global::<AppData>();
                let total_disponibles = app_data.get_reporte_edit_total_disponibles();
                let mut state = session_clone.lock().unwrap();

                let parsed_val = dias_str.trim().parse::<i32>().unwrap_or(0);
                if let Some(it) = state.edit_items.iter_mut().find(|it| it.id == obra_id_str) {
                    it.dias_obra = parsed_val;
                    it.dias_obra_str = dias_str.clone();
                }

                let any_error = recalc_edit_obras_topes(&mut state.edit_items, total_disponibles);
                let asignados: i32 = state.edit_items.iter().filter(|it| it.selected).map(|it| it.dias_obra).sum();
                let restantes = (total_disponibles - asignados).max(0);
                let sel_count = state.edit_items.iter().filter(|it| it.selected).count() as i32;

                app_data.set_reporte_edit_dias_asignados_sum(asignados);
                app_data.set_reporte_edit_dias_restantes(restantes);
                app_data.set_reporte_edit_selected_count(sel_count);
                app_data.set_reporte_edit_has_errors(any_error);

                // Sincronizar en el modelo persistente seleccionado (sel_model) usando set_row_data
                // Para la fila activa que el usuario está editando, NO tocamos dias_obra_str para que
                // Slint no reinicie el texto ni retire el foco del TextInput.
                if let Some(ref sel_model) = *sel_holder.borrow() {
                    let active_id = obra_id_str.as_str();
                    for r_idx in 0..sel_model.row_count() {
                        if let Some(mut existing) = sel_model.row_data(r_idx) {
                            if let Some(updated) = state.edit_items.iter().find(|it| it.id == existing.id) {
                                let is_active = existing.id.as_str() == active_id;
                                let needs_update = if is_active {
                                    existing.tope_max != updated.tope_max || existing.has_error != updated.has_error
                                } else {
                                    existing.tope_max != updated.tope_max
                                        || existing.has_error != updated.has_error
                                        || existing.dias_obra != updated.dias_obra
                                        || existing.dias_obra_str != updated.dias_obra_str
                                };

                                if needs_update {
                                    existing.tope_max = updated.tope_max;
                                    existing.has_error = updated.has_error;
                                    if !is_active {
                                        existing.dias_obra = updated.dias_obra;
                                        existing.dias_obra_str = updated.dias_obra_str.clone();
                                    }
                                    sel_model.set_row_data(r_idx, existing);
                                }
                            }
                        }
                    }
                }

                // Sincronizar en el catálogo inferior
                if let Some(ref cat_model) = *cat_holder.borrow() {
                    for r_idx in 0..cat_model.row_count() {
                        if let Some(mut existing) = cat_model.row_data(r_idx) {
                            if let Some(updated) = state.edit_items.iter().find(|it| it.id == existing.id) {
                                if existing.dias_obra != updated.dias_obra
                                    || existing.tope_max != updated.tope_max
                                    || existing.has_error != updated.has_error
                                {
                                    existing.dias_obra = updated.dias_obra;
                                    existing.dias_obra_str = updated.dias_obra_str.clone();
                                    existing.tope_max = updated.tope_max;
                                    existing.has_error = updated.has_error;
                                    cat_model.set_row_data(r_idx, existing);
                                }
                            }
                        }
                    }
                }
            }
        });
    }

    {
        let ui_weak = main_window.as_weak();
        let pool_clone = db_pool.clone();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_submit_unified_edit_multi(move |id_str| {
            if let Some(ui) = ui_weak.upgrade() {
                let row_uuid = match Uuid::parse_str(&id_str) {
                    Ok(u) => u,
                    Err(_) => return,
                };

                let app_data = ui.global::<AppData>();
                let total_disponibles = app_data.get_reporte_edit_total_disponibles();
                let asignados = app_data.get_reporte_edit_dias_asignados_sum();

                if app_data.get_reporte_edit_has_errors() {
                    let err_msg = "No se puede guardar: existen obras con días que exceden su tope dinámico.";
                    app_data.set_reporte_edit_alert_text(err_msg.into());
                    app_data.set_reporte_edit_alert_type("error".into());
                    app_data.set_reporte_edit_alert_show(true);
                    crate::show_toast_message(&ui, err_msg);
                    return;
                }

                if asignados > total_disponibles {
                    let err_msg = format!("Restricción: La suma de días asignados ({}) supera el total disponible de este empleado ({}).", asignados, total_disponibles);
                    app_data.set_reporte_edit_alert_text(err_msg.clone().into());
                    app_data.set_reporte_edit_alert_type("error".into());
                    app_data.set_reporte_edit_alert_show(true);
                    crate::show_toast_message(&ui, &err_msg);
                    return;
                }

                let selected_obras: Vec<(Uuid, String, String, i16)> = {
                    let state = session_clone.lock().unwrap();
                    state.edit_items.iter()
                        .filter(|it| it.selected)
                        .filter_map(|it| {
                            Uuid::parse_str(&it.id).ok().map(|oid| {
                                (oid, it.numero.to_string(), it.label.to_string(), it.dias_obra as i16)
                            })
                        })
                        .collect()
                };

                let (parent_id, sibling_ids) = {
                    let state = session_clone.lock().unwrap();
                    if let Some(r) = state.all_rows.iter().find(|x| x.id_reporte_liq == row_uuid) {
                        let sibs: Vec<Uuid> = state.all_rows.iter()
                            .filter(|x| x.id_parent_reporte_liq == r.id_parent_reporte_liq)
                            .map(|x| x.id_reporte_liq)
                            .collect();
                        (r.id_parent_reporte_liq, sibs)
                    } else {
                        (Uuid::nil(), Vec::new())
                    }
                };

                if parent_id == Uuid::nil() {
                    return;
                }

                {
                    let mut state = session_clone.lock().unwrap();

                    if selected_obras.is_empty() {
                        if let Some(row) = state.all_rows.iter_mut().find(|x| x.id_reporte_liq == row_uuid) {
                            row.id_registro_obra = None;
                            row.obra_numero = String::new();
                            row.obra_label = "⚠️ Sin Asignar (Pendiente)".to_string();
                            row.dias_obra = 0;
                            row.obra_creado_usuario = false;
                            row.tiene_inconsistencia = false;
                            row.observacion_validacion = String::new();
                            recalculate_row_in_memory(row);
                        }
                        state.all_rows.retain(|x| !(x.id_parent_reporte_liq == parent_id && x.id_reporte_liq != row_uuid));
                    } else {
                        let (first_oid, first_num, first_lbl, first_dias) = selected_obras[0].clone();
                        let first_creado = state.obras_options.iter().find(|o| o.id == first_oid).map(|o| o.creado_usuario).unwrap_or(false);

                        if let Some(row) = state.all_rows.iter_mut().find(|x| x.id_reporte_liq == row_uuid) {
                            row.id_registro_obra = Some(first_oid);
                            row.obra_numero = first_num;
                            row.obra_label = first_lbl;
                            row.dias_obra = first_dias;
                            row.obra_creado_usuario = first_creado;
                            row.tiene_inconsistencia = false;
                            row.observacion_validacion = String::new();
                            recalculate_row_in_memory(row);
                        }

                        let mut current_sib_idx = 0;
                        let extra_sibs: Vec<Uuid> = sibling_ids.into_iter().filter(|&id| id != row_uuid).collect();

                        for (sub_oid, sub_num, sub_lbl, sub_dias) in selected_obras.into_iter().skip(1) {
                            let sub_creado = state.obras_options.iter().find(|o| o.id == sub_oid).map(|o| o.creado_usuario).unwrap_or(false);
                            if current_sib_idx < extra_sibs.len() {
                                let sib_id = extra_sibs[current_sib_idx];
                                if let Some(row) = state.all_rows.iter_mut().find(|x| x.id_reporte_liq == sib_id) {
                                    row.id_registro_obra = Some(sub_oid);
                                    row.obra_numero = sub_num;
                                    row.obra_label = sub_lbl;
                                    row.dias_obra = sub_dias;
                                    row.obra_creado_usuario = sub_creado;
                                    row.tiene_inconsistencia = false;
                                    row.observacion_validacion = String::new();
                                    recalculate_row_in_memory(row);
                                }
                                current_sib_idx += 1;
                            } else {
                                if let Some(base_row) = state.all_rows.iter().find(|x| x.id_reporte_liq == row_uuid).cloned() {
                                    let mut new_split = base_row;
                                    new_split.id_reporte_liq = Uuid::now_v7();
                                    new_split.id_registro_obra = Some(sub_oid);
                                    new_split.obra_numero = sub_num;
                                    new_split.obra_label = sub_lbl;
                                    new_split.dias_obra = sub_dias;
                                    new_split.obra_creado_usuario = sub_creado;
                                    new_split.tiene_inconsistencia = false;
                                    new_split.observacion_validacion = String::new();
                                    recalculate_row_in_memory(&mut new_split);
                                    state.all_rows.push(new_split);
                                }
                            }
                        }

                        if current_sib_idx < extra_sibs.len() {
                            let to_remove: HashSet<Uuid> = extra_sibs[current_sib_idx..].iter().cloned().collect();
                            state.all_rows.retain(|x| !to_remove.contains(&x.id_reporte_liq));
                        }
                    }

                    apply_reporte_filtering(&mut state);
                    render_reporte_ui(&ui, &state);
                }

                if let Some(ref pool) = pool_clone {
                    let pool_bg = pool.clone();
                    let current_worker_rows: Vec<ReporteLiquidacionRowDb> = {
                        let state = session_clone.lock().unwrap();
                        state.all_rows.iter()
                            .filter(|x| x.id_parent_reporte_liq == parent_id)
                            .cloned()
                            .collect()
                    };
                    let ui_weak_bg = ui.as_weak();
                    std::thread::spawn(move || {
                        // Errores del guardado en segundo plano: se avisan al usuario (antes solo iban al log)
                        let mut errores_bg: Vec<String> = Vec::new();
                        match pool_bg.get() {
                            Ok(mut client) => {
                                for r in &current_worker_rows {
                                    if let Err(e) = update_single_reporte_row(
                                        &mut client,
                                        r.id_reporte_liq,
                                        r.dias_cedula,
                                        r.dias_obra,
                                        r.id_registro_obra,
                                    ) {
                                        crate::app_logger::log_ui_error(
                                            "Reporte Liquidaciones",
                                            "Modal Edición Unificada",
                                            "Error Guardando Fila",
                                            &format!("Fila {}: {}", r.id_reporte_liq, e),
                                        );
                                        errores_bg.push(e.to_string());
                                    }
                                }
                            }
                            Err(e) => {
                                crate::app_logger::log_ui_error(
                                    "Reporte Liquidaciones",
                                    "Modal Edición Unificada",
                                    "Error Conexión DB Pool",
                                    &format!("No se pudo obtener cliente del pool: {}", e),
                                );
                                errores_bg.push(format!("Error de conexión: {}", e));
                            }
                        }
                        if !errores_bg.is_empty() {
                            let n = errores_bg.len();
                            let detalle = errores_bg.join("\n");
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(ui) = ui_weak_bg.upgrade() {
                                    crate::form_errors::mostrar_error_sistema(
                                        &ui,
                                        "No se guardaron todos los cambios del trabajador",
                                        &format!(
                                            "{} fila(s) no se pudieron guardar en la base de datos; lo que ves en pantalla puede no coincidir con lo guardado. Recarga el reporte antes de seguir.\n\n{}",
                                            n,
                                            crate::form_errors::describir_error(&detalle)
                                        ),
                                    );
                                }
                            });
                        }
                    });
                }

                app_data.set_show_reporte_edit_modal(false);
                app_data.set_reporte_edit_alert_show(false);
                crate::show_toast_message(&ui, "Asignación de obras y días guardada correctamente.");
            }
        });
    }

    // 15. Cerrar modal unificado
    {
        let ui_weak = main_window.as_weak();
        app_logic.on_reporte_close_edit_modal(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let app_data = ui.global::<AppData>();
                app_data.set_reporte_edit_alert_show(false);
                app_data.set_show_reporte_edit_modal(false);
            }
        });
    }

    // Callbacks del filtro multi-selección de empleados únicos
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_toggle_unique_empleado(move |emp_id_str| {
            if let Some(ui) = ui_weak.upgrade() {
                let id_s = emp_id_str.to_string();
                let app_data = ui.global::<AppData>();
                let mut state = session_clone.lock().unwrap();

                let is_now_selected = if state.selected_unique_emp_ids.contains(&id_s) {
                    state.selected_unique_emp_ids.remove(&id_s);
                    false
                } else {
                    state.selected_unique_emp_ids.insert(id_s.clone());
                    true
                };

                for emp in state.unique_empleados.iter_mut() {
                    if emp.id.as_str() == id_s {
                        emp.selected = is_now_selected;
                    }
                }

                apply_reporte_filtering(&mut state);
                sync_unique_empleados_to_ui(&state, &app_data);
                render_reporte_ui(&ui, &state);
            }
        });
    }

    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_unique_empleados_select_all(move |select_all| {
            if let Some(ui) = ui_weak.upgrade() {
                let app_data = ui.global::<AppData>();
                let mut state = session_clone.lock().unwrap();

                if select_all {
                    for emp in state.unique_empleados.iter_mut() {
                        emp.selected = true;
                    }
                    state.selected_unique_emp_ids = state.unique_empleados.iter().map(|e| e.id.to_string()).collect();
                } else {
                    state.selected_unique_emp_ids.clear();
                    for emp in state.unique_empleados.iter_mut() {
                        emp.selected = false;
                    }
                }

                apply_reporte_filtering(&mut state);
                sync_unique_empleados_to_ui(&state, &app_data);
                render_reporte_ui(&ui, &state);
            }
        });
    }

    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_unique_empleados_search_changed(move |txt| {
            if let Some(ui) = ui_weak.upgrade() {
                let app_data = ui.global::<AppData>();
                let mut state = session_clone.lock().unwrap();
                state.unique_emp_search_query = txt.to_string();
                sync_unique_empleados_to_ui(&state, &app_data);
            }
        });
    }

    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_limpiar_unique_empleados_filter(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let app_data = ui.global::<AppData>();
                let mut state = session_clone.lock().unwrap();
                state.selected_unique_emp_ids.clear();
                for emp in state.unique_empleados.iter_mut() {
                    emp.selected = false;
                }
                apply_reporte_filtering(&mut state);
                sync_unique_empleados_to_ui(&state, &app_data);
                render_reporte_ui(&ui, &state);
            }
        });
    }

    // Callbacks del Side Drawer de Registros de Obra
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_toggle_drawer_obras(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut state = session_clone.lock().unwrap();
                state.is_drawer_open = !state.is_drawer_open;
                ui.global::<AppData>().set_reporte_drawer_obras_open(state.is_drawer_open);
            }
        });
    }

    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_set_drawer_obras(move |open| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut state = session_clone.lock().unwrap();
                state.is_drawer_open = open;
                ui.global::<AppData>().set_reporte_drawer_obras_open(open);
            }
        });
    }

    // Callbacks para vincular a otra obra adicional
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_open_add_obra_modal(move |id_str| {
            if let Some(ui) = ui_weak.upgrade() {
                let id = match Uuid::parse_str(&id_str) {
                    Ok(u) => u,
                    Err(_) => return,
                };
                let state = session_clone.lock().unwrap();
                let row = match state.all_rows.iter().find(|r| r.id_reporte_liq == id) {
                    Some(r) => r,
                    None => return,
                };

                let parent_id = row.id_parent_reporte_liq;
                let worker_rows: Vec<&ReporteLiquidacionRowDb> = state.all_rows.iter()
                    .filter(|r| r.id_parent_reporte_liq == parent_id)
                    .collect();

                let dias_used: i16 = worker_rows.iter()
                    .map(|r| r.dias_obra)
                    .sum();
                let dias_cedula = row.dias_cedula;
                let dias_avail = (dias_cedula - dias_used).max(0);

                let linked_obras: Vec<Uuid> = worker_rows.iter()
                    .filter_map(|r| r.id_registro_obra)
                    .collect();

                // Filtrar obras que no estén ya vinculadas a este empleado
                let filtered_obras: Vec<ReporteObraItem> = state.obras_options.iter()
                    .filter(|o| !linked_obras.contains(&o.id))
                    .map(|o| ReporteObraItem {
                        id: o.id.to_string().into(),
                        numero: o.numero.clone().into(),
                        label: o.label.clone().into(),
                    })
                    .collect();

                let app_data = ui.global::<AppData>();
                app_data.set_show_reporte_edit_modal(false);
                app_data.set_reporte_add_row_id(id_str);
                app_data.set_reporte_add_worker_name(row.nombre_trabajador.clone().into());
                app_data.set_reporte_add_periodo(row.periodo_str.clone().into());
                app_data.set_reporte_add_dias_cedula(dias_cedula as i32);
                app_data.set_reporte_add_dias_used(dias_used as i32);
                app_data.set_reporte_add_dias_available(dias_avail as i32);
                app_data.set_reporte_add_selected_obra_id("".into());
                app_data.set_reporte_add_selected_obra_label("".into());
                app_data.set_reporte_add_search_query("".into());
                app_data.set_reporte_add_dropdown_open(false);
                app_data.set_reporte_add_filtered_obras(ModelRc::new(VecModel::from(filtered_obras)));
                app_data.set_reporte_add_dias_obra_val(if dias_avail > 0 { dias_avail.to_string().into() } else { "0".into() });
                app_data.set_reporte_add_obra_vigencia_info("".into());
                app_data.set_reporte_add_alert_show(false);
                app_data.set_show_reporte_add_obra_modal(true);
            }
        });
    }

    {
        let ui_weak = main_window.as_weak();
        app_logic.on_reporte_close_add_obra_modal(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let app_data = ui.global::<AppData>();
                app_data.set_reporte_add_alert_show(false);
                app_data.set_show_reporte_add_obra_modal(false);
            }
        });
    }

    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_filter_add_obras(move |q| {
            if let Some(ui) = ui_weak.upgrade() {
                let q_lower = q.trim().to_lowercase();
                let state = session_clone.lock().unwrap();
                let app_data = ui.global::<AppData>();
                let row_id_str = app_data.get_reporte_add_row_id().to_string();
                let linked_obras: Vec<Uuid> = if let Ok(id) = Uuid::parse_str(&row_id_str) {
                    if let Some(row) = state.all_rows.iter().find(|r| r.id_reporte_liq == id) {
                        state.all_rows.iter()
                            .filter(|r| r.id_parent_reporte_liq == row.id_parent_reporte_liq)
                            .filter_map(|r| r.id_registro_obra)
                            .collect()
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                };

                let mut obras_vec = Vec::new();
                for o in &state.obras_options {
                    if linked_obras.contains(&o.id) {
                        continue;
                    }
                    if q_lower.is_empty() || o.numero.to_lowercase().contains(&q_lower) || o.label.to_lowercase().contains(&q_lower) {
                        obras_vec.push(ReporteObraItem {
                            id: o.id.to_string().into(),
                            numero: o.numero.clone().into(),
                            label: o.label.clone().into(),
                        });
                    }
                }
                app_data.set_reporte_add_filtered_obras(ModelRc::new(VecModel::from(obras_vec)));
            }
        });
    }

    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_select_add_obra(move |obra_id, obra_label| {
            if let Some(ui) = ui_weak.upgrade() {
                let app_data = ui.global::<AppData>();
                app_data.set_reporte_add_selected_obra_id(obra_id.clone());
                app_data.set_reporte_add_selected_obra_label(obra_label.clone());
                app_data.set_reporte_add_search_query(obra_label);
                app_data.set_reporte_add_dropdown_open(false);

                let state = session_clone.lock().unwrap();
                let cur_id_str = app_data.get_reporte_add_row_id().to_string();
                if let Ok(cur_uuid) = Uuid::parse_str(&cur_id_str) {
                    if let Some(row) = state.all_rows.iter().find(|r| r.id_reporte_liq == cur_uuid) {
                        let new_oid = match Uuid::parse_str(&obra_id) {
                            Ok(u) => u,
                            Err(_) => return,
                        };
                        let new_obra = match state.obras_options.iter().find(|o| o.id == new_oid) {
                            Some(o) => o,
                            None => return,
                        };

                        let vigencia_str = match (new_obra.fecha_inicio, new_obra.fecha_fin) {
                            (Some(ini), Some(fin)) => format!("Vigencia: {} al {}", ini.format("%d/%m/%Y"), fin.format("%d/%m/%Y")),
                            (Some(ini), None) => format!("Inicio: {}", ini.format("%d/%m/%Y")),
                            (None, Some(fin)) => format!("Fin: {}", fin.format("%d/%m/%Y")),
                            (None, None) => "Sin fechas de vigencia registradas".to_string(),
                        };

                        let dias_en_mes = parse_month_and_year(&row.mes_periodo, row.anio_periodo, &row.periodo_str)
                            .and_then(|(m, y)| calculate_obra_days_in_month(m, y, new_obra.fecha_inicio, new_obra.fecha_fin));

                        let info = if let Some(d) = dias_en_mes {
                            format!("📅 {} • Días activos de la obra en este mes: {} días", vigencia_str, d)
                        } else {
                            format!("📅 {}", vigencia_str)
                        };
                        app_data.set_reporte_add_obra_vigencia_info(info.into());

                        app_data.set_reporte_add_alert_show(false);

                        let dias_avail = app_data.get_reporte_add_dias_available();
                        let max_dias = if let Some(d) = dias_en_mes {
                            (dias_avail as i16).min(d)
                        } else {
                            dias_avail as i16
                        };
                        app_data.set_reporte_add_dias_obra_val(max_dias.max(0).to_string().into());
                    }
                }
            }
        });
    }

    {
        let ui_weak = main_window.as_weak();
        let pool_clone = db_pool.clone();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_submit_add_obra(move |row_id_str, obra_id_str, dias_obra_str| {
            if let Some(ui) = ui_weak.upgrade() {
                let row_uuid = match Uuid::parse_str(&row_id_str) {
                    Ok(u) => u,
                    Err(_) => return,
                };
                let mut errores = crate::form_errors::ErroresFormulario::new();
                let obra_uuid = Uuid::parse_str(obra_id_str.trim()).ok();
                if obra_uuid.is_none() {
                    errores.agregar("obra", "Selecciona la obra a la que se vinculará el trabajador.");
                }
                let dias_obra: i16 = if errores.requerido("dias_obra", dias_obra_str.as_str(), "Los días de obra") {
                    match dias_obra_str.trim().parse::<i16>() {
                        Ok(d) if d > 0 && d <= 31 => d,
                        Ok(_) => {
                            errores.agregar("dias_obra", "Fuera de rango: deben ser entre 1 y 31 días.");
                            0
                        }
                        Err(_) => {
                            errores.agregar("dias_obra", "Formato inválido: escribe un número entero de días.");
                            0
                        }
                    }
                } else {
                    0
                };
                let obra_uuid = match obra_uuid {
                    Some(u) if errores.is_empty() => u,
                    _ => {
                        crate::form_errors::mostrar_errores(&ui, &errores);
                        return;
                    }
                };

                let parent_id = {
                    let state = session_clone.lock().unwrap();
                    match state.all_rows.iter().find(|r| r.id_reporte_liq == row_uuid) {
                        Some(r) => r.id_parent_reporte_liq,
                        None => {
                            crate::form_errors::mostrar_error_general(&ui, "No se puede vincular", "No se encontró el registro base del trabajador. Recarga el reporte e intenta de nuevo.");
                            return;
                        }
                    }
                };

                // Validaciones en cliente antes de BD
                {
                    let state = session_clone.lock().unwrap();
                    let cur_row = state.all_rows.iter().find(|r| r.id_reporte_liq == row_uuid).unwrap();
                    let worker_rows: Vec<&ReporteLiquidacionRowDb> = state.all_rows.iter()
                        .filter(|r| r.id_parent_reporte_liq == parent_id)
                        .collect();

                    let sum_used: i16 = worker_rows.iter().map(|r| r.dias_obra).sum();
                    if sum_used + dias_obra > cur_row.dias_cedula {
                        let err_msg = format!(
                            "La suma de días asignados ({} existentes + {} nuevos = {}) supera los días de cédula del trabajador ({}).",
                            sum_used, dias_obra, sum_used + dias_obra, cur_row.dias_cedula
                        );
                        let app_data = ui.global::<AppData>();
                        app_data.set_reporte_add_alert_show(true);
                        app_data.set_reporte_add_alert_text(err_msg.clone().into());
                        app_data.set_reporte_add_alert_type("error".into());
                        let mut errores = crate::form_errors::ErroresFormulario::new();
                        errores.agregar("dias_obra", format!("Máximo disponible: {} días.", (cur_row.dias_cedula - sum_used).max(0)));
                        app_data.set_form_errors(crate::form_errors::modelo(&errores));
                        return;
                    }

                    let new_obra = match state.obras_options.iter().find(|o| o.id == obra_uuid) {
                        Some(o) => o,
                        None => {
                            let mut errores = crate::form_errors::ErroresFormulario::new();
                            errores.agregar("obra", "La obra seleccionada ya no existe. Elige otra.");
                            crate::form_errors::mostrar_errores(&ui, &errores);
                            return;
                        }
                    };

                    if let Some((m, y)) = parse_month_and_year(&cur_row.mes_periodo, cur_row.anio_periodo, &cur_row.periodo_str) {
                        if let Some(tope_mes) = calculate_obra_days_in_month(m, y, new_obra.fecha_inicio, new_obra.fecha_fin) {
                            if dias_obra > tope_mes {
                                let err_msg = format!("Los días asignados ({}) superan los días activos de la obra en el periodo ({} días).", dias_obra, tope_mes);
                                let app_data = ui.global::<AppData>();
                                app_data.set_reporte_add_alert_show(true);
                                app_data.set_reporte_add_alert_text(err_msg.clone().into());
                                app_data.set_reporte_add_alert_type("error".into());
                                let mut errores = crate::form_errors::ErroresFormulario::new();
                                errores.agregar("dias_obra", format!("La obra solo está activa {} días en este periodo.", tope_mes));
                                app_data.set_form_errors(crate::form_errors::modelo(&errores));
                                return;
                            }
                        }
                    }

                    for other in &worker_rows {
                        if let Some(other_oid) = other.id_registro_obra {
                            if other_oid == obra_uuid {
                                let err_msg = format!("El trabajador ya está vinculado a la obra '{}' en este periodo.", other.obra_label);
                                let app_data = ui.global::<AppData>();
                                app_data.set_reporte_add_alert_show(true);
                                app_data.set_reporte_add_alert_text(err_msg.clone().into());
                                app_data.set_reporte_add_alert_type("error".into());
                                let mut errores = crate::form_errors::ErroresFormulario::new();
                                errores.agregar("obra", "El trabajador ya está vinculado a esta obra en el periodo.");
                                app_data.set_form_errors(crate::form_errors::modelo(&errores));
                                return;
                            }
                        }
                    }
                }

                // Ejecutar inserción en base de datos
                if let Some(ref pool) = pool_clone {
                    let mut client = match pool.get() {
                        Ok(c) => c,
                        Err(e) => {
                            crate::form_errors::mostrar_error_general(&ui, "Sin conexión con la base de datos", &format!("Error conectando a BD: {}", e));
                            return;
                        }
                    };

                    match crate::db::reporte_liquidaciones::add_obra_vinculacion_for_employee(
                        &mut client,
                        parent_id,
                        obra_uuid,
                        dias_obra,
                    ) {
                        Ok(new_row_db) => {
                            {
                                let mut state = session_clone.lock().unwrap();
                                state.all_rows.push(new_row_db);
                                apply_reporte_filtering(&mut state);
                                render_reporte_ui(&ui, &state);
                            }
                            let app_data = ui.global::<AppData>();
                            app_data.set_show_reporte_add_obra_modal(false);
                            app_data.set_reporte_add_alert_show(false);
                            crate::show_toast_message(&ui, "Trabajador vinculado exitosamente a la obra adicional.");
                        }
                        Err(e) => {
                            let app_data = ui.global::<AppData>();
                            app_data.set_reporte_add_alert_show(true);
                            app_data.set_reporte_add_alert_text(e.clone().into());
                            app_data.set_reporte_add_alert_show(false);
                            crate::form_errors::mostrar_error_general(&ui, "No se pudo vincular la obra", &e);
                        }
                    }
                }
            }
        });
    }

    {
        let ui_weak = main_window.as_weak();
        let pool_clone = db_pool.clone();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_delete_split_row(move |id_str| {
            if let Some(ui) = ui_weak.upgrade() {
                let row_uuid = match Uuid::parse_str(&id_str) {
                    Ok(u) => u,
                    Err(_) => return,
                };

                let can_delete = {
                    let state = session_clone.lock().unwrap();
                    if let Some(r) = state.all_rows.iter().find(|row| row.id_reporte_liq == row_uuid) {
                        let count = state.all_rows.iter()
                            .filter(|x| x.id_parent_reporte_liq == r.id_parent_reporte_liq)
                            .count();
                        count > 1
                    } else {
                        false
                    }
                };

                if !can_delete {
                    crate::show_toast_message(&ui, "No se puede eliminar la única fila del empleado. Si deseas desvincular la obra, modifícala a 'Sin Asignar'.");
                    return;
                }

                if let Some(ref pool) = pool_clone {
                    let mut client = match pool.get() {
                        Ok(c) => c,
                        Err(e) => {
                            crate::show_toast_message(&ui, &format!("Error conectando a BD: {}", e));
                            return;
                        }
                    };

                    match crate::db::reporte_liquidaciones::delete_obra_vinculacion_detail(&mut client, row_uuid) {
                        Ok(_) => {
                            {
                                let mut state = session_clone.lock().unwrap();
                                state.all_rows.retain(|r| r.id_reporte_liq != row_uuid);
                                apply_reporte_filtering(&mut state);
                                render_reporte_ui(&ui, &state);
                            }
                            crate::show_toast_message(&ui, "Vinculación de obra eliminada correctamente.");
                        }
                        Err(e) => {
                            crate::show_toast_message(&ui, &format!("Error eliminando vinculación: {}", e));
                        }
                    }
                }
            }
        });
    }

    // 17. Batch: Solicitar confirmación para igualar Días de Obra a Cédula
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        let request_fn = move || {
            if let Some(ui) = ui_weak.upgrade() {
                let app_data = ui.global::<AppData>();
                let state = session_clone.lock().unwrap();

                let count = if !state.selected_ids.is_empty() {
                    state.selected_ids.len()
                } else {
                    state.filtered_rows.len()
                };

                if count == 0 {
                    crate::show_toast_message(&ui, "No hay trabajadores seleccionados para modificar.");
                    return;
                }

                let msg = if !state.selected_ids.is_empty() {
                    format!("¿Estás seguro de asignar los Días Obra máximos permitidos a los {} trabajadores seleccionados en la base de datos?", count)
                } else {
                    format!("¿Estás seguro de asignar los Días Obra máximos permitidos a los {} trabajadores del filtro actual en la base de datos?", count)
                };

                app_data.set_reporte_confirm_batch_msg(msg.into());
                app_data.set_show_reporte_confirm_batch_dias_modal(true);
            }
        };

        let req_clone = request_fn;
        app_logic.on_reporte_request_confirm_igualar_dias(move || {
            crate::app_logger::log_ui_event(
                "Reporte Liquidaciones",
                "Barra Acciones Masivas",
                "Click Botón Igualar Días",
                "Solicitando modal de confirmación para asignar Días Obra máximos",
            );
            req_clone();
        });
    }

    // 18. Cancelar confirmación de igualar días
    {
        let ui_weak = main_window.as_weak();
        app_logic.on_reporte_cancel_confirm_igualar_dias(move || {
            if let Some(ui) = ui_weak.upgrade() {
                crate::app_logger::log_ui_event(
                    "Reporte Liquidaciones",
                    "Modal Confirmar Igualar Días",
                    "Click Botón Cancelar",
                    "Cerrando modal sin cambios",
                );
                ui.global::<AppData>().set_show_reporte_confirm_batch_dias_modal(false);
            }
        });
    }

    // 19. Ejecutar confirmación de igualar días
    {
        let ui_weak = main_window.as_weak();
        let pool_clone = db_pool.clone();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_execute_confirm_igualar_dias(move || {
            if let Some(ui) = ui_weak.upgrade() {
                crate::app_logger::log_ui_event(
                    "Reporte Liquidaciones",
                    "Modal Confirmar Igualar Días",
                    "Click Botón Confirmar Igualar Días",
                    "Ejecutando asignación masiva de días de obra máximos",
                );
                ui.global::<AppData>().set_show_reporte_confirm_batch_dias_modal(false);

                let mut count_modified = 0;

                let rows_for_db: Vec<(Uuid, i16, i16, Option<Uuid>)> = {
                    let mut state = session_clone.lock().unwrap();
                    let ids_to_change: HashSet<Uuid> = if state.selected_ids.is_empty() {
                        state.filtered_rows.iter()
                            .map(|r| r.id_reporte_liq)
                            .collect()
                    } else {
                        state.selected_ids.clone()
                    };

                    let obras_map: HashMap<Uuid, (Option<NaiveDate>, Option<NaiveDate>)> = state
                        .obras_options
                        .iter()
                        .map(|o| (o.id, (o.fecha_inicio, o.fecha_fin)))
                        .collect();

                    let movements_map = build_all_employee_movements_map(&state.all_rows);
                    let mut modified_ids = HashSet::new();

                    for row in state.all_rows.iter_mut() {
                        if ids_to_change.contains(&row.id_reporte_liq) {
                            let (obra_ini, obra_fin) = row.id_registro_obra
                                .and_then(|oid| obras_map.get(&oid).copied())
                                .unwrap_or((None, None));

                            let key = (row.id_empleado, row.mes_periodo.trim().to_uppercase(), row.anio_periodo);
                            let movs = movements_map.get(&key).map(|v| v.as_slice()).unwrap_or(&[]);

                            // Validación de compatibilidad: si la obra no coincide con los periodos activos, no modificar nada
                            if row.id_registro_obra.is_some() {
                                if validate_obra_assignment_for_employee_movements(
                                    obra_ini,
                                    obra_fin,
                                    movs,
                                    &row.mes_periodo,
                                    row.anio_periodo,
                                    &row.periodo_str,
                                ).is_err() {
                                    continue;
                                }
                            }

                            let (max_permitido, _) = calculate_max_dias_obra_for_employee_movements(
                                row.dias_cedula,
                                row.lic,
                                row.inc,
                                row.aus,
                                &row.mes_periodo,
                                row.anio_periodo,
                                &row.periodo_str,
                                obra_ini,
                                obra_fin,
                                movs,
                            );

                            // Si tiene movimientos y el tope es 0, no modificar nada
                            if max_permitido == 0 && !movs.is_empty() {
                                continue;
                            }

                            row.dias_obra = max_permitido;
                            recalculate_row_in_memory(row);
                            count_modified += 1;
                            modified_ids.insert(row.id_reporte_liq);
                        }
                    }

                    let rows = state
                        .all_rows
                        .iter()
                        .filter(|r| modified_ids.contains(&r.id_reporte_liq))
                        .map(|r| (r.id_reporte_liq, r.dias_cedula, r.dias_obra, r.id_registro_obra))
                        .collect();

                    apply_reporte_filtering(&mut state);
                    render_reporte_ui(&ui, &state);

                    rows
                };

                // Persistir en PostgreSQL
                if let Some(ref pool) = pool_clone {
                    persistir_filas_en_segundo_plano(&ui, pool.clone(), rows_for_db, "No se guardó «igualar días» en la base de datos");
                }

                crate::show_toast_message(
                    &ui,
                    &format!("Se asignaron los días de obra máximos a {} registros.", count_modified),
                );
            }
        });
    }

    /// Guarda filas del reporte en segundo plano. Si falla, avisa al usuario con la causa
    /// (antes el error solo se registraba en el log y la pantalla mostraba datos no guardados).
    fn persistir_filas_en_segundo_plano(
        ui: &MainWindow,
        pool: Arc<DbPool>,
        rows_for_db: Vec<(Uuid, i16, i16, Option<Uuid>)>,
        titulo: &'static str,
    ) {
        let ui_weak = ui.as_weak();
        std::thread::spawn(move || {
            let res = pool
                .get()
                .map_err(|e| format!("Error de conexión: {}", e))
                .and_then(|mut client| batch_save_reporte_row_updates(&mut client, &rows_for_db).map_err(|e| e.to_string()));
            if let Err(e) = res {
                log::error!("{}: {}", titulo, e);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui_weak.upgrade() {
                        crate::form_errors::mostrar_error_sistema(
                            &ui,
                            titulo,
                            &format!(
                                "Los cambios se ven en pantalla, pero no quedaron guardados. Recarga el reporte e inténtalo de nuevo.\n\n{}",
                                crate::form_errors::describir_error(&e)
                            ),
                        );
                    }
                });
            }
        });
    }

    // Helper: Calcula la lista de trabajadores para el modal masivo con su respectivo Tope Máx
    fn compute_batch_workers_list(
        state: &ReporteSessionState,
        selected_obra_id_str: &str,
        forced_cedula: Option<i16>,
    ) -> Vec<ReporteBatchWorkerItem> {
        let movs_map = build_all_employee_movements_map(&state.all_rows);

        let chosen_obra_opt: Option<Option<&ObraOptionDb>> = if selected_obra_id_str == "__KEEP__" {
            None
        } else if selected_obra_id_str == "__NONE__" || selected_obra_id_str.is_empty() {
            Some(None)
        } else {
            let oid_opt = Uuid::parse_str(selected_obra_id_str).ok();
            Some(oid_opt.and_then(|oid| state.obras_options.iter().find(|o| o.id == oid)))
        };

        let mut batch_workers = Vec::new();
        for r in state.all_rows.iter() {
            if state.selected_ids.contains(&r.id_reporte_liq) {
                if r.clave.trim().to_lowercase().contains("baja") || r.clave.trim().eq_ignore_ascii_case("b") {
                    continue;
                }
                let cur_obra = state.obras_options.iter().find(|o| Some(o.id) == r.id_registro_obra || (!r.obra_numero.trim().is_empty() && r.obra_numero.trim().eq_ignore_ascii_case(o.numero.trim())));

                let target_obra = match chosen_obra_opt {
                    None => cur_obra,
                    Some(maybe_o) => maybe_o,
                };

                let movs = movs_map
                    .get(&(r.id_empleado, r.mes_periodo.trim().to_uppercase(), r.anio_periodo))
                    .cloned()
                    .unwrap_or_default();

                let (m_num, y_num) = parse_month_and_year(&r.mes_periodo, r.anio_periodo, &r.periodo_str).unwrap_or((1, 2024));
                let days_in_month = crate::db::reporte_liquidaciones::get_month_date_range(m_num, y_num as i32).map(|(_, _, d)| d as i32).unwrap_or(30);
                let sum_incidencias = (r.lic + r.inc + r.aus).round() as i32;

                let cedula_val = forced_cedula.unwrap_or(r.dias_cedula) as i32;

                let total_disp = if cedula_val > 0 && cedula_val < days_in_month {
                    (cedula_val - sum_incidencias).max(0)
                } else {
                    (days_in_month - sum_incidencias).max(0)
                };

                let tope_max: i32 = match target_obra {
                    Some(o) => {
                        let d_act = match calculate_obra_days_in_month(m_num, y_num, o.fecha_inicio, o.fecha_fin) {
                            Some(d) => d as i32,
                            None => days_in_month,
                        };
                        if validate_obra_assignment_for_employee_movements(
                            o.fecha_inicio,
                            o.fecha_fin,
                            &movs,
                            &r.mes_periodo,
                            r.anio_periodo,
                            &r.periodo_str,
                        ).is_err() {
                            0
                        } else {
                            let (max_dias, _) = calculate_max_dias_obra_for_employee_movements(
                                cedula_val as i16,
                                r.lic,
                                r.inc,
                                r.aus,
                                &r.mes_periodo,
                                r.anio_periodo,
                                &r.periodo_str,
                                o.fecha_inicio,
                                o.fecha_fin,
                                &movs,
                            );
                            (max_dias as i32).min(d_act).min(total_disp)
                        }
                    }
                    None => total_disp,
                };

                let lic_str = if r.lic > 0.001 { format!("{:.0}", r.lic) } else { "0".to_string() };
                let inc_str = if r.inc > 0.001 { format!("{:.0}", r.inc) } else { "0".to_string() };
                let aus_str = if r.aus > 0.001 { format!("{:.0}", r.aus) } else { "0".to_string() };
                let incidencias_str = if sum_incidencias > 0 {
                    format!("LIC: {} • INC: {} • AUS: {}", lic_str, inc_str, aus_str)
                } else {
                    "Sin incidencias".to_string()
                };

                batch_workers.push(ReporteBatchWorkerItem {
                    id: r.id_reporte_liq.to_string().into(),
                    id_parent: r.id_parent_reporte_liq.to_string().into(),
                    nss: r.nss.clone().into(),
                    nombre: r.nombre_trabajador.clone().into(),
                    periodo: r.periodo_str.clone().into(),
                    obra_label: r.obra_label.clone().into(),
                    dias_cedula: cedula_val,
                    dias_obra: r.dias_obra as i32,
                    dias_obra_str: r.dias_obra.to_string().into(),
                    tope_max,
                    total_disponibles: total_disp,
                    has_error: (r.dias_obra as i32) > tope_max,
                    lic_info: lic_str.into(),
                    inc_info: inc_str.into(),
                    aus_info: aus_str.into(),
                    incidencias_str: incidencias_str.into(),
                });
            }
        }
        batch_workers
    }

    // Batch Modal: Abrir modal de modificación masiva de obra y días
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_open_batch_edit_modal(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let state = session_clone.lock().unwrap();
                if state.selected_ids.is_empty() {
                    crate::show_toast_message(&ui, "No hay empleados seleccionados para modificar.");
                    return;
                }

                let batch_workers = compute_batch_workers_list(&state, "__KEEP__", None);
                let count = batch_workers.len() as i32;

                // Identificar qué obras ya tienen asignadas los empleados/filas seleccionadas (incluyendo hermanos del mismo mes)
                let mut currently_assigned_obra_ids: HashSet<Uuid> = HashSet::new();
                let mut currently_assigned_obra_nums: HashSet<String> = HashSet::new();

                for sel_id in &state.selected_ids {
                    if let Some(r) = state.all_rows.iter().find(|x| x.id_reporte_liq == *sel_id) {
                        if let Some(oid) = r.id_registro_obra {
                            currently_assigned_obra_ids.insert(oid);
                        }
                        if !r.obra_numero.trim().is_empty() {
                            currently_assigned_obra_nums.insert(r.obra_numero.trim().to_uppercase());
                        }
                        // Filas hermanas del mismo trabajador en este periodo
                        for sib in state.all_rows.iter().filter(|x| x.id_parent_reporte_liq == r.id_parent_reporte_liq) {
                            if let Some(oid) = sib.id_registro_obra {
                                currently_assigned_obra_ids.insert(oid);
                            }
                            if !sib.obra_numero.trim().is_empty() {
                                currently_assigned_obra_nums.insert(sib.obra_numero.trim().to_uppercase());
                            }
                        }
                    }
                }

                let mut obras_vec = Vec::with_capacity(state.obras_options.len());
                let mut multi_obras_vec = Vec::with_capacity(state.obras_options.len());
                for o in &state.obras_options {
                    obras_vec.push(ReporteObraItem {
                        id: o.id.to_string().into(),
                        numero: o.numero.clone().into(),
                        label: o.label.clone().into(),
                    });

                    let vigencia_str = match (o.fecha_inicio, o.fecha_fin) {
                        (Some(ini), Some(fin)) => format!("{} al {}", ini.format("%d/%m/%Y"), fin.format("%d/%m/%Y")),
                        (Some(ini), None) => format!("Desde {}", ini.format("%d/%m/%Y")),
                        (None, Some(fin)) => format!("Hasta {}", fin.format("%d/%m/%Y")),
                        (None, None) => String::new(),
                    };
                    let tope_est = if let Some(first_sel_id) = state.selected_ids.iter().next() {
                        if let Some(r) = state.all_rows.iter().find(|x| x.id_reporte_liq == *first_sel_id) {
                            parse_month_and_year(&r.mes_periodo, r.anio_periodo, &r.periodo_str)
                                .and_then(|(m, y)| calculate_obra_days_in_month(m, y, o.fecha_inicio, o.fecha_fin))
                                .unwrap_or(30)
                        } else {
                            30
                        }
                    } else {
                        30
                    };

                    let is_assigned = currently_assigned_obra_ids.contains(&o.id)
                        || currently_assigned_obra_nums.contains(&o.numero.trim().to_uppercase());

                    multi_obras_vec.push(ReporteBatchObraItem {
                        id: o.id.to_string().into(),
                        numero: o.numero.clone().into(),
                        label: o.label.clone().into(),
                        vigencia_str: vigencia_str.into(),
                        dias_tope_est: tope_est as i32,
                        selected: is_assigned,
                    });
                }

                let sel_count = multi_obras_vec.iter().filter(|x| x.selected).count() as i32;

                let app_data = ui.global::<AppData>();
                app_data.set_reporte_batch_edit_worker_count(count);
                app_data.set_reporte_batch_edit_workers(ModelRc::new(VecModel::from(batch_workers)));
                app_data.set_reporte_batch_edit_filtered_obras(ModelRc::new(VecModel::from(obras_vec)));
                app_data.set_reporte_batch_edit_obras_multiselect(ModelRc::new(VecModel::from(multi_obras_vec)));
                app_data.set_reporte_batch_edit_selected_obras_count(sel_count);
                app_data.set_reporte_batch_edit_multi_obra_enabled(sel_count > 1);
                app_data.set_reporte_batch_edit_selected_obra_id("__KEEP__".into());
                app_data.set_reporte_batch_edit_selected_obra_label("🔄 Mantener Obras Actuales (Sin Cambios)".into());
                app_data.set_reporte_batch_edit_search_query("🔄 Mantener Obras Actuales (Sin Cambios)".into());
                app_data.set_reporte_batch_edit_dias_cedula_val("".into());
                app_data.set_reporte_batch_edit_dias_obra_val("".into());
                app_data.set_reporte_batch_edit_change_obra(sel_count > 0);
                app_data.set_reporte_batch_edit_change_dias_cedula(false);
                app_data.set_reporte_batch_edit_change_dias_obra(false);
                app_data.set_reporte_batch_edit_dropdown_open(false);
                app_data.set_reporte_batch_edit_alert_show(false);
                app_data.set_reporte_batch_edit_alert_text("".into());
                app_data.set_show_reporte_batch_edit_modal(true);
            }
        });
    }

    // Batch Modal: Cerrar modal de modificación masiva
    {
        let ui_weak = main_window.as_weak();
        app_logic.on_reporte_close_batch_edit_modal(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let app_data = ui.global::<AppData>();
                app_data.set_reporte_batch_edit_alert_show(false);
                app_data.set_show_reporte_batch_edit_modal(false);
                app_data.set_reporte_batch_edit_dropdown_open(false);
            }
        });
    }

    // Batch Modal: Seleccionar/deseleccionar obra en modo multi-obra
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_batch_edit_toggle_obra(move |obra_id_str| {
            if let Some(ui) = ui_weak.upgrade() {
                let app_data = ui.global::<AppData>();
                let current_model = app_data.get_reporte_batch_edit_obras_multiselect();
                let mut updated_vec = Vec::new();
                let mut sel_count = 0;
                let mut selected_uuids = Vec::new();

                for i in 0..current_model.row_count() {
                    if let Some(mut item) = current_model.row_data(i) {
                        if item.id == obra_id_str {
                            item.selected = !item.selected;
                        }
                        if item.selected {
                            sel_count += 1;
                            if let Ok(uid) = Uuid::parse_str(&item.id) {
                                selected_uuids.push(uid);
                            }
                        }
                        updated_vec.push(item);
                    }
                }

                // Recalcular dinámicamente los topes de TODOS los trabajadores seleccionados
                // iterando individualmente sobre su mes, año e incidencias
                let workers_model = app_data.get_reporte_batch_edit_workers();
                let mut workers = Vec::new();
                for i in 0..workers_model.row_count() {
                    if let Some(w) = workers_model.row_data(i) {
                        workers.push(w);
                    }
                }

                {
                    let state = session_clone.lock().unwrap();

                    for worker in &mut workers {
                        let w_uuid = Uuid::parse_str(&worker.id).ok();
                        if let Some(r) = state.all_rows.iter().find(|x| Some(x.id_reporte_liq) == w_uuid) {
                            let (m_num, y_num) = parse_month_and_year(&r.mes_periodo, r.anio_periodo, &r.periodo_str).unwrap_or((1, 2024));
                            let days_in_month = crate::db::reporte_liquidaciones::get_month_date_range(m_num, y_num as i32).map(|(_, _, d)| d as i32).unwrap_or(30);
                            let sum_incidencias = (r.lic + r.inc + r.aus).round() as i32;
                            let cedula_val = worker.dias_cedula;

                            let total_disp = if cedula_val > 0 && cedula_val < days_in_month {
                                (cedula_val - sum_incidencias).max(0)
                            } else {
                                (days_in_month - sum_incidencias).max(0)
                            };

                            worker.total_disponibles = total_disp;

                            if selected_uuids.is_empty() {
                                worker.tope_max = total_disp;
                                worker.dias_obra = 0;
                                worker.dias_obra_str = "0".into();
                            } else {
                                let mut combined_active = 0i32;
                                for sel_id in &selected_uuids {
                                    if let Some(o) = state.obras_options.iter().find(|o| o.id == *sel_id) {
                                        let d_act = match calculate_obra_days_in_month(m_num, y_num, o.fecha_inicio, o.fecha_fin) {
                                            Some(d) => d as i32,
                                            None => days_in_month,
                                        };
                                        combined_active = combined_active.max(d_act);
                                    }
                                }
                                worker.tope_max = total_disp.min(combined_active);
                                worker.dias_obra = worker.tope_max;
                                worker.dias_obra_str = worker.tope_max.to_string().into();
                            }

                            worker.has_error = worker.dias_obra > worker.tope_max;
                        }
                    }
                }

                app_data.set_reporte_batch_edit_workers(ModelRc::new(VecModel::from(workers)));
                app_data.set_reporte_batch_edit_obras_multiselect(ModelRc::new(VecModel::from(updated_vec)));
                app_data.set_reporte_batch_edit_selected_obras_count(sel_count);
                if sel_count > 0 {
                    app_data.set_reporte_batch_edit_alert_show(false);
                    app_data.set_reporte_batch_edit_change_obra(true);
                    app_data.set_reporte_batch_edit_multi_obra_enabled(true);
                } else {
                    app_data.set_reporte_batch_edit_change_obra(false);
                    app_data.set_reporte_batch_edit_multi_obra_enabled(false);
                }
            }
        });
    }

    // Batch Modal: Edición reactiva inline de Días Obra en la tabla de trabajadores (Regla Amaya Aranda)
    {
        let ui_weak = main_window.as_weak();
        app_logic.on_reporte_batch_worker_dias_changed(move |worker_id_str, new_dias_str| {
            if let Some(ui) = ui_weak.upgrade() {
                let modelo = ui.global::<AppData>().get_reporte_batch_edit_workers();
                aplicar_dias_lote(&modelo, &worker_id_str, &new_dias_str);
            }
        });
    }

    // Batch Modal: Cambio en Días Cédula para recalcular tope máx en tiempo real
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_batch_edit_dias_cedula_changed(move |ced_str| {
            if let Some(ui) = ui_weak.upgrade() {
                let app_data = ui.global::<AppData>();
                let forced_cedula = ced_str.trim().parse::<i16>().ok();
                let current_model = app_data.get_reporte_batch_edit_obras_multiselect();
                let mut selected_uuids = Vec::new();
                for i in 0..current_model.row_count() {
                    if let Some(item) = current_model.row_data(i) {
                        if item.selected {
                            if let Ok(uid) = Uuid::parse_str(&item.id) {
                                selected_uuids.push(uid);
                            }
                        }
                    }
                }

                let workers_model = app_data.get_reporte_batch_edit_workers();
                let mut workers = Vec::new();
                for i in 0..workers_model.row_count() {
                    if let Some(w) = workers_model.row_data(i) {
                        workers.push(w);
                    }
                }

                {
                    let state = session_clone.lock().unwrap();
                    for worker in &mut workers {
                        let w_uuid = Uuid::parse_str(&worker.id).ok();
                        if let Some(r) = state.all_rows.iter().find(|x| Some(x.id_reporte_liq) == w_uuid) {
                            let (m_num, y_num) = parse_month_and_year(&r.mes_periodo, r.anio_periodo, &r.periodo_str).unwrap_or((1, 2024));
                            let days_in_month = crate::db::reporte_liquidaciones::get_month_date_range(m_num, y_num as i32).map(|(_, _, d)| d as i32).unwrap_or(30);
                            let sum_incidencias = (r.lic + r.inc + r.aus).round() as i32;

                            let cedula_val = forced_cedula.unwrap_or(r.dias_cedula) as i32;
                            worker.dias_cedula = cedula_val;

                            let total_disp = if cedula_val > 0 && cedula_val < days_in_month {
                                (cedula_val - sum_incidencias).max(0)
                            } else {
                                (days_in_month - sum_incidencias).max(0)
                            };
                            worker.total_disponibles = total_disp;

                            if selected_uuids.is_empty() {
                                worker.tope_max = total_disp;
                                worker.dias_obra = 0;
                                worker.dias_obra_str = "0".into();
                            } else {
                                let mut combined_active = 0i32;
                                for sel_id in &selected_uuids {
                                    if let Some(o) = state.obras_options.iter().find(|o| o.id == *sel_id) {
                                        let d_act = match calculate_obra_days_in_month(m_num, y_num, o.fecha_inicio, o.fecha_fin) {
                                            Some(d) => d as i32,
                                            None => days_in_month,
                                        };
                                        combined_active = combined_active.max(d_act);
                                    }
                                }
                                worker.tope_max = total_disp.min(combined_active);
                                worker.dias_obra = worker.tope_max;
                                worker.dias_obra_str = worker.tope_max.to_string().into();
                            }

                            worker.has_error = worker.dias_obra > worker.tope_max;
                        }
                    }
                }
                app_data.set_reporte_batch_edit_workers(ModelRc::new(VecModel::from(workers)));
            }
        });
    }


    // Batch Modal: Aplicar modificación masiva a todos los seleccionados
    {
        let ui_weak = main_window.as_weak();
        let pool_clone = db_pool.clone();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_submit_batch_edit(move |obra_id_str, change_obra, dias_ced_str, change_ced, dias_obr_str, change_obr| {
            if let Some(ui) = ui_weak.upgrade() {
                crate::app_logger::log_ui_event(
                    "Reporte Liquidaciones",
                    "Modal Edición Masiva",
                    "Click Botón Guardar Cambios Masivos",
                    &format!("obra='{}' (cambiar={}), dias_ced='{}' (cambiar={}), dias_obr='{}' (cambiar={})",
                        obra_id_str, change_obra, dias_ced_str, change_ced, dias_obr_str, change_obr
                    ),
                );

                let app_data = ui.global::<AppData>();

                let multi_model = app_data.get_reporte_batch_edit_obras_multiselect();
                let mut selected_obra_uuids = Vec::new();
                for i in 0..multi_model.row_count() {
                    if let Some(item) = multi_model.row_data(i) {
                        if item.selected {
                            if let Ok(u) = Uuid::parse_str(&item.id) {
                                selected_obra_uuids.push(u);
                            }
                        }
                    }
                }

                let batch_workers_model = app_data.get_reporte_batch_edit_workers();
                let mut inline_worker_days: HashMap<Uuid, i16> = HashMap::new();
                for i in 0..batch_workers_model.row_count() {
                    if let Some(w) = batch_workers_model.row_data(i) {
                        if let Ok(uid) = Uuid::parse_str(&w.id) {
                            inline_worker_days.insert(uid, w.dias_obra as i16);
                        }
                    }
                }

                let has_ced_change = change_ced && !dias_ced_str.trim().is_empty();
                let has_obr_change = change_obr && !dias_obr_str.trim().is_empty();

                // Caso 1: Se seleccionaron 1 o más obras en el checklist
                if !selected_obra_uuids.is_empty() {
                    let target_ced_opt = if has_ced_change {
                        match dias_ced_str.trim().parse::<i16>() {
                            Ok(d) if (1..=31).contains(&d) => Some(d),
                            _ => {
                                crate::form_errors::mostrar_error_campo(&ui, "dias_cedula", "Debe ser un número entero entre 1 y 31.");
                                return;
                            }
                        }
                    } else {
                        None
                    };

                    let target_obr_opt = if has_obr_change {
                        match dias_obr_str.trim().parse::<i16>() {
                            Ok(d) if (0..=31).contains(&d) => Some(d),
                            _ => {
                                crate::form_errors::mostrar_error_campo(&ui, "dias_obra", "Debe ser un número entero entre 0 y 31.");
                                return;
                            }
                        }
                    } else {
                        None
                    };

                    let (parent_ids, revision_uuid) = {
                        let state = session_clone.lock().unwrap();
                        let mut p_set = HashSet::new();
                        for rid in &state.selected_ids {
                            if let Some(r) = state.all_rows.iter().find(|x| x.id_reporte_liq == *rid || x.id_parent_reporte_liq == *rid) {
                                if !r.clave.trim().eq_ignore_ascii_case("baja") {
                                    p_set.insert(r.id_parent_reporte_liq);
                                }
                            }
                        }
                        let rev_uuid = state.current_revision_id.as_deref()
                            .and_then(|id_str| Uuid::parse_str(id_str).ok())
                            .or_else(|| state.all_rows.first().map(|r| r.id_revision))
                            .unwrap_or(Uuid::nil());
                        (p_set.into_iter().collect::<Vec<Uuid>>(), rev_uuid)
                    };

                    if parent_ids.is_empty() {
                        crate::form_errors::mostrar_error_general(&ui, "No hay empleados para vincular", "Ninguno de los empleados seleccionados puede vincularse (por ejemplo, todos están dados de baja).");
                        return;
                    }

                    if let Some(ref pool) = pool_clone {
                        let mut client = match pool.get() {
                            Ok(c) => c,
                            Err(e) => {
                                crate::form_errors::mostrar_error_general(&ui, "Sin conexión con la base de datos", &format!("Error conectando a BD: {}", e));
                                return;
                            }
                        };

                        match crate::db::reporte_liquidaciones::batch_assign_multiple_obras_to_employees(
                            &mut client,
                            revision_uuid,
                            &parent_ids,
                            &selected_obra_uuids,
                            target_ced_opt,
                            target_obr_opt,
                            Some(&inline_worker_days),
                        ) {
                            Ok(batch_res) => {
                                match crate::db::reporte_liquidaciones::fetch_reporte_liquidaciones(&mut client, revision_uuid) {
                                    Ok(refreshed_rows) => {
                                        let mut state = session_clone.lock().unwrap();
                                        state.all_rows = refreshed_rows;
                                        let valid_ids: HashSet<Uuid> = state.all_rows.iter().map(|r| r.id_reporte_liq).collect();
                                        state.selected_ids.retain(|id| valid_ids.contains(id));
                                        update_unique_empleados_catalog(&mut state, &ui.global::<AppData>());
                                        apply_reporte_filtering(&mut state);
                                        render_reporte_ui(&ui, &state);
                                    }
                                    Err(e) => {
                                        log::error!("Error refrescando filas tras asignación múltiple: {}", e);
                                    }
                                }

                                app_data.set_show_reporte_batch_edit_modal(false);
                                crate::show_toast_message(
                                    &ui,
                                    &format!("Se vincularon exitosamente {} obras a {} empleados.",
                                        batch_res.obras_linked_count, batch_res.employees_updated
                                    ),
                                );
                                return;
                            }
                            Err(err_msg) => {
                                app_data.set_reporte_batch_edit_alert_text(err_msg.clone().into());
                                app_data.set_reporte_batch_edit_alert_type("error".into());
                                app_data.set_reporte_batch_edit_alert_show(false);
                                crate::form_errors::mostrar_error_general(&ui, "No se pudieron vincular las obras", &err_msg);
                                return;
                            }
                        }
                    }
                    return;
                }

                // Caso 2: No se seleccionaron obras en el checklist (modificar Días Cédula y/o Días Obra)
                let has_inline_obr_changes = !has_obr_change && {
                    let state = session_clone.lock().unwrap();
                    inline_worker_days.iter().any(|(wid, &dias)| {
                        state.all_rows.iter().any(|r| r.id_reporte_liq == *wid && r.dias_obra != dias)
                    })
                };

                if !has_ced_change && !has_obr_change && !has_inline_obr_changes {
                    crate::app_logger::log_ui_error(
                        "Reporte Liquidaciones",
                        "Modal Edición Masiva",
                        "Validación Ningún Campo Seleccionado",
                        "El usuario no seleccionó obras ni activó campos a modificar",
                    );
                    app_data.set_reporte_batch_edit_alert_text("Por favor selecciona al menos 1 obra de la lista o activa un campo a modificar (Días Cédula o Días Obra).".into());
                    app_data.set_reporte_batch_edit_alert_type("warning".into());
                    app_data.set_reporte_batch_edit_alert_show(true);
                    crate::show_toast_message(
                        &ui,
                        "Por favor selecciona al menos una obra o activa un campo a modificar.",
                    );
                    return;
                }

                let target_ced_opt = if has_ced_change {
                    match dias_ced_str.trim().parse::<i16>() {
                        Ok(d) if (1..=31).contains(&d) => Some(d),
                        _ => {
                            crate::app_logger::log_ui_error(
                                "Reporte Liquidaciones",
                                "Modal Edición Masiva",
                                "Validación Días Cédula Fuera de Rango",
                                &format!("Valor inválido: '{}'", dias_ced_str),
                            );
                            crate::form_errors::mostrar_error_campo(&ui, "dias_cedula", "Debe ser un número entero entre 1 y 31.");
                            return;
                        }
                    }
                } else {
                    None
                };

                let target_obr_opt = if has_obr_change {
                    match dias_obr_str.trim().parse::<i16>() {
                        Ok(d) if (0..=31).contains(&d) => Some(d),
                        _ => {
                            crate::app_logger::log_ui_error(
                                "Reporte Liquidaciones",
                                "Modal Edición Masiva",
                                "Validación Días Obra Fuera de Rango",
                                &format!("Valor inválido: '{}'", dias_obr_str),
                            );
                            crate::form_errors::mostrar_error_campo(&ui, "dias_obra", "Debe ser un número entero entre 0 y 31.");
                            return;
                        }
                    }
                } else {
                    None
                };

                let mut count = 0;
                let mut modified_fields = Vec::new();
                if target_ced_opt.is_some() {
                    modified_fields.push("Días Cédula");
                }
                if target_obr_opt.is_some() {
                    modified_fields.push("Días Obra");
                }
                if target_obr_opt.is_none() && has_inline_obr_changes {
                    modified_fields.push("Días Obra individuales");
                }

                let rows_for_db: Vec<(Uuid, i16, i16, Option<Uuid>)> = {
                    let mut state = session_clone.lock().unwrap();
                    let ids_to_modify: HashSet<Uuid> = state.selected_ids.clone();
                    if ids_to_modify.is_empty() {
                        crate::form_errors::mostrar_error_general(&ui, "No hay filas seleccionadas", "Selecciona al menos una fila del reporte antes de aplicar la edición masiva.");
                        return;
                    }

                    let obras_map: HashMap<Uuid, (Option<NaiveDate>, Option<NaiveDate>)> = state
                        .obras_options
                        .iter()
                        .map(|o| (o.id, (o.fecha_inicio, o.fecha_fin)))
                        .collect();

                    let movements_map = build_all_employee_movements_map(&state.all_rows);
                    let mut modified_ids = HashSet::new();
                    let mut clamped_count = 0;

                    for row in state.all_rows.iter_mut() {
                        if ids_to_modify.contains(&row.id_reporte_liq) {
                            if row.clave.trim().eq_ignore_ascii_case("baja") {
                                continue;
                            }

                            let key = (row.id_empleado, row.mes_periodo.trim().to_uppercase(), row.anio_periodo);
                            let movs = movements_map.get(&key).map(|v| v.as_slice()).unwrap_or(&[]);

                            let (obra_ini, obra_fin) = row.id_registro_obra
                                .and_then(|oid| obras_map.get(&oid).copied())
                                .unwrap_or((None, None));

                            if let Some(dias_ced) = target_ced_opt {
                                row.dias_cedula = dias_ced;
                            }

                            let (max_permitido, _) = calculate_max_dias_obra_for_employee_movements(
                                row.dias_cedula,
                                row.lic,
                                row.inc,
                                row.aus,
                                &row.mes_periodo,
                                row.anio_periodo,
                                &row.periodo_str,
                                obra_ini,
                                obra_fin,
                                movs,
                            );

                            if let Some(dias_obr) = target_obr_opt {
                                let valid_obr = dias_obr.min(max_permitido);
                                if valid_obr < dias_obr {
                                    clamped_count += 1;
                                }
                                row.dias_obra = valid_obr;
                            } else if let Some(&inline_dias) = inline_worker_days.get(&row.id_reporte_liq) {
                                let valid_obr = inline_dias.min(max_permitido);
                                if valid_obr < inline_dias {
                                    clamped_count += 1;
                                }
                                row.dias_obra = valid_obr;
                            } else if row.dias_obra > max_permitido {
                                row.dias_obra = max_permitido;
                                clamped_count += 1;
                            }

                            row.tiene_inconsistencia = false;
                            row.observacion_validacion = String::new();
                            recalculate_row_in_memory(row);
                            count += 1;
                            modified_ids.insert(row.id_reporte_liq);
                        }
                    }

                    let rows = state
                        .all_rows
                        .iter()
                        .filter(|r| modified_ids.contains(&r.id_reporte_liq))
                        .map(|r| (r.id_reporte_liq, r.dias_cedula, r.dias_obra, r.id_registro_obra))
                        .collect();

                    apply_reporte_filtering(&mut state);
                    render_reporte_ui(&ui, &state);

                    if clamped_count > 0 {
                        modified_fields.push("Días Obra ajustados al límite");
                    }

                    rows
                };

                // Cerrar modal
                ui.global::<AppData>().set_show_reporte_batch_edit_modal(false);
                ui.global::<AppData>().set_reporte_batch_edit_dropdown_open(false);

                // Persistir en segundo plano
                if let Some(ref pool) = pool_clone {
                    persistir_filas_en_segundo_plano(&ui, pool.clone(), rows_for_db, "No se guardó la edición masiva en la base de datos");
                }

                let desc = modified_fields.join(", ");
                crate::show_toast_message(
                    &ui,
                    &format!("Modificación masiva aplicada a {} empleados ({}).", count, desc),
                );
            }
        });
    }

    // 19. Exportar a Excel: abre la lista de verificación del entregable (no exporta directamente)
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        let pool_clone = db_pool.clone();
        app_logic.on_exportar_reporte_liquidaciones_excel(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let ctx = {
                let state = session_clone.lock().unwrap();
                ContextoEntregable::desde_estado(&state)
            };
            let Some(pool) = pool_clone.clone() else {
                crate::show_toast_message(&ui, "Sin conexión a la base de datos.");
                return;
            };
            match preparar_verificacion(&pool, &ctx) {
                Ok((lista, version)) => {
                    let app_data = ui.global::<AppData>();
                    app_data.set_entregable_puntos(modelo_puntos(&lista));
                    app_data.set_entregable_puede_entregar(lista.puede_entregar);
                    app_data.set_entregable_siguiente_version(version);
                    app_data.set_entregable_resumen(formato_resumen(&lista.resumen).into());
                    app_data.set_show_entregable_modal(true);
                }
                Err(e) => {
                    log::error!("Error preparando la verificación del entregable: {}", e);
                    crate::show_toast_message(&ui, &format!("No se pudo preparar el entregable: {e}"));
                }
            }
        });
    }

    // 19b. Entregable IMSS: borrador, entregable versionado (segundo plano), historial y descarga
    {
        let historial: Arc<Mutex<Vec<ExportacionInfo>>> = Arc::new(Mutex::new(Vec::new()));

        // Borrador: vista filtrada, sin subir ni registrar
        {
            let ui_weak = main_window.as_weak();
            let session_clone = reporte_session.clone();
            let pool_clone = db_pool.clone();
            app_logic.on_entregable_generar_borrador(move || {
                let Some(ui) = ui_weak.upgrade() else { return };
                let solo_vista_filtrada = ui.global::<AppData>().get_entregable_borrador_solo_filtrada();
                ui.global::<AppData>().set_show_entregable_modal(false);
                let ctx = {
                    let state = session_clone.lock().unwrap();
                    ContextoEntregable::desde_estado(&state)
                };
                let filas_a_exportar = if solo_vista_filtrada {
                    ctx.filtered_rows.len()
                } else {
                    ctx.all_rows.len()
                };
                if filas_a_exportar == 0 {
                    let mensaje = if solo_vista_filtrada {
                        "No hay filas en la vista para generar el Excel de trabajo."
                    } else {
                        "No hay filas activas para generar el Excel de trabajo."
                    };
                    crate::show_toast_message(&ui, mensaje);
                    return;
                }
                let Some(pool) = pool_clone.clone() else {
                    crate::form_errors::mostrar_error_sistema(&ui, "No se pudo generar el Excel de trabajo", &crate::form_errors::describir_error("Sin conexión a la base de datos."));
                    return;
                };
                let alcance = if solo_vista_filtrada { "solo vista filtrada" } else { "todas las filas activas" };
                crate::operacion_ui::ejecutar_con_avance(
                    &ui,
                    "Generando Excel de trabajo…",
                    &format!("Generando el Excel de trabajo ({alcance}). No se guarda en la bóveda ni se registra versión."),
                    move || generar_borrador(&pool, &ctx, solo_vista_filtrada),
                    move |ui, resultado| match resultado {
                        Ok(ruta) => {
                            let nombre = ruta
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            let etiqueta = if solo_vista_filtrada {
                                "Excel de trabajo generado (solo vista filtrada)"
                            } else {
                                "Excel de trabajo generado (todas las filas activas)"
                            };
                            crate::show_toast_message(ui, &format!("{etiqueta}: {nombre}"));
                            ofrecer_guardar(ui, &ruta, "Guardar Excel de trabajo", None);
                        }
                        Err(e) => {
                            log::error!("Error generando borrador de liquidaciones: {}", e);
                            crate::form_errors::mostrar_error_sistema(ui, "No se pudo generar el Excel de trabajo", &crate::form_errors::describir_error(&e));
                        }
                    },
                );
            });
        }

        // Entregable: todas las filas activas, guardado en la bóveda y registro de versión
        {
            let ui_weak = main_window.as_weak();
            let session_clone = reporte_session.clone();
            let pool_clone = db_pool.clone();
            app_logic.on_entregable_generar_definitivo(move || {
                let Some(ui) = ui_weak.upgrade() else { return };
                let app_data = ui.global::<AppData>();
                if !app_data.get_entregable_puede_entregar() {
                    crate::show_toast_message(
                        &ui,
                        "No se puede generar el entregable: resuelve los puntos bloqueantes.",
                    );
                    return;
                }
                let version = app_data.get_entregable_siguiente_version();
                app_data.set_show_entregable_modal(false);
                let ctx = {
                    let state = session_clone.lock().unwrap();
                    ContextoEntregable::desde_estado(&state)
                };
                let Some(pool) = pool_clone.clone() else {
                    crate::form_errors::mostrar_error_sistema(&ui, "No se pudo generar el entregable", &crate::form_errors::describir_error("Sin conexión a la base de datos."));
                    return;
                };
                crate::operacion_ui::ejecutar_con_avance(
                    &ui,
                    &format!("Generando entregable IMSS v{version}…"),
                    "Generando el Excel con todas las filas activas, guardándolo en la bóveda cifrada y registrando la versión.",
                    move || generar_entregable(&pool, &ctx, version),
                    move |ui, resultado| match resultado {
                        Ok(entregado) => {
                            crate::show_toast_message(
                                ui,
                                &format!(
                                    "Entregable v{} generado y registrado (hash {})",
                                    entregado.version,
                                    hash_corto(&entregado.hash)
                                ),
                            );
                            ofrecer_guardar(
                                ui,
                                &entregado.ruta,
                                "Guardar entregable IMSS",
                                Some(entregado.version),
                            );
                        }
                        Err(e) => {
                            log::error!("Error generando entregable de liquidaciones: {}", e);
                            crate::form_errors::mostrar_error_sistema(ui, "No se pudo generar el entregable", &crate::form_errors::describir_error(&e));
                        }
                    },
                );
            });
        }

        // Cerrar modal de verificación
        {
            let ui_weak = main_window.as_weak();
            app_logic.on_entregable_cerrar(move || {
                if let Some(ui) = ui_weak.upgrade() {
                    ui.global::<AppData>().set_show_entregable_modal(false);
                }
            });
        }

        // Cerrar historial
        {
            let ui_weak = main_window.as_weak();
            app_logic.on_entregable_cerrar_historial(move || {
                if let Some(ui) = ui_weak.upgrade() {
                    ui.global::<AppData>().set_show_entregable_historial(false);
                }
            });
        }

        // Abrir historial de versiones registradas
        {
            let ui_weak = main_window.as_weak();
            let session_clone = reporte_session.clone();
            let pool_clone = db_pool.clone();
            let historial = historial.clone();
            app_logic.on_entregable_abrir_historial(move || {
                let Some(ui) = ui_weak.upgrade() else { return };
                let rev = {
                    let state = session_clone.lock().unwrap();
                    revision_activa(&state)
                };
                let Some(rev) = rev else {
                    crate::show_toast_message(&ui, "No hay una revisión activa seleccionada.");
                    return;
                };
                let Some(pool) = pool_clone.clone() else {
                    crate::show_toast_message(&ui, "Sin conexión a la base de datos.");
                    return;
                };
                let consulta = pool
                    .get()
                    .map_err(|e| format!("conexión a la base de datos: {e}"))
                    .and_then(|mut client| listar_exportaciones(&mut client, rev));
                match consulta {
                    Ok(versiones) => {
                        let filas: Vec<EntregableVersion> = versiones
                            .iter()
                            .map(|v| EntregableVersion {
                                id: v.id.to_string().into(),
                                version: v.version,
                                tipo: v.tipo.as_str().into(),
                                fecha: v.creado.as_str().into(),
                                hash: hash_corto(&v.sha256).into(),
                                resumen: resumen_historial(v.resumen.as_ref()).into(),
                            })
                            .collect();
                        *historial.lock().unwrap() = versiones;
                        let app_data = ui.global::<AppData>();
                        app_data.set_entregable_historial(ModelRc::new(VecModel::from(filas)));
                        app_data.set_show_entregable_historial(true);
                    }
                    Err(e) => {
                        log::error!("Error listando entregables de liquidaciones: {}", e);
                        crate::show_toast_message(&ui, &format!("No se pudo cargar el historial: {e}"));
                    }
                }
            });
        }

        // Descargar una versión registrada y verificar su hash
        {
            let ui_weak = main_window.as_weak();
            let historial = historial.clone();
            app_logic.on_entregable_descargar(move |id: SharedString| {
                let Some(ui) = ui_weak.upgrade() else { return };
                let info = historial
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|v| v.id.to_string() == id.as_str())
                    .cloned();
                let Some(info) = info else {
                    crate::show_toast_message(
                        &ui,
                        "No se encontró esa versión; vuelve a abrir el historial.",
                    );
                    return;
                };
                let version = info.version;
                crate::operacion_ui::ejecutar_con_avance(
                    &ui,
                    "Descargando entregable…",
                    "Leyendo la versión de la bóveda y verificando su hash registrado.",
                    move || descargar_version(&info),
                    move |ui, resultado| match resultado {
                        Ok((ruta, true)) => {
                            crate::show_toast_message(
                                ui,
                                &format!("Entregable v{version} verificado: coincide con el hash registrado."),
                            );
                            ofrecer_guardar(ui, &ruta, "Guardar entregable IMSS", Some(version));
                        }
                        Ok((ruta, false)) => {
                            crate::show_toast_message(
                                ui,
                                &format!("⚠ El archivo descargado (v{version}) no coincide con el hash registrado."),
                            );
                            log::error!("Hash distinto al registrado en {}", ruta.display());
                            ofrecer_guardar(
                                ui,
                                &ruta,
                                "Guardar entregable (no coincide con el registro)",
                                Some(version),
                            );
                        }
                        Err(e) => {
                            log::error!("Error descargando entregable de liquidaciones: {}", e);
                            crate::show_toast_message(ui, &e);
                        }
                    },
                );
            });
        }
    }

    // 20. Revertir cambios
    {
        let ui_weak = main_window.as_weak();
        // El botón solo pide confirmación: revertir descarta las asignaciones del analista.
        app_logic.on_revertir_reporte_liquidaciones(move || {
            if let Some(ui) = ui_weak.upgrade() {
                crate::app_logger::log_ui_event(
                    "Reporte Liquidaciones",
                    "Barra Superior",
                    "Click Botón Revertir Cambios (solicita confirmación)",
                    &format!("revision_id={}", ui.global::<AppData>().get_selected_revision_id()),
                );
                ui.global::<AppData>().set_show_reporte_confirmar_revertir(true);
            }
        });
    }

    // 20b. Cancelar la reversión
    {
        let ui_weak = main_window.as_weak();
        app_logic.on_reporte_cancelar_revertir(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.global::<AppData>().set_show_reporte_confirmar_revertir(false);
            }
        });
    }

    // 20c. Revertir confirmado: corre en segundo plano con capa de avance
    {
        let ui_weak = main_window.as_weak();
        let pool_clone = db_pool.clone();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_confirmar_revertir(move || {
            let Some(ui) = ui_weak.upgrade() else { return };
            let app_data = ui.global::<AppData>();
            app_data.set_show_reporte_confirmar_revertir(false);
            let rev_id = app_data.get_selected_revision_id().to_string();
            let Ok(rev_uuid) = Uuid::parse_str(&rev_id) else {
                crate::show_toast_message(&ui, "Seleccione una revisión antes de revertir.");
                return;
            };
            let Some(pool) = pool_clone.clone() else {
                crate::show_toast_message(&ui, "Sin conexión a la base de datos.");
                return;
            };
            crate::app_logger::log_ui_event(
                "Reporte Liquidaciones",
                "Barra Superior",
                "Revertir Cambios confirmado",
                &format!("revision_id={}", rev_id),
            );
            let pool_recarga = pool_clone.clone();
            let session_recarga = session_clone.clone();
            crate::operacion_ui::ejecutar_con_avance(
                &ui,
                "Revirtiendo cambios del reporte…",
                "Reconstruyendo el Reporte de Liquidaciones con los valores originales de las cédulas y recalculando importes.",
                move || -> Result<usize, String> {
                    let mut client = pool.get().map_err(|e| format!("conexión a la base de datos: {e}"))?;
                    revertir_reporte_liquidaciones_a_originales(&mut client, rev_uuid)
                },
                move |ui, resultado| match resultado {
                    Ok(count) => {
                        log::info!("Revertidos {} registros de reporte liquidaciones a sus valores originales.", count);
                        sync_and_load_reporte_data(ui, &pool_recarga, &session_recarga, &rev_id, false);
                        crate::show_toast_message(ui, "Cambios revertidos a los valores originales de las cédulas.");
                    }
                    Err(e) => {
                        crate::app_logger::log_ui_error("Reporte Liquidaciones", "Barra Superior", "Error al Revertir Cambios", &e);
                        log::error!("Error revirtiendo reporte: {}", e);
                        crate::show_toast_message(ui, &format!("Error al revertir cambios: {}", e));
                    }
                },
            );
        });
    }

    // 21. Abrir modal de ordenamiento multi-criterio
    {
        let ui_weak = main_window.as_weak();
        app_logic.on_reporte_open_sort_modal(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.global::<AppData>().set_show_reporte_sort_modal(true);
            }
        });
    }

    // 23. Cerrar modal de ordenamiento multi-criterio
    {
        let ui_weak = main_window.as_weak();
        app_logic.on_reporte_close_sort_modal(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.global::<AppData>().set_show_reporte_sort_modal(false);
            }
        });
    }

    // 24. Toggle criterio de ordenamiento
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_toggle_sort_criterion(move |criterion| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut state = session_clone.lock().unwrap();
                match criterion.as_str() {
                    "obra" => state.sort_by_obra = !state.sort_by_obra,
                    "anio" => state.sort_by_anio = !state.sort_by_anio,
                    "mes" => state.sort_by_mes = !state.sort_by_mes,
                    "rfc" => state.sort_by_rfc = !state.sort_by_rfc,
                    _ => {}
                }
                apply_reporte_filtering(&mut state);
                render_reporte_ui(&ui, &state);
            }
        });
    }

    // 25. Toggle dirección de ordenamiento
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_toggle_sort_direction(move |criterion| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut state = session_clone.lock().unwrap();
                match criterion.as_str() {
                    "obra" => state.sort_obra_asc = !state.sort_obra_asc,
                    "anio" => state.sort_anio_asc = !state.sort_anio_asc,
                    "mes" => state.sort_mes_asc = !state.sort_mes_asc,
                    "rfc" => state.sort_rfc_asc = !state.sort_rfc_asc,
                    _ => {}
                }
                apply_reporte_filtering(&mut state);
                render_reporte_ui(&ui, &state);
            }
        });
    }

    // 26. Restablecer ordenamiento
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_reset_sorting(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut state = session_clone.lock().unwrap();
                state.sort_by_obra = false;
                state.sort_obra_asc = true;
                state.sort_by_anio = false;
                state.sort_anio_asc = true;
                state.sort_by_mes = false;
                state.sort_mes_asc = true;
                state.sort_by_rfc = false;
                state.sort_rfc_asc = true;
                apply_reporte_filtering(&mut state);
                render_reporte_ui(&ui, &state);
                crate::show_toast_message(&ui, "Ordenamiento restablecido.");
            }
        });
    }

    // 27. Abrir modal "Filtrar…": modo selección si hay filas seleccionadas, modo general si no
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_open_empleados_filter_modal(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut state = session_clone.lock().unwrap();

                // Alcance = empleados de las filas seleccionadas (vacío = modo general)
                let alcance = alcance_desde_seleccion(&state);
                let modo_general = alcance.is_empty();

                // Reutilizar el filtro aplicado solo si es compatible con el modo actual
                let borrador = if state.filtro_activo && (modo_general || state.filtro_aplicado_seleccion) {
                    state.filtro.clone()
                } else {
                    FiltroAvanzado { empleados: alcance.clone(), ..Default::default() }
                };

                state.filtro_modo_general = modo_general;
                state.filtro_alcance_empleados = alcance;
                state.filtro_borrador = borrador;
                state.filtro_busqueda_emp.clear();

                render_filtro_modal(&ui, &state);
                ui.global::<AppData>().set_show_reporte_emp_modal(true);
            }
        });
    }

    // 28. Cerrar modal de empleados
    {
        let ui_weak = main_window.as_weak();
        app_logic.on_reporte_close_empleados_filter_modal(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.global::<AppData>().set_show_reporte_emp_modal(false);
            }
        });
    }

    // 29. Seleccionar todas las apariciones en todos los meses de los empleados del alcance (modo selección)
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_select_all_months_for_selected_employees(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut state = session_clone.lock().unwrap();
                let alcance = state.filtro_alcance_empleados.clone();

                let target_ids: Vec<Uuid> = state.all_rows.iter()
                    .filter(|r| {
                        !r.clave.trim().eq_ignore_ascii_case("baja")
                            && alcance.contains(&clave_empleado(r))
                    })
                    .map(|r| r.id_reporte_liq)
                    .collect();

                let count = target_ids.len();
                state.selected_ids.extend(target_ids);

                ui.global::<AppData>().set_show_reporte_emp_modal(false);
                render_reporte_ui(&ui, &state);
                crate::show_toast_message(
                    &ui,
                    &format!("Se seleccionaron {} apariciones de los empleados en todos los meses.", count),
                );
            }
        });
    }

    // 30. Filtro avanzado: alternar año en el borrador
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_filtro_toggle_anio(move |valor| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut state = session_clone.lock().unwrap();
                if let Ok(anio) = valor.as_str().trim().parse::<i16>() {
                    toggle_en_conjunto(&mut state.filtro_borrador.anios, anio);
                }
                render_filtro_modal(&ui, &state);
            }
        });
    }

    // 31. Filtro avanzado: alternar mes ("YYYY-MM") en el borrador
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_filtro_toggle_mes(move |valor| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut state = session_clone.lock().unwrap();
                if let Some(mes) = parsear_clave_mes(valor.as_str()) {
                    toggle_en_conjunto(&mut state.filtro_borrador.meses, mes);
                }
                render_filtro_modal(&ui, &state);
            }
        });
    }

    // 32. Filtro avanzado: alternar obra (uuid o "sin_asignar") en el borrador
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_filtro_toggle_obra(move |valor| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut state = session_clone.lock().unwrap();
                toggle_en_conjunto(&mut state.filtro_borrador.obras, valor.to_string());
                render_filtro_modal(&ui, &state);
            }
        });
    }

    // 33. Filtro avanzado: alternar empleado en el borrador (en modo selección debe quedar al menos uno)
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_filtro_toggle_empleado(move |valor| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut state = session_clone.lock().unwrap();
                let clave = valor.to_string();
                let mut aviso_minimo = false;
                if state.filtro_borrador.empleados.remove(&clave) {
                    if !state.filtro_modo_general && state.filtro_borrador.empleados.is_empty() {
                        state.filtro_borrador.empleados.insert(clave);
                        aviso_minimo = true;
                    }
                } else {
                    state.filtro_borrador.empleados.insert(clave);
                }
                render_filtro_modal(&ui, &state);
                if aviso_minimo {
                    ui.global::<AppData>().set_reporte_filtro_aviso(
                        "En modo selección debe quedar al menos un empleado.".into(),
                    );
                }
            }
        });
    }

    // 33b. Filtro avanzado: buscar empleado (NSS, nombre, RFC, CURP)
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_filtro_buscar_empleado(move |texto| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut state = session_clone.lock().unwrap();
                state.filtro_busqueda_emp = texto.to_string();
                render_filtro_modal(&ui, &state);
            }
        });
    }

    // 33c. Filtro avanzado: limpiar el borrador (general: vacío; selección: solo los empleados seleccionados)
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_filtro_limpiar_borrador(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut state = session_clone.lock().unwrap();
                state.filtro_borrador = FiltroAvanzado {
                    empleados: state.filtro_alcance_empleados.clone(),
                    ..Default::default()
                };
                render_filtro_modal(&ui, &state);
            }
        });
    }

    // 33d. Filtro avanzado: seleccionar las filas resultantes del filtro aplicado (excluye bajas)
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_filtro_seleccionar_resultados(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut state = session_clone.lock().unwrap();
                let ids: HashSet<Uuid> = state.filtered_rows.iter()
                    .filter(|r| !r.clave.trim().eq_ignore_ascii_case("baja"))
                    .map(|r| r.id_reporte_liq)
                    .collect();
                let count = ids.len();
                state.selected_ids = ids;

                render_reporte_ui(&ui, &state);
                crate::show_toast_message(&ui, &format!("Se seleccionaron {} filas.", count));
            }
        });
    }

    // 34. Aplicar filtro avanzado (NO modifica la selección de filas)
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_apply_emp_filter(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut state = session_clone.lock().unwrap();

                // En modo general hace falta al menos un criterio; en selección el empleado ya viene prellenado
                if state.filtro_modo_general && criterios_no_vacios(&state.filtro_borrador) == 0 {
                    ui.global::<AppData>().set_reporte_filtro_aviso(
                        "Selecciona al menos un criterio (año, mes, obra o empleado).".into(),
                    );
                    return;
                }

                state.filtro = state.filtro_borrador.clone();
                state.filtro_activo = true;
                state.filtro_aplicado_seleccion = !state.filtro_modo_general;
                // Obra y Periodo son de valor único: con el filtro avanzado activo se reinician
                state.filter_obra_idx = 0;
                state.filter_periodo_idx = 0;
                state.current_page = 1;
                ui.global::<AppData>().set_show_reporte_emp_modal(false);

                apply_reporte_filtering(&mut state);
                render_reporte_ui(&ui, &state);

                crate::show_toast_message(
                    &ui,
                    &format!("Filtro activo: {} filas.", state.filtered_rows.len()),
                );
            }
        });
    }

    // 35. Quitar el filtro avanzado aplicado (no modifica la selección de filas)
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_clear_emp_filter(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut state = session_clone.lock().unwrap();
                state.filtro = FiltroAvanzado::default();
                state.filtro_activo = false;
                state.filtro_aplicado_seleccion = false;
                state.filtro_borrador = FiltroAvanzado::default();
                ui.global::<AppData>().set_show_reporte_emp_modal(false);

                apply_reporte_filtering(&mut state);
                render_reporte_ui(&ui, &state);

                crate::show_toast_message(&ui, "Filtro avanzado removido.");
            }
        });
    }

    // 35b. Limpiar todos los filtros (búsqueda, obra, periodo, estado, empleados) y deseleccionar
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_limpiar_todos_filtros(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut state = session_clone.lock().unwrap();
                state.search_query.clear();
                state.filter_obra_idx = 0;
                state.filter_periodo_idx = 0;
                state.filter_estado_idx = 0;
                state.filter_solo_discrepancias = false;
                state.filtro = FiltroAvanzado::default();
                state.filtro_activo = false;
                state.filtro_aplicado_seleccion = false;
                state.filtro_borrador = FiltroAvanzado::default();
                state.filtro_modo_general = true;
                state.filtro_alcance_empleados.clear();
                state.filtro_busqueda_emp.clear();
                state.selected_ids.clear();
                state.selected_unique_emp_ids.clear();
                state.unique_emp_search_query.clear();
                for emp in state.unique_empleados.iter_mut() {
                    emp.selected = false;
                }

                let app_data = ui.global::<AppData>();
                app_data.set_reporte_search_query("".into());
                app_data.set_reporte_filter_obra_idx(0);
                app_data.set_reporte_filter_periodo_idx(0);
                app_data.set_reporte_filter_estado_idx(0);
                app_data.set_reporte_filter_solo_discrepancias(false);
                app_data.set_reporte_unique_empleados_search("".into());
                app_data.set_show_reporte_emp_modal(false);

                apply_reporte_filtering(&mut state);
                render_reporte_ui(&ui, &state);

                crate::show_toast_message(&ui, "Filtros removidos y selección limpiada.");
            }
        });
    }

    // 36. Abrir modal de selección rápida por obra
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_open_select_obras_modal(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut state = session_clone.lock().unwrap();

                // Calcular qué obras ya tienen filas seleccionadas
                let mut selected_obra_ids: HashSet<String> = HashSet::new();
                for id in &state.selected_ids {
                    if let Some(row) = state.all_rows.iter().find(|r| r.id_reporte_liq == *id) {
                        if let Some(oid) = row.id_registro_obra {
                            selected_obra_ids.insert(oid.to_string());
                        } else {
                            selected_obra_ids.insert("sin_asignar".to_string());
                        }
                    }
                }

                let mut obras_items: Vec<(String, String, usize, bool)> = Vec::new();

                for o in &state.all_obras_options {
                    let count = state.all_rows.iter()
                        .filter(|r| r.id_registro_obra == Some(o.id))
                        .map(|r| r.id_empleado)
                        .collect::<HashSet<Uuid>>()
                        .len();
                    let is_selected = selected_obra_ids.contains(&o.id.to_string());
                    obras_items.push((o.id.to_string(), o.label.clone(), count, is_selected));
                }

                let unassigned_count = state.all_rows.iter()
                    .filter(|r| r.id_registro_obra.is_none())
                    .map(|r| r.id_empleado)
                    .collect::<HashSet<Uuid>>()
                    .len();
                let is_selected = selected_obra_ids.contains("sin_asignar");
                obras_items.push(("sin_asignar".to_string(), "⚠️ Sin Asignar (Pendientes)".to_string(), unassigned_count, is_selected));

                state.quick_select_obras = obras_items;

                let models: Vec<ReporteFilterOptionItem> = state.quick_select_obras.iter().map(|(id, lbl, cnt, sel)| {
                    ReporteFilterOptionItem {
                        id: id.as_str().into(),
                        label: lbl.as_str().into(),
                        count: *cnt as i32,
                        selected: *sel,
                    }
                }).collect();

                let app_data = ui.global::<AppData>();
                app_data.set_reporte_quick_select_obras(ModelRc::new(VecModel::from(models)));
                app_data.set_show_reporte_select_obras_modal(true);
            }
        });
    }

    // 37. Cerrar modal de selección rápida por obra
    {
        let ui_weak = main_window.as_weak();
        app_logic.on_reporte_close_select_obras_modal(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.global::<AppData>().set_show_reporte_select_obras_modal(false);
            }
        });
    }

    // 38. Toggle opción en modal de selección rápida por obra
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_toggle_quick_select_obra(move |id_str| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut state = session_clone.lock().unwrap();
                for item in state.quick_select_obras.iter_mut() {
                    if item.0 == id_str.as_str() {
                        item.3 = !item.3;
                    }
                }

                let models: Vec<ReporteFilterOptionItem> = state.quick_select_obras.iter().map(|(id, lbl, cnt, sel)| {
                    ReporteFilterOptionItem {
                        id: id.as_str().into(),
                        label: lbl.as_str().into(),
                        count: *cnt as i32,
                        selected: *sel,
                    }
                }).collect();

                ui.global::<AppData>().set_reporte_quick_select_obras(ModelRc::new(VecModel::from(models)));
            }
        });
    }

    // 39. Marcar/Desmarcar todas en selección rápida por obra
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_quick_select_all_obras(move |select_all| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut state = session_clone.lock().unwrap();
                for item in state.quick_select_obras.iter_mut() {
                    item.3 = select_all;
                }

                let models: Vec<ReporteFilterOptionItem> = state.quick_select_obras.iter().map(|(id, lbl, cnt, sel)| {
                    ReporteFilterOptionItem {
                        id: id.as_str().into(),
                        label: lbl.as_str().into(),
                        count: *cnt as i32,
                        selected: *sel,
                    }
                }).collect();

                ui.global::<AppData>().set_reporte_quick_select_obras(ModelRc::new(VecModel::from(models)));
            }
        });
    }

    // 40. Aplicar selección rápida por obra
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_apply_quick_select_obras(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let mut state = session_clone.lock().unwrap();
                let sel_ids: HashSet<String> = state.quick_select_obras.iter()
                    .filter(|(_, _, _, sel)| *sel)
                    .map(|(id, _, _, _)| id.clone())
                    .collect();

                if sel_ids.is_empty() {
                    crate::show_toast_message(&ui, "Por favor marca al menos un registro de obra para seleccionar.");
                    return;
                }

                let mut newly_selected = HashSet::new();
                for row in &state.all_rows {
                    if row.clave.trim().eq_ignore_ascii_case("baja") {
                        continue;
                    }
                    let matches = match row.id_registro_obra {
                        Some(oid) => sel_ids.contains(&oid.to_string()),
                        None => sel_ids.contains("sin_asignar"),
                    };
                    if matches {
                        newly_selected.insert(row.id_reporte_liq);
                    }
                }

                state.selected_ids = newly_selected;
                let sel_count = state.selected_ids.len();

                ui.global::<AppData>().set_show_reporte_select_obras_modal(false);

                apply_reporte_filtering(&mut state);
                render_reporte_ui(&ui, &state);

                crate::show_toast_message(
                    &ui,
                    &format!("Se seleccionaron {} registros de empleados correspondientes a las obras elegidas.", sel_count),
                );
            }
        });
    }

    // 41. Desvincular Obra en Lote
    {
        let ui_weak = main_window.as_weak();
        let pool_clone = db_pool.clone();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_batch_desvincular_obra(move || {
            if let Some(ui) = ui_weak.upgrade() {
                crate::app_logger::log_ui_event(
                    "Reporte Liquidaciones",
                    "Barra Acciones Masivas",
                    "Click Botón Desvincular Obra en Lote",
                    "Desvinculando registro de obra de los empleados seleccionados",
                );
                let mut count = 0;
                let rows_for_db: Vec<(Uuid, i16, i16, Option<Uuid>)> = {
                    let mut state = session_clone.lock().unwrap();
                    let ids_to_modify: HashSet<Uuid> = if state.selected_ids.is_empty() {
                        state.filtered_rows.iter()
                            .filter(|r| !r.clave.trim().eq_ignore_ascii_case("baja"))
                            .map(|r| r.id_reporte_liq)
                            .collect()
                    } else {
                        state.selected_ids.clone()
                    };

                    if ids_to_modify.is_empty() {
                        crate::app_logger::log_ui_error(
                            "Reporte Liquidaciones",
                            "Barra Acciones Masivas",
                            "Validación Sin Registros para Desvincular",
                            "No hay registros seleccionados para desvincular",
                        );
                        crate::show_toast_message(&ui, "No hay registros seleccionados para desvincular.");
                        return;
                    }

                    for row in state.all_rows.iter_mut() {
                        if ids_to_modify.contains(&row.id_reporte_liq) {
                            if row.clave.trim().eq_ignore_ascii_case("baja") {
                                continue;
                            }
                            row.id_registro_obra = None;
                            row.obra_numero.clear();
                            row.obra_label = "⚠️ Sin Asignar (Pendiente)".to_string();
                            row.dias_obra = 0;
                            row.obra_creado_usuario = false;
                            recalculate_row_in_memory(row);
                            count += 1;
                        }
                    }

                    let rows = state
                        .all_rows
                        .iter()
                        .filter(|r| ids_to_modify.contains(&r.id_reporte_liq))
                        .map(|r| (r.id_reporte_liq, r.dias_cedula, r.dias_obra, r.id_registro_obra))
                        .collect();

                    apply_reporte_filtering(&mut state);
                    render_reporte_ui(&ui, &state);

                    rows
                };

                if count > 0 {
                    if let Some(ref pool) = pool_clone {
                        persistir_filas_en_segundo_plano(&ui, pool.clone(), rows_for_db, "No se guardó la desvinculación masiva en la base de datos");
                    }

                    crate::show_toast_message(
                        &ui,
                        &format!("Se desvincularon {} registros de obra exitosamente.", count),
                    );
                }
            }
        });
    }

    // 29. Abrir modal Exportar SUA
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_abrir_modal_exportar_sua(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let app_data = ui.global::<AppData>();
                let mut state = session_clone.lock().unwrap();

                if state.all_rows.is_empty() {
                    crate::show_toast_message(&ui, "No hay liquidaciones cargadas para exportar.");
                    return;
                }

                // Selección por defecto: los registros de obra que el usuario creó para esa revisión
                state.sua_selected_obra_ids.clear();
                let user_created_ids: Vec<Uuid> = state.all_obras_options
                    .iter()
                    .filter(|o| o.creado_usuario)
                    .map(|o| o.id)
                    .collect();

                if !user_created_ids.is_empty() {
                    for id in user_created_ids {
                        state.sua_selected_obra_ids.insert(id);
                    }
                } else {
                    // Si ninguna fue creada por el usuario, seleccionar todas por defecto
                    let all_ids: Vec<Uuid> = state.all_obras_options.iter().map(|o| o.id).collect();
                    for id in all_ids {
                        state.sua_selected_obra_ids.insert(id);
                    }
                }

                refresh_sua_modal_ui(&app_data, &state);
                app_data.set_show_reporte_export_sua_modal(true);
            }
        });
    }

    // 30. Cerrar modal Exportar SUA
    {
        let ui_weak = main_window.as_weak();
        app_logic.on_reporte_cerrar_modal_exportar_sua(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.global::<AppData>().set_show_reporte_export_sua_modal(false);
            }
        });
    }

    // 31. Toggle selección de obra para SUA
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_toggle_sua_obra(move |obra_id_str| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut state = session_clone.lock().unwrap();
                if obra_id_str == "__SIN_OBRA__" {
                    state.sua_include_unassigned = !state.sua_include_unassigned;
                } else if let Ok(oid) = Uuid::parse_str(obra_id_str.as_str()) {
                    if state.sua_selected_obra_ids.contains(&oid) {
                        state.sua_selected_obra_ids.remove(&oid);
                    } else {
                        state.sua_selected_obra_ids.insert(oid);
                    }
                }
                let app_data = ui.global::<AppData>();
                refresh_sua_modal_ui(&app_data, &state);
            }
        });
    }


    // 32.1. Seleccionar preset para SUA: "all", "obras", "sin_obra", "none"
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        app_logic.on_reporte_sua_select_preset(move |preset| {
            if let Some(ui) = ui_weak.upgrade() {
                let mut state = session_clone.lock().unwrap();
                state.sua_selected_obra_ids.clear();
                match preset.as_str() {
                    "all" => {
                        let all_ids: Vec<Uuid> = state.all_obras_options.iter().map(|o| o.id).collect();
                        for id in all_ids {
                            state.sua_selected_obra_ids.insert(id);
                        }
                        state.sua_include_unassigned = true;
                    }
                    "obras" => {
                        let all_ids: Vec<Uuid> = state.all_obras_options.iter().map(|o| o.id).collect();
                        for id in all_ids {
                            state.sua_selected_obra_ids.insert(id);
                        }
                        state.sua_include_unassigned = false;
                    }
                    "sin_obra" => {
                        state.sua_include_unassigned = true;
                    }
                    _ => {
                        // "none" u otros
                        state.sua_include_unassigned = false;
                    }
                }
                let app_data = ui.global::<AppData>();
                refresh_sua_modal_ui(&app_data, &state);
            }
        });
    }

    // 33. Generar paquete de archivos SUA
    {
        let ui_weak = main_window.as_weak();
        let session_clone = reporte_session.clone();
        let pool_sua = db_pool.clone();
        app_logic.on_reporte_generar_sua(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let (selected_obra_ids, include_unassigned, all_rows, folio_rev, all_obras) = {
                    let state = session_clone.lock().unwrap();
                    (
                        state.sua_selected_obra_ids.clone(),
                        state.sua_include_unassigned,
                        state.all_rows.clone(),
                        state.revision_folio.clone(),
                        state.all_obras_options.clone(),
                    )
                };

                if selected_obra_ids.is_empty() && !include_unassigned {
                    crate::form_errors::mostrar_error_general(&ui, "Falta elegir qué exportar", "Selecciona al menos una obra o la opción «Sin asignar» para exportar.");
                    return;
                }

                // Filtrar los empleados en base a los registros de obra y/o sin asignar seleccionados
                let filtered_rows: Vec<ReporteLiquidacionRowDb> = all_rows
                    .into_iter()
                    .filter(|r| {
                        if let Some(oid) = r.id_registro_obra {
                            selected_obra_ids.contains(&oid)
                        } else {
                            include_unassigned
                        }
                    })
                    .collect();

                if filtered_rows.is_empty() {
                    crate::form_errors::mostrar_error_general(&ui, "No hay datos para exportar", "No se encontraron empleados para las obras u opciones seleccionadas. Elige otras obras.");
                    return;
                }

                // Selección de carpeta de destino con el explorador propio
                let pool_sua_cb = pool_sua.clone();
                crate::explorador_carpeta::abrir_explorador_carpeta(
                    &ui,
                    "Seleccionar Carpeta para Guardar Archivos SUA",
                    crate::file_dialog::TipoCarpeta::Destino,
                    move |ui, folder, _escaneo| {
                        // CP del registro patronal de la revisión para 2_AFIL (vacío si no está capturado)
                        let cp_patronal: String = {
                            let rev_id = ui.global::<AppData>().get_selected_revision_id().to_string();
                            match (Uuid::parse_str(&rev_id), pool_sua_cb.as_ref().and_then(|p| p.get().ok())) {
                                (Ok(rev_uuid), Some(mut client)) => client
                                    .query_opt(
                                        "SELECT COALESCE(BTRIM(rp.codigo_postal), '') FROM revisiones r \
                                         JOIN registros_patronales rp ON rp.id = r.id_registro_patronal WHERE r.id = $1",
                                        &[&rev_uuid],
                                    )
                                    .ok()
                                    .flatten()
                                    .map(|r| r.get::<_, String>(0))
                                    .unwrap_or_default(),
                                _ => String::new(),
                            }
                        };

                        match sua_export::export_sua_files(&folder, &folio_rev, &filtered_rows, &all_obras, &cp_patronal) {
                            Ok(res) => {
                                let msg = format!(
                                    "Archivos SUA exportados exitosamente en:\n{}\n• 1. ASEG: {} trabajadores\n• 2. AFIL: {} afiliados\n• 3. MovObra: {} vinculaciones a obra\n• 4. MOVT: {} movimientos\n• 5. CRED: {}\n• 6. INCAP: {} incapacidades",
                                    res.folder.display(),
                                    res.aseg_count,
                                    res.afil_count,
                                    res.mov_obra_count,
                                    res.movt_count,
                                    res.cred_filename,
                                    res.incap_count
                                );
                                let msg = if res.advertencias.is_empty() {
                                    msg
                                } else {
                                    for advertencia in &res.advertencias {
                                        log::warn!("Advertencia SUA: {}", advertencia);
                                    }
                                    format!("{msg} · {} advertencia(s) (ver log)", res.advertencias.len())
                                };
                                crate::show_toast_message(ui, &msg);
                                crate::open_folder_in_os(&folder);
                                ui.global::<AppData>().set_show_reporte_export_sua_modal(false);
                            }
                            Err(e) => {
                                log::error!("Error exportando archivos SUA: {}", e);
                                crate::form_errors::mostrar_error_general(ui, "No se pudo exportar al SUA", &e.to_string());
                            }
                        }
                    },
                    |_ui, _ruta| {},
                );
            }
        });
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_curr_acarrea_los_centavos_al_peso() {
        assert_eq!(format_curr(94_511.999), "$94,512.00");
        assert_eq!(format_curr(999.996), "$1,000.00");
        assert_eq!(format_curr(5_829.27), "$5,829.27");
        assert_eq!(format_curr(-1_234.5), "-$1,234.50");
        assert_eq!(format_curr(-0.001), "$0.00");
    }
    use super::build_rfc_curp_label;

    #[test]
    fn rfc_vacio_no_deja_linea_en_blanco_antes_de_curp() {
        // Caso NAVARRO DE LA ROSA MARIA ALEJANDRA: solo CURP
        assert_eq!(
            build_rfc_curp_label("", "nara961020mclvrr01"),
            "nara961020mclvrr01"
        );
    }

    #[test]
    fn rfc_nulo_tratado_como_vacio() {
        assert_eq!(
            build_rfc_curp_label("   ", "nara961020mclvrr01"),
            "nara961020mclvrr01"
        );
    }

    #[test]
    fn rfc_y_curp_se_unen_en_dos_lineas() {
        assert_eq!(
            build_rfc_curp_label("NARA961020A12", "NARA961020MCLVRR01"),
            "NARA961020A12\nNARA961020MCLVRR01"
        );
    }

    #[test]
    fn rfc_igual_a_curp_no_se_duplica() {
        assert_eq!(
            build_rfc_curp_label("NARA961020MCLVRR01", "NARA961020MCLVRR01"),
            "NARA961020MCLVRR01"
        );
    }

    #[test]
    fn solo_rfc() {
        assert_eq!(build_rfc_curp_label("NARA961020A12", ""), "NARA961020A12");
    }

    #[test]
    fn test_dias_efectivos_formula_con_incidencias() {
        let dias_cedula = 30;
        let lic = 3.0;
        let inc = 2.0;
        let aus = 1.0;
        let dias_max = (dias_cedula as f64 - lic - inc - aus).round().max(0.0) as i16;
        assert_eq!(dias_max, 24);

        // Sin incidencias
        let dias_max_cero = (31 as f64 - 0.0 - 0.0 - 0.0).round().max(0.0) as i16;
        assert_eq!(dias_max_cero, 31);

        // Incidencias mayores que días cédula nunca es menor a 0
        let dias_neg = (10 as f64 - 8.0 - 5.0 - 0.0).round().max(0.0) as i16;
        assert_eq!(dias_neg, 0);
    }

    #[test]
    fn test_guarderias_18_porciento_calculo() {
        // Obra de 1,000,000. Límite 18% = 180,000
        let monto_obra = 1_000_000.0;
        let limite_18 = monto_obra * 0.18;
        assert_eq!(limite_18, 180_000.0);

        // Total GPS de empleados = 1,500.00
        // Valor Guarderías = 1,500.00 / 1% = 150,000.00
        let total_gps = 1_500.00;
        let valor_guarderias = total_gps / 0.01;
        assert_eq!(valor_guarderias, 150_000.00);
        // Sin monto (0.0) nunca supera el 18%: no hay base para el cálculo
        let sin_monto = matches!(monto_obra.partial_cmp(&0.0), None | Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal));
        let supera_18 = !sin_monto && valor_guarderias > limite_18;
        assert!(!supera_18);

        // Total GPS de empleados = 2,000.00 -> 200,000.00 > 180,000.00
        let total_gps_alto = 2_000.00;
        let valor_guarderias_alto = total_gps_alto / 0.01;
        assert_eq!(valor_guarderias_alto, 200_000.00);
        let supera_18_alto = !sin_monto && valor_guarderias_alto > limite_18;
        assert!(supera_18_alto);
    }

    #[test]
    fn test_calculo_dias_obra_septiembre_ejemplo_usuario() {
        use chrono::NaiveDate;
        use crate::db::reporte_liquidaciones::calculate_max_dias_obra_for_employee;

        // Obra: C0000111
        // Fecha Inicio: 02/09/2024
        // Fecha Fin: 30/09/2024
        // Dias Cedula: 30
        let f_ini = NaiveDate::from_ymd_opt(2024, 9, 2);
        let f_fin = NaiveDate::from_ymd_opt(2024, 9, 30);
        let (max_dias, dias_obra_mes) = calculate_max_dias_obra_for_employee(
            30,
            0.0,
            0.0,
            0.0,
            "SEPTIEMBRE",
            2024,
            "09/2024",
            f_ini,
            f_fin,
            None,
            None,
        );
        // Debe ser 29 días por defecto y como máximo
        assert_eq!(dias_obra_mes, Some(29));
        assert_eq!(max_dias, 29);
    }

    #[test]
    fn test_calculo_dias_obra_fulanito1_y_fulanito2_marzo_ejemplo_usuario() {
        use chrono::NaiveDate;
        use crate::db::reporte_liquidaciones::calculate_max_dias_obra_for_employee;

        // Obra: C0000107
        // Fecha Inicio: 18/03/2024
        // Fecha Fin: 15/05/2024
        let f_ini = NaiveDate::from_ymd_opt(2024, 3, 18);
        let f_fin = NaiveDate::from_ymd_opt(2024, 5, 15);

        // Fulanito 1: Dias Cedula = 30
        let (max_f1, dias_obra_mes_f1) = calculate_max_dias_obra_for_employee(
            30,
            0.0,
            0.0,
            0.0,
            "MARZO",
            2024,
            "03/2024",
            f_ini,
            f_fin,
            None,
            None,
        );
        assert_eq!(dias_obra_mes_f1, Some(14));
        assert_eq!(max_f1, 14, "Fulanito 1 debe tener 14 días máximo en marzo");

        // Fulanito 2: Dias Cedula = 10
        let (max_f2, dias_obra_mes_f2) = calculate_max_dias_obra_for_employee(
            10,
            0.0,
            0.0,
            0.0,
            "MARZO",
            2024,
            "03/2024",
            f_ini,
            f_fin,
            None,
            None,
        );
        assert_eq!(dias_obra_mes_f2, Some(14));
        assert_eq!(max_f2, 10, "Fulanito 2 debe tener 10 días máximo en marzo");

        // Validación independiente: el máximo no aplica igual a ambos
        assert_ne!(max_f1, max_f2);
    }

    #[test]
    fn test_calculo_dias_obra_con_incidencias() {
        use chrono::NaiveDate;
        use crate::db::reporte_liquidaciones::calculate_max_dias_obra_for_employee;

        let f_ini = NaiveDate::from_ymd_opt(2024, 3, 18);
        let f_fin = NaiveDate::from_ymd_opt(2024, 5, 15);

        // Fulanito con 30 días cédula pero 5 días de incapacidad:
        // Días efectivos = 30 - 5 = 25.
        // Días obra en marzo = 14.
        // Max = min(25, 14) = 14.
        let (max_dias, _) = calculate_max_dias_obra_for_employee(
            30,
            0.0,
            5.0,
            0.0,
            "MARZO",
            2024,
            "03/2024",
            f_ini,
            f_fin,
            None,
            None,
        );
        assert_eq!(max_dias, 14);

        // Fulanito con 30 días cédula y 23 días de incidencias:
        // Días efectivos = 30 - 23 = 7.
        // Días obra en marzo = 14.
        // Max = min(7, 14) = 7.
        let (max_dias_bajo, _) = calculate_max_dias_obra_for_employee(
            30,
            10.0,
            10.0,
            3.0,
            "MARZO",
            2024,
            "03/2024",
            f_ini,
            f_fin,
            None,
            None,
        );
        assert_eq!(max_dias_bajo, 7);
    }

    #[test]
    fn test_calculo_dias_obra_con_clave_baja_ejemplo_usuario_view() {
        use chrono::NaiveDate;
        use crate::db::reporte_liquidaciones::{calculate_max_dias_obra_for_employee, validate_obra_assignment_for_employee};

        // Obra C1234567: Inicio 18/03/2026, Fin 30/05/2026
        // Empleado con Baja 12/03/2026, Dias Cedula 12
        let f_ini = NaiveDate::from_ymd_opt(2026, 3, 18);
        let f_fin = NaiveDate::from_ymd_opt(2026, 5, 30);
        let f_baja = NaiveDate::from_ymd_opt(2026, 3, 12);

        let (max_dias, _) = calculate_max_dias_obra_for_employee(
            12,
            0.0,
            0.0,
            0.0,
            "MARZO",
            2026,
            "03/2026",
            f_ini,
            f_fin,
            f_baja,
            None,
        );
        assert_eq!(max_dias, 0, "Obra iniciada después de baja debe dar tope 0");

        let val = validate_obra_assignment_for_employee(
            f_ini,
            f_fin,
            f_baja,
            None,
            "MARZO",
            2026,
            "03/2026",
        );
        assert!(val.is_err(), "No debe permitirse asignar una obra iniciada después de baja");
    }

    #[test]
    fn test_filtro_obras_solo_creadas_por_usuario_o_con_datos() {
        use uuid::Uuid;
        use crate::db::reporte_liquidaciones::{ObraOptionDb, ReporteLiquidacionRowDb};

        let id_c0000107 = Uuid::now_v7();
        let id_c0000108 = Uuid::now_v7();
        let id_c0000109 = Uuid::now_v7();
        let id_c0000110 = Uuid::now_v7();
        let id_c0000111 = Uuid::now_v7();

        let obras = vec![
            ObraOptionDb {
                id: id_c0000107,
                numero: "C0000107".into(),
                tipo_obra: "".into(),
                fecha_inicio: None,
                fecha_fin: None,
                label: "C0000107".into(),
                creado_usuario: true, // Creado por usuario, 0 filas -> debe conservarse
                monto: 0.0,
            },
            ObraOptionDb {
                id: id_c0000108,
                numero: "C0000108".into(),
                tipo_obra: "".into(),
                fecha_inicio: None,
                fecha_fin: None,
                label: "C0000108".into(),
                creado_usuario: false, // Creado por cédula, tiene filas -> debe conservarse
                monto: 0.0,
            },
            ObraOptionDb {
                id: id_c0000109,
                numero: "C0000109".into(),
                tipo_obra: "".into(),
                fecha_inicio: None,
                fecha_fin: None,
                label: "C0000109".into(),
                creado_usuario: false, // Creado por cédula, 0 filas -> DEBE ELIMINARSE DE FILTROS
                monto: 0.0,
            },
            ObraOptionDb {
                id: id_c0000110,
                numero: "C0000110".into(),
                tipo_obra: "".into(),
                fecha_inicio: None,
                fecha_fin: None,
                label: "C0000110".into(),
                creado_usuario: false, // Creado por cédula, tiene filas -> debe conservarse
                monto: 0.0,
            },
            ObraOptionDb {
                id: id_c0000111,
                numero: "C0000111".into(),
                tipo_obra: "".into(),
                fecha_inicio: None,
                fecha_fin: None,
                label: "C0000111".into(),
                creado_usuario: true, // Creado por usuario, 0 filas -> debe conservarse
                monto: 0.0,
            },
        ];

        let make_dummy_row = |oid: Uuid, num: &str| -> ReporteLiquidacionRowDb {
            ReporteLiquidacionRowDb {
                id_reporte_liq: Uuid::now_v7(),
                id_parent_reporte_liq: Uuid::now_v7(),
                id_liquidacion: Uuid::now_v7(),
                id_revision: Uuid::now_v7(),
                id_empleado: Uuid::now_v7(),
                nombre_trabajador: "TRABAJADOR".into(),
                rfc: "XAXX010101000".into(),
                curp: "XAXX010101HDF00".into(),
                nss: "12345678901".into(),
                pensionado: String::new(),
                registro_patronal: "Y5410204108".into(),
                mes_periodo: "ENERO".into(),
                mes_periodo_int: 1,
                anio_periodo: 2024,
                periodo_str: "01/2024".into(),
                dias_cedula: 30,
                id_registro_obra: Some(oid),
                obra_numero: num.into(),
                obra_label: num.into(),
                dias_obra: 30,
                obra_creado_usuario: false,
                clave: "".into(),
                fecha: None,
                fecha_str: "-".into(),
                sdi: 350.0,
                lic: 0.0,
                inc: 0.0,
                aus: 0.0,
                cf: 100.0,
                exc_pat: 0.0,
                exc_obr: 0.0,
                pd_pat: 0.0,
                pd_obr: 0.0,
                gmp_pat: 0.0,
                gmp_obr: 0.0,
                rt: 0.0,
                iv_pat: 0.0,
                iv_obr: 0.0,
                gps: 10.0,
                patronal: 80.0,
                obrera: 20.0,
                subtotal: 100.0,
                cf_orig: 100.0,
                exc_pat_orig: 0.0,
                exc_obr_orig: 0.0,
                pd_pat_orig: 0.0,
                pd_obr_orig: 0.0,
                gmp_pat_orig: 0.0,
                gmp_obr_orig: 0.0,
                rt_orig: 0.0,
                iv_pat_orig: 0.0,
                iv_obr_orig: 0.0,
                gps_orig: 10.0,
                patronal_orig: 80.0,
                obrera_orig: 20.0,
                subtotal_orig: 100.0,
                tiene_inconsistencia: false,
                observacion_validacion: String::new(),
                estado: "ACTIVO".to_string(),
                cedula_actualizada: false,
                editado_usuario: false,
            }
        };

        // Filas asociadas solo a C0000108 y C0000110
        let rows = vec![
            make_dummy_row(id_c0000108, "C0000108"),
            make_dummy_row(id_c0000110, "C0000110"),
        ];

        let mut state = ReporteSessionState {
            all_rows: rows,
            obras_options: obras,
            ..Default::default()
        };

        apply_reporte_filtering(&mut state);

        // Se deben conservar 4 obras: C0000107 (user), C0000108 (en tabla), C0000110 (en tabla), C0000111 (user)
        assert_eq!(state.obras_options.len(), 4);
        assert!(state.obras_options.iter().any(|o| o.numero == "C0000107"));
        assert!(state.obras_options.iter().any(|o| o.numero == "C0000108"));
        assert!(state.obras_options.iter().any(|o| o.numero == "C0000110"));
        assert!(state.obras_options.iter().any(|o| o.numero == "C0000111"));

        // C0000109 no fue creada por usuario y no tiene filas, debe haber sido eliminada
        assert!(!state.obras_options.iter().any(|o| o.numero == "C0000109"));
    }

    #[test]
    fn test_modificacion_masiva_asignacion_obra_y_dias() {
        let obra_id_nueva = Uuid::now_v7();
        let obra_nueva = ObraOptionDb {
            id: obra_id_nueva,
            numero: "OBRA-MASIVA-01".to_string(),
            label: "OBRA-MASIVA-01 - PROYECTO ALPHA".to_string(),
            tipo_obra: "Construcción".to_string(),
            fecha_inicio: Some(NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()),
            fecha_fin: Some(NaiveDate::from_ymd_opt(2026, 1, 31).unwrap()),
            creado_usuario: true,
            monto: 0.0,
        };

        let row1_id = Uuid::now_v7();
        let row2_id = Uuid::now_v7();
        let row3_id = Uuid::now_v7();

        // 3 empleados:
        // Emp 1: Sin incidencias, mes 31 días (enero 2026)
        // Emp 2: Con 5 días de incapacidad (inc: 5.0), tope 26 días
        // Emp 3: Clave "baja", no debe modificarse
        let make_row = |id: Uuid, nombre: &str, clave: &str, inc: f64| -> ReporteLiquidacionRowDb {
            ReporteLiquidacionRowDb {
                id_reporte_liq: id,
                id_parent_reporte_liq: Uuid::now_v7(),
                id_liquidacion: Uuid::now_v7(),
                id_revision: Uuid::now_v7(),
                id_empleado: Uuid::now_v7(),
                periodo_str: "01/2026".to_string(),
                mes_periodo: "Enero".to_string(),
                mes_periodo_int: 1,
                anio_periodo: 2026,
                nss: "12345678901".to_string(),
                rfc: "TEST010101XX1".to_string(),
                curp: "TEST010101HDF00".to_string(),
                nombre_trabajador: nombre.to_string(),
                pensionado: String::new(),
                registro_patronal: "Y123456710".to_string(),
                id_registro_obra: None,
                obra_numero: String::new(),
                obra_label: "⚠️ Sin Asignar (Pendiente)".to_string(),
                obra_creado_usuario: false,
                dias_cedula: 31,
                dias_obra: 0,
                clave: clave.to_string(),
                fecha: None,
                fecha_str: "-".to_string(),
                sdi: 500.0,
                lic: 0.0,
                inc,
                aus: 0.0,
                cf: 0.0,
                exc_pat: 0.0,
                exc_obr: 0.0,
                pd_pat: 0.0,
                pd_obr: 0.0,
                gmp_pat: 0.0,
                gmp_obr: 0.0,
                rt: 0.0,
                iv_pat: 0.0,
                iv_obr: 0.0,
                gps: 0.0,
                patronal: 0.0,
                obrera: 0.0,
                subtotal: 0.0,
                cf_orig: 100.0,
                exc_pat_orig: 0.0,
                exc_obr_orig: 0.0,
                pd_pat_orig: 0.0,
                pd_obr_orig: 0.0,
                gmp_pat_orig: 0.0,
                gmp_obr_orig: 0.0,
                rt_orig: 0.0,
                iv_pat_orig: 0.0,
                iv_obr_orig: 0.0,
                gps_orig: 10.0,
                patronal_orig: 80.0,
                obrera_orig: 20.0,
                subtotal_orig: 100.0,
                tiene_inconsistencia: false,
                observacion_validacion: String::new(),
                estado: "ACTIVO".to_string(),
                cedula_actualizada: false,
                editado_usuario: false,
            }
        };

        let mut rows = vec![
            make_row(row1_id, "TRABAJADOR UNO", "01", 0.0),
            make_row(row2_id, "TRABAJADOR DOS", "01", 5.0),
            make_row(row3_id, "TRABAJADOR BAJA", "BAJA", 0.0),
        ];

        let selected: HashSet<Uuid> = [row1_id, row2_id, row3_id].into_iter().collect();

        // Simular aplicación masiva:
        // Obra: obra_nueva
        // Días Cédula: 30
        // Días Obra: 30 (Emp 1 aceptará 30, Emp 2 se topará a 25 porque 30 - 5 inc = 25)
        let obras_map: HashMap<Uuid, (Option<NaiveDate>, Option<NaiveDate>)> = [(
            obra_id_nueva,
            (obra_nueva.fecha_inicio, obra_nueva.fecha_fin),
        )]
        .into_iter()
        .collect();

        let movs_map = build_all_employee_movements_map(&rows);

        for row in rows.iter_mut() {
            if selected.contains(&row.id_reporte_liq) {
                if row.clave.trim().eq_ignore_ascii_case("baja") {
                    continue;
                }

                // Asignar obra
                row.id_registro_obra = Some(obra_nueva.id);
                row.obra_numero = obra_nueva.numero.clone();
                row.obra_label = obra_nueva.label.clone();
                row.obra_creado_usuario = obra_nueva.creado_usuario;

                // Asignar días cédula
                row.dias_cedula = 30;

                // Calcular max permitido
                let (obra_ini, obra_fin) = row
                    .id_registro_obra
                    .and_then(|oid| obras_map.get(&oid).copied())
                    .unwrap_or((None, None));

                let movs = movs_map
                    .get(&(row.id_empleado, row.mes_periodo.trim().to_uppercase(), row.anio_periodo))
                    .cloned()
                    .unwrap_or_default();

                let (max_permitido, _) = calculate_max_dias_obra_for_employee_movements(
                    row.dias_cedula,
                    row.lic,
                    row.inc,
                    row.aus,
                    &row.mes_periodo,
                    row.anio_periodo,
                    &row.periodo_str,
                    obra_ini,
                    obra_fin,
                    &movs,
                );

                // Asignar 30 días obra con tope
                row.dias_obra = 30.min(max_permitido);
                recalculate_row_in_memory(row);
            }
        }

        // Validaciones:
        let r1 = rows.iter().find(|r| r.id_reporte_liq == row1_id).unwrap();
        assert_eq!(r1.id_registro_obra, Some(obra_id_nueva));
        assert_eq!(r1.obra_numero, "OBRA-MASIVA-01");
        assert_eq!(r1.dias_cedula, 30);
        assert_eq!(r1.dias_obra, 30);
        assert!(r1.subtotal > 0.0);

        let r2 = rows.iter().find(|r| r.id_reporte_liq == row2_id).unwrap();
        assert_eq!(r2.id_registro_obra, Some(obra_id_nueva));
        assert_eq!(r2.dias_cedula, 30);
        // Emp 2 tenía 5 de incapacidad: 30 - 5 = 25 máx
        assert_eq!(r2.dias_obra, 25);
        assert!(r2.subtotal > 0.0);

        // Emp 3 tenía clave baja: no fue modificado
        let r3 = rows.iter().find(|r| r.id_reporte_liq == row3_id).unwrap();
        assert_eq!(r3.id_registro_obra, None);
        assert_eq!(r3.dias_obra, 0);
    }

    #[test]
    fn test_batch_desvincular_obra_en_lote() {
        let obra_id = Uuid::now_v7();
        let row1_id = Uuid::now_v7();
        let row2_id = Uuid::now_v7();

        let row1 = ReporteLiquidacionRowDb {
            id_reporte_liq: row1_id,
            id_parent_reporte_liq: Uuid::now_v7(),
            id_liquidacion: Uuid::now_v7(),
            id_revision: Uuid::now_v7(),
            id_empleado: Uuid::now_v7(),
            periodo_str: "01/2026".to_string(),
            mes_periodo: "Enero".to_string(),
            mes_periodo_int: 1,
            anio_periodo: 2026,
            nss: "11111111111".to_string(),
            rfc: "TEST111111XX1".to_string(),
            curp: "TEST111111HDF00".to_string(),
            nombre_trabajador: "TRABAJADOR ASIGNADO".to_string(),
            pensionado: String::new(),
            registro_patronal: "Y123456710".to_string(),
            id_registro_obra: Some(obra_id),
            obra_numero: "OBRA-01".to_string(),
            obra_label: "OBRA-01 - PROYECTO 1".to_string(),
            obra_creado_usuario: true,
            dias_cedula: 30,
            dias_obra: 30,
            clave: "01".to_string(),
            fecha: None,
            fecha_str: "-".to_string(),
            sdi: 500.0,
            lic: 0.0,
            inc: 0.0,
            aus: 0.0,
            cf: 50.0,
            exc_pat: 0.0,
            exc_obr: 0.0,
            pd_pat: 0.0,
            pd_obr: 0.0,
            gmp_pat: 0.0,
            gmp_obr: 0.0,
            rt: 0.0,
            iv_pat: 0.0,
            iv_obr: 0.0,
            gps: 5.0,
            patronal: 40.0,
            obrera: 10.0,
            subtotal: 50.0,
            cf_orig: 50.0,
            exc_pat_orig: 0.0,
            exc_obr_orig: 0.0,
            pd_pat_orig: 0.0,
            pd_obr_orig: 0.0,
            gmp_pat_orig: 0.0,
            gmp_obr_orig: 0.0,
            rt_orig: 0.0,
            iv_pat_orig: 0.0,
            iv_obr_orig: 0.0,
            gps_orig: 5.0,
            patronal_orig: 40.0,
            obrera_orig: 10.0,
            subtotal_orig: 50.0,
            tiene_inconsistencia: false,
            observacion_validacion: String::new(),
            estado: "ACTIVO".to_string(),
            cedula_actualizada: false,
            editado_usuario: false,
        };

        let mut row_baja = row1.clone();
        row_baja.id_reporte_liq = row2_id;
        row_baja.clave = "BAJA".to_string();
        row_baja.dias_obra = 0;

        let mut rows = [row1, row_baja];
        let ids_to_modify: HashSet<Uuid> = [row1_id, row2_id].into_iter().collect();

        // Ejecutar desvinculación masiva idéntica a reporte_batch_desvincular_obra
        for row in rows.iter_mut() {
            if ids_to_modify.contains(&row.id_reporte_liq) {
                if row.clave.trim().eq_ignore_ascii_case("baja") {
                    continue;
                }
                row.id_registro_obra = None;
                row.obra_numero.clear();
                row.obra_label = "⚠️ Sin Asignar (Pendiente)".to_string();
                row.dias_obra = 0;
                row.obra_creado_usuario = false;
                recalculate_row_in_memory(row);
            }
        }

        let r1 = rows.iter().find(|r| r.id_reporte_liq == row1_id).unwrap();
        assert_eq!(r1.id_registro_obra, None);
        assert_eq!(r1.dias_obra, 0);
        assert_eq!(r1.obra_numero, "");
        assert_eq!(r1.obra_label, "⚠️ Sin Asignar (Pendiente)");
        // Regla canónica (decidida por el usuario, Fase 3): sin obra asignada el tramo conserva
        // el importe completo de la cédula (factor 1), visible como "Sin asignar".
        assert_eq!(r1.subtotal, 50.0);

        let r2 = rows.iter().find(|r| r.id_reporte_liq == row2_id).unwrap();
        assert_eq!(r2.clave, "BAJA");
        // No se tocó porque era BAJA
        assert_eq!(r2.id_registro_obra, Some(obra_id));
    }

    #[test]
    fn test_baja_y_periodo_activo_coexisten_y_modal_ignora_baja() {
        let parent_id = Uuid::now_v7();
        let active_id = Uuid::now_v7();
        let baja_id = Uuid::now_v7();

        let row_activa = ReporteLiquidacionRowDb {
            id_reporte_liq: active_id,
            id_parent_reporte_liq: parent_id,
            id_liquidacion: Uuid::now_v7(),
            id_revision: Uuid::now_v7(),
            id_empleado: Uuid::now_v7(),
            nombre_trabajador: "PEÑA RANGEL JORGE DANIEL".to_string(),
            rfc: "PERJ920618HH2".to_string(),
            curp: "PERJ920618HNLXNR03".to_string(),
            nss: "00109200170".to_string(),
            pensionado: String::new(),
            registro_patronal: "A0000105105".to_string(),
            mes_periodo: "OCTUBRE".to_string(),
            mes_periodo_int: 10,
            anio_periodo: 2024,
            periodo_str: "OCTUBRE / 2024".to_string(),
            dias_cedula: 17,
            id_registro_obra: None,
            obra_numero: String::new(),
            obra_label: "⚠️ Sin Asignar (Pendiente)".to_string(),
            dias_obra: 0,
            obra_creado_usuario: false,
            clave: String::new(),
            fecha: None,
            fecha_str: String::new(),
            sdi: 270.0,
            lic: 0.0,
            inc: 0.0,
            aus: 0.0,
            cf: 376.52,
            exc_pat: 0.0,
            exc_obr: 0.0,
            pd_pat: 0.0,
            pd_obr: 0.0,
            gmp_pat: 0.0,
            gmp_obr: 0.0,
            rt: 0.0,
            iv_pat: 0.0,
            iv_obr: 0.0,
            gps: 0.0,
            patronal: 0.0,
            obrera: 0.0,
            subtotal: 896.98,
            cf_orig: 376.52,
            exc_pat_orig: 0.0,
            exc_obr_orig: 0.0,
            pd_pat_orig: 0.0,
            pd_obr_orig: 0.0,
            gmp_pat_orig: 0.0,
            gmp_obr_orig: 0.0,
            rt_orig: 0.0,
            iv_pat_orig: 0.0,
            iv_obr_orig: 0.0,
            gps_orig: 0.0,
            patronal_orig: 0.0,
            obrera_orig: 0.0,
            subtotal_orig: 896.98,
            tiene_inconsistencia: false,
            observacion_validacion: String::new(),
            estado: "ACTIVO".to_string(),
            cedula_actualizada: false,
            editado_usuario: false,
        };

        let mut row_baja = row_activa.clone();
        row_baja.id_reporte_liq = baja_id;
        row_baja.dias_cedula = 0;
        row_baja.clave = "baja".to_string();
        row_baja.fecha = chrono::NaiveDate::from_ymd_opt(2024, 10, 17);
        row_baja.fecha_str = "17/10/2024".to_string();
        row_baja.sdi = 0.0;
        row_baja.subtotal = 0.0;

        let all_rows = [row_activa, row_baja];
        assert_eq!(all_rows.len(), 2, "Debe haber 2 filas para el empleado con baja a mitad de mes");

        // Al seleccionar ambas filas y abrir el modal masivo, la fila de baja debe filtrarse
        let selected_ids: HashSet<Uuid> = [active_id, baja_id].into_iter().collect();
        let workers_in_modal: Vec<_> = all_rows.iter().filter(|r| {
            selected_ids.contains(&r.id_reporte_liq) && !r.clave.trim().to_lowercase().contains("baja")
        }).collect();

        assert_eq!(workers_in_modal.len(), 1, "Solo la fila activa debe ser modificable en el modal masivo");
        assert_eq!(workers_in_modal[0].id_reporte_liq, active_id);
        assert_eq!(workers_in_modal[0].dias_cedula, 17);
    }

    #[test]
    fn test_batch_modal_preselects_assigned_obras() {
        let parent_id = Uuid::now_v7();
        let row1_id = Uuid::now_v7();
        let row2_id = Uuid::now_v7();
        let obra1_id = Uuid::now_v7();
        let obra2_id = Uuid::now_v7();
        let obra3_id = Uuid::now_v7();

        let obra1 = crate::db::reporte_liquidaciones::ObraOptionDb {
            id: obra1_id,
            numero: "C0000112".to_string(),
            tipo_obra: "CONSTRUCCION".to_string(),
            fecha_inicio: chrono::NaiveDate::from_ymd_opt(2024, 10, 14),
            fecha_fin: chrono::NaiveDate::from_ymd_opt(2024, 11, 15),
            label: "C0000112 - CONSTRUCCION".to_string(),
            creado_usuario: true,
            monto: 350114.0,
        };
        let obra2 = crate::db::reporte_liquidaciones::ObraOptionDb {
            id: obra2_id,
            numero: "C0000113".to_string(),
            tipo_obra: "REGISTRO DE OBRA CÉDULA".to_string(),
            fecha_inicio: chrono::NaiveDate::from_ymd_opt(2024, 10, 1),
            fecha_fin: chrono::NaiveDate::from_ymd_opt(2024, 11, 30),
            label: "C0000113 - REGISTRO DE OBRA CÉDULA".to_string(),
            creado_usuario: false,
            monto: 0.0,
        };
        let obra3 = crate::db::reporte_liquidaciones::ObraOptionDb {
            id: obra3_id,
            numero: "C0000114".to_string(),
            tipo_obra: "REGISTRO DE OBRA CÉDULA".to_string(),
            fecha_inicio: chrono::NaiveDate::from_ymd_opt(2024, 10, 1),
            fecha_fin: chrono::NaiveDate::from_ymd_opt(2024, 12, 31),
            label: "C0000114 - REGISTRO DE OBRA CÉDULA".to_string(),
            creado_usuario: false,
            monto: 0.0,
        };

        let obras_options = vec![obra1.clone(), obra2.clone(), obra3.clone()];

        // Empleado con 2 registros desdoblados vinculados a obra1 y obra2
        let row1 = ReporteLiquidacionRowDb {
            id_reporte_liq: row1_id,
            id_parent_reporte_liq: parent_id,
            id_liquidacion: Uuid::now_v7(),
            id_revision: Uuid::now_v7(),
            id_empleado: Uuid::now_v7(),
            nombre_trabajador: "SANTOS CARDENAS MIGUEL ANGEL".to_string(),
            rfc: "SACM810409CH1".to_string(),
            curp: "SACM810409HNLNRG08".to_string(),
            nss: "00018100123".to_string(),
            pensionado: String::new(),
            registro_patronal: "A0000105105".to_string(),
            mes_periodo: "OCTUBRE".to_string(),
            mes_periodo_int: 10,
            anio_periodo: 2024,
            periodo_str: "OCTUBRE / 2024".to_string(),
            dias_cedula: 31,
            id_registro_obra: Some(obra1_id),
            obra_numero: "C0000112".to_string(),
            obra_label: "C0000112 - CONSTRUCCION".to_string(),
            dias_obra: 18,
            obra_creado_usuario: true,
            clave: String::new(),
            fecha: None,
            fecha_str: String::new(),
            sdi: 261.20,
            lic: 0.0,
            inc: 0.0,
            aus: 0.0,
            cf: 350.0,
            exc_pat: 0.0,
            exc_obr: 0.0,
            pd_pat: 0.0,
            pd_obr: 0.0,
            gmp_pat: 0.0,
            gmp_obr: 0.0,
            rt: 0.0,
            iv_pat: 0.0,
            iv_obr: 0.0,
            gps: 0.0,
            patronal: 0.0,
            obrera: 0.0,
            subtotal: 931.77,
            cf_orig: 350.0,
            exc_pat_orig: 0.0,
            exc_obr_orig: 0.0,
            pd_pat_orig: 0.0,
            pd_obr_orig: 0.0,
            gmp_pat_orig: 0.0,
            gmp_obr_orig: 0.0,
            rt_orig: 0.0,
            iv_pat_orig: 0.0,
            iv_obr_orig: 0.0,
            gps_orig: 0.0,
            patronal_orig: 0.0,
            obrera_orig: 0.0,
            subtotal_orig: 1604.71,
            tiene_inconsistencia: false,
            observacion_validacion: String::new(),
            estado: "ACTIVO".to_string(),
            cedula_actualizada: false,
            editado_usuario: false,
        };

        let mut row2 = row1.clone();
        row2.id_reporte_liq = row2_id;
        row2.id_registro_obra = Some(obra2_id);
        row2.obra_numero = "C0000113".to_string();
        row2.obra_label = "C0000113 - REGISTRO DE OBRA CÉDULA".to_string();
        row2.dias_obra = 13;
        row2.obra_creado_usuario = false;
        row2.subtotal = 672.94;

        let all_rows = [row1, row2];
        let selected_ids: HashSet<Uuid> = [row1_id, row2_id].into_iter().collect();

        // Lógica de detección de obras asignadas
        let mut currently_assigned_obra_ids: HashSet<Uuid> = HashSet::new();
        let mut currently_assigned_obra_nums: HashSet<String> = HashSet::new();

        for sel_id in &selected_ids {
            if let Some(r) = all_rows.iter().find(|x| x.id_reporte_liq == *sel_id) {
                if let Some(oid) = r.id_registro_obra {
                    currently_assigned_obra_ids.insert(oid);
                }
                if !r.obra_numero.trim().is_empty() {
                    currently_assigned_obra_nums.insert(r.obra_numero.trim().to_uppercase());
                }
                for sib in all_rows.iter().filter(|x| x.id_parent_reporte_liq == r.id_parent_reporte_liq) {
                    if let Some(oid) = sib.id_registro_obra {
                        currently_assigned_obra_ids.insert(oid);
                    }
                    if !sib.obra_numero.trim().is_empty() {
                        currently_assigned_obra_nums.insert(sib.obra_numero.trim().to_uppercase());
                    }
                }
            }
        }

        let mut preselected_count = 0;
        let mut is_obra1_selected = false;
        let mut is_obra2_selected = false;
        let mut is_obra3_selected = false;

        for o in &obras_options {
            let is_assigned = currently_assigned_obra_ids.contains(&o.id)
                || currently_assigned_obra_nums.contains(&o.numero.trim().to_uppercase());
            if is_assigned {
                preselected_count += 1;
            }
            if o.id == obra1_id { is_obra1_selected = is_assigned; }
            if o.id == obra2_id { is_obra2_selected = is_assigned; }
            if o.id == obra3_id { is_obra3_selected = is_assigned; }
        }

        assert_eq!(preselected_count, 2, "Deben preseleccionarse exactamente las 2 obras vinculadas");
        assert!(is_obra1_selected, "C0000112 debe estar seleccionada");
        assert!(is_obra2_selected, "C0000113 debe estar seleccionada");
        assert!(!is_obra3_selected, "C0000114 NO debe estar seleccionada");
    }

    #[test]
    fn discrepancia_obra_abril_13_a_30_con_18_dias_y_30_cedula_no_es_discrepancia() {
        let obras = vec![(
            "C0100001".to_string(),
            NaiveDate::from_ymd_opt(2026, 4, 13),
            NaiveDate::from_ymd_opt(2026, 4, 30),
            18,
        )];
        assert!(
            evaluar_discrepancia_fechas_obras(2026, 4, &obras).is_none(),
            "18 días asignados en obra vigente 13–30 abril (18 días cubiertos) NO debe marcar discrepancia aunque cédula tenga 30 días"
        );
    }

    #[test]
    fn discrepancia_obra_abril_13_a_30_con_25_dias_si_es_discrepancia() {
        let obras = vec![(
            "C0100001".to_string(),
            NaiveDate::from_ymd_opt(2026, 4, 13),
            NaiveDate::from_ymd_opt(2026, 4, 30),
            25,
        )];
        let obs = evaluar_discrepancia_fechas_obras(2026, 4, &obras)
            .expect("25 días asignados excede los 18 días cubiertos por la obra");
        assert!(obs.contains("C0100001"));
        assert!(obs.contains("18"));
        assert!(obs.contains("25"));
    }

    #[test]
    fn discrepancia_dos_obras_union_intervalos() {
        // Obra A: 1–15 abril (15d), Obra B: 10–20 abril (11d), unión = 1–20 abril (20d).
        let ok = vec![
            (
                "OBRA-A".to_string(),
                NaiveDate::from_ymd_opt(2026, 4, 1),
                NaiveDate::from_ymd_opt(2026, 4, 15),
                10,
            ),
            (
                "OBRA-B".to_string(),
                NaiveDate::from_ymd_opt(2026, 4, 10),
                NaiveDate::from_ymd_opt(2026, 4, 20),
                10,
            ),
        ];
        assert!(
            evaluar_discrepancia_fechas_obras(2026, 4, &ok).is_none(),
            "10d + 10d = 20d <= 20d unión -> NO discrepancia"
        );

        let excede = vec![
            (
                "OBRA-A".to_string(),
                NaiveDate::from_ymd_opt(2026, 4, 1),
                NaiveDate::from_ymd_opt(2026, 4, 15),
                15,
            ),
            (
                "OBRA-B".to_string(),
                NaiveDate::from_ymd_opt(2026, 4, 10),
                NaiveDate::from_ymd_opt(2026, 4, 20),
                11,
            ),
        ];
        let obs = evaluar_discrepancia_fechas_obras(2026, 4, &excede)
            .expect("15d + 11d = 26d > 20d unión -> SÍ discrepancia");
        assert!(obs.contains("20"));
        assert!(obs.contains("26"));
    }

    #[test]
    fn discrepancia_sin_vigencia_y_movimientos_baja_alta_ignorados() {
        // Obra fuera del mes -> SÍ discrepancia
        let fuera = vec![(
            "OBRA-FUERA".to_string(),
            NaiveDate::from_ymd_opt(2026, 5, 1),
            NaiveDate::from_ymd_opt(2026, 5, 31),
            5,
        )];
        let obs = evaluar_discrepancia_fechas_obras(2026, 4, &fuera)
            .expect("Obra sin vigencia en abril con 5 días asignados -> SÍ discrepancia");
        assert!(obs.contains("0 días cubiertos"));

        // Grupo con movimientos ALTA/BAJA en abril pero obra vigente todo abril y 15 días asignados -> NO discrepancia
        let obra_id = Uuid::now_v7();
        let parent_id = Uuid::now_v7();
        let cat = vec![ObraOptionDb {
            id: obra_id,
            numero: "OBRA-MES".to_string(),
            tipo_obra: String::new(),
            fecha_inicio: NaiveDate::from_ymd_opt(2026, 4, 1),
            fecha_fin: NaiveDate::from_ymd_opt(2026, 4, 30),
            label: "OBRA-MES".to_string(),
            creado_usuario: true,
            monto: 0.0,
        }];
        let mut fila_alta = super::tests_filtro_avanzado::fila(2026, 4, Some(obra_id), "JUAN", "123", "RFC", "CURP");
        fila_alta.id_parent_reporte_liq = parent_id;
        fila_alta.obra_numero = "OBRA-MES".to_string();
        fila_alta.dias_cedula = 30;
        fila_alta.dias_obra = 15;
        fila_alta.clave = "ALTA".to_string();
        fila_alta.tiene_inconsistencia = true; // falso positivo previo que debe ignorarse
        let mut fila_baja = super::tests_filtro_avanzado::fila(2026, 4, None, "JUAN", "123", "RFC", "CURP");
        fila_baja.id_parent_reporte_liq = parent_id;
        fila_baja.clave = "BAJA".to_string();
        fila_baja.subtotal = 100.0;
        fila_baja.tiene_inconsistencia = true;

        assert!(
            evaluar_discrepancia_grupo_filas(2026, 4, &[&fila_alta, &fila_baja], &cat, &[]).is_none(),
            "Movimientos ALTA/BAJA y banderas previas NO deben causar discrepancia si la obra abarca los días"
        );
    }
}

#[cfg(test)]
mod tests_entregable_flujo {
    use super::*;

    #[test]
    fn nombre_archivo_excel_con_version_y_folio() {
        assert_eq!(
            nombre_archivo_excel("v3_", "R-001", "20260112_101010"),
            "v3_Reporte_Liquidaciones_R-001_20260112_101010.xlsx"
        );
    }

    #[test]
    fn nombre_archivo_excel_sanea_folio_y_usa_respaldo() {
        assert_eq!(
            nombre_archivo_excel("BORRADOR_", "R 001/A", "F"),
            "BORRADOR_Reporte_Liquidaciones_R_001_A_F.xlsx"
        );
        assert_eq!(
            nombre_archivo_excel("BORRADOR_", "", "F"),
            "BORRADOR_Reporte_Liquidaciones_REVISION_F.xlsx"
        );
    }

    #[test]
    fn formato_resumen_muestra_totales() {
        let r = ResumenEntregable {
            filas: 3,
            empleados: 2,
            empleado_mes: 2,
            total_subtotal: 1234.5,
            total_patronal: 0.0,
            total_obrera: 0.0,
            total_gps: 0.0,
        };
        assert_eq!(
            formato_resumen(&r),
            "3 filas activas · 2 empleados · 2 empleado-mes · Subtotal $1,234.50"
        );
    }

    #[test]
    fn resumen_historial_desde_json() {
        assert_eq!(resumen_historial(None), "");
        let completo = serde_json::json!({"filas": 3, "total_subtotal": 10.5});
        assert_eq!(resumen_historial(Some(&completo)), "3 filas · Subtotal $10.50");
        let vacio = serde_json::json!({});
        assert_eq!(resumen_historial(Some(&vacio)), "");
    }

    #[test]
    fn hash_corto_tiene_doce_caracteres() {
        assert_eq!(hash_corto(&"a".repeat(64)).len(), 12);
    }

    #[test]
    fn codigo_severidad_coincide_con_la_ui() {
        assert_eq!(codigo_severidad(&Severidad::Bloqueante), 0);
        assert_eq!(codigo_severidad(&Severidad::Advertencia), 1);
        assert_eq!(codigo_severidad(&Severidad::Info), 2);
    }

    #[test]
    fn guardado_cancelado_de_entregable_avisa_historial_y_borra_temporal() {
        let dir = tempfile::tempdir().unwrap();
        let temporal = dir.path().join("v3_reporte.xlsx");
        std::fs::write(&temporal, b"excel").unwrap();

        let (destino, msg) = aplicar_resultado_guardado(&temporal, Ok(None), Some(3));

        assert!(destino.is_none());
        assert!(!temporal.exists());
        assert!(msg.contains("v3"), "mensaje: {msg}");
        assert!(msg.contains("Entregables"), "mensaje: {msg}");
        assert!(msg.contains("historial"), "mensaje: {msg}");
    }

    #[test]
    fn guardado_fallido_conserva_temporal_y_avisa_historial() {
        let dir = tempfile::tempdir().unwrap();
        let temporal = dir.path().join("v4_reporte.xlsx");
        std::fs::write(&temporal, b"excel").unwrap();

        let (destino, msg) = aplicar_resultado_guardado(
            &temporal,
            Err("No se pudo guardar en el destino (/solo/lectura.xlsx): permiso denegado".into()),
            Some(4),
        );

        assert!(destino.is_none());
        assert!(temporal.exists(), "el temporal no debe borrarse si falló la escritura");
        assert!(msg.starts_with("Error"), "mensaje: {msg}");
        assert!(msg.contains("v4"), "mensaje: {msg}");
        assert!(msg.contains("Entregables"), "mensaje: {msg}");
        assert!(msg.contains("historial"), "mensaje: {msg}");
    }

    #[test]
    fn guardado_fallido_de_borrador_conserva_temporal() {
        let dir = tempfile::tempdir().unwrap();
        let temporal = dir.path().join("borrador.xlsx");
        std::fs::write(&temporal, b"excel").unwrap();

        let (destino, msg) = aplicar_resultado_guardado(&temporal, Err("disco lleno".into()), None);

        assert!(destino.is_none());
        assert!(temporal.exists());
        assert!(msg.starts_with("Error"), "mensaje: {msg}");
        assert!(!msg.contains("Entregables"), "mensaje: {msg}");
    }

    #[test]
    fn guardado_exitoso_borra_temporal_y_devuelve_destino() {
        let dir = tempfile::tempdir().unwrap();
        let temporal = dir.path().join("v2_reporte.xlsx");
        let destino_esperado = dir.path().join("entregado.xlsx");
        std::fs::write(&temporal, b"excel").unwrap();

        let (destino, msg) =
            aplicar_resultado_guardado(&temporal, Ok(Some(destino_esperado.clone())), Some(2));

        assert_eq!(destino, Some(destino_esperado));
        assert!(!temporal.exists());
        assert!(msg.contains("v2"), "mensaje: {msg}");
    }
}

#[cfg(test)]
mod tests_filtro_avanzado {
    use super::*;

    /// Fila de prueba con valores neutros; los campos relevantes se ajustan después.
    pub(super) fn fila(anio: i16, mes: u32, obra: Option<Uuid>, nombre: &str, nss: &str, rfc: &str, curp: &str) -> ReporteLiquidacionRowDb {
        ReporteLiquidacionRowDb {
            id_reporte_liq: Uuid::now_v7(),
            id_parent_reporte_liq: Uuid::now_v7(),
            id_liquidacion: Uuid::now_v7(),
            id_revision: Uuid::now_v7(),
            id_empleado: Uuid::now_v7(),
            nombre_trabajador: nombre.into(),
            rfc: rfc.into(),
            curp: curp.into(),
            nss: nss.into(),
            pensionado: String::new(),
            registro_patronal: String::new(),
            mes_periodo: String::new(),
            mes_periodo_int: mes as i16,
            anio_periodo: anio,
            periodo_str: format!("{:02}/{}", mes, anio),
            dias_cedula: 30,
            id_registro_obra: obra,
            obra_numero: String::new(),
            obra_label: String::new(),
            dias_obra: 0,
            obra_creado_usuario: false,
            clave: String::new(),
            fecha: None,
            fecha_str: String::new(),
            sdi: 0.0,
            lic: 0.0,
            inc: 0.0,
            aus: 0.0,
            cf: 0.0,
            exc_pat: 0.0,
            exc_obr: 0.0,
            pd_pat: 0.0,
            pd_obr: 0.0,
            gmp_pat: 0.0,
            gmp_obr: 0.0,
            rt: 0.0,
            iv_pat: 0.0,
            iv_obr: 0.0,
            gps: 0.0,
            patronal: 0.0,
            obrera: 0.0,
            subtotal: 0.0,
            cf_orig: 0.0,
            exc_pat_orig: 0.0,
            exc_obr_orig: 0.0,
            pd_pat_orig: 0.0,
            pd_obr_orig: 0.0,
            gmp_pat_orig: 0.0,
            gmp_obr_orig: 0.0,
            rt_orig: 0.0,
            iv_pat_orig: 0.0,
            iv_obr_orig: 0.0,
            gps_orig: 0.0,
            patronal_orig: 0.0,
            obrera_orig: 0.0,
            subtotal_orig: 0.0,
            tiene_inconsistencia: false,
            observacion_validacion: String::new(),
            estado: String::new(),
            cedula_actualizada: false,
            editado_usuario: false,
        }
    }

    fn filtro_con<F: FnOnce(&mut FiltroAvanzado)>(f: F) -> FiltroAvanzado {
        let mut filtro = FiltroAvanzado::default();
        f(&mut filtro);
        filtro
    }

    #[test]
    fn filtro_por_anio() {
        let f = filtro_con(|f| {
            f.anios.insert(2014);
        });
        assert!(fila_pasa_filtro(&f, &fila(2014, 3, None, "A", "", "", "")));
        assert!(!fila_pasa_filtro(&f, &fila(2015, 3, None, "A", "", "", "")));
    }

    #[test]
    fn filtro_por_mes_distingue_anios() {
        let f = filtro_con(|f| {
            f.meses.insert((2014, 5));
        });
        assert!(fila_pasa_filtro(&f, &fila(2014, 5, None, "A", "", "", "")));
        assert!(!fila_pasa_filtro(&f, &fila(2015, 5, None, "A", "", "", "")));
    }

    #[test]
    fn filtro_por_obra_y_sin_asignar() {
        let obra = Uuid::now_v7();
        let otra = Uuid::now_v7();
        let f = filtro_con(|f| {
            f.obras.insert(obra.to_string());
            f.obras.insert("sin_asignar".to_string());
        });
        assert!(fila_pasa_filtro(&f, &fila(2024, 1, Some(obra), "A", "", "", "")));
        assert!(fila_pasa_filtro(&f, &fila(2024, 1, None, "A", "", "", "")));
        assert!(!fila_pasa_filtro(&f, &fila(2024, 1, Some(otra), "A", "", "", "")));
    }

    #[test]
    fn clave_empleado_agrupa_por_rfc_real() {
        let mut a = fila(2024, 1, None, "PEREZ JOSE", "", "PEJO800101AB1", "");
        let mut b = fila(2024, 2, None, "PEREZ JOSE", "", "pejo800101ab1", "");
        a.id_empleado = Uuid::now_v7();
        b.id_empleado = Uuid::now_v7();
        assert_ne!(a.id_empleado, b.id_empleado);
        assert_eq!(clave_empleado(&a), clave_empleado(&b));
        assert_eq!(clave_empleado(&a), "PEJO800101AB1");

        let f = filtro_con(|f| {
            f.empleados.insert(clave_empleado(&a));
        });
        assert!(fila_pasa_filtro(&f, &a));
        assert!(fila_pasa_filtro(&f, &b));
    }

    #[test]
    fn rfc_generico_no_se_usa_como_clave() {
        let a = fila(2024, 1, None, "UNO", "", "XAXX010101000", "");
        let b = fila(2024, 1, None, "DOS", "", "XAXX010101000", "");
        assert_ne!(clave_empleado(&a), "XAXX010101000");
        assert_ne!(clave_empleado(&a), clave_empleado(&b));
        assert_eq!(clave_empleado(&a), a.id_empleado.to_string());
    }

    #[test]
    fn busqueda_nss_ignora_guiones_y_espacios() {
        let r = fila(2024, 1, None, "GARCIA LOPEZ MARIA", "12345678901", "", "");
        assert!(coincide_busqueda_empleado(&r, "1234-5678"));
        assert!(coincide_busqueda_empleado(&r, "123 456 78"));
        assert!(!coincide_busqueda_empleado(&r, "1234-9999"));
    }

    #[test]
    fn busqueda_nombre_sin_acentos_ni_orden() {
        let r = fila(2024, 1, None, "PÉREZ LÓPEZ JOSÉ", "", "", "");
        assert!(coincide_busqueda_empleado(&r, "jose perez"));
        assert!(coincide_busqueda_empleado(&r, "PEREZ jose"));
        assert!(!coincide_busqueda_empleado(&r, "jose garcia"));
    }

    #[test]
    fn criterios_se_combinan_con_and() {
        let obra_x = Uuid::now_v7();
        let obra_y = Uuid::now_v7();
        let f = filtro_con(|f| {
            f.anios.insert(2014);
            f.obras.insert(obra_x.to_string());
        });
        assert!(fila_pasa_filtro(&f, &fila(2014, 1, Some(obra_x), "A", "", "", "")));
        assert!(!fila_pasa_filtro(&f, &fila(2014, 1, Some(obra_y), "A", "", "", "")));
        assert!(!fila_pasa_filtro(&f, &fila(2015, 1, Some(obra_x), "A", "", "", "")));
        assert_eq!(criterios_no_vacios(&f), 2);
    }

    #[test]
    fn filtro_vacio_deja_pasar_todo() {
        let f = FiltroAvanzado::default();
        assert!(fila_pasa_filtro(&f, &fila(2014, 1, None, "A", "", "", "")));
        assert!(fila_pasa_filtro(&f, &fila(2030, 12, Some(Uuid::now_v7()), "B", "", "", "")));
        assert_eq!(criterios_no_vacios(&f), 0);
    }
}

#[cfg(test)]
mod tests_dias_lote {
    use super::*;

    struct ModeloConRegistro {
        filas: RefCell<Vec<ReporteBatchWorkerItem>>,
        avisos: RefCell<Vec<usize>>,
        notify: slint::ModelNotify,
    }

    impl ModeloConRegistro {
        fn crear(filas: Vec<ReporteBatchWorkerItem>) -> (Rc<Self>, ModelRc<ReporteBatchWorkerItem>) {
            let rc = Rc::new(Self {
                filas: RefCell::new(filas),
                avisos: RefCell::new(Vec::new()),
                notify: slint::ModelNotify::default(),
            });
            let modelo = ModelRc::from(rc.clone());
            (rc, modelo)
        }
    }

    impl slint::Model for ModeloConRegistro {
        type Data = ReporteBatchWorkerItem;

        fn row_count(&self) -> usize {
            self.filas.borrow().len()
        }

        fn row_data(&self, row: usize) -> Option<Self::Data> {
            self.filas.borrow().get(row).cloned()
        }

        fn set_row_data(&self, row: usize, data: Self::Data) {
            self.filas.borrow_mut()[row] = data;
            self.avisos.borrow_mut().push(row);
            self.notify.row_changed(row);
        }

        fn model_tracker(&self) -> &dyn slint::ModelTracker {
            &self.notify
        }
    }

    fn trabajador(
        id: &str,
        id_parent: &str,
        dias_obra: i32,
        tope_max: i32,
        total_disponibles: i32,
    ) -> ReporteBatchWorkerItem {
        ReporteBatchWorkerItem {
            id: id.into(),
            id_parent: id_parent.into(),
            nss: "12345678901".into(),
            nombre: "PEREZ LOPEZ JUAN".into(),
            periodo: "Marzo 2026".into(),
            obra_label: "OBRA PRUEBA".into(),
            dias_cedula: 30,
            dias_obra,
            dias_obra_str: dias_obra.to_string().into(),
            tope_max,
            total_disponibles,
            has_error: false,
            lic_info: "0".into(),
            inc_info: "0".into(),
            aus_info: "0".into(),
            incidencias_str: "Sin incidencias".into(),
        }
    }

    #[test]
    fn mismo_modelo_solo_avisa_filas_cambiadas() {
        let (rc, modelo) = ModeloConRegistro::crear(vec![
            trabajador("w1", "p1", 30, 30, 30),
            trabajador("w2", "p2", 15, 30, 30),
        ]);
        let ptr_inicial = Rc::as_ptr(&rc);

        aplicar_dias_lote(&modelo, "w1", "20");
        assert_eq!(Rc::as_ptr(&rc), ptr_inicial);
        assert_eq!(*rc.avisos.borrow(), vec![0]);
        assert_eq!(modelo.row_data(0).unwrap().dias_obra, 20);
        assert_eq!(modelo.row_data(0).unwrap().dias_obra_str.as_str(), "20");
        assert_eq!(modelo.row_data(1).unwrap().dias_obra, 15);
        assert_eq!(modelo.row_data(1).unwrap().dias_obra_str.as_str(), "15");

        // Mismo valor o id inexistente no deben volver a notificar.
        aplicar_dias_lote(&modelo, "w1", "20");
        aplicar_dias_lote(&modelo, "inexistente", "10");
        assert_eq!(*rc.avisos.borrow(), vec![0]);
    }

    #[test]
    fn secuencia_30_3_vacio_2_20_termina_en_20() {
        let (rc, modelo) = ModeloConRegistro::crear(vec![
            trabajador("w1", "p1", 30, 30, 30),
            trabajador("w2", "p2", 12, 30, 30),
        ]);

        for (entrada, esperado) in [("3", 3), ("", 0), ("2", 2), ("20", 20)] {
            aplicar_dias_lote(&modelo, "w1", entrada);
            let fila = modelo.row_data(0).unwrap();
            assert_eq!(fila.dias_obra, esperado);
            assert_eq!(fila.dias_obra_str.as_str(), esperado.to_string());
        }

        assert!(rc.avisos.borrow().iter().all(|&i| i == 0));
        assert_eq!(rc.avisos.borrow().len(), 4);
        assert_eq!(modelo.row_data(1).unwrap().dias_obra, 12);
    }

    #[test]
    fn treinta_y_cinco_se_recorta_a_treinta() {
        let (rc, modelo) = ModeloConRegistro::crear(vec![
            trabajador("w1", "p1", 10, 30, 30),
        ]);

        aplicar_dias_lote(&modelo, "w1", "35");
        let fila = modelo.row_data(0).unwrap();
        assert_eq!(fila.dias_obra, 30);
        assert_eq!(fila.dias_obra_str.as_str(), "30");
        assert!(!fila.has_error);
        assert_eq!(*rc.avisos.borrow(), vec![0]);

        aplicar_dias_lote(&modelo, "w1", "35");
        assert_eq!(*rc.avisos.borrow(), vec![0]);
    }

    #[test]
    fn dos_renglones_misma_persona_se_reparten() {
        let (rc, modelo) = ModeloConRegistro::crear(vec![
            trabajador("a1", "p1", 20, 20, 30),
            trabajador("a2", "p1", 10, 10, 30),
            trabajador("b1", "p2", 15, 30, 30),
        ]);

        aplicar_dias_lote(&modelo, "a1", "12");
        assert_eq!(modelo.row_data(0).unwrap().dias_obra, 12);
        assert_eq!(modelo.row_data(0).unwrap().dias_obra_str.as_str(), "12");
        assert_eq!(modelo.row_data(1).unwrap().dias_obra, 18);
        assert_eq!(modelo.row_data(1).unwrap().dias_obra_str.as_str(), "18");
        assert_eq!(modelo.row_data(2).unwrap().dias_obra, 15);
        assert_eq!(*rc.avisos.borrow(), vec![0, 1]);

        rc.avisos.borrow_mut().clear();
        aplicar_dias_lote(&modelo, "a1", "25");
        assert_eq!(modelo.row_data(0).unwrap().dias_obra, 25);
        assert_eq!(modelo.row_data(1).unwrap().dias_obra, 5);
        assert_eq!(modelo.row_data(2).unwrap().dias_obra, 15);
        assert_eq!(*rc.avisos.borrow(), vec![0, 1]);

        rc.avisos.borrow_mut().clear();
        aplicar_dias_lote(&modelo, "a1", "35");
        assert_eq!(modelo.row_data(0).unwrap().dias_obra, 30);
        assert_eq!(modelo.row_data(1).unwrap().dias_obra, 0);
        assert_eq!(modelo.row_data(2).unwrap().dias_obra, 15);
        assert_eq!(*rc.avisos.borrow(), vec![0, 1]);
    }
}
