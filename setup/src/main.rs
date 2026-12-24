//! Secpar Setup: the window people see when they install, update or remove Secpar on Windows,
//! drawn in the app's own look (custom title bar, Signal buttons, fields and progress).
//!
//! The app's files ride at the end of this exe (payload.rs) and Setup puts them in place itself
//! (install.rs). Installed, the same program without the files is `uninstall.exe`.
//!
//! Command-line installs keep the NSIS switches the updater and scripts use: `/S` (silent),
//! `/UPDATE` (keep shortcuts as they are), `/NS` (no desktop shortcut), `/D=folder`, `/P`.
#![windows_subsystem = "windows"]

mod defender;
mod firewall;
mod install;
mod payload;
mod report;
mod service;
mod swap;
mod window;

use report::{Report, Stage};
use egui::{Color32, CornerRadius, RichText, Stroke};
use std::sync::{Arc, Mutex};

const VERSION: &str = env!("SECPAR_SETUP_VERSION");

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

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Install,
    Uninstall,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let exe = std::env::current_exe().unwrap_or_default();
    let payload = payload::read(&exe).ok().flatten();
    let review = std::env::var("SECPAR_SETUP_PAGE").ok();
    let mode = match (&payload, review.as_deref()) {
        (_, Some(page)) if page.starts_with("uninstall") => Mode::Uninstall,
        (Some(p), _) if !p.has_files() => Mode::Uninstall,
        _ => Mode::Install,
    };
    // The elevated half of a window install or removal: do the work and report by exit code.
    if args.first().is_some_and(|a| a == "--apply") {
        let report = args.iter().find_map(|a| a.strip_prefix("--report=")).and_then(Report::open);
        std::process::exit(apply(&exe, payload.as_ref(), mode, &args[1..], report.as_ref()));
    }
    if args.iter().any(|a| is_installer_switch(a)) {
        std::process::exit(silent(&exe, payload.as_ref(), mode, &args));
    }
    let viewport = egui::ViewportBuilder::default()
        .with_title(if mode == Mode::Install { "Secpar Setup" } else { "Uninstall Secpar" })
        .with_inner_size([560., 400.])
        .with_resizable(false)
        .with_maximize_button(false)
        .with_decorations(false)
        .with_transparent(false)
        .with_visible(false)
        .with_icon(icon());
    let has_files = payload.as_ref().is_some_and(|p| p.has_files());
    let make = Box::new(move |ctx: &egui::Context, window: &winit::window::Window| -> Box<dyn window::Page> {
        Box::new(Setup::new(ctx, window, mode, has_files, review))
    });
    if let Err(err) = window::run(viewport, make) {
        log(&format!("window: {err}"));
    }
}

fn is_installer_switch(arg: &str) -> bool {
    let upper = arg.to_ascii_uppercase();
    matches!(upper.as_str(), "/S" | "/P" | "/UPDATE" | "/NS" | "/R") || upper.starts_with("/D=") || upper.starts_with("/ARGS")
}

/// Silent runs leave a line here, since nobody sees them (the updater runs Setup as SYSTEM).
fn log(line: &str) {
    use std::io::Write;
    let path = std::env::temp_dir().join("secpar-setup.log");
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{} {VERSION}: {line}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0));
    }
}

/// `/S` and friends: no window. Asks for administrator rights the usual way when not elevated.
fn silent(exe: &std::path::Path, payload: Option<&payload::Payload>, mode: Mode, args: &[String]) -> i32 {
    let upper: Vec<String> = args.iter().map(|a| a.to_ascii_uppercase()).collect();
    let mut apply_args = vec![];
    if upper.iter().any(|a| a == "/NS") {
        apply_args.push("--no-shortcut".to_string());
    }
    if upper.iter().any(|a| a == "/UPDATE") {
        apply_args.push("--update".to_string());
    }
    // NSIS reads /D= raw to the end of the line, unquoted, so a folder with spaces arrives split.
    if let Some(at) = upper.iter().position(|a| a.starts_with("/D=")) {
        apply_args.push(format!("--folder={}", args[at..].join(" ")[3..].trim()));
    }
    if install::elevated() {
        return apply(exe, payload, mode, &apply_args, None);
    }
    let params = std::iter::once("--apply".to_string()).chain(apply_args.iter().map(|a| quote(a))).collect::<Vec<_>>().join(" ");
    match install::run_elevated(&params) {
        Ok(code) => code as i32,
        Err(err) => {
            log(&err);
            1223
        }
    }
}

fn quote(arg: &str) -> String {
    if arg.contains(' ') { format!("\"{}\"", arg.trim_end_matches('\\')) } else { arg.to_string() }
}

/// Installs or removes Secpar in this (elevated) process. 0 is success, 3 an update that was undone.
fn apply(exe: &std::path::Path, payload: Option<&payload::Payload>, mode: Mode, args: &[String], report: Option<&Report>) -> i32 {
    let Some(payload) = payload else {
        log("no files appended to this copy of Setup");
        return 2;
    };
    let result = match mode {
        Mode::Install if payload.has_files() => {
            let options = install::Options {
                folder: args.iter().find_map(|a| a.strip_prefix("--folder=")).map(str::to_string),
                desktop_shortcut: !args.iter().any(|a| a == "--no-shortcut"),
                update: args.iter().any(|a| a == "--update"),
            };
            install::install(exe, payload, &options, |stage, done| {
                if let Some(report) = report {
                    report.progress(stage, done);
                }
            })
        }
        Mode::Install => Err("This copy of Secpar Setup has no installer inside it.".to_string().into()),
        Mode::Uninstall => install::uninstall(exe, payload).map_err(install::Failure::from),
    };
    match result {
        Ok(()) => {
            log(if mode == Mode::Install { "installed" } else { "removed" });
            0
        }
        Err(failure) => {
            let (message, code) = match failure {
                install::Failure::Stopped(message) => (message, 1),
                install::Failure::PutBack(message) => (message, 3),
            };
            log(&message);
            if let Some(report) = report {
                report.failed(&message);
            }
            code
        }
    }
}

fn icon() -> egui::IconData {
    let image = image::load_from_memory(include_bytes!("../../assets/branding/secpar-icon.png")).map(|i| i.to_rgba8());
    match image {
        Ok(rgba) => egui::IconData { width: rgba.width(), height: rgba.height(), rgba: rgba.into_raw() },
        Err(_) => egui::IconData::default(),
    }
}

// ---------------------------------------------------------------------------------------------
// The window

#[derive(Clone, PartialEq)]
enum Step {
    Ready,
    Working,
    Done,
    Failed(String),
}

struct Setup {
    mode: Mode,
    step: Arc<Mutex<Step>>,
    /// How far the half with administrator rights is, while it works.
    report: Option<Arc<Report>>,
    /// The installed version and folder, when Secpar is already here.
    existing: Option<(String, String)>,
    /// This copy carries the app's files (false only for an empty build under review).
    has_files: bool,
    folder: String,
    shortcut: bool,
    started: f64,
    review: bool,
    wordmark: egui::TextureHandle,
}

impl Setup {
    fn new(ctx: &egui::Context, window: &winit::window::Window, mode: Mode, has_files: bool, review: Option<String>) -> Self {
        configure(ctx);
        round_corners(window);
        let wordmark = {
            let image = image::load_from_memory(include_bytes!("../../assets/branding/secpar-wordmark-light.png")).expect("wordmark").to_rgba8();
            let size = [image.width() as usize, image.height() as usize];
            ctx.load_texture("wordmark", egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw()), egui::TextureOptions::LINEAR)
        };
        let existing = match review.as_deref() {
            Some(page) if page.starts_with("update") || page.starts_with("uninstall") => Some(("4.2.0-r68".to_string(), install::default_folder())),
            Some(_) => None,
            None => install::existing(),
        };
        let step = match review.as_deref() {
            Some(p) if p.ends_with("installing") || p.ends_with("removing") => Step::Working,
            Some(p) if p.ends_with("done") => Step::Done,
            Some(p) if p.ends_with("failed") => Step::Failed("Windows didn't get permission. Select Try again to ask again.".into()),
            _ => Step::Ready,
        };
        let folder = match mode {
            // The uninstaller lives in the folder it removes.
            Mode::Uninstall if !review.is_some() => std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.display().to_string())).unwrap_or_default(),
            _ => existing.as_ref().map(|e| e.1.clone()).unwrap_or_else(install::default_folder),
        };
        Self {
            mode,
            step: Arc::new(Mutex::new(step)),
            report: review.as_deref().filter(|p| p.ends_with("installing")).and_then(|_| Report::create()).map(|r| {
                if let Some(writer) = Report::open(r.name()) {
                    writer.progress(Stage::Files, 0.42);
                }
                Arc::new(r)
            }),
            existing,
            has_files,
            folder,
            shortcut: true,
            started: 0.,
            review: review.is_some(),
            wordmark,
        }
    }

    fn start(&mut self, ctx: &egui::Context) {
        *self.step.lock().unwrap() = Step::Working;
        self.report = Report::create().map(Arc::new);
        self.started = ctx.input(|i| i.time);
        let mut args = Vec::new();
        if self.mode == Mode::Install {
            if !self.shortcut {
                args.push("--no-shortcut".to_string());
            }
            if self.existing.is_some() {
                args.push("--update".to_string());
            } else {
                args.push(format!("--folder={}", self.folder.trim()));
            }
        }
        if let Some(report) = &self.report {
            args.push(format!("--report={}", report.name()));
        }
        let (step, report, mode, ctx) = (self.step.clone(), self.report.clone(), self.mode, ctx.clone());
        std::thread::spawn(move || {
            let result = if install::elevated() {
                // Already administrator: do it here.
                let exe = std::env::current_exe().unwrap_or_default();
                let payload = payload::read(&exe).ok().flatten();
                let writer = report.as_ref().and_then(|r| Report::open(r.name()));
                Ok(apply(&exe, payload.as_ref(), mode, &args, writer.as_ref()) as u32)
            } else {
                let params = std::iter::once("--apply".to_string()).chain(args.iter().map(|a| quote(a))).collect::<Vec<_>>().join(" ");
                install::run_elevated(&params)
            };
            let why = report.as_ref().and_then(|r| r.message());
            *step.lock().unwrap() = match result {
                Ok(0) => Step::Done,
                Ok(2) => Step::Failed("This copy of Setup is damaged. Download it again from secpar.win.".into()),
                Ok(_) => Step::Failed(why.unwrap_or_else(|| format!(
                    "Setup stopped before it finished. Try again, or restart the PC first. Details are in {}.",
                    std::env::temp_dir().join("secpar-setup.log").display()
                ))),
                Err(message) => Step::Failed(message),
            };
            ctx.request_repaint();
        });
    }

    fn open_secpar(&self) {
        let folder = install::existing().map(|e| e.1).unwrap_or_else(|| self.folder.clone());
        let _ = std::process::Command::new(std::path::Path::new(&folder).join("secpar-desktop.exe")).spawn();
    }
}

fn configure(ctx: &egui::Context) {
    // Only the app's own faces: egui's built-in fonts would add a megabyte Setup never shows.
    let mut fonts = egui::FontDefinitions::empty();
    fonts.font_data.insert(DISPLAY.into(), Arc::new(egui::FontData::from_static(include_bytes!("../../assets/fonts/SpaceGrotesk-Bold.ttf"))));
    fonts.font_data.insert("inter".into(), Arc::new(egui::FontData::from_static(include_bytes!("../../assets/fonts/Inter-Medium.ttf"))));
    fonts.font_data.insert(BOLD.into(), Arc::new(egui::FontData::from_static(include_bytes!("../../assets/fonts/Inter-Bold.ttf"))));
    fonts.families.insert(egui::FontFamily::Proportional, vec!["inter".into()]);
    fonts.families.insert(egui::FontFamily::Monospace, vec!["inter".into()]);
    for name in [DISPLAY, BOLD] {
        fonts.families.insert(egui::FontFamily::Name(name.into()), vec![name.to_string(), "inter".into()]);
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
fn round_corners(window: &winit::window::Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    if let Ok(handle) = window.window_handle() {
        if let RawWindowHandle::Win32(win) = handle.as_raw() {
            let preference: u32 = 2; // DWMWCP_ROUND
            unsafe {
                windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(win.hwnd.get() as _, 33, (&preference as *const u32).cast(), 4);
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

/// Progress: a mint bar filling a dark track when Setup knows how far it is, otherwise a mint
/// run sliding along it.
fn progress(ui: &mut egui::Ui, time: f64, done: Option<(Stage, f32)>) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 6.), egui::Sense::hover());
    ui.painter().rect_filled(rect, 3, RAISED);
    let bar = match done {
        Some((_, f)) => egui::Rect::from_min_size(rect.min, egui::vec2(rect.width() * f.clamp(0., 1.), rect.height())),
        None => {
            let run = rect.width() * 0.32;
            let phase = ((time * 0.7) % 1.) as f32;
            let left = rect.left() - run + (rect.width() + run) * phase;
            egui::Rect::from_min_max(egui::pos2(left.max(rect.left()), rect.top()), egui::pos2((left + run).min(rect.right()), rect.bottom()))
        }
    };
    if bar.width() > 0. {
        ui.painter().rect_filled(bar, 3, ACCENT);
    }
    if let Some((stage, done)) = done {
        ui.horizontal(|ui| {
            ui.label(RichText::new(stage.label()).size(13.).color(MUTED));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(format!("{:.0}%", done * 100.)).size(13.).color(MUTED));
            });
        });
    }
    // The sliding bar needs smooth frames; a real one only has to keep up with the numbers.
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(if done.is_some() { 100 } else { 33 }));
}

impl window::Page for Setup {
    fn update(&mut self, ctx: &egui::Context) {
        let step = self.step.lock().unwrap().clone();
        let busy = step == Step::Working;
        let updating = self.existing.is_some();
        let removing = self.mode == Mode::Uninstall;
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
            ui.painter().text(egui::pos2(mark.right() + 10., bar.center().y), egui::Align2::LEFT_CENTER, if removing { "Uninstall" } else { "Setup" }, egui::FontId::proportional(13.), MUTED);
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
            let installed = self.existing.as_ref().map(|e| e.0.clone()).unwrap_or_else(|| VERSION.to_string());
            // Permission has been given once the other half reports.
            let working = self.report.as_ref().is_some_and(|r| r.read().is_some());
            let (title, text): (&str, String) = match (&step, updating) {
                (Step::Ready, _) if removing => ("Uninstall Secpar", format!(
                    "This removes Secpar {installed} from this PC. Your settings, pairings and friends stay, in case you install it again.")),
                (Step::Working, _) if removing => ("Removing Secpar", "This takes a few seconds. Windows asks for permission first.".into()),
                (Step::Done, _) if removing => ("Secpar is removed", "Secpar is no longer on this PC. A restart clears the last of its folder.".into()),
                (Step::Ready, false) if !self.has_files => ("Install Secpar", "This copy of Setup has no installer inside it. Download it again from secpar.win.".into()),
                (Step::Ready, false) => ("Install Secpar", "Connect to your computers, or let your paired devices connect to this PC.".into()),
                (Step::Ready, true) if self.existing.as_ref().is_some_and(|e| e.0 == VERSION) => ("Reinstall Secpar", format!(
                    "Secpar {VERSION} is already on this PC. This installs it again. Your settings, pairings and friends stay as they are.")),
                (Step::Ready, true) => ("Update Secpar", format!(
                    "Secpar {installed} is on this PC. This updates it to {VERSION}. Your settings, pairings and friends stay as they are.")),
                (Step::Working, _) if working => (if updating { "Updating Secpar" } else { "Installing Secpar" }, String::new()),
                (Step::Working, false) => ("Installing Secpar", "This takes a few seconds. Windows asks for permission first.".into()),
                (Step::Working, true) => ("Updating Secpar", "This takes a few seconds. Windows asks for permission first.".into()),
                (Step::Done, _) => ("Secpar is ready", format!("Secpar {VERSION} is installed. Open it to connect to your computers or set up hosting.")),
                (Step::Failed(message), _) => (if removing { "Secpar wasn't removed" } else { "Setup didn't finish" }, message.clone()),
            };
            ui.label(RichText::new(title).font(display(30.)).color(TEXT));
            ui.add_space(2.);
            ui.add(egui::Label::new(RichText::new(text).size(14.).color(if matches!(step, Step::Failed(_)) { BAD } else { MUTED })).wrap());
            ui.add_space(18.);
            match &step {
                Step::Ready if !updating && !removing => {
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
                    let folder = if removing { self.folder.clone() } else { self.existing.as_ref().map(|e| e.1.clone()).unwrap_or_default() };
                    ui.label(RichText::new("Installed in").font(bold(13.)).color(MUTED));
                    let mut shown = folder;
                    let width = ui.available_width();
                    field(&mut ui, &mut shown, width, false);
                }
                Step::Working => progress(&mut ui, ctx.input(|i| i.time) - self.started, self.report.as_ref().and_then(|r| r.read())),
                _ => {}
            }
            // The actions, bottom right.
            let actions = egui::Rect::from_min_max(egui::pos2(body.left(), body.bottom() - CONTROL), body.max);
            let mut row = ui.new_child(egui::UiBuilder::new().max_rect(actions).layout(egui::Layout::right_to_left(egui::Align::Center)));
            row.spacing_mut().item_spacing.x = 10.;
            match &step {
                Step::Ready | Step::Failed(_) => {
                    let same = self.existing.as_ref().is_some_and(|e| e.0 == VERSION);
                    let label = if removing { "Uninstall" } else if same { "Reinstall" } else if updating { "Update" } else { "Install" };
                    let label = if matches!(step, Step::Failed(_)) { "Try again" } else { label };
                    let ready = !self.folder.trim().is_empty() && (removing || self.has_files);
                    if pill(&mut row, label, true, ready).clicked() && !self.review {
                        self.start(ctx);
                    }
                    if pill(&mut row, "Cancel", false, true).clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
                Step::Working => {
                    let label = if removing { "Removing…" } else if updating { "Updating…" } else { "Installing…" };
                    pill(&mut row, label, true, false);
                }
                Step::Done if removing => {
                    if pill(&mut row, "Close", true, true).clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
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
