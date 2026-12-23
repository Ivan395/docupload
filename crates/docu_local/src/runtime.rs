//! Runtime Tokio global. La app es síncrona (Slint + hilos de trabajo): la capa de datos se llama con
//! [`bloquear`] desde hilos de trabajo, **nunca desde el hilo de Slint** (7.2).

use std::future::Future;
use std::mem::ManuallyDrop;
use std::ops::{Deref, DerefMut};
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

/// Valor que solo puede soltarse dentro del runtime de Tokio (conexiones de `sqlx`, `PgListener`…).
///
/// Al soltarse, esas conexiones lanzan una tarea de Tokio; hacerlo desde un hilo normal de la app provoca un
/// pánico y, si ocurre mientras se atiende otro, cierra el programa. Este envoltorio entra al runtime antes de
/// soltar el valor, sin importar en qué hilo ni por qué camino termine su vida.
pub struct EnRuntime<T>(ManuallyDrop<T>);

impl<T> EnRuntime<T> {
    pub fn nuevo(valor: T) -> Self {
        Self(ManuallyDrop::new(valor))
    }
}

impl<T> Deref for EnRuntime<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T> DerefMut for EnRuntime<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.0
    }
}

impl<T> Drop for EnRuntime<T> {
    fn drop(&mut self) {
        let _guardia = rt().enter();
        // SAFETY: el valor no se vuelve a usar después de soltarlo.
        unsafe { ManuallyDrop::drop(&mut self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    /// Imita a una conexión de `sqlx`: al soltarse necesita el runtime.
    struct NecesitaRuntime(Arc<AtomicBool>);

    impl Drop for NecesitaRuntime {
        fn drop(&mut self) {
            tokio::spawn(async {});
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[test]
    fn soltar_fuera_del_runtime_no_provoca_panico() {
        let soltado = Arc::new(AtomicBool::new(false));
        let valor = EnRuntime::nuevo(NecesitaRuntime(soltado.clone()));
        let hilo = std::thread::spawn(move || drop(valor));
        assert!(hilo.join().is_ok(), "soltar la conexión no debe provocar un pánico");
        assert!(soltado.load(Ordering::SeqCst));
    }

    #[test]
    fn soltar_durante_un_panico_no_aborta() {
        let soltado = Arc::new(AtomicBool::new(false));
        let valor = EnRuntime::nuevo(NecesitaRuntime(soltado.clone()));
        let hilo = std::thread::spawn(move || {
            let _valor = valor;
            panic!("fallo simulado");
        });
        assert!(hilo.join().is_err());
        assert!(soltado.load(Ordering::SeqCst));
    }
}
