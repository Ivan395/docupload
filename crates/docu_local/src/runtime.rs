//! Runtime Tokio global. La app es síncrona (Slint + hilos de trabajo): la capa de datos se llama con
//! [`bloquear`] desde hilos de trabajo, **nunca desde el hilo de Slint** (7.2).

use std::future::Future;
use std::sync::OnceLock;

static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

/// Runtime multi-hilo compartido por toda la app.
pub fn rt() -> &'static tokio::runtime::Runtime {
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("docu-local")
            .enable_all()
            .build()
            .expect("no se pudo crear el runtime de Tokio")
    })
}

/// Ejecuta un futuro hasta terminar, desde código síncrono.
///
/// Si se llama desde dentro de un runtime de Tokio (pruebas `#[tokio::test]`), usa `block_in_place`.
pub fn bloquear<F: Future>(f: F) -> F::Output {
    match tokio::runtime::Handle::try_current() {
        Ok(h) if h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(|| h.block_on(f))
        }
        _ => rt().block_on(f),
    }
}
