use std::mem::size_of;

use windows::core::w;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, LoadIconW, SetForegroundWindow,
    TrackPopupMenu, IDI_APPLICATION, MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN,
};

use crate::ui::{
    CMD_CLEAR_CACHE, CMD_EXIT, CMD_OPEN_SETTINGS, CMD_SCAN_WINDOW, CMD_SELECT_REGION,
    CMD_TOGGLE_LOCK, CMD_TOGGLE_REALTIME, CMD_TOGGLE_REGION_STYLE, CMD_TOGGLE_SNAPSHOT_BACKDROP,
    CMD_TOGGLE_TOOLBAR, CMD_TOGGLE_VISIBILITY, WM_APP_TRAY_CALLBACK,
};

pub struct TrayIcon {
    hwnd: HWND,
    id: u32,
}

impl TrayIcon {
    pub fn create(hwnd: HWND) -> windows::core::Result<Self> {
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_APP_TRAY_CALLBACK,
            hIcon: unsafe { LoadIconW(None, IDI_APPLICATION)? },
            ..Default::default()
        };

        let tip: Vec<u16> = "App Layer Translator (EN Overlay)".encode_utf16().collect();
        let copy_len = tip.len().min(nid.szTip.len().saturating_sub(1));
        nid.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);

        unsafe {
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);
        }

        Ok(Self { hwnd, id: 1 })
    }

    pub fn show_context_menu(
        &self,
        realtime_running: bool,
        locked: bool,
        overlay_visible: bool,
        toolbar_visible: bool,
        snap_backdrop: bool,
        region_inplace: bool,
    ) {
        Self::show_context_menu_for_hwnd(
            self.hwnd,
            realtime_running,
            locked,
            overlay_visible,
            toolbar_visible,
            snap_backdrop,
            region_inplace,
        );
    }

    pub fn controller_hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn show_context_menu_for_hwnd(
        hwnd: HWND,
        realtime_running: bool,
        locked: bool,
        overlay_visible: bool,
        toolbar_visible: bool,
        snap_backdrop: bool,
        region_inplace: bool,
    ) {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };

            let _ = AppendMenuW(
                menu,
                MF_STRING | if realtime_running { MF_CHECKED } else { MF_UNCHECKED },
                CMD_TOGGLE_REALTIME as usize,
                w!("Realtime Region Translate (Ctrl+Alt+S)"),
            );
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                CMD_SELECT_REGION as usize,
                w!("Select Region... (Ctrl+Alt+R)"),
            );
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                CMD_SCAN_WINDOW as usize,
                w!("Scan Active Window In-Place (Ctrl+Alt+T)"),
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(
                menu,
                MF_STRING | if locked { MF_CHECKED } else { MF_UNCHECKED },
                CMD_TOGGLE_LOCK as usize,
                w!("Click-Through Lock (Ctrl+Alt+L)"),
            );
            let _ = AppendMenuW(
                menu,
                MF_STRING | if overlay_visible { MF_CHECKED } else { MF_UNCHECKED },
                CMD_TOGGLE_VISIBILITY as usize,
                w!("Show Overlays (Ctrl+Alt+H)"),
            );
            let _ = AppendMenuW(
                menu,
                MF_STRING | if snap_backdrop { MF_CHECKED } else { MF_UNCHECKED },
                CMD_TOGGLE_SNAPSHOT_BACKDROP as usize,
                w!("Show App Snapshot Backdrop"),
            );
            let _ = AppendMenuW(
                menu,
                MF_STRING | if region_inplace { MF_CHECKED } else { MF_UNCHECKED },
                CMD_TOGGLE_REGION_STYLE as usize,
                w!("Region: In-Place Overlay (vs HUD Box)"),
            );
            let _ = AppendMenuW(
                menu,
                MF_STRING | if toolbar_visible { MF_CHECKED } else { MF_UNCHECKED },
                CMD_TOGGLE_TOOLBAR as usize,
                w!("Show Mini Toolbar"),
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(menu, MF_STRING, CMD_CLEAR_CACHE as usize, w!("Clear Translation & Snapshot Cache"));
            let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_SETTINGS as usize, w!("Settings..."));
            let _ = AppendMenuW(menu, MF_STRING, CMD_EXIT as usize, w!("Exit"));

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                0,
                hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        let nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: self.id,
            ..Default::default()
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }
}
