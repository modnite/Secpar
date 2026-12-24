//! Sound on a link that loses packets: each packet can also carry the one before it, so a single
//! lost packet costs nothing. A client asks for that in its REPORT ([`TWICE`]) once packets go
//! missing, and only hosts and clients that know the bit use it.

/// AUDIO header flag: the packet before this one is inside too.
pub const PAIRED: u8 = 1;
/// REPORT byte 16, bit 2: send every sound packet twice.
pub const TWICE: u8 = 4;
/// Length of the sound in one packet.
pub const PACKET_US: u64 = 10_000;
/// A piece older than this is not worth sending again: the host was silent or muted in between.
const MAX_AGE_US: u64 = 100_000;

/// One sound packet as captured: its number, its time on the host's clock and its Opus data.
#[derive(Debug, PartialEq, Eq)]
pub struct Piece<'a> {
    pub number: u32,
    pub capture_us: u64,
    pub opus: &'a [u8],
}

fn time(plain: &[u8]) -> Option<(u64, &[u8])> {
    let (t, opus) = plain.split_first_chunk::<8>()?;
    (!opus.is_empty()).then(|| (u64::from_be_bytes(*t), opus))
}

/// The plaintext of a [`PAIRED`] packet from two plain ones (`captureUs` u64, then Opus): `captureUs`
/// u64, how much older the spare is in µs u32, the spare's length u16, the spare, then this packet's
/// Opus. None when the two don't belong together or don't fit in one datagram.
pub fn pair(plain: &[u8], before: &[u8]) -> Option<Vec<u8>> {
    let ((t, opus), (t0, spare)) = (time(plain)?, time(before)?);
    let age = t.checked_sub(t0).filter(|a| *a <= MAX_AGE_US)?;
    if 14 + spare.len() + opus.len() > super::MAX_PLAIN { return None; }
    Some([&t.to_be_bytes()[..], &(age as u32).to_be_bytes(), &(spare.len() as u16).to_be_bytes(), spare, opus].concat())
}

/// Header flags and plaintext for a packet that should carry `before` too, where that works out.
pub fn packet<'a>(plain: &'a [u8], before: Option<&[u8]>) -> (u8, std::borrow::Cow<'a, [u8]>) {
    match before.and_then(|b| pair(plain, b)) {
        Some(both) => (PAIRED, both.into()),
        None => (0, plain.into()),
    }
}

/// What an AUDIO packet holds: the packet before it, if it carries one, and its own.
pub fn pieces(number: u32, flags: u8, plain: &[u8]) -> Option<(Option<Piece<'_>>, Piece<'_>)> {
    let (capture_us, rest) = time(plain)?;
    if flags & PAIRED == 0 { return Some((None, Piece { number, capture_us, opus: rest })); }
    let age = u32::from_be_bytes(rest.get(..4)?.try_into().ok()?) as u64;
    let len = u16::from_be_bytes(rest.get(4..6)?.try_into().ok()?) as usize;
    let (spare, opus) = (rest.get(6..6 + len)?, rest.get(6 + len..)?);
    if opus.is_empty() { return None; }
    let spare = (!spare.is_empty()).then(|| Piece { number: number.wrapping_sub(1), capture_us: capture_us.saturating_sub(age), opus: spare });
    Some((spare, Piece { number, capture_us, opus }))
}

/// How a packet follows the last one played.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    /// The host was silent before it: the numbers go on by one while the capture time jumps.
    pub after_pause: bool,
    /// Packets missing just before it.
    pub lost: u32,
}

/// Puts arriving packets in order: leaves out the ones already played or passed over.
#[derive(Default)]
pub struct Order(Option<(u32, u64)>);
impl Order {
    pub fn place(&mut self, number: u32, capture_us: u64) -> Option<Place> {
        let place = match self.0 {
            None => Place::default(),
            Some((n, t)) => {
                let step = number.wrapping_sub(n) as i32;
                if step <= 0 {
                    if capture_us <= t { return None; }
                    Place::default() // the host started counting again
                } else {
                    Place { after_pause: step == 1 && capture_us >= t.saturating_add(2 * PACKET_US), lost: step as u32 - 1 }
                }
            }
        };
        self.0 = Some((number, capture_us));
        Some(place)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn plain(t: u64, opus: &[u8]) -> Vec<u8> { [&t.to_be_bytes()[..], opus].concat() }

    #[test]
    fn a_paired_packet_gives_both_pieces_back() {
        let packet = pair(&plain(1_010_000, b"now"), &plain(1_000_000, b"then")).unwrap();
        // The Android test decodes these same bytes.
        assert_eq!(packet, [&1_010_000u64.to_be_bytes()[..], &[0, 0, 0x27, 0x10, 0, 4], b"thennow"].concat());
        let (spare, own) = pieces(8, PAIRED, &packet).unwrap();
        assert_eq!(spare, Some(Piece { number: 7, capture_us: 1_000_000, opus: b"then" }));
        assert_eq!(own, Piece { number: 8, capture_us: 1_010_000, opus: b"now" });
        assert_eq!(pieces(8, 0, &plain(5, b"x")).unwrap(), (None, Piece { number: 8, capture_us: 5, opus: b"x" }));
    }
    #[test]
    fn pieces_that_do_not_belong_together_stay_apart() {
        assert!(pair(&plain(5_000_000, b"a"), &plain(1_000_000, b"b")).is_none(), "the host was silent between");
        assert!(pair(&plain(1, b"a"), &plain(2, b"b")).is_none());
        assert!(pair(&plain(10_000, &[1; 700]), &plain(0, &[1; 700])).is_none(), "too big for one datagram");
        assert!(pair(&plain(10_000, &[1; 577]), &plain(0, &[1; 577])).unwrap().len() <= crate::MAX_PLAIN);
    }
    #[test]
    fn broken_packets_are_refused() {
        let packet = pair(&plain(10_000, b"now"), &plain(0, b"then")).unwrap();
        for n in 0..packet.len() - 2 { assert!(pieces(1, PAIRED, &packet[..n]).is_none(), "{n} bytes"); }
        assert!(pieces(1, 0, &[0; 8]).is_none());
    }
    #[test]
    fn a_silent_host_is_told_from_lost_packets() {
        let (mut o, on) = (Order::default(), Place::default());
        assert_eq!(o.place(0, 1_000_000), Some(on), "first packet");
        assert_eq!(o.place(1, 1_010_000), Some(on));
        assert_eq!(o.place(1, 1_010_000), None, "the spare of a packet that arrived");
        assert_eq!(o.place(2, 5_000_000), Some(Place { after_pause: true, lost: 0 }), "silent for four seconds");
        assert_eq!(o.place(6, 5_040_000), Some(Place { after_pause: false, lost: 3 }));
        assert_eq!(o.place(5, 5_030_000), None, "late packet");
        assert_eq!(o.place(0, 6_000_000), Some(on), "the host started again");
        let mut o = Order(Some((u32::MAX, 0)));
        assert_eq!(o.place(1, 20_000), Some(Place { after_pause: false, lost: 1 }));
    }
}
