#[cfg(windows)]
pub mod inplace_overlay;
#[cfg(windows)]
pub mod region_hud;
#[cfg(windows)]
pub mod region_selector;
#[cfg(windows)]
pub mod renderer;

use crate::capture::ScreenRect;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InPlaceBox {
    pub rect: ScreenRect,
    pub text: String,
    pub bg_rgb: (u8, u8, u8),
    pub fg_rgb: (u8, u8, u8),
}
