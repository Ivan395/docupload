//! Llaves y cifrado (5.1, 5.5, 8.2).
//!
//! ```text
//! Contraseña maestra ─ Argon2id(sal, m=64 MiB, t=3, p=1) → KEK
//!                        └─ envuelve → DEK (32 bytes aleatorios, una por perfil)
//!                              ├─ HKDF(DEK, "docupload-v2-sqlite") → llave de SQLite
//!                              ├─ HKDF(DEK, "docupload-v2-vault")  → llave raíz de la bóveda
//!                              ├─ HKDF(DEK, "docupload-v2-logs")   → llave de logs
//!                              └─ HKDF(DEK, "docupload-v2-cred")   → credenciales del analista
//! remote_config.enc → HKDF(KEK, "docupload-v2-machine-config")
//! ```
//!
//! Formatos (todos con XChaCha20-Poly1305; la etiqueta detecta cualquier alteración):
//! - **Sobre con contraseña** (`llave.enc`, `remote_config.enc`): `"DOCUPW01" | m_kib u32 | t u32 | p u32 |
//!   sal[16] | nonce[24] | cifrado+tag`. La sal y los parámetros viajan en el archivo, así que uno preparado
//!   en otro equipo se abre con la misma contraseña.
//! - **Sobre con llave** (`credenciales.enc`, pequeños): `"DOCUKY01" | nonce[24] | cifrado+tag`.
//! - **Flujo por bloques** (bóveda): `"DOCUVL01" | prefijo_nonce[19] | bloques de 64 KiB + tag` con la
//!   construcción STREAM (contador big-endian de 32 bits y marca de último bloque). Un archivo truncado o
//!   reordenado no descifra.
//!
//! La autenticación adicional (AAD) ata el contenido a su propósito (p. ej. el UUID del objeto), así que
//! un archivo cifrado no puede pasar por otro.

use std::io::{Read, Write};

use chacha20poly1305::aead::stream::{DecryptorBE32, EncryptorBE32};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use rand::RngCore;
use sha2::Sha256;
use zeroize::{Zeroize, Zeroizing};

use crate::{Error, Resultado};

pub const ETIQUETA_SQLITE: &str = "docupload-v2-sqlite";
pub const ETIQUETA_BOVEDA: &str = "docupload-v2-vault";
pub const ETIQUETA_LOGS: &str = "docupload-v2-logs";
pub const ETIQUETA_CREDENCIALES: &str = "docupload-v2-cred";
pub const ETIQUETA_CONFIG_MAQUINA: &str = "docupload-v2-machine-config";

const MAGIA_PW: &[u8; 8] = b"DOCUPW01";
const MAGIA_KY: &[u8; 8] = b"DOCUKY01";
const MAGIA_FLUJO: &[u8; 8] = b"DOCUVL01";
/// Tamaño de bloque del cifrado por flujo (8.2).
pub const BLOQUE: usize = 64 * 1024;
const TAG: usize = 16;

/// Parámetros de Argon2id. Los predeterminados siguen el análisis (5.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParamsArgon {
    pub m_kib: u32,
    pub t: u32,
    pub p: u32,
}

impl Default for ParamsArgon {
    fn default() -> Self {
        ParamsArgon { m_kib: 64 * 1024, t: 3, p: 1 }
    }
}

impl ParamsArgon {
    /// Parámetros baratos, solo para pruebas.
    pub fn pruebas() -> Self {
        ParamsArgon { m_kib: 256, t: 1, p: 1 }
    }
}

/// Llave simétrica de 32 bytes que se borra de memoria al soltarse.
#[derive(Clone, PartialEq, Eq)]
pub struct Llave(Zeroizing<[u8; 32]>);

impl Llave {
    pub fn desde_bytes(b: [u8; 32]) -> Self {
        Llave(Zeroizing::new(b))
    }

    pub fn aleatoria() -> Self {
        let mut b = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut b);
        let l = Llave::desde_bytes(b);
        b.zeroize();
        l
    }

    pub fn bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Subllave HKDF-SHA256 con la etiqueta dada.
    pub fn derivar(&self, etiqueta: &str) -> Llave {
        let hk = Hkdf::<Sha256>::new(None, self.0.as_ref());
        let mut out = [0u8; 32];
        hk.expand(etiqueta.as_bytes(), &mut out).expect("32 bytes es una longitud válida para HKDF");
        let l = Llave::desde_bytes(out);
        out.zeroize();
        l
    }

    fn aead(&self) -> XChaCha20Poly1305 {
        XChaCha20Poly1305::new(self.0.as_ref().into())
    }
}

impl std::fmt::Debug for Llave {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Llave(**oculta**)")
    }
}

fn aleatorio<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    rand::rngs::OsRng.fill_bytes(&mut b);
    b
}

/// KEK = Argon2id(contraseña, sal).
pub fn derivar_kek(contrasena: &str, sal: &[u8; 16], p: ParamsArgon) -> Resultado<Llave> {
    let params = argon2::Params::new(p.m_kib, p.t, p.p, Some(32))
        .map_err(|e| Error::otro(format!("parámetros de Argon2 inválidos: {e}")))?;
    let a = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut out = [0u8; 32];
    a.hash_password_into(contrasena.as_bytes(), sal, &mut out)
        .map_err(|e| Error::otro(format!("Argon2 falló: {e}")))?;
    let l = Llave::desde_bytes(out);
    out.zeroize();
    Ok(l)
}

fn error_descifrado() -> Error {
    Error::Descifrado
}

/// Cifra `datos` con `llave` (sobre con llave).
pub fn sellar(llave: &Llave, aad: &[u8], datos: &[u8]) -> Vec<u8> {
    let nonce = aleatorio::<24>();
    let ct = llave
        .aead()
        .encrypt(XNonce::from_slice(&nonce), Payload { msg: datos, aad })
        .expect("XChaCha20-Poly1305 no falla al cifrar en memoria");
    let mut out = Vec::with_capacity(8 + 24 + ct.len());
    out.extend_from_slice(MAGIA_KY);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    out
}

/// Descifra un sobre con llave.
pub fn abrir(llave: &Llave, aad: &[u8], sobre: &[u8]) -> Resultado<Zeroizing<Vec<u8>>> {
    if sobre.len() < 8 + 24 + TAG || &sobre[..8] != MAGIA_KY {
        return Err(Error::otro("el archivo cifrado no tiene el formato esperado"));
    }
    let pt = llave
        .aead()
        .decrypt(XNonce::from_slice(&sobre[8..32]), Payload { msg: &sobre[32..], aad })
        .map_err(|_| error_descifrado())?;
    Ok(Zeroizing::new(pt))
}

/// Cifra `datos` con una llave derivada de la contraseña (sobre con contraseña).
/// `etiqueta` se aplica con HKDF sobre la KEK (p. ej. [`ETIQUETA_CONFIG_MAQUINA`]); `None` usa la KEK.
pub fn sellar_con_contrasena(
    contrasena: &str,
    etiqueta: Option<&str>,
    params: ParamsArgon,
    datos: &[u8],
) -> Resultado<Vec<u8>> {
    let sal = aleatorio::<16>();
    let kek = derivar_kek(contrasena, &sal, params)?;
    let llave = etiqueta.map(|e| kek.derivar(e)).unwrap_or(kek);
    let mut cab = Vec::with_capacity(8 + 12 + 16);
    cab.extend_from_slice(MAGIA_PW);
    cab.extend_from_slice(&params.m_kib.to_le_bytes());
    cab.extend_from_slice(&params.t.to_le_bytes());
    cab.extend_from_slice(&params.p.to_le_bytes());
    cab.extend_from_slice(&sal);
    let nonce = aleatorio::<24>();
    // La cabecera completa es AAD: cambiar los parámetros o la sal invalida el archivo.
    let ct = llave
        .aead()
        .encrypt(XNonce::from_slice(&nonce), Payload { msg: datos, aad: &cab })
        .expect("XChaCha20-Poly1305 no falla al cifrar en memoria");
    let mut out = cab;
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Ok(out)
}

/// Descifra un sobre con contraseña.
pub fn abrir_con_contrasena(contrasena: &str, etiqueta: Option<&str>, sobre: &[u8]) -> Resultado<Zeroizing<Vec<u8>>> {
    const CAB: usize = 8 + 12 + 16;
    if sobre.len() < CAB + 24 + TAG || &sobre[..8] != MAGIA_PW {
        return Err(Error::otro("el archivo cifrado con contraseña no tiene el formato esperado"));
    }
    let u = |i: usize| u32::from_le_bytes(sobre[i..i + 4].try_into().unwrap());
    let params = ParamsArgon { m_kib: u(8), t: u(12), p: u(16) };
    let sal: [u8; 16] = sobre[20..36].try_into().unwrap();
    let kek = derivar_kek(contrasena, &sal, params)?;
    let llave = etiqueta.map(|e| kek.derivar(e)).unwrap_or(kek);
    let pt = llave
        .aead()
        .decrypt(
            XNonce::from_slice(&sobre[CAB..CAB + 24]),
            Payload { msg: &sobre[CAB + 24..], aad: &sobre[..CAB] },
        )
        .map_err(|_| Error::ContrasenaIncorrecta)?;
    Ok(Zeroizing::new(pt))
}

/// Envuelve la DEK con la contraseña maestra (`llave.enc`).
pub fn envolver_dek(contrasena: &str, params: ParamsArgon, dek: &Llave) -> Resultado<Vec<u8>> {
    sellar_con_contrasena(contrasena, None, params, dek.bytes())
}

/// Recupera la DEK de `llave.enc`.
pub fn desenvolver_dek(contrasena: &str, sobre: &[u8]) -> Resultado<Llave> {
    let pt = abrir_con_contrasena(contrasena, None, sobre)?;
    let b: [u8; 32] = pt.as_slice().try_into().map_err(|_| Error::otro("llave.enc con longitud inesperada"))?;
    Ok(Llave::desde_bytes(b))
}

/// Cifra en streaming `entrada` → `salida` en bloques de 64 KiB. Devuelve los bytes en claro leídos.
pub fn cifrar_flujo<R: Read, W: Write>(llave: &Llave, aad: &[u8], mut entrada: R, mut salida: W) -> Resultado<u64> {
    let prefijo = aleatorio::<19>();
    salida.write_all(MAGIA_FLUJO)?;
    salida.write_all(&prefijo)?;
    let mut enc = EncryptorBE32::from_aead(llave.aead(), prefijo.as_ref().into());
    let mut actual = Zeroizing::new(vec![0u8; BLOQUE]);
    let mut n_actual = leer_completo(&mut entrada, &mut actual)?;
    let mut total = n_actual as u64;
    loop {
        let mut siguiente = Zeroizing::new(vec![0u8; BLOQUE]);
        let n_sig = if n_actual == BLOQUE { leer_completo(&mut entrada, &mut siguiente)? } else { 0 };
        if n_sig == 0 {
            let ct = enc
                .encrypt_last(Payload { msg: &actual[..n_actual], aad })
                .map_err(|_| Error::otro("error al cifrar el último bloque"))?;
            salida.write_all(&ct)?;
            break;
        }
        let ct = enc
            .encrypt_next(Payload { msg: &actual[..n_actual], aad })
            .map_err(|_| Error::otro("error al cifrar un bloque"))?;
        salida.write_all(&ct)?;
        actual = siguiente;
        n_actual = n_sig;
        total += n_sig as u64;
    }
    salida.flush()?;
    Ok(total)
}

/// Descifra en streaming lo producido por [`cifrar_flujo`]. Devuelve los bytes en claro escritos.
pub fn descifrar_flujo<R: Read, W: Write>(llave: &Llave, aad: &[u8], mut entrada: R, mut salida: W) -> Resultado<u64> {
    let mut cab = [0u8; 8 + 19];
    entrada.read_exact(&mut cab).map_err(|_| Error::otro("archivo cifrado truncado"))?;
    if &cab[..8] != MAGIA_FLUJO {
        return Err(Error::otro("el archivo no es un objeto cifrado de la bóveda"));
    }
    let mut dec = DecryptorBE32::from_aead(llave.aead(), cab[8..].into());
    let tam = BLOQUE + TAG;
    let mut actual = vec![0u8; tam];
    let mut n_actual = leer_completo(&mut entrada, &mut actual)?;
    let mut total = 0u64;
    loop {
        let mut siguiente = vec![0u8; tam];
        let n_sig = if n_actual == tam { leer_completo(&mut entrada, &mut siguiente)? } else { 0 };
        if n_sig == 0 {
            let pt = Zeroizing::new(
                dec.decrypt_last(Payload { msg: &actual[..n_actual], aad }).map_err(|_| error_descifrado())?,
            );
            salida.write_all(&pt)?;
            total += pt.len() as u64;
            break;
        }
        let pt = Zeroizing::new(
            dec.decrypt_next(Payload { msg: &actual[..n_actual], aad }).map_err(|_| error_descifrado())?,
        );
        salida.write_all(&pt)?;
        total += pt.len() as u64;
        actual = siguiente;
        n_actual = n_sig;
    }
    salida.flush()?;
    Ok(total)
}

fn leer_completo<R: Read>(r: &mut R, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hkdf_separa_llaves_por_proposito() {
        let dek = Llave::aleatoria();
        let a = dek.derivar(ETIQUETA_SQLITE);
        assert_eq!(a, dek.derivar(ETIQUETA_SQLITE));
        assert_ne!(a, dek.derivar(ETIQUETA_BOVEDA));
        assert_ne!(a.bytes(), dek.bytes());
    }

    #[test]
    fn dek_envuelta_con_contrasena() {
        let dek = Llave::aleatoria();
        let sobre = envolver_dek("maestra", ParamsArgon::pruebas(), &dek).unwrap();
        assert_eq!(desenvolver_dek("maestra", &sobre).unwrap(), dek);
        assert!(matches!(desenvolver_dek("otra", &sobre), Err(Error::ContrasenaIncorrecta)));
        // Alterar los parámetros de la cabecera invalida el archivo.
        let mut alterado = sobre.clone();
        alterado[12] ^= 1;
        assert!(desenvolver_dek("maestra", &alterado).is_err());
    }

    #[test]
    fn sobre_con_llave_y_aad() {
        let k = Llave::aleatoria();
        let s = sellar(&k, b"cred", b"usuario:clave");
        assert_eq!(abrir(&k, b"cred", &s).unwrap().as_slice(), b"usuario:clave");
        assert!(abrir(&k, b"otro", &s).is_err());
        assert!(abrir(&Llave::aleatoria(), b"cred", &s).is_err());
    }

    #[test]
    fn flujo_ida_y_vuelta_en_varios_tamanos() {
        let k = Llave::aleatoria();
        for n in [0usize, 1, BLOQUE - 1, BLOQUE, BLOQUE + 1, 3 * BLOQUE + 17] {
            let datos: Vec<u8> = (0..n).map(|i| (i * 31 % 251) as u8).collect();
            let mut cifrado = Vec::new();
            assert_eq!(cifrar_flujo(&k, b"obj", &datos[..], &mut cifrado).unwrap(), n as u64);
            let mut claro = Vec::new();
            assert_eq!(descifrar_flujo(&k, b"obj", &cifrado[..], &mut claro).unwrap(), n as u64, "n={n}");
            assert_eq!(claro, datos);
            // AAD distinta (otro objeto) no descifra.
            assert!(descifrar_flujo(&k, b"otro", &cifrado[..], &mut Vec::new()).is_err());
        }
    }

    #[test]
    fn flujo_truncado_o_alterado_no_descifra() {
        let k = Llave::aleatoria();
        let datos = vec![5u8; 2 * BLOQUE + 10];
        let mut c = Vec::new();
        cifrar_flujo(&k, b"", &datos[..], &mut c).unwrap();
        // Quitar el último bloque completo (y su tag): el anterior no lleva marca de último.
        let truncado = &c[..8 + 19 + 2 * (BLOQUE + TAG)];
        assert!(descifrar_flujo(&k, b"", truncado, &mut Vec::new()).is_err());
        let mut alterado = c.clone();
        let i = alterado.len() / 2;
        alterado[i] ^= 0x80;
        assert!(descifrar_flujo(&k, b"", &alterado[..], &mut Vec::new()).is_err());
    }
}
