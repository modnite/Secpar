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
/// A frame fewer than this many behind the last one shown is a late one (half a second of them).
const LATE: u32 = 16;

struct Partial {
    count: u16,
    pieces: BTreeMap<u16, Vec<u8>>,
    first: Instant,
}

/// Puts camera frames back together. Frames that lose a piece are dropped: the next one follows
/// in 33 ms, and a camera picture repeated or skipped once is not noticed.
#[derive(Default)]
pub struct Assembler {
    partial: BTreeMap<u32, Partial>,
    /// The newest frame handed out: older ones that complete later are stale.
    last: Option<u32>,
    pub dropped: u64,
}

impl Assembler {
    /// One CAM packet: frame number, piece index, piece count, plaintext. A whole frame's JPEG
    /// (without its `captureUs`) comes back once its last piece arrives.
    pub fn push(&mut self, frame: u32, frag: u16, count: u16, data: &[u8]) -> Option<Vec<u8>> {
        if count == 0 || count > MOST_CHUNKS || frag >= count || data.is_empty() || data.len() > CHUNK {
            return None;
        }
        if let Some(last) = self.last.filter(|last| frame <= *last) {
            if last - frame < LATE {
                return None;
            }
            // Far below the last one: the client switched cameras, and each camera counts from 0.
            self.partial.clear();
            self.last = None;
        }
        let now = Instant::now();
        let before = self.partial.len();
        self.partial.retain(|_, p| now.duration_since(p.first) < GIVE_UP);
        self.dropped += (before - self.partial.len()) as u64;
        let p = self.partial.entry(frame).or_insert_with(|| Partial { count, pieces: BTreeMap::new(), first: now });
        if p.count != count {
            return None;
        }
        p.pieces.insert(frag, data.to_vec());
        if p.pieces.len() < count as usize {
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
        self.last = Some(frame);
        let whole: Vec<u8> = p.pieces.into_values().flatten().collect();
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
    fn another_camera_counting_from_zero_is_shown_at_once() {
        let mut a = Assembler::default();
        let mut show = |frame: u32| {
            let pieces = split(1, &jpeg(3000));
            let mut got = None;
            for (i, p) in pieces.iter().enumerate() {
                got = a.push(frame, i as u16, pieces.len() as u16, p);
            }
            got.is_some()
        };
        assert!((0..900).all(&mut show), "the first camera");
        assert!(!show(890), "a late frame of the same camera stays ignored");
        assert!((0..30).all(&mut show), "the camera switched to");
    }

    #[test]
    fn nonsense_is_refused() {
        let mut a = Assembler::default();
        assert_eq!(a.push(1, 3, 3, &[1]), None);
        assert_eq!(a.push(1, 0, 0, &[1]), None);
        assert_eq!(a.push(1, 0, 1, &[0u8; 20]), None, "not a JPEG");
    }
}
