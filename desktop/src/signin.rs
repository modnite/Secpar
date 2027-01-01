//! Sign in, sign up and password recovery inside the app. The page keeps what the person typed and
//! says what to fix in plain words. The network calls live in `account.rs`.
use crate::design;
use eframe::egui::{self, RichText};

/// How a sign-in failure says the account wants a second step: this, then the sign-in ticket.
pub const TWO_STEP: &str = "two-step:";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    SignIn,
    SignUp,
    /// The six digit code from the email. `reset` is true when it sets a new password.
    Code { reset: bool },
    Forgot,
    /// The password was right; the account asks for a code from the authenticator app.
    TwoStep,
    /// Which account server to use: Secpar's, or one the person runs (docs/self-hosting.md).
    Server,
}
/// One call to the account service. Routes are `/v1/app/<name>`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Request {
    SignIn { email: String, password: String },
    /// The second step of a sign-in: the ticket the password gave and a code.
    TwoStep { ticket: String, code: String },
    Register { email: String, password: String, handle: String },
    Resend { email: String },
    Verify { email: String, code: String },
    Forgot { email: String },
    Reset { email: String, code: String, password: String },
    /// Use this account server from now on (None: Secpar's). Checked before it is saved.
    Server(Option<String>),
}
impl Request {
    pub fn route(&self) -> &'static str {
        match self {
            Request::SignIn { .. } => "sign-in",
            Request::TwoStep { .. } => "two-step",
            Request::Register { .. } => "register",
            Request::Resend { .. } => "resend",
            Request::Verify { .. } => "verify",
            Request::Forgot { .. } => "forgot",
            Request::Reset { .. } => "reset",
            Request::Server(_) => "server",
        }
    }
    pub fn body(&self) -> serde_json::Value {
        use serde_json::json;
        match self {
            // The device name goes into the "New sign-in" email the owner gets.
            // The name and platform also show in Settings > Linked devices.
            Request::SignIn { email, password } => json!({"email": email, "password": password, "device": crate::device_name(), "platform": crate::security::PLATFORM}),
            Request::TwoStep { ticket, code } => json!({"ticket": ticket, "code": code, "platform": crate::security::PLATFORM}),
            Request::Register { email, password, handle } => json!({"email": email, "password": password, "handle": handle}),
            Request::Resend { email } | Request::Forgot { email } => json!({"email": email}),
            Request::Verify { email, code } => json!({"email": email, "code": code}),
            Request::Reset { email, code, password } => json!({"email": email, "code": code, "password": password}),
            Request::Server(origin) => json!({"origin": origin}),
        }
    }
}
pub struct Form {
    pub step: Step,
    email: String,
    password: String,
    handle: String,
    code: String,
    /// The sign-in ticket while the account waits for a second step.
    ticket: String,
    /// What to fix, in plain words.
    error: String,
    /// What just happened, such as a code that was sent.
    pub(crate) info: String,
    /// The self-hosted account server in use, or None for Secpar's.
    pub server: Option<String>,
    /// What is typed on the server step.
    server_text: String,
    /// "Computers nearby" was pressed.
    pub nearby: bool,
}
impl Default for Form {
    fn default() -> Self {
        Self { step: Step::SignIn, email: String::new(), password: String::new(), handle: String::new(), code: String::new(), ticket: String::new(), error: String::new(), info: String::new(), server: saved_server(), server_text: String::new(), nearby: false }
    }
}
/// The self-hosted account server from client settings, or None for Secpar's.
fn saved_server() -> Option<String> {
    secpar_network::server::normalize(&crate::client_settings::Settings::load().server).ok().flatten()
}
fn email_ok(email: &str) -> bool {
    let e = email.trim();
    e.len() <= 254 && e.split_once('@').is_some_and(|(a, b)| !a.is_empty() && b.contains('.') && !b.ends_with('.') && !e.contains(char::is_whitespace))
}
fn password_ok(password: &str) -> bool {
    (8..=256).contains(&password.chars().count()) && password.len() <= 256
}
/// Six digits from an authenticator app, or a ten character backup code with or without its dash.
fn two_step_ok(code: &str) -> bool {
    let plain: String = code.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    (plain.len() == 6 && plain.bytes().all(|b| b.is_ascii_digit())) || (plain.len() == 10 && plain.bytes().all(|b| b.is_ascii_alphanumeric()))
}
fn handle_ok(handle: &str) -> bool {
    (3..=30).contains(&handle.len()) && handle.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
impl Form {
    /// The server runs in somebody's app, where people have a username and no email.
    fn home(&self) -> bool {
        self.server.as_deref().is_some_and(secpar_home::is_home)
    }
    /// What names the account where a code goes.
    fn who_ok(&self) -> bool {
        if self.home() { handle_ok(self.email.trim()) } else { email_ok(&self.email) }
    }
    /// Back to the first screen with nothing typed, after signing in or out.
    pub fn reset(&mut self) {
        let server = self.server.take();
        *self = Self { server, ..Self::default() };
    }
    /// Layout review: a step with the longest things it can say.
    #[cfg(feature = "ui-review")]
    pub fn review(&mut self, step: Step) {
        self.step = step;
        self.server = Some("https://secpar-accounts.upstairs-closet.home-server.example.org:8787".into());
        self.email = "a.rather.long.address.for.a.person@mail.home-server.example.org".into();
        if step != Step::SignIn { self.error = "Enter the six digit code from your authenticator app, or a backup code.".into(); }
        if matches!(step, Step::Code { .. }) { self.info = format!("Code sent to {}", self.email); }
        // Somebody's app instead, as SECPAR_REVIEW_HOME names it.
        if let Ok(name) = std::env::var("SECPAR_REVIEW_HOME") {
            self.server = Some(secpar_network::server::home_origin(&name));
            (self.email, self.server_text) = ("sam".into(), name);
            self.error.clear();
            if step == (Step::Code { reset: true }) { self.info = "The server's owner has your code".into(); }
        }
    }
    pub fn email(&self) -> &str {
        self.email.trim()
    }
    /// The reply to a request. Returns the next request when one follows without a click.
    pub fn done(&mut self, route: &str, result: Result<(), String>) -> Option<Request> {
        self.info.clear();
        self.error.clear();
        match (route, result) {
            ("sign-in", Err(note)) => {
                match note.strip_prefix(TWO_STEP) {
                    Some(ticket) if !ticket.is_empty() => {
                        self.ticket = ticket.to_string();
                        self.code.clear();
                        self.step = Step::TwoStep;
                        self.info = String::new();
                    }
                    Some(_) => self.error = "Update Secpar to sign in with two-step sign-in.".into(),
                    None => {
                        // Signing in by itself after the emailed code: that code is spent, so the
                        // password form is where this can be put right.
                        if self.step == (Step::Code { reset: false }) { self.step = Step::SignIn; }
                        self.error = note;
                    }
                }
                None
            }
            ("two-step", Err(note)) => {
                // A spent or expired sign-in starts again from the password.
                if note.contains("timed out") {
                    self.step = Step::SignIn;
                    self.ticket.clear();
                }
                self.error = note;
                None
            }
            // Nothing to confirm there, so straight in.
            ("register", Ok(())) if self.home() => {
                self.email = self.handle.trim().to_string();
                Some(Request::SignIn { email: self.email.clone(), password: self.password.clone() })
            }
            ("register" | "resend", Ok(())) => {
                self.step = Step::Code { reset: false };
                self.code.clear();
                self.info = format!("Code sent to {}", self.email.trim());
                None
            }
            ("forgot", Ok(())) => {
                self.step = Step::Code { reset: true };
                self.code.clear();
                self.password.clear();
                self.info = if self.home() { "The server's owner has your code".into() } else { format!("Code sent to {}", self.email.trim()) };
                None
            }
            ("verify", Ok(())) => Some(Request::SignIn { email: self.email.trim().to_string(), password: self.password.clone() }),
            ("reset", Ok(())) => {
                self.step = Step::SignIn;
                self.code.clear();
                self.info = "Password changed".into();
                None
            }
            ("server", Ok(())) => {
                self.server = saved_server();
                self.step = Step::SignIn;
                None
            }
            (_, Err(note)) => {
                self.error = note;
                None
            }
            _ => None,
        }
    }
    fn field(ui: &mut egui::Ui, value: &mut String, hint: &str, password: bool) -> egui::Response {
        let width = ui.available_width().min(360.);
        ui.add_sized([width, 38.], egui::TextEdit::singleline(value).hint_text(hint).password(password).margin(egui::vec2(12., 10.)))
    }
    fn link(ui: &mut egui::Ui, text: &str) -> bool {
        ui.add(egui::Label::new(RichText::new(text).color(design::c().accent)).sense(egui::Sense::click())).clicked()
    }
    fn go(&mut self, step: Step) {
        self.step = step;
        self.error.clear();
        self.info.clear();
    }
    /// Draws the current step. Returns the request to send when a button was pressed and the input is fine.
    pub fn ui(&mut self, ui: &mut egui::Ui, busy: bool) -> Option<Request> {
        let mut send = None;
        ui.spacing_mut().item_spacing.y = 8.;
        let title = match self.step {
            Step::SignIn => "Sign in to Secpar",
            Step::SignUp => "Create an account",
            Step::Code { reset: false } => "Enter the code",
            Step::Code { reset: true } => "Choose a new password",
            Step::Forgot => "Reset your password",
            Step::TwoStep => "Two-step sign-in",
            Step::Server => "Account server",
        };
        ui.label(RichText::new(title).font(design::display(24.)).color(design::c().text));
        if !self.info.is_empty() {
            ui.label(RichText::new(&self.info).color(design::c().muted));
        }
        ui.add_space(4.);
        let mut enter = false;
        match self.step {
            Step::SignIn | Step::SignUp | Step::Forgot => {
                // Signing in takes the username too; signing up and resetting need the email for the code.
                let label = if self.home() { "Username" } else if self.step == Step::SignIn { "Username or email" } else { "Email" };
                if !(self.home() && self.step == Step::SignUp) {
                    enter |= Self::field(ui, &mut self.email, label, false).lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                }
                if self.step == Step::SignUp {
                    enter |= Self::field(ui, &mut self.handle, "Username", false).lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                }
                if self.step != Step::Forgot {
                    enter |= Self::field(ui, &mut self.password, "Password", true).lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                }
            }
            Step::TwoStep => {
                enter |= Self::field(ui, &mut self.code, "Authenticator or backup code", false).lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            }
            Step::Server => {
                enter |= Self::field(ui, &mut self.server_text, "Name or address", false).lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            }
            Step::Code { reset } => {
                enter |= Self::field(ui, &mut self.code, "Six digit code", false).lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if reset {
                    enter |= Self::field(ui, &mut self.password, "New password", true).lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                }
            }
        }
        if !self.error.is_empty() {
            ui.label(RichText::new(&self.error).color(design::c().bad));
        }
        let label = match self.step {
            Step::SignIn => "Sign in",
            Step::SignUp => "Create account",
            Step::Code { reset: false } => "Confirm",
            Step::Code { reset: true } => "Save password",
            Step::Forgot if self.home() => "Ask for a code",
            Step::Forgot => "Send code",
            Step::TwoStep => "Sign in",
            Step::Server => "Use",
        };
        let width = ui.available_width().min(360.);
        let pressed = ui.add_enabled_ui(!busy, |ui| ui.add_sized([width, 40.], design::primary(label).corner_radius(20))).inner.clicked() || (enter && !busy);
        if pressed {
            send = self.check();
        }
        ui.horizontal_wrapped(|ui| match self.step {
            Step::SignIn => {
                // The two links sit at the button's two ends, so they never read as one phrase.
                ui.allocate_ui_with_layout(egui::vec2(width, 20.), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    if Self::link(ui, "Create an account") {
                        self.go(Step::SignUp);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if Self::link(ui, "Forgot password") {
                            self.go(Step::Forgot);
                        }
                    });
                });
                if self.error.contains("not confirmed") && email_ok(&self.email) && Self::link(ui, "Send a new code") {
                    send = Some(Request::Resend { email: self.email.trim().to_string() });
                }
            }
            Step::Server => {
                ui.allocate_ui_with_layout(egui::vec2(width, 20.), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    if Self::link(ui, "Back") {
                        self.go(Step::SignIn);
                    }
                    if self.server.is_some() {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if Self::link(ui, "Use Secpar's") {
                                send = Some(Request::Server(None));
                            }
                        });
                    }
                });
            }
            Step::TwoStep => {
                if Self::link(ui, "Back") {
                    self.ticket.clear();
                    self.go(Step::SignIn);
                }
            }
            Step::SignUp | Step::Forgot => {
                if Self::link(ui, "I have an account") {
                    self.go(Step::SignIn);
                }
            }
            Step::Code { reset } => {
                if self.who_ok() && Self::link(ui, if self.home() { "Ask for a new code" } else { "Send a new code" }) {
                    send = Some(if reset { Request::Forgot { email: self.email.trim().to_string() } } else { Request::Resend { email: self.email.trim().to_string() } });
                }
                if Self::link(ui, "Back") {
                    self.go(Step::SignIn);
                }
            }
        });
        if self.step == Step::SignIn {
            ui.add_space(10.);
            let label = match &self.server {
                Some(origin) => format!("Server: {}", secpar_network::server::shown(origin).trim_start_matches("http://")),
                None => "Other server".into(),
            };
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 16.;
                if ui.add(egui::Label::new(RichText::new(label).size(12.).color(design::c().muted)).sense(egui::Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    self.server_text = self.server.as_deref().map(|o| secpar_network::server::shown(o).to_string()).unwrap_or_default();
                    self.go(Step::Server);
                }
                // Streaming on the same network needs no account.
                if ui.add(egui::Label::new(RichText::new("Computers nearby").size(12.).color(design::c().muted)).sense(egui::Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    self.nearby = true;
                }
            });
        }
        // One call at a time: a second click on a link while one runs asks for nothing more.
        send.filter(|_| !busy)
    }
    /// Plain words for a problem the app can see before asking the service.
    fn check(&mut self) -> Option<Request> {
        self.error.clear();
        let email = self.email.trim().to_string();
        let code: String = self.code.chars().filter(|c| !c.is_whitespace()).collect();
        let home = self.home();
        let bad = match self.step {
            Step::SignIn if home && !handle_ok(&email) => Some("Enter your username."),
            Step::SignIn if !email_ok(&email) && !handle_ok(email.trim()) => Some("Enter your username or email address."),
            Step::SignIn if self.password.is_empty() => Some("Enter your password."),
            Step::SignUp if !home && !email_ok(&email) => Some("Enter a valid email address."),
            Step::SignUp if !handle_ok(&self.handle) => Some("Use a username of 3 to 30 letters, numbers or underscores."),
            Step::SignUp if !password_ok(&self.password) => Some("Use a password of 8 to 256 characters."),
            Step::Forgot if home && !handle_ok(&email) => Some("Enter your username."),
            Step::Forgot if !home && !email_ok(&email) => Some("Enter a valid email address."),
            Step::Code { .. } if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) => Some(if home { "Enter the six digit code." } else { "Enter the six digit code from the email." }),
            Step::Code { reset: true } if !password_ok(&self.password) => Some("Use a password of 8 to 256 characters."),
            Step::TwoStep if !two_step_ok(&self.code) => Some("Enter the six digit code from your authenticator app, or a backup code."),
            Step::Server if secpar_network::server::normalize(&self.server_text).is_err() => Some("Not a server address."),
            _ => None,
        };
        if let Some(note) = bad {
            self.error = note.into();
            return None;
        }
        Some(match self.step {
            Step::SignIn => Request::SignIn { email, password: self.password.clone() },
            Step::SignUp => Request::Register { email, password: self.password.clone(), handle: self.handle.trim().to_string() },
            Step::Forgot => Request::Forgot { email },
            Step::Code { reset: false } => Request::Verify { email, code },
            Step::Code { reset: true } => Request::Reset { email, code, password: self.password.clone() },
            Step::TwoStep => Request::TwoStep { ticket: self.ticket.clone(), code },
            Step::Server => Request::Server(secpar_network::server::normalize(&self.server_text).ok().flatten()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled(step: Step) -> Form {
        Form { step, email: " a@b.co ".into(), password: "long enough".into(), handle: "Mia_1".into(), code: "123 456".into(), ..Form::default() }
    }
    #[test]
    fn checks_say_what_to_fix_and_send_nothing() {
        let mut f = Form::default();
        assert_eq!(f.check(), None);
        assert_eq!(f.error, "Enter your username or email address.");
        let mut by_name = Form { email: " Mia_1 ".into(), password: "long enough".into(), ..Form::default() };
        assert!(by_name.check().is_some(), "a username signs in too");
        let mut f = Form { step: Step::SignUp, ..filled(Step::SignUp) };
        f.handle = "no spaces".into();
        assert_eq!(f.check(), None);
        assert!(f.error.starts_with("Use a username"));
        f.handle = "ok_name".into();
        f.password = "short".into();
        assert_eq!(f.check(), None);
        assert!(f.error.starts_with("Use a password"));
        let mut f = filled(Step::Code { reset: false });
        f.code = "12a456".into();
        assert_eq!(f.check(), None);
        assert!(f.error.contains("six digit"));
    }
    #[test]
    fn good_input_becomes_the_right_request() {
        assert_eq!(filled(Step::SignIn).check(), Some(Request::SignIn { email: "a@b.co".into(), password: "long enough".into() }));
        assert_eq!(filled(Step::Code { reset: false }).check(), Some(Request::Verify { email: "a@b.co".into(), code: "123456".into() }));
        assert_eq!(filled(Step::Code { reset: true }).check().map(|r| r.route()), Some("reset"));
        assert_eq!(Request::Register { email: "a@b.co".into(), password: "x".into(), handle: "h".into() }.body()["handle"], "h");
    }
    #[test]
    fn the_flow_moves_on_when_the_service_answers() {
        let mut f = filled(Step::SignUp);
        assert_eq!(f.done("register", Ok(())), None);
        assert_eq!(f.step, Step::Code { reset: false });
        assert!(f.info.contains("a@b.co"));
        // A confirmed email signs in with what was typed, with no further click.
        assert_eq!(f.done("verify", Ok(())), Some(Request::SignIn { email: "a@b.co".into(), password: "long enough".into() }));
        f.done("sign-in", Err("The email or password is wrong, or the email is not confirmed yet.".into()));
        assert!(f.error.contains("not confirmed"));
        // The code is spent by then, so the password form takes over.
        assert_eq!(f.step, Step::SignIn);
        let mut r = filled(Step::Code { reset: true });
        assert_eq!(r.done("reset", Ok(())), None);
        assert_eq!(r.step, Step::SignIn);
        assert!(r.info.starts_with("Password changed"));
    }
    #[test]
    fn a_second_step_follows_the_password_when_the_account_asks() {
        let mut f = filled(Step::SignIn);
        let ticket = "ab".repeat(32);
        assert_eq!(f.done("sign-in", Err(format!("{TWO_STEP}{ticket}"))), None);
        assert_eq!(f.step, Step::TwoStep);
        assert_eq!(f.check(), None, "the typed email code is no authenticator code");
        f.code = "654 321".into();
        assert_eq!(f.check(), Some(Request::TwoStep { ticket: ticket.clone(), code: "654321".into() }));
        f.code = "abcde-fghjk".into();
        assert_eq!(f.check().map(|r| r.route()), Some("two-step"));
        f.done("two-step", Err("The sign-in timed out. Sign in again.".into()));
        assert_eq!(f.step, Step::SignIn);
        let mut old = filled(Step::SignIn);
        old.done("sign-in", Err(TWO_STEP.into()));
        assert!(old.error.contains("Update Secpar"));
    }
    #[test]
    fn email_username_and_password_rules_match_the_service() {
        assert!(email_ok("a@b.co") && !email_ok("a@b") && !email_ok("a b@c.de") && !email_ok("@b.co"));
        assert!(handle_ok("Mia_1") && !handle_ok("ab") && !handle_ok("a-b") && !handle_ok(&"a".repeat(31)));
        assert!(password_ok("12345678") && !password_ok("1234567") && !password_ok(&"a".repeat(257)));
    }
    #[test]
    fn a_server_address_is_checked_before_it_is_tried() {
        let mut f = Form { step: Step::Server, server_text: "http://example.com".into(), ..Form::default() };
        assert_eq!(f.check(), None);
        assert_eq!(f.error, "Not a server address.");
        f.server_text = "secpar.example.com".into();
        assert_eq!(f.check(), Some(Request::Server(Some("https://secpar.example.com".into()))));
        f.server_text = String::new();
        assert_eq!(f.check(), Some(Request::Server(None)));
        assert_eq!(f.done("server", Err("Can't reach that server.".into())), None);
        assert_eq!(f.step, Step::Server);
        assert_eq!(f.error, "Can't reach that server.");
    }
    #[test]
    fn people_on_a_server_in_an_app_have_a_username_and_no_email() {
        let mut f = Form { step: Step::Server, server_text: " Riverside ".into(), ..Form::default() };
        let there = "https://riverside.home.secpar.win".to_string();
        assert_eq!(f.check(), Some(Request::Server(Some(there.clone()))));
        f.server = Some(there);
        f.step = Step::SignUp;
        (f.handle, f.password) = ("sam".into(), "long enough".into());
        assert!(f.check().is_some(), "{}", f.error);
        // Nothing to confirm, so the next thing is signing in.
        assert_eq!(f.done("register", Ok(())), Some(Request::SignIn { email: "sam".into(), password: "long enough".into() }));
        f.step = Step::Forgot;
        f.email = "sam@example.com".into();
        assert_eq!(f.check(), None);
        f.email = "sam".into();
        assert_eq!(f.check(), Some(Request::Forgot { email: "sam".into() }));
        f.done("forgot", Ok(()));
        assert_eq!((f.step, f.info.as_str()), (Step::Code { reset: true }, "The server's owner has your code"));
    }
}
