//! Video frame fragmentation into QUIC datagrams, Reed–Solomon FEC, and
//! client-side reassembly.
//!
//! Each datagram = 32-byte header + one equal-sized shard. A frame of `k` data
//! shards gets `m` parity shards; any `k` of the `k + m` rebuild it. A frame
//! that still cannot be rebuilt (or a gap in frame ids) breaks the H.264
//! reference chain, so the reassembler drops every following delta frame
//! until a keyframe arrives and tells the caller to request one.

use std::collections::BTreeMap;

pub const HEADER_LEN: usize = 32;
pub const FLAG_KEYFRAME: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FragHeader {
    pub frame_id: u32,
    pub index: u16,
    /// Data + parity shards.
    pub count: u16,
    pub data_count: u16,
    pub flags: u8,
    pub frame_len: u32,
    /// Host wall-clock time when the frame was captured.
    pub capture_us: u64,
    /// Host wall-clock time when encoding finished.
    pub encoded_us: u64,
}

impl FragHeader {
    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.frame_id.to_le_bytes());
        out.extend_from_slice(&self.index.to_le_bytes());
        out.extend_from_slice(&self.count.to_le_bytes());
        out.extend_from_slice(&self.data_count.to_le_bytes());
        out.push(self.flags);
        out.push(0);
        out.extend_from_slice(&self.frame_len.to_le_bytes());
        out.extend_from_slice(&self.capture_us.to_le_bytes());
        out.extend_from_slice(&self.encoded_us.to_le_bytes());
    }

    pub fn parse(b: &[u8]) -> Option<(Self, &[u8])> {
        if b.len() < HEADER_LEN {
            return None;
        }
        let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let u16_at = |o: usize| u16::from_le_bytes(b[o..o + 2].try_into().unwrap());
        let u64_at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let h = FragHeader {
            frame_id: u32_at(0),
            index: u16_at(4),
            count: u16_at(6),
            data_count: u16_at(8),
            flags: b[10],
            frame_len: u32_at(12),
            capture_us: u64_at(16),
            encoded_us: u64_at(24),
        };
        let shard = &b[HEADER_LEN..];
        let valid = h.data_count > 0
            && h.data_count <= h.count
            && h.index < h.count
            && shard.len() * h.data_count as usize >= h.frame_len as usize;
        valid.then_some((h, shard))
    }
}

/// Split an encoded frame into datagrams no larger than `max_datagram`, adding
/// `fec_pct` % parity shards (at least one when `fec_pct > 0`).
pub fn fragment(
    frame_id: u32,
    keyframe: bool,
    capture_us: u64,
    encoded_us: u64,
    data: &[u8],
    max_datagram: usize,
    fec_pct: u32,
) -> Vec<Vec<u8>> {
    let max_shard = (max_datagram - HEADER_LEN) & !1;
    let k = data.len().div_ceil(max_shard).max(1);
    // RS needs equal, even-sized shards; size them to waste as little as possible.
    let shard = (data.len().div_ceil(k) + 1) & !1;
    let m = if fec_pct == 0 { 0 } else { (k * fec_pct as usize).div_ceil(100) };
    assert!(k + m <= u16::MAX as usize, "frame too large");

    let mut shards: Vec<Vec<u8>> = (0..k)
        .map(|i| {
            let mut s = data[(i * shard).min(data.len())..((i + 1) * shard).min(data.len())].to_vec();
            s.resize(shard, 0);
            s
        })
        .collect();
    if m > 0 {
        shards.extend(reed_solomon_simd::encode(k, m, &shards).expect("RS encode"));
    }
    shards
        .iter()
        .enumerate()
        .map(|(i, payload)| {
            let mut d = Vec::with_capacity(HEADER_LEN + payload.len());
            FragHeader {
                frame_id,
                index: i as u16,
                count: (k + m) as u16,
                data_count: k as u16,
                flags: if keyframe { FLAG_KEYFRAME } else { 0 },
                frame_len: data.len() as u32,
                capture_us,
                encoded_us,
            }
            .write(&mut d);
            d.extend_from_slice(payload);
            d
        })
        .collect()
}

pub struct Frame {
    pub frame_id: u32,
    pub keyframe: bool,
    pub capture_us: u64,
    pub encoded_us: u64,
    /// Local time the last fragment arrived.
    pub complete_us: u64,
    pub data: Vec<u8>,
}

struct Partial {
    first_seen_us: u64,
    header: FragHeader,
    received: usize,
    parts: Vec<Option<Vec<u8>>>,
}

#[derive(Default, Debug, Clone, Copy)]
pub struct ReassemblyStats {
    pub frames_complete: u64,
    /// Frames that were missing data shards and were rebuilt from parity.
    pub frames_recovered: u64,
    pub frames_lost: u64,
    /// Complete delta frames discarded while waiting for a keyframe.
    pub frames_discarded: u64,
    pub bytes: u64,
}

pub enum Event {
    Frame(Frame),
    /// The reference chain is broken; ask the host for a keyframe.
    NeedKeyframe,
}

pub struct Reassembler {
    partial: BTreeMap<u32, Partial>,
    last_delivered: Option<u32>,
    waiting_for_keyframe: bool,
    timeout_us: u64,
    pub stats: ReassemblyStats,
}

impl Reassembler {
    pub fn new(timeout_us: u64) -> Self {
        Self {
            partial: BTreeMap::new(),
            last_delivered: None,
            waiting_for_keyframe: true,
            timeout_us,
            stats: Default::default(),
        }
    }

    pub fn push(&mut self, datagram: &[u8], now_us: u64, out: &mut Vec<Event>) {
        let Some((h, payload)) = FragHeader::parse(datagram) else { return };
        self.stats.bytes += datagram.len() as u64;
        if self.last_delivered.is_some_and(|last| h.frame_id <= last) {
            return; // late or duplicate
        }
        let p = self.partial.entry(h.frame_id).or_insert_with(|| Partial {
            first_seen_us: now_us,
            header: h,
            received: 0,
            parts: vec![None; h.count as usize],
        });
        if p.parts.len() != h.count as usize || p.parts[h.index as usize].is_some() {
            return;
        }
        p.parts[h.index as usize] = Some(payload.to_vec());
        p.received += 1;
        if p.received < h.data_count as usize {
            return;
        }

        let p = self.partial.remove(&h.frame_id).unwrap();
        // Anything older than a complete frame will never be useful.
        let older: Vec<u32> = self.partial.range(..h.frame_id).map(|(k, _)| *k).collect();
        for k in older {
            self.partial.remove(&k);
        }
        let expected = self.last_delivered.map_or(h.frame_id, |l| l.wrapping_add(1));
        if h.frame_id != expected {
            self.stats.frames_lost += (h.frame_id - expected) as u64;
            self.break_chain(out);
        }
        self.last_delivered = Some(h.frame_id);
        self.stats.frames_complete += 1;
        let keyframe = p.header.flags & FLAG_KEYFRAME != 0;
        if self.waiting_for_keyframe && !keyframe {
            self.stats.frames_discarded += 1;
            return;
        }
        self.waiting_for_keyframe = false;
        let Some(data) = self.rebuild(p) else {
            self.break_chain(out);
            return;
        };
        out.push(Event::Frame(Frame {
            frame_id: h.frame_id,
            keyframe,
            capture_us: h.capture_us,
            encoded_us: h.encoded_us,
            complete_us: now_us,
            data,
        }));
    }

    /// Expire partial frames whose fragments never all arrived. Needed because
    /// with variable frame rate there may be no newer frame to reveal the loss.
    pub fn tick(&mut self, now_us: u64, out: &mut Vec<Event>) {
        let expired: Vec<u32> = self
            .partial
            .iter()
            .filter(|(_, p)| now_us.saturating_sub(p.first_seen_us) > self.timeout_us)
            .map(|(k, _)| *k)
            .collect();
        if let Some(&max) = expired.iter().max() {
            for k in &expired {
                self.partial.remove(k);
            }
            let first_missing = self.last_delivered.map_or(max, |l| l.wrapping_add(1));
            self.stats.frames_lost += (max + 1 - first_missing) as u64;
            self.last_delivered = Some(max);
            self.break_chain(out);
        }
    }

    fn rebuild(&mut self, p: Partial) -> Option<Vec<u8>> {
        let k = p.header.data_count as usize;
        let m = p.parts.len() - k;
        let missing: Vec<usize> = (0..k).filter(|&i| p.parts[i].is_none()).collect();
        let mut data_shards = p.parts;
        let parity = data_shards.split_off(k);
        if !missing.is_empty() {
            let originals = data_shards.iter().enumerate().filter_map(|(i, s)| s.as_ref().map(|s| (i, s)));
            let recovery = parity.iter().enumerate().filter_map(|(i, s)| s.as_ref().map(|s| (i, s)));
            let restored = reed_solomon_simd::decode(k, m, originals, recovery).ok()?;
            for (i, s) in restored {
                data_shards[i] = Some(s);
            }
            self.stats.frames_recovered += 1;
        }
        let mut data: Vec<u8> = data_shards.into_iter().flatten().flatten().collect();
        data.truncate(p.header.frame_len as usize);
        Some(data)
    }

    fn break_chain(&mut self, out: &mut Vec<Event>) {
        self.waiting_for_keyframe = true;
        out.push(Event::NeedKeyframe);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(evs: &[Event]) -> Vec<u32> {
        evs.iter()
            .filter_map(|e| match e {
                Event::Frame(f) => Some(f.frame_id),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn roundtrip_out_of_order() {
        let data: Vec<u8> = (0..5000u32).map(|i| i as u8).collect();
        let mut d = fragment(0, true, 1, 2, &data, 1200, 0);
        d.reverse();
        let mut r = Reassembler::new(100_000);
        let mut out = vec![];
        for x in &d {
            r.push(x, 0, &mut out);
        }
        match &out[..] {
            [Event::Frame(f)] => assert_eq!(f.data, data),
            _ => panic!("expected one frame"),
        }
    }

    #[test]
    fn loss_drops_until_keyframe() {
        let mut r = Reassembler::new(100_000);
        let mut out = vec![];
        let send = |r: &mut Reassembler, id, key, out: &mut Vec<Event>, skip: bool| {
            for (i, d) in fragment(id, key, 0, 0, &[7; 3000], 1200, 0).iter().enumerate() {
                if !(skip && i == 1) {
                    r.push(d, 0, out);
                }
            }
        };
        send(&mut r, 0, true, &mut out, false);
        send(&mut r, 1, false, &mut out, true); // fragment lost
        send(&mut r, 2, false, &mut out, false); // discarded: chain broken
        send(&mut r, 3, true, &mut out, false);
        send(&mut r, 4, false, &mut out, false);
        assert_eq!(frames(&out), vec![0, 3, 4]);
        assert!(out.iter().any(|e| matches!(e, Event::NeedKeyframe)));
        assert_eq!(r.stats.frames_lost, 1);
        assert_eq!(r.stats.frames_discarded, 1);
    }

    #[test]
    fn fec_rebuilds_lost_shards() {
        let data: Vec<u8> = (0..50_000u32).map(|i| (i * 7) as u8).collect();
        let d = fragment(0, true, 0, 0, &data, 1200, 10);
        let k = data.len().div_ceil(1200 - HEADER_LEN);
        assert!(d.len() > k);
        let mut r = Reassembler::new(100_000);
        let mut out = vec![];
        // Drop as many data shards as there are parity shards.
        for x in d.iter().skip(d.len() - k) {
            r.push(x, 0, &mut out);
        }
        match &out[..] {
            [Event::Frame(f)] => assert_eq!(f.data, data),
            _ => panic!("expected rebuilt frame"),
        }
        assert_eq!(r.stats.frames_recovered, 1);
    }

    #[test]
    fn timeout_detects_trailing_loss() {
        let mut r = Reassembler::new(50_000);
        let mut out = vec![];
        for d in fragment(0, true, 0, 0, &[1; 100], 1200, 0) {
            r.push(&d, 0, &mut out);
        }
        let d = fragment(1, false, 0, 0, &[1; 3000], 1200, 0);
        r.push(&d[0], 10, &mut out);
        out.clear();
        r.tick(100_000, &mut out);
        assert!(matches!(out[..], [Event::NeedKeyframe]));
    }
}
