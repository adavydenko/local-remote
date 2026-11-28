//! Experiment: whole-frame H.264 vs. sending only changed tiles.
//!
//! Captures the X11 display like the host does and, for every changed frame,
//! measures the bytes and CPU time of:
//!   * H.264 (the host's openh264 encoder and settings, 8 Mbit/s cap),
//!   * changed 128x128 tiles: zstd of raw pixels, zstd of the XOR delta against
//!     the previous frame, PNG, and JPEG q80 (lossy, comparable to H.264),
//!   * dirty-area fraction at 64/128/256 px tile sizes.

#[allow(dead_code)]
#[path = "../../host/src/capture/mod.rs"]
mod capture;
#[allow(dead_code)]
#[path = "../../host/src/encode.rs"]
mod encode;

use std::time::{Duration, Instant};

use anyhow::Result;
use clap::Parser;
use encode::{EncoderSettings, OpenH264Encoder, VideoEncoder};

#[derive(Parser)]
struct Args {
    #[arg(long, default_value_t = 15)]
    seconds: u64,
    #[arg(long, default_value_t = 60.0)]
    fps: f32,
    #[arg(long, default_value_t = 8000)]
    bitrate_kbps: u32,
    #[arg(long, default_value_t = 128)]
    tile: usize,
    #[arg(long, default_value_t = 80)]
    jpeg_quality: u8,
}

/// Bytes added per tile on the wire: x, y, w, h as u16.
const TILE_HEADER: usize = 8;

#[derive(Default)]
struct Totals {
    frames: u64,
    h264_bytes: u64,
    h264_us: u64,
    h264_skipped: u64,
    dirty_tiles: u64,
    diff_us: u64,
    zstd_raw_bytes: u64,
    zstd_raw_us: u64,
    zstd_xor_bytes: u64,
    zstd_xor_us: u64,
    png_bytes: u64,
    png_us: u64,
    jpeg_bytes: u64,
    jpeg_us: u64,
    dirty_area: [f64; 3],
}

fn dirty_tiles(cur: &[u8], prev: &[u8], w: usize, h: usize, t: usize) -> Vec<(usize, usize, usize, usize)> {
    let mut out = vec![];
    for ty in (0..h).step_by(t) {
        for tx in (0..w).step_by(t) {
            let (tw, th) = (t.min(w - tx), t.min(h - ty));
            let changed = (ty..ty + th).any(|y| {
                let o = (y * w + tx) * 4;
                cur[o..o + tw * 4] != prev[o..o + tw * 4]
            });
            if changed {
                out.push((tx, ty, tw, th));
            }
        }
    }
    out
}

fn tile_pixels(buf: &[u8], w: usize, (tx, ty, tw, th): (usize, usize, usize, usize)) -> Vec<u8> {
    let mut v = Vec::with_capacity(tw * th * 4);
    for y in ty..ty + th {
        let o = (y * w + tx) * 4;
        v.extend_from_slice(&buf[o..o + tw * 4]);
    }
    v
}

fn timed<T>(acc: &mut u64, f: impl FnOnce() -> T) -> T {
    let t = Instant::now();
    let r = f();
    *acc += t.elapsed().as_micros() as u64;
    r
}

fn main() -> Result<()> {
    let a = Args::parse();
    let mut cap = capture::open_default()?;
    let (w, h) = cap.size();
    let (w, h) = (w as usize, h as usize);
    let mut enc = OpenH264Encoder::new(&EncoderSettings {
        bitrate_bps: a.bitrate_kbps * 1000,
        max_fps: a.fps,
        threads: 2,
    })?;
    let interval = Duration::from_secs_f32(1.0 / a.fps);
    let mut prev: Option<Vec<u8>> = None;
    let mut t = Totals::default();
    let start = Instant::now();
    let mut next = Instant::now();

    while start.elapsed() < Duration::from_secs(a.seconds) {
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        }
        next = (next + interval).max(Instant::now());
        let Some(frame) = cap.capture()? else { continue };
        let cur = frame.bgra.to_vec();
        let Some(p) = prev.as_ref() else {
            // First frame: both approaches send a full picture; not counted.
            enc.encode(&frame)?;
            prev = Some(cur);
            continue;
        };
        if *p == cur {
            continue;
        }
        t.frames += 1;

        let e = timed(&mut t.h264_us, || enc.encode(&frame))?;
        t.h264_bytes += e.data.len() as u64;
        t.h264_skipped += e.data.is_empty() as u64;

        let tiles = timed(&mut t.diff_us, || dirty_tiles(&cur, p, w, h, a.tile));
        t.dirty_tiles += tiles.len() as u64;
        for (i, size) in [64usize, 128, 256].iter().enumerate() {
            let area: usize = dirty_tiles(&cur, p, w, h, *size).iter().map(|r| r.2 * r.3).sum();
            t.dirty_area[i] += area as f64 / (w * h) as f64;
        }
        let header = (tiles.len() * TILE_HEADER) as u64;

        let raw: Vec<u8> = tiles.iter().flat_map(|&r| tile_pixels(&cur, w, r)).collect();
        t.zstd_raw_bytes += header + timed(&mut t.zstd_raw_us, || zstd::bulk::compress(&raw, 1))?.len() as u64;

        let xor: Vec<u8> = {
            let old: Vec<u8> = tiles.iter().flat_map(|&r| tile_pixels(p, w, r)).collect();
            raw.iter().zip(&old).map(|(a, b)| a ^ b).collect()
        };
        t.zstd_xor_bytes += header + timed(&mut t.zstd_xor_us, || zstd::bulk::compress(&xor, 1))?.len() as u64;

        for &r in &tiles {
            let px = tile_pixels(&cur, w, r);
            let png_len = timed(&mut t.png_us, || -> Result<usize> {
                let rgb: Vec<u8> = px.as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0]]).collect();
                let mut out = Vec::new();
                let mut enc = png::Encoder::new(&mut out, r.2 as u32, r.3 as u32);
                enc.set_color(png::ColorType::Rgb);
                enc.set_compression(png::Compression::Fast);
                enc.write_header()?.write_image_data(&rgb)?;
                Ok(out.len())
            })?;
            t.png_bytes += (TILE_HEADER + png_len) as u64;

            let jpeg_len = timed(&mut t.jpeg_us, || -> Result<usize> {
                let mut out = Vec::new();
                jpeg_encoder::Encoder::new(&mut out, a.jpeg_quality).encode(
                    &px,
                    r.2 as u16,
                    r.3 as u16,
                    jpeg_encoder::ColorType::Bgra,
                )?;
                Ok(out.len())
            })?;
            t.jpeg_bytes += (TILE_HEADER + jpeg_len) as u64;
        }
        prev = Some(cur);
    }

    let secs = start.elapsed().as_secs_f64();
    let n = t.frames.max(1) as f64;
    let kbps = |b: u64| b as f64 * 8.0 / 1000.0 / secs;
    let ms = |us: u64| us as f64 / 1000.0 / n;
    let total_tiles = w.div_ceil(a.tile) * h.div_ceil(a.tile);
    let summary = serde_json::json!({
        "resolution": format!("{w}x{h}"),
        "changed_frames": t.frames,
        "changed_fps": t.frames as f64 / secs,
        "h264_frames_skipped_by_rc": t.h264_skipped,
        "dirty_tiles_per_frame": t.dirty_tiles as f64 / n,
        "tiles_per_screen": total_tiles,
        "dirty_area_pct": { "64": 100.0 * t.dirty_area[0] / n, "128": 100.0 * t.dirty_area[1] / n, "256": 100.0 * t.dirty_area[2] / n },
        "kbps": {
            "h264": kbps(t.h264_bytes),
            "tiles_zstd_raw": kbps(t.zstd_raw_bytes),
            "tiles_zstd_xor": kbps(t.zstd_xor_bytes),
            "tiles_png": kbps(t.png_bytes),
            "tiles_jpeg_q": kbps(t.jpeg_bytes),
        },
        "ms_per_frame": {
            "h264_convert_encode": ms(t.h264_us),
            "tile_diff": ms(t.diff_us),
            "zstd_raw": ms(t.zstd_raw_us),
            "zstd_xor": ms(t.zstd_xor_us),
            "png": ms(t.png_us),
            "jpeg": ms(t.jpeg_us),
        },
    });
    println!("{summary}");
    Ok(())
}
