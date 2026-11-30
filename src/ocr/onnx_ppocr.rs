use std::collections::VecDeque;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::capture::{BgraFrame, ScreenRect};
use crate::ocr::{OcrBackend, OcrError, OcrLine};

#[derive(Debug, Clone)]
pub struct ModelSpec {
    pub name: &'static str,
    pub filename: &'static str,
    pub urls: &'static [&'static str],
    /// Optional lowercase hex SHA-256 checksum; if non-empty, verified strictly before activating model.
    pub sha256: &'static str,
}

/// Default lightweight PP-OCRv4 mobile ONNX model specs (multilingual CJK + Latin/Vietnamese).
pub fn default_ppocr_specs() -> [ModelSpec; 3] {
    [
        ModelSpec {
            name: "PP-OCRv4 Detection",
            filename: "ch_PP-OCRv4_det_infer.onnx",
            urls: &[
                "https://huggingface.co/SWHL/RapidOCR/resolve/main/PP-OCRv4/ch_PP-OCRv4_det_infer.onnx",
                "https://hf-mirror.com/SWHL/RapidOCR/resolve/main/PP-OCRv4/ch_PP-OCRv4_det_infer.onnx",
            ],
            sha256: "",
        },
        ModelSpec {
            name: "PP-OCRv4 Recognition",
            filename: "ch_PP-OCRv4_rec_infer.onnx",
            urls: &[
                "https://huggingface.co/SWHL/RapidOCR/resolve/main/PP-OCRv4/ch_PP-OCRv4_rec_infer.onnx",
                "https://hf-mirror.com/SWHL/RapidOCR/resolve/main/PP-OCRv4/ch_PP-OCRv4_rec_infer.onnx",
            ],
            sha256: "",
        },
        ModelSpec {
            name: "PP-OCR Keys Dictionary",
            filename: "ppocr_keys_v1.txt",
            urls: &[
                "https://raw.githubusercontent.com/PaddlePaddle/PaddleOCR/main/ppocr/utils/ppocr_keys_v1.txt",
                "https://cdn.jsdelivr.net/gh/PaddlePaddle/PaddleOCR@main/ppocr/utils/ppocr_keys_v1.txt",
            ],
            sha256: "",
        },
    ]
}

pub fn compute_sha256(path: &Path) -> Result<String, OcrError> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 16384];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

pub fn verify_sha256(path: &Path, expected_hex: &str) -> Result<bool, OcrError> {
    let expected = expected_hex.trim().to_ascii_lowercase();
    if expected.is_empty() {
        return Ok(true);
    }
    let actual = compute_sha256(path)?;
    Ok(actual == expected)
}

pub async fn download_model_with_sha256(
    client: &reqwest::Client,
    spec: &ModelSpec,
    dest_dir: &Path,
) -> Result<PathBuf, OcrError> {
    std::fs::create_dir_all(dest_dir)?;
    let final_path = dest_dir.join(spec.filename);
    if final_path.exists() && verify_sha256(&final_path, spec.sha256)? {
        return Ok(final_path);
    }

    let tmp_path = dest_dir.join(format!("{}.part", spec.filename));
    let mut last_err: Option<OcrError> = None;
    let mut downloaded = false;

    for url in spec.urls {
        let _ = std::fs::remove_file(&tmp_path);
        match download_to_path(client, url, &tmp_path).await {
            Ok(()) => {
                downloaded = true;
                break;
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp_path);
                last_err = Some(e);
            }
        }
    }

    if !downloaded {
        return Err(last_err.unwrap_or_else(|| {
            OcrError::Inference(format!("No download URLs configured for {}", spec.filename))
        }));
    }

    if !spec.sha256.trim().is_empty() {
        let actual = compute_sha256(&tmp_path)?;
        let expected = spec.sha256.trim().to_ascii_lowercase();
        if actual != expected {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(OcrError::ChecksumMismatch {
                file: spec.filename.to_string(),
                expected,
                actual,
            });
        }
    }

    if final_path.exists() {
        let _ = std::fs::remove_file(&final_path);
    }
    std::fs::rename(&tmp_path, &final_path)?;
    Ok(final_path)
}

async fn download_to_path(
    client: &reqwest::Client,
    url: &str,
    tmp_path: &Path,
) -> Result<(), OcrError> {
    let mut resp = client.get(url).send().await?.error_for_status()?;
    let mut file = File::create(tmp_path)?;
    while let Some(chunk) = resp.chunk().await? {
        file.write_all(&chunk)?;
    }
    file.flush()?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct DetInput {
    pub data: Vec<f32>,
    pub width: usize,
    pub height: usize,
    pub scale_x: f32,
    pub scale_y: f32,
}

/// Resizes an input BGRA frame so its longest edge is <= `max_side` and both dimensions
/// are multiples of 32, producing normalized CHW RGB float tensor data for PP-OCR detection.
pub fn preprocess_det(frame: &BgraFrame, max_side: u32) -> DetInput {
    let src_w = frame.width.max(1) as f32;
    let src_h = frame.height.max(1) as f32;
    let ratio = if src_w.max(src_h) > max_side as f32 {
        max_side as f32 / src_w.max(src_h)
    } else {
        1.0
    };

    let dst_w = (((src_w * ratio).round() as usize + 31) / 32 * 32).max(32);
    let dst_h = (((src_h * ratio).round() as usize + 31) / 32 * 32).max(32);

    let scale_x = src_w / dst_w as f32;
    let scale_y = src_h / dst_h as f32;

    let plane = dst_w * dst_h;
    let mut data = vec![0.0f32; 3 * plane];
    let mean = [0.485f32, 0.456f32, 0.406f32];
    let std = [0.229f32, 0.224f32, 0.225f32];

    for y in 0..dst_h {
        let sy = ((y as f32 * scale_y) as u32).min(frame.height.saturating_sub(1));
        for x in 0..dst_w {
            let sx = ((x as f32 * scale_x) as u32).min(frame.width.saturating_sub(1));
            let (r, g, b) = frame.pixel_rgb(sx, sy).unwrap_or((0, 0, 0));
            let idx = y * dst_w + x;
            data[idx] = (r as f32 / 255.0 - mean[0]) / std[0];
            data[plane + idx] = (g as f32 / 255.0 - mean[1]) / std[1];
            data[2 * plane + idx] = (b as f32 / 255.0 - mean[2]) / std[2];
        }
    }

    DetInput {
        data,
        width: dst_w,
        height: dst_h,
        scale_x,
        scale_y,
    }
}

/// Extracts dilated text bounding boxes from a PP-OCR DBNet probability map using
/// iterative BFS connected components.
pub fn extract_boxes_from_prob_map(
    prob_map: &[f32],
    width: usize,
    height: usize,
    thresh: f32,
    box_thresh: f32,
    unclip_ratio: f32,
) -> Vec<ScreenRect> {
    if width == 0 || height == 0 || prob_map.len() < width * height {
        return Vec::new();
    }

    let mut visited = vec![false; width * height];
    let mut queue = VecDeque::new();
    let mut boxes = Vec::new();

    for sy in 0..height {
        for sx in 0..width {
            let start = sy * width + sx;
            if visited[start] || prob_map[start] < thresh {
                continue;
            }
            visited[start] = true;
            queue.push_back((sx, sy));

            let mut min_x = sx;
            let mut max_x = sx;
            let mut min_y = sy;
            let mut max_y = sy;
            let mut prob_sum = 0.0f32;
            let mut count = 0usize;

            while let Some((cx, cy)) = queue.pop_front() {
                let idx = cy * width + cx;
                prob_sum += prob_map[idx];
                count += 1;
                min_x = min_x.min(cx);
                max_x = max_x.max(cx);
                min_y = min_y.min(cy);
                max_y = max_y.max(cy);

                let neighbors = [
                    (cx.wrapping_sub(1), cy),
                    (cx + 1, cy),
                    (cx, cy.wrapping_sub(1)),
                    (cx, cy + 1),
                ];
                for (nx, ny) in neighbors {
                    if nx < width && ny < height {
                        let nidx = ny * width + nx;
                        if !visited[nidx] && prob_map[nidx] >= thresh {
                            visited[nidx] = true;
                            queue.push_back((nx, ny));
                        }
                    }
                }
            }

            if count < 4 {
                continue;
            }
            let mean_prob = prob_sum / count as f32;
            if mean_prob < box_thresh {
                continue;
            }

            let bw = (max_x - min_x + 1) as f32;
            let bh = (max_y - min_y + 1) as f32;
            let pad = ((bw * bh) * unclip_ratio / (2.0 * (bw + bh))).max(1.0);

            let x0 = ((min_x as f32 - pad).floor().max(0.0)) as i32;
            let y0 = ((min_y as f32 - pad).floor().max(0.0)) as i32;
            let x1 = ((max_x as f32 + 1.0 + pad).ceil().min(width as f32)) as i32;
            let y1 = ((max_y as f32 + 1.0 + pad).ceil().min(height as f32)) as i32;

            let rect = ScreenRect {
                x: x0,
                y: y0,
                width: (x1 - x0).max(1) as u32,
                height: (y1 - y0).max(1) as u32,
            };
            if rect.width >= 3 && rect.height >= 3 {
                boxes.push(rect);
            }
        }
    }

    boxes
}

/// Decodes CTC recognition logits `[timesteps, vocab_size]` via greedy argmax,
/// collapsing repeated adjacent tokens and ignoring blank index `0`.
pub fn ctc_greedy_decode(
    logits: &[f32],
    timesteps: usize,
    vocab_size: usize,
    dict: &[String],
) -> (String, f32) {
    if timesteps == 0 || vocab_size == 0 || logits.len() < timesteps * vocab_size {
        return (String::new(), 0.0);
    }

    let mut out = String::new();
    let mut prev_idx = 0usize;
    let mut conf_sum = 0.0f32;
    let mut conf_count = 0usize;

    for t in 0..timesteps {
        let row = &logits[t * vocab_size..(t + 1) * vocab_size];
        let mut best_idx = 0usize;
        let mut best_val = f32::NEG_INFINITY;
        for (i, &v) in row.iter().enumerate() {
            if v > best_val {
                best_val = v;
                best_idx = i;
            }
        }

        if best_idx != 0 && best_idx != prev_idx {
            if let Some(ch) = dict.get(best_idx - 1) {
                out.push_str(ch);
                conf_sum += best_val.clamp(0.0, 1.0);
                conf_count += 1;
            }
        }
        prev_idx = best_idx;
    }

    let avg_conf = if conf_count > 0 {
        conf_sum / conf_count as f32
    } else {
        0.0
    };
    (out, avg_conf)
}

#[cfg(feature = "onnx-ocr")]
pub struct OnnxPpOcrBackend {
    det: std::sync::Mutex<ort::session::Session>,
    rec: std::sync::Mutex<ort::session::Session>,
    dict: Vec<String>,
}

#[cfg(feature = "onnx-ocr")]
impl OnnxPpOcrBackend {
    pub fn load(models_dir: &Path) -> Result<Self, OcrError> {
        let specs = default_ppocr_specs();
        let det_path = models_dir.join(specs[0].filename);
        let rec_path = models_dir.join(specs[1].filename);
        let dict_path = models_dir.join(specs[2].filename);

        for p in [&det_path, &rec_path, &dict_path] {
            if !p.exists() {
                return Err(OcrError::ModelMissing(p.display().to_string()));
            }
            let size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
            if size == 0 {
                return Err(OcrError::ModelMissing(format!(
                    "{} (empty file)",
                    p.display()
                )));
            }
        }

        let dict_raw = std::fs::read_to_string(&dict_path)?;
        let mut dict: Vec<String> = dict_raw.lines().map(|l| l.to_string()).collect();
        dict.push(" ".to_string());

        let det = ort::session::Session::builder()
            .map_err(|e| OcrError::Inference(e.to_string()))?
            .with_intra_threads(2)
            .map_err(|e| OcrError::Inference(e.to_string()))?
            .commit_from_file(&det_path)
            .map_err(|e| OcrError::Inference(e.to_string()))?;

        let rec = ort::session::Session::builder()
            .map_err(|e| OcrError::Inference(e.to_string()))?
            .with_intra_threads(2)
            .map_err(|e| OcrError::Inference(e.to_string()))?
            .commit_from_file(&rec_path)
            .map_err(|e| OcrError::Inference(e.to_string()))?;

        Ok(Self {
            det: std::sync::Mutex::new(det),
            rec: std::sync::Mutex::new(rec),
            dict,
        })
    }
}

#[cfg(feature = "onnx-ocr")]
impl OcrBackend for OnnxPpOcrBackend {
    fn name(&self) -> &'static str {
        "ONNX-PPOCR"
    }

    fn recognize(&self, frame: &BgraFrame) -> Result<Vec<OcrLine>, OcrError> {
        let det_in = preprocess_det(frame, 960);
        let det_tensor = ort::value::Tensor::from_array((
            [1usize, 3, det_in.height, det_in.width],
            det_in.data.clone(),
        ))
        .map_err(|e| OcrError::Inference(e.to_string()))?;

        let prob_map: Vec<f32> = {
            let mut det_guard = self
                .det
                .lock()
                .map_err(|_| OcrError::Inference("Det session lock poisoned".to_string()))?;
            let outputs = det_guard
                .run(ort::inputs![det_tensor])
                .map_err(|e| OcrError::Inference(e.to_string()))?;
            let (_shape, slice) = outputs[0]
                .try_extract_tensor::<f32>()
                .map_err(|e| OcrError::Inference(e.to_string()))?;
            slice.to_vec()
        };

        let det_boxes = extract_boxes_from_prob_map(
            &prob_map,
            det_in.width,
            det_in.height,
            0.3,
            0.55,
            1.6,
        );

        let mut lines = Vec::new();
        for box_det in det_boxes {
            let orig_x = ((box_det.x as f32) * det_in.scale_x)
                .floor()
                .clamp(0.0, frame.width as f32) as i32;
            let orig_y = ((box_det.y as f32) * det_in.scale_y)
                .floor()
                .clamp(0.0, frame.height as f32) as i32;
            let orig_w = ((box_det.width as f32) * det_in.scale_x)
                .ceil()
                .max(1.0) as u32;
            let orig_h = ((box_det.height as f32) * det_in.scale_y)
                .ceil()
                .max(1.0) as u32;

            let orig_box = ScreenRect {
                x: orig_x,
                y: orig_y,
                width: orig_w.min(frame.width.saturating_sub(orig_x as u32)),
                height: orig_h.min(frame.height.saturating_sub(orig_y as u32)),
            };
            if orig_box.width < 4 || orig_box.height < 4 {
                continue;
            }

            let rec_h = 48usize;
            let rec_w = (((orig_box.width as f32 / orig_box.height as f32) * rec_h as f32)
                .ceil() as usize)
                .clamp(16, 640);
            let plane = rec_h * rec_w;
            let mut rec_data = vec![0.0f32; 3 * plane];
            for y in 0..rec_h {
                let sy = orig_box.y as u32
                    + ((y as f32 / rec_h as f32) * orig_box.height as f32) as u32;
                for x in 0..rec_w {
                    let sx = orig_box.x as u32
                        + ((x as f32 / rec_w as f32) * orig_box.width as f32) as u32;
                    let (r, g, b) = frame.pixel_rgb(sx, sy).unwrap_or((0, 0, 0));
                    let idx = y * rec_w + x;
                    rec_data[idx] = (r as f32 / 255.0 - 0.5) / 0.5;
                    rec_data[plane + idx] = (g as f32 / 255.0 - 0.5) / 0.5;
                    rec_data[2 * plane + idx] = (b as f32 / 255.0 - 0.5) / 0.5;
                }
            }

            let rec_tensor = ort::value::Tensor::from_array(([1usize, 3, rec_h, rec_w], rec_data))
                .map_err(|e| OcrError::Inference(e.to_string()))?;
            let (timesteps, vocab_size, logits) = {
                let mut rec_guard = self
                    .rec
                    .lock()
                    .map_err(|_| OcrError::Inference("Rec session lock poisoned".to_string()))?;
                let outputs = rec_guard
                    .run(ort::inputs![rec_tensor])
                    .map_err(|e| OcrError::Inference(e.to_string()))?;
                let (shape, slice) = outputs[0]
                    .try_extract_tensor::<f32>()
                    .map_err(|e| OcrError::Inference(e.to_string()))?;
                let t = shape.get(1).copied().unwrap_or(0) as usize;
                let v = shape.get(2).copied().unwrap_or(0) as usize;
                (t, v, slice.to_vec())
            };

            let (text, confidence) = ctc_greedy_decode(&logits, timesteps, vocab_size, &self.dict);
            if !text.trim().is_empty() && confidence >= 0.35 {
                let font_size_px =
                    crate::ocr::layout::estimate_font_size_px(&text, orig_box.height as f32 * 0.88);
                lines.push(OcrLine {
                    text,
                    confidence,
                    bbox: orig_box,
                    font_size_px,
                });
            }
        }

        Ok(lines)
    }
}

#[cfg(not(feature = "onnx-ocr"))]
pub struct OnnxPpOcrBackend;

#[cfg(not(feature = "onnx-ocr"))]
impl OnnxPpOcrBackend {
    pub fn load(_models_dir: &Path) -> Result<Self, OcrError> {
        Err(OcrError::NotAvailable(
            "ONNX PP-OCR feature is not enabled in this build. Build with `--features onnx-ocr` (with onnxruntime.dll) or use Windows Native WinRT OCR.".to_string(),
        ))
    }
}

#[cfg(not(feature = "onnx-ocr"))]
impl OcrBackend for OnnxPpOcrBackend {
    fn name(&self) -> &'static str {
        "ONNX-PPOCR (disabled)"
    }

    fn recognize(&self, _frame: &BgraFrame) -> Result<Vec<OcrLine>, OcrError> {
        Err(OcrError::NotAvailable(
            "ONNX PP-OCR feature is disabled".to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preprocess_det_aligns_to_32() {
        let frame = BgraFrame::new(100, 50, vec![128u8; 100 * 50 * 4]);
        let det = preprocess_det(&frame, 960);
        assert_eq!(det.width % 32, 0);
        assert_eq!(det.height % 32, 0);
        assert_eq!(det.data.len(), 3 * det.width * det.height);
    }

    #[test]
    fn extract_boxes_detects_active_region() {
        let w = 64usize;
        let h = 32usize;
        let mut prob = vec![0.0f32; w * h];
        for y in 8..16 {
            for x in 12..40 {
                prob[y * w + x] = 0.9;
            }
        }
        let boxes = extract_boxes_from_prob_map(&prob, w, h, 0.3, 0.5, 1.5);
        assert_eq!(boxes.len(), 1);
        assert!(boxes[0].x <= 12);
        assert!(boxes[0].y <= 8);
        assert!(boxes[0].right() >= 40);
        assert!(boxes[0].bottom() >= 16);
    }

    #[test]
    fn ctc_decode_collapses_repeats_and_blanks() {
        let dict = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        // vocab_size = 4 (0 = blank, 1 = 'a', 2 = 'b', 3 = 'c')
        // sequence: 1, 1, 0, 2, 3, 3 -> "abc"
        let seq = [1usize, 1, 0, 2, 3, 3];
        let mut logits = vec![0.0f32; seq.len() * 4];
        for (t, &idx) in seq.iter().enumerate() {
            logits[t * 4 + idx] = 0.95;
        }
        let (text, conf) = ctc_greedy_decode(&logits, seq.len(), 4, &dict);
        assert_eq!(text, "abc");
        assert!(conf > 0.9);
    }

    #[test]
    fn sha256_verification_works() {
        let tmp = std::env::temp_dir().join("alt_sha256_test.bin");
        std::fs::write(&tmp, b"hello onnx").expect("write");
        let digest = compute_sha256(&tmp).expect("hash");
        assert!(verify_sha256(&tmp, &digest).expect("verify ok"));
        assert!(!verify_sha256(&tmp, "00000000").expect("verify mismatch"));
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn default_specs_have_valid_https_urls_and_fallbacks() {
        let specs = default_ppocr_specs();
        assert_eq!(specs.len(), 3);
        for spec in &specs {
            assert!(spec.urls.len() >= 2, "missing mirror for {}", spec.filename);
            for url in spec.urls {
                assert!(url.starts_with("https://"), "non-HTTPS url: {url}");
                assert!(
                    !url.contains("PP-OCRv4/ppocr_keys_v1.txt"),
                    "broken 404 path found: {url}"
                );
            }
        }
    }
}
