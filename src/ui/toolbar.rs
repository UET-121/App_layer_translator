use std::mem::size_of;

use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, GetStockObject, DEFAULT_GUI_FONT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    GetWindowLongPtrW, GetWindowRect, LoadCursorW, PostMessageW, RegisterClassExW, SendMessageW,
    SetForegroundWindow, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowTextW, ShowWindow,
    TrackPopupMenu, BS_PUSHBUTTON, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HTCAPTION, IDC_ARROW,
    MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, SW_HIDE, SW_SHOWNOACTIVATE, TPM_LEFTALIGN,
    TPM_TOPALIGN, WDA_EXCLUDEFROMCAPTURE, WM_COMMAND, WM_NCHITTEST, WM_SETFONT, WNDCLASSEXW,
    WS_CHILD, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

use crate::ui::{
    CMD_OPEN_SETTINGS, CMD_PICK_APP, CMD_SCAN_WINDOW, CMD_SELECT_APP_AUTO, CMD_SELECT_APP_FIRST,
    CMD_SELECT_REGION, CMD_TOGGLE_LOCK, CMD_TOGGLE_REALTIME, CMD_TOGGLE_SNAPSHOT_BACKDROP,
    CMD_TOGGLE_TOOLBAR,
};

struct ToolbarState {
    controller_hwnd: HWND,
}

pub struct ToolbarWindow {
    hwnd: HWND,
    btn_play: HWND,
    btn_app: HWND,
    btn_snap: HWND,
    btn_lock: HWND,
    status_lbl: HWND,
    visible: bool,
}

impl ToolbarWindow {
    pub fn create(controller_hwnd: HWND) -> windows::core::Result<Self> {
        unsafe {
            let hinstance: HINSTANCE = GetModuleHandleW(None)?.into();
            let class_name = w!("AppLayerTranslatorToolbar");
            let bg_brush = CreateSolidBrush(COLORREF(0x00241E1B));

            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(toolbar_wnd_proc),
                hInstance: hinstance,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                hbrBackground: bg_brush,
                lpszClassName: class_name,
                ..Default::default()
            };
            RegisterClassExW(&wc);

            let state_ptr = Box::into_raw(Box::new(ToolbarState { controller_hwnd }));

            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class_name,
                w!("Translator Bar"),
                WS_POPUP | WS_VISIBLE,
                24,
                24,
                590,
                38,
                None,
                None,
                hinstance,
                None,
            )?;

            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);

            let font = GetStockObject(DEFAULT_GUI_FONT);

            let btn_play = make_btn(hwnd, hinstance, font, "▶ Start", 6, 6, 62, 26, CMD_TOGGLE_REALTIME)?;
            let _btn_region = make_btn(hwnd, hinstance, font, "Region", 72, 6, 56, 26, CMD_SELECT_REGION)?;
            let _btn_scan = make_btn(hwnd, hinstance, font, "Window", 132, 6, 58, 26, CMD_SCAN_WINDOW)?;
            let btn_app = make_btn(hwnd, hinstance, font, "App: Auto ▾", 194, 6, 92, 26, CMD_PICK_APP)?;
            let btn_snap = make_btn(hwnd, hinstance, font, "Snap: Off", 290, 6, 64, 26, CMD_TOGGLE_SNAPSHOT_BACKDROP)?;
            let btn_lock = make_btn(hwnd, hinstance, font, "Locked", 358, 6, 54, 26, CMD_TOGGLE_LOCK)?;
            let _btn_cfg = make_btn(hwnd, hinstance, font, "⚙", 416, 6, 28, 26, CMD_OPEN_SETTINGS)?;
            let _btn_hide = make_btn(hwnd, hinstance, font, "—", 448, 6, 24, 26, CMD_TOGGLE_TOOLBAR)?;

            let status_lbl = CreateWindowExW(
                Default::default(),
                w!("STATIC"),
                w!("Idle"),
                WS_CHILD | WS_VISIBLE,
                478,
                11,
                106,
                18,
                hwnd,
                None,
                hinstance,
                None,
            )?;
            SendMessageW(status_lbl, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));

            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

            Ok(Self {
                hwnd,
                btn_play,
                btn_app,
                btn_snap,
                btn_lock,
                status_lbl,
                visible: true,
            })
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
        unsafe {
            let _ = ShowWindow(self.hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
        }
    }

    pub fn update_states(
        &self,
        running: bool,
        locked: bool,
        snap_backdrop: bool,
        app_label: &str,
        status: &str,
    ) {
        unsafe {
            let play_txt = if running { w!("⏸ Pause") } else { w!("▶ Start") };
            let lock_txt = if locked { w!("Locked") } else { w!("Move") };
            let snap_txt = if snap_backdrop { w!("Snap: On") } else { w!("Snap: Off") };
            let _ = SetWindowTextW(self.btn_play, play_txt);
            let _ = SetWindowTextW(self.btn_lock, lock_txt);
            let _ = SetWindowTextW(self.btn_snap, snap_txt);
            let app_h = HSTRING::from(app_label);
            let _ = SetWindowTextW(self.btn_app, &app_h);
            let status_h = HSTRING::from(status);
            let _ = SetWindowTextW(self.status_lbl, &status_h);
        }
    }

    pub fn show_app_picker_menu(
        &self,
        controller_hwnd: HWND,
        apps: &[(isize, String)],
        locked_hwnd: Option<isize>,
    ) {
        Self::show_app_picker_menu_at(self.btn_app, controller_hwnd, apps, locked_hwnd);
    }

    pub fn app_button_hwnd(&self) -> HWND {
        self.btn_app
    }

    pub fn show_app_picker_menu_at(
        btn_app: HWND,
        controller_hwnd: HWND,
        apps: &[(isize, String)],
        locked_hwnd: Option<isize>,
    ) {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };

            let _ = AppendMenuW(
                menu,
                MF_STRING | if locked_hwnd.is_none() { MF_CHECKED } else { MF_UNCHECKED },
                CMD_SELECT_APP_AUTO as usize,
                w!("Auto (Active Window)"),
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);

            for (idx, (raw_hwnd, title)) in apps.iter().take(90).enumerate() {
                let short: String = title.chars().take(48).collect();
                let label = HSTRING::from(short);
                let checked = locked_hwnd == Some(*raw_hwnd);
                let _ = AppendMenuW(
                    menu,
                    MF_STRING | if checked { MF_CHECKED } else { MF_UNCHECKED },
                    (CMD_SELECT_APP_FIRST as usize) + idx,
                    &label,
                );
            }

            let mut wr = RECT::default();
            let _ = GetWindowRect(btn_app, &mut wr);
            let _ = SetForegroundWindow(controller_hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_TOPALIGN,
                wr.left,
                wr.bottom + 2,
                0,
                controller_hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
        }
    }
}

impl Drop for ToolbarWindow {
    fn drop(&mut self) {
        unsafe {
            let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut ToolbarState;
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
            if !ptr.is_null() {
                drop(Box::from_raw(ptr));
            }
        }
    }
}

unsafe fn make_btn(
    parent: HWND,
    hinstance: HINSTANCE,
    font: windows::Win32::Graphics::Gdi::HGDIOBJ,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: u16,
) -> windows::core::Result<HWND> {
    let title = HSTRING::from(text);
    let btn = CreateWindowExW(
        Default::default(),
        w!("BUTTON"),
        &title,
        WS_CHILD
            | WS_VISIBLE
            | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
        x,
        y,
        w,
        h,
        parent,
        windows::Win32::UI::WindowsAndMessaging::HMENU(id as usize as *mut std::ffi::c_void),
        hinstance,
        None,
    )?;
    SendMessageW(btn, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
    Ok(btn)
}

unsafe extern "system" fn toolbar_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ToolbarState;
    if msg == WM_NCHITTEST {
        let hit = DefWindowProcW(hwnd, msg, wparam, lparam);
        if hit.0 == windows::Win32::UI::WindowsAndMessaging::HTCLIENT as isize {
            return LRESULT(HTCAPTION as isize);
        }
        return hit;
    }
    if msg == WM_COMMAND && !ptr.is_null() {
        let state = &*ptr;
        let _ = PostMessageW(state.controller_hwnd, WM_COMMAND, wparam, lparam);
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
