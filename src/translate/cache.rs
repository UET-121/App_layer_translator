use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::num::NonZeroUsize;
use std::path::PathBuf;

use lru::LruCache;

use crate::ocr::layout::normalized_similarity;

const FUZZY_MIN_CHARS: usize = 10;
const FUZZY_SIMILARITY_THRESHOLD: f32 = 0.91;

/// Normalizes a source script string for O(1) cache lookups by collapsing whitespace
/// and normalizing common full-width punctuation variants from OCR.
pub fn normalize_cache_key(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_space = true;

    for ch in text.trim().chars() {
        let mapped = match ch {
            '\u{3000}' | '\t' | '\n' | '\r' => ' ',
            '！' => '!',
            '？' => '?',
            '：' => ':',
            '；' => ';',
            '（' => '(',
            '）' => ')',
            '，' => ',',
            '。' => '.',
            '．' => '.',
            other => other,
        };
        if mapped.is_whitespace() {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
        } else {
            out.push(mapped);
            last_space = false;
        }
    }

    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn escape_tsv_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(ch),
        }
    }
    out
}

fn unescape_tsv_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Persistent + fuzzy LRU cache for translated scripts/UI labels with strict
/// entry count and RAM/disk byte ceilings.
pub struct ScriptTranslationCache {
    lru: LruCache<String, String>,
    max_entries: usize,
    max_bytes: usize,
    current_bytes: usize,
    disk_path: Option<PathBuf>,
    disk_line_count: usize,
    disk_bytes: usize,
}

impl ScriptTranslationCache {
    pub fn open(max_entries: usize, max_bytes: usize, disk_path: Option<PathBuf>) -> Self {
        let clamped_entries = max_entries.max(1);
        let clamped_bytes = max_bytes.max(128);
        let cap = NonZeroUsize::new(clamped_entries).unwrap();
        let mut cache = Self {
            lru: LruCache::new(cap),
            max_entries: clamped_entries,
            max_bytes: clamped_bytes,
            current_bytes: 0,
            disk_path,
            disk_line_count: 0,
            disk_bytes: 0,
        };
        cache.load_from_disk();
        cache
    }

    pub fn len(&self) -> usize {
        self.lru.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lru.is_empty()
    }

    pub fn stats(&self) -> (usize, usize) {
        (self.lru.len(), self.current_bytes)
    }

    pub fn get(&mut self, raw_src: &str) -> Option<String> {
        let norm = normalize_cache_key(raw_src);
        if norm.is_empty() {
            return None;
        }
        if let Some(hit) = self.lru.get(&norm) {
            return Some(hit.clone());
        }

        let norm_len = norm.chars().count();
        if norm_len < FUZZY_MIN_CHARS {
            return None;
        }

        let mut candidate_match: Option<(f32, String)> = None;
        let mut evaluated = 0usize;
        for (existing_key, val) in self.lru.iter().take(256) {
            let ex_len = existing_key.chars().count();
            if ex_len.abs_diff(norm_len) > 1 {
                continue;
            }
            evaluated += 1;
            let sim = normalized_similarity(&norm, existing_key);
            if sim >= FUZZY_SIMILARITY_THRESHOLD {
                match &candidate_match {
                    Some((best_sim, _)) if sim <= *best_sim => {}
                    _ => candidate_match = Some((sim, val.clone())),
                }
            }
            if evaluated >= 24 {
                break;
            }
        }

        if let Some((_, val)) = candidate_match {
            self.insert_ram_only(norm, val.clone());
            return Some(val);
        }
        None
    }

    pub fn put(&mut self, raw_src: &str, translated: String) {
        let norm = normalize_cache_key(raw_src);
        if norm.is_empty() || translated.trim().is_empty() {
            return;
        }
        let entry_bytes = norm.len() + translated.len();
        if entry_bytes > self.max_bytes / 2 {
            return;
        }
        let already_same = self
            .lru
            .peek(&norm)
            .map(|prev| prev == &translated)
            .unwrap_or(false);

        self.insert_ram_only(norm.clone(), translated.clone());

        if !already_same {
            self.append_to_disk(&norm, &translated);
        }
    }

    pub fn clear(&mut self) {
        self.lru.clear();
        self.current_bytes = 0;
        self.disk_line_count = 0;
        self.disk_bytes = 0;
        if let Some(path) = &self.disk_path {
            let _ = fs::remove_file(path);
        }
    }

    fn insert_ram_only(&mut self, norm_key: String, translated: String) {
        let new_bytes = norm_key.len() + translated.len();
        if new_bytes > self.max_bytes {
            return;
        }

        if let Some(prev) = self.lru.peek(&norm_key) {
            self.current_bytes = self
                .current_bytes
                .saturating_sub(norm_key.len() + prev.len());
        }

        if let Some((ev_k, ev_v)) = self.lru.push(norm_key, translated) {
            if ev_k.len() + ev_v.len() <= self.current_bytes {
                self.current_bytes -= ev_k.len() + ev_v.len();
            } else {
                self.current_bytes = 0;
            }
        }
        self.current_bytes += new_bytes;

        while self.lru.len() > self.max_entries || self.current_bytes > self.max_bytes {
            if let Some((ev_k, ev_v)) = self.lru.pop_lru() {
                self.current_bytes = self
                    .current_bytes
                    .saturating_sub(ev_k.len() + ev_v.len());
            } else {
                break;
            }
        }
    }

    fn load_from_disk(&mut self) {
        let Some(path) = self.disk_path.clone() else {
            return;
        };
        let Ok(file) = fs::File::open(&path) else {
            return;
        };
        self.disk_bytes = fs::metadata(&path).map(|m| m.len() as usize).unwrap_or(0);
        let reader = BufReader::new(file);
        let mut lines = 0usize;
        for line in reader.lines().map_while(Result::ok) {
            lines += 1;
            if let Some((k_esc, v_esc)) = line.split_once('\t') {
                let k = unescape_tsv_field(k_esc);
                let v = unescape_tsv_field(v_esc);
                if !k.is_empty() && !v.is_empty() {
                    self.insert_ram_only(k, v);
                }
            }
        }
        self.disk_line_count = lines;

        if self.disk_bytes > self.max_bytes
            || self.disk_line_count > self.max_entries.saturating_mul(2).max(200)
        {
            self.compact_disk(&path);
        }
    }

    fn append_to_disk(&mut self, norm_key: &str, translated: &str) {
        let Some(path) = self.disk_path.clone() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let line = format!(
            "{}\t{}\n",
            escape_tsv_field(norm_key),
            escape_tsv_field(translated)
        );
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
            if file.write_all(line.as_bytes()).is_ok() {
                self.disk_line_count += 1;
                self.disk_bytes += line.len();
            }
        }

        if self.disk_bytes > self.max_bytes
            || self.disk_line_count > self.max_entries.saturating_mul(2).max(200)
        {
            self.compact_disk(&path);
        }
    }

    fn compact_disk(&mut self, path: &PathBuf) {
        let tmp = path.with_extension("tsv.tmp");
        let Ok(file) = fs::File::create(&tmp) else {
            return;
        };
        let mut writer = BufWriter::new(file);
        let mut count = 0usize;
        let mut bytes = 0usize;

        // Write from LRU -> MRU order (reverse of iter) keeping strictly within max_bytes
        let entries: Vec<(String, String)> = self
            .lru
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (k, v) in entries.into_iter().rev() {
            let line = format!("{}\t{}\n", escape_tsv_field(&k), escape_tsv_field(&v));
            if bytes + line.len() > self.max_bytes {
                continue;
            }
            if writer.write_all(line.as_bytes()).is_ok() {
                count += 1;
                bytes += line.len();
            }
        }
        if writer.flush().is_ok() {
            drop(writer);
            let _ = fs::remove_file(path);
            if fs::rename(&tmp, path).is_ok() {
                self.disk_line_count = count;
                self.disk_bytes = bytes;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_fullwidth_punctuation_and_whitespace() {
        assert_eq!(
            normalize_cache_key("  設 定 ：  完 了 ！ "),
            "設 定 : 完 了 !"
        );
    }

    #[test]
    fn exact_fuzzy_and_persistent_reload_work() {
        let tmp = std::env::temp_dir().join("alt_script_cache_test.tsv");
        let _ = fs::remove_file(&tmp);

        {
            let mut cache = ScriptTranslationCache::open(128, 1024 * 1024, Some(tmp.clone()));
            cache.put("設定画面を保存しました。", "Saved settings screen.".to_string());
            cache.put("Line1\nLine2\tTab", "Translated\nLines\tOk".to_string());

            assert_eq!(
                cache.get("設定画面を保存しました。").as_deref(),
                Some("Saved settings screen.")
            );
            assert_eq!(
                cache.get("設定画面を保存しました,").as_deref(),
                Some("Saved settings screen.")
            );
        }

        {
            let mut reloaded = ScriptTranslationCache::open(128, 1024 * 1024, Some(tmp.clone()));
            assert_eq!(
                reloaded.get("設定画面を保存しました。").as_deref(),
                Some("Saved settings screen.")
            );
            assert_eq!(
                reloaded.get("Line1\nLine2\tTab").as_deref(),
                Some("Translated\nLines\tOk")
            );
            reloaded.clear();
            assert!(reloaded.is_empty());
            assert!(!tmp.exists());
        }
    }

    #[test]
    fn enforces_max_entries_limit() {
        let mut cache = ScriptTranslationCache::open(5, 1024 * 1024, None);
        for i in 0..20 {
            cache.put(&format!("key_{i}"), format!("val_{i}"));
        }
        assert_eq!(cache.len(), 5);
        assert!(cache.get("key_0").is_none());
        assert_eq!(cache.get("key_19").as_deref(), Some("val_19"));
    }

    #[test]
    fn enforces_byte_ceiling_in_ram_and_disk() {
        let tmp = std::env::temp_dir().join("alt_script_cache_cap_test.tsv");
        let _ = fs::remove_file(&tmp);

        let mut cache = ScriptTranslationCache::open(1000, 300, Some(tmp.clone()));
        for i in 0..15 {
            cache.put(&format!("src_item_{i:02}"), "X".repeat(60));
        }
        let (_count, ram_bytes) = cache.stats();
        assert!(ram_bytes <= 300, "ram_bytes={ram_bytes}");
        let disk_size = fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
        assert!(disk_size <= 300, "disk_size={disk_size}");

        cache.clear();
    }
}
