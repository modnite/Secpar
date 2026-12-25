use eframe::egui::{self, Color32, RichText, Stroke};

/// The app's look: Dark (the default), OLED (true black) or Light, with one of the accents.
/// Settings, General, Appearance. Android has the same choices and the same colours.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Theme { System, #[default] Dark, Oled, Light }
impl Theme {
    pub const ALL: [(Theme, &'static str); 4] = [(Theme::System, "System"), (Theme::Dark, "Dark"), (Theme::Oled, "OLED"), (Theme::Light, "Light")];
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Accent { #[default] Mint, Blue, Violet, Pink, Orange, Cyan, Lime, Gold, Red, Custom }
/// The custom accent before anyone picks one: mint.
pub const CUSTOM_DEFAULT: [u8; 3] = [10, 255, 182];
impl Accent {
    /// The presets, in the order the swatches show them. Custom comes after them.
    pub const ALL: [(Accent, &'static str); 9] = [(Accent::Mint, "Mint"), (Accent::Blue, "Blue"), (Accent::Violet, "Violet"), (Accent::Pink, "Pink"),
        (Accent::Orange, "Orange"), (Accent::Cyan, "Cyan"), (Accent::Lime, "Lime"), (Accent::Gold, "Gold"), (Accent::Red, "Red")];
    /// The accent on a dark page and the ink on it. The stream bar always uses these.
    /// `custom` is the colour picked for [Accent::Custom].
    pub fn dark(self, custom: [u8; 3]) -> (Color32, Color32) {
        match self {
            Accent::Mint => (Color32::from_rgb(10, 255, 182), Color32::from_rgb(4, 17, 12)),
            Accent::Blue => (Color32::from_rgb(96, 165, 250), Color32::from_rgb(3, 14, 32)),
            Accent::Violet => (Color32::from_rgb(167, 139, 250), Color32::from_rgb(18, 8, 40)),
            Accent::Pink => (Color32::from_rgb(244, 114, 182), Color32::from_rgb(40, 6, 24)),
            Accent::Orange => (Color32::from_rgb(251, 146, 60), Color32::from_rgb(36, 14, 2)),
            Accent::Cyan => (Color32::from_rgb(34, 211, 238), Color32::from_rgb(3, 26, 32)),
            Accent::Lime => (Color32::from_rgb(163, 230, 53), Color32::from_rgb(20, 32, 4)),
            Accent::Gold => (Color32::from_rgb(250, 204, 21), Color32::from_rgb(33, 26, 2)),
            Accent::Red => (Color32::from_rgb(248, 113, 113), Color32::from_rgb(42, 7, 7)),
            Accent::Custom => readable(custom, true),
        }
    }
    /// The accent on a light page (dark enough for white text and for text on white).
    pub fn light(self, custom: [u8; 3]) -> (Color32, Color32) {
        let c = match self {
            Accent::Mint => Color32::from_rgb(0, 107, 79),
            Accent::Blue => Color32::from_rgb(29, 78, 216),
            Accent::Violet => Color32::from_rgb(109, 40, 217),
            Accent::Pink => Color32::from_rgb(190, 24, 93),
            Accent::Orange => Color32::from_rgb(194, 65, 12),
            Accent::Cyan => Color32::from_rgb(14, 116, 144),
            Accent::Lime => Color32::from_rgb(77, 124, 15),
            Accent::Gold => Color32::from_rgb(146, 64, 14),
            Accent::Red => Color32::from_rgb(185, 28, 28),
            Accent::Custom => return readable(custom, false),
        };
        (c, Color32::WHITE)
    }
}

/// WCAG 2 contrast ratio of two colours.
pub fn contrast(a: Color32, b: Color32) -> f64 {
    fn lum(c: Color32) -> f64 {
        let f = |v: u8| { let v = v as f64 / 255.; if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) } };
        0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
    }
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}
fn mix(a: [u8; 3], b: [u8; 3], t: f64) -> Color32 {
    let m = |x: u8, y: u8| (x as f64 + (y as f64 - x as f64) * t).round() as u8;
    Color32::from_rgb(m(a[0], b[0]), m(a[1], b[1]), m(a[2], b[2]))
}
/// A picked colour made readable: on a dark page lifted toward white until it reads on the
/// cards (4.5:1), on a light page taken toward black until it reads on the page and holds white
/// text. Android does the same steps (Accents.readable), so both show the same colour.
pub fn readable(colour: [u8; 3], dark: bool) -> (Color32, Color32) {
    let (page, toward) = if dark { (Color32::from_rgb(15, 20, 27), [255, 255, 255]) } else { (Color32::from_rgb(243, 245, 250), [0, 0, 0]) };
    let mut c = mix(colour, toward, 0.);
    for step in 1..=20 {
        if contrast(c, page) >= 4.5 { break; }
        c = mix(colour, toward, step as f64 * 0.05);
    }
    if dark { (c, mix([c.r(), c.g(), c.b()], [0, 0, 0], 0.9)) } else { (c, Color32::WHITE) }
}

/// The logo's rear colour. Used only for the brand line under the header.
pub const ORANGE: Color32 = Color32::from_rgb(217, 84, 0);

/// Every colour the app draws with, for the chosen theme and accent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub dark: bool,
    pub accent: Color32,
    /// Text on the accent.
    pub on_accent: Color32,
    /// The accent and its ink on the stream bar, which stays dark over the video.
    pub stream_accent: Color32,
    pub stream_on_accent: Color32,
    pub bg: Color32,
    /// Raised surfaces: cards, groups, the tab strip.
    pub surface: Color32,
    /// One step above a surface: the chosen row, a field on a card.
    pub raised: Color32,
    pub muted: Color32,
    pub text: Color32,
    pub line: Color32,
    pub bad: Color32,
    pub ok: Color32,
    pub warn: Color32,
    /// An off switch, an empty slider or signal bar.
    pub track: Color32,
    /// A control that can't be used now (Connect while offline).
    pub disabled: Color32,
    /// A computer's screen before its preview comes, and the band under the big preview.
    pub screen: Color32,
    pub band: Color32,
    /// Text fields.
    pub field: Color32,
    pub faint: Color32,
    pub button: Color32,
    pub button_line: Color32,
    pub hovered: Color32,
    pub hovered_line: Color32,
    /// The red of Disconnect and Delete, and the quiet fill behind it.
    pub danger: Color32,
    pub danger_fill: Color32,
    /// Ink on a red fill.
    pub on_bad: Color32,
}

const fn base(theme: Theme) -> Palette {
    let (a, on) = (Color32::from_rgb(10, 255, 182), Color32::from_rgb(4, 17, 12));
    match theme {
        Theme::Light => Palette {
            dark: false, accent: a, on_accent: on, stream_accent: a, stream_on_accent: on,
            bg: Color32::from_rgb(243, 245, 250), surface: Color32::from_rgb(255, 255, 255), raised: Color32::from_rgb(233, 237, 245),
            muted: Color32::from_rgb(86, 96, 119), text: Color32::from_rgb(11, 15, 26), line: Color32::from_rgb(220, 225, 234),
            bad: Color32::from_rgb(194, 51, 74), ok: Color32::from_rgb(11, 110, 75), warn: Color32::from_rgb(161, 98, 7),
            track: Color32::from_rgb(205, 211, 222), disabled: Color32::from_rgb(210, 215, 225),
            screen: Color32::from_rgb(226, 231, 240), band: Color32::from_rgb(255, 255, 255), field: Color32::from_rgb(243, 245, 250),
            faint: Color32::from_rgb(236, 239, 245), button: Color32::from_rgb(233, 237, 245), button_line: Color32::from_rgb(205, 211, 222),
            hovered: Color32::from_rgb(222, 227, 236), hovered_line: Color32::from_rgb(140, 150, 170),
            danger: Color32::from_rgb(194, 51, 74), danger_fill: Color32::from_rgb(252, 228, 231), on_bad: Color32::WHITE,
        },
        Theme::Oled => Palette {
            dark: true, accent: a, on_accent: on, stream_accent: a, stream_on_accent: on,
            bg: Color32::from_rgb(0, 0, 0), surface: Color32::from_rgb(10, 12, 15), raised: Color32::from_rgb(19, 23, 29),
            muted: Color32::from_rgb(141, 152, 173), text: Color32::from_rgb(234, 240, 247), line: Color32::from_rgb(28, 33, 41),
            bad: Color32::from_rgb(248, 113, 113), ok: Color32::from_rgb(52, 211, 153), warn: Color32::from_rgb(251, 191, 36),
            track: Color32::from_rgb(38, 44, 54), disabled: Color32::from_rgb(32, 38, 46),
            screen: Color32::from_rgb(0, 0, 0), band: Color32::from_rgb(6, 7, 9), field: Color32::from_rgb(0, 0, 0),
            faint: Color32::from_rgb(16, 19, 24), button: Color32::from_rgb(20, 24, 31), button_line: Color32::from_rgb(38, 44, 54),
            hovered: Color32::from_rgb(30, 36, 46), hovered_line: Color32::from_rgb(100, 118, 140),
            danger: Color32::from_rgb(242, 105, 94), danger_fill: Color32::from_rgb(52, 16, 20), on_bad: Color32::from_rgb(40, 8, 8),
        },
        _ => Palette {
            dark: true, accent: a, on_accent: on, stream_accent: a, stream_on_accent: on,
            bg: Color32::from_rgb(6, 8, 11), surface: Color32::from_rgb(15, 20, 27), raised: Color32::from_rgb(22, 29, 39),
            muted: Color32::from_rgb(141, 152, 173), text: Color32::from_rgb(234, 240, 247), line: Color32::from_rgb(35, 44, 57),
            bad: Color32::from_rgb(248, 113, 113), ok: Color32::from_rgb(52, 211, 153), warn: Color32::from_rgb(251, 191, 36),
            track: Color32::from_rgb(42, 51, 64), disabled: Color32::from_rgb(40, 52, 60),
            screen: Color32::from_rgb(5, 7, 10), band: Color32::from_rgb(9, 13, 18), field: Color32::from_rgb(8, 10, 14),
            faint: Color32::from_rgb(24, 30, 40), button: Color32::from_rgb(26, 33, 44), button_line: Color32::from_rgb(42, 51, 64),
            hovered: Color32::from_rgb(36, 46, 60), hovered_line: Color32::from_rgb(105, 128, 150),
            danger: Color32::from_rgb(242, 105, 94), danger_fill: Color32::from_rgb(64, 24, 28), on_bad: Color32::from_rgb(40, 8, 8),
        },
    }
}

impl Palette {
    /// `theme` is already resolved: System has become Dark or Light. `custom` is the picked colour.
    pub fn new(theme: Theme, accent: Accent, custom: [u8; 3]) -> Self {
        let mut p = base(theme);
        let (sa, son) = accent.dark(custom);
        p.stream_accent = sa;
        p.stream_on_accent = son;
        let (a, on) = if p.dark { accent.dark(custom) } else { accent.light(custom) };
        p.accent = a;
        p.on_accent = on;
        p
    }
    /// Behind the chosen row of a dropdown, whose text is the accent: as much of the accent as
    /// still leaves that text readable (4.5:1).
    fn selected(&self) -> Color32 {
        let most = if self.dark { 32 } else { 25 };
        (0..=most).rev().map(|t| self.surface.lerp_to_gamma(self.accent, t as f32 / 100.)).find(|fill| contrast(self.accent, *fill) >= 4.5).unwrap_or(self.surface)
    }
}

static PALETTE: std::sync::RwLock<Palette> = std::sync::RwLock::new(base(Theme::Dark));
thread_local! {
    /// The dark colours while something over the stream is drawn in the light theme.
    static OVER_STREAM: std::cell::Cell<Option<Palette>> = const { std::cell::Cell::new(None) };
}
/// The colours in use now.
#[inline]
pub fn c() -> Palette { if let Some(p) = OVER_STREAM.get() { return p; } *PALETTE.read().unwrap_or_else(|e| e.into_inner()) }

/// The chosen look, with System followed as the OS says (dark when it doesn't say).
#[derive(Clone, Copy, PartialEq)]
pub struct Look { pub theme: Theme, pub accent: Accent, pub custom: [u8; 3] }
impl Look {
    pub fn resolve(self, system: Option<egui::Theme>) -> Theme {
        match self.theme {
            Theme::System => if system == Some(egui::Theme::Light) { Theme::Light } else { Theme::Dark },
            t => t,
        }
    }
}
/// Switches the app to `look`. Cheap when nothing changed, so it runs every frame (System follows
/// the OS while the app is open).
pub fn apply(ctx: &egui::Context, look: Look) {
    let palette = Palette::new(look.resolve(ctx.system_theme()), look.accent, look.custom);
    if palette == c() && ctx.data(|d| d.get_temp::<bool>(egui::Id::new("design-styled"))).is_some() { return; }
    *PALETTE.write().unwrap_or_else(|e| e.into_inner()) = palette;
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("design-styled"), true));
    style(ctx);
}
/// The display face: Space Grotesk Bold, for names, headings and big numbers.
pub const DISPLAY: &str = "display";
pub fn display(size: f32) -> egui::FontId { egui::FontId::new(size, egui::FontFamily::Name(DISPLAY.into())) }
pub const CONTROL: f32 = 32.;
/// Inter Bold, for what is chosen.
pub const BOLD: &str = "bold";
pub fn bold(size: f32) -> egui::FontId { egui::FontId::new(size, egui::FontFamily::Name(BOLD.into())) }

pub fn configure(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(DISPLAY.into(), std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../../assets/fonts/SpaceGrotesk-Bold.ttf"))));
    // Inter for body text, as in the mocks; egui's own face stays behind it for anything Inter lacks.
    fonts.font_data.insert("inter".into(), std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../../assets/fonts/Inter-Medium.ttf"))));
    if let Some(body) = fonts.families.get_mut(&egui::FontFamily::Proportional) { body.insert(0, "inter".into()); }
    // Inter Bold for the chosen tab and pill, as in the mocks (font-weight 700).
    fonts.font_data.insert(BOLD.into(), std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../../assets/fonts/Inter-Bold.ttf"))));
    let mut bold = vec![BOLD.to_string()];
    bold.extend(fonts.families.get(&egui::FontFamily::Proportional).cloned().unwrap_or_default());
    fonts.families.insert(egui::FontFamily::Name(BOLD.into()), bold);
    // Space Grotesk first, then the body face for anything it lacks.
    let mut display = vec![DISPLAY.to_string()];
    display.extend(fonts.families.get(&egui::FontFamily::Proportional).cloned().unwrap_or_default());
    fonts.families.insert(egui::FontFamily::Name(DISPLAY.into()), display);
    crate::scripts::install(ctx, fonts.clone());
    ctx.set_fonts(fonts);
    style(ctx);
}

/// The widgets' colours for `p`.
fn visuals(p: &Palette) -> egui::Visuals {
    let mut visuals = if p.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    visuals.panel_fill = p.bg;
    visuals.window_fill = p.surface;
    visuals.window_stroke = Stroke::new(1_f32, p.line);
    visuals.extreme_bg_color = p.field;
    visuals.text_edit_bg_color = Some(p.field);
    visuals.faint_bg_color = p.faint;
    visuals.hyperlink_color = p.accent;
    visuals.warn_fg_color = p.warn;
    visuals.error_fg_color = p.bad;
    visuals.selection.bg_fill = p.selected();
    visuals.selection.stroke = Stroke::new(1_f32, p.accent);
    visuals.widgets.noninteractive.bg_fill = p.surface;
    visuals.widgets.noninteractive.weak_bg_fill = p.surface;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1_f32, p.line);
    visuals.widgets.noninteractive.fg_stroke.color = p.text;
    visuals.widgets.inactive.weak_bg_fill = p.raised;
    visuals.widgets.inactive.bg_fill = p.button;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1_f32, p.button_line);
    visuals.widgets.inactive.fg_stroke.color = p.text;
    visuals.widgets.hovered.weak_bg_fill = p.hovered;
    visuals.widgets.hovered.bg_fill = p.hovered;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1_f32, p.hovered_line);
    visuals.widgets.hovered.fg_stroke.color = p.text;
    let active = p.surface.lerp_to_gamma(p.accent, if p.dark { 0.22 } else { 0.18 });
    visuals.widgets.active.bg_fill = active;
    visuals.widgets.active.weak_bg_fill = active;
    visuals.widgets.active.bg_stroke = Stroke::new(1_f32, p.accent);
    visuals.widgets.active.fg_stroke.color = p.text;
    visuals.widgets.open.weak_bg_fill = p.hovered;
    visuals.widgets.open.bg_fill = p.hovered;
    visuals.widgets.open.bg_stroke = Stroke::new(1_f32, p.hovered_line);
    visuals.widgets.open.fg_stroke.color = p.text;
    visuals.widgets.inactive.corner_radius = 16.into();
    visuals.widgets.hovered.corner_radius = 16.into();
    visuals.widgets.active.corner_radius = 16.into();
    visuals
}
/// Draws what lies over a stream: dark in every theme, as the bar is, with the accent's dark shade.
pub fn over_stream<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let now = c();
    if now.dark { return add(ui); }
    let p = Palette { accent: now.stream_accent, on_accent: now.stream_on_accent, stream_accent: now.stream_accent, stream_on_accent: now.stream_on_accent, ..base(Theme::Dark) };
    let saved = std::mem::replace(ui.visuals_mut(), visuals(&p));
    let before = OVER_STREAM.replace(Some(p));
    let out = add(ui);
    OVER_STREAM.set(before);
    *ui.visuals_mut() = saved;
    out
}

/// The widgets' colours for the palette in use, the rest of the style as always.
fn style(ctx: &egui::Context) {
    let p = c();
    let mut style = (*ctx.style()).clone();
    style.visuals = visuals(&p);
    style.spacing.item_spacing = egui::vec2(8., 8.);
    style.spacing.button_padding = egui::vec2(12., 7.);
    style.spacing.interact_size.y = CONTROL;
    // A plain bar in its own gutter. The default floating one is thin and lies over the controls.
    // Only the handle shows, no track, and it keeps clear of the frame's edge.
    style.spacing.scroll = egui::style::ScrollStyle::solid();
    style.spacing.scroll.bar_width = 10.;
    style.spacing.scroll.bar_inner_margin = 14.;
    style.spacing.scroll.bar_outer_margin = 3.;
    // The handle takes the text colour, faint until the pointer comes near, so it stands out on
    // every surface without a track.
    // The handle is the buttons' solid mint, painted by `scroll`.
    style.spacing.scroll.foreground_color = true;
    style.spacing.scroll.dormant_handle_opacity = 1.;
    style.spacing.scroll.active_handle_opacity = 1.;
    style.spacing.scroll.interact_handle_opacity = 1.;
    style.spacing.scroll.active_background_opacity = 0.;
    style.spacing.scroll.interact_background_opacity = 0.;
    style
        .text_styles
        .insert(egui::TextStyle::Body, egui::FontId::proportional(14.));
    style
        .text_styles
        .insert(egui::TextStyle::Button, egui::FontId::proportional(14.));
    style
        .text_styles
        .insert(egui::TextStyle::Heading, egui::FontId::proportional(20.));
    // egui keeps a style for the system's light and dark modes and picks one by itself, which put
    // its own white fields on the dark look. Secpar chooses (Settings, Appearance): both get ours.
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.set_style_of(egui::Theme::Dark, style.clone());
    ctx.set_style_of(egui::Theme::Light, style);
}
pub fn surface() -> egui::Frame {
    egui::Frame::new()
        .fill(c().surface)
        .corner_radius(16)
        .inner_margin(12)
}
pub fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).font(display(15.)).color(c().on_accent))
        .fill(c().accent)
        .stroke(Stroke::NONE)
        .corner_radius(CONTROL / 2.)
        .min_size(egui::vec2(144., CONTROL))
}
/// The big Connect: mint pill, display type, a play glyph.
pub fn connect_button(ui: &mut egui::Ui, label: &str, enabled: bool, height: f32) -> egui::Response {
    let font = display((height * 0.36).round());
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(label.into(), font, c().on_accent));
    let icon = (height * 0.32).round();
    let width = galley.size().x + icon + height * 0.9 + 8.;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), if enabled { egui::Sense::click() } else { egui::Sense::hover() });
    let fill = if !enabled { c().disabled } else if response.hovered() { c().accent.lerp_to_gamma(Color32::WHITE, 0.2) } else { c().accent };
    ui.painter().rect_filled(rect, (height / 2.) as u8, fill);
    let left = rect.center().x - (icon + 8. + galley.size().x) / 2.;
    crate::icons::paint(ui, crate::icons::Icon::Play, egui::Rect::from_min_size(egui::pos2(left, rect.center().y - icon / 2.), egui::vec2(icon, icon)), c().on_accent);
    ui.painter().galley(egui::pos2(left + icon + 8., rect.center().y - galley.size().y / 2.), galley, c().on_accent);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    if enabled { response.on_hover_cursor(egui::CursorIcon::PointingHand) } else { response }
}

/// How a ping sample is drawn in the bars: its height (0..1) and colour. Fast and steady is a full
/// mint bar; a spike well above the best recent ping is short and amber; a lost probe is a red stub.
pub fn ping_bar(sample: Option<u16>, best: u16) -> (f32, Color32) {
    let p = c();
    ping_bar_in(sample, best, p.accent, p.warn, p.bad)
}
fn ping_bar_in(sample: Option<u16>, best: u16, accent: Color32, warn: Color32, bad: Color32) -> (f32, Color32) {
    match sample {
        None => (0.2, bad),
        Some(ms) => {
            let best = best.max(1) as f32;
            let ms = ms as f32;
            let height = (1. - (ms - best) / (best + 60.)).clamp(0.3, 1.);
            let spike = ms > best + best.max(15.);
            (if spike { height.min(0.45) } else { height }, if spike { warn } else { accent })
        }
    }
}
/// The ping history as a row of bars, newest at the right, filling `rect`.
pub fn ping_bars(painter: &egui::Painter, rect: egui::Rect, samples: &[Option<u16>], count: usize) {
    let p = c();
    ping_bars_with(painter, rect, samples, count, p.accent, p.line);
}
/// The same in given colours: the stream bar stays dark over the video in every theme.
pub fn ping_bars_with(painter: &egui::Painter, rect: egui::Rect, samples: &[Option<u16>], count: usize, accent: Color32, empty: Color32) {
    let (warn, bad) = if c().dark || accent == c().stream_accent { (Color32::from_rgb(251, 191, 36), Color32::from_rgb(248, 113, 113)) } else { (c().warn, c().bad) };
    let best = samples.iter().flatten().copied().min().unwrap_or(1);
    let gap = (rect.width() / count as f32 * 0.35).clamp(1., 3.);
    let bar = (rect.width() - gap * (count as f32 - 1.)) / count as f32;
    let start = count.saturating_sub(samples.len());
    for i in 0..count {
        let x = rect.left() + i as f32 * (bar + gap);
        let (h, colour) = if i < start { (0.15, empty) } else { ping_bar_in(samples[i - start], best, accent, warn, bad) };
        let top = rect.bottom() - (rect.height() * h).max(2.);
        painter.rect_filled(egui::Rect::from_min_max(egui::pos2(x, top), egui::pos2(x + bar, rect.bottom())), 1, colour);
    }
}
/// Four-step signal for a ping: 4 under 15 ms, 3 under 40, 2 under 90, else 1.
pub fn signal_level(ms: u16) -> usize { match ms { 0..15 => 4, 15..40 => 3, 40..90 => 2, _ => 1 } }
/// The four-bar signal glyph, `height` tall, bottom-left at `at`. Returns its width.
pub fn signal(painter: &egui::Painter, at: egui::Pos2, height: f32, level: usize) -> f32 {
    for i in 0..4 {
        let h = 4. + i as f32 * (height - 4.) / 3.;
        let x = at.x + i as f32 * 5.;
        painter.rect_filled(egui::Rect::from_min_max(egui::pos2(x, at.y - h), egui::pos2(x + 3., at.y)), 1, if i < level { c().accent } else { c().track });
    }
    18.
}

/// The line under the header: the logo's mint across, ending in a run of its orange.
pub fn brand_line(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 3.), egui::Sense::hover());
    let orange = egui::Rect::from_min_max(egui::pos2(rect.right() - 120., rect.top()), rect.max);
    ui.painter().rect_filled(rect, 0, c().accent);
    ui.painter().rect_filled(orange, 0, ORANGE);
}

/// A small pill with a status dot, such as Hosting in the header. Returns its response.
pub fn badge(ui: &mut egui::Ui, text: &str, on: bool) -> egui::Response {
    let font = egui::FontId::proportional(13.);
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text.into(), font, if on { c().text } else { c().muted }));
    let (rect, response) = ui.allocate_exact_size(egui::vec2(galley.size().x + 36., 32.), egui::Sense::click());
    let fill = if response.hovered() { c().surface } else { c().bg };
    ui.painter().rect(rect, 16, fill, Stroke::new(1_f32, c().line), egui::StrokeKind::Inside);
    ui.painter().circle_filled(egui::pos2(rect.left() + 16., rect.center().y), 4., if on { c().accent } else { c().track });
    ui.painter().galley(egui::pos2(rect.left() + 27., rect.center().y - galley.size().y / 2.), galley, c().text);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, text));
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The header's update pill, shaped like the hosting badge: a glyph (or a spinner while busy) and
/// a short state. `tint` colours the glyph, the text and, for an update, the outline.
/// `glyph_only`: the narrowest windows have no room for the words, which then show on hover.
pub fn status_pill(ui: &mut egui::Ui, icon: crate::icons::Icon, busy: bool, text: &str, tint: Color32, outlined: bool, glyph_only: bool) -> egui::Response {
    let font = egui::FontId::proportional(13.);
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text.into(), font, tint));
    let (rect, mut response) = ui.allocate_exact_size(egui::vec2(if glyph_only { 30. } else { galley.size().x + 34. }, 32.), egui::Sense::click());
    if glyph_only { response = response.on_hover_text(text); }
    let fill = if response.hovered() { c().surface } else { c().bg };
    ui.painter().rect(rect, 16, fill, Stroke::new(1_f32, if outlined { tint } else { c().line }), egui::StrokeKind::Inside);
    let glyph = egui::Rect::from_center_size(egui::pos2(rect.left() + 15., rect.center().y), egui::vec2(15., 15.));
    if busy {
        egui::Spinner::new().size(13.).color(c().muted).paint_at(ui, glyph);
    } else {
        crate::icons::paint(ui, icon, glyph, tint);
    }
    if !glyph_only { ui.painter().galley(egui::pos2(rect.left() + 27., rect.center().y - galley.size().y / 2.), galley, tint); }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, text));
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The main sections as pills with their glyphs; the chosen one filled mint. Returns the index clicked.
/// `reserve`: room the header keeps at its right (hosting badge, updates, account). When the
/// labels don't fit beside it (a 640 px window hid Settings under the badge), the tabs not chosen
/// show their glyph only, named on hover.
pub fn tabs(ui: &mut egui::Ui, items: &[(crate::icons::Icon, &str)], chosen: usize, reserve: f32) -> Option<usize> {
    tabs_counted(ui, items, &[], chosen, reserve)
}
/// The same, with a number after a tab's label where `counts` has one above zero (Friends'
/// waiting requests). The number is that state's only indicator.
pub fn tabs_counted(ui: &mut egui::Ui, items: &[(crate::icons::Icon, &str)], counts: &[usize], chosen: usize, reserve: f32) -> Option<usize> {
    let font = egui::FontId::proportional(13.);
    let mut picked = None;
    ui.spacing_mut().item_spacing.x = 2.;
    let full: f32 = items.iter().map(|(_, l)| ui.fonts_mut(|f| f.layout_no_wrap((*l).into(), bold(13.), c().text)).size().x + 52.).sum();
    let room = ui.available_width() - reserve;
    let narrow = full > room;
    // The smallest window: the glyphs move together so the last tab stays clear of what is at the right.
    let glyph_w = if tabs_tight(ui, items, counts, chosen, reserve) { 35. } else { 40. };
    for (index, (icon, label)) in items.iter().enumerate() {
        let on = index == chosen;
        let galley = ui.fonts_mut(|f| f.layout_no_wrap((*label).into(), font.clone(), c().text));
        let glyph_only = narrow && !on;
        let count = counts.get(index).copied().filter(|n| *n > 0).map(|n| ui.fonts_mut(|f| f.layout_no_wrap(n.to_string(), bold(12.), c().accent)));
        let extra = count.as_ref().map_or(0., |g| g.size().x + 6.);
        let (rect, mut response) = ui.allocate_exact_size(egui::vec2(if glyph_only { glyph_w + extra } else { galley.size().x + 50. + extra }, 32.), egui::Sense::click());
        if let Some(g) = count {
            let ink = if on { c().on_accent } else { c().accent };
            ui.painter().galley(egui::pos2(rect.right() - 14. - g.size().x, rect.center().y - g.size().y / 2.), g, ink);
        }
        if glyph_only {
            response = response.on_hover_text(*label);
            let colour = if response.hovered() { c().text } else { c().muted };
            if response.hovered() { ui.painter().rect_filled(rect, 16, c().surface); }
            crate::icons::paint(ui, *icon, egui::Rect::from_center_size(egui::pos2(rect.left() + glyph_w / 2., rect.center().y), egui::vec2(15., 15.)), colour);
            response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, on, *label));
            if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() { picked = Some(index); }
            continue;
        }
        let colour = if on { c().on_accent } else if response.hovered() { c().text } else { c().muted };
        if on { ui.painter().rect_filled(rect, 16, c().accent); }
        else if response.hovered() { ui.painter().rect_filled(rect, 16, c().surface); }
        crate::icons::paint(ui, *icon, egui::Rect::from_center_size(egui::pos2(rect.left() + 22., rect.center().y), egui::vec2(15., 15.)), colour);
        let text = if on { RichText::new(*label).strong() } else { RichText::new(*label) };
        let galley = ui.fonts_mut(|f| f.layout_no_wrap(label.to_string(), if on { bold(13.) } else { font.clone() }, colour));
        let _ = text;
        ui.painter().galley(egui::pos2(rect.left() + 36., rect.center().y - galley.size().y / 2.), galley, colour);
        response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, on, *label));
        // The chosen tab still answers: from a page under it, such as Files, it goes back up.
        if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() { picked = Some(index); }
    }
    picked
}
/// Whether even glyph-only tabs run into the `reserve` at the header's right.
pub fn tabs_tight(ui: &egui::Ui, items: &[(crate::icons::Icon, &str)], counts: &[usize], chosen: usize, reserve: f32) -> bool {
    let width = |text: String| ui.fonts_mut(|f| f.layout_no_wrap(text, bold(13.), c().text)).size().x;
    let tabs: f32 = items.iter().enumerate().map(|(i, (_, label))| {
        let count = counts.get(i).filter(|n| **n > 0).map_or(0., |n| width(n.to_string()) + 6.);
        count + 2. + if i == chosen { width((*label).into()) + 50. } else { 40. }
    }).sum();
    tabs > ui.available_width() - reserve
}
/// A square button showing one Lucide glyph, named on hover and to screen readers.
pub fn icon_button(ui: &mut egui::Ui, icon: crate::icons::Icon, label: &str) -> egui::Response {
    let response = ui.add(egui::Button::new("").min_size(egui::vec2(CONTROL, CONTROL))).on_hover_text(label);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
    crate::icons::paint(ui, icon, egui::Rect::from_center_size(response.rect.center(), egui::vec2(16., 16.)), c().muted);
    response
}
/// A name with an × after it; the whole chip is one button that ends it (a device's session).
/// Named `hover` on hover and to screen readers.
pub fn close_chip(ui: &mut egui::Ui, text: &str, hover: &str, enabled: bool) -> egui::Response {
    let font = egui::FontId::proportional(13.);
    // Never wider than its row, however long the name.
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, c().text);
    job.wrap = egui::text::TextWrapping::truncate_at_width((ui.max_rect().width() - 52.).max(40.));
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let size = egui::vec2(galley.size().x + 10. + 6. + 12. + 8., 26.);
    let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let response = response.on_hover_text(hover);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, hover));
    if ui.is_rect_visible(rect) {
        let visuals = ui.style().interact(&response);
        ui.painter().rect(rect, 13., visuals.weak_bg_fill, visuals.bg_stroke, egui::StrokeKind::Inside);
        let text_color = if enabled { c().text } else { c().muted };
        ui.painter().galley(egui::pos2(rect.left() + 10., rect.center().y - galley.size().y / 2.), galley, text_color);
        let x = egui::Rect::from_center_size(egui::pos2(rect.right() - 14., rect.center().y), egui::vec2(12., 12.));
        crate::icons::paint(ui, crate::icons::Icon::Close, x, if response.hovered() && enabled { c().warn } else { c().muted });
    }
    if enabled { response.on_hover_cursor(egui::CursorIcon::PointingHand) } else { response }
}
pub fn dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(8., 8.), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 3., color);
}

pub fn page_header(ui: &mut egui::Ui, title: &str, actions: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), 32.),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.label(RichText::new(title).font(display(26.)).color(c().text));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), actions);
        },
    );
}

/// Back navigation uses the same pinned Lucide artwork as the stream menu.
pub fn back_button(ui:&mut egui::Ui)->bool {
    let response=ui.add_sized([28.,28.],egui::Button::new("").frame(false)).on_hover_text("Back to settings");
    response.widget_info(||egui::WidgetInfo::labeled(egui::WidgetType::Button,true,"Back to settings"));
    crate::icons::paint(ui,crate::icons::Icon::Back,response.rect.shrink(6.),c().text);
    response.clicked()
}

/// A titled settings group: one surface, its rows inside, full width.
pub fn group<R>(ui: &mut egui::Ui, title: &str, contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    surface()
        .inner_margin(egui::Margin { left: 16, right: 16, top: 12, bottom: 10 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.;
            ui.label(RichText::new(title).font(display(14.)).color(c().muted));
            ui.add_space(4.);
            contents(ui)
        })
        .inner
}

/// A settings section's title as in the mocks: the name large in the display face, a muted line after it.
pub fn section_title(ui: &mut egui::Ui, title: &str, line: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.;
        ui.label(RichText::new(title).font(display(30.)).color(c().text));
        if !line.is_empty() { ui.add(egui::Label::new(RichText::new(line).size(13.).color(c().muted)).truncate()); }
    });
    ui.add_space(6.);
}

/// A dropdown as wide as its text needs, as in the mocks, never wider than the row allows.
pub fn fit(ui: &egui::Ui, width: f32, text: &str) -> f32 {
    let text_w = ui.fonts_mut(|f| f.layout_no_wrap(text.to_string(), egui::FontId::proportional(14.), c().text)).size().x;
    (text_w + 44.).clamp(110., width)
}

/// `text` cut with … to what a dropdown `width` wide can show: egui lets a long name (a monitor, a
/// microphone) push the whole row off the page.
pub fn short(ui: &egui::Ui, width: f32, text: &str) -> String {
    let wide = |t: &str| ui.fonts_mut(|f| f.layout_no_wrap(t.to_string(), egui::FontId::proportional(14.), c().text)).size().x;
    if wide(text) + 44. <= width { return text.into(); }
    let mut cut: String = text.into();
    while cut.pop().is_some() {
        let shown = format!("{}…", cut.trim_end());
        if wide(&shown) + 44. <= width { return shown; }
    }
    "…".into()
}

/// The dropdown's chevron, the Lucide one, instead of egui's filled triangle.
pub fn chevron(ui: &egui::Ui, rect: egui::Rect, visuals: &egui::style::WidgetVisuals, _open: bool) {
    crate::icons::paint(ui, crate::icons::Icon::ChevronDown, egui::Rect::from_center_size(rect.center(), egui::vec2(14., 14.)), visuals.fg_stroke.color);
}

/// How wide the value of a settings row is: about half the row, within limits.
pub fn value_width(ui: &egui::Ui) -> f32 {
    (ui.available_width() * 0.5).clamp(120., 220.)
}

/// What the setting does, on hover over the row's name (owner, 2026-12-18: every setting has
/// one). Rows drawn inside `contents` pick it up.
pub fn tip<R>(ui: &mut egui::Ui, text: &str, contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let id = egui::Id::new("design-row-tip");
    let before = ui.ctx().data(|d| d.get_temp::<String>(id));
    ui.ctx().data_mut(|d| d.insert_temp(id, text.to_string()));
    let inner = contents(ui);
    ui.ctx().data_mut(|d| match before { Some(b) => d.insert_temp(id, b), None => d.remove::<String>(id) });
    inner
}
/// A settings row's name, with the tooltip [tip] set for it.
fn row_label(ui: &mut egui::Ui, label: egui::Label) {
    let text = ui.ctx().data(|d| d.get_temp::<String>(egui::Id::new("design-row-tip"))).filter(|t| !t.is_empty());
    let name = label.text().to_string();
    let response = ui.add(label.sense(egui::Sense::hover()));
    if let Some(text) = text {
        // Layout review: one row's tooltip shown open (SECPAR_REVIEW_TIP=its name).
        #[cfg(feature = "ui-review")]
        if std::env::var("SECPAR_REVIEW_TIP").is_ok_and(|t| t == name) {
            egui::Tooltip::always_open(ui.ctx().clone(), ui.layer_id(), response.id, &response).show(|ui| { ui.label(&text); });
        }
        response.on_hover_text(&text).on_disabled_hover_text(&text);
    }
}

/// One settings row: the label at the left, its control at the right edge.
pub fn row<R>(ui: &mut egui::Ui, label: &str, contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    row_with(ui, label, 0., contents)
}
/// A row whose value has something `extra` wide beside it.
pub fn row_with<R>(ui: &mut egui::Ui, label: &str, extra: f32, contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let width = ui.available_width();
    let value = value_width(ui) + extra;
    ui.allocate_ui_with_layout(egui::vec2(width, CONTROL + 8.), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.allocate_ui_with_layout(egui::vec2((width - value - 8.).max(60.), CONTROL), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            row_label(ui, egui::Label::new(label).truncate());
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), contents).inner
    })
    .inner
}

/// Around a control drawn here once Tab reaches it. egui's own buttons already change then.
fn focus_ring(ui: &egui::Ui, response: &egui::Response, rect: egui::Rect, round: f32) {
    if response.has_focus() { ui.painter().rect_stroke(rect, round, Stroke::new(2_f32, c().text), egui::StrokeKind::Outside); }
}
/// The edge of an off switch: plain to see on every card, quieter than its knob.
fn off_edge(p: &Palette) -> Color32 { p.track.lerp_to_gamma(p.muted, 0.7) }
/// An on and off switch. Returns true when it was flipped.
pub fn switch(ui: &mut egui::Ui, value: &mut bool, label: &str) -> bool {
    let (rect, mut response) = ui.allocate_exact_size(egui::vec2(44., 28.), egui::Sense::click());
    if response.clicked() {
        *value = !*value;
        response.mark_changed();
    }
    let on = *value;
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), on, label));
    let track = egui::Rect::from_center_size(rect.center(), egui::vec2(42., 24.));
    ui.painter().rect_filled(track, 12, if on { c().accent } else { c().track });
    // The fill alone hardly shows against a card, so an off switch has an edge as well.
    if !on { ui.painter().rect_stroke(track, 12, egui::Stroke::new(1., off_edge(&c())), egui::StrokeKind::Inside); }
    let x = if on { track.right() - 12. } else { track.left() + 12. };
    ui.painter().circle_filled(egui::pos2(x, track.center().y), 9., if on { c().on_accent } else { c().muted });
    focus_ring(ui, &response, track, 12.);
    response.changed()
}

/// A row whose value is a switch.
pub fn switch_row(ui: &mut egui::Ui, value: &mut bool, label: &str) -> bool {
    // The name gets all the room the switch leaves, or narrow windows cut it for nothing.
    let spare = 48. - value_width(ui);
    row_with(ui, label, spare, |ui| switch(ui, value, label))
}

/// A segmented control: one bordered strip, equal parts, the chosen one filled.
/// Returns the new choice when one is clicked.
pub fn segmented(ui: &mut egui::Ui, options: &[&str], chosen: usize) -> Option<usize> {
    let width = ui.available_width();
    let (outer, _) = ui.allocate_exact_size(egui::vec2(width, CONTROL + 4.), egui::Sense::hover());
    let round = (outer.height() / 2.) as u8;
    ui.painter().rect_filled(outer, round, c().bg);
    let inner = outer.shrink(3.);
    let part = inner.width() / options.len() as f32;
    let mut picked = None;
    for (index, name) in options.iter().enumerate() {
        let rect = egui::Rect::from_min_size(egui::pos2(inner.left() + part * index as f32, inner.top()), egui::vec2(part, inner.height()));
        let response = ui.interact(rect, ui.id().with(("segment", index)), egui::Sense::click());
        let on = index == chosen;
        if on {
            ui.painter().rect_filled(rect, round - 3, c().accent);
        } else if response.hovered() {
            ui.painter().rect_filled(rect, round - 3, c().raised);
        }
        let size = if ui.fonts_mut(|f| f.layout_no_wrap((*name).into(), egui::FontId::proportional(13.), c().text).size().x) > part - 8. { 12. } else { 13. };
        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, *name, if on { bold(size) } else { egui::FontId::proportional(size) }, if on { c().on_accent } else { c().text });
        response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, on, *name));
        focus_ring(ui, &response, rect, (round - 3) as f32);
        if response.clicked() && !on {
            picked = Some(index);
        }
    }
    picked
}

/// Pills sized to their words on a dark track, the chosen one mint. Returns a new choice.
pub fn pills(ui: &mut egui::Ui, options: &[&str], chosen: usize) -> Option<usize> {
    // The mocks' segmented pills: a 3 px dark track, 28 px pills 3 px apart, Inter 12, the chosen one
    // mint in Inter Bold.
    let font = egui::FontId::proportional(12.);
    let widths: Vec<f32> = options.iter().enumerate().map(|(i, o)| ui.fonts_mut(|f| f.layout_no_wrap((*o).into(), if i == chosen { bold(12.) } else { font.clone() }, c().text).size().x) + 20.).collect();
    let h = 28.;
    let (outer, _) = ui.allocate_exact_size(egui::vec2(widths.iter().sum::<f32>() + 6. + 3. * (options.len() as f32 - 1.), h + 6.), egui::Sense::hover());
    ui.painter().rect_filled(outer, 17, c().bg);
    let mut x = outer.left() + 3.;
    let mut picked = None;
    for (index, name) in options.iter().enumerate() {
        let rect = egui::Rect::from_min_size(egui::pos2(x, outer.top() + 3.), egui::vec2(widths[index], h));
        x += widths[index] + 3.;
        let response = ui.interact(rect, ui.id().with(("pill", index, *name)), egui::Sense::click());
        let on = index == chosen;
        if on { ui.painter().rect_filled(rect, 14, c().accent); } else if response.hovered() { ui.painter().rect_filled(rect, 14, c().raised); }
        let f = if on { bold(12.) } else { font.clone() };
        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, *name, f, if on { c().on_accent } else { c().text });
        response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, on, *name));
        focus_ring(ui, &response, rect, 14.);
        if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && !on { picked = Some(index); }
    }
    picked
}
/// Size of one colour swatch and the gap after it.
const SWATCH: f32 = 26.;
const SWATCH_GAP: f32 = 6.;
fn swatches_width(n: usize) -> f32 { n as f32 * (SWATCH + SWATCH_GAP) - SWATCH_GAP }
/// Round colour swatches, the chosen one ringed, each named on hover. One named "Custom" shows a
/// ring of hues around its colour. Returns a new choice.
pub fn swatches(ui: &mut egui::Ui, colours: &[(Color32, &str)], chosen: usize) -> Option<usize> {
    let mut picked = None;
    let (outer, _) = ui.allocate_exact_size(egui::vec2(swatches_width(colours.len()), SWATCH), egui::Sense::hover());
    for (index, (colour, name)) in colours.iter().enumerate() {
        let rect = egui::Rect::from_min_size(egui::pos2(outer.left() + index as f32 * (SWATCH + SWATCH_GAP), outer.top()), egui::vec2(SWATCH, SWATCH));
        let response = ui.interact(rect, ui.id().with(("swatch", index)), egui::Sense::click()).on_hover_text(*name);
        let on = index == chosen;
        let centre = rect.center();
        if *name == "Custom" {
            // A ring of twelve hues: the colour picker's own mark.
            for k in 0..12 {
                let hue = k as f32 / 12.;
                let (a0, a1) = (hue * std::f32::consts::TAU, (hue + 1. / 12.) * std::f32::consts::TAU);
                let r = SWATCH / 2. - 1.;
                let points: Vec<egui::Pos2> = (0..=4).map(|j| { let t = a0 + (a1 - a0) * j as f32 / 4.; centre + egui::vec2(t.cos(), t.sin()) * r }).collect();
                ui.painter().add(egui::Shape::line(points, Stroke::new(if on { 3. } else { 2.5 }, egui::Color32::from(egui::ecolor::Hsva::new(hue, 0.75, 1., 1.)))));
            }
            ui.painter().circle_filled(centre, SWATCH / 2. - if on { 6. } else if response.hovered() { 4. } else { 5. }, *colour);
        } else if on {
            ui.painter().circle_stroke(centre, SWATCH / 2. - 1., Stroke::new(2., *colour));
            ui.painter().circle_filled(centre, SWATCH / 2. - 5., *colour);
        } else {
            ui.painter().circle_filled(centre, SWATCH / 2. - if response.hovered() { 2. } else { 4. }, *colour);
        }
        focus_ring(ui, &response, rect, SWATCH / 2.);
        response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, on, *name));
        if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && !on { picked = Some(index); }
    }
    picked
}
/// A settings row of swatches: beside the label when they fit, else on their own line under it,
/// at the right, wrapping onto a second line in a very narrow window.
pub fn swatches_row(ui: &mut egui::Ui, label: &str, colours: &[(Color32, &str)], chosen: usize) -> Option<usize> {
    let label_w = ui.fonts_mut(|f| f.layout_no_wrap(label.into(), egui::FontId::proportional(14.), c().text).size().x);
    let width = ui.available_width();
    let all = swatches_width(colours.len());
    if label_w + 24. + all <= width {
        return ui.allocate_ui_with_layout(egui::vec2(width, CONTROL + 8.), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            row_label(ui, egui::Label::new(label));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.allocate_ui_with_layout(egui::vec2(all, SWATCH), egui::Layout::left_to_right(egui::Align::Center), |ui| swatches(ui, colours, chosen)).inner
            }).inner
        }).inner;
    }
    ui.add_space(6.);
    row_label(ui, egui::Label::new(label));
    ui.add_space(6.);
    let per_line = (((width + SWATCH_GAP) / (SWATCH + SWATCH_GAP)).floor() as usize).max(1);
    let mut picked = None;
    for (line, start) in (0..colours.len()).step_by(per_line).enumerate() {
        let end = (start + per_line).min(colours.len());
        let w = swatches_width(end - start);
        ui.allocate_ui_with_layout(egui::vec2(width, SWATCH), egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.allocate_ui_with_layout(egui::vec2(w, SWATCH), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.push_id(("swatch-line", line), |ui| {
                    let here = if (start..end).contains(&chosen) { chosen - start } else { usize::MAX };
                    if let Some(i) = swatches(ui, &colours[start..end], here) { picked = Some(start + i); }
                });
            });
        });
        ui.add_space(6.);
    }
    picked
}

/// A settings row whose value is a set of pills, kept at their own width at the right.
pub fn pills_row(ui: &mut egui::Ui, label: &str, options: &[&str], chosen: usize) -> Option<usize> {
    // A narrow window (640 px) has no room for the label beside the pills, which cut it to "Re:".
    // Then the label goes on its own line, with the pills under it at the right.
    let pills_w: f32 = options.iter().map(|o| ui.fonts_mut(|f| f.layout_no_wrap((*o).into(), bold(12.), c().text).size().x) + 23.).sum::<f32>() + 6.;
    let label_w = ui.fonts_mut(|f| f.layout_no_wrap(label.into(), egui::FontId::proportional(14.), c().text).size().x);
    if label_w + 16. + pills_w > ui.available_width() {
        ui.add_space(6.);
        row_label(ui, egui::Label::new(label));
        ui.add_space(4.);
        let picked = ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), CONTROL + 6.), egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.allocate_ui_with_layout(egui::vec2(pills_w, CONTROL + 6.), egui::Layout::left_to_right(egui::Align::Center), |ui| pills(ui, options, chosen)).inner
        }).inner;
        ui.add_space(6.);
        return picked;
    }
    ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), CONTROL + 12.), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        row_label(ui, egui::Label::new(label));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // Right to left: lay the pills out in a left-to-right child at the far right. The child is
            // exactly as wide as the pills draw, so their right edge lines up with the switches below.
            let font = egui::FontId::proportional(12.);
            let w: f32 = options.iter().enumerate().map(|(i, o)| ui.fonts_mut(|f| f.layout_no_wrap((*o).into(), if i == chosen { bold(12.) } else { font.clone() }, c().text).size().x) + 20.).sum::<f32>()
                + 6. + 3. * (options.len() as f32 - 1.);
            ui.allocate_ui_with_layout(egui::vec2(w, CONTROL + 6.), egui::Layout::left_to_right(egui::Align::Center), |ui| pills(ui, options, chosen)).inner
        }).inner
    }).inner
}
/// Pills when they fit beside the label, a dropdown when they don't (small windows).
pub fn choice_row(ui: &mut egui::Ui, id: &str, label: &str, options: &[&str], chosen: usize) -> Option<usize> {
    let pills_w: f32 = options.iter().map(|o| ui.fonts_mut(|f| f.layout_no_wrap((*o).into(), bold(12.), c().text).size().x) + 23.).sum::<f32>() + 6.;
    let label_w = ui.fonts_mut(|f| f.layout_no_wrap(label.into(), egui::FontId::proportional(14.), c().text).size().x);
    if label_w + 16. + pills_w <= ui.available_width() { return pills_row(ui, label, options, chosen); }
    let width = value_width(ui);
    let shown = options.get(chosen).copied().unwrap_or("");
    let mut picked = None;
    let wide = fit(ui, width, shown);
    row_with(ui, label, wide - width, |ui| {
        egui::ComboBox::from_id_salt(id).icon(chevron).width(wide).selected_text(shown).show_ui(ui, |ui| {
            for (i, o) in options.iter().enumerate() {
                if ui.selectable_label(i == chosen, *o).clicked() && i != chosen { picked = Some(i); }
            }
        });
    });
    picked
}
/// A stepped slider: a mint track and knob, with the chosen step's words in the display face.
pub fn steps_row(ui: &mut egui::Ui, label: &str, steps: &[&str], chosen: usize) -> Option<usize> {
    ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), CONTROL + 10.), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        row_label(ui, egui::Label::new(label));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let text = steps.get(chosen).copied().unwrap_or("");
            let (value, _) = ui.allocate_exact_size(egui::vec2(76., CONTROL), egui::Sense::hover());
            ui.painter().text(value.left_center(), egui::Align2::LEFT_CENTER, text, display(15.), c().accent);
            let (rect, response) = ui.allocate_exact_size(egui::vec2((ui.available_width() - 4.).clamp(60., 170.), CONTROL), egui::Sense::click_and_drag());
            let track = egui::Rect::from_center_size(rect.center(), egui::vec2(rect.width() - 16., 6.));
            let n = steps.len().max(2) - 1;
            let at = |i: usize| track.left() + track.width() * i as f32 / n as f32;
            ui.painter().rect_filled(track, 3, c().track);
            ui.painter().rect_filled(egui::Rect::from_min_max(track.min, egui::pos2(at(chosen), track.max.y)), 3, c().accent);
            ui.painter().circle_filled(egui::pos2(at(chosen), track.center().y), 8., c().accent);
            focus_ring(ui, &response, egui::Rect::from_center_size(egui::pos2(at(chosen), track.center().y), egui::vec2(16., 16.)), 8.);
            response.widget_info(|| egui::WidgetInfo::slider(true, chosen as f64, label));
            let mut picked = None;
            if let Some(pos) = response.interact_pointer_pos().filter(|_| response.clicked() || response.dragged()) {
                let i = (((pos.x - track.left()) / track.width()) * n as f32).round().clamp(0., n as f32) as usize;
                if i != chosen { picked = Some(i); }
            }
            if response.has_focus() {
                // The arrows move the knob instead of the focus.
                ui.memory_mut(|m| m.set_focus_lock_filter(response.id, egui::EventFilter { horizontal_arrows: true, ..Default::default() }));
            }
            if response.hovered() || response.has_focus() {
                let delta = ui.input(|i| (i.key_pressed(egui::Key::ArrowRight) as i32) - (i.key_pressed(egui::Key::ArrowLeft) as i32));
                let i = (chosen as i32 + delta).clamp(0, n as i32) as usize;
                if i != chosen { picked = Some(i); }
            }
            picked
        }).inner
    }).inner
}

/// A round photo or initial, for the account and for friends.
/// Avatar colours: eight light tints that read on the dark page, never the logo's orange.
pub const AVATAR_TINTS: [Color32; 8] = [
    Color32::from_rgb(10, 255, 182), // mint
    Color32::from_rgb(125, 211, 252), // sky
    Color32::from_rgb(196, 181, 253), // lilac
    Color32::from_rgb(252, 165, 165), // rose
    Color32::from_rgb(253, 230, 138), // lemon
    Color32::from_rgb(94, 234, 212),  // teal
    Color32::from_rgb(249, 168, 212), // pink
    Color32::from_rgb(190, 242, 100), // lime
];
/// Each person keeps one colour, picked from their name (FNV-1a, so Android picks the same one).
pub fn avatar_tint(name: &str) -> Color32 {
    let key = name.trim_start_matches('@').to_lowercase().bytes().fold(0x811c9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193));
    AVATAR_TINTS[key as usize % AVATAR_TINTS.len()]
}

pub fn avatar(ui: &mut egui::Ui, name: &str, size: f32, sense: egui::Sense) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(size, size), sense);
    // Their profile photo when they set one, else the initial.
    if let Some(photo) = crate::avatars::texture(ui.ctx(), name) {
        egui::Image::new((photo.id(), rect.size())).corner_radius(size / 2.).paint_at(ui, rect);
        if response.hovered() && sense.senses_click() { ui.painter().circle_filled(rect.center(), size / 2., Color32::from_white_alpha(40)); }
        return response;
    }
    // Each person keeps one colour, picked from their name.
    let mut fill = avatar_tint(name);
    if response.hovered() && sense.senses_click() { fill = fill.lerp_to_gamma(Color32::WHITE, 0.2); }
    ui.painter().circle_filled(rect.center(), size / 2., fill);
    let initial: String = name.trim_start_matches('@').chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, initial, display((size * 0.44).round()), Color32::from_rgb(4, 17, 12));
    response
}

/// A small upper-case heading over a part of a list, such as Yours or Friends.
pub fn list_heading(ui: &mut egui::Ui, text: &str) { list_heading_for(ui, text, None) }
/// The same, led by a person's small round photo or initial, over their computers.
pub fn list_heading_for(ui: &mut egui::Ui, text: &str, person: Option<&str>) {
    ui.add_space(6.);
    ui.horizontal(|ui| {
        ui.add_space(10.);
        if let Some(person) = person {
            avatar(ui, person, 16., egui::Sense::hover());
            ui.add_space(2.);
        }
        // Cut to the list: a name at another server is wider than it and pushed the page apart.
        ui.add(egui::Label::new(RichText::new(text.to_uppercase()).size(11.).strong().color(c().muted).extra_letter_spacing(0.6)).truncate());
    });
    ui.add_space(2.);
}

/// A pill text field with a leading search glyph. Returns its response.
pub fn search(ui: &mut egui::Ui, text: &mut String, hint: &str) -> egui::Response { search_with(ui, text, hint, crate::icons::Icon::Search) }
/// A search field with another glyph, such as the add-a-friend person.
pub fn search_with(ui: &mut egui::Ui, text: &mut String, hint: &str, glyph: crate::icons::Icon) -> egui::Response {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, CONTROL), egui::Sense::hover());
    ui.painter().rect_filled(rect, (CONTROL / 2.) as u8, c().raised);
    crate::icons::paint(ui, glyph, egui::Rect::from_center_size(egui::pos2(rect.left() + 18., rect.center().y), egui::vec2(14., 14.)), c().muted);
    let field = egui::Rect::from_min_max(egui::pos2(rect.left() + 30., rect.top()), egui::pos2(rect.right() - 10., rect.bottom()));
    ui.put(field, egui::TextEdit::singleline(text).hint_text(hint).frame(false).vertical_align(egui::Align::Center).margin(egui::vec2(2., 0.)))
}

/// Settings sections down the left: a glyph, the name in the display face and a line under it;
/// the chosen one raised with a mint edge.
pub fn side_nav(ui: &mut egui::Ui, items: &[(crate::icons::Icon, &str)], chosen: usize) -> Option<usize> {
    let mut picked = None;
    for (index, (icon, label)) in items.iter().enumerate() {
        let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 52.), egui::Sense::click());
        let on = index == chosen;
        if on {
            ui.painter().rect_filled(rect, 14, c().raised);
            ui.painter().rect_filled(egui::Rect::from_min_size(rect.min + egui::vec2(0., 12.), egui::vec2(3., rect.height() - 24.)), 1, c().accent);
        } else if response.hovered() { ui.painter().rect_filled(rect, 14, c().surface); }
        crate::icons::paint(ui, *icon, egui::Rect::from_center_size(egui::pos2(rect.left() + 22., rect.center().y), egui::vec2(18., 18.)), if on { c().accent } else { c().muted });
        let name = ui.fonts_mut(|f| f.layout_no_wrap(label.to_string(), display(15.), c().text));
        ui.painter().galley(egui::pos2(rect.left() + 42., rect.center().y - name.size().y / 2.), name, c().text);
        response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, on, *label));
        if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && !on { picked = Some(index); }
        ui.add_space(4.);
    }
    picked
}

/// An in-app banner: a glyph, a line of text and its buttons at the right, on one surface.
/// How long an in-app notice stays on screen before it clears itself (Android uses the same).
pub const NOTICE_SECS: f64 = 8.0;
/// The last part of a notice's time, over which it fades out.
pub const NOTICE_FADE_SECS: f64 = 0.6;
/// True once the notice `text` has been on screen for [NOTICE_SECS]: the caller then clears it as
/// its OK would. Until then it asks for the frame that ends it.
pub fn notice_expired(ui: &egui::Ui, text: &str) -> bool {
    notice_left(ui, text) <= 0.0
}

/// Seconds the notice `text` has left on screen; 0 or less once it should clear. Asks for the
/// frames that fade it out and the one that ends it.
pub fn notice_left(ui: &egui::Ui, text: &str) -> f64 {
    let id = egui::Id::new(("notice-shown", text));
    let now = ui.ctx().input(|i| i.time);
    // When it came up and when it was last drawn. One dismissed with OK leaves its time behind, so
    // the same words much later are a new notice, not one that already ran out.
    let since = ui.ctx().data_mut(|d| {
        let (since, drawn) = d.get_temp::<(f64, f64)>(id).unwrap_or((now, now));
        let since = if now - drawn > NOTICE_SECS { now } else { since };
        d.insert_temp(id, (since, now));
        since
    });
    let left = NOTICE_SECS - (now - since);
    if left <= 0.0 {
        ui.ctx().data_mut(|d| d.remove::<(f64, f64)>(id));
    } else if left <= NOTICE_FADE_SECS {
        ui.ctx().request_repaint();
    } else {
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(left - NOTICE_FADE_SECS));
    }
    left
}

pub fn banner<R>(ui: &mut egui::Ui, icon: crate::icons::Icon, text: impl Into<egui::WidgetText>, buttons: impl FnOnce(&mut egui::Ui) -> R) -> R {
    surface().inner_margin(egui::Margin { left: 14, right: 8, top: 6, bottom: 6 }).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.set_min_height(30.);
            let (rect, _) = ui.allocate_exact_size(egui::vec2(16., 16.), egui::Sense::hover());
            crate::icons::paint(ui, icon, rect, c().accent);
            ui.add_space(4.);
            let text = text.into();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let out = buttons(ui);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| banner_text(ui, text));
                out
            }).inner
        }).inner
    }).inner
}

/// A banner's words, over two lines where one is too short. Both fit the height of the button
/// beside them, so the banner keeps its size and nothing below it moves.
fn banner_text(ui: &mut egui::Ui, text: egui::WidgetText) {
    let width = ui.available_width().max(10.);
    let mut job = (*text.into_layout_job(ui.style(), egui::FontSelection::Default, egui::Align::Center)).clone();
    job.wrap = egui::text::TextWrapping { max_width: width, max_rows: 2, break_anywhere: false, ..Default::default() };
    job.halign = egui::Align::LEFT;
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let height = galley.size().y.min(30.);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(galley.size().x, height), egui::Sense::hover());
    ui.painter().galley(egui::pos2(rect.left(), rect.center().y - galley.size().y / 2.), galley.clone(), c().text);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, galley.text()));
    if galley.elided { response.on_hover_text(galley.text()); }
}

/// Shows `area` with a mint handle, the colour of the primary buttons. egui paints the handle in
/// the widgets' text colour, so that colour is mint only while the bar is drawn; the contents get
/// the normal colours back.
pub fn scroll<R>(ui: &mut egui::Ui, area: egui::ScrollArea, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::scroll_area::ScrollAreaOutput<R> {
    let saved = ui.visuals().widgets.clone();
    // Solid, exactly the buttons' fill; a touch lighter under the pointer, as a button is.
    let w = &mut ui.visuals_mut().widgets;
    w.inactive.fg_stroke.color = c().accent;
    w.hovered.fg_stroke.color = c().accent.lerp_to_gamma(Color32::WHITE, 0.25);
    w.active.fg_stroke.color = c().accent.lerp_to_gamma(Color32::WHITE, 0.25);
    let inner = saved.clone();
    let out = area.show(ui, move |ui| { ui.visuals_mut().widgets = inner; add(ui) });
    ui.visuals_mut().widgets = saved;
    out
}

/// [scroll] for a long list of rows of one height, of which only those in view are laid out.
pub fn scroll_rows(ui: &mut egui::Ui, area: egui::ScrollArea, row_height: f32, rows: usize, add: impl FnOnce(&mut egui::Ui, std::ops::Range<usize>)) {
    let saved = ui.visuals().widgets.clone();
    let w = &mut ui.visuals_mut().widgets;
    w.inactive.fg_stroke.color = c().accent;
    w.hovered.fg_stroke.color = c().accent.lerp_to_gamma(Color32::WHITE, 0.25);
    w.active.fg_stroke.color = c().accent.lerp_to_gamma(Color32::WHITE, 0.25);
    let inner = saved.clone();
    // Rows touch: show_rows adds this spacing to each row's height.
    ui.spacing_mut().item_spacing.y = 0.;
    area.show_rows(ui, row_height, rows, move |ui, range| {
        ui.visuals_mut().widgets = inner;
        add(ui, range)
    });
    ui.visuals_mut().widgets = saved;
}

/// Lays out `add` in the rest of the page widened to the window's right edge, so a page's
/// scroll bar runs along the window edge instead of inside the page margin. The bar's own
/// gutter takes back about that much, so the content keeps its right edge.
pub fn to_window_edge<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let mut rect = ui.available_rect_before_wrap();
    let edge = ui.ctx().content_rect().right();
    let gutter = ui.spacing().scroll.allocated_width();
    rect.max.x = (rect.max.x + gutter).min(edge);
    let mut clip = ui.clip_rect();
    clip.max.x = clip.max.x.max(rect.max.x);
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| { ui.set_clip_rect(clip); add(ui) }).inner
}

/// A small pill button, for banners and rows.
/// The quiet red pill for Disconnect, as on the stream bar: red text on a dark red fill.
pub fn danger_pill(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).font(display(13.)).color(c().danger))
        .fill(c().danger_fill).stroke(Stroke::NONE).corner_radius(14).min_size(egui::vec2(72., 28.))
}

/// `colour` at `alpha`, for a soft glow.
pub fn glow(colour: Color32, alpha: u8) -> Color32 { Color32::from_rgba_unmultiplied(colour.r(), colour.g(), colour.b(), alpha) }

/// A transfer's progress: a 6 px mint bar on a dark track, with a soft glow under the filled part.
pub fn progress(ui: &mut egui::Ui, fraction: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 6.), egui::Sense::hover());
    ui.painter().rect_filled(rect, 3., c().line);
    let mut fill = rect;
    fill.set_width(rect.width() * fraction.clamp(0., 1.));
    if fill.width() > 0. {
        ui.painter().add(egui::Shadow { offset: [0, 0], blur: 10, spread: 0, color: glow(c().accent, 60) }.as_shape(fill, 3.));
        ui.painter().rect_filled(fill, 3., c().accent);
    }
}

pub fn pill(text: &str, primary: bool) -> egui::Button<'_> {
    let button = if primary { egui::Button::new(RichText::new(text).strong().color(c().on_accent)).fill(c().accent).stroke(Stroke::NONE) }
        else { egui::Button::new(text) };
    button.corner_radius(14).min_size(egui::vec2(72., 28.))
}

#[cfg(test)]
mod tests {
    use super::{base, contrast, off_edge, Theme};
    #[test]
    fn an_off_switch_shows_on_every_theme() {
        for theme in [Theme::Light, Theme::Dark, Theme::Oled] {
            let p = base(theme);
            for card in [p.bg, p.surface] { assert!(contrast(off_edge(&p), card) >= 3., "{theme:?}: {:.2}", contrast(off_edge(&p), card)); }
        }
    }
    #[test]
    fn avatar_tints_follow_the_name_as_on_android() {
        // FriendsModelTest checks the same names on Android.
        for (name, index) in [("Jamie", 1), ("Rook", 0), ("Dee", 5), ("Kofi", 6), ("@che", 1), ("CHE", 1)] {
            assert_eq!(super::avatar_tint(name), super::AVATAR_TINTS[index], "{name}");
        }
    }
    #[test]
    fn every_accent_reads_on_every_theme() {
        use super::{contrast, Accent, Palette, Theme};
        // Presets, then picked colours from the hard cases: black, white, pure hues, greys, a dark navy.
        let picks: [[u8; 3]; 10] = [[0, 0, 0], [255, 255, 255], [255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0], [128, 128, 128], [20, 30, 60], [10, 255, 182], [200, 0, 200]];
        for theme in [Theme::Dark, Theme::Oled, Theme::Light] {
            let mut accents: Vec<(Accent, [u8; 3])> = Accent::ALL.iter().map(|(a, _)| (*a, super::CUSTOM_DEFAULT)).collect();
            accents.extend(picks.iter().map(|p| (Accent::Custom, *p)));
            for (accent, custom) in accents {
                let p = Palette::new(theme, accent, custom);
                assert!(contrast(p.on_accent, p.accent) >= 4.5, "{theme:?} {accent:?} {custom:?} ink");
                assert!(contrast(p.accent, p.bg) >= 4.5, "{theme:?} {accent:?} {custom:?} on page");
                assert!(contrast(p.accent, p.surface) >= 4.5, "{theme:?} {accent:?} {custom:?} on cards");
                assert!(contrast(p.text, p.surface) >= 4.5, "{theme:?} text");
                assert!(contrast(p.accent, p.selected()) >= 4.5, "{theme:?} {accent:?} {custom:?} on the chosen row");
                for ink in [p.muted, p.ok, p.bad, p.warn, p.danger] {
                    assert!(contrast(ink, p.surface) >= 4.5 && contrast(ink, p.bg) >= 4.5, "{theme:?} {ink:?}");
                }
                // The stream bar is dark in every theme.
                assert_eq!(p.stream_accent, accent.dark(custom).0);
                assert!(contrast(p.stream_on_accent, p.stream_accent) >= 4.5);
            }
        }
        assert_eq!(Palette::new(Theme::Oled, Accent::Mint, super::CUSTOM_DEFAULT).bg, eframe::egui::Color32::BLACK);
        // A colour that already reads is kept as picked.
        assert_eq!(super::readable([10, 255, 182], true).0, eframe::egui::Color32::from_rgb(10, 255, 182));
    }
    #[test]
    fn a_dismissed_notice_shows_again_when_it_happens_again() {
        let ctx = eframe::egui::Context::default();
        let left = |at: f64| {
            let mut left = 0.;
            let _ = ctx.run(eframe::egui::RawInput { time: Some(at), ..Default::default() }, |ctx| {
                eframe::egui::CentralPanel::default().show(ctx, |ui| left = super::notice_left(ui, "Disconnected by Studio"));
            });
            left
        };
        assert_eq!(left(10.), super::NOTICE_SECS);
        assert!(left(17.5) < 1., "one notice runs out");
        assert_eq!(left(600.), super::NOTICE_SECS, "a new one with the same words does not start expired");
    }
    #[test]
    fn the_keyboard_reaches_a_slider_and_a_long_name_is_cut() {
        use eframe::egui::{self, Event, Key};
        let ctx = egui::Context::default();
        super::configure(&ctx);
        let key = |key| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        let mut step = 2;
        for press in [None, Some(Key::Tab), None, Some(Key::ArrowRight), None, Some(Key::ArrowRight), None] {
            let input = egui::RawInput { events: press.map(key).into_iter().collect(), focused: true, ..Default::default() };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if let Some(i) = super::steps_row(ui, "Bitrate", &["a", "b", "c", "d", "e", "f"], step) { step = i; }
                    assert_eq!(super::short(ui, 200., "System default"), "System default");
                    let cut = super::short(ui, 200., "Headset Microphone (Arctis Nova 7 Wireless)");
                    assert!(cut.starts_with("Headset") && cut.ends_with('…'));
                });
            });
        }
        assert_eq!(step, 4);
    }
    #[test]
    fn the_dark_look_stays_when_the_system_is_in_light_mode() {
        let ctx = eframe::egui::Context::default();
        super::configure(&ctx);
        // Windows in light mode: egui is told the system theme is light.
        ctx.set_theme(eframe::egui::Theme::Light);
        assert!(ctx.style().visuals.dark_mode);
        assert_eq!(ctx.style().visuals.widgets.inactive.bg_fill, eframe::egui::Color32::from_rgb(26, 33, 44));
    }
}
/// A menu row for a step that can't be undone: the first click arms it ("Click again to …" in red)
/// and keeps the menu open, a second click within four seconds confirms. Android's rows ask the same
/// way ("Tap again"), and so does removing a linked device. True once confirmed.
pub fn confirm_button(ui: &mut egui::Ui, id: egui::Id, label: &str, again: &str) -> bool {
    let armed_at: Option<f64> = ui.ctx().data(|d| d.get_temp(id));
    let now = ui.ctx().input(|i| i.time);
    let armed = armed_at.is_some_and(|t| now - t < 4.);
    let text = if armed { RichText::new(again).color(c().bad) } else { RichText::new(label) };
    if ui.button(text).clicked() {
        if armed { ui.ctx().data_mut(|d| d.remove::<f64>(id)); return true; }
        ui.ctx().data_mut(|d| d.insert_temp(id, now));
    }
    if armed { ui.ctx().request_repaint_after(std::time::Duration::from_millis(500)); }
    false
}
/// A copy button's words: "Copied" for a moment after [`copy`] ran for `id`, else `label`. The
/// button itself is the only sign, so nothing else needs to appear.
pub fn copy_label(ui: &egui::Ui, id: &str, label: &'static str) -> &'static str {
    if copied(ui.ctx(), id) { "Copied" } else { label }
}
/// Whether `id` was copied in the last 1.5 s (asks for a frame when it runs out).
pub fn copied(ctx: &egui::Context, id: &str) -> bool {
    let at: Option<f64> = ctx.data(|d| d.get_temp(egui::Id::new(("copied", id))));
    let now = ctx.input(|i| i.time);
    let recent = at.is_some_and(|t| now - t < 1.5);
    if recent { ctx.request_repaint_after(std::time::Duration::from_millis(300)); }
    recent
}
/// Puts `text` on the clipboard and marks `id` as just copied.
pub fn copy(ctx: &egui::Context, id: &str, text: String) {
    ctx.copy_text(text);
    let now = ctx.input(|i| i.time);
    ctx.data_mut(|d| d.insert_temp(egui::Id::new(("copied", id)), now));
}
