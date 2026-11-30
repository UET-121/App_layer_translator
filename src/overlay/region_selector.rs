use std::mem::size_of;

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreatePen, CreateSolidBrush, DeleteObject, EndPaint, FillRect, FrameRect,
    GetStockObject, SelectObject, NULL_BRUSH, PAINTSTRUCT, PS_SOLID,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetSystemMetrics, GetWindowLongPtrW, LoadCursorW, RegisterClassExW,
    SetLayeredWindowAttributes, SetWindowLongPtrW, ShowWindow, TranslateMessage, CS_HREDRAW,
    CS_VREDRAW, GWLP_USERDATA, IDC_CROSS, LWA_ALPHA, MSG, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOW, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONDOWN, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

use crate::capture::ScreenRect;

struct SelectorState {
    vx: i32,
    vy: i32,
    dragging: bool,
    start: POINT,
    current: POINT,
    result: Option<ScreenRect>,
    done: bool,
}

/// Shows a full virtual-screen rubber-band selection overlay across all monitors.
/// Returns `Some(ScreenRect)` in virtual screen coordinates, or `None` if cancelled (`Esc`/right-click).
pub fn pick_screen_region() -> Option<ScreenRect> {
    unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);

        let hinstance = GetModuleHandleW(None).ok()?;
        let class_name = w!("AppLayerTranslatorSelector");

        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(selector_wnd_proc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_CROSS).ok()?,
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let state = Box::new(SelectorState {
            vx,
            vy,
            dragging: false,
            start: POINT::default(),
            current: POINT::default(),
            result: None,
            done: false,
        });
        let state_ptr = Box::into_raw(state);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TOOLWINDOW,
            class_name,
            w!("Select Region"),
            WS_POPUP,
            vx,
            vy,
            vw,
            vh,
            None,
            None,
            hinstance,
            None,
        ) else {
            drop(Box::from_raw(state_ptr));
            return None;
        };

        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 110, LWA_ALPHA);
        let _ = ShowWindow(hwnd, SW_SHOW);

        let mut msg = MSG::default();
        while !(*state_ptr).done && GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let picked = (*state_ptr).result;
        let _ = DestroyWindow(hwnd);
        drop(Box::from_raw(state_ptr));
        picked.filter(|r| r.is_valid())
    }
}

unsafe extern "system" fn selector_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SelectorState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state = &mut *ptr;

    match msg {
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                state.result = None;
                state.done = true;
            }
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            state.result = None;
            state.done = true;
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            state.dragging = true;
            state.start = POINT { x, y };
            state.current = POINT { x, y };
            SetCapture(hwnd);
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if state.dragging {
                state.current = POINT {
                    x: (lparam.0 & 0xFFFF) as i16 as i32,
                    y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
                };
                let _ = windows::Win32::Graphics::Gdi::InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if state.dragging {
                state.dragging = false;
                let _ = ReleaseCapture();
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let rect = ScreenRect::from_points(
                    state.vx + state.start.x,
                    state.vy + state.start.y,
                    state.vx + x,
                    state.vy + y,
                );
                state.result = Some(rect);
                state.done = true;
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut cr = RECT::default();
            let _ = GetClientRect(hwnd, &mut cr);

            let bg_brush = CreateSolidBrush(COLORREF(0x00181412));
            FillRect(hdc, &cr, bg_brush);
            let _ = DeleteObject(bg_brush);

            if state.dragging {
                let sel = RECT {
                    left: state.start.x.min(state.current.x),
                    top: state.start.y.min(state.current.y),
                    right: state.start.x.max(state.current.x),
                    bottom: state.start.y.max(state.current.y),
                };
                let clear_brush = CreateSolidBrush(COLORREF(0x0055351A));
                FillRect(hdc, &sel, clear_brush);
                let _ = DeleteObject(clear_brush);

                let pen = CreatePen(PS_SOLID, 2, COLORREF(0x00FFAA22));
                let old_pen = SelectObject(hdc, pen);
                let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
                let frame_brush = CreateSolidBrush(COLORREF(0x00FFAA22));
                FrameRect(hdc, &sel, frame_brush);
                let _ = DeleteObject(frame_brush);
                SelectObject(hdc, old_brush);
                SelectObject(hdc, old_pen);
                let _ = DeleteObject(pen);
            }

            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
