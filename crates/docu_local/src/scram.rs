//! Verificadores SCRAM-SHA-256 de PostgreSQL (RFC 5802 y 7677).
//!
//! Así se guarda una contraseña en PostgreSQL cuando `password_encryption = scram-sha-256`:
//! `SCRAM-SHA-256$<iteraciones>:<sal base64>$<StoredKey base64>:<ServerKey base64>`. Con este verificador el
//! cambio de contraseña (`ALTER ROLE … PASSWORD`) no manda la contraseña en claro al servidor.

use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use hmac::digest::KeyInit;
use hmac::{Hmac, Mac};
use rand::TryRng;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// Iteraciones de PBKDF2 que usa PostgreSQL por omisión (`scram_iterations`).
pub const ITERACIONES: u32 = 4096;
/// Tamaño de la sal nueva.
const TAM_SAL: usize = 16;

type HmacSha256 = Hmac<Sha256>;

/// HMAC-SHA-256 de la concatenación de `datos` con `clave`.
fn mac(clave: &[u8], datos: &[&[u8]]) -> [u8; 32] {
    let mut m = <HmacSha256 as KeyInit>::new_from_slice(clave).expect("HMAC admite llaves de cualquier tamaño");
    for d in datos {
        m.update(d);
    }
    let mut salida = [0u8; 32];
    salida.copy_from_slice(&m.finalize().into_bytes());
    salida
}

/// `Hi(contraseña, sal, iteraciones)` de RFC 5802: PBKDF2-HMAC-SHA-256 de un solo bloque (32 bytes).
fn hi(contrasena: &[u8], sal: &[u8], iteraciones: u32) -> Zeroizing<[u8; 32]> {
    let mut u = mac(contrasena, &[sal, &1u32.to_be_bytes()]);
    let mut resultado = u;
    for _ in 1..iteraciones {
        u = mac(contrasena, &[&u[..]]);
        for (r, b) in resultado.iter_mut().zip(u.iter()) {
            *r ^= b;
        }
    }
    u.fill(0);
    Zeroizing::new(resultado)
}

/// Verificador SCRAM-SHA-256 de `contrasena` con la sal y las iteraciones dadas (formato de PostgreSQL).
pub fn verificador_scram_sha256(contrasena: &str, sal: &[u8], iteraciones: u32) -> String {
    let salada = hi(contrasena.as_bytes(), sal, iteraciones);
    let clave_cliente = mac(&salada[..], &[b"Client Key"]);
    let clave_almacenada = Sha256::digest(clave_cliente);
    let clave_servidor = mac(&salada[..], &[b"Server Key"]);
    format!(
        "SCRAM-SHA-256${iteraciones}:{}${}:{}",
        B64.encode(sal),
        B64.encode(clave_almacenada),
        B64.encode(clave_servidor)
    )
}

/// Verificador nuevo para `contrasena`: sal aleatoria de 16 bytes y [`ITERACIONES`].
pub fn verificador_nuevo(contrasena: &str) -> String {
    let mut sal = [0u8; TAM_SAL];
    rand::rngs::SysRng.try_fill_bytes(&mut sal).expect("entropía del sistema");
    verificador_scram_sha256(contrasena, &sal, ITERACIONES)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Vector de prueba de RFC 7677 (contraseña "pencil").
    #[test]
    fn scram_vector_rfc_7677() {
        let sal = B64.decode("W22ZaJ0SNY7soEsUEjb6gQ==").unwrap();
        let v = verificador_scram_sha256("pencil", &sal, 4096);
        assert_eq!(
            v,
            "SCRAM-SHA-256$4096:W22ZaJ0SNY7soEsUEjb6gQ==$WG5d8oPm3OtcPnkdi4Uo7BkeZkBFzpcXkuLmtbsT4qY=:wfPLwcE6nTWhTAmQ7tl2KeoiWGPlZqQxSrmfPwDl2dU="
        );
    }

    #[test]
    fn scram_verificador_nuevo_es_aleatorio_y_con_formato() {
        let a = verificador_nuevo("una contraseña de prueba");
        let b = verificador_nuevo("una contraseña de prueba");
        assert_ne!(a, b, "la sal cambia en cada verificador");
        assert!(a.starts_with("SCRAM-SHA-256$4096:"));
        assert!(b.starts_with("SCRAM-SHA-256$4096:"));
    }
}
