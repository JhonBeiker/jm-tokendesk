//! Ícono nativo en la bandeja del sistema de Windows (System Tray) + notificaciones de escritorio
//! usando Win32 (`Shell_NotifyIconW`) sin dependencias externas.

use eframe::egui;
use std::sync::mpsc::{self, Receiver, Sender};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    ToggleVisible,
    SetVisible(bool),
    RefreshNow,
    OpenConfig,
    Quit,
}

#[cfg(windows)]
mod win {
    use super::*;
    use core::ffi::c_void;
    use std::cell::RefCell;
    use std::ptr::{null, null_mut};
    use std::thread;

    type HWND = *mut c_void;
    type HINSTANCE = *mut c_void;
    type HICON = *mut c_void;
    type HCURSOR = *mut c_void;
    type HBRUSH = *mut c_void;
    type HMENU = *mut c_void;
    type WPARAM = usize;
    type LPARAM = isize;
    type LRESULT = isize;
    type ATOM = u16;

    const WM_APP: u32 = 0x8000;
    const WM_TRAYICON: u32 = WM_APP + 1;
    const WM_NOTIFY_MSG: u32 = WM_APP + 2;
    const WM_QUIT_TRAY: u32 = WM_APP + 3;
    const WM_COMMAND: u32 = 0x0111;
    const WM_CLOSE: u32 = 0x0010;
    const WM_DESTROY: u32 = 0x0002;
    const WM_HOTKEY: u32 = 0x0312;
    const WM_LBUTTONUP: u32 = 0x0202;
    const WM_RBUTTONUP: u32 = 0x0205;

    const SW_SHOW: i32 = 5;
    const SW_RESTORE: i32 = 9;

    const MOD_ALT: u32 = 0x0001;
    const MOD_CONTROL: u32 = 0x0002;
    const MOD_NOREPEAT: u32 = 0x4000;
    const VK_T: u32 = 0x54;
    const HOTKEY_TOGGLE_ID: i32 = 1;

    const NIM_ADD: u32 = 0x0000_0000;
    const NIM_MODIFY: u32 = 0x0000_0001;
    const NIM_DELETE: u32 = 0x0000_0002;

    const NIF_MESSAGE: u32 = 0x0000_0001;
    const NIF_ICON: u32 = 0x0000_0002;
    const NIF_TIP: u32 = 0x0000_0004;
    const NIF_INFO: u32 = 0x0000_0010;

    const NIIF_WARNING: u32 = 0x0000_0002;
    const NIIF_RESPECT_QUIET_TIME: u32 = 0x0000_0080;

    const MF_STRING: u32 = 0x0000_0000;
    const MF_SEPARATOR: u32 = 0x0000_0800;
    const TPM_RIGHTBUTTON: u32 = 0x0002;
    const TPM_BOTTOMALIGN: u32 = 0x0020;

    const IDI_APPLICATION: usize = 32512;

    const CMD_TOGGLE: usize = 1001;
    const CMD_REFRESH: usize = 1002;
    const CMD_CONFIG: usize = 1003;
    const CMD_QUIT: usize = 1004;

    #[repr(C)]
    struct POINT {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct MSG {
        hwnd: HWND,
        message: u32,
        w_param: WPARAM,
        l_param: LPARAM,
        time: u32,
        pt: POINT,
    }

    #[repr(C)]
    struct WNDCLASSEXW {
        cb_size: u32,
        style: u32,
        lpfn_wnd_proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: HINSTANCE,
        h_icon: HICON,
        h_cursor: HCURSOR,
        hbr_background: HBRUSH,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
        h_icon_sm: HICON,
    }

    #[repr(C)]
    struct GUID {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct NOTIFYICONDATAW {
        cb_size: u32,
        h_wnd: HWND,
        u_id: u32,
        u_flags: u32,
        u_callback_message: u32,
        h_icon: HICON,
        sz_tip: [u16; 128],
        dw_state: u32,
        dw_state_mask: u32,
        sz_info: [u16; 256],
        u_timeout_or_version: u32,
        sz_info_title: [u16; 64],
        dw_info_flags: u32,
        guid_item: GUID,
        h_balloon_icon: HICON,
    }

    impl NOTIFYICONDATAW {
        fn zeroed(hwnd: HWND) -> Self {
            Self {
                cb_size: core::mem::size_of::<Self>() as u32,
                h_wnd: hwnd,
                u_id: 1,
                u_flags: 0,
                u_callback_message: 0,
                h_icon: null_mut(),
                sz_tip: [0; 128],
                dw_state: 0,
                dw_state_mask: 0,
                sz_info: [0; 256],
                u_timeout_or_version: 0,
                sz_info_title: [0; 64],
                dw_info_flags: 0,
                guid_item: GUID {
                    data1: 0,
                    data2: 0,
                    data3: 0,
                    data4: [0; 8],
                },
                h_balloon_icon: null_mut(),
            }
        }
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> HINSTANCE;
        fn GetCurrentProcessId() -> u32;
    }

    type WndEnumProc = unsafe extern "system" fn(HWND, LPARAM) -> i32;

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassExW(lpwcx: *const WNDCLASSEXW) -> ATOM;
        fn CreateWindowExW(
            dw_ex_style: u32,
            lp_class_name: *const u16,
            lp_window_name: *const u16,
            dw_style: u32,
            x: i32,
            y: i32,
            n_width: i32,
            n_height: i32,
            h_wnd_parent: HWND,
            h_menu: HMENU,
            h_instance: HINSTANCE,
            lp_param: *mut c_void,
        ) -> HWND;
        fn DefWindowProcW(hwnd: HWND, msg: u32, w_param: WPARAM, l_param: LPARAM) -> LRESULT;
        fn DestroyWindow(hwnd: HWND) -> i32;
        fn PostMessageW(hwnd: HWND, msg: u32, w_param: WPARAM, l_param: LPARAM) -> i32;
        fn PostQuitMessage(n_exit_code: i32);
        fn GetMessageW(lp_msg: *mut MSG, h_wnd: HWND, w_msg_filter_min: u32, w_msg_filter_max: u32)
            -> i32;
        fn TranslateMessage(lp_msg: *const MSG) -> i32;
        fn DispatchMessageW(lp_msg: *const MSG) -> LRESULT;
        fn LoadIconW(h_instance: HINSTANCE, lp_icon_name: *const u16) -> HICON;
        fn CreatePopupMenu() -> HMENU;
        fn AppendMenuW(h_menu: HMENU, u_flags: u32, u_id_new_item: usize, lp_new_item: *const u16)
            -> i32;
        fn TrackPopupMenu(
            h_menu: HMENU,
            u_flags: u32,
            x: i32,
            y: i32,
            n_reserved: i32,
            h_wnd: HWND,
            prc_rect: *const c_void,
        ) -> i32;
        fn DestroyMenu(h_menu: HMENU) -> i32;
        fn GetCursorPos(lp_point: *mut POINT) -> i32;
        fn SetForegroundWindow(h_wnd: HWND) -> i32;
        fn RegisterHotKey(h_wnd: HWND, id: i32, fs_modifiers: u32, vk: u32) -> i32;
        fn UnregisterHotKey(h_wnd: HWND, id: i32) -> i32;
        fn EnumWindows(lp_enum_func: WndEnumProc, l_param: LPARAM) -> i32;
        fn GetWindowThreadProcessId(h_wnd: HWND, lpdw_process_id: *mut u32) -> u32;
        fn GetWindowTextW(h_wnd: HWND, lp_string: *mut u16, n_max_count: i32) -> i32;
        fn IsWindowVisible(h_wnd: HWND) -> i32;
        fn IsIconic(h_wnd: HWND) -> i32;
        fn ShowWindow(h_wnd: HWND, n_cmd_show: i32) -> i32;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn Shell_NotifyIconW(dw_message: u32, lp_data: *mut NOTIFYICONDATAW) -> i32;
    }

    struct ThreadCtx {
        tx: Sender<TrayAction>,
        egui_ctx: egui::Context,
        notify_rx: Receiver<(String, String)>,
    }

    thread_local! {
        static TRAY_CTX: RefCell<Option<ThreadCtx>> = const { RefCell::new(None) };
    }

    fn write_utf16_fixed<const N: usize>(buf: &mut [u16; N], text: &str) {
        buf.fill(0);
        for (dst, ch) in buf.iter_mut().take(N.saturating_sub(1)).zip(text.encode_utf16()) {
            *dst = ch;
        }
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(core::iter::once(0)).collect()
    }

    fn send_action(action: TrayAction) {
        TRAY_CTX.with(|cell| {
            if let Some(ctx) = cell.borrow().as_ref() {
                let _ = ctx.tx.send(action);
                ctx.egui_ctx.request_repaint();
            }
        });
    }

    unsafe fn show_context_menu(hwnd: HWND) {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }

        let lbl_toggle = to_wide_null("Mostrar / Ocultar (Ctrl+Alt+T)");
        let lbl_refresh = to_wide_null("Actualizar ahora");
        let lbl_config = to_wide_null("Abrir config.toml");
        let lbl_quit = to_wide_null("Salir");

        let _ = AppendMenuW(menu, MF_STRING, CMD_TOGGLE, lbl_toggle.as_ptr());
        let _ = AppendMenuW(menu, MF_STRING, CMD_REFRESH, lbl_refresh.as_ptr());
        let _ = AppendMenuW(menu, MF_STRING, CMD_CONFIG, lbl_config.as_ptr());
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, null());
        let _ = AppendMenuW(menu, MF_STRING, CMD_QUIT, lbl_quit.as_ptr());

        let mut pt = POINT { x: 0, y: 0 };
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(menu, TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, null());
        let _ = DestroyMenu(menu);
    }

    struct FindWindowCtx {
        pid: u32,
        found: HWND,
    }

    unsafe extern "system" fn enum_windows_proc(hwnd: HWND, l_param: LPARAM) -> i32 {
        let ctx = &mut *(l_param as *mut FindWindowCtx);
        let mut win_pid: u32 = 0;
        let _ = GetWindowThreadProcessId(hwnd, &mut win_pid);
        if win_pid != ctx.pid {
            return 1;
        }
        let mut title_buf = [0u16; 64];
        let len = GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32);
        if len > 0 {
            let title = String::from_utf16_lossy(&title_buf[..len as usize]);
            if title == "jm-tokendesk" {
                ctx.found = hwnd;
                return 0;
            }
        }
        1
    }

    unsafe fn find_main_window() -> HWND {
        let mut ctx = FindWindowCtx {
            pid: GetCurrentProcessId(),
            found: null_mut(),
        };
        let _ = EnumWindows(enum_windows_proc, (&mut ctx as *mut FindWindowCtx) as LPARAM);
        ctx.found
    }

    /// Alterna visibilidad del widget principal.
    /// En Windows, una ventana oculta (`SW_HIDE`) no recibe `WM_PAINT`, por lo que `egui::request_repaint()`
    /// por sí solo no despierta `eframe::App::update()`. Al mostrar, debemos llamar `ShowWindow` directamente
    /// para que Windows entregue `WM_PAINT` y despierte el loop de eframe.
    unsafe fn toggle_main_window() {
        let main_hwnd = find_main_window();
        if main_hwnd.is_null() {
            send_action(TrayAction::ToggleVisible);
            return;
        }

        let is_visible = IsWindowVisible(main_hwnd) != 0;
        let is_iconic = IsIconic(main_hwnd) != 0;
        if !is_visible || is_iconic {
            let cmd = if is_iconic { SW_RESTORE } else { SW_SHOW };
            let _ = ShowWindow(main_hwnd, cmd);
            let _ = SetForegroundWindow(main_hwnd);
            send_action(TrayAction::SetVisible(true));
        } else {
            send_action(TrayAction::SetVisible(false));
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_TRAYICON => {
                let event = (l_param as u32) & 0xFFFF;
                match event {
                    WM_LBUTTONUP => toggle_main_window(),
                    WM_RBUTTONUP => show_context_menu(hwnd),
                    _ => {}
                }
                0
            }
            WM_HOTKEY => {
                if w_param == HOTKEY_TOGGLE_ID as usize {
                    toggle_main_window();
                }
                0
            }
            WM_COMMAND => {
                match w_param & 0xFFFF {
                    CMD_TOGGLE => toggle_main_window(),
                    CMD_REFRESH => send_action(TrayAction::RefreshNow),
                    CMD_CONFIG => {
                        let main_hwnd = find_main_window();
                        if !main_hwnd.is_null() && IsWindowVisible(main_hwnd) == 0 {
                            let _ = crate::config::open_config_in_editor();
                        } else {
                            send_action(TrayAction::OpenConfig);
                        }
                    }
                    CMD_QUIT => {
                        let main_hwnd = find_main_window();
                        if !main_hwnd.is_null() && IsWindowVisible(main_hwnd) == 0 {
                            let _ = PostMessageW(main_hwnd, WM_CLOSE, 0, 0);
                        } else {
                            send_action(TrayAction::Quit);
                        }
                    }
                    _ => {}
                }
                0
            }
            WM_NOTIFY_MSG => {
                TRAY_CTX.with(|cell| {
                    if let Some(ctx) = cell.borrow().as_ref() {
                        while let Ok((title, body)) = ctx.notify_rx.try_recv() {
                            let mut nid = NOTIFYICONDATAW::zeroed(hwnd);
                            nid.u_flags = NIF_INFO;
                            nid.dw_info_flags = NIIF_WARNING | NIIF_RESPECT_QUIET_TIME;
                            write_utf16_fixed(&mut nid.sz_info_title, &title);
                            write_utf16_fixed(&mut nid.sz_info, &body);
                            let _ = Shell_NotifyIconW(NIM_MODIFY, &mut nid);
                        }
                    }
                });
                0
            }
            WM_QUIT_TRAY => {
                let _ = UnregisterHotKey(hwnd, HOTKEY_TOGGLE_ID);
                let mut nid = NOTIFYICONDATAW::zeroed(hwnd);
                let _ = Shell_NotifyIconW(NIM_DELETE, &mut nid);
                let _ = DestroyWindow(hwnd);
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, w_param, l_param),
        }
    }

    pub struct TrayHandle {
        hwnd_raw: usize,
        notify_tx: Sender<(String, String)>,
    }

    impl TrayHandle {
        pub fn spawn(egui_ctx: egui::Context) -> (Self, Receiver<TrayAction>) {
            let (action_tx, action_rx) = mpsc::channel();
            let (notify_tx, notify_rx) = mpsc::channel();
            let (hwnd_tx, hwnd_rx) = mpsc::channel::<usize>();

            thread::spawn(move || unsafe {
                let h_instance = GetModuleHandleW(null());
                let class_name = to_wide_null("JMTokendeskTrayWindowClass");

                let wc = WNDCLASSEXW {
                    cb_size: core::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: 0,
                    lpfn_wnd_proc: wnd_proc,
                    cb_cls_extra: 0,
                    cb_wnd_extra: 0,
                    h_instance,
                    h_icon: null_mut(),
                    h_cursor: null_mut(),
                    hbr_background: null_mut(),
                    lpsz_menu_name: null(),
                    lpsz_class_name: class_name.as_ptr(),
                    h_icon_sm: null_mut(),
                };
                let _ = RegisterClassExW(&wc);

                let hwnd = CreateWindowExW(
                    0,
                    class_name.as_ptr(),
                    class_name.as_ptr(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    null_mut(),
                    null_mut(),
                    h_instance,
                    null_mut(),
                );

                if hwnd.is_null() {
                    let _ = hwnd_tx.send(0);
                    return;
                }

                TRAY_CTX.with(|cell| {
                    *cell.borrow_mut() = Some(ThreadCtx {
                        tx: action_tx,
                        egui_ctx,
                        notify_rx,
                    });
                });

                // Carga el ícono embebido con ID 1 desde `assets/app.rc` (fallback al ícono por defecto).
                let mut h_icon = LoadIconW(h_instance, 1usize as *const u16);
                if h_icon.is_null() {
                    h_icon = LoadIconW(null_mut(), IDI_APPLICATION as *const u16);
                }

                let mut nid = NOTIFYICONDATAW::zeroed(hwnd);
                nid.u_flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
                nid.u_callback_message = WM_TRAYICON;
                nid.h_icon = h_icon;
                write_utf16_fixed(&mut nid.sz_tip, "jm-tokendesk (Ctrl+Alt+T para mostrar/ocultar)");
                let _ = Shell_NotifyIconW(NIM_ADD, &mut nid);
                let _ = RegisterHotKey(hwnd, HOTKEY_TOGGLE_ID, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, VK_T);

                let _ = hwnd_tx.send(hwnd as usize);

                let mut msg = core::mem::zeroed::<MSG>();
                while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                    let _ = TranslateMessage(&msg);
                    let _ = DispatchMessageW(&msg);
                }

                TRAY_CTX.with(|cell| {
                    *cell.borrow_mut() = None;
                });
            });

            let hwnd_raw = hwnd_rx.recv().unwrap_or(0);
            (Self { hwnd_raw, notify_tx }, action_rx)
        }

        pub fn notify(&self, title: impl Into<String>, body: impl Into<String>) {
            if self.hwnd_raw == 0 {
                return;
            }
            if self.notify_tx.send((title.into(), body.into())).is_ok() {
                unsafe {
                    let _ = PostMessageW(self.hwnd_raw as HWND, WM_NOTIFY_MSG, 0, 0);
                }
            }
        }

        pub fn shutdown(&self) {
            if self.hwnd_raw != 0 {
                unsafe {
                    let _ = PostMessageW(self.hwnd_raw as HWND, WM_QUIT_TRAY, 0, 0);
                }
            }
        }
    }

    impl Drop for TrayHandle {
        fn drop(&mut self) {
            self.shutdown();
        }
    }
}

#[cfg(not(windows))]
mod win {
    use super::*;

    pub struct TrayHandle;

    impl TrayHandle {
        pub fn spawn(_egui_ctx: egui::Context) -> (Self, Receiver<TrayAction>) {
            let (_tx, rx) = mpsc::channel();
            (Self, rx)
        }

        pub fn notify(&self, _title: impl Into<String>, _body: impl Into<String>) {}

        pub fn shutdown(&self) {}
    }
}

pub use win::TrayHandle;
