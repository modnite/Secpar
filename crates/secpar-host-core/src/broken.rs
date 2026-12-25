//! Video formats whose encoder opened but then failed while streaming. Hosts skip them until they
//! restart, so the next stream doesn't run into the same failure, and after a second time for a week
//! ([`crate::known`]).
use std::sync::Mutex;

static BROKEN: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// `codec` failed while streaming. H.264 is what everything falls back to, so it is never skipped.
pub fn mark(codec: &str) {
    let mut broken = BROKEN.lock().unwrap_or_else(|e| e.into_inner());
    if !codec.eq_ignore_ascii_case("h264") && !broken.iter().any(|b| b.eq_ignore_ascii_case(codec)) {
        broken.push(codec.to_ascii_lowercase());
        crate::known::failed(codec);
    }
}

/// The client's formats, in its order, without the ones that failed here; H.264 when none is left,
/// which every client decodes.
pub fn usable(offered: &[String]) -> Vec<String> {
    let mut broken = BROKEN.lock().unwrap_or_else(|e| e.into_inner()).clone();
    broken.extend(offered.iter().filter(|c| !c.eq_ignore_ascii_case("h264") && crate::known::broken(c)).cloned());
    without(offered, &broken)
}

fn without(offered: &[String], broken: &[String]) -> Vec<String> {
    let left: Vec<String> = offered.iter().filter(|c| !broken.iter().any(|b| b.eq_ignore_ascii_case(c))).cloned().collect();
    if left.is_empty() && !offered.is_empty() { vec!["h264".into()] } else { left }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn v(c: &[&str]) -> Vec<String> {
        c.iter().map(|c| c.to_string()).collect()
    }

    #[test]
    fn a_failed_format_is_skipped_and_h264_is_what_is_left() {
        assert_eq!(without(&v(&["hevc", "h264"]), &[]), v(&["hevc", "h264"]));
        assert_eq!(without(&v(&["hevc", "h264"]), &v(&["hevc"])), v(&["h264"]));
        assert_eq!(without(&v(&["HEVC", "av1"]), &v(&["hevc"])), v(&["av1"]));
        // The phone of 2026-12-24 had dropped H.264 from its list and only HEVC and AV1 were left.
        assert_eq!(without(&v(&["hevc", "av1"]), &v(&["hevc", "av1"])), v(&["h264"]));
        assert!(without(&[], &v(&["hevc"])).is_empty());
    }

    #[test]
    fn h264_is_never_marked() {
        mark("h264");
        assert_eq!(usable(&v(&["h264"])), v(&["h264"]));
    }
}
