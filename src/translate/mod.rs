pub mod cache;
pub mod google_free;
pub mod llm_api;
pub mod offline;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use thiserror::Error;

use crate::translate::cache::ScriptTranslationCache;

#[derive(Debug, Error)]
pub enum TranslateError {
    #[error("Network error: {0}")]
    Network(String),
    #[error("Rate limited (HTTP 429)")]
    RateLimited,
    #[error("Authentication/API key error: {0}")]
    Auth(String),
    #[error("Invalid translator response: {0}")]
    InvalidResponse(String),
    #[error("Translator unavailable: {0}")]
    Unavailable(String),
}

impl TranslateError {
    pub fn should_fallback(&self) -> bool {
        matches!(
            self,
            Self::Network(_) | Self::RateLimited | Self::Unavailable(_) | Self::InvalidResponse(_)
        )
    }
}

#[async_trait]
pub trait Translator: Send + Sync {
    fn name(&self) -> &'static str;
    async fn translate_batch(&self, texts: &[String]) -> Result<Vec<String>, TranslateError>;
}

pub fn has_non_ascii_letters(text: &str) -> bool {
    text.chars().any(|c| !c.is_ascii() && c.is_alphabetic())
}

/// Returns false for pure numbers, punctuation, symbols, timestamps, or URLs
/// so `sl=auto` batching is never polluted by non-translatable UI labels.
pub fn needs_translation(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return false;
    }
    trimmed.chars().any(|c| c.is_alphabetic())
}

/// Encodes multiple text blocks into a single payload using numbered `⟪i⟫` separators.
pub fn encode_batch(texts: &[String]) -> String {
    if texts.is_empty() {
        return String::new();
    }
    if texts.len() == 1 {
        return texts[0].clone();
    }
    let mut out = String::new();
    for (i, t) in texts.iter().enumerate() {
        if i > 0 {
            out.push_str(&format!("\n⟪{}⟫\n", i - 1));
        }
        out.push_str(t.trim());
    }
    out
}

/// Decodes a translated payload back into `expected_len` segments, tolerating whitespace
/// that machine translation engines sometimes insert inside `⟪ 0 ⟫`.
pub fn decode_batch(translated: &str, expected_len: usize) -> Option<Vec<String>> {
    if expected_len == 0 {
        return Some(Vec::new());
    }
    if expected_len == 1 {
        return Some(vec![translated.trim().to_string()]);
    }

    let mut segments = Vec::with_capacity(expected_len);
    let mut cursor = 0usize;

    for sep_idx in 0..(expected_len - 1) {
        let rest = &translated[cursor..];
        let found = find_sep_marker(rest, sep_idx)?;
        let seg = rest[..found.0].trim().to_string();
        segments.push(seg);
        cursor += found.1;
    }

    segments.push(translated[cursor..].trim().to_string());
    if segments.len() == expected_len {
        Some(segments)
    } else {
        None
    }
}

/// Finds `⟪<sep_idx>⟫` allowing optional inner spaces around the digits.
/// Returns byte `(start, end)` relative to `haystack`.
fn find_sep_marker(haystack: &str, sep_idx: usize) -> Option<(usize, usize)> {
    let open = '⟪';
    let close = '⟫';
    let mut search_from = 0usize;
    while let Some(rel_start) = haystack[search_from..].find(open) {
        let start = search_from + rel_start;
        let after_open = start + open.len_utf8();
        if let Some(rel_end) = haystack[after_open..].find(close) {
            let inner = haystack[after_open..after_open + rel_end].trim();
            if let Ok(parsed) = inner.parse::<usize>() {
                if parsed == sep_idx {
                    let end = after_open + rel_end + close.len_utf8();
                    return Some((start, end));
                }
            }
        }
        search_from = after_open;
    }
    None
}

#[derive(Debug, Clone)]
pub struct TranslationBatchOutput {
    pub translations: Vec<String>,
    pub used_engine: String,
    pub used_fallback: bool,
    pub cache_hits: usize,
}

pub struct HybridRouter {
    cache: Mutex<ScriptTranslationCache>,
    primary: Arc<dyn Translator>,
    fallback: Option<Arc<dyn Translator>>,
    offline_fallback_enabled: bool,
}

impl HybridRouter {
    pub fn new(
        primary: Arc<dyn Translator>,
        fallback: Option<Arc<dyn Translator>>,
        offline_fallback_enabled: bool,
        cache_capacity: usize,
    ) -> Self {
        Self::with_disk_cache(
            primary,
            fallback,
            offline_fallback_enabled,
            cache_capacity,
            4 * 1024 * 1024,
            None,
        )
    }

    pub fn with_disk_cache(
        primary: Arc<dyn Translator>,
        fallback: Option<Arc<dyn Translator>>,
        offline_fallback_enabled: bool,
        cache_max_entries: usize,
        cache_max_bytes: usize,
        disk_path: Option<PathBuf>,
    ) -> Self {
        Self {
            cache: Mutex::new(ScriptTranslationCache::open(
                cache_max_entries,
                cache_max_bytes,
                disk_path,
            )),
            primary,
            fallback,
            offline_fallback_enabled,
        }
    }

    pub fn clear_cache(&self) {
        if let Ok(mut guard) = self.cache.lock() {
            guard.clear();
        }
    }

    pub fn cache_stats(&self) -> (usize, usize) {
        self.cache.lock().map(|g| g.stats()).unwrap_or((0, 0))
    }

    pub async fn translate_blocks(
        &self,
        texts: &[String],
    ) -> Result<TranslationBatchOutput, TranslateError> {
        if texts.is_empty() {
            return Ok(TranslationBatchOutput {
                translations: Vec::new(),
                used_engine: self.primary.name().to_string(),
                used_fallback: false,
                cache_hits: 0,
            });
        }

        let mut results: Vec<Option<String>> = vec![None; texts.len()];
        let mut missing_unique: Vec<String> = Vec::new();
        let mut missing_map: HashMap<String, usize> = HashMap::new();
        let mut cache_hits = 0usize;

        {
            let mut cache = self
                .cache
                .lock()
                .map_err(|_| TranslateError::Unavailable("Cache lock poisoned".to_string()))?;

            for (i, text) in texts.iter().enumerate() {
                let key = text.trim();
                if !needs_translation(key) {
                    results[i] = Some(key.to_string());
                    continue;
                }
                if let Some(hit) = cache.get(key) {
                    results[i] = Some(hit);
                    cache_hits += 1;
                } else if !missing_map.contains_key(key) {
                    let idx = missing_unique.len();
                    missing_map.insert(key.to_string(), idx);
                    missing_unique.push(key.to_string());
                }
            }
        }

        if missing_unique.is_empty() {
            return Ok(TranslationBatchOutput {
                translations: results.into_iter().map(|r| r.unwrap_or_default()).collect(),
                used_engine: "Cache".to_string(),
                used_fallback: false,
                cache_hits,
            });
        }

        let mut used_engine = self.primary.name().to_string();
        let mut used_fallback = false;

        let translated_missing = match self.primary.translate_batch(&missing_unique).await {
            Ok(v) if v.len() == missing_unique.len() => v,
            Ok(v) => {
                let err = TranslateError::InvalidResponse(format!(
                    "Expected {} translations, got {}",
                    missing_unique.len(),
                    v.len()
                ));
                self.try_fallback(&missing_unique, err, &mut used_engine, &mut used_fallback)
                    .await?
            }
            Err(err) => {
                self.try_fallback(&missing_unique, err, &mut used_engine, &mut used_fallback)
                    .await?
            }
        };

        if !used_fallback {
            let mut cache = self
                .cache
                .lock()
                .map_err(|_| TranslateError::Unavailable("Cache lock poisoned".to_string()))?;

            for (src, dst) in missing_unique.iter().zip(translated_missing.iter()) {
                if !dst.trim().is_empty()
                    && !crate::translate::google_free::is_untranslated_foreign(src, dst)
                {
                    cache.put(src, dst.clone());
                }
            }
        }

        for (i, text) in texts.iter().enumerate() {
            if results[i].is_none() {
                let key = text.trim();
                let translated = missing_map
                    .get(key)
                    .and_then(|&idx| translated_missing.get(idx))
                    .cloned()
                    .unwrap_or_else(|| text.clone());
                results[i] = Some(translated);
            }
        }

        Ok(TranslationBatchOutput {
            translations: results.into_iter().map(|r| r.unwrap_or_default()).collect(),
            used_engine,
            used_fallback,
            cache_hits,
        })
    }

    async fn try_fallback(
        &self,
        missing: &[String],
        err: TranslateError,
        used_engine: &mut String,
        used_fallback: &mut bool,
    ) -> Result<Vec<String>, TranslateError> {
        if self.offline_fallback_enabled && err.should_fallback() {
            if let Some(fb) = &self.fallback {
                let fb_res = fb.translate_batch(missing).await?;
                if fb_res.len() == missing.len() {
                    *used_engine = fb.name().to_string();
                    *used_fallback = true;
                    return Ok(fb_res);
                }
            }
        }
        Err(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct MockOkTranslator {
        calls: AtomicUsize,
        label: &'static str,
    }

    #[async_trait]
    impl Translator for MockOkTranslator {
        fn name(&self) -> &'static str {
            self.label
        }

        async fn translate_batch(&self, texts: &[String]) -> Result<Vec<String>, TranslateError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(texts.iter().map(|t| format!("EN({t})")).collect())
        }
    }

    struct MockFailTranslator;

    #[async_trait]
    impl Translator for MockFailTranslator {
        fn name(&self) -> &'static str {
            "FailPrimary"
        }

        async fn translate_batch(&self, _texts: &[String]) -> Result<Vec<String>, TranslateError> {
            Err(TranslateError::RateLimited)
        }
    }

    #[test]
    fn batch_codec_tolerates_whitespace_in_markers() {
        let src = vec!["Alpha".into(), "Beta".into(), "Gamma".into()];
        let encoded = encode_batch(&src);
        assert!(encoded.contains("⟪0⟫"));
        assert!(encoded.contains("⟪1⟫"));

        let mangled = "Alpha EN\n⟪ 0 ⟫\nBeta EN\n⟪1⟫\nGamma EN";
        let decoded = decode_batch(mangled, 3).expect("decode");
        assert_eq!(decoded, vec!["Alpha EN", "Beta EN", "Gamma EN"]);
    }

    #[tokio::test]
    async fn router_caches_and_deduplicates_within_batch() {
        let primary = Arc::new(MockOkTranslator {
            calls: AtomicUsize::new(0),
            label: "Primary",
        });
        let router = HybridRouter::new(primary.clone(), None, false, 64);

        let batch1 = vec!["こんにちは".into(), "世界".into(), "こんにちは".into()];
        let out1 = router.translate_blocks(&batch1).await.expect("ok");
        assert_eq!(out1.translations, vec!["EN(こんにちは)", "EN(世界)", "EN(こんにちは)"]);
        assert_eq!(primary.calls.load(Ordering::SeqCst), 1);

        // Second call should hit cache completely (0 additional primary calls)
        let out2 = router.translate_blocks(&["世界".into()]).await.expect("ok");
        assert_eq!(out2.translations, vec!["EN(世界)"]);
        assert_eq!(out2.cache_hits, 1);
        assert_eq!(primary.calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn router_falls_back_to_offline_on_rate_limit() {
        let primary = Arc::new(MockFailTranslator);
        let fallback = Arc::new(MockOkTranslator {
            calls: AtomicUsize::new(0),
            label: "OfflineFallback",
        });
        let router = HybridRouter::new(primary, Some(fallback.clone()), true, 64);

        let out = router
            .translate_blocks(&["テスト".into()])
            .await
            .expect("fallback succeeds");
        assert!(out.used_fallback);
        assert_eq!(out.used_engine, "OfflineFallback");
        assert_eq!(out.translations, vec!["EN(テスト)"]);
        assert_eq!(fallback.calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn router_does_not_cache_fallback_results() {
        let primary = Arc::new(MockFailTranslator);
        let fallback = Arc::new(MockOkTranslator {
            calls: AtomicUsize::new(0),
            label: "OfflineFallback",
        });
        let router = HybridRouter::new(primary, Some(fallback.clone()), true, 64);

        let out1 = router
            .translate_blocks(&["メニュー".into()])
            .await
            .expect("fallback succeeds");
        assert!(out1.used_fallback);
        assert_eq!(router.cache_stats().0, 0);

        // Next request must NOT hit stale fallback cache; it invokes fallback again.
        let out2 = router
            .translate_blocks(&["メニュー".into()])
            .await
            .expect("fallback called again");
        assert!(out2.used_fallback);
        assert_eq!(out2.cache_hits, 0);
        assert_eq!(fallback.calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn skips_non_translatable_numbers_and_urls() {
        assert!(!needs_translation("12,345.67"));
        assert!(!needs_translation("10:45 / 20:00"));
        assert!(!needs_translation("https://example.com"));
        assert!(needs_translation("設定"));
        assert!(has_non_ascii_letters("Tiếng Việt"));
        assert!(!has_non_ascii_letters("Hello 123"));
    }
}
