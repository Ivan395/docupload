//! Almacén de la DEK sin pedir contraseña (D2, 5.2).
//!
//! - [`LlaveroSistema`]: Credential Manager (Windows), Keychain (macOS), Secret Service (Linux).
//! - [`LlaveroMemoria`]: para pruebas.
//!
//! Formato de la llave en el llavero del sistema: texto hexadecimal en minúsculas de 64 caracteres,
//! guardado con `set_password`. Se usa texto y no bytes binarios porque el Secret Service de Linux
//! rechaza un valor binario declarado como texto ("Secret value contains invalid UTF-8 sequences but
//! content_type declares text encoding"). Antes de escribir se borra la entrada anterior, para no
//! dejar basura binaria.
//!
//! Compatibilidad al leer: las entradas antiguas de Windows y macOS guardaron los 32 bytes crudos y se
//! siguen aceptando. Cualquier otro contenido ilegible se ignora con un aviso (`Ok(None)`): la DEK se
//! vuelve a derivar con la contraseña maestra y se reescribe en el formato nuevo.
//!
//! El almacén de **máquina** del servicio sin sesión (DPAPI de máquina, llavero del sistema, `systemd-creds`)
//! lo escribe el instalador o el servicio con permisos de administrador; ver `servicio`.

use std::collections::HashMap;
use std::sync::Mutex;

use zeroize::Zeroize;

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

/// Texto del formato nuevo: los 32 bytes de la llave en hexadecimal minúsculo (64 caracteres).
/// El llamador debe borrar el texto (`zeroize`) cuando ya no lo necesite.
fn llave_a_texto(llave: &Llave) -> String {
    hex::encode(llave.bytes())
}

/// Llave a partir de un texto hexadecimal de exactamente 64 caracteres (mayúsculas o minúsculas).
fn llave_desde_hex(texto: &str) -> Option<Llave> {
    if texto.len() != 64 {
        return None;
    }
    let mut b = hex::decode(texto).ok()?;
    let llave = <[u8; 32]>::try_from(b.as_slice()).ok().map(Llave::desde_bytes);
    b.zeroize();
    llave
}

/// Llave a partir de lo guardado en el llavero: primero el texto hexadecimal (formato nuevo) y,
/// si no es válido, los bytes crudos de 32 posiciones (formato antiguo de Windows y macOS).
fn llave_desde_guardado(texto: Option<&str>, crudo: Option<&[u8]>) -> Option<Llave> {
    if let Some(llave) = texto.and_then(llave_desde_hex) {
        return Some(llave);
    }
    crudo.and_then(|c| <[u8; 32]>::try_from(c).ok()).map(Llave::desde_bytes)
}

impl AlmacenLlaves for LlaveroSistema {
    fn leer(&self, id: &str) -> Resultado<Option<Llave>> {
        let id = id.to_string();
        en_hilo(move || {
            let e = keyring::Entry::new(SERVICIO_LLAVERO, &id).map_err(|e| Error::otro(e.to_string()))?;
            let llave = match e.get_password() {
                Ok(mut t) => {
                    let mut llave = llave_desde_guardado(Some(&t), None);
                    if llave.is_none() {
                        // Texto que no es hex de 64: puede ser la llave cruda del formato antiguo.
                        llave = match e.get_secret() {
                            Ok(mut c) => {
                                let l = llave_desde_guardado(None, Some(&c));
                                c.zeroize();
                                l
                            }
                            Err(keyring::Error::NoEntry) => None,
                            Err(err) => {
                                t.zeroize();
                                return Err(Error::otro(format!("llavero del sistema: {err}")));
                            }
                        };
                    }
                    t.zeroize();
                    llave
                }
                Err(keyring::Error::NoEntry) => return Ok(None),
                Err(keyring::Error::BadEncoding(mut b)) => {
                    // Bytes que no son UTF-8: formato antiguo de 32 bytes crudos.
                    let l = llave_desde_guardado(None, Some(&b));
                    b.zeroize();
                    l
                }
                Err(err) => return Err(Error::otro(format!("llavero del sistema: {err}"))),
            };
            if llave.is_none() {
                log::warn!(
                    "se ignora una entrada del llavero ilegible; la llave se volverá a derivar con la contraseña maestra"
                );
            }
            Ok(llave)
        })
    }

    fn guardar(&self, id: &str, llave: &Llave) -> Resultado<()> {
        let id = id.to_string();
        let llave = llave.clone();
        en_hilo(move || {
            let e = keyring::Entry::new(SERVICIO_LLAVERO, &id).map_err(|e| Error::otro(format!("llavero del sistema: {e}")))?;
            // Borra la entrada anterior (p. ej. binaria del formato antiguo) antes de escribir.
            match e.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => {}
                Err(err) => return Err(Error::otro(format!("llavero del sistema: {err}"))),
            }
            let mut t = llave_a_texto(&llave);
            let r = e.set_password(&t).map_err(|err| Error::otro(format!("llavero del sistema: {err}")));
            t.zeroize();
            r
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

#[cfg(test)]
mod pruebas {
    use super::*;

    fn llave_de_prueba() -> Llave {
        Llave::desde_bytes(core::array::from_fn(|i| (i as u8).wrapping_mul(8).wrapping_add(1)))
    }

    #[test]
    fn ida_y_vuelta_hex() {
        let l = llave_de_prueba();
        let t = llave_a_texto(&l);
        assert_eq!(t.len(), 64);
        assert!(t.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)));
        assert_eq!(llave_desde_guardado(Some(&t), None), Some(l));
    }

    #[test]
    fn hex_en_mayusculas_se_acepta() {
        let l = llave_de_prueba();
        let t = llave_a_texto(&l).to_uppercase();
        assert_eq!(llave_desde_guardado(Some(&t), None), Some(l));
    }

    #[test]
    fn crudo_de_32_bytes_formato_antiguo() {
        let l = llave_de_prueba();
        assert_eq!(llave_desde_guardado(None, Some(&l.bytes()[..])), Some(l));
    }

    #[test]
    fn texto_invalido_cae_en_crudo_de_32_bytes() {
        let l = llave_de_prueba();
        assert_eq!(llave_desde_guardado(Some("no es hex"), Some(&l.bytes()[..])), Some(l));
    }

    #[test]
    fn longitud_incorrecta_es_none() {
        let t = llave_a_texto(&llave_de_prueba());
        assert_eq!(llave_desde_guardado(Some(&t[..62]), None), None);
        assert_eq!(llave_desde_guardado(Some(&format!("{t}00")), None), None);
        assert_eq!(llave_desde_guardado(None, Some(&[7u8; 31])), None);
        assert_eq!(llave_desde_guardado(None, Some(&[7u8; 33])), None);
    }

    #[test]
    fn texto_no_hex_es_none() {
        let no_hex = "g".repeat(64);
        assert_eq!(llave_desde_guardado(Some(&no_hex), None), None);
        assert_eq!(llave_desde_guardado(Some("zz"), None), None);
    }

    #[test]
    fn sin_contenido_es_none() {
        assert_eq!(llave_desde_guardado(None, None), None);
    }
}
