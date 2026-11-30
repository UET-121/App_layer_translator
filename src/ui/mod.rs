#[cfg(windows)]
pub mod settings_dialog;
#[cfg(windows)]
pub mod toolbar;
#[cfg(windows)]
pub mod tray;

use crate::capture::ScreenRect;
use crate::config::AppConfig;
use crate::overlay::InPlaceBox;

pub const WM_APP_UI_EVENT: u32 = 0x8000 + 1;
pub const WM_APP_TRAY_CALLBACK: u32 = 0x8000 + 2;
pub const WM_APP_SETTINGS_SAVED: u32 = 0x8000 + 3;
pub const WM_APP_DOWNLOAD_MODELS: u32 = 0x8000 + 4;

pub const CMD_TOGGLE_REALTIME: u16 = 1001;
pub const CMD_SELECT_REGION: u16 = 1002;
pub const CMD_SCAN_WINDOW: u16 = 1003;
pub const CMD_TOGGLE_LOCK: u16 = 1004;
pub const CMD_TOGGLE_VISIBILITY: u16 = 1005;
pub const CMD_TOGGLE_TOOLBAR: u16 = 1006;
pub const CMD_OPEN_SETTINGS: u16 = 1007;
pub const CMD_EXIT: u16 = 1008;

#[derive(Debug, Clone)]
pub enum AppCommand {
    SetRegion(ScreenRect),
    SetRealtimeRunning(bool),
    ScanActiveWindow,
    ReloadConfig(AppConfig),
    DownloadOnnxModels,
    Shutdown,
}

#[derive(Debug, Clone)]
pub enum UiEvent {
    RegionTranslation {
        text: String,
        badge: String,
    },
    InPlaceTranslation {
        target_hwnd: isize,
        window_rect: ScreenRect,
        boxes: Vec<InPlaceBox>,
        badge: String,
    },
    StatusText(String),
    ModelDownloadStatus(String),
    ErrorNotice(String),
}
