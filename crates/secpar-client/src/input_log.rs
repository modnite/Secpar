//! INPUT packets and their repeats. Every packet carries the newest event and the two before it,
//! so the next packet covers a lost one. After the last event there is no next one: a lost key
//! release left the key down on the host until something else was pressed. The last packet is
//! therefore sent again a few times when nothing follows it, and hosts that say which event they
//! saw last (bytes 24-31 of a probe answer) get it until they have it. Hosts apply each event
//! once, by its number, so repeats never act twice. While a key is held the packet repeats too: a host
//! types a held key only as long as it hears so (`word.rs`), or a release held up by a bad link would
//! let it repeat. Android: `InputSender.kt`.

use secpar_stream::MAX_PLAIN;
use serde_json::Value;
use std::{
    collections::{BTreeSet, VecDeque},
    time::{Duration, Instant},
};

/// After the last event, its packet goes out again this long after it.
const REPEAT_MS: [u64; 4] = [20, 60, 140, 300];
/// Presses and releases stay in every packet this long, so mouse movement that follows a release
/// at once doesn't push it out. Hosts that say what they saw get them until they have them.
const HOLD: Duration = Duration::from_millis(300);
/// At most this many held presses and releases travel in one packet.
const HELD: usize = 8;
/// How long a host that is missing the last event gets it again.
const GIVE_UP: Duration = Duration::from_secs(10);
/// While a key is held its packet goes out at least this often.
const BEAT: Duration = Duration::from_millis(50);
/// After the timed repeats, a host that is missing the last event gets it again this often.
const AGAIN: Duration = Duration::from_millis(100);

struct Sent {
    id: u64,
    event: Value,
    at: Instant,
    held: bool,
}

#[derive(Default)]
pub struct InputLog {
    id: u64,
    /// The newest event the host has said it saw; none from hosts that don't say.
    seen: Option<u64>,
    recent: VecDeque<Sent>,
    packet: Vec<u8>,
    /// When the newest event went out, while its packet still repeats.
    repeating: Option<Instant>,
    repeats: usize,
    /// The keys down on the host as far as this end told it.
    down: BTreeSet<u64>,
    /// When a packet last went out.
    out: Option<Instant>,
}

impl InputLog {
    /// Numbers `event` and returns the packet to send now.
    pub fn push(&mut self, mut event: Value, now: Instant) -> Option<&[u8]> {
        self.id = self.id.checked_add(1)?;
        event.as_object_mut()?.insert("i".into(), self.id.into());
        if event["t"] == "key" {
            let key = event["vk"].as_u64().unwrap_or(0);
            if event["down"] == true { self.down.insert(key) } else { self.down.remove(&key) };
            event.as_object_mut()?.insert("beat".into(), 1.into());
        }
        let kind = event["t"].as_str().unwrap_or("");
        let held = matches!(kind, "key" | "mouse.button" | "text" | "pad.off");
        let pad = kind == "pad";
        self.recent.push_back(Sent { id: self.id, event, at: now, held });
        let mut left = self.recent.len();
        let seen = self.seen;
        let stays = |s: &Sent| {
            let age = now.saturating_duration_since(s.at);
            s.held && (age < HOLD || (seen.is_some_and(|n| s.id > n) && age < GIVE_UP))
        };
        self.recent.retain(|s| {
            left -= 1; // events after this one
            left < 3 || stays(s)
        });
        while self.recent.len() > HELD + 3 {
            self.recent.pop_front();
        }
        self.packet = loop {
            let bytes = serde_json::to_vec(&self.recent.iter().map(|s| &s.event).collect::<Vec<_>>()).ok()?;
            if bytes.len() <= MAX_PLAIN || self.recent.len() == 1 {
                break bytes;
            }
            self.recent.pop_front();
        };
        self.repeating = (pad || self.recent.iter().any(stays)).then_some(now);
        self.repeats = 0;
        self.out = Some(now);
        Some(&self.packet)
    }

    /// The last packet, when it is time to send it again.
    pub fn due(&mut self, now: Instant) -> Option<&[u8]> {
        let quiet = now.saturating_duration_since(self.out?);
        let since = self.repeating.map(|at| now.saturating_duration_since(at));
        let timed = match (since, REPEAT_MS.get(self.repeats)) {
            (Some(since), Some(after)) => since >= Duration::from_millis(*after),
            // The release may be what is missing: the key stays down there until it arrives.
            (Some(since), None) => self.seen.is_some_and(|n| n < self.id) && since < GIVE_UP && quiet >= AGAIN,
            (None, _) => false,
        };
        if timed {
            self.repeats += usize::from(self.repeats < REPEAT_MS.len());
        } else if self.down.is_empty() || quiet < BEAT {
            return None;
        }
        self.out = Some(now);
        Some(&self.packet)
    }

    /// The host's probe answer after its first 16 bytes. Returns the last packet when the host
    /// hasn't seen its newest event although the timed repeats are over.
    pub fn on_answer(&mut self, tail: &[u8], now: Instant) -> Option<&[u8]> {
        let seen = u64::from_be_bytes(tail.get(8..16)?.try_into().ok()?);
        let seen = seen.max(self.seen.unwrap_or(0));
        self.seen = Some(seen);
        let age = now.saturating_duration_since(self.repeating?);
        if seen >= self.id || age > GIVE_UP {
            self.repeating = None;
            return None;
        }
        if self.repeats < REPEAT_MS.len() {
            return None;
        }
        self.out = Some(now);
        Some(&self.packet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ids(packet: &[u8]) -> Vec<u64> {
        serde_json::from_slice::<Vec<Value>>(packet).unwrap().iter().map(|v| v["i"].as_u64().unwrap()).collect()
    }
    fn key(down: bool) -> Value {
        json!({"t":"key","code":30,"down":down})
    }
    fn mv() -> Value {
        json!({"t":"mouse.move","dx":1,"dy":0})
    }
    fn answer(seen: u64) -> Vec<u8> {
        [[0u8; 8], seen.to_be_bytes()].concat()
    }

    #[test]
    fn a_release_repeats_until_something_follows() {
        let (mut log, t) = (InputLog::default(), Instant::now());
        let at = |ms| t + Duration::from_millis(ms);
        log.push(key(true), t).unwrap();
        assert_eq!(ids(log.push(key(false), at(5)).unwrap()), [1, 2]);
        assert!(log.due(at(20)).is_none());
        let sent = (5..1000).filter(|ms| log.due(at(*ms)).is_some()).collect::<Vec<_>>();
        assert_eq!(sent, [25, 65, 145, 305]);
        // A new event starts over.
        log.push(key(true), at(1000)).unwrap();
        assert!(log.due(at(1019)).is_none());
        assert_eq!(ids(log.due(at(1020)).unwrap()), [1, 2, 3]);
    }

    #[test]
    fn mouse_movement_does_not_push_a_release_out() {
        let (mut log, t) = (InputLog::default(), Instant::now());
        log.push(key(false), t).unwrap();
        for n in 1..=100u64 {
            let at = t + Duration::from_millis(n * 4);
            let got = ids(log.push(mv(), at).unwrap());
            if n * 4 < 300 {
                assert_eq!(got[0], 1, "{n}");
                assert!(got.len() <= 4);
            }
        }
        let end = t + Duration::from_millis(400);
        assert_eq!(ids(log.push(mv(), end).unwrap()), [100, 101, 102]);
        assert!(log.due(end + Duration::from_secs(1)).is_none(), "movement alone never repeats");
    }

    #[test]
    fn a_release_lost_in_a_long_outage_stays_until_the_host_has_it() {
        let (mut log, t) = (InputLog::default(), Instant::now());
        let at = |ms| t + Duration::from_millis(ms);
        log.on_answer(&answer(0), t);
        log.push(key(false), t).unwrap();
        for n in 1..=200 {
            assert_eq!(ids(log.push(mv(), at(n * 4)).unwrap())[0], 1, "{n}");
        }
        log.on_answer(&answer(201), at(900));
        assert_eq!(ids(log.push(mv(), at(904)).unwrap()), [200, 201, 202]);
    }

    #[test]
    fn a_host_that_missed_the_release_gets_it_again() {
        let (mut log, t) = (InputLog::default(), Instant::now());
        let at = |ms| t + Duration::from_millis(ms);
        log.push(key(true), t).unwrap();
        log.push(key(false), t).unwrap();
        assert!(log.on_answer(&answer(1), at(10)).is_none(), "the timed repeats come first");
        while log.due(at(500)).is_some() {}
        assert!(log.on_answer(&[0; 8], at(500)).is_none(), "an older host doesn't say");
        assert_eq!(ids(log.on_answer(&answer(1), at(500)).unwrap()), [1, 2]);
        assert_eq!(ids(log.on_answer(&answer(0), at(1000)).unwrap()), [1, 2]);
        assert!(log.on_answer(&answer(2), at(1500)).is_none());
        assert!(log.on_answer(&answer(0), at(1600)).is_none(), "done once the host had it");
    }

    #[test]
    fn a_held_key_is_said_to_be_held_until_it_comes_up() {
        let (mut log, t) = (InputLog::default(), Instant::now());
        let at = |ms| t + Duration::from_millis(ms);
        let key = |down| json!({"t":"key","vk":65,"down":down});
        let gaps = |log: &mut InputLog, from: u64, to: u64| {
            let mut last = from;
            (from..to).filter(|ms| log.due(at(*ms)).is_some()).map(|ms| ms - std::mem::replace(&mut last, ms)).max()
        };
        log.push(key(true), t).unwrap();
        assert!(gaps(&mut log, 0, 3000).unwrap() <= 50);
        // The host has it, and the key is still down.
        log.on_answer(&answer(1), at(3000));
        assert!(gaps(&mut log, 3000, 4000).unwrap() <= 50);
        log.push(key(false), at(4000)).unwrap();
        log.on_answer(&answer(2), at(4010));
        assert_eq!(gaps(&mut log, 4010, 6000), None);
    }

    #[test]
    fn a_release_the_host_lacks_goes_out_ten_times_a_second() {
        let (mut log, t) = (InputLog::default(), Instant::now());
        let at = |ms| t + Duration::from_millis(ms);
        log.push(json!({"t":"key","vk":65,"down":true}), t).unwrap();
        log.on_answer(&answer(1), t);
        log.push(json!({"t":"key","vk":65,"down":false}), at(10)).unwrap();
        let sent = (10..1310).filter(|ms| log.due(at(*ms)).is_some()).count();
        assert_eq!(sent, 4 + 9);
        assert!((1310..20_000).filter(|ms| log.due(at(*ms)).is_some()).count() < 90, "not for ever");
    }

    /// Letters a Windows host types for a key held `hold` ms, over a link with 136 ms each way that
    /// loses what `lost` says. It waits 250 ms (the shortest wait Windows has), then types one every 33 ms;
    /// with `word`, only within 150 ms of the last packet.
    fn typed(hold: u64, word: bool, mut lost: impl FnMut(u64) -> bool) -> u64 {
        let (mut log, t) = (InputLog::default(), Instant::now());
        let at = |ms| t + Duration::from_millis(ms);
        let (mut way, mut answers) = (VecDeque::new(), VecDeque::new());
        let (mut seen, mut pressed, mut heard, mut next, mut letters) = (0, None::<u64>, 0, 0, 0);
        for ms in 0..20_000 {
            let mut out = vec![];
            if ms == 1000 { out.extend(log.push(json!({"t":"key","vk":73,"down":true}), at(ms)).map(<[u8]>::to_vec)); }
            if ms == 1000 + hold { out.extend(log.push(json!({"t":"key","vk":73,"down":false}), at(ms)).map(<[u8]>::to_vec)); }
            if ms % 5 == 0 { out.extend(log.due(at(ms)).map(<[u8]>::to_vec)); }
            while answers.front().is_some_and(|(when, _)| *when <= ms) {
                let (_, seen) = answers.pop_front().unwrap();
                out.extend(log.on_answer(&answer(seen), at(ms)).map(<[u8]>::to_vec));
            }
            for packet in out {
                if !lost(ms) { way.push_back((ms + 136, packet)); }
            }
            if ms % 500 == 0 && !lost(ms) { answers.push_back((ms + 272, seen)); }
            while way.front().is_some_and(|(when, _)| *when <= ms) {
                heard = ms;
                for event in serde_json::from_slice::<Vec<Value>>(&way.pop_front().unwrap().1).unwrap() {
                    if event["i"].as_u64().unwrap() <= seen { continue; }
                    seen = event["i"].as_u64().unwrap();
                    pressed = (event["down"] == true).then_some(ms);
                    if pressed.is_some() { letters += 1; next = ms + 250; }
                }
            }
            if pressed.is_some() && ms >= next && (!word || ms - heard <= 150) {
                letters += 1;
                next = ms + 33;
            }
        }
        assert_eq!(pressed, None, "it came up in the end");
        letters
    }

    #[test]
    fn a_tap_types_one_letter_however_late_its_release_is() {
        for outage in [300, 700, 1500, 4000] {
            let gone = |ms: u64| (1040..1040 + outage).contains(&ms);
            assert_eq!(typed(80, true, gone), 1, "{outage} ms");
            println!("a tap and {outage} ms of nothing getting through: {} letters without word", typed(80, false, gone));
        }
        assert!(typed(80, false, |ms| (1040..2540).contains(&ms)) > 30, "what the host did before");
    }

    #[test]
    fn a_key_really_held_repeats_through_ordinary_loss() {
        let mut n = 7u64;
        let mut one_in_ten = |_| { n = n.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (n >> 33) % 10 == 0 };
        let clean = typed(3000, true, |_| false);
        assert_eq!(clean, typed(3000, false, |_| false));
        let lossy = typed(3000, true, &mut one_in_ten);
        println!("held 3 s: {clean} letters, {lossy} with one packet in ten lost");
        assert!(lossy + 5 >= clean, "{lossy} of {clean}");
    }

    #[test]
    fn packets_stay_within_one_datagram() {
        let (mut log, t) = (InputLog::default(), Instant::now());
        for _ in 0..20 {
            assert!(log.push(json!({"t":"text","s":"x".repeat(300)}), t).unwrap().len() <= MAX_PLAIN);
        }
    }
}
