use std::fs;
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::capture::ScreenRect;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("TOML parse error: {0}")]
    TomlDe(#[from] toml::de::Error),
    #[error("TOML serialize error: {0}")]
    TomlSer(#[from] toml::ser::Error),
    #[error("Base64 decode error: {0}")]
    Base64(#[from] base64::DecodeError),
    #[error("Secret encryption/decryption error: {0}")]
    Crypto(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OcrEngineKind {
    #[default]
    AutoOnnx,
    WinRt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TranslatorEngineKind {
    #[default]
    GoogleFree,
    Gemini,
    OpenAiCompatible,
    DeepL,
    Offline,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OverlayConfig {
    pub bg_opacity: f32,
    pub font_size: f32,
    pub font_family: String,
    pub click_through_locked: bool,
    pub region: Option<ScreenRect>,
    pub hud_rect: Option<ScreenRect>,
}

impl Default for OverlayConfig {
    fn default() -> Self {
        Self {
            bg_opacity: 0.78,
            font_size: 16.0,
            font_family: "Segoe UI".to_string(),
            click_through_locked: true,
            region: None,
            hud_rect: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeyConfig {
    pub select_region: String,
    pub toggle_realtime: String,
    pub scan_window: String,
    pub toggle_lock: String,
    pub toggle_visibility: String,
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            select_region: "Ctrl+Alt+R".to_string(),
            toggle_realtime: "Ctrl+Alt+S".to_string(),
            scan_window: "Ctrl+Alt+T".to_string(),
            toggle_lock: "Ctrl+Alt+L".to_string(),
            toggle_visibility: "Ctrl+Alt+H".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub poll_interval_ms: u64,
    pub debounce_ms: u64,
    pub diff_threshold: f32,
    pub ocr_engine: OcrEngineKind,
    pub winrt_language: String,
    pub translator_engine: TranslatorEngineKind,
    pub persist_translation_cache: bool,
    pub cache_max_entries: usize,
    pub cache_max_mb: u32,
    pub snapshot_cache_max_entries: usize,
    pub snapshot_cache_max_mb: u32,
    pub offline_fallback_enabled: bool,
    pub offline_idle_unload_secs: u64,
    pub api_endpoint: String,
    pub api_model: String,
    pub encrypted_api_key: String,
    pub local_llm_endpoint: String,
    pub local_llm_model: String,
    pub overlay: OverlayConfig,
    pub hotkeys: HotkeyConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            poll_interval_ms: 500,
            debounce_ms: 180,
            diff_threshold: 4.5,
            ocr_engine: OcrEngineKind::AutoOnnx,
            winrt_language: "auto".to_string(),
            translator_engine: TranslatorEngineKind::GoogleFree,
            persist_translation_cache: true,
            cache_max_entries: 2048,
            cache_max_mb: 4,
            snapshot_cache_max_entries: 16,
            snapshot_cache_max_mb: 48,
            offline_fallback_enabled: true,
            offline_idle_unload_secs: 300,
            api_endpoint: String::new(),
            api_model: "gemini-2.0-flash".to_string(),
            encrypted_api_key: String::new(),
            local_llm_endpoint: "http://localhost:11434/v1/chat/completions".to_string(),
            local_llm_model: "qwen2.5:3b".to_string(),
            overlay: OverlayConfig::default(),
            hotkeys: HotkeyConfig::default(),
        }
    }
}

impl AppConfig {
    pub fn app_data_dir() -> PathBuf {
        if let Ok(appdata) = std::env::var("APPDATA") {
            if !appdata.trim().is_empty() {
                return PathBuf::from(appdata).join("AppLayerTranslator");
            }
        }
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            if !xdg.trim().is_empty() {
                return PathBuf::from(xdg).join("app-layer-translator");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            if !home.trim().is_empty() {
                return PathBuf::from(home).join(".config").join("app-layer-translator");
            }
        }
        PathBuf::from(".").join("config")
    }

    pub fn default_config_path() -> PathBuf {
        Self::app_data_dir().join("config.toml")
    }

    pub fn models_dir() -> PathBuf {
        Self::app_data_dir().join("models")
    }

    pub fn translation_cache_path() -> PathBuf {
        Self::app_data_dir().join("translation_cache.tsv")
    }

    pub fn load_or_default(path: &Path) -> Result<Self, ConfigError> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let content = fs::read_to_string(path)?;
        let cfg: Self = toml::from_str(&content)?;
        Ok(cfg.sanitized())
    }

    pub fn save_to(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let serialized = toml::to_string_pretty(&self.clone().sanitized())?;
        fs::write(path, serialized)?;
        Ok(())
    }

    pub fn sanitized(mut self) -> Self {
        self.poll_interval_ms = self.poll_interval_ms.clamp(150, 5000);
        self.debounce_ms = self.debounce_ms.clamp(50, 2000);
        self.diff_threshold = self.diff_threshold.clamp(0.5, 50.0);
        self.cache_max_entries = self.cache_max_entries.clamp(50, 20_000);
        self.cache_max_mb = self.cache_max_mb.clamp(1, 64);
        self.snapshot_cache_max_entries = self.snapshot_cache_max_entries.clamp(4, 64);
        self.snapshot_cache_max_mb = self.snapshot_cache_max_mb.clamp(8, 256);
        self.offline_idle_unload_secs = self.offline_idle_unload_secs.clamp(30, 3600);
        self.overlay.bg_opacity = self.overlay.bg_opacity.clamp(0.25, 0.98);
        self.overlay.font_size = self.overlay.font_size.clamp(10.0, 48.0);
        if self.overlay.font_family.trim().is_empty() {
            self.overlay.font_family = "Segoe UI".to_string();
        }
        self
    }

    pub fn set_api_key(&mut self, plaintext: &str) -> Result<(), ConfigError> {
        if plaintext.trim().is_empty() {
            self.encrypted_api_key.clear();
            return Ok(());
        }
        self.encrypted_api_key = encrypt_secret(plaintext.trim())?;
        Ok(())
    }

    pub fn get_api_key(&self) -> Result<Option<String>, ConfigError> {
        if self.encrypted_api_key.trim().is_empty() {
            return Ok(None);
        }
        let plain = decrypt_secret(&self.encrypted_api_key)?;
        if plain.trim().is_empty() {
            Ok(None)
        } else {
            Ok(Some(plain))
        }
    }
}

#[cfg(windows)]
pub fn encrypt_secret(plaintext: &str) -> Result<String, ConfigError> {
    use std::ptr::null_mut;
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let mut input = plaintext.as_bytes().to_vec();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: input.len() as u32,
        pbData: input.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();

    unsafe {
        CryptProtectData(
            &in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .map_err(|e| ConfigError::Crypto(format!("CryptProtectData failed: {e}")))?;

        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let encoded = BASE64.encode(slice);
        let _ = LocalFree(HLOCAL(out_blob.pbData.cast::<std::ffi::c_void>()));
        let _ = null_mut::<u8>();
        Ok(encoded)
    }
}

#[cfg(windows)]
pub fn decrypt_secret(encoded: &str) -> Result<String, ConfigError> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let mut cipher = BASE64.decode(encoded.trim())?;
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: cipher.len() as u32,
        pbData: cipher.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();

    unsafe {
        CryptUnprotectData(
            &in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .map_err(|e| ConfigError::Crypto(format!("CryptUnprotectData failed: {e}")))?;

        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let result = String::from_utf8(slice.to_vec())
            .map_err(|e| ConfigError::Crypto(format!("Invalid UTF-8 in secret: {e}")));
        let _ = LocalFree(HLOCAL(out_blob.pbData.cast::<std::ffi::c_void>()));
        result
    }
}

#[cfg(not(windows))]
pub fn encrypt_secret(plaintext: &str) -> Result<String, ConfigError> {
    // Portable obfuscated stub used only on non-Windows hosts for unit testing.
    let key = b"app-layer-translator-test-stub";
    let xored: Vec<u8> = plaintext
        .as_bytes()
        .iter()
        .enumerate()
        .map(|(i, b)| b ^ key[i % key.len()])
        .collect();
    Ok(format!("stub:{}", BASE64.encode(xored)))
}

#[cfg(not(windows))]
pub fn decrypt_secret(encoded: &str) -> Result<String, ConfigError> {
    let payload = encoded
        .strip_prefix("stub:")
        .ok_or_else(|| ConfigError::Crypto("Missing non-Windows stub prefix".to_string()))?;
    let bytes = BASE64.decode(payload)?;
    let key = b"app-layer-translator-test-stub";
    let plain: Vec<u8> = bytes
        .iter()
        .enumerate()
        .map(|(i, b)| b ^ key[i % key.len()])
        .collect();
    String::from_utf8(plain).map_err(|e| ConfigError::Crypto(format!("Invalid UTF-8: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_roundtrip_toml() {
        let mut cfg = AppConfig::default();
        cfg.poll_interval_ms = 350;
        cfg.translator_engine = TranslatorEngineKind::Gemini;
        cfg.overlay.region = Some(ScreenRect {
            x: 100,
            y: 200,
            width: 640,
            height: 360,
        });

        let raw = toml::to_string_pretty(&cfg).expect("serialize");
        let parsed: AppConfig = toml::from_str(&raw).expect("deserialize");
        assert_eq!(cfg, parsed);
    }

    #[test]
    fn load_missing_file_returns_default() {
        let path = PathBuf::from("/tmp/non_existent_app_layer_translator_cfg_12345.toml");
        let cfg = AppConfig::load_or_default(&path).expect("default");
        assert_eq!(cfg, AppConfig::default());
    }

    #[test]
    fn sanitize_clamps_out_of_range_values() {
        let mut cfg = AppConfig::default();
        cfg.poll_interval_ms = 10;
        cfg.cache_max_entries = 5;
        cfg.cache_max_mb = 500;
        cfg.snapshot_cache_max_entries = 1;
        cfg.snapshot_cache_max_mb = 1024;
        cfg.overlay.bg_opacity = 5.0;
        cfg.overlay.font_size = 2.0;
        let clean = cfg.sanitized();
        assert_eq!(clean.poll_interval_ms, 150);
        assert_eq!(clean.cache_max_entries, 50);
        assert_eq!(clean.cache_max_mb, 64);
        assert_eq!(clean.snapshot_cache_max_entries, 4);
        assert_eq!(clean.snapshot_cache_max_mb, 256);
        assert_eq!(clean.overlay.bg_opacity, 0.98);
        assert_eq!(clean.overlay.font_size, 10.0);
    }

    #[test]
    fn secret_roundtrip_works() {
        let mut cfg = AppConfig::default();
        cfg.set_api_key("AIzaSyDummyKey12345").expect("encrypt");
        assert!(!cfg.encrypted_api_key.is_empty());
        assert_ne!(cfg.encrypted_api_key, "AIzaSyDummyKey12345");
        let got = cfg.get_api_key().expect("decrypt");
        assert_eq!(got.as_deref(), Some("AIzaSyDummyKey12345"));
    }
}
