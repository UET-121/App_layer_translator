use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::Client;
use serde_json::Value;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::translate::{
    decode_batch, encode_batch, has_non_ascii_letters, TranslateError, Translator,
};

const MAX_CONCURRENT_GOOGLE_REQUESTS: usize = 4;
const GTX_ENDPOINT: &str =
    "https://translate.googleapis.com/translate_a/single?client=gtx&sl=auto&tl=en&dt=t";
const CLIENTS5_ENDPOINT: &str =
    "https://clients5.google.com/translate_a/t?client=dict-chrome-ex&sl=auto&tl=en";

pub struct GoogleFreeTranslator {
    client: Client,
}

impl GoogleFreeTranslator {
    pub fn new() -> Result<Self, TranslateError> {
        let client = Client::builder()
            .timeout(Duration::from_secs(4))
            .pool_max_idle_per_host(6)
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
            .build()
            .map_err(|e| TranslateError::Network(e.to_string()))?;
        Ok(Self { client })
    }
}

async fn post_google_gtx(client: &Client, text: &str) -> Result<String, TranslateError> {
    let resp = client
        .post(GTX_ENDPOINT)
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

async fn post_google_clients5(client: &Client, text: &str) -> Result<String, TranslateError> {
    let resp = client
        .post(CLIENTS5_ENDPOINT)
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

    parse_clients5_response(&json)
}

async fn translate_raw_with_client(
    client: &Client,
    sem: &Arc<Semaphore>,
    text: &str,
) -> Result<String, TranslateError> {
    let _permit = sem
        .acquire()
        .await
        .map_err(|_| TranslateError::Unavailable("Translator semaphore closed".to_string()))?;

    match post_google_gtx(client, text).await {
        Ok(res) if !res.trim().is_empty() => return Ok(res),
        Ok(_) => {}
        Err(TranslateError::RateLimited) => {
            if let Ok(res) = post_google_clients5(client, text).await {
                if !res.trim().is_empty() {
                    return Ok(res);
                }
            }
            return Err(TranslateError::RateLimited);
        }
        Err(_) => {}
    }

    // One brief retry on GTX after 250ms, then try the secondary Chrome dictionary endpoint.
    tokio::time::sleep(Duration::from_millis(250)).await;
    if let Ok(res) = post_google_gtx(client, text).await {
        if !res.trim().is_empty() {
            return Ok(res);
        }
    }

    post_google_clients5(client, text).await
}

async fn translate_chunk_with_client(
    client: Client,
    sem: Arc<Semaphore>,
    chunk: Vec<String>,
) -> Result<Vec<String>, TranslateError> {
    if chunk.is_empty() {
        return Ok(Vec::new());
    }
    if chunk.len() == 1 {
        return Ok(vec![translate_raw_with_client(&client, &sem, &chunk[0]).await?]);
    }

    let payload = encode_batch(&chunk);
    if let Ok(translated) = translate_raw_with_client(&client, &sem, &payload).await {
        if let Some(mut decoded) = decode_batch(&translated, chunk.len()) {
            // Retry untranslated foreign items individually in parallel (bounded by shared semaphore).
            let mut retry_set = JoinSet::new();
            for (idx, (src, dst)) in chunk.iter().zip(decoded.iter()).enumerate() {
                if is_untranslated_foreign(src, dst) {
                    let c = client.clone();
                    let s = sem.clone();
                    let text = src.clone();
                    retry_set.spawn(async move {
                        let res = translate_raw_with_client(&c, &s, &text).await;
                        (idx, res)
                    });
                }
            }
            while let Some(joined) = retry_set.join_next().await {
                if let Ok((idx, Ok(single))) = joined {
                    if !single.trim().is_empty() {
                        decoded[idx] = single;
                    }
                }
            }
            return Ok(decoded);
        }
    }

    // Fallback when delimiter decoding fails: translate items concurrently bounded by semaphore.
    let mut item_set = JoinSet::new();
    for (idx, item) in chunk.into_iter().enumerate() {
        let c = client.clone();
        let s = sem.clone();
        item_set.spawn(async move {
            let res = translate_raw_with_client(&c, &s, &item).await;
            (idx, res)
        });
    }
    let mut pairs: Vec<(usize, String)> = Vec::new();
    while let Some(joined) = item_set.join_next().await {
        let (idx, res) = joined.map_err(|e| TranslateError::Unavailable(e.to_string()))?;
        pairs.push((idx, res?));
    }
    pairs.sort_by_key(|(idx, _)| *idx);
    Ok(pairs.into_iter().map(|(_, text)| text).collect())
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

pub fn parse_clients5_response(json: &Value) -> Result<String, TranslateError> {
    if let Some(arr) = json.as_array() {
        // Case 1: ["Translated text"] or [["Translated", "src", ...]]
        let mut out = String::new();
        for item in arr {
            if let Some(s) = item.as_str() {
                out.push_str(s);
            } else if let Some(first) = item.as_array().and_then(|inner| inner.first()).and_then(|v| v.as_str()) {
                out.push_str(first);
            } else if let Some(sentences) = item.get("sentences").and_then(|s| s.as_array()) {
                for sent in sentences {
                    if let Some(t) = sent.get("trans").and_then(|v| v.as_str()) {
                        out.push_str(t);
                    }
                }
            }
        }
        if !out.is_empty() {
            return Ok(out);
        }
    } else if let Some(sentences) = json.get("sentences").and_then(|s| s.as_array()) {
        let mut out = String::new();
        for sent in sentences {
            if let Some(t) = sent.get("trans").and_then(|v| v.as_str()) {
                out.push_str(t);
            }
        }
        if !out.is_empty() {
            return Ok(out);
        }
    }
    Err(TranslateError::InvalidResponse(
        "Unrecognized clients5 response shape".to_string(),
    ))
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
        if chunks.is_empty() {
            return Ok(Vec::new());
        }

        let sem = Arc::new(Semaphore::new(MAX_CONCURRENT_GOOGLE_REQUESTS));
        let mut set = JoinSet::new();
        let total_chunks = chunks.len();

        for (idx, chunk) in chunks.into_iter().enumerate() {
            let client = self.client.clone();
            let sem_clone = sem.clone();
            set.spawn(async move {
                let res = translate_chunk_with_client(client, sem_clone, chunk).await;
                (idx, res)
            });
        }

        let mut ordered: Vec<Option<Vec<String>>> = vec![None; total_chunks];
        while let Some(joined) = set.join_next().await {
            let (idx, res) = joined.map_err(|e| TranslateError::Unavailable(e.to_string()))?;
            ordered[idx] = Some(res?);
        }

        let mut out = Vec::with_capacity(texts.len());
        for part in ordered.into_iter().flatten() {
            out.extend(part);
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
    fn parses_clients5_response_variants() {
        let arr_str = serde_json::json!(["Hello world!"]);
        assert_eq!(
            parse_clients5_response(&arr_str).expect("arr_str"),
            "Hello world!"
        );

        let nested = serde_json::json!([["Saved settings", "設定を保存"]]);
        assert_eq!(
            parse_clients5_response(&nested).expect("nested"),
            "Saved settings"
        );

        let dict_obj = serde_json::json!([{"sentences": [{"trans": "Hello "}, {"trans": "world"}]}]);
        assert_eq!(
            parse_clients5_response(&dict_obj).expect("dict_obj"),
            "Hello world"
        );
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
