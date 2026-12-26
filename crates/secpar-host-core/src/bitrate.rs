//! REPORT-driven adaptive bitrate and FEC (docs/stream-protocol.md, "Adaptive bitrate").

use std::time::Duration;

pub const FLOOR_KBPS: u32 = 2000;
/// Resolution notches the stream steps down through at the floor.
pub const NOTCHES: [u32; 4] = [1080, 900, 720, 540];

const CUT_EVERY: Duration = Duration::from_millis(300);
/// A cut shows in the reports a round trip later: judging again before that cut a far path two or
/// three times for one full queue.
const CUT_SETTLES: Duration = Duration::from_millis(100);
const CUT_EVERY_MOST: Duration = Duration::from_millis(1_000);
/// The smallest round trip is the smallest of the last 30-60 s: a path can change under a stream.
const RTT_BUCKET: Duration = Duration::from_secs(30);
/// After the client moved to another path its reports still carry the old path's round trip.
const MOVED_FOR: Duration = Duration::from_secs(1);
const RAISE_AFTER: Duration = Duration::from_secs(1);
/// Streams start here (or at maxKbps if lower) and climb while the link is clean: starting at
/// the cap floods slower paths (a relayed 4G link) before the first REPORT can react.
pub const START_KBPS: u32 = 12_000;
/// Below this, loss alone doesn't cut the bitrate: on lossy radio paths loss stays the same
/// whatever the rate (it isn't congestion), so FEC answers it. Queueing (RTT) still cuts.
pub const LOSS_CUT_ABOVE: u32 = 6_000;
/// Every size change reopens the encoder with a key frame, a visible pulse: a notch down only
/// after this long queueing at the floor, and back up only after a long clean stretch, so one
/// Wi-Fi hiccup doesn't cost six restarts.
const STEP_DOWN_AFTER: Duration = Duration::from_secs(6);
/// A notch back up once the link has been clean this long with room above the floor.
const STEP_UP_AFTER: Duration = Duration::from_secs(30);
/// Clients that send their packet counts are judged over about a second of packets, never over
/// one sparse report: a still desktop sends a few packets per 100 ms, and one lost packet there
/// read as 100-500‰ loss, cut the rate by a quarter and set FEC to 50%. The picture then softened
/// and climbed back every few seconds (the "pulse"), on a clean Wi-Fi link.
const COUNTED_REPORTS: usize = 10;
/// This many reports without a packet mean the path is out: the rate doesn't climb meanwhile.
const EMPTY_REPORTS: u8 = 8;
/// Fewer packets than this in the window are too few to judge loss by.
const COUNTED_MIN_PACKETS: u32 = 200;
/// With counts, loss alone (no queueing) only cuts above this; below it is radio loss that FEC
/// and resends answer, and a lower rate wouldn't make it go away.
pub const RANDOM_LOSS_CUT_PERMILLE: u32 = 100;
/// The same over the last second only. A burst passes 100 now and then at 3% loss on average, and the
/// bitrate went down for nothing. Clients no longer count a resent packet as one that arrived, so
/// this and [`CLIMB_BELOW_PERMILLE`] are higher than the 100 and 20 they were with that.
const SHORT_LOSS_CUT_PERMILLE: u32 = 120;
const CLIMB_BELOW_PERMILLE: u32 = 25;
/// Loss above this for so long is put to the test ([`Bitrate::full_unseen`]) with a cut to
/// [`TEST_CUT`]; one that turned out random isn't tested again for [`TEST_AGAIN`]. On a link too thin
/// for 6 Mbps parity climbs with the loss until a third or more is lost, while a bad radio link
/// stays well below: there the cut only made the picture stop for longer.
/// Where packets queued in the last [`QUEUED_FOR`], [`RANDOM_LOSS_CUT_PERMILLE`] is enough.
const TEST_ABOVE_PERMILLE: u32 = 250;
const QUEUED_FOR: Duration = Duration::from_secs(20);
const TEST_AFTER: Duration = Duration::from_millis(1_500);
const TEST_CUT: f64 = 0.7;
const TEST_AGAIN: Duration = Duration::from_secs(30);
/// A link found full counts as that until loss is down to this, and for this long at most.
const FULL_UNTIL_PERMILLE: u32 = 50;
const FULL_MOST: Duration = Duration::from_secs(10);
const FOUND_FOR: Duration = Duration::from_secs(60);
/// The most parity on a full link once the bitrate is close to the floor. From 20 % up every frame
/// carries several parity packets ([`secpar_stream::frame::packetize`]); on the four packets of a
/// frame at 2 Mbps that was more than the picture itself, and filled a 4 Mbps link.
const FULL_FEC: u8 = 15;

/// Frames the client had to ask packets of again, over [`REPAIR_WINDOW`], that raise FEC on a far
/// path. Each one held the picture a whole round trip (2026-12-19: 1 in 5 frames waited ~4 frames
/// on a 72 ms direct path at 10% FEC, and the late ones came in a clump and were dropped).
const REPAIR_FRAMES: usize = 3;
const REPAIR_WINDOW: Duration = Duration::from_secs(2);
/// Resends cost less than a frame below this round trip, so FEC isn't raised for them.
const REPAIR_MIN_RTT: u16 = 20;
/// FEC steps up by 5% at most this often while frames keep waiting, up to [`REPAIR_MAX_FEC`].
const REPAIR_STEP_EVERY: Duration = Duration::from_secs(1);
const REPAIR_MAX_FEC: u8 = 35;
/// The raised FEC holds this long after the last frame that waited, then eases off 5% per step.
const REPAIR_HOLD: Duration = Duration::from_secs(15);
const REPAIR_EASE_EVERY: Duration = Duration::from_secs(5);
/// Lost packets sent again take at most this part of the bitrate, saved up over [`RESEND_SAVED`].
/// On a link that is already full they came on top of the video, were lost as well and were asked
/// for again: more resent than sent, for good.
const RESEND_SHARE: f64 = 0.2;
/// And this part while nothing points to a full link: heavy radio loss needs more than a fifth.
const RESEND_SHARE_FREE: f64 = 0.5;
const RESEND_SAVED: Duration = Duration::from_millis(500);

/// Full colour (4:4:4) is sent as a frame twice the picture's height, so it needs about twice the
/// bits for the same sharpness. Below about 0.07 bits per encoded pixel a 4:2:0 picture looks much
/// better than a soupy 4:4:4 one (1080p at 60 fps: about 17 Mbps).
pub fn full_colour_fits(kbps: u32, (w, h): (u32, u32), fps: u32) -> bool {
    kbps >= full_colour_kbps((w, h), fps)
}
/// The least bitrate that carries full colour at this picture size and frame rate (see
/// [full_colour_fits]).
pub fn full_colour_kbps((w, h): (u32, u32), fps: u32) -> u32 {
    (w as u64 * h as u64 * 2 * fps.max(1) as u64 * 7).div_ceil(100_000).min(u32::MAX as u64) as u32
}
/// Whether a viewer gets full colour at this picture size, and why not when it asked for it (the
/// `colour` of its `stream.ready`). `refused`: this screen's encoder turned the taller frame down or
/// was too slow for it. Encoders take up to 4096 pixels in each direction.
pub fn full_colour_for(asked: bool, max_kbps: u32, (w, h): (u32, u32), fps: u32, refused: bool) -> (bool, Option<&'static str>) {
    if !asked {
        (false, None)
    } else if !full_colour_fits(max_kbps, (w, h), fps) {
        (false, Some("bitrate"))
    } else if w > 4096 || h * 2 > 4096 {
        (false, Some("size"))
    } else if refused {
        (false, Some("encoder"))
    } else {
        (true, None)
    }
}
/// Packets a second kept free on a relay for sound, the pointer, resends and key frames.
const RELAY_SPARE_PPS: u64 = 400;
/// Bytes of a frame in one packet (secpar_stream::SHARD).
const PACKET_BYTES: u64 = 1152;
/// The most video that fits through a relay with `fec` % parity on top (22.8 Mbps at 5%). Above it
/// the relay gate ([`secpar_network::link::RELAY_PPS`]) falls behind, whole frames are dropped
/// before they are sent, and the client waits for packets that never left.
pub fn relay_kbps(fec: u8) -> u32 {
    ((secpar_network::link::RELAY_PPS - RELAY_SPARE_PPS) * PACKET_BYTES * 8 / 10 / (100 + fec as u64)) as u32
}
/// After a congestion cut, parity counts inside the bitrate for this long: the cut answers a full
/// link, and up to 50% parity on top of the lower rate filled it again.
const TIGHT_FOR: Duration = Duration::from_secs(10);
/// The parity a full link carries anyway, left on top of the bitrate.
const BASE_FEC: u32 = 5;

/// A start above [`START_KBPS`] is on trial this long: any sign of a full link goes straight back.
const TRIAL: Duration = Duration::from_secs(2);
const SETTLE: Duration = Duration::from_millis(500);
/// What a stream settled at is learned after this long on a path, and again this often.
const LEARN_AFTER: Duration = Duration::from_secs(10);
const LEARN_EVERY: Duration = Duration::from_secs(5);
/// A congestion cut this recent means the network sets the rate, not the picture.
const LIMITED_FOR: Duration = Duration::from_secs(30);

/// Extra delay of video frames (ms above the smallest seen recently, measured by the client from
/// capture to first packet) that means a queue is filling: two reports in a row cut the bitrate
/// before the queue overflows into loss or a long delay.
pub const QUEUE_LINE_MS: u16 = 25;
/// Cuts that must leave the queueing figure level, over this many reports, before it counts as the
/// path's own ([`Bitrate::over_baseline`]). Four cuts take almost half the bitrate away.
const FLAT_CUTS: u32 = 4;
const FLAT_REPORTS: usize = 10;
/// How far the two halves of those may differ. A real queue moves 25 ms in half a second when the
/// bitrate is only 5 % off what the link carries.
const FLAT_MS: u32 = 10;
/// More than this is a queue, whatever it does.
const FLAT_MOST_MS: u16 = 150;

/// The host's own part of the delay the client measures (capture to first packet): encoding and
/// waiting to send, above its smallest of the last 5-10 s. It comes off the client's queueing
/// figure, so a slow encoder isn't taken for a full network queue: a lower bitrate doesn't make
/// it faster, and only blurs the picture.
#[derive(Default)]
pub struct HostDelay {
    base: [Option<u64>; 2],
    bucket_at: u64,
    sum: u64,
    n: u64,
}

impl HostDelay {
    /// One frame: captured and sent at these host-clock times (µs).
    pub fn add(&mut self, capture_us: u64, sent_us: u64) {
        if capture_us == 0 || sent_us < capture_us {
            return;
        }
        let delay = sent_us - capture_us;
        if sent_us.saturating_sub(self.bucket_at) >= 5_000_000 {
            self.base = [self.base[1], None];
            self.bucket_at = sent_us;
        }
        self.base[1] = Some(self.base[1].map_or(delay, |b| b.min(delay)));
        let base = self.base.iter().flatten().copied().min().unwrap_or(delay);
        self.sum += delay - base;
        self.n += 1;
    }

    /// The average since the last call, ms (0 without frames).
    pub fn take_ms(&mut self) -> u16 {
        let ms = if self.n == 0 { 0 } else { self.sum / self.n / 1000 };
        (self.sum, self.n) = (0, 0);
        ms.min(u16::MAX as u64) as u16
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub kbps: u32,
    pub fec: u8,
    /// How many resolution notches below the requested size.
    pub notch: u8,
}

/// What this stream learns for the device's next one ([`crate::start_rate`]).
struct Learning {
    device: String,
    /// The path the stream is on, and since when.
    path: Option<(String, Duration)>,
    trial: Option<Duration>,
    /// After a failed trial: reports until then still show what it left queued and lost.
    settle: Option<Duration>,
    /// Packets since the last second began, and the most sent in one, kbps.
    second: (Duration, u32),
    peak: u32,
    /// The rate averaged over about ten seconds: a full link swings around what it carries.
    average: f64,
    last_congestion: Option<Duration>,
    learned: Duration,
}

pub struct Bitrate {
    t: Target,
    max: u32,
    max_notch: u8,
    /// Loss of the last three reports (100 ms each), newest last.
    loss: Vec<u16>,
    min_rtt: u16,
    /// The smallest round trip of the last 30 s bucket and of this one, and when this one began.
    rtt_buckets: ([u16; 2], Duration),
    /// The client is on another path since the last report; its round trips count again from then on.
    moved: bool,
    rtt_from: Duration,
    /// Smoothed RTT (EWMA, 1/8 per report), ms.
    srtt: f64,
    /// Consecutive reports with the smoothed RTT above the congestion line.
    high_rtt: u8,
    /// Consecutive reports with the client's frame queueing delay above [`QUEUE_LINE_MS`].
    high_queue: u8,
    /// The client measures queueing (a report showed some): congestion is judged by that alone. A
    /// relayed path's round trip swings by 70 ms with no queue at all, and judging by it cut a clean
    /// 200 ms path to the floor and two sizes down.
    measures_queue: bool,
    last_cut: Option<Duration>,
    good_since: Option<Duration>,
    floor_since: Option<Duration>,
    clean_since: Option<Duration>,
    /// The client sends packet counts: loss is judged over [`COUNTED_REPORTS`] by packets.
    counted: bool,
    /// Reports in a row without a single packet: nothing arrives, which looked like a clean link.
    empty: u8,
    /// (packets expected, packets lost) per report, newest last.
    window: std::collections::VecDeque<(u32, u32)>,
    /// This stream's place on the host's shared upload link ([`crate::uplink`]).
    share: crate::uplink::Share,
    /// When it was last told what this stream sends.
    shared_at: Option<Duration>,
    /// The client is outside the local network, so the stream uses the shared upload link.
    remote: bool,
    peer: Option<std::net::IpAddr>,
    learning: Option<Learning>,
    /// Packets cross a relay, which carries [`relay_kbps`] at most.
    relayed: bool,
    /// The last report showed queueing (a cut on loss alone leaves parity on top: the link isn't full).
    congested: bool,
    /// The last congestion cut, while parity counts inside the bitrate ([`TIGHT_FOR`]).
    tight: Option<Duration>,
    /// When frames waited for a resend recently ([`Bitrate::on_nack`]), newest last.
    nacked: std::collections::VecDeque<Duration>,
    last_nacked_frame: Option<u32>,
    /// The last time frames kept waiting on a far path (FEC raised or held).
    last_wait: Option<Duration>,
    /// FEC that resends asked for, kept apart from the loss-driven figure so a clean second
    /// doesn't take it away while frames still wait.
    repair_fec: u8,
    repair_changed: Option<Duration>,
    /// Bytes that may be sent again now ([`Bitrate::may_resend`]), and when that was worked out.
    resend_left: f64,
    resend_at: Duration,
    /// The client's queueing figure in the last [`FLAT_REPORTS`] reports, newest last.
    queues: std::collections::VecDeque<u16>,
    /// The part of that figure that cuts didn't change: a longer way or jitter, not a queue.
    queue_bias: u16,
    /// What was left of the last figure without that part.
    queueing_ms: u16,
    /// Cuts for queueing without a rise between them.
    series: Option<Series>,
    /// Since when loss has been heavy, and the cut that tests what it comes from.
    heavy_since: Option<Duration>,
    /// Over 10% was lost in the last second.
    lossy: bool,
    /// Packets last queued.
    queued_at: Option<Duration>,
    test: Option<Test>,
    test_after: Duration,
    /// A test found the link full: since when, and the bitrate before it.
    full: Option<(Duration, u32)>,
    /// Parity stays at [`FULL_FEC`] until then.
    little_fec: Duration,
    /// When a test last found the link full.
    found_full: Option<Duration>,
}

/// A cut made to see whether loss comes from a full link.
#[derive(Clone, Copy)]
struct Test {
    at: Duration,
    /// Before the cut: the bitrate, and the packets sent and lost in [`COUNTED_REPORTS`].
    kbps: u32,
    sent: u32,
    lost: u32,
    /// The reports since show the cut.
    shown: bool,
}

/// See [`Bitrate::over_baseline`].
#[derive(Clone, Copy)]
struct Series {
    since: Duration,
    /// The bitrate before the first cut.
    kbps: u32,
    cuts: u32,
    /// The highest queueing figure seen, and whether packets were lost: a queue that overflowed.
    peak: u16,
    lossy: bool,
}

impl Bitrate {
    /// `max_notch`: how many notches below the start height exist (see [notch_size]).
    pub fn new(max_kbps: u32, max_notch: u8) -> Self {
        let max = max_kbps.max(500);
        Bitrate {
            t: Target { kbps: max.min(START_KBPS), fec: 15, notch: 0 },
            max,
            max_notch,
            loss: Vec::new(),
            min_rtt: u16::MAX,
            rtt_buckets: ([u16::MAX; 2], Duration::ZERO),
            moved: false,
            rtt_from: Duration::ZERO,
            srtt: 0.0,
            high_rtt: 0,
            high_queue: 0,
            measures_queue: false,
            last_cut: None,
            good_since: None,
            floor_since: None,
            clean_since: None,
            counted: false,
            empty: 0,
            window: Default::default(),
            share: crate::uplink::Uplink::global().join(),
            shared_at: None,
            remote: false,
            peer: None,
            learning: None,
            relayed: false,
            congested: false,
            tight: None,
            nacked: Default::default(),
            last_nacked_frame: None,
            last_wait: None,
            repair_fec: 0,
            repair_changed: None,
            resend_left: 0.0,
            resend_at: Duration::ZERO,
            queues: Default::default(),
            queue_bias: 0,
            queueing_ms: 0,
            series: None,
            heavy_since: None,
            lossy: false,
            queued_at: None,
            test: None,
            test_after: Duration::ZERO,
            full: None,
            little_fec: Duration::ZERO,
            found_full: None,
        }
    }

    /// Starts at `kbps` instead of [START_KBPS] when that is higher (still under the cap). A
    /// full-colour stream starts at the rate it needs: climbing from 12 Mbps took longer than the
    /// 5 s the host waits before giving up on full colour (1440p at 60 fps: about 10 s).
    pub fn start_at(&mut self, kbps: u32) {
        self.t.kbps = self.t.kbps.max(kbps).min(self.max);
    }

    /// A new cap on a running stream (`stream.rate`). A lower one holds at once. A higher one is
    /// climbed to like any other, except that a stream the old cap held back goes straight up by
    /// half: the link had room for more than it was given.
    pub fn set_max(&mut self, max_kbps: u32) {
        let (old, max) = (self.max, max_kbps.max(500));
        self.max = max;
        if self.t.kbps >= old && max > old {
            self.t.kbps = (self.t.kbps.saturating_mul(3) / 2).min(max);
        }
        self.t.kbps = self.t.kbps.min(max);
    }

    /// Where the client is: a stream to an address outside the local network shares the host's
    /// upload link with the other remote streams ([`crate::uplink`]).
    pub fn set_peer(&mut self, peer: std::net::IpAddr) {
        self.remote = !crate::uplink::is_local(peer);
        self.moved |= self.peer.replace(peer).is_some_and(|before| before != peer);
    }

    /// Starts near the rate `device` settled at before on the same network, and learns this one.
    pub fn remember(&mut self, device: &str) {
        self.learning = Some(Learning {
            device: device.to_string(),
            path: None,
            trial: None,
            settle: None,
            second: Default::default(),
            peak: 0,
            average: 0.0,
            last_congestion: None,
            learned: Duration::ZERO,
        });
    }

    /// On a path that was used before: moves to 80 % of what it carried.
    fn start_near(&mut self, now: Duration) {
        let (Some(l), Some(peer)) = (self.learning.as_mut(), self.peer) else { return };
        let key = crate::start_rate::key(&l.device, peer, self.relayed);
        if l.path.as_ref().is_some_and(|(k, _)| *k == key) {
            return;
        }
        let known = crate::start_rate::get(&key);
        l.path = Some((key, now));
        (l.trial, l.second, l.peak, l.average, l.last_congestion) = (None, (now, 0), 0, 0.0, None);
        let Some(known) = known else { return };
        let to = (known.kbps / 10 * 8).clamp(FLOOR_KBPS.min(self.max), self.max);
        if to > self.t.kbps {
            self.t.kbps = to;
            l.trial = Some(now + TRIAL);
        } else if known.limited {
            self.t.kbps = to;
        }
    }

    /// After a report: ends a start that was too high, and learns what the path carries.
    /// `fec` is what the stream had before the report.
    fn learn(&mut self, now: Duration, loss_permille: u16, packets: u16, fec: u8) {
        let Some(l) = self.learning.as_mut() else { return };
        let Some((key, since)) = &l.path else { return };
        if self.congested {
            l.last_congestion = Some(now);
        }
        if let Some(until) = l.trial {
            if self.congested || self.last_cut == Some(now) || (loss_permille > 20 && packets >= 100) {
                crate::start_rate::forget(key);
                // What overflowed says nothing about 12 Mbps: judged afresh from there.
                (self.t.kbps, self.t.fec) = (START_KBPS.min(self.max), fec);
                (self.last_cut, self.good_since, self.congested, self.high_queue) = (Some(now), None, false, 0);
                l.settle = Some(now + SETTLE);
                self.window.clear();
                l.trial = None;
            } else if now >= until {
                l.trial = None;
            }
        }
        l.second.1 += packets as u32;
        let span = now.saturating_sub(l.second.0);
        if span >= Duration::from_secs(1) {
            l.peak = l.peak.max((l.second.1 as u64 * PACKET_BYTES * 8 / span.as_millis() as u64) as u32);
            l.second = (now, 0);
        }
        l.average = if l.average == 0.0 { self.t.kbps as f64 } else { l.average + (self.t.kbps as f64 - l.average) / 100.0 };
        if now.saturating_sub(*since) < LEARN_AFTER || now.saturating_sub(l.learned) < LEARN_EVERY || l.peak == 0 {
            return;
        }
        l.learned = now;
        if l.last_congestion.is_some_and(|t| now.saturating_sub(t) < LIMITED_FOR) {
            crate::start_rate::put(key, l.average as u32, true);
        } else {
            // A still picture sends little while its allowed rate climbs: only what was really
            // sent, and half again, counts as carried.
            let carried = self.t.kbps.min(l.peak / 2 * 3);
            if carried > START_KBPS {
                crate::start_rate::put(key, carried, false);
            }
        }
    }

    /// Whether packets to the client cross a relay: the bitrate then stays under [`relay_kbps`].
    pub fn set_relayed(&mut self, relayed: bool) {
        self.moved |= self.relayed != relayed && self.min_rtt != u16::MAX;
        self.relayed = relayed;
    }

    /// Another path (Wi-Fi to mobile, relay to direct): nothing measured on the old one says
    /// anything about it. The old smallest round trip stayed for good, so a stream that began on
    /// Wi-Fi never got a far path's parity, and one that left a far path took every swing for a queue.
    fn new_path(&mut self, now: Duration) {
        self.rtt_from = now + MOVED_FOR;
        (self.min_rtt, self.srtt, self.rtt_buckets) = (u16::MAX, 0.0, ([u16::MAX; 2], now));
        (self.high_rtt, self.high_queue, self.good_since) = (0, 0, None);
        self.loss.clear();
        self.window.clear();
        self.nacked.clear();
        self.queues.clear();
        (self.queue_bias, self.series) = (0, None);
        (self.heavy_since, self.test, self.test_after, self.full, self.queued_at, self.found_full) = (None, None, now, None, None, None);
    }

    /// The queueing figure without what no cut changes. The client measures delay against the
    /// smallest of the last minute, so a route that got 25 ms longer at the same address, or a
    /// path that always jitters that much, looked like a full queue: the bitrate went to the floor
    /// within seconds and stayed there. A real queue drains or grows while the bitrate is almost
    /// halved. One that stays level isn't ours: it becomes the new baseline and the bitrate returns.
    fn over_baseline(&mut self, now: Duration, queue_ms: u16, lossy: bool) -> u16 {
        self.queues.push_back(queue_ms);
        while self.queues.len() > FLAT_REPORTS {
            self.queues.pop_front();
        }
        if self.queues.len() >= FLAT_REPORTS / 2 {
            // The way got shorter again, or the client's own baseline caught up.
            let highest = self.queues.iter().rev().take(FLAT_REPORTS / 2).max().copied().unwrap_or(0);
            self.queue_bias = self.queue_bias.min(highest);
        }
        if let Some(s) = &mut self.series {
            s.peak = s.peak.max(queue_ms);
            s.lossy |= lossy;
            let s = *s;
            let half = |new: bool| self.queues.iter().skip(if new { FLAT_REPORTS / 2 } else { 0 }).take(FLAT_REPORTS / 2).map(|&q| q as u32).sum::<u32>();
            let (old, new) = (half(false), half(true));
            let flat = self.queues.len() == FLAT_REPORTS && old.abs_diff(new) <= FLAT_MS * FLAT_REPORTS as u32 / 2;
            let mean = (old + new) / FLAT_REPORTS as u32;
            if s.cuts >= FLAT_CUTS && now.saturating_sub(s.since) >= self.cut_every() * FLAT_CUTS && flat && !s.lossy && s.peak <= FLAT_MOST_MS && s.peak as u32 <= mean * 2 {
                self.queue_bias = self.queues.iter().min().copied().unwrap_or(0);
                self.t.kbps = self.t.kbps.max(s.kbps).min(self.max);
                (self.series, self.high_queue, self.tight) = (None, 0, None);
            }
        }
        self.queueing_ms = queue_ms.saturating_sub(self.queue_bias);
        self.queueing_ms
    }

    /// A cut for a full queue.
    fn queue_cut(&mut self, now: Duration, by: f64) {
        if self.high_queue >= 2 {
            let peak = self.queues.back().copied().unwrap_or(0);
            let s = self.series.get_or_insert(Series { since: now, kbps: self.t.kbps, cuts: 0, peak, lossy: false });
            s.cuts += 1;
        }
        self.cut(now, by);
    }

    fn on_rtt(&mut self, now: Duration, rtt_ms: u16) {
        if rtt_ms == 0 || now < self.rtt_from {
            return;
        }
        let (buckets, began) = &mut self.rtt_buckets;
        if now.saturating_sub(*began) >= RTT_BUCKET {
            (*buckets, *began) = ([buckets[1], u16::MAX], now);
        }
        buckets[1] = buckets[1].min(rtt_ms);
        self.min_rtt = buckets[0].min(buckets[1]);
        self.srtt = if self.srtt == 0.0 { rtt_ms as f64 } else { self.srtt + (rtt_ms as f64 - self.srtt) / 8.0 };
    }

    /// How long after a cut the reports show what it did.
    fn cut_every(&self) -> Duration {
        let rtt = if self.min_rtt == u16::MAX { 0 } else { self.min_rtt as u64 };
        (Duration::from_millis(rtt) + CUT_SETTLES).clamp(CUT_EVERY, CUT_EVERY_MOST)
    }

    /// The client is on this network or as good as: a big picture crosses in a moment.
    pub fn near(&self) -> bool {
        !self.relayed && self.min_rtt <= 5
    }

    /// What the encoder should run at. After a congestion cut the bitrate also covers the parity
    /// above [`BASE_FEC`], so the packets together stay at the rate the cut chose.
    pub fn target(&self) -> Target {
        let mut t = self.t;
        if self.tight.is_some() {
            t.kbps = self.without_parity(t.kbps).max(self.floor().min(t.kbps));
        }
        t
    }

    fn without_parity(&self, kbps: u32) -> u32 {
        (kbps as u64 * (100 + BASE_FEC) as u64 / (100 + (self.t.fec as u32).max(BASE_FEC)) as u64) as u32
    }

    fn floor(&self) -> u32 {
        FLOOR_KBPS.min(self.max)
    }

    /// The least FEC for this path. A packet that FEC can't rebuild is asked for again, and every
    /// frame behind it waits a whole round trip: nothing on a LAN, but 80-270 ms to a friend in
    /// another country (2026-12-15: 5-55 resends every 10 s on a 130 ms relay path, 31-58 of 60
    /// fps shown). Far paths therefore carry more parity, so a lost packet costs some bitrate
    /// instead of a visible hitch. Judged by the smallest round trip, so jitter doesn't move it.
    pub fn fec_floor(&self) -> u8 {
        fec_floor_for(self.min_rtt)
    }

    /// The client asked for packets of `frame_id` again. Frames that keep waiting for a resend on a
    /// far path raise FEC (applied at the next REPORT), so a lost packet is rebuilt on arrival
    /// instead of holding the picture a round trip. No delay is added.
    pub fn on_nack(&mut self, now: Duration, frame_id: u32) {
        if self.last_nacked_frame == Some(frame_id) {
            return; // a retry for the same frame
        }
        self.last_nacked_frame = Some(frame_id);
        self.nacked.push_back(now);
        while self.nacked.len() > 64 {
            self.nacked.pop_front();
        }
    }

    /// Packets queue, or so many are lost that a full link is the likely reason.
    fn may_be_full(&self) -> bool {
        self.congested || self.queueing_ms >= QUEUE_LINE_MS / 2 || self.heavy_since.is_some() || self.test.is_some() || self.full.is_some()
    }

    /// Whether `bytes` the client asked for again may go out now, within [`RESEND_SHARE`]. One request
    /// may go over what is left, so a large frame isn't refused for good.
    pub fn may_resend(&mut self, now: Duration, bytes: usize) -> bool {
        let share = if self.may_be_full() { RESEND_SHARE } else { RESEND_SHARE_FREE };
        let per_second = self.t.kbps as f64 * 125.0 * share;
        let most = per_second * RESEND_SAVED.as_secs_f64();
        self.resend_left = (self.resend_left + per_second * now.saturating_sub(self.resend_at).as_secs_f64()).min(most);
        self.resend_at = now;
        if self.resend_left <= 0.0 {
            return false;
        }
        self.resend_left = (self.resend_left - bytes as f64).max(-most);
        true
    }

    /// The FEC that recent resends call for (0: none), stepped as [`REPAIR_FRAMES`] describes.
    fn repair(&mut self, now: Duration) -> u8 {
        while self.nacked.front().is_some_and(|&t| now.saturating_sub(t) > REPAIR_WINDOW) {
            self.nacked.pop_front();
        }
        let far = self.min_rtt != u16::MAX && self.min_rtt >= REPAIR_MIN_RTT;
        let since = |every| self.repair_changed.is_none_or(|t| now.saturating_sub(t) >= every);
        if far && self.nacked.len() >= REPAIR_FRAMES {
            self.last_wait = Some(now);
            if since(REPAIR_STEP_EVERY) {
                let from = self.repair_fec.max(self.t.fec);
                // Straight to 20% on the first step: from there every frame also carries parity
                // for a burst (secpar_stream::frame::packetize).
                let to = from.saturating_add(5).max(20).min(REPAIR_MAX_FEC);
                if to != self.repair_fec {
                    self.repair_fec = to;
                    self.repair_changed = Some(now);
                }
            }
        } else if self.repair_fec > 0 && since(REPAIR_EASE_EVERY) {
            // Held REPAIR_HOLD after the last frame that waited, then eased off a step at a time.
            if self.last_wait.is_none_or(|t| now.saturating_sub(t) >= REPAIR_HOLD) {
                self.repair_fec = self.repair_fec.saturating_sub(5);
                self.repair_changed = Some(now);
            }
        }
        self.repair_fec
    }

    /// Feeds one REPORT (`now` is any monotonic time); returns the new target when it changed.
    pub fn on_report(&mut self, now: Duration, loss_permille: u16, rtt_ms: u16) -> Option<Target> {
        self.on_report_queue(now, loss_permille, rtt_ms, 0)
    }

    /// [`Bitrate::on_report`] with the client's frame queueing delay (ms; 0 from clients that
    /// don't measure it).
    pub fn on_report_queue(&mut self, now: Duration, loss_permille: u16, rtt_ms: u16, queue_ms: u16) -> Option<Target> {
        self.on_report_net(now, loss_permille, rtt_ms, queue_ms, 0)
    }

    /// [`Bitrate::on_report_queue`] with the host's own share of that delay ([`HostDelay`]) taken
    /// off the client's figure.
    pub fn on_report_net(&mut self, now: Duration, loss_permille: u16, rtt_ms: u16, queue_ms: u16, host_ms: u16) -> Option<Target> {
        self.on_report_counted(now, loss_permille, rtt_ms, queue_ms, host_ms, 0)
    }

    /// [`Bitrate::on_report_net`] with the number of packets the report covers (0: not sent).
    pub fn on_report_counted(&mut self, now: Duration, loss_permille: u16, rtt_ms: u16, queue_ms: u16, host_ms: u16, packets: u16) -> Option<Target> {
        let before = self.target();
        if std::mem::take(&mut self.moved) {
            self.new_path(now);
        }
        self.start_near(now);
        if self.learning.as_ref().and_then(|l| l.settle).is_some_and(|t| now < t) {
            let t = self.target();
            return (t != before).then_some(t);
        }
        let (had, had_fec) = (self.t.kbps, self.t.fec);
        self.own_report(now, loss_permille, rtt_ms, queue_ms, host_ms, packets);
        self.learn(now, loss_permille, packets, had_fec);
        // A cut this report is congestion on this stream's path; with other remote streams
        // running, the upload link they share takes it into account.
        let cut = self.last_cut == Some(now) && self.t.kbps < had;
        if cut && self.congested {
            self.tight = Some(now);
        } else if self.tight.is_some_and(|t| now.saturating_sub(t) >= TIGHT_FOR) {
            // The video keeps its rate and climbs from there; nothing jumps.
            self.t.kbps = self.target().kbps;
            self.tight = None;
        }
        // A cut that only tests where loss comes from says nothing yet.
        let tested = self.test.is_some_and(|t| t.at == now);
        let strained = self.may_be_full() || self.lossy;
        let since = now.saturating_sub(self.shared_at.replace(now).unwrap_or(now)).as_millis() as u64;
        // Hosts and clients of every version count packets of this size.
        let used = (packets > 0 && since > 0).then(|| (packets as u64 * PACKET_BYTES * 8 / since) as u32);
        let allowed = self.share.report(self.t.kbps, self.remote, cut && !tested, strained, used);
        if allowed < self.t.kbps {
            self.t.kbps = allowed;
            self.good_since = None;
        }
        if self.relayed {
            self.t.kbps = self.t.kbps.min(relay_kbps(self.t.fec));
        }
        let t = self.target();
        (t != before).then_some(t)
    }

    fn own_report(&mut self, now: Duration, loss_permille: u16, rtt_ms: u16, queue_ms: u16, host_ms: u16, packets: u16) {
        if packets > 0 {
            self.counted = true;
        }
        if self.counted {
            return self.on_counted(now, loss_permille, rtt_ms, queue_ms, host_ms, packets);
        }
        self.measures_queue |= queue_ms > 0;
        let queue_ms = self.over_baseline(now, queue_ms.saturating_sub(host_ms), self.loss.iter().any(|&l| l > 20));
        self.high_queue = if queue_ms >= QUEUE_LINE_MS { self.high_queue.saturating_add(1) } else { 0 };
        self.on_rtt(now, rtt_ms);
        self.loss.push(loss_permille);
        if self.loss.len() > 3 {
            self.loss.remove(0);
        }
        let avg_loss = self.loss.iter().map(|&l| l as u32).sum::<u32>() / self.loss.len() as u32;
        // Queueing, not jitter: the smoothed RTT stays above the line for 300 ms. The line scales with
        // the path (a 50 ms relay path jitters more than a 3 ms LAN).
        let line = self.min_rtt as f64 + 30f64.max(self.min_rtt as f64 / 2.0);
        self.high_rtt = if self.min_rtt != u16::MAX && self.srtt > line { self.high_rtt.saturating_add(1) } else { 0 };
        let congested = (self.high_rtt >= 3 && !self.measures_queue) || self.high_queue >= 2;
        self.congested = congested;
        let can_cut = self.last_cut.is_none_or(|t| now.saturating_sub(t) >= self.cut_every());

        if self.loss.len() == 3 && avg_loss > 20 && can_cut {
            let fec = if avg_loss > 100 { 50 } else { 25 };
            if congested || self.t.kbps > LOSS_CUT_ABOVE {
                let floor = if congested { self.floor() } else { LOSS_CUT_ABOVE.min(self.max) };
                self.cut(now, 0.75);
                self.t.kbps = self.t.kbps.max(floor);
            } else {
                self.loss.clear(); // judged: random loss, answered with FEC
            }
            self.t.fec = self.t.fec.max(fec);
        } else if congested && can_cut {
            self.queue_cut(now, 0.85);
        } else if loss_permille < 5 && !congested && queue_ms < QUEUE_LINE_MS {
            let since = *self.good_since.get_or_insert(now);
            if now.saturating_sub(since) >= RAISE_AFTER {
                self.t.kbps = ((self.t.kbps as f64 * 1.10) as u32).min(self.max);
                self.series = None;
                self.t.fec = self.t.fec.saturating_sub(5).max(5);
                self.good_since = Some(now);
            }
        } else {
            self.good_since = None;
        }

        if self.t.kbps <= self.floor() && congested {
            // still queueing at the floor: fewer pixels is the only lever left
            let since = *self.floor_since.get_or_insert(now);
            if now.saturating_sub(since) >= STEP_DOWN_AFTER && self.t.notch < self.max_notch {
                self.t.notch += 1;
                self.floor_since = Some(now);
            }
        } else if self.t.kbps > self.floor() {
            self.floor_since = None;
            // recovered: clean for a while with at least 3x the floor -> a notch back up
            if loss_permille < 5 && !congested {
                let since = *self.clean_since.get_or_insert(now);
                if self.t.notch > 0 && self.t.kbps >= 3 * self.floor() && now.saturating_sub(since) >= STEP_UP_AFTER {
                    self.t.notch -= 1;
                    self.clean_since = Some(now);
                }
            } else {
                self.clean_since = None;
            }
        }
        let repair = self.repair(now);
        self.t.fec = self.t.fec.max(self.fec_floor()).max(repair);
    }

    /// Queueing and RTT as in [`Bitrate::on_report_net`]; loss by packets over about a second.
    fn on_counted(&mut self, now: Duration, loss_permille: u16, rtt_ms: u16, queue_ms: u16, host_ms: u16, packets: u16) {
        self.measures_queue |= queue_ms > 0;
        let (expected, lost) = self.window.iter().fold((0, 0), |(e, l), &(pe, pl)| (e + pe, l + pl));
        let queue_ms = self.over_baseline(now, queue_ms.saturating_sub(host_ms), lost * 50 > expected);
        self.high_queue = if queue_ms >= QUEUE_LINE_MS { self.high_queue.saturating_add(1) } else { 0 };
        self.on_rtt(now, rtt_ms);
        // A still picture without sound sends one or two packets a second.
        self.empty = if packets == 0 { self.empty.saturating_add(1) } else { 0 };
        let expected = packets as u32;
        let lost = (expected * loss_permille.min(1000) as u32 + 500) / 1000;
        self.window.push_back((expected, lost));
        while self.window.len() > COUNTED_REPORTS {
            self.window.pop_front();
        }
        let (sum_expected, sum_lost) = self.window.iter().fold((0, 0), |(e, l), &(pe, pl)| (e + pe, l + pl));
        let judged = sum_expected >= COUNTED_MIN_PACKETS;
        let loss = if sum_expected == 0 { 0 } else { sum_lost * 1000 / sum_expected };
        let line = self.min_rtt as f64 + 30f64.max(self.min_rtt as f64 / 2.0);
        self.high_rtt = if self.min_rtt != u16::MAX && self.srtt > line { self.high_rtt.saturating_add(1) } else { 0 };
        let queueing = (self.high_rtt >= 3 && !self.measures_queue) || self.high_queue >= 2;
        let congested = queueing || self.full_unseen(now, judged.then_some(loss), sum_expected, sum_lost);
        if queueing {
            self.queued_at = Some(now);
            self.test = None; // no need to guess
        }
        self.congested = congested;
        let can_cut = self.last_cut.is_none_or(|t| now.saturating_sub(t) >= self.cut_every());
        // FEC follows the measured loss: about twice it, in 5% steps, 5-50%.
        let fec_for = |loss: u32| ((5 + loss / 5).div_ceil(5) * 5).clamp(5, 50) as u8;

        if judged && loss > 20 && congested && can_cut {
            self.cut(now, 0.75);
            self.window.clear();
            self.t.fec = self.t.fec.max(fec_for(loss));
        } else if judged && loss > SHORT_LOSS_CUT_PERMILLE && self.t.kbps > LOSS_CUT_ABOVE && can_cut {
            // Heavy loss without queueing: a gentler step, never below the loss-insensitive rate.
            self.cut(now, 0.85);
            self.t.kbps = self.t.kbps.max(LOSS_CUT_ABOVE.min(self.max));
            self.window.clear();
            self.t.fec = self.t.fec.max(fec_for(loss));
        } else if congested && can_cut {
            self.queue_cut(now, 0.85);
        } else {
            if judged && loss > 5 {
                self.t.fec = self.t.fec.max(fec_for(loss));
            }
            // Like WebRTC's loss controller: climb below [`CLIMB_BELOW_PERMILLE`], hold from there to the cut line.
            if self.empty > EMPTY_REPORTS || self.test.is_some() {
                self.good_since = None;
            } else if (!judged || loss < CLIMB_BELOW_PERMILLE) && !congested && queue_ms < QUEUE_LINE_MS {
                let since = *self.good_since.get_or_insert(now);
                if now.saturating_sub(since) >= RAISE_AFTER {
                    self.t.kbps = ((self.t.kbps as f64 * 1.10) as u32).min(self.max);
                    self.series = None;
                    self.t.fec = self.t.fec.saturating_sub(5).max(5);
                    self.good_since = Some(now);
                }
            } else if congested || loss > 20 {
                self.good_since = None;
            }
        }

        let clean = (!judged || loss < 20) && !congested;
        if self.t.kbps <= self.floor() && congested {
            let since = *self.floor_since.get_or_insert(now);
            if now.saturating_sub(since) >= STEP_DOWN_AFTER && self.t.notch < self.max_notch {
                self.t.notch += 1;
                self.floor_since = Some(now);
            }
        } else if self.t.kbps > self.floor() {
            self.floor_since = None;
            if clean {
                let since = *self.clean_since.get_or_insert(now);
                if self.t.notch > 0 && self.t.kbps >= 3 * self.floor() && now.saturating_sub(since) >= STEP_UP_AFTER {
                    self.t.notch -= 1;
                    self.clean_since = Some(now);
                }
            } else {
                self.clean_since = None;
            }
        }
        let repair = self.repair(now);
        self.t.fec = self.t.fec.max(self.fec_floor()).max(repair);
        let found = self.found_full.is_some_and(|t| now.saturating_sub(t) < FOUND_FOR);
        if congested && self.t.kbps <= self.floor() / 2 * 3 && (found || (judged && loss > FULL_UNTIL_PERMILLE)) {
            self.little_fec = now + TIGHT_FOR;
        }
        if now < self.little_fec {
            self.t.fec = self.t.fec.min(FULL_FEC);
        }
    }

    /// Whether heavy loss comes from a full link that shows no queueing. The client measures
    /// queueing against the smallest delay it has seen, and a stream that starts on a link too thin
    /// for it never sees an empty one: its figure stays near zero, the bitrate stopped at
    /// [`LOSS_CUT_ABOVE`] and no picture ever came. So a cut puts it to the test: a full link then
    /// delivers as much as before, while loss that has nothing to do with the bitrate takes the same
    /// part of less. `loss` is None while there are too few packets to judge it.
    fn full_unseen(&mut self, now: Duration, loss: Option<u32>, sent: u32, lost: u32) -> bool {
        let above = if self.queued_at.is_some_and(|t| now.saturating_sub(t) < QUEUED_FOR) { RANDOM_LOSS_CUT_PERMILLE } else { TEST_ABOVE_PERMILLE };
        let heavy = loss.is_some_and(|l| l > above);
        self.lossy = loss.map_or(self.lossy, |l| l > RANDOM_LOSS_CUT_PERMILLE);
        if heavy {
            self.heavy_since.get_or_insert(now);
        } else if loss.is_some() {
            self.heavy_since = None;
        }
        if let Some((since, kbps)) = self.full {
            if loss.is_some_and(|l| l <= FULL_UNTIL_PERMILLE) {
                self.full = None;
            } else if now.saturating_sub(since) >= FULL_MOST {
                // Less didn't help: it was random after all.
                self.t.kbps = self.t.kbps.max(kbps);
                (self.full, self.tight, self.test_after) = (None, None, now + TEST_AGAIN);
            }
            return self.full.is_some() && loss.is_some();
        }
        let all = self.window.len() == COUNTED_REPORTS;
        match self.test {
            Some(t) if !t.shown => {
                if now.saturating_sub(t.at) >= self.cut_every() {
                    self.window.clear();
                    self.test = Some(Test { shown: true, ..t });
                }
            }
            Some(t) if all => {
                (self.test, self.heavy_since) = (None, None);
                // Half way between what random loss and a full link would deliver, for what was really
                // sent: a picture that moves more or less in the meantime proves nothing.
                let (before, after) = (t.sent - t.lost, sent - lost);
                let random = before as f64 * sent as f64 / t.sent as f64;
                if sent * 10 <= t.sent * 9 && after as f64 >= (before as f64 + random) / 2.0 {
                    self.full = Some((now, t.kbps));
                    self.found_full = Some(now);
                    return true;
                }
                self.t.kbps = self.t.kbps.max(t.kbps);
                self.test_after = now + TEST_AGAIN;
            }
            Some(_) => {}
            None => {
                let long = self.heavy_since.is_some_and(|t| now.saturating_sub(t) >= TEST_AFTER);
                if heavy && long && all && now >= self.test_after && self.t.kbps <= LOSS_CUT_ABOVE && self.t.kbps > self.floor() {
                    self.test = Some(Test { at: now, kbps: self.t.kbps, sent, lost, shown: false });
                    self.cut(now, TEST_CUT);
                }
            }
        }
        false
    }

    fn cut(&mut self, now: Duration, by: f64) {
        self.t.kbps = ((self.t.kbps as f64 * by) as u32).max(self.floor());
        self.last_cut = Some(now);
        self.good_since = None;
        self.loss.clear();
    }
}

impl Drop for Bitrate {
    fn drop(&mut self) {
        if self.learning.is_some() {
            crate::start_rate::save();
        }
    }
}

/// How far apart key frames asked for by a client go out. The client asks every 250 ms until one
/// arrives, so on a link with a long round trip several more went out before it could see the
/// first; each is many times a normal frame and filled the link further (25 in 10 s at a round
/// trip of half a second, 2026-12-24).
pub fn key_spacing(rtt_ms: u16) -> Duration {
    Duration::from_millis((rtt_ms as u64 * 5 / 4).clamp(250, 1_500))
}

/// [`Bitrate::fec_floor`] for a path whose smallest round trip is `min_rtt` ms.
pub fn fec_floor_for(min_rtt: u16) -> u8 {
    match min_rtt {
        u16::MAX => 5, // not measured yet
        r if r >= 80 => 15,
        r if r >= 40 => 10,
        _ => 5,
    }
}

/// Notches strictly below the start height.
pub fn notches_below(h: u32) -> Vec<u32> {
    NOTCHES.into_iter().filter(|&n| n < h).collect()
}

/// Stream size at `notch` for a stream that started at `w`×`h` (even dimensions, same aspect).
pub fn notch_size(w: u32, h: u32, notch: u8) -> (u32, u32) {
    match notch.checked_sub(1).and_then(|i| notches_below(h).get(i as usize).copied()) {
        None => (w, h),
        Some(nh) => (((w as u64 * nh as u64 / h as u64) as u32) & !1, nh),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_frames_wait_out_the_round_trip() {
        assert_eq!(key_spacing(0), Duration::from_millis(250));
        assert_eq!(key_spacing(30), Duration::from_millis(250));
        assert_eq!(key_spacing(500), Duration::from_millis(625));
        assert_eq!(key_spacing(u16::MAX), Duration::from_millis(1_500));
    }

    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    /// Reports of a minute, with no queueing in them; `lost` says how much of the kbps sent is lost (0-1).
    fn blind(b: &mut Bitrate, lost: impl Fn(u64, f64) -> f64) -> Vec<Target> {
        (1..=600u64)
            .map(|i| {
                let t = b.target();
                let sent = t.kbps as f64 * (100 + t.fec as u32) as f64 / 100.;
                b.on_report_counted(ms(i * 100), (lost(i, sent) * 1000.) as u16, 60, 0, 0, (sent * 100. / 8. / 1200.) as u16);
                b.target()
            })
            .collect()
    }

    #[test]
    fn a_link_that_was_full_from_the_start_is_found_by_its_loss() {
        for link in [4_000., 5_000., 6_500.] {
            let mut b = Bitrate::new(30_000, 0);
            let at = blind(&mut b, |_, sent| (1. - link / sent).max(0.));
            let over = at[100..].iter().filter(|t| t.kbps as f64 * (100. + t.fec as f64) / 100. > link * 1.2).count();
            assert!(over < 25, "{link}: {over} of 500 reports well above the link");
            assert!(at[100..].iter().all(|t| t.kbps > FLOOR_KBPS * 9 / 10));
        }
    }

    #[test]
    fn heavy_loss_that_no_bitrate_cures_costs_little() {
        for part in [0.12, 0.2] {
            let mut b = Bitrate::new(30_000, 0);
            let at = blind(&mut b, |_, _| part);
            let mean = at[100..].iter().map(|t| t.kbps as u64).sum::<u64>() / 500;
            assert!(mean > 5_600, "{part}: {mean}");
        }
        // Loss that only looked like a full link during the test: the bitrate comes back.
        let mut b = Bitrate::new(30_000, 0);
        let at = blind(&mut b, |i, sent| if i < 60 { (1. - 5_000. / sent).max(0.12) } else { 0.12 });
        assert!(at[60..100].iter().any(|t| t.kbps < 4_000), "taken for full");
        assert!(at[250].kbps >= 5_000, "{:?}", at[250]);
    }

    #[test]
    fn parity_leaves_a_full_thin_link_room() {
        let mut b = Bitrate::new(2_500, 0);
        for i in 1..=100u64 {
            b.on_report_counted(ms(i * 100), 80, 100, if i < 50 { 90 } else { 5 }, 0, 40);
            if (20..50).contains(&i) {
                assert!(b.target().fec <= FULL_FEC, "{:?}", b.target());
            }
        }
    }

    #[test]
    fn resends_stay_a_part_of_the_bitrate() {
        // 10 Mbps: 250 kB a second may go out again.
        let mut b = Bitrate::new(10_000, 0);
        let sent = |b: &mut Bitrate, from: u64, packets: usize| -> usize {
            (0..500).filter(|i| b.may_resend(ms(from + i * 10), packets * 1200)).count() * packets * 1200
        };
        // One packet in fifty lost: all of them go out again.
        assert_eq!(sent(&mut b, 1_000, 2), 500 * 2 * 1200);
        // Everything asked for again and again: half the bitrate, and a fifth once the link looks full.
        let flood = sent(&mut b, 6_000, 40);
        assert!((2_900_000..3_700_000).contains(&flood), "{flood} bytes in 5 s");
        b.heavy_since = Some(ms(11_000));
        let flood = sent(&mut b, 12_000, 40);
        assert!((1_100_000..1_600_000).contains(&flood), "{flood} bytes in 5 s");
        // A lost key frame larger than that goes out once the link has been quiet, and isn't paid off for long.
        assert!(b.may_resend(ms(18_000), 400_000));
        assert!(!b.may_resend(ms(18_100), 1_200));
        assert!(b.may_resend(ms(18_600), 1_200));
    }

    #[test]
    fn a_longer_way_is_not_a_full_queue() {
        let mut b = Bitrate::new(30_000, 3);
        b.start_at(30_000);
        let mut low = u32::MAX;
        for i in 1..=600u64 {
            // 40 ms longer from the third second on, for as long as the client remembers.
            let queue = if i > 30 { 40 + (i % 3) as u16 } else { 1 };
            b.on_report_counted(ms(i * 100), 0, 60, queue, 0, 200);
            low = low.min(b.target().kbps);
        }
        assert!(low >= 10_000, "{low}");
        assert_eq!((b.target().kbps, b.target().notch), (30_000, 0));
        // A queue on top of that still counts.
        for i in 601..=606u64 {
            b.on_report_counted(ms(i * 100), 0, 60, 90, 0, 200);
        }
        assert!(b.target().kbps < 30_000);
    }

    #[test]
    fn steady_jitter_keeps_its_bitrate() {
        let mut b = Bitrate::new(30_000, 3);
        b.start_at(30_000);
        let mut x = 7u32;
        let mut sum = 0u64;
        for i in 1..=600u64 {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            b.on_report_counted(ms(i * 100), 0, 60, 22 + (x >> 16) as u16 % 16, 0, 200);
            sum += b.target().kbps as u64;
        }
        assert!(sum / 600 > 24_000, "{}", sum / 600);
    }

    #[test]
    fn a_link_that_got_slower_is_still_followed_down() {
        // 30 Mbps sent into 8: the queue is what was sent and not yet carried.
        for (link, buffer_ms) in [(8_000f64, 2_000f64), (8_000., 150.), (15_000., 400.)] {
            let mut b = Bitrate::new(30_000, 0);
            b.start_at(30_000);
            let (mut queue, mut peak_late) = (0f64, 0f64);
            for i in 1..=300u64 {
                let sent = b.target().kbps as f64 * 1.05;
                let link = if i > 20 { link } else { 40_000. };
                let full = queue + (sent - link) * 100. / link;
                queue = full.clamp(0., buffer_ms);
                let loss = ((full - queue) / 100. * link / sent * 1000.).max(0.) as u16;
                b.on_report_counted(ms(i * 100), loss, 60 + queue as u16, queue as u16, 0, 200);
                if i > 100 {
                    peak_late = peak_late.max(queue);
                }
            }
            assert!(b.target().kbps as f64 <= link * 1.15, "{link}: {}", b.target().kbps);
            assert!(peak_late < 250., "{link}: {peak_late} ms of queue");
        }
    }

    #[test]
    fn a_stream_that_moves_from_wifi_to_mobile_gets_a_far_paths_parity() {
        let mut b = Bitrate::new(20_000, 0);
        b.set_peer("192.168.1.9".parse().unwrap());
        for i in 1..=50u64 {
            b.on_report_counted(ms(i * 100), 0, 3, 0, 0, 200);
        }
        assert_eq!(b.fec_floor(), 5);
        b.set_peer("203.0.113.9".parse().unwrap());
        // The first reports still carry the old round trip.
        for i in 51..=55u64 {
            b.on_report_counted(ms(i * 100), 0, 3, 0, 0, 200);
        }
        for i in 56..=80u64 {
            b.on_report_counted(ms(i * 100), 0, 95, 0, 0, 200);
        }
        assert_eq!((b.fec_floor(), b.target().fec), (15, 15));
        let kbps = b.target().kbps;
        for i in 81..=100u64 {
            b.on_nack(ms(i * 100), i as u32);
            b.on_report_counted(ms(i * 100), 0, 95, 0, 0, 200);
        }
        assert!(b.target().fec >= 20, "frames that wait raise it: {:?}", b.target());
        assert!(b.target().kbps >= kbps, "a longer round trip alone is no queue");
        // And home again: the near path's figure within a second.
        b.set_peer("192.168.1.9".parse().unwrap());
        for i in 101..=130u64 {
            b.on_report_counted(ms(i * 100), 0, 3, 0, 0, 200);
        }
        assert_eq!(b.fec_floor(), 5);
    }

    #[test]
    fn the_rate_doesnt_climb_while_nothing_arrives() {
        let mut b = Bitrate::new(50_000, 0);
        for i in 1..=30u64 {
            b.on_report_counted(ms(i * 100), 0, 40, 1, 0, 150);
        }
        let had = b.target().kbps;
        for i in 31..=100u64 {
            b.on_report_counted(ms(i * 100), 0, 40, 0, 0, 0);
        }
        assert!(b.target().kbps <= had * 11 / 10, "{had} then {:?}", b.target());
        // A still picture sends a packet now and then: that is a working path.
        for i in 101..=200u64 {
            b.on_report_counted(ms(i * 100), 0, 40, 0, 0, (i % 5 == 0) as u16);
        }
        assert!(b.target().kbps > had * 3 / 2);
    }

    #[test]
    fn a_path_that_got_longer_is_measured_again() {
        let mut b = Bitrate::new(20_000, 0);
        for i in 1..=1000u64 {
            b.on_report_counted(ms(i * 100), 0, if i < 100 { 10 } else { 90 }, 1, 0, 200);
        }
        assert_eq!(b.fec_floor(), 15);
    }

    #[test]
    fn one_full_queue_on_a_far_path_is_one_cut() {
        // The queue still shows in the reports for the 400 ms the first cut needs to arrive.
        let after = |rtt: u16| {
            let mut b = Bitrate::new(20_000, 0);
            b.start_at(20_000);
            for i in 1..=20u64 {
                b.on_report_counted(ms(i * 100), 0, rtt, 1, 0, 200);
            }
            for i in 21..=26u64 {
                b.on_report_counted(ms(i * 100), 0, rtt, 60, 0, 200);
            }
            b.t.kbps
        };
        assert_eq!(after(400), 17_000);
        assert!(after(20) < 15_000, "a near path has shown it by then");
    }

    #[test]
    fn a_relayed_stream_stays_under_the_relays_packet_limit() {
        let mut b = Bitrate::new(80_000, 0);
        b.set_relayed(true);
        for i in 1..=600u64 {
            b.on_report_counted(ms(i * 100), 0, 40, 0, 0, 200);
        }
        assert_eq!(b.target().kbps, relay_kbps(b.target().fec));
        assert!((20_000..24_000).contains(&b.target().kbps), "{:?}", b.target());
        // The packets the host really makes, at every parity and frame rate.
        for fec in (5..=50u8).step_by(5) {
            for fps in [30u64, 60, 120] {
                let frame = relay_kbps(fec) as u64 * 1000 / 8 / fps;
                let data = (frame + 16).div_ceil(PACKET_BYTES);
                let parity = (data / 64) * (64 * fec as u64).div_ceil(100) + (data % 64 * fec as u64).div_ceil(100);
                let pps = (data + parity) * fps;
                assert!(pps + 100 <= secpar_network::link::RELAY_PPS, "fec {fec} fps {fps}: {pps} packets a second and 100 of sound");
            }
        }
        b.set_relayed(false);
        for i in 601..=900u64 {
            b.on_report_counted(ms(i * 100), 0, 40, 0, 0, 200);
        }
        assert_eq!(b.target().kbps, 80_000, "a direct path climbs past it");
    }

    /// A minute at 60 fps through a link of `kbps` with room for `queue_ms` of packets and random
    /// loss. Returns (frames parity could not complete, average video kbps).
    fn drive(kbps: f64, queue_ms: f64, loss: f64, tight: bool, seed: u32) -> (u32, u32) {
        drive_for(Bitrate::new(36_000, 0), 60, kbps, queue_ms, loss, tight, seed)
    }

    fn drive_for(mut b: Bitrate, seconds: u64, kbps: f64, queue_ms: f64, loss: f64, tight: bool, seed: u32) -> (u32, u32) {
        let mut seed = 0x2545_F491u32 ^ (seed * 7919);
        let mut random = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as f64 / u32::MAX as f64
        };
        let per_packet = 1200.0 * 8.0 / kbps; // ms on the wire
        let (mut queue, mut broken, mut sum) = (0.0f64, 0, 0u64);
        let mut again = 0;
        let (mut sent, mut lost, mut waited, mut frames) = (0u32, 0u32, 0.0f64, 0u32);
        for f in 0..seconds * 60 {
            if !tight {
                b.tight = None;
            }
            let t = b.target();
            let data = (t.kbps as u64 * 1000 / 8 / 60).div_ceil(PACKET_BYTES) as u32;
            let parity = (data * t.fec as u32).div_ceil(100).max(1);
            let mut gone = 0;
            for _ in 0..data + parity + std::mem::take(&mut again) {
                if queue + per_packet > queue_ms || random() < loss {
                    gone += 1;
                } else {
                    queue += per_packet;
                }
            }
            if gone > parity { again = gone; }
            (sent, lost, waited, frames) = (sent + data + parity, lost + gone, waited + queue, frames + 1);
            broken += (gone > parity) as u32;
            sum += t.kbps as u64;
            queue = (queue - 1000.0 / 60.0).max(0.0);
            if f % 6 == 5 {
                let delay = (waited / frames as f64) as u16;
                b.on_report_counted(ms(f * 1000 / 60), (lost * 1000 / sent.max(1)) as u16, 30 + delay, delay, 0, sent as u16);
                (sent, lost, waited, frames) = (0, 0, 0.0, 0);
            }
        }
        (broken, (sum / (seconds * 60)) as u32)
    }

    #[test]
    fn parity_counts_inside_the_bitrate_after_a_congestion_cut() {
        let runs = |kbps, tight| (0..5).map(|n| drive(kbps, 40.0, 0.02, tight, n)).fold((0, 0), |a, r| (a.0 + r.0, a.1 + r.1));
        let (old, new) = (runs(8_000.0, false), runs(8_000.0, true));
        assert!(new.0 * 5 < old.0 * 4 && new.1 >= old.1, "a slow full link: {old:?} then {new:?}");
        // Loss without queueing isn't a full link: the video keeps its whole bitrate.
        let mut b = Bitrate::new(20_000, 0);
        for i in 1..=100u64 {
            b.on_report_counted(ms(i * 100), 80, 40, 1, 0, 200);
        }
        assert_eq!(b.target().kbps, START_KBPS);
        assert!(b.target().fec >= 20);
    }

    // Local addresses here: remote streams share the host's upload link, also between tests.
    #[test]
    fn a_device_starts_near_what_its_network_carried() {
        let stream = |seconds, kbps, device| {
            let mut b = Bitrate::new(50_000, 0);
            b.set_peer("192.168.77.4".parse().unwrap());
            b.remember(device);
            drive_for(b, seconds, kbps, 60.0, 0.0, true, 1)
        };
        let key = crate::start_rate::key("near-test", "192.168.77.4".parse().unwrap(), false);
        let first = stream(5, 40_000.0, "near-test").1;
        assert!(crate::start_rate::get(&key).is_none(), "five seconds teach nothing");
        stream(40, 40_000.0, "near-test");
        let known = crate::start_rate::get(&key).unwrap();
        assert!((25_000..=42_000).contains(&known.kbps), "{known:?}");
        let (broken, second) = stream(5, 40_000.0, "near-test");
        assert!(second > first * 3 / 2 && broken == 0, "first {first}, then {second} with {broken} broken");
        // The network got slower: the trial ends at once and the next stream starts as a new one.
        let (_, slow) = stream(5, 18_000.0, "near-test");
        let (_, new) = stream(5, 18_000.0, "never-seen");
        assert!(crate::start_rate::get(&key).is_none());
        assert!(slow * 10 > new * 8, "{slow} against {new}");
        // One that never carried 12 Mbps starts below it.
        stream(40, 6_000.0, "slow-test");
        let key = crate::start_rate::key("slow-test", "192.168.77.4".parse().unwrap(), false);
        let known = crate::start_rate::get(&key).unwrap();
        assert!(known.limited && known.kbps < 8_000, "{known:?}");
        let (again, fresh) = (stream(5, 6_000.0, "slow-test").0, stream(5, 6_000.0, "never-seen").0);
        assert!(again < fresh, "{again} broken frames against {fresh}");
    }

    #[test]
    fn a_still_picture_teaches_nothing() {
        let mut b = Bitrate::new(50_000, 0);
        b.set_peer("192.168.77.4".parse().unwrap());
        b.remember("still-test");
        for i in 1..=300u64 {
            b.on_report_counted(ms(i * 100), 0, 5, 0, 0, 10);
        }
        assert!(b.target().kbps > 30_000);
        assert!(crate::start_rate::get(&crate::start_rate::key("still-test", "192.168.77.4".parse().unwrap(), false)).is_none());
    }

    #[test]
    fn far_paths_keep_more_fec_than_near_ones() {
        assert_eq!(fec_floor_for(u16::MAX), 5);
        assert_eq!(fec_floor_for(3), 5);
        assert_eq!(fec_floor_for(45), 10);
        assert_eq!(fec_floor_for(130), 15);
        for (rtt, floor) in [(3u16, 5u8), (130, 15)] {
            let mut b = Bitrate::new(20_000, 0);
            for i in 0..200u64 {
                b.on_report_counted(ms(i * 100), 0, rtt, 0, 0, 120);
            }
            assert_eq!(b.target().fec, floor, "{rtt} ms path settles at {floor}% FEC");
        }
    }

    /// A full-colour stream at 1440p and 60 fps with Automatic bitrate (35.6 Mbps cap) on a clean
    /// link: from 12 Mbps it fell below the 31 Mbps full colour needs for the host's whole 5 s
    /// wait, so every such stream went to 4:2:0. Starting at what it needs keeps it.
    #[test]
    fn full_colour_starts_at_the_rate_it_needs() {
        assert_eq!(full_colour_kbps((1920, 1080), 60), 17419);
        assert!(full_colour_fits(17419, (1920, 1080), 60) && !full_colour_fits(17418, (1920, 1080), 60));
        let need = full_colour_kbps((2560, 1440), 60);
        let mut b = Bitrate::new(35556, 0);
        assert!(!full_colour_fits(b.target().kbps, (2560, 1440), 60));
        b.start_at(need);
        assert_eq!(b.target().kbps, need);
        for i in 1..=50u64 {
            b.on_report_counted(Duration::from_millis(i * 100), 0, 2, 0, 0, 300);
            assert!(full_colour_fits(b.target().kbps, (2560, 1440), 60), "{} kbps at {} ms", b.target().kbps, i * 100);
        }
        // Never above the client's cap, never below the usual start.
        let mut small = Bitrate::new(20000, 0);
        small.start_at(90000);
        assert_eq!(small.target().kbps, 20000);
        small.start_at(1000);
        assert_eq!(small.target().kbps, 20000);
    }

    #[test]
    fn full_colour_is_decided_for_each_viewer() {
        let hd = (1920, 1080);
        assert_eq!(full_colour_for(false, 50_000, hd, 60, false), (false, None));
        assert_eq!(full_colour_for(true, 50_000, hd, 60, false), (true, None));
        assert_eq!(full_colour_for(true, 10_000, hd, 60, false), (false, Some("bitrate")));
        assert_eq!(full_colour_for(true, 200_000, (3840, 2160), 60, false), (false, Some("size")));
        assert_eq!(full_colour_for(true, 50_000, hd, 60, true), (false, Some("encoder")));
    }

    #[test]
    fn a_new_cap_holds_at_once_and_a_higher_one_is_climbed_to() {
        let mut b = Bitrate::new(10_000, 0);
        assert_eq!(b.target().kbps, 10_000, "held back by the cap");
        b.set_max(40_000);
        assert_eq!(b.target().kbps, 15_000, "half as much again at once, the rest by climbing");
        for i in 0..400 {
            b.on_report(Duration::from_millis(100 * i), 0, 5);
        }
        assert_eq!(b.target().kbps, 40_000);
        b.set_max(6_000);
        assert_eq!(b.target().kbps, 6_000);
        // A stream its link holds back, not the cap, stays where it is.
        let mut slow = Bitrate::new(50_000, 0);
        slow.set_max(80_000);
        assert_eq!(slow.target().kbps, START_KBPS);
    }

    #[test]
    fn starts_below_the_cap() {
        assert_eq!(Bitrate::new(50000, 3).target().kbps, START_KBPS);
        assert_eq!(Bitrate::new(8000, 3).target().kbps, 8000);
    }

    #[test]
    fn loss_over_300ms_cuts_by_quarter_and_raises_fec() {
        let mut b = Bitrate::new(START_KBPS, 3);
        assert_eq!(b.on_report(ms(100), 30, 10), None, "one report is not 300 ms");
        assert_eq!(b.on_report(ms(200), 30, 10), None);
        assert_eq!(b.on_report(ms(300), 30, 10), Some(Target { kbps: 9000, fec: 25, notch: 0 }));
        // the window restarts after a cut
        assert_eq!(b.on_report(ms(400), 30, 10), None);
    }

    #[test]
    fn stable_for_1s_raises_by_10_percent_up_to_max() {
        let mut b = Bitrate::new(20000, 3);
        for i in 1..=3 {
            b.on_report(ms(i * 100), 30, 10);
        }
        assert_eq!(b.target().kbps, 9000);
        let mut t = 400;
        while b.target().kbps == 9000 {
            b.on_report(ms(t), 0, 10);
            t += 100;
        }
        assert_eq!(b.target(), Target { kbps: 9900, fec: 20, notch: 0 });
        assert!(t - 400 >= 1000, "raised after {} ms", t - 400);
        for _ in 0..1000 {
            b.on_report(ms(t), 0, 10);
            t += 100;
        }
        assert_eq!(b.target().kbps, 20000, "never above maxKbps");
        assert_eq!(b.target().fec, 5);
    }

    #[test]
    fn sustained_rtt_rise_is_congestion() {
        let mut b = Bitrate::new(20000, 3);
        b.on_report(ms(100), 0, 10);
        let mut t = 100;
        let mut cut_at = None;
        while cut_at.is_none() && t < 3000 {
            t += 100;
            if b.on_report(ms(t), 0, 200).is_some() {
                cut_at = Some(t);
            }
        }
        assert_eq!(b.target().kbps, 10200 * 105 / 115, "15% parity counts inside the cut rate");
        assert!(cut_at.unwrap() >= 400, "needs the smoothed RTT high for 300 ms");
    }

    #[test]
    fn frame_queueing_cuts_before_rtt_or_loss_do() {
        let mut b = Bitrate::new(20000, 3);
        let mut t = 0;
        for _ in 0..30 {
            t += 100;
            b.on_report_queue(ms(t), 0, 10, 2);
        }
        let start = b.target().kbps;
        assert_eq!(b.on_report_queue(ms(t + 100), 0, 10, 40), None, "one report is a spike");
        let cut = b.on_report_queue(ms(t + 200), 0, 10, 40).expect("two reports of queueing cut");
        assert!(cut.kbps < start && cut.kbps >= start * 8 / 10, "{} from {start}", cut.kbps);
        assert_eq!(b.on_report_queue(ms(t + 300), 0, 10, 40), None, "cuts are spaced");
        // single spikes between clean reports never cut; they only hold the rate where it is
        let mut c = Bitrate::new(20000, 3);
        for i in 1..=40u64 {
            c.on_report_queue(ms(i * 100), 0, 10, if i % 2 == 0 { 40 } else { 3 });
        }
        assert_eq!(c.target().kbps, START_KBPS);
    }

    #[test]
    fn a_swinging_relay_round_trip_without_queueing_is_not_congestion() {
        // 150-220 ms through a relay, the client's queueing a few ms: the rate keeps rising.
        let mut b = Bitrate::new(20000, 3);
        for i in 1..=100u64 {
            let rtt = if i % 10 < 5 { 150 } else { 220 };
            b.on_report_queue(ms(i * 100), 0, rtt, 1 + (i % 3) as u16 * 4);
        }
        assert_eq!(b.target().notch, 0);
        assert!(b.target().kbps > START_KBPS, "{}", b.target().kbps);
        // A real queue on that path still cuts.
        let before = b.target().kbps;
        b.on_report_queue(ms(10_100), 0, 220, 60);
        b.on_report_queue(ms(10_200), 0, 220, 60);
        assert!(b.target().kbps < before);
    }

    #[test]
    fn a_slow_encoder_is_not_a_network_queue() {
        // The client sees 35 ms of extra delay, 33 of them spent encoding on the host.
        let mut b = Bitrate::new(20000, 3);
        for i in 1..=50u64 {
            b.on_report_net(ms(i * 100), 0, 120, 35, 33);
        }
        assert_eq!(b.target().notch, 0);
        assert!(b.target().kbps >= START_KBPS, "{}", b.target().kbps);
        // A queue on the path itself still cuts.
        let before = b.target().kbps;
        b.on_report_net(ms(5100), 0, 120, 70, 10);
        b.on_report_net(ms(5200), 0, 120, 70, 10);
        assert!(b.target().kbps < before);
        // The host's share is measured against its own usual delay.
        let mut d = HostDelay::default();
        for i in 0..10u64 {
            d.add(i * 16_000, i * 16_000 + 12_000);
        }
        d.add(200_000, 245_000);
        assert_eq!(d.take_ms(), 3, "one frame 33 ms late among eleven");
        assert_eq!(d.take_ms(), 0);
    }

    #[test]
    fn mobile_jitter_is_not_congestion() {
        // a 50 ms relay path with spikes to 110 ms every few reports
        let mut b = Bitrate::new(20000, 3);
        for i in 1..=200u64 {
            let rtt = if i % 4 == 0 { 110 } else { 50 };
            b.on_report(ms(i * 100), 0, rtt);
        }
        assert_eq!(b.target().kbps, 20000, "climbs to the cap despite the spikes");
        assert_eq!(b.target().notch, 0);
    }

    #[test]
    fn clean_at_the_floor_climbs_instead_of_stepping_down() {
        let mut b = Bitrate::new(START_KBPS, 3);
        b.on_report(ms(100), 0, 10);
        let mut t = 100;
        while b.target().kbps > FLOOR_KBPS {
            t += 100;
            b.on_report(ms(t), 100, 300);
        }
        // queueing gone: the smoothed RTT needs a few reports to settle back
        for _ in 0..30 {
            t += 100;
            b.on_report(ms(t), 0, 10);
        }
        for _ in 0..50 {
            t += 100;
            b.on_report(ms(t), 0, 10);
        }
        assert_eq!(b.target().notch, 0);
        assert!(b.target().kbps > FLOOR_KBPS);
        assert!(full_colour_fits(18_000, (1920, 1080), 60) && !full_colour_fits(10_000, (1920, 1080), 60));
    }

    #[test]
    fn resolution_steps_back_up_after_recovery() {
        let mut b = Bitrate::new(20000, 3);
        b.on_report(ms(100), 0, 10);
        let mut t = 100;
        while b.target().notch == 0 {
            t += 100;
            b.on_report(ms(t), 100, 300);
        }
        assert_eq!(b.target().notch, 1);
        let (clean, mut steps) = (t, 0);
        while b.target().notch > 0 && steps < 2000 {
            t += 100;
            steps += 1;
            b.on_report(ms(t), 0, 10);
        }
        assert_eq!(b.target().notch, 0, "back to full size once clean");
        assert!(t - clean >= 30_000, "not before half a minute clean: {}", t - clean);
    }

    #[test]
    fn queueing_at_the_floor_steps_down_after_6s() {
        let mut b = Bitrate::new(4000, 3);
        b.on_report(ms(100), 0, 10);
        let mut t = 100;
        while b.target().kbps > FLOOR_KBPS {
            t += 100;
            b.on_report(ms(t), 100, 300);
        }
        let at_floor = t;
        while b.target().notch == 0 {
            t += 100;
            b.on_report(ms(t), 100, 300);
        }
        assert_eq!(t - at_floor, 6000);
        assert_eq!(b.target().kbps, FLOOR_KBPS);
        for _ in 0..200 {
            t += 100;
            b.on_report(ms(t), 100, 300);
        }
        assert_eq!(b.target().notch, 3, "stops at the last notch");
    }

    #[test]
    fn random_loss_raises_fec_and_keeps_the_picture() {
        // 10% loss on a radio path, no queueing: cut to the loss-insensitive rate, then hold with FEC
        let mut b = Bitrate::new(START_KBPS, 3);
        for i in 1..=300u64 {
            b.on_report(ms(i * 100), 100, 30);
        }
        assert_eq!(b.target().kbps, LOSS_CUT_ABOVE);
        assert_eq!(b.target().fec, 25);
        assert_eq!(b.target().notch, 0);
        for i in 301..=400u64 {
            b.on_report(ms(i * 100), 200, 30);
        }
        assert_eq!(b.target().fec, 50);
        assert_eq!(b.target().notch, 0);
    }

    #[test]
    fn one_lost_packet_on_a_still_screen_is_not_a_cut() {
        // A still desktop: 8 packets per report, one of them lost every second report.
        let mut b = Bitrate::new(15_000, 3);
        let mut t = 0;
        for i in 0..600u64 {
            t += 100;
            let loss = if i % 2 == 0 { 125 } else { 0 };
            b.on_report_counted(ms(t), loss, 4, 0, 0, 8);
        }
        assert_eq!(b.target().kbps, 15_000, "climbs to the cap and stays");
        // A busy screen: 120 packets per report, 1-2 lost per second (0.15%): no cut, light FEC.
        for i in 0..600u64 {
            t += 100;
            let loss = if i % 5 == 0 { 8 } else { 0 };
            b.on_report_counted(ms(t), loss, 4, 0, 0, 120);
        }
        assert_eq!(b.target().kbps, 15_000);
        assert!(b.target().fec <= 10, "fec {}", b.target().fec);
    }

    #[test]
    fn counted_radio_loss_answers_with_fec_and_heavy_loss_still_steps_down() {
        let mut b = Bitrate::new(20_000, 3);
        let mut t = 0;
        for _ in 0..300 {
            t += 100;
            b.on_report_counted(ms(t), 50, 4, 0, 0, 120);
        }
        assert_eq!(b.target().kbps, START_KBPS, "5% radio loss alone neither cuts nor climbs");
        assert!(b.target().fec >= 15, "fec {}", b.target().fec);
        for _ in 0..300 {
            t += 100;
            b.on_report_counted(ms(t), 200, 4, 0, 0, 120);
        }
        assert_eq!(b.target().kbps, LOSS_CUT_ABOVE);
        assert_eq!(b.target().fec, 45, "about twice the loss");
        // Queueing with loss still cuts hard, to the floor if it lasts.
        for _ in 0..300 {
            t += 100;
            b.on_report_counted(ms(t), 50, 4, 60, 0, 120);
        }
        assert_eq!(b.target().kbps, FLOOR_KBPS);
    }

    /// Frames that wait for resends on a far path raise FEC and keep it while they keep waiting,
    /// even though the packet loss alone stays under the line that moves FEC (2026-12-19, 72 ms).
    #[test]
    fn resends_on_a_far_path_raise_fec() {
        let run = |rtt: u16| {
            let mut b = Bitrate::new(30_000, 0);
            let (mut t, mut frame) = (0u64, 0u32);
            let mut peak = 0;
            for i in 0..300 {
                t += 100;
                // About 1 frame in 15 waits: 4 a second at 60 fps.
                if i % 10 < 4 {
                    frame += 15;
                    b.on_nack(ms(t), frame);
                    b.on_nack(ms(t), frame); // a retry doesn't count twice
                }
                b.on_report_counted(ms(t), 3, rtt, 0, 0, 300);
                peak = peak.max(b.target().fec);
            }
            (peak, b.target().fec, b)
        };
        let (peak, now, _) = run(4);
        assert_eq!((peak, now), (15, 5), "a LAN resend costs less than a frame: FEC only falls from its start");
        let (_, now, mut b) = run(72);
        assert_eq!(now, REPAIR_MAX_FEC, "raised while frames keep waiting");
        // Quiet: held for a while, then eased back to the floor.
        let mut t = 30_000;
        for _ in 0..100 {
            t += 100;
            b.on_report_counted(ms(t), 0, 72, 0, 0, 300);
        }
        assert_eq!(b.target().fec, REPAIR_MAX_FEC, "held after the last wait");
        for _ in 0..600 {
            t += 100;
            b.on_report_counted(ms(t), 0, 72, 0, 0, 300);
        }
        assert_eq!(b.target().fec, fec_floor_for(72));
    }

    #[test]
    fn notch_sizes() {
        assert_eq!(notch_size(1920, 1080, 0), (1920, 1080));
        assert_eq!(notch_size(1920, 1080, 1), (1600, 900));
        assert_eq!(notch_size(1920, 1080, 3), (960, 540));
        assert_eq!(notch_size(2560, 1440, 1), (1920, 1080));
        assert_eq!(notch_size(1280, 720, 1), (960, 540));
        assert_eq!(notches_below(720).len(), 1);
    }
}
