use std::time::Duration;

use async_trait::async_trait;
use reqwest::Client;
use serde_json::Value;

use crate::translate::{
    decode_batch, encode_batch, has_non_ascii_letters, TranslateError, Translator,
};

pub struct GoogleFreeTranslator {
    client: Client,
}

impl GoogleFreeTranslator {
    pub fn new() -> Result<Self, TranslateError> {
        let client = Client::builder()
            .timeout(Duration::from_secs(6))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
            .build()
            .map_err(|e| TranslateError::Network(e.to_string()))?;
        Ok(Self { client })
    }

    async fn translate_raw(&self, text: &str) -> Result<String, TranslateError> {
        let url = "https://translate.googleapis.com/translate_a/single?client=gtx&sl=auto&tl=en&dt=t";

        // Use HTTP POST form payload so long CJK/Vietnamese batches never suffer URL length truncation.
        let resp = self
            .client
            .post(url)
            .form(&[("q", text)])
            .send()
            .await
            .map_err(|e| TranslateError::Network(e.to_string()))?;

        if resp.status().as_u16() == 429 {
            return Err(TranslateError::RateLimited);
        }
        if !resp.status().is_success() {
            return Err(TranslateError::Network(format!("HTTP {}", resp.status())));
        }

        let json: Value = resp
            .json()
            .await
            .map_err(|e| TranslateError::InvalidResponse(e.to_string()))?;

        parse_gtx_response(&json)
    }

    async fn translate_chunk(&self, chunk: &[String]) -> Result<Vec<String>, TranslateError> {
        if chunk.is_empty() {
            return Ok(Vec::new());
        }
        if chunk.len() == 1 {
            return Ok(vec![self.translate_raw(&chunk[0]).await?]);
        }

        let payload = encode_batch(chunk);
        let translated = self.translate_raw(&payload).await?;
        if let Some(mut decoded) = decode_batch(&translated, chunk.len()) {
            // If `sl=auto` got confused on a mixed-language batch and left a foreign item untranslated,
            // retry just that item individually.
            for (src, dst) in chunk.iter().zip(decoded.iter_mut()) {
                if is_untranslated_foreign(src, dst) {
                    if let Ok(single) = self.translate_raw(src).await {
                        if !single.trim().is_empty() {
                            *dst = single;
                        }
                    }
                }
            }
            return Ok(decoded);
        }

        let mut out = Vec::with_capacity(chunk.len());
        for item in chunk {
            out.push(self.translate_raw(item).await?);
        }
        Ok(out)
    }
}

pub fn is_untranslated_foreign(src: &str, dst: &str) -> bool {
    has_non_ascii_letters(src) && src.trim().eq_ignore_ascii_case(dst.trim())
}

pub fn parse_gtx_response(json: &Value) -> Result<String, TranslateError> {
    let outer = json
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|v| v.as_array())
        .ok_or_else(|| TranslateError::InvalidResponse("Missing GTX outer array".to_string()))?;

    let mut out = String::new();
    for seg in outer {
        if let Some(part) = seg.as_array().and_then(|s| s.first()).and_then(|t| t.as_str()) {
            out.push_str(part);
        }
    }
    Ok(out)
}

fn encoded_weight(text: &str) -> usize {
    text.chars()
        .map(|c| if c.is_ascii() { 1 } else { 9 })
        .sum::<usize>()
        + 16
}

pub fn chunk_by_char_limit(texts: &[String], max_weight: usize) -> Vec<Vec<String>> {
    const MAX_ITEMS_PER_CHUNK: usize = 12;
    let mut chunks = Vec::new();
    let mut current = Vec::new();
    let mut cur_weight = 0usize;

    for t in texts {
        let w = encoded_weight(t);
        if !current.is_empty()
            && (cur_weight + w > max_weight || current.len() >= MAX_ITEMS_PER_CHUNK)
        {
            chunks.push(std::mem::take(&mut current));
            cur_weight = 0;
        }
        cur_weight += w;
        current.push(t.clone());
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

#[async_trait]
impl Translator for GoogleFreeTranslator {
    fn name(&self) -> &'static str {
        "GoogleFree"
    }

    async fn translate_batch(&self, texts: &[String]) -> Result<Vec<String>, TranslateError> {
        let chunks = chunk_by_char_limit(texts, 1800);
        let mut out = Vec::with_capacity(texts.len());
        for chunk in chunks {
            let mut part = self.translate_chunk(&chunk).await?;
            out.append(&mut part);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_google_gtx_nested_array() {
        let sample = serde_json::json!([
            [
                ["Hello ", "こんにちは", null, null, 1],
                ["world!", "世界！", null, null, 1]
            ],
            null,
            "ja"
        ]);
        let res = parse_gtx_response(&sample).expect("parse");
        assert_eq!(res, "Hello world!");
    }

    #[test]
    fn chunks_respect_encoded_weight_and_item_cap() {
        let items: Vec<String> = (0..5).map(|_| "x".repeat(1000)).collect();
        let chunks = chunk_by_char_limit(&items, 2500);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].len(), 2);

        let cjk: Vec<String> = (0..15).map(|_| "日本語テスト".to_string()).collect();
        let cjk_chunks = chunk_by_char_limit(&cjk, 1800);
        assert_eq!(cjk_chunks.len(), 2);
        assert_eq!(cjk_chunks[0].len(), 12);
        assert_eq!(cjk_chunks[1].len(), 3);
    }

    #[test]
    fn detects_untranslated_foreign_block() {
        assert!(is_untranslated_foreign("設定画面", "設定画面"));
        assert!(!is_untranslated_foreign("設定画面", "Settings screen"));
        assert!(!is_untranslated_foreign("OK", "OK"));
    }
}
