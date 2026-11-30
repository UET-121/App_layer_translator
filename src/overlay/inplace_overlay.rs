use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, PostMessageW, RegisterClassExW,
    SetWindowDisplayAffinity, SetWindowPos, ShowWindow, CS_HREDRAW, CS_VREDRAW,
    EVENT_OBJECT_DESTROY, EVENT_OBJECT_LOCATIONCHANGE, EVENT_SYSTEM_FOREGROUND, SWP_NOACTIVATE,
    SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE, WDA_EXCLUDEFROMCAPTURE,
    WINEVENT_OUTOFCONTEXT, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::capture::bitblt::get_window_bounds;
use crate::capture::ScreenRect;
use crate::overlay::renderer::LayeredD2DRenderer;
use crate::overlay::InPlaceBox;

pub const WM_APP_INPLACE_SYNC: u32 = 0x8000 + 21;
pub const WM_APP_INPLACE_HIDE: u32 = 0x8000 + 22;

static TARGET_HWND_RAW: AtomicIsize = AtomicIsize::new(0);
static OVERLAY_HWND_RAW: AtomicIsize = AtomicIsize::new(0);

pub struct InPlaceOverlayWindow {
    hwnd: HWND,
    target_hwnd: Option<HWND>,
    hook: Option<HWINEVENTHOOK>,
    active: bool,
    font_family: String,
    bg_opacity: f32,
}

impl InPlaceOverlayWindow {
    pub fn create(font_family: String, bg_opacity: f32) -> windows::core::Result<Self> {
        unsafe {
            let hinstance = GetModuleHandleW(None)?;
            let class_name = w!("AppLayerTranslatorInPlace");
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(inplace_wnd_proc),
                hInstance: hinstance.into(),
                lpszClassName: class_name,
                ..Default::default()
            };
            RegisterClassExW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE,
                class_name,
                w!("In-Place Overlay"),
                WS_POPUP,
                0,
                0,
                100,
                100,
                None,
                None,
                hinstance,
                None,
            )?;

            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            OVERLAY_HWND_RAW.store(hwnd.0 as isize, Ordering::SeqCst);

            Ok(Self {
                hwnd,
                target_hwnd: None,
                hook: None,
                active: false,
                font_family,
                bg_opacity,
            })
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn update_style(&mut self, font_family: String, bg_opacity: f32) {
        self.font_family = font_family;
        self.bg_opacity = bg_opacity;
    }

    pub fn show_boxes(
        &mut self,
        renderer: &LayeredD2DRenderer,
        target_hwnd_raw: isize,
        window_rect: ScreenRect,
        boxes: &[InPlaceBox],
    ) {
        self.uninstall_hook();
        let target_hwnd = HWND(target_hwnd_raw as *mut c_void);
        self.target_hwnd = Some(target_hwnd);
        TARGET_HWND_RAW.store(target_hwnd_raw, Ordering::SeqCst);

        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                None,
                window_rect.x,
                window_rect.y,
                window_rect.width as i32,
                window_rect.height as i32,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }

        let _ = renderer.render_inplace(
            self.hwnd,
            window_rect,
            boxes,
            &self.font_family,
            self.bg_opacity,
        );
        self.active = true;
        self.install_hook();
    }

    pub fn hide(&mut self) {
        self.uninstall_hook();
        self.target_hwnd = None;
        self.active = false;
        TARGET_HWND_RAW.store(0, Ordering::SeqCst);
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    fn install_hook(&mut self) {
        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_OBJECT_LOCATIONCHANGE,
                None,
                Some(win_event_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        if !hook.is_invalid() {
            self.hook = Some(hook);
        }
    }

    fn uninstall_hook(&mut self) {
        if let Some(h) = self.hook.take() {
            unsafe {
                let _ = UnhookWinEvent(h);
            }
        }
    }
}

impl Drop for InPlaceOverlayWindow {
    fn drop(&mut self) {
        self.hide();
        OVERLAY_HWND_RAW.store(0, Ordering::SeqCst);
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    let target_raw = TARGET_HWND_RAW.load(Ordering::Relaxed);
    let overlay_raw = OVERLAY_HWND_RAW.load(Ordering::Relaxed);
    if target_raw == 0 || overlay_raw == 0 {
        return;
    }
    let overlay_hwnd = HWND(overlay_raw as *mut c_void);

    if event == EVENT_OBJECT_LOCATIONCHANGE && hwnd.0 as isize == target_raw && id_object == 0 {
        let _ = PostMessageW(overlay_hwnd, WM_APP_INPLACE_SYNC, WPARAM(0), LPARAM(0));
    } else if event == EVENT_OBJECT_DESTROY && hwnd.0 as isize == target_raw && id_object == 0 {
        let _ = PostMessageW(overlay_hwnd, WM_APP_INPLACE_HIDE, WPARAM(0), LPARAM(0));
    }
}

unsafe extern "system" fn inplace_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_APP_INPLACE_SYNC => {
            let target_raw = TARGET_HWND_RAW.load(Ordering::Relaxed);
            if target_raw != 0 {
                if let Ok(bounds) = get_window_bounds(HWND(target_raw as *mut c_void)) {
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        bounds.x,
                        bounds.y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            LRESULT(0)
        }
        WM_APP_INPLACE_HIDE => {
            TARGET_HWND_RAW.store(0, Ordering::SeqCst);
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
