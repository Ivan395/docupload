//! Ajuste de la ventana maximizada en Windows.
//!
//! Al abrir, Slint pide su tamaño preferido (1440×900 lógicos) cuando la ventana ya está maximizada: Windows la
//! deja «maximizada» pero con ese tamaño (1800 px al 125 % en una pantalla de 1920) y queda una franja vacía a la
//! derecha. `is_maximized()` dice que sí lo está, así que hay que comparar el tamaño real con el del monitor.

use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumThreadWindows, GetWindow, GetWindowPlacement, GetWindowRect, IsWindowVisible, IsZoomed, SetWindowPlacement,
    ShowWindow, GW_OWNER, SW_MAXIMIZE, SW_RESTORE, WINDOWPLACEMENT,
};

/// Si la ventana está maximizada pero no llena el área de trabajo, la restaura y la vuelve a maximizar.
/// Además ajusta la posición restaurada (`rcNormalPosition`) si rebasa el área de trabajo del monitor.
/// Debe llamarse desde el hilo de la interfaz, con la ventana ya creada.
pub fn corregir_maximizado() {
    // SAFETY: solo recorre las ventanas de este hilo; la función de llamada es válida durante toda la llamada.
    unsafe {
        EnumThreadWindows(GetCurrentThreadId(), Some(revisar_ventana), 0);
    }
}

/// Si el rectángulo `actual` `(izq, arr, der, aba)` en coordenadas relativas al área de trabajo
/// es más ancho o más alto que `ancho_area × alto_area`, devuelve uno del 90 % centrado; si cabe, `None`.
fn rect_restaurado(actual: (i32, i32, i32, i32), ancho_area: i32, alto_area: i32) -> Option<(i32, i32, i32, i32)> {
    if ancho_area <= 0 || alto_area <= 0 {
        return None;
    }
    let ancho_actual = actual.2 - actual.0;
    let alto_actual = actual.3 - actual.1;
    if ancho_actual <= ancho_area && alto_actual <= alto_area {
        return None;
    }
    let nuevo_ancho = (ancho_area as i64 * 9 / 10) as i32;
    let nuevo_alto = (alto_area as i64 * 9 / 10) as i32;
    let izq = (ancho_area - nuevo_ancho) / 2;
    let arr = (alto_area - nuevo_alto) / 2;
    Some((izq, arr, izq + nuevo_ancho, arr + nuevo_alto))
}

/// Atiende la ventana principal (visible y sin dueña); devuelve 0 para detener el recorrido al encontrarla.
unsafe extern "system" fn revisar_ventana(ventana: HWND, _: LPARAM) -> i32 {
    // SAFETY: `ventana` viene de EnumThreadWindows y las estructuras viven en esta función.
    unsafe {
        if IsWindowVisible(ventana) == 0 || !GetWindow(ventana, GW_OWNER).is_null() {
            return 1;
        }
        let mut monitor: MONITORINFO = std::mem::zeroed();
        monitor.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(MonitorFromWindow(ventana, MONITOR_DEFAULTTONEAREST), &mut monitor) == 0 {
            return 0;
        }
        let area = monitor.rcWork;
        let ancho_area = area.right - area.left;
        let alto_area = area.bottom - area.top;

        let mut rect: RECT = std::mem::zeroed();
        if IsZoomed(ventana) != 0 && GetWindowRect(ventana, &mut rect) != 0 {
            if rect.right < area.right || rect.bottom < area.bottom {
                log::info!(
                    "Ventana maximizada de {}×{} en un área de {}×{}: se vuelve a maximizar",
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    ancho_area,
                    alto_area
                );
                ShowWindow(ventana, SW_RESTORE);
                ShowWindow(ventana, SW_MAXIMIZE);
            }
        }

        // Ajustar el tamaño restaurado aunque la ventana esté maximizada o no, conservando showCmd.
        let mut colocacion: WINDOWPLACEMENT = std::mem::zeroed();
        colocacion.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
        if GetWindowPlacement(ventana, &mut colocacion) != 0 {
            let origen_x = monitor.rcMonitor.left;
            let origen_y = monitor.rcMonitor.top;
            let rc = colocacion.rcNormalPosition;
            let actual = (
                rc.left - origen_x,
                rc.top - origen_y,
                rc.right - origen_x,
                rc.bottom - origen_y,
            );
            if let Some((izq, arr, der, aba)) = rect_restaurado(actual, ancho_area, alto_area) {
                log::info!(
                    "Tamaño restaurado {}×{} rebasa área de {}×{}: se ajusta a {}×{}",
                    rc.right - rc.left,
                    rc.bottom - rc.top,
                    ancho_area,
                    alto_area,
                    der - izq,
                    aba - arr
                );
                colocacion.rcNormalPosition = RECT {
                    left: izq + origen_x,
                    top: arr + origen_y,
                    right: der + origen_x,
                    bottom: aba + origen_y,
                };
                SetWindowPlacement(ventana, &colocacion);
            }
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_restaurado_devuelve_none_si_ya_cabe() {
        assert_eq!(rect_restaurado((100, 80, 1300, 880), 1920, 1032), None);
        assert_eq!(rect_restaurado((0, 0, 1920, 1032), 1920, 1032), None);
        assert_eq!(rect_restaurado((0, 0, 1800, 1125), 0, 1032), None);
        assert_eq!(rect_restaurado((0, 0, 1800, 1125), 1920, -1), None);
    }

    #[test]
    fn rect_restaurado_ajusta_cuando_es_mas_alto_o_mas_ancho() {
        // Caso reportado: 1800×1125 en área de trabajo de 1920×1032 (1080 menos barra de tareas).
        assert_eq!(
            rect_restaurado((60, 0, 1860, 1125), 1920, 1032),
            Some((96, 52, 1824, 980))
        );
        // Demasiado ancho aunque cabe de alto.
        assert_eq!(
            rect_restaurado((0, 10, 2000, 810), 1920, 1080),
            Some((96, 54, 1824, 1026))
        );
        // Excede en ambos ejes.
        assert_eq!(
            rect_restaurado((-20, -20, 2100, 1200), 1600, 900),
            Some((80, 45, 1520, 855))
        );
    }
}
