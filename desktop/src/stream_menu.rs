use super::*;
use egui::{Align2,FontId,Pos2,Rect,Response,Sense,Stroke,Vec2};

use crate::icons::{paint as icon,Icon};
const TEXT:Color32=Color32::from_rgb(233,235,237);
const MUTED:Color32=Color32::from_rgb(148,153,158);
const RED:Color32=Color32::from_rgb(242,105,94);

fn row(ui:&mut egui::Ui,kind:Icon,label:&str,value:&str,arrow:bool,checked:bool,danger:bool)->Response {
    let (rect,response)=ui.allocate_exact_size(Vec2::new(ui.available_width(),34.),Sense::click());
    if response.hovered() || response.has_focus(){ui.painter().rect_filled(rect,6.,Color32::from_rgb(28,35,47));}
    let color=if danger {RED}else{TEXT};
    icon(ui,kind,Rect::from_min_size(rect.min+egui::vec2(9.,7.),egui::vec2(20.,20.)),color);
    let right=rect.right()-12.;
    let value_width=if value.is_empty(){0.}else{ui.painter().layout_no_wrap(value.to_string(),FontId::proportional(12.),MUTED).size().x+8.};
    let end=right-value_width-if arrow||checked {24.}else{0.};
    let mut job=egui::text::LayoutJob::simple_singleline(label.to_string(),FontId::proportional(14.),color);
    job.wrap=egui::text::TextWrapping::truncate_at_width((end-rect.left()-39.).max(20.));
    let galley=ui.painter().layout_job(job);
    ui.painter().galley(Pos2::new(rect.left()+39.,rect.center().y-galley.size().y/2.),galley,color);
    if checked || arrow {
        icon(ui,if checked {Icon::Check}else{Icon::Chevron},Rect::from_center_size(
            egui::pos2(right-6.,rect.center().y),egui::vec2(18.,18.)),if checked {design::ACCENT}else{MUTED});
    }
    if !value.is_empty(){ui.painter().text(egui::pos2(right-if arrow||checked {18.}else{0.},rect.center().y),Align2::RIGHT_CENTER,value,FontId::proportional(12.),MUTED);}
    response.widget_info(||egui::WidgetInfo::labeled(egui::WidgetType::Button,ui.is_enabled(),label));
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A row that does two things: a click on it flips `checked`, and its chevron at the right opens
/// a page with more. Returns (flipped, opened).
fn toggle_more_row(ui:&mut egui::Ui,kind:Icon,label:&str,checked:bool,more:&str)->(bool,bool) {
    let (rect,response)=ui.allocate_exact_size(Vec2::new(ui.available_width(),34.),Sense::click());
    let chevron=Rect::from_min_max(egui::pos2(rect.right()-34.,rect.top()),rect.max);
    let open=ui.interact(chevron,response.id.with("more"),Sense::click()).on_hover_text(more);
    if response.hovered() || open.hovered() || response.has_focus(){ui.painter().rect_filled(rect,6.,Color32::from_rgb(28,35,47));}
    if open.hovered(){ui.painter().rect_filled(chevron.shrink(3.),5.,Color32::from_rgb(40,49,64));}
    icon(ui,kind,Rect::from_min_size(rect.min+egui::vec2(9.,7.),egui::vec2(20.,20.)),TEXT);
    ui.painter().text(egui::pos2(rect.left()+39.,rect.center().y),Align2::LEFT_CENTER,label,FontId::proportional(14.),TEXT);
    if checked {icon(ui,Icon::Check,Rect::from_center_size(egui::pos2(chevron.left()-10.,rect.center().y),egui::vec2(18.,18.)),design::ACCENT);}
    icon(ui,Icon::Chevron,Rect::from_center_size(chevron.center(),egui::vec2(18.,18.)),MUTED);
    response.widget_info(||egui::WidgetInfo::selected(egui::WidgetType::Checkbox,true,checked,label));
    (response.clicked(),open.clicked())
}

pub(crate) const RESIZE_NOTICE_SHOW:std::time::Duration=std::time::Duration::from_millis(2500);
pub(crate) const RESIZE_NOTICE_HIDE:std::time::Duration=std::time::Duration::from_millis(8500);
pub(crate) const STRIP_HEIGHT:f32=28.;
pub(crate) const FOOTER_LEFT:f32=9.;
pub(crate) const AUDIO_OFF:&str="Host audio is off in settings";
const WAITING:&str="Waiting for stream stats";

/// Which part of the resize notice window an age falls in: hidden before 2.5 s, shown until 8.5 s, then cleared.
pub(crate) fn resize_notice_state(age:std::time::Duration)->(bool,bool) {
    (age>RESIZE_NOTICE_SHOW,age>RESIZE_NOTICE_HIDE)
}

/// The strip text. Before the first stats sample it only says it is waiting.
pub(crate) fn strip_text(size:[usize;2],fps:u32,status:&str,stats:Option<(Option<u16>,f32,f32)>,decoder:Option<&str>)->String {
    let Some((rtt,mbps,received))=stats else {return WAITING.into()};
    let mut parts=vec![format!("{} × {}",size[0],size[1]),format!("{fps} fps"),status.to_string()];
    if let Some(n)=rtt {parts.push(format!("Ping (RTT) {n} ms"));}
    parts.push(format!("{mbps:.1} Mbps"));
    parts.push(format!("{received:.1} received fps"));
    if let Some(decoder)=decoder {parts.push(decoder.to_string());}
    parts.join("   ·   ")
}

/// The bar's short numbers, as in the mock: "1080p60 · 38 Mb/s · Direct". The full strip text is its tooltip.
pub(crate) fn compact_text(size:[usize;2],fps:u32,mbps:Option<f32>,status:&str)->String {
    if mbps.is_none() {return WAITING.into()}
    let mut parts=vec![format!("{}p{fps}",size[1])];
    if let Some(m)=mbps {parts.push(format!("{m:.0} Mb/s"));}
    if !status.is_empty() {parts.push(status.to_string());}
    parts.join(" · ")
}

/// 1px white line at alpha 23 across the inner width, 5px clear above and below.
fn divider(ui:&mut egui::Ui) {
    ui.add_space(5.);
    let (rect,_)=ui.allocate_exact_size(Vec2::new(ui.available_width(),1.),Sense::hover());
    ui.painter().rect_filled(rect,0.,Color32::from_white_alpha(23));
    ui.add_space(5.);
}

use crate::client_settings::{RESOLUTIONS,resolution_label};

/// The chip's width without any of the name: its padding and the chevron.
const CHIP_MIN: f32 = 44.;
const CHIP_NAME_MAX: f32 = 140.;
const BARS_W: f32 = 16. * 6. - 2.;
/// Below these widths (points) the numbers, then the ping bars, leave the bar, as on Android.
const NUMBERS_FROM: f32 = 480.;
const BARS_FROM: f32 = 360.;
/// What the stream bar shows in `avail` points, given the natural widths of the name, the ms and
/// Disconnect's text. Widths include the 10-point gaps between parts.
#[derive(Debug, PartialEq)]
pub(crate) struct BarLayout { pub chip: f32, pub bars: bool, pub numbers: f32 }
impl BarLayout {
    pub(crate) fn fit(avail: f32, logo: bool, ping: bool, controls: bool, name_w: f32, ms_w: f32, disconnect_w: f32) -> Self {
        // Frame margins, then the parts that always stay.
        let mut room = avail - 12.;
        if logo { room -= 32. + 10.; }
        if ping { room -= ms_w + 10.; }
        // Send logs, the divider, fullscreen, Disconnect.
        if controls { room -= 32. + 10. + 1. + 10. + 32. + 10. + disconnect_w + 28.; }
        let chip_natural = if logo { name_w.min(CHIP_NAME_MAX) + 8. + CHIP_MIN } else { 0. };
        let chip_gap = if logo { 10. } else { 0. };
        let bars = ping && avail >= BARS_FROM && room - (CHIP_MIN + chip_gap) >= BARS_W + 10.;
        if bars { room -= BARS_W + 10.; }
        let chip = if logo { (room - chip_gap).clamp(CHIP_MIN, chip_natural) } else { 0. };
        room -= chip + chip_gap;
        let numbers = if (!ping || avail >= NUMBERS_FROM) && room >= 50. { room - 10. } else if !controls { room.max(40.) } else { 0. };
        Self { chip, bars, numbers }
    }
}

impl App {
    pub(super) fn stream_menu(&mut self,ctx:&egui::Context) {
        // A bar across the top: stream stats, or the resize notice for an old host.
        let waiting=self.resize_wait.filter(|(at,_)|resize_notice_state(at.elapsed()).0);
        if waiting.is_some() && self.resize_wait.is_some_and(|(at,_)|resize_notice_state(at.elapsed()).1) {self.resize_wait=None;}
        let strip=self.texture.is_some() && (self.show_stream_stats || waiting.is_some());
        // The floating logo button opens into the bar and the bar folds back into it (owner, 2026-12-11).
        // t runs 0 (button) to 1 (bar); while it moves, the bar is revealed from the button's edge.
        let t=ctx.animate_bool_with_time(egui::Id::new("stream-bar-open"),strip,0.2);
        let button=(!self.menu_button_hidden && t<=0.).then(||egui::Area::new(egui::Id::new("stream-menu-button")).order(egui::Order::Foreground)
            .fixed_pos(egui::pos2(12.,12.)).show(ctx,|ui|{
                ui.spacing_mut().button_padding=egui::vec2(8.,8.);
                if ui.add_sized([40.,40.],egui::Button::image(egui::Image::new((self.mark.id(),egui::vec2(24.,24.))))
                    .fill(Color32::from_rgba_unmultiplied(11,14,19,150)).stroke(Stroke::new(1.,Color32::from_rgba_unmultiplied(49,59,73,150))).corner_radius(20))
                    .on_hover_text("Open the stream bar").clicked(){self.show_stream_stats=true;}
            }));
        // hidden (escape keys + S): no button, and nothing on screen counts as hovering it
        self.stream_menu_button_bounds=Some(button.map_or(Rect::NOTHING,|b|b.response.rect));
        let mut menu_at=egui::pos2(60.,12.);
        if t>0. {
            // The slim bar from the Signal mock: the computer (opens the menu), the ping bars and the
            // latest round trip, the compact numbers, Send logs, then fullscreen and Disconnect.
            // What Send logs answered shows on a small line under the bar, fading out over three
            // seconds, beside the system banner; the stats themselves stay up (owner, 2026-12-10).
            let (sending,answer)={let l=self.strip_logs.lock().unwrap();(l.0,l.1.clone().filter(|(_,at)|at.elapsed()<std::time::Duration::from_secs(3)))};
            if answer.is_some() {ctx.request_repaint();}
            let width=ctx.content_rect().width();
            let decoder=self.client.active_decoder.as_ref().map(|d| {
                let d = if self.full_colour {format!("{d} · 4:4:4")} else {d.clone()};
                format!("{:.0} decoded · {:.0} drawn fps · {d}", self.frame_rates.3, self.frame_rates.4)
            });
            let full=strip_text(self.dimensions,self.stream_fps,&self.status,self.stream_stats,decoder.as_deref());
            let ping=self.rtt_history.iter().rev().flatten().next().copied().filter(|_|waiting.is_none());
            let short=if waiting.is_some() {
                "This computer's Secpar can't resize a live stream yet. Update it there, then pick the resolution again.".to_string()
            } else {
                compact_text(self.dimensions,self.stream_fps,self.stream_stats.map(|s|s.1),&self.status)
            };
            let name=self.computer.as_ref().map(|c|c.name.clone()).unwrap_or_else(||"Secpar".into());
            let mut clicks=(false,false,false,false);
            // How wide the bar was last frame, so the reveal knows where it ends.
            let full_w:f32=ctx.data(|d|d.get_temp(egui::Id::new("stream-bar-width"))).unwrap_or(600.);
            let mut collapse=false;
            let bar=egui::Area::new(egui::Id::new("stream-stats")).order(egui::Order::Foreground).interactable(strip)
                .fixed_pos(egui::pos2(12.,12.)).show(ctx,|ui|{
                    let shown=40.+(full_w-40.).max(0.)*egui::emath::easing::cubic_out(t);
                    ui.set_clip_rect(Rect::from_min_size(egui::pos2(11.,11.),Vec2::new(shown+2.,48.)).intersect(ui.clip_rect()));
                    egui::Frame::new().fill(Color32::from_rgba_unmultiplied(9,12,16,242)).stroke(Stroke::new(1.,Color32::from_rgb(35,44,57)))
                        .corner_radius(22).inner_margin(egui::Margin::symmetric(6,6)).show(ui,|ui|{
                        ui.horizontal(|ui|{
                            ui.spacing_mut().item_spacing.x=10.;
                            // The bar fits the window (owner, 2026-12-11: it ran off small and windowed
                            // windows). Parts give way in the Android bar's order: the numbers below
                            // 480 points, then the ping bars below 360, and the computer's name shrinks
                            // to its chevron. The ms, Send logs, fullscreen and Disconnect always stay.
                            // Fixed slots (owner, 2026-12-11): the ms and the numbers get the room of their
                            // widest values, so a changing ping or bitrate never resizes the bar. The ms
                            // slot is held from the start, before the first round trip arrives.
                            let ms_slot=ui.painter().layout_no_wrap("888 ms".into(),design::display(15.),design::ACCENT).size().x;
                            let numbers_slot=ui.painter().layout_no_wrap("2160p120 · 888 Mb/s · Direct".into(),FontId::proportional(12.5),MUTED).size().x;
                            let layout=BarLayout::fit(width-24.,!self.menu_button_hidden,waiting.is_none(),waiting.is_none(),
                                ui.painter().layout_no_wrap(name.clone(),design::display(14.),TEXT).size().x,
                                ms_slot,
                                ui.painter().layout_no_wrap("Disconnect".into(),design::display(13.),RED).size().x);
                            if !self.menu_button_hidden {
                                // The logo the bar grew from: it folds the bar back into the button.
                                let (logo,hit)=ui.allocate_exact_size(Vec2::new(32.,32.),Sense::click());
                                let hit=hit.on_hover_text("Close the stream bar");
                                if hit.hovered() {ui.painter().circle_filled(logo.center(),16.,Color32::from_rgb(22,29,39));}
                                egui::Image::new((self.mark.id(),egui::vec2(20.,20.))).paint_at(ui,Rect::from_center_size(logo.center(),egui::vec2(20.,20.)));
                                if hit.clicked() {collapse=true;}
                                // The computer's name on a raised chip: the stream menu. One line, cut
                                // with an ellipsis when the window is narrow.
                                let (rect,hit)=ui.allocate_exact_size(Vec2::new(layout.chip,32.),Sense::click());
                                let hit=hit.on_hover_text(format!("Stream menu · {name}"));
                                ui.painter().rect_filled(rect,16.,if hit.hovered()||self.stream_menu_open {Color32::from_rgb(30,38,50)} else {Color32::from_rgb(22,29,39)});
                                if layout.chip>CHIP_MIN {
                                    let mut job=egui::text::LayoutJob::simple_singleline(name.clone(),design::display(14.),TEXT);
                                    job.wrap=egui::text::TextWrapping::truncate_at_width(layout.chip-CHIP_MIN);
                                    let galley=ui.painter().layout_job(job);
                                    ui.painter().galley(egui::pos2(rect.left()+14.,rect.center().y-galley.size().y/2.),galley,TEXT);
                                }
                                let chevron=if layout.chip>CHIP_MIN {egui::pos2(rect.right()-17.,rect.center().y)} else {rect.center()};
                                icon(ui,Icon::ChevronDown,Rect::from_center_size(chevron,egui::vec2(14.,14.)),MUTED);
                                if hit.clicked() {clicks.0=true;}
                                menu_at=egui::pos2(rect.left(),rect.bottom()+16.);
                            }
                            if waiting.is_none() {
                                if layout.bars {
                                    let samples:Vec<Option<u16>>=self.rtt_history.iter().copied().collect();
                                    let (bars,_)=ui.allocate_exact_size(Vec2::new(BARS_W,20.),Sense::hover());
                                    design::ping_bars(ui.painter(),bars,&samples,crate::previews::PING_HISTORY);
                                }
                                let (slot,hit)=ui.allocate_exact_size(Vec2::new(ms_slot,32.),Sense::hover());
                                hit.on_hover_text(full.clone());
                                let (text,colour)=match ping {Some(ms)=>(format!("{ms} ms"),design::ACCENT),None=>("– ms".into(),MUTED)};
                                let galley=ui.painter().layout_no_wrap(text,design::display(15.),colour);
                                ui.painter().galley(egui::pos2(slot.left(),slot.center().y-galley.size().y/2.),galley,colour);
                            }
                            if layout.numbers>0. {
                                let galley=ui.painter().layout_no_wrap(short.clone(),FontId::proportional(12.5),MUTED);
                                let slot=if waiting.is_none() {numbers_slot} else {galley.size().x};
                                ui.allocate_ui_with_layout(Vec2::new(slot.min(layout.numbers),32.),egui::Layout::left_to_right(egui::Align::Center),|ui|{
                                    ui.set_min_width(slot.min(layout.numbers));
                                    ui.add(egui::Label::new(egui::RichText::new(short.clone()).size(12.5).color(if waiting.is_some(){TEXT}else{MUTED})).truncate())
                                        .on_hover_text(full.clone());
                                });
                            }
                            if waiting.is_none() {
                                let glyph=|ui:&mut egui::Ui,kind:Icon,tip:&str,enabled:bool|{
                                    let (rect,hit)=ui.allocate_exact_size(Vec2::new(32.,32.),if enabled {Sense::click()} else {Sense::hover()});
                                    let hit=hit.on_hover_text(tip);
                                    if hit.hovered() {ui.painter().circle_filled(rect.center(),16.,Color32::from_rgb(22,29,39));}
                                    icon(ui,kind,Rect::from_center_size(rect.center(),egui::vec2(16.,16.)),if !enabled {MUTED} else if hit.hovered() {design::ACCENT} else {TEXT});
                                    hit.clicked()
                                };
                                if glyph(ui,Icon::Send,if sending {"Sending logs…"} else {"Send logs to the Secpar developer"},!sending) {clicks.1=true;}
                                let (line,_)=ui.allocate_exact_size(Vec2::new(1.,20.),Sense::hover());
                                ui.painter().rect_filled(line,0.,Color32::from_rgb(42,51,64));
                                if glyph(ui,if self.fs.on {Icon::Windowed} else {Icon::Window},if self.fs.on {"Window"} else {"Fullscreen"},true) {clicks.2=true;}
                                // Disconnect: a quiet red pill, red text on a dark red fill.
                                let text=ui.painter().layout_no_wrap("Disconnect".into(),design::display(13.),RED);
                                let (rect,hit)=ui.allocate_exact_size(Vec2::new(text.size().x+28.,32.),Sense::click());
                                let hit=hit.on_hover_text(self.client.escape.chord(keys::Escape::Disconnect));
                                ui.painter().rect_filled(rect,16.,if hit.hovered() {Color32::from_rgb(92,32,36)} else {Color32::from_rgb(64,24,28)});
                                ui.painter().galley(rect.center()-text.size()/2.,text,RED);
                                if hit.clicked() {clicks.3=true;}
                            }
                        });
                    });
                }).response.rect;
            ctx.data_mut(|d|d.insert_temp(egui::Id::new("stream-bar-width"),bar.width()));
            if t<1. {ctx.request_repaint();}
            // What shows of it right now.
            let bar=Rect::from_min_size(bar.min,Vec2::new((40.+(bar.width()-40.).max(0.)*egui::emath::easing::cubic_out(t)).min(bar.width()),bar.height()));
            self.strip_send_bounds=Some(bar);
            if !self.menu_button_hidden {self.stream_menu_button_bounds=Some(bar);}
            if collapse && strip {self.show_stream_stats=false;self.stream_menu_open=false;}
            if clicks.0 {self.stream_menu_open=!self.stream_menu_open;self.menu_page=0;}
            if clicks.2 {self.set_fullscreen(ctx,!self.fs.on);}
            if clicks.3 {secpar_client::connlog::note("stream","ended","Disconnect in the stream bar",0);self.capture(ctx,false);self.send(Command::Stop);self.stream_menu_open=false;}
            if let Some((text,at))=&answer {
                // Full for the first second, then fades out by three.
                let fade=(1.-(at.elapsed().as_secs_f32()-1.)/2.).clamp(0.,1.);
                egui::Area::new(egui::Id::new("stream-stats-logs")).order(egui::Order::Middle).interactable(false)
                    .pivot(Align2::CENTER_TOP).fixed_pos(egui::pos2(bar.center().x,bar.bottom()+8.)).show(ctx,|ui|{
                        ui.set_opacity(fade);
                        egui::Frame::new().fill(Color32::from_rgba_unmultiplied(9,12,16,235)).stroke(Stroke::new(1.,Color32::from_rgb(35,44,57)))
                            .corner_radius(13).inner_margin(egui::Margin::symmetric(12,5)).show(ui,|ui|{
                                ui.horizontal(|ui|{
                                    ui.spacing_mut().item_spacing.x=6.;
                                    let (r,_)=ui.allocate_exact_size(Vec2::new(14.,14.),Sense::hover());
                                    icon(ui,Icon::Check,r,design::ACCENT);
                                    ui.label(egui::RichText::new(text).size(12.).color(TEXT));
                                });
                            });
                    });
            }
            if clicks.1 {
                self.strip_logs.lock().unwrap().0=true;
                let (state,ctx)=(self.strip_logs.clone(),ctx.clone());
                std::thread::spawn(move||{
                    let text=crate::logs::send().unwrap_or_else(|e|e);
                    crate::notice("Secpar",&text);
                    *state.lock().unwrap()=(false,Some((text,std::time::Instant::now())));
                    ctx.request_repaint();
                });
            }
        } else { self.strip_send_bounds=None; }
        if !self.stream_menu_open {
            self.stream_menu_bounds=None;
            return;
        }
        let panel=egui::Area::new(egui::Id::new("stream-menu-panel")).order(egui::Order::Foreground)
            .fixed_pos(menu_at).show(ctx,|ui|{
                egui::Frame::new().fill(Color32::from_rgba_unmultiplied(15,20,27,248)).stroke(Stroke::new(1.,Color32::from_rgb(35,44,57))).corner_radius(16).inner_margin(8).show(ui,|ui|{
                    ui.set_width(250.);ui.spacing_mut().item_spacing.y=0.;
                    // Scroll bars beside the rows, not over them.
                    ui.spacing_mut().scroll=egui::style::ScrollStyle::solid();
                    if self.menu_page==0 {
                        if row(ui,if self.fs.on {Icon::Windowed}else{Icon::Window},if self.fs.on {"Window"}else{"Fullscreen"},&self.client.escape.chord(keys::Escape::Fullscreen),false,false,false).clicked(){self.set_fullscreen(ctx,!self.fs.on);}
                        if self.client.audio {
                            let muted=crate::audio::MUTED.load(std::sync::atomic::Ordering::Relaxed);
                            if row(ui,Icon::Mute,"Mute audio","",false,muted,false).clicked(){crate::audio::MUTED.store(!muted,std::sync::atomic::Ordering::Relaxed);}
                        }
                        // Only when the host lets this connection send it (Hosting settings, and the owner for a friend).
                        if self.host_caps.iter().any(|c|c=="mic") && row(ui,Icon::Mic,"Microphone",if self.mic_asked && self.mic.is_none() {"Starting"} else {""},false,self.mic.is_some(),false).clicked(){self.toggle_mic();}
                        if row(ui,Icon::Decoder,"Decoder","",true,false,false).clicked(){self.menu_page=1;}
                        if row(ui,Icon::Display,"Resolution",&resolution_label(self.options.width,self.options.height),true,false,false).clicked(){self.menu_page=4;}
                        if self.displays.len()>1 && row(ui,Icon::Display,"Switch display","",true,false,false).clicked(){self.menu_page=2;}
                        // The stats bar toggles right here (owner: no separate step). Audio is not an
                        // item of its own (owner, 2026-12-10): its details sit behind the chevron, with
                        // the rest of the stream's numbers. Clipboard sharing lives in Settings.
                        let (flip,open)=toggle_more_row(ui,Icon::Stats,"Stream stats",self.show_stream_stats,"Audio details");
                        if flip {self.show_stream_stats=!self.show_stream_stats;}
                        if open {self.menu_page=3;}
                        divider(ui);
                        if row(ui,Icon::Exit,"Disconnect",&self.client.escape.chord(keys::Escape::Disconnect),false,false,true).clicked(){self.capture(ctx,false);self.send(Command::Stop);self.stream_menu_open=false;}
                        ui.add_space(5.);ui.horizontal(|ui|{
                            ui.add_space(FOOTER_LEFT);ui.label(egui::RichText::new(concat!("Secpar ",env!("CARGO_PKG_VERSION"))).size(10.).color(MUTED));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center),|ui|{ui.add_space(FOOTER_LEFT);ui.label(egui::RichText::new(format!("Escape keys {}",self.client.escape.label())).size(10.).color(MUTED));});
                        });
                    } else {
                        let page=self.menu_page;
                        let title=match page {1=>"Decoder",2=>"Displays",4=>"Resolution",_=>"Stream stats"};
                        if row(ui,Icon::Back,title,"",false,false,false).clicked(){self.menu_page=0;}
                        divider(ui);
                        if page==1 {
                            for preference in [video::Preference::Automatic,video::Preference::Software,video::Preference::HARDWARE] {
                                if preference==video::Preference::HARDWARE && video::hardware_available()==Some(false){continue;}
                                if row(ui,Icon::Decoder,preference.label(),"",false,self.client.decoder==preference,false).clicked(){
                                    if self.client.decoder!=preference {self.client.decoder=preference;self.client.save();self.decoder=None;self.ensure_video_decoder(ctx);self.client.active_decoder=None;self.send(Command::Keyframe);}
                                    self.menu_page=0;
                                }
                            }
                            if let Some(active)=&self.client.active_decoder {ui.add_space(8.);ui.label(egui::RichText::new(active).size(11.).color(MUTED));}
                        } else if page==4 {
                            for (w,h) in RESOLUTIONS {
                                let current=self.options.width==w && self.options.height==h;
                                if row(ui,Icon::Display,&resolution_label(w,h),"",false,current,false).clicked(){
                                    if !current {self.options.width=w;self.options.height=h;self.send(Command::Size(w,h));self.resize_wait=Some((std::time::Instant::now(),(w,h)));}
                                    self.menu_page=0;
                                }
                            }
                        } else if page==2 {
                            let mut selected=None;
                            design::scroll(ui, egui::ScrollArea::vertical().max_height((ctx.content_rect().height()-90.).max(80.)),|ui|{
                                for (id,name) in &self.displays {if row(ui,Icon::Display,name,"",false,self.display==*id,false).clicked(){selected=Some(id.clone());}}
                                // The others can also open beside this one, each in its own window.
                                if let Some(computer)=self.computer.clone().filter(|_| !self.guest_session && self.displays.len()>1) {
                                    ui.add_space(6.);
                                    ui.label(egui::RichText::new("Open in a new window").size(12.).color(MUTED));
                                    for (id,name) in self.displays.iter().filter(|(id,_)| *id!=self.display) {
                                        if row(ui,Icon::Display,name,"",false,false,false).clicked(){
                                            if let Err(e)=crate::viewer::open(&computer,id,name,&self.options){self.status=format!("Could not open another window: {e}");}
                                            self.menu_page=0;
                                        }
                                    }
                                }
                            });
                            if let Some(id)=selected {self.display=id.clone();self.send(Command::Display(id));self.menu_page=0;}
                        } else {
                            design::scroll(ui, egui::ScrollArea::vertical().max_height((ctx.content_rect().height()-170.).max(80.)),|ui|{
                                ui.add_space(4.);
                                let details=self.audio.as_ref().map(|a|a.details());
                                egui::Frame::new().inner_margin(egui::Margin{left:FOOTER_LEFT as i8,..Default::default()}).show(ui,|ui|{
                                    if let Some(note)=&self.notice {ui.label(egui::RichText::new(note).size(12.).color(RED));}
                                    if let Some(error)=&self.audio_error {ui.label(error);}
                                    if self.audio.is_none() && self.audio_error.is_none() {ui.label(egui::RichText::new(AUDIO_OFF).size(12.).color(MUTED));}
                                    if let Some(details)=&details {ui.label(egui::RichText::new(details).size(12.).color(TEXT));}
                                });
                                if let Some(details)=details {if row(ui,Icon::Clipboard,"Copy details","",false,false,false).clicked(){ui.ctx().copy_text(details);}}
                                if self.client.audio && row(ui,Icon::Audio,"Reopen output","",false,false,false).clicked(){self.open_audio();}
                            });
                        }
                    }
                });
            });
        self.stream_menu_bounds=Some(panel.response.rect);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn resize_notice_window() {
        assert_eq!(resize_notice_state(Duration::from_millis(2500)),(false,false));
        assert_eq!(resize_notice_state(Duration::from_millis(2501)),(true,false));
        assert_eq!(resize_notice_state(Duration::from_millis(8500)),(true,false));
        assert_eq!(resize_notice_state(Duration::from_millis(8501)),(true,true));
    }
    #[test]
    fn strip_waits_for_first_sample() {
        assert_eq!(strip_text([1280,720],60,"Connected",None,None),"Waiting for stream stats");
    }
    #[test]
    fn strip_joins_parts() {
        let t=strip_text([1280,720],60,"Connected",Some((Some(2),18.44,59.96)),Some("H.264 · software"));
        assert_eq!(t,"1280 × 720   ·   60 fps   ·   Connected   ·   Ping (RTT) 2 ms   ·   18.4 Mbps   ·   60.0 received fps   ·   H.264 · software");
        let t=strip_text([1280,720],60,"Connected",Some((None,1.,2.)),None);
        assert!(!t.contains("RTT") && t.ends_with("2.0 received fps"));
    }
    #[test]
    fn bar_fits_every_window_width() {
        // 1280-wide window: everything, name at full width.
        let wide = BarLayout::fit(1256., true, true, true, 90., 40., 70.);
        assert!(wide.bars && wide.numbers > 100. && wide.chip == 90. + 8. + CHIP_MIN);
        // 640 (the smallest supported): numbers still fit beside a full name.
        let small = BarLayout::fit(616., true, true, true, 90., 40., 70.);
        assert!(small.bars && small.chip == 90. + 8. + CHIP_MIN);
        // Narrower: the numbers go first, then the bars, then the name shrinks; the total never overflows.
        for avail in [460., 400., 340., 300., 260.] {
            let l = BarLayout::fit(avail, true, true, true, 200., 40., 70.);
            assert_eq!(l.numbers, 0., "numbers at {avail}");
            let used = 12. + 42. + l.chip + 10. + if l.bars { BARS_W + 10. } else { 0. } + 50. + 32. + 10. + 1. + 10. + 32. + 10. + 98.;
            assert!(used <= avail || l.chip == CHIP_MIN, "{avail}: {used} {l:?}");
        }
        assert!(!BarLayout::fit(340., true, true, true, 90., 40., 70.).bars);
    }
    #[test]
    fn menu_strings() {
        assert_eq!(AUDIO_OFF,"Host audio is off in settings");
        assert_eq!(STRIP_HEIGHT,28.);
        assert_eq!(6.+FOOTER_LEFT,15.);
    }
}
