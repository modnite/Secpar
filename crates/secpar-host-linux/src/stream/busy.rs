//! One encoder that is too slow for the frame rate, and what gives: full colour first, then the
//! picture's size for viewers who prefer smooth motion. The frame rate needs no step of its own here:
//! the queue before the encoder leaves out what it has no time for, so frames never run late.

use super::group::Lane;
use crate::capture::Capture;
use secpar_host_core::bitrate::{notch_size, notches_below};
use secpar_host_core::known;
use secpar_host_core::speed::{Colour, Now, Speed, Step, Window};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Busy {
    since: Option<Instant>,
    frames: u32,
    spent_us: u64,
    /// Stretches in a row in which frames were left out.
    late: u32,
    /// Stretches in a row in which this computer had no time for full colour.
    strained: u32,
    cpu: Cpu,
    /// The viewers hear that the encoder is the limit.
    pub slow: bool,
    speed: Speed,
    colour: Colour,
    /// The size asked for, while the picture is a step smaller.
    asked: Option<(u32, u32)>,
    notch: u8,
}

/// What the caller changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Give {
    /// Full colour goes.
    Colour,
    ColourBack,
    /// The capture went to the low power encoder.
    LowPower,
    /// The capture went from HEVC to H.264.
    Codec,
}

/// What a stretch showed.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Stretch {
    /// Time per picture; no more than the frame time while every frame made it.
    each: Duration,
    /// The encoder is why frames were left out.
    behind: bool,
    busy: bool,
    /// Converting and encoding together are why frames were left out, however few there were.
    short: bool,
}

/// How busy the whole processor was between two looks.
#[derive(Default)]
struct Cpu(Option<(u64, u64)>);

impl Cpu {
    /// Idle and total ticks from `/proc/stat`.
    fn read(text: &str) -> Option<(u64, u64)> {
        let n: Vec<u64> = text.lines().next()?.strip_prefix("cpu ")?.split_whitespace().take(8).filter_map(|n| n.parse().ok()).collect();
        (n.len() >= 5).then(|| (n[3] + n[4], n.iter().sum()))
    }
    /// At least nine tenths used since the last look.
    fn full(&mut self, text: &str) -> bool {
        let now = Self::read(text);
        let before = std::mem::replace(&mut self.0, now);
        let (Some(a), Some(b)) = (before, now) else { return false };
        let (idle, all) = (b.0.saturating_sub(a.0), b.1.saturating_sub(a.1));
        all > 0 && idle * 10 <= all
    }
}

/// Full colour starves the rest of the computer: the processor is full, the screen hands over too few
/// frames, and each one costs at least half the frame time. A video at 24 fps beside a compiler on a
/// quick computer stays below that half.
fn starved(full: bool, each: Duration, took: Duration, arrived: u32, fps: u32) -> bool {
    let all = fps as f64 * took.as_secs_f64();
    full && (all * 0.2..all * 0.75).contains(&(arrived as f64)) && each * 2 >= Duration::from_secs(1) / fps.max(1)
}

/// `spent` encoding `frames` in `took`, of `arrived` from the screen, each `converting` before that.
fn stretch(frames: u32, spent: Duration, converting: Duration, took: Duration, arrived: u32, fps: u32) -> Stretch {
    let interval = Duration::from_secs(1) / fps.max(1);
    let all = fps as f64 * took.as_secs_f64();
    let due = arrived.min(all as u32);
    let each = spent / frames.max(1);
    let busy = due as f64 >= all * 0.75;
    // Its own time counts too: frames can also go missing before the encoder.
    let behind = busy && frames >= 10 && frames * 100 < due * 85 && each * 10 >= interval * 9;
    let short = due as f64 >= all * 0.2 && frames >= 10 && frames * 100 < due * 85 && (each + converting) * 10 >= interval * 9;
    // An encoder that works on two pictures at once takes longer for each than it needs per picture.
    let each = if behind || short { took / frames } else { each.min(interval * 89 / 100) };
    Stretch { each, behind, busy, short }
}

/// This stream's name in [`known`]; None on the processor, whose load changes with everything else.
fn format(capture: &Capture, packed: bool, preset: &str) -> Option<String> {
    (!software(capture.encoder_name())).then(|| known::format(capture.codec(), capture.requested(), packed, preset))
}

pub(super) fn software(encoder: &str) -> bool {
    encoder == "x264enc" || encoder == "openh264enc"
}

impl Busy {
    /// `known_slow`: full colour was left out because of an earlier stream.
    pub fn new(known_slow: bool) -> Busy {
        let mut b = Busy::default();
        if known_slow {
            b.colour.dropped();
        }
        b
    }

    /// Another encoder, frame rate or set of lanes: the measuring starts over.
    pub fn restart(&mut self) {
        (self.since, self.frames, self.spent_us, self.late, self.strained) = (None, 0, 0, 0, 0);
        self.cpu = Cpu::default();
    }

    /// Full colour changed by hand.
    pub fn colour_by_hand(&mut self) {
        self.colour.restart();
        self.restart();
    }

    /// The viewer asked for a size: the steps start from that one.
    pub fn resized(&mut self) {
        (self.asked, self.notch) = (None, 0);
        self.speed.restart();
        self.restart();
    }

    pub fn frame(&mut self, took_us: u64) {
        (self.frames, self.spent_us) = (self.frames + 1, self.spent_us + took_us);
    }

    pub fn limit(&self, encoder: &str) -> Option<&'static str> {
        if software(encoder) { Some("software") } else { self.slow.then_some("slow") }
    }

    /// Once per pass while there is one encoder. 
    pub fn review(&mut self, capture: &mut Capture, lane: &mut Lane, now: Instant) -> Option<Give> {
        let smooth = lane.viewers.iter().all(|v| v.smooth);
        if let (false, Some(size)) = (smooth, self.asked) {
            resize(capture, lane, size);
            self.resized();
        }
        let since = *self.since.get_or_insert_with(|| {
            capture.arrived();
            capture.converting();
            now
        });
        let took = now.saturating_duration_since(since);
        if took < Duration::from_secs(3) {
            return None;
        }
        let fps = capture.fps();
        let (spent, converting, arrived) = (Duration::from_micros(self.spent_us), capture.converting(), capture.arrived());
        let s = stretch(self.frames, spent, converting, took, arrived, fps);
        let full = lane.packed && self.cpu.full(&std::fs::read_to_string("/proc/stat").unwrap_or_default());
        let starved = self.frames >= 10 && starved(full, spent / self.frames.max(1) + converting, took, arrived, fps);
        self.strained = if s.short || starved { self.strained + 1 } else { 0 };
        let measured = self.frames >= 10;
        (self.since, self.frames, self.spent_us) = (Some(now), 0, 0);
        self.late = if s.behind { self.late + 1 } else { 0 };
        if s.behind && self.notch == 0 && capture.low_power().is_none() {
            if let Some(f) = format(capture, lane.packed, capture.preset()) {
                known::took(&f, s.each);
            }
        } else if s.busy && self.notch == 0 {
            self.slow = false;
        }
        // The one way out that costs neither colour nor size.
        if self.late >= 2 && capture.can_change() && capture.go_low_power() {
            self.restart();
            return Some(Give::LowPower);
        }
        if self.late >= 2 && !lane.packed && capture.leave_slow_hevc() {
            self.restart();
            return Some(Give::Codec);
        }
        // Every change builds a new chain, and what a VA one holds is only freed when the host exits.
        if !capture.can_change() {
            self.slow |= self.late >= 2;
            return None;
        }
        if lane.packed && (self.late >= 2 || self.strained >= 3) {
            (self.late, self.strained) = (0, 0);
            if s.short && self.notch == 0 {
                // The next stream starts without it.
                if let Some(f) = format(capture, true, capture.preset()) {
                    known::took(&f, s.each);
                }
            }
            self.colour.dropped();
            return Some(Give::Colour);
        }
        let each = if measured { s.each } else { Duration::ZERO };
        if !lane.packed && self.colour.back(Window { each: if measured { each + converting } else { each }, busy: s.busy, still: if s.busy { Duration::ZERO } else { took } }, fps, now) {
            return Some(Give::ColourBack);
        }
        self.slow |= self.late >= 2;
        let base = self.asked.unwrap_or(capture.size());
        let pace = Now { asked: fps, fps, notch: self.notch, notches: notches_below(base.1).len() as u8, smooth };
        if let Some(Step::Size(n)) = self.speed.review(Window { each, busy: s.busy || s.short, still: Duration::ZERO }, pace, now) {
            let size = notch_size(base.0, base.1, n);
            eprintln!("secpar: encoding takes {:.0} ms a frame at {fps} fps; size step {n}", s.each.as_secs_f64() * 1000.);
            resize(capture, lane, size);
            (self.notch, self.asked) = (n, (n > 0).then_some(base));
            self.slow = n > 0;
        }
        None
    }
}

fn resize(capture: &mut Capture, lane: &mut Lane, size: (u32, u32)) {
    if let Some((w, h)) = capture.set_size(size) {
        eprintln!("secpar: stream is now {w}x{h}");
        (lane.packed, lane.key) = (capture.packed(), true);
    }
}

/// What earlier streams showed, before the first encoder opens: the formats to try and whether full
/// colour is worth trying. `size` is the one asked for, 0 x 0 for the display's own.
pub(super) fn worth_trying(codecs: Vec<String>, size: (u32, u32), full_colour: bool, preset: &str, fps: u32) -> (Vec<String>, bool) {
    let interval = Duration::from_secs(1) / fps.clamp(1, 120);
    let time = |codec: &str, packed: bool| known::time(&known::format(codec, size, packed, preset));
    let colour = full_colour && codecs.iter().any(|c| time(c, true) <= interval);
    let fast: Vec<String> = codecs.iter().filter(|c| time(c, colour) <= interval * 5 / 4).cloned().collect();
    (if fast.is_empty() { codecs } else { fast }, colour)
}

/// The graphics chips and the system's version, as [`known`] keeps them apart.
pub(super) fn gpus(choice: &str) -> String {
    let read = |p: std::path::PathBuf| std::fs::read_to_string(p).unwrap_or_default().trim().to_string();
    let mut chips: Vec<String> = std::fs::read_dir("/sys/class/drm").into_iter().flatten().flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("renderD"))
        .map(|e| format!("{}:{}", read(e.path().join("device/vendor")), read(e.path().join("device/device")))).collect();
    chips.sort();
    format!("{choice} {} {}", chips.join(" "), read("/proc/sys/kernel/osrelease".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_encoder_that_leaves_frames_out_is_slow() {
        let ms = Duration::from_millis;
        let three = Duration::from_secs(3);
        // 25 ms a picture: 40 of 60 frames a second.
        let s = stretch(120, ms(25) * 120, Duration::ZERO, three, 180, 60);
        assert_eq!(s, Stretch { each: ms(25), behind: true, busy: true, short: true });
        // Two pictures at once: 30 ms each, but every frame makes it.
        let s = stretch(178, ms(30) * 178, Duration::ZERO, three, 180, 60);
        assert!(!s.behind && s.each < ms(15), "{s:?}");
        // Frames missing from before the encoder, a slow game and a still screen say nothing about it.
        assert!(!stretch(100, ms(5) * 100, Duration::ZERO, three, 180, 60).behind);
        assert!(!stretch(90, ms(20) * 90, Duration::ZERO, three, 90, 60).behind);
        assert!(!stretch(2, ms(40) * 2, Duration::ZERO, three, 3, 60).busy);
    }

    #[test]
    fn a_weak_computer_is_short_of_time_at_any_frame_rate() {
        let ms = Duration::from_millis;
        let three = Duration::from_secs(3);
        // 30 a second from the screen, 20 make it: 40 ms of converting, 6 of encoding.
        let s = stretch(60, ms(6) * 60, ms(40), three, 90, 60);
        assert!(s.short && !s.behind && !s.busy && s.each == ms(50), "{s:?}");
        // Every frame makes it, frames go missing for another reason, a screen that hardly moves.
        assert!(!stretch(88, ms(6) * 88, ms(40), three, 90, 60).short);
        assert!(!stretch(60, ms(3) * 60, ms(2), three, 90, 60).short);
        assert!(!stretch(20, ms(6) * 20, ms(40), three, 30, 60).short);
    }

    #[test]
    fn full_colour_starves_only_a_computer_it_costs_much() {
        let (ms, three) = (Duration::from_millis, Duration::from_secs(3));
        assert!(starved(true, ms(20), three, 80, 60));
        assert!(!starved(false, ms(20), three, 80, 60));
        assert!(!starved(true, ms(5), three, 72, 60), "a 24 fps video beside a compiler");
        assert!(!starved(true, ms(20), three, 30, 60), "a caret");
        assert!(!starved(true, ms(20), three, 170, 60));
        let mut cpu = Cpu::default();
        assert!(!cpu.full("cpu  100 0 100 800 0 0 0 0 0 0\n"), "the first look");
        assert!(cpu.full("cpu  180 0 115 805 0 0 0 0 0 0\n"));
        assert!(!cpu.full("cpu  200 0 125 875 0 0 0 0 0 0\n"));
        assert!(!cpu.full(""));
    }
}
