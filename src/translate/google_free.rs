use std::time::Duration;

use async_trait::async_trait;
use reqwest::Client;
use serde_json::Value;

use crate::translate::{decode_batch, encode_batch, TranslateError, Translator};

pub struct GoogleFreeTranslator {
    client: Client,
}

impl GoogleFreeTranslator {
    pub fn new() -> Result<Self, TranslateError> {
        let client = Client::builder()
            .timeout(Duration::from_secs(5))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
            .build()
            .map_err(|e| TranslateError::Network(e.to_string()))?;
        Ok(Self { client })
    }

    async fn translate_raw(&self, text: &str) -> Result<String, TranslateError> {
        let encoded = urlencoding::encode(text);
        let url = format!(
            "https://translate.googleapis.com/translate_a/single?client=gtx&sl=auto&tl=en&dt=t&q={encoded}"
        );

        let resp = self
            .client
            .get(&url)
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
        if let Some(decoded) = decode_batch(&translated, chunk.len()) {
            return Ok(decoded);
        }

        let mut out = Vec::with_capacity(chunk.len());
        for item in chunk {
            out.push(self.translate_raw(item).await?);
        }
        Ok(out)
    }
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

pub fn chunk_by_char_limit(texts: &[String], max_chars: usize) -> Vec<Vec<String>> {
    let mut chunks = Vec::new();
    let mut current = Vec::new();
    let mut cur_len = 0usize;

    for t in texts {
        let len = t.len() + 12;
        if !current.is_empty() && cur_len + len > max_chars {
            chunks.push(std::mem::take(&mut current));
            cur_len = 0;
        }
        cur_len += len;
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
        let chunks = chunk_by_char_limit(texts, 3200);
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
    fn chunks_respect_char_budget() {
        let items: Vec<String> = (0..5).map(|_| "x".repeat(1000)).collect();
        let chunks = chunk_by_char_limit(&items, 2500);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].len(), 2);
        assert_eq!(chunks[1].len(), 2);
        assert_eq!(chunks[2].len(), 1);
    }
}
