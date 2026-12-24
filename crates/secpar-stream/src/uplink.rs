//! Loss on the way up (client to host). The host counts what reached it and puts the count and
//! the highest packet number it saw after its probe answer (bytes 16-23); the client, which knows
//! what it sent, works out the share that never arrived. Path tests go another way, so neither
//! side counts them. Older clients read only the first 16 bytes of the answer.

use std::collections::VecDeque;

/// Host side: packets from the client that reached the host.
#[derive(Default, Debug, Clone, Copy)]
pub struct Counter {
    received: u32,
    high: Option<u32>,
}

impl Counter {
    /// One authenticated packet from the client; path tests are left out.
    pub fn on_packet(&mut self, seq: u32, path_test: bool) {
        if path_test {
            return;
        }
        self.received = self.received.wrapping_add(1);
        self.high = Some(self.high.map_or(seq, |h| h.max(seq)));
    }

    /// The 8 bytes that follow the probe answer: packets received so far, highest packet number.
    pub fn tail(&self) -> [u8; 8] {
        let mut t = [0u8; 8];
        t[..4].copy_from_slice(&self.received.to_be_bytes());
        t[4..].copy_from_slice(&self.high.unwrap_or(0).to_be_bytes());
        t
    }
}

/// Client side: turns the host's counts into a loss share.
#[derive(Default, Debug)]
pub struct Loss {
    tests: VecDeque<u32>,
    last: Option<(u32, u32)>,
    window: VecDeque<(u32, u32)>,
}

impl Loss {
    /// A path test went out with this packet number; the host does not count it.
    pub fn sent_test(&mut self, seq: u32) {
        self.tests.push_back(seq);
        if self.tests.len() > 256 {
            self.tests.pop_front();
        }
    }

    /// A probe answer's bytes after the first 16, if the host sent them. Returns the packets that
    /// should have reached the host since the last answer and how many didn't; at least the probe did.
    pub fn on_answer(&mut self, tail: &[u8]) -> (u32, u32) {
        let mut since = (1, 0);
        let Some(t) = tail.get(..8) else { return since };
        let received = u32::from_be_bytes(t[..4].try_into().unwrap());
        let high = u32::from_be_bytes(t[4..].try_into().unwrap());
        if let Some((r0, h0)) = self.last {
            if high < h0 || received < r0 {
                // A new stream on the host started counting again.
                self.window.clear();
            } else if high > h0 {
                let tests = self.tests.iter().filter(|s| **s > h0 && **s <= high).count() as u32;
                let expected = (high - h0).saturating_sub(tests);
                self.window.push_back((expected, received - r0));
                since = (expected.max(1), expected.saturating_sub(received - r0));
                // About 5 s of answers (they come every 500 ms).
                if self.window.len() > 10 {
                    self.window.pop_front();
                }
            }
        }
        self.tests.retain(|s| *s > high);
        self.last = Some((received, high));
        since
    }

    /// Lost share over the last few seconds, in tenths of a percent; None before the host has answered twice.
    pub fn permille(&self) -> Option<u16> {
        let (expected, got) = self.window.iter().fold((0u64, 0u64), |(e, g), (a, b)| (e + *a as u64, g + *b as u64));
        (expected > 0).then(|| (expected.saturating_sub(got) * 1000 / expected).min(1000) as u16)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_only_what_went_missing_on_the_main_path() {
        let mut host = Counter::default();
        let mut client = Loss::default();
        for seq in 0..10 {
            host.on_packet(seq, false);
        }
        client.on_answer(&host.tail());
        assert_eq!(client.permille(), None);
        // 10..30: 15 is a path test that never arrived, 20 and 21 were lost.
        client.sent_test(15);
        for seq in 10..30 {
            if seq != 15 && seq != 20 && seq != 21 {
                host.on_packet(seq, false);
            }
        }
        client.on_answer(&host.tail());
        // 19 expected (20 sent minus the test), 17 arrived.
        assert_eq!(client.permille(), Some(2 * 1000 / 19));
    }

    #[test]
    fn a_new_count_on_the_host_starts_over() {
        let mut host = Counter::default();
        let mut client = Loss::default();
        for seq in 0..100 {
            host.on_packet(seq, false);
        }
        client.on_answer(&host.tail());
        let mut fresh = Counter::default();
        fresh.on_packet(3, false);
        client.on_answer(&fresh.tail());
        assert_eq!(client.permille(), None);
    }

    #[test]
    fn path_tests_that_arrive_are_not_counted() {
        let mut host = Counter::default();
        host.on_packet(1, true);
        assert_eq!(host.tail(), [0; 8]);
    }
}
