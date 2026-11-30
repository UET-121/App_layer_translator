use std::ffi::c_void;
use std::mem::size_of;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, HBITMAP,
    HDC, HGDIOBJ, SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowRect};

use super::{BgraFrame, CaptureError, ScreenCapturer, ScreenRect};

/// Reusable Win32 BitBlt screen capturer.
/// Holds a single scratch buffer to minimize heap allocations during polling.
pub struct BitBltCapturer {
    scratch: Vec<u8>,
}

impl BitBltCapturer {
    pub fn new() -> Self {
        Self {
            scratch: Vec::new(),
        }
    }

    pub fn capture_foreground_window() -> Result<(isize, ScreenRect, BgraFrame), CaptureError> {
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.0.is_null() {
            return Err(CaptureError::NoForegroundWindow);
        }
        let rect = get_window_bounds(hwnd)?;
        let mut capturer = Self::new();
        let frame = capturer.capture_rect(rect)?;
        Ok((hwnd.0 as isize, rect, frame))
    }
}

impl Default for BitBltCapturer {
    fn default() -> Self {
        Self::new()
    }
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
                    // Negative height produces a top-down DIB matching standard image coordinates.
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
