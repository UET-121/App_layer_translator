#[cfg(windows)]
pub mod settings_dialog;
#[cfg(windows)]
pub mod toolbar;
#[cfg(windows)]
pub mod tray;

use crate::capture::{CachedSnapshot, ScreenRect};
use crate::config::AppConfig;

pub const WM_APP_UI_EVENT: u32 = 0x8000 + 1;
pub const WM_APP_TRAY_CALLBACK: u32 = 0x8000 + 2;
pub const WM_APP_SETTINGS_SAVED: u32 = 0x8000 + 3;
pub const WM_APP_DOWNLOAD_MODELS: u32 = 0x8000 + 4;
pub const WM_APP_CLEAR_CACHE: u32 = 0x8000 + 5;

pub const CMD_TOGGLE_REALTIME: u16 = 1001;
pub const CMD_SELECT_REGION: u16 = 1002;
pub const CMD_SCAN_WINDOW: u16 = 1003;
pub const CMD_TOGGLE_LOCK: u16 = 1004;
pub const CMD_TOGGLE_VISIBILITY: u16 = 1005;
pub const CMD_TOGGLE_TOOLBAR: u16 = 1006;
pub const CMD_OPEN_SETTINGS: u16 = 1007;
pub const CMD_EXIT: u16 = 1008;
pub const CMD_PICK_APP: u16 = 1009;
pub const CMD_TOGGLE_SNAPSHOT_BACKDROP: u16 = 1010;
pub const CMD_TOGGLE_REGION_STYLE: u16 = 1011;
pub const CMD_CLEAR_CACHE: u16 = 1012;

pub const CMD_SELECT_APP_AUTO: u16 = 3000;
pub const CMD_SELECT_APP_FIRST: u16 = 3001;
pub const CMD_SELECT_APP_LAST: u16 = 3099;

#[derive(Debug, Clone)]
pub enum AppCommand {
    SetRegion(ScreenRect),
    SetTargetWindow(Option<isize>),
    SetRealtimeRunning(bool),
    ScanWindow(Option<isize>),
    ReloadConfig(AppConfig),
    DownloadOnnxModels,
    ClearCache,
    Shutdown,
}

#[derive(Debug, Clone)]
pub enum UiEvent {
    RegionTranslation {
        text: String,
        snapshot: CachedSnapshot,
        badge: String,
    },
    InPlaceTranslation {
        snapshot: CachedSnapshot,
        badge: String,
    },
    StatusText(String),
    ModelDownloadStatus(String),
    ErrorNotice(String),
}
