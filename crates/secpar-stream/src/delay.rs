//! Where a stream's delay comes from. The host times each frame's way through it and puts the
//! averages after its probe answer (bytes 32-37); the client adds the way over the network, which
//! it gets from the capture time each frame carries. Older hosts send no times of their own: the
//! client then knows only host and network together.

use std::collections::VecDeque;

/// Host side: one viewer's frames, from capture to their last packet.
#[derive(Default, Debug)]
pub struct HostTimes {
    sum: [u64; 3],
    n: u64,
}

impl HostTimes {
    /// One frame, by the host's clock (µs): captured, handed to the encoder, encoded, sent.
    pub fn add(&mut self, capture: u64, encode: u64, encoded: u64, sent: u64) {
        if capture == 0 || encode < capture || encoded < encode || sent < encoded {
            return;
        }
        for (sum, part) in self.sum.iter_mut().zip([encode - capture, encoded - encode, sent - encoded]) {
            *sum += part;
        }
        self.n += 1;
    }

    /// The 6 bytes that follow the probe answer: capture, encode and send, averaged since the last
    /// call, in tenths of a millisecond. All zero without frames.
    pub fn tail(&mut self) -> [u8; 6] {
        let mut t = [0u8; 6];
        for (bytes, sum) in t.chunks_exact_mut(2).zip(self.sum) {
            bytes.copy_from_slice(&((sum / self.n.max(1) + 50) / 100).min(u16::MAX as u64).to_be_bytes()[6..]);
        }
        *self = Self::default();
        t
    }
}

/// The delay up to a frame's arrival, in ms.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Arrival {
    /// Capture, encode and send; None from hosts that don't time themselves.
    pub host: Option<[f32; 3]>,
    /// The way here, until the frame is complete. Without `host`, the host's part is in it.
    pub network: f32,
}

/// Client side.
#[derive(Default, Debug)]
pub struct Delay {
    /// Probe answers of the last 10 s: when, round trip, host clock minus ours.
    clock: VecDeque<(u64, u64, i64)>,
    host: Option<[f32; 3]>,
    sum: i64,
    n: i64,
    total: Option<f32>,
}

/// How much of each new average goes into the shown number.
const STEP: f32 = 0.3;

impl Delay {
    /// A probe answer: our clock, its round trip, the host's clock in it and its bytes from 32 on.
    pub fn answer(&mut self, now_us: u64, rtt_us: u64, host_us: u64, tail: &[u8]) {
        self.clock.push_back((now_us, rtt_us, host_us as i64 + rtt_us as i64 / 2 - now_us as i64));
        while self.clock.len() > 32 || self.clock.front().is_some_and(|c| now_us.saturating_sub(c.0) > 10_000_000) {
            self.clock.pop_front();
        }
        let Some(t) = tail.get(..6) else { return };
        let parts = [0, 2, 4].map(|i| u16::from_be_bytes([t[i], t[i + 1]]) as f32 / 10.);
        if parts != [0.; 3] {
            self.host = Some(self.host.map_or(parts, |old| std::array::from_fn(|i| old[i] + (parts[i] - old[i]) * STEP)));
        }
    }

    /// A complete frame arrived.
    pub fn frame(&mut self, now_us: u64, capture_us: u64) {
        // The quickest answer has the least queueing in it, so half of it is closest to one way.
        let Some((_, _, offset)) = self.clock.iter().min_by_key(|c| c.1) else { return };
        let took = now_us as i64 + offset - capture_us as i64;
        if (0..5_000_000).contains(&took) {
            self.sum += took;
            self.n += 1;
        }
    }

    /// The numbers to show now; None before the first frames and answers.
    pub fn arrival(&mut self) -> Option<Arrival> {
        if self.n > 0 {
            let ms = self.sum as f32 / self.n as f32 / 1000.;
            self.total = Some(self.total.map_or(ms, |old| old + (ms - old) * STEP));
            (self.sum, self.n) = (0, 0);
        }
        let total = self.total?;
        Some(Arrival { host: self.host, network: (total - self.host.map_or(0., |h| h.iter().sum())).max(0.) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_and_network_parts_add_up_across_two_clocks() {
        let (mut host, mut client) = (HostTimes::default(), Delay::default());
        let (ahead, rtt) = (90_000_000u64, 6_000u64);
        assert_eq!(client.arrival(), None);
        for n in 1..60u64 {
            let capture = ahead + n * 16_667;
            host.add(capture, capture + 2_000, capture + 6_000, capture + 11_000);
            let here = capture + 11_000 + rtt / 2 - ahead;
            client.frame(here, capture);
            if n % 10 == 0 {
                client.answer(here, rtt, here + ahead - rtt / 2, &host.tail());
                client.arrival();
            }
        }
        let a = client.arrival().unwrap();
        assert_eq!(a.host, Some([2., 4., 5.]));
        assert!((a.network - 3.).abs() < 0.01, "{a:?}");
    }

    #[test]
    fn an_older_host_gives_one_number_and_a_still_screen_keeps_the_last() {
        let mut client = Delay::default();
        client.answer(1_000_000, 4_000, 5_000_000 - 2_000, &[]);
        client.frame(1_000_000, 5_000_000 - 20_000);
        assert_eq!(client.arrival(), Some(Arrival { host: None, network: 20. }));
        client.answer(1_500_000, 4_000, 5_498_000, &HostTimes::default().tail());
        assert_eq!(client.arrival(), Some(Arrival { host: None, network: 20. }));
    }
}
