//! Which encoder ("lane") each viewer of one screen gets. Viewers of one screen used to share a
//! single encoder that ran at the lowest bitrate any of them could take, and that sent a key frame
//! or refresh sweep to everyone whenever one of them lost packets. One remote viewer on a thin or
//! lossy link (a friend across the country) turned the picture into pulsing mush for a viewer on
//! the host's own network too (owner, 2026-12-17). Each viewer now gets its own encoder, up to
//! [`MAX_LANES`], fed by the same capture and colour conversion. When the GPU can't run them all
//! in a frame's time, the two lanes with the closest bitrates share one again.

use std::time::{Duration, Instant};

/// Encoders per screen: one for each of the three viewers a host allows.
pub const MAX_LANES: usize = 3;

/// The lane whose bitrate is closest to `kbps` (by ratio), for a viewer that can't have its own.
pub fn closest(lanes: &[u32], kbps: u32) -> Option<usize> {
    lanes.iter().enumerate().min_by(|a, b| distance(*a.1, kbps).total_cmp(&distance(*b.1, kbps))).map(|(i, _)| i)
}

fn distance(a: u32, b: u32) -> f64 {
    let (a, b) = (a.max(1) as f64, b.max(1) as f64);
    (a.max(b) / a.min(b)).ln()
}

/// The two lanes to fold together when encoding all of them takes too long: (into, from), the
/// pair with the closest bitrates. The lane folded in is the later one, so the older stays put.
pub fn merge_pair(lanes: &[u32]) -> Option<(usize, usize)> {
    let mut best: Option<(f64, usize, usize)> = None;
    for i in 0..lanes.len() {
        for j in i + 1..lanes.len() {
            let d = distance(lanes[i], lanes[j]);
            if best.is_none_or(|(b, ..)| d < b) {
                best = Some((d, i, j));
            }
        }
    }
    best.map(|(_, i, j)| (i, j))
}

/// As [`merge_pair`], but two lanes with the same picture (`alike`: size and frame rate) go first:
/// folding those changes nothing for either viewer but the bitrate.
pub fn merge_alike<K: PartialEq>(lanes: &[u32], alike: &[K]) -> Option<(usize, usize)> {
    let twins = (0..lanes.len()).flat_map(|i| (i + 1..lanes.len()).map(move |j| (i, j))).filter(|&(i, j)| alike[i] == alike[j]);
    twins.min_by(|a, b| distance(lanes[a.0], lanes[a.1]).total_cmp(&distance(lanes[b.0], lanes[b.1]))).or_else(|| merge_pair(lanes))
}

/// The frame rate of a lane whose viewers asked for `asked`, on a capture that runs at `grid`, and
/// every how many of its frames the lane takes one. Evenly spaced or motion would judder, so it is
/// the lowest even part of the grid that is not below what was asked for: 50 on 60 gets them all.
pub fn even_rate(grid: u32, asked: u32) -> (u32, u32) {
    let every = (grid / asked.max(1)).max(1);
    ((grid + every / 2) / every, every)
}

/// The viewer to give its own encoder when there is room for one more: (lane, place in it), by the
/// bitrates of each lane's viewers. The one its lane's others hold back most, or that holds them
/// back most; None when nobody shares.
pub fn split(lanes: &[Vec<u32>]) -> Option<(usize, usize)> {
    let mut best: Option<(f64, usize, usize)> = None;
    for (i, viewers) in lanes.iter().enumerate().filter(|(_, v)| v.len() > 1) {
        for (n, &kbps) in viewers.iter().enumerate() {
            let near = viewers.iter().enumerate().filter(|(o, _)| *o != n).map(|(_, &o)| distance(o, kbps)).fold(f64::MAX, f64::min);
            // The later one on a tie: the older stays put.
            if best.is_none_or(|(b, ..)| near >= b) {
                best = Some((near, i, n));
            }
        }
    }
    best.map(|(_, i, n)| (i, n))
}

/// Encoding every lane for one frame takes too much of the frame's time: more than 70% leaves too
/// little room for a slow frame, which then misses its slot (a doubled frame).
pub fn overloaded(per_frame: Duration, interval: Duration) -> bool {
    per_frame * 100 > interval * 70
}

/// When viewers that share an encoder because the graphics card could not run one for each get their
/// own again. They used to share until someone left, also when the cause was a game that loaded for
/// ten seconds.
#[derive(Default)]
pub struct Again {
    /// Tries in a row that did not last.
    failed: u32,
    room_since: Option<Instant>,
    tried: Option<Instant>,
}

impl Again {
    const WAIT: Duration = Duration::from_secs(30);
    const LONGEST: Duration = Duration::from_secs(600);
    /// Encoders that were too many show it well within this.
    const LASTED: Duration = Duration::from_secs(60);

    /// Two encoders were folded into one, or another one would not run.
    pub fn folded(&mut self, now: Instant) {
        let again = self.tried.take().is_some_and(|t| now.saturating_duration_since(t) < Self::LASTED);
        self.failed = if again { self.failed + 1 } else { 0 };
        self.room_since = None;
    }

    /// Whether to try one more encoder now. `each`: the time a picture takes in the `running` ones
    /// together; zero says nothing (a still screen). One more has to leave half the frame's time free,
    /// for as long as the last tries call for.
    pub fn due(&mut self, each: Duration, running: usize, interval: Duration, now: Instant) -> bool {
        if each.is_zero() {
            return false;
        }
        if each * (running as u32 + 1) * 2 > interval * running.max(1) as u32 {
            self.room_since = None;
            return false;
        }
        let wait = (Self::WAIT * (1 << self.failed.min(5))).min(Self::LONGEST);
        if now.saturating_duration_since(*self.room_since.get_or_insert(now)) < wait {
            return false;
        }
        (self.room_since, self.tried) = (None, Some(now));
        true
    }
}

/// Frame ids of a lane that viewers move into: past the ids of the lane they leave, so their
/// first frame there is newer than the last one they got (clients drop older ids).
pub fn later_id(into: u32, from: u32) -> u32 {
    if (from.wrapping_sub(into) as i32) > 0 { from } else { into }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lane_takes_an_even_part_of_the_frames() {
        for (grid, asked, fps, every) in [(60, 60, 60, 1), (60, 30, 30, 2), (120, 60, 60, 2), (120, 30, 30, 4), (60, 50, 60, 1), (120, 90, 120, 1), (60, 24, 30, 2), (30, 60, 30, 1), (60, 0, 1, 60), (75, 30, 38, 2)] {
            assert_eq!(even_rate(grid, asked), (fps, every), "{asked} on {grid}");
        }
    }

    #[test]
    fn lanes_with_the_same_picture_fold_first() {
        assert_eq!(merge_alike(&[40_000, 18_000, 20_000], &['a', 'b', 'a']), Some((0, 2)));
        assert_eq!(merge_alike(&[40_000, 18_000, 20_000], &['a', 'b', 'c']), Some((1, 2)));
        assert_eq!(merge_alike(&[40_000, 18_000, 20_000], &['a', 'a', 'a']), Some((1, 2)));
        assert_eq!(merge_alike(&[1], &['a']), None);
    }

    #[test]
    fn a_viewer_without_its_own_lane_joins_the_nearest_bitrate() {
        assert_eq!(closest(&[40_000, 3_000], 2_500), Some(1));
        assert_eq!(closest(&[40_000, 3_000], 30_000), Some(0));
        assert_eq!(closest(&[], 30_000), None);
    }

    #[test]
    fn the_closest_lanes_merge_and_the_older_one_stays() {
        // a LAN laptop, a phone on 5G and a friend far away
        assert_eq!(merge_pair(&[50_000, 6_000, 4_000]), Some((1, 2)));
        assert_eq!(merge_pair(&[50_000, 45_000, 4_000]), Some((0, 1)));
        assert_eq!(merge_pair(&[50_000]), None);
    }

    #[test]
    fn room_for_an_encoder_goes_to_the_viewer_farthest_from_the_others() {
        assert_eq!(split(&[vec![50_000], vec![6_000, 6_000]]), Some((1, 1)));
        assert_eq!(split(&[vec![50_000], vec![6_000, 4_000]]), Some((1, 1)));
        assert_eq!(split(&[vec![4_000, 50_000, 45_000]]), Some((0, 0)));
        assert_eq!(split(&[vec![50_000], vec![4_000]]), None);
        assert_eq!(split(&[]), None);
    }

    #[test]
    fn encoders_part_again_after_a_busy_spell_and_wait_longer_after_each_failure() {
        let (ms, s) = (Duration::from_millis, Duration::from_secs);
        let frame = ms(16);
        let mut now = Instant::now();
        let mut a = Again::default();
        // Seconds until the next try, measured every 3 s.
        let mut next = |a: &mut Again, each: Duration| {
            (1..400).find(|_| { now += s(3); a.due(each, 1, frame, now) }).map(|n| n * 3)
        };
        a.folded(Instant::now());
        assert_eq!(next(&mut a, ms(5)), None, "two would take 10 of 16 ms");
        assert_eq!(next(&mut a, ms(0)), None, "a still screen says nothing");
        assert_eq!(next(&mut a, ms(3)), Some(33));
        for wait in [63, 123, 243, 483, 603, 603] {
            a.folded(a.tried.unwrap() + s(6));
            assert_eq!(next(&mut a, ms(3)), Some(wait));
        }
        a.folded(a.tried.unwrap() + s(300));
        assert_eq!(next(&mut a, ms(3)), Some(33), "that one had lasted");
    }

    #[test]
    fn overload_is_past_seventy_percent_of_the_frame() {
        let frame = Duration::from_micros(16_667);
        assert!(!overloaded(Duration::from_millis(10), frame));
        assert!(overloaded(Duration::from_millis(12), frame));
    }

    #[test]
    fn moved_viewers_only_ever_see_newer_ids() {
        assert_eq!(later_id(100, 40), 100);
        assert_eq!(later_id(40, 100), 100);
        assert_eq!(later_id(u32::MAX - 1, 3), 3, "across the wrap");
    }
}
