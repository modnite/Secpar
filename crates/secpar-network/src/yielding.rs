//! File transfers make way for a stream. Both fill the same link, and the stream's own control
//! can only answer by lowering the picture's quality. So a transfer that shares a link with a
//! running stream is held to a rate that follows the stream's delay and loss: down when they rise,
//! up while they stay flat. On a link with room for both, the limit climbs out of the way.
//!
//! Every stream opens a [`Stream`] and reports to it; every transfer asks a [`Transfer`] how much
//! to send at once and how long to wait first. Both live in one process, on hosts and on clients.

use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// The least a transfer gets, kbps.
const FLOOR: f64 = 500.0;
/// Past this a limit is no limit.
const OPEN: f64 = 4_000_000.0;
/// Between two steps up, and between two cuts: a cut takes a moment to show.
const UP_EVERY: Duration = Duration::from_millis(250);
const CUT_EVERY: Duration = Duration::from_millis(500);
/// A transfer idle for this long starts over.
const IDLE: Duration = Duration::from_secs(5);
/// Loss that counts as a full link, ‰.
const LOSS: u16 = 20;
/// How much a limited transfer sends at once: this much time's worth, so a piece is never a burst
/// that holds the stream's next frame up.
const PIECE: f64 = 0.01;
const LEAST_PIECE: usize = 4 * 1024;

/// What a stream says about its link, about ten times a second.
#[derive(Debug, Clone, Copy)]
pub struct Report {
    /// The stream leaves the local network.
    pub remote: bool,
    /// The stream's rate now, kbps.
    pub kbps: u32,
    pub loss_permille: u16,
    /// Delay above the least seen lately, and how much of it means the link is full, ms.
    pub queue_ms: u16,
    pub full_ms: u16,
}

#[derive(Debug, Default)]
struct State {
    remote: bool,
    kbps: u32,
    /// kbps; None: as fast as it goes.
    limit: Option<f64>,
    /// Where the link was last found full.
    full_at: f64,
    /// Reports in a row that say the link is full.
    full: u8,
    changed: Option<Instant>,
    /// When the transfers' next piece may go.
    next: Option<Instant>,
    last: Option<Instant>,
    /// Bytes passed since `counted`, and the rate of the last stretch, kbps.
    bytes: u64,
    counted: Option<Instant>,
    rate: f64,
}

impl State {
    /// A quarter of the stream: where a transfer starts on a link that may have no room, and the
    /// least it is cut to.
    fn quarter(&self) -> f64 {
        (self.kbps as f64 / 4.0).max(FLOOR)
    }

    fn moving(&self, now: Instant) -> bool {
        self.last.is_some_and(|t| now.saturating_duration_since(t) < IDLE)
    }

    fn report(&mut self, now: Instant, r: Report) {
        (self.remote, self.kbps) = (r.remote, r.kbps);
        if !self.moving(now) {
            return;
        }
        let span = self.counted.map_or(Duration::ZERO, |t| now.saturating_duration_since(t));
        if span >= UP_EVERY {
            self.rate = self.bytes as f64 * 8.0 / span.as_secs_f64() / 1000.0;
            (self.bytes, self.counted) = (0, Some(now));
        }
        self.full = if r.queue_ms >= r.full_ms || r.loss_permille >= LOSS { self.full.saturating_add(1) } else { 0 };
        let since = self.changed.map_or(Duration::MAX, |t| now.saturating_duration_since(t));
        if self.full >= 2 {
            if since >= CUT_EVERY {
                let current = self.limit.map_or(self.rate, |l| if self.rate > 0.0 { l.min(self.rate) } else { l });
                self.full_at = current;
                self.limit = Some((current / 2.0).max(self.quarter()));
                self.changed = Some(now);
            }
        } else if self.full == 0 && since >= UP_EVERY {
            let Some(limit) = self.limit else { return };
            // Not using what it has: no reason to allow more.
            if self.rate < limit / 2.0 {
                return;
            }
            let near = self.full_at > 0.0 && limit > self.full_at * 0.7;
            // Fast while nothing is known; close to where it was full, carefully (about 10 s to pass it).
            let up = limit * if near { 1.01 } else { 1.5 };
            self.limit = (up < OPEN).then_some(up);
            if near && up > self.full_at * 1.1 {
                self.full_at = 0.0;
            }
            self.changed = Some(now);
        }
    }

    fn start(&mut self, now: Instant) {
        if !self.moving(now) {
            // A local link usually has room, so nothing holds a transfer there until it doesn't.
            *self = State { remote: self.remote, kbps: self.kbps, limit: self.remote.then(|| self.quarter()), changed: Some(now), counted: Some(now), ..Default::default() };
        }
        self.last = Some(now);
    }

    /// How long until `bytes` may go; they count as sent.
    fn pass(&mut self, now: Instant, bytes: usize) -> Duration {
        self.start(now);
        self.bytes += bytes as u64;
        let at = self.next.map_or(now, |n| n.max(now));
        self.next = self.limit.map(|l| at + Duration::from_secs_f64(bytes as f64 * 8.0 / l / 1000.0));
        if self.limit.is_none() { Duration::ZERO } else { at.duration_since(now) }
    }
}

static STREAMS: Mutex<Vec<(String, Weak<Mutex<State>>)>> = Mutex::new(Vec::new());

/// A running stream. Transfers are free again once it drops.
pub struct Stream(Arc<Mutex<State>>);

impl Stream {
    /// `with`: the device or computer at the other end.
    pub fn open(with: &str) -> Stream {
        let state = Arc::new(Mutex::new(State { kbps: 12_000, ..Default::default() }));
        let mut all = STREAMS.lock().unwrap();
        all.retain(|(_, s)| s.strong_count() > 0);
        all.push((with.into(), Arc::downgrade(&state)));
        Stream(state)
    }

    pub fn report(&self, r: Report) {
        self.0.lock().unwrap().report(Instant::now(), r);
    }
}

/// One end's file transfers with one other device or computer.
#[derive(Clone)]
pub struct Transfer {
    with: String,
    remote: bool,
}

impl Transfer {
    /// `remote`: the files leave the local network, so they share the internet connection with
    /// every stream that does too. Otherwise only a stream with the same device counts.
    pub fn new(with: &str, remote: bool) -> Transfer {
        Transfer { with: with.into(), remote }
    }

    fn streams(&self) -> Vec<Arc<Mutex<State>>> {
        STREAMS.lock().unwrap().iter()
            .filter_map(|(with, s)| Some((with, s.upgrade()?)))
            .filter(|(with, s)| **with == self.with || self.remote && s.lock().unwrap().remote)
            .map(|(_, s)| s).collect()
    }

    /// How many bytes to send at once, `most` when nothing holds them.
    pub fn piece(&self, most: usize) -> usize {
        let now = Instant::now();
        self.streams().iter().filter_map(|s| { let mut s = s.lock().unwrap(); s.start(now); s.limit })
            .map(|kbps| ((kbps * 1000.0 / 8.0 * PIECE) as usize).max(LEAST_PIECE))
            .fold(most, usize::min)
    }

    /// Counts `bytes` and says how long to wait before sending them.
    pub fn pass(&self, bytes: usize) -> Duration {
        let now = Instant::now();
        self.streams().iter().map(|s| s.lock().unwrap().pass(now, bytes)).max().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A link of `link` kbps with a stream that needs `stream` of it and a transfer that sends as
    /// fast as it may, `disk` kbps at most, for `secs`. Returns the transfer's average rate over the last half, and the
    /// share of reports in it that found the link full.
    fn play(s: &mut State, now: &mut Instant, link: f64, disk: f64, stream: u32, secs: u32, remote: bool) -> (f64, f64) {
        // What waits in the router, in kilobits.
        let (mut queued, mut sent, mut late, mut free) = (0.0f64, 0.0, 0, *now);
        let ticks = secs * 100;
        for i in 0..ticks {
            *now += Duration::from_millis(10);
            queued += stream as f64 / 100.0;
            let mut tick = 0.0;
            while free <= *now && tick < disk / 100.0 {
                let piece = s.limit.map_or(64 * 1024, |l| ((l * 1000.0 / 8.0 * PIECE) as usize).max(LEAST_PIECE));
                free = *now + s.pass(*now, piece);
                tick += piece as f64 * 8.0 / 1000.0;
            }
            queued += tick;
            if i * 2 >= ticks { sent += tick; }
            queued = (queued - link / 100.0).max(0.0);
            if i % 10 == 0 {
                let queue_ms = (queued / link * 1000.0) as u16;
                late += (i * 2 >= ticks && queue_ms >= 10) as u32;
                s.report(*now, Report { remote, kbps: stream, loss_permille: 0, queue_ms, full_ms: 10 });
            }
        }
        (sent / (secs as f64 / 2.0), late as f64 / (secs as f64 * 5.0))
    }

    #[test]
    fn a_slow_link_goes_to_the_stream_and_the_rest_to_the_files() {
        let (mut s, mut now) = (State { remote: true, kbps: 10_000, ..Default::default() }, Instant::now());
        let (rate, late) = play(&mut s, &mut now, 20_000.0, 1_000_000.0, 10_000, 60, true);
        assert!((4_000.0..10_500.0).contains(&rate), "{rate} kbps of the 10,000 left over");
        assert!(late < 0.15, "the link was full in {:.0}% of reports", late * 100.0);
    }

    #[test]
    fn a_fast_local_link_is_never_held() {
        let (mut s, mut now) = (State::default(), Instant::now());
        let (_, late) = play(&mut s, &mut now, 1_000_000.0, 600_000.0, 30_000, 5, false);
        assert_eq!((s.limit, late), (None, 0.0));
    }

    #[test]
    fn a_fast_internet_link_opens_up_within_seconds() {
        let (mut s, mut now) = (State { remote: true, kbps: 20_000, ..Default::default() }, Instant::now());
        assert_eq!({ s.start(now); s.limit }, Some(5_000.0), "a quarter of the stream first");
        play(&mut s, &mut now, 1_000_000.0, 600_000.0, 20_000, 4, true);
        assert!(s.limit.is_none_or(|l| l > 300_000.0), "{:?}", s.limit);
    }

    #[test]
    fn only_streams_on_the_same_link_hold_a_transfer() {
        let far = Stream::open("yield-far");
        far.report(Report { remote: true, kbps: 8_000, loss_permille: 0, queue_ms: 0, full_ms: 10 });
        assert_eq!(Transfer::new("yield-other", false).piece(1 << 18), 1 << 18, "a copy inside the house");
        let mine = Transfer::new("yield-other", true);
        assert!(mine.piece(1 << 18) <= LEAST_PIECE.max(2_500));
        assert_eq!(mine.pass(4096), Duration::ZERO, "the first piece goes at once");
        assert!(mine.pass(4096) >= Duration::from_millis(10));
        assert!(Transfer::new("yield-far", false).piece(1 << 18) < 1 << 18);
        drop(far);
        assert_eq!(mine.piece(1 << 18), 1 << 18, "free again once the stream ends");
    }
}
