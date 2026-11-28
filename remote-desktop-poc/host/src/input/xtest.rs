use anyhow::{Context, Result};
use proto::{keys, msg::InputEvent};
use x11rb::{
    connection::Connection,
    protocol::{
        xproto::{BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, KEY_PRESS_EVENT, KEY_RELEASE_EVENT, MOTION_NOTIFY_EVENT},
        xtest::ConnectionExt as _,
    },
    rust_connection::RustConnection,
};

use super::{Injector, Pressed};

pub struct XTestInjector {
    conn: RustConnection,
    root: u32,
    screen: (u32, u32),
    pressed: Pressed,
}

impl XTestInjector {
    pub fn new(screen: (u32, u32)) -> Result<Self> {
        let (conn, n) = x11rb::connect(None)?;
        let root = conn.setup().roots[n].root;
        conn.xtest_get_version(2, 2)?.reply().context("XTEST extension missing")?;
        Ok(Self { conn, root, screen, pressed: Pressed::default() })
    }

    fn fake(&self, kind: u8, detail: u8, x: i16, y: i16) -> Result<()> {
        self.conn.xtest_fake_input(kind, detail, 0, self.root, x, y, 0)?;
        Ok(())
    }
}

impl Injector for XTestInjector {
    fn inject(&mut self, ev: InputEvent) -> Result<()> {
        self.pressed.track(&ev);
        match ev {
            InputEvent::MouseMove { x, y } => {
                let px = (x as u32 * (self.screen.0 - 1) / 65535) as i16;
                let py = (y as u32 * (self.screen.1 - 1) / 65535) as i16;
                self.fake(MOTION_NOTIFY_EVENT, 0, px, py)?;
            }
            InputEvent::MouseButton { button, down } => {
                self.fake(if down { BUTTON_PRESS_EVENT } else { BUTTON_RELEASE_EVENT }, button, 0, 0)?;
            }
            InputEvent::Wheel { dx, dy } => {
                // X11 core wheel = buttons 4/5 (vertical) and 6/7 (horizontal).
                let clicks = [(dy, 4u8, 5u8), (dx, 7, 6)];
                for (n, pos, neg) in clicks {
                    let b = if n > 0 { pos } else { neg };
                    for _ in 0..n.unsigned_abs() {
                        self.fake(BUTTON_PRESS_EVENT, b, 0, 0)?;
                        self.fake(BUTTON_RELEASE_EVENT, b, 0, 0)?;
                    }
                }
            }
            InputEvent::Key { hid, down } => {
                if let Some(code) = keys::hid_to_evdev(hid) {
                    // X keycode = evdev code + 8 (xkb "evdev" keycodes, used by Xorg/Xvfb).
                    self.fake(if down { KEY_PRESS_EVENT } else { KEY_RELEASE_EVENT }, (code + 8) as u8, 0, 0)?;
                }
            }
            InputEvent::ReleaseAll => {
                for e in self.pressed.release_events() {
                    self.inject(e)?;
                }
            }
        }
        self.conn.flush()?;
        Ok(())
    }
}
