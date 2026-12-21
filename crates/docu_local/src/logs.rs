//! Logs cifrados (D25, 5.5).
//!
//! Cada registro es un marco independiente `[longitud u32 LE][nonce 24][cifrado + tag]` con
//! XChaCha20-Poly1305 y la llave `HKDF(DEK, "docupload-v2-logs")`. Un corte de luz solo puede dañar el
//! último marco, que se descarta al leer. Rotación: 5 archivos de 10 MB (`app.log.enc`, `app.log.1.enc`…).
//!
//! Los mensajes previos a tener la llave se guardan en memoria ([`EscritorLog::pendientes`]) y se escriben
//! cifrados en cuanto la llave está disponible.

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::XChaCha20Poly1305;
use rand::TryRng;

use crate::crypto::Llave;
use crate::Resultado;

pub const TAM_MAXIMO: u64 = 10 * 1024 * 1024;
pub const ROTACIONES: usize = 5;
const AAD: &[u8] = b"docupload-log-v1";
const MAX_MARCO: usize = 1024 * 1024;

pub struct EscritorLog {
    ruta: PathBuf,
    llave: Mutex<Option<Llave>>,
    pendientes: Mutex<Vec<String>>,
    tam_maximo: u64,
}

impl EscritorLog {
    /// `ruta` es el archivo principal (p. ej. `logs/app.log.enc`).
    pub fn new(ruta: impl Into<PathBuf>) -> Self {
        EscritorLog { ruta: ruta.into(), llave: Mutex::new(None), pendientes: Mutex::new(Vec::new()), tam_maximo: TAM_MAXIMO }
    }

    pub fn con_tam_maximo(mut self, bytes: u64) -> Self {
        self.tam_maximo = bytes;
        self
    }

    /// Fija la llave de logs y escribe lo pendiente.
    pub fn activar(&self, llave_logs: Llave) -> Resultado<()> {
        *self.llave.lock().unwrap() = Some(llave_logs);
        let pend = std::mem::take(&mut *self.pendientes.lock().unwrap());
        for l in pend {
            self.escribir(&l)?;
        }
        Ok(())
    }

    pub fn pendientes(&self) -> usize {
        self.pendientes.lock().unwrap().len()
    }

    /// Agrega una línea (cifrada si hay llave; en memoria si todavía no).
    pub fn escribir(&self, linea: &str) -> Resultado<()> {
        let guard = self.llave.lock().unwrap();
        let Some(llave) = guard.as_ref() else {
            let mut p = self.pendientes.lock().unwrap();
            if p.len() < 10_000 {
                p.push(linea.to_string());
            }
            return Ok(());
        };
        if let Some(d) = self.ruta.parent() {
            std::fs::create_dir_all(d)?;
        }
        if std::fs::metadata(&self.ruta).map(|m| m.len()).unwrap_or(0) >= self.tam_maximo {
            rotar(&self.ruta)?;
        }
        let marco = cifrar_marco(llave, linea.as_bytes());
        let mut o = OpenOptions::new();
        o.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut f = o.open(&self.ruta)?;
        f.write_all(&marco)?;
        Ok(())
    }
}

fn ruta_rotada(ruta: &Path, n: usize) -> PathBuf {
    let nombre = ruta.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let base = nombre.strip_suffix(".enc").unwrap_or(&nombre);
    ruta.with_file_name(format!("{base}.{n}.enc"))
}

fn rotar(ruta: &Path) -> std::io::Result<()> {
    let ultima = ruta_rotada(ruta, ROTACIONES - 1);
    let _ = std::fs::remove_file(&ultima);
    for n in (1..ROTACIONES - 1).rev() {
        let de = ruta_rotada(ruta, n);
        if de.exists() {
            std::fs::rename(&de, ruta_rotada(ruta, n + 1))?;
        }
    }
    std::fs::rename(ruta, ruta_rotada(ruta, 1))
}

fn cifrar_marco(llave: &Llave, texto: &[u8]) -> Vec<u8> {
    let mut nonce = [0u8; 24];
    rand::rngs::SysRng.try_fill_bytes(&mut nonce).expect("entropía del sistema");
    let ct = XChaCha20Poly1305::new(llave.bytes().into())
        .encrypt((&nonce).into(), Payload { msg: texto, aad: AAD })
        .expect("cifrado en memoria");
    let mut v = Vec::with_capacity(4 + 24 + ct.len());
    v.extend_from_slice(&((24 + ct.len()) as u32).to_le_bytes());
    v.extend_from_slice(&nonce);
    v.extend_from_slice(&ct);
    v
}

/// Lee y descifra un archivo de log. Los marcos dañados se cuentan y se omiten; un último marco cortado
/// se descarta.
pub fn leer(ruta: &Path, llave_logs: &Llave) -> Resultado<(Vec<String>, usize)> {
    let mut datos = Vec::new();
    std::fs::File::open(ruta)?.read_to_end(&mut datos)?;
    let aead = XChaCha20Poly1305::new(llave_logs.bytes().into());
    let (mut lineas, mut danados, mut i) = (Vec::new(), 0usize, 0usize);
    while i + 4 <= datos.len() {
        let n = u32::from_le_bytes(datos[i..i + 4].try_into().unwrap()) as usize;
        if !(24 + 16..=MAX_MARCO).contains(&n) || i + 4 + n > datos.len() {
            if i + 4 + n > datos.len() && n <= MAX_MARCO {
                // Último marco cortado (corte de luz).
                danados += 1;
                break;
            }
            danados += 1;
            break;
        }
        let m = &datos[i + 4..i + 4 + n];
        let nonce: &[u8; 24] = m[..24].try_into().expect("longitud comprobada");
        match aead.decrypt(nonce.into(), Payload { msg: &m[24..], aad: AAD }) {
            Ok(pt) => lineas.push(String::from_utf8_lossy(&pt).into_owned()),
            Err(_) => danados += 1,
        }
        i += 4 + n;
    }
    Ok((lineas, danados))
}

/// Archivos de un log en orden cronológico (el más viejo primero).
pub fn archivos_en_orden(ruta: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = (1..ROTACIONES).rev().map(|n| ruta_rotada(ruta, n)).filter(|p| p.exists()).collect();
    if ruta.exists() {
        v.push(ruta.to_path_buf());
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escribe_lee_pendientes_rotacion_y_corte() {
        let dir = tempfile::tempdir().unwrap();
        let ruta = dir.path().join("logs").join("app.log.enc");
        let w = EscritorLog::new(&ruta).con_tam_maximo(300);
        w.escribir("antes de la llave").unwrap();
        assert_eq!(w.pendientes(), 1);
        let k = Llave::aleatoria();
        w.activar(k.clone()).unwrap();
        for i in 0..20 {
            w.escribir(&format!("linea {i} con contraseña=*** omitida")).unwrap();
        }
        let archivos = archivos_en_orden(&ruta);
        assert!(archivos.len() > 1 && archivos.len() <= ROTACIONES);
        let todo: Vec<String> = archivos.iter().flat_map(|a| leer(a, &k).unwrap().0).collect();
        assert_eq!(todo.last().unwrap(), "linea 19 con contraseña=*** omitida");
        // Nada en claro en disco.
        let bytes = std::fs::read(&ruta).unwrap();
        assert!(!bytes.windows(5).any(|x| x == b"linea"));
        // Último marco cortado: se descarta sin perder los anteriores.
        let completos = leer(&ruta, &k).unwrap().0.len();
        let mut f = OpenOptions::new().append(true).open(&ruta).unwrap();
        f.write_all(&[200, 0, 0, 0, 1, 2, 3]).unwrap();
        let (l, d) = leer(&ruta, &k).unwrap();
        assert_eq!((l.len(), d), (completos, 1));
        // Otra llave: todo dañado, nada en claro.
        assert!(leer(&ruta, &Llave::aleatoria()).unwrap().0.is_empty());
    }
}
