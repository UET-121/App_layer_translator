use windows::core::HSTRING;
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Security::Cryptography::CryptographicBuffer;

use crate::capture::{enhance_bgra_for_ocr, scale_bgra_bilinear, BgraFrame, ScreenRect};
use crate::ocr::layout::estimate_font_size_px;
use crate::ocr::{OcrBackend, OcrError, OcrLine};

pub struct WinRtOcrBackend {
    engines: Vec<(String, OcrEngine)>,
    max_dim: u32,
}

impl WinRtOcrBackend {
    pub fn available_languages() -> Vec<(String, String)> {
        let Ok(langs) = OcrEngine::AvailableRecognizerLanguages() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if let Ok(size) = langs.Size() {
            for i in 0..size {
                if let Ok(lang) = langs.GetAt(i) {
                    let tag = lang
                        .LanguageTag()
                        .map(|s| s.to_string())
                        .unwrap_or_default();
                    let name = lang
                        .DisplayName()
                        .map(|s| s.to_string())
                        .unwrap_or_else(|_| tag.clone());
                    if !tag.is_empty() {
                        out.push((tag, name));
                    }
                }
            }
        }
        out
    }

    pub fn new(language_tag: &str) -> Result<Self, OcrError> {
        let max_dim = OcrEngine::MaxImageDimension().unwrap_or(2600).max(512);
        let tag = language_tag.trim();
        let mut engines: Vec<(String, OcrEngine)> = Vec::new();

        if tag.is_empty() || tag.eq_ignore_ascii_case("auto") {
            let available = Self::available_languages();
            // Prioritize non-English OCR language packs first (CJK, Vietnamese, etc.) so
            // foreign UI text isn't misread as ASCII/English, then include user profile default.
            let mut ordered: Vec<String> = available
                .iter()
                .map(|(t, _)| t.clone())
                .filter(|t| !t.to_ascii_lowercase().starts_with("en"))
                .collect();
            for (t, _) in &available {
                if t.to_ascii_lowercase().starts_with("en") {
                    ordered.push(t.clone());
                }
            }

            for lang_tag in ordered.into_iter().take(2) {
                if let Ok(lang) = Language::CreateLanguage(&HSTRING::from(&lang_tag)) {
                    if let Ok(engine) = OcrEngine::TryCreateFromLanguage(&lang) {
                        engines.push((lang_tag, engine));
                    }
                }
            }

            if engines.is_empty() {
                let engine = OcrEngine::TryCreateFromUserProfileLanguages().map_err(|e| {
                    OcrError::Win32(format!(
                        "TryCreateFromUserProfileLanguages failed (ensure a Windows OCR language pack is installed): {e}"
                    ))
                })?;
                engines.push(("profile".to_string(), engine));
            }
        } else {
            let lang = Language::CreateLanguage(&HSTRING::from(tag))
                .map_err(|e| OcrError::Win32(format!("Invalid language tag '{tag}': {e}")))?;
            let engine = OcrEngine::TryCreateFromLanguage(&lang).map_err(|e| {
                OcrError::Win32(format!(
                    "Language '{tag}' OCR pack not installed on Windows: {e}"
                ))
            })?;
            engines.push((tag.to_string(), engine));
        }

        Ok(Self { engines, max_dim })
    }

    fn recognize_with_engine(
        engine: &OcrEngine,
        bitmap: &SoftwareBitmap,
        scale_back: f32,
    ) -> Result<Vec<OcrLine>, OcrError> {
        let async_op = engine
            .RecognizeAsync(bitmap)
            .map_err(|e| OcrError::Win32(format!("RecognizeAsync failed: {e}")))?;
        let ocr_result = async_op
            .get()
            .map_err(|e| OcrError::Win32(format!("RecognizeAsync.get() failed: {e}")))?;

        let lines = ocr_result
            .Lines()
            .map_err(|e| OcrError::Win32(format!("Lines() failed: {e}")))?;
        let count = lines.Size().unwrap_or(0);
        let mut out = Vec::with_capacity(count as usize);

        for i in 0..count {
            let Ok(line) = lines.GetAt(i) else { continue };
            let text = line.Text().map(|s| s.to_string()).unwrap_or_default();
            if text.trim().is_empty() {
                continue;
            }

            let mut bbox: Option<ScreenRect> = None;
            let mut word_heights: Vec<f32> = Vec::new();
            if let Ok(words) = line.Words() {
                let wcount = words.Size().unwrap_or(0);
                for j in 0..wcount {
                    if let Ok(word) = words.GetAt(j) {
                        if let Ok(r) = word.BoundingRect() {
                            let h_px = (r.Height * scale_back).max(1.0);
                            word_heights.push(h_px);
                            let rect = ScreenRect {
                                x: (r.X * scale_back).floor().max(0.0) as i32,
                                y: (r.Y * scale_back).floor().max(0.0) as i32,
                                width: (r.Width * scale_back).ceil().max(1.0) as u32,
                                height: h_px.ceil() as u32,
                            };
                            bbox = Some(match bbox {
                                Some(prev) => prev.union(&rect),
                                None => rect,
                            });
                        }
                    }
                }
            }

            if let Some(bbox) = bbox {
                let ref_height = if word_heights.is_empty() {
                    bbox.height as f32
                } else {
                    word_heights.sort_by(|a, b| a.total_cmp(b));
                    word_heights[word_heights.len() / 2]
                };
                let font_size_px = estimate_font_size_px(&text, ref_height);
                out.push(OcrLine {
                    text,
                    confidence: 1.0,
                    bbox,
                    font_size_px,
                });
            }
        }

        Ok(out)
    }
}

fn script_richness_score(text: &str) -> usize {
    let mut score = 0usize;
    for ch in text.chars() {
        if !ch.is_ascii() && ch.is_alphabetic() {
            score += 4;
        } else if ch.is_alphanumeric() {
            score += 1;
        }
    }
    score
}

fn rect_iou(a: &ScreenRect, b: &ScreenRect) -> f32 {
    let Some(inter) = a.intersect(b) else {
        return 0.0;
    };
    let inter_area = inter.width as f32 * inter.height as f32;
    let union_area =
        (a.width as f32 * a.height as f32) + (b.width as f32 * b.height as f32) - inter_area;
    if union_area <= 0.0 {
        0.0
    } else {
        inter_area / union_area
    }
}

fn merge_multi_engine_lines(existing: &mut Vec<OcrLine>, incoming: Vec<OcrLine>) {
    for line in incoming {
        let new_score = script_richness_score(&line.text);
        if let Some(pos) = existing
            .iter()
            .position(|e| rect_iou(&e.bbox, &line.bbox) >= 0.5)
        {
            if new_score > script_richness_score(&existing[pos].text) {
                existing[pos] = line;
            }
        } else {
            existing.push(line);
        }
    }
}

impl OcrBackend for WinRtOcrBackend {
    fn name(&self) -> &'static str {
        "WinRT-OCR"
    }

    fn recognize(&self, frame: &BgraFrame) -> Result<Vec<OcrLine>, OcrError> {
        if frame.width == 0 || frame.height == 0 || frame.data.is_empty() {
            return Ok(Vec::new());
        }

        let max_side = frame.width.max(frame.height);
        // Upscale smaller UI/region captures 2x so WinRT OCR detects thin/small fonts accurately,
        // apply 3x3 sharpening only on compact images (<= 600k px) to avoid full-screen lag,
        // and clamp oversized captures below OcrEngine::MaxImageDimension().
        let (owned_frame, scale_back): (Option<BgraFrame>, f32) =
            if frame.width < 1200 && frame.height < 900 && max_side * 2 <= self.max_dim {
                let upscaled = scale_bgra_bilinear(frame, frame.width * 2, frame.height * 2);
                let out = if (upscaled.width as usize) * (upscaled.height as usize) <= 600_000 {
                    enhance_bgra_for_ocr(&upscaled)
                } else {
                    upscaled
                };
                (Some(out), 0.5f32)
            } else if max_side > self.max_dim {
                let ratio = self.max_dim as f32 / max_side as f32;
                let nw = ((frame.width as f32 * ratio).floor() as u32).max(16);
                let nh = ((frame.height as f32 * ratio).floor() as u32).max(16);
                (Some(scale_bgra_bilinear(frame, nw, nh)), 1.0f32 / ratio)
            } else if (frame.width as usize) * (frame.height as usize) <= 600_000 {
                (Some(enhance_bgra_for_ocr(frame)), 1.0f32)
            } else {
                (None, 1.0f32)
            };

        let ocr_frame = owned_frame.as_ref().unwrap_or(frame);
        let buf = CryptographicBuffer::CreateFromByteArray(&ocr_frame.data)
            .map_err(|e| OcrError::Win32(format!("CreateFromByteArray failed: {e}")))?;

        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
            &buf,
            BitmapPixelFormat::Bgra8,
            ocr_frame.width as i32,
            ocr_frame.height as i32,
        )
        .map_err(|e| OcrError::Win32(format!("SoftwareBitmap::CreateCopyFromBuffer failed: {e}")))?;

        let mut merged: Vec<OcrLine> = Vec::new();
        for (_tag, engine) in &self.engines {
            if let Ok(lines) = Self::recognize_with_engine(engine, &bitmap, scale_back) {
                if merged.is_empty() {
                    merged = lines;
                } else {
                    merge_multi_engine_lines(&mut merged, lines);
                }
                if ocr_lines_sufficient(&merged) {
                    break;
                }
            }
        }

        Ok(merged)
    }
}

fn ocr_lines_sufficient(lines: &[OcrLine]) -> bool {
    let mut alnum_count = 0usize;
    for line in lines {
        if crate::translate::has_non_ascii_letters(&line.text) {
            return true;
        }
        alnum_count += line.text.chars().filter(|c| c.is_alphanumeric()).count();
        if alnum_count >= 12 {
            return true;
        }
    }
    false
}
