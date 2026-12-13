//! Settings, General, Logs: saves this computer's connection log and its hosting log into one
//! folder in Downloads and opens it, or sends them to the Secpar account service, where the
//! developer reads them (kept 30 days).
use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct Panel {
    /// What the last save did; None while saving.
    note: Arc<Mutex<Option<String>>>,
    busy: Arc<std::sync::atomic::AtomicBool>,
}

fn downloads() -> Option<PathBuf> {
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from)?;
    #[cfg(not(windows))]
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    let downloads = home.join("Downloads");
    Some(if downloads.is_dir() { downloads } else { home })
}

fn copy_if_there(from: &Path, to: &Path) {
    if from.is_file() {
        let _ = std::fs::copy(from, to);
    }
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
    let token = crate::vault::load("account-session")?.ok_or("Sign in to Secpar to send logs")?;
    let files: serde_json::Map<String, serde_json::Value> = collect().into_iter().map(|(n, t)| (n.to_string(), serde_json::Value::String(t))).collect();
    let body = serde_json::json!({"device": crate::device_name(), "platform": std::env::consts::OS, "version": env!("CARGO_PKG_VERSION"), "files": files});
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    rt.block_on(async {
        let client = reqwest::Client::builder().https_only(true).timeout(std::time::Duration::from_secs(60)).build().map_err(|_| "Could not start secure networking".to_string())?;
        let reply = client.post("https://accounts.secpar.win/v1/diagnostics").bearer_auth(token).json(&body).send().await.map_err(|_| "Could not reach the Secpar account service".to_string())?;
        match reply.status().as_u16() {
            201 => {
                crate::crash::sent();
                Ok("Logs sent.".to_string())
            }
            401 => Err("Sign in to Secpar again to send logs".to_string()),
            413 => Err("The logs are too large to send; use Save logs instead".to_string()),
            429 => Err("Logs were sent a moment ago; try again in a minute".to_string()),
            code => Err(format!("The account service refused the logs ({code})")),
        }
    })
}

fn save() -> Result<PathBuf, String> {
    secpar_client::connlog::flush();
    let stamp = secpar_client::connlog::timestamp(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default());
    let stamp: String = stamp.chars().take(19).map(|c| if c == ':' { '-' } else if c == 'T' { ' ' } else { c }).collect();
    let folder = downloads().ok_or("No Downloads folder")?.join(format!("Secpar logs {stamp} UTC"));
    std::fs::create_dir_all(&folder).map_err(|e| format!("Could not make the folder: {e}"))?;
    if let Some(dir) = secpar_client::connlog::state_dir().map(|d| d.join("logs")) {
        copy_if_there(&dir.join("connect.log.1"), &folder.join("connect.old.log"));
        copy_if_there(&dir.join("connect.log"), &folder.join("connect.log"));
        copy_if_there(&dir.join("crash.last.log"), &folder.join("crash.log"));
    }
    let host = match host_log() {
        Ok(text) if !text.is_empty() => text,
        Ok(_) => "The hosting log is empty.\n".into(),
        Err(e) => format!("The hosting log could not be read: {e}\n"),
    };
    std::fs::write(folder.join("host.log"), host).map_err(|e| format!("Could not save the hosting log: {e}"))?;
    Ok(folder)
}

impl Panel {
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        use crate::design;
        let busy = self.busy.load(std::sync::atomic::Ordering::Relaxed);
        design::group(ui, "Logs", |ui| {
            design::row(ui, "Send logs to Secpar", |ui| {
                if ui.add_enabled(!busy, design::pill("Send logs", true).min_size(egui::vec2(104., design::CONTROL))).on_hover_text("Sends this computer's logs to the Secpar developer").clicked() {
                    self.busy.store(true, std::sync::atomic::Ordering::Relaxed);
                    let (note, busy, ctx) = (self.note.clone(), self.busy.clone(), ui.ctx().clone());
                    std::thread::spawn(move || {
                        let text = send().unwrap_or_else(|e| e);
                        *note.lock().unwrap() = Some(text);
                        busy.store(false, std::sync::atomic::Ordering::Relaxed);
                        ctx.request_repaint();
                    });
                }
            });
            design::row(ui, "Save a copy to a folder", |ui| {
                if ui.add_enabled(!busy, design::pill("Save logs", false).min_size(egui::vec2(104., design::CONTROL))).clicked() {
                    self.busy.store(true, std::sync::atomic::Ordering::Relaxed);
                    let (note, busy, ctx) = (self.note.clone(), self.busy.clone(), ui.ctx().clone());
                    std::thread::spawn(move || {
                        let text = match save() {
                            Ok(folder) => {
                                let _ = open::that(&folder);
                                format!("Saved to {}", folder.display())
                            }
                            Err(e) => e,
                        };
                        *note.lock().unwrap() = Some(text);
                        busy.store(false, std::sync::atomic::Ordering::Relaxed);
                        ctx.request_repaint();
                    });
                }
            });
            if let Some(text) = self.note.lock().unwrap().as_ref() {
                ui.add(egui::Label::new(egui::RichText::new(text).color(design::MUTED)).wrap());
                ui.add_space(4.);
            }
        });
    }
}
