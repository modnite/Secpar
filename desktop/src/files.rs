//! The Files page: browse a computer's files, download from it, upload to it. One background
//! connection per open computer, like the previews. All protocol work is in
//! `secpar_client::files`. This module keeps the page state and draws it.
use crate::account::OwnedConnection;
use crate::{design, dialogs, icons::{self, Icon}};
use eframe::egui::{self, Color32, RichText};
use secpar_client::control::{Computer, Connected};
use secpar_client::files::{self as proto, Entry, Notice, Phase, Request, Transfer};
use secpar_client::pairing::Pairing;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use std::sync::mpsc as std_mpsc;
use std::sync::Arc;
use tokio::sync::mpsc;

/// The account worker gives up on a pairing after 120 seconds. This is the page's own limit, so
/// no failure can leave it connecting for good.
const PENDING_LIMIT: Duration = Duration::from_secs(135);

const ROW: f32 = 36.;
/// Transfer rows shown at once. The rest are counted.
const VISIBLE: usize = 3;
/// Finished and failed rows kept, newest last.
const KEEP: usize = 400;
const SMALL: f32 = 12.;
/// Height of the buttons inside list and transfer rows.
/// Height of the first line of a transfer row.


/// A computer that can be opened.
#[derive(Clone)]
pub struct Pick {
    pub id: String,
    pub name: String,
    /// Online and linked, so a connection can work.
    pub ready: bool,
    /// The saved credential of a computer paired by hand. Account computers have none here.
    pub saved: Option<Computer>,
}

/// What the Files panel over a stream asked for.
#[derive(Debug, PartialEq)]
pub enum StreamPanel { Stay, Close, Reopen }

pub enum Action {
    /// Open this account computer. The account worker hands over its credential.
    Owned(String),
}

/// What a failed connection means for the person, in plain words. The second value is true when the
/// computer refused the saved credential, so asking the account for a new one can fix it.
pub fn explain(error: &str, name: &str) -> (String, bool) {
    let name = if name.is_empty() { "the computer" } else { name };
    let lower = error.to_lowercase();
    if lower.contains("refused or revoked") {
        return (format!("{name} no longer accepts this device."), true);
    }
    let unreachable = ["offline", "timed out", "secure connection", "no connection address", "did not answer", "did not respond", "connection closed", "connection to the computer was lost"];
    if unreachable.iter().any(|k| lower.contains(k)) {
        return (format!("Can't reach {name}. Check that it is on, online and running Secpar."), false);
    }
    // The computer shows another certificate than the one it was paired with: it was set up again.
    if lower.contains("does not match the pairing code") {
        return (format!("{name} was set up again and no longer accepts this device."), true);
    }
    if lower.contains("pairing was refused") {
        return (format!("{name} did not accept the pairing. Open Secpar there and try again."), false);
    }
    if lower.contains("identity") {
        return (format!("{name} does not match what your account has on record. Refresh the list and try again."), false);
    }
    (error.to_string(), false)
}

/// The account computer a connection from the account worker is for, and how to reach it.
pub fn owned_source(connection: OwnedConnection) -> (String, String, Source) {
    match connection {
        OwnedConnection::Cached { owner, id, computer } => (owner, id, Source::Saved(computer)),
        OwnedConnection::Pair { owner, id, pairing } => (owner, id, Source::Pair(pairing)),
    }
}

/// How to reach the computer.
pub enum Source {
    Saved(Computer),
    Pair(Pairing),
    /// A friend's computer, with a grant for the files permission. It works once.
    Guest(crate::account::Grant),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Conn {
    Idle,
    Connecting,
    Online,
    Closed(String),
}

/// Everything the page shows, apart from the connection itself. No I/O, so it is tested directly.
#[derive(Clone)]
pub struct View {
    pub conn: Conn,
    pub browse: bool,
    pub upload: bool,
    pub path: String,
    pub entries: Vec<Entry>,
    pub loading: bool,
    pub problem: Option<String>,
    back: Vec<String>,
    pub transfers: Vec<Transfer>,
    /// The column the folder is sorted by and whether it runs backwards. Folders always come first.
    pub sort: Sort,
    pub descending: bool,
    /// Narrows the folder to names containing this, case ignored.
    pub filter: String,
    /// Picked rows, by path, for doing one thing to several at once.
    pub selected: std::collections::BTreeSet<String>,
    /// The row a shift-click runs from.
    anchor: Option<String>,
    /// The host lets this device make folders, rename, move, delete and upload into a folder.
    pub edit: bool,
    /// Rows on their way somewhere else: picked, then "Move here" in the folder they go to.
    pub moving: Vec<String>,
    moving_from: String,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Sort { #[default] Name, Modified, Size }
impl Default for View {
    fn default() -> Self {
        Self { conn: Conn::Idle, browse: true, upload: true, path: String::new(), entries: vec![], loading: false, problem: None, back: vec![], transfers: vec![], sort: Sort::Name, descending: false, filter: String::new(), selected: Default::default(), anchor: None, edit: false, moving: vec![], moving_from: String::new() }
    }
}
impl View {
    pub fn apply(&mut self, notice: Notice) -> Option<Request> {
        match notice {
            Notice::Ready { browse, upload, edit } => {
                self.conn = Conn::Online;
                self.browse = browse;
                self.upload = upload;
                self.edit = edit;
                if browse {
                    self.loading = true;
                    return Some(Request::List(String::new()));
                }
                None
            }
            Notice::Listed { path, entries } => {
                if path == self.path {
                    // A refresh keeps the picks that are still there.
                    self.selected.retain(|p| entries.iter().any(|e| &e.path == p));
                    self.entries = entries;
                    self.loading = false;
                    self.problem = None;
                }
                None
            }
            Notice::Problem(text) => {
                // The host turned file transfer off, so an upload would be refused too.
                if text == proto::OFF {
                    self.upload = false;
                }
                self.loading = false;
                self.problem = Some(text);
                None
            }
            Notice::Changed { path } => (path == self.path).then(|| self.refresh()),
            Notice::Transfer(t) => {
                // The last upload into the open folder shows up in it.
                let landed = t.upload && t.phase == Phase::Done && !self.path.is_empty() && t.path.starts_with(&self.path)
                    && !self.transfers.iter().any(|x| x.upload && x.id != t.id && !x.finished());
                match self.transfers.iter_mut().find(|x| x.id == t.id) {
                    Some(old) => *old = t,
                    None => {
                        self.transfers.push(t);
                        if self.transfers.len() > KEEP {
                            if let Some(i) = self.transfers.iter().position(Transfer::finished) {
                                self.transfers.remove(i);
                            }
                        }
                    }
                }
                landed.then(|| self.refresh())
            }
            Notice::Closed(why) => {
                self.clear_selection();
                self.moving.clear();
                self.conn = Conn::Closed(if why == "Disconnected" { String::new() } else { why });
                self.loading = false;
                None
            }
        }
    }
    /// Opens a folder, remembering where we were.
    pub fn go(&mut self, path: &str) -> Request {
        if path != self.path {
            self.back.push(std::mem::replace(&mut self.path, path.to_string()));
        }
        self.loading = true;
        self.problem = None;
        self.filter.clear();
        self.clear_selection();
        Request::List(path.to_string())
    }
    pub fn go_back(&mut self) -> Option<Request> {
        let path = self.back.pop()?;
        self.path = path.clone();
        self.filter.clear();
        self.clear_selection();
        self.loading = true;
        self.problem = None;
        Some(Request::List(path))
    }
    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }
    pub fn refresh(&mut self) -> Request {
        self.loading = true;
        self.problem = None;
        Request::List(self.path.clone())
    }
    /// The folder as shown: filtered, folders first, then by the chosen column.
    pub fn shown(&self) -> Vec<&Entry> {
        let filter = self.filter.trim().to_lowercase();
        let mut rows: Vec<&Entry> = self.entries.iter().filter(|e| filter.is_empty() || e.name.to_lowercase().contains(&filter)).collect();
        rows.sort_by(|a, b| {
            let order = match self.sort {
                Sort::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                Sort::Modified => a.mtime.cmp(&b.mtime),
                Sort::Size => a.size.cmp(&b.size),
            };
            b.dir.cmp(&a.dir).then(if self.descending { order.reverse() } else { order })
        });
        rows
    }
    pub fn clear_selection(&mut self) { self.selected.clear(); self.anchor = None; }
    /// A click on a row's box, or on a file: flips that row. With Shift, every row from the last
    /// one clicked to this one takes that row's new state. With Ctrl or Cmd, as a plain click.
    pub fn toggle(&mut self, path: &str, range: bool) {
        let shown: Vec<String> = self.shown().iter().map(|e| e.path.clone()).collect();
        let on = !self.selected.contains(path);
        let span = range.then(|| self.anchor.as_ref().and_then(|a| shown.iter().position(|p| p == a))).flatten()
            .zip(shown.iter().position(|p| p == path));
        match span {
            Some((a, b)) => for p in &shown[a.min(b)..=a.max(b)] { if on { self.selected.insert(p.clone()); } else { self.selected.remove(p); } },
            None => { if on { self.selected.insert(path.to_string()); } else { self.selected.remove(path); } }
        }
        self.anchor = Some(path.to_string());
    }
    /// Every row the filter shows, or none when they all are already.
    pub fn select_all(&mut self) {
        let shown: Vec<String> = self.shown().iter().map(|e| e.path.clone()).collect();
        if shown.iter().all(|p| self.selected.contains(p)) { self.clear_selection(); } else { self.selected.extend(shown); }
    }
    /// One download request for each picked row, in the order shown, then the picks clear.
    pub fn download_selected(&mut self) -> Vec<Request> {
        let out = self.shown().iter().filter(|e| self.selected.contains(&e.path)).map(|e| Request::Get(e.path.clone())).collect();
        self.clear_selection();
        out
    }
    /// How many rows are picked, how many of them are folders, and the files' total size.
    pub fn selection_summary(&self) -> (usize, usize, u64) {
        let picked: Vec<&Entry> = self.entries.iter().filter(|e| self.selected.contains(&e.path)).collect();
        (picked.len(), picked.iter().filter(|e| e.dir).count(), picked.iter().filter(|e| !e.dir).map(|e| e.size).sum())
    }
    /// A header click: the same column flips its direction, another one starts ascending,
    /// except dates and sizes, which start with the newest and largest.
    pub fn sort_by(&mut self, column: Sort) {
        if self.sort == column { self.descending = !self.descending; } else { self.sort = column; self.descending = column != Sort::Name; }
    }
    /// Rows to draw: unfinished first, then the newest finished ones. Returns them and how many more exist.
    pub fn visible(&self, max: usize) -> (Vec<&Transfer>, usize) {
        let mut rows: Vec<&Transfer> = self.transfers.iter().filter(|t| !t.finished()).collect();
        rows.extend(self.transfers.iter().rev().filter(|t| t.finished()));
        let max = max.min(VISIBLE);
        let more = rows.len().saturating_sub(max);
        rows.truncate(max);
        (rows, more)
    }
    /// One line for when there is no room for rows: what is running and what failed.
    pub fn summary(&self) -> String {
        let running = self.transfers.iter().filter(|t| !t.finished()).count();
        let failed = self.transfers.iter().filter(|t| t.phase == Phase::Failed && t.error != "Cancelled").count();
        match (running, failed) {
            (0, 0) => format!("{} finished", self.transfers.len()),
            (0, f) => format!("{f} failed"),
            (r, 0) => format!("{r} running"),
            (r, f) => format!("{r} running, {f} failed"),
        }
    }
    pub fn clear_finished(&mut self) {
        self.transfers.retain(|t| !t.finished());
    }
    /// The picked rows, in the order shown.
    pub fn picked(&self) -> Vec<Entry> {
        self.shown().into_iter().filter(|e| self.selected.contains(&e.path)).cloned().collect()
    }
    /// Takes the picks along to another folder.
    pub fn start_move(&mut self, paths: Vec<String>) {
        self.moving = paths;
        self.moving_from = self.path.clone();
        self.clear_selection();
    }
    /// Somewhere real, not where they came from, and not inside a folder being moved.
    pub fn can_move_here(&self) -> bool {
        let inside = |m: &String| self.path == *m || self.path.strip_prefix(m.as_str()).is_some_and(|rest| rest.starts_with(['/', '\\']));
        !self.moving.is_empty() && !self.path.is_empty() && self.path != self.moving_from && !self.moving.iter().any(inside)
    }
    pub fn move_here(&mut self) -> Option<Request> {
        if !self.can_move_here() {
            return None;
        }
        self.loading = true;
        Some(Request::Move { paths: std::mem::take(&mut self.moving), to: self.path.clone() })
    }
}

/// A name the host will take (the same rules as the host's `fs_edit::name_ok`), so the dialog
/// can say so before asking. Spaces around the name are dropped first.
pub fn name_ok(name: &str) -> bool {
    let name = name.trim();
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit());
    !name.is_empty() && name.chars().count() <= 200 && name != "." && name != ".." && !name.ends_with('.')
        && !name.chars().any(|c| c < ' ' || "<>:\"/\\|?*".contains(c)) && !reserved
}

/// What a file edit dialog is asking.
#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    NewFolder(String),
    Rename { path: String, name: String },
    Delete(Vec<Entry>),
}

/// `(label, path)` for each step of a path, starting with the computer's root list.
pub fn crumbs(path: &str) -> Vec<(String, String)> {
    let mut out = vec![("Computer".to_string(), String::new())];
    if path.is_empty() {
        return out;
    }
    if let Some(rest) = path.strip_prefix("\\\\") {
        let mut acc = String::from("\\\\");
        for (i, part) in rest.split('\\').filter(|p| !p.is_empty()).enumerate() {
            if i > 0 {
                acc.push('\\');
            }
            acc.push_str(part);
            out.push((part.to_string(), acc.clone()));
        }
        return out;
    }
    if path.starts_with('/') {
        out.push(("/".into(), "/".into()));
        let mut acc = String::new();
        for part in path.split('/').filter(|p| !p.is_empty()) {
            acc.push('/');
            acc.push_str(part);
            out.push((part.to_string(), acc.clone()));
        }
        return out;
    }
    let mut acc = String::new();
    for (i, part) in path.split('\\').filter(|p| !p.is_empty()).enumerate() {
        if i > 0 {
            acc.push('\\');
        }
        acc.push_str(part);
        // A drive is "C:\", not "C:".
        let full = if i == 0 && part.ends_with(':') { format!("{acc}\\") } else { acc.clone() };
        out.push((part.to_string(), full));
    }
    out
}

pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64;
    let mut unit = 0;
    while v >= 1024. && unit < UNITS.len() - 1 {
        v /= 1024.;
        unit += 1;
    }
    if v >= 100. {
        format!("{v:.0} {}", UNITS[unit])
    } else {
        format!("{v:.1} {}", UNITS[unit])
    }
}

/// `2026-11-09` for Unix seconds. Empty for 0, which hosts use for "unknown".
pub fn date(secs: u64) -> String {
    if secs == 0 {
        return String::new();
    }
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Where downloads go unless the user picked another folder.
pub fn default_save_dir() -> PathBuf {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    home.join("Downloads").join("Secpar")
}

enum Event {
    Paired(Computer),
    Failed(String),
}
enum Picked {
    Files(Result<Vec<PathBuf>, String>),
    Folder(Result<Option<PathBuf>, String>),
    /// A whole folder to send, keeping its layout.
    SendFolder(Result<Option<PathBuf>, String>),
}
struct Session {
    id: String,
    tx: mpsc::UnboundedSender<Request>,
    notices: mpsc::UnboundedReceiver<Notice>,
    events: mpsc::UnboundedReceiver<Event>,
    /// Account that owns the credential, when this is an account computer.
    owner: Option<String>,
}

pub struct Panel {
    ctx: egui::Context,
    save_dir: PathBuf,
    save_changed: Option<String>,
    /// Back to Computers was pressed.
    leave: bool,
    /// Each running transfer's speed: bytes then, when, and a smoothed bytes per second.
    rates: std::collections::HashMap<String, (u64, Instant, f64)>,
    chosen: Option<String>,
    /// An account computer waiting for the account worker to hand over its credential.
    pending: Option<String>,
    pending_since: Option<Instant>,
    /// When the person asked to open a computer, until its first folder listing is on screen.
    asked_at: Option<Instant>,
    /// A refused saved credential to drop before asking the account again.
    stale: Option<(String, String)>,
    /// The account computer that already got one automatic new credential.
    renewed: Option<String>,
    name: String,
    session: Option<Session>,
    pub view: View,
    dialog: Option<std_mpsc::Receiver<Picked>>,
    paired: Option<(String, String, Computer)>,
    message: String,
    /// The new folder, rename or delete dialog that is open.
    pub editing: Option<Edit>,
    /// The connection was opened by a stream so files the computer sends meanwhile are received.
    auto: bool,
    /// Drawing the panel over a stream, which is narrower than the page.
    in_stream: bool,
    #[cfg(feature = "ui-review")]
    inert: bool,
    /// Screenshot review against a real host: steps to run, and when to wait until.
    #[cfg(feature = "ui-review")]
    live: bool,
    #[cfg(feature = "ui-review")]
    script: std::collections::VecDeque<String>,
    #[cfg(feature = "ui-review")]
    script_wait: Option<std::time::Instant>,
}

impl Panel {
    pub fn new(ctx: egui::Context, save_dir: Option<&str>) -> Self {
        let save_dir = save_dir.filter(|d| !d.is_empty()).map(PathBuf::from).unwrap_or_else(default_save_dir);
        Self {
            ctx,
            save_dir,
            save_changed: None,
            leave: false,
            rates: Default::default(),
            chosen: None,
            pending: None,
            pending_since: None,
            asked_at: None,
            stale: None,
            renewed: None,
            name: String::new(),
            session: None,
            view: View::default(),
            dialog: None,
            paired: None,
            message: String::new(),
            editing: None,
            auto: false,
            in_stream: false,
            #[cfg(feature = "ui-review")]
            inert: false,
            #[cfg(feature = "ui-review")]
            live: false,
            #[cfg(feature = "ui-review")]
            script: Default::default(),
            #[cfg(feature = "ui-review")]
            script_wait: None,
        }
    }
    /// Screenshot review against a real host. Pairs with the one-time link in `link_file`, then runs
    /// `script`: `cd:PATH`, `get:NAME`, `put:LOCAL`, `wait:MS`, `idle`, separated by `;`.
    #[cfg(feature = "ui-review")]
    pub fn live(ctx: egui::Context, link_file: &str, script: &str, save_dir: &str) -> Self {
        let mut panel = Self::new(ctx, Some(save_dir));
        let link = std::fs::read_to_string(link_file).expect("pairing link file");
        let pairing = Pairing::parse(link.trim()).expect("pairing link");
        panel.open("live", "Review host", None, Source::Pair(pairing));
        panel.live = true;
        panel.script = script.split(';').filter(|s| !s.is_empty()).map(String::from).collect();
        panel
    }
    /// True once a live review has run its whole script.
    #[cfg(feature = "ui-review")]
    pub fn review_ready(&self) -> bool {
        !self.live || self.script.is_empty()
    }
    #[cfg(feature = "ui-review")]
    fn run_script(&mut self) {
        if !self.live || self.view.conn != Conn::Online || self.view.loading {
            return;
        }
        self.ctx.request_repaint_after(std::time::Duration::from_millis(100));
        if let Some(until) = self.script_wait {
            if std::time::Instant::now() < until {
                return;
            }
            self.script_wait = None;
        }
        let Some(step) = self.script.front().cloned() else { return };
        let (cmd, arg) = step.split_once(':').unwrap_or((step.as_str(), ""));
        match cmd {
            "cd" => {
                let request = self.view.go(arg);
                self.send(request);
            }
            "get" => match self.view.entries.iter().find(|e| e.name == arg).cloned() {
                Some(e) => self.send(Request::Get(e.path)),
                None => eprintln!("review script: {arg} is not in the listing"),
            },
            "put" => self.upload(vec![PathBuf::from(arg)]),
            "wait" => self.script_wait = Some(std::time::Instant::now() + std::time::Duration::from_millis(arg.parse().unwrap_or(0))),
            "idle" => {
                if self.view.transfers.is_empty() || self.view.transfers.iter().any(|t| !t.finished()) {
                    return;
                }
            }
            _ => {}
        }
        self.script.pop_front();
    }
    /// A page with made-up contents for the screenshot review. No connection exists.
    #[cfg(feature = "ui-review")]
    pub fn sample(ctx: egui::Context, page: &str) -> Self {
        let mut panel = Self::new(ctx, Some("C:\\Users\\Player\\Downloads\\Secpar"));
        panel.inert = true;
        panel.name = "Linux laptop".into();
        panel.chosen = Some("2".into());
        let file = |name: &str, size: u64, mtime: u64| Entry { name: name.into(), path: format!("/home/player/Documents/{name}"), dir: false, size, mtime };
        let dir = |name: &str, mtime: u64| Entry { name: name.into(), path: format!("/home/player/Documents/{name}"), dir: true, size: 0, mtime };
        let v = &mut panel.view;
        match page {
            "files-empty" => {}
            "files-off" => {
                v.conn = Conn::Online;
                v.problem = Some(proto::OFF.into());
                v.upload = false;
            }
            "files-closed" => v.conn = Conn::Closed(explain("Could not establish a secure connection", "Linux laptop").0),
            _ => {
                v.conn = Conn::Online;
                v.path = "/home/player/Documents".into();
                v.back = vec![String::new(), "/home/player".into()];
                v.entries = vec![
                    dir("Invoices 2026", 1_793_000_000),
                    dir("Photos from the trip to the coast with a very long folder name", 1_790_000_000),
                    file("budget.xlsx", 48_213, 1_794_000_000),
                    file("holiday-video-final-cut.mp4", 734_003_200, 1_792_000_000),
                    file("notes.txt", 812, 1_794_500_000),
                    file("scan 0042.pdf", 2_411_724, 1_790_500_000),
                ];
                let t = |id: &str, name: &str, up: bool, size: u64, done: u64, phase: Phase, path: &str, error: &str| Transfer { id: id.into(), name: name.into(), upload: up, size, done, phase, path: path.into(), error: error.into() };
                v.transfers = vec![
                    t("a", "holiday-video-final-cut.mp4", false, 734_003_200, 441_450_496, Phase::Active, "", ""),
                    t("b", "notes.txt", true, 812, 812, Phase::Done, "/home/player/Secpar/notes.txt", ""),
                    t("c", "scan 0042.pdf", true, 2_411_724, 0, Phase::Failed, "", "The computer refused the file. File transfer may be turned off there."),
                    t("d", "budget.xlsx", false, 48_213, 0, Phase::Queued, "", ""),
                ];
                if page == "files-downloads" {
                    v.path = "/home/player/Documents/Photos from the coast".into();
                    v.transfers = (0..8).map(|i| t(&format!("folder-{i}"), &format!("Photos from the coast/photo-{i:03}.jpg"), false, 8_388_608, if i == 0 { 2_097_152 } else { 0 }, if i == 0 { Phase::Active } else { Phase::Queued }, "", "")).collect();
                    v.transfers.push(t("upload", "notes.txt", true, 812, 400, Phase::Active, "", ""));
                }
                v.edit = true;
                if page.contains("picked") || page == "files-delete" {
                    v.selected = ["Invoices 2026", "budget.xlsx", "scan 0042.pdf"].iter().map(|n| format!("/home/player/Documents/{n}")).collect();
                    v.transfers.truncate(2);
                }
                if page == "files-delete" {
                    panel.editing = Some(Edit::Delete(panel.view.picked()));
                }
                if page == "files-rename" {
                    panel.view.transfers.truncate(2);
                    panel.editing = Some(Edit::Rename { path: "/home/player/Documents/notes.txt".into(), name: "notes from Monday.txt".into() });
                }
                if page == "files-moving" {
                    panel.view.transfers.truncate(2);
                    panel.view.moving = vec!["/home/player/Documents/budget.xlsx".into(), "/home/player/Documents/notes.txt".into()];
                    panel.view.moving_from = "/home/player".into();
                }

            }
        }
        panel
    }

    /// Back to Computers was pressed, once.
    pub fn take_leave(&mut self) -> bool { std::mem::take(&mut self.leave) }
    /// A new save folder to remember, once.
    pub fn take_save_dir(&mut self) -> Option<String> {
        self.save_changed.take()
    }
    /// The credential made while pairing an account computer, to be remembered by the account worker.
    pub fn take_paired(&mut self) -> Option<(String, String, Computer)> {
        self.paired.take()
    }
    /// The saved credential of an account computer that refused it: (account, computer).
    pub fn take_stale(&mut self) -> Option<(String, String)> {
        self.stale.take()
    }
    /// A connection from the account worker. Opens it if this page asked for that computer and
    /// `signed_in` is the account it belongs to.
    pub fn receive(&mut self, connection: OwnedConnection, signed_in: Option<&str>, name_of: impl Fn(&str) -> String) -> bool {
        let (owner, id, source) = owned_source(connection);
        if !self.wants(&id) || signed_in != Some(owner.as_str()) {
            return false;
        }
        let name = name_of(&id);
        self.open(&id, &name, Some(owner), source);
        true
    }
    /// True while this page waits for the account worker's answer about `id`.
    pub fn wants(&self, id: &str) -> bool {
        self.pending.as_deref() == Some(id)
    }

    /// Opens a computer. `owner` is the account that holds its credential, if any.
    pub fn open(&mut self, id: &str, name: &str, owner: Option<String>, source: Source) {
        self.close();
        self.auto = false;
        self.name = name.to_string();
        self.chosen = Some(id.to_string());
        self.pending = None;
        self.pending_since = None;
        self.message.clear();
        self.view.conn = Conn::Connecting;
        #[cfg(feature = "ui-review")]
        if self.inert {
            return;
        }
        let (tx, rx) = mpsc::unbounded_channel();
        let (note_tx, notices) = mpsc::unbounded_channel();
        let (event_tx, events) = mpsc::unbounded_channel();
        let (save, ctx) = (self.save_dir.clone(), self.ctx.clone());
        // A preview may already hold an authenticated connection to this computer.
        let borrow_key = owner.as_deref().and_then(|owner| crate::account::owned_key(owner, id).ok());
        std::thread::spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
                let _ = event_tx.send(Event::Failed("Could not start the file connection".into()));
                ctx.request_repaint();
                return;
            };
            runtime.block_on(async move {
                let device = crate::device_name();
                let paired = matches!(source, Source::Pair(_));
                let connected = match source {
                    Source::Saved(computer) => {
                        let asked = Instant::now();
                        let borrowed = match &borrow_key {
                            Some(key) => crate::previews::handoffs().take(key, crate::previews::HANDOFF_WAIT).await.filter(|c| c.computer.token == computer.token && c.computer.fingerprint == computer.fingerprint),
                            None => None,
                        };
                        match borrowed {
                            Some(connected) => {
                                secpar_client::connlog::note(&secpar_client::connlog::short_label(&connected.computer.id), "handoff", "preview", asked.elapsed().as_millis() as u64);
                                Ok(connected)
                            }
                            None => {
                                let connected = Connected::reconnect(computer, &device).await;
                                if let Ok(c) = &connected { crate::account::save_learned(c); }
                                connected
                            }
                        }
                    }
                    Source::Pair(pairing) => Connected::pair_lan_first(pairing, &device).await,
                    Source::Guest(grant) => Connected::guest(&grant.relay, &grant.pc, &grant.grant, &grant.name).await,
                };
                match connected {
                    Ok(connected) => {
                        if paired {
                            let _ = event_tx.send(Event::Paired(connected.computer.clone()));
                        }
                        let wake = ctx.clone();
                        proto::run(connected, save, rx, note_tx, Arc::new(move || wake.request_repaint())).await;
                    }
                    Err(error) => {
                        let _ = event_tx.send(Event::Failed(error));
                    }
                }
                ctx.request_repaint();
            });
        });
        self.session = Some(Session { id: id.to_string(), tx, notices, events, owner });
    }
    /// While a stream to a computer runs, keep a files connection to it too, so files that computer
    /// offers (Send to Secpar) arrive in the save folder. Does nothing if the page is already in use.
    pub fn background(&mut self, id: &str, name: &str, owner: Option<String>, source: Source) {
        if self.session.is_none() && self.pending.is_none() {
            self.open(id, name, owner, source);
            self.auto = true;
        }
    }
    /// The stream ended: close the connection `background` opened. Finished rows stay listed.
    pub fn end_background(&mut self) {
        if std::mem::take(&mut self.auto) {
            self.close();
        }
    }
    /// Waits for the account worker to hand over a credential for `id`.
    pub fn wait_for(&mut self, id: &str, name: &str) {
        self.close();
        self.name = name.to_string();
        self.chosen = Some(id.to_string());
        self.pending = Some(id.to_string());
        self.pending_since = Some(Instant::now());
        self.message.clear();
        self.view.conn = Conn::Connecting;
    }
    #[cfg(windows)]
    pub fn has_pending_work(&self) -> bool {
        self.pending.is_some() || self.dialog.is_some()
            || self.view.transfers.iter().any(|transfer| !transfer.finished())
    }

    /// Ends the connection. Anything still moving is cancelled and its partial file removed.
    pub fn close(&mut self) {
        if let Some(session) = self.session.take() {
            let _ = session.tx.send(Request::Stop);
        }
        self.pending = None;
        self.pending_since = None;
        // What already finished stays listed until it is cleared.
        let mut finished = std::mem::take(&mut self.view.transfers);
        finished.retain(Transfer::finished);
        self.view = View { transfers: finished, ..View::default() };
    }
    /// The account signed out: drop connections that used its credentials.
    pub fn account_gone(&mut self) {
        if self.session.as_ref().is_some_and(|s| s.owner.is_some()) || self.pending.is_some() {
            self.close();
        }
    }
    /// Reports a failure to get a credential from the account worker.
    pub fn fail(&mut self, why: &str) {
        if self.pending.take().is_some() {
            self.pending_since = None;
            self.asked_at = None;
            self.view.conn = Conn::Closed(why.to_string());
        }
    }

    fn send(&mut self, request: Request) {
        if let Some(session) = &self.session {
            let _ = session.tx.send(request);
        }
    }

    pub fn poll(&mut self) {
        let mut follow = vec![];
        let mut ended = false;
        let mut renew = None;
        if let Some(session) = self.session.as_mut() {
            while let Ok(event) = session.events.try_recv() {
                match event {
                    Event::Paired(computer) => {
                        if let Some(owner) = session.owner.clone() {
                            self.paired = Some((owner, session.id.clone(), computer));
                        }
                    }
                    Event::Failed(why) => {
                        let (text, refused) = explain(&why, &self.name);
                        match session.owner.clone() {
                            // The saved credential is out of date, for example after the computer
                            // was set up again. Get a new one through the account, once.
                            Some(owner) if refused && self.renewed.as_deref() != Some(session.id.as_str()) => {
                                self.renewed = Some(session.id.clone());
                                renew = Some((owner, session.id.clone()));
                            }
                            _ => self.view.conn = Conn::Closed(text),
                        }
                        ended = true;
                    }
                }
            }
            while let Ok(notice) = session.notices.try_recv() {
                let lost = matches!(&notice, Notice::Closed(why) if why != "Disconnected");
                if let (Notice::Listed { .. }, Some(asked)) = (&notice, self.asked_at.take()) {
                    // Everything between the click and the first folder on screen, in one line.
                    let label = self.chosen.as_deref().unwrap_or("");
                    secpar_client::connlog::note(&secpar_client::connlog::short_label(label), "first_reply", "click_to_listing", asked.elapsed().as_millis() as u64);
                }
                let applied = self.view.apply(notice);
                if let (true, Conn::Closed(why)) = (lost, &mut self.view.conn) {
                    *why = explain(why, &self.name).0;
                }
                if let Some(request) = applied {
                    follow.push(request);
                }
            }
            if matches!(self.view.conn, Conn::Closed(_)) {
                ended = true;
            }
        }
        for request in follow {
            self.send(request);
        }
        #[cfg(feature = "ui-review")]
        self.run_script();
        if ended {
            self.session = None;
            self.asked_at = None;
        }
        if let Some((owner, id)) = renew {
            let name = self.name.clone();
            self.wait_for(&id, &name);
            self.stale = Some((owner, id));
        }
        if self.pending_since.is_some_and(|since| since.elapsed() > PENDING_LIMIT) {
            self.fail("Secpar did not get an answer from the computer through your account. Try again.");
        }
        if let Some(rx) = &self.dialog {
            if let Ok(picked) = rx.try_recv() {
                self.dialog = None;
                match picked {
                    Picked::Files(Ok(paths)) => self.upload(paths),
                    Picked::Folder(Ok(Some(dir))) => {
                        self.save_changed = Some(dir.to_string_lossy().into_owned());
                        self.save_dir = dir.clone();
                        self.send(Request::SaveTo(dir));
                    }
                    Picked::SendFolder(Ok(Some(dir))) => self.upload(vec![dir]),
                    Picked::Folder(Ok(None)) | Picked::SendFolder(Ok(None)) => {}
                    Picked::Files(Err(e)) | Picked::Folder(Err(e)) | Picked::SendFolder(Err(e)) => self.message = e,
                }
            }
        }
    }

    fn upload(&mut self, paths: Vec<PathBuf>) {
        if !self.view.upload {
            self.message = if self.view.problem.as_deref() == Some(proto::OFF) { proto::OFF } else { "Update Secpar on this computer to send files to it." }.into();
            return;
        }
        // With edits allowed, files go into the folder that is open; otherwise, and from the
        // list of drives, into the computer's received files folder.
        let into = (self.view.edit && !self.view.path.is_empty()).then(|| self.view.path.clone());
        for (path, name) in proto::expand(&paths) {
            self.send(match &into {
                Some(dir) => Request::SendInto(path, name, dir.clone()),
                None => Request::SendAs(path, name),
            });
        }
    }

    fn pick(&mut self, folder: bool) { self.pick_as(if folder { 1 } else { 0 }) }
    /// 0 files to send, 1 the save folder, 2 a folder to send.
    fn pick_as(&mut self, kind: u8) {
        if self.dialog.is_some() {
            return;
        }
        self.message.clear();
        let (tx, rx) = std_mpsc::channel();
        let (ctx, start) = (self.ctx.clone(), self.save_dir.clone());
        std::thread::spawn(move || {
            let _ = tx.send(match kind {
                1 => Picked::Folder(dialogs::pick_folder(&start)),
                2 => Picked::SendFolder(dialogs::pick_folder(&start)),
                _ => Picked::Files(dialogs::pick_files()),
            });
            ctx.request_repaint();
        });
        self.dialog = Some(rx);
    }

    /// The computer the files connection is open to, or waiting for.
    pub fn session_for(&self) -> Option<&str> {
        self.session.as_ref().map(|s| s.id.as_str()).or(self.pending.as_deref())
    }
    /// The open connection is to `id` and lists its folders.
    pub fn online_with(&self, id: &str) -> bool {
        self.view.conn == Conn::Online && self.session.as_ref().is_some_and(|s| s.id == id)
    }
    /// Where files dropped now would land, as the drop hint says it.
    pub fn drop_target(&self) -> String {
        if self.view.edit && !self.view.path.is_empty() { self.view.path.clone() } else { "its received files folder".into() }
    }
    /// Files dropped on the stream: sent as Upload files would send them.
    pub fn drop_upload(&mut self, paths: Vec<PathBuf>) {
        if !paths.is_empty() { self.upload(paths); }
    }
    /// The Files panel over a running stream (owner, 2026-12-15): the page without its own header,
    /// already on the streamed computer, with a close glyph in place of Back.
    pub fn stream_panel(&mut self, ui: &mut egui::Ui) -> StreamPanel {
        self.poll();
        let mut out = StreamPanel::Stay;
        ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 32.), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.label(RichText::new("Files").font(design::display(22.)).color(design::TEXT));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if design::icon_button(ui, crate::icons::Icon::Close, "Close Files").clicked() { out = StreamPanel::Close; }
            });
        });
        ui.add_space(6.);
        match self.view.conn.clone() {
            Conn::Online => { self.in_stream = true; self.online(ui); self.in_stream = false; }
            Conn::Connecting => self.connection_row(ui, "Connecting", design::WARN),
            Conn::Idle | Conn::Closed(_) => {
                let why = match &self.view.conn { Conn::Closed(why) if !why.is_empty() => why.clone(), _ => "Files aren't open on this computer.".into() };
                ui.label(RichText::new(why).color(design::MUTED));
                ui.add_space(8.);
                if ui.add(design::primary("Open files")).clicked() { out = StreamPanel::Reopen; }
            }
        }
        out
    }

    /// Draws the page. `note` is what the account worker last said, shown while it pairs.
    pub fn ui(&mut self, ui: &mut egui::Ui, picks: &[Pick], note: &str) -> Option<Action> {
        self.poll();
        // A failed account request ends the wait.
        if self.pending.is_some() && !note.is_empty() && !note.starts_with("Pairing with") {
            let why = explain(note, &self.name).0;
            self.fail(&why);
        }
        let mut action = None;
        let mut leave = false;
        ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 32.), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            leave = design::icon_button(ui, crate::icons::Icon::Back, "Back to computers").clicked();
            // Signal: the page name large in the display face, the computer after it as a muted line.
            ui.label(RichText::new("Files").font(design::display(30.)).color(design::TEXT));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if self.view.conn != Conn::Idle && !matches!(self.view.conn, Conn::Closed(_)) {
                let online = self.view.conn == Conn::Online;
                if ui.add(if online { design::danger_pill("Disconnect") } else { design::pill("Cancel", false) }).clicked() {
                    self.close();
                }
            }
            if self.view.conn == Conn::Online {
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add_space(4.);
                    design::dot(ui, design::ACCENT);
                    ui.add(egui::Label::new(RichText::new(&self.name).size(13.).color(design::MUTED)).truncate()).on_hover_text(format!("Connected to {}", self.name));
                });
            }
        });
        });
        if leave { self.leave = true; }
        ui.add_space(6.);
        match self.view.conn.clone() {
            Conn::Idle | Conn::Closed(_) => {
                if let Conn::Closed(why) = &self.view.conn {
                    if !why.is_empty() {
                        ui.label(RichText::new(why).color(design::BAD));
                    }
                }
                action = self.picker(ui, picks);
            }
            Conn::Connecting => {
                self.connection_row(ui, "Connecting", design::WARN);
                if !note.is_empty() && self.pending.is_some() {
                    ui.label(RichText::new(note).color(design::MUTED));
                }
            }
            Conn::Online => self.online(ui),
        }
        action
    }

    fn picker(&mut self, ui: &mut egui::Ui, picks: &[Pick]) -> Option<Action> {
        if picks.is_empty() {
            ui.label(RichText::new("No computers to browse").color(design::MUTED));
            return None;
        }
        let current = self.chosen.as_ref().and_then(|id| picks.iter().find(|p| &p.id == id)).or_else(|| picks.iter().find(|p| p.ready)).or(picks.first()).cloned();
        let mut chosen = current.clone();
        let mut connect = false;
        ui.horizontal(|ui| {
            let gap = ui.spacing().item_spacing.x;
            let width = (ui.available_width() - 144. - gap).max(120.);
            egui::ComboBox::from_id_salt("files-computer")
                .width(width)
                .selected_text(chosen.as_ref().map_or(String::new(), |p| p.name.clone()))
                .show_ui(ui, |ui| {
                    for pick in picks {
                        let label = if pick.ready { pick.name.clone() } else { format!("{} (offline)", pick.name) };
                        if ui.selectable_label(chosen.as_ref().is_some_and(|c| c.id == pick.id), label).clicked() {
                            chosen = Some(pick.clone());
                        }
                    }
                });
            let failed = matches!(&self.view.conn, Conn::Closed(why) if !why.is_empty());
            connect = ui.add_enabled(chosen.as_ref().is_some_and(|p| p.ready), design::primary(if failed { "Retry" } else { "Open" })).clicked();
        });
        self.chosen = chosen.as_ref().map(|p| p.id.clone());
        let pick = chosen?;
        if !connect {
            return None;
        }
        self.renewed = None;
        match pick.saved {
            Some(computer) => {
                self.asked_at = Some(Instant::now());
                self.open(&pick.id, &pick.name, None, Source::Saved(computer));
                None
            }
            None => {
                self.wait_for(&pick.id, &pick.name);
                self.asked_at = Some(Instant::now());
                Some(Action::Owned(pick.id))
            }
        }
    }

    fn connection_row(&mut self, ui: &mut egui::Ui, status: &str, color: Color32) {
        ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), design::CONTROL), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            design::dot(ui, color);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(status).size(SMALL).color(design::MUTED));
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(&self.name).strong()).truncate());
                });
            });
        });
    }

    fn online(&mut self, ui: &mut egui::Ui) {
        let mut requests = vec![];
        // Room for transfer rows after the path bar, the bottom bar and a list worth looking at.
        let budget = ui.available_height() - 36. - 110. - 64.;
        // The folder stays the main thing: transfers take a bit under half the page at most.
        let share = ((ui.available_height() * 0.45 - 98.) / 76.).floor().max(0.);
        let rows = (budget / 76.).floor().min(share).clamp(0., VISIBLE as f32) as usize;
        // Reserve the complete control area even in short windows. The panel's default
        // half-height limit otherwise clips cancellation while the file list takes its minimum.
        let more_line = if self.view.transfers.len() > rows { 20. } else { 0. };
        let bottom_height = if self.view.transfers.is_empty() { 78. } else if rows == 0 { 102. } else { 98. + rows as f32 * 76. + more_line };
        egui::TopBottomPanel::bottom("files-bottom").exact_height(bottom_height).frame(egui::Frame::new()).show_separator_line(false).show_inside(ui, |ui| {
            ui.add_space(6.);
            self.transfers(ui, &mut requests, rows);
            self.bottom_bar(ui);
        });
        self.navigation(ui, &mut requests);
        self.selection_bar(ui, &mut requests);
        self.listing(ui, &mut requests);
        self.edit_dialog(ui, &mut requests);
        // Files dropped on the window go up.
        let dropped: Vec<PathBuf> = ui.ctx().input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !dropped.is_empty() {
            self.upload(dropped);
        }
        for request in requests {
            self.send(request);
        }
    }

    fn navigation(&mut self, ui: &mut egui::Ui, requests: &mut Vec<Request>) {
        if !self.view.browse {
            return;
        }
        let mut go = None;
        // Backspace goes back and F5 reloads, unless a text field has the keys.
        let typing = ui.ctx().wants_keyboard_input();
        let (back_key, reload_key) = ui.ctx().input(|i| (i.key_pressed(egui::Key::Backspace), i.key_pressed(egui::Key::F5)));
        if !typing && back_key && self.view.can_go_back() { requests.extend(self.view.go_back()); }
        if reload_key && !self.view.loading { requests.push(self.view.refresh()); }
        ui.horizontal(|ui| {
            if icons::button(ui, Icon::Back, "Back (Backspace)", self.view.can_go_back()) {
                requests.extend(self.view.go_back());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icons::button(ui, Icon::Refresh, "Refresh folder (F5)", !self.view.loading) {
                    requests.push(self.view.refresh());
                }
                if self.view.edit && !self.view.path.is_empty() && icons::button(ui, Icon::NewFolder, "New folder", self.editing.is_none()) {
                    self.editing = Some(Edit::NewFolder("New folder".into()));
                }
                // A filter for the folder, when there is room for it beside the path.
                if ui.available_width() >= 420. && !self.view.path.is_empty() {
                    ui.allocate_ui(egui::vec2(170., 32.), |ui| { design::search(ui, &mut self.view.filter, "Filter"); });
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let steps = crumbs(&self.view.path);
                    let width = ui.available_width();
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 32.), egui::Sense::hover());
                    ui.painter().rect(rect, 16, Color32::from_rgb(8, 10, 14), egui::Stroke::new(1_f32, design::LINE), egui::StrokeKind::Inside);
                    // The path as steps, each one a click away. When they do not all fit, the
                    // first ones fold into "…", which lists every step.
                    let font = egui::FontId::proportional(13.);
                    let widths: Vec<f32> = steps.iter().map(|(label, _)| ui.fonts_mut(|f| f.layout_no_wrap(label.clone(), font.clone(), design::TEXT).size().x) + 12.).collect();
                    let room = rect.width() - 24.;
                    let mut first = steps.len() - 1;
                    let mut used = widths[first].min(room);
                    while first > 0 && used + widths[first - 1] + 14. + 28. <= room { first -= 1; used += widths[first] + 14.; }
                    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(egui::vec2(10., 0.))).layout(egui::Layout::left_to_right(egui::Align::Center)));
                    child.spacing_mut().item_spacing.x = 2.;
                    child.set_clip_rect(rect);
                    if first > 0 {
                        let more = child.add(egui::Button::new("…").frame(false)).on_hover_text("Every folder on the way here");
                        egui::Popup::menu(&more).show(|ui| {
                            for (label, path) in &steps {
                                if ui.selectable_label(path == &self.view.path, label).clicked() { go = Some(path.clone()); ui.close(); }
                            }
                        });
                        icons::paint(&child, Icon::Chevron, egui::Rect::from_center_size(child.cursor().min + egui::vec2(6., 16.), egui::vec2(12., 12.)), design::MUTED);
                        child.add_space(12.);
                    }
                    for (index, (label, path)) in steps.iter().enumerate().skip(first) {
                        let last = index + 1 == steps.len();
                        let text = RichText::new(label).size(13.).color(if last { design::TEXT } else { design::MUTED });
                        let button = child.add(egui::Button::new(text).frame(false).truncate()).on_hover_text(if path.is_empty() { "Computer" } else { path.as_str() });
                        if button.clicked() && !last { go = Some(path.clone()); }
                        if !last {
                            icons::paint(&child, Icon::Chevron, egui::Rect::from_center_size(child.cursor().min + egui::vec2(6., 16.), egui::vec2(12., 12.)), design::MUTED);
                            child.add_space(12.);
                        }
                    }
                });
            });
        });
        if let Some(path) = go { requests.push(self.view.go(&path)); }
        ui.add_space(2.);
    }

    /// Shown while rows are picked: what is picked, and what can be done to all of them at once.
    fn selection_bar(&mut self, ui: &mut egui::Ui, requests: &mut Vec<Request>) {
        if !self.view.browse { return; }
        let typing = ui.ctx().wants_keyboard_input();
        let (all_key, clear_key) = ui.ctx().input(|i| (i.modifiers.command && i.key_pressed(egui::Key::A), i.key_pressed(egui::Key::Escape)));
        if !typing && all_key { self.view.select_all(); }
        if clear_key && !self.view.selected.is_empty() { self.view.clear_selection(); }
        if !self.view.moving.is_empty() {
            let n = self.view.moving.len();
            let text = if self.view.can_move_here() { format!("Moving {n} item{}. Move here?", if n == 1 { "" } else { "s" }) } else { format!("Moving {n} item{}. Open the folder they go to.", if n == 1 { "" } else { "s" }) };
            design::banner(ui, Icon::Move, RichText::new(text).size(13.), |ui| {
                if ui.add(design::pill("Cancel", false)).on_hover_text("Leave them where they are").clicked() { self.view.moving.clear(); }
                if ui.add_enabled(self.view.can_move_here(), design::pill("Move here", true).min_size(egui::vec2(96., 28.))).clicked() {
                    requests.extend(self.view.move_here());
                }
            });
            ui.add_space(4.);
        }
        let (count, folders, bytes) = self.view.selection_summary();
        if count == 0 { return; }
        // F2 renames the one pick; Delete asks before deleting the picks.
        let (rename_key, delete_key) = ui.ctx().input(|i| (i.key_pressed(egui::Key::F2), i.key_pressed(egui::Key::Delete)));
        if self.view.edit && !typing && self.editing.is_none() {
            let picked = self.view.picked();
            if rename_key && picked.len() == 1 { self.editing = Some(Edit::Rename { path: picked[0].path.clone(), name: picked[0].name.clone() }); }
            if delete_key && !picked.is_empty() { self.editing = Some(Edit::Delete(picked)); }
        }
        let mut text = format!("{count} picked");
        if folders > 0 { text += &format!(" · {folders} folder{}", if folders == 1 { "" } else { "s" }); }
        if bytes > 0 { text += &format!(" · {}", human_size(bytes)); }
        design::banner(ui, Icon::Check, RichText::new(text).size(13.), |ui| {
            if ui.add(design::pill(&format!("Download {count}"), true).min_size(egui::vec2(96., 28.))).on_hover_text("Download every picked file and folder").clicked() {
                requests.extend(self.view.download_selected());
            }
            let every = self.view.shown().iter().all(|e| self.view.selected.contains(&e.path));
            if ui.add(design::pill(if every { "Pick none" } else { "Pick all" }, false)).on_hover_text("Ctrl+A").clicked() { self.view.select_all(); }
            if ui.add(design::pill("Clear", false)).on_hover_text("Esc").clicked() { self.view.clear_selection(); }
            if self.view.edit {
                let picked = self.view.picked();
                if icons::button(ui, Icon::Delete, "Delete (Del)", self.editing.is_none()) { self.editing = Some(Edit::Delete(picked.clone())); }
                if icons::button(ui, Icon::Move, "Move to another folder", self.editing.is_none()) { self.view.start_move(picked.iter().map(|e| e.path.clone()).collect()); }
                if picked.len() == 1 && icons::button(ui, Icon::Rename, "Rename (F2)", self.editing.is_none()) {
                    self.editing = Some(Edit::Rename { path: picked[0].path.clone(), name: picked[0].name.clone() });
                }
            }
        });
        ui.add_space(4.);
    }

    fn listing(&mut self, ui: &mut egui::Ui, requests: &mut Vec<Request>) {
        let width = ui.available_width();
        // The frame takes exactly what is left, so rows can never run past its border.
        let inner = (ui.available_height() - 2.).max(0.);
        design::surface().inner_margin(0).show(ui, |ui| {
            ui.set_width(width - 2.);
            ui.set_min_height(inner);
            ui.set_max_height(inner);
            if !self.view.browse {
                ui.add_space(12.);
                ui.horizontal(|ui| {
                    ui.add_space(12.);
                    ui.label(RichText::new("Update Secpar on this computer to browse its files.").color(design::MUTED));
                });
                return;
            }
            if let Some(problem) = &self.view.problem {
                ui.add_space(12.);
                ui.horizontal(|ui| {
                    ui.add_space(12.);
                    ui.label(RichText::new(problem).color(design::BAD));
                });
                return;
            }
            if self.view.entries.is_empty() {
                ui.add_space(12.);
                ui.horizontal(|ui| {
                    ui.add_space(12.);
                    ui.label(RichText::new(if self.view.loading { "Loading…" } else { "This folder is empty" }).color(design::MUTED));
                });
                return;
            }
            ui.spacing_mut().item_spacing.y = 0.;
            // The rows sit beside the scroll bar's gutter, so the header leaves room for it too.
            // The list's bar lies over the rows' right margin, so rows and header run edge to edge.
            let mut bar = ui.spacing().scroll;
            bar.floating = true;
            bar.floating_allocated_width = 0.;
            bar.floating_width = 6.;
            bar.dormant_background_opacity = 0.;
            ui.spacing_mut().scroll = bar;
            let columns = Columns::new(ui.available_width());
            let heading_height = if inner >= 72. {
                if let Some(column) = header(ui, &columns, self.view.sort, self.view.descending) { self.view.sort_by(column); }
                26.
            } else { 0. };
            let mut open = None;
            let mut toggle = None;
            let (mut menu, mut moving) = (None, None);
            let shown = self.view.shown();
            design::scroll(ui, egui::ScrollArea::vertical().auto_shrink([false, false]).min_scrolled_height(0.).max_height((inner - heading_height).max(0.)), |ui| {
                ui.spacing_mut().item_spacing.y = 0.;
                if shown.is_empty() {
                    ui.add_space(12.);
                    ui.horizontal(|ui| { ui.add_space(12.); ui.label(RichText::new("Nothing here matches the filter").color(design::MUTED)); });
                }
                for entry in shown {
                    match row(ui, &columns, entry, self.view.selected.contains(&entry.path), self.view.edit) {
                        RowAction::Open => open = Some(entry.path.clone()),
                        RowAction::Download => requests.push(Request::Get(entry.path.clone())),
                        RowAction::Toggle(range) => toggle = Some((entry.path.clone(), range)),
                        RowAction::Rename => menu = Some(Edit::Rename { path: entry.path.clone(), name: entry.name.clone() }),
                        RowAction::Delete => menu = Some(Edit::Delete(vec![entry.clone()])),
                        RowAction::Move => moving = Some(entry.path.clone()),
                        RowAction::None => {}
                    }
                }
            });
            if menu.is_some() && self.editing.is_none() { self.editing = menu; }
            if let Some(path) = moving { self.view.start_move(vec![path]); }
            if let Some((path, range)) = toggle { self.view.toggle(&path, range); }
            if let Some(path) = open {
                requests.push(self.view.go(&path));
            }
        });
    }

    /// New folder, rename and delete each ask first, in a small dialog over the page.
    fn edit_dialog(&mut self, ui: &mut egui::Ui, requests: &mut Vec<Request>) {
        let Some(edit) = self.editing.clone() else { return };
        let mut close = false;
        let mut done: Option<Request> = None;
        let modal = egui::Modal::new(egui::Id::new("files-edit")).frame(design::surface().inner_margin(18).corner_radius(12)).show(ui.ctx(), |ui| {
            ui.set_width(320_f32.min(ui.ctx().content_rect().width() - 64.));
            ui.spacing_mut().item_spacing.y = 10.;
            let buttons = |ui: &mut egui::Ui, label: &str, ok: bool, danger: bool| -> (bool, bool) {
                let mut out = (false, false);
                ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), design::CONTROL), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let go = if danger {
                        egui::Button::new(RichText::new(label).strong().color(Color32::from_rgb(40, 8, 8))).fill(design::BAD).corner_radius(14).min_size(egui::vec2(88., 30.))
                    } else { design::pill(label, true).min_size(egui::vec2(88., 30.)) };
                    out.0 = ui.add_enabled(ok, go).clicked();
                    out.1 = ui.add(design::pill("Cancel", false).min_size(egui::vec2(88., 30.))).clicked();
                });
                out
            };
            match edit {
                Edit::NewFolder(mut name) | Edit::Rename { mut name, .. } => {
                    let renaming = matches!(self.editing, Some(Edit::Rename { .. }));
                    ui.heading(if renaming { "Rename" } else { "New folder" });
                    let field = ui.add(egui::TextEdit::singleline(&mut name).desired_width(f32::INFINITY).min_size(egui::vec2(0., 30.)).vertical_align(egui::Align::Center));
                    if !field.has_focus() && !field.lost_focus() { field.request_focus(); }
                    let ok = name_ok(&name);
                    if !ok && !name.trim().is_empty() {
                        ui.label(RichText::new("Names cannot use \\ / : * ? \" < > | or end with a dot.").size(SMALL).color(design::BAD));
                    }
                    let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let (go, cancel) = buttons(ui, if renaming { "Rename" } else { "Create" }, ok, false);
                    close = cancel;
                    if ok && (go || enter) {
                        let name = name.trim().to_string();
                        done = Some(match &self.editing {
                            Some(Edit::Rename { path, .. }) => Request::Rename { path: path.clone(), name },
                            _ => Request::Mkdir { parent: self.view.path.clone(), name },
                        });
                    }
                    match &mut self.editing {
                        Some(Edit::NewFolder(n)) | Some(Edit::Rename { name: n, .. }) => *n = name,
                        _ => {}
                    }
                }
                Edit::Delete(entries) => {
                    let title = match entries.as_slice() {
                        [one] => format!("Delete {}?", one.name),
                        many => format!("Delete {} items?", many.len()),
                    };
                    ui.add(egui::Label::new(RichText::new(title).heading()).truncate());
                    let folders = entries.iter().filter(|e| e.dir).count();
                    let mut text = "They are deleted for good on this computer, not put in its Recycle Bin or Trash.".to_string();
                    if entries.len() == 1 { text = text.replace("They are", "It is"); }
                    if folders > 0 { text += if folders == 1 { " Everything inside the folder goes too." } else { " Everything inside the folders goes too." }; }
                    ui.label(RichText::new(text).color(design::MUTED));
                    let (go, cancel) = buttons(ui, "Delete", true, true);
                    close = cancel;
                    if go { done = Some(Request::Delete(entries.iter().map(|e| e.path.clone()).collect())); }
                }
            }
        });
        if modal.should_close() { close = true; }
        if let Some(request) = done {
            if matches!(request, Request::Delete(_)) { self.view.clear_selection(); }
            self.view.loading = true;
            requests.push(request);
            close = true;
        }
        if close { self.editing = None; }
    }

    fn transfers(&mut self, ui: &mut egui::Ui, requests: &mut Vec<Request>, max: usize) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Transfers").font(design::display(18.)).color(design::TEXT));
            let going = self.view.transfers.iter().filter(|t| !t.finished()).count();
            // The narrow panel over a stream leaves the count out rather than crowd the buttons.
            if going > 0 && !(self.in_stream && ui.available_width() < 330.) { ui.label(RichText::new(format!("{going} going")).size(SMALL).color(design::MUTED)); }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(design::pill("Cancel downloads", false)).on_hover_text("Cancel all downloads, including pending folder contents. Uploads continue.").clicked() {
                    requests.push(Request::CancelDownloads);
                }
                let uploads: Vec<String> = self.view.transfers.iter().filter(|t| t.upload && !t.finished()).map(|t| t.id.clone()).collect();
                if !uploads.is_empty() && ui.add(design::pill("Cancel uploads", false)).on_hover_text("Stop every file still going to this computer").clicked() {
                    requests.extend(uploads.into_iter().map(Request::Cancel));
                }
                if self.view.transfers.iter().any(Transfer::finished) && icons::button(ui, Icon::Close, "Clear finished transfers", true) {
                    self.view.clear_finished();
                }
            });
        });
        if self.view.transfers.is_empty() { return; }
        if max == 0 {
            ui.label(RichText::new(self.view.summary()).size(SMALL).color(design::MUTED));
            return;
        }
        // Speed, smoothed over half-second steps so the time left does not jump about.
        let now = Instant::now();
        self.rates.retain(|id, _| self.view.transfers.iter().any(|t| &t.id == id && t.phase == Phase::Active));
        for t in self.view.transfers.iter().filter(|t| t.phase == Phase::Active) {
            let entry = self.rates.entry(t.id.clone()).or_insert((t.done, now, 0.));
            let seconds = now.duration_since(entry.1).as_secs_f64();
            if seconds >= 0.5 {
                let sample = t.done.saturating_sub(entry.0) as f64 / seconds;
                entry.2 = if entry.2 == 0. { sample } else { entry.2 * 0.7 + sample * 0.3 };
                entry.0 = t.done;
                entry.1 = now;
            }
        }
        let (rows, more) = self.view.visible(max);
        design::surface().inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.;
            for t in rows {
                let rate = self.rates.get(&t.id).map(|r| r.2).filter(|r| *r > 0.);
                if transfer_row(ui, t, rate) {
                    requests.push(Request::Cancel(t.id.clone()));
                }
            }
            if more > 0 {
                ui.label(RichText::new(format!("and {more} more")).size(SMALL).color(design::MUTED));
            }
        });
        ui.add_space(6.);
    }

    fn bottom_bar(&mut self, ui: &mut egui::Ui) {
        if self.in_stream {
            // Over a stream: send files, and say that dropping them on the stream works too. The
            // download folder is chosen on the Files page.
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add_enabled(self.view.upload && self.dialog.is_none(), design::primary("Upload files")).on_hover_text("Send files to this computer").clicked() {
                        self.pick(false);
                    }
                    if ui.available_width() > 250. && ui.add_enabled(self.view.upload && self.dialog.is_none(), egui::Button::new("Upload folder")).on_hover_text("Send a whole folder, keeping what is inside it in place").clicked() {
                        self.pick_as(2);
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new("Or drop files on the stream").size(SMALL).color(design::MUTED)).truncate());
                    });
                });
            });
            if !self.message.is_empty() { ui.label(RichText::new(&self.message).color(design::BAD)); }
            return;
        }
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(self.view.upload && self.dialog.is_none(), design::primary("Upload files")).on_hover_text(if self.view.edit && !self.view.path.is_empty() { "Send files into the folder that is open. Dropping files on this window works too." } else { "Send files to this computer. They land in its received files folder, Downloads\\Secpar unless its Hosting settings name another. Dropping files on this window works too." }).clicked() {
                    self.pick(false);
                }
                if ui.add_enabled(self.view.upload && self.dialog.is_none(), egui::Button::new("Upload folder")).on_hover_text("Send a whole folder, keeping what is inside it in place").clicked() {
                    self.pick_as(2);
                }
                if ui.add_enabled(self.dialog.is_none(), egui::Button::new("Change")).on_hover_text("Choose the download folder").clicked() { self.pick(true); }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let text = self.save_dir.to_string_lossy();
                    let label = ui.add(egui::Label::new(RichText::new(format!("Save to {text}")).size(SMALL).color(design::MUTED)).truncate().sense(egui::Sense::click()))
                        .on_hover_text(format!("{text}\nClick to open it")).on_hover_cursor(egui::CursorIcon::PointingHand);
                    if label.clicked() { let _ = open::that_detached(&self.save_dir); }
                });
            });
        });
        if !self.message.is_empty() {
            ui.label(RichText::new(&self.message).color(design::BAD));
        }
    }

}

struct Columns {
    width: f32,
    button: f32,
    size: f32,
    date: f32,
}
/// Room at each side of a row. The right one also holds the list's scroll bar.
const PAD: f32 = 12.;
const PAD_RIGHT: f32 = 18.;
impl Columns {
    fn new(width: f32) -> Self {
        Self { width, button: 28., size: 65., date: if width >= 590. { 88. } else { 0. } }
    }
    fn right(&self) -> f32 {
        self.width - PAD_RIGHT
    }
    fn button_x(&self) -> f32 {
        self.right() - self.button
    }
    fn size_right(&self) -> f32 {
        self.button_x() - 12.
    }
    fn date_x(&self) -> f32 {
        self.size_right() - self.size - 12. - self.date
    }
    /// Left edge of the modified column, or None when the window is too narrow for it.
    fn name_right(&self) -> f32 {
        if self.date > 0. { self.date_x() - 12. } else { self.size_right() - self.size - 12. }
    }
}

/// The column names. Each one sorts by itself; the sorted one carries an arrow.
fn header(ui: &mut egui::Ui, c: &Columns, sort: Sort, descending: bool) -> Option<Sort> {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(c.width, 26.), egui::Sense::hover());
    let font = design::bold(11.);
    let y = rect.center().y;
    let mut picked = None;
    let mut column = |ui: &mut egui::Ui, label: &str, kind: Sort, x: f32, align: egui::Align2| {
        let on = kind == sort;
        // Small capitals, letter-spaced, as the lists' headings elsewhere.
        let text = label.to_uppercase();
        let galley = ui.painter().layout_no_wrap(text.clone(), font.clone(), design::MUTED);
        let left = if align == egui::Align2::RIGHT_CENTER { x - galley.size().x } else { x };
        let hit = egui::Rect::from_min_size(egui::pos2(left - 4., rect.top()), egui::vec2(galley.size().x + 8., rect.height()));
        // The sorted column carries a Lucide chevron beside its name: up for rising, down for falling.
        if on {
            let at = if align == egui::Align2::RIGHT_CENTER { left - 9. } else { left + galley.size().x + 9. };
            icons::paint(ui, if descending { Icon::ChevronDown } else { Icon::ChevronUp }, egui::Rect::from_center_size(egui::pos2(at, y), egui::vec2(12., 12.)), design::TEXT);
        }
        let response = ui.interact(hit, ui.id().with(("sort", label)), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let colour = if on || response.hovered() { design::TEXT } else { design::MUTED };
        ui.painter().text(egui::pos2(x, y), align, text, font.clone(), colour);
        response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, true, on, format!("Sort by {label}")));
        if response.clicked() { picked = Some(kind); }
    };
    column(ui, "Name", Sort::Name, rect.left() + PAD + CHECK + 18., egui::Align2::LEFT_CENTER);
    if c.date > 0. { column(ui, "Modified", Sort::Modified, rect.left() + c.date_x(), egui::Align2::LEFT_CENTER); }
    column(ui, "Size", Sort::Size, rect.left() + c.size_right(), egui::Align2::RIGHT_CENTER);
    ui.painter().hline(rect.x_range(), rect.bottom(), egui::Stroke::new(1_f32, design::LINE));
    picked
}

enum RowAction {
    None,
    Open,
    Download,
    /// Pick or unpick the row; true with Shift, for a run of rows.
    Toggle(bool),
    Rename,
    Move,
    Delete,
}
/// The pick box's width, before the row's glyph.
const CHECK: f32 = 24.;
fn row(ui: &mut egui::Ui, c: &Columns, e: &Entry, selected: bool, edit: bool) -> RowAction {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(c.width, ROW), egui::Sense::click());
    let response_hovered = response.hovered();
    let mut action = RowAction::None;
    if selected {
        ui.painter().rect_filled(rect, 0., Color32::from_rgb(20, 46, 42));
    } else if response.hovered() {
        ui.painter().rect_filled(rect, 0., Color32::from_rgb(31, 39, 51));
    }
    let y = rect.center().y;
    let check = egui::Rect::from_center_size(egui::pos2(rect.left() + PAD + 7., y), egui::vec2(14., 14.));
    let check_hit = ui.interact(check.expand(6.), ui.id().with(("pick", &e.path)), egui::Sense::click());
    check_hit.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, selected, format!("Pick {}", e.name)));
    let shown = selected || response.hovered() || check_hit.hovered();
    if selected {
        ui.painter().rect_filled(check, 3, design::ACCENT);
        icons::paint(ui, Icon::Check, check.shrink(1.), Color32::from_rgb(0, 38, 28));
    } else if shown {
        ui.painter().rect_stroke(check, 3, egui::Stroke::new(1.5_f32, design::MUTED), egui::StrokeKind::Inside);
    }
    let (shift, command) = ui.input(|i| (i.modifiers.shift, i.modifiers.command));
    if check_hit.clicked() {
        action = RowAction::Toggle(shift);
    } else if response.clicked() {
        // A folder opens; a file, or any row with Shift or Ctrl held, is picked instead.
        action = if e.dir && !shift && !command { RowAction::Open } else { RowAction::Toggle(shift) };
    }
    icons::paint(ui, if e.dir { Icon::Folder } else { Icon::File }, egui::Rect::from_center_size(egui::pos2(rect.left() + PAD + CHECK + 4., y), egui::vec2(16., 16.)), design::MUTED);
    response.widget_info(|| egui::WidgetInfo::selected(if e.dir { egui::WidgetType::Button } else { egui::WidgetType::Checkbox }, true, selected, &e.name));
    // Right-click: what can be done to this one row.
    response.context_menu(|ui| {
        let item = |ui: &mut egui::Ui, icon: Icon, label: &str| {
            let r = ui.add(egui::Button::new(format!("      {label}")).frame(false).min_size(egui::vec2(150., 26.)));
            icons::paint(ui, icon, egui::Rect::from_center_size(egui::pos2(r.rect.left() + 12., r.rect.center().y), egui::vec2(14., 14.)), design::MUTED);
            r.clicked()
        };
        if item(ui, Icon::Download, "Download") { action = RowAction::Download; }
        if edit {
            if item(ui, Icon::Rename, "Rename") { action = RowAction::Rename; }
            if item(ui, Icon::Move, "Move") { action = RowAction::Move; }
            if item(ui, Icon::Delete, "Delete") { action = RowAction::Delete; }
        }
    });
    response.on_hover_text(&e.name);
    let name_left = rect.left() + PAD + CHECK + 18.;
    let max = (rect.left() + c.name_right() - name_left).max(40.);
    let mut job = egui::text::LayoutJob::simple_singleline(e.name.clone(), egui::FontId::proportional(14.), design::TEXT);
    job.wrap = egui::text::TextWrapping { max_width: max, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let p = ui.painter();
    p.galley(egui::pos2(name_left, y - galley.size().y / 2.), galley, design::TEXT);
    let font = egui::FontId::proportional(SMALL);
    if c.date > 0. { p.text(egui::pos2(rect.left() + c.date_x(), y), egui::Align2::LEFT_CENTER, date(e.mtime), font.clone(), design::MUTED); }
    if !e.dir {
        p.text(egui::pos2(rect.left() + c.size_right(), y), egui::Align2::RIGHT_CENTER, human_size(e.size), font, design::MUTED);
    }
    p.hline(rect.x_range(), rect.bottom(), egui::Stroke::new(1_f32, Color32::from_rgb(33, 41, 53)));
    // A quiet glyph that lights up under the pointer, so the rows keep their air.
    let button = egui::Rect::from_center_size(egui::pos2(rect.left() + c.button_x() + c.button / 2., y), egui::vec2(28., 28.));
    let label = format!("Download {}{}", if e.dir { "folder " } else { "" }, e.name);
    let hit = ui.interact(button, ui.id().with(("download", &e.path)), egui::Sense::click()).on_hover_text(&label);
    hit.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &label));
    if hit.hovered() {
        ui.painter().rect_filled(button, 6, Color32::from_rgb(44, 54, 70));
    }
    icons::paint(ui, Icon::Download, egui::Rect::from_center_size(button.center(), egui::vec2(16., 16.)), if hit.hovered() || response_hovered { design::TEXT } else { design::MUTED });
    if hit.clicked() {
        action = RowAction::Download;
    }
    action
}

/// One transfer. Returns true when Cancel was clicked.
/// Time left at this speed, in plain words.
pub fn time_left(bytes: u64, rate: f64) -> String {
    let seconds = (bytes as f64 / rate.max(1.)).ceil() as u64;
    match seconds {
        0..=59 => format!("{seconds} s left"),
        60..=3599 => format!("{} min left", seconds.div_ceil(60)),
        _ => format!("{} h {} min left", seconds / 3600, (seconds % 3600) / 60),
    }
}

fn transfer_row(ui: &mut egui::Ui, t: &Transfer, rate: Option<f64>) -> bool {
    let mut cancel = false;
    ui.horizontal(|ui| {
        icons::status(ui, if t.upload { Icon::Upload } else { Icon::Download }, if t.upload { "Upload" } else { "Download" }, true);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !t.finished() { cancel = icons::button(ui, Icon::Close, "Cancel this transfer", true); }
            // How far along, in mint in the display face, as the ping is on the bar.
            if t.phase == Phase::Active && t.size > 0 {
                ui.label(RichText::new(format!("{:.0}%", t.done as f64 * 100. / t.size as f64)).font(design::display(15.)).color(design::ACCENT));
            }
            // A finished download opens its folder here.
            if t.phase == Phase::Done && !t.upload && !t.path.is_empty() && icons::button(ui, Icon::Folder, "Show in folder", true) {
                let path = std::path::Path::new(&t.path);
                let _ = open::that_detached(path.parent().unwrap_or(path));
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(&t.name).truncate()).on_hover_text(&t.name);
            });
        });
    });
    let status = match t.phase {
        Phase::Queued => "Waiting".into(),
        Phase::Active => match rate {
            Some(rate) => format!("{} of {} · {}/s · {}", human_size(t.done), human_size(t.size), human_size(rate as u64), time_left(t.size.saturating_sub(t.done), rate)),
            None => format!("{} of {}", human_size(t.done), human_size(t.size)),
        },
        Phase::Done => "Done".into(),
        Phase::Failed => if t.error == "Cancelled" { "Cancelled".into() } else { "Failed".into() },
    };
    ui.label(RichText::new(status).size(SMALL).color(design::MUTED));
    match t.phase {
        Phase::Active | Phase::Queued => {
            design::progress(ui, if t.size == 0 { 0. } else { t.done as f32 / t.size as f32 });
        }
        Phase::Done if !t.path.is_empty() => {
            ui.add(egui::Label::new(RichText::new(format!("{} {}", if t.upload { "Sent to" } else { "Saved to" }, t.path)).size(SMALL).color(design::MUTED)).truncate());
        }
        Phase::Failed if !t.error.is_empty() && t.error != "Cancelled" => {
            ui.add(egui::Label::new(RichText::new(&t.error).size(SMALL).color(design::BAD)).truncate()).on_hover_text(&t.error);
        }
        _ => {}
    }
    cancel
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, dir: bool) -> Entry {
        Entry { name: name.into(), path: format!("/x/{name}"), dir, size: 1, mtime: 0 }
    }
    fn transfer(id: &str, phase: Phase) -> Transfer {
        Transfer { id: id.into(), name: id.into(), upload: false, size: 10, done: 0, phase, path: String::new(), error: String::new() }
    }

    #[test]
    fn crumbs_for_windows_paths() {
        let c = crumbs("C:\\Users\\c\\Documents");
        let labels: Vec<_> = c.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(labels, ["Computer", "C:", "Users", "c", "Documents"]);
        assert_eq!(c[0].1, "");
        assert_eq!(c[1].1, "C:\\", "a drive keeps its trailing slash");
        assert_eq!(c[2].1, "C:\\Users");
        assert_eq!(c[4].1, "C:\\Users\\c\\Documents");
        assert_eq!(crumbs("C:\\").len(), 2);
    }
    #[test]
    fn crumbs_for_unix_and_network_paths() {
        let c = crumbs("/home/player/Documents");
        let labels: Vec<_> = c.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(labels, ["Computer", "/", "home", "player", "Documents"]);
        assert_eq!(c[1].1, "/");
        assert_eq!(c[3].1, "/home/player");
        assert_eq!(crumbs("/").len(), 2);
        let unc = crumbs("\\\\server\\share\\dir");
        assert_eq!(unc[1].1, "\\\\server");
        assert_eq!(unc[3].1, "\\\\server\\share\\dir");
        assert_eq!(crumbs("").len(), 1);
    }
    #[test]
    fn sizes_and_dates_read_plainly() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1024), "1.0 KB");
        assert_eq!(human_size(250 * 1024), "250 KB");
        assert_eq!(human_size(10 * 1024 * 1024), "10.0 MB");
        assert_eq!(human_size(3 * 1024 * 1024 * 1024), "3.0 GB");
        assert_eq!(date(0), "");
        assert_eq!(date(86_400 * 365), "1971-01-01");
        assert_eq!(date(1_709_164_800), "2024-02-29");
        assert_eq!(date(1_794_000_000), "2026-11-06");
    }
    #[test]
    fn the_roots_list_loads_when_the_host_is_ready() {
        let mut v = View::default();
        assert!(matches!(v.apply(Notice::Ready { browse: true, upload: true, edit: false }), Some(Request::List(p)) if p.is_empty()));
        assert!(v.loading && v.conn == Conn::Online);
        v.apply(Notice::Listed { path: String::new(), entries: vec![entry("a", true)] });
        assert!(!v.loading);
        assert_eq!(v.entries.len(), 1);
    }
    #[test]
    fn a_host_without_browsing_asks_for_nothing() {
        let mut v = View::default();
        assert!(v.apply(Notice::Ready { browse: false, upload: true, edit: false }).is_none());
        assert!(!v.browse && v.upload);
    }
    #[test]
    fn folders_open_and_back_returns_in_order() {
        let mut v = View::default();
        v.apply(Notice::Ready { browse: true, upload: true, edit: false });
        assert!(matches!(v.go("/home"), Request::List(p) if p == "/home"));
        v.go("/home/me");
        assert_eq!(v.path, "/home/me");
        assert!(matches!(v.go_back(), Some(Request::List(p)) if p == "/home"));
        assert!(matches!(v.go_back(), Some(Request::List(p)) if p.is_empty()));
        assert!(v.go_back().is_none() && !v.can_go_back());
        // Opening the folder already shown does not stack history.
        v.go("");
        assert!(!v.can_go_back());
    }
    #[test]
    fn a_late_listing_for_another_folder_is_ignored() {
        let mut v = View::default();
        v.go("/a");
        v.go("/b");
        v.apply(Notice::Listed { path: "/a".into(), entries: vec![entry("old", false)] });
        assert!(v.entries.is_empty() && v.loading);
        v.apply(Notice::Listed { path: "/b".into(), entries: vec![entry("new", false)] });
        assert_eq!(v.entries[0].name, "new");
    }
    #[test]
    fn a_refused_listing_shows_the_reason_and_stops_loading() {
        let mut v = View::default();
        v.go("/a");
        v.apply(Notice::Problem(proto::OFF.into()));
        assert!(!v.loading && !v.upload);
        assert_eq!(v.problem.as_deref(), Some("File transfer is turned off on this computer."));
        v.refresh();
        assert!(v.problem.is_none());
    }
    #[test]
    fn transfer_updates_replace_their_row() {
        let mut v = View::default();
        v.apply(Notice::Transfer(transfer("a", Phase::Queued)));
        let mut t = transfer("a", Phase::Active);
        t.done = 5;
        v.apply(Notice::Transfer(t));
        v.apply(Notice::Transfer(transfer("b", Phase::Queued)));
        assert_eq!(v.transfers.len(), 2);
        assert_eq!(v.transfers[0].done, 5);
    }
    #[test]
    fn unfinished_rows_come_first_and_extra_rows_are_counted() {
        let mut v = View::default();
        for (id, phase) in [("a", Phase::Done), ("b", Phase::Failed), ("c", Phase::Active), ("d", Phase::Queued), ("e", Phase::Done)] {
            v.apply(Notice::Transfer(transfer(id, phase)));
        }
        let (rows, more) = v.visible(3);
        let ids: Vec<_> = rows.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["c", "d", "e"], "newest finished first after the running ones");
        assert_eq!(more, 2);
        v.clear_finished();
        assert_eq!(v.transfers.len(), 2);
    }
    #[test]
    fn the_summary_counts_what_is_running_and_what_failed() {
        let mut v = View::default();
        for (id, phase) in [("a", Phase::Done), ("b", Phase::Failed), ("c", Phase::Active)] {
            v.apply(Notice::Transfer(transfer(id, phase)));
        }
        assert_eq!(v.summary(), "1 running, 1 failed");
        v.clear_finished();
        assert_eq!(v.summary(), "1 running");
        assert_eq!(v.visible(0).1, 1);
    }
    #[test]
    fn the_transfer_list_is_bounded_by_dropping_old_finished_rows() {
        let mut v = View::default();
        for i in 0..(KEEP + 50) {
            v.apply(Notice::Transfer(transfer(&format!("t{i}"), Phase::Done)));
        }
        assert_eq!(v.transfers.len(), KEEP);
        assert_eq!(v.transfers[0].id, "t50");
    }
    #[test]
    fn closing_keeps_the_reason_and_hides_a_plain_disconnect() {
        let mut v = View::default();
        v.apply(Notice::Closed("Connection closed".into()));
        assert_eq!(v.conn, Conn::Closed("Connection closed".into()));
        v.apply(Notice::Closed("Disconnected".into()));
        assert_eq!(v.conn, Conn::Closed(String::new()));
    }
    #[test]
    fn the_default_save_folder_is_inside_downloads() {
        let p = default_save_dir();
        assert!(p.ends_with("Downloads/Secpar") || p.ends_with("Downloads\\Secpar"));
    }

    /// Clicks at `at` (relative to the row's top left) on a row drawn in an 800 wide window.
    fn click_row(e: &Entry, at: egui::Vec2) -> &'static str {
        let ctx = egui::Context::default();
        design::configure(&ctx);
        let mut out = "none";
        let mut origin = egui::pos2(0., 0.);
        for frame in 0..3 {
            let mut events = vec![];
            if frame == 2 {
                let pos = origin + at;
                events = vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() },
                    egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() },
                ];
            }
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0., 0.), egui::vec2(800., 600.))), events, ..Default::default() };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::new()).show(ctx, |ui| {
                    origin = ui.cursor().min;
                    let columns = Columns::new(ui.available_width());
                    out = match row(ui, &columns, e, false, true) {
                        RowAction::Open => "open",
                        RowAction::Download => "download",
                        RowAction::Toggle(_) => "pick",
                        RowAction::Rename | RowAction::Move | RowAction::Delete => "edit",
                        RowAction::None => "none",
                    };
                });
            });
        }
        out
    }
    #[test]
    fn clicking_a_folder_opens_it_and_its_button_downloads_it() {
        let c = Columns::new(800.);
        let folder = entry("Photos", true);
        assert_eq!(click_row(&folder, egui::vec2(100., ROW / 2.)), "open");
        assert_eq!(click_row(&folder, egui::vec2(c.button_x() + c.button / 2., ROW / 2.)), "download");
    }
    #[test]
    fn clicking_a_file_picks_it_and_its_button_downloads_it() {
        let c = Columns::new(800.);
        let file = entry("a.txt", false);
        assert_eq!(click_row(&file, egui::vec2(100., ROW / 2.)), "pick");
        // The box picks a folder rather than opening it.
        assert_eq!(click_row(&entry("Photos", true), egui::vec2(PAD + 7., ROW / 2.)), "pick");
        assert_eq!(click_row(&file, egui::vec2(c.button_x() + c.button / 2., ROW / 2.)), "download");
    }

    #[test]
    fn sorting_keeps_folders_first_and_flips_on_a_second_click() {
        let mut v = View::default();
        v.entries = vec![Entry { size: 5, mtime: 3, ..entry("b.txt", false) }, Entry { size: 9, mtime: 1, ..entry("a.txt", false) }, entry("Zed", true)];
        let names = |v: &View| v.shown().iter().map(|e| e.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&v), ["Zed", "a.txt", "b.txt"]);
        v.sort_by(Sort::Size);
        assert_eq!(names(&v), ["Zed", "a.txt", "b.txt"]);
        v.sort_by(Sort::Size);
        assert_eq!(names(&v), ["Zed", "b.txt", "a.txt"]);
        v.filter = "B.".into();
        assert_eq!(names(&v), ["b.txt"]);
    }
    #[test]
    fn picks_run_with_shift_download_together_and_clear_on_leaving() {
        let mut v = View::default();
        v.entries = ["a", "b", "c", "d"].iter().map(|n| entry(n, false)).collect();
        v.toggle(&entry("a", false).path, false);
        v.toggle(&entry("c", false).path, true);
        assert_eq!(v.selection_summary().0, 3);
        let gets = v.download_selected();
        assert_eq!(gets.len(), 3);
        assert!(v.selected.is_empty());
        v.select_all();
        assert_eq!(v.selected.len(), 4);
        v.select_all();
        assert!(v.selected.is_empty());
        v.select_all();
        let _ = v.go("/elsewhere");
        assert!(v.selected.is_empty());
    }
    #[test]
    fn edits_follow_the_host_and_a_change_reloads_the_open_folder() {
        let mut v = View::default();
        v.apply(Notice::Ready { browse: true, upload: true, edit: false });
        assert!(!v.edit, "an older host or a friend's session cannot change files");
        v.apply(Notice::Ready { browse: true, upload: true, edit: true });
        assert!(v.edit);
        v.go("/home/a");
        v.apply(Notice::Listed { path: "/home/a".into(), entries: vec![] });
        assert!(matches!(v.apply(Notice::Changed { path: "/home/a".into() }), Some(Request::List(p)) if p == "/home/a"));
        assert!(v.apply(Notice::Changed { path: "/elsewhere".into() }).is_none());
        // the last upload into the open folder reloads it, once
        let up = |id: &str, phase: Phase| Transfer { id: id.into(), name: "x".into(), upload: true, size: 1, done: 0, phase, path: format!("/home/a/{id}"), error: String::new() };
        v.apply(Notice::Transfer(up("1", Phase::Active)));
        v.apply(Notice::Transfer(up("2", Phase::Active)));
        assert!(v.apply(Notice::Transfer(up("1", Phase::Done))).is_none(), "another upload is still going");
        assert!(matches!(v.apply(Notice::Transfer(up("2", Phase::Done))), Some(Request::List(_))));
    }

    #[test]
    fn moving_goes_anywhere_but_where_it_came_from_or_inside_itself() {
        let mut v = View::default();
        v.go("/home/a");
        v.entries = vec![entry("Photos", true), entry("b.txt", false)];
        v.start_move(vec!["/home/a/Photos".into(), "/home/a/b.txt".into()]);
        assert!(!v.can_move_here(), "already here");
        v.go("/home/a/Photos/2026");
        assert!(!v.can_move_here(), "inside a folder being moved");
        v.go("/home/a/Photos 2");
        assert!(v.can_move_here(), "a folder that only starts with the same name");
        v.go("");
        assert!(!v.can_move_here(), "the list of drives is not a folder");
        v.go("D:\\Backup");
        assert!(matches!(v.move_here(), Some(Request::Move { paths, to }) if paths.len() == 2 && to == "D:\\Backup"));
        assert!(v.moving.is_empty() && v.move_here().is_none());
    }

    #[test]
    fn names_the_host_would_refuse_are_caught_first() {
        for good in ["Photos", "notes from Monday.txt", " padded ", "a.b.c"] { assert!(name_ok(good), "{good}"); }
        for bad in ["", "  ", ".", "..", "a/b", "a\\b", "what?", "end.", "CON", "com1.txt", "x\u{7}"] { assert!(!name_ok(bad), "{bad:?}"); }
    }

    #[test]
    fn time_left_reads_plainly() {
        assert_eq!(time_left(100, 10.), "10 s left");
        assert_eq!(time_left(6_000, 10.), "10 min left");
        assert_eq!(time_left(7_200 * 10, 10.), "2 h 0 min left");
    }

    /// Draws the page `width` wide and returns the heights of its rows.
    fn lay_out(width: f32, height: f32, view: View) -> (f32, f32) {
        let ctx = egui::Context::default();
        design::configure(&ctx);
        let mut panel = Panel::new(ctx.clone(), Some("/tmp/x"));
        panel.view = view;
        panel.name = "Linux laptop".into();
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0., 0.), egui::vec2(width, height))), ..Default::default() };
        let mut used = (0., 0.);
        for _ in 0..3 {
            let output = ctx.run(input.clone(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    panel.ui(ui, &[], "");
                    used = (ui.min_rect().width(), ui.min_rect().height());
                });
            });
            if panel.view.conn == Conn::Online {
                for label in ["Cancel downloads", "Upload files"] {
                    let shape = output.shapes.iter().find_map(|shape| match &shape.shape {
                        egui::epaint::Shape::Text(text) if text.galley.job.text == label => Some((shape.clip_rect, text)),
                        _ => None,
                    }).unwrap_or_else(|| panic!("missing {label} at {width}x{height}"));
                    let bounds = egui::Rect::from_min_size(shape.1.pos, shape.1.galley.size());
                    assert!(shape.0.contains_rect(bounds), "clipped {label} at {width}x{height}");
                }
            }
        }
        used
    }
    #[test]
    fn the_page_never_grows_wider_or_taller_than_the_window() {
        let mut view = View { conn: Conn::Online, path: "/x".into(), ..View::default() };
        view.entries = (0..60).map(|i| entry(&format!("a file with quite a long name number {i}.mp4"), i % 3 == 0)).collect();
        for i in 0..8 {
            view.transfers.push(Transfer { error: "The computer refused the file. File transfer may be turned off there.".into(), ..transfer(&format!("t{i}"), if i % 2 == 0 { Phase::Failed } else { Phase::Active }) });
        }
        // 480 x 245 is what the page gets inside a 480 x 360 window after the toolbar and tabs.
        for (w, h) in [(420., 245.), (640., 285.), (480., 245.), (480., 360.), (1280., 720.), (1366., 768.)] {
            let (used_w, used_h) = lay_out(w, h, view.clone());
            assert!(used_w <= w + 0.5, "{w}x{h}: width {used_w}");
            assert!(used_h <= h + 0.5, "{w}x{h}: height {used_h}");
        }
    }
}

#[cfg(test)]
#[path = "files_owned_tests.rs"]
mod owned_tests;
