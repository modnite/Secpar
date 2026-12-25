//! What the decoder thread does about a decoder that fails or falls behind. Plain decisions, so they
//! are tested without the hardware.
use super::HevcFault;
use std::{collections::VecDeque, time::{Duration, Instant}};

/// What a VideoToolbox status means for the session.
#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reaction {
    /// Decoded.
    Fine,
    /// The frame builds on a lost one. The session is still good.
    Missing,
    /// Start a new session at the next key frame.
    Reopen,
}
/// The status of one decoded frame. A session that broke down (sleep, a graphics card gone) stays
/// broken, and the same parameter sets would never replace it.
#[cfg(any(target_os = "macos", test))]
pub fn after_decode(status: i32) -> Reaction {
    match status {
        0 => Reaction::Fine,
        -17694 => Reaction::Missing, // kVTVideoDecoderReferenceMissingErr, macOS 12
        _ => Reaction::Reopen,
    }
}
/// Whether a session that would not start is worth another try: invalid session, malfunction and
/// decoder not available now pass. An unknown format does not.
#[cfg(any(target_os = "macos", test))]
pub fn create_may_pass(status: i32) -> bool {
    matches!(status, -12903 | -12911 | -12913 | -17691)
}

/// HEVC is worth asking for only in hardware. macOS also decodes it on the processor, which old Macs
/// are too slow for, while their graphics decode H.264.
pub fn hevc_usable(in_hardware: bool, shows: impl FnOnce() -> bool) -> bool {
    in_hardware && shows()
}

/// Why HEVC was given up. Only a decoder that never worked is remembered as broken. `lost`: it is
/// away or busy, or has decoded enough to show that it can.
pub fn hevc_fault(slow: bool, lost: bool) -> HevcFault {
    if slow {
        HevcFault::Slow
    } else if lost {
        HevcFault::Lost
    } else {
        HevcFault::Broken
    }
}

/// Counts frames in a row that gave no picture. True at the fourth: ask for a key frame.
/// `healing`: the frame needs a lost one and is not shown anyway, so it says nothing.
pub fn gone_quiet(run: &mut u32, empty: bool, healing: bool) -> bool {
    if healing { return false; }
    *run = if empty { *run + 1 } else { 0 };
    let quiet = *run >= 4;
    if quiet { *run = 0; }
    quiet
}

/// A decoder a little too slow for the stream: every frame passes `DecodeBudget`'s limit, yet the
/// queue fills and is thrown away about once a second. Both signs are needed. A burst from the
/// network fills the queue too, but does not make decoding slow.
pub struct Overrun { frame: Duration, window: usize, times: VecDeque<Duration>, wipes: VecDeque<Instant> }
impl Overrun {
    const WIPES: usize = 3;
    const WITHIN: Duration = Duration::from_secs(10);
    pub fn new(fps: u32, window: usize) -> Self {
        Self { frame: Duration::from_secs_f64(1.0 / fps.max(1) as f64), window, times: VecDeque::new(), wipes: VecDeque::new() }
    }
    /// `took`: decoding this frame. `wipes`: queues thrown away since the last call.
    pub fn exceeded(&mut self, took: Duration, wipes: u32, now: Instant) -> bool {
        // Capped, so that one long hang can't outweigh the frames around it.
        self.times.push_back(took.min(self.frame * 4));
        if self.times.len() > self.window { self.times.pop_front(); }
        self.wipes.extend((0..wipes.min(Self::WIPES as u32)).map(|_| now));
        while self.wipes.front().is_some_and(|at| now.duration_since(*at) > Self::WITHIN) { self.wipes.pop_front(); }
        self.wipes.len() >= Self::WIPES && self.times.len() == self.window
            && self.times.iter().sum::<Duration>() > self.frame * self.window as u32
    }
}

/// The way back from software to a graphics decoder that worked before it failed: another is tried
/// out beside the software one a minute later, then after 2 and 4 more.
#[derive(Default)]
pub struct ComeBack {
    due: Option<Instant>,
    tries: u32,
    probe: Option<std::sync::mpsc::Receiver<bool>>,
    /// One opened: the switch waits for the next key frame.
    ready: bool,
}

#[derive(Debug, PartialEq)]
pub enum Step {
    Wait,
    /// Try one out, away from the decoding.
    Probe,
    /// It works: ask for a key frame.
    AskKey,
    Switch,
}

impl ComeBack {
    const TRIES: u32 = 3;

    /// Software took over. `worth`: the graphics decoder had worked, and wasn't too slow.
    pub fn fell(&mut self, now: Instant, worth: bool) {
        (self.probe, self.ready) = (None, false);
        self.due = (worth && self.tries < Self::TRIES).then(|| now + Duration::from_secs(60 << self.tries));
        self.tries += 1;
    }

    pub fn probing(&mut self, answer: std::sync::mpsc::Receiver<bool>) { self.probe = Some(answer); }

    /// Asked before each picture that software decodes.
    pub fn step(&mut self, now: Instant, key: bool) -> Step {
        if self.ready {
            if !key { return Step::Wait; }
            self.ready = false;
            return Step::Switch;
        }
        if let Some(probe) = &self.probe {
            match probe.try_recv() {
                Ok(true) => { (self.probe, self.ready) = (None, true); return Step::AskKey; }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                _ => self.fell(now, true),
            }
            return Step::Wait;
        }
        if self.due.is_some_and(|due| now >= due) { self.due = None; return Step::Probe; }
        Step::Wait
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_broken_session_is_replaced_and_a_missing_reference_keeps_it() {
        assert_eq!(after_decode(0), Reaction::Fine);
        assert_eq!(after_decode(-17694), Reaction::Missing);
        // Invalid session, malfunction, bad data, not available now, removed, session malfunction.
        for status in [-12903, -12911, -12909, -12913, -17690, -17691, -1] {
            assert_eq!(after_decode(status), Reaction::Reopen, "{status}");
        }
    }
    #[test]
    fn only_a_passing_failure_to_start_is_tried_again() {
        for status in [-12903, -12911, -12913, -17691] { assert!(create_may_pass(status), "{status}"); }
        // No decoder for it, or a format it does not take.
        for status in [0, -12906, -12910] { assert!(!create_may_pass(status), "{status}"); }
    }
    #[test]
    fn hevc_needs_hardware_and_the_right_picture() {
        assert!(hevc_usable(true, || true));
        assert!(!hevc_usable(true, || false));
        assert!(!hevc_usable(false, || unreachable!("no decoder is opened without hardware")));
    }
    #[test]
    fn hevc_is_remembered_as_broken_only_when_it_never_worked() {
        assert_eq!(hevc_fault(false, false), HevcFault::Broken);
        assert_eq!(hevc_fault(false, true), HevcFault::Lost);
        assert_eq!(hevc_fault(true, true), HevcFault::Slow);
    }
    #[test]
    fn four_empty_frames_ask_for_a_key_frame_but_healing_ones_do_not() {
        let mut run = 0;
        assert_eq!([1, 2, 3, 4].map(|_| gone_quiet(&mut run, true, false)), [false, false, false, true]);
        assert_eq!(run, 0);
        for _ in 0..3 { gone_quiet(&mut run, true, false); }
        assert!(!gone_quiet(&mut run, false, false));
        assert_eq!(run, 0, "a picture starts the count again");
        for _ in 0..40 { assert!(!gone_quiet(&mut run, true, true)); }
        assert_eq!(run, 0);
    }

    /// Whether `frames` decoded one after another in `took(n)`, with a wipe at each of `wipes`, count as too slow.
    fn runs(fps: u32, took: impl Fn(u32) -> u64, wipes: &[u32], frames: u32) -> bool {
        let (mut overrun, start) = (Overrun::new(fps, fps as usize * 2), Instant::now());
        (0..frames).any(|n| overrun.exceeded(Duration::from_millis(took(n)), wipes.iter().filter(|w| **w == n).count() as u32,
            start + Duration::from_millis(n as u64 * 1000 / fps as u64)))
    }
    #[test]
    fn a_decoder_just_too_slow_is_given_up_after_three_wipes() {
        assert!(runs(60, |_| 20, &[60, 110, 160], 300));
        assert!(!runs(60, |_| 20, &[60, 110], 300), "two are not enough");
        assert!(!runs(60, |_| 20, &[], 300), "it keeps up with what really arrives");
        assert!(!runs(60, |_| 20, &[10, 400, 800], 900), "spread over more than ten seconds");
        assert!(!runs(30, |_| 20, &[60, 110, 160], 300), "20 ms fits 30 fps");
    }
    #[test]
    fn network_bursts_never_count_as_a_slow_decoder() {
        // A wipe every third frame, with fast decoding.
        let bursts: Vec<u32> = (0..1000).step_by(3).collect();
        for took in [1, 5, 12, 16] { assert!(!runs(60, |_| took, &bursts, 1000), "{took} ms"); }
        // One hang of three seconds, and a slow key frame after every burst.
        assert!(!runs(60, |n| if n == 200 { 3000 } else { 5 }, &bursts, 1000));
        assert!(!runs(60, |n| if n % 8 == 0 { 60 } else { 5 }, &bursts, 1000));
    }

    #[test]
    fn a_decoder_that_worked_gets_another_go() {
        let (start, mut back) = (Instant::now(), ComeBack::default());
        let after = |s| start + Duration::from_secs(s);
        back.fell(start, true);
        assert_eq!(back.step(after(59), true), Step::Wait);
        assert_eq!(back.step(after(60), false), Step::Probe);
        let (tell, answer) = std::sync::mpsc::channel();
        back.probing(answer);
        assert_eq!(back.step(after(61), true), Step::Wait);
        tell.send(true).unwrap();
        assert_eq!(back.step(after(62), true), Step::AskKey);
        assert_eq!(back.step(after(62), false), Step::Wait);
        assert_eq!(back.step(after(63), true), Step::Switch);
        assert_eq!(back.step(after(999), true), Step::Wait);
    }

    #[test]
    fn three_goes_at_most_and_none_for_a_slow_one() {
        let (start, mut back) = (Instant::now(), ComeBack::default());
        let after = |s| start + Duration::from_secs(s);
        back.fell(start, false);
        assert_eq!(back.step(after(999), true), Step::Wait);
        back = ComeBack::default();
        let mut now = 0;
        for wait in [60, 120, 240] {
            back.fell(after(now), true);
            assert_eq!(back.step(after(now + wait - 1), true), Step::Wait);
            now += wait;
            assert_eq!(back.step(after(now), true), Step::Probe);
        }
        back.fell(after(now), true);
        assert_eq!(back.step(after(now + 9999), true), Step::Wait);
    }
}
