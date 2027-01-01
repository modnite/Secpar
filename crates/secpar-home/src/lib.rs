//! Reaching an account server that runs inside somebody's app. It has a name instead of an
//! address. The apps and hosts talk to it over a port on this computer ([`base`]); each
//! connection there goes on, inside TLS that ends at that server, to where it was last time or
//! through Secpar's meeting point, whichever answers first. docs/account-server.md.
mod dial;
pub mod pipe;

pub use dial::{dial, hex, Dialled};
use secpar_network::server::{home_name, home_origin};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// Secpar's meeting point.
pub const MEETING: &str = "wss://relay.secpar.win";

/// What stays known about a server after the first connection.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Known {
    /// The SHA-256 of its certificate, in hex. Any other certificate is refused.
    pub certificate: String,
    /// Addresses it was reachable at.
    #[serde(default)]
    pub ways: Vec<String>,
}

#[derive(Default)]
struct State {
    file: Option<PathBuf>,
    known: BTreeMap<String, Known>,
    ports: HashMap<String, u16>,
    /// When no address of a server answered, so the meeting point doesn't wait for them next time.
    far: HashMap<String, Instant>,
    asked: HashMap<String, Instant>,
    meeting: Option<String>,
}
static STATE: Mutex<Option<State>> = Mutex::new(None);
fn state<T>(f: impl FnOnce(&mut State) -> T) -> T {
    f(STATE.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(State::default))
}

/// Keeps what is known about servers in `file`, and reads what it has. Call once at the start.
pub fn keep_in(file: PathBuf) {
    let known: BTreeMap<String, Known> = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    state(|s| {
        for (name, was) in known {
            s.known.entry(name).or_insert(was);
        }
        s.file = Some(file);
    });
}

/// Another meeting point than Secpar's, for tests.
pub fn meet_at(url: &str) {
    state(|s| s.meeting = Some(url.into()));
}
pub fn meeting() -> String {
    state(|s| s.meeting.clone()).unwrap_or_else(|| MEETING.into())
}

pub fn known(name: &str) -> Option<Known> {
    state(|s| s.known.get(name).cloned())
}

/// Puts in what is known about a server: this computer runs it, or it just said where it is.
pub fn know(name: &str, now: Known) {
    state(|s| {
        if s.known.get(name) == Some(&now) {
            return;
        }
        s.known.insert(name.into(), now);
        s.far.remove(name);
        save(s);
    });
}

/// The person typed this name again: whoever has it now is the one they mean.
pub fn forget(origin: &str) {
    let Some(name) = home_name(origin) else { return };
    state(|s| {
        if s.known.remove(name).is_some() {
            save(s);
        }
        s.far.remove(name);
        s.asked.remove(name);
    });
}

fn save(s: &State) {
    let Some(file) = &s.file else { return };
    let temp = file.with_extension("tmp");
    if serde_json::to_vec(&s.known).is_ok_and(|b| std::fs::write(&temp, b).is_ok()) {
        let _ = std::fs::rename(&temp, file);
    }
}

/// Where to send requests meant for `origin`: itself, or for a server inside an app the port on
/// this computer that leads to it.
pub fn base(origin: &str) -> String {
    let Some(name) = home_name(origin) else { return origin.into() };
    if let Some(port) = state(|s| s.ports.get(name).copied()) {
        return format!("http://127.0.0.1:{port}");
    }
    match open(name) {
        Ok(port) => format!("http://127.0.0.1:{port}"),
        // Nothing answers there, which is what the caller then reports.
        Err(_) => "http://127.0.0.1:9".into(),
    }
}

/// True when `base` leads to a server inside an app.
pub fn is_home(origin: &str) -> bool {
    home_name(origin).is_some()
}
/// The origin of a server by name.
pub fn origin(name: &str) -> String {
    home_origin(name)
}

fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| tokio::runtime::Builder::new_multi_thread().worker_threads(1).thread_name("secpar-home").enable_all().build().expect("a runtime"))
}

fn open(name: &str) -> std::io::Result<u16> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    // Another thread may have been first.
    let first = state(|s| *s.ports.entry(name.into()).or_insert(port));
    if first != port {
        return Ok(first);
    }
    let name = name.to_string();
    runtime().spawn(async move {
        let Ok(listener) = tokio::net::TcpListener::from_std(listener) else { return };
        loop {
            let Ok((mut app, _)) = listener.accept().await else {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                continue;
            };
            let _ = app.set_nodelay(true);
            let name = name.clone();
            tokio::spawn(async move {
                match dial(&name).await {
                    Ok(mut there) => {
                        dial::ask_ways(&name);
                        let _ = tokio::io::copy_bidirectional(&mut app, &mut there.stream).await;
                    }
                    Err(e) => log::info!("home: {e}"),
                }
            });
        }
    });
    Ok(port)
}
