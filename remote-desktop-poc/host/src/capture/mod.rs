//! Screen capture backends.
//!
//! Linux: X11 MIT-SHM (`x11.rs`). Windows: DXGI Desktop Duplication (`dxgi.rs`,
//! compile-checked scaffold). macOS ScreenCaptureKit / Wayland PipeWire would
//! be further implementations of [`Capturer`].

use anyhow::Result;

#[cfg(target_os = "linux")]
mod x11;
#[cfg(windows)]
mod dxgi;

/// Tightly packed BGRA (`stride == width * 4`), the native layout of both X11
/// 24/32-bit visuals and DXGI `B8G8R8A8`.
pub struct Frame<'a> {
    pub width: u32,
    pub height: u32,
    pub bgra: &'a [u8],
}

pub struct CursorState {
    pub x: i32,
    pub y: i32,
    /// Changes whenever the cursor image changes.
    pub serial: u32,
    pub width: u16,
    pub height: u16,
    pub hot_x: u16,
    pub hot_y: u16,
    pub argb: Vec<u32>,
}

pub trait Capturer: Send {
    fn size(&self) -> (u32, u32);
    /// `Ok(None)` means the backend *knows* nothing changed (e.g. DXGI timeout).
    /// Backends without damage info always return a frame; the caller diffs it.
    fn capture(&mut self) -> Result<Option<Frame<'_>>>;
    /// Cursor is captured separately so the client can draw it locally.
    fn cursor(&mut self) -> Result<Option<CursorState>>;
}

pub fn open_default() -> Result<Box<dyn Capturer>> {
    #[cfg(target_os = "linux")]
    return Ok(Box::new(x11::X11Capturer::new()?));
    #[cfg(windows)]
    return Ok(Box::new(dxgi::DxgiCapturer::new(0)?));
    #[cfg(not(any(target_os = "linux", windows)))]
    anyhow::bail!("no capture backend for this OS")
}
