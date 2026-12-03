//! Protección contra pánicos en hilos de trabajo de carga.
//!
//! Permite atrapar pánicos (`catch_unwind`) para que un archivo o un hilo malo
//! no cierre la aplicación completa, y lanzar hilos con pila suficientemente grande
//! para las bibliotecas nativas (MuPDF, regex) que usan mucha pila.

/// Tamaño de pila para hilos de trabajo y pools de rayon (16 MiB).
pub const STACK_HILOS_TRABAJO: usize = 16 * 1024 * 1024;

/// Extrae un mensaje legible de un payload de pánico.
pub fn mensaje_panic(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "panic desconocido".to_string()
    }
}

/// Ejecuta `f` atrapando cualquier panic; devuelve Err con el mensaje del panic.
pub fn ejecutar_protegido<T>(contexto: &str, f: impl FnOnce() -> T) -> Result<T, String> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(valor) => Ok(valor),
        Err(payload) => {
            let msg = mensaje_panic(payload.as_ref());
            log::error!("Pánico atrapado en {contexto}: {msg}");
            Err(format!("Error interno ({contexto}): {msg}"))
        }
    }
}

/// Lanza un hilo con nombre y pila de `STACK_HILOS_TRABAJO`. Si el spawn falla, registra el error sin hacer panic.
pub fn lanzar_hilo(nombre: &str, f: impl FnOnce() + Send + 'static) {
    let resultado = std::thread::Builder::new()
        .name(nombre.to_string())
        .stack_size(STACK_HILOS_TRABAJO)
        .spawn(f);
    if let Err(e) = resultado {
        log::error!("No se pudo crear el hilo '{nombre}': {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ejecutar_protegido_devuelve_ok() {
        let r = ejecutar_protegido("prueba ok", || 21 * 2);
        assert_eq!(r, Ok(42));
    }

    #[test]
    fn ejecutar_protegido_atrapa_panic() {
        let r: Result<(), String> = ejecutar_protegido("prueba panic", || {
            panic!("boom controlado");
        });
        let err = r.expect_err("debe devolver Err");
        assert!(err.contains("prueba panic"), "contexto ausente: {err}");
        assert!(err.contains("boom controlado"), "mensaje ausente: {err}");
    }
}
