#[cfg(windows)]
pub mod inplace_overlay;
#[cfg(windows)]
pub mod region_hud;
#[cfg(windows)]
pub mod region_selector;
#[cfg(windows)]
pub mod renderer;

use crate::capture::ScreenRect;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InPlaceBox {
    pub rect: ScreenRect,
    pub text: String,
    pub bg_rgb: (u8, u8, u8),
    pub fg_rgb: (u8, u8, u8),
}

/// Expands narrow/short bounding boxes (common for dense CJK text) so translated English
/// fits cleanly without clipping, while avoiding collisions with neighboring boxes.
pub fn expand_boxes_for_english(boxes: &mut [InPlaceBox], canvas_w: u32, canvas_h: u32) {
    if boxes.is_empty() || canvas_w == 0 || canvas_h == 0 {
        return;
    }

    let orig_rects: Vec<ScreenRect> = boxes.iter().map(|b| b.rect).collect();
    let max_x = canvas_w as i32;
    let max_y = canvas_h as i32;

    for i in 0..boxes.len() {
        let r = orig_rects[i];
        let char_count = boxes[i].text.chars().count().max(1) as u32;
        // Estimate minimum readable width for English text at ~6.5px/char (up to 1.85x original width)
        let desired_w = (r.width as f32 * 1.85)
            .max((char_count as f32 * 6.2).min(r.width as f32 * 2.2))
            .ceil() as u32;
        let max_w = (r.width.saturating_mul(2).max(r.width + 64)).min(canvas_w);
        let target_w = desired_w.clamp(r.width, max_w);

        let mut new_right = (r.x + target_w as i32).min(max_x);
        // Do not expand horizontally into a neighbor on the same vertical band.
        for (j, other) in orig_rects.iter().enumerate() {
            if i == j {
                continue;
            }
            let v_overlap = r.bottom().min(other.bottom()) - r.y.max(other.y);
            if v_overlap > 2 && other.x >= r.right() {
                new_right = new_right.min((other.x - 4).max(r.right()));
            }
        }

        let target_h = r.height.max(20);
        let mut new_bottom = (r.y + target_h as i32).min(max_y);
        for (j, other) in orig_rects.iter().enumerate() {
            if i == j {
                continue;
            }
            let h_overlap = new_right.min(other.right()) - r.x.max(other.x);
            if h_overlap > 2 && other.y >= r.bottom() {
                new_bottom = new_bottom.min((other.y - 2).max(r.bottom()));
            }
        }

        boxes[i].rect = ScreenRect {
            x: r.x.clamp(0, max_x.saturating_sub(8)),
            y: r.y.clamp(0, max_y.saturating_sub(8)),
            width: (new_right - r.x).max(r.width as i32) as u32,
            height: (new_bottom - r.y).max(r.height as i32) as u32,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_box(x: i32, y: i32, w: u32, h: u32, text: &str) -> InPlaceBox {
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
        }
    }

    #[test]
    fn expands_box_without_overlapping_right_neighbor() {
        let mut boxes = vec![
            mk_box(10, 10, 40, 16, "Settings"),
            mk_box(70, 10, 60, 16, "Cancel"),
        ];
        expand_boxes_for_english(&mut boxes, 400, 200);
        assert!(boxes[0].rect.width > 40);
        assert!(boxes[0].rect.right() <= 66);
        assert!(boxes[0].rect.height >= 20);
        assert!(boxes[1].rect.right() <= 400);
    }
}
