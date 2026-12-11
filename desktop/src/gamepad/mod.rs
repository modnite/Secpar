//! Physical controller capture for the desktop client. A background thread polls the system's
//! controllers (SDL on Windows and macOS, evdev on Linux) while a stream is open and sends changes
//! directly to the session input channel.

pub mod logic;
pub mod map;

#[cfg(target_os = "linux")]
pub mod evdev;
#[cfg(any(windows, target_os = "macos"))]
pub(crate) mod sdl;
#[cfg(windows)]
pub mod xinput;

use logic::{coalesce, Hub, Out, State};
use secpar_client::session::Command;
use tokio::sync::mpsc;
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// Where controller state comes from. Keys identify one physical device while it stays plugged in.
pub trait Source {
    fn poll(&mut self) -> Vec<(u64, State)>;
    fn rumble(&mut self, key: u64, lo: u8, hi: u8);
    /// Stops all vibration.
    fn silence(&mut self);
}

fn make_source() -> Option<Box<dyn Source>> {
    #[cfg(windows)]
    return sdl::Sdl::open().map(|source| Box::new(source) as Box<dyn Source>)
        .or_else(|| xinput::XInput::load().map(|source| Box::new(source) as Box<dyn Source>));
    #[cfg(target_os = "macos")]
    return sdl::Sdl::open().map(|source| Box::new(source) as Box<dyn Source>);
    #[cfg(target_os = "linux")]
    return Some(Box::new(evdev::Evdev::new()));
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    None
}

#[derive(Default)]
struct Shared {
    mode: AtomicU8,
    stop: AtomicBool,
    pending: Mutex<Pending>,
    rumble: Mutex<Vec<(u8, u8, u8)>>,
    pads: AtomicUsize,
}

#[derive(Default)]
struct Pending {
    session: usize,
    messages: Vec<Out>,
    input: Option<mpsc::Sender<Command>>,
}

const IDLE: u8 = 0;
const BACKGROUND: u8 = 1;
const FOCUSED: u8 = 2;

#[derive(Default)]
pub struct Runner {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Runner {
    /// Focus controls input, while the stream controls the lifetime of the pad mappings.
    /// `wake` updates the UI when the number of connected controllers changes.
    pub fn set_stream(&mut self, connected: bool, focused: bool, wake: impl Fn() + Send + 'static) {
        self.set_stream_with(connected, focused, wake, make_source);
    }

    /// Like `set_stream` with a chosen source, for tests.
    pub fn set_stream_with(
        &mut self,
        connected: bool,
        focused: bool,
        wake: impl Fn() + Send + 'static,
        make: impl FnOnce() -> Option<Box<dyn Source>> + Send + 'static,
    ) {
        let mode = if !connected { IDLE } else if focused { FOCUSED } else { BACKGROUND };
        if self.shared.mode.load(Ordering::Relaxed) != mode {
            let mut pending = self.shared.pending.lock().unwrap();
            if mode == BACKGROUND {
                pending.messages.retain(|message| !matches!(message, Out::State(_, state) if !state.is_neutral()));
            } else if mode == IDLE {
                pending.messages.clear();
                pending.input = None;
            }
            self.shared.mode.store(mode, Ordering::Relaxed);
            if let Some(thread) = &self.thread {
                thread.thread().unpark();
            }
        }
        if connected && self.thread.is_none() {
            let shared = self.shared.clone();
            self.thread = std::thread::Builder::new().name("secpar-pads".into()).spawn(move || run(shared, wake, make)).ok();
        }
    }

    /// Start a new stream without carrying pad messages or mappings over from the old stream.
    pub fn reset_session(&self, input: mpsc::Sender<Command>) {
        let mut pending = self.shared.pending.lock().unwrap();
        self.shared.mode.store(IDLE, Ordering::Relaxed);
        pending.session = pending.session.wrapping_add(1);
        pending.messages.clear();
        pending.input = Some(input);
        self.shared.pads.store(0, Ordering::Relaxed);
        self.shared.rumble.lock().unwrap().clear();
    }

    /// Rumble from the host for pad `id` (0..=3).
    pub fn rumble(&self, id: u8, lo: u8, hi: u8) {
        let mut q = self.shared.rumble.lock().unwrap();
        q.retain(|r| r.0 != id);
        q.push((id, lo, hi));
    }

    /// Controllers currently forwarded.
    pub fn connected(&self) -> usize {
        self.shared.pads.load(Ordering::Relaxed)
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            let _ = t.join();
        }
    }
}

#[cfg(windows)]
struct FastTimer(bool);
#[cfg(windows)]
impl FastTimer {
    fn set(&mut self, on: bool) {
        use windows_sys::Win32::Media::{timeBeginPeriod, timeEndPeriod};
        if on != self.0 {
            // SAFETY: balanced begin / end calls for a 1 ms timer resolution.
            unsafe { if on { timeBeginPeriod(1) } else { timeEndPeriod(1) } };
            self.0 = on;
        }
    }
}
#[cfg(windows)]
impl Drop for FastTimer {
    fn drop(&mut self) {
        self.set(false);
    }
}

fn run(shared: Arc<Shared>, wake: impl Fn(), make: impl FnOnce() -> Option<Box<dyn Source>>) {
    let Some(mut source) = make() else {
        #[cfg(any(windows, target_os = "macos"))]
        secpar_client::connlog::note("gamepad", "client", "Controller capture unavailable", 0);
        return;
    };
    let mut hub = Hub::default();
    let mut previous = IDLE;
    let mut session = 0;
    #[cfg(windows)]
    let mut timer = FastTimer(false);
    #[cfg(windows)]
    let mut logged_count = None;
    while !shared.stop.load(Ordering::Relaxed) {
        let (mode, current_session) = {
            let pending = shared.pending.lock().unwrap();
            (shared.mode.load(Ordering::Relaxed), pending.session)
        };
        if current_session != session {
            source.silence();
            hub = Hub::default();
            session = current_session;
        }
        if mode != previous {
            if previous == FOCUSED { source.silence(); }
            #[cfg(windows)]
            timer.set(mode == FOCUSED);
            if mode == IDLE {
                hub = Hub::default();
                shared.pads.store(0, Ordering::Relaxed);
            }
            previous = mode;
        }
        let requests = std::mem::take(&mut *shared.rumble.lock().unwrap());
        if mode == IDLE {
            std::thread::park_timeout(Duration::from_millis(100));
            continue;
        }
        if mode == FOCUSED {
            for (id, lo, hi) in requests {
                if let Some(key) = hub.key_of(id) { source.rumble(key, lo, hi); }
            }
        }
        let mut devices = source.poll();
        if mode == BACKGROUND {
            for (_, state) in &mut devices { *state = State::default(); }
        }
        let out = hub.update(&devices, Instant::now());
        #[cfg(windows)]
        if logged_count != Some(devices.len()) {
            logged_count = Some(devices.len());
            secpar_client::connlog::note("gamepad", "client", &format!("controller devices={}", devices.len()), 0);
        }
        let mut pending = shared.pending.lock().unwrap();
        let mut devices_changed = false;
        if pending.session == session && shared.mode.load(Ordering::Relaxed) == mode {
            devices_changed = shared.pads.swap(hub.count(), Ordering::Relaxed) != hub.count();
            out.into_iter().for_each(|message| coalesce(&mut pending.messages, message));
            if let Some(input) = pending.input.clone() {
                let sent = pending.messages.iter().take_while(|message| {
                    input.try_send(Command::Input(message.json())).is_ok()
                }).count();
                pending.messages.drain(..sent);
            }
        }
        drop(pending);
        if devices_changed { wake(); }
        std::thread::park_timeout(Duration::from_millis(if mode == FOCUSED { 4 } else { 25 }));
    }
    source.silence();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU16;

    struct TestPad(Arc<AtomicU16>);

    impl Source for TestPad {
        fn poll(&mut self) -> Vec<(u64, State)> {
            vec![(1, State { btn: self.0.load(Ordering::Relaxed), ..State::default() })]
        }
        fn rumble(&mut self, _: u64, _: u8, _: u8) {}
        fn silence(&mut self) {}
    }

    #[tokio::test]
    async fn controller_input_reaches_the_session_without_waiting_for_the_ui() {
        let (send, mut receive) = mpsc::channel(8);
        let btn = Arc::new(AtomicU16::new(0));
        let source = btn.clone();
        let mut runner = Runner::default();
        runner.reset_session(send);
        runner.set_stream_with(true, true, || {}, move || Some(Box::new(TestPad(source))));

        for expected in [0, logic::A, 0] {
            btn.store(expected, Ordering::Relaxed);
            tokio::time::timeout(Duration::from_secs(1), async {
                while let Some(Command::Input(event)) = receive.recv().await {
                    assert_eq!(event["t"], "pad");
                    assert_eq!(event["id"], 0);
                    if event["btn"] == expected {
                        return;
                    }
                }
                panic!("session input channel closed");
            }).await.expect("controller state was sent without a UI frame");
        }
    }
}
