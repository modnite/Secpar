//! A client's camera on its way to the host: which pictures are taken from the camera ([Pace]), how
//! big they are for what the way up can carry ([Rate]), and how their numbers go on when another
//! camera takes over ([Numbers]). Android has the same rules in CamRate.kt.
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// JPEG quality and pictures a second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    pub quality: u8,
    pub fps: u32,
}

/// From about 14 Mbps down to about 2 Mbps.
pub const STEPS: [Step; 7] = [
    Step { quality: 70, fps: 30 },
    Step { quality: 60, fps: 30 },
    Step { quality: 50, fps: 30 },
    Step { quality: 45, fps: 24 },
    Step { quality: 40, fps: 20 },
    Step { quality: 35, fps: 15 },
    Step { quality: 30, fps: 10 },
];
/// Where a camera starts when the host is not on the local network.
const REMOTE: usize = 3;
const HOLD: Duration = Duration::from_secs(5);
const LONGEST_HOLD: Duration = Duration::from_secs(60);
const WINDOW: Duration = Duration::from_secs(1);
/// Windows, so about 30 seconds.
const REMEMBER: usize = 30;

/// Follows the loss and the queue on the way up. A camera picture is dozens of packets and one lost
/// packet drops it, and the same packets hold up input, so the pictures get smaller early and grow
/// back slowly.
#[derive(Debug)]
pub struct Rate {
    step: usize,
    window: Instant,
    sent: u32,
    lost: u32,
    /// The quickest answer in the window: one slow answer is not a queue.
    quickest_ms: Option<u16>,
    /// The same for the windows before it. What an answer takes above the quickest of them is a queue;
    /// they are forgotten after [REMEMBER], as another way to the host has another time.
    before_ms: VecDeque<u16>,
    clean_since: Instant,
    raised: Option<Instant>,
    hold: Duration,
}

impl Rate {
    pub fn new(local: bool, now: Instant) -> Rate {
        Rate { step: if local { 0 } else { REMOTE }, window: now, sent: 0, lost: 0, quickest_ms: None, before_ms: VecDeque::new(), clean_since: now, raised: None, hold: HOLD }
    }

    pub fn step(&self) -> Step {
        STEPS[self.step]
    }

    /// One probe answer: packets that should have reached the host since the last one, how many did
    /// not, and how long this answer took.
    pub fn answer(&mut self, now: Instant, sent: u32, lost: u32, rtt_ms: u16) -> Step {
        self.sent += sent;
        self.lost += lost;
        let quickest = self.quickest_ms.map_or(rtt_ms, |q| q.min(rtt_ms));
        self.quickest_ms = Some(quickest);
        if now.duration_since(self.window) < WINDOW {
            return self.step();
        }
        let share = self.lost as u64 * 1000 / self.sent.max(1) as u64;
        // A lone lost packet is no sign of a full link.
        let share = if self.lost < 2 { 0 } else { share };
        self.before_ms.push_back(quickest);
        if self.before_ms.len() > REMEMBER {
            self.before_ms.pop_front();
        }
        let queue = quickest - self.before_ms.iter().min().unwrap_or(&quickest);
        (self.window, self.sent, self.lost, self.quickest_ms) = (now, 0, 0, None);
        let down = if share >= 50 || queue >= 100 { 2 } else if share >= 10 || queue >= 40 { 1 } else { 0 };
        if down > 0 {
            // The step up was too much: wait longer before the next try.
            if self.raised.take().is_some_and(|t| now.duration_since(t) < Duration::from_secs(10)) {
                self.hold = (self.hold * 2).min(LONGEST_HOLD);
            }
            self.step = (self.step + down).min(STEPS.len() - 1);
            self.clean_since = now;
        } else if self.step > 0 && now.duration_since(self.clean_since) >= self.hold {
            self.step -= 1;
            self.raised = Some(now);
            self.clean_since = now;
        } else if self.step == 0 && now.duration_since(self.clean_since) >= LONGEST_HOLD {
            self.hold = HOLD;
        }
        self.step()
    }
}

/// Picks the pictures to send so that they come `fps` a second. A camera's own pictures never come
/// evenly, so one a little early still counts; a fixed gap dropped every such picture.
#[derive(Debug, Default)]
pub struct Pace {
    next: Option<Instant>,
}

impl Pace {
    pub fn due(&mut self, now: Instant, fps: u32) -> bool {
        let gap = Duration::from_secs(1) / fps.max(1);
        let Some(next) = self.next else {
            self.next = Some(now + gap);
            return true;
        };
        if now + gap / 3 < next {
            return false;
        }
        // Behind by more than a picture: go on from here instead of catching up in a burst.
        self.next = Some(if now > next + gap { now + gap } else { next + gap });
        true
    }

    /// How long until the next picture may be taken, for a camera that is asked for pictures.
    pub fn wait(&self, now: Instant) -> Duration {
        self.next.map_or(Duration::ZERO, |n| n.saturating_duration_since(now))
    }
}

/// Every capture counts its packets from 0. The host drops what is older than the newest it has
/// shown, so a second capture in the same stream goes on where the one before it stopped.
#[derive(Debug, Default)]
pub struct Numbers {
    base: u32,
    next: u32,
}

impl Numbers {
    /// Another capture takes over.
    pub fn restart(&mut self) {
        self.base = self.next;
    }

    pub fn number(&mut self, own: u32) -> u32 {
        let n = self.base.wrapping_add(own);
        self.next = n.wrapping_add(1);
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thirty_fps_camera_with_uneven_pictures_loses_none() {
        let start = Instant::now();
        let mut pace = Pace::default();
        let kept = (0..300u64)
            .filter(|i| {
                let jitter = [0i64, 4, -5, 3, -4][(*i % 5) as usize];
                let at = (*i as i64 * 33_333 / 1000 + 10 + jitter) as u64;
                pace.due(start + Duration::from_millis(at), 30)
            })
            .count();
        assert!(kept >= 298, "kept {kept} of 300");
    }

    #[test]
    fn a_sixty_fps_camera_is_halved_and_a_lower_step_thins_out() {
        for (fps, want) in [(30, 300), (15, 150), (10, 100)] {
            let start = Instant::now();
            let mut pace = Pace::default();
            let kept = (0..600u64).filter(|i| pace.due(start + Duration::from_micros(i * 16_667), fps)).count();
            assert!(kept.abs_diff(want) <= want / 20, "{fps} fps kept {kept}");
        }
    }

    fn run(rate: &mut Rate, from: Instant, seconds: u64, lost: u32, queue: u16) -> Instant {
        for i in 1..=seconds * 2 {
            rate.answer(from + Duration::from_millis(i * 500), 1000, lost, queue);
        }
        from + Duration::from_secs(seconds)
    }

    #[test]
    fn loss_on_the_way_up_makes_pictures_smaller_and_a_clean_link_brings_them_back() {
        let t = Instant::now();
        let mut rate = Rate::new(true, t);
        assert_eq!(rate.step(), STEPS[0]);
        let t = run(&mut rate, t, 3, 80, 0);
        assert_eq!(rate.step(), STEPS[6], "8% loss");
        let t = run(&mut rate, t, 4, 0, 5);
        assert_eq!(rate.step(), STEPS[6], "not at once");
        run(&mut rate, t, 40, 0, 5);
        assert_eq!(rate.step(), STEPS[0]);
    }

    #[test]
    fn a_step_up_that_fails_waits_longer_the_next_time() {
        let t = Instant::now();
        let mut rate = Rate::new(false, t);
        let t = run(&mut rate, t, 6, 0, 0);
        assert_eq!(rate.step(), STEPS[2]);
        let t = run(&mut rate, t, 1, 0, 60);
        assert_eq!(rate.step(), STEPS[3], "a queue after the step up");
        let t = run(&mut rate, t, 7, 0, 0);
        assert_eq!(rate.step(), STEPS[3], "still waiting");
        run(&mut rate, t, 5, 0, 0);
        assert_eq!(rate.step(), STEPS[2]);
    }

    #[test]
    fn one_lost_packet_or_one_slow_answer_changes_nothing() {
        let t = Instant::now();
        let mut rate = Rate::new(true, t);
        rate.answer(t + Duration::from_millis(500), 10, 1, 200);
        rate.answer(t + Duration::from_millis(1000), 10, 0, 3);
        assert_eq!(rate.step(), STEPS[0]);
    }

    #[test]
    fn a_longer_way_to_the_host_is_not_taken_for_a_queue_for_ever() {
        let t = Instant::now();
        let mut rate = Rate::new(true, t);
        let t = run(&mut rate, t, 10, 0, 5);
        let t = run(&mut rate, t, 20, 0, 90);
        assert_eq!(rate.step(), STEPS[6]);
        run(&mut rate, t, 200, 0, 90);
        assert_eq!(rate.step(), STEPS[0]);
    }

    #[test]
    fn a_second_capture_goes_on_counting() {
        let mut n = Numbers::default();
        assert_eq!([n.number(0), n.number(1), n.number(4)], [0, 1, 4]);
        n.restart();
        assert_eq!([n.number(0), n.number(1)], [5, 6]);
        n.restart();
        n.restart();
        assert_eq!(n.number(0), 7);
    }
}
