//! Respaldo de símbolos para el texto de la interfaz.
//!
//! La fuente de la app (Noto Sans, incluida en el ejecutable) no trae símbolos como ✕, ✓, ☐, ★, ☰, ⟳ o
//! algunas flechas. Slint los busca entonces en el sistema, pero en Windows su respaldo elige la fuente por
//! escritura (Segoe UI), que tampoco los tiene: salían como cuadros vacíos (el botón ✕ de cerrar, por ejemplo).
//!
//! Aquí se escriben tres fuentes pequeñas (subconjuntos de Noto Sans Symbols 2, Symbols y Math, licencia OFL,
//! solo los símbolos que usa la interfaz) en la carpeta de datos del usuario y se anuncian a Slint con
//! `SLINT_FONT_PATH`. Slint las pone en la familia genérica «sans-serif», que se consulta justo después de
//! Noto Sans y antes del respaldo del sistema: los símbolos se ven igual en Windows, Linux y macOS.
//! Los que Unicode presenta como texto por defecto (✏ 🗑 ⚖ ⚙ 🏛 🗂…) también están: Windows no los toma de su
//! fuente de emoji.
//!
//! Los emoji de color (📅 📁 🔍…) dependen del sistema. En Windows se ven bien con la suya; en Linux puede no haber
//! ninguna o ser de un formato que Slint no dibuja (COLRv1, la de Fedora) y los botones quedaban vacíos. Por eso en
//! Linux se agrega un subconjunto de Noto Emoji (un solo tono, licencia OFL) con los iconos que usa la interfaz.

use std::path::{Path, PathBuf};

const FUENTES: &[(&str, &[u8])] = &[
    (
        "NotoSansSymbols2-Simbolos.ttf",
        include_bytes!("../ui/fonts/NotoSansSymbols2-Simbolos.ttf"),
    ),
    (
        "NotoSansMath-Simbolos.ttf",
        include_bytes!("../ui/fonts/NotoSansMath-Simbolos.ttf"),
    ),
    (
        "NotoSansSymbols-Simbolos.ttf",
        include_bytes!("../ui/fonts/NotoSansSymbols-Simbolos.ttf"),
    ),
    #[cfg(target_os = "linux")]
    (
        "NotoEmoji-Iconos.ttf",
        include_bytes!("../ui/fonts/NotoEmoji-Iconos.ttf"),
    ),
];

/// Escribe las fuentes de símbolos y las agrega a `SLINT_FONT_PATH`.
///
/// Debe llamarse al inicio de `main`, antes de crear ventanas (Slint lee la variable una sola vez, al
/// preparar sus fuentes) y antes de lanzar hilos (cambia una variable de entorno del proceso).
/// Si algo falla, la app sigue igual que antes: solo se pierde el respaldo de símbolos.
pub fn registrar_respaldo_de_simbolos() {
    let base = docu_local::perfil::data_dir();
    if !base.is_absolute() {
        return;
    }
    let dir = base.join("fuentes");
    if let Err(e) = escribir_fuentes(&dir) {
        log::warn!("No se pudieron preparar las fuentes de símbolos en {}: {}", dir.display(), e);
        return;
    }
    let mut rutas: Vec<PathBuf> = std::env::var_os("SLINT_FONT_PATH")
        .map(|v| std::env::split_paths(&v).collect())
        .unwrap_or_default();
    if rutas.contains(&dir) {
        return;
    }
    rutas.push(dir);
    if let Ok(valor) = std::env::join_paths(rutas) {
        // SAFETY: se llama al inicio de `main`, antes de lanzar hilos; nadie más lee ni escribe el entorno.
        unsafe { std::env::set_var("SLINT_FONT_PATH", valor) };
    }
}

/// Escribe cada fuente solo si falta o cambió (por una versión nueva de la app).
fn escribir_fuentes(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    for &(nombre, datos) in FUENTES {
        let ruta = dir.join(nombre);
        if std::fs::read(&ruta).is_ok_and(|actual| actual == datos) {
            continue;
        }
        std::fs::write(&ruta, datos)?;
    }
    Ok(())
}

#[cfg(test)]
mod pruebas {
    use super::*;

    /// Cada símbolo que la interfaz usa fuera de Noto Sans debe estar en alguna de las fuentes.
    #[test]
    fn las_fuentes_cubren_los_simbolos_sin_glifo_en_windows() {
        let simbolos = "←→↑⇅⇒⇧∅∑∩≈≠≤⌘─═▲▸▼○●★☐☰✎✓✕➔⟳⏱☁☑⚠✏⬇🏗🏛🗂🗎🗑🗓⚖⚙";
        for c in simbolos.chars() {
            let cubierto = FUENTES.iter().any(|(_, datos)| fuente_tiene(datos, c));
            assert!(cubierto, "falta el símbolo {c} (U+{:04X}) en las fuentes de respaldo", c as u32);
        }
    }

    /// En Linux ningún icono de la interfaz debe depender de la fuente de emoji del sistema.
    #[cfg(target_os = "linux")]
    #[test]
    fn la_interfaz_no_depende_de_la_fuente_de_emoji_del_sistema() {
        let texto_base: &[u8] = include_bytes!("../ui/fonts/NotoSans-Regular.ttf");
        let raiz = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut pendientes = vec![raiz.join("ui"), raiz.join("src")];
        let mut faltan = std::collections::BTreeSet::new();
        let mut archivos = 0;
        while let Some(ruta) = pendientes.pop() {
            if ruta.is_dir() {
                let hijos = std::fs::read_dir(&ruta).expect("carpeta de código");
                pendientes.extend(hijos.map(|h| h.expect("entrada").path()));
                continue;
            }
            if !ruta.extension().is_some_and(|e| e == "slint" || e == "rs") {
                continue;
            }
            archivos += 1;
            for c in std::fs::read_to_string(&ruta).expect("archivo de código").chars() {
                // U+3000 (espacio) y U+FE0F (selector de variante) no se dibujan.
                if (c as u32) < 0x2100 || matches!(c, '\u{3000}' | '\u{FE0F}') {
                    continue;
                }
                if !fuente_tiene(texto_base, c) && !FUENTES.iter().any(|(_, datos)| fuente_tiene(datos, c)) {
                    faltan.insert(c);
                }
            }
        }
        assert!(archivos > 50, "solo se revisaron {archivos} archivos");
        assert!(faltan.is_empty(), "iconos sin fuente incluida: {faltan:?}");
    }

    /// Noto Emoji dibuja las flechas como botones cuadrados: deben salir de las fuentes de símbolos.
    #[cfg(target_os = "linux")]
    #[test]
    fn las_flechas_no_salen_de_la_fuente_de_iconos() {
        for c in ['◀', '▶', '↔'] {
            let fuentes: Vec<&str> = FUENTES.iter().filter(|(_, d)| fuente_tiene(d, c)).map(|(n, _)| *n).collect();
            assert!(!fuentes.is_empty(), "{c} no está en ninguna fuente incluida");
            assert!(!fuentes.contains(&"NotoEmoji-Iconos.ttf"), "{c} está en la fuente de iconos");
        }
    }

    #[test]
    fn escribe_las_fuentes_una_vez_y_las_reescribe_si_cambian() {
        let dir = tempfile::tempdir().expect("carpeta temporal");
        escribir_fuentes(dir.path()).expect("primera escritura");
        let ruta = dir.path().join(FUENTES[0].0);
        assert_eq!(std::fs::read(&ruta).unwrap(), FUENTES[0].1);
        std::fs::write(&ruta, b"vieja").unwrap();
        escribir_fuentes(dir.path()).expect("segunda escritura");
        assert_eq!(std::fs::read(&ruta).unwrap(), FUENTES[0].1);
    }

    /// Busca el carácter en la tabla `cmap` (formatos 4 y 12) sin dependencias extra.
    fn fuente_tiene(datos: &[u8], c: char) -> bool {
        let u16_en = |o: usize| u16::from_be_bytes([datos[o], datos[o + 1]]) as u32;
        let u32_en = |o: usize| u32::from_be_bytes([datos[o], datos[o + 1], datos[o + 2], datos[o + 3]]);
        let num_tablas = u16_en(4) as usize;
        let cmap = (0..num_tablas)
            .map(|i| 12 + i * 16)
            .find(|&o| &datos[o..o + 4] == b"cmap")
            .map(|o| u32_en(o + 8) as usize)
            .expect("la fuente no tiene cmap");
        let cp = c as u32;
        let subtablas = u16_en(cmap + 2) as usize;
        for i in 0..subtablas {
            let st = cmap + u32_en(cmap + 4 + i * 8 + 4) as usize;
            match u16_en(st) {
                4 => {
                    let segs = u16_en(st + 6) as usize / 2;
                    let fin = st + 14;
                    let ini = fin + segs * 2 + 2;
                    for s in 0..segs {
                        if cp >= u16_en(ini + s * 2) && cp <= u16_en(fin + s * 2) && cp != 0xFFFF {
                            return true;
                        }
                    }
                }
                12 => {
                    let grupos = u32_en(st + 12) as usize;
                    for g in 0..grupos {
                        let o = st + 16 + g * 12;
                        if cp >= u32_en(o) && cp <= u32_en(o + 4) {
                            return true;
                        }
                    }
                }
                _ => {}
            }
        }
        false
    }
}
