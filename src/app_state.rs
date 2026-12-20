use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

/// Estado persistido del widget entre reinicios (posición, minimizado, pestaña activa y always-on-top).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PersistedState {
    pub pos_x: Option<f32>,
    pub pos_y: Option<f32>,
    pub minimized: bool,
    pub active_slide: usize,
    pub always_on_top: Option<bool>,
    pub opacity: Option<f32>,
}

impl PersistedState {
    fn state_path() -> Option<PathBuf> {
        let base = dirs::data_local_dir().or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        })?;
        Some(base.join("jm-tokendesk").join("state.json"))
    }

    pub fn load() -> Self {
        let Some(path) = Self::state_path() else {
            return Self::default();
        };
        let Ok(raw) = fs::read_to_string(&path) else {
            return Self::default();
        };
        let mut parsed = serde_json::from_str::<PersistedState>(&raw).unwrap_or_default();
        // Evita restaurar coordenadas inválidas (ej. -32000 cuando Windows minimiza una ventana).
        if let (Some(x), Some(y)) = (parsed.pos_x, parsed.pos_y) {
            if !is_valid_window_pos(x, y) {
                parsed.pos_x = None;
                parsed.pos_y = None;
            }
        } else {
            parsed.pos_x = None;
            parsed.pos_y = None;
        }
        parsed
    }

    pub fn save(&self) {
        let Some(path) = Self::state_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(&path, json);
        }
    }
}

pub fn is_valid_window_pos(x: f32, y: f32) -> bool {
    x.is_finite()
        && y.is_finite()
        && (-8_000.0..=16_000.0).contains(&x)
        && (-4_000.0..=10_000.0).contains(&y)
}

/// Garantiza una sola instancia activa del widget en Windows.
/// Si ya existe una instancia, intenta traerla al frente y devuelve `None`.
pub struct SingleInstanceGuard {
    #[cfg(windows)]
    handle: *mut core::ffi::c_void,
}

impl SingleInstanceGuard {
    #[cfg(windows)]
    pub fn acquire() -> Option<Self> {
        const ERROR_ALREADY_EXISTS: u32 = 183;
        const SW_RESTORE: i32 = 9;

        extern "system" {
            fn CreateMutexW(
                lp_mutex_attributes: *const core::ffi::c_void,
                b_initial_owner: i32,
                lp_name: *const u16,
            ) -> *mut core::ffi::c_void;
            fn GetLastError() -> u32;
            fn CloseHandle(h_object: *mut core::ffi::c_void) -> i32;
            fn FindWindowW(lp_class_name: *const u16, lp_window_name: *const u16) -> *mut core::ffi::c_void;
            fn ShowWindow(h_wnd: *mut core::ffi::c_void, n_cmd_show: i32) -> i32;
            fn SetForegroundWindow(h_wnd: *mut core::ffi::c_void) -> i32;
        }

        let mutex_name: Vec<u16> = "Local\\JMCODE.jm-tokendesk.SingleInstance\0"
            .encode_utf16()
            .collect();

        unsafe {
            let handle = CreateMutexW(core::ptr::null(), 0, mutex_name.as_ptr());
            if handle.is_null() {
                // Si falla crear el mutex por alguna razón inesperada, no bloqueamos el arranque.
                return Some(Self { handle });
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let title: Vec<u16> = "jm-tokendesk\0".encode_utf16().collect();
                let hwnd = FindWindowW(core::ptr::null(), title.as_ptr());
                if !hwnd.is_null() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                    let _ = SetForegroundWindow(hwnd);
                }
                let _ = CloseHandle(handle);
                return None;
            }
            Some(Self { handle })
        }
    }

    #[cfg(not(windows))]
    pub fn acquire() -> Option<Self> {
        Some(Self {})
    }
}

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        extern "system" {
            fn CloseHandle(h_object: *mut core::ffi::c_void) -> i32;
        }
        if !self.handle.is_null() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

/// Libera páginas de memoria inactivas del proceso al sistema operativo (ej. tras el escaneo inicial
/// o al ocultar el widget en la bandeja del sistema).
pub fn trim_working_set() {
    #[cfg(windows)]
    {
        extern "system" {
            fn GetCurrentProcess() -> *mut core::ffi::c_void;
            fn SetProcessWorkingSetSize(
                h_process: *mut core::ffi::c_void,
                dw_minimum_working_set_size: usize,
                dw_maximum_working_set_size: usize,
            ) -> i32;
        }
        unsafe {
            let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
        }
    }
}
