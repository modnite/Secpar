//! One capture of the computer's sound for everyone watching it, and nothing sent while it is
//! silent. Each viewer used to run a capture and an encoder of its own, and every one of them
//! sent 100 packets a second whether or not anything was playing.
use crate::audio::FRAME;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Samples below this (-80 dBFS) can't be heard.
const QUIET: f32 = 1e-4;
/// Silent 10 ms frames sent before sending stops. Long enough that the pauses inside speech or
/// between a program's sounds don't each empty the client's buffer.
const HOLD: u32 = 200;
/// Silent frames sent at once ahead of the first sound, so a client starts with a buffer instead
/// of building one up during that sound.
const LEAD: u64 = 2;
/// Packets a viewer's thread may fall behind before it loses some.
const QUEUE: usize = 16;

/// Leaves out long silence, before encoding: the encoder and the clients' decoders skip the same
/// frames and stay in step, so sound returns whole and without a click.
#[derive(Default)]
pub struct SilenceGate {
    quiet: u32,
}
impl SilenceGate {
    /// The frames to encode now that this one was captured: none in a long silence, the frame
    /// itself, or a short lead-in and the frame when sound returns.
    pub fn frame(&mut self, pcm: Vec<f32>, capture_us: u64) -> Vec<(Vec<f32>, u64)> {
        if pcm.iter().all(|s| s.abs() < QUIET) {
            self.quiet = self.quiet.saturating_add(1);
            return if self.quiet > HOLD { vec![] } else { vec![(pcm, capture_us)] };
        }
        let mut out = Vec::new();
        if std::mem::take(&mut self.quiet) > HOLD {
            out.extend((1..=LEAD).rev().map(|n| (vec![0.0; FRAME * 2], capture_us.saturating_sub(n * 10_000))));
        }
        out.push((pcm, capture_us));
        out
    }
}

/// Whether a client's REPORT says it isn't playing the sound (byte 16, bit 0; absent from older
/// clients, which always get it).
pub fn report_muted(report: &[u8]) -> bool {
    report.get(16).is_some_and(|flags| flags & 1 != 0)
}

/// Whether a client's REPORT asks for every sound packet twice (byte 16, bit 2; absent from clients
/// that don't know such packets).
pub fn report_twice(report: &[u8]) -> bool {
    report.get(16).is_some_and(|flags| flags & 4 != 0)
}

enum Event {
    /// An AUDIO packet's plaintext: `captureUs` u64, then one Opus packet.
    Packet(Arc<[u8]>),
    Failed(String),
}
struct State {
    listeners: Vec<(u64, SyncSender<Event>)>,
    /// The running capture's stop flag; None when nobody listens.
    capture: Option<Arc<AtomicBool>>,
}
/// The host's one sound capture and the viewers it goes to. The first viewer starts it, the last
/// one to leave ends it.
pub struct Hub {
    next: AtomicU64,
    state: Mutex<State>,
}
impl Default for Hub {
    fn default() -> Self { Self::new() }
}
impl Hub {
    pub const fn new() -> Self {
        Self { next: AtomicU64::new(0), state: Mutex::new(State { listeners: Vec::new(), capture: None }) }
    }
    /// Listens to the computer's sound. `start` runs only when no capture is: it must start one on
    /// a thread of its own with the [`Feed`] it is given.
    pub fn join(&'static self, start: impl FnOnce(Feed)) -> Listener {
        let (tx, rx) = sync_channel(QUEUE);
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let mut s = self.state.lock().unwrap();
        s.listeners.push((id, tx));
        let feed = s.capture.is_none().then(|| {
            let stop = Arc::new(AtomicBool::new(false));
            s.capture = Some(stop.clone());
            Feed { hub: self, stop }
        });
        drop(s);
        if let Some(feed) = feed { start(feed); }
        Listener { hub: self, id, rx }
    }
}

/// The capture's end of the [`Hub`]. Dropping it ends the sound of everyone still listening.
pub struct Feed {
    hub: &'static Hub,
    stop: Arc<AtomicBool>,
}
impl Feed {
    /// Set once nobody listens any more.
    pub fn stop(&self) -> &AtomicBool { &self.stop }
    pub fn send(&self, opus: &[u8], capture_us: u64) {
        let packet: Arc<[u8]> = [&capture_us.to_be_bytes(), opus].concat().into();
        let s = self.hub.state.lock().unwrap();
        // a capture that is ending must not play into the next one's viewers
        if self.stop.load(Ordering::Relaxed) { return; }
        for (_, l) in &s.listeners { let _ = l.try_send(Event::Packet(packet.clone())); }
    }
    /// The capture ended with an error for the viewers to see.
    pub fn fail(self, error: &str) {
        let s = self.hub.state.lock().unwrap();
        if self.stop.load(Ordering::Relaxed) { return; }
        for (_, l) in &s.listeners { let _ = l.try_send(Event::Failed(error.into())); }
    }
}
impl Drop for Feed {
    fn drop(&mut self) {
        let mut s = self.hub.state.lock().unwrap_or_else(|e| e.into_inner());
        if !self.stop.swap(true, Ordering::Relaxed) {
            s.capture = None;
            s.listeners.clear();
        }
    }
}

/// One viewer's end of the [`Hub`].
pub struct Listener {
    hub: &'static Hub,
    id: u64,
    rx: Receiver<Event>,
}
impl Listener {
    /// Passes the sound on until `stop`, or until the capture ends (with its error, if any).
    /// `send(number, plaintext, before)` returns whether the packet went out. Numbers count only sent
    /// packets, so a jump in capture time without one in the numbers tells a client that the host
    /// was silent, not that packets were lost. Nothing goes to a viewer while `muted`. While `twice`,
    /// `before` is the packet sent before this one, to go out with it again.
    pub fn play(&self, stop: &AtomicBool, muted: &AtomicBool, twice: &AtomicBool, mut send: impl FnMut(u32, &[u8], Option<&[u8]>) -> bool) -> Result<(), String> {
        let mut number = 0u32;
        let mut before = None::<Arc<[u8]>>;
        while !stop.load(Ordering::Relaxed) {
            match self.rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Event::Packet(p)) => {
                    if muted.load(Ordering::Relaxed) { continue; }
                    let again = before.as_deref().filter(|_| twice.load(Ordering::Relaxed));
                    let sent = send(number, &p, again);
                    if sent { number = number.wrapping_add(1); before = Some(p); }
                }
                Ok(Event::Failed(e)) => return Err(e),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        Ok(())
    }
}
impl Drop for Listener {
    fn drop(&mut self) {
        let mut s = self.hub.state.lock().unwrap_or_else(|e| e.into_inner());
        s.listeners.retain(|(id, _)| *id != self.id);
        if s.listeners.is_empty() {
            if let Some(stop) = s.capture.take() { stop.store(true, Ordering::Relaxed); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn hub() -> &'static Hub { Box::leak(Box::default()) }
    fn sound() -> Vec<f32> { vec![0.1; FRAME * 2] }
    fn silence() -> Vec<f32> { vec![0.0; FRAME * 2] }

    #[test]
    fn long_silence_is_left_out_and_sound_returns_whole_after_a_lead_in() {
        let mut g = SilenceGate::default();
        assert_eq!(g.frame(sound(), 1_000_000).len(), 1);
        let sent: usize = (1..=1_000u64).map(|n| g.frame(silence(), 1_000_000 + n * 10_000).len()).sum();
        assert_eq!(sent, HOLD as usize);
        let mut first = silence();
        first[FRAME * 2 - 1] = 0.5; // sound begins in the frame's last sample
        let back = g.frame(first.clone(), 20_000_000);
        assert_eq!(back.iter().map(|f| f.1).collect::<Vec<_>>(), [19_980_000, 19_990_000, 20_000_000]);
        assert_eq!(back[2].0, first);
        assert_eq!(g.frame(sound(), 20_010_000).len(), 1);
    }
    #[test]
    fn a_short_pause_is_sent_as_it_is() {
        let mut g = SilenceGate::default();
        g.frame(sound(), 0);
        for n in 1..=100u64 { assert_eq!(g.frame(silence(), n * 10_000).len(), 1); }
        assert_eq!(g.frame(sound(), 1_010_000).len(), 1, "no lead-in: nothing was left out");
    }
    #[test]
    fn viewers_share_one_capture_and_the_last_one_ends_it() {
        let h = hub();
        let mut feeds = Vec::new();
        let a = h.join(|f| feeds.push(f));
        let b = h.join(|_| panic!("a capture is already running"));
        feeds[0].send(b"opus", 7);
        let (stop, on, off) = (AtomicBool::new(false), AtomicBool::new(false), AtomicBool::new(true));
        a.play(&stop, &on, &on, |n, p, _| {
            assert_eq!((n, p), (0, [&7u64.to_be_bytes()[..], b"opus"].concat().as_slice()));
            stop.store(true, Ordering::Relaxed);
            true
        }).unwrap();
        // a muted viewer gets nothing, and its numbers don't move
        let b = std::thread::scope(|s| {
            stop.store(false, Ordering::Relaxed);
            let (stop, off) = (&stop, &off);
            let playing = s.spawn(move || { b.play(stop, off, off, |_, _, _| panic!("muted")).unwrap(); b });
            std::thread::sleep(Duration::from_millis(50));
            stop.store(true, Ordering::Relaxed);
            playing.join().unwrap()
        });
        drop(a);
        assert!(!feeds[0].stop().load(Ordering::Relaxed));
        drop(b);
        assert!(feeds[0].stop().load(Ordering::Relaxed));
        // the next viewer gets a capture of its own while the old one is still closing
        let c = h.join(|f| feeds.push(f));
        assert_eq!(feeds.len(), 2);
        feeds[0].send(b"old", 1);
        drop(feeds.remove(0));
        assert!(!feeds[0].stop().load(Ordering::Relaxed));
        feeds[0].send(b"new", 2);
        stop.store(false, Ordering::Relaxed);
        c.play(&stop, &on, &on, |_, p, _| { assert_eq!(&p[8..], b"new"); stop.store(true, Ordering::Relaxed); true }).unwrap();
    }
    #[test]
    fn a_failed_capture_tells_every_viewer_and_a_new_viewer_starts_again() {
        let h = hub();
        let mut feed = None;
        let (a, b) = (h.join(|f| feed = Some(f)), h.join(|_| panic!()));
        feed.take().unwrap().fail("no output");
        let (stop, muted) = (AtomicBool::new(false), AtomicBool::new(false));
        for l in [&a, &b] { assert_eq!(l.play(&stop, &muted, &muted, |_, _, _| true), Err("no output".into())); }
        let mut started = false;
        let c = h.join(|_| started = true); // the feed is dropped at once: capture ended
        assert!(started);
        assert_eq!(c.play(&stop, &muted, &muted, |_, _, _| true), Ok(()));
    }
    #[test]
    fn a_viewer_that_lost_packets_gets_each_one_twice() {
        let h = hub();
        let mut feed = None;
        let l = h.join(|f| feed = Some(f));
        let feed = feed.unwrap();
        for n in 0..4u64 { feed.send(&[n as u8 + 1], n * 10_000); }
        let (stop, muted, twice) = (AtomicBool::new(false), AtomicBool::new(false), AtomicBool::new(false));
        let mut got = Vec::new();
        l.play(&stop, &muted, &twice, |n, p, before| {
            assert_eq!(p[8], n as u8 + 1);
            got.push(before.map(|b| b[8]));
            twice.store(n >= 1, Ordering::Relaxed);
            stop.store(n == 3, Ordering::Relaxed);
            true
        }).unwrap();
        assert_eq!(got, [None, None, Some(2), Some(3)]);
        assert!(report_twice(&[&[0; 16][..], &[4]].concat()) && !report_twice(&[&[0; 16][..], &[3]].concat()));
        assert!(!report_twice(&[0xff; 16]));
    }
    #[test]
    fn only_reports_that_say_so_are_muted() {
        assert!(!report_muted(&[0xff; 16]));
        assert!(!report_muted(&[&[0; 16][..], &[2]].concat()));
        assert!(report_muted(&[&[0; 16][..], &[1]].concat()));
    }
}
