use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use async_trait::async_trait;

use crate::translate::llm_api::{LlmApiTranslator, LlmProvider};
use crate::translate::{TranslateError, Translator};

#[derive(Debug)]
struct LoadedGlossary {
    entries: HashMap<String, String>,
    last_used: Instant,
}

/// Offline fallback translator:
/// 1. Prefers a local OpenAI-compatible runtime (e.g. Ollama / llama.cpp on localhost) which keeps
///    model memory outside the overlay binary.
/// 2. Falls back to a lazy-loaded local glossary/dictionary file (`models_dir/offline_glossary.tsv`)
///    that automatically unloads from RAM after `idle_unload` inactivity.
pub struct OfflineTranslator {
    local_endpoint: String,
    local_model: String,
    models_dir: PathBuf,
    idle_unload: Duration,
    glossary_state: Mutex<Option<LoadedGlossary>>,
}

impl OfflineTranslator {
    pub fn new(
        local_endpoint: String,
        local_model: String,
        models_dir: PathBuf,
        idle_unload: Duration,
    ) -> Self {
        Self {
            local_endpoint,
            local_model,
            models_dir,
            idle_unload,
            glossary_state: Mutex::new(None),
        }
    }

    pub fn is_glossary_loaded(&self) -> bool {
        self.glossary_state
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false)
    }

    pub fn unload_if_idle(&self, now: Instant) -> bool {
        let Ok(mut guard) = self.glossary_state.lock() else {
            return false;
        };
        if let Some(state) = guard.as_ref() {
            if now.saturating_duration_since(state.last_used) >= self.idle_unload {
                *guard = None;
                return true;
            }
        }
        false
    }

    fn ensure_glossary_loaded(&self) -> Result<(), TranslateError> {
        let mut guard = self
            .glossary_state
            .lock()
            .map_err(|_| TranslateError::Unavailable("Glossary lock poisoned".to_string()))?;
        if let Some(state) = guard.as_mut() {
            state.last_used = Instant::now();
            return Ok(());
        }

        let mut entries = HashMap::new();
        let tsv_path = self.models_dir.join("offline_glossary.tsv");
        if tsv_path.exists() {
            let content = std::fs::read_to_string(&tsv_path)
                .map_err(|e| TranslateError::Unavailable(e.to_string()))?;
            for line in content.lines() {
                if let Some((src, dst)) = line.split_once('\t') {
                    let s = src.trim();
                    let d = dst.trim();
                    if !s.is_empty() && !d.is_empty() {
                        entries.insert(s.to_string(), d.to_string());
                    }
                }
            }
        }

        *guard = Some(LoadedGlossary {
            entries,
            last_used: Instant::now(),
        });
        Ok(())
    }

    fn translate_with_glossary(&self, texts: &[String]) -> Result<Vec<String>, TranslateError> {
        self.ensure_glossary_loaded()?;
        let mut guard = self
            .glossary_state
            .lock()
            .map_err(|_| TranslateError::Unavailable("Glossary lock poisoned".to_string()))?;
        let state = guard
            .as_mut()
            .ok_or_else(|| TranslateError::Unavailable("Glossary missing".to_string()))?;
        state.last_used = Instant::now();

        if state.entries.is_empty() {
            return Err(TranslateError::Unavailable(
                "Offline fallback unavailable: start local Ollama or provide offline_glossary.tsv"
                    .to_string(),
            ));
        }

        let mut out = Vec::with_capacity(texts.len());
        let mut matched_any = false;
        for t in texts {
            let key = t.trim();
            if let Some(hit) = state.entries.get(key) {
                matched_any = true;
                out.push(hit.clone());
            } else {
                out.push(format!("[Offline] {key}"));
            }
        }
        if !matched_any {
            return Err(TranslateError::Unavailable(
                "No offline translation entry or local LLM available".to_string(),
            ));
        }
        Ok(out)
    }
}

#[async_trait]
impl Translator for OfflineTranslator {
    fn name(&self) -> &'static str {
        "Offline"
    }

    async fn translate_batch(&self, texts: &[String]) -> Result<Vec<String>, TranslateError> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }

        if !self.local_endpoint.trim().is_empty() {
            if let Ok(local_llm) = LlmApiTranslator::new(
                LlmProvider::OpenAiCompatible,
                self.local_endpoint.clone(),
                self.local_model.clone(),
                String::new(),
            ) {
                if let Ok(res) = local_llm.translate_batch(texts).await {
                    return Ok(res);
                }
            }
        }

        self.translate_with_glossary(texts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lazy_loads_glossary_and_unloads_after_idle() {
        let dir = std::env::temp_dir().join("alt_offline_glossary_test");
        let _ = std::fs::create_dir_all(&dir);
        let tsv = dir.join("offline_glossary.tsv");
        std::fs::write(&tsv, "開始\tStart\n終了\tExit\n").expect("write tsv");

        let tr = OfflineTranslator::new(
            String::new(),
            String::new(),
            dir.clone(),
            Duration::from_secs(300),
        );
        assert!(!tr.is_glossary_loaded());

        let out = tr
            .translate_with_glossary(&["開始".into(), "終了".into()])
            .expect("translate");
        assert_eq!(out, vec!["Start", "Exit"]);
        assert!(tr.is_glossary_loaded());

        assert!(!tr.unload_if_idle(Instant::now() + Duration::from_secs(10)));
        assert!(tr.is_glossary_loaded());

        assert!(tr.unload_if_idle(Instant::now() + Duration::from_secs(301)));
        assert!(!tr.is_glossary_loaded());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
