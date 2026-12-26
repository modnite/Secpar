//! Leaving a direct path that keeps losing packets for this device's relay, and the way back.
//!
//! The round trip alone kept a stream on a path that answered in 80 ms and dropped one packet in
//! twenty, next to a clean relay at 90 ms. While the direct path loses, both get the same small test
//! five times a second. Lost Wi-Fi packets are missing on both, so only a relay that is clearly
//! cleaner over a minute takes the stream. Times are in microseconds of the stream's own clock.

use std::collections::VecDeque;

const SECOND: u64 = 1_000_000;
/// Between two tests while one is needed.
pub const TEST_EVERY: u64 = 200_000;
/// A minute of tests. A few less count too: a timer that runs late sends fewer.
const ROUNDS: usize = 300;
const ENOUGH: usize = 270;
/// A test without an answer for this long is lost.
const ANSWERED_IN: u64 = 3 * SECOND / 2;
/// Loss that starts the tests, and that a stream leaves for, in tenths of a percent.
const LOSING: u64 = 10;
const LEAVE: u64 = 20;
/// Pictures lost or hidden in that minute, before the losses count as more than resends can repair.
const BROKEN: u64 = 3;
/// Tests a direct path may lose in its minute to count as clean again.
const CLEAN: u64 = 7;
/// On the relay at least this long, twice as long after each return, up to the last.
const STAY: u64 = 60 * SECOND;
const STAY_MOST: u64 = 16 * 60 * SECOND;
/// A relay carries about this much (`secpar_host_core::bitrate`): a stream above it would lose quality there.
const RELAY_MBPS: f32 = 20.;

struct Round {
    id: u64,
    /// Answered on the stream's own path, and on the other one.
    own: bool,
    other: bool,
}

/// One second of the stream's packets.
struct Heard {
    second: u64,
    expected: u64,
    missing: u64,
    broken: u64,
}

pub struct Lossy {
    heard: VecDeque<Heard>,
    broken: u64,
    rounds: VecDeque<Round>,
    tested: u64,
    /// Since when the stream has been on the relay because the direct path lost packets.
    away: Option<u64>,
    stay: u64,
}

impl Default for Lossy {
    fn default() -> Lossy {
        Lossy { heard: VecDeque::new(), broken: 0, rounds: VecDeque::new(), tested: 0, away: None, stay: STAY }
    }
}

impl Lossy {
    /// The stream's packets since the last report, and how many pictures were ever lost or hidden.
    pub fn report(&mut self, now: u64, expected: u32, missing: u32, broken: u64) {
        let second = now / SECOND;
        let new = broken.saturating_sub(self.broken);
        self.broken = broken;
        if self.heard.back().is_none_or(|h| h.second != second) {
            self.heard.push_back(Heard { second, expected: 0, missing: 0, broken: 0 });
        }
        if let Some(h) = self.heard.back_mut() {
            h.expected += expected as u64;
            h.missing += missing as u64;
            h.broken += new;
        }
        while self.heard.front().is_some_and(|h| h.second + 60 <= second) {
            self.heard.pop_front();
        }
    }

    /// Loss over the last `seconds` in tenths of a percent, and the pictures it cost.
    fn loss(&self, now: u64, seconds: u64) -> (u64, u64) {
        let from = (now / SECOND).saturating_sub(seconds);
        let (expected, missing, broken) = self.heard.iter().filter(|h| h.second > from)
            .fold((0, 0, 0), |(e, m, b), h| (e + h.expected, m + h.missing, b + h.broken));
        // A still screen sends too little to tell.
        (if expected < 200 { 0 } else { missing * 1000 / expected }, broken)
    }

    /// Whether the next test of this minute goes out now.
    pub fn test_due(&mut self, now: u64) -> bool {
        let wanted = match self.away {
            Some(since) => now + STAY >= since + self.stay,
            None => self.loss(now, 10).0 >= LOSING,
        };
        if !wanted {
            self.rounds.clear();
            return false;
        }
        if now < self.tested + TEST_EVERY {
            return false;
        }
        self.tested = now;
        true
    }

    /// The test with this time in it went out.
    pub fn sent(&mut self, id: u64) {
        if self.rounds.len() == ROUNDS + (ANSWERED_IN / TEST_EVERY) as usize {
            self.rounds.pop_front();
        }
        self.rounds.push_back(Round { id, own: false, other: false });
    }

    /// An answer to a test. True when it is one of these.
    pub fn answer(&mut self, id: u64, other: bool) -> bool {
        let Some(r) = self.rounds.iter_mut().rfind(|r| r.id == id) else { return false };
        *(if other { &mut r.other } else { &mut r.own }) = true;
        true
    }

    /// Tests whose time is up, and how many of them were lost on the own and on the other path.
    fn lost(&self, now: u64) -> (u64, u64, u64) {
        self.rounds.iter().filter(|r| r.id + ANSWERED_IN <= now)
            .fold((0, 0, 0), |(n, own, other), r| (n + 1, own + !r.own as u64, other + !r.other as u64))
    }

    /// The direct path loses more than resends repair and the relay is clearly cleaner.
    pub fn leave(&self, now: u64, mbps: f32) -> bool {
        let (n, own, other) = self.lost(now);
        let (loss, broken) = self.loss(now, 60);
        // Three standard deviations apart, so a minute of bad luck on two equal paths moves nothing.
        let apart = own.saturating_sub(other).pow(2) >= 9 * (own + other);
        self.away.is_none() && n >= ENOUGH as u64 && mbps <= RELAY_MBPS && loss >= LEAVE && broken >= BROKEN && own * 1000 >= n * LEAVE && own > other && apart
    }

    /// Whether the stream may go back to the direct path. It may when it didn't leave for loss.
    pub fn may_return(&self, now: u64) -> bool {
        let Some(since) = self.away else { return true };
        let (n, _, other) = self.lost(now);
        if now < since + self.stay || n < ENOUGH as u64 {
            return false;
        }
        let (here, there) = (self.loss(now, 60).0, other * 1000 / n);
        there < CLEAN || here >= LEAVE && there * 2 < here
    }

    /// The stream moved to the relay because of [`Lossy::leave`].
    pub fn left(&mut self, now: u64) {
        self.new_path();
        self.away = Some(now);
    }

    /// The stream moved for another reason, or came back.
    pub fn moved(&mut self) {
        if self.away.take().is_some() {
            self.stay = (self.stay * 2).min(STAY_MOST);
        }
        self.new_path();
    }

    fn new_path(&mut self) {
        self.heard.clear();
        self.rounds.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `seconds` of a stream whose own path loses one packet in `own` and whose other path loses one test in `other` (0: none).
    struct Run {
        l: Lossy,
        now: u64,
        tests: u64,
        broken: u64,
        breaks: bool,
    }
    impl Run {
        fn new() -> Run {
            Run { l: Lossy::default(), now: 10 * SECOND, tests: 0, broken: 0, breaks: true }
        }
        fn go(&mut self, seconds: u64, own: u64, other: u64, mut until: impl FnMut(&Lossy, u64) -> bool) -> Option<u64> {
            let began = self.now;
            while self.now < began + seconds * SECOND {
                self.now += 100_000;
                let missing = if own > 0 { 1000 / own / 10 } else { 0 };
                self.broken += (self.breaks && missing > 0 && self.now % SECOND == 0) as u64;
                self.l.report(self.now, 100, missing as u32, self.broken);
                if self.l.test_due(self.now) {
                    self.tests += 1;
                    self.l.sent(self.now);
                    if own == 0 || self.tests % own != 0 { self.l.answer(self.now, false); }
                    if other == 0 || self.tests % other != 0 { self.l.answer(self.now, true); }
                }
                if until(&self.l, self.now) {
                    return Some((self.now - began) / SECOND);
                }
            }
            None
        }
    }

    #[test]
    fn a_direct_path_that_loses_five_percent_is_left_for_a_clean_relay_after_a_minute() {
        let mut r = Run::new();
        let at = r.go(120, 20, 0, |l, now| l.leave(now, 15.)).unwrap();
        assert!((54..=62).contains(&at), "{at} s");
        assert!(!r.l.leave(r.now, 40.), "a relay can't carry that much");
    }

    #[test]
    fn the_stream_stays_when_the_relay_loses_as_much() {
        assert_eq!(Run::new().go(600, 20, 20, |l, now| l.leave(now, 15.)), None);
        assert_eq!(Run::new().go(600, 20, 40, |l, now| l.leave(now, 15.)), None, "half as much is no clear difference");
    }

    #[test]
    fn a_clean_path_is_not_tested_and_loss_that_resends_repair_moves_nothing() {
        let mut clean = Run::new();
        assert_eq!(clean.go(300, 0, 0, |l, now| l.leave(now, 15.)), None);
        assert_eq!(clean.tests, 0);
        let mut repaired = Run { breaks: false, ..Run::new() };
        assert_eq!(repaired.go(300, 20, 0, |l, now| l.leave(now, 15.)), None);
    }

    #[test]
    fn it_returns_after_a_clean_minute_and_stays_away_twice_as_long_the_next_time() {
        let mut r = Run::new();
        r.go(120, 20, 0, |l, now| l.leave(now, 15.)).unwrap();
        r.l.left(r.now);
        // On the relay: the tests go to the direct path, which still loses.
        assert_eq!(r.go(300, 0, 20, |l, now| l.may_return(now)), None);
        let at = r.go(120, 0, 0, |l, now| l.may_return(now)).unwrap();
        assert!(at <= 62, "{at} s");
        r.l.moved();
        assert!(r.l.may_return(r.now), "another move isn't held back");
        r.go(120, 20, 0, |l, now| l.leave(now, 15.)).unwrap();
        r.l.left(r.now);
        let at = r.go(300, 0, 0, |l, now| l.may_return(now)).unwrap();
        assert!((119..=122).contains(&at), "{at} s");
    }

    #[test]
    fn a_relay_that_turns_worse_is_left_again() {
        let mut r = Run::new();
        r.l.left(r.now);
        let at = r.go(120, 10, 50, |l, now| l.may_return(now)).unwrap();
        assert!(at <= 62, "{at} s");
    }
}
