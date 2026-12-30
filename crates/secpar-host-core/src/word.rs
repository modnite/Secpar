//! Whether a device still holds a key. Its release can get lost or wait behind a bad link, and the key
//! would repeat here all that time ("liiiiiike", 2026-12-30). So a key repeats only while the device
//! keeps saying it is down. Devices say so by sending their last INPUT packet again every 50 ms while a
//! key is held (`beat` on its key events, `input_log.rs`); from older ones, that anything arrives at
//! all has to do.

/// The newest event in an INPUT payload, and whether the device repeats its packets while a key is held.
pub fn glance(payload: &[u8]) -> (u64, bool) {
    let Ok(items) = serde_json::from_slice::<Vec<serde_json::Value>>(payload) else { return (0, false) };
    let newest = items.iter().filter_map(|v| v["i"].as_u64()).max().unwrap_or(0);
    (newest, items.iter().any(|v| v.get("beat").is_some()))
}

/// Follows one device's packets.
#[derive(Default)]
pub struct Word {
    beats: bool,
    newest: u64,
}

impl Word {
    /// An INPUT packet. True when it says the keys held so far are still held: one that overtook
    /// nothing, as it would carry their release.
    pub fn input(&mut self, payload: &[u8]) -> bool {
        let (newest, beats) = glance(payload);
        self.beats |= beats;
        let current = newest >= self.newest;
        self.newest = self.newest.max(newest);
        current
    }
    /// Any other packet. True when it has to do as a sign that the keys are still held.
    pub fn other(&self) -> bool {
        !self.beats
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_input_counts_from_a_device_that_repeats_it() {
        let mut word = Word::default();
        assert!(word.other(), "an older device");
        assert!(word.input(br#"[{"i":1,"t":"key","vk":65,"down":true}]"#));
        assert!(word.other());
        assert!(word.input(br#"[{"i":2,"t":"key","vk":65,"down":true,"beat":1}]"#));
        assert!(!word.other());
        assert!(word.input(br#"[{"i":2,"t":"key","vk":65,"down":true,"beat":1}]"#), "sent again");
        assert!(!word.input(br#"[{"i":1,"t":"key","vk":65,"down":true}]"#), "late, from before");
    }
}
