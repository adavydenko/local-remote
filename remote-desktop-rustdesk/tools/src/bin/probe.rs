//! Glass-to-glass probe for third-party clients (Moonlight, VNC, RDP...).
//!
//! The PoC client decoded the `pattern` barcode from its own decoded frames.
//! A closed client cannot do that, so this tool polls the *client's* X display
//! (MIT-SHM, ~1 kHz, only the 512x32 barcode region) and timestamps every new
//! barcode value it sees: latency = wall clock at detection - value. This
//! covers host screen change -> capture -> encode -> network -> decode ->
//! client present -> pixels in the client X server, plus at most one poll
//! interval (default 1 ms). Display scan-out is excluded, as in the PoC.

use std::{io::Write, ptr::NonNull, time::Duration};

use anyhow::{Context, Result, bail};
use rustdesk_bench_tools::{barcode, now_us};
use clap::Parser;
use x11rb::{
    connection::Connection,
    protocol::{shm::ConnectionExt as _, xproto::ImageFormat},
    rust_connection::RustConnection,
};

#[derive(Parser)]
struct Args {
    #[arg(long, default_value_t = 20.0)]
    duration_s: f64,
    #[arg(long, default_value_t = 1000)]
    poll_us: u64,
    /// Barcode position on the client display; searched for if omitted.
    #[arg(long)]
    at: Option<String>,
    /// Barcode scale on the client display (client window size / stream size).
    #[arg(long, default_value_t = 1.0)]
    scale: f64,
    /// Give up if the barcode does not appear within this many seconds.
    #[arg(long, default_value_t = 30.0)]
    wait_s: f64,
    #[arg(long)]
    csv: Option<String>,
    #[arg(long)]
    summary: Option<String>,
}

struct Shm {
    seg: u32,
    map: NonNull<u8>,
    len: usize,
}

impl Shm {
    fn new(conn: &RustConnection, len: usize) -> Result<Self> {
        let seg = conn.generate_id()?;
        let reply = conn.shm_create_segment(seg, len as u32, false)?.reply()?;
        let fd = std::os::fd::AsRawFd::as_raw_fd(&reply.shm_fd);
        let ptr = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_SHARED, fd, 0) };
        if ptr == libc::MAP_FAILED {
            bail!("mmap shm segment failed");
        }
        Ok(Self { seg, map: NonNull::new(ptr.cast()).unwrap(), len })
    }

    fn grab(&self, conn: &RustConnection, root: u32, x: i16, y: i16, w: u16, h: u16) -> Result<&[u32]> {
        conn.shm_get_image(root, x, y, w, h, !0, ImageFormat::Z_PIXMAP.into(), self.seg, 0)?.reply()?;
        Ok(unsafe { std::slice::from_raw_parts(self.map.as_ptr().cast(), w as usize * h as usize) })
    }
}

impl Drop for Shm {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.map.as_ptr().cast(), self.len) };
    }
}

fn locate(px: &[u32], w: usize, h: usize, scale: f64) -> Option<(usize, usize)> {
    // Prefer a *fresh* barcode. Compressed colour bars can look enough like the
    // pattern to decode to a stale constant, which would zero the latency stats.
    let bw = (barcode::WIDTH as f64 * scale).ceil() as usize;
    let bh = (barcode::HEIGHT as f64 * scale).ceil() as usize;
    let half = (barcode::CELL as f64 * scale / 2.0) as usize;
    let luma = |p: u32| ((p >> 16) & 0xff) + ((p >> 8) & 0xff) + (p & 0xff);
    let now = now_us();
    let mut best: Option<(u32, usize, usize)> = None; // (age_ms, x, y)
    for y in 0..h.saturating_sub(bh) {
        for x in 0..w.saturating_sub(bw) {
            // Cheap pre-filter: the first cell of row 0 and row 1 are complements.
            let a = luma(px[(y + half) * w + x + half]) > 384;
            let b = luma(px[(y + 3 * half) * w + x + half]) > 384;
            if a == b {
                continue;
            }
            if let Some(v) = barcode::decode(px, w, x, y, scale) {
                let age = barcode::age_ms(v, now);
                if age < 2_000 {
                    if best.map(|(a, _, _)| age < a).unwrap_or(true) {
                        best = Some((age, x, y));
                    }
                }
            }
        }
    }
    best.map(|(_, x, y)| (x, y))
}

fn pct(sorted: &[f64], p: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let i = ((sorted.len() - 1) as f64 * p).round() as usize;
    Some(sorted[i])
}

fn main() -> Result<()> {
    let args = Args::parse();
    let (conn, screen) = x11rb::connect(None).context("connect to client X display ($DISPLAY)")?;
    let s = &conn.setup().roots[screen];
    let (root, sw, sh) = (s.root, s.width_in_pixels as usize, s.height_in_pixels as usize);
    conn.shm_query_version()?.reply().context("MIT-SHM missing")?;

    let full = Shm::new(&conn, sw * sh * 4)?;
    let wait_until = now_us() + (args.wait_s * 1e6) as u64;
    let (x0, y0) = match &args.at {
        Some(at) => {
            let (x, y) = at.split_once(',').context("--at X,Y")?;
            (x.parse()?, y.parse()?)
        }
        None => loop {
            let px = full.grab(&conn, root, 0, 0, sw as u16, sh as u16)?;
            if let Some(p) = locate(px, sw, sh, args.scale) {
                break p;
            }
            if now_us() > wait_until {
                bail!("barcode not found on the client display within {} s", args.wait_s);
            }
            std::thread::sleep(Duration::from_millis(200));
        },
    };
    eprintln!("probe: barcode at {x0},{y0} (scale {}) on {sw}x{sh}", args.scale);

    let rw = ((barcode::WIDTH as f64 * args.scale).ceil() as usize).min(sw - x0);
    let rh = ((barcode::HEIGHT as f64 * args.scale).ceil() as usize).min(sh - y0);
    let region = Shm::new(&conn, rw * rh * 4)?;
    let mut csv = args.csv.as_ref().map(std::fs::File::create).transpose()?;
    if let Some(f) = csv.as_mut() {
        writeln!(f, "t_us,value,age_ms")?;
    }

    let start = now_us();
    let end = start + (args.duration_s * 1e6) as u64;
    let (mut last, mut last_t) = (None::<u32>, start);
    let (mut ages, mut gaps) = (Vec::<f64>::new(), Vec::<f64>::new());
    let (mut polls, mut fails, mut grab_us) = (0u64, 0u64, 0u64);
    while now_us() < end {
        let t0 = now_us();
        let px = region.grab(&conn, root, x0 as i16, y0 as i16, rw as u16, rh as u16)?;
        let t = now_us();
        grab_us += t - t0;
        polls += 1;
        match barcode::decode(px, rw, 0, 0, args.scale) {
            Some(v) if Some(v) != last => {
                let age = barcode::age_ms(v, t);
                // Ignore stale values from a frozen-then-resumed client older than 10 s.
                if age < 10_000 {
                    ages.push(age as f64);
                    if last.is_some() {
                        gaps.push((t - last_t) as f64 / 1000.0);
                    }
                    if let Some(f) = csv.as_mut() {
                        writeln!(f, "{t},{v},{age}")?;
                    }
                }
                last = Some(v);
                last_t = t;
            }
            Some(_) => {}
            None => fails += 1,
        }
        let spent = now_us() - t0;
        if spent < args.poll_us {
            std::thread::sleep(Duration::from_micros(args.poll_us - spent));
        }
    }
    if last.is_some() {
        gaps.push((now_us() - last_t) as f64 / 1000.0);
    }

    let dur = (now_us() - start) as f64 / 1e6;
    let mut sorted = ages.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let max_gap = gaps.iter().cloned().fold(0.0, f64::max);
    let summary = serde_json::json!({
        "duration_s": dur,
        "updates": ages.len(),
        "fps_barcode": ages.len() as f64 / dur,
        "glass_p50_ms": pct(&sorted, 0.50),
        "glass_p95_ms": pct(&sorted, 0.95),
        "glass_p99_ms": pct(&sorted, 0.99),
        "glass_mean_ms": if sorted.is_empty() { None } else { Some(sorted.iter().sum::<f64>() / sorted.len() as f64) },
        "longest_freeze_ms": max_gap,
        "freezes_over_500ms": gaps.iter().filter(|g| **g > 500.0).count(),
        "polls": polls,
        "poll_grab_mean_us": grab_us as f64 / polls.max(1) as f64,
        "decode_fail_polls": fails,
        "barcode_at": [x0, y0],
    });
    let text = serde_json::to_string_pretty(&summary)?;
    println!("{text}");
    if let Some(p) = &args.summary {
        std::fs::write(p, text)?;
    }
    Ok(())
}
