//! Asks the router to forward a stream socket's UDP port (UPnP, else NAT-PMP), in the background.
//! Used by hosts that bind a fresh port per stream (the Windows host maps its fixed port ahead of
//! time instead).

use crate::natpmp;
use crate::upnp::{self, Gateway, Proto};
use std::net::IpAddr;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// How long a "no UPnP router here" answer is trusted, so a stream start does not wait for it again.
const MISS_TTL: Duration = Duration::from_secs(300);
const DISCOVER: Duration = Duration::from_millis(1800);

/// A router mapping of the stream port, and how it was made (to remove it again).
#[derive(Debug, Clone)]
pub struct Mapped {
    pub port: u16,
    pub public: Option<IpAddr>,
    via: Via,
}

#[derive(Debug, Clone)]
enum Via {
    Upnp(Gateway),
    NatPmp(natpmp::Router),
}

/// A NAT-PMP mapping lasts this long; a stream that outlives it falls back to punching and relays.
const PMP_LIFETIME: u32 = 4 * 3600;

enum Cached {
    Found(Gateway),
    Missing(Instant),
}

static GATEWAY: Mutex<Option<Cached>> = Mutex::new(None);

fn gateway() -> Result<Gateway, String> {
    match &*GATEWAY.lock().unwrap() {
        Some(Cached::Found(g)) => return Ok(g.clone()),
        Some(Cached::Missing(at)) if at.elapsed() < MISS_TTL => return Err("no UPnP router (cached)".into()),
        _ => {}
    }
    let r = Gateway::discover(DISCOVER);
    *GATEWAY.lock().unwrap() = Some(match &r {
        Ok(g) => Cached::Found(g.clone()),
        Err(_) => Cached::Missing(Instant::now()),
    });
    r
}

fn map(port: u16) -> Option<Mapped> {
    match gateway().and_then(|g| upnp::map_udp_on(g, port)) {
        Ok(m) => Some(Mapped { port: m.port, public: m.public, via: Via::Upnp(m.gateway) }),
        Err(e) => {
            log::debug!("upnp: {e}");
            // No UPnP: the router may still speak NAT-PMP.
            let r = natpmp::Router::discover()?;
            let external = r.map(natpmp::Proto::Udp, port, port, PMP_LIFETIME).ok()?;
            (external == port).then(|| Mapped { port, public: r.external_ip().map(IpAddr::V4), via: Via::NatPmp(r) })
        }
    }
}

/// Best effort, blocking.
fn release(m: &Mapped) {
    match &m.via {
        Via::Upnp(g) => {
            let _ = g.unmap(Proto::Udp, m.port);
        }
        Via::NatPmp(r) => {
            let _ = r.map(natpmp::Proto::Udp, m.port, m.port, 0);
        }
    }
}

type Told = Box<dyn FnOnce(&Mapped) + Send>;

#[derive(Default)]
struct State {
    /// The router's answer, once there is one.
    answer: Option<Option<Mapped>>,
    tell: Option<Told>,
    dropped: bool,
}

/// A port mapping being asked for or held. Dropping it removes the mapping, also one the router
/// grants afterwards.
pub struct Mapping(Arc<(Mutex<State>, Condvar)>);

impl Mapping {
    /// Asks the router to forward `port`, which takes up to about 2 s.
    pub fn start(port: u16) -> Mapping {
        Self::start_with(move || map(port))
    }

    fn start_with(ask: impl FnOnce() -> Option<Mapped> + Send + 'static) -> Mapping {
        let shared = Arc::new((Mutex::new(State::default()), Condvar::new()));
        let s = shared.clone();
        let _ = std::thread::Builder::new().name("port-map".into()).spawn(move || {
            let answer = ask();
            let mut state = s.0.lock().unwrap();
            if state.dropped {
                drop(state);
                if let Some(m) = answer {
                    release(&m);
                }
                return;
            }
            let tell = state.tell.take();
            state.answer = Some(answer.clone());
            s.1.notify_all();
            drop(state);
            if let (Some(tell), Some(m)) = (tell, answer) {
                tell(&m);
            }
        });
        Mapping(shared)
    }

    /// The mapping, waiting for the router's answer up to `most`.
    pub fn wait(&self, most: Duration) -> Option<Mapped> {
        let state = self.0 .0.lock().unwrap();
        self.0 .1.wait_timeout_while(state, most, |s| s.answer.is_none()).unwrap().0.answer.clone().flatten()
    }

    /// The mapping if the router granted it already. Otherwise `tell` hears of it once it does.
    pub fn now_or(&self, tell: impl FnOnce(&Mapped) + Send + 'static) -> Option<Mapped> {
        let mut state = self.0 .0.lock().unwrap();
        if state.answer.is_none() {
            state.tell = Some(Box::new(tell));
        }
        state.answer.clone().flatten()
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        let mut state = self.0 .0.lock().unwrap();
        state.dropped = true;
        state.tell = None;
        if let Some(m) = state.answer.take().flatten() {
            std::thread::spawn(move || release(&m));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn mapped() -> Mapped {
        // Nothing answers at this address: releasing it is a no-op.
        Mapped { port: 5000, public: Some("203.0.113.5".parse().unwrap()), via: Via::NatPmp(natpmp::Router::none()) }
    }

    #[test]
    fn a_late_mapping_is_told_once_and_an_early_one_is_there_at_once() {
        let (go, wait) = mpsc::channel::<()>();
        let (tx, told) = mpsc::channel();
        let m = Mapping::start_with(move || { wait.recv().unwrap(); Some(mapped()) });
        let tx2 = tx.clone();
        assert!(m.now_or(move |m| tx2.send(m.port).unwrap()).is_none(), "the router hasn't answered");
        go.send(()).unwrap();
        assert_eq!(told.recv_timeout(Duration::from_secs(2)), Ok(5000));
        assert_eq!(m.wait(Duration::ZERO).unwrap().port, 5000);
        assert_eq!(m.now_or(move |m| tx.send(m.port).unwrap()).unwrap().port, 5000);
        assert!(told.try_recv().is_err(), "an answer already there is not told again");
    }

    #[test]
    fn a_router_that_says_nothing_holds_nobody_up() {
        let (_go, wait) = mpsc::channel::<()>();
        let m = Mapping::start_with(move || { let _ = wait.recv(); None });
        let t0 = Instant::now();
        assert!(m.now_or(|_| {}).is_none());
        assert!(t0.elapsed() < Duration::from_millis(100));
    }
}
