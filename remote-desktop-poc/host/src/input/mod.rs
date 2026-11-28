//! Input injection backends: X11 XTest (Linux) and SendInput (Windows scaffold).

use anyhow::Result;
use proto::msg::InputEvent;

#[cfg(windows)]
mod sendinput;
#[cfg(target_os = "linux")]
mod xtest;

pub trait Injector: Send {
    fn inject(&mut self, ev: InputEvent) -> Result<()>;
}

/// Tracks pressed keys/buttons so `ReleaseAll` (focus loss, disconnect) can
/// undo them and nothing stays stuck on the host.
#[derive(Default)]
pub struct Pressed {
    pub keys: std::collections::BTreeSet<u16>,
    pub buttons: std::collections::BTreeSet<u8>,
}

impl Pressed {
    pub fn track(&mut self, ev: &InputEvent) {
        match *ev {
            InputEvent::Key { hid, down: true } => drop(self.keys.insert(hid)),
            InputEvent::Key { hid, down: false } => drop(self.keys.remove(&hid)),
            InputEvent::MouseButton { button, down: true } => drop(self.buttons.insert(button)),
            InputEvent::MouseButton { button, down: false } => drop(self.buttons.remove(&button)),
            InputEvent::MouseMove { .. } | InputEvent::Wheel { .. } | InputEvent::ReleaseAll => {}
        }
    }

    pub fn release_events(&mut self) -> Vec<InputEvent> {
        let mut out: Vec<_> = self.keys.iter().map(|&hid| InputEvent::Key { hid, down: false }).collect();
        out.extend(self.buttons.iter().map(|&button| InputEvent::MouseButton { button, down: false }));
        self.keys.clear();
        self.buttons.clear();
        out
    }
}

pub fn open_default(screen: (u32, u32)) -> Result<Box<dyn Injector>> {
    #[cfg(target_os = "linux")]
    return Ok(Box::new(xtest::XTestInjector::new(screen)?));
    #[cfg(windows)]
    return Ok(Box::new(sendinput::SendInputInjector::new(screen)));
    #[cfg(not(any(target_os = "linux", windows)))]
    anyhow::bail!("no input backend for this OS")
}
