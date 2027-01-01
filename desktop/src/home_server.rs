//! Settings, Host, "Accounts": an account server of one's own on this computer
//! (secpar_host_core::home). The host runs it; this shows it and passes on what the owner wants.
use crate::{design, dialogs, files, local_host};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use eframe::egui;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, Deserialize)]
struct View {
    phase: String,
    name: Option<String>,
    signups: bool,
    #[serde(default)]
    backed_up: u64,
    note: String,
    done: u64,
    total: u64,
    accounts: u64,
    online: u64,
    met: bool,
    codes: Vec<Code>,
}
#[derive(Clone, Debug, Deserialize)]
struct Code {
    person: String,
    code: String,
}
enum Ask {
    State,
    Do(&'static str, Value),
    Save(String),
    Pick,
    Restore(PathBuf),
}
enum Told {
    /// None: this host is older than account servers, or isn't there.
    View(Option<View>),
    Failed(String),
    Saved,
    Picked(Option<PathBuf>),
}

const TIP: &str = "Accounts for you and your friends, kept on this computer instead of Secpar's server.";
const TIP_NEW: &str = "People can create accounts on this server.";

pub struct Panel {
    ask: mpsc::Sender<Ask>,
    told: mpsc::Receiver<Told>,
    view: Option<View>,
    /// The switch is on and there is no name yet.
    naming: bool,
    name: String,
    error: String,
    saved: Option<Instant>,
    /// A backup chosen to take the place of accounts that are here.
    replace: Option<PathBuf>,
    busy: bool,
    asked: Option<Instant>,
    /// A look at the host is under way.
    looking: bool,
    sample: bool,
}

impl Panel {
    pub fn new(ctx: egui::Context) -> Self {
        let (ask, asks) = mpsc::channel();
        let (tell, told) = mpsc::channel();
        let sample = cfg!(feature = "ui-review") && std::env::var_os("SECPAR_REVIEW_SCREENSHOT_TO").is_some();
        if !sample {
            std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
                while let Ok(ask) = asks.recv() {
                    for answer in runtime.block_on(carry_out(ask)) {
                        if tell.send(answer).is_err() { return; }
                    }
                    ctx.request_repaint();
                }
            });
        }
        let mut panel = Self { ask, told, view: None, naming: false, name: String::new(), error: String::new(), saved: None, replace: None, busy: false, asked: None, looking: false, sample };
        if sample { panel.review(&std::env::var("SECPAR_REVIEW_HOME").unwrap_or_default()); }
        panel
    }
    /// Layout review: one state of the group.
    fn review(&mut self, state: &str) {
        let running = View { phase: "on".into(), name: Some("riverside".into()), signups: true, accounts: 4, online: 2, met: true, backed_up: 1_798_700_000, ..View::default() };
        self.view = Some(match state {
            "name" | "taken" => {
                self.naming = true;
                self.name = "riverside".into();
                if state == "taken" { self.error = "That name is taken.".into(); }
                View { phase: "off".into(), signups: true, ..View::default() }
            }
            "downloading" => View { phase: "downloading".into(), name: Some("riverside".into()), done: 21 << 20, total: 38 << 20, ..View::default() },
            "starting" => View { phase: "starting".into(), name: Some("riverside".into()), ..View::default() },
            "on" => running,
            "replace" => { self.replace = Some("x".into()); running }
            "long" => View { name: Some("the-house-at-the-end-of-road-9".into()), met: false, accounts: 1, online: 0, backed_up: 0,
                codes: vec![Code { person: "a_rather_long_username_of_30ch".into(), code: "048213".into() }, Code { person: "sam".into(), code: "771204".into() }], ..running },
            "failed" => View { phase: "failed".into(), note: "Could not download it. Check the internet connection.".into(), ..running },
            "moved" => View { phase: "off".into(), note: "It runs on another computer now.".into(), ..running },
            _ => View { phase: "off".into(), signups: true, ..View::default() },
        });
    }
    fn send(&mut self, ask: Ask) {
        if self.sample { return; }
        if !matches!(ask, Ask::State) {
            self.busy = true;
            self.error.clear();
        }
        let _ = self.ask.send(ask);
    }
    fn take_in(&mut self) {
        while let Ok(told) = self.told.try_recv() {
            match told {
                Told::View(view) => {
                    if view.as_ref().is_some_and(|v| v.name.is_some()) { self.naming = false; }
                    self.view = view;
                    self.looking = false;
                }
                Told::Failed(note) => { self.error = note; self.busy = false; }
                Told::Saved => { self.saved = Some(Instant::now()); self.busy = false; }
                Told::Picked(None) => self.busy = false,
                Told::Picked(Some(path)) => {
                    self.busy = false;
                    if self.view.as_ref().is_some_and(|v| v.name.is_some()) { self.replace = Some(path); } else { self.send(Ask::Restore(path)); }
                }
            }
        }
    }
    /// The whole group. Nothing on a host that can't run one.
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        self.take_in();
        // Only while it shows.
        if !self.busy && !self.looking && self.asked.is_none_or(|t| t.elapsed() > Duration::from_secs(1)) {
            self.looking = !self.sample;
            self.asked = Some(Instant::now());
            self.send(Ask::State);
        }
        ui.ctx().request_repaint_after(Duration::from_secs(1));
        let Some(view) = self.view.clone() else { return };
        design::group(ui, "Accounts", |ui| {
            let mut on = self.naming || view.phase != "off";
            if design::tip(ui, TIP, |ui| design::switch_row(ui, &mut on, "Account server")) {
                self.error.clear();
                self.replace = None;
                match (on, view.name.is_some()) {
                    (true, false) => self.naming = true,
                    (true, true) => self.go("home_start", json!({})),
                    (false, _) if self.naming => self.naming = false,
                    (false, _) => self.go("home_stop", json!({})),
                }
            }
            match view.phase.as_str() {
                "off" if self.naming => self.name_ui(ui),
                "off" | "failed" => {}
                "downloading" => self.download_ui(ui, &view),
                "starting" => Self::status(ui, design::c().muted, "Starting"),
                _ => self.running_ui(ui, &view),
            }
            let note = if self.error.is_empty() { &view.note } else { &self.error };
            if !note.is_empty() {
                let wrong = !self.error.is_empty() || view.phase == "failed";
                ui.label(egui::RichText::new(note).size(12.).color(if wrong { design::c().bad } else { design::c().muted }));
            }
        });
    }
    fn go(&mut self, what: &'static str, with: Value) { self.send(Ask::Do(what, with)); }
    fn status(ui: &mut egui::Ui, dot: egui::Color32, text: &str) {
        ui.horizontal(|ui| {
            design::dot(ui, dot);
            ui.label(egui::RichText::new(text).size(12.).color(design::c().muted));
        });
    }
    fn button(ui: &mut egui::Ui, on: bool, text: &str) -> bool {
        ui.add_enabled(on, egui::Button::new(text).min_size(egui::vec2(0., design::CONTROL))).clicked()
    }
    fn name_ui(&mut self, ui: &mut egui::Ui) {
        design::row_with(ui, "Name", 60., |ui| {
            let ready = !self.busy && secpar_network::server::home_name_ok(&self.name.trim().to_ascii_lowercase());
            let start = ui.add_enabled(ready, design::pill("Start", true).min_size(egui::vec2(0., design::CONTROL))).clicked();
            let width = (ui.available_width() - 4.).clamp(80., 180.);
            let field = ui.add_sized([width, design::CONTROL], egui::TextEdit::singleline(&mut self.name).char_limit(30).vertical_align(egui::Align::Center).margin(egui::vec2(12., 0.)));
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if start || (enter && ready) {
                let name = self.name.trim().to_ascii_lowercase();
                self.go("home_start", json!({ "name": name }));
            }
        });
        design::row(ui, "Backup", |ui| {
            if Self::button(ui, !self.busy, "Restore") { self.send(Ask::Pick); }
        });
    }
    fn download_ui(&mut self, ui: &mut egui::Ui, view: &View) {
        design::row_with(ui, "Downloading", 90., |ui| {
            if Self::button(ui, !self.busy, "Cancel") { self.go("home_stop", json!({})); }
            let width = (ui.available_width() - 90.).clamp(40., 170.);
            ui.allocate_ui_with_layout(egui::vec2(width, design::CONTROL), egui::Layout::centered_and_justified(egui::Direction::TopDown), |ui| {
                let bar = egui::Rect::from_center_size(ui.max_rect().center(), egui::vec2(width, 6.));
                ui.scope_builder(egui::UiBuilder::new().max_rect(bar), |ui| design::progress(ui, view.done as f32 / view.total.max(1) as f32));
            });
            ui.label(egui::RichText::new(format!("{} of {} MB", view.done >> 20, view.total >> 20)).size(12.).color(design::c().muted));
        });
    }
    fn running_ui(&mut self, ui: &mut egui::Ui, view: &View) {
        let name = view.name.clone().unwrap_or_default();
        for c in &view.codes {
            let id = format!("home-code-{}", c.person);
            design::row_with(ui, &format!("Code for {}", c.person), 20., |ui| {
                if Self::button(ui, true, design::copy_label(ui, &id, "Copy")) { design::copy(ui.ctx(), &id, c.code.clone()); }
                ui.label(format!("{} {}", c.code.get(..3).unwrap_or_default(), c.code.get(3..).unwrap_or_default()));
            });
        }
        design::row_with(ui, "Name", 90., |ui| {
            if Self::button(ui, true, design::copy_label(ui, "home-name", "Copy")) { design::copy(ui.ctx(), "home-name", name.clone()); }
            ui.add(egui::Label::new(&name).truncate());
        });
        let mut new = view.signups;
        if design::tip(ui, TIP_NEW, |ui| design::switch_row(ui, &mut new, "New accounts")) {
            if let Some(v) = &mut self.view { v.signups = new; }
            self.go("home_signups", json!({ "on": new }));
        }
        if let Some(path) = self.replace.clone() {
            design::row_with(ui, &format!("Replace {}?", people(view.accounts)), 40., |ui| {
                if ui.add(design::danger_pill("Replace").min_size(egui::vec2(72., design::CONTROL))).clicked() {
                    self.replace = None;
                    self.send(Ask::Restore(path));
                }
                if Self::button(ui, true, "Cancel") { self.replace = None; }
            });
        } else {
            design::row_with(ui, "Backup", 60., |ui| {
                if Self::button(ui, !self.busy, "Restore") { self.send(Ask::Pick); }
                let fresh = self.saved.is_some_and(|t| t.elapsed() < Duration::from_secs(3));
                if Self::button(ui, !self.busy, if fresh { "Saved" } else { "Save" }) { self.send(Ask::Save(name.clone())); }
                if view.backed_up > 0 { ui.label(egui::RichText::new(files::date(view.backed_up)).size(12.).color(design::c().muted)); }
            });
        }
        if view.met {
            Self::status(ui, design::c().accent, &format!("{}, {} online", people(view.accounts), view.online));
        } else {
            Self::status(ui, design::c().muted, "Can't reach Secpar");
        }
    }
}
fn people(n: u64) -> String {
    if n == 1 { "1 account".into() } else { format!("{n} accounts") }
}

async fn say(what: &str, with: Value) -> Result<Value, String> {
    // Claiming a name and pausing for a backup take a moment.
    #[cfg(windows)]
    let answer = local_host::call_for(what, with, 60).await?;
    #[cfg(not(windows))]
    let answer = local_host::call(what, with).await?;
    match answer["error"].as_str() {
        Some(note) => Err(note.into()),
        None => Ok(answer),
    }
}
fn view_of(answer: Value) -> Told {
    Told::View(serde_json::from_value(answer).ok())
}
async fn carry_out(ask: Ask) -> Vec<Told> {
    let after = |done: Result<Told, String>| match done {
        Ok(told) => vec![told, Told::Picked(None)],
        Err(note) => vec![Told::Failed(note)],
    };
    match ask {
        Ask::State => vec![say("home_state", Value::Null).await.map_or(Told::View(None), view_of)],
        Ask::Do(what, with) => after(say(what, with).await.map(view_of)),
        Ask::Save(name) => match dialogs::pick_folder(&files::default_save_dir(), "Save backup in") {
            Ok(None) => vec![Told::Picked(None)],
            Err(note) => vec![Told::Failed(note)],
            Ok(Some(folder)) => after(save(&folder, &name).await.map(|_| Told::Saved)),
        },
        Ask::Pick => match dialogs::pick_file("Choose a backup") {
            Ok(path) => vec![Told::Picked(path)],
            Err(note) => vec![Told::Failed(note)],
        },
        Ask::Restore(path) => after(restore(&path).await.map(view_of)),
    }
}
async fn save(folder: &Path, name: &str) -> Result<(), String> {
    let size = say("home_backup", Value::Null).await?["size"].as_u64().unwrap_or(0) as usize;
    let mut bytes = Vec::with_capacity(size);
    while bytes.len() < size {
        let part = say("home_backup_part", json!({ "at": bytes.len() })).await?;
        let part = part["part"].as_str().and_then(|p| B64.decode(p).ok()).filter(|p| !p.is_empty()).ok_or("Could not save the backup.")?;
        bytes.extend_from_slice(&part);
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let path = folder.join(format!("secpar-{name}-{}.backup", files::date(now)));
    let temp = path.with_extension("part");
    std::fs::write(&temp, bytes).and_then(|_| std::fs::rename(&temp, &path)).map_err(|_| "Could not save the backup there.".into())
}
async fn restore(path: &Path) -> Result<Value, String> {
    let bytes = std::fs::read(path).map_err(|_| "Could not read that file.")?;
    for (i, part) in bytes.chunks(192 << 10).enumerate() {
        say("home_restore_part", json!({ "at": i * (192 << 10), "part": B64.encode(part) })).await?;
    }
    say("home_restore", Value::Null).await
}
