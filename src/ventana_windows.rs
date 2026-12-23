//! Ajuste de la ventana maximizada en Windows.
//!
//! Al abrir, Slint pide su tamaño preferido (1440×900 lógicos) cuando la ventana ya está maximizada: Windows la
//! deja «maximizada» pero con ese tamaño (1800 px al 125 % en una pantalla de 1920) y queda una franja vacía a la
//! derecha. `is_maximized()` dice que sí lo está, así que hay que comparar el tamaño real con el del monitor.

use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumThreadWindows, GetWindow, GetWindowRect, IsWindowVisible, IsZoomed, ShowWindow, GW_OWNER, SW_MAXIMIZE,
    SW_RESTORE,
};

/// Si la ventana está maximizada pero no llena el área de trabajo, la restaura y la vuelve a maximizar.
/// Debe llamarse desde el hilo de la interfaz, con la ventana ya creada.
pub fn corregir_maximizado() {
    // SAFETY: solo recorre las ventanas de este hilo; la función de llamada es válida durante toda la llamada.
    unsafe {
        EnumThreadWindows(GetCurrentThreadId(), Some(revisar_ventana), 0);
    }
}

/// Atiende la ventana principal (visible y sin dueña); devuelve 0 para detener el recorrido al encontrarla.
unsafe extern "system" fn revisar_ventana(ventana: HWND, _: LPARAM) -> i32 {
    // SAFETY: `ventana` viene de EnumThreadWindows y las estructuras viven en esta función.
    unsafe {
        if IsWindowVisible(ventana) == 0 || !GetWindow(ventana, GW_OWNER).is_null() {
            return 1;
        }
        let mut rect: RECT = std::mem::zeroed();
        let mut monitor: MONITORINFO = std::mem::zeroed();
        monitor.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if IsZoomed(ventana) == 0
            || GetWindowRect(ventana, &mut rect) == 0
            || GetMonitorInfoW(MonitorFromWindow(ventana, MONITOR_DEFAULTTONEAREST), &mut monitor) == 0
        {
            return 0;
        }
        let area = monitor.rcWork;
        if rect.right < area.right || rect.bottom < area.bottom {
            log::info!(
                "Ventana maximizada de {}×{} en un área de {}×{}: se vuelve a maximizar",
                rect.right - rect.left,
                rect.bottom - rect.top,
                area.right - area.left,
                area.bottom - area.top
            );
            ShowWindow(ventana, SW_RESTORE);
            ShowWindow(ventana, SW_MAXIMIZE);
        }
        0
    }
}
