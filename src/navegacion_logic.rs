//! Navegación: apertura del Reporte de Liquidaciones cuando todavía no se elige la revisión.
//!
//! El analista va a Revisiones, elige una y la app entra directo al reporte.

use std::sync::atomic::{AtomicBool, Ordering};

/// Fecha para un campo de formulario: vacía si la revisión no la tiene.
pub fn fecha_o_vacio(texto: &str) -> String {
    let t = texto.trim();
    if t.chars().any(|c| c.is_ascii_digit()) { t.to_string() } else { String::new() }
}

// Intención pendiente: el usuario pidió el Reporte de Liquidaciones sin revisión elegida.
static REPORTE_PENDIENTE: AtomicBool = AtomicBool::new(false);

/// Marca que la próxima revisión elegida debe abrir el Reporte de Liquidaciones.
pub fn marcar_reporte_pendiente() {
    REPORTE_PENDIENTE.store(true, Ordering::SeqCst);
}

/// Quita la intención pendiente (al cambiar de vista por otro camino).
pub fn limpiar_reporte_pendiente() {
    REPORTE_PENDIENTE.store(false, Ordering::SeqCst);
}

/// Devuelve si había una intención pendiente y la consume.
pub fn tomar_reporte_pendiente() -> bool {
    REPORTE_PENDIENTE.swap(false, Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fecha_de_formulario_vacia_si_no_hay_valor() {
        assert_eq!(fecha_o_vacio("-- / -- / ----"), "");
        assert_eq!(fecha_o_vacio(""), "");
        assert_eq!(fecha_o_vacio(" 01/02/2026 "), "01/02/2026");
    }

    #[test]
    fn reporte_pendiente_se_consume_una_vez() {
        limpiar_reporte_pendiente();
        assert!(!tomar_reporte_pendiente());
        marcar_reporte_pendiente();
        assert!(tomar_reporte_pendiente());
        assert!(!tomar_reporte_pendiente());
    }
}
