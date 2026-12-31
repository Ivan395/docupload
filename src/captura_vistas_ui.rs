//! Capturas de QA visual de TODAS las vistas principales a los tamaños de pantalla reales de los equipos
//! (Windows al 125 % y 150 %, laptops de 1366 px, macOS Retina y Full HD), con datos FALSOS y sin base de datos.
//!
//! Ejecutar:
//!   cargo test captura_vistas -- --ignored --nocapture
//! Variables de entorno: CAPTURA_DIR (por defecto /tmp/capturas_ui), CAPTURA_VISTAS (lista de vistas y escenas
//! separadas por comas), CAPTURA_ALTO (alto fijo para todas), CAPTURA_PESTANA_NOMINAS (pestaña del resumen de la carga
//! de nóminas, 0–3), CAPTURA_RUEDA (píxeles que se baja el contenido) y SLINT_SCALE_FACTOR (escala de pantalla; el flujo capturas-ui.yml usa 1.25 en Windows).
//!
//! Además de las vistas, las ESCENAS preparan un estado concreto sobre una vista: pestañas de Gestión de Permisos
//! (view 12), modales de permisos y notificación sobre registros_obras (view 4) y la asignación por empleado y el
//! reporte con discrepancias (view 7). Cada escena limpia el estado de la anterior antes de prepararse.
//!
//! Los tamaños son lógicos (lo que ve el layout de Slint): 1920×1080 al 125 % maximizado deja ≈ 1536×816 útiles
//! (barra de tareas y título fuera), al 150 % ≈ 1280×680, una laptop de 1366×768 al 100 % ≈ 1366×728 y una
//! MacBook Air de 13" ≈ 1440×860. Una laptop de 1366×768 al 125 % deja ≈ 1093×545.

use crate::*;
use slint::{ComponentHandle, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel};
use std::cell::{Cell, RefCell};
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

const INTERVALO: Duration = Duration::from_millis(400);

/// (nombre, ancho, alto) lógicos.
const TAMANOS: [(&str, u32, u32); 6] = [
    ("win125", 1536, 816),
    // Laptop de 1366×768 al 125 %: ≈ 1093×614 lógicos, menos la barra de tareas y el título de la ventana.
    ("laptop125", 1093, 545),
    ("win150", 1280, 680),
    ("laptop1366", 1366, 728),
    ("mac13", 1440, 860),
    ("fullhd", 1920, 1040),
];

/// (id de vista, nombre).
const VISTAS: [(i32, &str); 11] = [
    (0, "inicio"),
    (1, "clientes"),
    (2, "registros_patronales"),
    (3, "revisiones"),
    (4, "registros_obras"),
    (5, "empleados"),
    (6, "cedula_cuotas"),
    (7, "reporte_liquidaciones"),
    (8, "calendario"),
    (9, "nominas"),
    (10, "carga_nominas"),
];

/// Paso de captura: nombre de archivo (sin tamaño), tamaño lógico, vista y estado a preparar antes de capturar.
struct Paso {
    nombre: String,
    ancho: u32,
    alto: u32,
    vista: i32,
    sidebar: bool,
    preparar: fn(&AppData),
}

/// Escena con estado propio sobre una vista. Su nombre es el que se usa en CAPTURA_VISTAS.
struct Escena {
    nombre: &'static str,
    vista: i32,
    preparar: fn(&AppData),
}

/// Escenas de permisos, asignación, reporte y fases de revisión. Se capturan en cada tamaño, igual que las vistas.
const ESCENAS: &[Escena] = &[
    Escena { nombre: "permisos_solicitudes", vista: 12, preparar: escena_permisos_solicitudes },
    Escena { nombre: "permisos_otorgados", vista: 12, preparar: escena_permisos_otorgados },
    Escena { nombre: "permisos_recibidos", vista: 12, preparar: escena_permisos_recibidos },
    Escena { nombre: "modal_solicitar", vista: 4, preparar: escena_modal_solicitar },
    Escena { nombre: "modal_compartir", vista: 4, preparar: escena_modal_compartir },
    Escena { nombre: "modal_conceder", vista: 4, preparar: escena_modal_conceder },
    Escena { nombre: "permiso_notificacion", vista: 4, preparar: escena_permiso_notificacion },
    Escena { nombre: "asig_discrepancias", vista: 7, preparar: escena_asig_discrepancias },
    Escena { nombre: "reporte_discrepancias", vista: 7, preparar: escena_reporte_discrepancias },
    Escena { nombre: "revisiones_historial", vista: 3, preparar: escena_revisiones_historial },
    Escena { nombre: "revisiones_confirmar_fase", vista: 3, preparar: escena_revisiones_confirmar_fase },
    Escena { nombre: "nominas_por_procesar", vista: 10, preparar: escena_nominas_por_procesar },
    Escena { nombre: "papel_trabajo", vista: 9, preparar: escena_papel_trabajo },
    Escena { nombre: "papel_trabajo_ioq", vista: 9, preparar: escena_papel_trabajo_ioq },
    Escena { nombre: "nominas_revision", vista: 9, preparar: escena_nominas_revision },
    Escena { nombre: "nom_editar", vista: 9, preparar: escena_nom_editar },
    Escena { nombre: "nom_copiar", vista: 9, preparar: escena_nom_copiar },
    Escena { nombre: "nom_percepciones", vista: 9, preparar: escena_nom_percepciones },
    Escena { nombre: "nom_faltantes", vista: 9, preparar: escena_nom_faltantes },
    Escena { nombre: "corp02_cuotas", vista: 9, preparar: escena_corp02_cuotas },
    Escena { nombre: "corp02_vacio", vista: 9, preparar: escena_corp02_vacio },
    Escena { nombre: "corp02_datos", vista: 9, preparar: escena_corp02_datos },
    Escena { nombre: "corp02_errores", vista: 9, preparar: escena_corp02_errores },
    Escena { nombre: "corp01_datos", vista: 3, preparar: escena_corp01_datos },
    Escena { nombre: "corp01_errores", vista: 3, preparar: escena_corp01_errores },
    Escena { nombre: "corp01_vista_previa", vista: 3, preparar: escena_corp01_vista_previa },
    Escena { nombre: "corp01_membrete", vista: 3, preparar: escena_corp01_membrete },
    Escena { nombre: "cliente_editar_sin_membrete", vista: 1, preparar: escena_cliente_editar_sin_membrete },
    Escena { nombre: "cliente_editar_con_membrete", vista: 1, preparar: escena_cliente_editar_con_membrete },
    Escena { nombre: "corp02_membrete", vista: 9, preparar: escena_corp02_membrete },
    Escena { nombre: "escritos_complementaria", vista: 9, preparar: escena_escritos_complementaria },
    Escena { nombre: "escritos_retomar", vista: 9, preparar: escena_escritos_retomar },
    Escena { nombre: "corp03_datos", vista: 3, preparar: escena_corp03_datos },
    Escena { nombre: "corp03_errores", vista: 3, preparar: escena_corp03_errores },
    Escena { nombre: "plazos_tramite", vista: 3, preparar: escena_plazos_tramite },
    Escena { nombre: "seguimiento_vacio", vista: 8, preparar: escena_seguimiento_vacio },
    Escena { nombre: "seguimiento_resumen", vista: 8, preparar: escena_seguimiento_resumen },
    Escena { nombre: "cal_festivos", vista: 8, preparar: escena_cal_festivos },
    Escena { nombre: "movimientos", vista: 9, preparar: escena_movimientos },
    Escena { nombre: "movimientos_pocos", vista: 9, preparar: escena_movimientos_pocos },
    Escena { nombre: "movimientos_editar", vista: 9, preparar: escena_movimientos_editar },
    Escena { nombre: "movimientos_sumar", vista: 9, preparar: escena_movimientos_sumar },
    Escena { nombre: "movimientos_personas", vista: 9, preparar: escena_movimientos_personas },
    Escena { nombre: "asistente_previa", vista: 7, preparar: escena_asistente_previa },
    Escena { nombre: "explorador_carpeta", vista: 3, preparar: escena_explorador_carpeta },
    Escena { nombre: "explorador_destino", vista: 3, preparar: escena_explorador_destino },
    Escena { nombre: "asig_obra", vista: 7, preparar: escena_asig_obra },
    Escena { nombre: "cedulas_detalle", vista: 6, preparar: escena_cedulas_detalle },
    Escena { nombre: "cedulas_omitidos", vista: 6, preparar: escena_cedulas_omitidos },
    Escena { nombre: "carga_adv_ocr", vista: 6, preparar: escena_carga_adv_ocr },
    Escena { nombre: "documentos_revision", vista: 3, preparar: escena_documentos_revision },
    Escena { nombre: "documentos_vacio", vista: 3, preparar: escena_documentos_vacio },
    Escena { nombre: "documentos_quitar", vista: 3, preparar: escena_documentos_quitar },
    Escena { nombre: "documentos_solo_lectura", vista: 3, preparar: escena_documentos_solo_lectura },
    Escena { nombre: "documentos_control", vista: 3, preparar: escena_documentos_control },
    Escena { nombre: "documentos_control_lectura", vista: 3, preparar: escena_documentos_control_lectura },
    Escena { nombre: "clientes_preparando", vista: 1, preparar: escena_clientes_preparando },
    Escena { nombre: "alertas_una", vista: 1, preparar: escena_alertas_una },
    Escena { nombre: "exportar_sua", vista: 7, preparar: escena_exportar_sua },
    Escena { nombre: "rep_editar", vista: 7, preparar: escena_rep_editar },
    Escena { nombre: "rep_agregar_obra", vista: 7, preparar: escena_rep_agregar_obra },
    Escena { nombre: "rep_lote", vista: 7, preparar: escena_rep_lote },
    Escena { nombre: "rep_orden", vista: 7, preparar: escena_rep_orden },
    Escena { nombre: "rep_empleados", vista: 7, preparar: escena_rep_empleados },
    Escena { nombre: "rep_elegir_obras", vista: 7, preparar: escena_rep_elegir_obras },
    Escena { nombre: "rep_entregable", vista: 7, preparar: escena_rep_entregable },
    Escena { nombre: "rep_entregable_historial", vista: 7, preparar: escena_rep_entregable_historial },
    Escena { nombre: "cedulas_encabezado", vista: 6, preparar: escena_cedulas_encabezado },
    Escena { nombre: "cedulas_vacia", vista: 6, preparar: escena_cedulas_vacia },
    Escena { nombre: "cedulas_archivos", vista: 6, preparar: escena_cedulas_archivos },
    Escena { nombre: "cedulas_guardadas", vista: 6, preparar: escena_cedulas_guardadas },
    Escena { nombre: "cedulas_diferente", vista: 6, preparar: escena_cedulas_diferente },
    Escena { nombre: "cedulas_sobrescribir", vista: 6, preparar: escena_cedulas_sobrescribir },
    Escena { nombre: "cedulas_borrar_todas", vista: 6, preparar: escena_cedulas_borrar_todas },
    Escena { nombre: "cedulas_procesando", vista: 6, preparar: escena_cedulas_procesando },
    Escena { nombre: "err_festivo", vista: 8, preparar: escena_err_festivo },
    Escena { nombre: "err_festivo_eliminar", vista: 8, preparar: escena_err_festivo_eliminar },
    Escena { nombre: "err_cliente_nuevo", vista: 1, preparar: escena_err_cliente_nuevo },
    Escena { nombre: "err_cliente_editar", vista: 1, preparar: escena_err_cliente_editar },
    Escena { nombre: "err_empleado", vista: 5, preparar: escena_err_empleado },
    Escena { nombre: "err_rp", vista: 2, preparar: escena_err_rp },
    Escena { nombre: "err_obra", vista: 4, preparar: escena_err_obra },
    Escena { nombre: "err_revision", vista: 3, preparar: escena_err_revision },
    Escena { nombre: "err_revisiones_lote", vista: 3, preparar: escena_err_revisiones_lote },
    Escena { nombre: "err_plazos", vista: 3, preparar: escena_err_plazos },
    Escena { nombre: "err_seguimiento", vista: 8, preparar: escena_err_seguimiento },
    Escena { nombre: "err_escritos", vista: 9, preparar: escena_err_escritos },
    Escena { nombre: "err_movimientos", vista: 9, preparar: escena_err_movimientos },
    Escena { nombre: "err_nom_editar", vista: 9, preparar: escena_err_nom_editar },
    Escena { nombre: "err_nom_copiar", vista: 9, preparar: escena_err_nom_copiar },
    Escena { nombre: "err_liq_agregar", vista: 7, preparar: escena_err_liq_agregar },
    Escena { nombre: "err_liq_lote", vista: 7, preparar: escena_err_liq_lote },
    Escena { nombre: "err_liq_3", vista: 7, preparar: escena_err_liq_3 },
    Escena { nombre: "err_nominas_4", vista: 9, preparar: escena_err_nominas_4 },
    Escena { nombre: "err_duplicados", vista: 5, preparar: escena_err_duplicados },
    Escena { nombre: "err_carga", vista: 6, preparar: escena_err_carga },
];

/// Empleados falsos de la asignación por empleado (25) y de las filas con discrepancia.
const NOMBRES_EMPLEADOS: [&str; 25] = [
    "Juan Pérez López", "María Fernanda Gómez Ruiz", "José Luis Hernández Castro", "Ana Sofía Martínez",
    "Carlos Alberto Ramírez Sánchez", "Luis Ángel Torres", "Patricia Morales Vega", "Miguel Ángel Flores Díaz",
    "Rosa Elena Jiménez", "Francisco Javier Reyes Ortiz", "Laura Cristina Mendoza", "Pedro Antonio Guzmán Silva",
    "Sergio Iván Cárdenas", "Verónica Lozano Pineda", "Ricardo Salinas Ortega", "Gabriela Aguirre Núñez",
    "Hugo Alejandro Ibarra", "Claudia Patricia Sosa", "Eduardo Medina Rangel", "Adriana Beltrán Olvera",
    "Arturo Villareal Cruz", "Diana Lizeth Valdés", "Jorge Armando Puente", "Silvia Ortiz Benavides",
    "Oscar Rodolfo Tijerina",
];

/// Obras falsas de la asignación: (id, número, nombre, vigencia).
const OBRAS_ASIG: [(&str, &str, &str, &str); 3] = [
    ("ob0", "C1229500", "Edificio Corporativo Norte", "01/03/2026 - 31/12/2026"),
    ("ob1", "C1229501", "Bodega Industrial Acuña", "15/03/2026 - 30/11/2026"),
    ("ob2", "C1229502", "Carretera Federal 57 tramo 12", "15/05/2026 - 31/12/2026"),
];

/// Empleado cuya asignación se muestra con el detalle de 12 meses abierto.
const EMP_SEL: usize = 4;

const MESES_ASIG: [&str; 12] = [
    "Ene 2026", "Feb 2026", "Mar 2026", "Abr 2026", "May 2026", "Jun 2026",
    "Jul 2026", "Ago 2026", "Sep 2026", "Oct 2026", "Nov 2026", "Dic 2026",
];
const MESES_LARGOS: [&str; 12] = [
    "Enero", "Febrero", "Marzo", "Abril", "Mayo", "Junio", "Julio", "Agosto", "Septiembre", "Octubre",
    "Noviembre", "Diciembre",
];

/// Lista de textos para los `[string]` de AppData.
fn lista(v: &[&str]) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(v.iter().map(|s| SharedString::from(*s)).collect::<Vec<SharedString>>()))
}

/// Permiso base falso; cada lista lo completa con los campos que cambian.
fn permiso(id: &str, revision: &str, estado: &str, tipo: &str) -> PermisoUi {
    PermisoUi {
        id: id.into(),
        id_revision: format!("rev-{id}").into(),
        revision: revision.into(),
        registro_patronal: "A4455667788".into(),
        cliente: "CONSTRUCTORA DEMO DEL NORTE SA DE CV".into(),
        dueno: "Valeria Montes Prado".into(),
        tipo: tipo.into(),
        estado: estado.into(),
        creado: "21/12/2026 09:14".into(),
        ..Default::default()
    }
}

fn clientes_falsos() -> ModelRc<ClienteCardData> {
    let clientes: Vec<ClienteCardData> = (0..8)
        .map(|i| ClienteCardData {
            id: format!("c{i}").into(),
            nombre: format!("CLIENTE DE PRUEBA CON NOMBRE LARGO NÚMERO {i} SA DE CV").into(),
            razon_social: format!("Cliente de Prueba {i} SA de CV").into(),
            representante_legal: "JUAN PÉREZ LÓPEZ".into(),
            rfc: format!("CDP15032{i}AB7").into(),
            tipo_persona: "MORAL".into(),
            regimen_fiscal: "601 - General de Ley Personas Morales".into(),
            registros_patronales_count: 2 + i,
            empleados_count: 40 + i * 7,
            has_ingested_data: i % 2 == 0,
            status_label: if i % 2 == 0 { "CON DATOS".into() } else { "SIN DATOS".into() },
            ..Default::default()
        })
        .collect();
    ModelRc::new(VecModel::from(clientes))
}

fn llenar_datos(w: &MainWindow) {
    let a = w.global::<AppData>();
    a.set_selected_cliente_nombre("CONSTRUCTORA DEMO DEL NORTE SA DE CV".into());
    a.set_selected_cliente_rfc("CDN150320AB7".into());
    a.set_analista_actual_nombre("Valeria Montes Prado".into());
    a.set_db_connected(true);
    a.set_db_preparando(false);
    a.set_db_status_text("Datos en este equipo".into());
    a.set_clientes_list(clientes_falsos());

    let rps: Vec<RegistroPatronalData> = (0..6)
        .map(|i| RegistroPatronalData {
            id: format!("rp{i}").into(),
            cliente_nombre: "CONSTRUCTORA DEMO DEL NORTE SA DE CV".into(),
            registro: format!("A44556677{i:02}").into(),
            actividad: "Construcción de inmuebles comerciales, institucionales y de servicios".into(),
            domicilio: "Av. Reforma 1234, Col. Centro".into(),
            codigo_postal: "64000".into(),
            entidad: "NUEVO LEÓN".into(),
            delegacion: "COAHUILA".into(),
            // Uno de cada dos, sin los datos opcionales.
            subdelegacion: if i % 2 == 0 { "CIUDAD ACUÑA" } else { "" }.into(),
            prima_riesgo: if i % 2 == 0 { "7.58875" } else { "" }.into(),
            clase_nombre: "V".into(),
            fraccion_codigo: "412".into(),
            empleados_count: 30 + i,
            has_ingested_data: i % 2 == 0,
            estado_label: crate::db::etiqueta_datos(i % 2 == 0, i % 2 == 0).into(),
            is_valid_structure: true,
            ..Default::default()
        })
        .collect();
    a.set_registros_patronales_list(ModelRc::new(VecModel::from(rps)));

    a.set_selected_rp_registro("A4455667788".into());
    a.set_selected_rp_subdelegacion("CIUDAD ACUÑA".into());
    a.set_revisiones_vigentes_count(3);
    a.set_revisiones_prorrogas_count(2);
    a.set_revisiones_prorrogas_autorizadas(2);

    let revs = revisiones_falsas_con_fases();
    a.set_revisiones_list(ModelRc::new(VecModel::from(revs)));

    let obras: Vec<RegistroObraData> = (0..6)
        .map(|i| RegistroObraData {
            id: format!("ob{i}").into(),
            numero: format!("C12295{i:02}").into(),
            clase: "PRIVADA".into(),
            tipo_obra: "EDIFICACIÓN".into(),
            fecha_inicio: "01/03/2026".into(),
            fecha_fin: "31/12/2026".into(),
            ubicacion: "Carretera Federal 57 km 12, Ciudad Acuña, Coahuila".into(),
            superficie_construida_str: "1,250.00 m²".into(),
            monto_str: "$1,598,220.00".into(),
            delegacion: "COAHUILA".into(),
            subdelegacion: "CIUDAD ACUÑA".into(),
            created_at_str: "09/12/2026 16:34".into(),
            is_valid_structure: true,
            ..Default::default()
        })
        .collect();
    a.set_obras_list(ModelRc::new(VecModel::from(obras)));

    let emps: Vec<EmpleadoData> = (0..10)
        .map(|i| EmpleadoData {
            id: format!("e{i}").into(),
            cliente_nombre: "CONSTRUCTORA DEMO DEL NORTE SA DE CV".into(),
            nombre: format!("HERNÁNDEZ RUIZ JOSÉ LUIS {i}").into(),
            rfc: "HERJ780304KL1".into(),
            curp: "HERJ780304HDFRZS05".into(),
            nss: format!("520178987{i:02}").into(),
            registro_patronal: "A4455667788".into(),
            sbc_diario_str: "$412.35".into(),
            pensionado: "NO".into(),
            esta_activo: i % 3 != 0,
            estado_texto: if i % 3 != 0 { "ACTIVO".into() } else { "BAJA".into() },
            estado_es_baja: i % 3 == 0,
            obras_actuales: 1,
            ultima_obra: "C0000199".into(),
            ..Default::default()
        })
        .collect();
    a.set_empleados_list(ModelRc::new(VecModel::from(emps)));
    llenar_resumen_nominas(&a);
    llenar_permisos(&a);
}

/// Datos de Gestión de Permisos (view 12) y de los modales de permisos. Solo llena las listas y las fechas;
/// qué modal o pestaña se ve lo decide cada escena.
fn llenar_permisos(a: &AppData) {
    // Pendientes recibidas: temporal con obra, permanente y transferencia con motivo largo.
    let recibidos_pendientes = vec![
        PermisoUi {
            solicitante: "Juan Pablo Hernández Ortiz".into(),
            obra_numero: "C1229502".into(),
            motivo: "Necesito corregir las fechas de inicio de las obras C1229502 y C1229503 antes de la entrega \
                     a IMSS, con la documentación del contrato firmado el 2 de marzo y las actas de inicio de obra."
                .into(),
            soy_dueno: true,
            ..permiso("pr1", "0503/CCE/2026/0220S", "PENDIENTE", "TEMPORAL")
        },
        PermisoUi {
            solicitante: "Lucía Fernanda Campos Rey".into(),
            motivo: "Acompaño al área de nóminas en el cierre de la revisión; requiero edición permanente \
                     mientras dure la revisión."
                .into(),
            es_permanente: true,
            soy_dueno: true,
            ..permiso("pr2", "0503/CCE/2026/0221S", "PENDIENTE", "PERMANENTE")
        },
        PermisoUi {
            solicitante: "Ricardo Salinas Ortega".into(),
            motivo: "Me asignaron esta revisión por cambio de cartera; solicito que pase a mi nombre para dar \
                     seguimiento a la prórroga con el IMSS y a las observaciones de la revisión hasta su conclusión, \
                     incluyendo la entrega de documentación complementaria."
                .into(),
            es_transferencia: true,
            soy_dueno: true,
            ..permiso("pr3", "0503/CCE/2026/0222S", "PENDIENTE", "TRANSFERENCIA")
        },
    ];
    a.set_permisos_pendientes_recibidos(ModelRc::new(VecModel::from(recibidos_pendientes)));

    // Pendientes enviadas: solicitud propia a otra dueña.
    let enviados = vec![PermisoUi {
        dueno: "Ana Patricia Ruiz Gómez".into(),
        solicitante: "Valeria Montes Prado".into(),
        obra_numero: "C1229500".into(),
        motivo: "Solicito el permiso para ajustar los días de la obra C1229500 en la cédula de noviembre.".into(),
        creado: "20/12/2026 16:40".into(),
        ..permiso("pe1", "0503/CCE/2026/0223S", "PENDIENTE", "TEMPORAL")
    }];
    a.set_permisos_pendientes_enviados(ModelRc::new(VecModel::from(enviados)));

    // Otorgados: un estado por fila (APROBADO, PROGRAMADO, REVOCADO, EXPIRADO, RECHAZADO) y mezcla de tipos.
    let otorgados = vec![
        PermisoUi {
            solicitante: "Juan Pablo Hernández Ortiz".into(),
            obra_numero: "C1229501".into(),
            inicia: "01/12/2026 08:00".into(),
            expira: "31/12/2026 18:00".into(),
            vigencia: "Temporal · 01/12/2026 al 31/12/2026".into(),
            motivo: "Corrección de fechas de obra.".into(),
            puede_revocar: true,
            ..permiso("o1", "0503/CCE/2026/0220S", "APROBADO", "TEMPORAL")
        },
        PermisoUi {
            solicitante: "Lucía Fernanda Campos Rey".into(),
            inicia: "10/10/2026 09:00".into(),
            vigencia: "Permanente (revocable)".into(),
            es_permanente: true,
            puede_revocar: true,
            ..permiso("o2", "0503/CCE/2026/0221S", "APROBADO", "PERMANENTE")
        },
        PermisoUi {
            solicitante: "Ricardo Salinas Ortega".into(),
            inicia: "02/01/2027 08:00".into(),
            expira: "31/01/2027 18:00".into(),
            vigencia: "Temporal · 02/01/2027 al 31/01/2027".into(),
            puede_revocar: true,
            ..permiso("o3", "0503/CCE/2026/0222S", "PROGRAMADO", "TEMPORAL")
        },
        PermisoUi {
            solicitante: "Patricia Morales Vega".into(),
            inicia: "01/09/2026 08:00".into(),
            revocado: "15/11/2026 17:45".into(),
            motivo: "Se revoca al cerrar la revisión.".into(),
            es_permanente: true,
            ..permiso("o4", "0503/CCE/2026/0223S", "REVOCADO", "PERMANENTE")
        },
        PermisoUi {
            solicitante: "Miguel Ángel Flores Díaz".into(),
            inicia: "01/10/2026 08:00".into(),
            expira: "15/12/2026 18:00".into(),
            vigencia: "Temporal · 01/10/2026 al 15/12/2026".into(),
            ..permiso("o5", "0503/CCE/2026/0224S", "EXPIRADO", "TEMPORAL")
        },
        PermisoUi {
            solicitante: "Rosa Elena Jiménez".into(),
            motivo: "Rechazado: la revisión sigue vigente con el dueño.".into(),
            es_transferencia: true,
            ..permiso("o6", "0503/CCE/2026/0220S", "RECHAZADO", "TRANSFERENCIA")
        },
    ];
    a.set_permisos_otorgados(ModelRc::new(VecModel::from(otorgados)));

    // Recibidos: permisos que me concedieron otras dueñas.
    let recibidos = vec![
        PermisoUi {
            dueno: "Valeria Montes Prado".into(),
            obra_numero: "C1229502".into(),
            inicia: "01/12/2026 08:00".into(),
            expira: "31/12/2026 18:00".into(),
            vigencia: "Temporal · 01/12/2026 al 31/12/2026".into(),
            ..permiso("r1", "0503/CCE/2026/0220S", "APROBADO", "TEMPORAL")
        },
        PermisoUi {
            dueno: "Ana Patricia Ruiz Gómez".into(),
            inicia: "02/01/2027 08:00".into(),
            expira: "31/01/2027 18:00".into(),
            vigencia: "Temporal · 02/01/2027 al 31/01/2027".into(),
            ..permiso("r2", "0503/CCE/2026/0224S", "PROGRAMADO", "TEMPORAL")
        },
        PermisoUi {
            dueno: "Valeria Montes Prado".into(),
            inicia: "01/11/2026 08:00".into(),
            revocado: "18/12/2026 10:00".into(),
            ..permiso("r3", "0503/CCE/2026/0221S", "REVOCADO", "TEMPORAL")
        },
        PermisoUi {
            dueno: "Ana Patricia Ruiz Gómez".into(),
            inicia: "05/10/2026 08:00".into(),
            vigencia: "Permanente (revocable)".into(),
            motivo: "Permiso de por vida para la carga de nóminas del registro patronal.".into(),
            es_permanente: true,
            ..permiso("r4", "0503/CCE/2026/0225S", "APROBADO", "PERMANENTE")
        },
    ];
    a.set_permisos_recibidos(ModelRc::new(VecModel::from(recibidos)));

    // Vigencia del formulario de aprobación en la pestaña de solicitudes.
    a.set_permiso_aprob_permanente(false);
    a.set_permiso_aprob_inicio_fecha("22/12/2026".into());
    a.set_permiso_aprob_inicio_hora("08:00".into());
    a.set_permiso_aprob_fin_fecha("31/12/2026".into());
    a.set_permiso_aprob_fin_hora("18:00".into());

    // Modales de la revisión abierta (view 4 y revisión seleccionada).
    a.set_revision_dueno_nombre("Valeria Montes Prado".into());
    a.set_selected_revision_nombre("0503/CCE/2026/0220S".into());
    a.set_solicitud_obras(lista(&["Toda la revisión", "C1229500", "C1229501", "C1229502"]));
    a.set_compartir_analistas(lista(&[
        "Juan Pablo Hernández Ortiz",
        "Lucía Fernanda Campos Rey",
        "Ricardo Salinas Ortega",
        "Patricia Morales Vega",
    ]));
    a.set_compartir_inicio_fecha("22/12/2026".into());
    a.set_compartir_inicio_hora("08:00".into());
    a.set_compartir_fin_fecha("31/12/2026".into());
    a.set_compartir_fin_hora("18:00".into());
    a.set_conceder_revisiones(lista(&["0503/CCE/2026/0220S", "0503/CCE/2026/0221S", "0503/CCE/2026/0222S"]));
    a.set_conceder_analistas(lista(&[
        "Juan Pablo Hernández Ortiz",
        "Lucía Fernanda Campos Rey",
        "Ricardo Salinas Ortega",
        "Patricia Morales Vega",
    ]));
    a.set_conceder_inicio_fecha("22/12/2026".into());
    a.set_conceder_inicio_hora("08:00".into());
    a.set_conceder_fin_fecha("31/12/2026".into());
    a.set_conceder_fin_hora("18:00".into());
}

/// Resumen de la carga de nóminas con el cálculo real (`resumir`) sobre nóminas falsas: 12 trabajadores,
/// de enero a junio, con el periodo revisado de abril a junio. `CAPTURA_PESTANA_NOMINAS` (0–3) elige la pestaña.
fn llenar_resumen_nominas(a: &AppData) {
    use crate::nominas_resumen::tests::{cedula, d, nomina};
    let nombres = [
        "Juan Pérez López", "María Fernanda Gómez Ruiz", "José Luis Hernández Castro", "Ana Sofía Martínez",
        "Carlos Alberto Ramírez Sánchez", "Luis Ángel Torres", "Patricia Morales Vega", "Miguel Ángel Flores Díaz",
        "Rosa Elena Jiménez", "Francisco Javier Reyes Ortiz", "Laura Cristina Mendoza", "Pedro Antonio Guzmán Silva",
    ];
    let mut filas = Vec::new();
    let mut ced = Vec::new();
    for (i, nombre) in nombres.iter().enumerate() {
        let emp = uuid::Uuid::from_u128(i as u128 + 1);
        let nss = format!("{:011}", 31_234_567_890u64 + i as u64);
        for mes in 1..=6u32 {
            // Algunos trabajadores entran en marzo; uno solo aparece en cédula.
            if i % 4 == 3 && mes < 3 {
                continue;
            }
            for semana in 0..if i == 11 { 0 } else { 4u32 } {
                let sdi = 380.0 + 15.0 * i as f64;
                let tipo = if semana == 3 && mes == 5 { "E" } else { "O" };
                filas.push(nomina(
                    emp, nombre, &nss, Some(d(2026, mes, 1 + semana * 7)), 7.0, 7.0 * sdi * 0.9, sdi, tipo, "02",
                ));
            }
            let dias = if i % 5 == 0 { 26.0 } else { 28.0 };
            ced.push(cedula(emp, nombre, &nss, 2026, mes, dias));
        }
    }
    let resumen = crate::nominas_resumen::resumir(&filas, &ced, Some((d(2026, 4, 1), d(2026, 6, 30))));
    crate::nominas_upload_view_logic::publicar_resumen(a, &resumen, None);
    a.set_nominas_resumen_banner(
        "Se muestran todas las nóminas del registro patronal. En azul, lo que corresponde al periodo revisado de la revisión REV-2026-014: 01/04/2026 al 30/06/2026.".into(),
    );
    a.set_nominas_resumen_banner_tipo(1);
    let pestana = std::env::var("CAPTURA_PESTANA_NOMINAS").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    a.set_nominas_resumen_pestana(pestana);
    a.set_nominas_view_state(2);
    // Detalle: el mes más largo y un nombre largo, para ver que nada se corta.
    let detalle: Vec<NominaRow> = (0..12)
        .map(|i| NominaRow {
            idx: i + 1,
            nombre_trabajador: if i % 4 == 0 {
                "MARÍA GUADALUPE DE LOS ÁNGELES HERNÁNDEZ DE LA CRUZ".into()
            } else {
                "HERNÁNDEZ RUIZ JOSÉ LUIS".into()
            },
            rfc_curp: "HERJ780304KL1\nHERJ780304HDFRZS05".into(),
            periodo_str: "SEPTIEMBRE / 2026".into(),
            num_dias_pagados_str: "7".into(),
            total_percepciones_str: "$12,205.28".into(),
            row_bg_color: slint::Color::from_rgb_u8(255, 255, 255),
            ..Default::default()
        })
        .collect();
    a.set_nominas_view_detalle_total_count(212);
    a.set_nominas_view_detalle_page_start_row(1);
    a.set_nominas_view_detalle_page_end_row(100);
    a.set_nominas_view_detalle_page_total(3);
    a.set_nominas_view_detalle_list(ModelRc::new(VecModel::from(detalle)));
}

// ─── Escenas: estado previo a cada captura ───────────────────────────────────

/// Vuelve al estado de llenar_datos en lo que tocan las escenas, para que una no herede a la anterior.
fn limpiar_escena(a: &AppData) {
    a.set_show_carga_adv_modal(false);
    a.set_show_duplicados_modal(false);
    a.set_duplicados_cargando(false);
    a.set_duplicados_confirmar_idx(-1);
    a.set_duplicados_items(ModelRc::default());
    a.set_cal_show_add_holiday_modal(false);
    a.set_cal_show_delete_holiday_modal(false);
    a.set_cal_holiday_error_msg("".into());
    a.set_show_new_cliente_modal(false);
    a.set_show_edit_empleado_panel(false);
    a.set_show_rp_modal(false);
    a.set_show_obra_modal(false);
    a.set_show_revision_modal(false);
    a.set_rev_form_pidio_prorroga(false);
    a.set_show_revisiones_lote_modal(false);
    a.set_revision_solo_lectura(false);
    a.set_form_errors(ModelRc::default());
    a.set_db_connected(true);
    a.set_db_preparando(false);
    a.set_db_status_text("Datos en este equipo".into());
    a.set_db_status_detail("".into());
    a.set_clientes_list(clientes_falsos());
    a.set_form_error_titulo("".into());
    a.set_form_error_general("".into());
    a.set_show_solicitar_permiso(false);
    a.set_show_colaboracion_modal(false);
    a.set_colaboracion_alertas(ModelRc::default());
    a.set_show_compartir_revision(false);
    a.set_show_conceder_permiso_modal(false);
    a.set_show_historial_fases_modal(false);
    a.set_show_confirmar_fase_modal(false);
    a.set_show_explorador_carpeta(false);
    a.set_explorador_modo_destino(false);
    a.set_explorador_creando_carpeta(false);
    a.set_explorador_nueva_carpeta_nombre("".into());
    a.set_papel_trabajo_mostrar(false);
    a.set_corp02_mostrar(false);
    a.set_corp02_tiene_membrete(false);
    a.set_corp02_usar_membrete(true);
    a.set_escritos_mostrar(false);
    a.set_escritos_tiene_membrete(false);
    a.set_escritos_usar_membrete(true);
    a.set_corp01_mostrar(false);
    a.set_corp03_mostrar(false);
    a.set_seguimiento_mostrar(false);
    a.set_cal_active_tab(0);
    a.set_cal_holiday_catalog_year(2026);
    a.set_cal_holiday_catalog_count(0);
    a.set_cal_holiday_search_text("".into());
    a.set_cal_holidays_list(ModelRc::default());
    a.set_cal_total_holidays_count(0);
    a.set_plazos_mostrar(false);
    a.set_show_edit_cliente_modal(false);
    a.set_edit_cliente_membrete_tiene(false);
    a.set_edit_cliente_membrete_cargando(false);
    a.set_edit_cliente_membrete_preparando(false);
    a.set_edit_cliente_membrete_imagen(slint::Image::default());
    a.set_edit_cliente_membrete_avisos(ModelRc::default());
    a.set_edit_cliente_membrete_error("".into());
    a.set_doc_mostrar(false);
    a.set_doc_subtitulo("".into());
    a.set_doc_tab(0);
    a.set_doc_solo_lectura(false);
    a.set_doc_dueno_nombre("".into());
    a.set_doc_cargando(false);
    a.set_doc_count_revision(0);
    a.set_doc_count_cliente(0);
    a.set_doc_tipos_opciones(ModelRc::default());
    a.set_doc_tipo_seleccionado(0);
    a.set_doc_lista(ModelRc::default());
    a.set_doc_aviso("".into());
    a.set_doc_error("".into());
    a.set_doc_resultados(ModelRc::default());
    a.set_doc_confirmar_quitar_clave("".into());
    a.set_doc_confirmar_quitar_nombre("".into());
    a.set_doc_cambiar_clave("".into());
    a.set_doc_cambiar_nombre("".into());
    a.set_doc_cambiar_tipo_idx(0);
    a.set_doc_confirmar_grande_visible(false);
    a.set_doc_confirmar_grande_texto("".into());
    a.set_papel_trabajo_sdi_sumar(false);
    a.set_mov_mostrar(false);
    a.set_mov_sdi_sumar(false);
    a.set_mov_editar_abierto(false);
    a.set_mov_editar_sumar(false);
    a.set_mov_personas_abierto(false);
    a.set_mov_personas(ModelRc::default());
    a.set_mov_personas_filtro("".into());
    a.set_mov_personas_total(0);
    a.set_mov_personas_marcadas(0);
    a.set_mov_personas_modo(0);
    a.set_mov_personas_monto("".into());
    a.set_mov_personas_aviso("".into());
    a.set_mov_confirmar_guardar(false);
    a.set_selected_revision_id("".into());
    a.set_show_asig_asistente(false);
    a.set_nominas_view_files(ModelRc::default());
    a.set_nominas_view_files_count(0);
    a.set_nominas_show_percepciones(false);
    a.set_nominas_percepciones_empleado("".into());
    a.set_nominas_percepciones_periodo("".into());
    a.set_nominas_percepciones_total_str("$0.00".into());
    a.set_nominas_percepciones_detalle(ModelRc::default());
    a.set_nominas_show_edit_modal(false);
    a.set_nominas_edit_id_nomina("".into());
    a.set_nominas_edit_empleado("".into());
    a.set_nominas_edit_periodo("".into());
    a.set_nominas_edit_dias_original_str("".into());
    a.set_nominas_edit_dias_input("".into());
    a.set_nominas_edit_conceptos(ModelRc::default());
    a.set_nominas_edit_total_str("$0.00".into());
    a.set_nominas_edit_is_baja(false);
    a.set_nominas_edit_baja_warning("".into());
    a.set_nominas_show_copy_modal(false);
    a.set_nominas_copy_id_empleado("".into());
    a.set_nominas_copy_empleado("".into());
    a.set_nominas_copy_templates_list(ModelRc::default());
    a.set_nominas_copy_template_labels(ModelRc::default());
    a.set_nominas_copy_selected_template_idx(0);
    a.set_nominas_copy_target_mes_idx(0);
    a.set_nominas_copy_target_anio("2026".into());
    a.set_nominas_copy_dias_original_str("".into());
    a.set_nominas_copy_dias_input("".into());
    a.set_nominas_copy_conceptos(ModelRc::default());
    a.set_nominas_copy_total_str("$0.00".into());
    a.set_nominas_show_faltantes_modal(false);
    a.set_nominas_faltantes_list(ModelRc::default());
    a.set_nominas_faltantes_count(0);
    a.set_nominas_faltantes_selected_count(0);
    a.set_nominas_faltantes_all_selected(false);
    a.set_nominas_faltantes_search("".into());
    a.set_nominas_faltantes_status_msg("".into());
    a.set_permiso_noti_visible(false);
    a.set_reporte_tab_idx(0);
    a.set_reporte_liquidaciones_access_allowed(false);
    a.set_reporte_filter_solo_discrepancias(false);
    a.set_reporte_discrepancias_count(0);
    a.set_reporte_selected_count(0);
    a.set_reporte_total_filtered(0);
    a.set_reporte_liquidaciones_list(ModelRc::new(VecModel::from(Vec::<ReporteLiquidacionRow>::new())));
    a.set_asig_filas(ModelRc::new(VecModel::from(Vec::<AsigEmpleadoFila>::new())));
    a.set_asig_detalle(ModelRc::new(VecModel::from(Vec::<AsigCelda>::new())));
    a.set_asig_empleado_sel_id("".into());
    a.set_asig_empleado_sel_nombre("".into());
    a.set_show_reporte_export_sua_modal(false);
    a.set_reporte_sua_obras(ModelRc::default());
    a.set_reporte_sua_selected_count(0);
    a.set_reporte_sua_total_empleados_filtrados(0);
    a.set_show_reporte_edit_modal(false);
    a.set_reporte_edit_row_id("".into());
    a.set_reporte_edit_worker_name("".into());
    a.set_reporte_edit_periodo("".into());
    a.set_reporte_edit_dias_cedula_val("".into());
    a.set_reporte_edit_lic_info("0".into());
    a.set_reporte_edit_inc_info("0".into());
    a.set_reporte_edit_aus_info("0".into());
    a.set_reporte_edit_total_disponibles(0);
    a.set_reporte_edit_dias_asignados_sum(0);
    a.set_reporte_edit_dias_restantes(0);
    a.set_reporte_edit_selected_count(0);
    a.set_reporte_edit_has_errors(false);
    a.set_reporte_edit_alert_show(false);
    a.set_reporte_edit_alert_text("".into());
    a.set_reporte_edit_obras_list(ModelRc::default());
    a.set_reporte_edit_selected_obras(ModelRc::default());
    a.set_show_reporte_add_obra_modal(false);
    a.set_reporte_add_row_id("".into());
    a.set_reporte_add_worker_name("".into());
    a.set_reporte_add_periodo("".into());
    a.set_reporte_add_dias_cedula(0);
    a.set_reporte_add_dias_used(0);
    a.set_reporte_add_dias_available(0);
    a.set_reporte_add_selected_obra_id("".into());
    a.set_reporte_add_selected_obra_label("".into());
    a.set_reporte_add_search_query("".into());
    a.set_reporte_add_dropdown_open(false);
    a.set_reporte_add_filtered_obras(ModelRc::default());
    a.set_reporte_add_dias_obra_val("".into());
    a.set_reporte_add_obra_vigencia_info("".into());
    a.set_reporte_add_alert_show(false);
    a.set_reporte_add_alert_text("".into());
    a.set_show_reporte_batch_edit_modal(false);
    a.set_reporte_batch_edit_workers(ModelRc::default());
    a.set_reporte_batch_edit_worker_count(0);
    a.set_reporte_batch_edit_obras_multiselect(ModelRc::default());
    a.set_reporte_batch_edit_selected_obras_count(0);
    a.set_reporte_batch_edit_multi_obra_enabled(false);
    a.set_reporte_batch_edit_change_dias_cedula(false);
    a.set_reporte_batch_edit_change_dias_obra(false);
    a.set_reporte_batch_edit_dias_cedula_val("".into());
    a.set_reporte_batch_edit_dias_obra_val("".into());
    a.set_reporte_batch_edit_alert_show(false);
    a.set_reporte_batch_edit_alert_text("".into());
    a.set_show_reporte_sort_modal(false);
    a.set_reporte_sort_by_obra(false);
    a.set_reporte_sort_obra_asc(true);
    a.set_reporte_sort_by_anio(false);
    a.set_reporte_sort_anio_asc(true);
    a.set_reporte_sort_by_mes(false);
    a.set_reporte_sort_mes_asc(true);
    a.set_reporte_sort_by_rfc(false);
    a.set_reporte_sort_rfc_asc(true);
    a.set_reporte_active_sort_count(0);
    a.set_show_reporte_emp_modal(false);
    a.set_reporte_filtro_modo_general(true);
    a.set_reporte_filtro_coinciden(0);
    a.set_reporte_filtro_aviso("".into());
    a.set_reporte_filtro_busqueda_emp("".into());
    a.set_reporte_filtro_anios(ModelRc::default());
    a.set_reporte_filtro_meses(ModelRc::default());
    a.set_reporte_filtro_obras(ModelRc::default());
    a.set_reporte_filtro_emp_resultados(ModelRc::default());
    a.set_reporte_filtro_emp_seleccionados(ModelRc::default());
    a.set_show_reporte_select_obras_modal(false);
    a.set_reporte_quick_select_obras(ModelRc::default());
    a.set_show_entregable_modal(false);
    a.set_entregable_resumen("".into());
    a.set_entregable_borrador_solo_filtrada(false);
    a.set_entregable_puede_entregar(false);
    a.set_entregable_siguiente_version(1);
    a.set_entregable_puntos(ModelRc::default());
    a.set_show_entregable_historial(false);
    a.set_entregable_historial(ModelRc::default());
    a.set_selected_cliente_nombre("CONSTRUCTORA DEMO DEL NORTE SA DE CV".into());
    a.set_selected_revision_nombre("0503/CCE/2026/0220S".into());
    a.set_selected_revision_folio("".into());
    a.set_selected_rp_registro("A4455667788".into());
    a.set_show_delete_all_cedulas_modal(false);
    a.set_show_cedulas_client_mismatch_modal(false);
    a.set_cedulas_mismatch_title("".into());
    a.set_cedulas_mismatch_mensaje("".into());
    a.set_cedulas_mismatch_expected_rfc("".into());
    a.set_cedulas_mismatch_expected_rp("".into());
    a.set_cedulas_mismatch_expected_cliente("".into());
    a.set_cedulas_mismatch_items(ModelRc::default());
    a.set_show_cedulas_duplicate_modal(false);
    a.set_cedulas_duplicate_files_msg("".into());
    a.set_show_cedulas_overwrite_confirm_modal(false);
    a.set_cedulas_overwrite_confirm_msg("".into());
    a.set_cedulas_view_is_processing(false);
    a.set_cedulas_view_ocr_activo(false);
    a.set_cedulas_ocr_descargando(false);
    a.set_cedulas_view_progress_fraction(0.0);
    a.set_cedulas_view_progress_text("".into());
    a.set_progress_percentage(0.0);
    a.set_current_file_name("".into());
    a.set_processed_count(0);
    a.set_total_files_count(0);
    a.set_show_cedulas_success_modal(false);
    a.set_cedulas_success_liquidaciones_msg("".into());
    a.set_cedulas_success_obras_msg("".into());
    a.set_cedulas_success_revision_msg("".into());
    a.set_cedulas_success_empleados_msg("".into());
    a.set_cedulas_success_patronal_msg("".into());
    a.set_cedulas_success_omitidos_msg("".into());
    a.set_cedulas_success_omitidos_count(0);
    a.set_cedulas_view_files(ModelRc::default());
    a.set_cedulas_view_files_count(0);
    a.set_cedulas_view_state(0);
}

fn publicar_errores_escena(a: &AppData, e: &crate::form_errors::ErroresFormulario) {
    a.set_form_errors(crate::form_errors::modelo(e));
    a.set_form_error_titulo("Revisa los datos del formulario".into());
    a.set_form_error_general(e.resumen().into());
}

fn publicar_error_general_escena(a: &AppData, titulo: &str, detalle: &str) {
    a.set_form_errors(ModelRc::default());
    a.set_form_error_titulo(titulo.into());
    a.set_form_error_general(crate::form_errors::describir_error(detalle).into());
}

fn escena_err_festivo(a: &AppData) {
    escena_cal_festivos(a);
    a.set_cal_new_holiday_date("".into());
    a.set_cal_new_holiday_motivo("".into());
    a.set_cal_holiday_error_msg("".into());
    a.set_cal_show_add_holiday_modal(true);
    let mut e = crate::form_errors::ErroresFormulario::new();
    e.agregar("fecha", "La fecha es obligatoria.");
    e.requerido("motivo", "", "El motivo del día festivo");
    publicar_errores_escena(a, &e);
}

fn escena_err_festivo_eliminar(a: &AppData) {
    escena_cal_festivos(a);
    a.set_cal_delete_holiday_id("hol-usr-1".into());
    a.set_cal_delete_holiday_motivo("Suspensión administrativa de prueba".into());
    a.set_cal_delete_holiday_fecha("20/07/2026".into());
    a.set_cal_show_delete_holiday_modal(true);
    publicar_error_general_escena(
        a,
        "No se pudo eliminar el día festivo",
        "[08006] connection closed: no hay conexión con la base de datos.",
    );
}

fn errores_campos_cliente() -> crate::form_errors::ErroresFormulario {
    let mut e = crate::form_errors::ErroresFormulario::new();
    e.requerido("nombre", "", "El nombre del cliente o empresa");
    e.agregar(
        "rfc",
        "La fecha de constitución en el RFC ('261345') no es válida (Año: 26, Mes: 13, Día: 45).",
    );
    e.agregar(
        "curp",
        "Una empresa o persona moral no lleva CURP. Deja este campo vacío.",
    );
    e.agregar(
        "razon_social",
        "La razón social debe coincidir con el acta constitutiva registrada ante el SAT.",
    );
    e.agregar(
        "representante_legal",
        "El representante legal no debe incluir abreviaturas ni caracteres especiales.",
    );
    e.agregar(
        "tipo_persona",
        "El tipo de persona es obligatorio para validar el régimen fiscal SAT.",
    );
    e.agregar(
        "regimen",
        "El régimen fiscal SAT seleccionado no corresponde al tipo de persona.",
    );
    e
}

fn escena_err_cliente_nuevo(a: &AppData) {
    a.set_new_cliente_nombre("".into());
    a.set_new_cliente_rfc("CDN261345AB1".into());
    a.set_new_cliente_curp("PERJ800101HDFRPN09".into());
    a.set_new_cliente_razon_social("Constructora Demo".into());
    a.set_new_cliente_representante_legal("Lic. Juan Pérez #1".into());
    a.set_new_cliente_tipo_persona_val("MORAL".into());
    a.set_new_cliente_regimen_enabled(true);
    a.set_new_cliente_regimenes_combo(lista(&[
        "-- Seleccionar Régimen Fiscal --",
        "601 - General de Ley Personas Morales",
    ]));
    a.set_new_cliente_regimen_val("601 - General de Ley Personas Morales".into());
    a.set_new_cliente_rfc_status("".into());
    a.set_new_cliente_rfc_msg("".into());
    a.set_new_cliente_curp_status("".into());
    a.set_new_cliente_curp_msg("".into());
    a.set_show_new_cliente_modal(true);
    publicar_errores_escena(a, &errores_campos_cliente());
}

fn escena_err_cliente_editar(a: &AppData) {
    escena_cliente_editar_sin_membrete(a);
    a.set_edit_cliente_nombre("".into());
    a.set_edit_cliente_rfc("CPR261345AB1".into());
    a.set_edit_cliente_curp("PERJ800101HDFRPN09".into());
    a.set_edit_cliente_rfc_status("".into());
    a.set_edit_cliente_rfc_msg("".into());
    a.set_edit_cliente_curp_status("".into());
    a.set_edit_cliente_curp_msg("".into());
    publicar_errores_escena(a, &errores_campos_cliente());
}

fn escena_err_empleado(a: &AppData) {
    a.set_emp_edit_is_new(true);
    a.set_emp_edit_nombre("".into());
    a.set_emp_edit_rfc("P9RJ800101AB1".into());
    a.set_emp_edit_nss("12000010019".into());
    a.set_emp_edit_curp("PERJ800101HZZRPN09".into());
    a.set_emp_edit_rfc_status("".into());
    a.set_emp_edit_rfc_msg("".into());
    a.set_emp_edit_nss_status("".into());
    a.set_emp_edit_nss_msg("".into());
    a.set_emp_edit_curp_status("".into());
    a.set_emp_edit_curp_msg("".into());
    a.set_show_edit_empleado_panel(true);
    let mut e = crate::form_errors::ErroresFormulario::new();
    e.requerido("nombre", "", "El nombre del empleado");
    e.agregar(
        "rfc",
        "Los primeros 4 caracteres del RFC físico deben ser letras (error en posición 2: '9').",
    );
    e.agregar(
        "nss",
        "Dígito verificador de NSS inválido: el NSS '12000010019' tiene dígito '9', pero según el algoritmo IMSS le corresponde '1'.",
    );
    e.agregar(
        "curp",
        "La clave de entidad federativa 'ZZ' en la CURP (posiciones 12-13) no es válida según el catálogo de RENAPO.",
    );
    publicar_errores_escena(a, &e);
}

fn escena_err_rp(a: &AppData) {
    a.set_rp_form_is_editing(false);
    a.set_rp_form_registro("A445566".into());
    a.set_rp_form_registro_status("".into());
    a.set_rp_form_registro_msg("".into());
    a.set_rp_form_codigo_postal("6400".into());
    a.set_rp_form_prima_riesgo("18.50000".into());
    a.set_show_rp_modal(true);
    let mut e = crate::form_errors::ErroresFormulario::new();
    e.agregar(
        "registro",
        "La estructura del registro patronal no es correcta. Debe tener exactamente 11 caracteres (1 letra y 10 dígitos; se ingresaron 7).",
    );
    e.agregar(
        "codigo_postal",
        "Formato inválido: el código postal debe tener 5 dígitos.",
    );
    e.agregar(
        "prima",
        "La prima de riesgo debe estar entre 0.5 y 15 (% anual).",
    );
    publicar_errores_escena(a, &e);
}

fn escena_err_obra(a: &AppData) {
    a.set_revision_solo_lectura(false);
    a.set_obra_form_is_editing(false);
    a.set_obra_form_numero("C1234".into());
    a.set_obra_form_numero_status("".into());
    a.set_obra_form_numero_msg("".into());
    a.set_obra_form_fecha_inicio("31/02/2026".into());
    a.set_obra_form_fecha_fin("01/01/2026".into());
    a.set_obra_form_superficie("abc".into());
    a.set_obra_form_monto("xyz".into());
    a.set_show_obra_modal(true);
    let mut e = crate::form_errors::ErroresFormulario::new();
    e.agregar(
        "numero",
        "Formato inválido: La estructura del registro de obra no es correcta. El folio SIROC debe iniciar con 'C' y tener 7 u 8 dígitos (ej. C1234567; se ingresaron 5 caracteres).",
    );
    e.agregar("clase", "Selecciona una clase de obra válida (pública o privada).");
    e.agregar(
        "tipo_obra",
        "El tipo de obra es demasiado largo para el registro ante el IMSS.",
    );
    e.agregar(
        "ubicacion",
        "Revisa la ubicación: indica calle, número, colonia y municipio de la obra.",
    );
    e.agregar("fecha_inicio", "Formato inválido: usa DD/MM/AAAA.");
    e.agregar(
        "fecha_fin",
        "La fecha final no puede ser anterior a la fecha de inicio.",
    );
    e.agregar(
        "superficie",
        "Formato inválido: escribe los m² como número, por ejemplo 4500.00",
    );
    e.agregar(
        "monto",
        "Formato inválido: escribe el monto como número, por ejemplo 300,000.00",
    );
    e.agregar(
        "delegacion",
        "La delegación IMSS no coincide con el registro patronal seleccionado.",
    );
    e.agregar(
        "subdelegacion",
        "La subdelegación IMSS no corresponde a la delegación indicada.",
    );
    publicar_errores_escena(a, &e);
}

fn escena_err_revision(a: &AppData) {
    a.set_rev_form_nombre("".into());
    a.set_rev_form_folio("0503/CCE/2026/0220S".into());
    a.set_rev_form_fecha_entrega_imss("99/99/2026".into());
    a.set_rev_form_fecha_aprobacion_imss("99/99/2026".into());
    a.set_rev_form_fecha_entrega_rev("99/99/2026".into());
    a.set_rev_form_periodo_inicio("".into());
    a.set_rev_form_periodo_fin("01/03/2026".into());
    a.set_rev_form_pidio_prorroga(true);
    a.set_rev_form_fecha_aprobacion_prorroga("99/99/2026".into());
    a.set_show_revision_modal(true);
    let mut e = crate::form_errors::ErroresFormulario::new();
    e.requerido("nombre", "", "El nombre de la revisión");
    e.agregar(
        "folio",
        "Ya existe otra revisión con ese mismo folio en este registro patronal.",
    );
    e.agregar("concepto", "El concepto elegido ya no existe. Elige otro.");
    e.agregar("f_ent_imss", "Formato inválido: usa DD/MM/AAAA.");
    e.agregar("f_aprob_imss", "Formato inválido: usa DD/MM/AAAA.");
    e.agregar("f_ent_rev", "Formato inválido: usa DD/MM/AAAA.");
    e.agregar(
        "periodo_inicio",
        "Captura también el inicio del periodo (o deja ambos vacíos).",
    );
    e.agregar(
        "periodo_fin",
        "El fin del periodo no puede ser anterior al inicio.",
    );
    e.agregar("f_aprob_pror", "Formato inválido: usa DD/MM/AAAA.");
    publicar_errores_escena(a, &e);
}

fn escena_err_revisiones_lote(a: &AppData) {
    a.set_show_revisiones_lote_modal(true);
    let mut e = crate::form_errors::ErroresFormulario::new();
    e.requerido("gen_prefijo", "", "El prefijo del nombre");
    e.agregar(
        "gen_folio",
        "El prefijo de folio no es válido: evita caracteres especiales.",
    );
    e.agregar("gen_desde", "Formato inválido: escribe un número entero.");
    e.agregar("gen_cantidad", "Fuera de rango: debe estar entre 1 y 200.");
    publicar_errores_escena(a, &e);
}

fn escena_err_plazos(a: &AppData) {
    escena_plazos_tramite(a);
    let mut obras: Vec<PlazoObraSirocUi> = slint::Model::iter(&a.get_plazos_obras()).collect();
    if let Some(primera) = obras.first_mut() {
        primera.fecha_registro = "32/02/2026".into();
        primera.error =
            "SIROC obra OBR-100: formato inválido (usa dd/mm/aaaa o déjalo vacío para borrar)."
                .into();
    }
    a.set_plazos_obras(ModelRc::new(VecModel::from(obras)));
    let mut e = crate::form_errors::ErroresFormulario::new();
    for (campo, etiqueta) in [
        ("plazos_notif_invitacion", "Notificación de invitación"),
        ("plazos_solicitud_prorroga", "Solicitud de prórroga"),
        (
            "plazos_notif_complementaria",
            "Notificación de información complementaria",
        ),
        (
            "plazos_entrega_complementaria",
            "Entrega de información complementaria",
        ),
        (
            "plazos_notif_diferencias",
            "Notificación de oficio de diferencias",
        ),
        (
            "plazos_respuesta_diferencias",
            "Respuesta al oficio de diferencias",
        ),
        ("plazos_conclusion_imss", "Conclusión del IMSS"),
        ("plazos_notif_no_validacion", "Notificación de no validación"),
        ("plazos_entrega_retomar", "Entrega del escrito para retomar"),
    ] {
        e.agregar(
            campo,
            format!("{etiqueta}: formato inválido (usa dd/mm/aaaa o déjalo vacío para borrar)."),
        );
    }
    publicar_errores_escena(a, &e);
}

fn escena_err_seguimiento(a: &AppData) {
    escena_seguimiento_resumen(a);
    publicar_error_general_escena(
        a,
        "Base de datos no disponible",
        "No hay conexión con la base de datos local para consultar las revisiones.",
    );
}

fn escena_err_escritos(a: &AppData) {
    escena_escritos_retomar(a);
    a.set_escritos_retomar_oficio("".into());
    a.set_escritos_retomar_fecha("32/13/2026".into());
    a.set_escritos_retomar_notificacion("fecha-mala".into());
    a.set_escritos_retomar_importe("abc".into());
    let mut e = crate::form_errors::ErroresFormulario::new();
    e.requerido("escritos_retomar_oficio", "", "El número de oficio");
    e.agregar(
        "escritos_retomar_fecha",
        "Formato de fecha inválido (usa DD/MM/AAAA, DD-MM-AAAA o AAAA-MM-DD).",
    );
    e.agregar(
        "escritos_retomar_notificacion",
        "Formato de fecha inválido (usa DD/MM/AAAA, DD-MM-AAAA o AAAA-MM-DD).",
    );
    e.agregar(
        "escritos_retomar_importe",
        "Escribe un importe numérico válido, por ejemplo 12,345.67.",
    );
    publicar_errores_escena(a, &e);
}

fn escena_err_movimientos(a: &AppData) {
    preparar_movimientos_base(a);
    a.set_mov_editar_abierto(false);
    a.set_mov_sdi_input("abc".into());
    a.set_mov_guia_input("034".into());
    a.set_mov_mostrar(true);
    let mut e = crate::form_errors::ErroresFormulario::new();
    e.agregar(
        "mov_sdi_propuesto",
        "Formato inválido: escribe un número, por ejemplo 350 o 350.50.",
    );
    e.agregar("mov_guia", "La guía debe tener exactamente 5 dígitos.");
    publicar_errores_escena(a, &e);
}

fn escena_err_nom_editar(a: &AppData) {
    escena_nom_editar(a);
    a.set_nominas_edit_dias_input("abc".into());
    let mut e = crate::form_errors::ErroresFormulario::new();
    e.agregar(
        "dias",
        "Formato inválido: escribe un número, por ejemplo 15 o 7.5",
    );
    publicar_errores_escena(a, &e);
}

fn escena_err_nom_copiar(a: &AppData) {
    escena_nom_copiar(a);
    a.set_nominas_copy_target_anio("26".into());
    a.set_nominas_copy_dias_input("abc".into());
    let mut e = crate::form_errors::ErroresFormulario::new();
    e.agregar(
        "anio",
        "Formato inválido: escribe un año de 4 dígitos, por ejemplo 2025.",
    );
    e.agregar(
        "dias",
        "Formato inválido: escribe un número, por ejemplo 15 o 7.5",
    );
    publicar_errores_escena(a, &e);
}

fn escena_err_liq_agregar(a: &AppData) {
    escena_rep_agregar_obra(a);
    a.set_reporte_add_dropdown_open(false);
    a.set_reporte_add_dias_obra_val("25".into());
    let mut e = crate::form_errors::ErroresFormulario::new();
    e.agregar(
        "dias_obra",
        "La obra solo está activa 15 días en este periodo.",
    );
    publicar_errores_escena(a, &e);
}

fn escena_err_liq_lote(a: &AppData) {
    escena_rep_lote(a);
    a.set_reporte_batch_edit_change_dias_cedula(true);
    a.set_reporte_batch_edit_dias_cedula_val("35".into());
    a.set_reporte_batch_edit_change_dias_obra(true);
    a.set_reporte_batch_edit_dias_obra_val("40".into());
    let mut e = crate::form_errors::ErroresFormulario::new();
    e.agregar("dias_cedula", "Debe ser un número entero entre 1 y 31.");
    e.agregar("dias_obra", "Debe ser un número entero entre 0 y 31.");
    publicar_errores_escena(a, &e);
}

fn escena_err_liq_3(a: &AppData) {
    escena_exportar_sua(a);
    publicar_error_general_escena(
        a,
        "Falta elegir qué exportar",
        "Selecciona al menos una obra o la opción «Sin asignar» para exportar.",
    );
}

fn escena_err_nominas_4(a: &AppData) {
    escena_papel_trabajo(a);
    a.set_papel_trabajo_sdi_input("abc".into());
    a.set_papel_trabajo_factor_input("0.95".into());
    let mut e = crate::form_errors::ErroresFormulario::new();
    e.agregar(
        "sdi_propuesto",
        "Formato inválido: escribe un número, por ejemplo 350 o 350.50.",
    );
    e.agregar(
        "factor_integracion",
        "El factor de integración debe ser mayor o igual a 1.0 (por ejemplo 1.04931507).",
    );
    publicar_errores_escena(a, &e);
}

fn escena_err_duplicados(a: &AppData) {
    let par = |id_a: &str, n1: &str, id_b: &str, n2: &str, motivo: &str| ParDuplicadoUi {
        a_id: id_a.into(),
        a_nombre: n1.into(),
        a_nss: "12000010011".into(),
        a_rfc: "PELO800101AB1".into(),
        a_curp: "PELO800101HDFRPN09".into(),
        a_liq: 12,
        a_nom: 24,
        b_id: id_b.into(),
        b_nombre: n2.into(),
        b_nss: "12000010029".into(),
        b_rfc: "".into(),
        b_curp: "PELO800101HDFRPN09".into(),
        b_liq: 1,
        b_nom: 0,
        motivo: motivo.into(),
    };
    a.set_duplicados_cliente_nombre("Constructora Demo del Norte SA de CV".into());
    a.set_duplicados_cargando(false);
    a.set_duplicados_items(ModelRc::new(VecModel::from(vec![
        par("a1", "PÉREZ LÓPEZ JUAN CARLOS", "b1", "PERES LOPEZ JUAN CARLOS", "Misma CURP"),
        par("a2", "RUIZ GÓMEZ ANA SOFÍA", "b2", "GÓMEZ RUIZ ANA SOFÍA", "Mismo nombre"),
    ])));
    a.set_show_duplicados_modal(true);
    publicar_error_general_escena(
        a,
        "No se pudieron unir los empleados",
        "[23505] duplicate key value violates unique constraint \"uq_empleados_nss\"",
    );
}

fn escena_err_carga(a: &AppData) {
    escena_carga_adv_ocr(a);
    publicar_error_general_escena(
        a,
        "Revisa antes de cargar",
        "Hay 2 corrección(es) con un valor inválido (marcadas en rojo). Corrígelas, o elige «Dejar como viene» o «Usar sugerido».",
    );
}

fn sin_preparar(_a: &AppData) {}

fn escena_permisos_solicitudes(a: &AppData) {
    a.set_permisos_vista_pestana(0);
}

fn escena_permisos_otorgados(a: &AppData) {
    a.set_permisos_vista_pestana(1);
}

fn escena_permisos_recibidos(a: &AppData) {
    a.set_permisos_vista_pestana(2);
}

fn escena_modal_solicitar(a: &AppData) {
    a.set_solicitud_tipo(0);
    a.set_solicitud_obra_indice(2);
    a.set_solicitud_motivo(
        "Necesito editar los días de la obra C1229501 de enero a marzo porque la bitácora de obra se corrigió \
         con el residente; el cambio afecta la cédula de febrero."
            .into(),
    );
    a.set_show_solicitar_permiso(true);
}

/// Papel de trabajo con la casilla de las hojas I, O y Q marcada: explicación y avisos arriba.
fn escena_papel_trabajo_ioq(a: &AppData) {
    escena_papel_trabajo(a);
    a.set_papel_trabajo_incluir_ioq(true);
}

fn escena_papel_trabajo(a: &AppData) {
    a.set_papel_trabajo_subtitulo("CONSTRUCTORA DE PRUEBA SA DE CV · 0000/PRU/2026/0001 · 01/06/2026 AL 13/11/2026".into());
    a.set_papel_trabajo_sdi_input("350".into());
    a.set_papel_trabajo_dias_cedula_str("321".into());
    a.set_papel_trabajo_dias_nomina_str("300".into());
    a.set_papel_trabajo_base_pagada_str("$93,906.00".into());
    a.set_papel_trabajo_nomina_obra_str("$89,494.80".into());
    a.set_papel_trabajo_nomina_integrada_str("$93,908.24".into());
    a.set_papel_trabajo_diferencia_salario_str("$12,024.66".into());
    a.set_papel_trabajo_base_omitida_str("$12,026.90".into());
    a.set_papel_trabajo_sdi_necesario_str("$330.01".into());
    a.set_papel_trabajo_otras_percepciones_str("$975.80".into());
    a.set_papel_trabajo_avisos(lista(&["Las nóminas cubren 300 días y las cédulas 321: revisa los faltantes antes de usar la base omitida."]));
    a.set_papel_trabajo_incluir_ioq(false);
    a.set_papel_trabajo_avisos_ioq(lista(&["Hoja O sin leyenda (queda en blanco para llenarla) porque la nómina incluye: Prima de vacaciones a tiempo."]));
    a.set_papel_trabajo_mostrar(true);
}

fn preparar_corp02_base(a: &AppData) {
    a.set_corp02_subtitulo("EMPRESA DE PRUEBA SA DE CV · 0000/CCE/2026/0001 · 01/06/2025 AL 13/11/2025".into());
    a.set_corp02_meses(ModelRc::new(VecModel::from(vec![
        Corp02MesFila {
            mes: "jun-25".into(),
            imss_cuotas: "$250.00".into(),
            imss_act: "$12.00".into(),
            imss_rec: "$80.00".into(),
            imss_total: "$342.00".into(),
            rcv_cuotas: "$200.00".into(),
            rcv_act: "$10.00".into(),
            rcv_rec: "$60.00".into(),
            rcv_total: "$270.00".into(),
            gran_total: "$612.00".into(),
            es_total: false,
        },
        Corp02MesFila {
            mes: "jul-25".into(),
            imss_cuotas: "$260.00".into(),
            imss_act: "$11.50".into(),
            imss_rec: "$75.00".into(),
            imss_total: "$346.50".into(),
            rcv_cuotas: "$0.00".into(),
            rcv_act: "$0.00".into(),
            rcv_rec: "$0.00".into(),
            rcv_total: "$0.00".into(),
            gran_total: "$346.50".into(),
            es_total: false,
        },
        Corp02MesFila {
            mes: "TOTAL".into(),
            imss_cuotas: "$510.00".into(),
            imss_act: "$23.50".into(),
            imss_rec: "$155.00".into(),
            imss_total: "$688.50".into(),
            rcv_cuotas: "$200.00".into(),
            rcv_act: "$10.00".into(),
            rcv_rec: "$60.00".into(),
            rcv_total: "$270.00".into(),
            gran_total: "$958.50".into(),
            es_total: true,
        },
    ])));
    a.set_corp02_base_guarderias_str("$4,500.00".into());
    a.set_corp02_base_omitida_str("$4,499.20".into());
    a.set_corp02_diferencia_base_str("$0.80".into());
    a.set_corp02_sdi_nota("Con SDI recordado: $350.00".into());
    a.set_corp02_avisos(lista(&[
        "Meses del periodo sin archivo de diferencias: ago 2025, sep 2025.",
    ]));
    a.set_corp02_omitidos(lista(&[
        "duplicado.pdf: repetido",
        "nota.pdf: El archivo «nota.pdf» no es un «RESUMEN DE DIFERENCIAS» del SUA.",
    ]));
    a.set_corp02_omitidos_expandidos(false);

    a.set_corp02_razon_social("EMPRESA DE PRUEBA SA DE CV".into());
    a.set_corp02_folio("0000/CCE/2026/0001".into());
    a.set_corp02_registro("A0000000101".into());
    a.set_corp02_rfc("ABC010101AB1".into());
    a.set_corp02_curp("".into());
    a.set_corp02_subdelegacion("SALTILLO".into());
    a.set_corp02_periodo("01/06/2025 AL 13/11/2025".into());
    a.set_corp02_representante("REPRESENTANTE DE PRUEBA".into());
    a.set_corp02_fiscal_calle("CALLE PRUEBA".into());
    a.set_corp02_fiscal_num_ext("126".into());
    a.set_corp02_fiscal_num_int("".into());
    a.set_corp02_fiscal_colonia("CENTRO".into());
    a.set_corp02_fiscal_municipio("SALTILLO".into());
    a.set_corp02_fiscal_localidad("SALTILLO".into());
    a.set_corp02_fiscal_entidad("COAHUILA".into());
    a.set_corp02_fiscal_cp("25000".into());
    a.set_corp02_telefono("8440000000".into());
    a.set_corp02_correo("correo@ejemplo.com".into());
    a.set_corp02_espontanea(true);
    a.set_corp02_trabajadores("2".into());
    a.set_corp02_obras_opciones(lista(&["OBRA-001 · SIROC", "OBRA-002 · SIROC"]));
    a.set_corp02_obra_idx(0);
    a.set_corp02_centro_calle("AV. INDUSTRIAL".into());
    a.set_corp02_centro_num_ext("300".into());
    a.set_corp02_centro_num_int("101".into());
    a.set_corp02_centro_colonia("ZONA INDUSTRIAL".into());
    a.set_corp02_centro_municipio("RAMOS ARIZPE".into());
    a.set_corp02_centro_localidad("RAMOS ARIZPE".into());
    a.set_corp02_centro_entidad("COAHUILA".into());
    a.set_corp02_centro_cp("25900".into());
    a.set_corp02_lugar("SALTILLO, COAHUILA".into());
    a.set_corp02_fecha("07/12/2026".into());
    a.set_corp02_multa_imss("$1,250.00".into());
    a.set_corp02_multa_rcv("".into());
    a.set_corp02_observaciones("Se anexa comprobante de pago de las diferencias de junio a noviembre.".into());
}

/// Con una revisión abierta salen todos los botones del encabezado: deben caber sin encimarse.
fn escena_nominas_revision(a: &AppData) {
    a.set_selected_revision_id("r0".into());
}

const CONCEPTO_LARGO_NOM_PRUEBA: &str =
    "PREMIO POR ASISTENCIA Y PUNTUALIDAD DEL PERIODO DE PRUEBA";

fn conceptos_editables_nom_prueba() -> Vec<NominaEditableConceptoItem> {
    vec![
        NominaEditableConceptoItem {
            id_detalle: "det-demo-1".into(),
            id_concepto: "con-demo-1".into(),
            clave: "001".into(),
            concepto: "SUELDOS Y SALARIOS".into(),
            importe_original: 8500.0,
            importe_original_str: "$8,500.00".into(),
            importe_actual_str: "$8,500.00".into(),
        },
        NominaEditableConceptoItem {
            id_detalle: "det-demo-2".into(),
            id_concepto: "con-demo-2".into(),
            clave: "038".into(),
            concepto: CONCEPTO_LARGO_NOM_PRUEBA.into(),
            importe_original: 1250.5,
            importe_original_str: "$1,250.50".into(),
            importe_actual_str: "$1,250.50".into(),
        },
        NominaEditableConceptoItem {
            id_detalle: "det-demo-3".into(),
            id_concepto: "con-demo-3".into(),
            clave: "049".into(),
            concepto: "VALES DE DESPENSA MENSUAL".into(),
            importe_original: 900.0,
            importe_original_str: "$900.00".into(),
            importe_actual_str: "$900.00".into(),
        },
    ]
}

fn faltantes_nom_prueba() -> Vec<NominaFaltanteItem> {
    vec![
        NominaFaltanteItem {
            id_empleado: "emp-f-1".into(),
            nombre_trabajador: "RAMIREZ SOTO FERNANDO DE JESUS".into(),
            nss: "12000010011".into(),
            rfc: "RASF900101AA1".into(),
            mes_periodo: "JUNIO".into(),
            anio_periodo: 2026,
            periodo_str: "JUNIO / 2026".into(),
            dias_cedula_str: "30".into(),
            dias_nomina_str: "15".into(),
            dias_faltantes: 15.0,
            dias_faltantes_str: "15".into(),
            clave: "ALTA".into(),
            is_baja: false,
            tiene_plantilla: true,
            template_label: "MAYO / 2026 (15 días - $10,650.50) · PLANTILLA QUINCENAL OBRA ETAPA DOS".into(),
            id_template: "nom-t-1".into(),
            template_dias_str: "15".into(),
            selected: true,
        },
        NominaFaltanteItem {
            id_empleado: "emp-f-2".into(),
            nombre_trabajador: "TORRES VALDEZ MARIA ELENA".into(),
            nss: "12000020022".into(),
            rfc: "TOVM880202BB2".into(),
            mes_periodo: "JULIO".into(),
            anio_periodo: 2026,
            periodo_str: "JULIO / 2026".into(),
            dias_cedula_str: "31".into(),
            dias_nomina_str: "0".into(),
            dias_faltantes: 31.0,
            dias_faltantes_str: "31".into(),
            clave: "REING".into(),
            is_baja: false,
            tiene_plantilla: true,
            template_label: "JUNIO / 2026 (15 días - $9,420.00) · PLANTILLA BASE GENERAL DE PRUEBA".into(),
            id_template: "nom-t-2".into(),
            template_dias_str: "15".into(),
            selected: false,
        },
        NominaFaltanteItem {
            id_empleado: "emp-f-3".into(),
            nombre_trabajador: "GONZALEZ RIOS HECTOR MANUEL".into(),
            nss: "12000030033".into(),
            rfc: "GORH850303CC3".into(),
            mes_periodo: "JULIO".into(),
            anio_periodo: 2026,
            periodo_str: "JULIO / 2026".into(),
            dias_cedula_str: "10".into(),
            dias_nomina_str: "0".into(),
            dias_faltantes: 10.0,
            dias_faltantes_str: "10".into(),
            clave: "BAJA".into(),
            is_baja: true,
            tiene_plantilla: true,
            template_label: "JUNIO / 2026 (15 días - $8,150.00)".into(),
            id_template: "nom-t-3".into(),
            template_dias_str: "15".into(),
            selected: false,
        },
        NominaFaltanteItem {
            id_empleado: "emp-f-4".into(),
            nombre_trabajador: "MENDEZ CRUZ PATRICIA GUADALUPE".into(),
            nss: "12000040044".into(),
            rfc: "MECP920404DD4".into(),
            mes_periodo: "AGOSTO".into(),
            anio_periodo: 2026,
            periodo_str: "AGOSTO / 2026".into(),
            dias_cedula_str: "31".into(),
            dias_nomina_str: "16".into(),
            dias_faltantes: 15.0,
            dias_faltantes_str: "15".into(),
            clave: "ALTA".into(),
            is_baja: false,
            tiene_plantilla: false,
            template_label: "Sin plantilla previa disponible".into(),
            id_template: "".into(),
            template_dias_str: "".into(),
            selected: false,
        },
    ]
}

fn escena_nom_editar(a: &AppData) {
    a.set_selected_revision_id("r0".into());
    a.set_nominas_edit_id_nomina("nom-demo-01".into());
    a.set_nominas_edit_empleado("PEREZ MENDOZA CARLOS ALBERTO (PRUEBA)".into());
    a.set_nominas_edit_periodo("ABRIL / 2026".into());
    a.set_nominas_edit_dias_original_str("15".into());
    a.set_nominas_edit_dias_input("15".into());
    a.set_nominas_edit_conceptos(ModelRc::new(VecModel::from(conceptos_editables_nom_prueba())));
    a.set_nominas_edit_total_str("$10,650.50".into());
    a.set_nominas_edit_is_baja(false);
    a.set_nominas_edit_baja_warning("".into());
    a.set_nominas_show_edit_modal(true);
}

fn escena_nom_copiar(a: &AppData) {
    a.set_selected_revision_id("r0".into());
    let templates = vec![
        NominaTemplateOptionItem {
            id_nomina: "nom-demo-01".into(),
            label: "ABRIL / 2026 (15 días - $10,650.50) · QUINCENAL OBRA NORTE".into(),
            dias: 15.0,
            dias_str: "15".into(),
        },
        NominaTemplateOptionItem {
            id_nomina: "nom-demo-02".into(),
            label: "MARZO / 2026 (15 días - $10,650.50)".into(),
            dias: 15.0,
            dias_str: "15".into(),
        },
    ];
    let labels: Vec<SharedString> = templates.iter().map(|t| t.label.clone()).collect();
    a.set_nominas_copy_id_empleado("emp-demo-01".into());
    a.set_nominas_copy_empleado("PEREZ MENDOZA CARLOS ALBERTO (PRUEBA)".into());
    a.set_nominas_copy_templates_list(ModelRc::new(VecModel::from(templates)));
    a.set_nominas_copy_template_labels(ModelRc::new(VecModel::from(labels)));
    a.set_nominas_copy_selected_template_idx(0);
    a.set_nominas_copy_target_mes_idx(3);
    a.set_nominas_copy_target_anio("2026".into());
    a.set_nominas_copy_dias_original_str("15".into());
    a.set_nominas_copy_dias_input("15".into());
    a.set_nominas_copy_conceptos(ModelRc::new(VecModel::from(conceptos_editables_nom_prueba())));
    a.set_nominas_copy_total_str("$10,650.50".into());
    a.set_nominas_show_copy_modal(true);
}

fn escena_nom_percepciones(a: &AppData) {
    a.set_selected_revision_id("r0".into());
    let detalle = vec![
        NominaPercepcionItem {
            clave: "001".into(),
            concepto: "SUELDOS Y SALARIOS".into(),
            tipo_sat: "001".into(),
            importe_str: "$8,500.00".into(),
            gravado_str: "$8,500.00".into(),
            exento_str: "$0.00".into(),
        },
        NominaPercepcionItem {
            clave: "038".into(),
            concepto: CONCEPTO_LARGO_NOM_PRUEBA.into(),
            tipo_sat: "038".into(),
            importe_str: "$1,250.50".into(),
            gravado_str: "$1,250.50".into(),
            exento_str: "$0.00".into(),
        },
        NominaPercepcionItem {
            clave: "049".into(),
            concepto: "VALES DE DESPENSA MENSUAL".into(),
            tipo_sat: "029".into(),
            importe_str: "$900.00".into(),
            gravado_str: "$0.00".into(),
            exento_str: "$900.00".into(),
        },
    ];
    a.set_nominas_percepciones_empleado("PEREZ MENDOZA CARLOS ALBERTO (PRUEBA)".into());
    a.set_nominas_percepciones_periodo("ABRIL / 2026".into());
    a.set_nominas_percepciones_detalle(ModelRc::new(VecModel::from(detalle)));
    a.set_nominas_percepciones_total_str("$10,650.50".into());
    a.set_nominas_show_percepciones(true);
}

fn escena_nom_faltantes(a: &AppData) {
    a.set_selected_revision_id("r0".into());
    let lista_faltantes = faltantes_nom_prueba();
    let total = lista_faltantes.len() as i32;
    let seleccionadas = lista_faltantes.iter().filter(|f| f.selected).count() as i32;
    a.set_nominas_faltantes_list(ModelRc::new(VecModel::from(lista_faltantes)));
    a.set_nominas_faltantes_count(total);
    a.set_nominas_faltantes_selected_count(seleccionadas);
    a.set_nominas_faltantes_all_selected(false);
    a.set_nominas_faltantes_status_msg("4 trabajador-mes con días de obra sin nómina.".into());
    a.set_nominas_show_faltantes_modal(true);
}

fn escena_corp02_cuotas(a: &AppData) {
    preparar_corp02_base(a);
    a.set_corp02_paso(0);
    a.set_corp02_mostrar(true);
}

/// Recién abierta, sin archivos ni SDI propuesto: la tabla y los recuadros no deben estirarse.
fn escena_corp02_vacio(a: &AppData) {
    preparar_corp02_base(a);
    a.set_corp02_meses(ModelRc::default());
    a.set_corp02_avisos(ModelRc::default());
    a.set_corp02_omitidos(ModelRc::default());
    a.set_corp02_base_guarderias_str("$0.00".into());
    a.set_corp02_base_omitida_str("—".into());
    a.set_corp02_diferencia_base_str("—".into());
    a.set_corp02_sdi_nota("Captura el SDI propuesto en «Papel de trabajo» para calcularla".into());
    a.set_corp02_paso(0);
    a.set_corp02_mostrar(true);
}

fn escena_corp02_errores(a: &AppData) {
    escena_corp02_datos(a);
    let mut e = crate::form_errors::ErroresFormulario::new();
    e.requerido("corp02_fiscal_colonia", "", "La colonia del domicilio fiscal");
    e.requerido("corp02_lugar", "", "El lugar");
    a.set_form_errors(crate::form_errors::modelo(&e));
    a.set_form_error_titulo("Revisa los datos del formulario".into());
    a.set_form_error_general(e.resumen().into());
}

fn escena_corp02_datos(a: &AppData) {
    preparar_corp02_base(a);
    a.set_corp02_paso(1);
    a.set_corp02_mostrar(true);
}

fn datos_corp01_largo() -> crate::corp01::DatosCorp01 {
    crate::corp01::DatosCorp01 {
        subdelegacion: "TORREÓN".into(),
        razon_social: "CONSTRUCTORA E INMOBILIARIA DEL NORTE DE COAHUILA SA DE CV".into(),
        folio: "".into(),
        registro: "A0000000101".into(),
        curp: "".into(),
        rfc: "CIN010101AB1".into(),
        fiscal: crate::corp02::Domicilio {
            calle: "PROLONGACIÓN BOULEVARD DE LOS CONSTITUYENTES ORIENTE".into(),
            num_ext: "1260".into(),
            num_int: "PISO 3".into(),
            colonia: "AMPLIACIÓN RESIDENCIAL LAS PALMAS".into(),
            municipio: "TORREÓN".into(),
            localidad: "TORREÓN".into(),
            entidad: "NUEVO LEÓN".into(),
            cp: "64000".into(),
        },
        telefono: "8710000000".into(),
        correo: "contacto.fiscal@ejemplo-constructora.com".into(),
        subdelegacion_fiscal: "TORREÓN".into(),
        espontanea: false,
        fecha_oficio: chrono::NaiveDate::from_ymd_opt(2026, 12, 10),
        periodo_inicio: chrono::NaiveDate::from_ymd_opt(2025, 1, 5),
        periodo_fin: chrono::NaiveDate::from_ymd_opt(2025, 11, 13),
        trabajadores: 14,
        centro: crate::corp02::Domicilio {
            calle: "CARRETERA ANTIGUA A SAN PEDRO KM 4".into(),
            num_ext: "S/N".into(),
            num_int: "B".into(),
            colonia: "PARQUE INDUSTRIAL LAGUNA NORTE".into(),
            municipio: "RAMOS ARIZPE".into(),
            localidad: "RAMOS ARIZPE".into(),
            entidad: "COAHUILA".into(),
            cp: "25900".into(),
        },
        actividad: "EDIFICACIÓN DE VIVIENDA, NAVES INDUSTRIALES Y OBRA CIVIL EN GENERAL".into(),
        clase: "CLASE V".into(),
        fraccion: "412".into(),
        prima: "7.58875".into(),
        representante: "MARÍA JOSÉ PEÑA GÜEMES".into(),
        lugar: "TORREÓN, COAHUILA".into(),
        fecha: chrono::NaiveDate::from_ymd_opt(2026, 12, 23),
    }
}

fn preparar_corp01_base(a: &AppData) {
    let d = datos_corp01_largo();
    a.set_corp01_subtitulo("CONSTRUCTORA E INMOBILIARIA DEL NORTE DE COAHUILA SA DE CV · 05/01/2025 AL 13/11/2025".into());
    a.set_corp01_avisos(ModelRc::new(VecModel::from(
        d.avisos("COAHUILA", "0503")
            .into_iter()
            .map(Into::into)
            .collect::<Vec<SharedString>>(),
    )));
    a.set_corp01_ajustados(ModelRc::default());
    a.set_corp01_preview_cargando(false);
    a.set_corp01_preview_error("".into());
    a.set_corp01_razon_social(d.razon_social.into());
    a.set_corp01_folio(d.folio.into());
    a.set_corp01_registro(d.registro.into());
    a.set_corp01_rfc(d.rfc.into());
    a.set_corp01_curp(d.curp.into());
    a.set_corp01_subdelegacion(d.subdelegacion.into());
    a.set_corp01_periodo("05/01/2025 AL 13/11/2025".into());
    a.set_corp01_representante(d.representante.into());
    a.set_corp01_fiscal_calle(d.fiscal.calle.into());
    a.set_corp01_fiscal_num_ext(d.fiscal.num_ext.into());
    a.set_corp01_fiscal_num_int(d.fiscal.num_int.into());
    a.set_corp01_fiscal_colonia(d.fiscal.colonia.into());
    a.set_corp01_fiscal_municipio(d.fiscal.municipio.into());
    a.set_corp01_fiscal_localidad(d.fiscal.localidad.into());
    a.set_corp01_fiscal_entidad(d.fiscal.entidad.into());
    a.set_corp01_fiscal_cp(d.fiscal.cp.into());
    a.set_corp01_telefono(d.telefono.clone().into());
    a.set_corp01_correo(d.correo.into());
    a.set_corp01_despacho_telefono(d.telefono.into());
    a.set_corp01_despacho_correo("despacho@ejemplo.com".into());
    a.set_corp01_subdelegacion_fiscal(d.subdelegacion_fiscal.into());
    a.set_corp01_espontanea(d.espontanea);
    a.set_corp01_fecha_oficio("10/12/2026".into());
    a.set_corp01_trabajadores(d.trabajadores.to_string().into());
    a.set_corp01_obras_opciones(lista(&["OBRA-001 · EDIFICACIÓN", "OBRA-002 · URBANIZACIÓN"]));
    a.set_corp01_obra_idx(0);
    a.set_corp01_centro_calle(d.centro.calle.into());
    a.set_corp01_centro_num_ext(d.centro.num_ext.into());
    a.set_corp01_centro_num_int(d.centro.num_int.into());
    a.set_corp01_centro_colonia(d.centro.colonia.into());
    a.set_corp01_centro_municipio(d.centro.municipio.into());
    a.set_corp01_centro_localidad(d.centro.localidad.into());
    a.set_corp01_centro_entidad(d.centro.entidad.into());
    a.set_corp01_centro_cp(d.centro.cp.into());
    a.set_corp01_actividad(d.actividad.into());
    a.set_corp01_clase(d.clase.into());
    a.set_corp01_fraccion(d.fraccion.into());
    a.set_corp01_prima(d.prima.into());
    a.set_corp01_lugar(d.lugar.into());
    a.set_corp01_fecha("23/12/2026".into());
    a.set_corp01_tiene_membrete(false);
    a.set_corp01_usar_membrete(true);
}

fn escena_corp01_datos(a: &AppData) {
    preparar_corp01_base(a);
    a.set_corp01_paso(0);
    a.set_corp01_mostrar(true);
}

fn escena_corp01_errores(a: &AppData) {
    escena_corp01_datos(a);
    let mut e = crate::form_errors::ErroresFormulario::new();
    e.requerido("corp01_fiscal_colonia", "", "La colonia del domicilio fiscal");
    e.agregar(
        "corp01_fecha_oficio",
        "La fecha de recepción del oficio no puede ser posterior a la fecha de la solicitud.",
    );
    e.requerido("corp01_prima", "", "La prima");
    a.set_form_errors(crate::form_errors::modelo(&e));
    a.set_form_error_titulo("Revisa los datos del formulario".into());
    a.set_form_error_general(e.resumen().into());
}

fn escena_corp01_vista_previa(a: &AppData) {
    preparar_corp01_base(a);
    let datos = datos_corp01_largo();
    let pdf = crate::corp01_pdf::generar(&datos).expect("genera PDF CORP-01");
    let (w, h, rgba) = crate::corp01_pdf::vista_previa(&pdf.bytes, 1.5).expect("renderiza vista previa CORP-01");
    let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&rgba, w, h);
    a.set_corp01_preview_imagen(slint::Image::from_rgba8(buf));
    a.set_corp01_preview_ancho(w as i32);
    a.set_corp01_preview_alto(h as i32);
    a.set_corp01_ajustados(ModelRc::new(VecModel::from(
        pdf.ajustados.into_iter().map(Into::into).collect::<Vec<SharedString>>(),
    )));
    a.set_corp01_paso(1);
    a.set_corp01_mostrar(true);
}

fn escena_corp01_membrete(a: &AppData) {
    escena_corp01_datos(a);
    a.set_corp01_tiene_membrete(true);
    a.set_corp01_usar_membrete(true);
}

fn preparar_editar_cliente_base(a: &AppData) {
    a.set_edit_cliente_id("00000000-0000-0000-0000-000000000001".into());
    a.set_edit_cliente_nombre("CONSTRUCTORA DE PRUEBA".into());
    a.set_edit_cliente_razon_social("CONSTRUCTORA DE PRUEBA SA DE CV".into());
    a.set_edit_cliente_representante_legal("REPRESENTANTE DE PRUEBA".into());
    a.set_edit_cliente_rfc("CPR010101AB1".into());
    a.set_edit_cliente_curp("".into());
    a.set_edit_cliente_tipo_persona_val("MORAL".into());
    a.set_edit_cliente_regimen_enabled(true);
    a.set_regimenes_fiscales_combo(lista(&[
        "-- Seleccionar Régimen Fiscal --",
        "601 - General de Ley Personas Morales",
    ]));
    a.set_edit_cliente_regimen_val("601 - General de Ley Personas Morales".into());
    a.set_edit_cliente_rfc_status("valid".into());
    a.set_edit_cliente_rfc_msg("RFC Moral válido (12 posiciones)".into());
    a.set_edit_cliente_curp_status("".into());
    a.set_edit_cliente_curp_msg("".into());
    a.set_show_edit_cliente_modal(true);
}

fn escena_cliente_editar_sin_membrete(a: &AppData) {
    preparar_editar_cliente_base(a);
    a.set_edit_cliente_membrete_tiene(false);
    a.set_edit_cliente_membrete_cargando(false);
    a.set_edit_cliente_membrete_avisos(ModelRc::default());
    a.set_edit_cliente_membrete_error("".into());
}

fn escena_cliente_editar_con_membrete(a: &AppData) {
    preparar_editar_cliente_base(a);
    // Genera un encabezado sintético en memoria (barra azul y franja gris) para la captura.
    let (w, h) = (440u32, 96u32);
    let mut img = image::RgbaImage::from_pixel(w, h, image::Rgba([255, 255, 255, 255]));
    for y in 16..80 {
        for x in 18..82 {
            img.put_pixel(x, y, image::Rgba([30, 58, 138, 255]));
        }
    }
    for y in 28..42 {
        for x in 102..410 {
            img.put_pixel(x, y, image::Rgba([15, 23, 42, 255]));
        }
    }
    for y in 52..62 {
        for x in 102..300 {
            img.put_pixel(x, y, image::Rgba([100, 116, 139, 255]));
        }
    }
    let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(img.as_raw(), w, h);
    a.set_edit_cliente_membrete_imagen(slint::Image::from_rgba8(buf));
    a.set_edit_cliente_membrete_tiene(true);
    a.set_edit_cliente_membrete_cargando(false);
    a.set_edit_cliente_membrete_avisos(lista(&[crate::membrete::AVISO_IMAGEN_CHICA]));
    a.set_edit_cliente_membrete_error("".into());
}

fn escena_corp02_membrete(a: &AppData) {
    escena_corp02_datos(a);
    a.set_corp02_tiene_membrete(true);
    a.set_corp02_usar_membrete(true);
}

fn preparar_escritos_base(a: &AppData) {
    a.set_escritos_subtitulo("EMPRESA DE PRUEBA SA DE CV · 0000/PRU/2026/0042".into());
    a.set_escritos_razon_social("EMPRESA DE PRUEBA SA DE CV".into());
    a.set_escritos_registro("A0000000101".into());
    a.set_escritos_folio("0000/PRU/2026/0042".into());
    a.set_escritos_subdelegacion("SALTILLO".into());
    a.set_escritos_domicilio("CALLE PRUEBA #126, Col. CENTRO, en SALTILLO, COAHUILA, C.P. 25000".into());
    a.set_escritos_tiene_membrete(true);
    a.set_escritos_usar_membrete(true);
}

fn escena_escritos_complementaria(a: &AppData) {
    use crate::escritos_revision::{
        aviso_para_documento, es_documento_critico, EstadoDocumento, DOCUMENTOS_COMPLEMENTARIA,
    };
    preparar_escritos_base(a);
    let filas: Vec<EscritoDocumentoFila> = DOCUMENTOS_COMPLEMENTARIA
        .iter()
        .enumerate()
        .map(|(i, nombre)| {
            let estado = match i {
                0 | 5 => EstadoDocumento::Impreso,
                1 => EstadoDocumento::NoSeManeja,
                2 | 7 | 10 | 11 => EstadoDocumento::Digital,
                _ => EstadoDocumento::NoSeRequirio,
            };
            EscritoDocumentoFila {
                nombre: (*nombre).into(),
                estado_idx: estado.indice(),
                es_critico: es_documento_critico(i),
                aviso: aviso_para_documento(i, estado).unwrap_or("").into(),
            }
        })
        .collect();
    a.set_escritos_tab(0);
    a.set_escritos_documentos(ModelRc::new(VecModel::from(filas)));
    a.set_escritos_otro_doc("Carta aclaratoria de obra".into());
    a.set_escritos_otro_estado(EstadoDocumento::Impreso.indice());
    a.set_escritos_mostrar(true);
}

fn escena_escritos_retomar(a: &AppData) {
    preparar_escritos_base(a);
    a.set_escritos_tab(1);
    a.set_escritos_retomar_oficio("0503/CORR/2026/0012".into());
    a.set_escritos_retomar_fecha("15/10/2026".into());
    a.set_escritos_retomar_notificacion("20/10/2026".into());
    a.set_escritos_retomar_importe("14,820.50".into());
    let fecha = |a, m, d| chrono::NaiveDate::from_ymd_opt(a, m, d).unwrap();
    a.set_escritos_retomar_plazo(
        crate::escritos_revision::aviso_plazo_retomar(fecha(2026, 10, 20), fecha(2026, 12, 28))
            .unwrap_or_default()
            .into(),
    );
    a.set_escritos_mostrar(true);
}

fn escena_corp03_datos(a: &AppData) {
    a.set_corp03_subtitulo("CONSTRUCTORA DEMO DEL NORTE SA DE CV · 0503/CCE/2026/0220S".into());
    a.set_corp03_razon_social("CONSTRUCTORA DEMO DEL NORTE SA DE CV".into());
    a.set_corp03_registro("A0000000101".into());
    a.set_corp03_rfc("XAXX010101000".into());
    a.set_corp03_folio("0503/CCE/2026/0220S".into());
    a.set_corp03_domicilio(
        "AVENIDA DE LOS INSURGENTES NORTE 12345 INT. 4B, COLONIA PARQUE INDUSTRIAL, SALTILLO, COAHUILA, C.P. 25000".into(),
    );
    a.set_corp03_representante("MARÍA FERNANDA GÓMEZ RUIZ DE LA PEÑA".into());
    a.set_corp03_telefono("844 000 00 00".into());
    a.set_corp03_correo("despacho@ejemplo.com".into());
    a.set_corp03_motivo("RECOPILACIÓN DE INFORMACIÓN".into());
    a.set_corp03_lugar("SALTILLO, COAHUILA".into());
    a.set_corp03_fecha("28/12/2026".into());
    a.set_corp03_avisos(lista(&[
        "El plazo de 40 días hábiles venció el 11/12/2026; la prórroga se pide antes de que venza",
        "Solo se permite una prórroga por corrección",
    ]));
    a.set_corp03_mostrar(true);
}

fn escena_corp03_errores(a: &AppData) {
    escena_corp03_datos(a);
    a.set_corp03_telefono("".into());
    a.set_corp03_motivo("".into());
    let mut e = crate::form_errors::ErroresFormulario::new();
    e.requerido("corp03_telefono", "", "El teléfono");
    e.requerido("corp03_motivo", "", "El motivo de la prórroga");
    a.set_form_errors(crate::form_errors::modelo(&e));
    a.set_form_error_titulo("Revisa los datos del formulario".into());
    a.set_form_error_general(e.resumen().into());
}

fn escena_plazos_tramite(a: &AppData) {
    use std::collections::BTreeMap;
    let f = |y, m, d| chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap();
    let rev = crate::plazos_tramite::FechasRevision {
        fecha_entrega_imss: Some(f(2026, 1, 15)),
        fecha_aprobacion_imss: Some(f(2026, 2, 10)),
        fecha_entrega_revision: Some(f(2026, 4, 15)),
        pidio_prorroga: true,
        fecha_aprobacion_prorroga: None,
        espontanea: true,
    };
    let guardados = crate::plazos_tramite::PlazosGuardados {
        notificacion_invitacion: Some(f(2026, 1, 5)),
        solicitud_prorroga: Some(f(2026, 3, 20)),
        notificacion_complementaria: Some(f(2026, 9, 7)),
        entrega_complementaria: Some(f(2026, 9, 25)),
        notificacion_oficio_diferencias: Some(f(2026, 10, 1)),
        respuesta_oficio_diferencias: Some(f(2026, 10, 15)),
        conclusion_imss: Some(f(2026, 11, 10)),
        notificacion_no_validacion: Some(f(2026, 10, 20)),
        entrega_escrito_retomar: None,
        registro_siroc: BTreeMap::from([
            ("ob-1".into(), f(2026, 2, 9)),
            ("ob-2".into(), f(2026, 3, 25)),
        ]),
    };
    let obras = vec![
        crate::plazos_tramite::ObraPlazo {
            id: "ob-1".into(),
            numero: "OBR-100".into(),
            fecha_inicio: Some(f(2026, 1, 30)),
            fecha_fin: Some(f(2026, 6, 30)),
        },
        crate::plazos_tramite::ObraPlazo {
            id: "ob-2".into(),
            numero: "OBR-200".into(),
            fecha_inicio: Some(f(2026, 3, 2)),
            fecha_fin: Some(f(2026, 3, 20)),
        },
    ];
    let inhabiles = std::collections::HashSet::from([f(2026, 2, 2), f(2026, 9, 16)]);
    let hoy = f(2026, 12, 28);
    let plazos = crate::plazos_tramite::calcular_plazos(&rev, &guardados, &inhabiles, hoy);
    let siroc = crate::plazos_tramite::evaluar_siroc(&obras, &guardados.registro_siroc, &inhabiles, hoy);

    let filas_ui: Vec<PlazoFilaUi> = plazos
        .into_iter()
        .map(|p| PlazoFilaUi {
            titulo: p.titulo.into(),
            regla: p.regla.into(),
            fundamento: p.fundamento.into(),
            desde: p.desde.map(|d| d.format("%d/%m/%Y").to_string()).unwrap_or_else(|| "—".into()).into(),
            vence: p.vence.map(|d| d.format("%d/%m/%Y").to_string()).unwrap_or_else(|| "—".into()).into(),
            cumplido: p.cumplido.map(|d| d.format("%d/%m/%Y").to_string()).unwrap_or_else(|| "—".into()).into(),
            estado_texto: p.estado.etiqueta().into(),
            estado_color: p.estado.codigo_color().into(),
            nota: p.nota.into(),
        })
        .collect();
    let obras_ui: Vec<PlazoObraSirocUi> = siroc
        .iter()
        .map(|ev| PlazoObraSirocUi {
            id_obra: ev.id_obra.clone().into(),
            numero: ev.numero.clone().into(),
            fecha_inicio: ev.fecha_inicio.map(|d| d.format("%d/%m/%Y").to_string()).unwrap_or_else(|| "—".into()).into(),
            fecha_fin: ev.fecha_fin.map(|d| d.format("%d/%m/%Y").to_string()).unwrap_or_else(|| "—".into()).into(),
            fecha_registro: ev.fecha_registro.map(|d| d.format("%d/%m/%Y").to_string()).unwrap_or_default().into(),
            vence: ev.vence.map(|d| d.format("%d/%m/%Y").to_string()).unwrap_or_else(|| "—".into()).into(),
            estado_texto: ev.estado.etiqueta().into(),
            estado_color: ev.estado.codigo_color().into(),
            aviso: ev.aviso.clone().unwrap_or_default().into(),
            aviso_posterior_fin: ev.aviso_posterior_fin.clone().unwrap_or_default().into(),
            error: "".into(),
        })
        .collect();
    let mut avisos = crate::plazos_tramite::validar_fechas(&rev, &guardados, &obras, &inhabiles, hoy);
    for ev in &siroc {
        if let Some(av) = &ev.aviso {
            avisos.push(av.clone());
        }
        if let Some(af) = &ev.aviso_posterior_fin {
            avisos.push(af.clone());
        }
    }

    a.set_plazos_subtitulo("CONSTRUCTORA DEMO DEL NORTE SA DE CV · 0503/CCE/2026/0220S".into());
    a.set_plazos_solo_lectura(false);
    a.set_plazos_dueno_nombre("".into());
    a.set_plazos_notif_invitacion("05/01/2026".into());
    a.set_plazos_solicitud_prorroga("20/03/2026".into());
    a.set_plazos_notif_complementaria("07/09/2026".into());
    a.set_plazos_entrega_complementaria("25/09/2026".into());
    a.set_plazos_notif_diferencias("01/10/2026".into());
    a.set_plazos_respuesta_diferencias("15/10/2026".into());
    a.set_plazos_conclusion_imss("10/11/2026".into());
    a.set_plazos_notif_no_validacion("20/10/2026".into());
    a.set_plazos_entrega_retomar("".into());
    a.set_plazos_filas(ModelRc::new(VecModel::from(filas_ui)));
    a.set_plazos_obras(ModelRc::new(VecModel::from(obras_ui)));
    let avisos_ui: Vec<SharedString> = avisos.into_iter().map(Into::into).collect();
    a.set_plazos_avisos(ModelRc::new(VecModel::from(avisos_ui)));
    a.set_plazos_mostrar(true);
}

fn escena_seguimiento_vacio(a: &AppData) {
    a.set_seguimiento_archivo("".into());
    a.set_seguimiento_resumen(ModelRc::default());
    a.set_seguimiento_mostrar(true);
}

fn escena_seguimiento_resumen(a: &AppData) {
    a.set_seguimiento_archivo("SEGUIMIENTO OBRAS CONSTRUCTORA DEMO DEL NORTE 2026 (copia de trabajo).xlsx".into());
    a.set_seguimiento_resumen(lista(&[
        "148 renglones leídos",
        "12 celdas vacías completadas",
        "3 revisiones agregadas",
        "9 datos por revisar",
        "No se copian las otras hojas ni los comentarios de tu Excel; el original no se modificó.",
    ]));
    a.set_seguimiento_mostrar(true);
}

/// Días festivos falsos (oficiales y uno personalizado) para la escena del catálogo.
fn festivos_ejemplo_cal() -> Vec<CalendarHolidayItem> {
    let filas = [
        ("hol-ofi-1", "01/01/2026", "2026-01-01", "Jueves", "Año Nuevo", true),
        ("hol-ofi-2", "02/02/2026", "2026-02-02", "Lunes", "Día de la Constitución (primer lunes de febrero)", true),
        ("hol-ofi-3", "16/03/2026", "2026-03-16", "Lunes", "Natalicio de Benito Juárez (tercer lunes de marzo)", true),
        ("hol-ofi-4", "01/05/2026", "2026-05-01", "Viernes", "Día del Trabajo", true),
        ("hol-usr-1", "20/07/2026", "2026-07-20", "Lunes", "Suspensión administrativa de prueba", false),
        ("hol-ofi-5", "16/09/2026", "2026-09-16", "Miércoles", "Día de la Independencia", true),
        ("hol-ofi-6", "16/11/2026", "2026-11-16", "Lunes", "Revolución Mexicana (tercer lunes de noviembre)", true),
        ("hol-ofi-7", "25/12/2026", "2026-12-25", "Viernes", "Navidad", true),
    ];
    filas
        .into_iter()
        .map(|(id, fecha_str, fecha_iso, dia_semana, motivo, es_sistema)| CalendarHolidayItem {
            id: id.into(),
            fecha_str: fecha_str.into(),
            fecha_iso: fecha_iso.into(),
            dia_semana: dia_semana.into(),
            motivo: motivo.into(),
            es_sistema,
        })
        .collect()
}

fn escena_cal_festivos(a: &AppData) {
    let festivos = festivos_ejemplo_cal();
    let total = festivos.len() as i32;
    a.set_cal_active_tab(1);
    a.set_cal_holiday_catalog_year(2026);
    a.set_cal_holiday_catalog_count(total);
    a.set_cal_total_holidays_count(total);
    a.set_cal_holiday_search_text("".into());
    a.set_cal_holidays_list(ModelRc::new(VecModel::from(festivos)));
}

fn preparar_documentos_base(a: &AppData) {
    a.set_doc_subtitulo("CONSTRUCTORA DEMO DEL NORTE SA DE CV · 0503/CCE/2026/0220S".into());
    a.set_doc_tab(0);
    a.set_doc_cargando(false);
    a.set_doc_tipos_opciones(lista(&[
        "Solicitud",
        "Aceptación",
        "Movimientos",
        "Prórroga",
        "Entrega",
        "Complementaria",
        "Conclusión",
        "Otros",
    ]));
    a.set_doc_tipo_seleccionado(0);
    a.set_doc_count_cliente(2);
    a.set_doc_mostrar(true);
}

fn docs_falsos_revision() -> Vec<DocumentoUi> {
    vec![
        DocumentoUi {
            clave: "DOCUMENTOS/00000000-0000-0000-0000-000000000001/Solicitud/11111111_solicitud_corp01.pdf".into(),
            nombre: "solicitud_corp01.pdf".into(),
            tipo_etiqueta: "Solicitud".into(),
            tipo_idx: 0,
            tamano: "248.3 KB".into(),
            fecha: "10/12/2026 09:15".into(),
            local_present: true,
        },
        DocumentoUi {
            clave: "DOCUMENTOS/00000000-0000-0000-0000-000000000001/Aceptacion/22222222_oficio_aceptacion.pdf".into(),
            nombre: "oficio_aceptacion.pdf".into(),
            tipo_etiqueta: "Aceptación".into(),
            tipo_idx: 1,
            tamano: "1.2 MB".into(),
            fecha: "12/12/2026 11:40".into(),
            local_present: true,
        },
        DocumentoUi {
            clave: "DOCUMENTOS/00000000-0000-0000-0000-000000000001/Movimientos/33333333_MOV_IMSS_ASC_2026".into(),
            nombre: "MOV_IMSS_ASC_2026".into(),
            tipo_etiqueta: "Movimientos".into(),
            tipo_idx: 2,
            tamano: "4.6 KB".into(),
            fecha: "14/12/2026 16:05".into(),
            local_present: true,
        },
        DocumentoUi {
            clave: "DOCUMENTOS/00000000-0000-0000-0000-000000000001/Prorroga/44444444_largo.pdf".into(),
            nombre: "acuse_solicitud_prorroga_extraordinaria_construccion_etapa_dos_edificio_corporativo_norte_saltillo_coahuila.pdf".into(),
            tipo_etiqueta: "Prórroga".into(),
            tipo_idx: 3,
            tamano: "512.0 KB".into(),
            fecha: "16/12/2026 13:20".into(),
            local_present: false,
        },
        DocumentoUi {
            clave: "DOCUMENTOS/00000000-0000-0000-0000-000000000001/Entrega/55555555_corp02_firmado.pdf".into(),
            nombre: "corp02_firmado.pdf".into(),
            tipo_etiqueta: "Entrega".into(),
            tipo_idx: 4,
            tamano: "3.4 MB".into(),
            fecha: "20/12/2026 17:50".into(),
            local_present: true,
        },
        DocumentoUi {
            clave: "DOCUMENTOS/00000000-0000-0000-0000-000000000001/Conclusion/66666666_oficio_conclusion.pdf".into(),
            nombre: "oficio_conclusion.pdf".into(),
            tipo_etiqueta: "Conclusión".into(),
            tipo_idx: 6,
            tamano: "890.1 KB".into(),
            fecha: "23/12/2026 10:30".into(),
            local_present: true,
        },
    ]
}

fn escena_documentos_revision(a: &AppData) {
    preparar_documentos_base(a);
    let docs = docs_falsos_revision();
    a.set_doc_count_revision(docs.len() as i32);
    a.set_doc_lista(ModelRc::new(VecModel::from(docs)));
    a.set_doc_solo_lectura(false);
}

fn escena_documentos_vacio(a: &AppData) {
    preparar_documentos_base(a);
    a.set_doc_count_revision(0);
    a.set_doc_lista(ModelRc::default());
    a.set_doc_solo_lectura(false);
}

fn escena_documentos_quitar(a: &AppData) {
    escena_documentos_revision(a);
    a.set_doc_confirmar_quitar_clave(
        "DOCUMENTOS/00000000-0000-0000-0000-000000000001/Aceptacion/22222222_oficio_aceptacion.pdf".into(),
    );
    a.set_doc_confirmar_quitar_nombre("oficio_aceptacion.pdf".into());
}

fn escena_documentos_solo_lectura(a: &AppData) {
    escena_documentos_revision(a);
    a.set_doc_solo_lectura(true);
    a.set_doc_dueno_nombre("Ana Patricia Ruiz Gómez".into());
}

fn escena_documentos_control(a: &AppData) {
    escena_documentos_revision(a);
    let etapa = |nombre: &str| ItemControlUi { encabezado: true, nombre: nombre.into(), ..Default::default() };
    let item = |nombre: &str, caso: bool, archivo: &str, estado: i32| ItemControlUi {
        id: nombre.into(),
        nombre: nombre.into(),
        nota: if caso { "En su caso" } else { "" }.into(),
        archivo: archivo.into(),
        estado,
        automatico: estado == 1,
        ..Default::default()
    };
    a.set_doc_control_lista(ModelRc::new(VecModel::from(vec![
        etapa("1. Solicitud (CORP-01)"),
        item("Solicitud CORP-01", false, "solicitud_corp01.pdf", 1),
        item("Tarjeta de identificación patronal", false, "", 0),
        item("Aviso de cambio de domicilio", true, "", 3),
        etapa("3. Entrega (CORP-02)"),
        item(
            "Comprobante de pago de las diferencias",
            false,
            "comprobante_de_pago_de_diferencias_corporativo_norte_saltillo_coahuila_diciembre_2026_firmado_y_sellado.pdf",
            1,
        ),
        item("Balanza de comprobación", false, "", 2),
        etapa("4. Documentos de construcción"),
        item("Análisis de costo horario de maquinaria", true, "", 0),
        item("Explosión de insumos", false, "", 2),
        item("Planos", true, "", 3),
        item("Estimaciones", false, "", 0),
    ])));
    a.set_doc_control_resumen("2 listos · 3 pendientes · 2 no se tienen · 2 no aplican".into());
    a.set_doc_tab(2);
}

fn escena_documentos_control_lectura(a: &AppData) {
    escena_documentos_control(a);
    a.set_doc_solo_lectura(true);
    a.set_doc_dueno_nombre("Ana Patricia Ruiz Gómez".into());
}

fn escena_clientes_preparando(a: &AppData) {
    a.set_db_connected(false);
    a.set_db_preparando(true);
    a.set_db_status_text("Preparando base…".into());
    a.set_db_status_detail(
        "Se están descargando los datos. Esto puede tardar unos minutos la primera vez.".into(),
    );
    a.set_clientes_list(ModelRc::default());
}

fn escena_alertas_una(a: &AppData) {
    a.set_colaboracion_pestana(0);
    a.set_colaboracion_alertas(ModelRc::new(VecModel::from(vec![AlertaUi {
        id: "al0".into(),
        tipo: "CAMBIO_RECHAZADO".into(),
        resumen: "Un cambio se rechazó: no tienes permiso vigente sobre la revisión.".into(),
        revision: "REVISIÓN DE PRUEBA".into(),
        fecha: "24/12/2026 15:41".into(),
        ..Default::default()
    }])));
    a.set_show_colaboracion_modal(true);
}

fn preparar_movimientos_base(a: &AppData) {
    a.set_mov_subtitulo("EMPRESA DE PRUEBA SA DE CV · 0000/PRU/2026/0101 · 01/05/2026 AL 30/06/2026".into());
    a.set_mov_sdi_input("350.00".into());
    a.set_mov_guia_input("03405".into());
    a.set_mov_ajustar(true);
    a.set_mov_base_objetivo_str("$5,529.27".into());
    a.set_mov_base_resultante_str("$5,530.50".into());
    a.set_mov_base_sua_str("$5,530.00".into());
    a.set_mov_diferencia_str("+$0.73".into());
    a.set_mov_tiene_membrete(true);
    a.set_mov_usar_membrete(true);
    a.set_mov_cuadra(true);
    a.set_mov_asc_count(4);
    a.set_mov_desc_count(3);
    a.set_mov_avisos(lista(&[
        "HERNANDEZ LOPEZ SOFIA: el ascenso del 01/05/2026 coincide con un alta o reingreso; el salario puede ir en ese movimiento.",
        "Revisa la separación del nombre de «DE LA CRUZ SOTO MATEO» (paterno: DE LA CRUZ, materno: SOTO, nombres: MATEO).",
    ]));
    a.set_mov_filas(ModelRc::new(VecModel::from(vec![
        MovimientoFila {
            clave: "10000000011|ASC|2026-05-01".into(),
            nss: "10000000011".into(),
            persona: "PEREZ GOMEZ LUIS".into(),
            tipo: "ASC".into(),
            fecha: "01/05/2026".into(),
            sdi: "$350.00".into(),
            motivo: "".into(),
            incluido: true,
        },
        MovimientoFila {
            clave: "10000000022|ASC|2026-05-01".into(),
            nss: "10000000022".into(),
            persona: "HERNANDEZ LOPEZ SOFIA".into(),
            tipo: "ASC".into(),
            fecha: "01/05/2026".into(),
            sdi: "$350.00".into(),
            motivo: "".into(),
            incluido: true,
        },
        MovimientoFila {
            clave: "10000000033|ASC|2026-05-04".into(),
            nss: "10000000033".into(),
            persona: "RAMIREZ TORRES DIEGO".into(),
            tipo: "ASC".into(),
            fecha: "04/05/2026".into(),
            sdi: "$350.00".into(),
            motivo: "".into(),
            incluido: true,
        },
        MovimientoFila {
            clave: "10000000044|ASC|2026-05-10".into(),
            nss: "10000000044".into(),
            persona: "DE LA CRUZ SOTO MATEO".into(),
            tipo: "ASC".into(),
            fecha: "10/05/2026".into(),
            sdi: "$365.00".into(),
            motivo: "Ajuste para cuadrar la base.".into(),
            incluido: true,
        },
        MovimientoFila {
            clave: "10000000011|DESC|2026-06-01".into(),
            nss: "10000000011".into(),
            persona: "PEREZ GOMEZ LUIS".into(),
            tipo: "DESC".into(),
            fecha: "01/06/2026".into(),
            sdi: "$305.40".into(),
            motivo: "".into(),
            incluido: true,
        },
        MovimientoFila {
            clave: "10000000022|DESC|2026-06-01".into(),
            nss: "10000000022".into(),
            persona: "HERNANDEZ LOPEZ SOFIA".into(),
            tipo: "DESC".into(),
            fecha: "01/06/2026".into(),
            sdi: "$305.40".into(),
            motivo: "".into(),
            incluido: true,
        },
        MovimientoFila {
            clave: "10000000033|DESC|2026-06-15".into(),
            nss: "10000000033".into(),
            persona: "RAMIREZ TORRES DIEGO".into(),
            tipo: "DESC".into(),
            fecha: "15/06/2026".into(),
            sdi: "$305.40".into(),
            motivo: "".into(),
            incluido: true,
        },
        MovimientoFila {
            clave: "10000000044|DESC|2026-06-16".into(),
            nss: "10000000044".into(),
            persona: "DE LA CRUZ SOTO MATEO".into(),
            tipo: "DESC".into(),
            fecha: "16/06/2026".into(),
            sdi: "$305.40".into(),
            motivo: "El 16/06/2026 empieza en obra C9000002 de la revisión 0000/PRU/2026/0102: el IMSS probablemente rechace este descenso.".into(),
            incluido: false,
        },
    ])));
    a.set_mov_sin_movimientos(ModelRc::new(VecModel::from(vec![
        MovimientoSinPersona {
            nss: "10000000055".into(),
            persona: "MENDOZA RUIZ CLARA".into(),
            sdi_propuesto: "$310.00".into(),
            detalle: "SDI propuesto menor o igual al cotizado ($320.00).".into(),
        },
    ])));
    a.set_mov_editar_abierto(false);
    a.set_mov_confirmar_guardar(false);
}

fn escena_movimientos(a: &AppData) {
    preparar_movimientos_base(a);
    a.set_mov_mostrar(true);
}

fn escena_movimientos_pocos(a: &AppData) {
    a.set_mov_subtitulo("CONSTRUCTORA DE PRUEBA NORTE SA DE CV · 0000/PRU/2026/0202 · 01/07/2026 AL 31/08/2026".into());
    a.set_mov_sdi_input("340.00".into());
    a.set_mov_guia_input("03405".into());
    a.set_mov_ajustar(true);
    a.set_mov_base_objetivo_str("$2,450.00".into());
    a.set_mov_base_resultante_str("$2,450.00".into());
    a.set_mov_base_sua_str("$2,450.00".into());
    a.set_mov_diferencia_str("$0.00".into());
    a.set_mov_tiene_membrete(false);
    a.set_mov_cuadra(true);
    a.set_mov_asc_count(3);
    a.set_mov_desc_count(2);
    a.set_mov_avisos(lista(&[]));
    a.set_mov_filas(ModelRc::new(VecModel::from(vec![
        MovimientoFila {
            clave: "20000000011|ASC|2026-07-01".into(),
            nss: "20000000011".into(),
            persona: "ALVAREZ CAMPOS EMILIO".into(),
            tipo: "ASC".into(),
            fecha: "01/07/2026".into(),
            sdi: "$340.00".into(),
            motivo: "".into(),
            incluido: true,
        },
        MovimientoFila {
            clave: "20000000022|ASC|2026-07-01".into(),
            nss: "20000000022".into(),
            persona: "NAVARRO SOLIS ELENA".into(),
            tipo: "ASC".into(),
            fecha: "01/07/2026".into(),
            sdi: "$340.00".into(),
            motivo: "".into(),
            incluido: true,
        },
        MovimientoFila {
            clave: "20000000011|DESC|2026-07-20".into(),
            nss: "20000000011".into(),
            persona: "ALVAREZ CAMPOS EMILIO".into(),
            tipo: "DESC".into(),
            fecha: "20/07/2026".into(),
            sdi: "$305.40".into(),
            motivo: "".into(),
            incluido: true,
        },
        MovimientoFila {
            clave: "20000000011|ASC|2026-08-03".into(),
            nss: "20000000011".into(),
            persona: "ALVAREZ CAMPOS EMILIO".into(),
            tipo: "ASC".into(),
            fecha: "03/08/2026".into(),
            sdi: "$345.00".into(),
            motivo: "Ajuste para cuadrar la base.".into(),
            incluido: true,
        },
        MovimientoFila {
            clave: "20000000022|DESC|2026-08-18".into(),
            nss: "20000000022".into(),
            persona: "NAVARRO SOLIS ELENA".into(),
            tipo: "DESC".into(),
            fecha: "18/08/2026".into(),
            sdi: "$305.40".into(),
            motivo: "".into(),
            incluido: true,
        },
    ])));
    a.set_mov_sin_movimientos(ModelRc::new(VecModel::from(Vec::<MovimientoSinPersona>::new())));
    a.set_mov_editar_abierto(false);
    a.set_mov_confirmar_guardar(false);
    a.set_mov_mostrar(true);
}

fn escena_movimientos_editar(a: &AppData) {
    preparar_movimientos_base(a);
    a.set_mov_editar_nss("10000000044".into());
    a.set_mov_editar_paterno("DE LA CRUZ".into());
    a.set_mov_editar_materno("SOTO".into());
    a.set_mov_editar_nombres("".into());
    a.set_mov_editar_sdi_propio("365.00".into());
    a.set_mov_editar_abierto(true);
    let mut e = crate::form_errors::ErroresFormulario::new();
    e.agregar("mov_edit_nombres", "Los nombres son obligatorios.");
    a.set_form_errors(crate::form_errors::modelo(&e));
    a.set_form_error_titulo("Revisa los datos de la persona".into());
    a.set_form_error_general(e.resumen().into());
    a.set_mov_mostrar(true);
}

fn escena_movimientos_sumar(a: &AppData) {
    preparar_movimientos_base(a);
    a.set_mov_sdi_sumar(true);
    a.set_mov_sdi_input("100.00".into());
    a.set_mov_mostrar(true);
}

fn escena_movimientos_personas(a: &AppData) {
    preparar_movimientos_base(a);
    a.set_mov_sdi_sumar(true);
    a.set_mov_sdi_input("50.00".into());
    a.set_mov_personas(ModelRc::new(VecModel::from(vec![
        MovimientoPersonaSdi {
            nss: "10000000011".into(),
            persona: "PEREZ GOMEZ LUIS".into(),
            sdi_cotizado: "$257.37".into(),
            propuesta: "+$100.00".into(),
            sdi_resultante: "$357.37".into(),
            marcada: true,
            propia: true,
        },
        MovimientoPersonaSdi {
            nss: "10000000022".into(),
            persona: "HERNANDEZ LOPEZ SOFIA".into(),
            sdi_cotizado: "$257.37 a $280.00".into(),
            propuesta: "+$100.00".into(),
            sdi_resultante: "$357.37 a $380.00".into(),
            marcada: true,
            propia: true,
        },
        MovimientoPersonaSdi {
            nss: "10000000033".into(),
            persona: "RAMIREZ TORRES DIEGO".into(),
            sdi_cotizado: "$290.00".into(),
            propuesta: "Fijo $400.00".into(),
            sdi_resultante: "$400.00".into(),
            marcada: false,
            propia: true,
        },
        MovimientoPersonaSdi {
            nss: "10000000044".into(),
            persona: "DE LA CRUZ SOTO MATEO".into(),
            sdi_cotizado: "$265.10".into(),
            propuesta: "+$50.00 (general)".into(),
            sdi_resultante: "$315.10".into(),
            marcada: true,
            propia: false,
        },
        MovimientoPersonaSdi {
            nss: "10000000055".into(),
            persona: "MENDOZA RUIZ CLARA".into(),
            sdi_cotizado: "$270.00".into(),
            propuesta: "+$50.00 (general)".into(),
            sdi_resultante: "$320.00".into(),
            marcada: false,
            propia: false,
        },
        MovimientoPersonaSdi {
            nss: "10000000066".into(),
            persona: "VEGA CASTRO TOMAS".into(),
            sdi_cotizado: "$257.37".into(),
            propuesta: "+$50.00 (general)".into(),
            sdi_resultante: "$307.37".into(),
            marcada: false,
            propia: false,
        },
    ])));
    a.set_mov_personas_filtro("".into());
    a.set_mov_personas_total(6);
    a.set_mov_personas_marcadas(3);
    a.set_mov_personas_modo(1);
    a.set_mov_personas_monto("100.00".into());
    a.set_mov_personas_aviso("Se sumaron $100.00 al SDI de 2 personas.".into());
    a.set_mov_personas_abierto(true);
    a.set_mov_mostrar(true);
}

const ASIG_OBRA_LARGA_NUM: &str = "C0000101";
const ASIG_OBRA_LARGA_DESC: &str =
    "EDIFICACION COMERCIAL Y ESTACIONAMIENTO SUBTERRANEO DE PRUEBA ETAPA DOS";
const ASIG_OBRA_REV_FOLIO: &str = "0503/CCE/2025/0002";
const ASIG_OBRA_REV_NOMBRE: &str =
    "REVISION FICTICIA JUNIO JULIO 2025 EDIFICIO CORPORATIVO";

fn obras_escena_asig_obra() -> Vec<AsigObraTarjeta> {
    vec![
        AsigObraTarjeta {
            id_obra: "1".into(),
            numero: "C1229500".into(),
            label: "C1229500".into(),
            vigencia: "13/04/2026 – 09/09/2026".into(),
            monto: "$1,598,220.00".into(),
            empleados: 2,
            empleado_mes: 12,
            dias: 300,
            gps: "$991.72".into(),
            valor_guarderia: "$99,172.00".into(),
            limite_18: "$287,679.60".into(),
            supera_18: false,
            sin_monto: false,
            color_idx: 0,
        },
        AsigObraTarjeta {
            id_obra: "2".into(),
            numero: ASIG_OBRA_LARGA_NUM.into(),
            label: ASIG_OBRA_LARGA_DESC.into(),
            vigencia: "01/06/2025 – 31/07/2025".into(),
            monto: "$2,450,000.00".into(),
            empleados: 6,
            empleado_mes: 12,
            dias: 240,
            gps: "$1,120.50".into(),
            valor_guarderia: "$112,050.00".into(),
            limite_18: "$441,000.00".into(),
            supera_18: false,
            sin_monto: false,
            color_idx: 1,
        },
    ]
}

/// Pestaña "Asignación por obra" con dos obras (la segunda con descripción larga seleccionada)
/// y una revisión con folio y nombre largo para comprobar que los títulos bajan de renglón.
fn escena_asig_obra(a: &AppData) {
    a.set_reporte_liquidaciones_access_allowed(true);
    a.set_reporte_tab_idx(2);
    a.set_selected_revision_folio(ASIG_OBRA_REV_FOLIO.into());
    a.set_selected_revision_nombre(ASIG_OBRA_REV_NOMBRE.into());
    let tarjetas = obras_escena_asig_obra();
    let sel = &tarjetas[1];
    a.set_asig_obra_sel_id(sel.id_obra.clone());
    a.set_asig_obra_sel_titulo(format!("{} · {}", sel.numero, sel.label).into());
    a.set_asig_obra_tarjetas(ModelRc::new(VecModel::from(tarjetas)));
    let filas: Vec<AsigObraRenglon> = (0..8)
        .map(|i| AsigObraRenglon {
            id_reporte: format!("{i}").into(),
            id_empleado: format!("{i}").into(),
            nombre: NOMBRES_EMPLEADOS[i].into(),
            nss: "52017898700".into(),
            etiqueta_mes: if i % 2 == 0 { "NOV 2026".into() } else { "MAY 2026".into() },
            dias: if i % 2 == 0 { 4 } else { 15 },
            dias_cedula: 30,
            seleccionado: i == 1,
        })
        .collect();
    a.set_asig_obra_renglones(ModelRc::new(VecModel::from(filas)));
}

/// Resumen de cédulas con nombres de largos distintos: las columnas deben quedar bajo su encabezado.
fn escena_cedulas_detalle(a: &AppData) {
    a.set_show_cedulas_duplicate_modal(false);
    let filas: Vec<CedulaDetalleRow> = (0..12)
        .map(|i| CedulaDetalleRow {
            idx: i as i32,
            reg_num_str: format!("{:04}", i + 1).into(),
            mes_anio: "09 / 2026".into(),
            registro_patronal: "A4455667788".into(),
            registro_obra: if i % 2 == 0 { "SIN REGISTRO DE OBRA".into() } else { "C1229500".into() },
            nss: "52017898700".into(),
            rfc_curp: "XAXX010101000 / XAXX010101HNEXXXA4".into(),
            nombre_trabajador: NOMBRES_EMPLEADOS[i].into(),
            dias: 30,
            sdi_str: "$330.57".into(),
            cuota_patronal_str: "$1,533.36".into(),
            cuota_obrera_str: "$97.96".into(),
            total_str: "$1,631.32".into(),
        })
        .collect();
    a.set_cedulas_detalle_list(ModelRc::new(VecModel::from(filas)));
    let sumas: Vec<CedulaSumatoriaRow> = (0..6)
        .map(|i| CedulaSumatoriaRow {
            registro_patronal: "A4455667788".into(),
            razon_social: if i % 2 == 0 { "CONSTRUCTORA DEMO SA DE CV".into() } else { "CONSTRUCTORA DEMO DEL NORTE SA DE CV".into() },
            anio: "2026".into(),
            mes: "SEPTIEMBRE".into(),
            registro_obra: "SIN REGISTRO DE OBRA".into(),
            trabajadores_count: 2,
            total_dias: 60,
            cuota_patronal_str: "$3,066.72".into(),
            cuota_obrera_str: "$195.92".into(),
            total_liquidacion_str: "$3,262.64".into(),
        })
        .collect();
    a.set_cedulas_sumatorias_list(ModelRc::new(VecModel::from(sumas)));
    a.set_cedulas_periodo_rango_str("SEP 2024 – SEP 2026".into());
    a.set_cedulas_periodo_sub_str("Meses con cédula: 14".into());
    a.set_cedulas_mensuales_count(14);
    a.set_cedulas_view_state(2);
}

/// Encabezado de cédulas con cliente, revisión y folio de tamaño real.
fn escena_cedulas_encabezado(a: &AppData) {
    escena_cedulas_detalle(a);
    a.set_selected_cliente_nombre("CONSTRUCTORA EJEMPLO DEL BAJÍO SA DE CV".into());
    a.set_selected_revision_nombre("CORRECCION 2025 BIMESTRES 3 Y 4".into());
    a.set_selected_revision_folio("0503/CCE/2026/0001".into());
    a.set_selected_rp_registro("A0000000101".into());
    a.set_cedulas_view_state(2);
}

/// Vista de cédulas vacía con revisión de nombre largo, folio y RP para revisar el encabezado.
fn escena_cedulas_vacia(a: &AppData) {
    a.set_selected_cliente_nombre("CONSTRUCTORA EJEMPLO DEL BAJÍO SA DE CV".into());
    a.set_selected_revision_nombre("CORRECCIÓN INTEGRAL 2025 BIMESTRES 3 Y 4 CON NOMBRE LARGO".into());
    a.set_selected_revision_folio("0503/CCE/2026/0001-EJ".into());
    a.set_selected_rp_registro("A0000000101".into());
    a.set_cedulas_view_files(ModelRc::default());
    a.set_cedulas_view_files_count(0);
    a.set_cedulas_view_state(0);
}

/// Tabla «Archivos cargados» con nombres largos y un escaneado: las columnas deben caer bajo su encabezado.
fn escena_cedulas_archivos(a: &AppData) {
    escena_cedulas_vacia(a);
    let archivo = |nombre: &str, tipo: &str, estatus: &str, aviso: &str| crate::CedulaFileItem {
        id: nombre.into(),
        filename: nombre.into(),
        file_type: tipo.into(),
        size_str: "128 KB".into(),
        pages_detected: "12 Páginas".into(),
        status_badge: estatus.into(),
        status_is_valid: estatus == "Válido SUA",
        checksum: "8c0310fd...12a1".into(),
        has_warning: !aviso.is_empty(),
        warning_msg: aviso.into(),
    };
    let archivos = vec![
        archivo("CONSTRUCTORA EJEMPLO DEL BAJIO__A0000000101__JUNIO__2025.pdf", "PDF Vectorial IMSS", "Válido SUA", ""),
        archivo("CONSTRUCTORA EJEMPLO DEL BAJIO__A0000000101__JULIO__2025.pdf", "PDF Vectorial IMSS", "Válido SUA", ""),
        archivo("agosto.pdf", "PDF Escaneado", "Escaneado", "Se leyó con OCR: revisa los importes."),
    ];
    a.set_cedulas_view_files_count(archivos.len() as i32);
    a.set_cedulas_view_files(ModelRc::new(VecModel::from(archivos)));
}

/// Diálogo «Cédulas Guardadas y Resumen de Actualizaciones» con los cinco textos largos y tres avisos.
fn escena_cedulas_guardadas(a: &AppData) {
    escena_cedulas_detalle(a);
    a.set_selected_revision_nombre("CORRECCIÓN 2025 BIMESTRES 3 Y 4".into());
    a.set_selected_revision_folio("0503/CCE/2026/0001".into());
    a.set_selected_rp_registro("A0000000101".into());
    a.set_cedulas_success_liquidaciones_msg(
        "Se registraron 14 liquidaciones y 168 líneas de detalle con cuotas patronales y obreras en la base de datos.".into(),
    );
    a.set_cedulas_success_obras_msg(
        "Se leyeron de las cédulas 3 registro(s) de obra nuevos (quedan como 'detectados en cédula', no visibles en Registros de Obras hasta que los registres) y se crearon 28 vinculaciones de liquidaciones con obras.".into(),
    );
    a.set_cedulas_success_revision_msg(
        "Todas las liquidaciones y detalles fueron asociadas a la revisión activa: 'CORRECCIÓN 2025 BIMESTRES 3 Y 4'. No se crearon revisiones nuevas.".into(),
    );
    a.set_cedulas_success_empleados_msg(
        "Se vincularon/actualizaron 42 empleados con sus datos de afiliación y SDI.".into(),
    );
    a.set_cedulas_success_patronal_msg(
        "Se conservaron los datos del cliente y se actualizaron los datos patronales complementarios (delegación, prima de riesgo).".into(),
    );
    a.set_cedulas_success_omitidos_count(3);
    a.set_cedulas_success_omitidos_msg(
        [
            "03.26_cedula_ejemplo_obr_pat.pdf: trabajador con NSS 12345678901 omitido por dígito verificador inválido.",
            "04.26_cedula_ejemplo_obr_pat.pdf: PRUEBA EJEMPLO UNO — patronal ($1,200.00) + obrera ($80.00) no coincide con subtotal ($1,280.05).",
            "05.26_cedula_ejemplo_obr_pat.pdf: no se encontró el registro de obra 'C9999001' en el catálogo de esta revisión; se guardó sin obra.",
        ]
        .join("\n")
        .into(),
    );
    a.set_show_cedulas_success_modal(true);
}

/// Diálogo «Discrepancia en Cédulas de Cuotas» con datos ficticios largos y tres archivos distintos.
fn escena_cedulas_diferente(a: &AppData) {
    escena_cedulas_detalle(a);
    a.set_selected_cliente_nombre("CONSTRUCTORA EJEMPLO DEL BAJÍO SA DE CV".into());
    a.set_selected_cliente_rfc("CEB150320AB7".into());
    a.set_selected_rp_registro("A0000000101".into());
    a.set_cedulas_mismatch_title(
        "Las cédulas seleccionadas no corresponden a la empresa o registro patronal activo".into(),
    );
    a.set_cedulas_mismatch_mensaje(
        "Se detectaron 3 archivos con diferencias en RFC, razón social o registro patronal respecto a la revisión activa. Revisa cada archivo antes de volver a cargar."
            .into(),
    );
    a.set_cedulas_mismatch_expected_cliente("CONSTRUCTORA EJEMPLO DEL BAJÍO SA DE CV".into());
    a.set_cedulas_mismatch_expected_rfc("CEB150320AB7".into());
    a.set_cedulas_mismatch_expected_rp("A0000000101".into());
    let items = vec![
        MismatchDetailItem {
            filename: "01.26_constructora_alternativa_del_pacifico_cedula_oportuna_cuotas_obr_pat.pdf".into(),
            tipo_error: "RFC distinto".into(),
            valor_esperado: "CEB150320AB7".into(),
            valor_encontrado: "CAP180912XY9".into(),
            descripcion: "El RFC encontrado en el encabezado de la cédula corresponde a otra razón social registrada en el padrón ficticio.".into(),
        },
        MismatchDetailItem {
            filename: "02.26_constructora_ejemplo_del_bajio_registro_patronal_secundario.pdf".into(),
            tipo_error: "Registro patronal distinto".into(),
            valor_esperado: "A0000000101".into(),
            valor_encontrado: "B9999990202".into(),
            descripcion: "El archivo pertenece al mismo cliente pero a un registro patronal diferente al de esta revisión activa.".into(),
        },
        MismatchDetailItem {
            filename: "03.26_empresa_ficticia_del_norte_y_asociados_sa_de_cv_bimestre_02.pdf".into(),
            tipo_error: "Razón social distinta".into(),
            valor_esperado: "CONSTRUCTORA EJEMPLO DEL BAJÍO SA DE CV".into(),
            valor_encontrado: "EMPRESA FICTICIA DEL NORTE Y ASOCIADOS SA DE CV".into(),
            descripcion: "La denominación social leída en la cédula mensual no coincide con la empresa seleccionada en el catálogo.".into(),
        },
    ];
    a.set_cedulas_mismatch_items(ModelRc::new(VecModel::from(items)));
    a.set_show_cedulas_client_mismatch_modal(true);
}

/// Diálogo «Meses ya cargados» con lista larga de meses que requieren fusionar o reemplazar.
fn escena_cedulas_sobrescribir(a: &AppData) {
    escena_cedulas_detalle(a);
    let lineas: Vec<String> = (1..=6)
        .map(|m| {
            format!(
                "{m:02}/2026 — ya tiene {} trabajadores (archivo nuevo: {m:02}.26_constructora_ejemplo_del_bajio_cedula_complementaria_obr_pat.pdf)",
                36 + m * 3
            )
        })
        .collect();
    a.set_cedulas_overwrite_confirm_msg(lineas.join("\n").into());
    a.set_show_cedulas_overwrite_confirm_modal(true);
}

/// Diálogo «¿Borrar Todas las Cédulas?» sobre una revisión y registro patronal con nombre largo.
fn escena_cedulas_borrar_todas(a: &AppData) {
    escena_cedulas_detalle(a);
    a.set_selected_cliente_nombre("CONSTRUCTORA EJEMPLO DEL BAJÍO SA DE CV".into());
    a.set_selected_revision_nombre("CORRECCIÓN INTEGRAL 2025 BIMESTRES 3 Y 4 CON NOMBRE LARGO".into());
    a.set_selected_revision_folio("0503/CCE/2026/0001-EJ".into());
    a.set_selected_rp_registro("A0000000101".into());
    a.set_show_delete_all_cedulas_modal(true);
}

/// Capa bloqueante «Procesando Cédulas de Cuotas SUA / EMA» en modo OCR con nombre de archivo largo.
fn escena_cedulas_procesando(a: &AppData) {
    escena_cedulas_detalle(a);
    let archivo = "07.26_constructora_ejemplo_del_bajio_cedula_escaneada_cuotas_obr_pat_gbl.pdf";
    a.set_cedulas_view_ocr_activo(true);
    a.set_cedulas_ocr_descargando(false);
    a.set_total_files_count(12);
    a.set_processed_count(7);
    a.set_progress_percentage(58.0);
    a.set_cedulas_view_progress_fraction(0.58);
    a.set_current_file_name(archivo.into());
    a.set_cedulas_view_progress_text(
        format!("Reconociendo texto escaneado (OCR) en {archivo} — página 4 de 9...").into(),
    );
    a.set_cedulas_view_is_processing(true);
}

/// Modal «Exportar Archivos para SUA (IMSS)» con obras variadas, una sin asignar y un tipo largo.
fn escena_exportar_sua(a: &AppData) {
    let obras = vec![
        ReporteSuaObraItem {
            id: "ob0".into(),
            numero: "C1234500".into(),
            tipo_obra: "EDIFICACIÓN".into(),
            vigencia: "01/01/2026 – 31/12/2026".into(),
            empleados_count: 14,
            selected: true,
            creado_usuario: true,
        },
        ReporteSuaObraItem {
            id: "ob1".into(),
            numero: "C1234501".into(),
            tipo_obra: "CONSTRUCCIÓN Y REMODELACIÓN INTEGRAL DE NAVES INDUSTRIALES, BODEGAS Y PATIOS DE MANIOBRA".into(),
            vigencia: "15/02/2026 – 30/11/2026".into(),
            empleados_count: 23,
            selected: true,
            creado_usuario: true,
        },
        ReporteSuaObraItem {
            id: "ob2".into(),
            numero: "C1234502".into(),
            tipo_obra: "URBANIZACIÓN Y PAVIMENTACIÓN".into(),
            vigencia: "01/03/2026 – 31/10/2026".into(),
            empleados_count: 8,
            selected: true,
            creado_usuario: false,
        },
        ReporteSuaObraItem {
            id: "ob3".into(),
            numero: "C1234503".into(),
            tipo_obra: "INSTALACIONES ELÉCTRICAS".into(),
            vigencia: "10/04/2026 – 31/12/2026".into(),
            empleados_count: 6,
            selected: false,
            creado_usuario: true,
        },
        ReporteSuaObraItem {
            id: "ob4".into(),
            numero: "C1234504".into(),
            tipo_obra: "MANTENIMIENTO DE ESTRUCTURA".into(),
            vigencia: "01/05/2026 – 30/09/2026".into(),
            empleados_count: 5,
            selected: false,
            creado_usuario: false,
        },
        ReporteSuaObraItem {
            id: "__SIN_OBRA__".into(),
            numero: "Sin Obra".into(),
            tipo_obra: "".into(),
            vigencia: "".into(),
            empleados_count: 9,
            selected: false,
            creado_usuario: false,
        },
    ];
    a.set_reporte_sua_obras(ModelRc::new(VecModel::from(obras)));
    a.set_reporte_sua_selected_count(3);
    a.set_reporte_sua_total_empleados_filtrados(45);
    a.set_show_reporte_export_sua_modal(true);
}

/// Etiqueta larga ficticia (~92 caracteres) para probar ajuste de texto en los diálogos del reporte.
const OBRA_LARGA_REP: &str =
    "C1234501 - CONSTRUCCIÓN Y REMODELACIÓN INTEGRAL DE NAVES INDUSTRIALES, BODEGAS Y PATIOS";

/// Catálogo ficticio de 6 obras (id, número, etiqueta, vigencia, días activos).
fn obras_rep_seis() -> [(&'static str, &'static str, &'static str, &'static str, i32); 6] {
    [
        ("ob0", "C1234500", "C1234500 - EDIFICACIÓN", "01/01/2026 – 31/12/2026", 31),
        ("ob1", "C1234501", OBRA_LARGA_REP, "15/02/2026 – 30/11/2026", 28),
        ("ob2", "C1234502", "C1234502 - URBANIZACIÓN Y PAVIMENTACIÓN", "01/03/2026 – 31/10/2026", 31),
        ("ob3", "C1234503", "C1234503 - INSTALACIONES ELÉCTRICAS", "10/04/2026 – 31/12/2026", 21),
        ("ob4", "C1234504", "C1234504 - MANTENIMIENTO DE ESTRUCTURA", "01/05/2026 – 30/09/2026", 15),
        ("ob5", "C1234505", "C1234505 - CIMENTACIÓN Y TERRACERÍAS", "01/02/2026 – 31/08/2026", 31),
    ]
}

/// Modal «Modificar Asignación de Obra y Días (Multi-Obra)» con 6 obras en catálogo y 2 vinculadas.
fn escena_rep_editar(a: &AppData) {
    let todas: Vec<ReporteEditObraItem> = obras_rep_seis()
        .iter()
        .enumerate()
        .map(|(i, (id, num, lbl, vig, dias_act))| {
            let sel = i < 2;
            let dias = if i == 0 { 14 } else if i == 1 { 10 } else { 0 };
            ReporteEditObraItem {
                id: (*id).into(),
                numero: (*num).into(),
                label: (*lbl).into(),
                vigencia_str: (*vig).into(),
                selected: sel,
                dias_obra: dias,
                dias_obra_str: dias.to_string().into(),
                tope_max: *dias_act,
                dias_activos_mes: *dias_act,
                has_error: false,
            }
        })
        .collect();
    let vinculadas: Vec<ReporteEditObraItem> = todas.iter().filter(|o| o.selected).cloned().collect();
    a.set_reporte_edit_row_id("row0".into());
    a.set_reporte_edit_worker_name("CARLOS ALBERTO RAMÍREZ SÁNCHEZ".into());
    a.set_reporte_edit_periodo("Marzo 2026".into());
    a.set_reporte_edit_dias_cedula_val("31".into());
    a.set_reporte_edit_lic_info("0".into());
    a.set_reporte_edit_inc_info("2".into());
    a.set_reporte_edit_aus_info("1".into());
    a.set_reporte_edit_total_disponibles(28);
    a.set_reporte_edit_dias_asignados_sum(24);
    a.set_reporte_edit_dias_restantes(4);
    a.set_reporte_edit_selected_count(vinculadas.len() as i32);
    a.set_reporte_edit_has_errors(false);
    a.set_reporte_edit_alert_show(false);
    a.set_reporte_edit_obras_list(ModelRc::new(VecModel::from(todas)));
    a.set_reporte_edit_selected_obras(ModelRc::new(VecModel::from(vinculadas)));
    a.set_show_reporte_edit_modal(true);
}

/// Modal «Vincular Trabajador a Otra Obra» con lista desplegable abierta de 6 obras.
fn escena_rep_agregar_obra(a: &AppData) {
    let obras: Vec<ReporteObraItem> = obras_rep_seis()
        .iter()
        .map(|(id, num, lbl, _, _)| ReporteObraItem {
            id: (*id).into(),
            numero: (*num).into(),
            label: (*lbl).into(),
        })
        .collect();
    a.set_reporte_add_row_id("row0".into());
    a.set_reporte_add_worker_name("MARÍA FERNANDA GÓMEZ RUIZ".into());
    a.set_reporte_add_periodo("Marzo 2026".into());
    a.set_reporte_add_dias_cedula(31);
    a.set_reporte_add_dias_used(18);
    a.set_reporte_add_dias_available(13);
    a.set_reporte_add_selected_obra_id("ob1".into());
    a.set_reporte_add_selected_obra_label(OBRA_LARGA_REP.into());
    a.set_reporte_add_search_query("".into());
    a.set_reporte_add_dropdown_open(true);
    a.set_reporte_add_filtered_obras(ModelRc::new(VecModel::from(obras)));
    a.set_reporte_add_dias_obra_val("10".into());
    a.set_reporte_add_obra_vigencia_info(
        "Vigencia: 15/02/2026 – 30/11/2026 • Máximo 13 días disponibles en Marzo 2026".into(),
    );
    a.set_reporte_add_alert_show(false);
    a.set_show_reporte_add_obra_modal(true);
}

/// Modal «Modificar Asignación Masiva de Obra y Días» con 6 trabajadores y 6 obras.
fn escena_rep_lote(a: &AppData) {
    let obras = obras_rep_seis();
    let trabajadores: Vec<ReporteBatchWorkerItem> = (0..6)
        .map(|i| {
            let obra_lbl = obras[i].2;
            let dias_obra = if i == 3 { 35 } else { 20 + i as i32 };
            ReporteBatchWorkerItem {
                id: format!("bw{i}").into(),
                id_parent: format!("p{i}").into(),
                nss: format!("520178987{i:02}").into(),
                nombre: NOMBRES_EMPLEADOS[i].to_uppercase().into(),
                periodo: "Marzo 2026".into(),
                obra_label: obra_lbl.into(),
                dias_cedula: 31,
                dias_obra,
                dias_obra_str: dias_obra.to_string().into(),
                tope_max: 28,
                total_disponibles: 28,
                has_error: i == 3,
                lic_info: "0".into(),
                inc_info: if i == 1 { "2" } else { "0" }.into(),
                aus_info: if i % 2 == 0 { "1" } else { "0" }.into(),
                incidencias_str: if i == 1 {
                    "INC: 2, AUS: 1".into()
                } else if i % 2 == 0 {
                    "AUS: 1".into()
                } else {
                    "Sin incidencias".into()
                },
            }
        })
        .collect();
    let multi: Vec<ReporteBatchObraItem> = obras
        .iter()
        .enumerate()
        .map(|(i, (id, num, lbl, vig, tope))| ReporteBatchObraItem {
            id: (*id).into(),
            numero: (*num).into(),
            label: (*lbl).into(),
            vigencia_str: (*vig).into(),
            dias_tope_est: *tope,
            selected: i < 2,
        })
        .collect();
    a.set_reporte_batch_edit_workers(ModelRc::new(VecModel::from(trabajadores)));
    a.set_reporte_batch_edit_worker_count(6);
    a.set_reporte_batch_edit_obras_multiselect(ModelRc::new(VecModel::from(multi)));
    a.set_reporte_batch_edit_selected_obras_count(2);
    a.set_reporte_batch_edit_multi_obra_enabled(true);
    a.set_reporte_batch_edit_change_dias_cedula(false);
    a.set_reporte_batch_edit_change_dias_obra(false);
    a.set_reporte_batch_edit_dias_cedula_val("".into());
    a.set_reporte_batch_edit_dias_obra_val("".into());
    a.set_reporte_batch_edit_alert_show(false);
    a.set_show_reporte_batch_edit_modal(true);
}

/// Modal «Ordenamiento Multi-Criterio» con tres criterios activos.
fn escena_rep_orden(a: &AppData) {
    a.set_reporte_sort_by_obra(true);
    a.set_reporte_sort_obra_asc(true);
    a.set_reporte_sort_by_anio(true);
    a.set_reporte_sort_anio_asc(false);
    a.set_reporte_sort_by_mes(true);
    a.set_reporte_sort_mes_asc(true);
    a.set_reporte_sort_by_rfc(false);
    a.set_reporte_sort_rfc_asc(true);
    a.set_reporte_active_sort_count(3);
    a.set_show_reporte_sort_modal(true);
}

/// Modal de filtro avanzado en modo selección, con 6 empleados, 6 meses y 6 obras.
fn escena_rep_empleados(a: &AppData) {
    let emp_res: Vec<ReporteFiltroEmpleado> = (0..6)
        .map(|i| ReporteFiltroEmpleado {
            clave: format!("emp{i}").into(),
            nombre: if i == 1 {
                "MARÍA GUADALUPE DE LOS ÁNGELES HERNÁNDEZ DE LA CRUZ".into()
            } else {
                NOMBRES_EMPLEADOS[i].to_uppercase().into()
            },
            nss: format!("520178987{i:02}").into(),
            rfc: format!("PRUE80010{i}AB1").into(),
            curp: format!("PRUE80010{i}HDFRZS01").into(),
            conteo: 4 + i as i32 * 2,
            seleccionado: i < 2,
        })
        .collect();
    let emp_sel: Vec<ReporteFiltroEmpleado> = emp_res.iter().filter(|e| e.seleccionado).cloned().collect();
    let anios = vec![
        ReporteFiltroOpcion { clave: "2025".into(), etiqueta: "2025".into(), grupo: "".into(), conteo: 18, seleccionado: false },
        ReporteFiltroOpcion { clave: "2026".into(), etiqueta: "2026".into(), grupo: "".into(), conteo: 42, seleccionado: true },
    ];
    let meses: Vec<ReporteFiltroOpcion> = (0..6)
        .map(|i| ReporteFiltroOpcion {
            clave: format!("2026-{:02}", i + 1).into(),
            etiqueta: format!("{} 2026", MESES_LARGOS[i].to_uppercase()).into(),
            grupo: "2026".into(),
            conteo: 7 + i as i32,
            seleccionado: i == 2,
        })
        .collect();
    let obras: Vec<ReporteFiltroOpcion> = obras_rep_seis()
        .iter()
        .enumerate()
        .map(|(i, (id, _, lbl, _, _))| ReporteFiltroOpcion {
            clave: (*id).into(),
            etiqueta: (*lbl).into(),
            grupo: "".into(),
            conteo: 5 + i as i32 * 3,
            seleccionado: i == 1,
        })
        .collect();
    a.set_reporte_filtro_modo_general(false);
    a.set_reporte_filtro_coinciden(42);
    a.set_reporte_filtro_aviso("".into());
    a.set_reporte_filtro_busqueda_emp("GÓMEZ".into());
    a.set_reporte_filtro_emp_resultados(ModelRc::new(VecModel::from(emp_res)));
    a.set_reporte_filtro_emp_seleccionados(ModelRc::new(VecModel::from(emp_sel)));
    a.set_reporte_filtro_anios(ModelRc::new(VecModel::from(anios)));
    a.set_reporte_filtro_meses(ModelRc::new(VecModel::from(meses)));
    a.set_reporte_filtro_obras(ModelRc::new(VecModel::from(obras)));
    a.set_show_reporte_emp_modal(true);
}

/// Modal «Selección Rápida por Obra» con 6 opciones incluyendo una de nombre largo.
fn escena_rep_elegir_obras(a: &AppData) {
    let items: Vec<ReporteFilterOptionItem> = obras_rep_seis()
        .iter()
        .enumerate()
        .map(|(i, (id, _, lbl, _, _))| ReporteFilterOptionItem {
            id: if i == 5 { "sin_asignar".into() } else { (*id).into() },
            label: if i == 5 { "Sin Asignar (Pendientes)".into() } else { (*lbl).into() },
            count: 6 + i as i32 * 4,
            selected: i < 2,
        })
        .collect();
    a.set_reporte_quick_select_obras(ModelRc::new(VecModel::from(items)));
    a.set_show_reporte_select_obras_modal(true);
}

/// Modal «Verificación antes de generar el entregable IMSS» con 6 puntos y entregable bloqueado.
fn escena_rep_entregable(a: &AppData) {
    let puntos = vec![
        EntregablePunto {
            severidad: 0,
            titulo: "Trabajadores sin obra asignada en Marzo 2026".into(),
            detalle: "Hay 4 renglones sin obra vinculada; asígnalos antes de emitir la versión definitiva.".into(),
        },
        EntregablePunto {
            severidad: 1,
            titulo: format!("Días por debajo de cédula en {OBRA_LARGA_REP}").into(),
            detalle: "Dos trabajadores presentan diferencia de 3 días respecto al total disponible del mes.".into(),
        },
        EntregablePunto {
            severidad: 1,
            titulo: "Vigencia próxima a vencer".into(),
            detalle: "La obra C1234504 finaliza el 30/09/2026 según el registro capturado.".into(),
        },
        EntregablePunto {
            severidad: 2,
            titulo: "Catálogo de obras verificado".into(),
            detalle: "Las 6 obras del periodo coinciden con los registros patronales vigentes.".into(),
        },
        EntregablePunto {
            severidad: 2,
            titulo: "Incapacidades y ausentismos aplicados".into(),
            detalle: "Se descontaron 12 días de incidencias no pagadas en el cálculo de topes.".into(),
        },
        EntregablePunto {
            severidad: 2,
            titulo: "Resumen listo para borrador".into(),
            detalle: "Puedes exportar el Excel de trabajo en cualquier momento con marca BORRADOR.".into(),
        },
    ];
    a.set_entregable_resumen(
        "Se revisaron 45 trabajadores, 6 obras y 12 meses. Hay 1 punto bloqueante, 2 advertencias y 3 notas informativas.".into(),
    );
    a.set_entregable_borrador_solo_filtrada(false);
    a.set_entregable_puede_entregar(false);
    a.set_entregable_siguiente_version(3);
    a.set_entregable_puntos(ModelRc::new(VecModel::from(puntos)));
    a.set_show_entregable_modal(true);
}

/// Modal «Historial de entregables» con 6 versiones emitidas.
fn escena_rep_entregable_historial(a: &AppData) {
    let versiones = vec![
        EntregableVersion {
            id: "ev6".into(),
            version: 6,
            tipo: "Definitivo".into(),
            fecha: "20/12/2026 17:40".into(),
            hash: "9f3a81c4d2e7b051".into(),
            resumen: format!("Cierre bimestral incluyendo {OBRA_LARGA_REP}.").into(),
        },
        EntregableVersion {
            id: "ev5".into(),
            version: 5,
            tipo: "Borrador".into(),
            fecha: "18/12/2026 11:05".into(),
            hash: "4c1e72b9a830f612".into(),
            resumen: "Ajuste previo en días de obra para cuadrilla de estructura.".into(),
        },
        EntregableVersion {
            id: "ev4".into(),
            version: 4,
            tipo: "Borrador".into(),
            fecha: "14/12/2026 09:22".into(),
            hash: "7a5d03e6b194c820".into(),
            resumen: "Incorporación de incidencias de noviembre.".into(),
        },
        EntregableVersion {
            id: "ev3".into(),
            version: 3,
            tipo: "Definitivo".into(),
            fecha: "02/12/2026 16:10".into(),
            hash: "2e8b49f1c507a344".into(),
            resumen: "Versión entregada a revisión del IMSS.".into(),
        },
        EntregableVersion {
            id: "ev2".into(),
            version: 2,
            tipo: "Borrador".into(),
            fecha: "28/11/2026 14:33".into(),
            hash: "b64c12d8e9305f77".into(),
            resumen: "Corrección de asignaciones multi-obra en marzo.".into(),
        },
        EntregableVersion {
            id: "ev1".into(),
            version: 1,
            tipo: "Borrador".into(),
            fecha: "20/11/2026 10:15".into(),
            hash: "0d7f55a2c841e693".into(),
            resumen: "Primera exportación de trabajo.".into(),
        },
    ];
    a.set_entregable_historial(ModelRc::new(VecModel::from(versiones)));
    a.set_show_entregable_historial(true);
}

/// Archivos omitidos al cargar cédulas: cada renglón se lee completo desde el principio.
fn escena_cedulas_omitidos(a: &AppData) {
    let lineas: Vec<String> = (1..=9)
        .map(|m| format!("{m:02}.26 empresa cedula oportuno obr-pat_gbl.pdf: ya estaba cargado como '{m:02}.26 empresa cedula oportuno cuotas obr-pat.pdf'"))
        .chain(["resumen de liquidacion.pdf: no es una cédula mensual con trabajadores, no se cargó".to_string()])
        .collect();
    a.set_cedulas_duplicate_files_msg(lineas.join("\n").into());
    a.set_show_cedulas_duplicate_modal(true);
}

/// Ventana de advertencias antes de cargar con dudas leídas desde un escaneo (OCR).
fn escena_carga_adv_ocr(a: &AppData) {
    use crate::advertencias_carga as adv;
    escena_cedulas_detalle(a);
    let dudas = vec![
        adv::advertencia_ocr(
            "escaneada_marzo_2026.pdf",
            Some(adv::ClaveTrabajador::nueva(Some("12345678901"), Some("PRUEBA UNO EJEMPLO"), None, None)),
            "PRUEBA UNO EJEMPLO · NSS 12345678901",
            "NSS",
            "12345678901",
            "El NSS '12345678901' tiene un dígito verificador inválido.",
        ),
        adv::advertencia_ocr(
            "escaneada_marzo_2026.pdf",
            None,
            "PRUEBA UNO EJEMPLO · NSS 12345678903",
            "Subtotal",
            "250.05",
            "Patronal (200.00) + obrera (50.00) = 250.00, distinto del subtotal leído (250.05).",
        ),
        adv::advertencia_ocr(
            "escaneada_abril_2026.pdf",
            None,
            "Totales del documento",
            "Total de Cotizantes",
            "12",
            "Se leyeron 11 trabajador(es), pero el total de cotizantes impreso indica 12.",
        ),
    ];
    let advs = adv::numerar(dudas);
    let archivos = ["escaneada_marzo_2026.pdf", "escaneada_abril_2026.pdf"];
    let archivos_ui: Vec<CargaArchivoUi> = archivos
        .iter()
        .map(|f| CargaArchivoUi {
            nombre: (*f).into(),
            incluir: *f != "escaneada_abril_2026.pdf",
            advertencias: advs.iter().filter(|x| x.archivos.contains(*f)).count() as i32,
            graves: 0,
        })
        .collect();
    let items: Vec<CargaAdvertenciaUi> = advs
        .iter()
        .map(|x| CargaAdvertenciaUi {
            id: x.id as i32,
            campo: x.campo.etiqueta().into(),
            del_patron: false,
            trabajador: x
                .trabajador
                .as_ref()
                .map(|t| t.descripcion())
                .unwrap_or_default()
                .into(),
            archivos: x.archivos.iter().cloned().collect::<Vec<_>>().join(", ").into(),
            n_archivos: x.archivos.len() as i32,
            encontrado: x.encontrado.as_str().into(),
            sugerido: "".into(),
            origen: x.origen_sugerido.as_str().into(),
            mensaje: x.mensaje.as_str().into(),
            grave: false,
            accion: 0,
            correccion: "".into(),
            error: "".into(),
            archivo_incluido: !x.archivos.iter().all(|f| f == "escaneada_abril_2026.pdf"),
            solo_decidir_archivo: x.solo_decidir_archivo,
        })
        .collect();
    a.set_carga_adv_tipo("cédulas".into());
    a.set_carga_adv_titulo("Revisa las cédulas de cuotas antes de cargarlas".into());
    a.set_carga_adv_filtro("".into());
    a.set_carga_adv_archivos(ModelRc::new(VecModel::from(archivos_ui)));
    a.set_carga_adv_items(ModelRc::new(VecModel::from(items)));
    a.set_carga_adv_n_total(2);
    a.set_carga_adv_n_incluidos(1);
    a.set_carga_adv_n_advertencias(advs.len() as i32);
    a.set_carga_adv_n_graves(0);
    a.set_show_carga_adv_modal(true);
}

fn escena_asistente_previa(a: &AppData) {
    escena_asig_discrepancias(a);
    let filas: Vec<AsigAsistentePrevia> = (0..14)
        .map(|i| AsigAsistentePrevia {
            nombre: NOMBRES_EMPLEADOS[i].into(),
            nss: "52-01-78-9870-0".into(),
            etiqueta_mes: "Nov 2026".into(),
            obras: if i % 4 == 3 { "C1229500 · 13 días, C1229501 · 4 días".into() } else { "C1229500 · 13 días".into() },
            resultado: if i % 4 == 3 {
                "Quedan 4 días sin obra: ya están en C1229501 (0000/PRU/2026/0002)".into()
            } else {
                "Se asigna".into()
            },
            omitido: i % 5 == 4,
        })
        .collect();
    a.set_asig_asistente_previa(ModelRc::new(VecModel::from(filas)));
    a.set_asig_asistente_resumen("14 empleado-mes: 11 se asignan, 3 se omiten".into());
    a.set_asig_asistente_puede_aplicar(true);
    a.set_asig_asistente_paso(2);
    a.set_show_asig_asistente(true);
}

fn escena_modal_compartir(a: &AppData) {
    a.set_compartir_indice(0);
    a.set_compartir_tipo(0);
    a.set_show_compartir_revision(true);
}

fn escena_modal_conceder(a: &AppData) {
    a.set_conceder_rev_indice(0);
    a.set_conceder_ana_indice(0);
    a.set_conceder_tipo(0);
    a.set_show_conceder_permiso_modal(true);
}

fn escena_permiso_notificacion(a: &AppData) {
    a.set_permiso_noti_tipo("solicitud".into());
    a.set_permiso_noti_titulo("Solicitud de permiso de edición".into());
    a.set_permiso_noti_mensaje(
        "Juan Pablo Hernández Ortiz solicita permiso temporal para editar la revisión 0503/CCE/2026/0220S, obra \
         C1229502, del 01/01/2027 al 31/01/2027. Motivo: corregir las fechas de inicio de las obras antes de la \
         entrega a IMSS. Revísala en Gestión de Permisos."
            .into(),
    );
    a.set_permiso_noti_visible(true);
}

fn evento_falso(
    seq: u128,
    tipo: crate::db::fases_revision::TipoFase,
    estatus: &str,
    movimiento: &str,
    mes: u32,
    dia: u32,
) -> crate::db::fases_revision::EventoFase {
    use chrono::TimeZone;
    crate::db::fases_revision::EventoFase {
        id: uuid::Uuid::from_u128(seq),
        id_revision: uuid::Uuid::from_u128(9000),
        tipo,
        id_estatus: uuid::Uuid::from_u128(9100 + seq),
        estatus: estatus.to_string(),
        id_estatus_anterior: None,
        estatus_anterior: None,
        movimiento: movimiento.to_string(),
        cambiado_at: chrono::Utc.with_ymd_and_hms(2026, mes, dia, 16, 0, 0).unwrap(),
        id_analista: None,
        analista: Some("Valeria Montes Prado".to_string()),
    }
}

/// Revisiones falsas con fases variadas: iniciada; en revisión + CORP 02; finalizada + CORP 03 con prórroga;
/// en revisión + CORP 02 con prórroga; y finalizada + CORP 02 sin prórroga.
fn revisiones_falsas_con_fases() -> Vec<RevisionData> {
    use crate::db::fases_revision::{TipoFase, MOVIMIENTO_AVANCE, MOVIMIENTO_INICIO};
    use crate::fases_revision_ui::construir_fases_revision_ui;

    let mut out = Vec::new();
    let casos: [(&str, &str, &str, &str, bool, &str, &str, Vec<crate::db::fases_revision::EventoFase>); 5] = [
        (
            "AMPLIACIÓN DE NAVE INDUSTRIAL Y OBRAS COMPLEMENTARIAS DE PRUEBA 0 (INICIADA)",
            "0503/CCE/2026/0220S",
            "INICIADA",
            "CORP 01",
            false,
            "-- / -- / ----",
            "01/01/2026",
            vec![
                evento_falso(1, TipoFase::Revision, "INICIADA", MOVIMIENTO_INICIO, 2, 3),
                evento_falso(2, TipoFase::DictamenImss, "CORP 01", MOVIMIENTO_INICIO, 2, 3),
            ],
        ),
        (
            "CONSTRUCTORA DE PRUEBA 1 (EN REVISIÓN + CORP 02)",
            "0503/CCE/2026/0221S",
            "EN REVISIÓN",
            "CORP 02",
            false,
            "20/02/2026",
            "01/01/2026",
            vec![
                evento_falso(10, TipoFase::Revision, "INICIADA", MOVIMIENTO_INICIO, 1, 12),
                evento_falso(11, TipoFase::Revision, "EN REVISIÓN", MOVIMIENTO_AVANCE, 2, 4),
                evento_falso(12, TipoFase::DictamenImss, "CORP 01", MOVIMIENTO_INICIO, 1, 12),
                evento_falso(13, TipoFase::DictamenImss, "CORP 02", MOVIMIENTO_AVANCE, 2, 20),
            ],
        ),
        (
            "CONSTRUCTORA DE PRUEBA 2 (FINALIZADA + CORP 03)",
            "0503/CCE/2026/0222S",
            "FINALIZADA",
            "CORP 03",
            true,
            "20/02/2026",
            "01/01/2026",
            vec![
                evento_falso(20, TipoFase::Revision, "INICIADA", MOVIMIENTO_INICIO, 1, 8),
                evento_falso(21, TipoFase::Revision, "EN REVISIÓN", MOVIMIENTO_AVANCE, 2, 1),
                evento_falso(22, TipoFase::Revision, "FINALIZADA", MOVIMIENTO_AVANCE, 5, 18),
                evento_falso(23, TipoFase::DictamenImss, "CORP 01", MOVIMIENTO_INICIO, 1, 8),
                evento_falso(24, TipoFase::DictamenImss, "CORP 02", MOVIMIENTO_AVANCE, 2, 20),
                evento_falso(25, TipoFase::DictamenImss, "CORP 03", MOVIMIENTO_AVANCE, 4, 10),
            ],
        ),
        (
            "CONSTRUCTORA DE PRUEBA 3 (CON PRÓRROGA)",
            "0503/CCE/2026/0223S",
            "EN REVISIÓN",
            "CORP 02",
            true,
            "24/02/2026",
            "01/03/2026",
            vec![
                evento_falso(30, TipoFase::Revision, "INICIADA", MOVIMIENTO_INICIO, 2, 2),
                evento_falso(31, TipoFase::Revision, "EN REVISIÓN", MOVIMIENTO_AVANCE, 3, 5),
                evento_falso(32, TipoFase::DictamenImss, "CORP 01", MOVIMIENTO_INICIO, 2, 2),
                evento_falso(33, TipoFase::DictamenImss, "CORP 02", MOVIMIENTO_AVANCE, 2, 24),
            ],
        ),
        (
            "CONSTRUCTORA DE PRUEBA 4 (FINALIZADA + CORP 02)",
            "0503/CCE/2026/0224S",
            "FINALIZADA",
            "CORP 02",
            false,
            "15/02/2026",
            "01/01/2026",
            vec![
                evento_falso(40, TipoFase::Revision, "INICIADA", MOVIMIENTO_INICIO, 1, 10),
                evento_falso(41, TipoFase::Revision, "EN REVISIÓN", MOVIMIENTO_AVANCE, 2, 1),
                evento_falso(42, TipoFase::Revision, "FINALIZADA", MOVIMIENTO_AVANCE, 4, 28),
                evento_falso(43, TipoFase::DictamenImss, "CORP 01", MOVIMIENTO_INICIO, 1, 10),
                evento_falso(44, TipoFase::DictamenImss, "CORP 02", MOVIMIENTO_AVANCE, 2, 15),
            ],
        ),
    ];

    for (i, (nombre, folio, est, est_imss, prorroga, f_aprob, per_ini, evs)) in casos.into_iter().enumerate() {
        let fases_ui = construir_fases_revision_ui(est, est_imss, &evs, prorroga);
        let f_ent_rev_str = if fases_ui.finalizada { "15/04/2026" } else { "-- / -- / ----" };
        let f_max_rev = crate::db::revisiones::parse_date_opt("18/04/2026");
        let f_aprob_pror_str = if prorroga { "10/04/2026" } else { "-- / -- / ----" };
        let f_ent_pror_str = if prorroga { "04/05/2026" } else { "-- / -- / ----" };
        let limite_entrega = crate::db::revisiones::limite_entrega_revision(
            f_max_rev,
            prorroga,
            crate::db::revisiones::parse_date_opt(f_aprob_pror_str),
            crate::db::revisiones::parse_date_opt(f_ent_pror_str),
        );
        let estado_entrega = crate::db::revisiones::estado_entrega_revision(
            f_max_rev,
            limite_entrega,
            crate::db::revisiones::parse_date_opt(f_ent_rev_str),
            chrono::NaiveDate::from_ymd_opt(2026, 5, 1).unwrap(),
        );
        out.push(RevisionData {
            id: format!("rev{i}").into(),
            nombre: nombre.into(),
            folio: folio.into(),
            concepto_diferencia: "Diferencias en SBC".into(),
            estatus_imss: est_imss.into(),
            estatus: est.into(),
            fecha_entrega_imss: "03/02/2026".into(),
            fecha_aprobacion_imss: f_aprob.into(),
            fecha_maxima_aprobacion_imss: "24/02/2026".into(),
            fecha_maxima_entrega_revision: "18/04/2026".into(),
            fecha_maxima_entrega_imss: "02/06/2026".into(),
            fecha_entrega_revision: f_ent_rev_str.into(),
            fecha_aprobacion_prorroga: if prorroga { "10/04/2026".into() } else { "-- / -- / ----".into() },
            fecha_entrega_con_prorroga: if prorroga { "04/05/2026".into() } else { "-- / -- / ----".into() },
            periodo_inicio: per_ini.into(),
            periodo_fin: "31/12/2026".into(),
            pidio_prorroga: prorroga,
            aprobada_imss: fases_ui.aprobada_imss,
            entrega_revision_vencida: i == 1 && !fases_ui.finalizada,
            entrega_revision_en_tiempo: estado_entrega.es_entregada_en_plazo(),
            entrega_revision_estado_texto: estado_entrega.texto_entregada().into(),
            obras_count: 3,
            fases_revision: fases_ui.fases_revision,
            fases_imss: fases_ui.fases_imss,
            siguiente_revision: fases_ui.siguiente_revision,
            anterior_revision: fases_ui.anterior_revision,
            siguiente_imss: fases_ui.siguiente_imss,
            anterior_imss: fases_ui.anterior_imss,
            finalizada: fases_ui.finalizada,
            ..Default::default()
        });
    }
    out
}

fn escena_revisiones_historial(a: &AppData) {
    a.set_historial_fases_revision_nombre("CONSTRUCTORA DE PRUEBA 2 (FINALIZADA + CORP 03)".into());
    a.set_historial_fases_revision_folio("0503/CCE/2026/0222S".into());
    let filas = vec![
        FaseHistorialUi {
            fecha: "18/05/2026 17:12".into(),
            seccion: "Estatus de la Revisión".into(),
            movimiento: "Avance".into(),
            fase: "FINALIZADA".into(),
            analista: "Valeria Montes Prado".into(),
        },
        FaseHistorialUi {
            fecha: "10/04/2026 11:40".into(),
            seccion: "Estatus Dictamen IMSS".into(),
            movimiento: "Avance".into(),
            fase: "CORP 03".into(),
            analista: "Juan Pablo Hernández Ortiz".into(),
        },
        FaseHistorialUi {
            fecha: "02/03/2026 14:25".into(),
            seccion: "Estatus de la Revisión".into(),
            movimiento: "Retroceso".into(),
            fase: "EN REVISIÓN".into(),
            analista: "Lucía Fernanda Campos Rey".into(),
        },
        FaseHistorialUi {
            fecha: "20/02/2026 09:50".into(),
            seccion: "Estatus Dictamen IMSS".into(),
            movimiento: "Avance".into(),
            fase: "CORP 02".into(),
            analista: "Valeria Montes Prado".into(),
        },
        FaseHistorialUi {
            fecha: "01/02/2026 10:15".into(),
            seccion: "Estatus de la Revisión".into(),
            movimiento: "Avance".into(),
            fase: "EN REVISIÓN".into(),
            analista: "Valeria Montes Prado".into(),
        },
        FaseHistorialUi {
            fecha: "08/01/2026 08:30".into(),
            seccion: "Estatus Dictamen IMSS".into(),
            movimiento: "Inicio".into(),
            fase: "CORP 01".into(),
            analista: "Valeria Montes Prado".into(),
        },
        FaseHistorialUi {
            fecha: "08/01/2026 08:30".into(),
            seccion: "Estatus de la Revisión".into(),
            movimiento: "Inicio".into(),
            fase: "INICIADA".into(),
            analista: "Valeria Montes Prado".into(),
        },
    ];
    a.set_historial_fases_items(ModelRc::new(VecModel::from(filas)));
    a.set_show_historial_fases_modal(true);
}

/// Carga de nóminas con 52 archivos elegidos que todavía no se procesan.
fn escena_nominas_por_procesar(a: &AppData) {
    let archivos: Vec<crate::FileItemData> = (0..52)
        .map(|i| crate::FileItemData {
            id: i,
            filename: format!("0f3a9c{i:02}-7b1e-4c55-9d20-5e8f6a1b2c{i:02}.xml").into(),
            filesize: "6.4 KB".into(),
            extension: "xml".into(),
            is_archive: false,
            rustfs_path: r"C:\Users\analista\Downloads\Nominas CONSTRUCTORA DEMO\2026\Marzo".into(),
        })
        .collect();
    a.set_nominas_view_files(ModelRc::new(VecModel::from(archivos)));
    a.set_nominas_view_files_count(52);
    a.set_nominas_view_total_size_str("0.3 MB".into());
    a.set_nominas_view_status_banner_text("Archivos listos para procesar y guardar".into());
    a.set_nominas_view_state(1);
}

/// Explorador de carpetas propio con subcarpetas, XML, un ZIP y un PDF que no se carga.
fn escena_explorador_carpeta(a: &AppData) {
    let entrada = |nombre: &str, carpeta: bool, cargable: bool, detalle: &str| crate::EntradaCarpeta {
        nombre: nombre.into(),
        ruta: format!(r"C:\Users\analista\Downloads\Nominas\{nombre}").into(),
        es_carpeta: carpeta,
        cargable,
        detalle: detalle.into(),
    };
    let acceso = |nombre: &str, ruta: &str, detalle: &str| crate::EntradaCarpeta {
        nombre: nombre.into(),
        ruta: ruta.into(),
        es_carpeta: true,
        cargable: true,
        detalle: detalle.into(),
    };
    let mut entradas = vec![
        entrada("Enero", true, true, "Carpeta"),
        entrada("Febrero", true, true, "Carpeta"),
        entrada("respaldo nominas.zip", false, true, "ZIP · 4.2 MB"),
    ];
    entradas.extend((0..14).map(|i| entrada(&format!("0f3a9c{i:02}-7b1e-4c55-9d20-5e8f6a1b2c{i:02}.xml"), false, true, "XML · 6 KB")));
    entradas.push(entrada("cedula marzo.pdf", false, false, "PDF · no se carga"));
    a.set_explorador_titulo("Seleccionar Carpeta con Nóminas (XML, ZIP o RAR)".into());
    a.set_explorador_accesos(ModelRc::new(VecModel::from(vec![
        acceso("Última carpeta usada", r"C:\Users\analista\Downloads\Nominas", "Nominas"),
        acceso("Descargas", r"C:\Users\analista\Downloads", ""),
        acceso("Escritorio", r"C:\Users\analista\OneDrive\Escritorio", ""),
        acceso("Documentos", r"C:\Users\analista\OneDrive\Documentos", ""),
        acceso("Disco C:", r"C:\", r"C:\"),
    ])));
    a.set_explorador_ruta_actual(r"C:\Users\analista\Downloads\Nominas".into());
    a.set_explorador_ruta_input(r"C:\Users\analista\Downloads\Nominas".into());
    a.set_explorador_puede_subir(true);
    a.set_explorador_entradas(ModelRc::new(VecModel::from(entradas)));
    a.set_explorador_total_cargables(53);
    a.set_explorador_resumen("52 XML, 1 ZIP/RAR en esta carpeta y sus subcarpetas".into());
    a.set_show_explorador_carpeta(true);
}

/// Explorador de carpetas en modo destino (solo subcarpetas, botón «Nueva carpeta»).
fn escena_explorador_destino(a: &AppData) {
    let carpeta = |nombre: &str| crate::EntradaCarpeta {
        nombre: nombre.into(),
        ruta: format!(r"C:\Users\analista\Documentos\Entregables\{nombre}").into(),
        es_carpeta: true,
        cargable: true,
        detalle: "Carpeta".into(),
    };
    let acceso = |nombre: &str, ruta: &str, detalle: &str| crate::EntradaCarpeta {
        nombre: nombre.into(),
        ruta: ruta.into(),
        es_carpeta: true,
        cargable: true,
        detalle: detalle.into(),
    };
    a.set_explorador_titulo("Elegir carpeta para guardar los archivos ASC y DESC".into());
    a.set_explorador_ayuda("Navega hasta la carpeta donde quieres guardar.".into());
    a.set_explorador_modo_destino(true);
    a.set_explorador_creando_carpeta(false);
    a.set_explorador_nueva_carpeta_nombre("".into());
    a.set_explorador_accesos(ModelRc::new(VecModel::from(vec![
        acceso("Última carpeta usada", r"C:\Users\analista\Documentos\Entregables", "Entregables"),
        acceso("Descargas", r"C:\Users\analista\Downloads", ""),
        acceso("Escritorio", r"C:\Users\analista\OneDrive\Escritorio", ""),
        acceso("Documentos", r"C:\Users\analista\OneDrive\Documentos", ""),
        acceso("Disco C:", r"C:\", r"C:\"),
    ])));
    a.set_explorador_ruta_actual(r"C:\Users\analista\Documentos\Entregables".into());
    a.set_explorador_ruta_input(r"C:\Users\analista\Documentos\Entregables".into());
    a.set_explorador_puede_subir(true);
    a.set_explorador_entradas(ModelRc::new(VecModel::from(vec![
        carpeta("2026_Enero"),
        carpeta("2026_Febrero"),
        carpeta("Expedientes"),
    ])));
    a.set_explorador_contando(false);
    a.set_explorador_total_cargables(0);
    a.set_explorador_resumen(r"Se guardará en: C:\Users\analista\Documentos\Entregables".into());
    a.set_explorador_motivo_deshabilitado("".into());
    a.set_explorador_error("".into());
    a.set_show_explorador_carpeta(true);
}

fn escena_revisiones_confirmar_fase(a: &AppData) {
    a.set_confirmar_fase_id_revision("rev0".into());
    a.set_confirmar_fase_revision_nombre("AMPLIACIÓN DE NAVE INDUSTRIAL Y OBRAS COMPLEMENTARIAS DE PRUEBA 0 (INICIADA)".into());
    a.set_confirmar_fase_tipo("imss".into());
    a.set_confirmar_fase_seccion("Estatus Dictamen IMSS".into());
    a.set_confirmar_fase_es_retroceso(false);
    a.set_confirmar_fase_origen("CORP 01".into());
    a.set_confirmar_fase_destino("CORP 02".into());
    a.set_confirmar_fase_aviso_fecha(
        "Esta revisión aún no tiene capturada la F. Aprobación IMSS. Recuerda capturarla en Editar para que se calculen los plazos legales."
            .into(),
    );
    a.set_show_confirmar_fase_modal(true);
}

/// Observación de discrepancia por fechas de obra para la celda (empleado, mes). Vacía si no hay discrepancia.
fn observacion(e: usize, m: usize) -> &'static str {
    match (e, m) {
        (EMP_SEL, 2) => {
            "Discrepancia por fechas de obra: la obra C1229501 inicia el 15/03/2026, pero la cédula de marzo registra \
             trabajo desde el 01/03/2026. Los 14 días previos al inicio de la obra no tienen obra vigente que los \
             respalde y deben asignarse o justificarse antes de cerrar el mes."
        }
        (EMP_SEL, 5) => {
            "Discrepancia por fechas de obra: la obra C1229502 vence el 20/05/2026 y la cédula de mayo registra \
             trabajo hasta el 31/05/2026. Los 11 días posteriores al vencimiento quedan sin respaldo; revisa la \
             prórroga o reasigna esos días a otra obra vigente."
        }
        (EMP_SEL, 8) => {
            "Discrepancia por fechas de obra: en septiembre la obra C1229500 y la obra C1229501 se traslapan del 10 al \
             18/09/2026, por lo que los mismos días aparecen asignados a dos obras. Ajusta los días de una de ellas \
             para que la suma no supere los 30 días de la cédula."
        }
        (11, 3) => "Los días asignados superan los días de obra vigentes en el periodo.",
        (19, 9) => "La fecha de fin de la obra es anterior al último día asignado.",
        _ => "",
    }
}

/// Dos obras en la misma celda: solo en algunas celdas del empleado seleccionado y de otro empleado.
fn dos_obras(e: usize, m: usize) -> bool {
    (e == EMP_SEL && m == 4) || (e == 11 && m == 6)
}

/// Días asignados en la celda (empleado, mes). Cero en las celdas sin obra.
fn asignados(e: usize, m: usize) -> i32 {
    if (e == 7 && m == 9) || (m == 3 && e % 6 == 2) {
        0
    } else if dos_obras(e, m) {
        26
    } else {
        15 + ((e + m) % 4) as i32 * 3
    }
}

fn opciones_asig() -> ModelRc<AsigObraOpcionCelda> {
    let v: Vec<AsigObraOpcionCelda> = OBRAS_ASIG
        .iter()
        .enumerate()
        .map(|(j, o)| AsigObraOpcionCelda { id_obra: o.0.into(), numero: o.1.into(), tope: 30, color_idx: j as i32 })
        .collect();
    ModelRc::new(VecModel::from(v))
}

fn chips_asig(e: usize, m: usize) -> Vec<AsigObraChip> {
    let total = asignados(e, m);
    if total == 0 {
        return Vec::new();
    }
    let k = (e + m) % 3;
    let mut v = vec![AsigObraChip {
        id_obra: OBRAS_ASIG[k].0.into(),
        numero: OBRAS_ASIG[k].1.into(),
        dias: if dos_obras(e, m) { 18 } else { total },
        color_idx: k as i32,
        tope: 30,
    }];
    if dos_obras(e, m) {
        let k2 = (k + 1) % 3;
        v.push(AsigObraChip {
            id_obra: OBRAS_ASIG[k2].0.into(),
            numero: OBRAS_ASIG[k2].1.into(),
            dias: 8,
            color_idx: k2 as i32,
            tope: 30,
        });
    }
    v
}

fn celda_asig(e: usize, m: usize) -> AsigCelda {
    let asignados_mes = asignados(e, m);
    let obs = observacion(e, m);
    AsigCelda {
        existe: true,
        id_reporte: format!("RL-{:04}", e * 12 + m + 1).into(),
        etiqueta_mes: MESES_ASIG[m].into(),
        dias_cedula: 30,
        disponibles: 30 - asignados_mes,
        asignados: asignados_mes,
        obras: ModelRc::new(VecModel::from(chips_asig(e, m))),
        opciones: opciones_asig(),
        es_baja: e == 7 && m == 9,
        sin_obra: asignados_mes == 0,
        inconsistente: !obs.is_empty(),
        observacion: obs.into(),
        cedula_actualizada: e % 4 == 0 && m == 0,
    }
}

fn fila_asig(e: usize) -> AsigEmpleadoFila {
    let celdas: Vec<AsigCelda> = (0..MESES_ASIG.len()).map(|m| celda_asig(e, m)).collect();
    AsigEmpleadoFila {
        id_empleado: format!("EMP-{:03}", e + 1).into(),
        nombre: NOMBRES_EMPLEADOS[e].into(),
        nss: format!("{:011}", 52_017_898_700u64 + e as u64).into(),
        rfc: format!("HEJL{:06}KL{}", 780304 + e, e % 10).into(),
        num_obras: if (0..MESES_ASIG.len()).any(|m| dos_obras(e, m)) { 2 } else { 1 },
        tiene_inconsistencia: (0..MESES_ASIG.len()).any(|m| !observacion(e, m).is_empty()),
        cedula_actualizada: e % 4 == 0,
        celdas: ModelRc::new(VecModel::from(celdas)),
    }
}

/// Pestaña "Asignación por empleado" del reporte (reporte_tab_idx 1): 12 meses, 25 empleados, un empleado
/// seleccionado con su detalle, 3 celdas con discrepancia y observación larga, y celdas con dos obras.
fn escena_asig_discrepancias(a: &AppData) {
    a.set_reporte_tab_idx(1);
    a.set_reporte_liquidaciones_access_allowed(true);
    a.set_asig_meses(lista(&MESES_ASIG));

    let obras: Vec<AsigObraOpcion> = OBRAS_ASIG
        .iter()
        .enumerate()
        .map(|(k, o)| AsigObraOpcion {
            id_obra: o.0.into(),
            numero: o.1.into(),
            label: format!("{} · {}", o.1, o.2).into(),
            vigencia: o.3.into(),
            color_idx: k as i32,
        })
        .collect();
    a.set_asig_obras(ModelRc::new(VecModel::from(obras)));

    let filas: Vec<AsigEmpleadoFila> = (0..NOMBRES_EMPLEADOS.len()).map(fila_asig).collect();
    let total = (NOMBRES_EMPLEADOS.len() * MESES_ASIG.len()) as i32;
    let mut con_obra = 0i32;
    let mut inconsistencias = 0i32;
    for e in 0..NOMBRES_EMPLEADOS.len() {
        for m in 0..MESES_ASIG.len() {
            if asignados(e, m) > 0 {
                con_obra += 1;
            }
            if !observacion(e, m).is_empty() {
                inconsistencias += 1;
            }
        }
    }
    let cedula_actualizada = (0..NOMBRES_EMPLEADOS.len()).filter(|e| e % 4 == 0).count() as i32;

    a.set_asig_filas(ModelRc::new(VecModel::from(filas)));
    a.set_asig_total(total);
    a.set_asig_con_obra(con_obra);
    a.set_asig_sin_obra(total - con_obra);
    a.set_asig_inconsistencias(inconsistencias);
    a.set_asig_cedula_actualizada(cedula_actualizada);
    a.set_asig_porcentaje(con_obra as f32 / total.max(1) as f32 * 100.0);
    a.set_asig_escenario_texto("Escenario 2 · Discrepancias por fechas de obra".into());
    a.set_asig_filtro_idx(0);
    a.set_asig_busqueda("".into());
    a.set_asig_puede_deshacer(false);
    a.set_asig_procesando(false);

    a.set_asig_empleado_sel_id(format!("EMP-{:03}", EMP_SEL + 1).into());
    a.set_asig_empleado_sel_nombre(NOMBRES_EMPLEADOS[EMP_SEL].into());
    let detalle: Vec<AsigCelda> = (0..MESES_ASIG.len()).map(|m| celda_asig(EMP_SEL, m)).collect();
    a.set_asig_detalle(ModelRc::new(VecModel::from(detalle)));
}

/// Pestaña "Detalle de cuotas" del reporte con el filtro "Solo discrepancias" activo: las filas son las celdas con
/// discrepancia de la asignación, algunas marcadas.
fn escena_reporte_discrepancias(a: &AppData) {
    a.set_reporte_tab_idx(0);
    a.set_reporte_liquidaciones_access_allowed(true);

    let mut filas: Vec<ReporteLiquidacionRow> = Vec::new();
    for e in 0..NOMBRES_EMPLEADOS.len() {
        for m in 0..MESES_ASIG.len() {
            let obs = observacion(e, m);
            if obs.is_empty() {
                continue;
            }
            let n = filas.len();
            let k = (e + m) % 3;
            let dias = asignados(e, m);
            filas.push(ReporteLiquidacionRow {
                selected: n % 2 == 0,
                tiene_inconsistencia: true,
                observacion_validacion: obs.into(),
                idx: n as i32 + 1,
                id_reporte_liq: format!("RL-{:04}", e * 12 + m + 1).into(),
                id_liquidacion: format!("LIQ-{:05}", 14000 + e * 12 + m).into(),
                periodo: format!("2026/{:02} - {} 2026", m + 1, MESES_LARGOS[m]).into(),
                nss: format!("{:011}", 52_017_898_700u64 + e as u64).into(),
                rfc_curp: format!("HEJL{:06}KL{}", 780304 + e, e % 10).into(),
                nombre_trabajador: NOMBRES_EMPLEADOS[e].into(),
                pensionado: "NO".into(),
                registro_patronal: "A4455667788".into(),
                id_registro_obra: OBRAS_ASIG[k].0.into(),
                obra_numero: OBRAS_ASIG[k].1.into(),
                obra_label: format!("{} · {}", OBRAS_ASIG[k].1, OBRAS_ASIG[k].2).into(),
                vinculaciones_resumen: format!("{}-{}", OBRAS_ASIG[k].1, dias).into(),
                is_assigned: true,
                dias_cedula: 30,
                total_dias_obras: dias,
                dias_mismatch: true,
                ..Default::default()
            });
        }
    }

    let total = filas.len() as i32;
    let seleccionadas = filas.iter().filter(|f| f.selected).count() as i32;
    a.set_reporte_liquidaciones_list(ModelRc::new(VecModel::from(filas)));
    a.set_reporte_filter_solo_discrepancias(true);
    a.set_reporte_discrepancias_count(total);
    a.set_reporte_selected_count(seleccionadas);
    a.set_reporte_total_filtered(total);
    a.set_reporte_page_current(1);
    a.set_reporte_page_total(1);
    a.set_reporte_page_start_row(1);
    a.set_reporte_page_end_row(total);
}

fn guardar_png(dir: &Path, nombre: &str, buf: &SharedPixelBuffer<Rgba8Pixel>) -> std::io::Result<PathBuf> {
    let ruta = dir.join(format!("{nombre}.png"));
    let mut enc = png::Encoder::new(BufWriter::new(File::create(&ruta)?), buf.width(), buf.height());
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().map_err(std::io::Error::other)?;
    w.write_image_data(buf.as_bytes()).map_err(std::io::Error::other)?;
    w.finish().map_err(std::io::Error::other)?;
    Ok(ruta)
}

/// Indica si la captura `nombre` está en CAPTURA_VISTAS (sin filtro, se capturan todas).
fn incluida(filtro: Option<&str>, nombre: &str) -> bool {
    match filtro {
        None => true,
        Some(f) => f.split(',').any(|x| x == nombre),
    }
}

/// Pasos: vistas y escenas por cada tamaño, en ese orden.
fn pasos() -> Vec<Paso> {
    let filtro = std::env::var("CAPTURA_VISTAS").ok();
    // CAPTURA_ALTO fija el alto de todas las capturas, para ver lo que queda abajo de la vista.
    let alto_fijo: Option<u32> = std::env::var("CAPTURA_ALTO").ok().and_then(|v| v.parse().ok());
    let mut v = Vec::new();
    for (tn, ancho, alto) in TAMANOS {
        let alto = alto_fijo.unwrap_or(alto);
        for (id, vn) in VISTAS {
            if !incluida(filtro.as_deref(), vn) {
                continue;
            }
            v.push(Paso { nombre: format!("{vn}_{tn}"), ancho, alto, vista: id, sidebar: true, preparar: sin_preparar });
        }
        for esc in ESCENAS.iter() {
            if !incluida(filtro.as_deref(), esc.nombre) {
                continue;
            }
            v.push(Paso {
                nombre: format!("{}_{tn}", esc.nombre),
                ancho,
                alto,
                vista: esc.vista,
                sidebar: true,
                preparar: esc.preparar,
            });
        }
    }
    v
}

#[test]
#[ignore]
fn captura_vistas() {
    let dir = PathBuf::from(std::env::var("CAPTURA_DIR").unwrap_or_else(|_| "/tmp/capturas_ui".to_string()));
    fs::create_dir_all(&dir).expect("no se pudo crear CAPTURA_DIR");

    crate::fuentes_simbolos::registrar_respaldo_de_simbolos();
    let win = MainWindow::new().expect("no se pudo crear MainWindow");
    crate::form_errors::wire_callbacks(&win);
    win.window().set_size(slint::LogicalSize::new(1536.0, 816.0));
    llenar_datos(&win);
    // Igual que main.rs: la vista de nóminas decide sus columnas con el ancho que publica este callback.
    {
        let w = win.as_weak();
        win.global::<AppLogic>().on_view_resized(move |ancho| {
            if let Some(win) = w.upgrade() {
                win.global::<AppData>().set_window_width(ancho);
            }
        });
    }
    // Sin ventanas abiertas, F2–F10 y Ctrl+K deben responder: una bandera que nazca en true los apagaría siempre.
    assert!(win.get_atajos_activos(), "los atajos están apagados sin ninguna ventana abierta");
    win.show().expect("no se pudo mostrar la ventana");

    let pasos = Rc::new(pasos());
    let indice = Rc::new(Cell::new(0usize));
    let pngs = Rc::new(RefCell::new(Vec::<PathBuf>::new()));
    let timer = slint::Timer::default();
    {
        let w = win.as_weak();
        let pasos = pasos.clone();
        let indice = indice.clone();
        let pngs = pngs.clone();
        let dir = dir.clone();
        // Avisos de la escena en curso: se ponen un paso después de abrir el diálogo y se capturan en el siguiente.
        let errores_pendientes = RefCell::new(None);
        timer.start(slint::TimerMode::Repeated, INTERVALO, move || {
            let Some(win) = w.upgrade() else {
                let _ = slint::quit_event_loop();
                return;
            };
            if let Some((errores, titulo, general)) = errores_pendientes.take() {
                let a = win.global::<AppData>();
                a.set_form_errors(errores);
                a.set_form_error_titulo(titulo);
                a.set_form_error_general(general);
                win.window().request_redraw();
                return;
            }
            let i = indice.get();
            if i > pasos.len() {
                return; // el temporizador puede disparar otra vez antes de que termine el ciclo de eventos
            }
            if i > 0 {
                match win.window().take_snapshot() {
                    Ok(buf) => {
                        let Paso { nombre, ancho, alto, .. } = &pasos[i - 1];
                        let escala = win.window().scale_factor();
                        // Si el sistema recorta la ventana (pantalla más chica), la captura no es del tamaño pedido.
                        println!(
                            "{nombre}: pedido {ancho}x{alto} lógicos, capturado {}x{} px (escala {escala})",
                            buf.width(),
                            buf.height()
                        );
                        match guardar_png(&dir, nombre, &buf) {
                            Ok(r) => pngs.borrow_mut().push(r),
                            Err(e) => eprintln!("{nombre}: no se guardó: {e}"),
                        }
                    }
                    Err(e) => eprintln!("{}: sin captura: {e}", pasos[i - 1].nombre),
                }
            }
            if i >= pasos.len() {
                indice.set(i + 1);
                let _ = slint::quit_event_loop();
                return;
            }
            let Paso { vista, sidebar, ancho, alto, preparar, .. } = &pasos[i];
            let a = win.global::<AppData>();
            // Cierra modales y estado de la escena anterior (ya capturada) antes de preparar esta.
            limpiar_escena(&a);
            preparar(&a);
            // FormErrorBanner limpia los errores en `init`; si el modal o la vista se crean de forma
            // diferida, se vuelven a poner en el paso siguiente, antes de capturar, para que las escenas *_errores / err_* salgan completas.
            let errs_escena = a.get_form_errors();
            let err_titulo = a.get_form_error_titulo();
            let err_general = a.get_form_error_general();
            // Por debajo de 1280 px el menú es un cajón que la app mantiene cerrado (ver `sidebar_overlay`).
            a.set_is_sidebar_open(*sidebar && *ancho >= 1280);
            a.set_current_view(*vista);
            win.window().set_size(slint::LogicalSize::new(*ancho as f32, *alto as f32));
            win.window().request_redraw();
            if !err_general.is_empty() {
                errores_pendientes.replace(Some((errs_escena, err_titulo, err_general)));
            }
            // CAPTURA_RUEDA=<px>: baja el contenido bajo el centro de la ventana para ver el final de los formularios.
            if let Some(px) = std::env::var("CAPTURA_RUEDA").ok().and_then(|v| v.parse::<f32>().ok()) {
                let (w, centro) = (w.clone(), slint::LogicalPosition::new(*ancho as f32 / 2.0, *alto as f32 / 2.0));
                slint::Timer::single_shot(INTERVALO / 2, move || {
                    use slint::platform::WindowEvent;
                    let Some(win) = w.upgrade() else { return };
                    win.window().dispatch_event(WindowEvent::PointerMoved { position: centro });
                    win.window().dispatch_event(WindowEvent::PointerScrolled { position: centro, delta_x: 0.0, delta_y: -px });
                });
            }
            indice.set(i + 1);
        });
    }
    slint::run_event_loop().expect("event loop");
    drop(timer);
    println!("Capturas en {}: {}", dir.display(), pngs.borrow().len());
    assert_eq!(pngs.borrow().len(), pasos.len());
}

/// Al cambiar la búsqueda, la lista de Clientes vuelve arriba aunque se hubiera desplazado.
#[test]
#[ignore]
fn buscar_vuelve_arriba() {
    use slint::platform::WindowEvent;
    let win = MainWindow::new().expect("no se pudo crear MainWindow");
    win.window().set_size(slint::LogicalSize::new(1536.0, 816.0));
    llenar_datos(&win);
    win.global::<AppData>().set_current_view(1);
    win.show().expect("no se pudo mostrar la ventana");

    // Franja de la lista (debajo del buscador, sin su texto ni la barra de estado).
    fn lista(win: &MainWindow) -> Vec<u8> {
        let b = win.window().take_snapshot().expect("sin captura");
        let fila = b.width() as usize * 4;
        let (desde, hasta) = (b.height() as usize / 4, b.height() as usize * 9 / 10);
        b.as_bytes()[desde * fila..hasta * fila].to_vec()
    }
    let fotos = Rc::new(RefCell::new(Vec::<Vec<u8>>::new()));
    let paso = Rc::new(Cell::new(0));
    let timer = slint::Timer::default();
    {
        let (w, fotos, paso) = (win.as_weak(), fotos.clone(), paso.clone());
        timer.start(slint::TimerMode::Repeated, INTERVALO, move || {
            let Some(win) = w.upgrade() else { return };
            let position = slint::LogicalPosition::new(900.0, 500.0);
            match paso.get() {
                1 => {
                    fotos.borrow_mut().push(lista(&win));
                    win.window().dispatch_event(WindowEvent::PointerMoved { position });
                    win.window().dispatch_event(WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: -600.0 });
                }
                4 => {
                    fotos.borrow_mut().push(lista(&win));
                    win.global::<AppData>().set_clientes_search("cliente".into());
                    win.window().dispatch_event(WindowEvent::PointerMoved { position: slint::LogicalPosition::new(5.0, 5.0) });
                }
                7 => {
                    fotos.borrow_mut().push(lista(&win));
                    let _ = slint::quit_event_loop();
                }
                _ => {}
            }
            paso.set(paso.get() + 1);
        });
    }
    slint::run_event_loop().expect("event loop");
    drop(timer);
    let fotos = fotos.borrow();
    assert_eq!(fotos.len(), 3);
    assert!(fotos[0] != fotos[1], "la rueda no desplazó la lista: la prueba no demuestra nada");
    assert!(fotos[0] == fotos[2], "al buscar, la lista no volvió arriba");
}

/// Envía una tecla (pulsar y soltar) a la ventana, con Ctrl si se pide.
fn pulsar(win: &MainWindow, texto: impl Into<SharedString>, ctrl: bool) {
    use slint::platform::{Key, WindowEvent};
    let texto = texto.into();
    let control: SharedString = Key::Control.into();
    if ctrl {
        win.window().dispatch_event(WindowEvent::KeyPressed { text: control.clone() });
    }
    win.window().dispatch_event(WindowEvent::KeyPressed { text: texto.clone() });
    win.window().dispatch_event(WindowEvent::KeyReleased { text: texto });
    if ctrl {
        win.window().dispatch_event(WindowEvent::KeyReleased { text: control });
    }
}

/// Teclado de punta a punta sobre la ventana real:
/// 1. Escribir "13" en los días de una obra guarda 13 una sola vez (guardaba el 1 de la primera tecla).
/// 2. Los atajos siguen vivos aunque el campo que tenía el foco desaparezca al cambiar de vista.
#[test]
#[ignore]
fn teclado_dias_y_atajos() {
    use slint::platform::Key;
    const MAX_TABULADORES: usize = 40;

    let win = MainWindow::new().expect("no se pudo crear MainWindow");
    win.window().set_size(slint::LogicalSize::new(1536.0, 816.0));
    llenar_datos(&win);
    let a = win.global::<AppData>();
    escena_asig_discrepancias(&a);
    let mut celda = celda_asig(EMP_SEL, 0);
    let chips: Vec<AsigObraChip> = slint::Model::iter(&celda.obras)
        .take(1)
        .map(|c| AsigObraChip { dias: 2, tope: 30, ..c })
        .collect();
    assert_eq!(chips.len(), 1, "la escena necesita un mes con obra");
    celda.obras = ModelRc::new(VecModel::from(chips));
    a.set_asig_detalle(ModelRc::new(VecModel::from(vec![celda])));
    a.set_current_view(7);

    let dias = Rc::new(RefCell::new(Vec::<i32>::new()));
    let vistas = Rc::new(RefCell::new(Vec::<i32>::new()));
    {
        let dias = dias.clone();
        win.global::<AppLogic>().on_asig_cambiar_dias(move |_, _, d| dias.borrow_mut().push(d));
        let vistas = vistas.clone();
        win.global::<AppLogic>().on_navigate_view(move |v| vistas.borrow_mut().push(v));
    }
    win.show().expect("no se pudo mostrar la ventana");

    // Un paso cada 800 ms: más que la espera del campo (700 ms), para que cada intento termine antes del siguiente.
    let timer = slint::Timer::default();
    let (w, d) = (win.as_weak(), dias.clone());
    let paso = Cell::new(0usize);
    let fase = Cell::new(0usize);
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(800), move || {
        let Some(win) = w.upgrade() else { return };
        match fase.get() {
            0 if d.borrow().is_empty() && paso.get() < MAX_TABULADORES => {
                paso.set(paso.get() + 1);
                pulsar(&win, Key::Tab, false);
                pulsar(&win, "a", true);
                pulsar(&win, "1", false);
                pulsar(&win, "3", false);
            }
            0 => {
                // El buscador de Revisiones toma el foco y desaparece con su vista
                win.global::<AppData>().set_current_view(3);
                fase.set(1);
            }
            1 => {
                pulsar(&win, "k", true);
                win.global::<AppData>().set_current_view(2);
                fase.set(2);
            }
            2 => {
                pulsar(&win, Key::F2, false);
                fase.set(3);
            }
            _ => {
                let _ = slint::quit_event_loop();
            }
        }
    });
    slint::run_event_loop().expect("event loop");
    drop(timer);
    assert_eq!(*dias.borrow(), vec![13], "los días deben guardarse completos y una sola vez");
    assert_eq!(*vistas.borrow(), vec![1], "F2 debe responder después de cambiar de vista");
}

/// Escape cierra el explorador de carpetas y, después, la ventana sobre la que se abrió.
#[test]
#[ignore]
fn escape_tras_el_explorador() {
    use slint::platform::Key;

    let win = MainWindow::new().expect("no se pudo crear MainWindow");
    win.window().set_size(slint::LogicalSize::new(1536.0, 816.0));
    llenar_datos(&win);
    win.global::<AppData>().set_mov_mostrar(true);

    let cierres = Rc::new(RefCell::new(Vec::<&str>::new()));
    let (w, c) = (win.as_weak(), cierres.clone());
    win.global::<AppLogic>().on_explorador_cancelar(move || {
        c.borrow_mut().push("explorador");
        if let Some(win) = w.upgrade() {
            win.global::<AppData>().set_show_explorador_carpeta(false);
        }
    });
    let c = cierres.clone();
    win.global::<AppLogic>().on_movimientos_cerrar(move || c.borrow_mut().push("movimientos"));
    win.show().expect("no se pudo mostrar la ventana");

    let timer = slint::Timer::default();
    let w = win.as_weak();
    let fase = Cell::new(0usize);
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(400), move || {
        let Some(win) = w.upgrade() else { return };
        match fase.get() {
            0 => win.global::<AppData>().set_show_explorador_carpeta(true),
            1 | 2 => pulsar(&win, Key::Escape, false),
            _ => {
                let _ = slint::quit_event_loop();
            }
        }
        fase.set(fase.get() + 1);
    });
    slint::run_event_loop().expect("event loop");
    drop(timer);
    assert_eq!(*cierres.borrow(), ["explorador", "movimientos"]);
}

/// Escape cierra primero el panel «Salario por persona» y después el modal de movimientos.
#[test]
#[ignore]
fn escape_cierra_personas_y_despues_movimientos() {
    use slint::platform::Key;

    let win = MainWindow::new().expect("no se pudo crear MainWindow");
    win.window().set_size(slint::LogicalSize::new(1536.0, 816.0));
    llenar_datos(&win);
    escena_movimientos_personas(&win.global::<AppData>());

    let cierres = Rc::new(RefCell::new(Vec::<&str>::new()));
    let (w, c) = (win.as_weak(), cierres.clone());
    win.global::<AppLogic>().on_movimientos_personas_cerrar(move || {
        c.borrow_mut().push("personas");
        if let Some(win) = w.upgrade() {
            win.global::<AppData>().set_mov_personas_abierto(false);
        }
    });
    let (w, c) = (win.as_weak(), cierres.clone());
    win.global::<AppLogic>().on_movimientos_cerrar(move || {
        c.borrow_mut().push("movimientos");
        if let Some(win) = w.upgrade() {
            win.global::<AppData>().set_mov_mostrar(false);
        }
    });
    win.show().expect("no se pudo mostrar la ventana");

    let timer = slint::Timer::default();
    let w = win.as_weak();
    let fase = Cell::new(0usize);
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(400), move || {
        let Some(win) = w.upgrade() else { return };
        match fase.get() {
            // Con el cursor en la cantidad: «Usar el general» quita ese campo y Escape debe seguir funcionando
            0 | 4 => clic(&win, 1000.0, 624.0),
            1 => clic(&win, 732.0, 622.0),
            2 | 6 => pulsar(&win, Key::Escape, false),
            3 => {
                let a = win.global::<AppData>();
                a.set_mov_personas_modo(1);
                a.set_mov_personas_abierto(true);
            }
            // El panel se cierra con el cursor en su campo
            5 => win.global::<AppData>().set_mov_personas_abierto(false),
            _ => {
                let _ = slint::quit_event_loop();
            }
        }
        fase.set(fase.get() + 1);
    });
    slint::run_event_loop().expect("event loop");
    drop(timer);
    assert_eq!(*cierres.borrow(), ["personas", "movimientos"]);
}

/// Escribe y borra en un campo de fecha real: la máscara no debe volver a poner la «/» que se borra.
#[test]
#[ignore]
fn fecha_se_borra_con_teclado() {
    use slint::platform::Key;

    let win = MainWindow::new().expect("no se pudo crear MainWindow");
    win.window().set_size(slint::LogicalSize::new(1536.0, 816.0));
    llenar_datos(&win);
    crate::registrar_ayudas_fecha(&win);
    let a = win.global::<AppData>();
    escena_plazos_tramite(&a);
    a.set_plazos_notif_invitacion("".into());
    a.set_current_view(3);
    win.show().expect("no se pudo mostrar la ventana");

    let vistos = Rc::new(RefCell::new(Vec::<String>::new()));
    let timer = slint::Timer::default();
    let (w, v) = (win.as_weak(), vistos.clone());
    let paso = Cell::new(0usize);
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(150), move || {
        let Some(win) = w.upgrade() else { return };
        let valor = || win.global::<AppData>().get_plazos_notif_invitacion().to_string();
        paso.set(paso.get() + 1);
        if v.borrow().is_empty() {
            // Se avanza con el tabulador hasta que la tecla llega al primer campo de fecha.
            pulsar(&win, Key::Tab, false);
            pulsar(&win, "0", false);
            if valor() == "0" {
                for c in ["5", "1", "2", "2", "0", "2", "5"] {
                    pulsar(&win, c, false);
                }
                v.borrow_mut().push(valor());
            } else if paso.get() > 40 {
                let _ = slint::quit_event_loop();
            }
        } else if v.borrow().len() <= 10 {
            pulsar(&win, Key::Backspace, false);
            v.borrow_mut().push(valor());
        } else {
            let _ = slint::quit_event_loop();
        }
    });
    slint::run_event_loop().expect("event loop");
    drop(timer);
    assert_eq!(
        *vistos.borrow(),
        [
            "05/12/2025", "05/12/202", "05/12/20", "05/12/2", "05/12/", "05/12", "05/1", "05/", "05", "0", ""
        ]
    );
}

/// Borra y escribe en el primer campo «D. Obra (Edit.)» del diálogo por lote sin perder el foco.
#[test]
#[ignore]
fn dias_batch_lote_se_edita_con_teclado() {
    use slint::platform::Key;
    const MAX_TABULADORES: usize = 80;

    let win = MainWindow::new().expect("no se pudo crear MainWindow");
    win.window().set_size(slint::LogicalSize::new(1536.0, 816.0));
    llenar_datos(&win);
    let a = win.global::<AppData>();
    escena_rep_lote(&a);
    let mut trabajadores: Vec<ReporteBatchWorkerItem> =
        slint::Model::iter(&a.get_reporte_batch_edit_workers()).collect();
    assert_eq!(trabajadores.len(), 6, "la escena rep_lote debe cargar 6 trabajadores");
    trabajadores[0].dias_obra = 30;
    trabajadores[0].dias_obra_str = "30".into();
    trabajadores[0].tope_max = 30;
    trabajadores[0].total_disponibles = 30;
    let iniciales = trabajadores.clone();
    a.set_reporte_batch_edit_workers(ModelRc::new(VecModel::from(trabajadores)));
    a.set_current_view(7);

    let eventos = Rc::new(RefCell::new(Vec::<(String, String)>::new()));
    {
        let w = win.as_weak();
        let ev = eventos.clone();
        win.global::<AppLogic>().on_reporte_batch_worker_dias_changed(move |id, texto| {
            ev.borrow_mut().push((id.to_string(), texto.to_string()));
            if let Some(win) = w.upgrade() {
                let modelo = win.global::<AppData>().get_reporte_batch_edit_workers();
                crate::reporte_view_logic::aplicar_dias_lote(&modelo, &id, &texto);
            }
        });
    }
    win.show().expect("no se pudo mostrar la ventana");

    let timer = slint::Timer::default();
    let (w, ev) = (win.as_weak(), eventos.clone());
    let paso = Cell::new(0usize);
    let fase = Cell::new(0usize);
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(150), move || {
        let Some(win) = w.upgrade() else { return };
        match fase.get() {
            0 => {
                paso.set(paso.get() + 1);
                // Se avanza con el tabulador hasta que el borrado llega al primer campo «D. Obra (Edit.)».
                pulsar(&win, Key::Tab, false);
                pulsar(&win, Key::Backspace, false);
                if !ev.borrow().is_empty() {
                    fase.set(1);
                } else if paso.get() >= MAX_TABULADORES {
                    let _ = slint::quit_event_loop();
                }
            }
            1 => {
                pulsar(&win, Key::Backspace, false);
                fase.set(2);
            }
            2 => {
                pulsar(&win, "2", false);
                fase.set(3);
            }
            3 => {
                pulsar(&win, "0", false);
                fase.set(4);
            }
            _ => {
                let _ = slint::quit_event_loop();
            }
        }
    });
    slint::run_event_loop().expect("event loop");
    drop(timer);

    assert_eq!(
        eventos.borrow().first().map(|(id, _)| id.as_str()),
        Some("bw0"),
        "el tabulador debe llegar al primer campo «D. Obra (Edit.)» (bw0)"
    );
    assert_eq!(
        eventos.borrow().last().map(|(id, t)| (id.as_str(), t.as_str())),
        Some(("bw0", "20")),
        "el campo debe seguir recibiendo teclas hasta escribir 20"
    );

    let modelo_final = win.global::<AppData>().get_reporte_batch_edit_workers();
    let finales: Vec<ReporteBatchWorkerItem> = slint::Model::iter(&modelo_final).collect();
    assert_eq!(finales.len(), iniciales.len());
    assert_eq!(finales[0].dias_obra, 20, "el primer trabajador debe quedar en 20 días");
    assert_eq!(finales[0].dias_obra_str.as_str(), "20");
    assert_eq!(&finales[1..], &iniciales[1..], "las demás filas deben seguir iguales");
}

/// Abre el diálogo «editar nómina», escribe 1500 en el primer concepto y verifica que llega completo.
#[test]
#[ignore]
fn edit_nomina_importe_se_edita_con_teclado() {
    use crate::db::nominas_reporte::NominaConceptoEditableDb;
    use crate::nominas_view_logic::{actualizar_conceptos_en_modelo, fmt_money, total_conceptos};
    use slint::platform::Key;
    const MAX_TABULADORES: usize = 80;

    let win = MainWindow::new().expect("no se pudo crear MainWindow");
    win.window().set_size(slint::LogicalSize::new(1536.0, 816.0));
    llenar_datos(&win);
    let a = win.global::<AppData>();
    a.set_is_sidebar_open(false);
    a.set_window_width(1536.0);
    a.set_current_view(9);

    let iniciales = vec![
        NominaEditableConceptoItem {
            id_detalle: "det-1".into(),
            id_concepto: "con-1".into(),
            clave: "001".into(),
            concepto: "Sueldos de Prueba".into(),
            importe_original: 1000.0,
            importe_original_str: "$1,000.00".into(),
            importe_actual_str: "$1,000.00".into(),
        },
        NominaEditableConceptoItem {
            id_detalle: "det-2".into(),
            id_concepto: "con-2".into(),
            clave: "002".into(),
            concepto: "Bono de Prueba".into(),
            importe_original: 500.0,
            importe_original_str: "$500.00".into(),
            importe_actual_str: "$500.00".into(),
        },
    ];
    let estado = Rc::new(RefCell::new(vec![
        NominaConceptoEditableDb {
            id_detalle: uuid::Uuid::from_u128(1),
            id_concepto: uuid::Uuid::from_u128(11),
            clave: "001".into(),
            concepto: "Sueldos de Prueba".into(),
            importe_original: 1000.0,
            importe: 1000.0,
        },
        NominaConceptoEditableDb {
            id_detalle: uuid::Uuid::from_u128(2),
            id_concepto: uuid::Uuid::from_u128(12),
            clave: "002".into(),
            concepto: "Bono de Prueba".into(),
            importe_original: 500.0,
            importe: 500.0,
        },
    ]));
    a.set_nominas_edit_empleado("PEREZ LOPEZ PRUEBA".into());
    a.set_nominas_edit_periodo("ABRIL / 2026".into());
    a.set_nominas_edit_dias_original_str("15".into());
    a.set_nominas_edit_dias_input("15".into());
    a.set_nominas_edit_conceptos(ModelRc::new(VecModel::from(iniciales.clone())));
    a.set_nominas_edit_total_str("$1,500.00".into());
    a.set_nominas_edit_is_baja(false);
    a.set_nominas_show_edit_modal(true);

    let eventos = Rc::new(RefCell::new(Vec::<(i32, String)>::new()));
    {
        let w = win.as_weak();
        let ev = eventos.clone();
        let st = estado.clone();
        win.global::<AppLogic>().on_nominas_edit_update_concepto(move |idx, texto| {
            ev.borrow_mut().push((idx, texto.to_string()));
            let clean = texto.replace('$', "").replace(',', "").trim().to_string();
            if let Ok(monto) = clean.parse::<f64>() {
                let mut conceptos = st.borrow_mut();
                let i = idx as usize;
                if i < conceptos.len() {
                    conceptos[i].importe = monto;
                    let total = total_conceptos(&conceptos);
                    let nuevas: Vec<NominaEditableConceptoItem> = conceptos
                        .iter()
                        .map(|c| NominaEditableConceptoItem {
                            id_detalle: if c.clave == "001" { "det-1" } else { "det-2" }.into(),
                            id_concepto: if c.clave == "001" { "con-1" } else { "con-2" }.into(),
                            clave: c.clave.clone().into(),
                            concepto: c.concepto.clone().into(),
                            importe_original: c.importe_original as f32,
                            importe_original_str: fmt_money(c.importe_original).into(),
                            importe_actual_str: fmt_money(c.importe).into(),
                        })
                        .collect();
                    if let Some(win) = w.upgrade() {
                        let d = win.global::<AppData>();
                        let modelo = d.get_nominas_edit_conceptos();
                        if !actualizar_conceptos_en_modelo(&modelo, &nuevas) {
                            d.set_nominas_edit_conceptos(ModelRc::new(VecModel::from(nuevas)));
                        }
                        d.set_nominas_edit_total_str(fmt_money(total).into());
                    }
                }
            }
        });
    }
    win.show().expect("no se pudo mostrar la ventana");

    let timer = slint::Timer::default();
    let (w, ev) = (win.as_weak(), eventos.clone());
    let paso = Cell::new(0usize);
    let fase = Cell::new(0usize);
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(150), move || {
        let Some(win) = w.upgrade() else { return };
        match fase.get() {
            0 => {
                paso.set(paso.get() + 1);
                pulsar(&win, Key::Tab, false);
                pulsar(&win, Key::Backspace, false);
                if !ev.borrow().is_empty() {
                    fase.set(1);
                } else if paso.get() >= MAX_TABULADORES {
                    let _ = slint::quit_event_loop();
                }
            }
            1 => {
                pulsar(&win, "a", true);
                pulsar(&win, Key::Backspace, false);
                fase.set(2);
            }
            2 => {
                pulsar(&win, "1", false);
                fase.set(3);
            }
            3 => {
                pulsar(&win, "5", false);
                fase.set(4);
            }
            4 => {
                pulsar(&win, "0", false);
                fase.set(5);
            }
            5 => {
                pulsar(&win, "0", false);
                fase.set(6);
            }
            _ => {
                let _ = slint::quit_event_loop();
            }
        }
    });
    slint::run_event_loop().expect("event loop");
    drop(timer);

    assert_eq!(
        eventos.borrow().first().map(|(i, _)| *i),
        Some(0),
        "el tabulador debe llegar al primer importe editable"
    );
    assert_eq!(
        eventos.borrow().last().map(|(i, t)| (*i, t.as_str())),
        Some((0, "1500")),
        "el campo debe seguir recibiendo teclas hasta escribir 1500"
    );
    let modelo_final = win.global::<AppData>().get_nominas_edit_conceptos();
    let finales: Vec<NominaEditableConceptoItem> = slint::Model::iter(&modelo_final).collect();
    assert_eq!(finales.len(), iniciales.len());
    assert_eq!(finales[0].importe_actual_str.as_str(), "$1,500.00");
    assert_eq!(finales[1], iniciales[1], "las demás filas deben seguir iguales");
    assert_eq!(win.global::<AppData>().get_nominas_edit_total_str().as_str(), "$2,000.00");
}

/// Simula mover el puntero, pulsar y soltar el botón izquierdo en una coordenada lógica.
fn clic(win: &MainWindow, x: f32, y: f32) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let position = slint::LogicalPosition::new(x, y);
    win.window().dispatch_event(WindowEvent::PointerMoved { position });
    win.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    win.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
}

/// Recorre la franja de botones de las filas de nóminas y comprueba que responden a clic.
#[test]
#[ignore]
fn botones_nominas_responden_a_clic() {
    let win = MainWindow::new().expect("no se pudo crear MainWindow");
    win.window().set_size(slint::LogicalSize::new(2200.0, 900.0));
    llenar_datos(&win);
    let a = win.global::<AppData>();
    a.set_is_sidebar_open(false);
    a.set_window_width(2200.0);
    a.set_nominas_table_min_width(2010.0);

    let filas: Vec<NominaRow> = (0..10)
        .map(|i| NominaRow {
            idx: i + 1,
            id_nomina: format!("nom-{i}").into(),
            id_empleado: format!("emp-{i}").into(),
            nombre_trabajador: format!("TRABAJADOR PRUEBA {i}").into(),
            nss: format!("0019990000{i}").into(),
            periodo_str: "ABRIL / 2026".into(),
            num_dias_pagados_str: "15".into(),
            dias_obra_str: "15".into(),
            dias_cedula_str: "15".into(),
            dias_delta_str: "0".into(),
            dias_coinciden: true,
            total_percepciones_str: "$5,000.00".into(),
            row_bg_color: slint::Color::from_rgb_u8(255, 255, 255),
            row_hover_color: slint::Color::from_rgb_u8(248, 250, 252),
            ..Default::default()
        })
        .collect();
    a.set_nominas_list(ModelRc::new(VecModel::from(filas)));
    a.set_current_view(9);

    let ediciones = Rc::new(RefCell::new(Vec::<String>::new()));
    let copias = Rc::new(RefCell::new(Vec::<(String, String)>::new()));
    {
        let ed = ediciones.clone();
        win.global::<AppLogic>().on_nominas_open_edit(move |id| {
            ed.borrow_mut().push(id.to_string());
        });
        let cp = copias.clone();
        win.global::<AppLogic>().on_nominas_open_copy_modal(move |id_emp, id_nom| {
            cp.borrow_mut().push((id_emp.to_string(), id_nom.to_string()));
        });
    }
    win.show().expect("no se pudo mostrar la ventana");

    let timer = slint::Timer::default();
    let w = win.as_weak();
    let paso = Cell::new(0usize);
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(250), move || {
        let Some(win) = w.upgrade() else { return };
        if paso.get() == 1 {
            for ix in (1690..=1840).step_by(15) {
                for iy in (300..=820).step_by(18) {
                    clic(&win, ix as f32, iy as f32);
                }
            }
            let _ = slint::quit_event_loop();
        }
        paso.set(paso.get() + 1);
    });
    slint::run_event_loop().expect("event loop");
    drop(timer);

    assert!(
        !ediciones.borrow().is_empty() && ediciones.borrow().iter().all(|id| id.starts_with("nom-")),
        "el botón «Días» de nóminas no respondió a clic"
    );
    assert!(
        !copias.borrow().is_empty()
            && copias.borrow().iter().all(|(e, n)| e.starts_with("emp-") && n.starts_with("nom-")),
        "el botón «Copiar» de nóminas no respondió a clic"
    );
}

/// Recorre la franja de botones «Eliminar» de días festivos y comprueba que responden a clic.
#[test]
#[ignore]
fn boton_eliminar_festivo_responde_a_clic() {
    let win = MainWindow::new().expect("no se pudo crear MainWindow");
    win.window().set_size(slint::LogicalSize::new(1536.0, 900.0));
    llenar_datos(&win);
    let a = win.global::<AppData>();
    a.set_is_sidebar_open(false);
    a.set_window_width(1536.0);
    a.set_cal_active_tab(1);

    let festivos: Vec<CalendarHolidayItem> = (0..10)
        .map(|i| CalendarHolidayItem {
            id: format!("hol-{i}").into(),
            fecha_str: format!("{:02}/05/2026", i + 1).into(),
            fecha_iso: format!("2026-05-{:02}", i + 1).into(),
            dia_semana: "Lunes".into(),
            motivo: format!("Festivo de prueba {i}").into(),
            es_sistema: false,
        })
        .collect();
    a.set_cal_holidays_list(ModelRc::new(VecModel::from(festivos)));
    a.set_current_view(8);

    let eliminados = Rc::new(RefCell::new(Vec::<String>::new()));
    {
        let el = eliminados.clone();
        win.global::<AppLogic>().on_cal_prompt_delete_holiday(move |id, _, _| {
            el.borrow_mut().push(id.to_string());
        });
    }
    win.show().expect("no se pudo mostrar la ventana");

    let timer = slint::Timer::default();
    let w = win.as_weak();
    let paso = Cell::new(0usize);
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(250), move || {
        let Some(win) = w.upgrade() else { return };
        if paso.get() == 1 {
            for ix in (1340..=1500).step_by(20) {
                for iy in (240..=780).step_by(18) {
                    clic(&win, ix as f32, iy as f32);
                }
            }
            let _ = slint::quit_event_loop();
        }
        paso.set(paso.get() + 1);
    });
    slint::run_event_loop().expect("event loop");
    drop(timer);

    assert!(
        !eliminados.borrow().is_empty() && eliminados.borrow().iter().all(|id| id.starts_with("hol-")),
        "el botón «Eliminar» de días festivos no respondió a clic"
    );
}

#[test]
fn escenas_dialogos_reporte_registradas_en_vista_7() {
    let esperadas = [
        "rep_editar",
        "rep_agregar_obra",
        "rep_lote",
        "rep_orden",
        "rep_empleados",
        "rep_elegir_obras",
        "rep_entregable",
        "rep_entregable_historial",
    ];
    for nombre in esperadas {
        let escena = ESCENAS
            .iter()
            .find(|e| e.nombre == nombre)
            .unwrap_or_else(|| panic!("falta la escena {nombre}"));
        assert_eq!(escena.vista, 7, "la escena {nombre} debe abrirse en la vista 7");
    }
    assert!(OBRA_LARGA_REP.chars().count() >= 80, "la obra larga debe medir alrededor de 90 caracteres");
    assert_eq!(obras_rep_seis().len(), 6);
}

#[test]
fn escena_cal_festivos_registrada_con_oficiales_y_personalizado() {
    let escena = ESCENAS
        .iter()
        .find(|e| e.nombre == "cal_festivos")
        .expect("falta la escena cal_festivos");
    assert_eq!(escena.vista, 8, "cal_festivos debe abrirse en la vista 8");

    let festivos = festivos_ejemplo_cal();
    let oficiales = festivos.iter().filter(|h| h.es_sistema).count();
    let personalizados = festivos.iter().filter(|h| !h.es_sistema).count();
    assert!(oficiales >= 1, "debe incluir festivos oficiales");
    assert_eq!(personalizados, 1, "debe incluir un festivo personalizado");
    assert!(festivos.iter().all(|h| {
        !h.id.is_empty()
            && !h.fecha_str.is_empty()
            && h.fecha_iso.starts_with("2026-")
            && !h.dia_semana.is_empty()
            && !h.motivo.is_empty()
    }));
}

#[test]
fn escena_asig_obra_tiene_dos_obras_y_revision_larga() {
    let escena = ESCENAS
        .iter()
        .find(|e| e.nombre == "asig_obra")
        .expect("falta la escena asig_obra");
    assert_eq!(escena.vista, 7, "asig_obra debe abrirse en la vista 7");

    let tarjetas = obras_escena_asig_obra();
    assert_eq!(tarjetas.len(), 2, "debe mostrar dos obras");
    let segunda = &tarjetas[1];
    assert_eq!(segunda.numero.as_str(), "C0000101");
    assert_eq!(
        segunda.label.as_str(),
        "EDIFICACION COMERCIAL Y ESTACIONAMIENTO SUBTERRANEO DE PRUEBA ETAPA DOS"
    );
    assert_ne!(segunda.label, segunda.numero, "la etiqueta debe ser distinta del número");
    assert_eq!(
        format!("{} · {}", segunda.numero, segunda.label),
        "C0000101 · EDIFICACION COMERCIAL Y ESTACIONAMIENTO SUBTERRANEO DE PRUEBA ETAPA DOS"
    );
    assert!(!ASIG_OBRA_REV_FOLIO.is_empty());
    assert_eq!(
        ASIG_OBRA_REV_NOMBRE,
        "REVISION FICTICIA JUNIO JULIO 2025 EDIFICIO CORPORATIVO"
    );
}

#[test]
fn escenas_modales_nominas_registradas_con_datos_largos() {
    for nombre in ["nom_editar", "nom_copiar", "nom_percepciones", "nom_faltantes"] {
        let escena = ESCENAS
            .iter()
            .find(|e| e.nombre == nombre)
            .unwrap_or_else(|| panic!("falta la escena {nombre}"));
        assert_eq!(escena.vista, 9, "la escena {nombre} debe abrirse en la vista 9");
    }

    let conceptos = conceptos_editables_nom_prueba();
    assert!(conceptos.len() >= 3);
    assert!(conceptos
        .iter()
        .any(|c| c.concepto.as_str() == CONCEPTO_LARGO_NOM_PRUEBA));

    let faltantes = faltantes_nom_prueba();
    assert_eq!(faltantes.len(), 4);
    assert_eq!(faltantes.iter().filter(|f| f.selected).count(), 1);
    assert!(faltantes
        .iter()
        .any(|f| f.template_label.chars().count() >= 50));
}

const ESCENAS_ERRORES: [(&str, i32, &[&str]); 21] = [
    ("err_festivo", 8, &["fecha", "motivo"]),
    ("err_festivo_eliminar", 8, &[]),
    (
        "err_cliente_nuevo",
        1,
        &[
            "nombre",
            "rfc",
            "curp",
            "razon_social",
            "representante_legal",
            "tipo_persona",
            "regimen",
        ],
    ),
    (
        "err_cliente_editar",
        1,
        &[
            "nombre",
            "rfc",
            "curp",
            "razon_social",
            "representante_legal",
            "tipo_persona",
            "regimen",
        ],
    ),
    ("err_empleado", 5, &["nombre", "rfc", "nss", "curp"]),
    ("err_rp", 2, &["registro", "codigo_postal", "prima"]),
    (
        "err_obra",
        4,
        &[
            "numero",
            "clase",
            "tipo_obra",
            "ubicacion",
            "fecha_inicio",
            "fecha_fin",
            "superficie",
            "monto",
            "delegacion",
            "subdelegacion",
        ],
    ),
    (
        "err_revision",
        3,
        &[
            "nombre",
            "folio",
            "concepto",
            "f_ent_imss",
            "f_aprob_imss",
            "f_ent_rev",
            "periodo_inicio",
            "periodo_fin",
            "f_aprob_pror",
        ],
    ),
    (
        "err_revisiones_lote",
        3,
        &["gen_prefijo", "gen_folio", "gen_desde", "gen_cantidad"],
    ),
    (
        "err_plazos",
        3,
        &[
            "plazos_notif_invitacion",
            "plazos_solicitud_prorroga",
            "plazos_notif_complementaria",
            "plazos_entrega_complementaria",
            "plazos_notif_diferencias",
            "plazos_respuesta_diferencias",
            "plazos_conclusion_imss",
            "plazos_notif_no_validacion",
            "plazos_entrega_retomar",
        ],
    ),
    ("err_seguimiento", 8, &[]),
    (
        "err_escritos",
        9,
        &[
            "escritos_retomar_oficio",
            "escritos_retomar_fecha",
            "escritos_retomar_notificacion",
            "escritos_retomar_importe",
        ],
    ),
    ("err_movimientos", 9, &["mov_sdi_propuesto", "mov_guia"]),
    ("err_nom_editar", 9, &["dias"]),
    ("err_nom_copiar", 9, &["anio", "dias"]),
    ("err_liq_agregar", 7, &["dias_obra"]),
    ("err_liq_lote", 7, &["dias_cedula", "dias_obra"]),
    ("err_liq_3", 7, &[]),
    ("err_nominas_4", 9, &["sdi_propuesto", "factor_integracion"]),
    ("err_duplicados", 5, &[]),
    ("err_carga", 6, &[]),
];

#[test]
fn escenas_errores_formularios_registradas() {
    for (nombre, vista_esperada, _) in ESCENAS_ERRORES {
        let escena = ESCENAS
            .iter()
            .find(|e| e.nombre == nombre)
            .unwrap_or_else(|| panic!("falta la escena {nombre}"));
        assert_eq!(escena.vista, vista_esperada, "vista incorrecta en {nombre}");
    }
    let errs_cli = errores_campos_cliente();
    assert_eq!(errs_cli.len(), 7);
    assert!(errs_cli.tiene("nombre") && errs_cli.tiene("rfc") && errs_cli.tiene("regimen"));
}

#[test]
#[ignore]
fn escenas_errores_formularios_abren_y_limpian() {
    let win = MainWindow::new().expect("no se pudo crear MainWindow");
    let a = win.global::<AppData>();

    for (nombre, _, campos) in ESCENAS_ERRORES {
        let escena = ESCENAS
            .iter()
            .find(|e| e.nombre == nombre)
            .unwrap_or_else(|| panic!("falta la escena {nombre}"));
        limpiar_escena(&a);
        (escena.preparar)(&a);
        assert!(
            !a.get_form_error_general().is_empty(),
            "{nombre} debe mostrar el banner general"
        );
        let errs: Vec<CampoErrorUi> = slint::Model::iter(&a.get_form_errors()).collect();
        assert_eq!(
            errs.len(),
            campos.len(),
            "{nombre}: cantidad de errores por campo inesperada"
        );
        for campo in campos {
            assert!(
                errs.iter()
                    .any(|e| e.campo.as_str() == *campo && !e.mensaje.is_empty()),
                "{nombre}: falta error para el campo {campo}"
            );
        }
        limpiar_escena(&a);
        assert!(a.get_form_error_general().is_empty());
        assert_eq!(slint::Model::iter(&a.get_form_errors()).count(), 0);
        assert!(!a.get_cal_show_add_holiday_modal());
        assert!(!a.get_cal_show_delete_holiday_modal());
        assert!(!a.get_show_new_cliente_modal());
        assert!(!a.get_show_edit_cliente_modal());
        assert!(!a.get_show_edit_empleado_panel());
        assert!(!a.get_show_rp_modal());
        assert!(!a.get_show_obra_modal());
        assert!(!a.get_show_revision_modal());
        assert!(!a.get_show_revisiones_lote_modal());
        assert!(!a.get_plazos_mostrar());
        assert!(!a.get_seguimiento_mostrar());
        assert!(!a.get_escritos_mostrar());
        assert!(!a.get_mov_mostrar());
        assert!(!a.get_nominas_show_edit_modal());
        assert!(!a.get_nominas_show_copy_modal());
        assert!(!a.get_show_reporte_add_obra_modal());
        assert!(!a.get_show_reporte_batch_edit_modal());
        assert!(!a.get_show_reporte_export_sua_modal());
        assert!(!a.get_papel_trabajo_mostrar());
        assert!(!a.get_show_duplicados_modal());
        assert!(!a.get_show_carga_adv_modal());
    }
}

fn resolver_escenas_errores() -> Vec<(&'static str, i32, fn(&AppData))> {
    ESCENAS_ERRORES
        .iter()
        .map(|(nombre, vista_esperada, _)| {
            let escena = ESCENAS
                .iter()
                .find(|e| e.nombre == *nombre)
                .unwrap_or_else(|| panic!("falta la escena {nombre}"));
            assert_eq!(escena.vista, *vista_esperada, "vista incorrecta en {nombre}");
            (escena.nombre, escena.vista, escena.preparar)
        })
        .collect()
}

#[test]
fn escenas_errores_sin_duplicados() {
    let mut vistas = std::collections::HashSet::new();
    let resueltas = resolver_escenas_errores();
    assert_eq!(resueltas.len(), ESCENAS_ERRORES.len());
    for (nombre, _, _) in resueltas {
        assert!(vistas.insert(nombre), "escena de error duplicada: {nombre}");
    }
}

/// Abre una por una las escenas de `ESCENAS_ERRORES` a 1093×545 con los errores visibles
/// (incluidos los campos marcados en rojo), toma captura y comprueba que ninguna cierra la app.
#[test]
#[ignore]
fn formularios_con_errores_no_cierran_la_app() {
    const ANCHO: f32 = 1093.0;
    const ALTO: f32 = 545.0;

    crate::fuentes_simbolos::registrar_respaldo_de_simbolos();
    let win = MainWindow::new().expect("no se pudo crear MainWindow");
    crate::form_errors::wire_callbacks(&win);
    win.window().set_size(slint::LogicalSize::new(ANCHO, ALTO));
    llenar_datos(&win);
    {
        let w = win.as_weak();
        win.global::<AppLogic>().on_view_resized(move |ancho| {
            if let Some(win) = w.upgrade() {
                win.global::<AppData>().set_window_width(ancho);
            }
        });
    }
    let a = win.global::<AppData>();
    a.set_is_sidebar_open(false);
    a.set_window_width(ANCHO);
    win.show().expect("no se pudo mostrar la ventana");

    let escenas = Rc::new(resolver_escenas_errores());
    let indice = Rc::new(Cell::new(0usize));
    let fase = Cell::new(0u8);
    let terminada = Cell::new(false);
    let recorridas = Rc::new(RefCell::new(Vec::<&'static str>::new()));
    let fallos = Rc::new(RefCell::new(Vec::<String>::new()));
    let errores_pendientes: RefCell<Option<(ModelRc<CampoErrorUi>, SharedString, SharedString)>> =
        RefCell::new(None);

    let timer = slint::Timer::default();
    {
        let w = win.as_weak();
        let escenas = escenas.clone();
        let indice = indice.clone();
        let recorridas = recorridas.clone();
        let fallos = fallos.clone();
        timer.start(slint::TimerMode::Repeated, INTERVALO, move || {
            if terminada.get() {
                return;
            }
            let Some(win) = w.upgrade() else {
                fallos
                    .borrow_mut()
                    .push("la ventana se cerró antes de terminar".to_string());
                terminada.set(true);
                let _ = slint::quit_event_loop();
                return;
            };
            let idx = indice.get();
            match fase.get() {
                0 => {
                    if idx >= escenas.len() {
                        terminada.set(true);
                        let _ = slint::quit_event_loop();
                        return;
                    }
                    let (_, vista, preparar) = escenas[idx];
                    let a = win.global::<AppData>();
                    limpiar_escena(&a);
                    preparar(&a);
                    let errs = a.get_form_errors();
                    let titulo = a.get_form_error_titulo();
                    let general = a.get_form_error_general();
                    errores_pendientes.replace(Some((errs, titulo, general)));
                    a.set_is_sidebar_open(false);
                    a.set_window_width(ANCHO);
                    a.set_current_view(vista);
                    win.window().set_size(slint::LogicalSize::new(ANCHO, ALTO));
                    win.window().request_redraw();
                    fase.set(1);
                }
                1 => {
                    // FormErrorBanner limpia los errores en `init`; se vuelven a poner ya creado el diálogo.
                    if let Some((errs, titulo, general)) = errores_pendientes.take() {
                        let a = win.global::<AppData>();
                        a.set_form_errors(errs);
                        a.set_form_error_titulo(titulo);
                        a.set_form_error_general(general);
                    }
                    win.window().request_redraw();
                    fase.set(2);
                }
                _ => {
                    let nombre = escenas[idx].0;
                    if let Err(e) = win.window().take_snapshot() {
                        fallos
                            .borrow_mut()
                            .push(format!("{nombre}: take_snapshot falló: {e}"));
                    }
                    if win.global::<AppData>().get_form_error_general().is_empty() {
                        fallos
                            .borrow_mut()
                            .push(format!("{nombre}: el banner de error quedó vacío"));
                    }
                    recorridas.borrow_mut().push(nombre);
                    indice.set(idx + 1);
                    fase.set(0);
                }
            }
        });
    }
    slint::run_event_loop().expect("event loop");
    drop(timer);

    assert!(
        fallos.borrow().is_empty(),
        "fallaron escenas con errores:\n{}",
        fallos.borrow().join("\n")
    );
    assert_eq!(
        recorridas.borrow().len(),
        ESCENAS_ERRORES.len(),
        "no se recorrieron todas las escenas de ESCENAS_ERRORES"
    );
}

const REGIMENES_PRUEBA_SELECTOR: [&str; 3] = [
    "601 - General de Ley Personas Morales",
    "603 - Personas Morales con Fines no Lucrativos",
    "622 - Actividades Agrícolas, Ganaderas, Silvícolas y Pesqueras de Personas Morales en Régimen I",
];

/// Ubica en coordenadas lógicas un punto dentro de la caja del `SelectorAjustable`
/// de «Régimen Fiscal SAT» (el borde horizontal más bajo sobre el pie del modal).
fn ubicar_selector_en_modal(buf: &SharedPixelBuffer<Rgba8Pixel>, escala: f32) -> Option<(f32, f32)> {
    let w = buf.width() as usize;
    let h = buf.height() as usize;
    if w < 100 || h < 100 || escala <= 0.0 {
        return None;
    }
    let bytes = buf.as_bytes();
    let pixel = |x: usize, y: usize| -> (u8, u8, u8) {
        let i = (y * w + x) * 4;
        (bytes[i], bytes[i + 1], bytes[i + 2])
    };
    let cx = w / 2;
    let x_margen = cx.checked_sub((250.0 * escala).round() as usize)?;
    let (mut mejor_ini, mut mejor_largo, mut act_ini, mut act_largo) = (0usize, 0usize, 0usize, 0usize);
    for y in 0..h {
        let (r, g, b) = pixel(x_margen, y);
        if r >= 245 && g >= 245 && b >= 245 {
            if act_largo == 0 {
                act_ini = y;
            }
            act_largo += 1;
            if act_largo > mejor_largo {
                mejor_ini = act_ini;
                mejor_largo = act_largo;
            }
        } else {
            act_largo = 0;
        }
    }
    if mejor_largo < (200.0 * escala) as usize {
        return None;
    }
    let modal_top = mejor_ini;
    let modal_bot = mejor_ini + mejor_largo;
    let x_ini = cx.checked_sub((230.0 * escala).round() as usize)?;
    let x_fin = (cx + (210.0 * escala).round() as usize).min(w);
    if x_fin <= x_ini {
        return None;
    }
    let ancho = x_fin - x_ini;
    let y_desde = modal_bot.saturating_sub((56.0 * escala).round() as usize);
    let y_hasta = (modal_top + (100.0 * escala).round() as usize).min(y_desde);
    for y in (y_hasta..=y_desde).rev() {
        let mut hits = 0usize;
        for x in x_ini..x_fin {
            let (r, g, b) = pixel(x, y);
            if r < 232 && g < 234 && b >= r && b >= 140 {
                hits += 1;
            }
        }
        if hits * 100 >= ancho * 85 {
            return Some((cx as f32 / escala, y as f32 / escala - 14.0));
        }
    }
    None
}

/// Ubica la lista desplegable abierta de `SelectorAjustable` (borde `#93c5fd`).
/// Devuelve `(x_centro, y_arriba, y_abajo)` en coordenadas lógicas.
fn ubicar_popup_azul(buf: &SharedPixelBuffer<Rgba8Pixel>, escala: f32) -> Option<(f32, f32, f32)> {
    let w = buf.width() as usize;
    let h = buf.height() as usize;
    if w < 100 || h < 100 || escala <= 0.0 {
        return None;
    }
    let bytes = buf.as_bytes();
    let cx = w / 2;
    let x_ini = cx.checked_sub((230.0 * escala).round() as usize)?;
    let x_fin = (cx + (210.0 * escala).round() as usize).min(w);
    if x_fin <= x_ini {
        return None;
    }
    let ancho = x_fin - x_ini;
    let renglon = |y: usize, cumple: &dyn Fn(u8, u8, u8) -> bool| {
        let n = (x_ini..x_fin)
            .filter(|x| {
                let i = (y * w + x) * 4;
                cumple(bytes[i], bytes[i + 1], bytes[i + 2])
            })
            .count();
        n * 100 >= ancho * 80
    };
    // Azul fuerte del borde de foco de la caja (#2563eb): sus renglones suavizados parecen de la lista.
    let es_caja = |y: usize| renglon(y, &|r, g, b| r < 100 && g < 160 && b >= 200);
    let es_lista = |y: usize| {
        renglon(y, &|r, g, b| {
            (100..=205).contains(&r)
                && (165..=235).contains(&g)
                && b >= 230
                && b > r.saturating_add(35)
                && g > r.saturating_add(20)
        }) && !es_caja(y.saturating_sub(1))
            && !es_caja((y + 1).min(h - 1))
    };
    let y_top = (0..h).find(|y| es_lista(*y));
    let y_bot = (0..h).rev().find(|y| es_lista(*y));
    match (y_top, y_bot) {
        (Some(yt), Some(yb)) if yb > yt + (30.0 * escala) as usize => {
            Some((cx as f32 / escala, yt as f32 / escala, yb as f32 / escala))
        }
        _ => None,
    }
}

#[test]
fn detector_selector_ajustable_y_regimen_largo() {
    assert_eq!(
        REGIMENES_PRUEBA_SELECTOR[2].chars().count(),
        95,
        "el tercer régimen de prueba debe medir 95 caracteres"
    );

    let (w, h) = (1536u32, 900u32);
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
    let bytes = buf.make_mut_bytes();
    // Fondo oscuro de modal y tarjeta blanca centrada de 520×520.
    for y in 0..h as usize {
        for x in 0..w as usize {
            let i = (y * w as usize + x) * 4;
            let en_modal = (508..=1028).contains(&x) && (190..=710).contains(&y);
            let col = if en_modal { 255u8 } else { 150u8 };
            bytes[i] = col;
            bytes[i + 1] = col;
            bytes[i + 2] = col;
            bytes[i + 3] = 255;
        }
    }
    // Borde inferior de la caja en y=640.
    for x in 530..=996 {
        let i = (640 * w as usize + x) * 4;
        bytes[i] = 203;
        bytes[i + 1] = 213;
        bytes[i + 2] = 225;
    }
    let caja = ubicar_selector_en_modal(&buf, 1.0).expect("debe detectar la caja");
    assert!((caja.0 - 768.0).abs() <= 1.0);
    assert!((caja.1 - 626.0).abs() <= 1.0);
    assert!(ubicar_popup_azul(&buf, 1.0).is_none());

    let bytes = buf.make_mut_bytes();
    // Lista abierta con borde #93c5fd entre y=644 y y=780.
    for y in [644usize, 780usize] {
        for x in 530..=996 {
            let i = (y * w as usize + x) * 4;
            bytes[i] = 147;
            bytes[i + 1] = 197;
            bytes[i + 2] = 253;
        }
    }
    let popup = ubicar_popup_azul(&buf, 1.0).expect("debe detectar la lista");
    assert!((popup.1 - 644.0).abs() <= 1.0);
    assert!((popup.2 - 780.0).abs() <= 1.0);
}

/// Comprueba en ventana real que `SelectorAjustable` abre con clic, cierra con Escape sin cerrar el
/// diálogo, no cambia la elección con Enter+Enter, elige la segunda con ↑+Enter y la primera con clic.
#[test]
#[ignore]
fn selector_ajustable_elige_con_clic_y_teclado() {
    use slint::platform::Key;
    const ANCHO: f32 = 1536.0;
    const ALTO: f32 = 900.0;

    let win = MainWindow::new().expect("no se pudo crear MainWindow");
    win.window().set_size(slint::LogicalSize::new(ANCHO, ALTO));
    llenar_datos(&win);
    let a = win.global::<AppData>();
    a.set_is_sidebar_open(false);
    a.set_window_width(ANCHO);
    a.set_new_cliente_tipo_persona_val("MORAL".into());
    a.set_new_cliente_regimen_enabled(true);
    a.set_new_cliente_regimenes_combo(lista(&REGIMENES_PRUEBA_SELECTOR));
    a.set_new_cliente_regimen_val(REGIMENES_PRUEBA_SELECTOR[2].into());
    a.set_show_new_cliente_modal(true);
    a.set_current_view(1);

    let eventos = Rc::new(RefCell::new(Vec::<(String, String)>::new()));
    {
        let ev = eventos.clone();
        let w = win.as_weak();
        win.global::<AppLogic>().on_limpiar_error_campo(move |campo| {
            let Some(win) = w.upgrade() else { return };
            let val = win.global::<AppData>().get_new_cliente_regimen_val().to_string();
            ev.borrow_mut().push((campo.to_string(), val));
        });
    }

    win.show().expect("no se pudo mostrar la ventana");

    let fallos = Rc::new(RefCell::new(Vec::<String>::new()));
    let timer = slint::Timer::default();
    let w = win.as_weak();
    let ev = eventos.clone();
    let fl = fallos.clone();
    let paso = Cell::new(0usize);
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(250), move || {
        let Some(win) = w.upgrade() else { return };
        let escala = win.window().scale_factor();
        let actual = paso.get();
        paso.set(actual + 1);
        // Con CAPTURA_DIR se guarda cada paso para revisar una falla sin recompilar.
        if let (Ok(dir), Ok(buf)) = (std::env::var("CAPTURA_DIR"), win.window().take_snapshot()) {
            let _ = guardar_png(Path::new(&dir), &format!("selector_{actual}"), &buf);
        }
        match actual {
            0 => {
                win.window().request_redraw();
            }
            1 => match win.window().take_snapshot() {
                Ok(buf) => match ubicar_selector_en_modal(&buf, escala) {
                    Some((x, y)) => clic(&win, x, y),
                    None => {
                        fl.borrow_mut().push("no se ubicó la caja de SelectorAjustable".into());
                        let _ = slint::quit_event_loop();
                    }
                },
                Err(e) => {
                    fl.borrow_mut().push(format!("take_snapshot inicial falló: {e}"));
                    let _ = slint::quit_event_loop();
                }
            },
            2 => {
                match win.window().take_snapshot() {
                    Ok(buf) => {
                        if ubicar_popup_azul(&buf, escala).is_none() {
                            fl.borrow_mut().push("el clic en la caja no abrió la lista".into());
                        }
                    }
                    Err(e) => fl.borrow_mut().push(format!("take_snapshot con lista abierta falló: {e}")),
                }
                pulsar(&win, Key::Escape, false);
            }
            3 => {
                if !win.global::<AppData>().get_show_new_cliente_modal() {
                    fl.borrow_mut().push("Escape cerró el diálogo en vez de solo la lista".into());
                }
                match win.window().take_snapshot() {
                    Ok(buf) => {
                        if ubicar_popup_azul(&buf, escala).is_some() {
                            fl.borrow_mut().push("Escape no cerró la lista desplegable".into());
                        }
                    }
                    Err(e) => fl.borrow_mut().push(format!("take_snapshot tras Escape falló: {e}")),
                }
                if !ev.borrow().is_empty() {
                    fl.borrow_mut().push("Escape disparó selección en el callback".into());
                }
                // Enter para abrir la lista.
                pulsar(&win, Key::Return, false);
            }
            4 => {
                match win.window().take_snapshot() {
                    Ok(buf) => {
                        if ubicar_popup_azul(&buf, escala).is_none() {
                            fl.borrow_mut().push("Enter no abrió la lista desplegable".into());
                        }
                    }
                    Err(e) => fl.borrow_mut().push(format!("take_snapshot tras Enter de apertura falló: {e}")),
                }
                // Enter para confirmar sin mover el resaltado: no debe cambiar el tercer régimen.
                pulsar(&win, Key::Return, false);
            }
            5 => {
                let val = win.global::<AppData>().get_new_cliente_regimen_val().to_string();
                if val != REGIMENES_PRUEBA_SELECTOR[2] {
                    fl.borrow_mut().push(format!("Enter+Enter cambió el régimen a {val:?}"));
                }
                // Enter para abrir de nuevo.
                pulsar(&win, Key::Return, false);
            }
            6 => {
                pulsar(&win, Key::UpArrow, false);
            }
            7 => {
                pulsar(&win, Key::Return, false);
            }
            8 => {
                let val = win.global::<AppData>().get_new_cliente_regimen_val().to_string();
                if val != REGIMENES_PRUEBA_SELECTOR[1] {
                    fl.borrow_mut().push(format!("↑+Enter debía elegir el segundo régimen, eligió {val:?}"));
                }
                match win.window().take_snapshot() {
                    Ok(buf) => match ubicar_selector_en_modal(&buf, escala) {
                        Some((x, y)) => clic(&win, x, y),
                        None => {
                            fl.borrow_mut().push("no se reubicó la caja tras cambiar de régimen".into());
                            let _ = slint::quit_event_loop();
                        }
                    },
                    Err(e) => {
                        fl.borrow_mut().push(format!("take_snapshot antes del clic final falló: {e}"));
                        let _ = slint::quit_event_loop();
                    }
                }
            }
            9 => match win.window().take_snapshot() {
                Ok(buf) => match ubicar_popup_azul(&buf, escala) {
                    Some((px, py_top, _)) => clic(&win, px, py_top + 20.0),
                    None => fl.borrow_mut().push("no se abrió la lista para elegir la primera opción".into()),
                },
                Err(e) => fl.borrow_mut().push(format!("take_snapshot para clic en primera opción falló: {e}")),
            },
            _ => {
                let _ = slint::quit_event_loop();
            }
        }
    });
    slint::run_event_loop().expect("event loop");
    drop(timer);

    assert!(
        fallos.borrow().is_empty(),
        "fallos en selector_ajustable_elige_con_clic_y_teclado:\n{}",
        fallos.borrow().join("\n")
    );
    let registrados: Vec<(String, String)> = eventos
        .borrow()
        .iter()
        .filter(|(c, _)| c == "regimen")
        .cloned()
        .collect();
    assert_eq!(
        registrados,
        vec![
            ("regimen".into(), REGIMENES_PRUEBA_SELECTOR[2].into()),
            ("regimen".into(), REGIMENES_PRUEBA_SELECTOR[1].into()),
            ("regimen".into(), REGIMENES_PRUEBA_SELECTOR[0].into()),
        ],
        "el callback de régimen debe registrar Enter+Enter (3.º), ↑+Enter (2.º) y clic (1.º)"
    );
    assert_eq!(
        win.global::<AppData>().get_new_cliente_regimen_val().as_str(),
        REGIMENES_PRUEBA_SELECTOR[0],
        "el clic en la primera opción debe dejar elegido el primer régimen"
    );
}

#[test]
fn escenas_cedulas_vacia_y_guardadas_registradas() {
    let vacia = ESCENAS
        .iter()
        .find(|e| e.nombre == "cedulas_vacia")
        .expect("falta la escena cedulas_vacia");
    assert_eq!(vacia.vista, 6);

    let guardadas = ESCENAS
        .iter()
        .find(|e| e.nombre == "cedulas_guardadas")
        .expect("falta la escena cedulas_guardadas");
    assert_eq!(guardadas.vista, 6);
}

#[test]
#[ignore]
fn escenas_cedulas_vacia_y_guardadas_abren_y_limpian() {
    let win = MainWindow::new().expect("no se pudo crear MainWindow");
    let a = win.global::<AppData>();

    limpiar_escena(&a);
    escena_cedulas_vacia(&a);
    assert_eq!(a.get_cedulas_view_state(), 0);
    assert_eq!(a.get_cedulas_view_files_count(), 0);
    assert!(!a.get_selected_revision_nombre().is_empty());
    assert!(!a.get_selected_revision_folio().is_empty());
    assert!(!a.get_selected_rp_registro().is_empty());

    limpiar_escena(&a);
    escena_cedulas_guardadas(&a);
    assert!(a.get_show_cedulas_success_modal());
    assert!(!a.get_cedulas_success_liquidaciones_msg().is_empty());
    assert!(!a.get_cedulas_success_obras_msg().is_empty());
    assert!(!a.get_cedulas_success_revision_msg().is_empty());
    assert!(!a.get_cedulas_success_empleados_msg().is_empty());
    assert!(!a.get_cedulas_success_patronal_msg().is_empty());
    assert_eq!(a.get_cedulas_success_omitidos_count(), 3);
    assert_eq!(a.get_cedulas_success_omitidos_msg().lines().count(), 3);

    limpiar_escena(&a);
    assert!(!a.get_show_cedulas_success_modal());
    assert_eq!(a.get_cedulas_success_omitidos_count(), 0);
    assert!(a.get_cedulas_success_omitidos_msg().is_empty());
    assert!(a.get_cedulas_success_liquidaciones_msg().is_empty());
    assert!(a.get_cedulas_success_obras_msg().is_empty());
    assert!(a.get_cedulas_success_revision_msg().is_empty());
    assert!(a.get_cedulas_success_empleados_msg().is_empty());
    assert!(a.get_cedulas_success_patronal_msg().is_empty());
    assert_eq!(a.get_cedulas_view_state(), 0);
}

#[test]
fn escenas_dialogos_cedulas_registradas() {
    for nombre in [
        "cedulas_diferente",
        "cedulas_omitidos",
        "cedulas_sobrescribir",
        "cedulas_borrar_todas",
        "cedulas_procesando",
    ] {
        let escena = ESCENAS
            .iter()
            .find(|e| e.nombre == nombre)
            .unwrap_or_else(|| panic!("falta la escena {nombre}"));
        assert_eq!(escena.vista, 6, "vista incorrecta en {nombre}");
    }
    assert!(
        ESCENAS.iter().all(|e| e.nombre != "cedulas_duplicadas"),
        "no repetir show_cedulas_duplicate_modal: ya lo cubre cedulas_omitidos"
    );
}

#[test]
#[ignore]
fn escenas_dialogos_cedulas_abren_y_limpian() {
    let win = MainWindow::new().expect("no se pudo crear MainWindow");
    let a = win.global::<AppData>();

    limpiar_escena(&a);
    escena_cedulas_diferente(&a);
    assert!(a.get_show_cedulas_client_mismatch_modal());
    assert_eq!(slint::Model::row_count(&a.get_cedulas_mismatch_items()), 3);
    assert!(!a.get_cedulas_mismatch_mensaje().is_empty());

    limpiar_escena(&a);
    assert!(!a.get_show_cedulas_client_mismatch_modal());
    assert_eq!(slint::Model::row_count(&a.get_cedulas_mismatch_items()), 0);
    assert!(a.get_cedulas_mismatch_mensaje().is_empty());

    escena_cedulas_omitidos(&a);
    assert!(a.get_show_cedulas_duplicate_modal());
    assert!(!a.get_cedulas_duplicate_files_msg().is_empty());

    limpiar_escena(&a);
    assert!(!a.get_show_cedulas_duplicate_modal());
    assert!(a.get_cedulas_duplicate_files_msg().is_empty());

    escena_cedulas_sobrescribir(&a);
    assert!(a.get_show_cedulas_overwrite_confirm_modal());
    assert_eq!(a.get_cedulas_overwrite_confirm_msg().lines().count(), 6);

    limpiar_escena(&a);
    assert!(!a.get_show_cedulas_overwrite_confirm_modal());
    assert!(a.get_cedulas_overwrite_confirm_msg().is_empty());

    escena_cedulas_borrar_todas(&a);
    assert!(a.get_show_delete_all_cedulas_modal());

    limpiar_escena(&a);
    assert!(!a.get_show_delete_all_cedulas_modal());

    escena_cedulas_procesando(&a);
    assert!(a.get_cedulas_view_is_processing());
    assert!(a.get_cedulas_view_ocr_activo());
    assert_eq!(a.get_total_files_count(), 12);
    assert_eq!(a.get_processed_count(), 7);
    assert!(!a.get_current_file_name().is_empty());
    assert!(!a.get_cedulas_view_progress_text().is_empty());

    limpiar_escena(&a);
    assert!(!a.get_cedulas_view_is_processing());
    assert!(!a.get_cedulas_view_ocr_activo());
    assert!(!a.get_cedulas_ocr_descargando());
    assert_eq!(a.get_total_files_count(), 0);
    assert_eq!(a.get_processed_count(), 0);
    assert_eq!(a.get_progress_percentage(), 0.0);
    assert_eq!(a.get_cedulas_view_progress_fraction(), 0.0);
    assert!(a.get_current_file_name().is_empty());
    assert!(a.get_cedulas_view_progress_text().is_empty());
}

#[test]
fn escenas_movimientos_sumar_y_personas_registradas() {
    for nombre in ["movimientos_sumar", "movimientos_personas"] {
        let escena = ESCENAS
            .iter()
            .find(|e| e.nombre == nombre)
            .unwrap_or_else(|| panic!("falta la escena {nombre}"));
        assert_eq!(escena.vista, 9, "vista incorrecta en {nombre}");
    }
}
