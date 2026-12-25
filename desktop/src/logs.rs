//! Settings, General, Logs. View logs saves this computer's connection, hosting and crash logs as
//! one file in Downloads/Secpar/logs and opens it in the app's own viewer, which also says where
//! the file is. Send logs sends them to the Secpar account service, where the developer reads
//! them (kept 30 days). With "Auto-send logs" on (opt-in), they go there by
//! themselves, quietly, when a stream from or to this computer ends. Crash reports are separate
//! and go whatever the switch says.
use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct Panel {
    /// What the last send did; None while sending.
    note: Arc<Mutex<Option<String>>>,
    busy: Arc<std::sync::atomic::AtomicBool>,
    /// The viewer, once View logs has saved a copy; None while it is shut.
    viewer: Arc<Mutex<Option<Viewer>>>,
}

/// The saved copy, as the viewer shows it.
pub struct Viewer {
    path: PathBuf,
    lines: Vec<String>,
    /// Where each part starts: (its name, its first line).
    parts: Vec<(&'static str, usize)>,
    /// A part picked above the text, to scroll to on the next frame.
    jump: Option<usize>,
}

fn downloads() -> Option<PathBuf> {
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from)?;
    #[cfg(not(windows))]
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    let downloads = home.join("Downloads");
    Some(if downloads.is_dir() { downloads } else { home })
}

/// The hosting log. Windows: the service keeps it where only it can read, so it is asked for it.
#[cfg(windows)]
fn host_log() -> Result<String, String> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    let value = rt.block_on(crate::local_host::call("host_log", serde_json::json!({})))?;
    Ok(value.as_str().unwrap_or_default().to_string())
}
/// The hosting log. macOS: a Mac does not host yet, so there is none (journalctl is Linux only).
#[cfg(target_os = "macos")]
fn host_log() -> Result<String, String> {
    Ok("This Mac does not host, so there is no hosting log. The client's lines are in connect.log.\n".into())
}
/// The hosting log. Linux: hosting runs in this app and writes to the user journal.
#[cfg(not(any(windows, target_os = "macos")))]
fn host_log() -> Result<String, String> {
    let out = std::process::Command::new("journalctl")
        .args(["--user", "--no-pager", "-o", "short-iso", "--since", "-2 days"])
        .output()
        .map_err(|_| "journalctl is not available".to_string())?;
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text.lines().filter(|l| l.to_ascii_lowercase().contains("secpar")).collect::<Vec<_>>().join("\n"))
}

/// This computer's logs, by the names they are saved and sent under.
fn collect() -> Vec<(&'static str, String)> {
    secpar_client::connlog::flush();
    let mut files = Vec::new();
    if let Some(dir) = secpar_client::connlog::state_dir().map(|d| d.join("logs")) {
        for (from, name) in [("connect.log", "connect.log"), ("connect.log.1", "connect.old.log")] {
            if let Ok(text) = std::fs::read_to_string(dir.join(from)) {
                files.push((name, text));
            }
        }
    }
    let host = match host_log() {
        Ok(text) if !text.is_empty() => text,
        Ok(_) => "The hosting log is empty.\n".into(),
        Err(e) => format!("The hosting log could not be read: {e}\n"),
    };
    files.push(("host.log", host));
    if let Some((_, crash)) = crate::crash::pending() {
        files.push(("crash.log", crash));
    }
    files
}

/// Sends the logs to the account service with this computer's sign-in.
pub(crate) fn send() -> Result<String, String> {
    send_with(None)
}

/// `session`: why this went by itself, as a short `session.txt` beside the logs, so the developer
/// can tell a session's automatic log from one the person sent.
fn send_with(session: Option<String>) -> Result<String, String> {
    let token = crate::vault::load("account-session")?.ok_or("Sign in to Secpar to send logs")?;
    let mut files: serde_json::Map<String, serde_json::Value> = collect().into_iter().map(|(n, t)| (n.to_string(), serde_json::Value::String(t))).collect();
    if let Some(text) = session {
        files.insert("session.txt".into(), serde_json::Value::String(text));
    }
    let body = serde_json::json!({"device": crate::device_name(), "platform": std::env::consts::OS, "version": env!("CARGO_PKG_VERSION"), "files": files});
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    rt.block_on(async {
        let base = crate::account::origin();
        let client = crate::account::http(&base).timeout(std::time::Duration::from_secs(60)).build().map_err(|_| "Could not start secure networking".to_string())?;
        let reply = client.post(format!("{base}/v1/diagnostics")).bearer_auth(token).json(&body).send().await.map_err(|_| "Could not reach the Secpar account service".to_string())?;
        match reply.status().as_u16() {
            201 => {
                crate::crash::sent();
                Ok("Logs sent.".to_string())
            }
            401 => Err("Sign in to Secpar again to send logs".to_string()),
            413 => Err("The logs are too large to send; use View logs to see them".to_string()),
            429 => Err("Logs were sent a moment ago; try again in a minute".to_string()),
            code => Err(format!("The account service refused the logs ({code})")),
        }
    })
}

/// The "Auto-send logs" switch, kept by itself so the hosting side and the stream
/// read the same answer without holding the client settings.
static AFTER_SESSION: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn set_after_session(on: bool) {
    AFTER_SESSION.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// A stream from or to this computer ended: with the switch on, the logs go to the developer in
/// the background, quietly (no banner: nobody asked just now). The result goes in connect.log.
/// `what`: which side and why, for session.txt.
pub(crate) fn after_session(what: String) {
    if !AFTER_SESSION.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    #[cfg(feature = "ui-review")]
    if std::env::var_os("SECPAR_REVIEW_SCREENSHOT_TO").is_some() {
        return;
    }
    std::thread::Builder::new()
        .name("secpar-session-log".into())
        .spawn(move || {
            // Let the last lines of the stream reach the log first.
            std::thread::sleep(std::time::Duration::from_secs(2));
            let text = format!(
                "Sent by itself after a session ended (Settings, General, Auto-send logs).\n{what}\nSecpar {} on {} {}\n",
                env!("CARGO_PKG_VERSION"),
                std::env::consts::OS,
                std::env::consts::ARCH
            );
            let result = send_with(Some(text));
            let detail = match &result {
                Ok(_) => "session log sent".to_string(),
                Err(e) => format!("session log not sent: {e}"),
            };
            secpar_client::connlog::note("logs", "client", &detail, 0);
        })
        .ok();
}

/// The hosting side of a session: it ends when the last viewer has been gone a while. A viewer
/// whose control connection blips is held 20 s by the host and comes back, so a gap shorter
/// than [HostSession::SETTLE] is the same session.
#[derive(Default)]
pub struct HostSession {
    /// Since when anyone has been watching, in this session.
    began: Option<std::time::Instant>,
    /// Most viewers at once, in this session.
    most: usize,
    /// Since when nobody has been watching, while a session is still open.
    empty_since: Option<std::time::Instant>,
}

impl HostSession {
    const SETTLE: std::time::Duration = std::time::Duration::from_secs(30);

    /// Called with how many are watching now, every second or so.
    pub fn watch(&mut self, viewers: usize) {
        let now = std::time::Instant::now();
        if viewers > 0 {
            self.began.get_or_insert(now);
            self.most = self.most.max(viewers);
            self.empty_since = None;
            return;
        }
        let Some(began) = self.began else { return };
        let empty = *self.empty_since.get_or_insert(now);
        if now.duration_since(empty) >= Self::SETTLE {
            let minutes = empty.duration_since(began).as_secs() / 60;
            after_session(format!(
                "This computer hosted a session: {} viewer{} at most, about {minutes} min, ended when the last one left.",
                self.most,
                if self.most == 1 { "" } else { "s" }
            ));
            *self = Self::default();
        }
    }
}

/// Keeps the newest few copies in the logs folder; older ones go.
const KEEP: usize = 20;

/// Where View logs saves: Downloads/Secpar/logs, beside Files' own downloads.
fn logs_folder() -> Option<PathBuf> {
    Some(downloads()?.join("Secpar").join("logs"))
}

/// The whole of this computer's logs in one text: each file under a heading, with where each
/// heading is, by line.
fn combined() -> (String, Vec<(&'static str, usize)>) {
    let mut text = format!(
        "Secpar {} on {} {}, {}\n\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        crate::device_name()
    );
    let mut parts = Vec::new();
    for (name, body) in collect() {
        let label = match name {
            "connect.log" => "Connections",
            "connect.old.log" => "Older connections",
            "host.log" => "Hosting",
            "crash.log" => "Crash",
            _ => name,
        };
        parts.push((label, text.lines().count()));
        text.push_str(&format!("==== {name} ====\n"));
        text.push_str(body.trim_end());
        text.push_str("\n\n");
    }
    (text, parts)
}

/// Saves one copy and reads it back for the viewer.
fn save() -> Result<Viewer, String> {
    let stamp = secpar_client::connlog::timestamp(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default());
    let stamp: String = stamp.chars().take(19).map(|c| if c == ':' { '-' } else if c == 'T' { ' ' } else { c }).collect();
    let folder = logs_folder().ok_or("No Downloads folder")?;
    std::fs::create_dir_all(&folder).map_err(|e| format!("Could not make the logs folder: {e}"))?;
    let (text, parts) = combined();
    let path = folder.join(format!("Secpar log {stamp} UTC.txt"));
    std::fs::write(&path, &text).map_err(|e| format!("Could not save the log: {e}"))?;
    prune(&folder);
    Ok(Viewer { path, lines: text.lines().map(str::to_string).collect(), parts, jump: None })
}

/// Drops all but the newest [KEEP] saved copies. Only the app's own "Secpar log …" files.
fn prune(folder: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    let mut saved: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("Secpar log ") && n.ends_with(" UTC.txt")))
        .collect();
    // The names carry the time, so they sort oldest first.
    saved.sort();
    let extra = saved.len().saturating_sub(KEEP);
    for old in &saved[..extra] {
        let _ = std::fs::remove_file(old);
    }
}

/// Opens the folder that holds `path`, with the file picked where the system can do that.
fn show_in_folder(path: &Path) {
    #[cfg(windows)]
    {
        let mut arg = std::ffi::OsString::from("/select,");
        arg.push(path);
        if std::process::Command::new("explorer").arg(arg).spawn().is_ok() {
            return;
        }
    }
    #[cfg(target_os = "macos")]
    {
        if std::process::Command::new("open").arg("-R").arg(path).spawn().is_ok() {
            return;
        }
    }
    if let Some(folder) = path.parent() {
        let _ = open::that(folder);
    }
}

impl Panel {
    /// Review screenshots: the viewer, open on a saved copy.
    #[cfg(feature = "ui-review")]
    pub fn open_for_review(&self) {
        if let Ok(saved) = save() {
            *self.viewer.lock().unwrap() = Some(saved);
        }
    }

    /// True while the viewer is open: General shows it in place of its groups.
    pub fn viewing(&self) -> bool {
        self.viewer.lock().unwrap().is_some()
    }

    /// The General page's Logs group. `after_session` is the opt-in switch; true when it changed.
    pub fn ui(&mut self, ui: &mut egui::Ui, after_session: &mut bool) -> bool {
        use crate::design;
        let busy = self.busy.load(std::sync::atomic::Ordering::Relaxed);
        let mut changed = false;
        design::group(ui, "Logs", |ui| {
            design::tip(ui, "Sends this computer's recent logs to the developer.", |ui| design::row(ui, "Send logs to Secpar", |ui| {
                if ui.add_enabled(!busy, design::pill("Send", false).min_size(egui::vec2(104., design::CONTROL))).clicked() {
                    self.busy.store(true, std::sync::atomic::Ordering::Relaxed);
                    *self.note.lock().unwrap() = None;
                    let (note, busy, ctx) = (self.note.clone(), self.busy.clone(), ui.ctx().clone());
                    std::thread::spawn(move || {
                        let text = send().unwrap_or_else(|e| e);
                        *note.lock().unwrap() = Some(text);
                        busy.store(false, std::sync::atomic::Ordering::Relaxed);
                        ctx.request_repaint();
                    });
                }
            }));
            // Opt-in, off until turned on. Crash reports go either way.
            let label = "Auto-send logs";
            let flipped = design::tip(ui, "Sends the logs by themselves after each session ends.", |ui| design::switch_row(ui, after_session, label));
            if flipped {
                set_after_session(*after_session);
                changed = true;
            }
            design::tip(ui, "Saves this computer's logs to a folder and opens them here.", |ui| design::row(ui, "View logs", |ui| {
                if ui.add_enabled(!busy, design::pill("Open", false).min_size(egui::vec2(104., design::CONTROL))).clicked() {
                    self.busy.store(true, std::sync::atomic::Ordering::Relaxed);
                    let (note, busy, viewer, ctx) = (self.note.clone(), self.busy.clone(), self.viewer.clone(), ui.ctx().clone());
                    std::thread::spawn(move || {
                        match save() {
                            Ok(saved) => {
                                *note.lock().unwrap() = None;
                                *viewer.lock().unwrap() = Some(saved);
                            }
                            Err(e) => *note.lock().unwrap() = Some(e),
                        }
                        busy.store(false, std::sync::atomic::Ordering::Relaxed);
                        ctx.request_repaint();
                    });
                }
            }));
            if let Some(text) = self.note.lock().unwrap().as_ref() {
                ui.add(egui::Label::new(egui::RichText::new(text).color(design::c().muted)).wrap());
                ui.add_space(4.);
            }
        });
        changed
    }

    /// The viewer, filling the page: back, the file's place with Show in folder, the parts to
    /// jump to, then the text, drawn a screenful at a time so a long log stays quick.
    pub fn viewer_ui(&mut self, ui: &mut egui::Ui) {
        use crate::design;
        let mut guard = self.viewer.lock().unwrap();
        let Some(viewer) = guard.as_mut() else { return };
        let mut close = false;
        ui.horizontal(|ui| {
            if design::back_button(ui) {
                close = true;
            }
            ui.label(egui::RichText::new("Logs").font(design::display(26.)).color(design::c().text));
        });
        ui.add_space(6.);
        // Where the copy is, as text the person can select and copy, and the button that opens it.
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(design::pill("Show in folder", false)).clicked() {
                    show_in_folder(&viewer.path);
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(egui::RichText::new(viewer.path.display().to_string()).size(12.).color(design::c().muted)).truncate().selectable(true))
                        .on_hover_text(viewer.path.display().to_string());
                });
            });
        });
        if viewer.parts.len() > 1 {
            ui.add_space(6.);
            // Jumps to where each log starts in the text below.
            ui.horizontal_wrapped(|ui| {
                for (label, line) in &viewer.parts {
                    if ui.add(design::pill(label, false)).clicked() {
                        viewer.jump = Some(*line);
                    }
                }
            });
        }
        ui.add_space(8.);
        let font = egui::FontId::monospace(12.);
        let row = ui.fonts_mut(|f| f.row_height(&font));
        design::surface().inner_margin(egui::Margin::same(10)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_height(ui.available_height());
            let mut area = egui::ScrollArea::both().id_salt("log-viewer").auto_shrink([false, false]);
            if let Some(line) = viewer.jump.take() {
                area = area.vertical_scroll_offset(line as f32 * row);
            }
            let lines = &viewer.lines;
            design::scroll_rows(ui, area, row, lines.len(), |ui, range| {
                for line in &lines[range] {
                    // One row per line, never wrapped, so every row has the height show_rows expects.
                    ui.add(egui::Label::new(egui::RichText::new(line.as_str()).font(font.clone()).color(design::c().text)).extend().selectable(true));
                }
            });
        });
        drop(guard);
        if close {
            *self.viewer.lock().unwrap() = None;
        }
    }
}
