//! Secpar Setup: the window people see when they install or update Secpar on Windows, drawn in
//! the app's own look (custom title bar, Signal buttons, fields and progress). The NSIS installer
//! Tauri builds rides inside this exe and does the actual work, silently.
//!
//! Command-line installs (`/S`, `/P`, `/UPDATE`, `/NS`, `/D=…`; the service's silent updates
//! use `/S /UPDATE`) skip the window and run that installer with the same arguments.
#![windows_subsystem = "windows"]

use eframe::egui::{self, Color32, CornerRadius, RichText, Stroke};
use std::sync::{Arc, Mutex};

const PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload.bin"));
const VERSION: &str = env!("SECPAR_SETUP_VERSION");
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Secpar";

const ACCENT: Color32 = Color32::from_rgb(10, 255, 182);
const BG: Color32 = Color32::from_rgb(6, 8, 11);
const SURFACE: Color32 = Color32::from_rgb(15, 20, 27);
const RAISED: Color32 = Color32::from_rgb(22, 29, 39);
const ORANGE: Color32 = Color32::from_rgb(217, 84, 0);
const MUTED: Color32 = Color32::from_rgb(141, 152, 173);
const TEXT: Color32 = Color32::from_rgb(234, 240, 247);
const LINE: Color32 = Color32::from_rgb(35, 44, 57);
const BAD: Color32 = Color32::from_rgb(248, 113, 113);
const ON_ACCENT: Color32 = Color32::from_rgb(4, 17, 12);
const DISPLAY: &str = "display";
const BOLD: &str = "bold";
const CONTROL: f32 = 36.;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| is_installer_switch(a)) {
        std::process::exit(passthrough(&args));
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Secpar Setup")
            .with_inner_size([560., 400.])
            .with_resizable(false)
            .with_maximize_button(false)
            .with_decorations(false)
            .with_transparent(false)
            .with_icon(icon()),
        centered: true,
        ..Default::default()
    };
    let _ = eframe::run_native("Secpar Setup", options, Box::new(|cc| Ok(Box::new(Setup::new(cc)))));
}

fn is_installer_switch(arg: &str) -> bool {
    let upper = arg.to_ascii_uppercase();
    matches!(upper.as_str(), "/S" | "/P" | "/UPDATE" | "/NS" | "/R") || upper.starts_with("/D=") || upper.starts_with("/ARGS")
}

fn icon() -> egui::IconData {
    let image = image::load_from_memory(include_bytes!("../../assets/branding/secpar-icon.png")).map(|i| i.to_rgba8());
    match image {
        Ok(rgba) => egui::IconData { width: rgba.width(), height: rgba.height(), rgba: rgba.into_raw() },
        Err(_) => egui::IconData::default(),
    }
}

// ---------------------------------------------------------------------------------------------
// Running the NSIS installer

/// Writes the NSIS installer to a fresh folder in %TEMP% and returns its path.
fn unpack() -> Result<std::path::PathBuf, String> {
    if PAYLOAD.is_empty() {
        return Err("This copy of Secpar Setup has no installer inside it.".into());
    }
    let dir = std::env::temp_dir().join(format!("secpar-setup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("Could not prepare the installer: {e}"))?;
    let path = dir.join("Secpar-installer.exe");
    std::fs::write(&path, PAYLOAD).map_err(|e| format!("Could not prepare the installer: {e}"))?;
    Ok(path)
}

fn clean(path: &std::path::Path) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Silent and scripted installs: the same arguments straight to the NSIS installer.
fn passthrough(args: &[String]) -> i32 {
    let Ok(path) = unpack() else { return 2 };
    let code = match std::process::Command::new(&path).args(args).status() {
        Ok(status) => status.code().unwrap_or(1),
        // Not elevated: the installer needs admin, so ask Windows the usual way.
        Err(e) if e.raw_os_error() == Some(740) => run_elevated(&path, &args.join(" ")).unwrap_or(1) as i32,
        Err(_) => 1,
    };
    clean(&path);
    code
}

fn wide(text: &str) -> Vec<u16> { text.encode_utf16().chain(Some(0)).collect() }

/// Runs `path` as administrator (Windows asks first) and waits. Returns its exit code.
fn run_elevated(path: &std::path::Path, params: &str) -> Result<u32, String> {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    let verb = wide("runas");
    let file = wide(&path.to_string_lossy());
    let params = wide(params);
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = params.as_ptr();
    info.nShow = 0;
    unsafe {
        if ShellExecuteExW(&mut info) == 0 {
            return Err(if GetLastError() == 1223 {
                "Windows didn't get permission to install. Select Try again to ask again.".into()
            } else {
                "Windows could not start the installer.".into()
            });
        }
        if info.hProcess.is_null() {
            return Err("Windows could not start the installer.".into());
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1u32;
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
        Ok(code)
    }
}

fn registry(name: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    let key = wide(UNINSTALL_KEY);
    let value = wide(name);
    let mut buffer = vec![0u16; 1024];
    let mut size = (buffer.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buffer.as_mut_ptr().cast(), &mut size)
    };
    if status != 0 {
        return None;
    }
    let text = String::from_utf16_lossy(&buffer[..(size as usize / 2).saturating_sub(1)]);
    let text = text.trim().trim_matches('"').to_string();
    (!text.is_empty()).then_some(text)
}

fn default_folder() -> String {
    let base = std::env::var("ProgramW6432").or_else(|_| std::env::var("ProgramFiles")).unwrap_or_else(|_| r"C:\Program Files".into());
    format!(r"{base}\Secpar")
}

// ---------------------------------------------------------------------------------------------
// The window

#[derive(Clone, PartialEq)]
enum Step {
    Ready,
    Installing,
    Done,
    Failed(String),
}

struct Setup {
    step: Arc<Mutex<Step>>,
    /// The installed version and folder, when Secpar is already here.
    existing: Option<(String, String)>,
    folder: String,
    shortcut: bool,
    started: f64,
    wordmark: egui::TextureHandle,
}

impl Setup {
    fn new(cc: &eframe::CreationContext) -> Self {
        configure(&cc.egui_ctx);
        round_corners(cc);
        let wordmark = {
            let image = image::load_from_memory(include_bytes!("../../assets/branding/secpar-wordmark-light.png")).expect("wordmark").to_rgba8();
            let size = [image.width() as usize, image.height() as usize];
            cc.egui_ctx.load_texture("wordmark", egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw()), egui::TextureOptions::LINEAR)
        };
        let review = std::env::var("SECPAR_SETUP_PAGE").ok();
        let existing = match review.as_deref() {
            Some(page) if page.starts_with("update") => Some(("4.2.0-r68".to_string(), r"C:\Program Files\Secpar".to_string())),
            Some(_) => None,
            None => registry("DisplayVersion").zip(registry("InstallLocation")),
        };
        let step = match review.as_deref() {
            Some(p) if p.ends_with("installing") => Step::Installing,
            Some(p) if p.ends_with("done") => Step::Done,
            Some(p) if p.ends_with("failed") => Step::Failed("Windows didn't get permission to install. Select Try again to ask again.".into()),
            _ => Step::Ready,
        };
        Self { step: Arc::new(Mutex::new(step)), existing, folder: default_folder(), shortcut: true, started: 0., wordmark }
    }

    fn install(&mut self, ctx: &egui::Context) {
        *self.step.lock().unwrap() = Step::Installing;
        self.started = ctx.input(|i| i.time);
        let mut params = String::from("/S");
        if !self.shortcut {
            params.push_str(" /NS");
        }
        // NSIS reads /D= raw to the end of the line, unquoted, and only for a fresh install.
        if self.existing.is_none() && self.folder.trim() != default_folder() {
            params.push_str(&format!(" /D={}", self.folder.trim()));
        }
        let step = self.step.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = unpack().and_then(|path| {
                let code = run_elevated(&path, &params);
                clean(&path);
                code
            });
            *step.lock().unwrap() = match result {
                Ok(0) => Step::Done,
                Ok(code) => Step::Failed(format!("The installer stopped with code {code}. Nothing else was changed.")),
                Err(message) => Step::Failed(message),
            };
            ctx.request_repaint();
        });
    }

    fn open_secpar(&self) {
        let folder = registry("InstallLocation").unwrap_or_else(|| self.folder.clone());
        let _ = std::process::Command::new(std::path::Path::new(&folder).join("secpar-desktop.exe")).spawn();
    }
}

fn configure(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(DISPLAY.into(), Arc::new(egui::FontData::from_static(include_bytes!("../../assets/fonts/SpaceGrotesk-Bold.ttf"))));
    fonts.font_data.insert("inter".into(), Arc::new(egui::FontData::from_static(include_bytes!("../../assets/fonts/Inter-Medium.ttf"))));
    fonts.font_data.insert(BOLD.into(), Arc::new(egui::FontData::from_static(include_bytes!("../../assets/fonts/Inter-Bold.ttf"))));
    if let Some(body) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
        body.insert(0, "inter".into());
    }
    let body = fonts.families.get(&egui::FontFamily::Proportional).cloned().unwrap_or_default();
    for name in [DISPLAY, BOLD] {
        let mut family = vec![name.to_string()];
        family.extend(body.clone());
        fonts.families.insert(egui::FontFamily::Name(name.into()), family);
    }
    ctx.set_fonts(fonts);
    let mut style = (*ctx.style()).clone();
    style.visuals = egui::Visuals::dark();
    style.visuals.panel_fill = BG;
    style.visuals.selection.bg_fill = Color32::from_rgb(24, 90, 75);
    style.visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    style.visuals.text_cursor.stroke = Stroke::new(2.0_f32, ACCENT);
    style.visuals.widgets.noninteractive.fg_stroke.color = TEXT;
    style.visuals.widgets.inactive.fg_stroke.color = TEXT;
    style.visuals.widgets.hovered.fg_stroke.color = TEXT;
    style.visuals.widgets.active.fg_stroke.color = TEXT;
    style.text_styles.insert(egui::TextStyle::Body, egui::FontId::proportional(14.));
    ctx.set_style(style);
}

/// Windows 11 rounds the corners of a borderless window when asked.
fn round_corners(cc: &eframe::CreationContext) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    if let Ok(handle) = cc.window_handle() {
        if let RawWindowHandle::Win32(win) = handle.as_raw() {
            let preference: u32 = 2; // DWMWCP_ROUND
            unsafe {
                windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                    win.hwnd.get() as _, 33, (&preference as *const u32).cast(), 4,
                );
            }
        }
    }
}

fn display(size: f32) -> egui::FontId { egui::FontId::new(size, egui::FontFamily::Name(DISPLAY.into())) }
fn bold(size: f32) -> egui::FontId { egui::FontId::new(size, egui::FontFamily::Name(BOLD.into())) }

/// A Signal pill: mint for the main action, dark with a thin outline for the rest.
fn pill(ui: &mut egui::Ui, text: &str, primary: bool, enabled: bool) -> egui::Response {
    let font = bold(14.);
    let colour = if primary { ON_ACCENT } else { TEXT };
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text.into(), font, colour));
    let width = (galley.size().x + 44.).max(if primary { 132. } else { 96. });
    let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, CONTROL), sense);
    let hovered = enabled && response.hovered();
    let (fill, stroke) = match (primary, enabled) {
        (true, true) => (if hovered { ACCENT.lerp_to_gamma(Color32::WHITE, 0.2) } else { ACCENT }, Stroke::NONE),
        (true, false) => (Color32::from_rgb(40, 52, 60), Stroke::NONE),
        (false, _) => (if hovered { RAISED } else { SURFACE }, Stroke::new(1.0_f32, LINE)),
    };
    ui.painter().rect(rect, CornerRadius::same((CONTROL / 2.) as u8), fill, stroke, egui::StrokeKind::Inside);
    let text_colour = if enabled { colour } else { MUTED };
    ui.painter().galley(rect.center() - galley.size() / 2., galley, text_colour);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, text));
    if enabled { response.on_hover_cursor(egui::CursorIcon::PointingHand) } else { response }
}

/// The app's switch: a mint track when on.
fn switch(ui: &mut egui::Ui, on: &mut bool, label: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.), egui::Sense::click());
    if response.clicked() {
        *on = !*on;
    }
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(label.into(), egui::FontId::proportional(14.), TEXT));
    ui.painter().galley(egui::pos2(rect.left(), rect.center().y - galley.size().y / 2.), galley, TEXT);
    let track = egui::Rect::from_min_size(egui::pos2(rect.right() - 42., rect.center().y - 11.), egui::vec2(42., 22.));
    let t = ui.ctx().animate_bool(response.id, *on);
    ui.painter().rect_filled(track, 11, ACCENT.lerp_to_gamma(Color32::from_rgb(42, 51, 64), 1. - t));
    let knob = egui::pos2(egui::lerp(track.left() + 11.0..=track.right() - 11., t), track.center().y);
    ui.painter().circle_filled(knob, 8., if *on { ON_ACCENT } else { TEXT });
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The folder field: a raised, rounded box like the app's search and username fields.
fn field(ui: &mut egui::Ui, text: &mut String, width: f32, enabled: bool) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, CONTROL), egui::Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same((CONTROL / 2.) as u8), RAISED);
    let inner = rect.shrink2(egui::vec2(14., 0.));
    let edit = egui::TextEdit::singleline(text)
        .frame(false)
        .font(egui::FontId::proportional(14.))
        .text_color(if enabled { TEXT } else { MUTED })
        .vertical_align(egui::Align::Center)
        .interactive(enabled);
    let response = ui.put(inner, edit);
    let stroke = if response.has_focus() { Stroke::new(1.0_f32, ACCENT) } else { Stroke::new(1.0_f32, LINE) };
    ui.painter().rect(rect, CornerRadius::same((CONTROL / 2.) as u8), Color32::TRANSPARENT, stroke, egui::StrokeKind::Inside);
    response
}

/// Indeterminate progress: a mint run sliding along a dark track.
fn progress(ui: &mut egui::Ui, time: f64) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 6.), egui::Sense::hover());
    ui.painter().rect_filled(rect, 3, RAISED);
    let run = rect.width() * 0.32;
    let phase = ((time * 0.7) % 1.) as f32;
    let left = rect.left() - run + (rect.width() + run) * phase;
    let bar = egui::Rect::from_min_max(egui::pos2(left.max(rect.left()), rect.top()), egui::pos2((left + run).min(rect.right()), rect.bottom()));
    if bar.width() > 0. {
        ui.painter().rect_filled(bar, 3, ACCENT);
    }
    ui.ctx().request_repaint();
}

impl eframe::App for Setup {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] { BG.to_normalized_gamma_f32() }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let step = self.step.lock().unwrap().clone();
        let busy = step == Step::Installing;
        let updating = self.existing.is_some();
        egui::CentralPanel::default().frame(egui::Frame::new().fill(BG).stroke(Stroke::new(1.0_f32, LINE))).show(ctx, |ui| {
            // Title bar: the wordmark, then minimise and close, and the brand line under it.
            let bar = egui::Rect::from_min_size(ui.max_rect().min, egui::vec2(ui.max_rect().width(), 44.));
            let drag = ui.interact(bar, egui::Id::new("title-bar"), egui::Sense::click_and_drag());
            if drag.drag_started() {
                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
            let mark_height = 18.;
            let mark_width = mark_height * self.wordmark.size()[0] as f32 / self.wordmark.size()[1] as f32;
            let mark = egui::Rect::from_min_size(egui::pos2(bar.left() + 20., bar.center().y - mark_height / 2.), egui::vec2(mark_width, mark_height));
            ui.painter().image(self.wordmark.id(), mark, egui::Rect::from_min_max(egui::pos2(0., 0.), egui::pos2(1., 1.)), Color32::WHITE);
            ui.painter().text(egui::pos2(mark.right() + 10., bar.center().y), egui::Align2::LEFT_CENTER, "Setup", egui::FontId::proportional(13.), MUTED);
            for (index, glyph) in ["close", "minimise"].iter().enumerate() {
                let button = egui::Rect::from_min_size(egui::pos2(bar.right() - 46. * (index as f32 + 1.), bar.top()), egui::vec2(46., 44.));
                let enabled = !(busy && *glyph == "close");
                let response = ui.interact(button, egui::Id::new(glyph), if enabled { egui::Sense::click() } else { egui::Sense::hover() });
                if response.hovered() && enabled {
                    ui.painter().rect_filled(button, 0, if *glyph == "close" { Color32::from_rgb(196, 43, 28) } else { RAISED });
                }
                let c = button.center();
                let stroke = Stroke::new(1.2_f32, if enabled { TEXT } else { LINE });
                if *glyph == "close" {
                    ui.painter().line_segment([c + egui::vec2(-5., -5.), c + egui::vec2(5., 5.)], stroke);
                    ui.painter().line_segment([c + egui::vec2(-5., 5.), c + egui::vec2(5., -5.)], stroke);
                    if response.clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                } else {
                    ui.painter().line_segment([c + egui::vec2(-5., 0.), c + egui::vec2(5., 0.)], stroke);
                    if response.clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                    }
                }
            }
            let line = egui::Rect::from_min_size(egui::pos2(bar.left(), bar.bottom()), egui::vec2(bar.width(), 2.));
            ui.painter().rect_filled(line, 0, ACCENT);
            ui.painter().rect_filled(egui::Rect::from_min_max(egui::pos2(line.right() - 120., line.top()), line.max), 0, ORANGE);

            let body = egui::Rect::from_min_max(egui::pos2(bar.left() + 36., line.bottom() + 30.), ui.max_rect().max - egui::vec2(36., 28.));
            let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(body).layout(egui::Layout::top_down(egui::Align::Min)));
            ui.spacing_mut().item_spacing = egui::vec2(10., 10.);
            let (title, text): (&str, String) = match (&step, updating) {
                (Step::Ready, false) => ("Install Secpar", "Connect to your computers, or let your paired devices connect to this PC.".into()),
                (Step::Ready, true) if self.existing.as_ref().is_some_and(|e| e.0 == VERSION) => ("Reinstall Secpar", format!(
                    "Secpar {VERSION} is already on this PC. This installs it again. Your settings, pairings and friends stay as they are.")),
                (Step::Ready, true) => ("Update Secpar", format!(
                    "Secpar {} is on this PC. This updates it to {VERSION}. Your settings, pairings and friends stay as they are.",
                    self.existing.as_ref().map(|e| e.0.as_str()).unwrap_or(""))),
                (Step::Installing, false) => ("Installing Secpar", "This takes a few seconds. Windows asks for permission first.".into()),
                (Step::Installing, true) => ("Updating Secpar", "This takes a few seconds. Windows asks for permission first.".into()),
                (Step::Done, _) => ("Secpar is ready", format!("Secpar {VERSION} is installed. Open it to connect to your computers or set up hosting.")),
                (Step::Failed(message), _) => ("Setup didn't finish", message.clone()),
            };
            ui.label(RichText::new(title).font(display(30.)).color(TEXT));
            ui.add_space(2.);
            ui.add(egui::Label::new(RichText::new(text).size(14.).color(if matches!(step, Step::Failed(_)) { BAD } else { MUTED })).wrap());
            ui.add_space(18.);
            match &step {
                Step::Ready if !updating => {
                    ui.label(RichText::new("Install to").font(bold(13.)).color(MUTED));
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.;
                        let width = ui.available_width() - 104.;
                        field(ui, &mut self.folder, width, true);
                        ui.add_space(12.);
                        if pill(ui, "Browse", false, true).clicked() {
                            if let Some(folder) = rfd::FileDialog::new().set_directory(&self.folder).pick_folder() {
                                let mut chosen = folder.display().to_string();
                                if !chosen.to_ascii_lowercase().ends_with("secpar") {
                                    chosen = format!(r"{}\Secpar", chosen.trim_end_matches('\\'));
                                }
                                self.folder = chosen;
                            }
                        }
                    });
                    ui.add_space(6.);
                    switch(&mut ui, &mut self.shortcut, "Desktop shortcut");
                }
                Step::Ready => {
                    let folder = self.existing.as_ref().map(|e| e.1.clone()).unwrap_or_default();
                    ui.label(RichText::new("Installed in").font(bold(13.)).color(MUTED));
                    let mut shown = folder;
                    let width = ui.available_width();
                    field(&mut ui, &mut shown, width, false);
                }
                Step::Installing => progress(&mut ui, ctx.input(|i| i.time) - self.started),
                _ => {}
            }
            // The actions, bottom right.
            let actions = egui::Rect::from_min_max(egui::pos2(body.left(), body.bottom() - CONTROL), body.max);
            let mut row = ui.new_child(egui::UiBuilder::new().max_rect(actions).layout(egui::Layout::right_to_left(egui::Align::Center)));
            row.spacing_mut().item_spacing.x = 10.;
            match &step {
                Step::Ready | Step::Failed(_) => {
                    let same = self.existing.as_ref().is_some_and(|e| e.0 == VERSION);
                    let label = if same { "Reinstall" } else if updating { "Update" } else { "Install" };
                    let label = if matches!(step, Step::Failed(_)) { "Try again" } else { label };
                    if pill(&mut row, label, true, !self.folder.trim().is_empty()).clicked() && std::env::var_os("SECPAR_SETUP_PAGE").is_none() {
                        self.install(ctx);
                    }
                    if pill(&mut row, "Cancel", false, true).clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
                Step::Installing => {
                    pill(&mut row, if updating { "Updating…" } else { "Installing…" }, true, false);
                }
                Step::Done => {
                    if pill(&mut row, "Open Secpar", true, true).clicked() {
                        self.open_secpar();
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    if pill(&mut row, "Close", false, true).clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            }
        });
    }
}
