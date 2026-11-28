mod capture;
mod encode;
mod input;

use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use clap::Parser;
use proto::{
    frag, msg,
    msg::{ClientMsg, HostMsg, HostStats},
    now_us, tls,
};
use tokio::sync::mpsc;

use crate::{
    capture::Capturer,
    encode::{EncoderSettings, OpenH264Encoder, VideoEncoder},
};

#[derive(Parser, Clone)]
#[command(about = "Remote desktop PoC host: capture -> H.264 -> QUIC")]
struct Args {
    #[arg(long, default_value = "0.0.0.0:4433")]
    listen: SocketAddr,
    #[arg(long, default_value_t = 60.0)]
    fps: f32,
    /// Starting and maximum video bitrate.
    #[arg(long, default_value_t = 8000)]
    bitrate_kbps: u32,
    #[arg(long, default_value_t = 500)]
    min_bitrate_kbps: u32,
    /// Disable the adaptive bitrate controller.
    #[arg(long)]
    no_abr: bool,
    /// QUIC congestion controller: bbr | cubic.
    #[arg(long, default_value = "bbr")]
    cc: String,
    #[arg(long, default_value_t = 2)]
    threads: u16,
    /// Reed–Solomon parity shards per frame, % of data shards (0 = off).
    #[arg(long, default_value_t = 10)]
    fec_pct: u32,
    /// Open a 120 s pairing window and print a one-time PIN.
    #[arg(long)]
    pair: bool,
    #[arg(long, default_value = "state/host")]
    state_dir: PathBuf,
    /// Exit after the first session ends (for scripted benchmarks).
    #[arg(long)]
    once: bool,
}

/// Skip capturing while more than this many video bytes are still queued:
/// "latest frame wins" instead of building a queue.
const MAX_PENDING_BYTES: usize = 32 * 1024;
const SEND_BUFFER: usize = 512 * 1024;

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let id = tls::Identity::load_or_create(&args.state_dir, "rdpoc-host")?;
    let clients = tls::PinStore::open(args.state_dir.join("authorized_clients"))?;
    let pairing = Arc::new(AtomicBool::new(args.pair));
    let pin = format!("{:06}", rand::random::<u32>() % 1_000_000);
    eprintln!("host fingerprint: {}", id.fingerprint());
    if args.pair {
        eprintln!("PAIRING OPEN for 120 s, PIN: {pin}");
        let p = pairing.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(120)).await;
            p.store(false, Ordering::Relaxed);
        });
    }
    let cfg = tls::server_config(&id, clients.clone(), pairing.clone(), tls::Congestion::parse(&args.cc)?)?;
    let endpoint = quinn::Endpoint::server(cfg, args.listen)?;
    eprintln!("listening on {}", args.listen);

    while let Some(incoming) = endpoint.accept().await {
        let conn = match incoming.await {
            Ok(c) => c,
            Err(e) => {
                eprintln!("handshake failed: {e}");
                continue;
            }
        };
        eprintln!("connection from {}", conn.remote_address());
        if let Err(e) = session(conn, &args, &clients, &pairing, &pin).await {
            eprintln!("session ended: {e:#}");
        }
        if args.once {
            break;
        }
    }
    Ok(())
}

struct Shared {
    stop: AtomicBool,
    keyframe_requested: AtomicBool,
    keyframe_requests: AtomicU32,
    input_latency_ms: Mutex<Vec<f32>>,
}

async fn session(
    conn: quinn::Connection,
    args: &Args,
    clients: &tls::PinStore,
    pairing: &AtomicBool,
    pin: &str,
) -> Result<()> {
    let fp = tls::peer_fingerprint(&conn).context("client sent no certificate")?;
    let (mut send, mut recv) = conn.accept_bi().await?;
    let Some(ClientMsg::Hello { name, pin: client_pin }) = msg::read(&mut recv).await? else {
        anyhow::bail!("expected Hello");
    };
    if !clients.contains(&fp) {
        let ok = pairing.load(Ordering::Relaxed) && client_pin.as_deref() == Some(pin);
        if !ok {
            msg::write(&mut send, &HostMsg::Rejected { reason: "not paired / wrong PIN".into() }).await?;
            send.finish()?;
            tokio::time::sleep(Duration::from_millis(200)).await;
            anyhow::bail!("rejected unpaired client {name} ({fp})");
        }
        clients.add(&fp)?;
        pairing.store(false, Ordering::Relaxed);
        eprintln!("paired client {name} ({fp})");
    }

    let capturer = capture::open_default()?;
    let (width, height) = capturer.size();
    let mut injector = input::open_default((width, height))?;
    msg::write(&mut send, &HostMsg::Welcome { width, height, host_name: hostname() }).await?;
    eprintln!("session with {name}: streaming {width}x{height} @ up to {} fps", args.fps);

    let shared = Arc::new(Shared {
        stop: AtomicBool::new(false),
        keyframe_requested: AtomicBool::new(true),
        keyframe_requests: AtomicU32::new(0),
        input_latency_ms: Mutex::new(Vec::new()),
    });
    let (tx, mut rx) = mpsc::unbounded_channel::<HostMsg>();
    let writer = tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            if msg::write(&mut send, &m).await.is_err() {
                break;
            }
        }
    });
    let video = {
        let (conn, shared, args) = (conn.clone(), shared.clone(), args.clone());
        std::thread::spawn(move || {
            if let Err(e) = video_loop(capturer, &conn, &shared, &tx, &args) {
                eprintln!("video loop: {e:#}");
            }
        })
    };

    let result: Result<()> = async {
        while let Some(m) = msg::read::<ClientMsg>(&mut recv).await? {
            match m {
                ClientMsg::Input { sent_us, ev } => {
                    injector.inject(ev)?;
                    let lat = now_us().saturating_sub(sent_us) as f32 / 1000.0;
                    shared.input_latency_ms.lock().unwrap().push(lat);
                }
                ClientMsg::RequestKeyframe => {
                    shared.keyframe_requested.store(true, Ordering::Relaxed);
                    shared.keyframe_requests.fetch_add(1, Ordering::Relaxed);
                }
                ClientMsg::Hello { .. } => {}
            }
        }
        Ok(())
    }
    .await;

    let _ = injector.inject(msg::InputEvent::ReleaseAll);
    shared.stop.store(true, Ordering::Relaxed);
    let _ = video.join();
    writer.abort();
    let lat = shared.input_latency_ms.lock().unwrap();
    if !lat.is_empty() {
        let (p50, p95) = percentiles(&lat);
        eprintln!("input events: {}, client-send -> injected p50 {p50:.2} ms, p95 {p95:.2} ms", lat.len());
    }
    result
}

fn video_loop(
    mut cap: Box<dyn Capturer>,
    conn: &quinn::Connection,
    shared: &Shared,
    tx: &mpsc::UnboundedSender<HostMsg>,
    args: &Args,
) -> Result<()> {
    let max_bps = args.bitrate_kbps * 1000;
    let min_bps = args.min_bitrate_kbps * 1000;
    let mut target_bps = max_bps;
    let mut enc: Box<dyn VideoEncoder> = Box::new(OpenH264Encoder::new(&EncoderSettings {
        bitrate_bps: target_bps,
        max_fps: args.fps,
        threads: args.threads,
    })?);
    let interval = Duration::from_secs_f32(1.0 / args.fps);
    let mut prev: Vec<u8> = Vec::new();
    let mut frame_id = 0u32;
    let mut cursor_serial = None;
    let mut cursor_pos = None;
    let mut next_tick = Instant::now();
    let mut win = Window::new();
    let mut cpu = CpuMeter::new();
    let mut min_rtt = Duration::MAX;

    while !shared.stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if next_tick > now {
            std::thread::sleep(next_tick - now);
        }
        next_tick = (next_tick + interval).max(Instant::now());

        if let Some(c) = cap.cursor()? {
            if cursor_serial != Some(c.serial) {
                cursor_serial = Some(c.serial);
                let _ = tx.send(HostMsg::CursorShape {
                    serial: c.serial,
                    width: c.width,
                    height: c.height,
                    hot_x: c.hot_x,
                    hot_y: c.hot_y,
                    argb: c.argb,
                });
            }
            if cursor_pos != Some((c.x, c.y)) {
                cursor_pos = Some((c.x, c.y));
                let _ = tx.send(HostMsg::CursorPos { x: c.x, y: c.y });
            }
        }

        let pending = SEND_BUFFER.saturating_sub(conn.datagram_send_buffer_space());
        if pending > MAX_PENDING_BYTES {
            win.skipped_congestion += 1;
        } else {
            let capture_start = now_us();
            let t = Instant::now();
            if let Some(frame) = cap.capture()? {
                win.capture_us += t.elapsed().as_micros() as u64;
                win.captures += 1;
                let force = shared.keyframe_requested.swap(false, Ordering::Relaxed);
                if !force && prev.as_slice() == frame.bgra {
                    win.skipped_unchanged += 1;
                } else {
                    prev.clear();
                    prev.extend_from_slice(frame.bgra);
                    if force {
                        enc.force_keyframe();
                    }
                    let e = enc.encode(&frame)?;
                    if e.data.is_empty() {
                        // Rate control skipped it; retry next tick so the last change is never lost.
                        prev.clear();
                        win.skipped_encoder += 1;
                        continue;
                    }
                    let max = conn.max_datagram_size().context("peer does not support datagrams")?;
                    for d in frag::fragment(frame_id, e.keyframe, capture_start, now_us(), &e.data, max, args.fec_pct) {
                        match conn.send_datagram(d.into()) {
                            Ok(()) => {}
                            Err(quinn::SendDatagramError::ConnectionLost(_)) => return Ok(()),
                            Err(err) => return Err(err.into()),
                        }
                    }
                    frame_id = frame_id.wrapping_add(1);
                    win.frames += 1;
                    win.bytes += e.data.len() as u64;
                    win.keyframes += e.keyframe as u32;
                    win.convert_us += e.convert_us;
                    win.encode_us += e.encode_us;
                }
            }
        }

        let elapsed = win.start.elapsed();
        if elapsed >= Duration::from_secs(1) {
            let rtt = conn.rtt();
            min_rtt = min_rtt.min(rtt);
            if !args.no_abr {
                // Minimal delay-based controller (report §4.4). Random loss is
                // left to FEC: backing off on it starves the stream for nothing.
                let queueing = rtt.saturating_sub(min_rtt) > Duration::from_millis(20);
                let new = if queueing || win.skipped_congestion > 3 {
                    (target_bps as f32 * 0.8) as u32
                } else {
                    (target_bps as f32 * 1.05) as u32
                }
                .clamp(min_bps, max_bps);
                if new != target_bps {
                    target_bps = new;
                    enc.set_bitrate(target_bps);
                }
            }
            let secs = elapsed.as_secs_f32();
            let lat = shared.input_latency_ms.lock().unwrap();
            let recent = &lat[lat.len().saturating_sub(100)..];
            let stats = HostStats {
                fps: win.frames as f32 / secs,
                kbps: win.bytes as f32 * 8.0 / 1000.0 / secs,
                target_kbps: target_bps / 1000,
                cpu_pct_core: cpu.sample_pct(),
                capture_ms: avg_ms(win.capture_us, win.captures),
                convert_ms: avg_ms(win.convert_us, win.frames),
                encode_ms: avg_ms(win.encode_us, win.frames),
                skipped_unchanged: win.skipped_unchanged,
                skipped_congestion: win.skipped_congestion,
                skipped_encoder: win.skipped_encoder,
                keyframes: win.keyframes,
                rtt_ms: rtt.as_secs_f32() * 1000.0,
                input_latency_ms: if recent.is_empty() { 0.0 } else { recent.iter().sum::<f32>() / recent.len() as f32 },
            };
            drop(lat);
            println!("{}", serde_json::to_string(&stats)?);
            let _ = tx.send(HostMsg::Stats(stats));
            win = Window::new();
        }
    }
    Ok(())
}

struct Window {
    start: Instant,
    frames: u64,
    captures: u64,
    bytes: u64,
    keyframes: u32,
    capture_us: u64,
    convert_us: u64,
    encode_us: u64,
    skipped_unchanged: u32,
    skipped_congestion: u32,
    skipped_encoder: u32,
}

impl Window {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            frames: 0,
            captures: 0,
            bytes: 0,
            keyframes: 0,
            capture_us: 0,
            convert_us: 0,
            encode_us: 0,
            skipped_unchanged: 0,
            skipped_congestion: 0,
            skipped_encoder: 0,
        }
    }
}

fn avg_ms(total_us: u64, n: u64) -> f32 {
    if n == 0 { 0.0 } else { total_us as f32 / n as f32 / 1000.0 }
}

fn percentiles(v: &[f32]) -> (f32, f32) {
    let mut s = v.to_vec();
    s.sort_by(f32::total_cmp);
    let at = |q: f32| s[((s.len() - 1) as f32 * q) as usize];
    (at(0.5), at(0.95))
}

fn hostname() -> String {
    std::env::var("HOSTNAME").unwrap_or_else(|_| "rdpoc-host".into())
}

/// Process CPU time as % of one core over the sampling window.
struct CpuMeter {
    last_cpu: f64,
    last_wall: Instant,
}

impl CpuMeter {
    fn new() -> Self {
        Self { last_cpu: process_cpu_seconds(), last_wall: Instant::now() }
    }
    fn sample_pct(&mut self) -> f32 {
        let (cpu, wall) = (process_cpu_seconds(), Instant::now());
        let pct = (cpu - self.last_cpu) / (wall - self.last_wall).as_secs_f64() * 100.0;
        (self.last_cpu, self.last_wall) = (cpu, wall);
        pct as f32
    }
}

#[cfg(target_os = "linux")]
fn process_cpu_seconds() -> f64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    // Fields after the parenthesised command name; utime/stime are fields 14/15.
    let rest = stat.rsplit_once(')').map(|(_, r)| r).unwrap_or("");
    let f: Vec<&str> = rest.split_whitespace().collect();
    let ticks: f64 = f.get(11).and_then(|v| v.parse().ok()).unwrap_or(0.0)
        + f.get(12).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
    ticks / unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64
}

#[cfg(not(target_os = "linux"))]
fn process_cpu_seconds() -> f64 {
    0.0 // TODO: GetProcessTimes on Windows.
}
