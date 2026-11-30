#[cfg(windows)]
pub mod inplace_overlay;
#[cfg(windows)]
pub mod region_hud;
#[cfg(windows)]
pub mod region_selector;
#[cfg(windows)]
pub mod renderer;

use crate::capture::ScreenRect;

#[derive(Debug, Clone, PartialEq)]
pub struct InPlaceBox {
    pub rect: ScreenRect,
    pub text: String,
    pub bg_rgb: (u8, u8, u8),
    pub fg_rgb: (u8, u8, u8),
    pub font_size_px: f32,
}

/// Adjusts bounding boxes minimally when translated English exceeds the original OCR box
/// at the extracted `font_size_px`, while leaving boxes untouched if they already fit.
pub fn expand_boxes_for_english(boxes: &mut [InPlaceBox], canvas_w: u32, canvas_h: u32) {
    if boxes.is_empty() || canvas_w == 0 || canvas_h == 0 {
        return;
    }

    let orig_rects: Vec<ScreenRect> = boxes.iter().map(|b| b.rect).collect();
    let max_x = canvas_w as i32;
    let max_y = canvas_h as i32;

    for i in 0..boxes.len() {
        let raw = orig_rects[i];
        let cx = raw.x.clamp(0, max_x.saturating_sub(4));
        let cy = raw.y.clamp(0, max_y.saturating_sub(4));
        let cw = raw.width.min((max_x - cx).max(4) as u32).max(4);
        let ch = raw.height.min((max_y - cy).max(4) as u32).max(4);
        let r = ScreenRect {
            x: cx,
            y: cy,
            width: cw,
            height: ch,
        };

        let font_px = if boxes[i].font_size_px > 0.0 {
            boxes[i].font_size_px.clamp(8.5, 48.0)
        } else {
            (r.height as f32 * 0.85).clamp(9.0, 28.0)
        };

        let char_count = boxes[i].text.chars().count().max(1) as f32;
        let max_lines = ((r.height as f32) / (font_px * 1.15)).floor().max(1.0);
        let est_total_w = char_count * font_px * 0.56 + 6.0;
        let capacity_w = (r.width as f32) * max_lines;

        // If the translated text already fits inside the original OCR box at `font_px`,
        // keep the exact OCR extraction position & dimensions (clamped safely inside canvas).
        if est_total_w <= capacity_w && (r.height as f32) >= font_px * 1.05 {
            boxes[i].rect = r;
            continue;
        }

        let needed_w = (est_total_w / max_lines).ceil() as u32;
        let max_w = (r.width.saturating_mul(2).max(r.width + 48)).min((max_x - cx).max(4) as u32);
        let target_w = needed_w.clamp(r.width, max_w.max(r.width));

        let mut new_right = (cx + target_w as i32).min(max_x);
        for (j, other) in orig_rects.iter().enumerate() {
            if i == j {
                continue;
            }
            let v_overlap = r.bottom().min(other.bottom()) - cy.max(other.y);
            if v_overlap > 2 && other.x >= r.right() {
                new_right = new_right.min((other.x - 3).max(r.right()));
            }
        }

        let min_h = (font_px * 1.2).ceil().max(16.0) as u32;
        let target_h = r.height.max(min_h);
        let mut new_bottom = (cy + target_h as i32).min(max_y);
        for (j, other) in orig_rects.iter().enumerate() {
            if i == j {
                continue;
            }
            let h_overlap = new_right.min(other.right()) - cx.max(other.x);
            if h_overlap > 2 && other.y >= r.bottom() {
                new_bottom = new_bottom.min((other.y - 2).max(r.bottom()));
            }
        }

        boxes[i].rect = ScreenRect {
            x: cx,
            y: cy,
            width: (new_right - cx).clamp(r.width as i32, (max_x - cx).max(4)) as u32,
            height: (new_bottom - cy).clamp(r.height as i32, (max_y - cy).max(4)) as u32,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_box(x: i32, y: i32, w: u32, h: u32, text: &str, font_size_px: f32) -> InPlaceBox {
        InPlaceBox {
            rect: ScreenRect {
                x,
                y,
                width: w,
                height: h,
            },
            text: text.to_string(),
            bg_rgb: (0, 0, 0),
            fg_rgb: (255, 255, 255),
            font_size_px,
        }
    }

    #[test]
    fn expands_narrow_box_without_overlapping_right_neighbor() {
        let mut boxes = vec![
            mk_box(10, 10, 32, 16, "Settings", 14.0),
            mk_box(70, 10, 60, 16, "Cancel", 14.0),
        ];
        expand_boxes_for_english(&mut boxes, 400, 200);
        assert!(boxes[0].rect.width > 32);
        assert!(boxes[0].rect.right() <= 67);
        assert!(boxes[1].rect.right() <= 400);
    }

    #[test]
    fn keeps_already_fitting_box_at_exact_ocr_coords() {
        let mut boxes = vec![mk_box(20, 30, 140, 22, "Save", 14.0)];
        expand_boxes_for_english(&mut boxes, 400, 200);
        assert_eq!(
            boxes[0].rect,
            ScreenRect {
                x: 20,
                y: 30,
                width: 140,
                height: 22
            }
        );
    }
}
