use std::ffi::c_void;
use std::mem::size_of;

use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, HBITMAP,
    HDC, HGDIOBJ, SRCCOPY,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible,
};

use super::{crop_bgra, BgraFrame, CaptureError, ScreenCapturer, ScreenRect};

const PW_RENDERFULLCONTENT: u32 = 2;

/// Reusable Win32 screen & single-window capturer.
pub struct BitBltCapturer {
    scratch: Vec<u8>,
}

impl BitBltCapturer {
    pub fn new() -> Self {
        Self {
            scratch: Vec::new(),
        }
    }

    pub fn capture_window_strict(
        &mut self,
        hwnd: HWND,
    ) -> Result<(ScreenRect, BgraFrame), CaptureError> {
        unsafe {
            if !IsWindow(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
                return Err(CaptureError::NoForegroundWindow);
            }
        }

        let rect = get_window_bounds(hwnd)?;
        let width = rect.width;
        let height = rect.height;
        let byte_len = BgraFrame::expected_len(width, height);
        self.scratch.resize(byte_len, 0);

        let print_ok = unsafe {
            let screen_dc: HDC = GetDC(None);
            if screen_dc.is_invalid() {
                return Err(CaptureError::Win32("GetDC(None) returned null".to_string()));
            }
            let mem_dc = CreateCompatibleDC(screen_dc);
            if mem_dc.is_invalid() {
                let _ = ReleaseDC(None, screen_dc);
                return Err(CaptureError::Win32(
                    "CreateCompatibleDC returned null".to_string(),
                ));
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut bits_ptr: *mut c_void = std::ptr::null_mut();
            let hbm: HBITMAP = CreateDIBSection(
                mem_dc,
                &bmi,
                DIB_RGB_COLORS,
                &mut bits_ptr,
                None,
                0,
            )
            .map_err(|e| {
                let _ = DeleteDC(mem_dc);
                let _ = ReleaseDC(None, screen_dc);
                CaptureError::Win32(format!("CreateDIBSection failed: {e}"))
            })?;

            if hbm.is_invalid() || bits_ptr.is_null() {
                let _ = DeleteDC(mem_dc);
                let _ = ReleaseDC(None, screen_dc);
                return Err(CaptureError::Win32("CreateDIBSection returned null".to_string()));
            }

            let old_obj: HGDIOBJ = SelectObject(mem_dc, HGDIOBJ(hbm.0));
            // PrintWindow with PW_RENDERFULLCONTENT isolates ONLY this single app window
            // (excluding overlapping windows, desktop wallpaper, or floating toolbars).
            let pw_ok = PrintWindow(hwnd, mem_dc, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool();
            let has_pixels = if pw_ok {
                std::ptr::copy_nonoverlapping(
                    bits_ptr.cast::<u8>(),
                    self.scratch.as_mut_ptr(),
                    byte_len,
                );
                frame_has_non_zero_rgb(&self.scratch)
            } else {
                false
            };

            SelectObject(mem_dc, old_obj);
            let _ = DeleteObject(HGDIOBJ(hbm.0));
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);
            has_pixels
        };

        if print_ok {
            return Ok((rect, BgraFrame::new(width, height, self.scratch.clone())));
        }

        // Fallback to BitBlt strictly clamped to `rect` (e.g. certain DX/Vulkan windows).
        let frame = self.capture_rect(rect)?;
        Ok((rect, frame))
    }

    pub fn capture_window_subrect(
        &mut self,
        hwnd: HWND,
        screen_region: ScreenRect,
    ) -> Result<(ScreenRect, (i32, i32), BgraFrame), CaptureError> {
        let (win_rect, win_frame) = self.capture_window_strict(hwnd)?;
        let clipped = win_rect
            .intersect(&screen_region)
            .ok_or(CaptureError::InvalidRegion(screen_region))?;
        let offset = (clipped.x - win_rect.x, clipped.y - win_rect.y);
        let rel = ScreenRect {
            x: offset.0,
            y: offset.1,
            width: clipped.width,
            height: clipped.height,
        };
        let sub = crop_bgra(&win_frame, rel).ok_or(CaptureError::InvalidRegion(screen_region))?;
        Ok((clipped, offset, sub))
    }
}

impl Default for BitBltCapturer {
    fn default() -> Self {
        Self::new()
    }
}

fn frame_has_non_zero_rgb(data: &[u8]) -> bool {
    if data.len() < 4 {
        return false;
    }
    let total_px = data.len() / 4;
    let step = (total_px / 96).max(1);
    let mut px = 0usize;
    while px < total_px {
        let i = px * 4;
        if data[i] != 0 || data[i + 1] != 0 || data[i + 2] != 0 {
            return true;
        }
        px += step;
    }
    false
}

pub fn own_process_id() -> u32 {
    unsafe { GetCurrentProcessId() }
}

pub fn is_capturable_app_window(hwnd: HWND, own_pid: u32) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    unsafe {
        if !IsWindow(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool()
        {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == own_pid {
            return false;
        }

        let mut class_buf = [0u16; 128];
        let clen = GetClassNameW(hwnd, &mut class_buf);
        let class_name = String::from_utf16_lossy(&class_buf[..clen as usize]);
        if matches!(
            class_name.as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "Windows.UI.Core.CoreWindow"
        ) {
            return false;
        }

        let mut wr = RECT::default();
        if GetWindowRect(hwnd, &mut wr).is_err() {
            return false;
        }
        let w = wr.right - wr.left;
        let h = wr.bottom - wr.top;
        if w < 120 || h < 80 {
            return false;
        }
        true
    }
}

pub fn get_window_title(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let copied = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..copied as usize])
    }
}

pub fn find_window_at_point_or_foreground(own_pid: u32, last_external: isize) -> Option<HWND> {
    unsafe {
        let fg = GetForegroundWindow();
        if is_capturable_app_window(fg, own_pid) {
            return Some(fg);
        }
        if last_external != 0 {
            let h = HWND(last_external as *mut c_void);
            if is_capturable_app_window(h, own_pid) {
                return Some(h);
            }
        }
        list_app_windows(own_pid)
            .into_iter()
            .next()
            .map(|(raw, _)| HWND(raw as *mut c_void))
    }
}

pub fn list_app_windows(own_pid: u32) -> Vec<(isize, String)> {
    struct EnumCtx {
        own_pid: u32,
        out: Vec<(isize, String)>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut EnumCtx);
        if is_capturable_app_window(hwnd, ctx.own_pid) {
            let title = get_window_title(hwnd);
            if !title.trim().is_empty() {
                ctx.out.push((hwnd.0 as isize, title));
            }
        }
        BOOL(1)
    }

    let mut ctx = EnumCtx {
        own_pid,
        out: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut EnumCtx as isize));
    }
    ctx.out
}

pub fn get_window_bounds(hwnd: HWND) -> Result<ScreenRect, CaptureError> {
    let mut rect = RECT::default();
    let dwm_res = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut rect as *mut RECT).cast::<c_void>(),
            size_of::<RECT>() as u32,
        )
    };
    if dwm_res.is_err() {
        unsafe {
            GetWindowRect(hwnd, &mut rect)
                .map_err(|e| CaptureError::Win32(format!("GetWindowRect failed: {e}")))?;
        }
    }

    let screen_rect = ScreenRect {
        x: rect.left,
        y: rect.top,
        width: (rect.right - rect.left).max(0) as u32,
        height: (rect.bottom - rect.top).max(0) as u32,
    };
    if !screen_rect.is_valid() {
        return Err(CaptureError::InvalidRegion(screen_rect));
    }
    Ok(screen_rect)
}

impl ScreenCapturer for BitBltCapturer {
    fn capture_rect(&mut self, rect: ScreenRect) -> Result<BgraFrame, CaptureError> {
        if !rect.is_valid() {
            return Err(CaptureError::InvalidRegion(rect));
        }

        let width = rect.width;
        let height = rect.height;
        let byte_len = BgraFrame::expected_len(width, height);
        self.scratch.resize(byte_len, 0);

        unsafe {
            let screen_dc: HDC = GetDC(None);
            if screen_dc.is_invalid() {
                return Err(CaptureError::Win32("GetDC(None) returned null".to_string()));
            }

            let mem_dc = CreateCompatibleDC(screen_dc);
            if mem_dc.is_invalid() {
                let _ = ReleaseDC(None, screen_dc);
                return Err(CaptureError::Win32(
                    "CreateCompatibleDC returned null".to_string(),
                ));
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut bits_ptr: *mut c_void = std::ptr::null_mut();
            let hbm: HBITMAP = CreateDIBSection(
                mem_dc,
                &bmi,
                DIB_RGB_COLORS,
                &mut bits_ptr,
                None,
                0,
            )
            .map_err(|e| {
                let _ = DeleteDC(mem_dc);
                let _ = ReleaseDC(None, screen_dc);
                CaptureError::Win32(format!("CreateDIBSection failed: {e}"))
            })?;

            if hbm.is_invalid() || bits_ptr.is_null() {
                let _ = DeleteDC(mem_dc);
                let _ = ReleaseDC(None, screen_dc);
                return Err(CaptureError::Win32("CreateDIBSection returned null".to_string()));
            }

            let old_obj: HGDIOBJ = SelectObject(mem_dc, HGDIOBJ(hbm.0));
            let blt_res = BitBlt(
                mem_dc,
                0,
                0,
                width as i32,
                height as i32,
                screen_dc,
                rect.x,
                rect.y,
                SRCCOPY | CAPTUREBLT,
            );

            let copy_ok = if blt_res.is_ok() {
                std::ptr::copy_nonoverlapping(
                    bits_ptr.cast::<u8>(),
                    self.scratch.as_mut_ptr(),
                    byte_len,
                );
                true
            } else {
                false
            };

            SelectObject(mem_dc, old_obj);
            let _ = DeleteObject(HGDIOBJ(hbm.0));
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);

            if !copy_ok {
                return Err(CaptureError::Win32(format!(
                    "BitBlt failed: {:?}",
                    blt_res.err()
                )));
            }
        }

        Ok(BgraFrame::new(width, height, self.scratch.clone()))
    }
}
