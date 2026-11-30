use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;

use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
    D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
    D2D1_BITMAP_PROPERTIES, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_METRICS, DWRITE_WORD_WRAPPING_EMERGENCY_BREAK,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
    DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
};
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

use crate::capture::{BgraFrame, ScreenRect};
use crate::overlay::InPlaceBox;

const D2DERR_RECREATE_TARGET_CODE: i32 = 0x8899_000C_u32 as i32;

fn dc_render_target_props() -> D2D1_RENDER_TARGET_PROPERTIES {
    // Lock Direct2D DPI to 96.0 so 1 DIP == 1 physical screen pixel at 125%/150%/200% scaling.
    D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        ..Default::default()
    }
}

pub struct LayeredD2DRenderer {
    d2d_factory: ID2D1Factory,
    dwrite_factory: IDWriteFactory,
    dc_target: RefCell<ID2D1DCRenderTarget>,
}

impl LayeredD2DRenderer {
    pub fn new() -> windows::core::Result<Self> {
        let d2d_factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let dwrite_factory: IDWriteFactory =
            unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };

        let props = dc_render_target_props();
        let dc_target = unsafe { d2d_factory.CreateDCRenderTarget(&props)? };

        Ok(Self {
            d2d_factory,
            dwrite_factory,
            dc_target: RefCell::new(dc_target),
        })
    }

    fn recreate_dc_target(&self) {
        let props = dc_render_target_props();
        if let Ok(fresh) = unsafe { self.d2d_factory.CreateDCRenderTarget(&props) } {
            if let Ok(mut guard) = self.dc_target.try_borrow_mut() {
                *guard = fresh;
            }
        }
    }

    /// Computes exact HUD height needed to display `text` at `width` without truncation.
    pub fn measure_hud_height(
        &self,
        text: &str,
        font_family: &str,
        font_size: f32,
        width: u32,
        max_height: u32,
    ) -> u32 {
        let display_text = if text.trim().is_empty() {
            "Waiting for text..."
        } else {
            text
        };
        let max_w = (width as f32 - 20.0).max(60.0);
        if let Ok(fmt) = self.create_format(font_family, font_size) {
            if let Ok(layout) = self.create_layout(display_text, &fmt, max_w, max_height as f32) {
                let mut metrics = DWRITE_TEXT_METRICS::default();
                if unsafe { layout.GetMetrics(&mut metrics).is_ok() } {
                    let needed = (metrics.height.ceil() as u32).saturating_add(38);
                    return needed.clamp(84, max_height.max(120));
                }
            }
        }
        120
    }

    pub fn render_hud(
        &self,
        hwnd: HWND,
        rect: ScreenRect,
        text: &str,
        badge: &str,
        font_family: &str,
        font_size: f32,
        bg_opacity: f32,
        unlocked: bool,
    ) -> windows::core::Result<()> {
        let w = rect.width.clamp(140, 4096);
        let h = rect.height.clamp(80, 4096);

        self.draw_to_layered_window(hwnd, rect.x, rect.y, w, h, |dc_target| unsafe {
            dc_target.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            let bg_color = D2D1_COLOR_F {
                r: 0.07,
                g: 0.08,
                b: 0.11,
                a: bg_opacity.clamp(0.25, 0.96),
            };
            let bg_brush = dc_target.CreateSolidColorBrush(&bg_color, None)?;
            let border_color = if unlocked {
                D2D1_COLOR_F {
                    r: 0.25,
                    g: 0.72,
                    b: 1.0,
                    a: 0.95,
                }
            } else {
                D2D1_COLOR_F {
                    r: 0.45,
                    g: 0.50,
                    b: 0.62,
                    a: 0.55,
                }
            };
            let border_brush = dc_target.CreateSolidColorBrush(&border_color, None)?;

            let rrect = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 1.0,
                    top: 1.0,
                    right: w as f32 - 1.0,
                    bottom: h as f32 - 1.0,
                },
                radiusX: 10.0,
                radiusY: 10.0,
            };
            dc_target.FillRoundedRectangle(&rrect, &bg_brush);
            dc_target
                .DrawRoundedRectangle(&rrect, &border_brush, if unlocked { 2.0 } else { 1.0 }, None);

            let header_text = if unlocked {
                format!("{badge}  [Unlocked - Drag to Move]")
            } else {
                badge.to_string()
            };
            let header_fmt = self.create_format(font_family, 11.0)?;
            let header_brush = dc_target.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: 0.58,
                    g: 0.78,
                    b: 0.98,
                    a: 0.92,
                },
                None,
            )?;
            let header_layout =
                self.create_layout(&header_text, &header_fmt, (w as f32 - 20.0).max(40.0), 20.0)?;
            dc_target.DrawTextLayout(
                D2D_POINT_2F { x: 10.0, y: 6.0 },
                &header_layout,
                &header_brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );

            let body_fmt = self.create_format(font_family, font_size)?;
            let body_brush = dc_target.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: 0.96,
                    g: 0.97,
                    b: 0.99,
                    a: 1.0,
                },
                None,
            )?;
            let display_text = if text.trim().is_empty() {
                "Waiting for text..."
            } else {
                text
            };
            let body_layout = self.create_layout(
                display_text,
                &body_fmt,
                (w as f32 - 20.0).max(40.0),
                (h as f32 - 32.0).max(24.0),
            )?;
            dc_target.DrawTextLayout(
                D2D_POINT_2F { x: 10.0, y: 24.0 },
                &body_layout,
                &body_brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );

            Ok(())
        })
    }

    pub fn render_inplace(
        &self,
        hwnd: HWND,
        window_rect: ScreenRect,
        boxes: &[InPlaceBox],
        snapshot: Option<&BgraFrame>,
        font_family: &str,
        bg_opacity: f32,
    ) -> windows::core::Result<()> {
        let w = window_rect.width.clamp(16, 4096);
        let h = window_rect.height.clamp(16, 4096);

        self.draw_to_layered_window(hwnd, window_rect.x, window_rect.y, w, h, |dc_target| unsafe {
            dc_target.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            // Optional cached snapshot backdrop so translations stay visually grounded on the app frame.
            if let Some(frame) = snapshot {
                if frame.width > 0
                    && frame.height > 0
                    && frame.data.len() >= BgraFrame::expected_len(frame.width, frame.height)
                {
                    let bmp_props = D2D1_BITMAP_PROPERTIES {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_IGNORE,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                    };
                    if let Ok(bitmap) = dc_target.CreateBitmap(
                        D2D_SIZE_U {
                            width: frame.width,
                            height: frame.height,
                        },
                        Some(frame.data.as_ptr().cast::<c_void>()),
                        frame.width * 4,
                        &bmp_props,
                    ) {
                        let dst = D2D_RECT_F {
                            left: 0.0,
                            top: 0.0,
                            right: w as f32,
                            bottom: h as f32,
                        };
                        dc_target.DrawBitmap(
                            &bitmap,
                            Some(&dst),
                            1.0,
                            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                            None,
                        );
                    }
                }
            }

            let alpha = bg_opacity.max(0.90).clamp(0.5, 0.98);
            for b in boxes {
                let pad_x = 2.0f32;
                let pad_y = 1.0f32;
                let left = (b.rect.x as f32 - pad_x).clamp(0.0, (w as f32 - 14.0).max(0.0));
                let top = (b.rect.y as f32 - pad_y).clamp(0.0, (h as f32 - 12.0).max(0.0));
                let right = (b.rect.right() as f32 + pad_x).min(w as f32);
                let bottom = (b.rect.bottom() as f32 + pad_y).min(h as f32);
                let bw = (right - left).max(14.0).min(w as f32 - left);
                let bh = (bottom - top).max(12.0).min(h as f32 - top);

                let bg_color = D2D1_COLOR_F {
                    r: b.bg_rgb.0 as f32 / 255.0,
                    g: b.bg_rgb.1 as f32 / 255.0,
                    b: b.bg_rgb.2 as f32 / 255.0,
                    a: alpha,
                };
                let fg_color = D2D1_COLOR_F {
                    r: b.fg_rgb.0 as f32 / 255.0,
                    g: b.fg_rgb.1 as f32 / 255.0,
                    b: b.fg_rgb.2 as f32 / 255.0,
                    a: 1.0,
                };

                let bg_brush = dc_target.CreateSolidColorBrush(&bg_color, None)?;
                let fg_brush = dc_target.CreateSolidColorBrush(&fg_color, None)?;

                let rrect = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left,
                        top,
                        right: left + bw,
                        bottom: top + bh,
                    },
                    radiusX: 3.0,
                    radiusY: 3.0,
                };
                dc_target.FillRoundedRectangle(&rrect, &bg_brush);

                if let Ok((layout, text_h)) = self.fit_text_layout_exact(
                    &b.text,
                    font_family,
                    b.font_size_px,
                    (bw - 4.0).max(8.0),
                    (bh - 2.0).max(8.0),
                ) {
                    let y_offset = ((bh - text_h) * 0.5).max(0.0);
                    dc_target.DrawTextLayout(
                        D2D_POINT_2F {
                            x: left + 2.0,
                            y: top + y_offset,
                        },
                        &layout,
                        &fg_brush,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    );
                }
            }

            Ok(())
        })
    }

    /// Renders at the exact OCR-measured `target_font_px` when it fits the box, and uses an
    /// analytical area-ratio jump plus <=3 binary refinements when English overflows.
    fn fit_text_layout_exact(
        &self,
        text: &str,
        font_family: &str,
        target_font_px: f32,
        max_w: f32,
        max_h: f32,
    ) -> windows::core::Result<(IDWriteTextLayout, f32)> {
        let preferred = if target_font_px > 0.0 {
            target_font_px.clamp(8.5, 48.0)
        } else {
            max_h.clamp(10.0, 24.0)
        };

        let fmt_pref = self.create_format(font_family, preferred)?;
        let layout_pref = self.create_layout(text, &fmt_pref, max_w, max_h)?;
        let mut metrics_pref = DWRITE_TEXT_METRICS::default();
        unsafe {
            layout_pref.GetMetrics(&mut metrics_pref)?;
        }
        if metrics_pref.height <= max_h + 1.0
            && metrics_pref.widthIncludingTrailingWhitespace <= max_w + 1.0
        {
            return Ok((layout_pref, metrics_pref.height));
        }

        let min_size = (preferred * 0.62).max(7.5);
        if min_size >= preferred {
            return Ok((layout_pref, metrics_pref.height));
        }

        let overflow_area = (metrics_pref.widthIncludingTrailingWhitespace.max(1.0)
            * metrics_pref.height.max(1.0))
        .max(1.0);
        let box_area = (max_w.max(1.0) * max_h.max(1.0)).max(1.0);
        let area_scale = (box_area / overflow_area).sqrt().clamp(0.55, 0.96);
        let est = (preferred * area_scale * 0.94).clamp(min_size, preferred * 0.97);

        let mut low = min_size;
        let mut high = preferred;
        let mut best: Option<(IDWriteTextLayout, f32)> = None;

        // Analytical jump check first so most boxes converge in 1-2 extra layouts total.
        if let (Ok(fmt_est), true) = (self.create_format(font_family, est), est < preferred) {
            if let Ok(layout_est) = self.create_layout(text, &fmt_est, max_w, max_h) {
                let mut m_est = DWRITE_TEXT_METRICS::default();
                if unsafe { layout_est.GetMetrics(&mut m_est).is_ok() } {
                    if m_est.height <= max_h + 1.0
                        && m_est.widthIncludingTrailingWhitespace <= max_w + 1.0
                    {
                        low = est;
                        best = Some((layout_est, m_est.height));
                    } else {
                        high = est;
                    }
                }
            }
        }

        for _ in 0..3 {
            if (high - low) <= 0.35 {
                break;
            }
            let mid = (low + high) * 0.5;
            let fmt = self.create_format(font_family, mid)?;
            let layout = self.create_layout(text, &fmt, max_w, max_h)?;
            let mut metrics = DWRITE_TEXT_METRICS::default();
            unsafe {
                layout.GetMetrics(&mut metrics)?;
            }
            if metrics.height <= max_h + 1.0
                && metrics.widthIncludingTrailingWhitespace <= max_w + 1.0
            {
                low = mid;
                best = Some((layout, metrics.height));
            } else {
                high = mid;
            }
        }

        if let Some(found) = best {
            return Ok(found);
        }

        let fmt = self.create_format(font_family, min_size)?;
        let layout = self.create_layout(text, &fmt, max_w, max_h)?;
        let mut metrics = DWRITE_TEXT_METRICS::default();
        unsafe {
            layout.GetMetrics(&mut metrics)?;
        }
        Ok((layout, metrics.height))
    }

    fn create_format(
        &self,
        font_family: &str,
        size: f32,
    ) -> windows::core::Result<IDWriteTextFormat> {
        let family_h = HSTRING::from(font_family);
        let fmt = unsafe {
            self.dwrite_factory.CreateTextFormat(
                &family_h,
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("en-US"),
            )?
        };
        unsafe {
            fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_EMERGENCY_BREAK)?;
        }
        Ok(fmt)
    }

    fn create_layout(
        &self,
        text: &str,
        fmt: &IDWriteTextFormat,
        max_w: f32,
        max_h: f32,
    ) -> windows::core::Result<IDWriteTextLayout> {
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            self.dwrite_factory
                .CreateTextLayout(&wide, fmt, max_w, max_h)
        }
    }

    fn draw_to_layered_window<F>(
        &self,
        hwnd: HWND,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        draw_fn: F,
    ) -> windows::core::Result<()>
    where
        F: FnOnce(&ID2D1DCRenderTarget) -> windows::core::Result<()>,
    {
        let width = width.clamp(16, 4096);
        let height = height.clamp(16, 4096);

        let (draw_res, end_res) = unsafe {
            let screen_dc = GetDC(None);
            if screen_dc.is_invalid() {
                return Ok(());
            }
            let mem_dc: HDC = CreateCompatibleDC(screen_dc);
            if mem_dc.is_invalid() {
                let _ = ReleaseDC(None, screen_dc);
                return Ok(());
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

            let mut bits: *mut c_void = std::ptr::null_mut();
            let hbm_res = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0);
            let hbm: HBITMAP = match hbm_res {
                Ok(h) => h,
                Err(e) => {
                    let _ = DeleteDC(mem_dc);
                    let _ = ReleaseDC(None, screen_dc);
                    return Err(e);
                }
            };
            let old = SelectObject(mem_dc, HGDIOBJ(hbm.0));

            let bind_rect = RECT {
                left: 0,
                top: 0,
                right: width as i32,
                bottom: height as i32,
            };

            let (draw_res, end_res) = if let Ok(target) = self.dc_target.try_borrow() {
                match target.BindDC(mem_dc, &bind_rect) {
                    Ok(()) => {
                        target.BeginDraw();
                        let d_res = draw_fn(&target);
                        let e_res = target.EndDraw(None, None);
                        if d_res.is_ok() && e_res.is_ok() {
                            let pt_dst = POINT { x, y };
                            let size = SIZE {
                                cx: width as i32,
                                cy: height as i32,
                            };
                            let pt_src = POINT { x: 0, y: 0 };
                            let blend = BLENDFUNCTION {
                                BlendOp: AC_SRC_OVER as u8,
                                BlendFlags: 0,
                                SourceConstantAlpha: 255,
                                AlphaFormat: AC_SRC_ALPHA as u8,
                            };
                            let _ = UpdateLayeredWindow(
                                hwnd,
                                screen_dc,
                                Some(&pt_dst),
                                Some(&size),
                                mem_dc,
                                Some(&pt_src),
                                COLORREF(0),
                                Some(&blend),
                                ULW_ALPHA,
                            );
                        }
                        (d_res, e_res)
                    }
                    Err(e) => (Ok(()), Err(e)),
                }
            } else {
                (Ok(()), Ok(()))
            };

            SelectObject(mem_dc, old);
            let _ = DeleteObject(HGDIOBJ(hbm.0));
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);

            (draw_res, end_res)
        };

        if let Err(ref e) = end_res {
            if e.code().0 == D2DERR_RECREATE_TARGET_CODE {
                self.recreate_dc_target();
            }
        } else if let Err(ref e) = draw_res {
            if e.code().0 == D2DERR_RECREATE_TARGET_CODE {
                self.recreate_dc_target();
            }
        }

        draw_res?;
        end_res?;
        Ok(())
    }
}
