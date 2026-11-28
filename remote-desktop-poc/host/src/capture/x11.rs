use std::ptr::NonNull;

use anyhow::{Context, Result, bail};
use x11rb::{
    connection::Connection,
    protocol::{shm::ConnectionExt as _, xfixes::ConnectionExt as _, xproto::ImageFormat},
    rust_connection::RustConnection,
};

use super::{Capturer, CursorState, Frame};

/// Root-window capture through a server-allocated MIT-SHM segment: one
/// request per frame, no pixel copy over the socket. XFixes provides the
/// cursor image, which `ShmGetImage` does not include (no double cursor).
pub struct X11Capturer {
    conn: RustConnection,
    root: u32,
    width: u32,
    height: u32,
    seg: u32,
    map: NonNull<u8>,
    len: usize,
}

// The mapping is owned exclusively by this struct.
unsafe impl Send for X11Capturer {}

impl X11Capturer {
    pub fn new() -> Result<Self> {
        let (conn, screen) = x11rb::connect(None).context("connect to X server ($DISPLAY)")?;
        let s = &conn.setup().roots[screen];
        let (root, width, height) = (s.root, s.width_in_pixels as u32, s.height_in_pixels as u32);
        if s.root_depth < 24 {
            bail!("need a 24/32-bit X visual, got depth {}", s.root_depth);
        }
        let v = conn.shm_query_version()?.reply().context("MIT-SHM missing")?;
        if (v.major_version, v.minor_version) < (1, 2) {
            bail!("MIT-SHM 1.2 (fd passing) required");
        }
        conn.xfixes_query_version(5, 0)?.reply()?;

        let len = (width * height * 4) as usize;
        let seg = conn.generate_id()?;
        let reply = conn.shm_create_segment(seg, len as u32, false)?.reply()?;
        let fd = reply.shm_fd;
        let ptr = unsafe {
            libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_SHARED, std::os::fd::AsRawFd::as_raw_fd(&fd), 0)
        };
        if ptr == libc::MAP_FAILED {
            bail!("mmap shm segment failed");
        }
        Ok(Self { conn, root, width, height, seg, map: NonNull::new(ptr.cast()).unwrap(), len })
    }
}

impl Drop for X11Capturer {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.map.as_ptr().cast(), self.len) };
        let _ = self.conn.shm_detach(self.seg);
    }
}

impl Capturer for X11Capturer {
    fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn capture(&mut self) -> Result<Option<Frame<'_>>> {
        self.conn
            .shm_get_image(
                self.root as _,
                0,
                0,
                self.width as u16,
                self.height as u16,
                !0,
                ImageFormat::Z_PIXMAP.into(),
                self.seg,
                0,
            )?
            .reply()?;
        let bgra = unsafe { std::slice::from_raw_parts(self.map.as_ptr(), self.len) };
        Ok(Some(Frame { width: self.width, height: self.height, bgra }))
    }

    fn cursor(&mut self) -> Result<Option<CursorState>> {
        let c = self.conn.xfixes_get_cursor_image()?.reply()?;
        Ok(Some(CursorState {
            x: c.x as i32,
            y: c.y as i32,
            serial: c.cursor_serial,
            width: c.width,
            height: c.height,
            hot_x: c.xhot,
            hot_y: c.yhot,
            argb: c.cursor_image,
        }))
    }
}
