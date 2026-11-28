//! Shared wire protocol for the remote-desktop PoC.
//!
//! * Video: H.264 access units split into QUIC datagrams ([`frag`]).
//! * Control / input / cursor: length-prefixed bincode messages on one reliable
//!   bidirectional QUIC stream ([`msg`]).
//! * Security: pinned self-signed Ed25519 certificates, mutual TLS 1.3 ([`tls`]).

pub mod frag;
pub mod keys;
pub mod msg;
pub mod tls;

use std::time::{SystemTime, UNIX_EPOCH};

pub const ALPN: &[u8] = b"rdpoc/1";

/// Wall-clock microseconds. Host and client share a clock in the loopback
/// benchmarks, which is what makes the embedded timestamps comparable.
pub fn now_us() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_micros() as u64
}

/// Timestamp barcode drawn by the `pattern` tool and decoded by the client to
/// measure "pixel changed on host screen" -> "presented on client" latency.
pub mod barcode {
    pub const BITS: u32 = 32;
    pub const CELL: u32 = 16;
    pub const WIDTH: u32 = BITS * CELL;
    /// Row 0 holds the value, row 1 its bitwise complement (validity check).
    pub const HEIGHT: u32 = 2 * CELL;

    pub fn value_ms(now_us: u64) -> u32 {
        (now_us / 1000) as u32
    }

    /// Decode from an XRGB frame at (x0, y0). Returns `None` if the complement
    /// row does not match (barcode not on screen, or damaged by compression).
    pub fn decode(px: &[u32], stride: usize, x0: usize, y0: usize) -> Option<u32> {
        let read_row = |row: usize| -> Option<u32> {
            let y = y0 + row * CELL as usize + CELL as usize / 2;
            let mut v = 0u32;
            for bit in 0..BITS as usize {
                let x = x0 + bit * CELL as usize + CELL as usize / 2;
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

    /// Latency in ms between a barcode value and a later wall-clock time,
    /// handling the u32 millisecond wrap.
    pub fn age_ms(value: u32, now_us: u64) -> u32 {
        value_ms(now_us).wrapping_sub(value)
    }
}
