use eframe::egui::{self, Color32, RichText, Stroke};

pub const ACCENT: Color32 = Color32::from_rgb(10, 255, 182);
pub const BG: Color32 = Color32::from_rgb(11, 14, 19);
/// Raised surfaces: cards, groups, the tab strip.
pub const SURFACE: Color32 = Color32::from_rgb(21, 26, 34);
/// The logo's rear colour. Used only for the brand line under the header.
pub const ORANGE: Color32 = Color32::from_rgb(217, 84, 0);
pub const MUTED: Color32 = Color32::from_rgb(152, 162, 184);
pub const BAD: Color32 = Color32::from_rgb(248, 113, 113);
pub const OK: Color32 = Color32::from_rgb(52, 211, 153);
pub const WARN: Color32 = Color32::from_rgb(251, 191, 36);
pub const TEXT: Color32 = Color32::from_rgb(230, 234, 242);
pub const LINE: Color32 = Color32::from_rgb(38, 46, 59);
pub const CONTROL: f32 = 32.;

pub fn configure(ctx: &egui::Context) {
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
    style.visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(26, 33, 44);
    style.visuals.widgets.inactive.bg_fill = Color32::from_rgb(26, 33, 44);
    style.visuals.widgets.inactive.bg_stroke = Stroke::new(1_f32, Color32::from_rgb(55, 66, 82));
    style.visuals.widgets.inactive.fg_stroke.color = TEXT;
    style.visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(36, 46, 60);
    style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(36, 46, 60);
    style.visuals.widgets.hovered.bg_stroke = Stroke::new(1_f32, Color32::from_rgb(105, 128, 150));
    style.visuals.widgets.active.bg_fill = Color32::from_rgb(35, 65, 65);
    style.visuals.widgets.active.weak_bg_fill = Color32::from_rgb(35, 65, 65);
    style.visuals.widgets.active.bg_stroke = Stroke::new(1_f32, ACCENT);
    style.visuals.widgets.inactive.corner_radius = 6.into();
    style.visuals.widgets.hovered.corner_radius = 6.into();
    style.visuals.widgets.active.corner_radius = 6.into();
    style.spacing.item_spacing = egui::vec2(8., 8.);
    style.spacing.button_padding = egui::vec2(12., 7.);
    style.spacing.interact_size.y = CONTROL;
    // A plain bar in its own gutter. The default floating one is thin and lies over the controls.
    // Only the handle shows, no track, and it keeps clear of the frame's edge.
    style.spacing.scroll = egui::style::ScrollStyle::solid();
    style.spacing.scroll.bar_width = 6.;
    style.spacing.scroll.bar_inner_margin = 8.;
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
        .stroke(Stroke::new(1_f32, LINE))
        .corner_radius(10)
        .inner_margin(12)
}
pub fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).strong().color(Color32::from_rgb(0, 38, 28)))
        .fill(ACCENT)
        .stroke(Stroke::NONE)
        .corner_radius(CONTROL / 2.)
        .min_size(egui::vec2(144., CONTROL))
}

/// The line under the header: a short run of the logo's mint, then its orange, then the rule.
pub fn brand_line(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 2.), egui::Sense::hover());
    let mint = egui::Rect::from_min_size(rect.min, egui::vec2(96., 2.));
    let orange = egui::Rect::from_min_size(egui::pos2(mint.right(), rect.top()), egui::vec2(48., 2.));
    ui.painter().rect_filled(rect, 0, LINE);
    ui.painter().rect_filled(mint, 0, ACCENT);
    ui.painter().rect_filled(orange, 0, ORANGE);
}

/// A small pill with a status dot, such as Hosting in the header. Returns its response.
pub fn badge(ui: &mut egui::Ui, text: &str, on: bool) -> egui::Response {
    let font = egui::FontId::proportional(13.);
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text.into(), font, if on { TEXT } else { MUTED }));
    let (rect, response) = ui.allocate_exact_size(egui::vec2(galley.size().x + 34., 30.), egui::Sense::click());
    let fill = if response.hovered() { Color32::from_rgb(28, 35, 46) } else { SURFACE };
    ui.painter().rect(rect, 15, fill, Stroke::new(1_f32, LINE), egui::StrokeKind::Inside);
    ui.painter().circle_filled(egui::pos2(rect.left() + 15., rect.center().y), 3.5, if on { ACCENT } else { Color32::from_rgb(75, 85, 99) });
    ui.painter().galley(egui::pos2(rect.left() + 25., rect.center().y - galley.size().y / 2.), galley, TEXT);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, text));
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The main sections as pills in one strip. Returns the index clicked, if any.
pub fn tabs(ui: &mut egui::Ui, labels: &[&str], chosen: usize) -> Option<usize> {
    let font = egui::FontId::proportional(13.);
    let widths: Vec<f32> = labels.iter().map(|l| ui.fonts_mut(|f| f.layout_no_wrap((*l).into(), font.clone(), TEXT).size().x) + 24.).collect();
    let (outer, _) = ui.allocate_exact_size(egui::vec2(widths.iter().sum::<f32>() + 6. + 4. * (labels.len() as f32 - 1.), 32.), egui::Sense::hover());
    ui.painter().rect(outer, 8, SURFACE, Stroke::new(1_f32, LINE), egui::StrokeKind::Inside);
    let mut x = outer.left() + 3.;
    let mut picked = None;
    for (index, label) in labels.iter().enumerate() {
        let rect = egui::Rect::from_min_size(egui::pos2(x, outer.top() + 3.), egui::vec2(widths[index], outer.height() - 6.));
        x += widths[index] + 4.;
        let response = ui.interact(rect, ui.id().with(("tab", index)), egui::Sense::click());
        let on = index == chosen;
        if on { ui.painter().rect_filled(rect, 6, Color32::from_rgb(37, 45, 58)); }
        else if response.hovered() { ui.painter().rect_filled(rect, 6, Color32::from_rgb(28, 35, 46)); }
        let galley = ui.fonts_mut(|f| f.layout_no_wrap((*label).into(), font.clone(), if on { TEXT } else { MUTED }));
        let pos = rect.center() - galley.size() / 2.;
        ui.painter().galley(pos, galley, TEXT);
        response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, on, *label));
        // The chosen tab still answers: from a page under it, such as Files, it goes back up.
        if response.clicked() { picked = Some(index); }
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
pub fn dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(8., 8.), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 3., color);
}

pub fn page_header(ui: &mut egui::Ui, title: &str, actions: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), 32.),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.heading(title);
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
        .inner_margin(egui::Margin { left: 12, right: 12, top: 10, bottom: 12 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.;
            ui.label(RichText::new(title).size(12.).color(MUTED));
            ui.add_space(2.);
            contents(ui)
        })
        .inner
}

/// How wide the value of a settings row is: about half the row, within limits.
pub fn value_width(ui: &egui::Ui) -> f32 {
    (ui.available_width() * 0.5).clamp(120., 220.)
}

/// One settings row: the label at the left, its control at the right edge.
pub fn row<R>(ui: &mut egui::Ui, label: &str, contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let width = ui.available_width();
    let value = value_width(ui);
    ui.allocate_ui_with_layout(egui::vec2(width, CONTROL + 8.), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.allocate_ui_with_layout(egui::vec2((width - value - 8.).max(60.), CONTROL), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.add(egui::Label::new(label).truncate());
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), contents).inner
    })
    .inner
}

/// An on and off switch. Returns true when it was flipped.
pub fn switch(ui: &mut egui::Ui, value: &mut bool, label: &str) -> bool {
    let (rect, mut response) = ui.allocate_exact_size(egui::vec2(34., 28.), egui::Sense::click());
    if response.clicked() {
        *value = !*value;
        response.mark_changed();
    }
    let on = *value;
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), on, label));
    let track = egui::Rect::from_center_size(rect.center(), egui::vec2(32., 18.));
    ui.painter().rect_filled(track, 9, if on { ACCENT } else { Color32::from_rgb(62, 73, 87) });
    let x = if on { track.right() - 9. } else { track.left() + 9. };
    ui.painter().circle_filled(egui::pos2(x, track.center().y), 6., if on { Color32::from_rgb(7, 38, 30) } else { Color32::from_rgb(205, 216, 226) });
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
    ui.painter().rect(outer, round, SURFACE, Stroke::new(1_f32, LINE), egui::StrokeKind::Inside);
    let inner = outer.shrink(2.);
    let part = inner.width() / options.len() as f32;
    let mut picked = None;
    for (index, name) in options.iter().enumerate() {
        let rect = egui::Rect::from_min_size(egui::pos2(inner.left() + part * index as f32, inner.top()), egui::vec2(part, inner.height()));
        let response = ui.interact(rect, ui.id().with(("segment", index)), egui::Sense::click());
        let on = index == chosen;
        if on {
            ui.painter().rect_filled(rect, round - 2, Color32::from_rgb(37, 45, 58));
        } else if response.hovered() {
            ui.painter().rect_filled(rect, round - 2, Color32::from_rgb(29, 36, 47));
        }
        let size = if ui.fonts_mut(|f| f.layout_no_wrap((*name).into(), egui::FontId::proportional(13.), TEXT).size().x) > part - 8. { 12. } else { 13. };
        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, *name, egui::FontId::proportional(size), if on { ACCENT } else { MUTED });
        response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, on, *name));
        if response.clicked() && !on {
            picked = Some(index);
        }
    }
    picked
}

/// A round initial, for the account and for friends.
pub fn avatar(ui: &mut egui::Ui, name: &str, size: f32, sense: egui::Sense) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(size, size), sense);
    let fill = if response.hovered() && sense.senses_click() { Color32::from_rgb(41, 51, 66) } else { Color32::from_rgb(31, 39, 51) };
    ui.painter().circle_filled(rect.center(), size / 2., fill);
    let initial: String = name.trim_start_matches('@').chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, initial, egui::FontId::proportional((size * 0.42).round()), TEXT);
    response
}

/// A small upper-case heading over a part of a list, such as Yours or Friends.
pub fn list_heading(ui: &mut egui::Ui, text: &str) {
    ui.add_space(6.);
    ui.horizontal(|ui| {
        ui.add_space(10.);
        ui.label(RichText::new(text.to_uppercase()).size(11.).strong().color(MUTED).extra_letter_spacing(0.6));
    });
    ui.add_space(2.);
}

/// A pill text field with a leading search glyph. Returns its response.
pub fn search(ui: &mut egui::Ui, text: &mut String, hint: &str) -> egui::Response {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, CONTROL), egui::Sense::hover());
    ui.painter().rect(rect, (CONTROL / 2.) as u8, Color32::from_rgb(8, 10, 14), Stroke::new(1_f32, LINE), egui::StrokeKind::Inside);
    crate::icons::paint(ui, crate::icons::Icon::Search, egui::Rect::from_center_size(egui::pos2(rect.left() + 18., rect.center().y), egui::vec2(14., 14.)), MUTED);
    let field = egui::Rect::from_min_max(egui::pos2(rect.left() + 30., rect.top()), egui::pos2(rect.right() - 10., rect.bottom()));
    ui.put(field, egui::TextEdit::singleline(text).hint_text(hint).frame(false).vertical_align(egui::Align::Center).margin(egui::vec2(2., 0.)))
}

/// Settings sections down the left: an icon and a name, the chosen one filled.
pub fn side_nav(ui: &mut egui::Ui, items: &[(crate::icons::Icon, &str)], chosen: usize) -> Option<usize> {
    let mut picked = None;
    for (index, (icon, label)) in items.iter().enumerate() {
        let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 36.), egui::Sense::click());
        let on = index == chosen;
        if on { ui.painter().rect_filled(rect, 8, Color32::from_rgb(28, 35, 47)); }
        else if response.hovered() { ui.painter().rect_filled(rect, 8, Color32::from_rgb(22, 28, 37)); }
        crate::icons::paint(ui, *icon, egui::Rect::from_center_size(egui::pos2(rect.left() + 18., rect.center().y), egui::vec2(16., 16.)), if on { ACCENT } else { MUTED });
        ui.painter().text(egui::pos2(rect.left() + 36., rect.center().y), egui::Align2::LEFT_CENTER, *label,
            if on { egui::FontId::new(13., egui::FontFamily::Proportional) } else { egui::FontId::proportional(13.) }, if on { TEXT } else { MUTED });
        response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, on, *label));
        if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && !on { picked = Some(index); }
        ui.add_space(2.);
    }
    picked
}

/// An in-app banner: a glyph, a line of text and its buttons at the right, on one surface.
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
pub fn pill(text: &str, primary: bool) -> egui::Button<'_> {
    let button = if primary { egui::Button::new(RichText::new(text).strong().color(Color32::from_rgb(0, 38, 28))).fill(ACCENT).stroke(Stroke::NONE) }
        else { egui::Button::new(text) };
    button.corner_radius(14).min_size(egui::vec2(72., 28.))
}

#[cfg(test)]
mod tests {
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
