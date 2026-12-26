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
    // A long value leaves the label at least half the row.
    let mut job=egui::text::LayoutJob::simple_singleline(value.to_string(),FontId::proportional(12.),MUTED);
    job.wrap=egui::text::TextWrapping::truncate_at_width(rect.width()*0.4);
    let value_text=ui.painter().layout_job(job);
    let value_width=if value.is_empty(){0.}else{value_text.size().x+8.};
    let end=right-value_width-if arrow||checked {24.}else{0.};
    let mut job=egui::text::LayoutJob::simple_singleline(label.to_string(),FontId::proportional(14.),color);
    job.wrap=egui::text::TextWrapping::truncate_at_width((end-rect.left()-39.).max(20.));
    let galley=ui.painter().layout_job(job);
    ui.painter().galley(Pos2::new(rect.left()+39.,rect.center().y-galley.size().y/2.),galley,color);
    if checked || arrow {
        icon(ui,if checked {Icon::Check}else{Icon::Chevron},Rect::from_center_size(
            egui::pos2(right-6.,rect.center().y),egui::vec2(18.,18.)),if checked {design::c().stream_accent}else{MUTED});
    }
    if !value.is_empty(){
        let size=value_text.size();
        ui.painter().galley(egui::pos2(right-if arrow||checked {18.}else{0.}-size.x,rect.center().y-size.y/2.),value_text,MUTED);
    }
    response.widget_info(||egui::WidgetInfo::labeled(egui::WidgetType::Button,ui.is_enabled(),label));
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(crate) const RESIZE_NOTICE_SHOW:std::time::Duration=std::time::Duration::from_millis(2500);
pub(crate) const RESIZE_NOTICE_HIDE:std::time::Duration=std::time::Duration::from_millis(8500);
pub(crate) const STRIP_HEIGHT:f32=28.;
pub(crate) const FOOTER_LEFT:f32=9.;
pub(crate) const AUDIO_OFF:&str="Host audio is off in settings";
const WAITING:&str="Waiting for stats";

/// How long the host may be away before the stream says that it reconnects.
const RECONNECT_SHOW:std::time::Duration=std::time::Duration::from_secs(1);

/// Which part of the resize notice window an age falls in: hidden before 2.5 s, shown until 8.5 s, then cleared.
pub(crate) fn resize_notice_state(age:std::time::Duration)->(bool,bool) {
    (age>RESIZE_NOTICE_SHOW,age>RESIZE_NOTICE_HIDE)
}

/// The strip text. Before the first stats sample it only says it is waiting.
pub(crate) fn strip_text(size:[usize;2],fps:u32,status:&str,stats:Option<(Option<u16>,f32,f32)>,decoder:Option<&str>)->String {
    let Some((_,mbps,received))=stats else {return WAITING.into()};
    let mut parts=vec![format!("{} × {}",size[0],size[1]),format!("{fps} fps"),status.to_string()];
    parts.push(format!("{mbps:.1} Mb/s"));
    parts.push(format!("{received:.1} received fps"));
    if let Some(decoder)=decoder {parts.push(decoder.to_string());}
    parts.join("   ·   ")
}

/// Packet loss both ways, from tenths of a percent. Hosts before 4.3.2 don't count the way up.
pub(crate) fn loss_text((down,up):(u16,Option<u16>))->String {
    let pct=|p:u16|format!("{:.1}%",p as f32/10.);
    match up {Some(up)=>format!("Loss {} down, {} up",pct(down),pct(up)),None=>format!("Loss {} down",pct(down))}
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

use crate::client_settings::{SIZES,RATES,BITRATES,auto_kbps,resolution_label};
/// The stream bar's bitrate choices, in Mb/s, by [BITRATES].
const BITRATE_SHORT:[&str;7]=["Auto","5","10","20","30","50","80"];
/// Which of [BITRATES] the running stream asks for: Automatic when its ceiling is the automatic one.
pub(crate) fn stream_bitrate_index(o:&session::Options)->usize {
    if o.max_kbps==auto_kbps(o.width,o.height,o.fps) {return 0}
    BITRATES.iter().position(|b|*b==o.max_kbps).unwrap_or(0)
}

const BARS_W: f32 = 16. * 6. - 2.;
const GAP: f32 = 8.;
const GLYPH: f32 = 32.;
/// The chevron beside the microphone and camera glyphs, which picks the device.
const SPLIT: f32 = 16.;
/// A dropdown with only its icon and chevron; its value adds its slot and a 6-point gap.
const DROP_COMPACT: f32 = 12. + 16. + 6. + 10. + 10.;
/// The bar's translucent fill: the stream shows through it (owner, 2026-12-12).
const BAR_FILL: Color32 = Color32::from_rgba_premultiplied(6, 8, 11, 175);

/// The one-row stream bar (owner, 2026-12-12): the old floating menu lives in the bar itself, so
/// the bar never grows taller. The computer's name is not in it (owner, 2026-12-15): its room went
/// to the Files glyph. Given `avail` points it keeps the dropdowns' values, then the ping bars.
/// Every width is a fixed slot, so a changing value never resizes the bar.
#[derive(Debug, PartialEq)]
pub(crate) struct BarLayout { pub bars: bool, pub values: bool, pub tight: bool }
impl BarLayout {
    pub(crate) fn fit(avail: f32, logo: bool, ping: bool, controls: bool, ms_w: f32, disconnect_w: f32, slots: &[f32], glyphs: usize) -> Self {
        let room = |gap: f32, disconnect: f32| {
            let mut room = avail - 12.;
            if logo { room -= GLYPH + gap; }
            if ping { room -= ms_w + gap; }
            if controls {
                room -= slots.len() as f32 * (DROP_COMPACT + gap) + 1. + gap + glyphs as f32 * (GLYPH + gap) + disconnect;
            }
            room
        };
        let mut room = room(GAP, disconnect_w + 28.);
        let extra: f32 = slots.iter().map(|s| s + 6.).sum();
        let values = controls && room >= extra;
        if values { room -= extra; }
        let bars = ping && room >= BARS_W + GAP;
        // Still too wide (a 640-point window): closer controls and Disconnect as a glyph, so
        // Disconnect and Fullscreen are never cut off the end of the bar.
        Self { bars, values, tight: room < 0. }
    }
    /// Space between the bar's controls.
    pub(crate) fn gap(&self) -> f32 { if self.tight { TIGHT_GAP } else { GAP } }
}
const TIGHT_GAP: f32 = 2.;

/// The decoder choice as the bar shows it: short, as the list says it in full.
fn decoder_short(p: video::Preference) -> &'static str {
    match p { video::Preference::Automatic => "Auto", video::Preference::Software => "Software", video::Preference::Vaapi => "VA-API", _ => "Hardware" }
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
        // Before the first picture there is no bar to open.
        let button=(!self.menu_button_hidden && t<=0. && self.texture.is_some()).then(||egui::Area::new(egui::Id::new("stream-menu-button")).order(egui::Order::Foreground)
            .fixed_pos(egui::pos2(12.,12.)).show(ctx,|ui|{
                ui.spacing_mut().button_padding=egui::vec2(8.,8.);
                if ui.add_sized([40.,40.],egui::Button::image(egui::Image::new((self.mark.id(),egui::vec2(24.,24.))))
                    .fill(Color32::from_rgba_unmultiplied(11,14,19,150)).stroke(Stroke::new(1.,Color32::from_rgba_unmultiplied(49,59,73,150))).corner_radius(20))
                    .on_hover_text("Open the stream bar").clicked(){self.show_stream_stats=true;}
            }));
        // hidden (escape keys + S): no button, and nothing on screen counts as hovering it
        self.stream_menu_button_bounds=Some(button.map_or(Rect::NOTHING,|b|b.response.rect));
        // Where the open dropdown hangs: under its own control, below the bar.
        let mut menu_at:Option<Pos2>=None;
        // Where a fading line goes: under the bar (and its Send logs line) when it's open.
        let (mut below,mut middle)=(12.0_f32,ctx.content_rect().center().x);
        self.pinned_stats(ctx);
        if t>0. {
            // One row (owner, 2026-12-12): the logo, the ping bars and the latest round trip, then
            // Resolution, Display and Decoder as dropdowns, then glyph buttons for Files, mute,
            // the microphone, the camera, stream details, full colour, Send logs and fullscreen, and Disconnect.
            // What Send logs answered shows on a small line under the bar, fading out over three
            // seconds, beside the system banner (owner, 2026-12-10).
            let (sending,answer)={let l=self.strip_logs.lock().unwrap();(l.0,l.1.clone().filter(|(_,at,_)|at.elapsed()<std::time::Duration::from_secs(3)))};
            if answer.is_some() {ctx.request_repaint();}
            let width=ctx.content_rect().width();
            let full=self.stats_text();
            let ping=self.rtt_history.iter().rev().flatten().next().copied().filter(|_|waiting.is_none());
            let muted=crate::audio::MUTED.load(std::sync::atomic::Ordering::Relaxed);
            let mic_offered=self.host_caps.iter().any(|c|c=="mic");
            let cam_offered=self.host_caps.iter().any(|c|c=="cam");
            let display_name=self.displays.iter().find(|(id,_)|*id==self.display).map(|(_,n)|n.clone()).unwrap_or_else(||"Display".into());
            // (page, icon, tooltip, value, widest value): the dropdowns, each a fixed slot. The screen
            // first, then its size and quality in one chip (owner, 2026-12-18).
            let mut drops:Vec<(u8,Icon,&str,String,&str)>=Vec::new();
            let others=self.other_computers();
            if self.displays.len()>1 || !others.is_empty() {drops.push((2,Icon::Display,"Display",display_name,"Display 88"));}
            drops.push((4,Icon::Ratio,"Quality",quality_label(resolution_label(self.options.width,self.options.height),self.options.fps,self.client.decoder),"Native 120 · Software"));
            // The microphone and camera chevrons take about one more glyph between them.
            // Files on the streamed computer (owner, 2026-12-15); a guest has no file access.
            let files_offered=!self.guest_session && self.computer.is_some();
            let splits=usize::from(self.client.audio)+usize::from(mic_offered)+usize::from(cam_offered);
            // Files, More and Fullscreen, beside the sound and device splits.
            let glyphs=usize::from(files_offered)+splits+splits.div_ceil(2)+2;
            let mut clicks=(false,false,false,false);
            let mut picked:Option<u8>=None;
            let (mut mute_click,mut mic_click,mut cam_click,mut colour_click,mut files_click)=(false,false,false,false,false);
            // How wide the bar was last frame, so the reveal knows where it ends.
            let full_w:f32=ctx.data(|d|d.get_temp(egui::Id::new("stream-bar-width"))).unwrap_or(600.);
            let mut collapse=false;
            let open_page=self.stream_menu_open.then_some(self.menu_page);
            let bar=egui::Area::new(egui::Id::new("stream-stats")).order(egui::Order::Foreground).interactable(strip)
                .fixed_pos(egui::pos2(12.,12.)).show(ctx,|ui|{
                    let shown=40.+(full_w-40.).max(0.)*egui::emath::easing::cubic_out(t);
                    ui.set_clip_rect(Rect::from_min_size(egui::pos2(11.,11.),Vec2::new(shown+2.,48.)).intersect(ui.clip_rect()));
                    egui::Frame::new().fill(BAR_FILL).stroke(Stroke::new(1.,Color32::from_rgb(35,44,57)))
                        .corner_radius(22).inner_margin(egui::Margin::symmetric(6,6)).show(ui,|ui|{
                        ui.horizontal(|ui|{
                            let value_font=FontId::proportional(13.);
                            let slots:Vec<f32>=drops.iter().map(|d|ui.painter().layout_no_wrap(d.4.into(),value_font.clone(),TEXT).size().x).collect();
                            let ms_slot=ui.painter().layout_no_wrap("888 ms".into(),design::display(15.),design::c().stream_accent).size().x;
                            let layout=BarLayout::fit(width-24.,!self.menu_button_hidden,waiting.is_none(),waiting.is_none(),
                                ms_slot,
                                ui.painter().layout_no_wrap("Disconnect".into(),design::display(13.),RED).size().x,
                                &slots,glyphs);
                            ui.spacing_mut().item_spacing.x=layout.gap();
                            if !self.menu_button_hidden {
                                // The logo the bar grew from: it folds the bar back into the button.
                                let (logo,hit)=ui.allocate_exact_size(Vec2::new(GLYPH,GLYPH),Sense::click());
                                let hit=hit.on_hover_text("Close the stream bar");
                                if hit.hovered() {ui.painter().circle_filled(logo.center(),16.,Color32::from_rgb(22,29,39));}
                                egui::Image::new((self.mark.id(),egui::vec2(20.,20.))).paint_at(ui,Rect::from_center_size(logo.center(),egui::vec2(20.,20.)));
                                if hit.clicked() {collapse=true;}
                            }
                            if waiting.is_none() {
                                if layout.bars {
                                    let samples:Vec<Option<u16>>=self.rtt_history.iter().copied().collect();
                                    let (bars,_)=ui.allocate_exact_size(Vec2::new(BARS_W,20.),Sense::hover());
                                    design::ping_bars_with(ui.painter(),bars,&samples,crate::previews::PING_HISTORY,design::c().stream_accent,Color32::from_rgb(35,44,57));
                                }
                                let (slot,hit)=ui.allocate_exact_size(Vec2::new(ms_slot,GLYPH),Sense::hover());
                                hit.on_hover_text(full.clone());
                                let (text,colour)=match ping {Some(ms)=>(format!("{ms} ms"),design::c().stream_accent),None=>("– ms".into(),MUTED)};
                                let galley=ui.painter().layout_no_wrap(text,design::display(15.),colour);
                                ui.painter().galley(egui::pos2(slot.left(),slot.center().y-galley.size().y/2.),galley,colour);
                            } else {
                                let text="Update Secpar on that computer to change this";
                                ui.add(egui::Label::new(egui::RichText::new(text).size(12.5).color(TEXT)).truncate());
                            }
                            if waiting.is_none() {
                                for ((page,kind,tip,value,_),slot) in drops.iter().zip(&slots) {
                                    let open=open_page==Some(*page);
                                    let w=DROP_COMPACT+if layout.values {slot+6.} else {0.};
                                    let (rect,hit)=ui.allocate_exact_size(Vec2::new(w,GLYPH),Sense::click());
                                    let hit=hit.on_hover_text(format!("{tip}: {value}"));
                                    let fill=if hit.hovered()||open {Color32::from_rgb(30,38,50)} else {Color32::from_rgb(22,29,39)};
                                    ui.painter().rect(rect,16.,fill,Stroke::new(1.,if open {design::c().stream_accent} else {Color32::from_rgb(42,51,64)}),egui::StrokeKind::Inside);
                                    icon(ui,*kind,Rect::from_center_size(egui::pos2(rect.left()+20.,rect.center().y),egui::vec2(16.,16.)),MUTED);
                                    if layout.values {
                                        let mut job=egui::text::LayoutJob::simple_singleline(value.clone(),value_font.clone(),TEXT);
                                        job.wrap=egui::text::TextWrapping::truncate_at_width(*slot);
                                        let galley=ui.painter().layout_job(job);
                                        ui.painter().galley(egui::pos2(rect.left()+34.,rect.center().y-galley.size().y/2.),galley,TEXT);
                                    }
                                    icon(ui,if open {Icon::ChevronUp} else {Icon::ChevronDown},Rect::from_center_size(egui::pos2(rect.right()-15.,rect.center().y),egui::vec2(12.,12.)),MUTED);
                                    if hit.clicked() {picked=Some(*page);}
                                    if open {menu_at=Some(egui::pos2(rect.left(),rect.bottom()+14.));}
                                }
                                let (line,_)=ui.allocate_exact_size(Vec2::new(1.,20.),Sense::hover());
                                ui.painter().rect_filled(line,0.,Color32::from_rgb(42,51,64));
                                // A glyph button: on (mint ring and tint) when its thing is on.
                                let glyph=|ui:&mut egui::Ui,kind:Icon,tip:&str,enabled:bool,on:bool|{
                                    let (rect,hit)=ui.allocate_exact_size(Vec2::new(GLYPH,GLYPH),if enabled {Sense::click()} else {Sense::hover()});
                                    let hit=hit.on_hover_text(tip);
                                    if on {ui.painter().circle_filled(rect.center(),16.,on_fill());}
                                    else if hit.hovered() {ui.painter().circle_filled(rect.center(),16.,Color32::from_rgb(22,29,39));}
                                    icon(ui,kind,Rect::from_center_size(rect.center(),egui::vec2(16.,16.)),if !enabled {MUTED} else if on||hit.hovered() {design::c().stream_accent} else {TEXT});
                                    (hit.clicked(),rect)
                                };
                                // Microphone and camera: the glyph turns it on and off; the chevron beside it
                                // picks which one is sent, on a page under it like the other dropdowns.
                                let split=|ui:&mut egui::Ui,kind:Icon,tip:&str,sources:&str,on:bool,open:bool|{
                                    let (rect,_)=ui.allocate_exact_size(Vec2::new(GLYPH+SPLIT,GLYPH),Sense::hover());
                                    let toggle=ui.interact(Rect::from_min_size(rect.min,Vec2::new(GLYPH,GLYPH)),ui.id().with((tip,0)),Sense::click()).on_hover_text(tip);
                                    let chevron=ui.interact(Rect::from_min_max(egui::pos2(rect.left()+GLYPH-4.,rect.top()),rect.max),ui.id().with((tip,1)),Sense::click()).on_hover_text(sources);
                                    if on||open||toggle.hovered()||chevron.hovered() {
                                        ui.painter().rect_filled(rect,16.,if on {on_fill()} else {Color32::from_rgb(22,29,39)});
                                    }
                                    if open {ui.painter().rect_stroke(rect,16.,Stroke::new(1.,design::c().stream_accent),egui::StrokeKind::Inside);}
                                    icon(ui,kind,Rect::from_center_size(egui::pos2(rect.left()+GLYPH/2.,rect.center().y),egui::vec2(16.,16.)),if on||toggle.hovered() {design::c().stream_accent} else {TEXT});
                                    icon(ui,if open {Icon::ChevronUp} else {Icon::ChevronDown},Rect::from_center_size(egui::pos2(rect.right()-10.,rect.center().y),egui::vec2(11.,11.)),if chevron.hovered()||open {design::c().stream_accent} else {MUTED});
                                    (toggle.clicked(),chevron.clicked(),rect)
                                };
                                if self.client.audio {
                                    let (toggle,pick,rect)=split(ui,if muted {Icon::Mute} else {Icon::Audio},if muted {"Unmute audio"} else {"Mute audio"},"Audio",muted,open_page==Some(7));
                                    if toggle {mute_click=true;}
                                    if pick {picked=Some(7);}
                                    if open_page==Some(7) {menu_at=Some(egui::pos2(rect.left(),rect.bottom()+14.));}
                                }
                                if mic_offered {
                                    let tip=if self.mic_asked && self.mic.is_none() {"Microphone: starting"} else if self.mic.is_some() {"Stop sending your microphone"} else {"Send your microphone"};
                                    let (toggle,pick,rect)=split(ui,Icon::Mic,tip,"Choose the microphone",self.mic.is_some(),open_page==Some(5));
                                    if toggle {mic_click=true;}
                                    if pick {picked=Some(5);}
                                    if open_page==Some(5) {menu_at=Some(egui::pos2(rect.left(),rect.bottom()+14.));}
                                }
                                // A narrow window moves the camera into More.
                                if cam_offered && !layout.tight {
                                    let tip=if self.cam_asked && self.cam.is_none() {"Camera: starting"} else if self.cam.is_some() {"Stop sending your camera"} else {"Send your camera"};
                                    let (toggle,pick,rect)=split(ui,Icon::Video,tip,"Choose the camera",self.cam.is_some(),open_page==Some(6));
                                    if toggle {cam_click=true;}
                                    if pick {picked=Some(6);}
                                    if open_page==Some(6) {menu_at=Some(egui::pos2(rect.left(),rect.bottom()+14.));}
                                }
                                // Files: a panel over the right of the stream, on this computer. Mint while open.
                                if files_offered && glyph(ui,Icon::Folder,if self.files_panel_open {"Close Files"} else {"Files on this computer"},true,self.files_panel_open).0 {files_click=true;}
                                // Colour, Send logs, Stats for nerds and the special keys: one More menu.
                                let under_more=matches!(open_page,Some(3|8)) || open_page==Some(6) && cam_offered && layout.tight;
                                let (more,rect)=glyph(ui,Icon::More,"More",true,under_more);
                                if more {picked=Some(8);}
                                if under_more {menu_at=Some(egui::pos2(rect.left(),rect.bottom()+14.));}
                                if layout.tight {ctx.data_mut(|d|d.insert_temp(egui::Id::new("stream-bar-tight"),true));}
                                else {ctx.data_mut(|d|d.remove::<bool>(egui::Id::new("stream-bar-tight")));}
                                if glyph(ui,if self.fs.on {Icon::Windowed} else {Icon::Window},&format!("{} ({})",if self.fs.on {"Window"} else {"Fullscreen"},self.client.escape.chord(keys::Escape::Fullscreen)),true,false).0 {clicks.2=true;}
                                // Disconnect: a quiet red pill, red text on a dark red fill; only its glyph when tight.
                                let text=ui.painter().layout_no_wrap("Disconnect".into(),design::display(13.),RED);
                                let (rect,hit)=ui.allocate_exact_size(Vec2::new(if layout.tight {GLYPH} else {text.size().x+28.},GLYPH),Sense::click());
                                let chord=self.client.escape.chord(keys::Escape::Disconnect);
                                let hit=hit.on_hover_text(if layout.tight {format!("Disconnect ({chord})")} else {chord.to_string()});
                                ui.painter().rect_filled(rect,16.,if hit.hovered() {Color32::from_rgb(92,32,36)} else {Color32::from_rgb(64,24,28)});
                                if layout.tight {icon(ui,Icon::Exit,Rect::from_center_size(rect.center(),egui::vec2(16.,16.)),RED);}
                                else {ui.painter().galley(rect.center()-text.size()/2.,text,RED);}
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
            if let Some(page)=picked {
                let same=open_page==Some(page) || (page==8 && open_page==Some(3));
                if same {self.stream_menu_open=false;} else {self.stream_menu_open=true;self.menu_page=page;}
            }
            // Its control is gone (the last other computer went offline, the host took its microphone
            // away): the list goes with it. One just picked is placed on the next frame.
            if menu_at.is_none() && picked.is_none() {self.stream_menu_open=false;}
            if menu_at.is_none() && self.stream_menu_open {ctx.request_repaint();}
            match self.stream_menu_page(ctx,menu_at,&full,sending,cam_offered,&others) {
                Some(More::Colour)=>colour_click=true,
                Some(More::Smooth)=>{
                    self.client.smooth=!self.client.smooth;self.client.save();
                    self.send(Command::Smooth(self.client.smooth));
                }
                Some(More::Logs)=>clicks.1=true,
                Some(More::Camera)=>cam_click=true,
                Some(More::CtrlAltDel)=>self.send_keys(&[0xA2,0xA4,0x2E]),
                Some(More::WindowsKey)=>self.send_keys(&[0x5B]),
                None=>{}
            }
            if files_click {self.toggle_files_panel();}
            if mute_click {crate::audio::MUTED.store(!muted,std::sync::atomic::Ordering::Relaxed);}
            if mic_click {self.toggle_mic();}
            if cam_click {self.toggle_cam();}
            if colour_click {
                // Saved as the setting too, and the stream is asked for again in the new colour.
                self.client.full_colour=!self.client.full_colour;self.client.save();
                self.send(Command::FullColour(self.client.full_colour));
            }
            if clicks.2 {self.set_fullscreen(ctx,!self.fs.on);}
            if clicks.3 {secpar_client::connlog::note("stream","ended","Disconnect in the stream bar",0);self.capture(ctx,false);self.send(Command::Stop);self.stream_menu_open=false;}
            // A device asking to connect sits right under the bar, the lines under it.
            let ask=if self.nearby_asks.is_empty() {0.} else {ASK_H+8.};
            (below,middle)=(bar.bottom()+8.+ask+if answer.is_some() {36.} else {0.},bar.center().x);
            if let Some((text,at,sent))=&answer {
                // Full for the first second, then fades out by three.
                let fade=(1.-(at.elapsed().as_secs_f32()-1.)/2.).clamp(0.,1.);
                egui::Area::new(egui::Id::new("stream-stats-logs")).order(egui::Order::Middle).interactable(false)
                    .pivot(Align2::CENTER_TOP).fixed_pos(egui::pos2(bar.center().x,bar.bottom()+8.+ask)).show(ctx,|ui|{
                        ui.set_opacity(fade);ui.set_max_width((width-24.).max(80.));
                        egui::Frame::new().fill(Color32::from_rgba_unmultiplied(9,12,16,235)).stroke(Stroke::new(1.,Color32::from_rgb(35,44,57)))
                            .corner_radius(13).inner_margin(egui::Margin::symmetric(12,5)).show(ui,|ui|{
                                ui.horizontal(|ui|{
                                    ui.spacing_mut().item_spacing.x=6.;
                                    let (r,_)=ui.allocate_exact_size(Vec2::new(14.,14.),Sense::hover());
                                    icon(ui,if *sent {Icon::Check} else {Icon::Close},r,if *sent {design::c().stream_accent} else {RED});
                                    ui.add(egui::Label::new(egui::RichText::new(text).size(12.).color(TEXT)).truncate());
                                });
                            });
                    });
            }
            if clicks.1 {
                self.strip_logs.lock().unwrap().0=true;
                let (state,ctx)=(self.strip_logs.clone(),ctx.clone());
                std::thread::spawn(move||{
                    let answer=crate::logs::send();
                    let sent=answer.is_ok();
                    let text=answer.unwrap_or_else(|e|e);
                    crate::notice("Secpar",&text);
                    *state.lock().unwrap()=(false,Some((text,std::time::Instant::now(),sent)));
                    ctx.request_repaint();
                });
            }
        } else {
            self.strip_send_bounds=None;
            self.stream_menu_open=false;
            self.stream_menu_bounds=None;
        }
        // Full colour turned off or back on: the same fading line, shown with the bar open or closed.
        if let Some((text,at))=self.colour_note.clone().filter(|(_,at)|at.elapsed()<std::time::Duration::from_secs(3)) {
            ctx.request_repaint();
            let fade=(1.-(at.elapsed().as_secs_f32()-1.)/2.).clamp(0.,1.);
            let on=!text.contains("off");
            egui::Area::new(egui::Id::new("stream-colour-note")).order(egui::Order::Middle).interactable(false)
                .pivot(Align2::CENTER_TOP).fixed_pos(egui::pos2(middle,below)).show(ctx,|ui|{
                    ui.set_opacity(fade);
                    egui::Frame::new().fill(Color32::from_rgba_unmultiplied(9,12,16,235)).stroke(Stroke::new(1.,Color32::from_rgb(35,44,57)))
                        .corner_radius(13).inner_margin(egui::Margin::symmetric(12,5)).show(ui,|ui|{
                            ui.horizontal(|ui|{
                                ui.spacing_mut().item_spacing.x=6.;
                                let (r,_)=ui.allocate_exact_size(Vec2::new(14.,14.),Sense::hover());
                                icon(ui,Icon::Palette,r,if on {design::c().stream_accent} else {TEXT});
                                ui.label(egui::RichText::new(&text).size(12.).color(TEXT));
                            });
                        });
                });
            below+=36.;
        } else if self.colour_note.is_some() {
            self.colour_note=None;
        }
        self.switch_line(ctx,egui::pos2(middle,below));
    }
    /// Every number of the video, for Stats for nerds and the ping's tooltip.
    fn stats_text(&self)->String {
        let decoder=self.client.active_decoder.as_ref().map(|d| {
            let d = if self.full_colour {format!("{d} · 4:4:4")} else {d.clone()};
            // Two lines in the stats panel, so the decoder name never wraps on its own.
            format!("{:.0} decoded · {:.0} drawn fps   ·   {d}", self.frame_rates.3, self.frame_rates.4)
        });
        let full=strip_text(self.dimensions,self.stream_fps,&self.status,self.stream_stats,decoder.as_deref());
        let full=match self.host_encoder.as_str() {"slow"=>format!("{full}   ·   Host encoder limit"),"software"=>format!("{full}   ·   Software encoder"),_=>full};
        match self.stream_loss {Some(l) if self.stream_stats.is_some()=>format!("{full}   ·   {}",loss_text(l)),_=>full}
    }
    /// Stats for nerds pinned over the stream, bar open or closed: the delay and the video. Clicks go
    /// through it to the computer; only its pin takes them. Menus and Files open over it.
    fn pinned_stats(&mut self,ctx:&egui::Context) {
        self.stats_pin_bounds=None;
        // Its own page in the menu shows the same numbers.
        let on_page=self.stream_menu_open && self.menu_page==3;
        let room=ctx.content_rect().size();
        if !self.client.stats_pinned || self.texture.is_none() || on_page || room.x<PINNED_W+40. || room.y<260. {return;}
        // A short window packs the video numbers onto fewer lines; a very short one has room for the delay alone.
        let video=room.y>=340. || self.delay.is_empty();
        let full=if room.y<400. {pack(&self.stats_text(),36)} else {self.stats_text()};
        let panel=egui::Area::new(egui::Id::new("stream-stats-pinned")).order(egui::Order::Middle).interactable(false).constrain(false)
            .fixed_pos(egui::pos2(12.,64.)).show(ctx,|ui|{
                egui::Frame::new().fill(Color32::from_rgba_unmultiplied(9,12,16,190)).stroke(Stroke::new(1.,Color32::from_rgb(35,44,57)))
                    .corner_radius(16).inner_margin(8).show(ui,|ui|{
                        ui.set_width(PINNED_W);ui.spacing_mut().item_spacing.y=0.;
                        ui.allocate_ui_with_layout(Vec2::new(PINNED_W,PIN),egui::Layout::left_to_right(egui::Align::Center),|ui|{
                            ui.set_min_height(PIN);ui.add_space(FOOTER_LEFT);ui.label(egui::RichText::new("Stats for nerds").size(12.).color(TEXT));
                        });
                        egui::Frame::new().inner_margin(egui::Margin{left:FOOTER_LEFT as i8,right:FOOTER_LEFT as i8,top:2,bottom:4}).show(ui,|ui|{
                            ui.spacing_mut().item_spacing.y=4.;
                            delay_rows(ui,&self.delay);
                            if video {video_rows(ui,&full);}
                        });
                    });
            }).response.rect;
        let pin=egui::Area::new(egui::Id::new("stream-stats-pin")).order(egui::Order::Middle).constrain(false)
            .fixed_pos(egui::pos2(panel.right()-9.-PIN,panel.top()+9.)).show(ctx,|ui|pin_button(ui,true));
        self.stats_pin_bounds=Some(pin.response.rect);
        if pin.inner {self.client.stats_pinned=false;self.client.save();self.stats_pin_bounds=None;ctx.request_repaint();}
    }
    /// Under the bar: the computer being connected to, or for a moment the one that did not answer or
    /// what went wrong with the microphone or camera.
    fn switch_line(&mut self,ctx:&egui::Context,at:Pos2) {
        if self.switch_failed.as_ref().is_some_and(|(_,since)|since.elapsed()>=switch::NOTE_SHOW) {self.switch_failed=None;}
        // The host went away and is being connected to again. A blink shorter than a second says nothing.
        let mut away=false;
        if let Some(since)=self.host_restarted.filter(|_|self.texture.is_some()) {
            away=since.elapsed()>=RECONNECT_SHOW;
            if !away {ctx.request_repaint_after(RECONNECT_SHOW-since.elapsed().min(RECONNECT_SHOW));}
        }
        // An open menu says it itself, on the computer's row.
        if self.stream_menu_open && self.switching.is_some() {return;}
        let show=if cfg!(feature="ui-review") {f32::MAX} else {switch::NOTE_SECS};
        if self.stream_note.as_ref().is_some_and(|(_,_,since)|since.elapsed().as_secs_f32()>=show) {self.stream_note=None;}
        // (text, icon and how clearly it shows; none while it still connects)
        let (text,note)=match (&self.switching,&self.switch_failed,&self.stream_note) {
            (Some(next),..)=>(next.line(),None),
            _ if away=>("Reconnecting…".into(),None),
            (None,Some((text,since)),_)=>(text.clone(),Some((Icon::Display,1.-(since.elapsed().as_secs_f32()-1.)/2.))),
            (None,None,Some((which,text,since)))=>(text.clone(),Some((*which,if cfg!(feature="ui-review") {1.} else {switch::NOTE_SECS-since.elapsed().as_secs_f32()}))),
            _=>return,
        };
        // A long name keeps to the window.
        let room=(ctx.content_rect().width()-24.).max(80.);
        egui::Area::new(egui::Id::new("stream-switch-note")).order(egui::Order::Middle).interactable(false)
            .pivot(Align2::CENTER_TOP).fixed_pos(at).show(ctx,|ui|{
                if let Some((_,clear))=note {ui.set_opacity(clear.clamp(0.,1.));ctx.request_repaint();}
                ui.set_max_width(room);
                egui::Frame::new().fill(Color32::from_rgba_unmultiplied(9,12,16,235)).stroke(Stroke::new(1.,Color32::from_rgb(35,44,57)))
                    .corner_radius(13).inner_margin(egui::Margin::symmetric(12,5)).show(ui,|ui|{
                        ui.horizontal(|ui|{
                            ui.spacing_mut().item_spacing.x=6.;
                            if let Some((which,_))=note {let (r,_)=ui.allocate_exact_size(Vec2::new(14.,14.),Sense::hover());icon(ui,which,r,TEXT);}
                            else {ui.add(egui::Spinner::new().size(14.).color(design::c().stream_accent));}
                            ui.add(egui::Label::new(egui::RichText::new(text).size(12.).color(TEXT)).truncate());
                        });
                    });
            });
    }

    /// The Files glyph: opens the panel on the streamed computer, or closes it.
    pub(super) fn toggle_files_panel(&mut self) {
        self.files_panel_open=!self.files_panel_open;
        self.stream_menu_open=false;
        if self.files_panel_open {self.files_on_streamed_computer(false);}
    }
    /// Points the files connection at the computer being streamed, unless it already is.
    fn files_on_streamed_computer(&mut self,again:bool) {
        let Some(c)=self.computer.clone().filter(|_|!self.guest_session) else {return};
        if !again && self.files.session_for()==Some(c.id.as_str()) {return;}
        self.files.close();
        self.files.background(&c.id,&c.name,self.session_account.clone(),files::Source::Saved(c.clone()));
    }
    /// The Files panel over the right of the running stream (owner, 2026-12-15), and files dropped
    /// on the stream: sent to the folder open in Files, or the computer's received files folder.
    /// A device on the streamed computer's network asking to connect. Any trusted device may
    /// answer it, so it shows over the stream, paired with the system popup.
    pub(super) fn nearby_asks_overlay(&mut self,ctx:&egui::Context) {
        let Some((id,name))=self.nearby_asks.first().cloned() else {return};
        let top=ctx.content_rect().center_top()+Vec2::new(0.,self.strip_send_bounds.map_or(56.,|bar|bar.bottom()+8.));
        egui::Area::new(egui::Id::new("stream-nearby-ask")).order(egui::Order::Foreground)
            .pivot(Align2::CENTER_TOP).fixed_pos(top).show(ctx,|ui|{
                egui::Frame::new().fill(Color32::from_rgba_unmultiplied(9,12,16,235)).stroke(Stroke::new(1.,Color32::from_rgb(35,44,57)))
                    .corner_radius(18).inner_margin(egui::Margin{left:14,right:6,top:5,bottom:5}).show(ui,|ui|{
                        design::over_stream(ui,|ui|ui.horizontal(|ui|{
                            ui.spacing_mut().item_spacing.x=8.;
                            let (r,_)=ui.allocate_exact_size(Vec2::new(14.,14.),Sense::hover());
                            icon(ui,Icon::Users,r,design::c().stream_accent);
                            let who=if name.is_empty() {"A device"} else {name.as_str()};
                            // A long name is cut before it pushes the answers off the window.
                            let room=(ctx.content_rect().width()-24.-20.-22.-2.*(72.+8.)).max(60.);
                            ui.scope(|ui|{ui.set_max_width(room);ui.add(egui::Label::new(egui::RichText::new(format!("{who} wants to connect")).size(13.).color(TEXT)).truncate());});
                            let mut answer=None;
                            if ui.add(design::pill("Allow",true)).clicked() {answer=Some(true);}
                            if ui.add(design::pill("Deny",false)).clicked() {answer=Some(false);}
                            if let Some(allow)=answer {
                                self.nearby_asks.retain(|(known,_)|*known!=id);
                                self.send(Command::NearbyAnswer(id.clone(),allow));
                            }
                        }));
                    });
            });
    }
    pub(super) fn files_panel(&mut self,ctx:&egui::Context) {
        let streamed=self.computer.as_ref().filter(|_|!self.guest_session && self.texture.is_some()).map(|c|c.id.clone());
        let Some(id)=streamed else {self.files_panel_open=false;self.files_panel_bounds=None;return};
        // Dragging files over the stream: say where they go before they are let go.
        let (hovered,dropped)=ctx.input(|i|(i.raw.hovered_files.len(),i.raw.dropped_files.iter().filter_map(|f|f.path.clone()).collect::<Vec<_>>()));
        #[cfg(feature="ui-review")]
        let hovered=if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("drop")) {3} else {hovered};
        if hovered>0 {
            let screen=ctx.content_rect();
            let painter=ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground,egui::Id::new("stream-drop")));
            painter.rect_filled(screen,0.,Color32::from_rgba_unmultiplied(8,14,18,115));
            painter.rect_stroke(screen.shrink(12.),22.,Stroke::new(2.,design::c().stream_accent),egui::StrokeKind::Inside);
            let what=if hovered==1 {"Drop to send 1 file".to_string()} else {format!("Drop to send {hovered} files")};
            let to=if self.files.online_with(&id) {format!("to {} on the host",self.files.drop_target())} else {"to the host".into()};
            let big=painter.layout_no_wrap(what,design::display(22.),TEXT);
            let mut job=egui::text::LayoutJob::simple_singleline(to,FontId::proportional(14.),MUTED);
            job.wrap=egui::text::TextWrapping::truncate_at_width((screen.width()-110.).max(60.));
            let small=painter.layout_job(job);
            let card=Rect::from_center_size(screen.center(),Vec2::new(big.size().x.max(small.size().x)+68.,big.size().y+small.size().y+60.));
            painter.rect(card,22.,Color32::from_rgba_unmultiplied(12,16,22,220),Stroke::new(1.,Color32::from_rgb(42,51,63)),egui::StrokeKind::Inside);
            painter.galley(egui::pos2(card.center().x-big.size().x/2.,card.top()+26.),big.clone(),TEXT);
            painter.galley(egui::pos2(card.center().x-small.size().x/2.,card.top()+34.+big.size().y),small,MUTED);
            ctx.request_repaint();
        }
        // With the panel open its own listing takes the drop, as the Files page does.
        if !dropped.is_empty() && !self.files_panel_open {
            if self.files.online_with(&id) {self.files.drop_upload(dropped);}
            else {self.files_panel_open=true;self.files_on_streamed_computer(false);self.say(Icon::Folder,"Files is still connecting. Drop them again.".into());}
        }
        if !self.files_panel_open {self.files_panel_bounds=None;return;}
        let screen=ctx.content_rect();
        let width=(screen.width()*0.42).clamp(360.,520.).min(screen.width()-24.);
        let top=if self.show_stream_stats {screen.top()+70.} else {screen.top()+12.};
        let rect=Rect::from_min_max(egui::pos2(screen.right()-12.-width,top),egui::pos2(screen.right()-12.,screen.bottom()-12.));
        let mut out=files::StreamPanel::Stay;
        let shown=egui::Area::new(egui::Id::new("stream-files")).order(egui::Order::Foreground).fixed_pos(rect.min).show(ctx,|ui|{
            egui::Frame::new().fill(Color32::from_rgba_unmultiplied(11,15,20,242)).stroke(Stroke::new(1.,Color32::from_rgb(42,51,63)))
                .corner_radius(22).inner_margin(egui::Margin::same(16)).shadow(egui::epaint::Shadow{offset:[0,18],blur:44,spread:0,color:Color32::from_black_alpha(140)})
                .show(ui,|ui|{
                    let inner=rect.size()-Vec2::splat(32.);
                    ui.set_min_size(inner);ui.set_max_size(inner);
                    out=design::over_stream(ui,|ui|self.files.stream_panel(ui));
                });
        });
        self.files_panel_bounds=Some(shown.response.rect);
        match out {
            files::StreamPanel::Close=>{self.files_panel_open=false;self.files_panel_bounds=None;}
            files::StreamPanel::Reopen=>self.files_on_streamed_computer(true),
            files::StreamPanel::Stay=>{}
        }
    }

    /// Keys pressed in order and released in reverse, as one chord on the streamed computer.
    fn send_keys(&mut self,vks:&[u32]) {
        for vk in vks {self.send(Command::Input(serde_json::json!({"t":"key","vk":vk,"down":true})));}
        for vk in vks.iter().rev() {self.send(Command::Input(serde_json::json!({"t":"key","vk":vk,"down":false})));}
    }

    /// The open dropdown's list, hung under its control in the bar. More's choices come back to the bar.
    fn stream_menu_page(&mut self,ctx:&egui::Context,at:Option<Pos2>,full:&str,sending:bool,cam_offered:bool,others:&[switch::Choice])->Option<More> {
        let Some(at)=at.filter(|_|self.stream_menu_open) else {
            self.stream_menu_bounds=None;
            return None;
        };
        let mut chosen=None;
        let page=self.menu_page;
        let mut w=if page==3 || page==4 {300.} else if page>=5 {260.} else {240.};
        if page==5 || page==6 {
            // Wide enough for the longest device name, so "Microphone (NVIDIA Broadcast)" is not cut
            // to the part every microphone shares; past the window's width, names still truncate.
            let names=if page==6 {crate::sources::cameras(Some(ctx))} else {crate::sources::microphones(Some(ctx))};
            let longest=names.into_iter().map(|n|ctx.fonts_mut(|f|f.layout_no_wrap(n,FontId::proportional(14.),TEXT).size().x)).fold(0.,f32::max);
            w=(longest+100.).clamp(260.,(ctx.content_rect().width()-40.).max(260.));
        }
        if page==2 {
            // As wide as the longest name with its ping or owner, up to a point; past that names truncate.
            let wide=|text:&str,size:f32|ctx.fonts_mut(|f|f.layout_no_wrap(text.into(),FontId::proportional(size),TEXT).size().x);
            let names=self.displays.iter().map(|(_,name)|wide(name,14.)).chain(others.iter().map(|o|wide(&crate::scripts::shown(&o.name),14.)
                +o.friend.as_ref().map_or(56.,|f|wide(f,12.)+24.)));
            w=(names.fold(0.,f32::max)+100.).clamp(240.,(ctx.content_rect().width()-40.).clamp(240.,420.));
        }
        let at=egui::pos2(at.x.min(ctx.content_rect().width()-w-28.).max(12.),at.y);
        let panel=egui::Area::new(egui::Id::new("stream-menu-panel")).order(egui::Order::Foreground)
            .fixed_pos(at).show(ctx,|ui|{
                egui::Frame::new().fill(Color32::from_rgba_unmultiplied(15,20,27,248)).stroke(Stroke::new(1.,Color32::from_rgb(35,44,57))).corner_radius(16).inner_margin(8).show(ui,|ui|design::over_stream(ui,|ui|{
                    ui.set_width(w);ui.spacing_mut().item_spacing.y=0.;
                    // Scroll bars beside the rows, not over them.
                    ui.spacing_mut().scroll=egui::style::ScrollStyle::solid();
                    if page==4 {
                        // In a small window the page scrolls instead of running past the edge.
                        let room=(ctx.content_rect().height()-110.).max(80.);
                        design::scroll(ui, egui::ScrollArea::vertical().max_height(room).min_scrolled_height(room),|ui|{
                            // Quality: the stream's size, frame rate and bitrate, then how this computer
                            // decodes it (owner, 2026-12-18: all three change while connected).
                            let pad=egui::Margin{left:FOOTER_LEFT as i8,right:FOOTER_LEFT as i8,top:0,bottom:0};
                            heading(ui,"Resolution");
                            let sizes:Vec<&str>=SIZES.iter().map(|(l,_)|*l).collect();
                            let at=SIZES.iter().position(|(_,s)|*s==(self.options.width,self.options.height)).unwrap_or(usize::MAX);
                            if let Some(i)=ui.push_id("quality-size",|ui|egui::Frame::new().inner_margin(pad).show(ui,|ui|design::segmented(ui,&sizes,at)).inner).inner {
                                let (w,h)=SIZES[i].1;
                                // Automatic stays automatic: its ceiling follows the size.
                                let auto=stream_bitrate_index(&self.options)==0;
                                self.options.width=w;self.options.height=h;self.send(Command::Size(w,h));
                                if auto {self.options.max_kbps=auto_kbps(w,h,self.options.fps);self.send(Command::Rate(self.options.fps,self.options.max_kbps));}
                                self.resize_wait=Some((std::time::Instant::now(),(w,h)));
                            }
                            ui.add_space(8.);
                            heading(ui,"Frame rate");
                            let rates:Vec<String>=RATES.iter().map(|r|format!("{r} fps")).collect();
                            let rates:Vec<&str>=rates.iter().map(|r|r.as_str()).collect();
                            let at=RATES.iter().position(|r|*r==self.options.fps).unwrap_or(usize::MAX);
                            let mut rate=None;
                            if let Some(i)=ui.push_id("quality-rate",|ui|egui::Frame::new().inner_margin(pad).show(ui,|ui|design::segmented(ui,&rates,at)).inner).inner {rate=Some((RATES[i],stream_bitrate_index(&self.options)));}
                            ui.add_space(8.);
                            heading(ui,"Bitrate (Mb/s)");
                            let at=stream_bitrate_index(&self.options);
                            if let Some(i)=ui.push_id("quality-bitrate",|ui|egui::Frame::new().inner_margin(pad).show(ui,|ui|design::segmented(ui,&BITRATE_SHORT,at)).inner).inner {rate=Some((self.options.fps,i));}
                            if let Some((fps,i))=rate {
                                let kbps=if BITRATES[i]==0 {auto_kbps(self.options.width,self.options.height,fps)} else {BITRATES[i]};
                                self.options.fps=fps;self.options.max_kbps=kbps;
                                // Saved as the setting too, as the size, the codec and the decoder are.
                                self.client.fps=fps;self.client.kbps=BITRATES[i];self.client.save();
                                self.send(Command::Rate(fps,kbps));
                            }
                            ui.add_space(4.);
                            ui.add_space(8.);
                            heading(ui,"Codec");
                            let codecs=video::CodecChoice::usable(self.client.decoder);
                            let names:Vec<&str>=codecs.iter().map(|c|if *c==video::CodecChoice::Automatic {"Auto"} else {c.label()}).collect();
                            let at=codecs.iter().position(|c|*c==self.client.codec).unwrap_or(0);
                            if let Some(i)=ui.push_id("quality-codec",|ui|egui::Frame::new().inner_margin(pad).show(ui,|ui|design::segmented(ui,&names,at)).inner).inner {
                                self.client.pick_codec(codecs[i]);self.client.save();self.ask_codecs();
                            }
                            ui.add_space(8.);
                            heading(ui,"Decoder");
                            let prefs:Vec<video::Preference>=[video::Preference::Automatic,video::Preference::Software,video::Preference::HARDWARE].into_iter()
                                .filter(|p|*p!=video::Preference::HARDWARE || video::hardware_available()!=Some(false)).collect();
                            let names:Vec<&str>=prefs.iter().map(|p|decoder_short(*p)).collect();
                            let at=prefs.iter().position(|p|*p==self.client.decoder).unwrap_or(usize::MAX);
                            if let Some(i)=ui.push_id("quality-decoder",|ui|egui::Frame::new().inner_margin(pad).show(ui,|ui|design::segmented(ui,&names,at)).inner).inner {
                                let preference=prefs[i];
                                self.client.decoder=preference;self.client.save();self.decoder=None;self.ensure_video_decoder(ctx);self.client.active_decoder=None;self.send(Command::Keyframe);self.ask_codecs();
                            }
                            if let Some(active)=&self.client.active_decoder {ui.add_space(6.);ui.horizontal(|ui|{ui.add_space(FOOTER_LEFT);ui.label(egui::RichText::new(active).size(11.).color(MUTED));});}
                        });
                    } else if page==8 {
                        if row(ui,Icon::Keyboard,"Ctrl+Alt+Del","",false,false,false).clicked(){chosen=Some(More::CtrlAltDel);self.stream_menu_open=false;}
                        if row(ui,Icon::Keyboard,"Windows key","",false,false,false).clicked(){chosen=Some(More::WindowsKey);self.stream_menu_open=false;}
                        divider(ui);
                        if cam_offered && ctx.data(|d|d.get_temp::<bool>(egui::Id::new("stream-bar-tight"))).unwrap_or(false) {
                            if row(ui,Icon::Video,"Camera","",false,self.cam.is_some(),false).clicked(){chosen=Some(More::Camera);self.stream_menu_open=false;}
                            if row(ui,Icon::Video,"Choose the camera","",true,false,false).clicked(){self.menu_page=6;}
                        }
                        if row(ui,Icon::Palette,"Full colour (4:4:4)","",false,self.client.full_colour,false).clicked(){chosen=Some(More::Colour);self.stream_menu_open=false;}
                        // Only where it changes something: a computer whose encoder can't keep up.
                        if (self.client.smooth || self.host_encoder=="slow") && row(ui,Icon::Speed,"Prefer smooth motion","",false,self.client.smooth,false).clicked() {chosen=Some(More::Smooth);self.stream_menu_open=false;}
                        if row(ui,Icon::Stats,"Stats for nerds","",true,false,false).clicked(){self.menu_page=3;}
                        ui.add_enabled_ui(!sending,|ui|{
                            if row(ui,Icon::FileUp,if sending {"Sending logs…"} else {"Send logs"},"",false,false,false).clicked(){chosen=Some(More::Logs);self.stream_menu_open=false;}
                        });
                    } else if page==7 {
                        // Volume on this computer, then the output to play it on.
                        ui.add_space(4.);
                        ui.horizontal(|ui|{
                            ui.add_space(FOOTER_LEFT);
                            let mut v=crate::audio::VOLUME.load(std::sync::atomic::Ordering::Relaxed);
                            let (r,_)=ui.allocate_exact_size(Vec2::new(20.,20.),Sense::hover());
                            icon(ui,if v==0 {Icon::Mute} else {Icon::Audio},r,MUTED);
                            ui.spacing_mut().slider_width=w-FOOTER_LEFT*2.-74.;
                            if ui.add(egui::Slider::new(&mut v,0..=100).show_value(false)).changed(){crate::audio::VOLUME.store(v,std::sync::atomic::Ordering::Relaxed);}
                            ui.label(egui::RichText::new(format!("{v}%")).size(12.).color(MUTED));
                        });
                        ui.add_space(4.);
                        divider(ui);
                        if row(ui,Icon::Audio,"Reopen output","",false,false,false).clicked(){self.open_audio();self.stream_menu_open=false;}
                    } else if page==5 || page==6 {
                        let camera=page==6;
                        let (names,default,chosen)=if camera {(crate::sources::cameras(Some(ctx)),crate::sources::FIRST_CAMERA,self.client.cam_source.clone())} else {(crate::sources::microphones(Some(ctx)),crate::sources::DEFAULT_MIC,self.client.mic_source.clone())};
                        let kind=if camera {Icon::Video} else {Icon::Mic};
                        let mut pick=None;
                        ui.horizontal(|ui|{ui.add_space(FOOTER_LEFT);ui.label(egui::RichText::new(if camera {"Camera to send"} else {"Microphone to send"}).size(11.).color(MUTED));});
                        ui.add_space(4.);
                        if row(ui,kind,default,"",false,chosen.is_empty(),false).clicked(){pick=Some(String::new());}
                        let mut rows=|ui:&mut egui::Ui|{for name in &names {if row(ui,kind,name,"",false,chosen==*name,false).clicked(){pick=Some(name.clone());}}};
                        // Scrolls when the window is too short for all of them.
                        design::scroll(ui, menu_scroll((ctx.content_rect().height()-150.).max(80.)),|ui|rows(ui));
                        if names.is_empty() {ui.horizontal(|ui|{ui.add_space(FOOTER_LEFT);ui.label(egui::RichText::new(if crate::sources::looked(camera) {"None found"} else {"Looking…"}).size(12.).color(MUTED));});}
                        if let Some(name)=pick {self.pick_source(camera,name);self.stream_menu_open=false;}
                    } else if page==2 {
                        let mut selected=None;
                        let mut switch_to=None;
                        let mut not_opened=None;
                        design::scroll(ui, menu_scroll((ctx.content_rect().height()-90.).max(80.)),|ui|{
                            // Headings only where there are two lists to tell apart.
                            if !others.is_empty() && !self.displays.is_empty() {ui.add_space(4.);heading(ui,"Displays");}
                            for (id,name) in &self.displays {if row(ui,Icon::Display,name,"",false,self.display==*id,false).clicked(){selected=Some(id.clone());}}
                            // The others can also open beside this one, each in its own window.
                            if let Some(computer)=self.computer.clone().filter(|_| !self.guest_session && self.displays.len()>1) {
                                divider(ui);
                                ui.horizontal(|ui|{ui.add_space(FOOTER_LEFT);ui.label(egui::RichText::new("Open in a new window").size(12.).color(MUTED));});
                                ui.add_space(4.);
                                for (id,name) in self.displays.iter().filter(|(id,_)| *id!=self.display) {
                                    if row(ui,Icon::Display,name,"",false,false,false).clicked(){
                                        if let Err(e)=crate::viewer::open(&computer,id,name,&self.options){not_opened=Some(format!("Could not open {name}: {e}"));}
                                        self.stream_menu_open=false;
                                    }
                                }
                            }
                            // Your other computers that are online, then your friends': picking one moves this
                            // stream there. The one being connected to can be called off.
                            if !others.is_empty() {
                                if !self.displays.is_empty() {divider(ui);} else {ui.add_space(4.);}
                                let mut group=None;
                                for other in others {
                                    let theirs=other.friend.is_some();
                                    if group!=Some(theirs) {
                                        if group.is_some() {divider(ui);}
                                        heading(ui,if theirs {"Friends' computers"} else {"Computers"});
                                        group=Some(theirs);
                                    }
                                    let value=if self.switching.as_ref().is_some_and(|s|s.id==other.id) {"Cancel".into()}
                                        else if let Some(friend)=&other.friend {format!("@{friend}")}
                                        else {other.ping.map(|ms|format!("{ms} ms")).unwrap_or_default()};
                                    if row(ui,Icon::Display,&crate::scripts::shown(&other.name),&value,false,false,false).clicked(){switch_to=Some(other.clone());}
                                }
                            }
                        });
                        if let Some(other)=switch_to {self.stream_menu_open=false;self.switch_computer(ctx,other);}
                        if let Some(text)=not_opened {self.say(Icon::Display,text);}
                        if let Some(id)=selected {if self.display!=id {self.display=id.clone();self.send(Command::Display(id));} self.stream_menu_open=false;}
                    } else {
                        // Stats for nerds: the full numbers, then the audio. Pinned, the numbers stay over the stream.
                        ui.horizontal(|ui|{
                            ui.set_height(PIN);ui.add_space(FOOTER_LEFT);ui.label(egui::RichText::new("Stats for nerds").size(12.).color(TEXT));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center),|ui|{
                                if pin_button(ui,self.client.stats_pinned) {
                                    self.client.stats_pinned=!self.client.stats_pinned;self.client.save();
                                    if self.client.stats_pinned {self.stream_menu_open=false;}
                                }
                            });
                        });
                        design::scroll(ui, menu_scroll((ctx.content_rect().height()-130.-PIN).max(80.)),|ui|{
                            let details=self.audio.as_ref().map(|a|a.details()).filter(|d|!d.is_empty());
                            egui::Frame::new().inner_margin(egui::Margin{left:FOOTER_LEFT as i8,right:FOOTER_LEFT as i8,top:4,bottom:4}).show(ui,|ui|{
                                ui.spacing_mut().item_spacing.y=4.;
                                delay_rows(ui,&self.delay);
                                video_rows(ui,full);
                                ui.add_space(6.);
                                ui.label(egui::RichText::new("Audio").size(11.).color(MUTED));
                                if let Some(note)=&self.notice {ui.label(egui::RichText::new(note).size(12.).color(RED));}
                                if let Some(error)=&self.audio_error {ui.label(error);}
                                if self.audio.is_none() && self.audio_error.is_none() {ui.label(egui::RichText::new(AUDIO_OFF).size(12.).color(MUTED));}
                                if let Some(details)=&details {ui.label(egui::RichText::new(details).size(12.).color(TEXT));}
                            });
                            if let Some(details)=details {if row(ui,if design::copied(ui.ctx(),"details") {Icon::Check} else {Icon::Clipboard},design::copy_label(ui,"details","Copy details"),"",false,false,false).clicked(){design::copy(ui.ctx(),"details",details);}}
                        });
                        divider(ui);
                        ui.horizontal(|ui|{
                            ui.add_space(FOOTER_LEFT);ui.label(egui::RichText::new(concat!("Secpar ",env!("CARGO_PKG_VERSION"))).size(10.).color(MUTED));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center),|ui|{ui.add_space(FOOTER_LEFT);ui.label(egui::RichText::new(format!("Release keys {}",self.client.escape.label())).size(10.).color(MUTED));});
                        });
                    }
                }));
            });
        self.stream_menu_bounds=Some(panel.response.rect);
        chosen
    }
}

/// The pinned stats' width inside its margin, and the pin's side.
const PINNED_W:f32=240.;
const PIN:f32=26.;
/// How tall the line of a device asking to connect is.
const ASK_H:f32=44.;
/// The pin in the stats' corner, mint while they are pinned.
fn pin_button(ui:&mut egui::Ui,on:bool)->bool {
    let (rect,hit)=ui.allocate_exact_size(Vec2::splat(PIN),Sense::click());
    let tip=if on {"Unpin"} else {"Pin"};
    let hit=hit.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand);
    hit.widget_info(||egui::WidgetInfo::labeled(egui::WidgetType::Button,true,tip));
    if on {ui.painter().circle_filled(rect.center(),PIN/2.,on_fill());}
    else if hit.hovered()||hit.has_focus() {ui.painter().circle_filled(rect.center(),PIN/2.,Color32::from_rgb(28,35,47));}
    icon(ui,Icon::Pin,Rect::from_center_size(rect.center(),Vec2::splat(14.)),if on||hit.hovered() {design::c().stream_accent} else {TEXT});
    hit.clicked()
}
/// The numbers with as many to a line as fit in `width` letters.
fn pack(full:&str,width:usize)->String {
    let mut lines:Vec<String>=Vec::new();
    for part in full.split("   ·   ") {
        match lines.last_mut() {
            Some(line) if line.chars().count()+3+part.chars().count()<=width=>{line.push_str(" · ");line.push_str(part);}
            _=>lines.push(part.into()),
        }
    }
    lines.join("\n")
}
/// The video's numbers, one to a line.
fn video_rows(ui:&mut egui::Ui,full:&str) {
    ui.label(egui::RichText::new("Video").size(11.).color(MUTED));
    ui.label(egui::RichText::new(full.replace("   ·   ","\n")).size(12.).color(TEXT));
}

/// The whole delay, then a bar for each part of it.
fn delay_rows(ui:&mut egui::Ui,parts:&[(&'static str,f32)]) {
    if parts.is_empty() {return;}
    let font=FontId::proportional(12.);
    let total:f32=parts.iter().map(|p|p.1).sum();
    let longest=parts.iter().map(|p|p.1).fold(1.,f32::max);
    let width=|ui:&egui::Ui,text:&str|ui.painter().layout_no_wrap(text.to_string(),font.clone(),TEXT).size().x;
    let name=parts.iter().map(|p|width(ui,p.0)).fold(0.,f32::max);
    let value=parts.iter().map(|p|width(ui,&crate::delay::label(p.1))).fold(width(ui,&crate::delay::label(total)),f32::max);
    let mut line=|name_text:&str,ms:f32,bar:bool| {
        let (rect,response)=ui.allocate_exact_size(Vec2::new(ui.available_width(),16.),Sense::hover());
        let y=rect.center().y;
        let label=crate::delay::label(ms);
        ui.painter().text(egui::pos2(rect.left(),y),Align2::LEFT_CENTER,name_text,if bar {font.clone()} else {FontId::proportional(11.)},if bar {TEXT} else {MUTED});
        ui.painter().text(egui::pos2(rect.right(),y),Align2::RIGHT_CENTER,&label,font.clone(),TEXT);
        if bar {
            let (left,right)=(rect.left()+name+10.,rect.right()-value-10.);
            let end=left+((right-left)*ms/longest).max(2.);
            ui.painter().rect_filled(Rect::from_min_max(egui::pos2(left,y-4.),egui::pos2(end,y+4.)),2.,design::c().stream_accent);
        }
        response.widget_info(||egui::WidgetInfo::labeled(egui::WidgetType::Label,true,format!("{name_text} {label}")));
    };
    line("Delay",total,false);
    for (text,ms) in parts {line(text,*ms,true);}
    ui.add_space(6.);
}

/// What a row in More asks the bar to do.
#[derive(Debug,Clone,Copy,PartialEq)]
pub(crate) enum More {Colour,Smooth,Logs,Camera,CtrlAltDel,WindowsKey}

/// The tint behind a glyph whose thing is on: a little of the accent on the bar's own dark.
fn on_fill()->Color32 {Color32::from_rgb(18,24,31).lerp_to_gamma(design::c().stream_accent,0.12)}
/// Scrolls past `height`. egui would otherwise also hold it to the panel's last height less its
/// margins, which cut the last row off with room to spare.
fn menu_scroll(height:f32)->egui::ScrollArea {egui::ScrollArea::vertical().max_height(height).min_scrolled_height(height)}
/// A small muted heading over a group of rows.
fn heading(ui:&mut egui::Ui,text:&str) {
    ui.horizontal(|ui|{ui.add_space(FOOTER_LEFT);ui.label(egui::RichText::new(text).size(11.).color(MUTED));});
    ui.add_space(2.);
}

/// The Quality chip's value: the stream's size, frame rate and decoder, "1080p60 · Auto".
pub(crate) fn quality_label(size:&str,fps:u32,decoder:video::Preference)->String {
    let sep=if size.ends_with('p') {""} else {" "};
    format!("{size}{sep}{fps} · {}",decoder_short(decoder))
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
        assert_eq!(strip_text([1280,720],60,"Connected",None,None),"Waiting for stats");
    }
    #[test]
    fn loss_reads_both_ways() {
        assert_eq!(loss_text((4,Some(0))),"Loss 0.4% down, 0.0% up");
        assert_eq!(loss_text((125,None)),"Loss 12.5% down");
    }
    #[test]
    fn strip_joins_parts() {
        let t=strip_text([1280,720],60,"Connected",Some((Some(2),18.44,59.96)),Some("H.264 · software"));
        assert_eq!(t,"1280 × 720   ·   60 fps   ·   Connected   ·   18.4 Mb/s   ·   60.0 received fps   ·   H.264 · software");
        let t=strip_text([1280,720],60,"Connected",Some((None,1.,2.)),None);
        assert!(!t.contains("RTT") && t.ends_with("2.0 received fps"));
    }
    #[test]
    fn a_short_window_packs_the_numbers() {
        assert_eq!(pack("1280 × 720   ·   60 fps   ·   Direct   ·   18.4 Mb/s",28),"1280 × 720 · 60 fps · Direct\n18.4 Mb/s");
        assert_eq!(pack("",36),"");
    }
    #[test]
    fn bar_fits_every_window_width() {
        let slots = [70., 60., 55.];
        let need = |l: &BarLayout| 12. + 40. + if l.bars { BARS_W + GAP } else { 0. } + 40. + GAP
            + slots.iter().map(|s| DROP_COMPACT + GAP + if l.values { s + 6. } else { 0. }).sum::<f32>() + 1. + GAP + 7. * (GLYPH + GAP) + 98.;
        // Wide: everything.
        let wide = BarLayout::fit(1400., true, true, true, 40., 70., &slots, 7);
        assert!(wide.bars && wide.values);
        // Narrower: the bars go first, then the values.
        let mid = BarLayout::fit(need(&BarLayout { bars: false, values: true, tight: false }), true, true, true, 40., 70., &slots, 7);
        assert!(!mid.bars && mid.values);
        for avail in [1000., 900., 800., 700.] {
            let l = BarLayout::fit(avail, true, true, true, 40., 70., &slots, 7);
            assert!(need(&l) <= avail + 0.5 || (!l.values && !l.bars), "{avail}: {l:?}");
        }
        assert!(!BarLayout::fit(650., true, true, true, 40., 70., &slots, 7).values);
        // 640-point window (616 inside the margins): tight, and then it fits with 8 glyphs.
        let tight = BarLayout::fit(616., true, true, true, 48., 70., &slots, 8);
        assert!(tight.tight && !tight.values && !tight.bars);
        let g = tight.gap();
        let used = 12. + GLYPH + g + 48. + g + slots.len() as f32 * (DROP_COMPACT + g) + 1. + g + 8. * (GLYPH + g) + GLYPH;
        assert!(used <= 616., "{used}");
        assert!(!BarLayout::fit(1000., true, true, true, 48., 70., &slots, 8).tight);
    }
    #[test]
    fn menu_strings() {
        assert_eq!(AUDIO_OFF,"Host audio is off in settings");
        assert_eq!(STRIP_HEIGHT,28.);
        assert_eq!(6.+FOOTER_LEFT,15.);
    }
}
