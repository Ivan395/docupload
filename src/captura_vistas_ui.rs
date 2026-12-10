//! Capturas de QA visual de TODAS las vistas principales a los tamaños de pantalla reales de los equipos
//! (Windows al 125 % y 150 %, laptops de 1366 px, macOS Retina y Full HD), con datos FALSOS y sin base de datos.
//!
//! Ejecutar:
//!   cargo test captura_vistas -- --ignored --nocapture
//! Variables de entorno: CAPTURA_DIR (por defecto /tmp/capturas_ui), CAPTURA_VISTAS (lista de vistas separadas
//! por comas) y SLINT_SCALE_FACTOR (escala de pantalla; el flujo capturas-ui.yml usa 1.25 en Windows).
//!
//! Los tamaños son lógicos (lo que ve el layout de Slint): 1920×1080 al 125 % maximizado deja ≈ 1536×816 útiles
//! (barra de tareas y título fuera), al 150 % ≈ 1280×680, una laptop de 1366×768 al 100 % ≈ 1366×728 y una
//! MacBook Air de 13" ≈ 1440×860. Una laptop de 1366×768 al 125 % deja ≈ 1093×545.

use crate::*;
use slint::{ComponentHandle, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};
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

fn llenar_datos(w: &MainWindow) {
    let a = w.global::<AppData>();
    a.set_selected_cliente_nombre("CONSTRUCTORA DEMO DEL NORTE SA DE CV".into());
    a.set_selected_cliente_rfc("CDN150320AB7".into());
    a.set_analista_actual_nombre("Anakaren Montserrat Beltran Sifuentes".into());
    a.set_db_connected(true);
    a.set_db_status_text("Datos en este equipo".into());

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
    a.set_clientes_list(ModelRc::new(VecModel::from(clientes)));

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
            subdelegacion: "CIUDAD ACUÑA".into(),
            prima_riesgo: "7.58875".into(),
            clase_nombre: "V".into(),
            fraccion_codigo: "412".into(),
            empleados_count: 30 + i,
            has_ingested_data: true,
            is_valid_structure: true,
            ..Default::default()
        })
        .collect();
    a.set_registros_patronales_list(ModelRc::new(VecModel::from(rps)));

    let revs: Vec<RevisionData> = (0..5)
        .map(|i| RevisionData {
            id: format!("rev{i}").into(),
            nombre: format!("MAPROSSA SERVICIO Y CONSTRUCCION {i}").into(),
            folio: format!("0503/CCE/2026/022{i}S").into(),
            concepto_diferencia: "Diferencias en SBC".into(),
            estatus_imss: "EN ESTUDIO".into(),
            estatus: "EN PROCESO".into(),
            fecha_entrega_imss: "03/02/2026".into(),
            fecha_aprobacion_imss: "-- / -- / ----".into(),
            fecha_maxima_aprobacion_imss: "24/02/2026".into(),
            fecha_maxima_entrega_revision: "18/04/2026".into(),
            fecha_maxima_entrega_imss: "02/06/2026".into(),
            fecha_entrega_revision: "-- / -- / ----".into(),
            ..Default::default()
        })
        .collect();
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
            ultima_obra: "C1229535".into(),
            ..Default::default()
        })
        .collect();
    a.set_empleados_list(ModelRc::new(VecModel::from(emps)));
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

/// Pasos: (nombre de archivo, ancho, alto, vista, sidebar abierto).
fn pasos() -> Vec<(String, u32, u32, i32, bool)> {
    let filtro = std::env::var("CAPTURA_VISTAS").ok();
    let mut v = Vec::new();
    for (tn, ancho, alto) in TAMANOS {
        for (id, vn) in VISTAS {
            if filtro.as_deref().is_some_and(|f| !f.split(',').any(|x| x == vn)) {
                continue;
            }
            v.push((format!("{vn}_{tn}"), ancho, alto, id, true));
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
        timer.start(slint::TimerMode::Repeated, INTERVALO, move || {
            let Some(win) = w.upgrade() else {
                let _ = slint::quit_event_loop();
                return;
            };
            let i = indice.get();
            if i > pasos.len() {
                return; // el temporizador puede disparar otra vez antes de que termine el ciclo de eventos
            }
            if i > 0 {
                match win.window().take_snapshot() {
                    Ok(buf) => {
                        let (nombre, ancho, alto, ..) = &pasos[i - 1];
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
                    Err(e) => eprintln!("{}: sin captura: {e}", pasos[i - 1].0),
                }
            }
            if i >= pasos.len() {
                indice.set(i + 1);
                let _ = slint::quit_event_loop();
                return;
            }
            let (_, ancho, alto, vista, sidebar) = &pasos[i];
            let a = win.global::<AppData>();
            a.set_is_sidebar_open(*sidebar);
            a.set_current_view(*vista);
            win.window().set_size(slint::LogicalSize::new(*ancho as f32, *alto as f32));
            win.window().request_redraw();
            indice.set(i + 1);
        });
    }
    slint::run_event_loop().expect("event loop");
    drop(timer);
    println!("Capturas en {}: {}", dir.display(), pngs.borrow().len());
    assert_eq!(pngs.borrow().len(), pasos.len());
}
