//! Copied unchanged from remote-desktop-poc/tools (only the crate path differs).
//! Test pattern for the host display: an always-on-top window at (0, 0) that
//! redraws every vsync-ish tick with a timestamp barcode (see `proto::barcode`)
//! and, in `--motion` mode, a large animated area to stress the encoder.
//!
//! The client decodes the barcode from received video, giving a true
//! "pixels changed on the host screen -> presented on the client" latency.

use std::time::Duration;

use anyhow::Result;
use clap::Parser;
use rustdesk_bench_tools::barcode;
use x11rb::{
    connection::Connection,
    protocol::xproto::{
        ChangeGCAux, ConfigureWindowAux, ConnectionExt as _, CreateGCAux, CreateWindowAux, Rectangle, StackMode,
        WindowClass,
    },
    wrapper::ConnectionExt as _,
};

#[derive(Parser)]
struct Args {
    /// Deliberately not a divisor of the 60 Hz capture clock, so the barcode
    /// samples every capture phase instead of locking to one fixed offset.
    #[arg(long, default_value_t = 47.0)]
    hz: f64,
    /// Animated area size (WxH) below the barcode; 0 = barcode only.
    #[arg(long, default_value = "0x0")]
    motion: String,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let (mw, mh) = args
        .motion
        .split_once('x')
        .map(|(w, h)| (w.parse::<u16>().unwrap_or(0), h.parse::<u16>().unwrap_or(0)))
        .unwrap_or((0, 0));
    let (conn, n) = x11rb::connect(None)?;
    let screen = &conn.setup().roots[n];
    let w = (barcode::WIDTH as u16).max(mw);
    let h = barcode::HEIGHT as u16 + mh;
    let win = conn.generate_id()?;
    conn.create_window(
        screen.root_depth,
        win,
        screen.root,
        0,
        0,
        w,
        h,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new().override_redirect(1).background_pixel(screen.black_pixel),
    )?;
    conn.map_window(win)?;
    let gc = conn.generate_id()?;
    conn.create_gc(gc, win, &CreateGCAux::new())?;
    conn.sync()?;

    let period = Duration::from_secs_f64(1.0 / args.hz);
    let mut next = std::time::Instant::now();
    for frame in 0u64.. {
        let v = barcode::value_ms(rustdesk_bench_tools::now_us());
        let mut ones = vec![];
        let mut zeros = vec![];
        for row in 0..2u32 {
            let bits = if row == 0 { v } else { !v };
            for bit in 0..barcode::BITS {
                let r = Rectangle {
                    x: (bit * barcode::CELL) as i16,
                    y: (row * barcode::CELL) as i16,
                    width: barcode::CELL as u16,
                    height: barcode::CELL as u16,
                };
                if bits >> bit & 1 == 1 { ones.push(r) } else { zeros.push(r) }
            }
        }
        conn.change_gc(gc, &ChangeGCAux::new().foreground(0xffffff))?;
        conn.poly_fill_rectangle(win, gc, &ones)?;
        conn.change_gc(gc, &ChangeGCAux::new().foreground(0x000000))?;
        conn.poly_fill_rectangle(win, gc, &zeros)?;

        if mw > 0 && mh > 0 {
            // Scrolling colour bars + a bouncing block: lots of changed, textured pixels.
            let y0 = barcode::HEIGHT as i16;
            let bar = 24u16;
            for i in 0..(mw / bar + 1) {
                let hue = (i as u64 * 37 + frame * 5) % 360;
                conn.change_gc(gc, &ChangeGCAux::new().foreground(hsv(hue)))?;
                let x = ((i * bar) as i64 - (frame as i64 * 7) % bar as i64) as i16;
                conn.poly_fill_rectangle(win, gc, &[Rectangle { x, y: y0, width: bar, height: mh }])?;
            }
            let t = frame as f64 / args.hz;
            let bx = ((t * 1.3).sin() * 0.5 + 0.5) * (mw as f64 - 160.0);
            let by = ((t * 1.7).cos() * 0.5 + 0.5) * (mh as f64 - 160.0);
            conn.change_gc(gc, &ChangeGCAux::new().foreground(0xffffff))?;
            conn.poly_fill_rectangle(
                win,
                gc,
                &[Rectangle { x: bx as i16, y: y0 + by as i16, width: 160, height: 160 }],
            )?;
        }
        conn.configure_window(win, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE))?;
        conn.sync()?;

        next += period;
        let now = std::time::Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else {
            next = now;
        }
    }
    Ok(())
}

fn hsv(h: u64) -> u32 {
    let x = ((1.0 - ((h as f64 / 60.0) % 2.0 - 1.0).abs()) * 255.0) as u32;
    let (r, g, b) = match h / 60 {
        0 => (255, x, 0),
        1 => (x, 255, 0),
        2 => (0, 255, x),
        3 => (0, x, 255),
        4 => (x, 0, 255),
        _ => (255, 0, x),
    };
    r << 16 | g << 8 | b
}
