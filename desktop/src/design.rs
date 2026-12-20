use eframe::egui::{self, Color32, RichText, Stroke};

pub const ACCENT: Color32 = Color32::from_rgb(10, 255, 182);
pub const BG: Color32 = Color32::from_rgb(6, 8, 11);
/// Raised surfaces: cards, groups, the tab strip.
pub const SURFACE: Color32 = Color32::from_rgb(15, 20, 27);
/// One step above a surface: the chosen row, a field on a card.
pub const RAISED: Color32 = Color32::from_rgb(22, 29, 39);
/// The logo's rear colour. Used only for the brand line under the header.
pub const ORANGE: Color32 = Color32::from_rgb(217, 84, 0);
pub const MUTED: Color32 = Color32::from_rgb(141, 152, 173);
pub const BAD: Color32 = Color32::from_rgb(248, 113, 113);
pub const OK: Color32 = Color32::from_rgb(52, 211, 153);
pub const WARN: Color32 = Color32::from_rgb(251, 191, 36);
pub const TEXT: Color32 = Color32::from_rgb(234, 240, 247);
pub const LINE: Color32 = Color32::from_rgb(35, 44, 57);
/// Text on mint.
pub const ON_ACCENT: Color32 = Color32::from_rgb(4, 17, 12);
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
    ctx.set_fonts(fonts);
    let mut style = (*ctx.style()).clone();
    style.visuals = egui::Visuals::dark();
    style.visuals.panel_fill = BG;
    style.visuals.window_fill = SURFACE;
    style.visuals.extreme_bg_color = Color32::from_rgb(8, 10, 14);
    style.visuals.faint_bg_color = Color32::from_rgb(24, 30, 40);
    style.visuals.selection.bg_fill = Color32::from_rgb(24, 90, 75);
    style.visuals.selection.stroke = Stroke::new(1_f32, ACCENT);
    style.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1_f32, LINE);
    style.visuals.widgets.noninteractive.fg_stroke.color = TEXT;
    style.visuals.widgets.inactive.weak_bg_fill = RAISED;
    style.visuals.widgets.inactive.bg_fill = Color32::from_rgb(26, 33, 44);
    style.visuals.widgets.inactive.bg_stroke = Stroke::new(1_f32, Color32::from_rgb(42, 51, 64));
    style.visuals.widgets.inactive.fg_stroke.color = TEXT;
    style.visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(36, 46, 60);
    style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(36, 46, 60);
    style.visuals.widgets.hovered.bg_stroke = Stroke::new(1_f32, Color32::from_rgb(105, 128, 150));
    style.visuals.widgets.active.bg_fill = Color32::from_rgb(35, 65, 65);
    style.visuals.widgets.active.weak_bg_fill = Color32::from_rgb(35, 65, 65);
    style.visuals.widgets.active.bg_stroke = Stroke::new(1_f32, ACCENT);
    style.visuals.widgets.inactive.corner_radius = 16.into();
    style.visuals.widgets.hovered.corner_radius = 16.into();
    style.visuals.widgets.active.corner_radius = 16.into();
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
    // Secpar has one look. egui follows the system's light or dark mode and keeps a style for each,
    // so with Windows in light mode the default light style (white fields and buttons) took over.
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.set_style_of(egui::Theme::Dark, style.clone());
    ctx.set_style_of(egui::Theme::Light, style);
}
pub fn surface() -> egui::Frame {
    egui::Frame::new()
        .fill(SURFACE)
        .corner_radius(16)
        .inner_margin(12)
}
pub fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).font(display(15.)).color(ON_ACCENT))
        .fill(ACCENT)
        .stroke(Stroke::NONE)
        .corner_radius(CONTROL / 2.)
        .min_size(egui::vec2(144., CONTROL))
}
/// The big Connect: mint pill, display type, a play glyph.
pub fn connect_button(ui: &mut egui::Ui, enabled: bool, height: f32) -> egui::Response {
    let font = display((height * 0.36).round());
    let galley = ui.fonts_mut(|f| f.layout_no_wrap("Connect".into(), font, ON_ACCENT));
    let icon = (height * 0.32).round();
    let width = galley.size().x + icon + height * 0.9 + 8.;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), if enabled { egui::Sense::click() } else { egui::Sense::hover() });
    let fill = if !enabled { Color32::from_rgb(40, 52, 60) } else if response.hovered() { ACCENT.lerp_to_gamma(Color32::WHITE, 0.2) } else { ACCENT };
    ui.painter().rect_filled(rect, (height / 2.) as u8, fill);
    let left = rect.center().x - (icon + 8. + galley.size().x) / 2.;
    crate::icons::paint(ui, crate::icons::Icon::Play, egui::Rect::from_min_size(egui::pos2(left, rect.center().y - icon / 2.), egui::vec2(icon, icon)), ON_ACCENT);
    ui.painter().galley(egui::pos2(left + icon + 8., rect.center().y - galley.size().y / 2.), galley, ON_ACCENT);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, "Connect"));
    if enabled { response.on_hover_cursor(egui::CursorIcon::PointingHand) } else { response }
}

/// How a ping sample is drawn in the bars: its height (0..1) and colour. Fast and steady is a full
/// mint bar; a spike well above the best recent ping is short and amber; a lost probe is a red stub.
pub fn ping_bar(sample: Option<u16>, best: u16) -> (f32, Color32) {
    match sample {
        None => (0.2, BAD),
        Some(ms) => {
            let best = best.max(1) as f32;
            let ms = ms as f32;
            let height = (1. - (ms - best) / (best + 60.)).clamp(0.3, 1.);
            let spike = ms > best + best.max(15.);
            (if spike { height.min(0.45) } else { height }, if spike { WARN } else { ACCENT })
        }
    }
}
/// The ping history as a row of bars, newest at the right, filling `rect`.
pub fn ping_bars(painter: &egui::Painter, rect: egui::Rect, samples: &[Option<u16>], count: usize) {
    let best = samples.iter().flatten().copied().min().unwrap_or(1);
    let gap = (rect.width() / count as f32 * 0.35).clamp(1., 3.);
    let bar = (rect.width() - gap * (count as f32 - 1.)) / count as f32;
    let start = count.saturating_sub(samples.len());
    for i in 0..count {
        let x = rect.left() + i as f32 * (bar + gap);
        let (h, colour) = if i < start { (0.15, LINE) } else { ping_bar(samples[i - start], best) };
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
        painter.rect_filled(egui::Rect::from_min_max(egui::pos2(x, at.y - h), egui::pos2(x + 3., at.y)), 1, if i < level { ACCENT } else { Color32::from_rgb(42, 51, 64) });
    }
    18.
}

/// The line under the header: the logo's mint across, ending in a run of its orange.
pub fn brand_line(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 3.), egui::Sense::hover());
    let orange = egui::Rect::from_min_max(egui::pos2(rect.right() - 120., rect.top()), rect.max);
    ui.painter().rect_filled(rect, 0, ACCENT);
    ui.painter().rect_filled(orange, 0, ORANGE);
}

/// A small pill with a status dot, such as Hosting in the header. Returns its response.
pub fn badge(ui: &mut egui::Ui, text: &str, on: bool) -> egui::Response {
    let font = egui::FontId::proportional(13.);
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text.into(), font, if on { TEXT } else { MUTED }));
    let (rect, response) = ui.allocate_exact_size(egui::vec2(galley.size().x + 36., 32.), egui::Sense::click());
    let fill = if response.hovered() { SURFACE } else { BG };
    ui.painter().rect(rect, 16, fill, Stroke::new(1_f32, LINE), egui::StrokeKind::Inside);
    ui.painter().circle_filled(egui::pos2(rect.left() + 16., rect.center().y), 4., if on { ACCENT } else { Color32::from_rgb(75, 85, 99) });
    ui.painter().galley(egui::pos2(rect.left() + 27., rect.center().y - galley.size().y / 2.), galley, TEXT);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, text));
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The header's update pill, shaped like the hosting badge: a glyph (or a spinner while busy) and
/// a short state. `tint` colours the glyph, the text and, for an update, the outline.
pub fn status_pill(ui: &mut egui::Ui, icon: crate::icons::Icon, busy: bool, text: &str, tint: Color32, outlined: bool) -> egui::Response {
    let font = egui::FontId::proportional(13.);
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text.into(), font, tint));
    let (rect, response) = ui.allocate_exact_size(egui::vec2(galley.size().x + 34., 32.), egui::Sense::click());
    let fill = if response.hovered() { SURFACE } else { BG };
    ui.painter().rect(rect, 16, fill, Stroke::new(1_f32, if outlined { tint } else { LINE }), egui::StrokeKind::Inside);
    let glyph = egui::Rect::from_center_size(egui::pos2(rect.left() + 15., rect.center().y), egui::vec2(15., 15.));
    if busy {
        egui::Spinner::new().size(13.).color(MUTED).paint_at(ui, glyph);
    } else {
        crate::icons::paint(ui, icon, glyph, tint);
    }
    ui.painter().galley(egui::pos2(rect.left() + 27., rect.center().y - galley.size().y / 2.), galley, tint);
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
    let full: f32 = items.iter().map(|(_, l)| ui.fonts_mut(|f| f.layout_no_wrap((*l).into(), bold(13.), TEXT)).size().x + 52.).sum();
    let narrow = full > ui.available_width() - reserve;
    for (index, (icon, label)) in items.iter().enumerate() {
        let on = index == chosen;
        let galley = ui.fonts_mut(|f| f.layout_no_wrap((*label).into(), font.clone(), TEXT));
        let glyph_only = narrow && !on;
        let count = counts.get(index).copied().filter(|n| *n > 0).map(|n| ui.fonts_mut(|f| f.layout_no_wrap(n.to_string(), bold(12.), ACCENT)));
        let extra = count.as_ref().map_or(0., |g| g.size().x + 6.);
        let (rect, mut response) = ui.allocate_exact_size(egui::vec2(if glyph_only { 40. + extra } else { galley.size().x + 50. + extra }, 32.), egui::Sense::click());
        if let Some(g) = count {
            let ink = if on { ON_ACCENT } else { ACCENT };
            ui.painter().galley(egui::pos2(rect.right() - 14. - g.size().x, rect.center().y - g.size().y / 2.), g, ink);
        }
        if glyph_only {
            response = response.on_hover_text(*label);
            let colour = if response.hovered() { TEXT } else { MUTED };
            if response.hovered() { ui.painter().rect_filled(rect, 16, SURFACE); }
            crate::icons::paint(ui, *icon, egui::Rect::from_center_size(egui::pos2(rect.left() + 20., rect.center().y), egui::vec2(15., 15.)), colour);
            response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, on, *label));
            if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() { picked = Some(index); }
            continue;
        }
        let colour = if on { ON_ACCENT } else if response.hovered() { TEXT } else { MUTED };
        if on { ui.painter().rect_filled(rect, 16, ACCENT); }
        else if response.hovered() { ui.painter().rect_filled(rect, 16, SURFACE); }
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
/// A square button showing one Lucide glyph, named on hover and to screen readers.
pub fn icon_button(ui: &mut egui::Ui, icon: crate::icons::Icon, label: &str) -> egui::Response {
    let response = ui.add(egui::Button::new("").min_size(egui::vec2(CONTROL, CONTROL))).on_hover_text(label);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
    crate::icons::paint(ui, icon, egui::Rect::from_center_size(response.rect.center(), egui::vec2(16., 16.)), MUTED);
    response
}
/// A name with an × after it; the whole chip is one button that ends it (a device's session).
/// Named `hover` on hover and to screen readers.
pub fn close_chip(ui: &mut egui::Ui, text: &str, hover: &str, enabled: bool) -> egui::Response {
    let font = egui::FontId::proportional(13.);
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text.to_string(), font, TEXT));
    let size = egui::vec2(galley.size().x + 10. + 6. + 12. + 8., 26.);
    let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let response = response.on_hover_text(hover);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, hover));
    if ui.is_rect_visible(rect) {
        let visuals = ui.style().interact(&response);
        ui.painter().rect(rect, 13., visuals.weak_bg_fill, visuals.bg_stroke, egui::StrokeKind::Inside);
        let text_color = if enabled { TEXT } else { MUTED };
        ui.painter().galley(egui::pos2(rect.left() + 10., rect.center().y - galley.size().y / 2.), galley, text_color);
        let x = egui::Rect::from_center_size(egui::pos2(rect.right() - 14., rect.center().y), egui::vec2(12., 12.));
        crate::icons::paint(ui, crate::icons::Icon::Close, x, if response.hovered() && enabled { WARN } else { MUTED });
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
            ui.label(RichText::new(title).font(display(26.)).color(TEXT));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), actions);
        },
    );
}

/// Back navigation uses the same pinned Lucide artwork as the stream menu.
pub fn back_button(ui:&mut egui::Ui)->bool {
    let response=ui.add_sized([28.,28.],egui::Button::new("").frame(false)).on_hover_text("Back to settings");
    response.widget_info(||egui::WidgetInfo::labeled(egui::WidgetType::Button,true,"Back to settings"));
    crate::icons::paint(ui,crate::icons::Icon::Back,response.rect.shrink(6.),TEXT);
    response.clicked()
}

/// A titled settings group: one surface, its rows inside, full width.
pub fn group<R>(ui: &mut egui::Ui, title: &str, contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    surface()
        .inner_margin(egui::Margin { left: 16, right: 16, top: 12, bottom: 10 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.;
            ui.label(RichText::new(title).font(display(14.)).color(MUTED));
            ui.add_space(4.);
            contents(ui)
        })
        .inner
}

/// A settings section's title as in the mocks: the name large in the display face, a muted line after it.
pub fn section_title(ui: &mut egui::Ui, title: &str, line: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.;
        ui.label(RichText::new(title).font(display(30.)).color(TEXT));
        if !line.is_empty() { ui.add(egui::Label::new(RichText::new(line).size(13.).color(MUTED)).truncate()); }
    });
    ui.add_space(6.);
}

/// A dropdown as wide as its text needs, as in the mocks, never wider than the row allows.
pub fn fit(ui: &egui::Ui, width: f32, text: &str) -> f32 {
    let text_w = ui.fonts_mut(|f| f.layout_no_wrap(text.to_string(), egui::FontId::proportional(14.), TEXT)).size().x;
    (text_w + 44.).clamp(110., width)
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
    let width = ui.available_width();
    let value = value_width(ui);
    ui.allocate_ui_with_layout(egui::vec2(width, CONTROL + 8.), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.allocate_ui_with_layout(egui::vec2((width - value - 8.).max(60.), CONTROL), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            row_label(ui, egui::Label::new(label).truncate());
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), contents).inner
    })
    .inner
}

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
    ui.painter().rect_filled(track, 12, if on { ACCENT } else { Color32::from_rgb(42, 51, 64) });
    let x = if on { track.right() - 12. } else { track.left() + 12. };
    ui.painter().circle_filled(egui::pos2(x, track.center().y), 9., if on { ON_ACCENT } else { MUTED });
    response.changed()
}

/// A row whose value is a switch.
pub fn switch_row(ui: &mut egui::Ui, value: &mut bool, label: &str) -> bool {
    row(ui, label, |ui| switch(ui, value, label))
}

/// A segmented control: one bordered strip, equal parts, the chosen one filled.
/// Returns the new choice when one is clicked.
pub fn segmented(ui: &mut egui::Ui, options: &[&str], chosen: usize) -> Option<usize> {
    let width = ui.available_width();
    let (outer, _) = ui.allocate_exact_size(egui::vec2(width, CONTROL + 4.), egui::Sense::hover());
    let round = (outer.height() / 2.) as u8;
    ui.painter().rect_filled(outer, round, BG);
    let inner = outer.shrink(3.);
    let part = inner.width() / options.len() as f32;
    let mut picked = None;
    for (index, name) in options.iter().enumerate() {
        let rect = egui::Rect::from_min_size(egui::pos2(inner.left() + part * index as f32, inner.top()), egui::vec2(part, inner.height()));
        let response = ui.interact(rect, ui.id().with(("segment", index)), egui::Sense::click());
        let on = index == chosen;
        if on {
            ui.painter().rect_filled(rect, round - 3, ACCENT);
        } else if response.hovered() {
            ui.painter().rect_filled(rect, round - 3, RAISED);
        }
        let size = if ui.fonts_mut(|f| f.layout_no_wrap((*name).into(), egui::FontId::proportional(13.), TEXT).size().x) > part - 8. { 12. } else { 13. };
        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, *name, if on { bold(size) } else { egui::FontId::proportional(size) }, if on { ON_ACCENT } else { TEXT });
        response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, on, *name));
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
    let widths: Vec<f32> = options.iter().enumerate().map(|(i, o)| ui.fonts_mut(|f| f.layout_no_wrap((*o).into(), if i == chosen { bold(12.) } else { font.clone() }, TEXT).size().x) + 20.).collect();
    let h = 28.;
    let (outer, _) = ui.allocate_exact_size(egui::vec2(widths.iter().sum::<f32>() + 6. + 3. * (options.len() as f32 - 1.), h + 6.), egui::Sense::hover());
    ui.painter().rect_filled(outer, 17, BG);
    let mut x = outer.left() + 3.;
    let mut picked = None;
    for (index, name) in options.iter().enumerate() {
        let rect = egui::Rect::from_min_size(egui::pos2(x, outer.top() + 3.), egui::vec2(widths[index], h));
        x += widths[index] + 3.;
        let response = ui.interact(rect, ui.id().with(("pill", index, *name)), egui::Sense::click());
        let on = index == chosen;
        if on { ui.painter().rect_filled(rect, 14, ACCENT); } else if response.hovered() { ui.painter().rect_filled(rect, 14, RAISED); }
        let f = if on { bold(12.) } else { font.clone() };
        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, *name, f, if on { ON_ACCENT } else { TEXT });
        response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, on, *name));
        if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && !on { picked = Some(index); }
    }
    picked
}
/// A settings row whose value is a set of pills, kept at their own width at the right.
pub fn pills_row(ui: &mut egui::Ui, label: &str, options: &[&str], chosen: usize) -> Option<usize> {
    // A narrow window (640 px) has no room for the label beside the pills, which cut it to "Re:".
    // Then the label goes on its own line, with the pills under it at the right.
    let pills_w: f32 = options.iter().map(|o| ui.fonts_mut(|f| f.layout_no_wrap((*o).into(), bold(12.), TEXT).size().x) + 23.).sum::<f32>() + 6.;
    let label_w = ui.fonts_mut(|f| f.layout_no_wrap(label.into(), egui::FontId::proportional(14.), TEXT).size().x);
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
            let w: f32 = options.iter().enumerate().map(|(i, o)| ui.fonts_mut(|f| f.layout_no_wrap((*o).into(), if i == chosen { bold(12.) } else { font.clone() }, TEXT).size().x) + 20.).sum::<f32>()
                + 6. + 3. * (options.len() as f32 - 1.);
            ui.allocate_ui_with_layout(egui::vec2(w, CONTROL + 6.), egui::Layout::left_to_right(egui::Align::Center), |ui| pills(ui, options, chosen)).inner
        }).inner
    }).inner
}
/// Pills when they fit beside the label, a dropdown when they don't (small windows).
pub fn choice_row(ui: &mut egui::Ui, id: &str, label: &str, options: &[&str], chosen: usize) -> Option<usize> {
    let pills_w: f32 = options.iter().map(|o| ui.fonts_mut(|f| f.layout_no_wrap((*o).into(), bold(12.), TEXT).size().x) + 23.).sum::<f32>() + 6.;
    let label_w = ui.fonts_mut(|f| f.layout_no_wrap(label.into(), egui::FontId::proportional(14.), TEXT).size().x);
    if label_w + 16. + pills_w <= ui.available_width() { return pills_row(ui, label, options, chosen); }
    let width = value_width(ui);
    let shown = options.get(chosen).copied().unwrap_or("");
    let mut picked = None;
    row(ui, label, |ui| {
        egui::ComboBox::from_id_salt(id).icon(chevron).width(fit(ui, width, shown)).selected_text(shown).show_ui(ui, |ui| {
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
            ui.painter().text(value.left_center(), egui::Align2::LEFT_CENTER, text, display(15.), ACCENT);
            let (rect, response) = ui.allocate_exact_size(egui::vec2(170., CONTROL), egui::Sense::click_and_drag());
            let track = egui::Rect::from_center_size(rect.center(), egui::vec2(rect.width() - 16., 6.));
            let n = steps.len().max(2) - 1;
            let at = |i: usize| track.left() + track.width() * i as f32 / n as f32;
            ui.painter().rect_filled(track, 3, Color32::from_rgb(42, 51, 64));
            ui.painter().rect_filled(egui::Rect::from_min_max(track.min, egui::pos2(at(chosen), track.max.y)), 3, ACCENT);
            ui.painter().circle_filled(egui::pos2(at(chosen), track.center().y), 8., ACCENT);
            response.widget_info(|| egui::WidgetInfo::slider(true, chosen as f64, label));
            let mut picked = None;
            if let Some(pos) = response.interact_pointer_pos().filter(|_| response.clicked() || response.dragged()) {
                let i = (((pos.x - track.left()) / track.width()) * n as f32).round().clamp(0., n as f32) as usize;
                if i != chosen { picked = Some(i); }
            }
            if response.hovered() {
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
    ACCENT,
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
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, initial, display((size * 0.44).round()), ON_ACCENT);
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
        ui.label(RichText::new(text.to_uppercase()).size(11.).strong().color(MUTED).extra_letter_spacing(0.6));
    });
    ui.add_space(2.);
}

/// A pill text field with a leading search glyph. Returns its response.
pub fn search(ui: &mut egui::Ui, text: &mut String, hint: &str) -> egui::Response { search_with(ui, text, hint, crate::icons::Icon::Search) }
/// A search field with another glyph, such as the add-a-friend person.
pub fn search_with(ui: &mut egui::Ui, text: &mut String, hint: &str, glyph: crate::icons::Icon) -> egui::Response {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, CONTROL), egui::Sense::hover());
    ui.painter().rect_filled(rect, (CONTROL / 2.) as u8, RAISED);
    crate::icons::paint(ui, glyph, egui::Rect::from_center_size(egui::pos2(rect.left() + 18., rect.center().y), egui::vec2(14., 14.)), MUTED);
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
            ui.painter().rect_filled(rect, 14, RAISED);
            ui.painter().rect_filled(egui::Rect::from_min_size(rect.min + egui::vec2(0., 12.), egui::vec2(3., rect.height() - 24.)), 1, ACCENT);
        } else if response.hovered() { ui.painter().rect_filled(rect, 14, SURFACE); }
        crate::icons::paint(ui, *icon, egui::Rect::from_center_size(egui::pos2(rect.left() + 22., rect.center().y), egui::vec2(18., 18.)), if on { ACCENT } else { MUTED });
        let name = ui.fonts_mut(|f| f.layout_no_wrap(label.to_string(), display(15.), TEXT));
        ui.painter().galley(egui::pos2(rect.left() + 42., rect.center().y - name.size().y / 2.), name, TEXT);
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
    let since = ui.ctx().data_mut(|d| *d.get_temp_mut_or(id, now));
    let left = NOTICE_SECS - (now - since);
    if left <= 0.0 {
        ui.ctx().data_mut(|d| d.remove::<f64>(id));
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
            crate::icons::paint(ui, icon, rect, ACCENT);
            ui.add_space(4.);
            let text = text.into();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let out = buttons(ui);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| ui.add(egui::Label::new(text).truncate()));
                out
            }).inner
        }).inner
    }).inner
}

/// Shows `area` with a mint handle, the colour of the primary buttons. egui paints the handle in
/// the widgets' text colour, so that colour is mint only while the bar is drawn; the contents get
/// the normal colours back.
pub fn scroll<R>(ui: &mut egui::Ui, area: egui::ScrollArea, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::scroll_area::ScrollAreaOutput<R> {
    let saved = ui.visuals().widgets.clone();
    // Solid, exactly the buttons' fill; a touch lighter under the pointer, as a button is.
    let w = &mut ui.visuals_mut().widgets;
    w.inactive.fg_stroke.color = ACCENT;
    w.hovered.fg_stroke.color = ACCENT.lerp_to_gamma(Color32::WHITE, 0.25);
    w.active.fg_stroke.color = ACCENT.lerp_to_gamma(Color32::WHITE, 0.25);
    let inner = saved.clone();
    let out = area.show(ui, move |ui| { ui.visuals_mut().widgets = inner; add(ui) });
    ui.visuals_mut().widgets = saved;
    out
}

/// [scroll] for a long list of rows of one height, of which only those in view are laid out.
pub fn scroll_rows(ui: &mut egui::Ui, area: egui::ScrollArea, row_height: f32, rows: usize, add: impl FnOnce(&mut egui::Ui, std::ops::Range<usize>)) {
    let saved = ui.visuals().widgets.clone();
    let w = &mut ui.visuals_mut().widgets;
    w.inactive.fg_stroke.color = ACCENT;
    w.hovered.fg_stroke.color = ACCENT.lerp_to_gamma(Color32::WHITE, 0.25);
    w.active.fg_stroke.color = ACCENT.lerp_to_gamma(Color32::WHITE, 0.25);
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
    egui::Button::new(RichText::new(text).font(display(13.)).color(Color32::from_rgb(242, 105, 94)))
        .fill(Color32::from_rgb(64, 24, 28)).stroke(Stroke::NONE).corner_radius(14).min_size(egui::vec2(72., 28.))
}

/// A transfer's progress: a 6 px mint bar on a dark track, with a soft glow under the filled part.
pub fn progress(ui: &mut egui::Ui, fraction: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 6.), egui::Sense::hover());
    ui.painter().rect_filled(rect, 3., Color32::from_rgb(33, 41, 53));
    let mut fill = rect;
    fill.set_width(rect.width() * fraction.clamp(0., 1.));
    if fill.width() > 0. {
        ui.painter().add(egui::Shadow { offset: [0, 0], blur: 10, spread: 0, color: Color32::from_rgba_unmultiplied(10, 255, 182, 60) }.as_shape(fill, 3.));
        ui.painter().rect_filled(fill, 3., ACCENT);
    }
}

pub fn pill(text: &str, primary: bool) -> egui::Button<'_> {
    let button = if primary { egui::Button::new(RichText::new(text).strong().color(Color32::from_rgb(0, 38, 28))).fill(ACCENT).stroke(Stroke::NONE) }
        else { egui::Button::new(text) };
    button.corner_radius(14).min_size(egui::vec2(72., 28.))
}

#[cfg(test)]
mod tests {
    #[test]
    fn avatar_tints_follow_the_name_as_on_android() {
        // FriendsModelTest checks the same names on Android.
        for (name, index) in [("Jamie", 1), ("Rook", 0), ("Dee", 5), ("Kofi", 6), ("@che", 1), ("CHE", 1)] {
            assert_eq!(super::avatar_tint(name), super::AVATAR_TINTS[index], "{name}");
        }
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
    let text = if armed { RichText::new(again).color(BAD) } else { RichText::new(label) };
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
