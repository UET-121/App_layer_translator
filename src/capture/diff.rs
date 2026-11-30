use std::time::{Duration, Instant};

use crate::capture::BgraFrame;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeDecision {
    /// First frame seen; caller can run initial OCR immediately.
    InitialFrame,
    /// No meaningful pixel difference detected; skip OCR to save CPU.
    Unchanged,
    /// Pixels are changing; waiting for the debounce window to settle.
    Settling,
    /// Changes have settled over the debounce period; ready for OCR.
    ReadyToOcr,
}

#[derive(Debug, Clone)]
struct GrayGrid {
    width: usize,
    height: usize,
    luma: Vec<u8>,
}

impl GrayGrid {
    fn from_bgra(frame: &BgraFrame, max_w: usize, max_h: usize) -> Option<Self> {
        if frame.width == 0 || frame.height == 0 {
            return None;
        }
        let fw = frame.width as usize;
        let fh = frame.height as usize;
        if frame.data.len() < fw * fh * 4 {
            return None;
        }

        let gw = fw.min(max_w).max(1);
        let gh = fh.min(max_h).max(1);
        let mut luma = Vec::with_capacity(gw * gh);

        for gy in 0..gh {
            let sy = (gy * fh) / gh;
            let row_offset = sy * fw * 4;
            for gx in 0..gw {
                let sx = (gx * fw) / gw;
                let idx = row_offset + sx * 4;
                let b = frame.data[idx] as u32;
                let g = frame.data[idx + 1] as u32;
                let r = frame.data[idx + 2] as u32;
                // Integer BT.601 luma approximation: (77*R + 150*G + 29*B) >> 8
                let y = ((77 * r + 150 * g + 29 * b) >> 8) as u8;
                luma.push(y);
            }
        }

        Some(Self {
            width: gw,
            height: gh,
            luma,
        })
    }

    /// Computes the maximum 8x8-block mean absolute difference and global mean difference.
    /// Block-level max ensures localized subtitle updates inside a large capture region
    /// still trigger cleanly without raising false positives on tiny 1-pixel noise.
    fn diff_score(&self, other: &Self) -> f32 {
        if self.width != other.width || self.height != other.height || self.luma.is_empty() {
            return 255.0;
        }

        let block_w = (self.width / 8).max(1);
        let block_h = (self.height / 8).max(1);

        let mut max_block_mad = 0.0f32;
        let mut global_sum = 0u64;

        let mut by = 0;
        while by < self.height {
            let y_end = (by + block_h).min(self.height);
            let mut bx = 0;
            while bx < self.width {
                let x_end = (bx + block_w).min(self.width);
                let mut block_sum = 0u64;
                let mut count = 0u64;
                for y in by..y_end {
                    let row = y * self.width;
                    for x in bx..x_end {
                        let a = self.luma[row + x] as i32;
                        let b = other.luma[row + x] as i32;
                        block_sum += (a - b).abs() as u64;
                        count += 1;
                    }
                }
                if count > 0 {
                    let mad = block_sum as f32 / count as f32;
                    if mad > max_block_mad {
                        max_block_mad = mad;
                    }
                }
                bx += block_w;
            }
            by += block_h;
        }

        for (a, b) in self.luma.iter().zip(other.luma.iter()) {
            global_sum += (*a as i32 - *b as i32).abs() as u64;
        }
        let global_mad = global_sum as f32 / self.luma.len() as f32;

        // Blend global and local block difference so both localized text and full-page flips work.
        max_block_mad.max(global_mad * 2.0)
    }
}

#[derive(Debug)]
enum GateState {
    Empty,
    Stable {
        committed: GrayGrid,
    },
    Settling {
        committed: GrayGrid,
        candidate: GrayGrid,
        changed_at: Instant,
    },
}

pub struct ChangeGate {
    threshold: f32,
    debounce: Duration,
    state: GateState,
}

impl ChangeGate {
    pub fn new(threshold: f32, debounce: Duration) -> Self {
        Self {
            threshold: threshold.max(0.5),
            debounce,
            state: GateState::Empty,
        }
    }

    pub fn update_settings(&mut self, threshold: f32, debounce: Duration) {
        self.threshold = threshold.max(0.5);
        self.debounce = debounce;
    }

    pub fn reset(&mut self) {
        self.state = GateState::Empty;
    }

    pub fn evaluate(&mut self, frame: &BgraFrame, now: Instant) -> ChangeDecision {
        let Some(grid) = GrayGrid::from_bgra(frame, 160, 90) else {
            return ChangeDecision::Unchanged;
        };

        let current_state = std::mem::replace(&mut self.state, GateState::Empty);
        match current_state {
            GateState::Empty => {
                self.state = GateState::Stable { committed: grid };
                ChangeDecision::InitialFrame
            }
            GateState::Stable { committed } => {
                if grid.diff_score(&committed) >= self.threshold {
                    self.state = GateState::Settling {
                        committed,
                        candidate: grid,
                        changed_at: now,
                    };
                    ChangeDecision::Settling
                } else {
                    self.state = GateState::Stable { committed };
                    ChangeDecision::Unchanged
                }
            }
            GateState::Settling {
                committed,
                candidate,
                changed_at,
            } => {
                // If pixels reverted back to the already-committed frame, cancel settling.
                if grid.diff_score(&committed) < self.threshold {
                    self.state = GateState::Stable { committed };
                    return ChangeDecision::Unchanged;
                }

                // If pixels are still mutating relative to candidate, reset debounce timer.
                if grid.diff_score(&candidate) >= self.threshold * 0.6 {
                    self.state = GateState::Settling {
                        committed,
                        candidate: grid,
                        changed_at: now,
                    };
                    return ChangeDecision::Settling;
                }

                // Candidate stayed stable across the debounce interval -> trigger OCR.
                if now.saturating_duration_since(changed_at) >= self.debounce {
                    self.state = GateState::Stable { committed: grid };
                    ChangeDecision::ReadyToOcr
                } else {
                    self.state = GateState::Settling {
                        committed,
                        candidate,
                        changed_at,
                    };
                    ChangeDecision::Settling
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_frame(w: u32, h: u32, r: u8, g: u8, b: u8) -> BgraFrame {
        let mut data = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            data.extend_from_slice(&[b, g, r, 255]);
        }
        BgraFrame::new(w, h, data)
    }

    fn frame_with_patch(w: u32, h: u32, patch_luma: u8) -> BgraFrame {
        let mut frame = solid_frame(w, h, 20, 20, 20);
        for y in 10..26 {
            for x in 10..42 {
                let idx = ((y * w + x) * 4) as usize;
                frame.data[idx] = patch_luma;
                frame.data[idx + 1] = patch_luma;
                frame.data[idx + 2] = patch_luma;
            }
        }
        frame
    }

    #[test]
    fn change_gate_lifecycle_and_debounce() {
        let mut gate = ChangeGate::new(4.5, Duration::from_millis(180));
        let t0 = Instant::now();

        let f_base = solid_frame(160, 90, 20, 20, 20);
        assert_eq!(gate.evaluate(&f_base, t0), ChangeDecision::InitialFrame);
        assert_eq!(
            gate.evaluate(&f_base, t0 + Duration::from_millis(50)),
            ChangeDecision::Unchanged
        );

        // Localized subtitle patch appears -> enters Settling
        let f_sub1 = frame_with_patch(160, 90, 220);
        assert_eq!(
            gate.evaluate(&f_sub1, t0 + Duration::from_millis(100)),
            ChangeDecision::Settling
        );

        // Still changing (e.g. typing animation) -> stays Settling and resets timer
        let f_sub2 = frame_with_patch(160, 90, 120);
        assert_eq!(
            gate.evaluate(&f_sub2, t0 + Duration::from_millis(200)),
            ChangeDecision::Settling
        );

        // Same frame before 180ms has elapsed since t0+200 -> still Settling
        assert_eq!(
            gate.evaluate(&f_sub2, t0 + Duration::from_millis(320)),
            ChangeDecision::Settling
        );

        // Same frame after debounce elapsed -> ReadyToOcr
        assert_eq!(
            gate.evaluate(&f_sub2, t0 + Duration::from_millis(390)),
            ChangeDecision::ReadyToOcr
        );

        // Subsequent identical frame -> Unchanged
        assert_eq!(
            gate.evaluate(&f_sub2, t0 + Duration::from_millis(500)),
            ChangeDecision::Unchanged
        );
    }
}
