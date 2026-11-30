pub mod layout;
pub mod onnx_ppocr;
#[cfg(windows)]
pub mod winrt;

use thiserror::Error;

use crate::capture::{BgraFrame, ScreenRect};

#[derive(Debug, Clone, PartialEq)]
pub struct OcrLine {
    pub text: String,
    pub confidence: f32,
    pub bbox: ScreenRect,
    pub font_size_px: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OcrBlock {
    pub text: String,
    pub bbox: ScreenRect,
    pub font_size_px: f32,
    pub line_count: usize,
}

#[derive(Debug, Error)]
pub enum OcrError {
    #[error("OCR backend not available: {0}")]
    NotAvailable(String),
    #[error("OCR model missing at {0}")]
    ModelMissing(String),
    #[error("WinRT OCR error: {0}")]
    Win32(String),
    #[error("OCR inference error: {0}")]
    Inference(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("Model SHA-256 mismatch for {file}: expected {expected}, got {actual}")]
    ChecksumMismatch {
        file: String,
        expected: String,
        actual: String,
    },
}

pub trait OcrBackend: Send + Sync {
    fn name(&self) -> &'static str;
    fn recognize(&self, frame: &BgraFrame) -> Result<Vec<OcrLine>, OcrError>;
}
