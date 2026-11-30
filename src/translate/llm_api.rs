use std::time::Duration;

use async_trait::async_trait;
use reqwest::Client;
use serde_json::{json, Value};

use crate::translate::{TranslateError, Translator};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LlmProvider {
    Gemini,
    OpenAiCompatible,
    DeepL,
}

pub struct LlmApiTranslator {
    client: Client,
    provider: LlmProvider,
    endpoint: String,
    model: String,
    api_key: String,
}

impl LlmApiTranslator {
    pub fn new(
        provider: LlmProvider,
        endpoint: String,
        model: String,
        api_key: String,
    ) -> Result<Self, TranslateError> {
        if api_key.trim().is_empty()
            && !endpoint.contains("localhost")
            && !endpoint.contains("127.0.0.1")
        {
            return Err(TranslateError::Auth(
                "API key is required for cloud translation API".to_string(),
            ));
        }

        let client = Client::builder()
            .timeout(Duration::from_secs(12))
            .build()
            .map_err(|e| TranslateError::Network(e.to_string()))?;

        Ok(Self {
            client,
            provider,
            endpoint: endpoint.trim().to_string(),
            model: model.trim().to_string(),
            api_key: api_key.trim().to_string(),
        })
    }

    async fn translate_gemini(&self, texts: &[String]) -> Result<Vec<String>, TranslateError> {
        let model = if self.model.is_empty() {
            "gemini-2.0-flash"
        } else {
            &self.model
        };
        let url = if self.endpoint.is_empty() {
            format!(
                "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent"
            )
        } else {
            self.endpoint.clone()
        };

        let prompt = build_translation_prompt(texts);
        let body = json!({
            "contents": [{ "parts": [{ "text": prompt }] }],
            "generationConfig": {
                "temperature": 0.1,
                "responseMimeType": "application/json"
            }
        });

        let resp = self
            .client
            .post(&url)
            .header("x-goog-api-key", &self.api_key)
            .json(&body)
            .send()
            .await
            .map_err(|e| TranslateError::Network(e.to_string()))?;

        let status = resp.status();
        if status.as_u16() == 401 || status.as_u16() == 403 {
            return Err(TranslateError::Auth(format!(
                "Gemini auth error HTTP {status}"
            )));
        }
        if status.as_u16() == 429 {
            return Err(TranslateError::RateLimited);
        }
        if !status.is_success() {
            return Err(TranslateError::Network(format!("Gemini HTTP {status}")));
        }

        let val: Value = resp
            .json()
            .await
            .map_err(|e| TranslateError::InvalidResponse(e.to_string()))?;

        let raw_text = val["candidates"][0]["content"]["parts"][0]["text"]
            .as_str()
            .ok_or_else(|| TranslateError::InvalidResponse("Empty Gemini candidate".to_string()))?;

        parse_json_string_array(raw_text, texts.len())
    }

    async fn translate_openai_compat(
        &self,
        texts: &[String],
    ) -> Result<Vec<String>, TranslateError> {
        let url = if self.endpoint.is_empty() {
            "https://api.openai.com/v1/chat/completions".to_string()
        } else {
            self.endpoint.clone()
        };
        let model = if self.model.is_empty() {
            "gpt-4o-mini"
        } else {
            &self.model
        };

        let prompt = build_translation_prompt(texts);
        let body = json!({
            "model": model,
            "temperature": 0.1,
            "messages": [
                {
                    "role": "system",
                    "content": "Translate all input items into natural, accurate English preserving end-to-end meaning. Return ONLY a JSON array of strings matching input length."
                },
                {
                    "role": "user",
                    "content": prompt
                }
            ]
        });

        let mut req = self.client.post(&url).json(&body);
        if !self.api_key.is_empty() {
            req = req.bearer_auth(&self.api_key);
        }

        let resp = req
            .send()
            .await
            .map_err(|e| TranslateError::Network(e.to_string()))?;

        let status = resp.status();
        if status.as_u16() == 401 || status.as_u16() == 403 {
            return Err(TranslateError::Auth(format!(
                "OpenAI-compat auth HTTP {status}"
            )));
        }
        if status.as_u16() == 429 {
            return Err(TranslateError::RateLimited);
        }
        if !status.is_success() {
            return Err(TranslateError::Network(format!("API HTTP {status}")));
        }

        let val: Value = resp
            .json()
            .await
            .map_err(|e| TranslateError::InvalidResponse(e.to_string()))?;

        let raw_text = val["choices"][0]["message"]["content"]
            .as_str()
            .ok_or_else(|| TranslateError::InvalidResponse("Empty message content".to_string()))?;

        parse_json_string_array(raw_text, texts.len())
    }

    async fn translate_deepl(&self, texts: &[String]) -> Result<Vec<String>, TranslateError> {
        let url = if !self.endpoint.is_empty() {
            self.endpoint.clone()
        } else if self.api_key.ends_with(":fx") {
            "https://api-free.deepl.com/v2/translate".to_string()
        } else {
            "https://api.deepl.com/v2/translate".to_string()
        };

        let body = json!({
            "text": texts,
            "target_lang": "EN"
        });

        let resp = self
            .client
            .post(&url)
            .header("Authorization", format!("DeepL-Auth-Key {}", self.api_key))
            .json(&body)
            .send()
            .await
            .map_err(|e| TranslateError::Network(e.to_string()))?;

        let status = resp.status();
        if status.as_u16() == 401 || status.as_u16() == 403 {
            return Err(TranslateError::Auth(format!("DeepL auth HTTP {status}")));
        }
        if status.as_u16() == 429 || status.as_u16() == 456 {
            return Err(TranslateError::RateLimited);
        }
        if !status.is_success() {
            return Err(TranslateError::Network(format!("DeepL HTTP {status}")));
        }

        let val: Value = resp
            .json()
            .await
            .map_err(|e| TranslateError::InvalidResponse(e.to_string()))?;

        let arr = val["translations"].as_array().ok_or_else(|| {
            TranslateError::InvalidResponse("Missing DeepL translations".to_string())
        })?;

        let out: Vec<String> = arr
            .iter()
            .map(|item| item["text"].as_str().unwrap_or_default().to_string())
            .collect();

        if out.len() != texts.len() {
            return Err(TranslateError::InvalidResponse(format!(
                "DeepL returned {} items, expected {}",
                out.len(),
                texts.len()
            )));
        }
        Ok(out)
    }
}

pub fn build_translation_prompt(texts: &[String]) -> String {
    let serialized = serde_json::to_string(texts).unwrap_or_else(|_| "[]".to_string());
    format!(
        "Translate each string in the JSON array below to clear, natural English preserving full meaning. Return ONLY a JSON array of strings with the exact same length and order.\nInput:\n{serialized}"
    )
}

pub fn parse_json_string_array(
    raw: &str,
    expected_len: usize,
) -> Result<Vec<String>, TranslateError> {
    let trimmed = raw.trim();
    let cleaned = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .map(|s| s.trim())
        .and_then(|s| s.strip_suffix("```"))
        .map(|s| s.trim())
        .unwrap_or(trimmed);

    let json_slice = if cleaned.starts_with('[') {
        cleaned
    } else if let (Some(start), Some(end)) = (cleaned.find('['), cleaned.rfind(']')) {
        &cleaned[start..=end]
    } else {
        cleaned
    };

    let parsed: Vec<String> = serde_json::from_str(json_slice)
        .map_err(|e| TranslateError::InvalidResponse(format!("JSON array parse failed: {e}")))?;

    if parsed.len() != expected_len {
        return Err(TranslateError::InvalidResponse(format!(
            "Expected {expected_len} items, got {}",
            parsed.len()
        )));
    }
    Ok(parsed)
}

#[async_trait]
impl Translator for LlmApiTranslator {
    fn name(&self) -> &'static str {
        match self.provider {
            LlmProvider::Gemini => "Gemini",
            LlmProvider::OpenAiCompatible => "OpenAI-Compat",
            LlmProvider::DeepL => "DeepL",
        }
    }

    async fn translate_batch(&self, texts: &[String]) -> Result<Vec<String>, TranslateError> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        match self.provider {
            LlmProvider::Gemini => self.translate_gemini(texts).await,
            LlmProvider::OpenAiCompatible => self.translate_openai_compat(texts).await,
            LlmProvider::DeepL => self.translate_deepl(texts).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fenced_json_array() {
        let raw = "```json\n[\"Hello\", \"Goodbye\"]\n```";
        let arr = parse_json_string_array(raw, 2).expect("parse");
        assert_eq!(arr, vec!["Hello", "Goodbye"]);
    }

    #[test]
    fn rejects_mismatched_array_length() {
        let raw = "[\"Only one\"]";
        assert!(parse_json_string_array(raw, 2).is_err());
    }
}
