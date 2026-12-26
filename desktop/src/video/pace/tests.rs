use super::gate::*;
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::Mutex;

const REFRESH: Duration = Duration::from_micros(16_683);

fn pacer(gate: Option<Arc<Gate>>) -> Pacer {
    Pacer {
        #[cfg(target_os = "macos")]
        _link: mac::Clock::none(),
        gate,
        #[cfg(windows)]
        clock: None,
        last_tick: 0, released_at: None, behind: 0,
        faster: false, came: 0, counted: None, left: 0, even: false,
    }
}
/// A pacer on a clock the test turns, already running at 59.94 Hz.
fn clocked() -> (Pacer, Arc<Gate>, Instant) {
    // `nanos` counts from its first use. Another test may start it after `start` was taken, and then all times
    // here come out short.
    nanos(Instant::now());
    let start = Instant::now();
    let gate = Arc::new(Gate::default());
    gate.timing(0, REFRESH.as_nanos() as u64);
    gate.tick(nanos(start));
    (pacer(Some(gate.clone())), gate, start)
}
const LATER: Release = Release::Later(None);
const NOW: Release = Release::Now { skip: 0, again: None };

#[test]
fn a_pair_of_pictures_is_shown_on_two_refreshes() {
    let mut pace = pacer(None);
    let t = Instant::now();
    // The first asks for a frame for the second itself: nothing else draws one.
    assert!(matches!(pace.release_at(2, 60, t), Release::Now { skip: 0, again: Some(_) }));
    // The second of the pair, a moment later: held for the next refresh.
    match pace.release_at(1, 60, t) { Release::Later(Some(wait)) => assert!(wait <= Duration::from_millis(15)), _ => panic!("shown twice in one refresh") }
    assert!(matches!(pace.release_at(1, 60, t + Duration::from_millis(16)), Release::Now { .. }));
}

#[test]
fn a_standing_backlog_is_trimmed() {
    let mut pace = pacer(None);
    let mut skipped = 0;
    for _ in 0..(BEHIND_LIMIT * 2) {
        pace.released_at = None;
        if let Release::Now { skip: 1, again: None } = pace.release(2, 60) { skipped += 1; }
    }
    assert_eq!(skipped, 2);
    pace.released_at = None;
    assert!(matches!(pace.release(1, 60), Release::Now { skip: 0, again: None }));
}

#[test]
fn a_picture_in_a_used_refresh_draws_once_at_the_next() {
    let (mut pace, gate, t) = clocked();
    let now = nanos(t);
    assert!(gate.arrived(now), "the first picture of a refresh is drawn at once");
    assert_eq!(pace.release_at(1, 60, t), NOW);
    assert!(!gate.arrived(now), "the next one draws nothing yet");
    let t = t + REFRESH;
    assert!(gate.tick(nanos(t)), "its refresh does");
    assert_eq!(pace.release_at(1, 60, t), NOW);
    assert!(!gate.tick(nanos(t + REFRESH)), "and nothing more is drawn");
}

#[test]
fn a_stopped_clock_does_not_stop_the_picture() {
    let (mut pace, gate, t) = clocked();
    assert_eq!(pace.release_at(1, 60, t), NOW);
    assert_eq!(pace.release_at(1, 60, t + Duration::from_millis(90)), LATER);
    // No refresh for 100 ms: by time from here on, still one per refresh.
    let t = t + Duration::from_millis(101);
    assert!(gate.arrived(nanos(t)));
    assert!(matches!(pace.release_at(1, 60, t), Release::Now { .. }));
    assert!(matches!(pace.release_at(1, 60, t + Duration::from_millis(3)), Release::Later(Some(_))), "asks again itself");
    let t = t + Duration::from_millis(17);
    assert!(matches!(pace.release_at(2, 60, t), Release::Now { again: Some(_), .. }));
    // The clock is back.
    let t = t + Duration::from_millis(5);
    gate.tick(nanos(t));
    assert_eq!(pace.release_at(1, 60, t), NOW);
    assert_eq!(pace.release_at(1, 60, t), LATER);
}

#[test]
fn a_clock_that_never_started_paces_by_time() {
    let gate = Arc::new(Gate::default());
    let mut pace = pacer(Some(gate.clone()));
    let t = Instant::now();
    assert!(gate.arrived(nanos(t)));
    assert!(matches!(pace.release_at(2, 60, t), Release::Now { skip: 0, again: Some(_) }));
    assert!(matches!(pace.release_at(1, 60, t), Release::Later(Some(_))));
}

#[test]
fn the_window_follows_the_display_it_is_mostly_on() {
    let displays = [(1, [0., 0., 1920., 1080.]), (7, [1920., -200., 2560., 1440.])];
    assert_eq!(display_of([100., 100., 800., 600.], &displays), Some(1));
    assert_eq!(display_of([1700., 100., 800., 600.], &displays), Some(7));
    assert_eq!(display_of([1300., 100., 800., 600.], &displays), Some(1));
    assert_eq!(display_of([-5000., 0., 800., 600.], &displays), None);
    assert_eq!(display_of([0., 0., 800., 600.], &[]), None);
}

#[test]
fn the_link_is_remade_on_another_display_or_when_it_stops() {
    const S: u64 = 1_000_000_000;
    let mut watch = Watch::default();
    assert_eq!(watch.check(None, 1, true, S), Act::Recreate(1));
    assert_eq!(watch.check(Some(1), 1, true, S + S / 2), Act::Nothing, "it gets a second to start");
    assert_eq!(watch.check(Some(1), 1, false, 2 * S), Act::Nothing);
    assert_eq!(watch.check(Some(1), 7, false, 3 * S), Act::Rebind(7));
    assert_eq!(watch.check(Some(7), 7, false, 4 * S), Act::Nothing);
    // Stopped for an hour: tried again, ever less often.
    let tries = (0..7200).filter(|half| watch.check(Some(7), 7, true, 5 * S + half * S / 2) != Act::Nothing).count();
    assert!((100..=130).contains(&tries), "{tries}");
    assert_eq!(watch.check(Some(7), 7, false, 4000 * S), Act::Nothing);
    assert_eq!(watch.check(Some(7), 7, true, 4001 * S), Act::Recreate(7), "at once after it had worked");
}

#[test]
fn the_latch_comes_from_the_announced_refresh() {
    // Chromium's figures: called one and a half refreshes ahead, taken 1.5 ms before the one before.
    let period = 16_666_667;
    let latch = latch_in(period * 3 / 2, period);
    assert_eq!(latch, period / 2 - 1_500_000);
    assert_eq!(latch_wait(latch, period), (latch + 500_000) as u64);
    // Just missed: count at once rather than a refresh late.
    assert_eq!(latch_wait(-600_000, period), 0);
    // Another phase, and nonsense.
    assert!(latch_wait(latch - 10 * period, period) < period as u64);
    assert_eq!(latch_wait(5, 0), 0);
}

/// The whole of what the three threads share, driven through every order of their steps.
struct World { gate: Arc<Gate>, queue: Mutex<(Vec<u32>, Pacer)>, draws: AtomicUsize, frames: AtomicUsize, out: Mutex<Vec<(u64, u32)>>, ticks: AtomicUsize, now: Instant }
impl World {
    fn arrive(&self, picture: u32) {
        order::lock();
        self.queue.lock().unwrap().0.push(picture);
        order::unlocked();
        if self.gate.arrived(nanos(self.now)) { self.draws.fetch_add(1, SeqCst); }
    }
    fn refresh(&self) {
        let draw = self.gate.tick(nanos(self.now));
        self.ticks.fetch_add(1, SeqCst);
        if draw { self.draws.fetch_add(1, SeqCst); }
    }
    fn frame(&self) {
        self.frames.fetch_add(1, SeqCst);
        order::lock();
        {
            let mut q = self.queue.lock().unwrap();
            let waiting = q.0.len();
            if let Release::Now { skip, .. } = q.1.release_at(waiting, 60, self.now) {
                q.0.drain(..skip);
                let picture = q.0.remove(0);
                self.out.lock().unwrap().push((self.ticks.load(SeqCst) as u64, picture));
            }
        }
        order::unlocked();
    }
}

/// `used`: this refresh has already had a picture. `held`: one waits, with the next refresh to draw it.
fn threads(cuts: usize, used: bool, held: bool, jobs: &[&str]) -> usize {
    let world: std::cell::RefCell<Option<Arc<World>>> = Default::default();
    let pictures = u32::from(held) + jobs.iter().filter(|j| **j == "arrive").count() as u32 + 1;
    every_order_of(&world, cuts, used, held, jobs, pictures)
}
fn every_order_of(world: &std::cell::RefCell<Option<Arc<World>>>, cuts: usize, used: bool, held: bool, jobs: &[&str], pictures: u32) -> usize {
    order::every_order(cuts, || {
        let (pace, gate, now) = clocked();
        let w = Arc::new(World { gate, queue: Mutex::new((vec![1], pace)), draws: 0.into(), frames: 0.into(), out: Default::default(), ticks: 1.into(), now });
        w.frame();
        if held { w.arrive(2); assert_eq!(w.draws.load(SeqCst), 0); }
        if !used { w.refresh(); w.draws.store(0, SeqCst); w.gate.idle(); if held { w.draws.store(1, SeqCst); } }
        let mut next = if held { 3 } else { 2 };
        let run = jobs.iter().map(|job| {
            let w = w.clone();
            let picture = next;
            if *job == "arrive" { next += 1; }
            let job: String = job.to_string();
            Box::new(move || match job.as_str() { "arrive" => w.arrive(picture), "refresh" => w.refresh(), _ => w.frame() }) as Box<dyn FnOnce() + Send>
        }).collect();
        *world.borrow_mut() = Some(w);
        run
    }, |order| {
        let w = world.borrow_mut().take().unwrap();
        // The window draws what it was asked to; refreshes go on. Everything must come out, a
        // refresh each, with nothing else to wake the window.
        for _ in 0..pictures + 1 {
            while w.draws.load(SeqCst) > 0 { w.draws.fetch_sub(1, SeqCst); w.frame(); }
            // A picture waits only when this refresh has had one.
            assert!(w.gate.used() || w.queue.lock().unwrap().0.is_empty(), "a refresh late in order {order:?}");
            w.refresh();
        }
        let out = w.out.lock().unwrap().clone();
        assert_eq!(out.iter().map(|o| o.1).collect::<Vec<_>>(), (1..=pictures).collect::<Vec<_>>(), "order {order:?}");
        // At most one spare frame for each thread that met another in the middle.
        let spare = w.frames.load(SeqCst) - pictures as usize;
        assert!(spare <= jobs.len(), "{spare} spare frames in order {order:?}");
        assert!(!w.gate.tick(nanos(w.now)), "still drawing with nothing to show, order {order:?}");
    })
}

const ANY: usize = usize::MAX;
const STARTS: [(bool, bool); 4] = [(true, true), (true, false), (false, true), (false, false)];

#[test]
fn no_picture_is_forgotten_in_any_order() {
    let mut orders = 0;
    for (used, held) in STARTS {
        for pair in [["arrive", "refresh"], ["arrive", "frame"], ["refresh", "frame"]] { orders += threads(ANY, used, held, &pair); }
        orders += threads(2, used, held, &["arrive", "refresh", "frame"]);
    }
    println!("{orders} orders");
    assert!(orders > 500);
}

#[test]
#[ignore = "tens of thousands of orders, some minutes"]
fn no_picture_is_forgotten_with_all_three_threads_in_any_order() {
    let orders: usize = STARTS.map(|(used, held)| threads(ANY, used, held, &["arrive", "refresh", "frame"])).iter().sum();
    println!("{orders} orders");
}

/// A made-up display and network around the real clock and pacer. Pictures come with 2 ms of
/// jitter, a frame takes 0.3 ms to start and `draw` to swap, and the compositor takes the newest
/// swap 1.5 ms before the middle of the callback's refresh (Chromium's figures).
#[derive(Debug, Default)]
struct Seen { uneven: f64, shown: f64, lost: f64, frames: f64, delay: f64, delay_95: f64 }

fn simulate(fps: f64, hz: f64, draw: f64, at_latch: bool) -> Seen { simulated(fps, hz, draw, at_latch, false) }

fn simulated(fps: f64, hz: f64, draw: f64, at_latch: bool, even: bool) -> Seen {
    const SECONDS: f64 = 40.;
    let mut total = Seen::default();
    for run in 0..8u64 {
        let mut seed = run + 1;
        let mut random = move || { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; (seed % 1_000_000) as f64 / 1e6 };
        let refresh = 1. / hz;
        let latch = refresh / 2. - 0.0015;
        let shift = if at_latch { latch + 0.0005 } else { 0. };
        let (mut events, mut before) = (Vec::new(), 0.);
        for i in 0..(fps * SECONDS) as usize {
            before = f64::max(before + 1e-4, (i as f64 + run as f64 / 8.) / fps + 0.02 - 0.002 * random().max(1e-6).ln());
            events.push((before, Some(i)));
        }
        let arrived: Vec<f64> = events.iter().map(|e| e.0).collect();
        events.extend((1..(SECONDS * hz) as usize).map(|k| (k as f64 * refresh + shift, None)));
        events.sort_by(|a, b| a.0.total_cmp(&b.0));
        let gate = Arc::new(Gate::default());
        gate.timing(0, (refresh * 1e9) as u64);
        let mut pace = pacer(Some(gate.clone()));
        pace.even = even;
        let zero = Instant::now();
        let at = |t: f64| zero + Duration::from_secs_f64(t);
        let (mut queue, mut swaps, mut frames) = (std::collections::VecDeque::new(), Vec::new(), 0u32);
        for (t, picture) in events {
            let ask = match picture {
                None => gate.tick(nanos(at(t))),
                Some(i) => { queue.push_back(i); if queue.len() > 3 { queue.pop_front(); } gate.arrived(nanos(at(t))) }
            };
            if !ask { continue; }
            frames += 1;
            if let Release::Now { skip, .. } = pace.release_at(queue.len(), fps as u32, at(t)) {
                queue.drain(..skip);
                swaps.push((t + 0.0003 + draw * (0.7 + 0.6 * random()), queue.pop_front().unwrap()));
            }
        }
        // What was on screen at each refresh.
        let (mut last, mut uneven) = (0, 0u32);
        let (mut shown, mut lost, mut delays, mut swaps) = (0u32, 0u32, Vec::new(), swaps.into_iter().peekable());
        for k in 0..(SECONDS * hz) as usize {
            let taken = k as f64 * refresh + latch;
            let mut newest = None;
            while let Some((_, i)) = swaps.next_if(|s| s.0 <= taken) { lost += u32::from(newest.is_some()); newest = Some(i); }
            if let Some(i) = newest { uneven += u32::from((k - last) as f64 != (hz / fps).round()); last = k; shown += 1; delays.push((taken + refresh - arrived[i]) * 1e3); }
        }
        delays.sort_by(f64::total_cmp);
        total.uneven += uneven as f64 / shown as f64 / 8.;
        total.shown += shown as f64 / SECONDS / 8.;
        total.lost += lost as f64 / SECONDS / 8.;
        total.frames += frames as f64 / SECONDS / 8.;
        total.delay += delays[delays.len() / 2] / 8.;
        total.delay_95 += delays[delays.len() * 95 / 100] / 8.;
    }
    total
}

#[test]
fn a_made_up_display_gets_its_pictures() {
    for draw in [0.0015, 0.003, 0.005] {
        for (fps, hz) in [(60., 60.), (60., 59.94), (60., 120.), (60., 144.), (120., 60.), (120., 120.), (30., 60.)] {
            for at_latch in [false, true] {
                let s = simulate(fps, hz, draw, at_latch);
                println!("draw {:.1} ms, {fps} on {hz}{}: shown {:.1} lost {:.1} frames {:.0} delay {:.0}/{:.0} ms", draw * 1e3, if at_latch { " at latch" } else { "" }, s.shown, s.lost, s.frames, s.delay, s.delay_95);
                // One frame for each picture shown, never one for a picture that has to wait.
                assert!(s.frames <= f64::min(fps, hz) * 1.02, "{fps} on {hz}: {s:?}");
            }
        }
    }
}

#[test]
fn even_motion_keeps_each_picture_up_equally_long() {
    for (fps, hz) in [(60., 120.), (60., 119.88), (30., 60.)] {
        let (fast, even) = (simulated(fps, hz, 0.0015, false, false), simulated(fps, hz, 0.0015, false, true));
        println!("{fps} on {hz}: {fast:?} {even:?}");
        assert!(even.uneven < fast.uneven / 2., "{fps} on {hz}: {fast:?} {even:?}");
        assert!(even.shown > fps * 0.99 && even.delay < fast.delay + 1500. / hz, "{fast:?} {even:?}");
    }
    // Nothing to even out.
    for (fps, hz) in [(60., 60.), (60., 144.), (120., 60.)] {
        assert_eq!(simulated(fps, hz, 0.0015, false, true).delay, simulate(fps, hz, 0.0015, false).delay, "{fps} on {hz}");
    }
}

/// What a 60 Hz display shows of pictures that come at `at` (ms): how many are skipped after the
/// first two seconds, and how many wait at most behind the one shown.
fn on_60hz(at: &[f64], keep: usize) -> (usize, usize) {
    let (mut pace, start, refresh) = (pacer(None), Instant::now(), 1000.0 / 60.0);
    let (mut waiting, mut next, mut skipped, mut most) = (0, 0, 0, 0);
    for n in 1..(at.last().unwrap() / refresh) as usize {
        let now = n as f64 * refresh;
        let settled = now > 2000.0;
        while next < at.len() && at[next] <= now {
            waiting += 1; next += 1;
            if waiting > keep { waiting = keep; if settled { skipped += 1; } }
            pace.count(start + Duration::from_secs_f64(at[next - 1] / 1000.0), waiting, Duration::from_secs_f64(refresh / 1000.0));
        }
        if waiting == 0 { pace.behind = 0; continue; }
        let skip = pace.skip(waiting);
        waiting -= 1 + skip;
        if settled { skipped += skip; most = most.max(waiting); }
    }
    (skipped, most)
}
#[test]
fn a_60_fps_game_in_a_120_fps_stream_loses_nothing_to_jitter() {
    // Every fifth picture misses its refresh and arrives together with the next.
    let at: Vec<f64> = (0..600).map(|n| n as f64 * 1000.0 / 60.0 + if n % 5 == 0 { 20.0 } else { 4.0 }).collect();
    assert_eq!(on_60hz(&at, 3).0, 0);
}
#[test]
fn a_true_120_fps_stream_shows_the_newest_on_60_hz() {
    let at: Vec<f64> = (0..1200).map(|n| n as f64 * 1000.0 / 120.0 + 1.0).collect();
    let (skipped, waiting) = on_60hz(&at, 3);
    assert_eq!(waiting, 0, "nothing older is left for the next refresh");
    assert!(skipped > 400);
}
