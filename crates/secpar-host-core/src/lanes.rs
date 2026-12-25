//! Which encoder ("lane") each viewer of one screen gets. Viewers of one screen used to share a
//! single encoder that ran at the lowest bitrate any of them could take, and that sent a key frame
//! or refresh sweep to everyone whenever one of them lost packets. One remote viewer on a thin or
//! lossy link (a friend across the country) turned the picture into pulsing mush for a viewer on
//! the host's own network too (owner, 2026-12-17). Each viewer now gets its own encoder, up to
//! [`MAX_LANES`], fed by the same capture and colour conversion. When the GPU can't run them all
//! in a frame's time, the two lanes with the closest bitrates share one again.

use std::time::Duration;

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

/// Frame ids of a lane that viewers move into: past the ids of the lane they leave, so their
/// first frame there is newer than the last one they got (clients drop older ids).
pub fn later_id(into: u32, from: u32) -> u32 {
    if (from.wrapping_sub(into) as i32) > 0 { from } else { into }
}

#[cfg(test)]
mod tests {
    use super::*;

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
