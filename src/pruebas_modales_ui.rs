use std::collections::BTreeSet;

/// Extrae todos los nombres `AppData.<prop>` del fragmento dado, ignorando comentarios de línea `//`.
fn extraer_propiedades_appdata(fragmento: &str) -> BTreeSet<String> {
    let mut propiedades = BTreeSet::new();
    const PREFIJO: &str = "AppData.";

    for linea in fragmento.lines() {
        let sin_comentario = linea.split("//").next().unwrap_or("");
        let mut resto = sin_comentario;

        while let Some(pos) = resto.find(PREFIJO) {
            let despues = &resto[pos + PREFIJO.len()..];
            let fin = despues
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(despues.len());
            if fin > 0 {
                propiedades.insert(despues[..fin].to_string());
            }
            resto = &despues[fin..];
        }
    }

    propiedades
}

/// Extrae la expresión de la propiedad `modal_abierto` (hasta el punto y coma de cierre).
fn extraer_modal_abierto(contenido: &str) -> &str {
    let marca = "property <bool> modal_abierto:";
    let inicio = contenido
        .find(marca)
        .expect("No se encontró `property <bool> modal_abierto:` en ui/main_view.slint")
        + marca.len();
    let resto = &contenido[inicio..];
    let fin = resto
        .find(';')
        .expect("No se encontró el ';' final de `modal_abierto` en ui/main_view.slint");
    &resto[..fin]
}

/// Extrae el cuerpo de la función `cerrar_ventana_superior()` respetando llaves anidadas.
fn extraer_cerrar_ventana_superior(contenido: &str) -> &str {
    let marca = "function cerrar_ventana_superior()";
    let inicio_firma = contenido
        .find(marca)
        .expect("No se encontró `function cerrar_ventana_superior()` en ui/main_view.slint");
    let desde_firma = &contenido[inicio_firma + marca.len()..];
    let offset_llave = desde_firma
        .find('{')
        .expect("No se encontró '{' en `cerrar_ventana_superior()`");
    let cuerpo = &desde_firma[offset_llave..];

    let mut profundidad = 0usize;
    for (idx, ch) in cuerpo.char_indices() {
        match ch {
            '{' => profundidad += 1,
            '}' => {
                profundidad -= 1;
                if profundidad == 0 {
                    return &cuerpo[..=idx];
                }
            }
            _ => {}
        }
    }

    panic!("Llaves desbalanceadas en `cerrar_ventana_superior()` en ui/main_view.slint");
}

#[test]
fn todas_las_ventanas_de_modal_abierto_se_cierran_con_escape() {
    let main_view = include_str!("../ui/main_view.slint");

    let expr_modal_abierto = extraer_modal_abierto(main_view);
    let cuerpo_cerrar = extraer_cerrar_ventana_superior(main_view);

    let en_modal_abierto = extraer_propiedades_appdata(expr_modal_abierto);
    let en_cerrar = extraer_propiedades_appdata(cuerpo_cerrar);

    assert!(
        en_modal_abierto.len() > 40,
        "Se esperaban más de 40 propiedades en `modal_abierto`, pero se encontraron {}",
        en_modal_abierto.len()
    );

    let faltantes: Vec<&str> = en_modal_abierto
        .iter()
        .filter(|nombre| !en_cerrar.contains(*nombre))
        .map(String::as_str)
        .collect();

    assert!(
        faltantes.is_empty(),
        "Propiedades presentes en `modal_abierto` pero ausentes en `cerrar_ventana_superior()`: {:?}",
        faltantes
    );
}
