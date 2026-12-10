//! A client's microphone arriving at the host (MIC packets, docs/stream-protocol.md): the jitter
//! buffer every host plays it out of. Packets carry 20 ms of Opus each and are numbered from 0 by
//! the client for every `dev.start`.
use std::collections::BTreeMap;

/// Samples in one 20 ms packet at 48 kHz, one channel.
pub const FRAME: usize = 960;
/// Packets held before playing starts: 40 ms, enough for ordinary Wi-Fi jitter.
const TARGET: usize = 2;
/// More than this many packets waiting means the client's clock runs ahead or a burst arrived
/// late: the oldest are dropped so the delay stays near [TARGET].
const MOST: usize = 6;
/// Packets concealed in a row before the buffer waits to fill again (200 ms).
const GIVE_UP: u32 = 10;

/// What to play for the next 20 ms.
#[derive(Debug, PartialEq, Eq)]
pub enum Playout {
    /// The packet that was due.
    Packet(Vec<u8>),
    /// The packet that was due is lost; the next one carries it as in-band FEC.
    Fec(Vec<u8>),
    /// Lost with nothing to recover it from: the decoder conceals.
    Conceal,
    /// Nothing to play yet (or any more): silence.
    Silence,
}

#[derive(Default)]
pub struct Jitter {
    waiting: BTreeMap<u32, Vec<u8>>,
    /// The packet number due next, once playing.
    next: Option<u32>,
    concealed: u32,
    /// Packets that never arrived in time, for the connection log.
    pub lost: u64,
}

impl Jitter {
    /// A packet as it arrives, without its 8-byte `captureUs`.
    pub fn push(&mut self, number: u32, opus: &[u8]) {
        if opus.is_empty() || opus.len() > 1275 {
            return;
        }
        if self.next.is_some_and(|next| number < next) {
            return; // too late, already played or concealed
        }
        self.waiting.insert(number, opus.to_vec());
        if self.waiting.len() > 50 {
            // A second behind: start again from what is newest.
            let newest = *self.waiting.keys().next_back().unwrap();
            self.waiting.retain(|n, _| *n == newest);
            self.next = None;
        }
    }

    /// Called every 20 ms.
    pub fn tick(&mut self) -> Playout {
        let next = match self.next {
            Some(next) => next,
            None if self.waiting.len() >= TARGET => *self.waiting.keys().next().unwrap(),
            None => return Playout::Silence,
        };
        let mut next = next;
        while self.waiting.len() > MOST {
            let (oldest, _) = self.waiting.pop_first().unwrap();
            next = next.max(oldest + 1);
        }
        self.next = Some(next.wrapping_add(1));
        if let Some(packet) = self.waiting.remove(&next) {
            self.concealed = 0;
            return Playout::Packet(packet);
        }
        self.lost += 1;
        if let Some(following) = self.waiting.get(&next.wrapping_add(1)) {
            self.concealed = 0;
            return Playout::Fec(following.clone());
        }
        self.concealed += 1;
        if self.concealed >= GIVE_UP {
            // The client stopped or the path is down: wait for the buffer to fill again.
            self.next = None;
            self.concealed = 0;
            self.waiting.clear();
            return Playout::Silence;
        }
        Playout::Conceal
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(j: &mut Jitter, numbers: impl IntoIterator<Item = u32>) {
        for n in numbers {
            j.push(n, &[n as u8 + 1]);
        }
    }
    fn played(p: Playout) -> Option<u8> {
        match p {
            Playout::Packet(b) => Some(b[0] - 1),
            _ => None,
        }
    }

    #[test]
    fn waits_for_two_packets_then_plays_in_order() {
        let mut j = Jitter::default();
        assert_eq!(j.tick(), Playout::Silence);
        feed(&mut j, [1, 0]);
        assert_eq!(played(j.tick()), Some(0));
        assert_eq!(played(j.tick()), Some(1));
        assert_eq!(j.tick(), Playout::Conceal);
    }

    #[test]
    fn a_single_loss_comes_back_from_the_next_packets_fec() {
        let mut j = Jitter::default();
        feed(&mut j, [0, 2, 3]);
        assert_eq!(played(j.tick()), Some(0));
        assert_eq!(j.tick(), Playout::Fec(vec![3]));
        assert_eq!(played(j.tick()), Some(2));
        assert_eq!(j.lost, 1);
    }

    #[test]
    fn late_packets_are_dropped_and_a_backlog_is_trimmed() {
        let mut j = Jitter::default();
        feed(&mut j, 0..10);
        assert_eq!(played(j.tick()), Some(4), "only the newest few wait, so delay stays low");
        j.push(1, &[9]);
        assert_eq!(played(j.tick()), Some(5));
    }

    #[test]
    fn a_long_silence_resets_and_refills() {
        let mut j = Jitter::default();
        feed(&mut j, [0, 1]);
        j.tick();
        j.tick();
        for _ in 0..GIVE_UP - 1 {
            assert_eq!(j.tick(), Playout::Conceal);
        }
        assert_eq!(j.tick(), Playout::Silence);
        feed(&mut j, [40]);
        assert_eq!(j.tick(), Playout::Silence, "waits for two again");
        feed(&mut j, [41]);
        assert_eq!(played(j.tick()), Some(40));
    }
}
