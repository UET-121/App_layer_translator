use windows::core::HSTRING;
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Security::Cryptography::CryptographicBuffer;

use crate::capture::{BgraFrame, ScreenRect};
use crate::ocr::{OcrBackend, OcrError, OcrLine};

pub struct WinRtOcrBackend {
    engine: OcrEngine,
    label: &'static str,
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
        let tag = language_tag.trim();
        let engine = if tag.is_empty() || tag.eq_ignore_ascii_case("auto") {
            OcrEngine::TryCreateFromUserProfileLanguages().map_err(|e| {
                OcrError::Win32(format!(
                    "TryCreateFromUserProfileLanguages failed (ensure a Windows OCR language pack is installed): {e}"
                ))
            })?
        } else {
            let lang = Language::CreateLanguage(&HSTRING::from(tag))
                .map_err(|e| OcrError::Win32(format!("Invalid language tag '{tag}': {e}")))?;
            OcrEngine::TryCreateFromLanguage(&lang).map_err(|e| {
                OcrError::Win32(format!(
                    "Language '{tag}' OCR pack not installed on Windows: {e}"
                ))
            })?
        };

        Ok(Self {
            engine,
            label: "WinRT-OCR",
        })
    }
}

impl OcrBackend for WinRtOcrBackend {
    fn name(&self) -> &'static str {
        self.label
    }

    fn recognize(&self, frame: &BgraFrame) -> Result<Vec<OcrLine>, OcrError> {
        if frame.width == 0 || frame.height == 0 || frame.data.is_empty() {
            return Ok(Vec::new());
        }

        let buf = CryptographicBuffer::CreateFromByteArray(&frame.data)
            .map_err(|e| OcrError::Win32(format!("CreateFromByteArray failed: {e}")))?;

        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
            &buf,
            BitmapPixelFormat::Bgra8,
            frame.width as i32,
            frame.height as i32,
        )
        .map_err(|e| OcrError::Win32(format!("SoftwareBitmap::CreateCopyFromBuffer failed: {e}")))?;

        let async_op = self
            .engine
            .RecognizeAsync(&bitmap)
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
            if let Ok(words) = line.Words() {
                let wcount = words.Size().unwrap_or(0);
                for j in 0..wcount {
                    if let Ok(word) = words.GetAt(j) {
                        if let Ok(r) = word.BoundingRect() {
                            let rect = ScreenRect {
                                x: r.X.floor().max(0.0) as i32,
                                y: r.Y.floor().max(0.0) as i32,
                                width: r.Width.ceil().max(1.0) as u32,
                                height: r.Height.ceil().max(1.0) as u32,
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
                out.push(OcrLine {
                    text,
                    confidence: 1.0,
                    bbox,
                });
            }
        }

        Ok(out)
    }
}
