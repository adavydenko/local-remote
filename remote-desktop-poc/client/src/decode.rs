//! H.264 decode thread: every frame is decoded (P-frames depend on each other),
//! but only the newest decoded picture is handed to the UI (latest wins).

use std::{
    sync::{Arc, atomic::Ordering, mpsc as std_mpsc},
    time::Instant,
};

use openh264::{decoder::Decoder, formats::YUVSource};
use proto::{barcode, frag::Frame, msg::ClientMsg, now_us};
use tokio::sync::mpsc;
use winit::event_loop::EventLoopProxy;

use crate::{Shared, UserEvent};

pub struct Picture {
    pub width: usize,
    pub height: usize,
    /// 0x00RRGGBB, the layout softbuffer presents.
    pub xrgb: Vec<u32>,
    pub frame_id: u32,
    pub bytes: usize,
    pub keyframe: bool,
    pub capture_us: u64,
    pub encoded_us: u64,
    pub complete_us: u64,
    pub decoded_us: u64,
    pub decode_us: u64,
    /// Timestamp barcode drawn by the `pattern` tool, if visible at (0, 0).
    pub barcode_ms: Option<u32>,
}

pub fn run(
    frames: std_mpsc::Receiver<Frame>,
    shared: Arc<Shared>,
    proxy: EventLoopProxy<UserEvent>,
    out_tx: mpsc::UnboundedSender<ClientMsg>,
) {
    let mut dec = Decoder::new().expect("openh264 decoder");
    let mut rgba = Vec::new();
    for f in frames {
        let t = Instant::now();
        let yuv = match dec.decode(&f.data) {
            Ok(Some(y)) => y,
            Ok(None) => continue,
            Err(e) => {
                eprintln!("decode error on frame {}: {e}", f.frame_id);
                let _ = out_tx.send(ClientMsg::RequestKeyframe);
                continue;
            }
        };
        let (w, h) = yuv.dimensions();
        rgba.resize(w * h * 4, 0);
        yuv.write_rgba8(&mut rgba);
        let xrgb: Vec<u32> = rgba.as_chunks::<4>().0.iter().map(|p| (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32).collect();
        let decode_us = t.elapsed().as_micros() as u64;
        let barcode_ms = barcode::decode(&xrgb, w, 0, 0);
        let pic = Picture {
            width: w,
            height: h,
            xrgb,
            frame_id: f.frame_id,
            bytes: f.data.len(),
            keyframe: f.keyframe,
            capture_us: f.capture_us,
            encoded_us: f.encoded_us,
            complete_us: f.complete_us,
            decoded_us: now_us(),
            decode_us,
            barcode_ms,
        };
        if shared.latest.lock().unwrap().replace(pic).is_some() {
            shared.display_skipped.fetch_add(1, Ordering::Relaxed);
        }
        let _ = proxy.send_event(UserEvent::Frame);
    }
}
