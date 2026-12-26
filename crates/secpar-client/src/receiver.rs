use secpar_stream::{
    fec,
    frame::{self, recovery_frames, FrameHeader},
    Crypt, Dir, Header, Type, SHARD,
};
use std::collections::HashMap;
use std::time::{Duration, Instant};

const MAX_SHARDS: usize = 4096;
/// Incomplete frames waiting for their missing packets: as many as the host keeps for resending.
const MAX_PENDING: usize = secpar_stream::nack::HISTORY_FRAMES;
/// With this many the oldest waits [`MANY_WAIT`] at most, a third of a second at any frame rate, or until
/// a resend can be there. That
/// many broken frames in a row are a full link, where waiting longer only makes the picture later.
const MANY_PENDING: usize = 20;
const MANY_WAIT: Duration = Duration::from_millis(320);
/// Waiting for a frame's packets before asking for them again: reordering on Wi-Fi.
const NACK_WAIT: Duration = Duration::from_millis(3);
/// Asks per frame: the first NACK, then again with the wait doubling each time (from 1.5 round
/// trips, at least 20 ms: about 3, 23, 63 and 143 ms after the gap on a LAN). Asks a round trip
/// apart all fell inside one Wi-Fi burst (a background scan or interference takes the link away
/// for 100-300 ms), so the frame was lost although the host still had it.
const MAX_NACKS: u8 = 4;
/// The shortest a frame waits for lost packets, whatever the round trip: a Wi-Fi burst outlasts
/// two LAN round trips by far. Waiting costs a short freeze only while packets are missing; giving
/// up costs a smear that is hidden for up to [`HEAL_LIMIT`] and then healed by a sweep.
const WINDOW_FLOOR: Duration = Duration::from_millis(250);
/// The wait before ask number `asked + 1`.
fn ask_again(rtt: Duration, asked: u8) -> Duration {
    (rtt + rtt / 2).max(Duration::from_millis(20)) * (1u32 << asked.saturating_sub(1).min(4))
}
/// Above this round trip only one ask fits in the time a frame may wait. When asks went unanswered
/// in the last [`TWICE_FOR`], the second one follows after [`SECOND_ASK`] instead of waiting for the
/// first one's answer: one lost ask, or one lost resend, froze the picture for another round trip.
/// Not for every loss, since it doubles the resends.
const FAR: Duration = Duration::from_millis(100);
const SECOND_ASK: Duration = Duration::from_millis(40);
/// An ask without an answer for this long, or a round trip where that is longer, brings a sweep early.
const EARLY_SWEEP: Duration = Duration::from_millis(60);
const SWEEP_BY: Duration = Duration::from_millis(200);
/// Frames that waited behind a lost one when the picture has stood still for long: a key frame ends
/// that a tenth of a second sooner than a sweep.
const STOOD_STILL: usize = 3;
const TWICE_FOR: Duration = Duration::from_secs(120);
/// Queueing (ms) from which the link counts as full: more resends would only add to it.
pub const FULL_MS: u16 = 30;

pub struct VideoFrame {
    pub id: u32,
    pub header: FrameHeader,
    pub data: Vec<u8>,
    /// Decode it but keep the last picture on screen: a lost frame left the moving parts of
    /// this one broken, and the refresh sweep that heals them hasn't finished yet.
    pub conceal: bool,
}
struct Pending {
    k: usize,
    p: usize,
    shards: Vec<Option<Vec<u8>>>,
    first: Instant,
    nacks: u8,
    nacked_at: Option<Instant>,
    /// A packet came since the first ask.
    answered: bool,
    /// It sent nothing until it was asked for whole.
    resent: bool,
}

impl Pending {
    /// Missing fragments of the FEC blocks that can't be rebuilt yet.
    fn missing(&self) -> Vec<u16> {
        let mut out = vec![];
        let mut at = 0;
        for (kb, mb) in fec::layout(self.k, self.p) {
            let block = &self.shards[at..at + kb + mb];
            if block.iter().filter(|s| s.is_some()).count() < kb {
                out.extend(block.iter().enumerate().filter(|(_, s)| s.is_none()).map(|(i, _)| (at + i) as u16));
            }
            at += kb + mb;
        }
        out
    }
}

fn oldest_first(a: &u32, b: &u32) -> std::cmp::Ordering {
    if a == b {
        std::cmp::Ordering::Equal
    } else if newer(*a, *b) {
        std::cmp::Ordering::Greater
    } else {
        std::cmp::Ordering::Less
    }
}

/// Frames from video packets, in order. A frame FEC can't rebuild is asked for again
/// ([`Assembler::nacks`], `Type::Nack`) and later frames wait behind it; only when the repair
/// window passes is it dropped, and then nothing but a keyframe is shown until one arrives.
pub struct Assembler {
    pending: HashMap<u32, Pending>,
    /// Complete frames waiting for an older incomplete one, with their first packet's arrival.
    held: Vec<(VideoFrame, Instant)>,
    /// (capture time on the host, µs; first packet's arrival) of each complete frame, for the
    /// client's queueing-delay measurement. Taken when the frame is complete, not when it is handed
    /// out, and not for a frame that sent nothing before it was asked for: a loss on a far path read as
    /// a full queue. Losses of part of a frame count, since a full link shows in just those.
    /// Drained by the session.
    pub arrivals: Vec<(u64, Instant)>,
    /// Frames ready to hand out, oldest first.
    ready: std::collections::VecDeque<VideoFrame>,
    /// The newest frame handed out or dropped: packets of older frames are late.
    last: Option<u32>,
    /// The newest frame any packet belonged to: an older incomplete frame has a gap.
    newest: Option<u32>,
    need_key: bool,
    /// The last frame handed out came from an encoder that refreshes gradually: a lost frame heals
    /// by itself, so frames keep flowing and no key frame is asked for.
    refreshing: bool,
    /// A frame was lost on a refreshing stream: ask the host for a refresh sweep (sent as a key
    /// frame request; the host answers with a sweep where it can).
    pub recover: bool,
    /// With [`Assembler::recover`]: a key frame, not a sweep.
    pub recover_whole: bool,
    /// (the newest frame lost, when the first was) while frames after a loss on a refreshing stream are still
    /// broken; frames are concealed until a sweep that began after it has run its course.
    healing: Option<(u32, Instant)>,
    /// The frame from which the picture is whole again (the sweep's recovery point).
    heal_until: Option<u32>,
    /// (the newest frame lost, when a sweep was last asked for) until a sweep that began after
    /// it completes: outlives `healing`, which only limits how long the picture is held.
    unhealed: Option<(u32, Instant)>,
    /// The first frame lost since the picture was last whole.
    broken: Option<u32>,
    pub dropped: u64,
    /// Frames decoded but not shown while a loss healed.
    pub concealed: u64,
    /// Frames that sent no packet at all, asked for whole: (first noticed, last asked, asks).
    gaps: HashMap<u32, (Instant, Option<Instant>, u8)>,
    /// Round-trip time to the host, for when to ask again and when to give up.
    pub rtt: Duration,
    /// Packets queue on the way: no early second asks.
    pub full: bool,
    /// When a sweep was last asked for before a frame was given up, and the newest frame then.
    swept: Option<(Instant, u32)>,
    /// When an ask last went unanswered.
    unanswered: Option<Instant>,
    rtts: std::collections::VecDeque<Duration>,
    /// Frames handed out later than [`HELD_LINE`] after their first packet (waiting for a resend
    /// of their own or an older frame's packets): (how many, total wait, longest wait). The delay a
    /// far viewer feels on top of the network; taken by the session's 10 s log line.
    pub waits: (u32, Duration, Duration),
}
/// A frame takes about 3 ms to arrive (its packets are spread out): longer than this, it waited.
const HELD_LINE: Duration = Duration::from_millis(20);
impl Default for Assembler {
    fn default() -> Self {
        Self {
            pending: HashMap::new(),
            held: vec![],
            arrivals: vec![],
            ready: Default::default(),
            last: None,
            newest: None,
            need_key: false,
            refreshing: false,
            recover: false,
            recover_whole: false,
            healing: None,
            heal_until: None,
            unhealed: None,
            broken: None,
            dropped: 0,
            concealed: 0,
            gaps: HashMap::new(),
            rtt: Duration::from_millis(50),
            full: false,
            swept: None,
            unanswered: None,
            rtts: Default::default(),
            waits: (0, Duration::ZERO, Duration::ZERO),
        }
    }
}
/// How long a frame waits for one before it that sent no packet at all, in case it is only late
/// or its resend is on the way (it is asked for like a broken frame). On a still screen frames
/// are one or two packets, so a Wi-Fi burst loses them whole: 30 ms gave up before the second ask.
const GAP_WAIT: Duration = Duration::from_millis(120);
/// The longest the last picture stays up while a refresh sweep heals a loss: a host that never
/// sweeps (or a sweep lost too) shows the picture again rather than freezing. At least half a second
/// more than a round trip, which is what a sweep takes to get here.
const HEAL_LIMIT: Duration = Duration::from_millis(700);
/// Asking again for a sweep that hasn't come: the request, or the sweep, can be lost in the same
/// Wi-Fi hiccup, and on a still screen nothing else would ever repaint the broken area. On a far
/// path not before the first one can be here: asking again starts the sweep over.
const HEAL_RETRY: Duration = Duration::from_millis(300);
/// Round trips the repair times are judged by.
const RTT_SAMPLES: usize = 4;
fn newer(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}
impl Assembler {
    /// A round trip was measured. The smallest of the last few counts: one answer held up in the same
    /// Wi-Fi burst that lost a frame would have made that frame wait up to 900 ms on a 30 ms path.
    pub fn on_rtt(&mut self, sample: Duration) {
        if self.rtts.len() >= RTT_SAMPLES {
            self.rtts.pop_front();
        }
        self.rtts.push_back(sample);
        self.rtt = self.rtts.iter().copied().min().unwrap_or(sample);
    }
    fn heal_retry(&self) -> Duration {
        HEAL_RETRY.max((self.rtt + Duration::from_millis(200)).min(Duration::from_millis(1_500)))
    }
    fn heal_limit(&self) -> Duration {
        // Two round trips: the first request for a sweep may be lost too.
        let twice = (self.rtt * 2 + Duration::from_millis(400)).min(Duration::from_secs(1));
        HEAL_LIMIT.max(twice).max((self.rtt + Duration::from_millis(500)).min(Duration::from_millis(1_500)))
    }
    /// A complete key frame needs nothing before it: older frames still waiting for packets are
    /// given up, where it used to wait behind them for as long as a repair may take.
    fn skip_to_key(&mut self, id: u32) {
        let before = self.pending.len() + self.held.len();
        self.pending.retain(|other, _| newer(*other, id));
        self.held.retain(|(f, _)| !newer(id, f.id));
        self.dropped += (before - self.pending.len() - self.held.len()) as u64;
    }
    /// How long a frame may wait for lost packets: two round trips and a margin.
    fn window(&self) -> Duration {
        (self.rtt * 2 + Duration::from_millis(40)).clamp(WINDOW_FLOOR, Duration::from_millis(300)).max(self.resend())
    }
    /// When a resend asked for at once can be here. On a link with a round trip over 300 ms the usual
    /// window closed before any resend arrived, so every loss cost a key frame, which takes a round
    /// trip as well and is many times larger.
    fn resend(&self) -> Duration {
        (self.rtt * 5 / 4 + Duration::from_millis(40)).min(Duration::from_millis(900))
    }
    pub fn tick(&mut self, now: Instant) {
        let window = self.window();
        let mut stale: Vec<_> = self
            .pending
            .iter()
            .filter(|(_, f)| now.saturating_duration_since(f.first) > window)
            .map(|(id, _)| *id)
            .collect();
        stale.sort_by(oldest_first);
        if let Some((id, _)) = self.unhealed.filter(|(_, at)| now.saturating_duration_since(*at) >= self.heal_retry()) {
            self.recover = true;
            self.unhealed = Some((id, now));
        }
        for id in stale {
            self.pending.remove(&id);
            self.drop_frame(id, now);
        }
        self.release(now);
    }
    fn drop_frame(&mut self, id: u32, now: Instant) {
        self.broken.get_or_insert(self.last.map_or(id, |last| last.wrapping_add(1)));
        if self.last.is_none_or(|last| newer(id, last)) {
            self.last = Some(id);
        }
        self.lost(id, now);
        self.dropped += 1;
    }
    /// Frame `id` (and maybe some before it) will never arrive.
    fn lost(&mut self, id: u32, now: Instant) {
        self.need_key |= !self.refreshing;
        if self.refreshing {
            // From the first loss, not the newest: a loss every half second hid the picture for good.
            // The sweep asked for early covers this frame too: asking again would start it over.
            let early = self.swept.filter(|(at, newest)| !newer(id, *newest) && now.saturating_duration_since(*at) < self.heal_retry());
            self.recover |= early.is_none();
            self.recover_whole |= early.is_none() && self.held.len() >= STOOD_STILL;
            self.healing = Some((id, self.healing.map_or(now, |(_, since)| since)));
            self.unhealed = Some((id, early.map_or(now, |(at, _)| at)));
            self.heal_until = None;
        }
    }
    fn held_wait(&mut self, waited: Duration) {
        let (n, total, max) = self.waits;
        self.waits = (n + 1, total + waited, max.max(waited));
    }
    /// The held frames since the last call: (how many, average, longest).
    pub fn take_held(&mut self) -> (u32, Duration, Duration) {
        let (n, total, max) = std::mem::replace(&mut self.waits, (0, Duration::ZERO, Duration::ZERO));
        (n, if n == 0 { Duration::ZERO } else { total / n }, max)
    }
    /// The first frame missing since the picture was whole, for the host to repair it from an older one. A
    /// repair can be asked for before the frame is given up.
    pub fn lost_from(&self) -> Option<u32> {
        self.broken.or(self.last.map(|last| last.wrapping_add(1)))
    }
    pub fn needs_keyframe(&self) -> bool {
        self.need_key
    }
    /// The next frame waiting to be handed out (after [`Assembler::push`] or [`Assembler::tick`]).
    pub fn pop(&mut self) -> Option<VideoFrame> {
        self.ready.pop_front()
    }
    /// Lost packets to ask for again now: (frame id, fragment indices).
    pub fn nacks(&mut self, now: Instant) -> Vec<(u32, Vec<u16>)> {
        let rtt = self.rtt;
        let newest = self.newest;
        let twice = rtt > FAR && !self.full && self.unanswered.is_some_and(|t| now.saturating_duration_since(t) < TWICE_FOR);
        // Whether ask number `asked + 1` is due, for a frame first missed at `since` and asked for at `at`.
        let window = self.window();
        let again = |since: Instant, at: Instant, asked: u8| {
            let waited = now.saturating_duration_since(at);
            // Early only while an answer can still be in time.
            let early = asked == 1 && twice && waited >= SECOND_ASK && now.saturating_duration_since(since) + rtt < window;
            asked < MAX_NACKS && (early || waited >= ask_again(rtt, asked - u8::from(asked > 1 && twice)))
        };
        // A full round trip and more, and nothing came.
        let ignored = |at: Instant| now.saturating_duration_since(at) >= (rtt * 5 / 4 + Duration::from_millis(20)).max(EARLY_SWEEP);
        // On far paths too the sweep isn't asked for later than a frame used to be given up.
        let due_by = |at: Instant| ignored(at) || now.saturating_duration_since(at) >= SWEEP_BY;
        let (mut unanswered, mut sweep) = (false, false);
        let mut out = vec![];
        for (id, f) in self.pending.iter_mut() {
            let age = now.saturating_duration_since(f.first);
            let gap = newest.is_some_and(|n| newer(n, *id)) || age > Duration::from_millis(20);
            let due = match f.nacked_at {
                None => gap && age >= NACK_WAIT,
                Some(at) => again(f.first, at, f.nacks),
            };
            unanswered |= f.nacks == 1 && !f.answered && f.nacked_at.is_some_and(ignored);
            sweep |= f.nacks == 1 && !f.answered && f.nacked_at.is_some_and(due_by);
            if !due {
                continue;
            }
            let missing = f.missing();
            if missing.is_empty() {
                continue;
            }
            f.nacks += 1;
            f.nacked_at = Some(now);
            out.push((*id, missing));
        }
        // Frames between the last one handed out and the newest seen that sent nothing: a small
        // frame is one or two packets, so a short Wi-Fi burst loses it whole. An empty list asks
        // for all of it. The whole gap is asked for: 25 ms is a frame or three, but a 200 ms burst
        // at 120 fps is 24, and one of them missing holds up the rest. A gap longer than what the
        // host keeps can't be filled, so nothing is asked.
        if let (Some(last), Some(newest)) = (self.last, self.newest) {
            let mut id = last.wrapping_add(1);
            let fillable = newest.wrapping_sub(id) as usize <= secpar_stream::nack::HISTORY_FRAMES;
            while fillable && newer(newest, id) {
                // `held` is in order: release() sorts it after every push.
                if !self.pending.contains_key(&id) && self.held.binary_search_by(|(f, _)| oldest_first(&f.id, &id)).is_err() {
                    let g = self.gaps.entry(id).or_insert((now, None, 0));
                    let due = match g.1 {
                        None => now.saturating_duration_since(g.0) >= NACK_WAIT,
                        Some(at) => again(g.0, at, g.2),
                    };
                    unanswered |= g.2 == 1 && g.1.is_some_and(ignored);
                    sweep |= g.2 == 1 && g.1.is_some_and(due_by);
                    if due {
                        g.1 = Some(now);
                        g.2 += 1;
                        out.push((id, vec![]));
                    }
                }
                id = id.wrapping_add(1);
            }
        }
        if unanswered {
            self.unanswered = Some(now);
        }
        if sweep {
            // Likely lost for good. A sweep asked for now is done sooner than one asked for when the
            // frame is given up, and does no harm when the next resend does arrive.
            if let Some(newest) = self.newest.filter(|_| self.refreshing && self.unhealed.is_none()) {
                if self.swept.is_none_or(|(at, _)| now.saturating_duration_since(at) >= self.heal_retry()) {
                    self.swept = Some((now, newest));
                    self.recover = true;
                }
            }
        }
        let (last, pending) = (self.last, &self.pending);
        self.gaps.retain(|id, _| last.is_none_or(|l| newer(*id, l)) && !pending.contains_key(id));
        out
    }
    /// Moves complete frames that no older incomplete frame blocks into `ready`, in order.
    fn release(&mut self, now: Instant) {
        self.held.sort_by(|a, b| oldest_first(&a.0.id, &b.0.id));
        while let Some((first, arrived)) = self.held.first() {
            if self.pending.keys().any(|id| newer(first.id, *id)) {
                break;
            }
            // A frame between the last one handed out and this one sent no packet at all: lost
            // whole (a small frame is one or two packets), or skipped by a host whose sending to
            // this device fell behind. This one would decode against a picture never received and
            // smear until the next key frame. Wait a moment for it, then count it lost.
            let (id, key, arrived) = (first.id, first.header.keyframe, *arrived);
            if let Some(last) = self.last.filter(|last| newer(id, last.wrapping_add(1))) {
                if !self.need_key && !key && now.saturating_duration_since(arrived) < GAP_WAIT.max(self.resend()) {
                    break;
                }
                if !key {
                    self.broken.get_or_insert(last.wrapping_add(1));
                    self.lost(id.wrapping_sub(1), now);
                }
                self.dropped += u64::from(id.wrapping_sub(last).wrapping_sub(1));
            }
            let (mut f, arrived) = self.held.remove(0);
            let waited = now.saturating_duration_since(arrived);
            if waited > HELD_LINE {
                self.held_wait(waited);
            }
            if self.last.is_some_and(|last| !newer(f.id, last)) {
                continue; // an older drop already moved past it
            }
            self.last = Some(f.id);
            if self.need_key && !f.header.keyframe {
                continue;
            }
            self.need_key = false;
            self.refreshing = f.header.refresh;
            if f.header.keyframe {
                (self.healing, self.unhealed, self.heal_until, self.recover, self.recover_whole, self.broken) = (None, None, None, false, false, None);
            }
            if let Some((lost, _)) = self.unhealed {
                // Any sweep that began after the lost frame makes the picture independent of it.
                if self.heal_until.is_none() && newer(f.id, lost) {
                    self.heal_until = match f.header.back {
                        0 => recovery_frames(f.header.codec, &f.data).map(|n| f.id.wrapping_add(n)),
                        // Whole only with the frame it was predicted from.
                        back => self.broken.is_none_or(|b| newer(b, f.id.wrapping_sub(back as u32))).then_some(f.id),
                    };
                }
                if self.heal_until.is_some_and(|until| !newer(until, f.id)) {
                    (self.healing, self.unhealed, self.heal_until, self.broken) = (None, None, None, None);
                }
            }
            if let Some((_, since)) = self.healing {
                if self.unhealed.is_none() || now.saturating_duration_since(since) > self.heal_limit() {
                    self.healing = None;
                } else {
                    f.conceal = true;
                    self.concealed += 1;
                }
            }
            self.ready.push_back(f);
        }
    }
    pub fn push(&mut self, h: Header, data: Vec<u8>, now: Instant) -> Option<VideoFrame> {
        self.tick(now);
        if !matches!(h.typ, Type::Video | Type::Fec)
            || data.len() != SHARD
            || !(5..=50).contains(&h.flags)
            || h.k == 0
            || h.count as usize > MAX_SHARDS
            || h.frag >= h.count
            || self.last.is_some_and(|last| !newer(h.frame_id, last))
            || self.held.iter().any(|(f, _)| f.id == h.frame_id)
        {
            return self.pop();
        }
        let (k, p) = (h.k as usize, h.flags as usize);
        let layout = fec::layout(k, p);
        let count: usize = layout.iter().map(|(k, m)| k + m).sum();
        if count != h.count as usize {
            return self.pop();
        }
        if self.newest.is_none_or(|n| newer(h.frame_id, n)) {
            self.newest = Some(h.frame_id);
        }
        if !self.pending.contains_key(&h.frame_id) && self.pending.len() >= MANY_PENDING {
            let oldest = self.pending.iter().min_by(|a, b| oldest_first(a.0, b.0)).map(|(id, f)| (*id, f.first));
            let (many, resend) = (self.pending.len() >= MAX_PENDING, self.resend());
            if let Some((id, _)) = oldest.filter(|(_, first)| many || now.saturating_duration_since(*first) >= MANY_WAIT.max(resend)) {
                self.pending.remove(&id);
                self.drop_frame(id, now);
                self.release(now);
            }
            if self.last.is_some_and(|last| !newer(h.frame_id, last)) {
                return self.pop();
            }
        }
        let resent = self.gaps.get(&h.frame_id).is_some_and(|g| g.2 > 0);
        let f = self.pending.entry(h.frame_id).or_insert_with(|| Pending {
            k,
            p,
            shards: vec![None; count],
            first: now,
            nacks: 0,
            nacked_at: None,
            answered: false,
            resent,
        });
        if f.k != k || f.p != p || f.shards[h.frag as usize].is_some() {
            return self.pop();
        }
        f.shards[h.frag as usize] = Some(data);
        f.answered |= f.nacks > 0;
        let mut at = 0;
        for (kb, mb) in layout {
            if f.shards[at..at + kb + mb].iter().filter(|s| s.is_some()).count() < kb {
                return self.pop();
            }
            at += kb + mb;
        }
        let f = self.pending.remove(&h.frame_id)?;
        match frame::assemble(k, p, f.shards) {
            Some((header, data)) => {
                if header.keyframe {
                    self.skip_to_key(h.frame_id);
                }
                if !f.resent && self.arrivals.len() < 1024 {
                    self.arrivals.push((header.capture_us, f.first));
                }
                self.held.push((VideoFrame { id: h.frame_id, header, data, conceal: false }, f.first));
            }
            None => self.drop_frame(h.frame_id, now),
        }
        self.release(now);
        self.pop()
    }
}

/// How much later than usual video frames arrive: capture (host clock) to first packet (client
/// clock), minus the smallest such gap of the last 30-60 s. The clocks' offset cancels out; a
/// rising value is a queue filling somewhere on the path, before it overflows into loss. The
/// window is long because a queue can fill slowly: with a 5-10 s window, a round trip creeping
/// from 80 to 250 ms over two minutes became the new normal at every step and never showed.
/// Clock drift over a minute stays within a few ms.
const QUEUE_BUCKET: Duration = Duration::from_secs(30);

pub struct QueueDelay {
    start: Instant,
    /// Smallest gap in the previous and the current bucket, µs.
    base: [Option<i64>; 2],
    bucket_at: Instant,
    sum: i64,
    n: i64,
}
impl QueueDelay {
    pub fn new(start: Instant) -> Self {
        Self { start, base: [None, None], bucket_at: start, sum: 0, n: 0 }
    }
    pub fn add(&mut self, capture_us: u64, arrived: Instant) {
        if capture_us == 0 {
            return;
        }
        let gap = arrived.saturating_duration_since(self.start).as_micros() as i64 - capture_us as i64;
        if arrived.saturating_duration_since(self.bucket_at) >= QUEUE_BUCKET {
            self.base = [self.base[1], None];
            self.bucket_at = arrived;
        }
        self.base[1] = Some(self.base[1].map_or(gap, |b| b.min(gap)));
        let base = self.base.iter().flatten().copied().min().unwrap_or(gap);
        self.sum += gap - base;
        self.n += 1;
    }
    /// A new route (relay or direct) has its own usual delay: measure from scratch.
    pub fn reset(&mut self, now: Instant) {
        (self.base, self.bucket_at, self.sum, self.n) = ([None, None], now, 0, 0);
    }
    /// The average since the last call, ms (0 without frames).
    pub fn take_ms(&mut self) -> u16 {
        let ms = if self.n == 0 { 0 } else { self.sum / self.n / 1000 };
        (self.sum, self.n) = (0, 0);
        ms.clamp(0, u16::MAX as i64) as u16
    }
}

#[cfg(test)]
mod queue_tests {
    use super::*;
    #[test]
    fn a_growing_queue_shows_and_a_steady_offset_does_not() {
        let start = Instant::now();
        let mut q = QueueDelay::new(start);
        // host clock 7 s ahead, 3 ms path, a frame every 16 ms
        for i in 0..60u64 {
            q.add(7_000_000 + i * 16_000, start + Duration::from_micros(i * 16_000 + 3_000));
        }
        assert_eq!(q.take_ms(), 0);
        // the path starts queueing: each frame 2 ms later than the one before
        for i in 60..80u64 {
            q.add(7_000_000 + i * 16_000, start + Duration::from_micros(i * 16_000 + 3_000 + (i - 59) * 2_000));
        }
        assert!(q.take_ms() >= 15);
        assert_eq!(q.take_ms(), 0, "reset after each report");
    }

    #[test]
    fn a_slowly_filling_queue_shows_and_a_new_route_starts_over() {
        let start = Instant::now();
        let mut q = QueueDelay::new(start);
        // 60 fps, the path 1 ms slower every second: past the 25 ms line within 30 s
        let mut at = None;
        for i in 0..60 * 60u64 {
            let late = i * 1_000 / 60;
            q.add(i * 16_667, start + Duration::from_micros(i * 16_667 + 40_000 + late));
            if i % 6 == 5 && q.take_ms() >= 25 && at.is_none() {
                at = Some(i / 60);
            }
        }
        assert!(at.is_some_and(|s| s <= 30), "seen after {at:?} s");
        // the route moves to a path 50 ms longer: not a queue
        let t = start + Duration::from_secs(61);
        q.reset(t);
        for i in 0..120u64 {
            q.add(61_000_000 + i * 16_667, t + Duration::from_micros(i * 16_667 + 90_000));
        }
        assert_eq!(q.take_ms(), 0);
    }
}

/// Replay window is advanced only after packet authentication. Sessions must rekey before sequence exhaustion.
/// As many packets as the host's history can hold: 4096 was half a second at 80 Mbps, and a resend
/// or a late packet on a far path came after that.
const REPLAY: u32 = 16_384;
struct Replay {
    max: Option<u32>,
    seen: Vec<Option<u32>>,
}
impl Default for Replay {
    fn default() -> Self {
        Self {
            max: None,
            seen: vec![None; REPLAY as usize],
        }
    }
}
impl Replay {
    fn accept(&mut self, seq: u32) -> bool {
        if self.max.is_some_and(|max| seq < max && max - seq >= REPLAY) {
            return false;
        }
        let index = seq as usize % self.seen.len();
        if self.seen[index] == Some(seq) {
            return false;
        }
        self.seen[index] = Some(seq);
        self.max = Some(self.max.map_or(seq, |max| max.max(seq)));
        true
    }
}

pub struct Receiver {
    crypt: Crypt,
    replay: Replay,
    pub assembler: Assembler,
    next: u32,
    exhausted: bool,
}
impl Receiver {
    pub fn new(key: &[u8; 32], session: u32) -> Self {
        Self {
            crypt: Crypt::new(key, session),
            replay: Replay::default(),
            assembler: Assembler::default(),
            next: 0,
            exhausted: false,
        }
    }
    pub fn open(&mut self, packet: &[u8]) -> Option<(Header, Vec<u8>)> {
        if packet.len() > 1200 {
            return None;
        }
        let (h, p) = self.crypt.open(Dir::HostToPhone, packet)?;
        self.replay.accept(h.seq).then_some((h, p))
    }
    /// The number the next sealed packet carries.
    pub fn next_seq(&self) -> u32 {
        self.next
    }
    pub fn seal(&mut self, typ: Type, plain: &[u8]) -> Option<Vec<u8>> {
        self.seal_flags(typ, 0, plain)
    }
    pub fn seal_flags(&mut self, typ: Type, flags: u8, plain: &[u8]) -> Option<Vec<u8>> {
        self.seal_full(typ, flags, 0, plain)
    }
    /// A packet whose `frameId` carries a number of its own (MIC: the microphone packet number).
    pub fn seal_numbered(&mut self, typ: Type, frame_id: u32, plain: &[u8]) -> Option<Vec<u8>> {
        self.seal_full(typ, 0, frame_id, plain)
    }
    /// One piece of a larger frame (CAM: frame number, piece index, piece count).
    pub fn seal_piece(&mut self, typ: Type, frame_id: u32, frag: u16, count: u16, plain: &[u8]) -> Option<Vec<u8>> {
        self.seal_header(typ, 0, frame_id, frag, count, plain)
    }
    fn seal_full(&mut self, typ: Type, flags: u8, frame_id: u32, plain: &[u8]) -> Option<Vec<u8>> {
        self.seal_header(typ, flags, frame_id, 0, 0, plain)
    }
    fn seal_header(&mut self, typ: Type, flags: u8, frame_id: u32, frag: u16, count: u16, plain: &[u8]) -> Option<Vec<u8>> {
        if self.exhausted || plain.len() > secpar_stream::MAX_PLAIN {
            return None;
        }
        let seq = self.next;
        if let Some(n) = self.next.checked_add(1) {
            self.next = n;
        } else {
            self.exhausted = true;
        }
        Some(self.crypt.seal(
            Dir::PhoneToHost,
            &Header {
                typ,
                flags,
                k: 0,
                seq,
                frame_id,
                frag,
                count,
            },
            plain,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn packets(id: u32, key: bool) -> Vec<(Header, Vec<u8>)> {
        let data = vec![37; 5000];
        frame::packetize(
            id,
            &FrameHeader {
                refresh: false, back: 0, len: data.len() as u32,
                capture_us: 42,
                keyframe: key,
                codec: frame::Codec::H264,
            },
            &data,
            30,
        )
    }
    #[test]
    fn recovers_reordered_and_missing_packets_without_duplicate_frames() {
        let mut a = Assembler::default();
        let mut p = packets(1, true);
        let now = Instant::now();
        p.remove(0);
        p.reverse();
        let mut frames = vec![];
        for (h, b) in &p {
            if let Some(f) = a.push(*h, b.clone(), now) {
                frames.push(f);
            }
            assert!(a.push(*h, b.clone(), now).is_none());
        }
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].data, vec![37; 5000]);
    }
    #[test]
    fn a_resend_on_a_slow_link_still_arrives_in_time() {
        let mut a = Assembler::default();
        a.rtt = Duration::from_millis(500);
        let now = Instant::now();
        let feed = |a: &mut Assembler, p: Vec<(Header, Vec<u8>)>, at| p.into_iter().filter_map(|(h, b)| a.push(h, b, at)).map(|f| f.id).collect::<Vec<_>>();
        assert_eq!(feed(&mut a, packets(1, true), now), vec![1]);
        // Frame 2 lost too much to repair; its packets come again one round trip later.
        let all = packets(2, false);
        assert!(feed(&mut a, all[..1].to_vec(), now).is_empty());
        assert!(feed(&mut a, packets(3, false), now + Duration::from_millis(16)).is_empty());
        a.tick(now + Duration::from_millis(520));
        assert!(!a.needs_keyframe(), "gave up before a resend could be here");
        let mut got = feed(&mut a, all[1..].to_vec(), now + Duration::from_millis(530));
        while let Some(f) = a.pop() {
            got.push(f.id);
        }
        assert_eq!(got, vec![2, 3]);
    }
    #[test]
    fn a_frame_that_never_arrived_holds_back_later_ones_until_a_key_frame() {
        let mut a = Assembler::default();
        let now = Instant::now();
        let whole = |a: &mut Assembler, id, key, at| packets(id, key).into_iter().filter_map(|(h, b)| a.push(h, b, at)).map(|f| f.id).collect::<Vec<_>>();
        assert_eq!(whole(&mut a, 1, true, now), vec![1]);
        // Frame 2 sends nothing; frame 3 waits for it a moment, then is held back.
        assert!(whole(&mut a, 3, false, now).is_empty(), "frame 3 must wait for frame 2");
        assert!(!a.needs_keyframe());
        a.tick(now + GAP_WAIT + Duration::from_millis(1));
        assert!(a.pop().is_none(), "frame 3 would decode into smears");
        assert!(a.needs_keyframe());
        assert!(whole(&mut a, 4, false, now + Duration::from_millis(40)).is_empty());
        assert_eq!(whole(&mut a, 5, true, now + Duration::from_millis(50)), vec![5]);
        assert!(!a.needs_keyframe());
        // A late frame that does arrive within the wait is handed out in order.
        assert!(whole(&mut a, 7, false, now + Duration::from_millis(60)).is_empty());
        assert_eq!(whole(&mut a, 6, false, now + Duration::from_millis(70)), vec![6, 7]);
    }
    #[test]
    fn a_frame_that_sent_nothing_is_asked_for_whole_and_heals_the_gap() {
        let mut a = Assembler::default();
        let now = Instant::now();
        let whole = |a: &mut Assembler, id, at| packets(id, id == 1).into_iter().filter_map(|(h, b)| a.push(h, b, at)).map(|f| f.id).collect::<Vec<_>>();
        assert_eq!(whole(&mut a, 1, now), vec![1]);
        assert!(whole(&mut a, 3, now).is_empty());
        assert!(a.nacks(now).is_empty(), "reordering gets a moment");
        assert_eq!(a.nacks(now + NACK_WAIT), vec![(2, vec![])]);
        assert!(a.nacks(now + NACK_WAIT).is_empty(), "asked once per round trip");
        // The resend arrives in time: 2 and 3 go out in order, no key frame needed.
        assert_eq!(whole(&mut a, 2, now + Duration::from_millis(10)), vec![2, 3]);
        assert!(!a.needs_keyframe());
        assert!(a.nacks(now + Duration::from_millis(200)).is_empty());
    }
    #[test]
    fn a_gradually_refreshing_stream_keeps_flowing_through_loss() {
        let mut a = Assembler::default();
        let now = Instant::now();
        let refreshing = |id: u32, key: bool| {
            let data = vec![37; 5000];
            frame::packetize(id, &FrameHeader { refresh: true, back: 0, len: data.len() as u32, capture_us: 42, keyframe: key, codec: frame::Codec::H264 }, &data, 30)
        };
        let whole = |a: &mut Assembler, id, key, at| refreshing(id, key).into_iter().filter_map(|(h, b)| a.push(h, b, at)).map(|f| f.id).collect::<Vec<_>>();
        assert_eq!(whole(&mut a, 1, true, now), vec![1]);
        // Frame 2 never arrives; frame 3 waits the usual moment, then decodes without a key frame.
        assert!(whole(&mut a, 3, false, now).is_empty());
        a.tick(now + GAP_WAIT + Duration::from_millis(1));
        assert_eq!(a.pop().map(|f| f.id), Some(3));
        assert!(!a.needs_keyframe());
        // Frame 4 loses a packet for good; frame 5 follows once the repair window passes.
        let mut four = refreshing(4, false);
        four.retain(|(h, _)| h.typ == Type::Fec || h.frag != 0);
        four.truncate(1);
        for (h, b) in four {
            a.push(h, b, now + Duration::from_millis(40));
        }
        assert!(whole(&mut a, 5, false, now + Duration::from_millis(41)).is_empty());
        a.tick(now + Duration::from_millis(400));
        assert_eq!(a.pop().map(|f| f.id), Some(5));
        assert!(!a.needs_keyframe());
        assert_eq!(a.dropped, 2);
    }
    #[test]
    fn a_frame_from_an_older_picture_heals_what_was_lost_after_that_one() {
        let mut a = Assembler::default();
        let now = Instant::now();
        let mut show = |id: u32, back: u16| {
            let h = FrameHeader { refresh: true, back, len: 6, capture_us: 42, keyframe: id == 1, codec: frame::Codec::Hevc };
            let mut out: Vec<_> = frame::packetize(id, &h, &[0, 0, 1, 2, 1, 9], 30).into_iter().filter_map(|(h, b)| a.push(h, b, now)).collect();
            a.tick(now + GAP_WAIT + Duration::from_millis(1));
            out.extend(std::iter::from_fn(|| a.pop()));
            (out.iter().map(|f| (f.id, !f.conceal)).collect::<Vec<_>>(), a.lost_from())
        };
        assert_eq!(show(1, 0), (vec![(1, true)], Some(2)));
        assert_eq!(show(2, 0), (vec![(2, true)], Some(3)));
        // 3 and 5 are lost: the first one counts until the picture is whole.
        assert_eq!(show(4, 0), (vec![(4, false)], Some(3)));
        assert_eq!(show(6, 0), (vec![(6, false)], Some(3)));
        assert_eq!(show(7, 3), (vec![(7, false)], Some(3)), "made from 4, which was broken");
        assert_eq!(show(8, 5), (vec![(8, false)], Some(3)), "made from 3 itself");
        assert_eq!(show(9, 7), (vec![(9, true)], Some(10)), "made from 2");
        assert_eq!(show(10, 0), (vec![(10, true)], Some(11)));
    }

    #[test]
    fn frames_broken_by_a_loss_are_hidden_until_the_sweep_heals_them() {
        let mut a = Assembler::default();
        let now = Instant::now();
        // Frame data: a P-slice, or with `sweep` a recovery point SEI of 3 frames (ue(3) = 00100).
        let refreshing = |id: u32, key: bool, sweep: bool| {
            let mut data = vec![0, 0, 1, 0x41, 9, 9];
            if sweep {
                data.splice(0..0, [0, 0, 1, 0x06, 6, 1, 0b0010_0000, 0x80]);
            }
            frame::packetize(id, &FrameHeader { refresh: true, back: 0, len: data.len() as u32, capture_us: 42, keyframe: key, codec: frame::Codec::H264 }, &data, 30)
        };
        let shown = |a: &mut Assembler, id, sweep, at| {
            let out: Vec<_> = refreshing(id, id == 1, sweep).into_iter().filter_map(|(h, b)| a.push(h, b, at)).collect();
            a.tick(at + GAP_WAIT + Duration::from_millis(1));
            out.into_iter().chain(std::iter::from_fn(|| a.pop())).map(|f| (f.id, !f.conceal)).collect::<Vec<_>>()
        };
        assert_eq!(shown(&mut a, 1, false, now), vec![(1, true)]);
        // Frame 2 is lost: 3 and 4 decode but stay hidden; a sweep starts at 5 and heals by 8.
        assert_eq!(shown(&mut a, 3, false, now), vec![(3, false)]);
        assert!(a.recover);
        assert_eq!(shown(&mut a, 4, false, now), vec![(4, false)]);
        assert_eq!(shown(&mut a, 5, true, now), vec![(5, false)]);
        assert_eq!(shown(&mut a, 6, false, now), vec![(6, false)]);
        assert_eq!(shown(&mut a, 7, false, now), vec![(7, false)]);
        assert_eq!(shown(&mut a, 8, false, now), vec![(8, true)]);
        assert_eq!(a.concealed, 5);
        // A host that never sweeps: the picture comes back after HEAL_LIMIT rather than freezing.
        let later = now + Duration::from_millis(100);
        assert_eq!(shown(&mut a, 10, false, later), vec![(10, false)]);
        a.recover = false; // sent
        a.tick(later + GAP_WAIT + HEAL_RETRY + Duration::from_millis(2));
        assert!(a.recover, "a sweep that never came is asked for again");
        assert_eq!(shown(&mut a, 11, false, later + GAP_WAIT + HEAL_LIMIT + Duration::from_millis(2)), vec![(11, true)]);
        // Still not healed, so still asking; a sweep that finally runs ends it.
        a.recover = false;
        a.tick(later + Duration::from_secs(2));
        assert!(a.recover);
        a.recover = false;
        let t = later + Duration::from_secs(2);
        assert_eq!(shown(&mut a, 12, true, t), vec![(12, true)]);
        for id in 13..16 { shown(&mut a, id, false, t); }
        a.tick(t + Duration::from_secs(1));
        assert!(!a.recover, "healed: no more asks");
    }
    #[test]
    fn timeout_requires_keyframe_and_bounds_pending_memory() {
        let mut a = Assembler::default();
        let now = Instant::now();
        for id in 0..300 {
            let (h, b) = packets(id, false).remove(0);
            a.push(h, b, now);
            assert!(a.pending.len() <= MAX_PENDING);
        }
        a.tick(now + Duration::from_millis(301));
        assert!(a.pending.is_empty());
        assert!(a.needs_keyframe());
        for (h, b) in packets(301, false) {
            assert!(a.push(h, b, now).is_none());
        }
        let mut got = false;
        for (h, b) in packets(302, true) {
            got |= a.push(h, b, now).is_some();
        }
        assert!(got);
        assert!(!a.needs_keyframe());
    }
    #[test]
    fn lost_packets_are_asked_for_and_later_frames_wait_in_order() {
        let mut a = Assembler::default();
        let now = Instant::now();
        let mut first = packets(1, true);
        // Frame 1 loses more than FEC can rebuild: every data packet of its first block.
        let lost: Vec<_> = first.iter().take_while(|(h, _)| h.typ == Type::Video).map(|(h, b)| (*h, b.clone())).collect();
        first.retain(|(h, _)| !lost.iter().any(|(l, _)| l.frag == h.frag));
        for (h, b) in first {
            assert!(a.push(h, b, now).is_none());
        }
        // Frame 2 arrives whole and waits behind frame 1.
        for (h, b) in packets(2, false) {
            assert!(a.push(h, b, now).is_none(), "frame 2 must wait for frame 1");
        }
        let asked = a.nacks(now + Duration::from_millis(5));
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].0, 1);
        assert!(lost.iter().all(|(h, _)| asked[0].1.contains(&h.frag)));
        assert!(a.nacks(now + Duration::from_millis(6)).is_empty(), "not again before a round trip");
        // The resent packets complete frame 1; frame 2 follows it.
        let mut got = vec![];
        for (h, b) in lost {
            if let Some(f) = a.push(h, b, now + Duration::from_millis(30)) {
                got.push(f.id);
            }
        }
        while let Some(f) = a.pop() {
            got.push(f.id);
        }
        assert_eq!(got, vec![1, 2]);
        assert!(!a.needs_keyframe());
        let (n, avg, max) = a.take_held();
        assert_eq!((n, avg, max), (2, Duration::from_millis(30), Duration::from_millis(30)), "both waited 30 ms for the resend");
        assert_eq!(a.take_held().0, 0, "taken once");
    }
    #[test]
    fn a_frame_rides_out_a_wifi_burst_on_a_fast_lan() {
        let mut a = Assembler::default();
        a.rtt = Duration::from_millis(3);
        let now = Instant::now();
        for (h, b) in packets(0, true) {
            a.push(h, b, now);
        }
        while a.pop().is_some() {}
        let mut first = packets(1, false);
        let lost: Vec<_> = first.iter().take_while(|(h, _)| h.typ == Type::Video).map(|(h, b)| (*h, b.clone())).collect();
        first.retain(|(h, _)| !lost.iter().any(|(l, _)| l.frag == h.frag));
        for (h, b) in first {
            assert!(a.push(h, b, now).is_none());
        }
        for (h, b) in packets(2, false) {
            assert!(a.push(h, b, now).is_none());
        }
        // The link is gone for 200 ms: every ask in it is lost. The asks spread out instead of
        // all falling inside it, and the frame is still waiting when the link comes back.
        let mut asks = vec![];
        let mut t = now;
        while t < now + Duration::from_millis(200) {
            t += Duration::from_millis(1);
            if !a.nacks(t).is_empty() {
                asks.push(t.duration_since(now).as_millis());
            }
            a.tick(t);
        }
        assert_eq!(asks.len(), 4, "asks at {asks:?}");
        assert!(asks[3] >= 120, "the last ask comes late in the burst: {asks:?}");
        assert!(a.pop().is_none() && !a.recover, "frame 1 is still waiting, not given up");
        let mut got = vec![];
        for (h, b) in lost {
            if let Some(f) = a.push(h, b, now + Duration::from_millis(210)) {
                got.push(f.id);
            }
        }
        while let Some(f) = a.pop() {
            got.push(f.id);
        }
        assert_eq!(got, vec![1, 2]);
        assert_eq!(a.dropped, 0);
    }
    fn whole(a: &mut Assembler, id: u32, key: bool, at: Instant) -> Vec<u32> {
        let mut got: Vec<_> = packets(id, key).into_iter().filter_map(|(h, b)| a.push(h, b, at)).map(|f| f.id).collect();
        got.extend(std::iter::from_fn(|| a.pop()).map(|f| f.id));
        got
    }
    #[test]
    fn a_long_gap_is_asked_for_whole_and_a_hopeless_one_not_at_all() {
        let mut a = Assembler::default();
        a.rtt = Duration::from_millis(80);
        let now = Instant::now();
        assert_eq!(whole(&mut a, 1, true, now), [1]);
        // 200 ms without a packet at 120 fps: frames 2-25 sent nothing.
        assert!(whole(&mut a, 26, false, now).is_empty());
        a.nacks(now);
        let asked = a.nacks(now + NACK_WAIT);
        assert_eq!(asked, (2..26).map(|id| (id, vec![])).collect::<Vec<_>>());
        assert!(a.nacks(now + NACK_WAIT * 2).is_empty(), "one ask for each");
        let mut got = vec![];
        for id in 2..26 {
            got.extend(whole(&mut a, id, false, now + Duration::from_millis(85)));
        }
        assert_eq!(got, (2..27).collect::<Vec<_>>());
        assert!(!a.needs_keyframe());
        // Longer than the host keeps.
        assert!(whole(&mut a, 200, false, now + Duration::from_millis(100)).is_empty());
        a.nacks(now + Duration::from_millis(100));
        assert!(a.nacks(now + Duration::from_millis(110)).is_empty());
    }
    #[test]
    fn at_120_fps_a_frame_waits_out_a_far_resend() {
        let mut a = Assembler::default();
        a.rtt = Duration::from_millis(200);
        let now = Instant::now();
        assert_eq!(whole(&mut a, 1, true, now), [1]);
        // Frame 2 lost too much; every later frame also misses a packet, and none is given up.
        let first = packets(2, false);
        a.push(first[0].0, first[0].1.clone(), now);
        for id in 3..34u32 {
            let (h, b) = packets(id, false).remove(0);
            a.push(h, b, now + Duration::from_micros(u64::from(id) * 8_333));
        }
        assert_eq!((a.pending.len(), a.dropped), (32, 0));
        let mut got = vec![];
        for id in 2..34 {
            got.extend(whole(&mut a, id, false, now + Duration::from_millis(290)));
        }
        assert_eq!(got, (2..34).collect::<Vec<_>>());
    }
    #[test]
    fn a_resend_does_not_read_as_a_queue() {
        let mut a = Assembler::default();
        a.rtt = Duration::from_millis(300);
        let now = Instant::now();
        let at = |ms| now + Duration::from_millis(ms);
        whole(&mut a, 1, true, now);
        let two = packets(2, false);
        a.push(two[0].0, two[0].1.clone(), at(16));
        // 3 sends nothing at all, 4 arrives whole and waits for both.
        assert!(whole(&mut a, 4, false, at(48)).is_empty());
        assert_eq!(a.nacks(at(50)).len() + a.nacks(at(60)).len(), 2);
        assert!(whole(&mut a, 2, false, at(360)) == [2]);
        assert_eq!(whole(&mut a, 3, false, at(361)), [3, 4]);
        assert_eq!(a.arrivals.iter().map(|x| x.1).collect::<Vec<_>>(), [now, at(48), at(16)], "not frame 3, which came 300 ms late");
    }
    #[test]
    fn repeated_losses_do_not_hide_the_picture_for_good() {
        let mut a = Assembler::default();
        let now = Instant::now();
        let refreshing = |id: u32| {
            let data = vec![0, 0, 1, 0x41, 9, 9];
            frame::packetize(id, &FrameHeader { refresh: true, back: 0, len: data.len() as u32, capture_us: 42, keyframe: id == 1, codec: frame::Codec::H264 }, &data, 30)
        };
        // Every tenth frame is lost for good, no sweep ever comes: 3 s at 60 fps.
        let mut shown = vec![];
        for id in 1..180u32 {
            let at = now + Duration::from_micros(u64::from(id) * 16_667);
            a.tick(at);
            if id % 10 != 5 {
                for (h, b) in refreshing(id) {
                    shown.extend(a.push(h, b, at));
                }
            }
            shown.extend(std::iter::from_fn(|| a.pop()));
            if shown.last().is_some_and(|f| !f.conceal) {
                shown.retain(|f| !f.conceal);
            }
            let hidden = shown.iter().rev().take_while(|f| f.conceal).count();
            assert!(hidden <= 60, "hidden for {hidden} frames");
        }
    }
    #[test]
    fn an_unanswered_ask_brings_the_sweep_early_and_a_long_wait_a_key_frame() {
        let ms = Duration::from_millis;
        let now = Instant::now();
        let feed = |a: &mut Assembler, id, at| {
            let data = vec![37; 5000];
            let h = FrameHeader { refresh: true, back: 0, len: 5000, capture_us: 42, keyframe: id == 1, codec: frame::Codec::H264 };
            for (h, b) in frame::packetize(id, &h, &data, 30) {
                a.push(h, b, at);
            }
        };
        let mut a = Assembler { rtt: ms(100), ..Default::default() };
        feed(&mut a, 1, now);
        feed(&mut a, 3, now); // 2 is gone
        a.nacks(now);
        a.nacks(now + ms(5));
        a.nacks(now + ms(120));
        assert!(!a.recover, "an answer can still come");
        a.nacks(now + ms(152));
        assert!(a.recover && !a.recover_whole);
        a.recover = false;
        a.tick(now + ms(200));
        assert!(!a.recover && a.unhealed.is_some(), "given up, and the sweep is on its way");
        // Many frames behind a lost one, and no sweep asked for yet.
        let mut a = Assembler { rtt: ms(100), ..Default::default() };
        feed(&mut a, 1, now);
        (3..12).for_each(|id| feed(&mut a, id, now));
        a.tick(now + ms(200));
        assert!(a.recover && a.recover_whole);
    }
    #[test]
    fn a_far_path_that_loses_asks_is_asked_twice() {
        let ms = Duration::from_millis;
        let asks = |rtt, unanswered: bool, full| {
            let now = Instant::now();
            let mut a = Assembler { rtt: ms(rtt), full, ..Default::default() };
            a.unanswered = unanswered.then_some(now);
            let whole = |a: &mut Assembler, id, key| for (h, b) in packets(id, key) { a.push(h, b, now); };
            whole(&mut a, 1, true);
            whole(&mut a, 3, false);
            (0..300u64).filter(|t| !a.nacks(now + ms(*t)).is_empty()).collect::<Vec<_>>()
        };
        assert_eq!(asks(80, true, false), [3, 123], "near: as before");
        assert_eq!(asks(200, false, false), [3], "nothing went unanswered");
        assert_eq!(asks(200, true, false), [3, 43]);
        assert_eq!(asks(200, true, true), [3], "a full link");
        // An ask without an answer turns it on, for the next loss.
        let now = Instant::now();
        let mut a = Assembler { rtt: ms(200), ..Default::default() };
        for (h, b) in packets(1, true).into_iter().chain(packets(3, false)) {
            a.push(h, b, now);
        }
        for t in 0..280 {
            a.nacks(now + ms(t));
        }
        assert!(a.unanswered.is_some());
    }
    #[test]
    fn rejects_malformed_counts_before_allocating() {
        let mut a = Assembler::default();
        let (mut h, b) = packets(1, true).remove(0);
        h.k = u16::MAX;
        h.count = u16::MAX;
        assert!(a.push(h, b, Instant::now()).is_none());
        assert!(a.pending.is_empty());
    }
    #[test]
    fn authentication_precedes_replay_state() {
        let c = Crypt::new(&[7; 32], 123);
        let mut r = Receiver::new(&[7; 32], 123);
        let h = Header {
            typ: Type::Probe,
            flags: 0,
            k: 0,
            seq: 1,
            frame_id: 0,
            frag: 0,
            count: 0,
        };
        let p = c.seal(Dir::HostToPhone, &h, &[0; 16]);
        let mut bad = p.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(r.open(&bad).is_none());
        assert!(r.open(&p).is_some());
        assert!(r.open(&p).is_none());
        assert!(r
            .open(&c.seal(Dir::PhoneToHost, &Header { seq: 2, ..h }, &[]))
            .is_none());
        assert!(r
            .open(&c.seal(Dir::HostToPhone, &Header { seq: 2, ..h }, &[]))
            .is_some());
    }
}

#[cfg(test)]
mod replay_tests {
    use super::*;
    #[test]
    fn tolerates_large_frame_reordering_but_rejects_duplicates_and_stale_packets() {
        let mut replay = Replay::default();
        assert!(replay.accept(4000));
        assert!(replay.accept(1));
        assert!(!replay.accept(1));
        assert!(replay.accept(5000 + REPLAY));
        assert!(!replay.accept(4000));
        assert!(!replay.accept(5000), "just outside");
        assert!(replay.accept(5001));
        assert!(replay.accept(4999 + REPLAY));
        assert!(!replay.accept(4999 + REPLAY));
    }
}
