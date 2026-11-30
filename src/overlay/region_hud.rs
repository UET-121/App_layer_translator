use std::mem::size_of;

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, GetWindowRect,
    LoadCursorW, RegisterClassExW, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, CS_HREDRAW, CS_VREDRAW, GWL_EXSTYLE, HTCAPTION, HTCLIENT, HTBOTTOMRIGHT,
    IDC_ARROW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE,
    WDA_EXCLUDEFROMCAPTURE, WM_LBUTTONDOWN, WM_NCHITTEST, WNDCLASSEXW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::capture::ScreenRect;
use crate::overlay::renderer::LayeredD2DRenderer;

pub struct RegionHudWindow {
    hwnd: HWND,
    rect: ScreenRect,
    text: String,
    badge: String,
    font_family: String,
    font_size: f32,
    bg_opacity: f32,
    locked: bool,
    visible: bool,
}

impl RegionHudWindow {
    pub fn create(
        rect: ScreenRect,
        font_family: String,
        font_size: f32,
        bg_opacity: f32,
        locked: bool,
    ) -> windows::core::Result<Self> {
        unsafe {
            let hinstance = GetModuleHandleW(None)?;
            let class_name = w!("AppLayerTranslatorHud");

            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(hud_wnd_proc),
                hInstance: hinstance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: class_name,
                ..Default::default()
            };
            RegisterClassExW(&wc);

            let mut ex_style = WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            if locked {
                ex_style |= WS_EX_TRANSPARENT;
            }

            let hwnd = CreateWindowExW(
                ex_style,
                class_name,
                w!("Translator HUD"),
                WS_POPUP,
                rect.x,
                rect.y,
                rect.width as i32,
                rect.height as i32,
                None,
                None,
                hinstance,
                None,
            )?;

            // Exclude overlay from Screen Capture so OCR never reads its own output.
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            SetWindowLongPtrW(hwnd, windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA, if locked { 1 } else { 0 });

            Ok(Self {
                hwnd,
                rect,
                text: String::new(),
                badge: "Ready".to_string(),
                font_family,
                font_size,
                bg_opacity,
                locked,
                visible: false,
            })
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn rect(&self) -> ScreenRect {
        // Refresh rect from Win32 in case the user dragged/resized while unlocked.
        let mut wr = RECT::default();
        if unsafe { GetWindowRect(self.hwnd, &mut wr).is_ok() } {
            let w = (wr.right - wr.left).max(120) as u32;
            let h = (wr.bottom - wr.top).max(60) as u32;
            return ScreenRect {
                x: wr.left,
                y: wr.top,
                width: w,
                height: h,
            };
        }
        self.rect
    }

    pub fn set_text_and_render(
        &mut self,
        renderer: &LayeredD2DRenderer,
        text: String,
        badge: String,
    ) {
        self.text = text;
        self.badge = badge;
        let cur = self.rect();
        let needed_h =
            renderer.measure_hud_height(&self.text, &self.font_family, self.font_size, cur.width, 520);
        self.rect = ScreenRect {
            x: cur.x,
            y: cur.y,
            width: cur.width,
            height: needed_h,
        };
        if self.visible {
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    self.rect.x,
                    self.rect.y,
                    self.rect.width as i32,
                    self.rect.height as i32,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            let _ = renderer.render_hud(
                self.hwnd,
                self.rect,
                &self.text,
                &self.badge,
                &self.font_family,
                self.font_size,
                self.bg_opacity,
                !self.locked,
            );
        }
    }

    pub fn update_style(
        &mut self,
        renderer: &LayeredD2DRenderer,
        font_family: String,
        font_size: f32,
        bg_opacity: f32,
    ) {
        self.font_family = font_family;
        self.font_size = font_size;
        self.bg_opacity = bg_opacity;
        self.redraw(renderer);
    }

    pub fn set_locked(&mut self, renderer: &LayeredD2DRenderer, locked: bool) {
        self.locked = locked;
        unsafe {
            let mut ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) as u32;
            if locked {
                ex |= WS_EX_TRANSPARENT.0;
            } else {
                ex &= !WS_EX_TRANSPARENT.0;
            }
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, ex as isize);
            SetWindowLongPtrW(
                self.hwnd,
                windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                if locked { 1 } else { 0 },
            );
            let _ = SetWindowPos(
                self.hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        self.redraw(renderer);
    }

    pub fn set_visible(&mut self, renderer: &LayeredD2DRenderer, visible: bool) {
        self.visible = visible;
        unsafe {
            let _ = ShowWindow(self.hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
        }
        if visible {
            self.redraw(renderer);
        }
    }

    pub fn move_near_region(&mut self, renderer: &LayeredD2DRenderer, region: ScreenRect) {
        let new_rect = ScreenRect {
            x: region.x,
            y: (region.bottom() + 8).max(20),
            width: region.width.clamp(280, 760),
            height: 110,
        };
        self.rect = new_rect;
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                None,
                new_rect.x,
                new_rect.y,
                new_rect.width as i32,
                new_rect.height as i32,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        self.set_visible(renderer, true);
    }

    fn redraw(&mut self, renderer: &LayeredD2DRenderer) {
        if !self.visible {
            return;
        }
        self.rect = self.rect();
        let _ = renderer.render_hud(
            self.hwnd,
            self.rect,
            &self.text,
            &self.badge,
            &self.font_family,
            self.font_size,
            self.bg_opacity,
            !self.locked,
        );
    }
}

impl Drop for RegionHudWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn hud_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCHITTEST {
        let locked = GetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
        ) != 0;
        if locked {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let mut wr = RECT::default();
        if GetWindowRect(hwnd, &mut wr).is_ok() {
            let mut pt = POINT {
                x: (lparam.0 & 0xFFFF) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            let _ = ScreenToClient(hwnd, &mut pt);
            let w = wr.right - wr.left;
            let h = wr.bottom - wr.top;
            if pt.x >= w - 16 && pt.y >= h - 16 {
                return LRESULT(HTBOTTOMRIGHT as isize);
            }
            return LRESULT(HTCAPTION as isize);
        }
        return LRESULT(HTCLIENT as isize);
    }
    if msg == WM_LBUTTONDOWN {
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
