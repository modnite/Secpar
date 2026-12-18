//! One desktop UI for the local hosting engine and remote clients, including Android.
use crate::{design, local_host};
use eframe::egui::{self, Color32};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

#[derive(Clone, Default, Deserialize)]
struct Device {
    id: String,
    name: String,
    connected: bool,
}
#[derive(Clone, Default, Deserialize)]
struct FriendRow {
    id: String,
    handle: String,
    connect: String,
    keyboard: bool,
    mouse: bool,
}
#[derive(Clone, Default, Deserialize)]
struct State {
    name: String,
    devices: Vec<Device>,
    /// Friends with a running session. Not paired devices.
    #[serde(default)]
    friends: Vec<Device>,
    locked: bool,
}
enum Command {
    Refresh,
    Pair,
    Patch(Value),
    /// Remove a paired device: its id and name.
    Revoke(String, String),
    Disconnect(String),
    /// Several sessions at once, in one command, so none is lost to a full queue.
    DisconnectAll(Vec<String>),
    Friend { id: String, keyboard: Option<bool>, mouse: Option<bool>, connect: Option<&'static str> },
    /// Linux: the udev rule and modules for virtual controllers, after the system password prompt.
    SetupControllers,
    /// Linux: Wake on LAN for the network cards, after the system password prompt.
    SetupWake,
}
enum Event {
    Refresh(Result<(State, Value), String>),
    State(Result<(State, Value), String>),
    Friends(Result<Vec<FriendRow>, String>),
    Pair(Result<String, String>),
    Error(String),
    /// A device was removed; a note when the account could not sign it out too.
    Removed(Option<String>),
    /// Wake on LAN was set up (Linux); whether it is on now.
    Wake(bool),
}
pub struct Panel {
    tx: mpsc::Sender<Command>,
    events: mpsc::Receiver<Event>,
    state: Option<State>,
    settings: Value,
    /// Every friend of the account and what each may do. Empty when the host is not linked.
    friend_rows: Vec<FriendRow>,
    error: String,
    busy: bool,
    refreshing: bool,
    pairing: bool,
    settings_open: bool,
    account_open: bool,
    link: String,
    expires: Instant,
    qr: Option<qrcode::QrCode>,
    revoke: Option<Device>,
    /// After a Remove the account could not complete: what that means, until dismissed.
    removed_note: Option<String>,
    paired_open: bool,
    last_refresh: Instant,
    sample: bool,
    /// Linux: Wake on LAN is set up here. Checked once when the settings show, and after setup.
    wake_ready: Option<bool>,
}
impl Panel {
    pub fn new(ctx: egui::Context) -> Self {
        let (tx, mut commands) = mpsc::channel(8);
        let (events, rx) = mpsc::channel(8);
        let sample = cfg!(feature = "ui-review")
            && std::env::var_os("SECPAR_REVIEW_SCREENSHOT_TO").is_some();
        if !sample {
            std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                runtime.block_on(async move {
                    while let Some(command) = commands.recv().await {
                        let event = match command {
                            Command::Refresh => Event::Refresh(snapshot().await),
                            Command::Pair => Event::Pair(
                                local_host::call("new_qr", Value::Null).await.and_then(|v| {
                                    let link = v["link"]
                                        .as_str()
                                        .filter(|s| s.starts_with("secpar://pair?"))
                                        .ok_or("Host returned an invalid pairing link")?;
                                    if link.len() > 8192 {
                                        return Err("Host pairing link is too large".into());
                                    }
                                    Ok(link.into())
                                }),
                            ),
                            Command::Patch(patch) => {
                                // Read fresh settings, preserving unrelated/unknown fields.
                                match patch_config(patch).await {
                                    Ok(()) => Event::State(snapshot().await),
                                    Err(e) => Event::Error(e),
                                }
                            }
                            Command::Revoke(id, name) => {
                                match local_host::call("revoke", json!({"id":id})).await {
                                    Ok(answer) => {
                                        // Show the note first, then the fresh list without the device.
                                        if let Some(note) = removal_note(&name, &answer) { let _ = events.send(Event::Removed(Some(note))).await; }
                                        Event::State(snapshot().await)
                                    }
                                    Err(e) => Event::Error(e),
                                }
                            }
                            Command::Friend { id, keyboard, mouse, connect } => Event::Friends(
                                local_host::call("host_friend_set", json!({"id":id,"keyboard":keyboard,"mouse":mouse,"connect":connect}))
                                    .await
                                    .and_then(|v| serde_json::from_value(v).map_err(|_| "Invalid friends response".to_string())),
                            ),
                            Command::SetupControllers => match tokio::task::spawn_blocking(setup_controllers).await.unwrap_or_else(|_| Err("Controller setup stopped".into())) {
                                Ok(()) => Event::State(snapshot().await),
                                Err(e) => Event::Error(e),
                            },
                            Command::SetupWake => match tokio::task::spawn_blocking(|| setup_wake().map(|()| wake_ready())).await.unwrap_or_else(|_| Err("Wake on LAN setup stopped".into())) {
                                Ok(ready) => Event::Wake(ready),
                                Err(e) => Event::Error(e),
                            },
                            Command::Disconnect(id) => {
                                match local_host::call("disconnect_friend", json!({"id":id})).await {
                                    Ok(_) => Event::State(snapshot().await),
                                    Err(e) => Event::Error(e),
                                }
                            }
                            Command::DisconnectAll(ids) => {
                                let mut error = None;
                                for id in ids {
                                    if let Err(e) = local_host::call("disconnect_friend", json!({"id":id})).await { error = Some(e); }
                                }
                                match error {
                                    None => Event::State(snapshot().await),
                                    Some(e) => Event::Error(e),
                                }
                            }
                        };
                        if events.send(event).await.is_err() {
                            break;
                        }
                        ctx.request_repaint();
                    }
                });
            });
        }
        #[cfg(target_os = "linux")]
        if !sample {
            let _ = tx.try_send(Command::Refresh);
        }
        Self {
            tx,
            events: rx,
            state: sample.then(|| State {
                name: "Studio PC".into(),
                devices: vec![
                    Device { id: "sample".into(), name: "Pixel 8".into(), connected: true },
                    Device { id: "laptop".into(), name: "Laptop".into(), connected: std::env::var_os("SECPAR_REVIEW_CONNECTED_OPEN").is_some() },
                ],
                friends: Vec::new(),
                locked: false,
            }),
            friend_rows: if sample {
                vec![
                    FriendRow { id: "a".into(), handle: "Jamie".into(), connect: "always".into(), keyboard: true, mouse: true },
                    FriendRow { id: "b".into(), handle: "Riley".into(), connect: "ask".into(), keyboard: true, mouse: false },
                ]
            } else {
                Vec::new()
            },
            settings: json!({"config":{"autostart":true,"display":"","max_quality":"auto","encoder":{"backend":"auto","preset":"fast"},"allow_files":true,"allow_file_edits":true,"allow_clip":true,"allow_mic":false,"allow_cam":false,"friends":true,"anywhere":false,"virtual_display":true,"virtual_size":"1920x1080","cap_games":std::env::var_os("SECPAR_REVIEW_CAP_GAMES").is_some()},"vdd":true,"displays":[],"encoders":[{"id":"nvenc","name":"NVIDIA NVENC","available":true},{"id":"ffmpeg-nvenc","name":"NVIDIA NVENC (FFmpeg)","available":true},{"id":"ffmpeg-amf","name":"AMD AMF","available":false,"reason":"Not available on this GPU"},{"id":"ffmpeg-qsv","name":"Intel Quick Sync","available":false,"reason":"Not available on this GPU"}],"pad":{"ok":true,"text":"Gamepad ready"},"mic":{"ok":true,"text":"Apps see it as Secpar Microphone"},"cam":{"ok":true,"text":"Apps see it as Secpar Camera"}}),
            error: String::new(),
            busy: false,
            refreshing: false,
            pairing: sample
                && std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p| p.contains("pair")),
            settings_open: sample
                && std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p| p.contains("settings")),
            account_open: false,
            link: String::new(),
            expires: Instant::now(),
            qr: None,
            revoke: None,
            removed_note: None,
            paired_open: sample && std::env::var_os("SECPAR_REVIEW_PAIRED_OPEN").is_some(),
            last_refresh: Instant::now() - Duration::from_secs(10),
            sample,
            wake_ready: None,
        }
    }
    /// Takes in the host's answers and refreshes its state every few seconds.
    fn pump(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.events.try_recv() {
            let refresh=matches!(&event,Event::Refresh(_));
            if refresh {self.refreshing=false;} else {self.busy=false;}
            match event {
                Event::State(Ok((state, config))) | Event::Refresh(Ok((state, config))) => {
                    self.state = Some(state);
                    self.friend_rows = config["friend_rows"].as_array().map(|rows| rows.iter().filter_map(|r| serde_json::from_value(r.clone()).ok()).collect()).unwrap_or_default();
                    self.settings = config;
                    self.error.clear();
                }
                Event::State(Err(e)) | Event::Refresh(Err(e)) => {
                    self.error = e;
                }
                Event::Friends(Ok(rows)) => self.friend_rows = rows,
                Event::Friends(Err(e)) => self.error = e,
                Event::Pair(Ok(link)) => {
                    match qrcode::QrCode::with_error_correction_level(
                        link.as_bytes(),
                        qrcode::EcLevel::M,
                    ) {
                        Ok(qr) => {
                            self.qr = Some(qr);
                            self.link = link;
                            self.expires = Instant::now() + Duration::from_secs(110);
                            self.error.clear();
                        }
                        Err(_) => self.error = "Could not render the pairing code".into(),
                    }
                }
                Event::Pair(Err(e)) | Event::Error(e) => self.error = e,
                Event::Removed(note) => self.removed_note = note,
                Event::Wake(ready) => self.wake_ready = Some(ready),
            }
        }
        if !self.busy && !self.refreshing && self.last_refresh.elapsed() > Duration::from_secs(5) {
            self.last_refresh = Instant::now();
            self.send(Command::Refresh);
        }
        ctx.request_repaint_after(Duration::from_secs(1));
    }
    pub fn open_settings(&mut self) {self.settings_open=true;}
    /// Keeps the host's state fresh while the window is hidden, for the tray.
    pub fn tick(&mut self, ctx: &egui::Context) {self.pump(ctx);}
    /// Who is connected to this computer now: (id, label). Friends by username; the owner's own
    /// devices by the owner's username and the device.
    pub fn viewers(&self, owner: Option<&str>) -> Vec<(String, String)> {
        let Some(state) = &self.state else { return Vec::new() };
        state.friends.iter().map(|f| (f.id.clone(), format!("{} (friend)", f.name)))
            .chain(state.devices.iter().filter(|d| d.connected).map(|d| (d.id.clone(), match owner {
                Some(owner) => format!("{owner} on {}", d.name),
                None => d.name.clone(),
            })))
            .collect()
    }
    /// Ends that friend's or device's session on this computer.
    pub fn disconnect(&mut self, id: String) {self.send(Command::Disconnect(id));}
    fn send(&mut self, command: Command) {
        if self.sample {
            return;
        }
        let refresh=matches!(&command,Command::Refresh);
        if self.tx.try_send(command).is_ok() {
            if refresh {self.refreshing=true;} else {self.busy=true;}
        }
    }
    /// Remove, confirmed in the row itself: its button turns into Cancel and a red Remove, so
    /// nothing opens anywhere else.
    fn remove_buttons(&mut self, ui: &mut egui::Ui, device: &Device) {
        if self.revoke.as_ref().is_some_and(|d| d.id == device.id) {
            if ui.add_enabled(!self.busy, design::danger_pill("Remove")).clicked() {
                self.revoke = None;
                self.removed_note = None;
                self.send(Command::Revoke(device.id.clone(), device.name.clone()));
            }
            if ui.button("Cancel").clicked() { self.revoke = None; }
        } else if ui.add_enabled(!self.busy, egui::Button::new("Remove")).clicked() {
            self.revoke = Some(device.clone());
        }
    }
    /// Under the row being removed: what Remove does.
    fn remove_hint(&self, ui: &mut egui::Ui, device: &Device) {
        if self.revoke.as_ref().is_some_and(|d| d.id == device.id) {
            ui.label(egui::RichText::new(format!("Remove {}? If it's one of your own devices, it's signed out of your account too, so it can't pair again.", device.name)).size(12.).color(design::MUTED));
        }
    }
    /// At the top of the list it was removed from: when the account could not sign it out too.
    fn removed_note_ui(&mut self, ui: &mut egui::Ui) {
        let Some(note) = self.removed_note.clone() else { return };
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(egui::RichText::new(note).size(12.).color(design::WARN)).wrap());
            if ui.button("OK").clicked() { self.removed_note = None; }
        });
    }
    /// Settings content shares the parent's scroll area and has no back navigation.
    pub fn inline_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, account: &mut crate::account::Panel) {
        self.ui_inner(ui, ctx, account, true);
    }
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, account: &mut crate::account::Panel) -> bool {
        self.ui_inner(ui, ctx, account, false)
    }
    fn ui_inner(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        account: &mut crate::account::Panel,
        inline: bool,
    ) -> bool {
        let mut back=false;
        self.pump(ctx);
        if account.user.is_some() {
            self.pairing=false;
            self.link.clear();
            self.qr=None;
        }
        ctx.request_repaint_after(Duration::from_secs(1));
        if inline {
            // Settings, This computer: what it is and whether it hosts, as rows.
            ui.spacing_mut().item_spacing.y = 8.;
            // This computer as a card: its name large, ringed in mint while it hosts. Whether it
            // hosts is the header badge's job, so only a problem is spelled out here.
            let name = self.state.as_ref().map(|s| s.name.clone()).unwrap_or_else(|| "This computer".into());
            let problem = match &self.state {
                Some(state) if state.locked => Some("Locked until you sign in on this PC"),
                Some(_) => None,
                None if cfg!(windows) => Some("Hosting service unavailable"),
                None => Some("Not hosting"),
            };
            let frame = design::surface().inner_margin(egui::Margin { left: 18, right: 14, top: 14, bottom: 14 });
            let frame = if problem.is_none() { frame.stroke(egui::Stroke::new(2_f32, design::ACCENT)) } else { frame };
            frame.show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.;
                        ui.add(egui::Label::new(egui::RichText::new(&name).font(design::display(28.))).truncate());
                        ui.label(egui::RichText::new(problem.unwrap_or("Ready for you and your friends")).size(12.).color(if problem.is_some() { design::WARN } else { design::MUTED }));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(design::pill("Manage account", false).min_size(egui::vec2(0., design::CONTROL))).clicked() { self.account_open = true; }
                    });
                });
            });
        } else {
        ui.horizontal(|ui| {
            back=design::back_button(ui);
            ui.heading(if self.settings_open {"Host settings"}else{"Paired devices"});
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center),|ui| {
                ui.menu_button("Manage",|ui| {
                    if ui.button(if self.settings_open {"Paired devices"}else{"Host settings"}).clicked(){self.settings_open=!self.settings_open;ui.close();}
                    if ui.button("Account").clicked(){self.account_open=true;ui.close();}
                });
            });
        });
        }
        ui.add_space(if self.settings_open { 0. } else { 8. });
        if !inline && !self.settings_open {
            design::surface().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    design::dot(
                        ui,
                        if self.state.is_some() {
                            design::ACCENT
                        } else {
                            design::MUTED
                        },
                    );
                    ui.label(
                        egui::RichText::new(
                            self.state
                                .as_ref()
                                .map(|s| s.name.as_str())
                                .unwrap_or("This computer"),
                        )
                        .strong(),
                    );
                    if account.user.is_none() {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add_enabled(
                                    self.state.is_some() && !self.busy,
                                    design::primary("Pair a device"),
                                )
                                .clicked()
                            {
                                self.pairing = true;
                                self.link.clear();
                                self.qr = None;
                                self.send(Command::Pair);
                            }
                        });
                    }
                });
                if let Some(state) = &self.state {
                    ui.label(
                        egui::RichText::new(if state.locked {
                            "Locked"
                        } else {
                            "Ready for paired devices"
                        })
                        .color(design::MUTED),
                    );
                } else if cfg!(windows) {
                    ui.label("Hosting service unavailable. Reinstall Secpar.");
                } else {
                    ui.label("Hosting on this platform is still in development.");
                }
            });
        }
        if !self.error.is_empty() {
            ui.colored_label(Color32::from_rgb(255, 170, 120), &self.error);
        }
        ui.add_space(if self.settings_open { 0. } else { 10. });
        let mut contents = |ui: &mut egui::Ui| {
            if inline || self.settings_open { self.settings_ui(ui); }
            if !inline && !self.settings_open { if let Some(state) = self.state.clone() {
                if state.devices.is_empty() {
                    ui.label(egui::RichText::new("No paired devices").color(design::MUTED));
                }
                for friend in &state.friends {
                    ui.horizontal(|ui| {
                        design::dot(ui, design::ACCENT);
                        ui.label(format!("{} (friend)", friend.name));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add_enabled(!self.busy, egui::Button::new("Disconnect")).clicked() {
                                self.send(Command::Disconnect(friend.id.clone()));
                            }
                        });
                    });
                }
                self.removed_note_ui(ui);
                for device in state.devices {
                    ui.horizontal(|ui| {
                        design::dot(
                            ui,
                            if device.connected {
                                design::ACCENT
                            } else {
                                design::MUTED
                            },
                        );
                        ui.label(&device.name);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            self.remove_buttons(ui, &device);
                            ui.label(
                                egui::RichText::new(if device.connected {
                                    "Connected"
                                } else {
                                    "Paired"
                                })
                                .size(12.)
                                .color(design::MUTED),
                            );
                        });
                    });
                    self.remove_hint(ui, &device);
                }
            } else { ui.label(egui::RichText::new("Hosting unavailable").color(design::MUTED)); }
            }
        };
        if inline { contents(ui); } else { design::scroll(ui, egui::ScrollArea::vertical(), contents); }
        if self.account_open {
            egui::Modal::new(egui::Id::new("hosting-account")).show(ctx, |ui| {
                ui.set_width(420_f32.min(ctx.content_rect().width() - 48.));
                account.host_ui(ui);
                ui.add_space(8.);
                if ui.button("Close").clicked() {
                    self.account_open = false;
                }
            });
        }
        if self.pairing {
            egui::Modal::new(egui::Id::new("host-pairing")).show(ctx, |ui| {
                // The heading and the modal's margins take about 150 points; at 640×400 the code still fits.
                let size = (ctx.content_rect().height() - 150.).clamp(140., 320.);
                ui.set_width((size + 196.).min(ctx.content_rect().width() - 48.));
                ui.horizontal(|ui| {
                    ui.heading("Pair a device");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Close").clicked() {
                            self.pairing = false;
                            self.link.clear();
                            self.qr = None;
                        }
                    });
                });
                ui.horizontal_top(|ui| {
                    ui.allocate_ui(egui::vec2(size, size), |ui| {
                        if let Some(qr) = &self.qr {
                            paint_qr(ui, qr);
                        } else {
                            let (rect, _) = ui
                                .allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
                            ui.painter().rect_filled(rect, 4., design::BG);
                            ui.painter().text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                if self.sample {
                                    "Pairing code hidden"
                                } else {
                                    "Creating code…"
                                },
                                egui::FontId::proportional(14.),
                                design::MUTED,
                            );
                        }
                    });
                    ui.vertical(|ui| {
                        ui.set_width(176.);
                        if ui
                            .add_enabled(
                                !self.link.is_empty(),
                                egui::Button::new(design::copy_label(ui, "pair-link", "Copy pairing link")),
                            )
                            .clicked()
                        {
                            design::copy(ctx, "pair-link", self.link.clone());
                        }
                        if ui
                            .add_enabled(!self.busy, egui::Button::new("New code"))
                            .clicked()
                        {
                            self.send(Command::Pair);
                        }
                        if !self.link.is_empty() {
                            ui.label(
                                egui::RichText::new(format!(
                                    "Refreshes in {}s",
                                    self.expires
                                        .saturating_duration_since(Instant::now())
                                        .as_secs()
                                ))
                                .size(12.)
                                .color(design::MUTED),
                            );
                        }
                    });
                });
                if !self.error.is_empty() {
                    ui.label(&self.error);
                }
            });
            if !self.link.is_empty() && Instant::now() >= self.expires && !self.busy {
                self.send(Command::Pair);
            }
        }
        back
    }
    /// Linux hosting settings: the encoder, what paired devices may do, and whether a gamepad can
    /// be offered. The screen is picked in the system's sharing prompt, so there is no display row.
    fn linux_settings_ui(&mut self, ui: &mut egui::Ui) {
        let config = self.settings["config"].clone();
        let pad_ok = self.settings["pad"]["ok"].as_bool().unwrap_or(false);
        let pad_text = self.settings["pad"]["text"].as_str().unwrap_or("Gamepad status unknown").to_string();
        ui.add_enabled_ui(self.state.is_some() && !self.busy, |ui| {
            ui.spacing_mut().item_spacing.y = 8.;
            design::group(ui, "Picture", |ui| {
                self.quality_ui(ui, &config);
                self.encoder_ui(ui, &config);
                self.setting_toggle(ui, &config, "pointer_in_picture", "Show host cursor", "");
                ui.label(egui::RichText::new("Changes apply to the next connection.").size(12.).color(design::MUTED));
            });
            design::group(ui, "Who can use it", |ui| {
                self.setting_toggle(ui, &config, "allow_files", "Receive and browse files", "Allow paired devices to send files to this computer and to browse it.");
                if config["allow_files"].as_bool() == Some(true) && config.get("allow_file_edits").is_some() {
                    self.setting_toggle(ui, &config, "allow_file_edits", "Change files", "Your own devices can make folders, rename, move and delete files here. Friends never can.");
                }
                self.setting_toggle(ui, &config, "allow_clip", "Share clipboard", "Allow clipboard exchange with paired devices.");
                self.setting_toggle(ui, &config, "previews", "Show desktop preview thumbnail", "Your other devices and your friends see a small still of this screen. Off keeps it private.");
                self.setting_toggle(ui, &config, "allow_mic", "Microphones from devices", "Connected devices can send their microphone here. Apps see it as Secpar Microphone. Friends also need your permission.");
                if config["allow_mic"].as_bool() == Some(true) && self.settings["mic"]["ok"].as_bool() == Some(false) {
                    ui.label(egui::RichText::new(self.settings["mic"]["text"].as_str().unwrap_or("")).size(12.).color(design::MUTED));
                }
                if config.get("allow_cam").is_some() {
                    self.setting_toggle(ui, &config, "allow_cam", "Cameras from devices", "Your own devices can send their camera here. Apps see it as Secpar Camera.");
                    if config["allow_cam"].as_bool() == Some(true) && self.settings["cam"]["ok"].as_bool() == Some(false) {
                        ui.label(egui::RichText::new(self.settings["cam"]["text"].as_str().unwrap_or("")).size(12.).color(design::MUTED));
                    }
                }

                if !pad_ok {ui.horizontal(|ui| {
                    design::dot(ui,design::MUTED);
                    ui.label(egui::RichText::new(pad_text).size(12.).color(design::MUTED));
                    if self.settings["pad"]["setup"].as_bool() == Some(true) {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add(egui::Button::new("Set up controllers").min_size(egui::vec2(0., design::CONTROL)))
                                .on_hover_text("Asks for the administrator password once, then lets Secpar create virtual controllers.")
                                .clicked() { self.send(Command::SetupControllers); }
                        });
                    }
                });}
            });
            design::group(ui, "Startup", |ui| {
                self.setting_toggle(ui, &config, "autostart", "Start in tray", "Open Secpar in the tray when you sign in, so this computer can be reached.");
                #[cfg(target_os = "linux")]
                let ready = *self.wake_ready.get_or_insert_with(wake_ready);
                #[cfg(not(target_os = "linux"))]
                let ready = self.wake_ready.unwrap_or(true);
                design::row(ui, "Wake on LAN", |ui| {
                    if ready {
                        ui.label(egui::RichText::new("On").color(design::MUTED));
                    } else if ui.add(egui::Button::new("Set up").min_size(egui::vec2(0., design::CONTROL)))
                        .on_hover_text("Lets your other devices wake this computer from sleep over a network cable. Asks for the administrator password once.")
                        .clicked() { self.send(Command::SetupWake); }
                });
            });
        });
    }
    /// The most a connecting device may ask for. Both hosts apply it to their own stream engine.
    fn quality_ui(&mut self, ui: &mut egui::Ui, config: &Value) {
        let width = design::value_width(ui);
        let mut quality = config["max_quality"].as_str().unwrap_or("auto").to_string();
        let old = quality.clone();
        let choices = [("auto", "No limit"), ("battery", "1280 × 720 · 60 fps"), ("smooth", "1920 × 1080 · 60 fps"), ("sharp", "2560 × 1440 · 60 fps"), ("2160p60", "3840 × 2160 · 60 fps")];
        // Pills, as in the mock. A value set elsewhere that is not one of these shows none chosen.
        let short = ["No limit", "720p", "1080p", "1440p", "4K"];
        let chosen = choices.iter().position(|(value, _)| *value == quality).unwrap_or(usize::MAX);
        let _ = width;
        if let Some(i) = design::pills_row(ui, "Quality limit", &short, chosen) { quality = choices[i].0.into(); }
        if quality != old { self.send(Command::Patch(json!({"max_quality": quality}))); }
    }
    /// Computers › Paired devices: who may use this computer and who is on it now. Each row is the
    /// name, its state, then its buttons on the same line.
    fn device_row(ui: &mut egui::Ui, name: &str, state: &str, on: bool, buttons: &mut dyn FnMut(&mut egui::Ui)) {
        ui.horizontal(|ui| {
            ui.set_min_height(design::CONTROL);
            design::dot(ui, if on { design::ACCENT } else { design::MUTED });
            ui.add(egui::Label::new(name).truncate());
            ui.label(egui::RichText::new(state).size(12.).color(design::MUTED));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 10.;
                buttons(ui)
            });
        });
    }

    /// Who is on this computer now, one row per person: the owner's devices are named together,
    /// and a friend counts once however many of their devices are on. Each row carries its
    /// sessions as (id, device name), so each device can be ended on its own.
    fn connected_rows(&self, owner: Option<&str>) -> Vec<(String, String, Vec<(String, String)>)> {
        let Some(state) = self.state.as_ref() else { return vec![] };
        let mut rows: Vec<(String, String, Vec<(String, String)>)> = state.friends.iter()
            .map(|f| (f.name.clone(), "Friend".into(), vec![(f.id.clone(), f.name.clone())])).collect();
        let own: Vec<&Device> = state.devices.iter().filter(|d| d.connected).collect();
        if !own.is_empty() {
            let names = own.iter().map(|d| d.name.as_str()).collect::<Vec<_>>().join(", ");
            let ids = own.iter().map(|d| (d.id.clone(), d.name.clone())).collect();
            rows.push(match owner {
                Some(owner) => (owner.into(), names, ids),
                None => (names, if own.len() > 1 { "Your devices".into() } else { "Your device".into() }, ids),
            });
        }
        rows
    }

    pub fn connected_count(&mut self, ctx: &egui::Context, owner: Option<&str>) -> usize {
        self.pump(ctx);
        self.connected_rows(owner).len()
    }

    /// The hosting service answered: this computer can be reached.
    pub fn available(&self) -> bool { self.state.is_some() }

    pub fn paired_count(&self) -> usize {
        self.state.as_ref().map_or(0, |s| s.devices.len())
    }

    pub fn connected_list_ui(&mut self, ui: &mut egui::Ui, owner: Option<&str>) {
        let rows = self.connected_rows(owner);
        if rows.is_empty() {
            ui.label(egui::RichText::new("No one is connected").color(design::MUTED));
        }
        for (who, detail, devices) in rows {
            let mut ends: Vec<String> = Vec::new();
            if devices.len() > 1 {
                // One person on several devices: the names stay one comma list, each name its own
                // Disconnect (the owner's ask, 2026-12-14), and Disconnect all ends every one.
                let mut all = false;
                ui.horizontal(|ui| {
                    ui.set_min_height(design::CONTROL);
                    design::dot(ui, design::ACCENT);
                    ui.add(egui::Label::new(&who).truncate());
                    ui.spacing_mut().item_spacing.x = 4.;
                    let last = devices.len() - 1;
                    for (i, (id, name)) in devices.iter().enumerate() {
                        if design::close_chip(ui, name, &format!("Disconnect {name}"), !self.busy).clicked() {
                            ends.push(id.clone());
                        }
                        if i < last { ui.label(egui::RichText::new(",").color(design::MUTED)); }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        all = ui.add_enabled(!self.busy, egui::Button::new("Disconnect all")).clicked();
                    });
                });
                if all { ends = devices.iter().map(|(id, _)| id.clone()).collect(); }
            } else {
                let mut disconnect = false;
                Self::device_row(ui, &who, &detail, true, &mut |ui| {
                    disconnect = ui.add_enabled(!self.busy, egui::Button::new("Disconnect")).clicked();
                });
                if disconnect { ends = devices.iter().map(|(id, _)| id.clone()).collect(); }
            }
            if !ends.is_empty() { self.send(Command::DisconnectAll(ends)); }
        }
    }

    pub fn paired_list_ui(&mut self, ui: &mut egui::Ui, signed_out: bool) {
        match self.state.clone() {
            Some(state) => {
                if state.devices.is_empty() {
                    ui.label(egui::RichText::new("No paired devices").color(design::MUTED));
                }
                self.removed_note_ui(ui);
                for device in state.devices {
                    Self::device_row(ui, &device.name, if device.connected { "Connected" } else { "Paired" }, device.connected, &mut |ui| {
                        self.remove_buttons(ui, &device);
                    });
                    self.remove_hint(ui, &device);
                }
            }
            None => { ui.label(egui::RichText::new("Hosting unavailable").color(design::MUTED)); }
        }
        if signed_out {
            let mut pair = false;
            Self::device_row(ui, "New device", "", false, &mut |ui| {
                pair = ui.add_enabled(self.state.is_some() && !self.busy, egui::Button::new("Pair a device")).clicked();
            });
            if pair { self.pairing = true; self.link.clear(); self.qr = None; self.send(Command::Pair); }
        }
    }
    /// Layout review: start with the paired devices open.
    pub fn review_paired_open(&self) -> bool { self.paired_open }
    /// Review only: open "Connected to this computer", with two of the owner's devices on.
    pub fn review_connected_open(&self) -> bool { self.sample && std::env::var_os("SECPAR_REVIEW_CONNECTED_OPEN").is_some() }
    fn encoder_ui(&mut self, ui:&mut egui::Ui, config:&Value) {
        let choices=self.settings["encoders"].as_array().cloned().unwrap_or_default();
        if choices.is_empty() {return;}
        let mut backend=config["encoder"]["backend"].as_str().unwrap_or("auto").to_string();
        let mut preset=config["encoder"]["preset"].as_str().unwrap_or("fast").to_string();
        let old=(backend.clone(),preset.clone());
        let width=design::value_width(ui);
        let selected=if backend=="auto" {"Automatic"} else {
            choices.iter().find(|c|c["id"].as_str()==Some(&backend)).and_then(|c|c["name"].as_str()).unwrap_or("Encoder unavailable")
        };
        design::row(ui,"Encoder",|ui| {
            egui::ComboBox::from_id_salt("host-encoder").icon(design::chevron).width(design::fit(ui,width,&(selected).to_string())).selected_text(selected).show_ui(ui,|ui| {
                ui.selectable_value(&mut backend,"auto".into(),"Automatic");
                for choice in &choices {
                    let id=choice["id"].as_str().unwrap_or("");
                    let name=choice["name"].as_str().unwrap_or(id);
                    let enabled=choice["available"].as_bool().unwrap_or(false);
                    let response=ui.add_enabled(enabled,egui::Button::new(name).selected(backend==id));
                    if response.clicked() {backend=id.into();}
                    if let Some(reason) = choice["reason"].as_str().filter(|reason| !reason.is_empty()) {
                        response.on_hover_text(reason);
                    }
                }
            }).response.on_hover_text("Applies to the next connection.");
        });
        let effective=if backend=="auto" {choices.iter().find(|c|c["available"].as_bool()==Some(true)).and_then(|c|c["id"].as_str()).unwrap_or("")}else{&backend};
        if cfg!(windows) && effective=="nvenc" {
            // NVIDIA's own encoder offers its whole preset range.
            let current=match preset.as_str(){"balanced"=>"p4".to_string(),"quality"=>"p7".to_string(),"fast"=>"p1".to_string(),p=>p.to_string()};
            let label=|id:&str| match id {"p1"=>"P1 · fastest".to_string(),"p7"=>"P7 · best quality".to_string(),p=>p.to_uppercase()};
            let ids=["p1","p2","p3","p4","p5","p6","p7"];
            let names=["P1","P2","P3","P4","P5","P6","P7"];
            let at=ids.iter().position(|id|*id==current).unwrap_or(usize::MAX);
            let _=label;
            if let Some(i)=design::pills_row(ui,"Encoder preset",&names,at) {preset=ids[i].to_string();}
        } else if effective!="media-foundation" {
            let labels=if effective.contains("qsv") {["Very fast","Medium","Slow"]}else{["Fastest","Balanced","Quality"]};
            let index=match preset.as_str(){"balanced"|"p3"|"p4"|"p5"=>1,"quality"|"p6"|"p7"=>2,_=>0};
            if let Some(i)=design::pills_row(ui,"Encoder preset",&labels,index) {preset=["fast","balanced","quality"][i].into();}
        }
        if old!=(backend.clone(),preset.clone()) {self.send(Command::Patch(json!({"encoder":{"backend":backend,"preset":preset}})));}
    }
    fn settings_ui(&mut self, ui: &mut egui::Ui) {
        if cfg!(target_os = "linux") && !review_windows_host() {
            return self.linux_settings_ui(ui);
        }
        let config = self.settings["config"].clone();
        ui.add_enabled_ui(self.state.is_some() && !self.busy, |ui| {
            ui.spacing_mut().item_spacing.y = 4.;
            ui.spacing_mut().item_spacing.y = 8.;
            design::group(ui, "Picture", |ui| {
                let width = design::value_width(ui);
                let mut display = config["display"].as_str().unwrap_or("").to_string();
                let old = display.clone();
                let selected = if display.is_empty() { "Primary display".to_string() } else {
                    self.settings["displays"].as_array().into_iter().flatten()
                        .find(|d| d["id"].as_str() == Some(&display))
                        .and_then(|d| d["name"].as_str()).unwrap_or("Display unavailable").to_string()
                };
                let displays = self.settings["displays"].clone();
                design::row(ui, "Display", |ui| {
                    egui::ComboBox::from_id_salt("host-display").icon(design::chevron).width(design::fit(ui,width,&(selected).to_string())).selected_text(selected).show_ui(ui, |ui| {
                        ui.selectable_value(&mut display, String::new(), "Primary display");
                        for d in displays.as_array().into_iter().flatten() {
                            if let (Some(id), Some(name)) = (d["id"].as_str(), d["name"].as_str()) {
                                ui.selectable_value(&mut display, id.into(), name);
                            }
                        }
                    });
                });
                if display != old { self.send(Command::Patch(json!({"display":display}))); }
                if self.settings["vdd"].as_bool() == Some(true) {
                    self.setting_toggle(ui, &config, "virtual_display", "Virtual display while streaming", "");
                    if config["virtual_display"].as_bool() == Some(true) {
                        let mut size = config["virtual_size"].as_str().unwrap_or("1920x1080").to_string();
                        let old = size.clone();
                        design::row(ui, "Virtual display size", |ui| {
                            egui::ComboBox::from_id_salt("virtual-size").icon(design::chevron).width(design::fit(ui,width,&(size.replace('x', " × ")).to_string())).selected_text(size.replace('x', " × ")).show_ui(ui, |ui| {
                                for (w, h) in [(1280, 720), (1366, 768), (1600, 900), (1920, 1080), (1920, 1200), (2560, 1440), (2560, 1600), (3840, 2160)] {
                                    ui.selectable_value(&mut size, format!("{w}x{h}"), format!("{w} × {h}"));
                                }
                            });
                        });
                        if size != old { self.send(Command::Patch(json!({"virtual_size": size}))); }
                    }
                }
                self.quality_ui(ui, &config);
                self.encoder_ui(ui, &config);
                self.cap_games_ui(ui, &config);
                ui.label(egui::RichText::new("Changes apply to the next connection.").size(12.).color(design::MUTED));
            });
            design::group(ui, "Who can use it", |ui| {
                self.setting_toggle(ui,&config,"allow_files","Receive files","Allow paired devices to send files to this computer.");
                if config["allow_files"].as_bool() == Some(true) && config.get("allow_file_edits").is_some() {
                    self.setting_toggle(ui,&config,"allow_file_edits","Change files","Your own devices can make folders, rename, move and delete files here. Friends never can.");
                }
                self.setting_toggle(ui,&config,"allow_clip","Share clipboard","Allow clipboard exchange with paired devices.");
                self.setting_toggle(ui,&config,"previews","Show desktop preview thumbnail","Your other devices and your friends see a small still of this screen. Off keeps it private.");
                // An older host service has no such setting: the row stays hidden.
                if config.get("allow_mic").is_some() {
                    self.setting_toggle(ui,&config,"allow_mic","Microphones from devices","Connected devices can send their microphone here. Apps see it as Secpar Microphone. Friends also need your permission.");
                    if config["allow_mic"].as_bool() == Some(true) && self.settings["mic"]["ok"].as_bool() == Some(false) {
                        ui.label(egui::RichText::new(self.settings["mic"]["text"].as_str().unwrap_or("")).size(12.).color(design::MUTED));
                    }
                }
                if config.get("allow_cam").is_some() {
                    self.setting_toggle(ui,&config,"allow_cam","Cameras from devices","Your own devices can send their camera here. Apps see it as Secpar Camera.");
                    if config["allow_cam"].as_bool() == Some(true) && self.settings["cam"]["ok"].as_bool() == Some(false) {
                        ui.label(egui::RichText::new(self.settings["cam"]["text"].as_str().unwrap_or("")).size(12.).color(design::MUTED));
                    }
                }
                if let Some(ok @ false) = self.settings["pad"]["ok"].as_bool() {
                    let setup = self.settings["pad"]["setup"].as_bool() == Some(true);
                    ui.horizontal(|ui| {
                        design::dot(ui, if ok { design::ACCENT } else { design::MUTED });
                        ui.label(egui::RichText::new(self.settings["pad"]["text"].as_str().unwrap_or("")).size(12.).color(design::MUTED));
                        if setup {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.add_enabled(!self.busy, egui::Button::new("Set up controllers").min_size(egui::vec2(0., design::CONTROL)))
                                    .on_hover_text("Asks for the administrator password once, then lets Secpar create virtual controllers.")
                                    .clicked()
                                {
                                    self.send(Command::SetupControllers);
                                }
                            });
                        }
                    });
                }
            });
            design::group(ui, "Connections and startup", |ui| {
                self.setting_toggle(ui,&config,"anywhere","Router ports","Use UPnP to request a router port for direct remote connections. Relay connections are separate.");
                self.setting_toggle(ui,&config,"autostart","Start in tray","Open Secpar in the system tray when you sign in. The hosting service runs independently.");
            });
        });
    }
    /// A game that keeps an NVIDIA card fully busy makes every stream frame wait behind it (the
    /// host's win::framecap). Windows hosts with NVIDIA's encoder only; an older host service has
    /// no such setting and the row stays hidden.
    fn cap_games_ui(&mut self, ui: &mut egui::Ui, config: &Value) {
        let nvidia = self.settings["encoders"].as_array().into_iter().flatten()
            .any(|c| c["id"].as_str() == Some("nvenc") && c["available"].as_bool() == Some(true));
        if !(cfg!(windows) || review_windows_host()) || !nvidia || config.get("cap_games").is_none() {
            return;
        }
        self.setting_toggle(ui, config, "cap_games", "Cap games while streaming", "");
        if config["cap_games"].as_bool() == Some(true) {
            ui.label(egui::RichText::new("While a device watches, games run at the stream's frame rate, here too, so the stream stays smooth.").size(12.).color(design::MUTED));
        }
    }
    fn setting_toggle(
        &mut self,
        ui: &mut egui::Ui,
        config: &Value,
        key: &str,
        label: &str,
        help: &str,
    ) {
        let mut value = config[key].as_bool().unwrap_or(false);
        let changed = design::row(ui, label, |ui| design::switch(ui, &mut value, label));
        if changed {
            self.send(Command::Patch(json!({ key: value })));
        }
        let _ = help;
    }
}
/// Layout review on Linux: the Windows host's settings (SECPAR_REVIEW_WINDOWS_HOST).
fn review_windows_host() -> bool {
    cfg!(feature = "ui-review") && std::env::var_os("SECPAR_REVIEW_WINDOWS_HOST").is_some()
}
pub(crate) fn paint_qr(ui: &mut egui::Ui, qr: &qrcode::QrCode) {
    // Integer-sized modules and a four-module quiet zone; never interpolate a QR.
    let modules = qr.width() + 8;
    let scale = (ui.available_width() / modules as f32).floor().max(1.);
    let size = modules as f32 * scale;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    ui.painter().rect_filled(rect, 0., Color32::WHITE);
    for y in 0..qr.width() {
        for x in 0..qr.width() {
            if qr[(x, y)] == qrcode::Color::Dark {
                let min = rect.min + egui::vec2((x + 4) as f32 * scale, (y + 4) as f32 * scale);
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(min, egui::vec2(scale, scale)),
                    0.,
                    Color32::BLACK,
                );
            }
        }
    }
}
async fn snapshot() -> Result<(State, Value), String> {
    let state = serde_json::from_value(local_host::call("get_state", Value::Null).await?)
        .map_err(|_| "Invalid hosting state")?;
    let mut config = local_host::call("get_config", Value::Null).await?;
    // Friends come from the account. A PC that is not linked, or is offline, simply has none to show.
    if let Ok(rows) = local_host::call("host_friends", Value::Null).await {
        config["friend_rows"] = rows;
    }
    Ok((state, config))
}
async fn patch_config(patch: Value) -> Result<(), String> {
    let mut current = local_host::call("get_config", Value::Null).await?;
    let config = current["config"]
        .as_object_mut()
        .ok_or("Invalid hosting settings")?;
    for (key, value) in patch.as_object().ok_or("Invalid settings change")? {
        config.insert(key.clone(), value.clone());
    }
    local_host::call("set_config", json!({"config":config})).await?;
    Ok(())
}

/// Root part of the controller setup. The same rule the Arch package installs, so the person at the
/// seat may create Xbox 360 (uinput) and DualShock 4/DualSense (uhid) devices; both modules load at
/// boot and now.
#[cfg(any(target_os = "linux", test))]
const CONTROLLER_SETUP: &str = r#"set -e
mkdir -p /etc/udev/rules.d /etc/modules-load.d
printf '%s
' 'KERNEL=="uinput", SUBSYSTEM=="misc", TAG+="uaccess", OPTIONS+="static_node=uinput"' 'KERNEL=="uhid", SUBSYSTEM=="misc", TAG+="uaccess", OPTIONS+="static_node=uhid"' > /etc/udev/rules.d/60-secpar-controllers.rules
printf 'uinput
uhid
' > /etc/modules-load.d/secpar-controllers.conf
modprobe uinput
modprobe uhid
udevadm control --reload
udevadm trigger --action=change --sysname-match=uinput --sysname-match=uhid
udevadm settle --timeout=5 || true"#;

/// Runs [CONTROLLER_SETUP] as root through pkexec: the desktop's own password prompt, nothing else.
#[cfg(target_os = "linux")]
fn setup_controllers() -> Result<(), String> {
    let pkexec = ["/usr/bin/pkexec", "/bin/pkexec"].into_iter().find(|p| std::path::Path::new(p).exists())
        .ok_or("This system has no pkexec. Install polkit, or see docs/linux.md for the commands.")?;
    let status = std::process::Command::new(pkexec).args(["/bin/sh", "-c", CONTROLLER_SETUP]).status()
        .map_err(|_| "Could not ask for the administrator password")?;
    match status.code() {
        Some(0) => Ok(()),
        Some(126) | Some(127) => Err("Controller setup was cancelled".into()),
        _ => Err("Controller setup failed".into()),
    }
}
#[cfg(not(target_os = "linux"))]
fn setup_controllers() -> Result<(), String> {
    Err("Controller setup is only needed on Linux".into())
}

/// Wake on LAN, kept across restarts: a udev rule turns on magic-packet wake for wired cards (ethtool)
/// as they appear, and NetworkManager is told to keep it. The same files the Arch package installs.
/// Wi-Fi is left alone: with Wi-Fi wake on, the X250 (Intel 7265) froze going into deep sleep and
/// needed a hard restart, where three sleeps earlier in the same boot had resumed normally.
#[cfg(any(target_os = "linux", test))]
const WAKE_RULE: &str = r#"ACTION=="add", SUBSYSTEM=="net", KERNEL=="e*", RUN+="/bin/sh -c 'command -v ethtool >/dev/null && ethtool -s %k wol g || true'""#;
#[cfg(any(target_os = "linux", test))]
const WAKE_NM: &str = "[connection-secpar-wake]\nethernet.wake-on-lan=magic";
/// Root part of the Wake on LAN setup: the files above, then the same settings on the cards now.
#[cfg(any(target_os = "linux", test))]
fn wake_setup_script() -> String {
    format!(r#"set -e
mkdir -p /etc/udev/rules.d
cat > /etc/udev/rules.d/60-secpar-wake.rules <<'SECPAR'
{WAKE_RULE}
SECPAR
if [ -d /etc/NetworkManager ]; then
mkdir -p /etc/NetworkManager/conf.d
printf '{WAKE_NM}\n' > /etc/NetworkManager/conf.d/60-secpar-wake.conf
nmcli general reload conf >/dev/null 2>&1 || true
fi
for p in /sys/class/ieee80211/*; do [ -e "$p" ] && iw phy "${{p##*/}}" wowlan disable >/dev/null 2>&1 || true; done
for n in /sys/class/net/e*; do [ -e "$n/device" ] && ethtool -s "${{n##*/}}" wol g >/dev/null 2>&1 || true; done"#)
}

/// Runs [wake_setup_script] as root through pkexec, like the controller setup. It also turns Wi-Fi
/// wake back off, which r57's setup had turned on.
#[cfg(target_os = "linux")]
fn setup_wake() -> Result<(), String> {
    let pkexec = ["/usr/bin/pkexec", "/bin/pkexec"].into_iter().find(|p| std::path::Path::new(p).exists())
        .ok_or("This system has no pkexec. Install polkit, or see docs/linux.md for the commands.")?;
    let status = std::process::Command::new(pkexec).args(["/bin/sh", "-c", &wake_setup_script()]).status()
        .map_err(|_| "Could not ask for the administrator password")?;
    match status.code() {
        Some(0) => Ok(()),
        Some(126) | Some(127) => Err("Wake on LAN setup was cancelled".into()),
        _ => Err("Wake on LAN setup failed".into()),
    }
}
#[cfg(not(target_os = "linux"))]
fn setup_wake() -> Result<(), String> {
    Err("Wake on LAN setup is only needed on Linux".into())
}

/// Whether Secpar's current wake rule is installed (wired cards can't be read without root, so the
/// rule stands for them). An r57 rule, which also turned on Wi-Fi wake, counts as not set up, so
/// Set up replaces it.
#[cfg(target_os = "linux")]
fn wake_ready() -> bool {
    ["/etc/udev/rules.d/60-secpar-wake.rules", "/usr/lib/udev/rules.d/60-secpar-wake.rules"].iter()
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .any(|rule| !rule.contains("wowlan"))
}
#[cfg(not(target_os = "linux"))]
fn wake_ready() -> bool { true }

/// What to tell the owner after Remove, from the host's answer. Nothing when the account signed
/// the device out, or for a device paired by code. Otherwise it is only gone from this computer: still
/// signed in to the account, it may pair itself again.
fn removal_note(name: &str, answer: &Value) -> Option<String> {
    if answer["owned"].as_bool() != Some(true) { return None; }
    if answer["signed_out"].as_u64().is_some_and(|n| n > 0) { return None; }
    let why = if answer.get("account_error").is_some() { "Your account couldn't be reached" } else { "Your account couldn't tell which signed-in app it is" };
    Some(format!("{why}, so {name} may still be signed in and pair again. To remove it for good, remove it under Settings > General > Linked devices, or sign out on {name}."))
}
#[cfg(test)]
mod removal_tests {
    use serde_json::json;
    #[test]
    fn remove_says_so_only_when_the_device_may_pair_again() {
        assert_eq!(super::removal_note("Phone", &json!({"owned": false})), None);
        assert_eq!(super::removal_note("Phone", &json!({"owned": true, "signed_out": 1})), None);
        let unknown = super::removal_note("Phone", &json!({"owned": true, "signed_out": 0})).unwrap();
        assert!(unknown.contains("couldn't tell") && unknown.contains("Linked devices"), "{unknown}");
        let offline = super::removal_note("Phone", &json!({"owned": true, "account_error": "offline"})).unwrap();
        assert!(offline.contains("couldn't be reached"), "{offline}");
        // An older host answers null: nothing to add.
        assert_eq!(super::removal_note("Phone", &serde_json::Value::Null), None);
    }
}
#[cfg(test)]
mod controller_setup_tests {
    #[test]
    fn setup_writes_the_package_rule_and_parses() {
        let package = include_str!("../packaging/archpkg.py");
        for rule in [
            r#"KERNEL=="uinput", SUBSYSTEM=="misc", TAG+="uaccess", OPTIONS+="static_node=uinput""#,
            r#"KERNEL=="uhid", SUBSYSTEM=="misc", TAG+="uaccess", OPTIONS+="static_node=uhid""#,
        ] {
            assert!(package.contains(rule) && super::CONTROLLER_SETUP.contains(rule), "{rule}");
        }
        for line in super::WAKE_RULE.lines() {
            assert!(package.contains(line), "the package must install the same wake rule: {line}");
        }
        for line in super::WAKE_NM.lines() {
            assert!(package.contains(line), "the package must install the same NetworkManager wake settings: {line}");
        }
        if std::path::Path::new("/bin/sh").exists() {
            let ok = std::process::Command::new("/bin/sh").args(["-n", "-c", &super::wake_setup_script()]).status().unwrap().success();
            assert!(ok, "the wake setup script must parse");
        }
        if std::path::Path::new("/bin/sh").exists() {
            let ok = std::process::Command::new("/bin/sh").args(["-n", "-c", super::CONTROLLER_SETUP]).status().unwrap().success();
            assert!(ok, "the setup script must parse");
        }
    }
}
