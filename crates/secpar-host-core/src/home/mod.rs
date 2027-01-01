//! An account server of the owner's own, run by this app. The account service is the one in
//! cloud/accounts (bundled by cloud/app-server) on workerd, which is downloaded the first time.
//! People reach it by name: see crates/secpar-home and docs/account-server.md.
mod backup;
pub mod commands;
mod door;
mod engine;
mod keys;

pub(crate) use door::serve;
use keys::Saved;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// How long a code works. Same as cloud/accounts.
const CODE: Duration = Duration::from_secs(600);

/// What Settings shows.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct View {
    /// "off", "downloading", "starting", "on" or "failed".
    pub phase: &'static str,
    pub name: Option<String>,
    pub signups: bool,
    pub backed_up: u64,
    pub note: String,
    /// Bytes so far and in all, while downloading.
    pub done: u64,
    pub total: u64,
    pub accounts: u64,
    pub online: u64,
    /// The meeting point knows where it is, so people elsewhere can reach it.
    pub met: bool,
    pub codes: Vec<Code>,
}
/// A forgotten password: the owner passes this on.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Code {
    pub person: String,
    pub code: String,
}

pub(crate) struct Inner {
    dir: PathBuf,
    saved: Mutex<Option<Saved>>,
    view: Mutex<View>,
    codes: Mutex<Vec<(Instant, Code)>>,
    /// Something to do differently: switched, restored.
    turned: Notify,
    /// Where the account service listens, and the key it wants.
    inside: Mutex<Option<Inside>>,
    ways: Mutex<Vec<String>>,
    tls: Mutex<Option<Arc<tokio_rustls::rustls::ServerConfig>>>,
    /// One change at a time.
    busy: tokio::sync::Mutex<()>,
    log: fn(&str),
    /// Ties the service to this program, so it never outlives it.
    hold: fn(&tokio::process::Child),
}
#[derive(Clone)]
pub(crate) struct Inside {
    pub port: u16,
    pub key: String,
}

/// The account server on this computer, running or not.
#[derive(Clone)]
pub struct Home(pub(crate) Arc<Inner>);

impl Home {
    /// `dir` must be closed to other people on this computer.
    pub fn open(dir: PathBuf, log: fn(&str), hold: fn(&tokio::process::Child)) -> Self {
        let saved = Saved::load(&dir);
        let view = View {
            phase: if saved.as_ref().is_some_and(|s| s.on) { "starting" } else { "off" },
            name: saved.as_ref().map(|s| s.name.clone()),
            signups: saved.as_ref().is_none_or(|s| s.signups),
            ..View::default()
        };
        let home = Self(Arc::new(Inner {
            dir, saved: Mutex::new(saved), view: Mutex::new(view), codes: Default::default(), turned: Notify::new(),
            inside: Default::default(), ways: Default::default(), tls: Default::default(), busy: Default::default(), log, hold,
        }));
        home.introduce();
        home
    }
    /// Keeps the server as the owner wants it, for as long as the host runs.
    pub async fn run(self) {
        loop {
            let on = self.0.saved.lock().unwrap().clone().filter(|s| s.on);
            match on {
                None => self.0.turned.notified().await,
                Some(saved) => {
                    tokio::select! {
                        _ = self.serve(&saved) => {
                            // It said why in the view; then again after a while.
                            tokio::select! { _ = self.0.turned.notified() => {}, _ = tokio::time::sleep(Duration::from_secs(20)) => {} }
                        }
                        _ = self.0.turned.notified() => {}
                    }
                    *self.0.inside.lock().unwrap() = None;
                }
            }
        }
    }
    async fn serve(&self, saved: &Saved) {
        self.show(|v| { v.phase = "starting"; v.note.clear(); v.met = false; });
        let engine = match engine::ready(&self.0, saved).await {
            Ok(engine) => engine,
            Err(note) => return self.fail(&note),
        };
        self.show(|v| { v.phase = "starting"; v.done = 0; v.total = 0; });
        let mut running = match engine::start(&self.0, saved, &engine).await {
            Ok(running) => running,
            Err(note) => return self.fail(&note),
        };
        let inside = running.inside.clone();
        *self.0.tls.lock().unwrap() = saved.tls();
        *self.0.inside.lock().unwrap() = Some(inside.clone());
        self.show(|v| { v.phase = "on"; v.note.clear(); });
        (self.0.log)("account server: running");
        tokio::select! {
            _ = running.child.wait() => self.fail("It stopped. Starting again."),
            _ = door::meet(self.clone(), saved.clone()) => {
                // Started on another computer, from a backup: that one is it from now on.
                self.change(|s| s.on = false);
                self.show(|v| { v.phase = "off"; v.met = false; v.note = "It runs on another computer now.".into(); });
            }
            _ = self.look_after(&inside, saved) => {}
        }
        let _ = running.child.kill().await;
    }
    /// The count of people, the hourly cleanup and the way for streams that find no direct path.
    async fn look_after(&self, inside: &Inside, saved: &Saved) {
        let mut tick = tokio::time::interval(Duration::from_secs(10));
        let mut n = 0u64;
        loop {
            tick.tick().await;
            if n % 360 == 0 {
                let _ = door::ask(inside, "/hourly", None).await;
                let turn = door::turn(saved).await.unwrap_or_else(|| "!503".into());
                let _ = door::ask(inside, "/turn", Some(turn)).await;
            }
            n += 1;
            if let Some(now) = door::ask(inside, "/summary", None).await.and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()) {
                let count = |k: &str| now[k].as_u64().unwrap_or(0);
                self.show(|v| { v.accounts = count("accounts"); v.online = count("online"); });
            }
        }
    }
    fn fail(&self, note: &str) {
        (self.0.log)(&format!("account server: {note}"));
        self.show(|v| { v.phase = "failed"; v.note = note.into(); v.done = 0; v.total = 0; v.met = false; });
    }
    fn show(&self, f: impl FnOnce(&mut View)) {
        f(&mut self.0.view.lock().unwrap());
    }
    fn change(&self, f: impl FnOnce(&mut Saved)) {
        let mut saved = self.0.saved.lock().unwrap();
        if let Some(s) = saved.as_mut() {
            f(s);
            s.store(&self.0.dir);
        }
    }

    pub fn view(&self) -> View {
        let mut view = self.0.view.lock().unwrap().clone();
        view.backed_up = self.0.saved.lock().unwrap().as_ref().map_or(0, |s| s.backed_up);
        let mut codes = self.0.codes.lock().unwrap();
        codes.retain(|(at, _)| at.elapsed() < CODE);
        view.codes = codes.iter().map(|(_, c)| c.clone()).collect();
        view
    }
    /// Takes `name` and starts, or starts again under the name it has.
    pub async fn start(&self, name: Option<String>) -> Result<View, String> {
        let _one = self.0.busy.lock().await;
        let have = self.0.saved.lock().unwrap().is_some();
        if !have {
            let name = name.unwrap_or_default().trim().to_ascii_lowercase();
            if !secpar_network::server::home_name_ok(&name) {
                return Err("Use 3 to 30 letters, numbers or dashes.".into());
            }
            let saved = Saved::new(&name)?;
            door::claim(&saved).await?;
            if !saved.store(&self.0.dir) {
                return Err("Could not save it on this computer.".into());
            }
            *self.0.saved.lock().unwrap() = Some(saved);
            self.introduce();
            self.show(|v| { *v = View { phase: "starting", name: Some(name), signups: true, ..View::default() } });
        }
        self.change(|s| s.on = true);
        // Already running: nothing to do again.
        if !have || matches!(self.view().phase, "off" | "failed") {
            self.show(|v| { v.phase = "starting"; v.note.clear(); });
            self.0.turned.notify_one();
        }
        Ok(self.view())
    }
    /// Stops. A server nobody has an account on is forgotten, and its name is free again.
    pub async fn stop(&self) -> Result<View, String> {
        let _one = self.0.busy.lock().await;
        let inside = self.0.inside.lock().unwrap().clone();
        let empty = match &inside {
            Some(inside) => door::ask(inside, "/summary", None).await
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                .is_some_and(|n| n["accounts"].as_u64() == Some(0)),
            // Never ran: there is no data yet.
            None => !self.0.dir.join("data").exists(),
        };
        self.change(|s| s.on = false);
        self.0.turned.notify_one();
        self.stopped().await;
        let saved = self.0.saved.lock().unwrap().clone();
        if let (true, Some(saved)) = (empty, saved) {
            if door::release(&saved).await {
                let _ = std::fs::remove_dir_all(self.0.dir.join("data"));
                Saved::remove(&self.0.dir);
                *self.0.saved.lock().unwrap() = None;
                self.show(|v| { v.name = None; v.accounts = 0; });
            }
        }
        self.show(|v| { *v = View { phase: "off", name: v.name.clone(), signups: v.name.is_none() || v.signups, accounts: v.accounts, ..View::default() } });
        Ok(self.view())
    }
    /// Until the service has let go of its files.
    async fn stopped(&self) {
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if self.0.inside.lock().unwrap().is_none() {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    pub fn set_signups(&self, on: bool) -> View {
        self.change(|s| s.signups = on);
        self.show(|v| v.signups = on);
        self.view()
    }
    pub(crate) fn signups(&self) -> bool {
        self.0.saved.lock().unwrap().as_ref().is_some_and(|s| s.signups)
    }

    /// Everything in one file: the accounts, the name and the keys. The server pauses for a moment.
    pub async fn backup(&self) -> Result<Vec<u8>, String> {
        let _one = self.0.busy.lock().await;
        let saved = self.0.saved.lock().unwrap().clone().ok_or("There is nothing to back up.")?;
        let packed = self.paused(|dir| backup::pack(dir, &saved)).await?;
        self.change(|s| s.backed_up = door::now());
        Ok(packed)
    }
    /// Puts a backup in place of what is here, and starts. What was here is kept aside.
    pub async fn restore(&self, bytes: Vec<u8>) -> Result<View, String> {
        let _one = self.0.busy.lock().await;
        let (saved, files) = tokio::task::spawn_blocking(move || backup::unpack(&bytes)).await.map_err(|_| "Could not read that backup.")??;
        self.paused(|dir| backup::put(dir, &saved, files)).await?;
        *self.0.saved.lock().unwrap() = Some(saved.clone());
        self.introduce();
        self.show(|v| *v = View { phase: "starting", name: Some(saved.name.clone()), signups: saved.signups, ..View::default() });
        self.change(|s| s.on = true);
        self.0.turned.notify_one();
        Ok(self.view())
    }
    async fn paused<T>(&self, f: impl FnOnce(&Path) -> Result<T, String>) -> Result<T, String> {
        let on = self.0.saved.lock().unwrap().as_ref().is_some_and(|s| s.on);
        if on {
            // Not stored: after a crash in between it starts as before.
            self.0.saved.lock().unwrap().as_mut().unwrap().on = false;
            self.0.turned.notify_one();
            self.stopped().await;
        }
        let done = f(&self.0.dir);
        if on {
            if let Some(s) = self.0.saved.lock().unwrap().as_mut() { s.on = true; }
            self.0.turned.notify_one();
        }
        done
    }

    /// The name a connection asks for, when it is this server's.
    pub(crate) fn is_for(&self, server: Option<&str>) -> bool {
        let Some(name) = server.and_then(|s| s.strip_suffix(secpar_network::server::HOME)) else { return false };
        self.0.inside.lock().unwrap().is_some() && self.0.saved.lock().unwrap().as_ref().is_some_and(|s| s.on && s.name == name)
    }
    pub(crate) fn tls(&self) -> Option<Arc<tokio_rustls::rustls::ServerConfig>> {
        self.0.tls.lock().unwrap().clone()
    }
    /// Where this computer can be reached, from the host's own list.
    pub fn set_ways(&self, ways: Vec<String>) {
        if *self.0.ways.lock().unwrap() != ways {
            *self.0.ways.lock().unwrap() = ways;
            self.introduce();
        }
    }
    /// This computer knows its own server, without asking anyone.
    fn introduce(&self) {
        if let Some(s) = self.0.saved.lock().unwrap().as_ref() {
            secpar_home::know(&s.name, secpar_home::Known { certificate: s.fingerprint(), ways: self.0.ways.lock().unwrap().clone() });
        }
    }
    /// A line from the service. Codes go to the owner; the rest to the log.
    pub(crate) fn heard(&self, line: &str) {
        let Some(rest) = line.strip_prefix("Secpar code for ") else {
            if !line.starts_with("Listening on") {
                (self.0.log)(&format!("account server: {}", line.chars().take(300).collect::<String>()));
            }
            return;
        };
        let Some((who, code)) = rest.split_once(" (reset): ") else { return };
        let person = who.strip_suffix("@home.invalid").unwrap_or(who).to_string();
        let mut codes = self.0.codes.lock().unwrap();
        codes.retain(|(_, c)| c.person != person);
        codes.push((Instant::now(), Code { person, code: code.trim().chars().take(6).collect() }));
        let over = codes.len().saturating_sub(8);
        codes.drain(..over);
    }
}

#[cfg(test)]
mod tests;
