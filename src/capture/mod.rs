pub mod diff;
#[cfg(windows)]
pub mod bitblt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl ScreenRect {
    pub fn from_points(x1: i32, y1: i32, x2: i32, y2: i32) -> Self {
        let left = x1.min(x2);
        let top = y1.min(y2);
        let right = x1.max(x2);
        let bottom = y1.max(y2);
        Self {
            x: left,
            y: top,
            width: (right - left).max(0) as u32,
            height: (bottom - top).max(0) as u32,
        }
    }

    pub fn is_valid(&self) -> bool {
        self.width >= 8 && self.height >= 8
    }

    pub fn right(&self) -> i32 {
        self.x + self.width as i32
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.height as i32
    }

    pub fn union(&self, other: &Self) -> Self {
        let left = self.x.min(other.x);
        let top = self.y.min(other.y);
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        Self {
            x: left,
            y: top,
            width: (right - left).max(0) as u32,
            height: (bottom - top).max(0) as u32,
        }
    }
}

#[derive(Debug, Clone)]
pub struct BgraFrame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl BgraFrame {
    pub fn new(width: u32, height: u32, data: Vec<u8>) -> Self {
        Self {
            width,
            height,
            data,
        }
    }

    pub fn expected_len(width: u32, height: u32) -> usize {
        width as usize * height as usize * 4
    }

    pub fn pixel_rgb(&self, x: u32, y: u32) -> Option<(u8, u8, u8)> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = (y as usize * self.width as usize + x as usize) * 4;
        if idx + 3 >= self.data.len() {
            return None;
        }
        Some((self.data[idx + 2], self.data[idx + 1], self.data[idx]))
    }
}

#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("Invalid capture region: {0:?}")]
    InvalidRegion(ScreenRect),
    #[error("Win32 capture failed: {0}")]
    Win32(String),
    #[error("No active foreground window")]
    NoForegroundWindow,
}

pub trait ScreenCapturer: Send {
    fn capture_rect(&mut self, rect: ScreenRect) -> Result<BgraFrame, CaptureError>;
}

/// Samples pixels just outside the given bounding box (falling back to border pixels)
/// and returns the median RGB color so In-Place overlays blend cleanly with the app background.
pub fn sample_border_bg_color(frame: &BgraFrame, rect: ScreenRect) -> (u8, u8, u8) {
    if frame.width == 0 || frame.height == 0 {
        return (24, 24, 28);
    }

    let max_x = frame.width as i32 - 1;
    let max_y = frame.height as i32 - 1;
    let x0 = (rect.x - 2).clamp(0, max_x);
    let y0 = (rect.y - 2).clamp(0, max_y);
    let x1 = (rect.right() + 2).clamp(0, max_x);
    let y1 = (rect.bottom() + 2).clamp(0, max_y);

    let mut rs = Vec::with_capacity(64);
    let mut gs = Vec::with_capacity(64);
    let mut bs = Vec::with_capacity(64);

    let step_x = ((x1 - x0).max(1) / 12).max(1);
    let step_y = ((y1 - y0).max(1) / 8).max(1);

    let mut push_px = |px: i32, py: i32| {
        if let Some((r, g, b)) = frame.pixel_rgb(px as u32, py as u32) {
            rs.push(r);
            gs.push(g);
            bs.push(b);
        }
    };

    let mut x = x0;
    while x <= x1 {
        push_px(x, y0);
        push_px(x, y1);
        x += step_x;
    }
    let mut y = y0;
    while y <= y1 {
        push_px(x0, y);
        push_px(x1, y);
        y += step_y;
    }

    if rs.is_empty() {
        return (24, 24, 28);
    }
    rs.sort_unstable();
    gs.sort_unstable();
    bs.sort_unstable();
    let mid = rs.len() / 2;
    (rs[mid], gs[mid], bs[mid])
}

/// Picks a high-contrast text color (off-white or near-black) based on WCAG relative luminance.
pub fn contrast_text_color(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let lum = 0.2126 * (r as f32) + 0.7152 * (g as f32) + 0.0722 * (b as f32);
    if lum > 140.0 {
        (18, 18, 22)
    } else {
        (246, 248, 250)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_border_picks_surrounding_background() {
        let mut data = vec![0u8; 40 * 40 * 4];
        // Fill background with RGB(30, 60, 90) -> BGRA(90, 60, 30, 255)
        for chunk in data.chunks_exact_mut(4) {
            chunk[0] = 90;
            chunk[1] = 60;
            chunk[2] = 30;
            chunk[3] = 255;
        }
        // Paint inner text box bright white
        for y in 12..25 {
            for x in 10..30 {
                let idx = (y * 40 + x) * 4;
                data[idx] = 255;
                data[idx + 1] = 255;
                data[idx + 2] = 255;
            }
        }
        let frame = BgraFrame::new(40, 40, data);
        let bg = sample_border_bg_color(
            &frame,
            ScreenRect {
                x: 10,
                y: 12,
                width: 20,
                height: 13,
            },
        );
        assert_eq!(bg, (30, 60, 90));
        assert_eq!(contrast_text_color(bg.0, bg.1, bg.2), (246, 248, 250));
        assert_eq!(contrast_text_color(240, 240, 240), (18, 18, 22));
    }
}
