use std::mem::size_of;

use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, GetStockObject, DEFAULT_GUI_FONT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, LoadCursorW, PostMessageW,
    RegisterClassExW, SendMessageW, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowTextW,
    ShowWindow, BS_PUSHBUTTON, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HTCAPTION, IDC_ARROW,
    SW_HIDE, SW_SHOWNOACTIVATE, WDA_EXCLUDEFROMCAPTURE, WM_COMMAND, WM_NCHITTEST, WM_SETFONT,
    WNDCLASSEXW, WS_CHILD, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    WS_VISIBLE,
};

use crate::ui::{
    CMD_OPEN_SETTINGS, CMD_SCAN_WINDOW, CMD_SELECT_REGION, CMD_TOGGLE_LOCK, CMD_TOGGLE_REALTIME,
    CMD_TOGGLE_TOOLBAR,
};

struct ToolbarState {
    controller_hwnd: HWND,
}

pub struct ToolbarWindow {
    hwnd: HWND,
    btn_play: HWND,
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
                430,
                38,
                None,
                None,
                hinstance,
                None,
            )?;

            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);

            let font = GetStockObject(DEFAULT_GUI_FONT);

            let btn_play = make_btn(hwnd, hinstance, font, "▶ Start", 6, 6, 66, 26, CMD_TOGGLE_REALTIME)?;
            let _btn_region = make_btn(hwnd, hinstance, font, "Region", 76, 6, 62, 26, CMD_SELECT_REGION)?;
            let _btn_scan = make_btn(hwnd, hinstance, font, "Window", 142, 6, 64, 26, CMD_SCAN_WINDOW)?;
            let btn_lock = make_btn(hwnd, hinstance, font, "Locked", 210, 6, 56, 26, CMD_TOGGLE_LOCK)?;
            let _btn_cfg = make_btn(hwnd, hinstance, font, "⚙", 270, 6, 30, 26, CMD_OPEN_SETTINGS)?;
            let _btn_hide = make_btn(hwnd, hinstance, font, "—", 304, 6, 26, 26, CMD_TOGGLE_TOOLBAR)?;

            let status_lbl = CreateWindowExW(
                Default::default(),
                w!("STATIC"),
                w!("Idle"),
                WS_CHILD | WS_VISIBLE,
                336,
                11,
                88,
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

    pub fn update_states(&self, running: bool, locked: bool, status: &str) {
        unsafe {
            let play_txt = if running { w!("⏸ Pause") } else { w!("▶ Start") };
            let lock_txt = if locked { w!("Locked") } else { w!("Move") };
            let _ = SetWindowTextW(self.btn_play, play_txt);
            let _ = SetWindowTextW(self.btn_lock, lock_txt);
            let status_h = HSTRING::from(status);
            let _ = SetWindowTextW(self.status_lbl, &status_h);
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
        WS_CHILD | WS_VISIBLE | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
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
