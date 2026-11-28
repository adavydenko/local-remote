//! Windows `SendInput` backend (scaffold: compile-checked only).
//!
//! Not handled yet: UIPI (injecting into elevated windows / UAC needs a SYSTEM
//! or high-integrity agent on the input desktop), Ctrl+Alt+Del via `SendSAS`,
//! Pause (E1 sequence), Unicode text mode, multi-monitor virtual desktop bounds.

use anyhow::Result;
use proto::{keys, msg::InputEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
    KEYEVENTF_SCANCODE, MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
    SendInput, VIRTUAL_KEY,
};

use super::{Injector, Pressed};

const WHEEL_DELTA: i32 = 120;
const XBUTTON1: i32 = 1;
const XBUTTON2: i32 = 2;

pub struct SendInputInjector {
    pressed: Pressed,
}

impl SendInputInjector {
    pub fn new(_screen: (u32, u32)) -> Self {
        Self { pressed: Pressed::default() }
    }
}

fn mouse(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32, data: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    }
}

fn key(scan: u16, down: bool) -> INPUT {
    let mut flags: KEYBD_EVENT_FLAGS = KEYEVENTF_SCANCODE;
    if scan & 0xFF00 == 0xE000 {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: scan & 0xFF, dwFlags: flags, time: 0, dwExtraInfo: 0 },
        },
    }
}

impl Injector for SendInputInjector {
    fn inject(&mut self, ev: InputEvent) -> Result<()> {
        self.pressed.track(&ev);
        let inputs: Vec<INPUT> = match ev {
            // SendInput absolute coordinates are already normalised to 0..=65535.
            InputEvent::MouseMove { x, y } => {
                vec![mouse(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK, x as i32, y as i32, 0)]
            }
            InputEvent::MouseButton { button, down } => {
                let (flags, data) = match (button, down) {
                    (1, true) => (MOUSEEVENTF_LEFTDOWN, 0),
                    (1, false) => (MOUSEEVENTF_LEFTUP, 0),
                    (2, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
                    (2, false) => (MOUSEEVENTF_MIDDLEUP, 0),
                    (3, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
                    (3, false) => (MOUSEEVENTF_RIGHTUP, 0),
                    (8, d) => (if d { MOUSEEVENTF_XDOWN } else { MOUSEEVENTF_XUP }, XBUTTON1),
                    (9, d) => (if d { MOUSEEVENTF_XDOWN } else { MOUSEEVENTF_XUP }, XBUTTON2),
                    _ => return Ok(()),
                };
                vec![mouse(flags, 0, 0, data)]
            }
            InputEvent::Wheel { dx, dy } => {
                let mut v = vec![];
                if dy != 0 {
                    v.push(mouse(MOUSEEVENTF_WHEEL, 0, 0, dy as i32 * WHEEL_DELTA));
                }
                if dx != 0 {
                    v.push(mouse(MOUSEEVENTF_HWHEEL, 0, 0, dx as i32 * WHEEL_DELTA));
                }
                v
            }
            InputEvent::Key { hid, down } => match keys::hid_to_win_scancode(hid) {
                Some(scan) => vec![key(scan, down)],
                None => vec![],
            },
            InputEvent::ReleaseAll => {
                for e in self.pressed.release_events() {
                    self.inject(e)?;
                }
                vec![]
            }
        };
        if !inputs.is_empty() {
            unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        }
        Ok(())
    }
}
