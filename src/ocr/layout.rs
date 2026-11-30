use crate::capture::ScreenRect;
use crate::ocr::{OcrBlock, OcrLine};

/// Returns true if the character belongs to a script that normally omits spaces between words/lines.
pub fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3040..=0x30FF // Hiragana + Katakana
            | 0x31F0..=0x31FF // Katakana Phonetic Extensions
            | 0x3400..=0x4DBF // CJK Unified Ideographs Extension A
            | 0x4E00..=0x9FFF // CJK Unified Ideographs
            | 0xF900..=0xFAFF // CJK Compatibility Ideographs
            | 0xAC00..=0xD7AF // Hangul Syllables
            | 0x1100..=0x11FF // Hangul Jamo
            | 0x3000..=0x303F // CJK Symbols & Punctuation
            | 0xFF01..=0xFF60 // Fullwidth Forms
    )
}

/// Estimates true font em size in pixels from an OCR line or word bounding-box height.
pub fn estimate_font_size_px(text: &str, line_height_px: f32) -> f32 {
    let has_cjk = text.chars().any(is_cjk_char);
    let factor = if has_cjk { 0.92 } else { 0.95 };
    (line_height_px * factor).clamp(8.0, 64.0)
}

/// Removes extraneous ASCII spaces inserted by Windows WinRT OCR between adjacent CJK characters,
/// while preserving spaces around Latin/Vietnamese words.
pub fn collapse_cjk_spaces(text: &str) -> String {
    let chars: Vec<char> = text.trim().chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(text.len());
    for (i, &ch) in chars.iter().enumerate() {
        if ch == ' ' {
            let prev = out.chars().last();
            let next = chars[i + 1..].iter().copied().find(|c| *c != ' ');
            if let (Some(p), Some(n)) = (prev, next) {
                if is_cjk_char(p) && is_cjk_char(n) {
                    continue;
                }
            }
        }
        out.push(ch);
    }
    out
}

fn join_text_lines(acc: &mut String, next: &str) {
    let next_clean = collapse_cjk_spaces(next);
    if next_clean.is_empty() {
        return;
    }
    if acc.is_empty() {
        acc.push_str(&next_clean);
        return;
    }

    let last_char = acc.chars().last();
    let first_char = next_clean.chars().next();

    if let (Some(lc), Some(fc)) = (last_char, first_char) {
        if is_cjk_char(lc) || is_cjk_char(fc) {
            acc.push_str(&next_clean);
            return;
        }
        if lc == '-' && fc.is_alphabetic() {
            acc.pop();
            acc.push_str(&next_clean);
            return;
        }
    }

    acc.push(' ');
    acc.push_str(&next_clean);
}

fn horizontal_overlap(a: &ScreenRect, b: &ScreenRect) -> i32 {
    let left = a.x.max(b.x);
    let right = a.right().min(b.right());
    (right - left).max(0)
}

fn vertical_overlap(a: &ScreenRect, b: &ScreenRect) -> i32 {
    let top = a.y.max(b.y);
    let bottom = a.bottom().min(b.bottom());
    (bottom - top).max(0)
}

fn median_f32(values: &mut [f32]) -> f32 {
    if values.is_empty() {
        return 14.0;
    }
    values.sort_by(|a, b| a.total_cmp(b));
    values[values.len() / 2]
}

/// Groups individual OCR lines into semantic paragraph blocks so translators
/// preserve end-to-end meaning instead of translating fragmented lines,
/// while preserving exact per-line font size (`median`) for accurate In-Place rendering.
pub fn group_lines_into_blocks(lines: &[OcrLine]) -> Vec<OcrBlock> {
    let mut sorted: Vec<&OcrLine> = lines
        .iter()
        .filter(|l| !l.text.trim().is_empty())
        .collect();
    if sorted.is_empty() {
        return Vec::new();
    }

    sorted.sort_by(|a, b| {
        let min_h = a.bbox.height.min(b.bbox.height).max(1) as i32;
        if (a.bbox.y - b.bbox.y).abs() <= min_h / 2 {
            a.bbox.x.cmp(&b.bbox.x)
        } else {
            a.bbox.y.cmp(&b.bbox.y).then(a.bbox.x.cmp(&b.bbox.x))
        }
    });

    struct AccBlock {
        text: String,
        bbox: ScreenRect,
        last_line: ScreenRect,
        avg_height: f32,
        line_font_sizes: Vec<f32>,
        count: usize,
    }

    let mut blocks: Vec<AccBlock> = Vec::new();

    for line in sorted {
        let lh = line.bbox.height.max(1) as f32;
        let line_font = if line.font_size_px > 0.0 {
            line.font_size_px
        } else {
            estimate_font_size_px(&line.text, lh)
        };

        let mut target_idx: Option<usize> = None;
        let mut best_dist = i32::MAX;

        for (idx, blk) in blocks.iter().enumerate() {
            let height_ratio = lh / blk.avg_height.max(1.0);
            if !(0.65..=1.55).contains(&height_ratio) {
                continue;
            }

            let avg_h = blk.avg_height.max(lh);
            let v_overlap = vertical_overlap(&blk.last_line, &line.bbox);
            let min_h = blk.last_line.height.min(line.bbox.height).max(1) as i32;

            // Case A: Same horizontal line fragment (e.g., spaced words on same baseline)
            if v_overlap >= (min_h / 2) {
                let h_gap = if line.bbox.x >= blk.last_line.right() {
                    line.bbox.x - blk.last_line.right()
                } else if blk.last_line.x >= line.bbox.right() {
                    blk.last_line.x - line.bbox.right()
                } else {
                    0
                };
                if h_gap <= (avg_h * 1.4) as i32 && h_gap < best_dist {
                    best_dist = h_gap;
                    target_idx = Some(idx);
                }
                continue;
            }

            // Case B: Tightly wrapped paragraph line directly below an existing block
            let v_gap = line.bbox.y - blk.bbox.bottom();
            if v_gap >= -(min_h / 3) && (v_gap as f32) <= avg_h * 0.85 {
                let h_overlap = horizontal_overlap(&blk.bbox, &line.bbox);
                let min_w = blk.bbox.width.min(line.bbox.width).max(1) as i32;
                let max_w = blk.bbox.width.max(line.bbox.width).max(1) as f32;
                let w_ratio = min_w as f32 / max_w;
                let left_aligned = (line.bbox.x - blk.bbox.x).abs() <= avg_h.max(16.0) as i32;

                if (h_overlap >= (min_w / 4) || (left_aligned && w_ratio >= 0.35))
                    && v_gap.abs() < best_dist
                {
                    best_dist = v_gap.abs();
                    target_idx = Some(idx);
                }
            }
        }

        if let Some(idx) = target_idx {
            let blk = &mut blocks[idx];
            join_text_lines(&mut blk.text, &line.text);
            blk.bbox = blk.bbox.union(&line.bbox);
            blk.last_line = line.bbox;
            blk.avg_height =
                (blk.avg_height * blk.count as f32 + lh) / (blk.count as f32 + 1.0);
            blk.line_font_sizes.push(line_font);
            blk.count += 1;
        } else {
            blocks.push(AccBlock {
                text: collapse_cjk_spaces(&line.text),
                bbox: line.bbox,
                last_line: line.bbox,
                avg_height: lh,
                line_font_sizes: vec![line_font],
                count: 1,
            });
        }
    }

    blocks
        .into_iter()
        .map(|mut b| OcrBlock {
            text: b.text,
            bbox: b.bbox,
            font_size_px: median_f32(&mut b.line_font_sizes),
            line_count: b.count,
        })
        .collect()
}

/// Computes normalized character similarity in [0.0, 1.0] via Levenshtein edit distance.
pub fn normalized_similarity(a: &str, b: &str) -> f32 {
    let sa: Vec<char> = a.trim().chars().collect();
    let sb: Vec<char> = b.trim().chars().collect();
    let len_a = sa.len();
    let len_b = sb.len();
    if len_a == 0 && len_b == 0 {
        return 1.0;
    }
    let max_len = len_a.max(len_b);
    if len_a == 0 || len_b == 0 {
        return 0.0;
    }

    let mut prev: Vec<usize> = (0..=len_b).collect();
    let mut curr = vec![0usize; len_b + 1];

    for (i, ca) in sa.iter().enumerate() {
        curr[0] = i + 1;
        for (j, cb) in sb.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1)
                .min(curr[j] + 1)
                .min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }

    let dist = prev[len_b];
    1.0 - (dist as f32 / max_len as f32)
}

/// Filters out minor 1-2 character OCR flicker between consecutive frames.
pub struct TextDeduper {
    similarity_threshold: f32,
    last_text: Option<String>,
}

impl TextDeduper {
    pub fn new(similarity_threshold: f32) -> Self {
        Self {
            similarity_threshold: similarity_threshold.clamp(0.5, 0.999),
            last_text: None,
        }
    }

    pub fn reset(&mut self) {
        self.last_text = None;
    }

    pub fn should_translate(&mut self, text: &str) -> bool {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return false;
        }
        if let Some(prev) = &self.last_text {
            if normalized_similarity(prev, trimmed) >= self.similarity_threshold {
                return false;
            }
        }
        self.last_text = Some(trimmed.to_string());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str, x: i32, y: i32, w: u32, h: u32) -> OcrLine {
        OcrLine {
            text: text.to_string(),
            confidence: 0.95,
            bbox: ScreenRect {
                x,
                y,
                width: w,
                height: h,
            },
            font_size_px: 0.0,
        }
    }

    #[test]
    fn collapses_cjk_spaces_while_keeping_latin_spaces() {
        assert_eq!(collapse_cjk_spaces("設 定 画 面"), "設定画面");
        assert_eq!(collapse_cjk_spaces("設 定 App Settings 文 字"), "設定 App Settings 文字");
        assert_eq!(collapse_cjk_spaces("Xin chào thế giới"), "Xin chào thế giới");
    }

    #[test]
    fn groups_japanese_wrapped_lines_without_spaces() {
        let lines = vec![
            line("明 日 の 会 議 は", 100, 100, 180, 24),
            line("午 前 十 時 か ら で す。", 100, 130, 210, 24),
        ];
        let blocks = group_lines_into_blocks(&lines);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].text, "明日の会議は午前十時からです。");
        assert_eq!(blocks[0].bbox.height, 54);
        assert_eq!(blocks[0].line_count, 2);
        // Preserves single-line font size (~22px), NOT total 54px block height
        assert!(blocks[0].font_size_px >= 20.0 && blocks[0].font_size_px <= 24.0);
    }

    #[test]
    fn groups_vietnamese_paragraph_with_spaces_and_splits_distant_columns() {
        let lines = vec![
            line("Xin chào mọi người,", 20, 40, 200, 20),
            line("hôm nay trời rất đẹp.", 20, 66, 210, 20),
            line("Menu chính", 500, 40, 110, 20),
        ];
        let blocks = group_lines_into_blocks(&lines);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].text, "Xin chào mọi người, hôm nay trời rất đẹp.");
        assert_eq!(blocks[1].text, "Menu chính");
    }

    #[test]
    fn keeps_widely_spaced_ui_rows_separate() {
        let lines = vec![
            line("File", 10, 10, 40, 16),
            line("Save Project", 10, 46, 110, 16),
        ];
        let blocks = group_lines_into_blocks(&lines);
        assert_eq!(blocks.len(), 2);
    }

    #[test]
    fn deduper_ignores_tiny_ocr_jitter() {
        let mut deduper = TextDeduper::new(0.92);
        assert!(deduper.should_translate("この世界は本当に美しいですね！"));
        assert!(!deduper.should_translate("この世界は本当に美しいですね!"));
        assert!(deduper.should_translate("次のステージへ進みましょう。"));
    }
}
