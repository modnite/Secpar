//! Settings > General > Security: optional two-step sign-in with an authenticator app, its backup
//! codes, and Sign out everywhere. The network calls live in `account.rs`; this keeps what the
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
}
impl Call {
    pub fn route(&self) -> (&'static str, &'static str) {
        match self {
            Call::Status => ("GET", "/v1/me/security"),
            Call::Setup => ("POST", "/v1/me/two-step/setup"),
            Call::Enable(_) => ("POST", "/v1/me/two-step/enable"),
            Call::Disable(_) => ("POST", "/v1/me/two-step/disable"),
            Call::NewCodes(_) => ("POST", "/v1/me/two-step/backup-codes"),
            Call::SignOutEverywhere => ("POST", "/v1/me/sign-out-everywhere"),
        }
    }
    pub fn body(&self) -> Option<serde_json::Value> {
        match self {
            Call::Enable(code) | Call::Disable(code) | Call::NewCodes(code) => Some(serde_json::json!({ "code": code })),
            Call::Status => None,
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
    Failed(String),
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
            Answer::Failed(note) => self.error = note,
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
        ui.add(egui::Label::new(RichText::new(text).size(12.5).color(design::MUTED)).wrap());
    }
    /// Draws the Security group. Returns a call to make.
    pub fn ui(&mut self, ui: &mut egui::Ui, busy: bool) -> Option<Call> {
        let mut call = None;
        if !self.asked {
            self.asked = true;
            call = Some(Call::Status);
        }
        design::group(ui, "Security", |ui| {
            let (on, left) = self.status.unwrap_or((false, 0));
            design::row(ui, "Two-step sign-in", |ui| {
                // While a step below is open, its own buttons act; the row only says where things are.
                let idle = self.flow == Flow::Idle;
                if self.status.is_none() {
                    ui.label(RichText::new("Checking…").color(design::MUTED));
                } else if !idle {
                    ui.label(RichText::new(if on { "On" } else { "Off" }).color(if on { design::OK } else { design::MUTED }));
                } else if on {
                    if ui.add_enabled(!busy, design::pill("Turn off", false).min_size(egui::vec2(88., design::CONTROL))).clicked() {
                        self.flow = Flow::TurnOff;
                        self.code.clear();
                    }
                    ui.label(RichText::new("On").color(design::OK));
                } else if ui.add_enabled(!busy, design::pill("Turn on", true).min_size(egui::vec2(88., design::CONTROL))).clicked() {
                    call = Some(Call::Setup);
                }
            });
            match &self.flow {
                Flow::Idle if on => {
                    design::row(ui, &format!("Backup codes: {left} left"), |ui| {
                        if ui.add_enabled(!busy, design::pill("New codes", false).min_size(egui::vec2(88., design::CONTROL))).clicked() {
                            self.flow = Flow::NewCodes;
                            self.code.clear();
                        }
                    });
                }
                Flow::Idle => Self::muted(ui, "Asks for a code from an authenticator app after your password, so a stolen password alone can't reach your computers."),
                Flow::Setup { secret, .. } => {
                    let secret = secret.clone();
                    ui.add_space(4.);
                    Self::muted(ui, "Scan this with an authenticator app, such as Google Authenticator, Microsoft Authenticator or 1Password. Or type the key.");
                    ui.add_space(6.);
                    if let Some(qr) = &self.qr {
                        ui.allocate_ui(egui::vec2(176., 176.), |ui| crate::hosting::paint_qr(ui, qr));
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
                    Self::muted(ui, "Save these backup codes somewhere safe. Each one signs you in once without your phone. Without them and your authenticator app, the account can't be recovered.");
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
                        if ui.add(design::pill("Copy codes", false).min_size(egui::vec2(96., design::CONTROL))).clicked() {
                            ui.ctx().copy_text(codes.join("\n"));
                        }
                        if ui.add(design::pill("Done", true).min_size(egui::vec2(88., design::CONTROL))).clicked() {
                            self.flow = Flow::Idle;
                        }
                    });
                }
                Flow::TurnOff | Flow::NewCodes => {
                    let off = self.flow == Flow::TurnOff;
                    ui.add_space(4.);
                    Self::muted(ui, "Enter a code from your authenticator app, or a backup code.");
                    ui.add_space(6.);
                    let enter = Self::field(ui, &mut self.code, "Code").lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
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
                ui.label(RichText::new(&self.error).color(design::BAD));
            }
            ui.add_space(6.);
            if self.flow == Flow::SignOutEverywhere {
                Self::muted(ui, "Every device signs out, this one too, and your computers forget the devices that were paired through your account. Your own devices pair again when you sign back in.");
                ui.add_space(6.);
                ui.horizontal(|ui| {
                    if ui.add_enabled(!busy, design::danger_pill("Sign out everywhere").min_size(egui::vec2(140., design::CONTROL))).clicked() {
                        call = Some(Call::SignOutEverywhere);
                    }
                    if ui.add_enabled(!busy, design::pill("Cancel", false).min_size(egui::vec2(88., design::CONTROL))).clicked() {
                        self.flow = Flow::Idle;
                    }
                });
            } else {
                design::row(ui, "Sign out of every device", |ui| {
                    if ui.add_enabled(!busy && self.flow == Flow::Idle, design::pill("Sign out everywhere", false).min_size(egui::vec2(140., design::CONTROL))).clicked() {
                        self.flow = Flow::SignOutEverywhere;
                    }
                });
            }
        });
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
