use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_us() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_micros() as u64
}

/// Timestamp barcode, bit-identical to `remote-desktop-poc/proto::barcode`, so
/// the same `pattern` drives both the PoC client and third-party clients.
pub mod barcode {
    pub const BITS: u32 = 32;
    pub const CELL: u32 = 16;
    pub const WIDTH: u32 = BITS * CELL;
    /// Row 0 holds the value, row 1 its bitwise complement (validity check).
    pub const HEIGHT: u32 = 2 * CELL;

    pub fn value_ms(now_us: u64) -> u32 {
        (now_us / 1000) as u32
    }

    /// Decode from an XRGB frame at (x0, y0) sampling cell centres, with the
    /// cell size scaled by `scale` (1.0 when the client shows the stream 1:1).
    /// Returns `None` if the complement row does not match.
    pub fn decode(px: &[u32], stride: usize, x0: usize, y0: usize, scale: f64) -> Option<u32> {
        let cell = CELL as f64 * scale;
        let read_row = |row: usize| -> Option<u32> {
            let y = y0 + ((row as f64 + 0.5) * cell) as usize;
            let mut v = 0u32;
            for bit in 0..BITS as usize {
                let x = x0 + ((bit as f64 + 0.5) * cell) as usize;
                let p = *px.get(y * stride + x)?;
                let luma = ((p >> 16) & 0xff) + ((p >> 8) & 0xff) + (p & 0xff);
                if luma > 3 * 128 {
                    v |= 1 << bit;
                }
            }
            Some(v)
        };
        let v = read_row(0)?;
        (read_row(1)? == !v).then_some(v)
    }

    pub fn age_ms(value: u32, now_us: u64) -> u32 {
        value_ms(now_us).wrapping_sub(value)
    }
}
