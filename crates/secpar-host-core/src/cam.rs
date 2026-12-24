//! A client's camera arriving at the host (CAM packets, docs/stream-protocol.md, Camera): frames
//! put back together from their pieces. Every host shows the JPEG it gets as a camera of its own.
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// Plaintext bytes in one CAM packet, the same as a video shard.
pub const CHUNK: usize = 1152;
/// The picture size clients send, and the one the virtual cameras offer.
pub const WIDTH: u32 = 1280;
pub const HEIGHT: u32 = 720;
/// A frame of more pieces than this is refused (about 2.3 MB).
pub const MOST_CHUNKS: u16 = 2048;
/// A frame not complete this long after its first piece is given up.
const GIVE_UP: Duration = Duration::from_millis(250);
/// A frame number this far behind the newest shown, or behind it this long after, is a client that
/// started counting again (another camera, a new connection), not a late frame.
const RESTART: u32 = 60;
const RESTART_AFTER: Duration = Duration::from_millis(500);

struct Partial {
    count: u16,
    pieces: BTreeMap<u16, Vec<u8>>,
    first: Instant,
}

/// Puts camera frames back together, from their spare packets too when the client sends some. Frames
/// that lose more are dropped: the next one follows in 33 ms, and a camera picture repeated or
/// skipped once is not noticed.
#[derive(Default)]
pub struct Assembler {
    partial: BTreeMap<u32, Partial>,
    /// The newest frame handed out: older ones that complete later are stale.
    last: Option<(u32, Instant)>,
    pub dropped: u64,
    /// Frames that only their spare packets saved.
    pub saved: u64,
}

impl Assembler {
    /// One CAM packet: frame number, piece index (spare packets go on from the count), piece count,
    /// plaintext. A whole frame's JPEG
    /// (without its `captureUs`) comes back once its last piece arrives.
    pub fn push(&mut self, frame: u32, frag: u16, count: u16, data: &[u8]) -> Option<Vec<u8>> {
        if count == 0 || count > MOST_CHUNKS || frag >= count.saturating_mul(2) || data.is_empty() {
            return None;
        }
        // Spare packets are numbered on from the last piece.
        if data.len() > if frag < count { CHUNK } else { CHUNK + 3 } {
            return None;
        }
        let now = Instant::now();
        if let Some((last, at)) = self.last.filter(|(last, _)| frame <= *last) {
            if last - frame < RESTART && now.duration_since(at) < RESTART_AFTER {
                return None;
            }
            self.last = None;
            self.partial.clear();
        }
        let before = self.partial.len();
        self.partial.retain(|_, p| now.duration_since(p.first) < GIVE_UP);
        self.dropped += (before - self.partial.len()) as u64;
        let p = self.partial.entry(frame).or_insert_with(|| Partial { count, pieces: BTreeMap::new(), first: now });
        if p.count != count {
            return None;
        }
        p.pieces.insert(frag, data.to_vec());
        let all = p.pieces.range(..count).count() == count as usize;
        let restored = if all { None } else { secpar_stream::camera::restore(count, &p.pieces) };
        if !all && restored.is_none() {
            if self.partial.len() > 4 {
                // Pieces of many frames at once: the oldest will not make it.
                let oldest = *self.partial.keys().next().unwrap();
                self.partial.remove(&oldest);
                self.dropped += 1;
            }
            return None;
        }
        let p = self.partial.remove(&frame)?;
        // Frames before this one are too late now.
        let before = self.partial.len();
        self.partial.retain(|n, _| *n > frame);
        self.dropped += (before - self.partial.len()) as u64;
        self.last = Some((frame, now));
        self.saved += restored.is_some() as u64;
        let whole = restored.unwrap_or_else(|| p.pieces.into_values().take(count as usize).flatten().collect());
        let jpeg = whole.get(8..)?;
        // A JPEG starts FF D8; anything else is not shown.
        (jpeg.len() > 4 && jpeg[0] == 0xFF && jpeg[1] == 0xD8).then(|| jpeg.to_vec())
    }
}

/// Splits one frame (`captureUs` ‖ JPEG) into CAM packet plaintexts, for clients and tests.
pub fn split(capture_us: u64, jpeg: &[u8]) -> Vec<Vec<u8>> {
    let mut whole = capture_us.to_be_bytes().to_vec();
    whole.extend_from_slice(jpeg);
    whole.chunks(CHUNK).map(<[u8]>::to_vec).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(n: usize) -> Vec<u8> {
        let mut j = vec![0x55; n];
        j[0] = 0xFF;
        j[1] = 0xD8;
        j
    }

    #[test]
    fn a_frame_comes_back_whatever_order_its_pieces_arrive_in() {
        let frame = jpeg(5000);
        let mut pieces = split(7, &frame);
        pieces.reverse();
        let count = pieces.len() as u16;
        let mut a = Assembler::default();
        let mut out = None;
        for (i, p) in pieces.iter().enumerate() {
            out = a.push(1, count - 1 - i as u16, count, p);
        }
        assert_eq!(out, Some(frame));
    }

    #[test]
    fn a_frame_missing_a_piece_is_dropped_and_a_late_one_is_ignored() {
        let mut a = Assembler::default();
        let one = split(1, &jpeg(3000));
        let two = split(2, &jpeg(3000));
        let n = one.len() as u16;
        assert_eq!(a.push(1, 0, n, &one[0]), None);
        let mut got = None;
        for (i, p) in two.iter().enumerate() {
            got = a.push(2, i as u16, n, p);
        }
        assert!(got.is_some());
        for (i, p) in one.iter().enumerate().skip(1) {
            assert_eq!(a.push(1, i as u16, n, p), None, "frame 1 is older than what was shown");
        }
    }

    #[test]
    fn spare_packets_stand_in_for_lost_pieces() {
        let frame = jpeg(58_000);
        let mut whole = 7u64.to_be_bytes().to_vec();
        whole.extend_from_slice(&frame);
        let mut packets = split(7, &frame);
        let count = packets.len() as u16;
        packets.extend(secpar_stream::camera::spares(&whole, 10));
        let mut a = Assembler::default();
        let mut shown = 0;
        for n in 0..20u32 {
            for (i, p) in packets.iter().enumerate() {
                // Four pieces of every picture are lost, others each time.
                if (0..4).any(|l| (n as usize * 7 + l * 11) % count as usize == i) {
                    continue;
                }
                if let Some(got) = a.push(n, i as u16, count, p) {
                    assert_eq!(got, frame);
                    shown += 1;
                }
            }
        }
        assert_eq!((shown, a.saved), (20, 20));
    }

    #[test]
    fn a_client_that_counts_from_zero_again_is_shown_at_once() {
        let mut a = Assembler::default();
        let one = split(1, &jpeg(900));
        assert!(a.push(9000, 0, 1, &one[0]).is_some());
        assert!(a.push(8999, 0, 1, &one[0]).is_none(), "late");
        assert!(a.push(0, 0, 1, &one[0]).is_some(), "another camera took over");
        assert!(a.push(1, 0, 1, &one[0]).is_some());
        // Too few frames shown to tell by the number: the time tells.
        assert!(a.push(0, 0, 1, &one[0]).is_none());
        a.last = a.last.map(|(n, t)| (n, t - RESTART_AFTER));
        assert!(a.push(0, 0, 1, &one[0]).is_some());
    }

    #[test]
    fn nonsense_is_refused() {
        let mut a = Assembler::default();
        assert_eq!(a.push(1, 3, 3, &[1]), None);
        assert_eq!(a.push(1, 3, 3, &[60; CHUNK + 3]), None);
        assert_eq!(a.push(1, 6, 3, &[10; CHUNK + 3]), None);
        assert_eq!(a.push(1, 0, 0, &[1]), None);
        assert_eq!(a.push(1, 0, 1, &[0u8; 20]), None, "not a JPEG");
    }
}
