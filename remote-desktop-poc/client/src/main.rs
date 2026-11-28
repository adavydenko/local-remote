mod decode;
mod keymap;
mod net;

use std::{
    fs::File,
    io::Write as _,
    net::SocketAddr,
    num::NonZeroU32,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::Result;
use clap::Parser;
use proto::{
    barcode,
    frag::ReassemblyStats,
    msg::{ClientMsg, HostStats, InputEvent},
    now_us, tls,
};
use tokio::sync::mpsc;
use winit::{
    application::ApplicationHandler,
    event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::PhysicalKey,
    window::{Window, WindowId},
};

use crate::decode::Picture;

#[derive(Parser)]
#[command(about = "Remote desktop PoC client: QUIC -> H.264 decode -> window")]
struct Args {
    #[arg(long, default_value = "127.0.0.1:4433")]
    connect: SocketAddr,
    /// Pairing PIN shown by `host --pair`; also pins the host key on first use.
    #[arg(long)]
    pin: Option<String>,
    #[arg(long, default_value = "state/client")]
    state_dir: PathBuf,
    #[arg(long, default_value = "bbr")]
    cc: String,
    /// Per-presented-frame CSV.
    #[arg(long)]
    metrics: Option<PathBuf>,
    /// JSON summary written on exit.
    #[arg(long)]
    summary: Option<PathBuf>,
    /// Quit after this many seconds (benchmarks).
    #[arg(long)]
    duration_s: Option<u64>,
    /// Send a synthetic mouse-move stream (60 Hz circle) to measure the input path.
    #[arg(long)]
    auto_input: bool,
}

pub enum UserEvent {
    Welcome { width: u32, height: u32 },
    Frame,
    Redraw,
    Quit,
}

pub struct CursorShape {
    pub width: u16,
    pub height: u16,
    pub hot_x: u16,
    pub hot_y: u16,
    pub argb: Vec<u32>,
}

#[derive(Default)]
pub struct Shared {
    pub latest: Mutex<Option<Picture>>,
    pub cursor_shape: Mutex<Option<CursorShape>>,
    pub host_cursor: Mutex<(i32, i32)>,
    pub host_stats: Mutex<Vec<HostStats>>,
    pub reasm_stats: Mutex<ReassemblyStats>,
    pub keyframe_requests: AtomicU32,
    pub display_skipped: AtomicU32,
    pub rtt_us: AtomicU64,
    pub conn: Mutex<Option<quinn::Connection>>,
}

struct Sample {
    frame_id: u32,
    bytes: usize,
    keyframe: bool,
    capture_us: u64,
    encoded_us: u64,
    complete_us: u64,
    decoded_us: u64,
    decode_us: u64,
    presented_us: u64,
    /// Only for the first presented frame showing a new barcode value.
    glass_ms: Option<u32>,
}

struct App {
    shared: Arc<Shared>,
    out_tx: mpsc::UnboundedSender<ClientMsg>,
    window: Option<Arc<Window>>,
    surface: Option<softbuffer::Surface<Arc<Window>, Arc<Window>>>,
    remote: (u32, u32),
    current: Option<Picture>,
    new_frame: bool,
    mouse: Option<(f64, f64)>,
    scroll_px: (f64, f64),
    samples: Vec<Sample>,
    last_barcode: Option<u32>,
    started: Instant,
    args: Args,
}

impl App {
    fn send(&self, ev: InputEvent) {
        let _ = self.out_tx.send(ClientMsg::Input { sent_us: now_us(), ev });
    }

    fn redraw(&mut self) {
        let (Some(window), Some(surface)) = (&self.window, &mut self.surface) else { return };
        let size = window.inner_size();
        let (Some(ww), Some(wh)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else { return };
        surface.resize(ww, wh).unwrap();
        let mut buf = surface.buffer_mut().unwrap();
        let (ww, wh) = (ww.get() as usize, wh.get() as usize);
        match &self.current {
            Some(p) => blit_scaled(p, &mut buf, ww, wh),
            None => buf.fill(0x202020),
        }
        if let Some(shape) = self.shared.cursor_shape.lock().unwrap().as_ref() {
            // Local mouse position while hovering (zero-latency cursor); otherwise
            // show where the host says its pointer is.
            let (cx, cy) = self.mouse.unwrap_or_else(|| {
                let (hx, hy) = *self.shared.host_cursor.lock().unwrap();
                (hx as f64 * ww as f64 / self.remote.0 as f64, hy as f64 * wh as f64 / self.remote.1 as f64)
            });
            draw_cursor(shape, &mut buf, ww, wh, cx as i32, cy as i32);
        }
        buf.present().unwrap();
        let presented_us = now_us();

        if std::mem::take(&mut self.new_frame) {
            let p = self.current.as_ref().unwrap();
            let glass_ms = match p.barcode_ms {
                Some(v) if self.last_barcode != Some(v) => {
                    self.last_barcode = Some(v);
                    Some(barcode::age_ms(v, presented_us))
                }
                _ => None,
            };
            self.samples.push(Sample {
                frame_id: p.frame_id,
                bytes: p.bytes,
                keyframe: p.keyframe,
                capture_us: p.capture_us,
                encoded_us: p.encoded_us,
                complete_us: p.complete_us,
                decoded_us: p.decoded_us,
                decode_us: p.decode_us,
                presented_us,
                glass_ms,
            });
        }
    }

    fn finish(&mut self) {
        if let Some(c) = self.shared.conn.lock().unwrap().take() {
            c.close(0u32.into(), b"bye");
            std::thread::sleep(Duration::from_millis(100));
        }
        if let Some(path) = &self.args.metrics {
            let mut f = File::create(path).unwrap();
            writeln!(f, "frame_id,bytes,keyframe,capture_us,encoded_us,complete_us,decoded_us,decode_us,presented_us,glass_ms").unwrap();
            for s in &self.samples {
                writeln!(
                    f,
                    "{},{},{},{},{},{},{},{},{},{}",
                    s.frame_id,
                    s.bytes,
                    s.keyframe as u8,
                    s.capture_us,
                    s.encoded_us,
                    s.complete_us,
                    s.decoded_us,
                    s.decode_us,
                    s.presented_us,
                    s.glass_ms.map(|g| g.to_string()).unwrap_or_default()
                )
                .unwrap();
            }
        }
        let summary = summarize(&self.samples, &self.shared, self.started.elapsed());
        eprintln!("{summary}");
        if let Some(path) = &self.args.summary {
            std::fs::write(path, &summary).unwrap();
        }
    }
}

fn blit_scaled(p: &Picture, buf: &mut [u32], ww: usize, wh: usize) {
    if p.width == ww && p.height == wh {
        buf.copy_from_slice(&p.xrgb);
        return;
    }
    for y in 0..wh {
        let sy = y * p.height / wh;
        let src = &p.xrgb[sy * p.width..(sy + 1) * p.width];
        for (x, d) in buf[y * ww..(y + 1) * ww].iter_mut().enumerate() {
            *d = src[x * p.width / ww];
        }
    }
}

/// Alpha-blend a premultiplied ARGB cursor (XFixes format) at (x, y).
fn draw_cursor(c: &CursorShape, buf: &mut [u32], ww: usize, wh: usize, x: i32, y: i32) {
    let (x0, y0) = (x - c.hot_x as i32, y - c.hot_y as i32);
    for cy in 0..c.height as i32 {
        for cx in 0..c.width as i32 {
            let (px, py) = (x0 + cx, y0 + cy);
            if px < 0 || py < 0 || px >= ww as i32 || py >= wh as i32 {
                continue;
            }
            let s = c.argb[(cy * c.width as i32 + cx) as usize];
            let a = s >> 24;
            if a == 0 {
                continue;
            }
            let d = &mut buf[py as usize * ww + px as usize];
            let ch = |sh: u32| {
                let (sv, dv) = ((s >> sh) & 0xff, (*d >> sh) & 0xff);
                (sv + dv * (255 - a) / 255).min(255) << sh
            };
            *d = ch(16) | ch(8) | ch(0);
        }
    }
}

fn pct(v: &mut [f64], q: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(f64::total_cmp);
    v[((v.len() - 1) as f64 * q).round() as usize]
}

fn summarize(samples: &[Sample], shared: &Shared, elapsed: Duration) -> String {
    let ms = |f: &dyn Fn(&Sample) -> f64| -> Vec<f64> { samples.iter().map(f).collect() };
    let mut total = ms(&|s| (s.presented_us - s.capture_us) as f64 / 1000.0);
    let mut enc = ms(&|s| (s.encoded_us - s.capture_us) as f64 / 1000.0);
    let mut netw = ms(&|s| s.complete_us.saturating_sub(s.encoded_us) as f64 / 1000.0);
    let mut dec = ms(&|s| s.decode_us as f64 / 1000.0);
    let mut queue_render = ms(&|s| s.presented_us.saturating_sub(s.decoded_us) as f64 / 1000.0);
    let mut glass: Vec<f64> = samples.iter().filter_map(|s| s.glass_ms.map(|g| g as f64)).collect();
    let r = *shared.reasm_stats.lock().unwrap();
    let span = match (samples.first(), samples.last()) {
        (Some(a), Some(b)) if b.presented_us > a.presented_us => (b.presented_us - a.presented_us) as f64 / 1e6,
        _ => elapsed.as_secs_f64(),
    };
    let host = shared.host_stats.lock().unwrap();
    let avg = |f: &dyn Fn(&HostStats) -> f32| -> f64 {
        if host.is_empty() { f64::NAN } else { host.iter().map(|h| f(h) as f64).sum::<f64>() / host.len() as f64 }
    };
    format!(
        concat!(
            "{{\"presented_frames\":{},\"fps_presented\":{:.1},\"recv_kbps\":{:.0},",
            "\"capture_to_present_ms\":{{\"p50\":{:.1},\"p95\":{:.1}}},",
            "\"glass_to_present_ms\":{{\"n\":{},\"p50\":{:.1},\"p95\":{:.1}}},",
            "\"stage_p50_ms\":{{\"capture+convert+encode\":{:.1},\"network+reassembly\":{:.1},\"decode\":{:.1},\"ui_queue+render\":{:.1}}},",
            "\"frames_fec_recovered\":{},\"frames_lost\":{},\"frames_discarded_waiting_idr\":{},\"keyframe_requests\":{},\"keyframes_presented\":{},\"display_skipped\":{},",
            "\"rtt_ms\":{:.1},\"host_avg\":{{\"cpu_pct_core\":{:.1},\"fps\":{:.1},\"kbps\":{:.0},\"encode_ms\":{:.1},\"capture_ms\":{:.1},\"convert_ms\":{:.1}}}}}"
        ),
        samples.len(),
        samples.len() as f64 / span,
        r.bytes as f64 * 8.0 / 1000.0 / elapsed.as_secs_f64(),
        pct(&mut total, 0.5),
        pct(&mut total, 0.95),
        glass.len(),
        pct(&mut glass, 0.5),
        pct(&mut glass, 0.95),
        pct(&mut enc, 0.5),
        pct(&mut netw, 0.5),
        pct(&mut dec, 0.5),
        pct(&mut queue_render, 0.5),
        r.frames_recovered,
        r.frames_lost,
        r.frames_discarded,
        shared.keyframe_requests.load(Ordering::Relaxed),
        samples.iter().filter(|s| s.keyframe).count(),
        shared.display_skipped.load(Ordering::Relaxed),
        shared.rtt_us.load(Ordering::Relaxed) as f64 / 1000.0,
        avg(&|h| h.cpu_pct_core),
        avg(&|h| h.fps),
        avg(&|h| h.kbps),
        avg(&|h| h.encode_ms),
        avg(&|h| h.capture_ms),
        avg(&|h| h.convert_ms),
    )
    .replace("NaN", "null")
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("rdpoc client")
            .with_inner_size(winit::dpi::PhysicalSize::new(self.remote.0, self.remote.1));
        let window = Arc::new(el.create_window(attrs).unwrap());
        window.set_cursor_visible(false);
        let ctx = softbuffer::Context::new(window.clone()).unwrap();
        self.surface = Some(softbuffer::Surface::new(&ctx, window.clone()).unwrap());
        self.window = Some(window);
    }

    fn user_event(&mut self, el: &ActiveEventLoop, ev: UserEvent) {
        match ev {
            UserEvent::Welcome { width, height } => {
                self.remote = (width, height);
                if let Some(w) = &self.window {
                    let _ = w.request_inner_size(winit::dpi::PhysicalSize::new(width, height));
                }
            }
            UserEvent::Frame => {
                let latest = self.shared.latest.lock().unwrap().take();
                if let Some(p) = latest {
                    self.current = Some(p);
                    self.new_frame = true;
                    // Present immediately: no jitter buffer for interactive use.
                    self.redraw();
                }
            }
            UserEvent::Redraw => {
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            UserEvent::Quit => {
                self.finish();
                el.exit();
            }
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, ev: WindowEvent) {
        match ev {
            WindowEvent::CloseRequested => {
                self.send(InputEvent::ReleaseAll);
                self.finish();
                el.exit();
            }
            WindowEvent::RedrawRequested => self.redraw(),
            WindowEvent::Focused(false) => self.send(InputEvent::ReleaseAll),
            WindowEvent::CursorMoved { position, .. } => {
                self.mouse = Some((position.x, position.y));
                if let Some(w) = &self.window {
                    let s = w.inner_size();
                    let nx = (position.x / s.width.max(1) as f64 * 65535.0).clamp(0.0, 65535.0) as u16;
                    let ny = (position.y / s.height.max(1) as f64 * 65535.0).clamp(0.0, 65535.0) as u16;
                    self.send(InputEvent::MouseMove { x: nx, y: ny });
                    w.request_redraw();
                }
            }
            WindowEvent::CursorLeft { .. } => self.mouse = None,
            WindowEvent::MouseInput { state, button, .. } => {
                let b = match button {
                    MouseButton::Left => 1,
                    MouseButton::Middle => 2,
                    MouseButton::Right => 3,
                    MouseButton::Back => 8,
                    MouseButton::Forward => 9,
                    MouseButton::Other(_) => return,
                };
                self.send(InputEvent::MouseButton { button: b, down: state == ElementState::Pressed });
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (dx, dy) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (x.round() as i16, y.round() as i16),
                    MouseScrollDelta::PixelDelta(p) => {
                        self.scroll_px.0 += p.x;
                        self.scroll_px.1 += p.y;
                        let (cx, cy) = ((self.scroll_px.0 / 40.0).trunc(), (self.scroll_px.1 / 40.0).trunc());
                        self.scroll_px.0 -= cx * 40.0;
                        self.scroll_px.1 -= cy * 40.0;
                        (cx as i16, cy as i16)
                    }
                };
                if dx != 0 || dy != 0 {
                    self.send(InputEvent::Wheel { dx, dy });
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(code) = event.physical_key
                    && let Some(hid) = keymap::hid(code)
                {
                    self.send(InputEvent::Key { hid, down: event.state == ElementState::Pressed });
                }
            }
            _ => {}
        }
    }
}

fn main() -> Result<()> {
    let args = Args::parse();
    let el = EventLoop::<UserEvent>::with_user_event().build()?;
    let proxy = el.create_proxy();
    let shared = Arc::new(Shared::default());
    let (out_tx, out_rx) = mpsc::unbounded_channel();
    let (frames_tx, frames_rx) = std::sync::mpsc::channel();

    {
        let (shared, proxy, out_tx) = (shared.clone(), proxy.clone(), out_tx.clone());
        std::thread::spawn(move || decode::run(frames_rx, shared, proxy, out_tx));
    }
    {
        let net_args = net::NetArgs {
            addr: args.connect,
            pin: args.pin.clone(),
            state_dir: args.state_dir.clone(),
            cc: tls::Congestion::parse(&args.cc)?,
        };
        let (shared, proxy, out_tx) = (shared.clone(), proxy.clone(), out_tx.clone());
        std::thread::spawn(move || {
            let rt = tokio::runtime::Runtime::new().unwrap();
            if let Err(e) = rt.block_on(net::run(net_args, shared, proxy.clone(), out_tx, out_rx, frames_tx)) {
                eprintln!("network error: {e:#}");
                let _ = proxy.send_event(UserEvent::Quit);
            }
        });
    }
    if let Some(d) = args.duration_s {
        let proxy = proxy.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(d));
            let _ = proxy.send_event(UserEvent::Quit);
        });
    }
    if args.auto_input {
        let out_tx = out_tx.clone();
        std::thread::spawn(move || {
            for i in 0u64.. {
                let a = i as f64 / 60.0;
                let ev = InputEvent::MouseMove {
                    x: (32768.0 + 12000.0 * a.cos()) as u16,
                    y: (32768.0 + 12000.0 * a.sin()) as u16,
                };
                if out_tx.send(ClientMsg::Input { sent_us: now_us(), ev }).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(16));
            }
        });
    }

    let mut app = App {
        shared,
        out_tx,
        window: None,
        surface: None,
        remote: (1280, 720),
        current: None,
        new_frame: false,
        mouse: None,
        scroll_px: (0.0, 0.0),
        samples: Vec::new(),
        last_barcode: None,
        started: Instant::now(),
        args,
    };
    el.run_app(&mut app)?;
    Ok(())
}
