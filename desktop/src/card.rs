//! One computer card. Names wrap instead of being cut, and the preview sits beside the text so
//! a card with a picture is only as tall as the picture.
use crate::{design, previews, scripts};
use eframe::egui::{self, Color32, RichText};

/// Width of the Connect button.
const BUTTON: f32 = 144.;
/// Width kept for a trailing menu button.
const MENU: f32 = 40.;
/// The menu button as drawn, measured in a screenshot. A card without a menu leaves this much room.
const MENU_DRAWN: f32 = 38.;
const MARGIN: f32 = 8.;
const NAME: f32 = 14.;
const SMALL: f32 = 12.;
/// Never narrower than this, so a very small window wraps the name instead of losing it.
const MIN_TEXT: f32 = 48.;

pub struct Card<'a> {
    pub name: &'a str,
    pub status: Option<(&'a str, Color32)>,
    pub platform: &'a str,
    pub preview: Option<&'a previews::Pic>,
    /// `Some(enabled)` shows the Connect button.
    pub connect: Option<bool>,
    /// The computer sleeps and can be woken: the button says Wake.
    pub wake: bool,
    /// Show the Files action for owned and manually paired computers.
    pub files: Option<bool>,
    /// A trailing "..." menu, drawn by the caller.
    pub menu: Option<&'a mut dyn FnMut(&mut egui::Ui)>,
}

impl Card<'_> {
    fn verb(&self) -> &'static str { if self.wake { "Wake" } else { "Connect" } }
}

#[derive(Default)]
pub struct Action { pub connect: bool, pub files: bool }

/// Draws the computer actions in the same row on narrow and wide cards.
pub fn show(ui: &mut egui::Ui, card: Card) -> Action {
    if ui.available_width()<520. {return vertical(ui,card);}
    let mut clicked = Action::default();
    design::surface().inner_margin(MARGIN as i8).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let gap = ui.spacing().item_spacing.x;
        let platform_w = if card.platform.is_empty() {
            0.
        } else {
            ui.fonts_mut(|f| f.layout_no_wrap(card.platform.into(), egui::FontId::proportional(SMALL), design::c().muted).size().x) + gap
        };
        // Every card keeps the slot of the menu button, used or not, so Connect sits in the same place on all of them.
        let right = platform_w + if card.connect.is_some() { BUTTON + gap } else { 0. } + if card.files.is_some() { 72. + gap } else { 0. } + MENU + gap;
        let thumb = if card.preview.is_some() { previews::WIDTH + gap } else { 0. };
        let text_w = (ui.available_width() - thumb - 8. - gap - right).max(MIN_TEXT);
        let name_h = ui
            .fonts_mut(|f| f.layout(card.name.into(), egui::FontId::proportional(NAME), design::c().text, text_w))
            .size()
            .y;
        let status_h = card.status.map_or(0., |_| ui.fonts_mut(|f| f.row_height(&egui::FontId::proportional(SMALL))) + 2.);
        let text_h = name_h + status_h;
        let row_h = text_h.max(if card.preview.is_some() { previews::HEIGHT } else { design::CONTROL });
        ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), row_h), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            design::dot(ui, card.status.map_or(design::c().accent, |(_, color)| color));
            if let Some(texture) = card.preview {
                previews::show(ui, texture);
            }
            ui.allocate_ui_with_layout(egui::vec2(text_w, row_h), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_width(text_w);
                ui.spacing_mut().item_spacing.y = 2.;
                ui.add_space((row_h - text_h) / 2.);
                ui.add(egui::Label::new(RichText::new(scripts::shown(card.name)).strong()).wrap());
                if let Some((status, _)) = card.status {
                    ui.label(RichText::new(status).size(SMALL).color(design::c().muted));
                }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(menu) = card.menu {
                    menu(ui);
                } else {
                    ui.add_space(MENU_DRAWN + ui.spacing().item_spacing.x);
                }
                if let Some(enabled) = card.files {
                    clicked.files = ui.add_enabled(enabled, egui::Button::new("Files").min_size(egui::vec2(72., design::CONTROL))).on_hover_text("Browse and transfer files").clicked();
                }
                if let Some(enabled) = card.connect {
                    clicked.connect = ui.add_enabled(enabled, design::primary("Connect")).clicked();
                }
                if !card.platform.is_empty() {
                    ui.label(RichText::new(card.platform).size(SMALL).color(design::c().muted));
                }
            });
        });
    });
    clicked
}

/// Narrowest a tile gets before the grid drops a column.
pub const TILE_MIN: f32 = 180.;
/// Space between tiles, across and down.
pub const TILE_GAP: f32 = 12.;

/// How many tiles fit across `width`, and how wide each one is.
pub fn columns(width: f32) -> (usize, f32) {
    let count = ((width + TILE_GAP) / (TILE_MIN + TILE_GAP)).floor().max(1.) as usize;
    (count, (width - TILE_GAP * (count - 1) as f32) / count as f32)
}

/// One computer as a tile: its screen on top, then its name and state. The
/// screen is a button too: clicking it connects. Connect sits beside the name, Files in the menu.
pub fn tile(ui: &mut egui::Ui, mut card: Card, width: f32) -> Action {
    let mut clicked = Action::default();
    let can_connect = card.connect == Some(true);
    // The frame's own line and margin, on both sides.
    let inner = width - 4.;
    // A narrow tile keeps its name readable: Connect goes under it instead of beside it.
    let stacked = width < 280.;
    let screen_h = (inner * 9. / 16.).round();
    let colour = card.status.map_or(design::c().accent, |(_, c)| c);
    egui::Frame::new().fill(design::c().surface).stroke(egui::Stroke::new(1., design::c().line)).corner_radius(10).inner_margin(1).show(ui, |ui| {
        ui.set_width(inner);
        ui.vertical(|ui| {
        ui.set_width(inner);
        ui.spacing_mut().item_spacing = egui::vec2(8., 0.);
        let sense = if can_connect { egui::Sense::click() } else { egui::Sense::hover() };
        let (rect, response) = ui.allocate_exact_size(egui::vec2(inner, screen_h), sense);
        let top = egui::CornerRadius { nw: 9, ne: 9, sw: 0, se: 0 };
        ui.painter().rect_filled(rect, top, design::c().bg);
        match card.preview {
            Some(pic) => {
                ui.painter().image(pic.fit(ui.ctx(), rect.width()).id(), rect, egui::Rect::from_min_max(egui::pos2(0., 0.), egui::pos2(1., 1.)), Color32::WHITE);
            }
            None => {
                let tint = if can_connect { design::c().muted } else { design::c().line };
                crate::icons::paint(ui, crate::icons::Icon::Display, egui::Rect::from_center_size(rect.center(), egui::vec2(32., 32.)), tint);
            }
        }
        if can_connect && response.hovered() {
            ui.painter().rect_filled(rect, top, Color32::from_black_alpha(60));
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        clicked.connect = can_connect && response.clicked();
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, can_connect, format!("{} {}", if card.wake { "Wake" } else { "Connect to" }, card.name)));

        egui::Frame::new().inner_margin(egui::Margin { left: 10, right: 6, top: 8, bottom: 8 }).show(ui, |ui| {
            ui.set_width(inner - 16.);
            ui.horizontal(|ui| {
                ui.set_min_height(design::CONTROL);
                design::dot(ui, colour);
                let label = card.verb();
                let button_w = ui.fonts_mut(|f| f.layout_no_wrap(label.into(), design::bold(13.), design::c().text)).size().x + 24.;
                let files_w = if card.connect.is_some() && !stacked { button_w + 8. } else { 0. } + if card.menu.is_some() { MENU } else { 0. };
                ui.allocate_ui_with_layout(egui::vec2(ui.available_width() - files_w, design::CONTROL), egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 1.;
                    ui.add(egui::Label::new(RichText::new(scripts::shown(card.name)).size(NAME).strong()).truncate());
                    let second = match (card.status, card.platform.is_empty()) {
                        (Some((status, _)), false) if !status.is_empty() => format!("{status} · {}", card.platform),
                        (Some(_), false) => card.platform.to_string(),
                        (Some((status, _)), true) => status.to_string(),
                        (None, _) => card.platform.to_string(),
                    };
                    ui.add(egui::Label::new(RichText::new(second).size(SMALL).color(design::c().muted)).truncate());
                });
                if card.connect.is_some() || card.menu.is_some() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(menu) = card.menu.as_mut() {
                            menu(ui);
                        }
                        if let Some(enabled) = card.connect.filter(|_| !stacked) {
                            clicked.connect |= ui.add_enabled(enabled, design::pill(label, true).min_size(egui::vec2(button_w, 30.))).clicked();
                        }
                    });
                }
            });
            if let Some(enabled) = card.connect.filter(|_| stacked) {
                ui.add_space(6.);
                let wide = design::pill(card.verb(), true).min_size(egui::vec2(ui.available_width() - 4., 30.));
                ui.allocate_ui_with_layout(egui::vec2(ui.available_width() - 4., 32.), egui::Layout::top_down(egui::Align::Center), |ui| {
                    clicked.connect |= ui.add_enabled(enabled, wide).clicked();
                });
            }
        });
        });
    });
    clicked
}

/// One line of text cut to `width` with an ellipsis.
fn one_line(ui: &egui::Ui, text: &str, size: f32, color: Color32, width: f32) -> std::sync::Arc<egui::Galley> {
    one_line_font(ui, text, egui::FontId::proportional(size), color, width)
}

/// Height of one row in the computer list.
pub const ROW: f32 = 58.;

/// One computer in the list beside the large preview: a small screen, the name and its state.
/// Clicking selects it, a double click connects.
pub fn row(ui: &mut egui::Ui, name: &str, status: &str, colour: Color32, preview: Option<&previews::Pic>, selected: bool, enabled: bool, ping: Option<u16>) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), egui::Sense::click());
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, 14, design::c().raised);
        painter.rect_filled(egui::Rect::from_min_size(rect.min + egui::vec2(0., 12.), egui::vec2(3., rect.height() - 24.)), 1, design::c().accent);
    } else if response.hovered() {
        painter.rect_filled(rect, 14, design::c().surface);
    }
    let screen = egui::Rect::from_min_size(egui::pos2(rect.left() + 12., rect.center().y - 17.), egui::vec2(56., 34.));
    painter.rect_filled(screen, 7, design::c().screen);
    match preview {
        Some(pic) => {
            let texture = pic.fit(ui.ctx(), screen.width().max(screen.height() * 16. / 9.));
            let [w, h] = texture.size();
            let uv = crate::previews::cover_uv_for(w, h, screen.width() / screen.height());
            egui::Image::new(texture).uv(uv).corner_radius(7).paint_at(ui, screen);
        }
        None => crate::icons::paint(ui, crate::icons::Icon::Display, egui::Rect::from_center_size(screen.center(), egui::vec2(14., 14.)), if enabled { design::c().muted } else { design::c().line }),
    }
    let text_x = screen.right() + 10.;
    // A ping shows as the signal glyph alone (the big card has the number); without one, the state's dot.
    let right_w = match ping {
        Some(ms) => {
            design::signal(ui.painter(), egui::pos2(rect.right() - 28., rect.center().y + 6.), 12., design::signal_level(ms));
            34.
        }
        None => {
            ui.painter().circle_filled(egui::pos2(rect.right() - 14., rect.center().y), 3.5, colour);
            24.
        }
    };
    let text_w = rect.right() - right_w - 4. - text_x;
    let name_g = one_line_font(ui, name, design::display(15.), if enabled { design::c().text } else { design::c().muted }, text_w);
    let status_g = one_line(ui, status, 11., design::c().muted, text_w);
    let top = rect.center().y - (name_g.size().y + status_g.size().y) / 2.;
    ui.painter().galley(egui::pos2(text_x, top), name_g.clone(), design::c().text);
    ui.painter().galley(egui::pos2(text_x, top + name_g.size().y), status_g, design::c().muted);
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, name));
    if response.hovered() { ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand); }
    response
}

/// A person in a list: a round initial, the name and a line under it.
pub fn person(ui: &mut egui::Ui, name: &str, sub: &str, sub_colour: Color32, selected: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 48.), egui::Sense::click());
    let painter = ui.painter();
    if selected {
        painter.rect(rect, 8, design::c().raised, egui::Stroke::new(1_f32, design::c().button_line), egui::StrokeKind::Inside);
    } else if response.hovered() {
        painter.rect_filled(rect, 8, design::c().surface);
    }
    let centre = egui::pos2(rect.left() + 25., rect.center().y);
    painter.circle_filled(centre, 15., design::c().track);
    let initial: String = name.trim_start_matches('@').chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
    painter.text(centre, egui::Align2::CENTER_CENTER, initial, egui::FontId::proportional(13.), design::c().text);
    let text_x = rect.left() + 50.;
    let text_w = rect.right() - 10. - text_x;
    let name_g = one_line(ui, name, 13., design::c().text, text_w);
    let sub_g = one_line(ui, sub, 12., sub_colour, text_w);
    let top = rect.center().y - (name_g.size().y + sub_g.size().y + 1.) / 2.;
    ui.painter().galley(egui::pos2(text_x, top), name_g.clone(), design::c().text);
    ui.painter().galley(egui::pos2(text_x, top + name_g.size().y + 1.), sub_g, sub_colour);
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, name));
    if response.hovered() { ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand); }
    response
}

/// The ping readout under a name: the bars, the latest round trip large, and `line` beside it.
/// Draws nothing but `line` when there is no ping yet. Returns the width used.
fn ping_readout(ui: &egui::Ui, at: egui::Pos2, pings: &[Option<u16>], bar_h: f32, line: &str, max_w: f32) -> f32 {
    let latest = pings.iter().rev().flatten().next().copied();
    let mut x = at.x;
    if let Some(ms) = latest {
        let bars = egui::Rect::from_min_max(egui::pos2(x, at.y - bar_h), egui::pos2(x + bar_h * 4.8, at.y));
        design::ping_bars(ui.painter(), bars, pings, previews::PING_HISTORY);
        x = bars.right() + 12.;
        let big = ui.fonts_mut(|f| f.layout_no_wrap(format!("{ms} ms"), design::display((bar_h * 0.8).round()), design::c().accent));
        let small = one_line(ui, line, 11., design::c().muted, (max_w - (x - at.x)).max(40.));
        let top = at.y - bar_h / 2. - (big.size().y + small.size().y) / 2.;
        ui.painter().galley(egui::pos2(x, top), big.clone(), design::c().accent);
        ui.painter().galley(egui::pos2(x, top + big.size().y - 2.), small.clone(), design::c().muted);
        x += big.size().x.max(small.size().x);
    } else {
        let small = one_line(ui, line, 13., design::c().muted, max_w);
        ui.painter().galley(egui::pos2(x, at.y - bar_h / 2. - small.size().y / 2.), small.clone(), design::c().muted);
        x += small.size().x;
    }
    x - at.x
}

/// The chosen computer at full size: its screen with a mint ring, the stream quality over its top
/// corner (drawn by the caller), and on a dark band its name large, the ping bars and Connect.
pub fn pane(ui: &mut egui::Ui, mut card: Card, last: bool, pings: &[Option<u16>], quality: &mut dyn FnMut(&mut egui::Ui)) -> Action {
    let mut clicked = Action::default();
    let can_connect = card.connect == Some(true);
    let width = ui.available_width();
    // Fill the column down to the status bar, as in the mock, but never taller than it is wide.
    // The visible area's bottom, so this works inside a scroll area too.
    let room = ui.clip_rect().bottom() - ui.cursor().top();
    // In a short window (640×400) the card shrinks to what is left, with a slimmer band, so
    // Connect stays on screen instead of under the status bar.
    let height = if room.is_finite() { (room - 28.).min(width * 0.95).max(150.) } else { (width * 9. / 16.).clamp(240., 420.) }.round();
    let compact = height < 280.;
    let sense = if can_connect { egui::Sense::click() } else { egui::Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), sense);
    const R: u8 = 20;
    // A soft mint glow under the card, the mock's box-shadow.
    ui.painter().add(egui::epaint::Shadow { offset: [0, 8], blur: 28, spread: 0, color: design::glow(design::c().accent, 26) }.as_shape(rect, R));
    ui.painter().rect_filled(rect, R, design::c().screen);
    match card.preview {
        Some(pic) => {
            // The screen fills the card above the band, as in the mock; the band sits below it, not over it.
            let shot = egui::Rect::from_min_max(rect.min, egui::pos2(rect.right(), rect.bottom() - if compact { 78. } else { 130. }));
            let texture = pic.fit(ui.ctx(), shot.width().max(shot.height() * 16. / 9.));
            let [w, h] = texture.size();
            let uv = crate::previews::cover_uv_for(w, h, shot.width() / shot.height());
            egui::Image::new(texture).uv(uv).corner_radius(egui::CornerRadius { nw: R, ne: R, sw: 0, se: 0 }).paint_at(ui, shot);
        }
        None if !compact => crate::icons::paint(ui, crate::icons::Icon::Display, egui::Rect::from_center_size(rect.center() - egui::vec2(0., 50.), egui::vec2(44., 44.)), if can_connect { design::c().muted } else { design::c().line }),
        None => {}
    }
    // The band: name, ping and Connect sit on the picture, so the screen stays the largest thing.
    // A short window gives the picture the room: a slimmer band, a smaller name and button.
    let band_h = if compact { 78. } else { 130. };
    let band = egui::Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - band_h), rect.max);
    let solid = design::c().band;
    ui.painter().rect_filled(band, egui::CornerRadius { nw: 0, ne: 0, sw: R, se: R }, solid);
    // Connect at the band's right.
    let connect_h: f32 = if compact { 36. } else { 48. };
    let pad = if compact { 12. } else { 20. };
    let mut connect_w = 0.;
    if let Some(enabled) = card.connect {
        let probe = ui.fonts_mut(|f| f.layout_no_wrap(card.verb().into(), design::display((connect_h * 0.36).round()), design::c().on_accent)).size().x;
        connect_w = probe + (connect_h * 0.32).round() + connect_h * 0.9 + 8.;
        let at = egui::Rect::from_min_size(egui::pos2(band.right() - pad - connect_w, band.bottom() - pad - connect_h), egui::vec2(connect_w, connect_h));
        let r = ui.scope_builder(egui::UiBuilder::new().max_rect(at), |ui| design::connect_button(ui, card.verb(), enabled, connect_h)).inner;
        clicked.connect |= r.clicked();
        connect_w += 20.;
    }
    let text_w = band.width() - 40. - connect_w;
    let name_top = band.top() + if compact { 6. } else { 14. };
    let name_y = name_top + if last { 10. } else { 4. };
    let connect_top = band.bottom() - pad - connect_h;
    let fit_name = |ui: &egui::Ui, name_w: f32| {
        let mut size: f32 = if compact { 26. } else { 44. };
        loop {
            let g = ui.fonts_mut(|f| f.layout_no_wrap(scripts::shown(card.name).into_owned(), design::display(size), design::c().text));
            if g.size().x <= name_w || size <= 22. { break if g.size().x <= name_w { g } else { one_line_font(ui, card.name, design::display(size), design::c().text, name_w) }; }
            size -= 2.;
        }
    };
    // The name may run over Connect's column only while it stays above the button.
    let mut name_g = fit_name(ui, band.width() - 40.);
    if card.connect.is_some() && name_y + name_g.size().y - 6. > connect_top && name_g.size().x > text_w {
        name_g = fit_name(ui, text_w);
    }
    if last {
        let label = one_line(ui, "JUMP BACK IN", 10., design::c().accent, 200.);
        ui.painter().galley(egui::pos2(band.left() + 22., name_top - 2.), label, design::c().accent);
    }
    ui.painter().galley(egui::pos2(band.left() + 20., name_y), name_g, design::c().text);
    let second = match (card.status, card.platform.is_empty()) {
        (Some((status, _)), false) if !status.is_empty() => format!("{status} · {}", card.platform),
        (Some(_), false) => card.platform.to_string(),
        (Some((status, _)), true) => status.to_string(),
        (None, _) => card.platform.to_string(),
    };
    ping_readout(ui, egui::pos2(band.left() + 22., band.bottom() - if compact { 14. } else { 22. }), pings, if compact { 18. } else { 24. }, &second, text_w);
    ui.painter().rect_stroke(rect, R, egui::Stroke::new(if can_connect { 2_f32 } else { 1_f32 }, if can_connect { design::c().accent } else { design::c().line }), egui::StrokeKind::Inside);
    // Quality over the top-left corner, Files and the menu over the top-right one.
    {
        // The picker draws its own dark track, as in the mock.
        let q = egui::Rect::from_min_size(rect.min + egui::vec2(16., 11.), egui::vec2((rect.width() - 146.).max(100.), design::CONTROL + 6.));
        ui.scope_builder(egui::UiBuilder::new().max_rect(q).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| quality(ui));
    }
    let tools = egui::Rect::from_min_max(egui::pos2(rect.right() - 120., rect.top() + 14.), egui::pos2(rect.right() - 16., rect.top() + 14. + design::CONTROL));
    ui.scope_builder(egui::UiBuilder::new().max_rect(tools).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
        if let Some(menu) = card.menu.as_mut() { menu(ui); }
        if let Some(enabled) = card.files {
            clicked.files |= ui.add_enabled(enabled, design::pill("Files", false).min_size(egui::vec2(0., 30.))).clicked();
        }
    });
    if can_connect && response.hovered() { ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand); }
    clicked.connect |= can_connect && response.double_clicked();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, can_connect, format!("{} {}", if card.wake { "Wake" } else { "Connect to" }, card.name)));
    clicked
}
fn one_line_font(ui: &egui::Ui, text: &str, font: egui::FontId, color: Color32, width: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(scripts::shown(text).into_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(10.));
    ui.fonts_mut(|f| f.layout_job(job))
}

/// Android's card order: identity, preview, then the connection action.
fn vertical(ui:&mut egui::Ui,mut card:Card)->Action {
    let mut clicked=Action::default();
    design::surface().inner_margin(12).show(ui,|ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y=8.;
        ui.horizontal_top(|ui| {
            design::dot(ui,card.status.map_or(design::c().accent,|(_,color)|color));
            let platform=ui.fonts_mut(|fonts|fonts.layout_no_wrap(card.platform.into(),egui::FontId::proportional(SMALL),design::c().muted).size().x);
            let right=platform+if card.menu.is_some(){MENU}else{0.}+ui.spacing().item_spacing.x;
            let width=(ui.available_width()-right).max(MIN_TEXT);
            ui.allocate_ui_with_layout(egui::vec2(width,36.),egui::Layout::top_down(egui::Align::Min),|ui| {
                ui.set_width(width);
                ui.add(egui::Label::new(RichText::new(scripts::shown(card.name)).size(NAME).strong()).wrap());
                if let Some((status,_))=card.status {ui.add(egui::Label::new(RichText::new(status).size(SMALL).color(design::c().muted)).wrap());}
            });
            if !card.platform.is_empty(){ui.label(RichText::new(card.platform).size(SMALL).color(design::c().muted));}
            if let Some(menu)=card.menu.as_mut(){menu(ui);}
        });
        if let Some(pic)=card.preview {
            let width=ui.available_width().min(360.);
            ui.add(egui::Image::new(pic.fit(ui.ctx(),width)).fit_to_exact_size(egui::vec2(width,width*9./16.)));
        }
        if let Some(enabled)=card.connect {
            ui.horizontal(|ui| {
                let width=ui.available_width()-if card.files.is_some(){80.+ui.spacing().item_spacing.x}else{0.};
                clicked.connect=ui.add_enabled_ui(enabled,|ui|ui.add_sized([width,design::CONTROL],design::primary("Connect"))).inner.clicked();
                if let Some(enabled)=card.files {
                    clicked.files=ui.add_enabled_ui(enabled,|ui|ui.add_sized([80.,design::CONTROL],egui::Button::new("Files"))).inner.on_hover_text("Browse and transfer files").clicked();
                }
            });
        }
    });
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Height of one card drawn `width` wide.
    fn height(width: f32, name: &str, preview: bool) -> f32 {
        let ctx = egui::Context::default();
        design::configure(&ctx);
        let texture = previews::Pic::load(&ctx, "t", previews::Picture::single(egui::ColorImage::example()));
        let mut out = 0.;
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0., 0.), egui::vec2(width + 40., 600.))), ..Default::default() };
        for _ in 0..2 {
            let _ = ctx.run(input.clone(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let card = Card { name, status: Some(("Online", design::c().ok)), platform: "Linux", preview: preview.then_some(&texture), connect: Some(true), wake: false, files: Some(true), menu: None };
                    let top = ui.cursor().top();
                    show(ui, card);
                    out = ui.cursor().top() - top - ui.spacing().item_spacing.y;
                });
            });
        }
        out
    }

    #[test]
    fn files_and_connect_are_distinct_card_actions_at_narrow_and_wide_widths() {
        for width in [380., 600.] {
            for label in ["Files", "Connect"] {
                let ctx=egui::Context::default();
                design::configure(&ctx);
                let mut target=egui::Pos2::ZERO;
                for frame in 0..3 {
                    let events=if frame==2 {vec![
                        egui::Event::PointerMoved(target),
                        egui::Event::PointerButton{pos:target,button:egui::PointerButton::Primary,pressed:true,modifiers:Default::default()},
                        egui::Event::PointerButton{pos:target,button:egui::PointerButton::Primary,pressed:false,modifiers:Default::default()},
                    ]}else{vec![]};
                    let mut action=Action::default();
                    let output=ctx.run(egui::RawInput{screen_rect:Some(egui::Rect::from_min_size(egui::Pos2::ZERO,egui::vec2(width,400.))),events,..Default::default()},|ctx| {
                        egui::CentralPanel::default().show(ctx,|ui| {
                            action=show(ui,Card{name:"Computer",status:None,platform:"",preview:None,connect:Some(true),wake:false,files:Some(true),menu:None});
                        });
                    });
                    for shape in output.shapes {
                        if let egui::epaint::Shape::Text(text)=shape.shape {
                            if text.galley.job.text==label {target=egui::Rect::from_min_size(text.pos,text.galley.size()).center();}
                        }
                    }
                    if frame==2 {assert_eq!(action.files,label=="Files");assert_eq!(action.connect,label=="Connect");}
                }
            }
        }
    }

    #[test]
    fn a_preview_does_not_make_the_card_taller_than_it_needs_to_be() {
        let plain = height(640., "Garage PC", false);
        let with = height(640., "Garage PC", true);
        assert!((plain - (design::CONTROL + 2. * MARGIN)).abs() < 2.5, "plain {plain}"); // Inter sets two lines 2 px taller than egui's face.
        assert!((with - (previews::HEIGHT + 2. * MARGIN)).abs() < 0.5);
        assert!(with - plain <= 13.);
    }
    #[test]
    fn a_long_name_stays_on_one_line_at_the_default_width() {
        let long = "Brother's Gaming Laptop (Linux)";
        assert!((height(680., long, true) - (previews::HEIGHT + 2. * MARGIN)).abs() < 0.5);
    }
    #[test]
    fn a_long_name_wraps_instead_of_being_cut_in_a_narrow_window() {
        let long = "Brother's Gaming Laptop (Linux)";
        assert!(height(300., long, false) > height(680., long, false));
    }
}
