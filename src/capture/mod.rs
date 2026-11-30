#[cfg(windows)]
pub mod bitblt;
pub mod diff;

use std::num::NonZeroUsize;
use std::sync::Arc;

use lru::LruCache;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::overlay::InPlaceBox;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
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

    pub fn contains_point(&self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }

    pub fn intersect(&self, other: &Self) -> Option<Self> {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right > left && bottom > top {
            Some(Self {
                x: left,
                y: top,
                width: (right - left) as u32,
                height: (bottom - top) as u32,
            })
        } else {
            None
        }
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
    #[error("No active application window found")]
    NoForegroundWindow,
}

pub trait ScreenCapturer: Send {
    fn capture_rect(&mut self, rect: ScreenRect) -> Result<BgraFrame, CaptureError>;
}

/// Resizes a BGRA frame using bilinear interpolation (used for 2x OCR upscaling and MaxImageDimension clamping).
pub fn scale_bgra_bilinear(frame: &BgraFrame, dst_w: u32, dst_h: u32) -> BgraFrame {
    if frame.width == 0 || frame.height == 0 || dst_w == 0 || dst_h == 0 {
        return BgraFrame::new(0, 0, Vec::new());
    }
    if frame.width == dst_w && frame.height == dst_h {
        return frame.clone();
    }

    let sw = frame.width as usize;
    let sh = frame.height as usize;
    if frame.data.len() < sw * sh * 4 {
        return frame.clone();
    }

    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let mut out = vec![0u8; dw * dh * 4];

    let scale_x = if dw > 1 {
        (sw - 1) as f32 / (dw - 1) as f32
    } else {
        0.0
    };
    let scale_y = if dh > 1 {
        (sh - 1) as f32 / (dh - 1) as f32
    } else {
        0.0
    };

    for dy in 0..dh {
        let sy_f = dy as f32 * scale_y;
        let y0 = (sy_f.floor() as usize).min(sh - 1);
        let y1 = (y0 + 1).min(sh - 1);
        let fy = sy_f - y0 as f32;
        let iy = 1.0 - fy;

        for dx in 0..dw {
            let sx_f = dx as f32 * scale_x;
            let x0 = (sx_f.floor() as usize).min(sw - 1);
            let x1 = (x0 + 1).min(sw - 1);
            let fx = sx_f - x0 as f32;
            let ix = 1.0 - fx;

            let i00 = (y0 * sw + x0) * 4;
            let i10 = (y0 * sw + x1) * 4;
            let i01 = (y1 * sw + x0) * 4;
            let i11 = (y1 * sw + x1) * 4;

            let w00 = ix * iy;
            let w10 = fx * iy;
            let w01 = ix * fy;
            let w11 = fx * fy;

            let dst_idx = (dy * dw + dx) * 4;
            for c in 0..4 {
                let val = frame.data[i00 + c] as f32 * w00
                    + frame.data[i10 + c] as f32 * w10
                    + frame.data[i01 + c] as f32 * w01
                    + frame.data[i11 + c] as f32 * w11;
                out[dst_idx + c] = val.round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    BgraFrame::new(dst_w, dst_h, out)
}

/// Applies a mild 3x3 unsharp mask on BGR channels to sharpen thin or anti-aliased UI fonts
/// before running OCR, without mutating the original snapshot.
pub fn enhance_bgra_for_ocr(frame: &BgraFrame) -> BgraFrame {
    let w = frame.width as usize;
    let h = frame.height as usize;
    if w < 3 || h < 3 || frame.data.len() < w * h * 4 {
        return frame.clone();
    }

    let mut out = frame.data.clone();
    let stride = w * 4;
    let amount = 0.35f32;

    for y in 1..(h - 1) {
        let row = y * stride;
        let row_up = (y - 1) * stride;
        let row_dn = (y + 1) * stride;
        for x in 1..(w - 1) {
            let idx = row + x * 4;
            for c in 0..3 {
                let sum = frame.data[row_up + (x - 1) * 4 + c] as i32
                    + frame.data[row_up + x * 4 + c] as i32
                    + frame.data[row_up + (x + 1) * 4 + c] as i32
                    + frame.data[row + (x - 1) * 4 + c] as i32
                    + frame.data[idx + c] as i32
                    + frame.data[row + (x + 1) * 4 + c] as i32
                    + frame.data[row_dn + (x - 1) * 4 + c] as i32
                    + frame.data[row_dn + x * 4 + c] as i32
                    + frame.data[row_dn + (x + 1) * 4 + c] as i32;
                let center = frame.data[idx + c] as f32;
                let blur = sum as f32 / 9.0;
                let sharp = center + amount * (center - blur);
                out[idx + c] = sharp.round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    BgraFrame::new(frame.width, frame.height, out)
}

/// Crops a sub-rectangle from a `BgraFrame`. Coordinates are relative to `frame`.
pub fn crop_bgra(frame: &BgraFrame, rect: ScreenRect) -> Option<BgraFrame> {
    let x0 = rect.x.max(0) as u32;
    let y0 = rect.y.max(0) as u32;
    let x1 = (rect.right().max(0) as u32).min(frame.width);
    let y1 = (rect.bottom().max(0) as u32).min(frame.height);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let w = x1 - x0;
    let h = y1 - y0;
    if frame.data.len() < BgraFrame::expected_len(frame.width, frame.height) {
        return None;
    }

    let mut out = Vec::with_capacity(BgraFrame::expected_len(w, h));
    let stride = frame.width as usize * 4;
    let row_bytes = w as usize * 4;
    for y in y0..y1 {
        let start = y as usize * stride + x0 as usize * 4;
        out.extend_from_slice(&frame.data[start..start + row_bytes]);
    }
    Some(BgraFrame::new(w, h, out))
}

/// Computes a 64-bit perceptual difference hash (dHash) over a 9x8 downsampled luma grid.
pub fn compute_frame_hash(frame: &BgraFrame) -> u64 {
    if frame.width == 0 || frame.height == 0 {
        return 0;
    }
    let fw = frame.width as usize;
    let fh = frame.height as usize;
    if frame.data.len() < fw * fh * 4 {
        return 0;
    }

    let gw = 9usize;
    let gh = 8usize;
    let mut luma = [0u8; 9 * 8];
    for gy in 0..gh {
        let sy = (gy * fh) / gh;
        let row_off = sy * fw * 4;
        for gx in 0..gw {
            let sx = (gx * fw) / gw;
            let idx = row_off + sx * 4;
            let b = frame.data[idx] as u32;
            let g = frame.data[idx + 1] as u32;
            let r = frame.data[idx + 2] as u32;
            luma[gy * gw + gx] = ((77 * r + 150 * g + 29 * b) >> 8) as u8;
        }
    }

    let mut hash = 0u64;
    let mut bit = 0u32;
    for gy in 0..gh {
        for gx in 0..8 {
            let left = luma[gy * gw + gx];
            let right = luma[gy * gw + gx + 1];
            if left > right {
                hash |= 1u64 << bit;
            }
            bit += 1;
        }
    }
    hash
}

pub fn hamming_distance(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

#[derive(Debug, Clone)]
pub struct CachedSnapshot {
    pub target_hwnd: isize,
    pub window_rect: ScreenRect,
    pub offset_in_window: (i32, i32),
    pub boxes: Vec<InPlaceBox>,
    pub snapshot: Arc<BgraFrame>,
    pub badge: String,
}

/// Per-app/per-region visual snapshot cache keyed by `(target_hwnd, region_key)` and matched
/// via perceptual frame dHash with strict entry-count and byte-size ceilings.
pub struct SnapshotCache {
    entries: LruCache<(isize, u64), Vec<(u64, CachedSnapshot)>>,
    max_entries: usize,
    max_bytes: usize,
    total_snapshots: usize,
    current_bytes: usize,
    max_per_key: usize,
    max_hamming: u32,
}

impl SnapshotCache {
    pub fn new(max_entries: usize) -> Self {
        Self::with_limits(max_entries, 48 * 1024 * 1024)
    }

    pub fn with_limits(max_entries: usize, max_bytes: usize) -> Self {
        let clamped_entries = max_entries.max(4);
        let cap = NonZeroUsize::new(clamped_entries).unwrap();
        Self {
            entries: LruCache::new(cap),
            max_entries: clamped_entries,
            max_bytes: max_bytes.max(1024),
            total_snapshots: 0,
            current_bytes: 0,
            max_per_key: 4,
            max_hamming: 3,
        }
    }

    pub fn update_limits(&mut self, max_entries: usize, max_bytes: usize) {
        self.max_entries = max_entries.max(4);
        self.max_bytes = max_bytes.max(1024);
        self.evict_to_limits();
    }

    pub fn stats(&self) -> (usize, usize) {
        (self.total_snapshots, self.current_bytes)
    }

    pub fn lookup(&mut self, target_hwnd: isize, region_key: u64, hash: u64) -> Option<CachedSnapshot> {
        let list = self.entries.get(&(target_hwnd, region_key))?;
        let mut best: Option<(u32, &CachedSnapshot)> = None;
        for (h, snap) in list.iter().rev() {
            let dist = hamming_distance(*h, hash);
            if dist <= self.max_hamming {
                match best {
                    Some((best_d, _)) if dist >= best_d => {}
                    _ => best = Some((dist, snap)),
                }
            }
        }
        best.map(|(_, s)| s.clone())
    }

    pub fn insert(&mut self, target_hwnd: isize, region_key: u64, hash: u64, snap: CachedSnapshot) {
        let snap_bytes = snap.snapshot.data.len();
        if snap_bytes > self.max_bytes {
            return;
        }

        if let Some(list) = self.entries.get_mut(&(target_hwnd, region_key)) {
            if let Some(pos) = list.iter().position(|(h, _)| *h == hash) {
                let removed = list.remove(pos);
                self.total_snapshots = self.total_snapshots.saturating_sub(1);
                self.current_bytes = self.current_bytes.saturating_sub(removed.1.snapshot.data.len());
            }
            if list.len() >= self.max_per_key {
                let removed = list.remove(0);
                self.total_snapshots = self.total_snapshots.saturating_sub(1);
                self.current_bytes = self.current_bytes.saturating_sub(removed.1.snapshot.data.len());
            }
            list.push((hash, snap));
        } else if let Some((_, evicted_list)) =
            self.entries.push((target_hwnd, region_key), vec![(hash, snap)])
        {
            for (_, ev) in evicted_list {
                self.total_snapshots = self.total_snapshots.saturating_sub(1);
                self.current_bytes = self.current_bytes.saturating_sub(ev.snapshot.data.len());
            }
        }

        self.total_snapshots += 1;
        self.current_bytes += snap_bytes;
        self.evict_to_limits();
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.total_snapshots = 0;
        self.current_bytes = 0;
    }

    fn evict_to_limits(&mut self) {
        while self.total_snapshots > self.max_entries || self.current_bytes > self.max_bytes {
            if let Some((_, evicted_list)) = self.entries.pop_lru() {
                for (_, ev) in evicted_list {
                    self.total_snapshots = self.total_snapshots.saturating_sub(1);
                    self.current_bytes = self.current_bytes.saturating_sub(ev.snapshot.data.len());
                }
            } else {
                break;
            }
        }
    }
}

pub fn rect_cache_key(rect: Option<ScreenRect>) -> u64 {
    match rect {
        None => 0,
        Some(r) => {
            let a = ((r.x as i64 as u64) & 0xFFFF) << 48;
            let b = ((r.y as i64 as u64) & 0xFFFF) << 32;
            let c = ((r.width as u64) & 0xFFFF) << 16;
            let d = (r.height as u64) & 0xFFFF;
            a | b | c | d
        }
    }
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
        for chunk in data.chunks_exact_mut(4) {
            chunk[0] = 90;
            chunk[1] = 60;
            chunk[2] = 30;
            chunk[3] = 255;
        }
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

    #[test]
    fn bilinear_upscale_preserves_dimensions_and_colors() {
        let mut data = Vec::new();
        for y in 0..10u8 {
            for x in 0..10u8 {
                data.extend_from_slice(&[x * 20, y * 20, 100, 255]);
            }
        }
        let frame = BgraFrame::new(10, 10, data);
        let up = scale_bgra_bilinear(&frame, 20, 20);
        assert_eq!(up.width, 20);
        assert_eq!(up.height, 20);
        assert_eq!(up.pixel_rgb(0, 0), Some((100, 0, 0)));
        assert_eq!(up.pixel_rgb(19, 19), Some((100, 180, 180)));
    }

    #[test]
    fn snapshot_cache_matches_visual_hash_per_app() {
        let mut frame1_data = vec![0u8; 32 * 32 * 4];
        for y in 0..32 {
            for x in 0..32 {
                let v = if x < 16 { 240 } else { 20 };
                let idx = (y * 32 + x) * 4;
                frame1_data[idx] = v;
                frame1_data[idx + 1] = v;
                frame1_data[idx + 2] = v;
                frame1_data[idx + 3] = 255;
            }
        }
        let f1 = Arc::new(BgraFrame::new(32, 32, frame1_data));
        let h1 = compute_frame_hash(&f1);

        let mut cache = SnapshotCache::new(8);
        cache.insert(
            42,
            0,
            h1,
            CachedSnapshot {
                target_hwnd: 42,
                window_rect: ScreenRect {
                    x: 0,
                    y: 0,
                    width: 32,
                    height: 32,
                },
                offset_in_window: (0, 0),
                boxes: vec![],
                snapshot: f1.clone(),
                badge: "WinRT".to_string(),
            },
        );

        assert!(cache.lookup(42, 0, h1).is_some());
        // Different app HWND must not hit
        assert!(cache.lookup(99, 0, h1).is_none());
    }

    #[test]
    fn enhance_bgra_sharpens_edges_and_preserves_size() {
        let mut data = vec![100u8; 8 * 8 * 4];
        for y in 2..6 {
            for x in 2..6 {
                let idx = (y * 8 + x) * 4;
                data[idx] = 200;
                data[idx + 1] = 200;
                data[idx + 2] = 200;
                data[idx + 3] = 255;
            }
        }
        let frame = BgraFrame::new(8, 8, data);
        let sharp = enhance_bgra_for_ocr(&frame);
        assert_eq!(sharp.width, 8);
        assert_eq!(sharp.height, 8);
        // Edge pixel at (2, 2) has dark neighbors -> boosted above 200
        assert!(sharp.pixel_rgb(2, 2).unwrap().0 > 200);
        // Interior pixel at (3, 3) is uniform -> unchanged at 200
        assert_eq!(sharp.pixel_rgb(3, 3).unwrap().0, 200);
    }

    #[test]
    fn snapshot_cache_evicts_when_exceeding_byte_cap() {
        let frame_bytes = 32 * 32 * 4; // 4096 bytes each
        let mut cache = SnapshotCache::with_limits(16, 9000); // fits at most 2 snapshots

        for id in 1..=4isize {
            let f = Arc::new(BgraFrame::new(32, 32, vec![id as u8; frame_bytes]));
            cache.insert(
                id,
                0,
                id as u64,
                CachedSnapshot {
                    target_hwnd: id,
                    window_rect: ScreenRect {
                        x: 0,
                        y: 0,
                        width: 32,
                        height: 32,
                    },
                    offset_in_window: (0, 0),
                    boxes: vec![],
                    snapshot: f,
                    badge: "Test".to_string(),
                },
            );
        }

        let (count, bytes) = cache.stats();
        assert!(count <= 2);
        assert!(bytes <= 9000);
        assert!(cache.lookup(1, 0, 1).is_none());
        assert!(cache.lookup(4, 0, 4).is_some());
    }
}
