use thiserror::Error;

#[cfg(windows)]
use crate::config::HotkeyConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeyAction {
    SelectRegion = 1,
    ToggleRealtime = 2,
    ScanWindow = 3,
    ToggleLock = 4,
    ToggleVisibility = 5,
}

impl HotkeyAction {
    pub fn from_id(id: i32) -> Option<Self> {
        match id {
            1 => Some(Self::SelectRegion),
            2 => Some(Self::ToggleRealtime),
            3 => Some(Self::ScanWindow),
            4 => Some(Self::ToggleLock),
            5 => Some(Self::ToggleVisibility),
            _ => None,
        }
    }
}

#[derive(Debug, Error)]
pub enum HotkeyError {
    #[error("Invalid hotkey specification '{0}'")]
    InvalidSpec(String),
    #[error("Failed to register hotkey '{0}': {1}")]
    RegisterFailed(String, String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeySpec {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub vk: u32,
}

impl HotkeySpec {
    pub fn parse(raw: &str) -> Result<Self, HotkeyError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(HotkeyError::InvalidSpec(raw.to_string()));
        }

        let mut spec = Self {
            ctrl: false,
            alt: false,
            shift: false,
            win: false,
            vk: 0,
        };

        for part in trimmed.split('+').map(|s| s.trim()).filter(|s| !s.is_empty()) {
            let upper = part.to_ascii_uppercase();
            match upper.as_str() {
                "CTRL" | "CONTROL" => spec.ctrl = true,
                "ALT" => spec.alt = true,
                "SHIFT" => spec.shift = true,
                "WIN" | "SUPER" => spec.win = true,
                _ => {
                    if spec.vk != 0 {
                        return Err(HotkeyError::InvalidSpec(raw.to_string()));
                    }
                    spec.vk = parse_vk(&upper)
                        .ok_or_else(|| HotkeyError::InvalidSpec(raw.to_string()))?;
                }
            }
        }

        if spec.vk == 0 {
            return Err(HotkeyError::InvalidSpec(raw.to_string()));
        }
        Ok(spec)
    }

    pub fn win32_modifiers(&self) -> u32 {
        // MOD_ALT=0x1, MOD_CONTROL=0x2, MOD_SHIFT=0x4, MOD_WIN=0x8, MOD_NOREPEAT=0x4000
        let mut mods = 0x4000u32;
        if self.alt {
            mods |= 0x0001;
        }
        if self.ctrl {
            mods |= 0x0002;
        }
        if self.shift {
            mods |= 0x0004;
        }
        if self.win {
            mods |= 0x0008;
        }
        mods
    }
}

fn parse_vk(token: &str) -> Option<u32> {
    if token.len() == 1 {
        let ch = token.as_bytes()[0];
        if ch.is_ascii_alphanumeric() {
            return Some(ch as u32);
        }
    }
    if let Some(num) = token.strip_prefix('F') {
        if let Ok(n) = num.parse::<u32>() {
            if (1..=24).contains(&n) {
                return Some(0x70 + (n - 1));
            }
        }
    }
    match token {
        "SPACE" => Some(0x20),
        "ENTER" | "RETURN" => Some(0x0D),
        "ESC" | "ESCAPE" => Some(0x1B),
        "TAB" => Some(0x09),
        "LEFT" => Some(0x25),
        "UP" => Some(0x26),
        "RIGHT" => Some(0x27),
        "DOWN" => Some(0x28),
        "INSERT" => Some(0x2D),
        "DELETE" | "DEL" => Some(0x2E),
        "HOME" => Some(0x24),
        "END" => Some(0x23),
        _ => None,
    }
}

#[cfg(windows)]
pub struct HotkeyManager {
    hwnd: windows::Win32::Foundation::HWND,
    registered_ids: Vec<i32>,
}

#[cfg(windows)]
impl HotkeyManager {
    pub fn new(hwnd: windows::Win32::Foundation::HWND) -> Self {
        Self {
            hwnd,
            registered_ids: Vec::new(),
        }
    }

    pub fn register_all(&mut self, cfg: &HotkeyConfig) -> Vec<String> {
        use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, HOT_KEY_MODIFIERS};

        self.unregister_all();
        let pairs = [
            (HotkeyAction::SelectRegion, &cfg.select_region),
            (HotkeyAction::ToggleRealtime, &cfg.toggle_realtime),
            (HotkeyAction::ScanWindow, &cfg.scan_window),
            (HotkeyAction::ToggleLock, &cfg.toggle_lock),
            (HotkeyAction::ToggleVisibility, &cfg.toggle_visibility),
        ];

        let mut warnings = Vec::new();
        for (action, text) in pairs {
            match HotkeySpec::parse(text) {
                Ok(spec) => {
                    let id = action as i32;
                    let res = unsafe {
                        RegisterHotKey(
                            self.hwnd,
                            id,
                            HOT_KEY_MODIFIERS(spec.win32_modifiers()),
                            spec.vk,
                        )
                    };
                    if res.is_ok() {
                        self.registered_ids.push(id);
                    } else {
                        warnings.push(format!("Could not register hotkey '{text}': {:?}", res.err()));
                    }
                }
                Err(e) => warnings.push(e.to_string()),
            }
        }
        warnings
    }

    pub fn unregister_all(&mut self) {
        use windows::Win32::UI::Input::KeyboardAndMouse::UnregisterHotKey;
        for id in self.registered_ids.drain(..) {
            unsafe {
                let _ = UnregisterHotKey(self.hwnd, id);
            }
        }
    }
}

#[cfg(windows)]
impl Drop for HotkeyManager {
    fn drop(&mut self) {
        self.unregister_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_hotkeys() {
        let spec = HotkeySpec::parse("Ctrl+Alt+T").expect("parse");
        assert!(spec.ctrl);
        assert!(spec.alt);
        assert!(!spec.shift);
        assert_eq!(spec.vk, b'T' as u32);
        assert_eq!(spec.win32_modifiers(), 0x4000 | 0x0002 | 0x0001);

        let f_spec = HotkeySpec::parse("Shift + F9").expect("parse f9");
        assert!(f_spec.shift);
        assert_eq!(f_spec.vk, 0x70 + 8);
    }

    #[test]
    fn rejects_invalid_hotkey() {
        assert!(HotkeySpec::parse("Ctrl+Alt").is_err());
        assert!(HotkeySpec::parse("").is_err());
        assert!(HotkeySpec::parse("Ctrl+UnknownKey").is_err());
    }
}
