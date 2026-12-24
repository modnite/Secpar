//! What the window does around a stream's end: closing it, its old size after full screen, and
//! the goodbye to the host when the app quits.
use secpar_client::session::Event;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{error::TryRecvError, Receiver};

/// macOS slides out of full screen for about a second and drops a new size meanwhile.
const SLIDE: Duration = Duration::from_millis(1500);
/// How long quitting waits for the stream to say goodbye.
pub const GOODBYE: Duration = Duration::from_millis(300);

#[derive(Default)]
pub struct Life {
    /// The close button already asked this stream to end.
    ending: bool,
    restore_at: Option<Instant>,
}
impl Life {
    /// Closing the window ends the stream and keeps the window. A second click, on a stream that
    /// doesn't end, closes it after all.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn close_ends_stream(&mut self, close: bool, streaming: bool) -> bool {
        if !streaming {
            self.ending = false;
        }
        close && streaming && !std::mem::replace(&mut self.ending, true)
    }

    /// The stream ended. True when the window can take its old size at once.
    pub fn ended(&mut self, was_fullscreen: bool, slides: bool, now: Instant) -> bool {
        self.restore_at = (was_fullscreen && slides).then(|| now + SLIDE);
        self.restore_at.is_none()
    }

    /// How long until the window can take its old size after `ended` said no. None: not waiting,
    /// also when another stream took the window first.
    pub fn restore_in(&mut self, streaming: bool, now: Instant) -> Option<Duration> {
        if streaming {
            self.restore_at = None;
        }
        let left = self.restore_at?.saturating_duration_since(now);
        if left.is_zero() {
            self.restore_at = None;
        }
        Some(left)
    }
}

/// Waits until the stream has said goodbye, at most `limit`. Its messages must be read meanwhile,
/// or it can't get to the end.
pub fn goodbye(events: &mut Receiver<Event>, limit: Duration) -> bool {
    let until = Instant::now() + limit;
    loop {
        match events.try_recv() {
            Ok(Event::Ended(_)) | Err(TryRecvError::Disconnected) => return true,
            Ok(_) => {}
            Err(TryRecvError::Empty) => std::thread::sleep(Duration::from_millis(5)),
        }
        if Instant::now() >= until {
            return false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_close_button_ends_the_stream_first() {
        let mut life = Life::default();
        assert!(!life.close_ends_stream(true, false), "no stream: the app closes");
        assert!(!life.close_ends_stream(false, true));
        assert!(life.close_ends_stream(true, true));
        assert!(!life.close_ends_stream(true, true), "a stuck stream can't hold the window");
        assert!(!life.close_ends_stream(false, false));
        assert!(life.close_ends_stream(true, true), "the next stream");
    }

    #[test]
    fn the_old_size_waits_for_the_slide() {
        let now = Instant::now();
        let mut life = Life::default();
        assert!(life.ended(false, true, now) && life.ended(true, false, now));
        assert_eq!(life.restore_in(false, now), None);
        assert!(!life.ended(true, true, now));
        assert_eq!(life.restore_in(false, now), Some(SLIDE));
        assert_eq!(life.restore_in(false, now + SLIDE), Some(Duration::ZERO));
        assert_eq!(life.restore_in(false, now + SLIDE), None, "once");
        assert!(!life.ended(true, true, now));
        assert_eq!(life.restore_in(true, now + SLIDE), None, "another stream");
        assert_eq!(life.restore_in(false, now + SLIDE), None);
    }

    #[test]
    fn quitting_waits_for_the_goodbye_but_not_long() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        std::thread::spawn(move || {
            for _ in 0..5 { tx.blocking_send(Event::Status("x".into())).unwrap(); }
            tx.blocking_send(Event::Ended("Disconnected".into())).unwrap();
        });
        assert!(goodbye(&mut rx, Duration::from_secs(10)));
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Event>(1);
        assert!(!goodbye(&mut rx, Duration::from_millis(30)));
        drop(tx);
        assert!(goodbye(&mut rx, Duration::from_secs(10)));
    }
}
