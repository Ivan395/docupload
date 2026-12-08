//! Almacén de la DEK sin pedir contraseña (D2, 5.2).
//!
//! - [`LlaveroSistema`]: Credential Manager (Windows), Keychain (macOS), Secret Service (Linux).
//! - [`LlaveroMemoria`]: para pruebas.
//!
//! El almacén de **máquina** del servicio sin sesión (DPAPI de máquina, llavero del sistema, `systemd-creds`)
//! lo escribe el instalador o el servicio con permisos de administrador; ver `servicio`.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::crypto::Llave;
use crate::{Error, Resultado};

pub const SERVICIO_LLAVERO: &str = "DocUpload";

pub trait AlmacenLlaves: Send + Sync {
    fn leer(&self, id: &str) -> Resultado<Option<Llave>>;
    fn guardar(&self, id: &str, llave: &Llave) -> Resultado<()>;
    fn borrar(&self, id: &str) -> Resultado<()>;
}

/// Llavero del sistema operativo del usuario.
#[derive(Default)]
pub struct LlaveroSistema;

fn en_hilo<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    // keyring (Secret Service por zbus) bloquea internamente: no se llama desde un hilo del runtime de Tokio.
    std::thread::spawn(f).join().expect("hilo del llavero")
}

impl AlmacenLlaves for LlaveroSistema {
    fn leer(&self, id: &str) -> Resultado<Option<Llave>> {
        let id = id.to_string();
        en_hilo(move || {
            let e = keyring::Entry::new(SERVICIO_LLAVERO, &id).map_err(|e| Error::otro(e.to_string()))?;
            match e.get_secret() {
                Ok(mut s) => {
                    let r = <[u8; 32]>::try_from(s.as_slice())
                        .map(Llave::desde_bytes)
                        .map_err(|_| Error::otro("la llave del llavero tiene una longitud inesperada"));
                    zeroize::Zeroize::zeroize(&mut s);
                    r.map(Some)
                }
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(e) => Err(Error::otro(format!("llavero del sistema: {e}"))),
            }
        })
    }

    fn guardar(&self, id: &str, llave: &Llave) -> Resultado<()> {
        let id = id.to_string();
        let llave = llave.clone();
        en_hilo(move || {
            keyring::Entry::new(SERVICIO_LLAVERO, &id)
                .and_then(|e| e.set_secret(llave.bytes()))
                .map_err(|e| Error::otro(format!("llavero del sistema: {e}")))
        })
    }

    fn borrar(&self, id: &str) -> Resultado<()> {
        let id = id.to_string();
        en_hilo(move || match keyring::Entry::new(SERVICIO_LLAVERO, &id).and_then(|e| e.delete_credential()) {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(Error::otro(format!("llavero del sistema: {e}"))),
        })
    }
}

/// Llavero en memoria (pruebas).
#[derive(Default)]
pub struct LlaveroMemoria(Mutex<HashMap<String, Llave>>);

impl AlmacenLlaves for LlaveroMemoria {
    fn leer(&self, id: &str) -> Resultado<Option<Llave>> {
        Ok(self.0.lock().unwrap().get(id).cloned())
    }
    fn guardar(&self, id: &str, llave: &Llave) -> Resultado<()> {
        self.0.lock().unwrap().insert(id.to_string(), llave.clone());
        Ok(())
    }
    fn borrar(&self, id: &str) -> Resultado<()> {
        self.0.lock().unwrap().remove(id);
        Ok(())
    }
}
