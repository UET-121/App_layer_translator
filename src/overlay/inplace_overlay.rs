use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowThreadProcessId, PostMessageW,
    RegisterClassExW, SetWindowDisplayAffinity, SetWindowPos, ShowWindow, CS_HREDRAW, CS_VREDRAW,
    EVENT_OBJECT_DESTROY, EVENT_OBJECT_LOCATIONCHANGE, EVENT_SYSTEM_FOREGROUND,
    EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART, SWP_NOACTIVATE, SWP_NOSIZE,
    SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE, WDA_EXCLUDEFROMCAPTURE, WINEVENT_OUTOFCONTEXT,
    WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::capture::bitblt::{get_window_bounds, is_capturable_app_window, own_process_id};
use crate::capture::{CachedSnapshot, ScreenRect};
use crate::overlay::renderer::LayeredD2DRenderer;

pub const WM_APP_INPLACE_SYNC: u32 = 0x8000 + 21;
pub const WM_APP_INPLACE_HIDE: u32 = 0x8000 + 22;
pub const WM_APP_INPLACE_SUSPEND: u32 = 0x8000 + 23;
pub const WM_APP_INPLACE_RESTORE: u32 = 0x8000 + 24;

static OWN_PID: AtomicU32 = AtomicU32::new(0);
static LAST_EXTERNAL_HWND: AtomicIsize = AtomicIsize::new(0);
static TARGET_HWND_RAW: AtomicIsize = AtomicIsize::new(0);
static TARGET_OFFSET_X: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
static TARGET_OFFSET_Y: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
static OVERLAY_HWND_RAW: AtomicIsize = AtomicIsize::new(0);
static OVERLAY_ENABLED: AtomicBool = AtomicBool::new(false);

pub fn last_external_hwnd() -> isize {
    LAST_EXTERNAL_HWND.load(Ordering::Relaxed)
}

pub struct InPlaceOverlayWindow {
    hwnd: HWND,
    hook: Option<HWINEVENTHOOK>,
    active: bool,
    show_snapshot_backdrop: bool,
    cached: Option<CachedSnapshot>,
    font_family: String,
    bg_opacity: f32,
}

impl InPlaceOverlayWindow {
    pub fn create(font_family: String, bg_opacity: f32) -> windows::core::Result<Self> {
        unsafe {
            OWN_PID.store(own_process_id(), Ordering::SeqCst);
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

            let mut obj = Self {
                hwnd,
                hook: None,
                active: false,
                show_snapshot_backdrop: false,
                cached: None,
                font_family,
                bg_opacity,
            };
            // Install foreground & window tracking hook immediately so we never lose the active external app.
            obj.install_hook();
            Ok(obj)
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn is_snapshot_backdrop(&self) -> bool {
        self.show_snapshot_backdrop
    }

    pub fn set_snapshot_backdrop(&mut self, renderer: &LayeredD2DRenderer, enabled: bool) {
        self.show_snapshot_backdrop = enabled;
        self.rerender_cached(renderer);
    }

    pub fn update_style(&mut self, renderer: &LayeredD2DRenderer, font_family: String, bg_opacity: f32) {
        self.font_family = font_family;
        self.bg_opacity = bg_opacity;
        self.rerender_cached(renderer);
    }

    pub fn show_snapshot(&mut self, renderer: &LayeredD2DRenderer, snap: CachedSnapshot) {
        TARGET_HWND_RAW.store(snap.target_hwnd, Ordering::SeqCst);
        TARGET_OFFSET_X.store(snap.offset_in_window.0, Ordering::SeqCst);
        TARGET_OFFSET_Y.store(snap.offset_in_window.1, Ordering::SeqCst);
        OVERLAY_ENABLED.store(true, Ordering::SeqCst);
        self.active = true;
        self.cached = Some(snap);
        self.rerender_cached(renderer);
    }

    pub fn rerender_cached(&self, renderer: &LayeredD2DRenderer) {
        if !self.active {
            return;
        }
        let Some(snap) = &self.cached else {
            return;
        };

        let render_rect = if snap.target_hwnd != 0 {
            get_window_bounds(HWND(snap.target_hwnd as *mut c_void))
                .map(|b| ScreenRect {
                    x: b.x + snap.offset_in_window.0,
                    y: b.y + snap.offset_in_window.1,
                    width: snap.window_rect.width,
                    height: snap.window_rect.height,
                })
                .unwrap_or(snap.window_rect)
        } else {
            snap.window_rect
        };

        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                None,
                render_rect.x,
                render_rect.y,
                render_rect.width as i32,
                render_rect.height as i32,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }

        let backdrop = if self.show_snapshot_backdrop {
            Some(snap.snapshot.as_ref())
        } else {
            None
        };
        let _ = renderer.render_inplace(
            self.hwnd,
            render_rect,
            &snap.boxes,
            backdrop,
            &self.font_family,
            self.bg_opacity,
        );
    }

    pub fn hide(&mut self) {
        self.active = false;
        OVERLAY_ENABLED.store(false, Ordering::SeqCst);
        TARGET_HWND_RAW.store(0, Ordering::SeqCst);
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    fn install_hook(&mut self) {
        if self.hook.is_some() {
            return;
        }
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
        self.uninstall_hook();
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
    let own_pid = OWN_PID.load(Ordering::Relaxed);
    if event == EVENT_SYSTEM_FOREGROUND && is_capturable_app_window(hwnd, own_pid) {
        LAST_EXTERNAL_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
    }

    if !OVERLAY_ENABLED.load(Ordering::Relaxed) {
        return;
    }

    let target_raw = TARGET_HWND_RAW.load(Ordering::Relaxed);
    let overlay_raw = OVERLAY_HWND_RAW.load(Ordering::Relaxed);
    if target_raw == 0 || overlay_raw == 0 {
        return;
    }
    let overlay_hwnd = HWND(overlay_raw as *mut c_void);

    if event == EVENT_SYSTEM_FOREGROUND {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if hwnd.0 as isize == target_raw {
            let _ = PostMessageW(overlay_hwnd, WM_APP_INPLACE_RESTORE, WPARAM(0), LPARAM(0));
        } else if pid != own_pid {
            // User switched to a different app -> hide overlay cleanly until returning to target app.
            let _ = PostMessageW(overlay_hwnd, WM_APP_INPLACE_SUSPEND, WPARAM(0), LPARAM(0));
        }
    } else if event == EVENT_SYSTEM_MINIMIZESTART && hwnd.0 as isize == target_raw {
        let _ = PostMessageW(overlay_hwnd, WM_APP_INPLACE_SUSPEND, WPARAM(0), LPARAM(0));
    } else if event == EVENT_SYSTEM_MINIMIZEEND && hwnd.0 as isize == target_raw {
        let _ = PostMessageW(overlay_hwnd, WM_APP_INPLACE_RESTORE, WPARAM(0), LPARAM(0));
    } else if event == EVENT_OBJECT_LOCATIONCHANGE && hwnd.0 as isize == target_raw && id_object == 0 {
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
                    let ox = TARGET_OFFSET_X.load(Ordering::Relaxed);
                    let oy = TARGET_OFFSET_Y.load(Ordering::Relaxed);
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        bounds.x + ox,
                        bounds.y + oy,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            LRESULT(0)
        }
        WM_APP_INPLACE_SUSPEND => {
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        WM_APP_INPLACE_RESTORE => {
            if OVERLAY_ENABLED.load(Ordering::Relaxed) {
                let target_raw = TARGET_HWND_RAW.load(Ordering::Relaxed);
                if target_raw != 0 {
                    if let Ok(bounds) = get_window_bounds(HWND(target_raw as *mut c_void)) {
                        let ox = TARGET_OFFSET_X.load(Ordering::Relaxed);
                        let oy = TARGET_OFFSET_Y.load(Ordering::Relaxed);
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            bounds.x + ox,
                            bounds.y + oy,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            LRESULT(0)
        }
        WM_APP_INPLACE_HIDE => {
            OVERLAY_ENABLED.store(false, Ordering::SeqCst);
            TARGET_HWND_RAW.store(0, Ordering::SeqCst);
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
