//! Prueba de estrés de la carga masiva (Auditoría General) con archivos reales, sin SAT ni BD.
//!
//! Ejecutar:
//!   ESTRES_NOMINAS="/ruta/a.zip:/ruta/carpeta" ESTRES_CEDULAS="/ruta/b.zip" \
//!   cargo test --release estres_carga -- --ignored --nocapture

use std::path::PathBuf;
use std::time::Instant;

fn rutas(var: &str) -> Vec<PathBuf> {
    std::env::var(var)
        .unwrap_or_default()
        .split(':')
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .collect()
}

fn memoria_pico_mb() -> String {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmHWM"))
                .map(|l| l.split_whitespace().nth(1).unwrap_or("0").parse::<u64>().unwrap_or(0) / 1024)
        })
        .map(|mb| format!("{mb} MB"))
        .unwrap_or_else(|| "N/D".into())
}

#[test]
#[ignore]
fn estres_carga_nominas_xml() {
    let entradas = rutas("ESTRES_NOMINAS");
    if entradas.is_empty() {
        eprintln!("ESTRES_NOMINAS vacío; se omite");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let t = Instant::now();
    let xmls = crate::archives::collect_or_extract_files(&entradas, "xml", tmp.path(), None).unwrap();
    eprintln!("XML encontrados: {} en {:?} | pico {}", xmls.len(), t.elapsed(), memoria_pico_mb());
    use rayon::prelude::*;
    let t = Instant::now();
    let ok = xmls
        .par_iter()
        .filter(|p| crate::nominas::parser::parse_xml_file(p).is_ok())
        .count();
    eprintln!("XML parseados OK: {ok}/{} en {:?} | pico {}", xmls.len(), t.elapsed(), memoria_pico_mb());
}

#[test]
#[ignore]
fn estres_carga_cedulas_pdf() {
    let entradas = rutas("ESTRES_CEDULAS");
    if entradas.is_empty() {
        eprintln!("ESTRES_CEDULAS vacío; se omite");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let salida = tmp.path().join("salida.xlsx");
    let t = Instant::now();
    let res = crate::cedulas::processor::process_cedulas(&entradas, &salida, tmp.path(), |_c, _t, _m| {});
    match res {
        Ok(r) => eprintln!(
            "Cédulas: total={} válidas={} inválidas={} en {:?} | pico {}",
            r.total_files, r.valid_count, r.invalid_count, t.elapsed(), memoria_pico_mb()
        ),
        Err(e) => eprintln!("Cédulas ERROR: {e} | pico {}", memoria_pico_mb()),
    }
}

#[test]
#[ignore]
fn estres_ui_lista_archivos() {
    use crate::{AppData, FileItemData, MainWindow};
    use slint::{ComponentHandle, ModelRc, VecModel};
    let n: usize = std::env::var("ESTRES_UI_N").ok().and_then(|s| s.parse().ok()).unwrap_or(21_746);
    let win = MainWindow::new().expect("MainWindow");
    let d = win.global::<AppData>();
    d.set_current_view(0);
    win.show().unwrap();
    eprintln!("Antes: pico {}", memoria_pico_mb());
    let t = Instant::now();
    let items: Vec<FileItemData> = (0..n)
        .map(|i| FileItemData {
            id: i as i32,
            filename: format!("RE_4107_Semanal_2025_10_{i:05}_D54.xml").into(),
            filesize: "12 KB".into(),
            extension: "xml".into(),
            is_archive: false,
            rustfs_path: "".into(),
        })
        .collect();
    if std::env::var("ESTRES_UI_MODO").as_deref() == Ok("resultados") {
        let inv: Vec<crate::UnprocessedItemData> = (0..n)
            .map(|i| crate::UnprocessedItemData {
                category: "CÉDULA - NO CORRESPONDE A SUA/EMA".into(),
                filename: format!("RE_4107_Semanal_2025_10_{i:05}_D54.pdf").into(),
                uuid: "".into(),
                reason: "El documento no corresponde al formato oficial de Cédula de Determinación de Cuotas del SUA ni EMA (faltan encabezados)".into(),
                is_sat_error: false,
            })
            .collect();
        d.set_unprocessed_items(ModelRc::new(VecModel::from(inv)));
        d.set_has_results(true);
    } else {
        d.set_nominas_files(ModelRc::new(VecModel::from(items)));
    }
    win.window().request_redraw();
    let paso = std::rc::Rc::new(std::cell::Cell::new(0u32));
    let timer = slint::Timer::default();
    {
        let w = win.as_weak();
        let paso = paso.clone();
        timer.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(300), move || {
            let Some(win) = w.upgrade() else { let _ = slint::quit_event_loop(); return; };
            let i = paso.get();
            let snap = win.window().take_snapshot();
            eprintln!("  frame {i}: {:?} snapshot ok={} | pico {}", t.elapsed(), snap.is_ok(), memoria_pico_mb());
            if i >= 3 { let _ = slint::quit_event_loop(); }
            paso.set(i + 1);
        });
    }
    slint::run_event_loop().unwrap();
    drop(timer);
    eprintln!("UI con {n} archivos: total {:?} | pico {}", t.elapsed(), memoria_pico_mb());
}
