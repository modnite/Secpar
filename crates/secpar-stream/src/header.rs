//! The 16-byte PRS packet header.

pub const VERSION: u8 = 1;

/// PROBE flag: a client timing another path. The host answers to the sender and keeps sending the
/// stream where it was (hosts that list the `pathprobe` capability).
pub const PATH_TEST: u8 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Type {
    Video = 1,
    Fec = 2,
    Audio = 3,
    Input = 4,
    Report = 5,
    Idr = 6,
    Cursor = 7,
    Probe = 8,
    Bye = 9,
    /// Client asks for lost video packets again ([`crate::nack`]).
    Nack = 10,
    /// The client's microphone: `captureUs` u64, then one Opus packet (48 kHz mono, 20 ms).
    Mic = 11,
    /// The client's camera: one piece of a frame (`captureUs` u64 ‖ JPEG), see `docs/stream-protocol.md`.
    Cam = 12,
}

impl Type {
    fn from_u8(v: u8) -> Option<Type> {
        Some(match v {
            1 => Type::Video,
            2 => Type::Fec,
            3 => Type::Audio,
            4 => Type::Input,
            5 => Type::Report,
            6 => Type::Idr,
            7 => Type::Cursor,
            8 => Type::Probe,
            9 => Type::Bye,
            10 => Type::Nack,
            11 => Type::Mic,
            12 => Type::Cam,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub typ: Type,
    /// FEC percentage `p` for VIDEO/FEC; 0 otherwise.
    pub flags: u8,
    /// Data shards in the whole frame for VIDEO/FEC; 0 otherwise.
    pub k: u16,
    pub seq: u32,
    pub frame_id: u32,
    pub frag: u16,
    pub count: u16,
}

impl Header {
    pub fn encode(&self) -> [u8; 16] {
        let mut b = [0u8; 16];
        b[0] = (VERSION << 4) | self.typ as u8;
        b[1] = self.flags;
        b[2..4].copy_from_slice(&self.k.to_be_bytes());
        b[4..8].copy_from_slice(&self.seq.to_be_bytes());
        b[8..12].copy_from_slice(&self.frame_id.to_be_bytes());
        b[12..14].copy_from_slice(&self.frag.to_be_bytes());
        b[14..16].copy_from_slice(&self.count.to_be_bytes());
        b
    }

    pub fn decode(b: &[u8]) -> Option<Header> {
        if b.len() < 16 || b[0] >> 4 != VERSION {
            return None;
        }
        Some(Header {
            typ: Type::from_u8(b[0] & 0x0F)?,
            flags: b[1],
            k: u16::from_be_bytes(b[2..4].try_into().ok()?),
            seq: u32::from_be_bytes(b[4..8].try_into().ok()?),
            frame_id: u32::from_be_bytes(b[8..12].try_into().ok()?),
            frag: u16::from_be_bytes(b[12..14].try_into().ok()?),
            count: u16::from_be_bytes(b[14..16].try_into().ok()?),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mic_packets_keep_their_type_and_number() {
        let h = Header { typ: Type::Mic, flags: 0, k: 0, seq: 7, frame_id: 41, frag: 0, count: 0 };
        let b = h.encode();
        assert_eq!(b[0], 0x1B);
        assert_eq!(Header::decode(&b), Some(h));
        let mut unknown = b;
        unknown[0] = 0x1D;
        assert_eq!(Header::decode(&unknown), None, "types past CAM stay unknown");
        let cam = Header { typ: Type::Cam, flags: 0, k: 0, seq: 8, frame_id: 3, frag: 2, count: 9 };
        assert_eq!(cam.encode()[0], 0x1C);
        assert_eq!(Header::decode(&cam.encode()), Some(cam));
    }
}
