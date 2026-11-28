//! Reliable-stream messages (control, input, cursor, stats).

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum ClientMsg {
    /// First message on the control stream. `pin` is required only while the
    /// client is not yet in the host's allow-list.
    Hello { name: String, pin: Option<String> },
    Input { sent_us: u64, ev: InputEvent },
    RequestKeyframe,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub enum InputEvent {
    /// Absolute position normalised to 0..=65535 on both axes of the remote display.
    MouseMove { x: u16, y: u16 },
    /// 1 = left, 2 = middle, 3 = right, 8 = back, 9 = forward (X11 numbering).
    MouseButton { button: u8, down: bool },
    /// Scroll in wheel "clicks" (positive = up / right).
    Wheel { dx: i16, dy: i16 },
    /// USB HID usage code (keyboard page 0x07): layout-independent physical key.
    Key { hid: u16, down: bool },
    /// Sent on focus loss / disconnect so no key stays stuck on the host.
    ReleaseAll,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum HostMsg {
    Welcome { width: u32, height: u32, host_name: String },
    Rejected { reason: String },
    /// ARGB8888 cursor image, sent only when its serial changes.
    CursorShape { serial: u32, width: u16, height: u16, hot_x: u16, hot_y: u16, argb: Vec<u32> },
    /// Host-side pointer position (pixels), sent when it changes.
    CursorPos { x: i32, y: i32 },
    Stats(HostStats),
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct HostStats {
    pub fps: f32,
    pub kbps: f32,
    pub target_kbps: u32,
    /// Host process CPU, % of one core.
    pub cpu_pct_core: f32,
    pub capture_ms: f32,
    pub convert_ms: f32,
    pub encode_ms: f32,
    pub skipped_unchanged: u32,
    pub skipped_congestion: u32,
    pub skipped_encoder: u32,
    pub keyframes: u32,
    pub rtt_ms: f32,
    pub input_latency_ms: f32,
}

pub fn encode<T: Serialize>(m: &T) -> Vec<u8> {
    let body = bincode::serialize(m).expect("serialize");
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    out
}

const MAX_MSG: usize = 1 << 20;

pub async fn write<T: Serialize>(s: &mut quinn::SendStream, m: &T) -> Result<()> {
    s.write_all(&encode(m)).await?;
    Ok(())
}

pub async fn read<T: DeserializeOwned>(s: &mut quinn::RecvStream) -> Result<Option<T>> {
    let mut len = [0u8; 4];
    match s.read_exact(&mut len).await {
        Ok(()) => {}
        Err(quinn::ReadExactError::FinishedEarly(0)) => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_MSG {
        bail!("message too large: {len}");
    }
    let mut buf = vec![0u8; len];
    s.read_exact(&mut buf).await?;
    Ok(Some(bincode::deserialize(&buf)?))
}
