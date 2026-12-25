//! Settings > General > Security: optional two-step sign-in with an authenticator app, its backup
//! codes, Sign out everywhere, and Linked devices (every app signed in to the account, what each
//! paired with, a short history, and Remove). The network calls live in `account.rs`; this keeps what the
//! person is doing and says what to fix in plain words.
use crate::design;
use eframe::egui::{self, RichText};

/// One call to the account service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Call {
    Status,
    Setup,
    Enable(String),
    Disable(String),
    NewCodes(String),
    SignOutEverywhere,
    /// The account's linked devices and their history.
    Devices,
    /// Remove one linked device: it signs out and the account's computers forget it.
    RemoveDevice(String),
}
/// This app's platform, as the account service names it.
pub const PLATFORM: &str = if cfg!(target_os = "windows") { "windows" } else if cfg!(target_os = "macos") { "macos" } else { "linux" };
impl Call {
    pub fn route(&self) -> (&'static str, &'static str) {
        match self {
            Call::Status => ("GET", "/v1/me/security"),
            Call::Setup => ("POST", "/v1/me/two-step/setup"),
            Call::Enable(_) => ("POST", "/v1/me/two-step/enable"),
            Call::Disable(_) => ("POST", "/v1/me/two-step/disable"),
            Call::NewCodes(_) => ("POST", "/v1/me/two-step/backup-codes"),
            Call::SignOutEverywhere => ("POST", "/v1/me/sign-out-everywhere"),
            Call::Devices => ("GET", "/v1/me/devices"),
            Call::RemoveDevice(_) => ("DELETE", ""),
        }
    }
    /// The path to call: fixed for most, with the device's id for Remove.
    pub fn path(&self) -> String {
        match self {
            Call::RemoveDevice(id) => format!("/v1/me/devices/{id}"),
            other => other.route().1.to_string(),
        }
    }
    pub fn body(&self) -> Option<serde_json::Value> {
        match self {
            Call::Enable(code) | Call::Disable(code) | Call::NewCodes(code) => Some(serde_json::json!({ "code": code })),
            Call::Status | Call::Devices | Call::RemoveDevice(_) => None,
            _ => Some(serde_json::json!({})),
        }
    }
}

/// What the account service answered.
#[derive(Debug, PartialEq, Eq)]
pub enum Answer {
    Status { on: bool, backup_codes: u32 },
    Setup { secret: String, uri: String },
    Codes(Vec<String>),
    Off,
    Devices { devices: Vec<Linked>, history: Vec<Event> },
    Failed(String),
}
/// One app signed in to the account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Linked {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub created: u64,
    pub last_seen: u64,
    pub current: bool,
    /// The computers it paired with, newest first.
    pub computers: Vec<String>,
}
/// One line of the pairing history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub device: String,
    pub event: String,
    pub computer: String,
    pub at: u64,
}
fn text(v: &serde_json::Value, max: usize) -> String {
    v.as_str().map(|s| s.chars().filter(|c| !c.is_control()).take(max).collect()).unwrap_or_default()
}
fn read_devices(data: &serde_json::Value) -> Option<Answer> {
    let devices = data["devices"].as_array()?.iter().take(60).filter_map(|d| {
        let id = d["id"].as_str().filter(|i| i.len() == 32 && i.bytes().all(|b| b.is_ascii_hexdigit()))?.to_string();
        Some(Linked {
            id, name: text(&d["name"], 60), platform: text(&d["platform"], 10),
            created: d["created"].as_u64().unwrap_or(0), last_seen: d["last_seen"].as_u64().unwrap_or(0), current: d["current"].as_bool().unwrap_or(false),
            computers: d["computers"].as_array().map(|c| c.iter().take(20).map(|c| text(&c["name"], 60)).filter(|n| !n.is_empty()).collect()).unwrap_or_default(),
        })
    }).collect();
    let history = data["history"].as_array().map(|h| h.iter().take(50).map(|e| Event {
        device: text(&e["device"], 60), event: text(&e["event"], 16), computer: text(&e["computer"], 60), at: e["at"].as_u64().unwrap_or(0),
    }).filter(|e: &Event| !e.device.is_empty()).collect()).unwrap_or_default();
    // A line with no device name says nothing ("Unnamed device signed out"), so it isn't shown.
    Some(Answer::Devices { devices, history })
}
fn now() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) }
/// "Active now", "5 minutes ago", "Yesterday", "3 weeks ago": no clock or time zone to get wrong.
pub fn ago(at: u64, now: u64) -> String {
    let s = now.saturating_sub(at);
    let plural = |n: u64, one: &str| if n == 1 { format!("1 {one} ago") } else { format!("{n} {one}s ago") };
    match s {
        _ if at == 0 => "a while ago".into(),
        0..300 => "just now".into(),
        300..3600 => plural(s / 60, "minute"),
        3600..86400 => plural(s / 3600, "hour"),
        86400..172800 => "yesterday".into(),
        172800..1209600 => plural(s / 86400, "day"),
        1209600..5184000 => plural(s / 604800, "week"),
        _ => plural(s / 2592000, "month"),
    }
}
fn platform_name(p: &str) -> &'static str {
    match p { "windows" => "Windows", "macos" => "Mac", "linux" => "Linux", "android" => "Android", _ => "" }
}
fn device_label(name: &str) -> &str { if name.is_empty() { "Unnamed device" } else { name } }
/// One history line in plain words.
pub fn history_line(e: &Event) -> String {
    let who = device_label(&e.device);
    match e.event.as_str() {
        "signed_in" => format!("{who} signed in"),
        "paired" if !e.computer.is_empty() => format!("{who} paired with {}", e.computer),
        "paired" => format!("{who} paired with a computer"),
        "removed" => format!("{who} was removed"),
        "signed_out" => format!("{who} signed out"),
        _ => who.to_string(),
    }
}
impl Answer {
    /// Reads the service's answer to `call`.
    pub fn read(call: &Call, data: &serde_json::Value) -> Self {
        let codes = || data["backup_codes"].as_array().map(|a| a.iter().filter_map(|c| c.as_str()).filter(|c| c.len() <= 16).map(str::to_owned).collect::<Vec<_>>());
        match call {
            Call::Status => Answer::Status { on: data["two_step"].as_bool().unwrap_or(false), backup_codes: data["backup_codes"].as_u64().unwrap_or(0).min(99) as u32 },
            Call::Setup => match (data["secret"].as_str(), data["uri"].as_str()) {
                (Some(secret), Some(uri)) if secret.len() <= 64 && uri.starts_with("otpauth://totp/") && uri.len() <= 400 => Answer::Setup { secret: secret.into(), uri: uri.into() },
                _ => Answer::Failed("The account service sent an unexpected answer.".into()),
            },
            Call::Enable(_) | Call::NewCodes(_) => match codes() {
                Some(c) if !c.is_empty() => Answer::Codes(c),
                _ => Answer::Failed("The account service sent an unexpected answer.".into()),
            },
            Call::Disable(_) => Answer::Off,
            Call::SignOutEverywhere => Answer::Off,
            Call::Devices | Call::RemoveDevice(_) => read_devices(data).unwrap_or_else(|| Answer::Failed("The account service sent an unexpected answer.".into())),
        }
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
enum Flow {
    #[default]
    Idle,
    /// Scanning the QR code, then typing the first code.
    Setup { secret: String, uri: String },
    /// New backup codes, shown once.
    Codes(Vec<String>),
    TurnOff,
    NewCodes,
    SignOutEverywhere,
}

#[derive(Default)]
pub struct Panel {
    status: Option<(bool, u32)>,
    asked: bool,
    devices: Option<Vec<Linked>>,
    history: Vec<Event>,
    /// The device waiting for "Remove" to be confirmed: its id and name.
    removing: Option<(String, String)>,
    show_history: bool,
    devices_error: String,
    devices_asked: bool,
    /// The call being answered, so a failure shows beside what was pressed.
    asking: Option<Call>,
    flow: Flow,
    code: String,
    error: String,
    qr: Option<qrcode::QrCode>,
}

impl Panel {
    /// The review build's sample: off, or one step of turning it on (SECPAR_REVIEW_PAGE says which).
    pub fn review() -> Self {
        let page = std::env::var("SECPAR_REVIEW_PAGE").unwrap_or_default();
        let mut panel = Panel { status: Some((false, 0)), asked: true, ..Panel::default() };
        let t = now();
        let device = |id: &str, name: &str, platform: &str, seen: u64, current: bool, computers: &[&str]| Linked {
            id: id.repeat(32), name: name.into(), platform: platform.into(), created: t - 40 * 86400, last_seen: t - seen, current,
            computers: computers.iter().map(|c| c.to_string()).collect(),
        };
        panel.devices = Some(vec![
            device("a", "Desk PC", "windows", 0, true, &[]),
            device("b", "Pixel 8", "android", 1200, false, &["Desk PC", "Living room PC"]),
            device("c", "Old laptop", "linux", 19 * 86400, false, &["Desk PC"]),
        ]);
        panel.history = vec![
            Event { device: "Pixel 8".into(), event: "paired".into(), computer: "Living room PC".into(), at: t - 3 * 86400 },
            Event { device: "Pixel 8".into(), event: "signed_in".into(), computer: String::new(), at: t - 3 * 86400 },
            Event { device: "Work laptop".into(), event: "removed".into(), computer: String::new(), at: t - 9 * 86400 },
        ];
        panel.show_history = page.contains("history");
        // The states a sample never shows: the service out of reach, and a refused code.
        let stress = std::env::var("SECPAR_REVIEW_STRESS").unwrap_or_default();
        if stress.contains("long") {
            const NAME: &str = "Upstairs spare bedroom gaming and video editing workstation";
            for d in panel.devices.iter_mut().flatten() { d.name = NAME.into(); }
            for e in &mut panel.history { e.device = NAME.into(); }
        }
        if stress.contains("offline") {
            (panel.status, panel.devices) = (None, None);
            panel.history.clear();
            panel.asking = Some(Call::Status);
            panel.answer(Answer::Failed("Could not reach the account service.".into()));
        }
        if page.contains("two-step-setup") {
            // RFC 6238's well known example key, not anyone's secret.
            panel.answer(Answer::Setup { secret: "JBSWY3DPEHPK3PXP".into(), uri: "otpauth://totp/Secpar%3Asample?secret=JBSWY3DPEHPK3PXP&issuer=Secpar".into() });
        } else if page.contains("two-step-codes") {
            panel.answer(Answer::Codes(["k7m2p-x9qrt", "h3vwn-8bcf4", "t6yzd-q2mkp", "r9fhs-w3xav", "p4ncu-7jkte", "e8gqb-m5wzy", "u2tdk-h9rcn", "s7vxp-b3qme", "w5kfa-n8tjr", "c9mzh-y4pdu"].map(String::from).to_vec()));
        } else if page.contains("two-step-on") {
            panel.status = Some((true, 8));
        }
        panel
    }
    /// Forget everything, after signing in or out.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
    pub fn answer(&mut self, answer: Answer) {
        let asking = self.asking.take();
        self.error.clear();
        match answer {
            Answer::Status { on, backup_codes } => self.status = Some((on, backup_codes)),
            Answer::Setup { secret, uri } => {
                self.qr = qrcode::QrCode::with_error_correction_level(uri.as_bytes(), qrcode::EcLevel::M).ok();
                self.code.clear();
                self.flow = Flow::Setup { secret, uri };
            }
            Answer::Codes(codes) => {
                self.status = Some((true, codes.len() as u32));
                self.code.clear();
                self.qr = None;
                self.flow = Flow::Codes(codes);
            }
            Answer::Off => {
                self.status = Some((false, 0));
                self.code.clear();
                self.flow = Flow::Idle;
            }
            Answer::Devices { devices, history } => {
                self.devices = Some(devices);
                self.history = history;
                self.removing = None;
                self.devices_error.clear();
            }
            Answer::Failed(note) => {
                // A failed Remove or list shows under the devices, everything else under Security.
                if matches!(asking, Some(Call::Status | Call::Devices | Call::RemoveDevice(_))) { self.devices_error = note; } else { self.error = note; }
            }
        }
    }
    fn code_ok(&mut self, authenticator_only: bool) -> Option<String> {
        let plain: String = self.code.chars().filter(|c| !c.is_whitespace()).collect();
        let digits = plain.len() == 6 && plain.bytes().all(|b| b.is_ascii_digit());
        let backup = !authenticator_only && plain.replace('-', "").len() == 10 && plain.replace('-', "").bytes().all(|b| b.is_ascii_alphanumeric());
        if digits || backup {
            return Some(plain);
        }
        self.error = if authenticator_only { "Enter the six digit code from your authenticator app." } else { "Enter a six digit code from your authenticator app, or a backup code." }.into();
        None
    }
    fn field(ui: &mut egui::Ui, value: &mut String, hint: &str) -> egui::Response {
        let width = ui.available_width().min(260.);
        ui.add_sized([width, 36.], egui::TextEdit::singleline(value).hint_text(hint).margin(egui::vec2(12., 9.)))
    }
    fn muted(ui: &mut egui::Ui, text: &str) {
        ui.add(egui::Label::new(RichText::new(text).size(12.5).color(design::c().muted)).wrap());
    }
    /// Draws the Security group. Returns a call to make.
    pub fn ui(&mut self, ui: &mut egui::Ui, busy: bool) -> Option<Call> {
        let mut call = None;
        if !self.asked {
            self.asked = true;
            call = Some(Call::Status);
        } else if self.devices.is_none() && !busy && self.devices_error.is_empty() && !self.devices_asked {
            self.devices_asked = true;
            call = Some(Call::Devices);
        }
        design::group(ui, "Security", |ui| {
            let (on, left) = self.status.unwrap_or((false, 0));
            design::tip(ui, "Asks for a code from an authenticator app when you sign in.", |ui| design::row(ui, "Two-step sign-in", |ui| {
                // While a step below is open, its own buttons act; the row only says where things are.
                let idle = self.flow == Flow::Idle;
                if self.status.is_none() {
                    ui.label(RichText::new(if self.devices_error.is_empty() { "Checking…" } else { "Could not check" }).color(design::c().muted));
                } else if !idle {
                    ui.label(RichText::new(if on { "On" } else { "Off" }).color(if on { design::c().ok } else { design::c().muted }));
                } else if on {
                    if ui.add_enabled(!busy, design::pill("Turn off", false).min_size(egui::vec2(88., design::CONTROL))).clicked() {
                        self.flow = Flow::TurnOff;
                        self.code.clear();
                    }
                    ui.label(RichText::new("On").color(design::c().ok));
                } else if ui.add_enabled(!busy, design::pill("Turn on", false).min_size(egui::vec2(88., design::CONTROL))).clicked() {
                    call = Some(Call::Setup);
                }
            }));
            match &self.flow {
                Flow::Idle if on => {
                    design::tip(ui, "Each signs you in once without the authenticator app. New codes replace the old ones.", |ui| design::row(ui, &format!("Backup codes: {left} left"), |ui| {
                        if ui.add_enabled(!busy, design::pill("New codes", false).min_size(egui::vec2(88., design::CONTROL))).clicked() {
                            self.flow = Flow::NewCodes;
                            self.code.clear();
                        }
                    }));
                }
                Flow::Idle => {}
                Flow::Setup { secret, .. } => {
                    let secret = secret.clone();
                    ui.add_space(4.);
                    Self::muted(ui, "Scan with an authenticator app, or enter the key.");
                    ui.add_space(6.);
                    if let Some(qr) = &self.qr {
                        ui.allocate_ui(egui::vec2(176., 176.), |ui| paint_qr(ui, qr));
                    }
                    ui.add_space(4.);
                    let grouped: String = secret.as_bytes().chunks(4).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join(" ");
                    ui.add(egui::Label::new(RichText::new(grouped).monospace().size(13.)).selectable(true));
                    ui.add_space(6.);
                    let enter = Self::field(ui, &mut self.code, "Six digit code").lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    ui.add_space(6.);
                    ui.horizontal(|ui| {
                        if ui.add_enabled(!busy, design::pill("Turn on", true).min_size(egui::vec2(88., design::CONTROL))).clicked() || (enter && !busy) {
                            if let Some(code) = self.code_ok(true) { call = Some(Call::Enable(code)); }
                        }
                        if ui.add_enabled(!busy, design::pill("Cancel", false).min_size(egui::vec2(88., design::CONTROL))).clicked() {
                            self.flow = Flow::Idle;
                            self.error.clear();
                        }
                    });
                }
                Flow::Codes(codes) => {
                    let codes = codes.clone();
                    ui.add_space(4.);
                    Self::muted(ui, "Backup codes. Each works once.");
                    ui.add_space(6.);
                    egui::Grid::new("backup-codes").num_columns(2).spacing([24., 6.]).show(ui, |ui| {
                        for pair in codes.chunks(2) {
                            for code in pair {
                                ui.add(egui::Label::new(RichText::new(code).monospace().size(14.)).selectable(true));
                            }
                            ui.end_row();
                        }
                    });
                    ui.add_space(8.);
                    ui.horizontal(|ui| {
                        if ui.add(design::pill(design::copy_label(ui, "codes", "Copy codes"), false).min_size(egui::vec2(96., design::CONTROL))).clicked() {
                            design::copy(ui.ctx(), "codes", codes.join("\n"));
                        }
                        if ui.add(design::pill("Done", true).min_size(egui::vec2(88., design::CONTROL))).clicked() {
                            self.flow = Flow::Idle;
                        }
                    });
                }
                Flow::TurnOff | Flow::NewCodes => {
                    let off = self.flow == Flow::TurnOff;
                    ui.add_space(4.);
                    let enter = Self::field(ui, &mut self.code, "Authenticator or backup code").lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    ui.add_space(6.);
                    ui.horizontal(|ui| {
                        let label = if off { "Turn off" } else { "Make new codes" };
                        let button = if off { design::danger_pill(label).min_size(egui::vec2(88., design::CONTROL)) } else { design::pill(label, true).min_size(egui::vec2(88., design::CONTROL)) };
                        if ui.add_enabled(!busy, button).clicked() || (enter && !busy) {
                            if let Some(code) = self.code_ok(false) { call = Some(if off { Call::Disable(code) } else { Call::NewCodes(code) }); }
                        }
                        if ui.add_enabled(!busy, design::pill("Cancel", false).min_size(egui::vec2(88., design::CONTROL))).clicked() {
                            self.flow = Flow::Idle;
                            self.error.clear();
                        }
                    });
                }
                Flow::SignOutEverywhere => {}
            }
            if !self.error.is_empty() {
                ui.add_space(4.);
                ui.label(RichText::new(&self.error).color(design::c().bad));
            }
            if let Some(c) = self.linked_ui(ui, busy) { call = Some(c); }
            ui.add_space(6.);
            if self.flow == Flow::SignOutEverywhere {
                ui.horizontal(|ui| {
                    if ui.add_enabled(!busy, design::danger_pill("Sign out everywhere").min_size(egui::vec2(140., design::CONTROL))).clicked() {
                        call = Some(Call::SignOutEverywhere);
                    }
                    if ui.add_enabled(!busy, design::pill("Cancel", false).min_size(egui::vec2(88., design::CONTROL))).clicked() {
                        self.flow = Flow::Idle;
                    }
                });
            } else {
                design::tip(ui, "Signs every app out of your account, this one too.", |ui| design::row(ui, "Every device", |ui| {
                    if ui.add_enabled(!busy && self.flow == Flow::Idle, design::pill("Sign out everywhere", false).min_size(egui::vec2(140., design::CONTROL))).clicked() {
                        self.flow = Flow::SignOutEverywhere;
                    }
                }));
            }
        });
        if call.is_some() { self.asking = call.clone(); }
        call
    }
    /// Linked devices: every app signed in to the account, like a messaging app's list.
    fn linked_ui(&mut self, ui: &mut egui::Ui, busy: bool) -> Option<Call> {
        let mut call = None;
        let t = now();
        (|ui: &mut egui::Ui| {
            ui.add_space(4.);
            ui.label(RichText::new("Linked devices").strong());
            let Some(devices) = self.devices.clone() else {
                ui.label(RichText::new(if self.devices_error.is_empty() { "Checking…" } else { "Could not load your devices." }).color(design::c().muted));
                ui.add_space(4.);
                if !self.devices_error.is_empty() && ui.add_enabled(!busy, design::pill("Try again", false).min_size(egui::vec2(88., design::CONTROL))).clicked() {
                    self.devices_error.clear();
                    // Offline from the start: ask for both again, the status first.
                    if self.status.is_none() { self.asked = false; self.devices_asked = false; } else { call = Some(Call::Devices); }
                }
                return;
            };
            for d in &devices {
                let name = device_label(&d.name).to_string();
                ui.horizontal(|ui| {
                    ui.set_min_height(design::CONTROL);
                    ui.vertical(|ui| {
                        ui.set_max_width((ui.available_width() - if d.current { 0. } else { 96. }).max(60.));
                        ui.horizontal(|ui| {
                            let platform = platform_name(&d.platform);
                            // A long name gives way to what stands after it.
                            let wide = |t: &str, size: f32| ui.fonts_mut(|f| f.layout_no_wrap(t.into(), egui::FontId::proportional(size), design::c().text).size().x);
                            let after = [platform, if d.current { "This device" } else { "" }].iter().filter(|t| !t.is_empty()).map(|t| wide(t, 12.) + 8.).sum::<f32>();
                            let room = (wide(&name, 14.) + 2.).min(ui.available_width() - after).max(40.);
                            ui.allocate_ui_with_layout(egui::vec2(room, 20.), egui::Layout::left_to_right(egui::Align::Center), |ui| ui.add(egui::Label::new(RichText::new(&name).strong()).truncate()));
                            if !platform.is_empty() { ui.label(RichText::new(platform).size(12.).color(design::c().muted)); }
                            if d.current { ui.label(RichText::new("This device").size(12.).color(design::c().ok)); }
                        });
                        let seen: String = if d.current { "Active now".into() } else if d.last_seen == 0 { "Not seen yet".into() } else {
                            let when = ago(d.last_seen, t);
                            if when == "just now" { "Active now".into() } else { format!("Active {when}") }
                        };
                        ui.label(RichText::new(seen).size(12.).color(design::c().muted));
                    });
                    if !d.current {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add_enabled(!busy && self.removing.is_none(), design::pill("Remove", false).min_size(egui::vec2(88., design::CONTROL))).clicked() {
                                self.removing = Some((d.id.clone(), name.clone()));
                                self.devices_error.clear();
                            }
                        });
                    }
                });
                if self.removing.as_ref().is_some_and(|(id, _)| *id == d.id) {
                    ui.add_space(2.);
                    Self::muted(ui, &format!("Remove {name}?"));
                    ui.add_space(4.);
                    ui.horizontal(|ui| {
                        if ui.add_enabled(!busy, design::danger_pill("Remove").min_size(egui::vec2(88., design::CONTROL))).clicked() {
                            call = Some(Call::RemoveDevice(d.id.clone()));
                        }
                        if ui.add_enabled(!busy, design::pill("Cancel", false).min_size(egui::vec2(88., design::CONTROL))).clicked() {
                            self.removing = None;
                            self.devices_error.clear();
                        }
                    });
                }
                ui.add_space(4.);
            }
            if !self.devices_error.is_empty() {
                ui.label(RichText::new(&self.devices_error).color(design::c().bad));
            }
            if !self.history.is_empty() {
                ui.add_space(4.);
                let label = if self.show_history { "Hide pairing history" } else { "Pairing history" };
                if ui.add(design::pill(label, false).min_size(egui::vec2(140., design::CONTROL))).clicked() {
                    self.show_history = !self.show_history;
                }
                if self.show_history {
                    ui.add_space(4.);
                    for e in &self.history {
                        ui.horizontal(|ui| {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(RichText::new(ago(e.at, t)).size(12.).color(design::c().muted));
                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                    ui.add(egui::Label::new(RichText::new(history_line(e)).size(12.5)).truncate());
                                });
                            });
                        });
                    }
                }
            }
        })(ui);
        call
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_what_the_service_answers() {
        assert_eq!(Answer::read(&Call::Status, &json!({"two_step": true, "backup_codes": 7})), Answer::Status { on: true, backup_codes: 7 });
        let setup = json!({"secret": "ABCD", "uri": "otpauth://totp/Secpar%3Ame?secret=ABCD&issuer=Secpar"});
        assert!(matches!(Answer::read(&Call::Setup, &setup), Answer::Setup { .. }));
        assert!(matches!(Answer::read(&Call::Setup, &json!({"secret": "A", "uri": "https://evil"})), Answer::Failed(_)));
        assert_eq!(Answer::read(&Call::Enable("1".into()), &json!({"backup_codes": ["abcde-fghjk"]})), Answer::Codes(vec!["abcde-fghjk".into()]));
        assert_eq!(Call::Disable("123456".into()).body(), Some(json!({"code": "123456"})));
        assert_eq!(Call::Status.route(), ("GET", "/v1/me/security"));
    }
    #[test]
    fn reads_linked_devices_and_their_history() {
        let data = json!({"devices": [
            {"id": "a".repeat(32), "name": "Desk PC", "platform": "windows", "created": 1, "last_seen": 2, "current": true, "computers": []},
            {"id": "not-an-id", "name": "Bad"},
            {"id": "b".repeat(32), "name": "Old laptop", "platform": "linux", "created": 1, "last_seen": 2, "current": false, "computers": [{"id": "x", "name": "Desk PC"}]}
        ], "history": [{"device": "Old laptop", "event": "paired", "computer": "Desk PC", "at": 5}]});
        let Answer::Devices { devices, history } = Answer::read(&Call::Devices, &data) else { panic!("devices") };
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[1].computers, vec!["Desk PC".to_string()]);
        assert_eq!(history_line(&history[0]), "Old laptop paired with Desk PC");
        assert_eq!(Call::RemoveDevice("b".repeat(32)).path(), format!("/v1/me/devices/{}", "b".repeat(32)));
        assert_eq!(Call::RemoveDevice("b".into()).route().0, "DELETE");
        assert!(matches!(Answer::read(&Call::Devices, &json!({})), Answer::Failed(_)));
    }
    #[test]
    fn says_when_in_plain_words() {
        assert_eq!(ago(1000, 1100), "just now");
        assert_eq!(ago(1000, 1000 + 600), "10 minutes ago");
        assert_eq!(ago(1000, 1000 + 3600), "1 hour ago");
        assert_eq!(ago(1000, 1000 + 100_000), "yesterday");
        assert_eq!(ago(1000, 1000 + 5 * 86400), "5 days ago");
        assert_eq!(ago(1000, 1000 + 21 * 86400), "3 weeks ago");
    }
    #[test]
    fn codes_are_checked_before_they_are_sent() {
        let mut p = Panel { code: " 123 456 ".into(), ..Panel::default() };
        assert_eq!(p.code_ok(true), Some("123456".into()));
        p.code = "abcde-fghjk".into();
        assert_eq!(p.code_ok(true), None);
        assert!(p.error.contains("six digit"));
        assert_eq!(p.code_ok(false), Some("abcde-fghjk".into()));
        p.code = "12345".into();
        assert_eq!(p.code_ok(false), None);
    }
    #[test]
    fn a_failure_shows_beside_what_was_pressed() {
        // The devices never loaded; a wrong code still says so under the code.
        let mut p = Panel { status: Some((false, 0)), asking: Some(Call::Enable("123456".into())), ..Panel::default() };
        p.answer(Answer::Failed("Wrong code".into()));
        assert_eq!((p.error.as_str(), p.devices_error.as_str()), ("Wrong code", ""));
        p.asking = Some(Call::Status);
        p.answer(Answer::Failed("Offline".into()));
        assert_eq!((p.error.as_str(), p.devices_error.as_str()), ("", "Offline"));
    }
    #[test]
    fn turning_on_ends_on_the_backup_codes_once() {
        let mut p = Panel::default();
        p.answer(Answer::Setup { secret: "ABCD".into(), uri: "otpauth://totp/x?secret=ABCD".into() });
        assert!(p.qr.is_some());
        p.answer(Answer::Codes(vec!["a".into(), "b".into()]));
        assert_eq!(p.status, Some((true, 2)));
        assert!(matches!(p.flow, Flow::Codes(_)));
        p.answer(Answer::Off);
        assert_eq!((p.status, &p.flow), (Some((false, 0)), &Flow::Idle));
    }
}

/// The authenticator setup code for two-step sign-in.
fn paint_qr(ui: &mut egui::Ui, qr: &qrcode::QrCode) {
    // Integer-sized modules and a four-module quiet zone; never interpolate a QR.
    let modules = qr.width() + 8;
    let scale = (ui.available_width() / modules as f32).floor().max(1.);
    let size = modules as f32 * scale;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    ui.painter().rect_filled(rect, 0., egui::Color32::WHITE);
    for y in 0..qr.width() {
        for x in 0..qr.width() {
            if qr[(x, y)] == qrcode::Color::Dark {
                let min = rect.min + egui::vec2((x + 4) as f32 * scale, (y + 4) as f32 * scale);
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(min, egui::vec2(scale, scale)),
                    0.,
                    egui::Color32::BLACK,
                );
            }
        }
    }
}
