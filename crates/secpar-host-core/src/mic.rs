//! A client's microphone arriving at the host (MIC packets, docs/stream-protocol.md): the jitter
//! buffer every host plays it out of. Packets carry 20 ms of Opus each and are numbered from 0 by
//! the client for every `dev.start`.
use std::collections::BTreeMap;

/// Samples in one 20 ms packet at 48 kHz, one channel.
pub const FRAME: usize = 960;
/// Packets held before playing starts: 40 ms, enough for ordinary Wi-Fi jitter.
const TARGET: usize = 2;
/// More than this many packets waiting means the client's clock runs ahead or a burst arrived
/// late: the oldest are dropped, so the delay never passes 200 ms.
const MOST: usize = 10;
/// Packets concealed in a row before the buffer waits to fill again (200 ms).
const GIVE_UP: u32 = 10;
/// Every this many ticks (2 s) the delay is looked at again: it shrinks by a packet if every packet
/// came more than [SPARE] packets early, and grows if [LATE] came too late.
const LOOK_EVERY: u32 = 100;
const SPARE: u32 = 2;
const LATE: u32 = 3;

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
    /// Since the last look ([LOOK_EVERY]): ticks, how many packets ahead of its turn the latest
    /// one came, and how many came after it.
    ticks: u32,
    ahead: Option<u32>,
    late: u32,
    /// Packets that never arrived in time, for the connection log.
    pub lost: u64,
}

impl Jitter {
    /// A packet as it arrives, without its 8-byte `captureUs`.
    pub fn push(&mut self, number: u32, opus: &[u8]) {
        if opus.is_empty() || opus.len() > 1275 {
            return;
        }
        if let Some(next) = self.next.filter(|next| number < *next) {
            if next - number > self.concealed {
                // Already played, or something after it was. A long gone one says nothing.
                if next - number <= MOST as u32 {
                    self.late += 1;
                    self.ahead = Some(0);
                }
                return;
            }
            self.ahead = Some(0);
            // Late, and only gaps were filled since: it plays now, and everything after it as much
            // later. That is how the delay grows to what the link needs.
            self.lost = self.lost.saturating_sub(1);
            self.next = Some(number);
            self.concealed = 0;
        }
        if let Some(next) = self.next {
            let ahead = number - next;
            self.ahead = Some(self.ahead.map_or(ahead, |a| a.min(ahead)));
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
        self.ticks += 1;
        if self.late >= LATE && self.waiting.len() < MOST {
            // Too many come after their turn: fill 20 ms in, and everything waits that much longer.
            (self.ticks, self.ahead, self.late) = (0, None, 0);
            self.next = Some(next);
            return Playout::Conceal;
        }
        if self.ticks >= LOOK_EVERY {
            // A quieter link again: skip one packet, so the voice catches up.
            if self.ahead.is_some_and(|n| n > SPARE) && self.waiting.len() > 1 {
                self.waiting.remove(&next);
                next += 1;
            }
            (self.ticks, self.ahead, self.late) = (0, None, 0);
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
            (self.ticks, self.ahead, self.late) = (0, None, 0);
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
        feed(&mut j, 0..14);
        assert_eq!(played(j.tick()), Some(4), "only the newest wait, so the delay has an end");
        j.push(1, &[9]);
        assert_eq!(played(j.tick()), Some(5));
    }

    /// Plays 60 s of voice whose packets arrive `late(n)` ms after they are due, and returns how
    /// many ticks in the last 30 s had no packet of their own, and the most waiting at the end.
    fn play(late: impl Fn(u32) -> u64) -> (usize, usize) {
        let mut arrivals: Vec<(u64, u32)> = (0..3000).map(|n| (n as u64 * 20 + late(n), n)).collect();
        arrivals.sort();
        let mut arrivals = arrivals.into_iter().peekable();
        let mut j = Jitter::default();
        let mut bad = 0;
        for tick in 0..2990u64 {
            while let Some((_, n)) = arrivals.next_if(|(at, _)| *at <= tick * 20) {
                j.push(n, &[1]);
            }
            let p = j.tick();
            if tick > 1500 && !matches!(p, Playout::Packet(_)) {
                bad += 1;
            }
        }
        (bad, j.waiting.len())
    }

    #[test]
    fn uneven_wifi_makes_the_delay_grow_instead_of_breaking_the_voice_up() {
        // Every seventh packet 70 ms late: the fixed 40 ms buffer filled in for each of them.
        let (bad, _) = play(|n| if n % 7 == 0 { 70 } else { 5 });
        assert!(bad < 30, "{bad} gaps in 30 s");
    }

    #[test]
    fn the_delay_comes_back_down_after_a_bad_stretch() {
        let (bad, waiting) = play(|n| if n < 1000 && n % 5 == 0 { 120 } else { 5 });
        assert!(waiting <= 3, "{waiting} packets still wait");
        assert!(bad < 10, "{bad}");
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
