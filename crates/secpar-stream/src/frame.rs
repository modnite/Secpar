//! Video frames ↔ shards: a 16-byte frame header, then the encoded bitstream.

use super::{fec, Header, Type, SHARD};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Codec {
    H264 = 1,
    Hevc = 2,
    Av1 = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    pub len: u32,
    pub capture_us: u64,
    pub keyframe: bool,
    /// The encoder refreshes the picture gradually: a lost frame heals within half a second, so
    /// the receiver keeps decoding instead of waiting for a key frame. Bit 1 of byte 12; older
    /// receivers read only bit 0.
    pub refresh: bool,
    pub codec: Codec,
}

impl FrameHeader {
    pub fn encode(&self) -> [u8; 16] {
        let mut b = [0u8; 16];
        b[..4].copy_from_slice(&self.len.to_be_bytes());
        b[4..12].copy_from_slice(&self.capture_us.to_be_bytes());
        b[12] = self.keyframe as u8 | (self.refresh as u8) << 1;
        b[13] = self.codec as u8;
        b
    }

    pub fn decode(b: &[u8]) -> Option<FrameHeader> {
        if b.len() < 16 {
            return None;
        }
        Some(FrameHeader {
            len: u32::from_be_bytes(b[..4].try_into().ok()?),
            capture_us: u64::from_be_bytes(b[4..12].try_into().ok()?),
            keyframe: b[12] & 1 == 1,
            refresh: b[12] & 2 == 2,
            codec: match b[13] {
                1 => Codec::H264,
                2 => Codec::Hevc,
                3 => Codec::Av1,
                _ => return None,
            },
        })
    }
}

/// Packets (headers with seq 0, filled in by the sender) and shard plaintexts for one frame.
///
/// From 20% FEC up (a lossy or far path), each frame also gets at least `fec_pct / 5` parity
/// shards: loss comes in bursts, and a 10-packet frame at 20% had 2 parity shards against bursts
/// of 4-8 lost packets (2026-12-19, 72 ms path). The frame's own `p` is raised to give them, so
/// the layout is the one every client already computes from `k` and `p`.
pub fn packetize(frame_id: u32, fh: &FrameHeader, data: &[u8], fec_pct: usize) -> Vec<(Header, Vec<u8>)> {
    let p = frame_fec(16 + data.len(), fec_pct);
    let mut payload = Vec::with_capacity(16 + data.len());
    payload.extend_from_slice(&fh.encode());
    payload.extend_from_slice(data);
    let (k, shards) = fec::shards(&payload, p);
    let blocks = fec::layout(k, p);
    let n = shards.len() as u16;
    let mut out = Vec::with_capacity(shards.len());
    let mut it = shards.into_iter();
    for (kb, mb) in blocks {
        for j in 0..kb + mb {
            let typ = if j < kb { Type::Video } else { Type::Fec };
            let h = Header { typ, flags: p as u8, k: k as u16, seq: 0, frame_id, frag: out.len() as u16, count: n };
            out.push((h, it.next().expect("layout").to_vec()));
        }
    }
    out
}

/// The FEC percentage one frame of `payload` bytes is sent with (see [packetize]).
pub fn frame_fec(payload: usize, fec_pct: usize) -> usize {
    let p = fec_pct.clamp(5, 50);
    if p < 20 {
        return p;
    }
    let k = payload.div_ceil(SHARD).clamp(1, fec::BLOCK);
    p.max((p / 5 * 100).div_ceil(k)).min(50)
}

/// Rebuilds a frame from its shards in layout order (`k`, `p` from any of its headers).
pub fn assemble(k: usize, p: usize, shards: Vec<Option<Vec<u8>>>) -> Option<(FrameHeader, Vec<u8>)> {
    let all = fec::rebuild(k, p, shards)?;
    let fh = FrameHeader::decode(&all)?;
    let end = 16 + fh.len as usize;
    if end > all.len() || end <= (k - 1) * SHARD && k > 1 {
        return None;
    }
    Some((fh, all[16..end].to_vec()))
}

/// Frames until the picture is whole again, from a recovery point SEI in this access unit: the
/// mark an encoder puts on the first frame of a gradual refresh sweep. `None` without one.
pub fn recovery_frames(codec: Codec, data: &[u8]) -> Option<u32> {
    let starts: Vec<usize> = data.windows(3).enumerate().filter(|(_, w)| w == &[0, 0, 1]).map(|(i, _)| i + 3).collect();
    for (n, &start) in starts.iter().enumerate() {
        let end = starts.get(n + 1).map_or(data.len(), |&next| next - 3);
        let Some(nal) = data.get(start..end) else { continue };
        let mut p = match codec {
            Codec::H264 if nal.first().is_some_and(|b| b & 0x1f == 6) => &nal[1..],
            Codec::Hevc if nal.first().is_some_and(|b| (b >> 1) & 0x3f == 39) && nal.len() > 2 => &nal[2..],
            _ => continue,
        };
        // SEI messages: type and size, each 255s then a last byte; recovery point is type 6.
        loop {
            let mut read = || -> Option<usize> {
                let mut v = 0;
                loop {
                    let (&b, rest) = p.split_first()?;
                    p = rest;
                    v += b as usize;
                    if b != 0xff {
                        return Some(v);
                    }
                }
            };
            let (Some(kind), Some(size)) = (read(), read()) else { break };
            if kind == 6 {
                let count = exp_golomb(p.get(..size.min(p.len()))?)?;
                // HEVC's recovery_poc_cnt is signed; a negative count is whole already.
                return Some(if codec == Codec::Hevc { if count % 2 == 1 { count.div_ceil(2) } else { 0 } } else { count });
            }
            if size >= p.len() || p[size..].first() == Some(&0x80) {
                break;
            }
            p = &p[size..];
        }
    }
    None
}

/// The first unsigned Exp-Golomb value in `b`.
fn exp_golomb(b: &[u8]) -> Option<u32> {
    let bit = |i: usize| b.get(i / 8).map(|byte| (byte >> (7 - i % 8)) & 1);
    let mut zeros = 0;
    while bit(zeros)? == 0 {
        zeros += 1;
        if zeros > 31 {
            return None;
        }
    }
    let mut v: u64 = 1;
    for i in 0..zeros {
        v = v << 1 | u64::from(bit(zeros + 1 + i)?);
    }
    u32::try_from(v - 1).ok()
}

#[cfg(test)]
mod recovery_tests {
    use super::*;

    #[test]
    fn lossy_paths_get_parity_for_a_burst_in_every_frame() {
        for p in [20usize, 25, 35] {
            for k in 1..=64usize {
                let fp = frame_fec(k * SHARD, p);
                let m: usize = fec::layout(k, fp).iter().map(|b| b.1).sum();
                assert!(m >= (p / 5).min(k.div_ceil(2)), "p {p} k {k}: {m} parity at {fp}%");
                assert!(fp >= p && fp <= 50);
            }
        }
        assert_eq!(frame_fec(10 * SHARD, 15), 15, "below 20% nothing changes");
        assert_eq!(frame_fec(10 * SHARD, 20), 40);
    }

    #[test]
    fn recovery_frame_counts_are_read_from_h264_and_hevc() {
        // H.264 SEI: user data (5), then a recovery point (6) of 5 frames: ue(5) = 00110.
        let h264 = [0, 0, 0, 1, 0x67, 1, 0, 0, 1, 0x06, 5, 2, 9, 9, 6, 1, 0b0011_0100, 0x80, 0, 0, 1, 0x65, 0x88];
        assert_eq!(recovery_frames(Codec::H264, &h264), Some(5));
        // A count of 0 is "1" in Exp-Golomb.
        assert_eq!(recovery_frames(Codec::H264, &[0, 0, 1, 0x06, 6, 1, 0x84, 0x80]), Some(0));
        assert_eq!(recovery_frames(Codec::H264, &[0, 0, 1, 0x06, 5, 1, 7, 0x80, 0, 0, 1, 0x41, 1]), None);
        // HEVC prefix SEI, recovery_poc_cnt se(+6) = ue(11) = 0001100.
        assert_eq!(recovery_frames(Codec::Hevc, &[0, 0, 1, 0x4e, 0x01, 6, 1, 0b0001_1000, 0x80]), Some(6));
        assert_eq!(recovery_frames(Codec::Hevc, &[0, 0, 1, 0x02, 1, 6, 1, 0x84]), None);
    }
}
