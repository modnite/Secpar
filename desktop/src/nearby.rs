//! Computers on the same network, with no account (docs/protocol.md, Nearby). The host announces
//! itself over mDNS with its certificate's fingerprint, so this side pins it before it sends
//! anything. The first device after setup is trusted at once; later ones wait for a trusted device
//! or the host to allow them. What the host gives back is kept like an account computer's.
use crate::{design, vault};
use eframe::egui;
use secpar_client::{control::Computer, pairing::Pairing};
use secpar_network::lan::Found;
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

const KEY: &str = "nearby-computers";
/// How long one look lasts, and how often the page looks again while it is open.
const LOOK: Duration = Duration::from_secs(3);
const AGAIN: Duration = Duration::from_secs(8);

pub enum Pick {
    /// Not trusted yet: ask the computer.
    Pair(Pairing),
    /// Trusted before: connect with what it gave.
    Saved(Computer),
}

/// Computers this device was trusted on.
pub fn saved() -> Vec<Computer> {
    vault::load(KEY).ok().flatten().and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
}
fn keep(all: &[Computer]) {
    if let Ok(value) = serde_json::to_string(all) {
        let _ = vault::save(KEY, &value);
    }
}
pub fn remember(computer: &Computer) {
    let mut all = saved();
    all.retain(|c| c.id != computer.id);
    all.push(computer.clone());
    keep(&all);
}
/// The computer no longer takes this device: the next try asks again.
pub fn forget(id: &str) {
    let mut all = saved();
    let before = all.len();
    all.retain(|c| c.id != id);
    if all.len() != before {
        keep(&all);
    }
}

/// What to do with a computer found nearby. A saved one counts only while it shows the same
/// certificate. Hosts too old to announce one are left out: nothing could pin them.
pub fn pick(found: &Found, saved: &[Computer]) -> Option<Pick> {
    let fingerprint = secpar_client::pairing::fingerprint(found.fingerprint.as_deref()?).ok()?;
    if let Some(c) = saved.iter().find(|c| c.id == found.id && c.fingerprint == fingerprint) {
        let mut c = c.clone();
        // It may have a new address on this network since.
        c.hosts = found.hosts.clone();
        c.port = found.port;
        return Some(Pick::Saved(c));
    }
    Some(Pick::Pair(Pairing {
        name: found.name.clone(),
        hosts: found.hosts.clone(),
        port: found.port,
        fingerprint,
        otp: String::new(),
        relay_url: None,
        pc_id: Some(found.id.clone()),
    }))
}

#[derive(Default)]
pub struct Page {
    pub open: bool,
    found: Vec<Found>,
    looked: bool,
    rx: Option<mpsc::Receiver<Vec<Found>>>,
    last: Option<Instant>,
    /// This computer's own name as its host announces it, left out of the list.
    pub own: Option<String>,
}

impl Page {
    /// Layout review (SECPAR_REVIEW_PAGE=nearby, or nearby-empty): sample computers, no network.
    pub fn new() -> Self {
        let mut page = Self::default();
        if cfg!(feature = "ui-review") && std::env::var_os("SECPAR_REVIEW_SCREENSHOT_TO").is_some() {
            let kind = std::env::var("SECPAR_REVIEW_PAGE").unwrap_or_default();
            if kind.starts_with("nearby") {
                page.open = true;
                page.looked = true;
                page.last = Some(Instant::now() + Duration::from_secs(3600));
                if kind == "nearby" {
                    let fp = Some("ab".repeat(32));
                    page.found = vec![
                        Found { id: "a".into(), name: "Studio PC".into(), hosts: vec!["192.168.1.20".into()], port: 47999, fingerprint: fp.clone() },
                        Found { id: "b".into(), name: "Living room media center with a long name".into(), hosts: vec!["192.168.1.21".into()], port: 47999, fingerprint: fp },
                    ];
                }
            }
        }
        page
    }
    fn look(&mut self, ctx: &egui::Context) {
        if self.rx.is_some() || self.last.is_some_and(|at| at.elapsed() < AGAIN) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(secpar_network::lan::browse(LOOK));
            ctx.request_repaint();
        });
        self.rx = Some(rx);
    }
    fn poll(&mut self) {
        let Some(rx) = &self.rx else { return };
        match rx.try_recv() {
            Ok(found) => {
                self.found = found;
                self.looked = true;
                self.rx = None;
                self.last = Some(Instant::now());
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.rx = None;
                self.last = Some(Instant::now());
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
    /// The page. Returns the computer to connect to.
    pub fn ui(&mut self, ui: &mut egui::Ui, busy: bool) -> Option<Pick> {
        self.poll();
        self.look(ui.ctx());
        ui.ctx().request_repaint_after(Duration::from_secs(1));
        let mut chosen = None;
        let width = ui.available_width().min(380.);
        ui.add_space(((ui.available_height() - 300.) / 3.).clamp(8., 80.));
        ui.vertical_centered(|ui| {
            ui.allocate_ui_with_layout(egui::vec2(width, 0.), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing.y = 8.;
                ui.label(egui::RichText::new("Computers nearby").font(design::display(20.)));
                ui.add_space(4.);
                let saved = saved();
                let shown: Vec<&Found> = self.found.iter().filter(|f| self.own.as_deref() != Some(f.name.as_str()) && pick(f, &saved).is_some()).collect();
                if shown.is_empty() {
                    let text = if self.looked { "None found on this network." } else { "Looking…" };
                    ui.label(egui::RichText::new(text).color(design::c().muted));
                }
                for found in shown {
                    let Some(pick) = pick(found, &saved) else { continue };
                    design::surface().inner_margin(egui::Margin { left: 14, right: 8, top: 6, bottom: 6 }).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.set_min_height(30.);
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.add_enabled(!busy, design::pill("Connect", true)).clicked() {
                                    chosen = Some(pick);
                                }
                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                    let name = if found.name.is_empty() { "PC" } else { found.name.as_str() };
                                    ui.add(egui::Label::new(egui::RichText::new(name).size(14.)).truncate());
                                });
                            });
                        });
                    });
                }
                ui.add_space(10.);
                if ui.add(egui::Label::new(egui::RichText::new("Back").color(design::c().accent)).sense(egui::Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    self.open = false;
                }
            });
        });
        chosen
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(fp: Option<&str>) -> Found {
        Found { id: "pc1".into(), name: "Den".into(), hosts: vec!["192.168.1.9".into()], port: 47990, fingerprint: fp.map(str::to_owned) }
    }
    fn computer(fp: [u8; 32]) -> Computer {
        Computer { id: "pc1".into(), name: "Den".into(), hosts: vec!["192.168.1.4".into()], port: 1, fingerprint: fp, token: "t".into(), relay: None }
    }

    #[test]
    fn a_new_computer_is_asked_with_its_pinned_certificate() {
        let Some(Pick::Pair(p)) = pick(&found(Some(&"ab".repeat(32))), &[]) else { panic!("pair") };
        assert_eq!(p.fingerprint, [0xab; 32]);
        assert!(p.otp.is_empty(), "nearby asks, it has no code");
        assert_eq!(p.pc_id.as_deref(), Some("pc1"));
        assert!(p.relay_url.is_none());
    }

    #[test]
    fn a_trusted_computer_reconnects_at_its_new_address() {
        let Some(Pick::Saved(c)) = pick(&found(Some(&"ab".repeat(32))), &[computer([0xab; 32])]) else { panic!("saved") };
        assert_eq!((c.hosts, c.port, c.token.as_str()), (vec!["192.168.1.9".to_string()], 47990, "t"));
    }

    #[test]
    fn a_new_certificate_is_asked_again_and_an_unpinned_host_is_left_out() {
        assert!(matches!(pick(&found(Some(&"cd".repeat(32))), &[computer([0xab; 32])]), Some(Pick::Pair(_))));
        assert!(pick(&found(None), &[]).is_none());
    }
}
