use crate::{design,keys,video};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub enum CaptureShortcut { #[default] CtrlAltG, CtrlShiftG, CtrlAltZ }
// Retained in persisted settings for compatibility; the stream's escape chord owns the hotkeys now.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub width:u32, pub height:u32, pub fps:u32, pub kbps:u32,
    pub audio:bool, pub clipboard:bool, pub shortcut:CaptureShortcut,
    pub decoder:video::Preference,
    pub codec:video::CodecChoice,
    /// The app version whose stream this computer's HEVC decoder failed on; Automatic then asks for
    /// H.264 until the next update. Empty: it never did.
    pub hevc_failed:String,
    /// Ask for 4:4:4 colour: sharper coloured text, about twice the video to send.
    pub full_colour:bool,
    /// Rather a smaller picture than fewer frames, on a host whose encoder is too slow for both.
    pub smooth:bool,
    /// Where Files downloads go. Empty means Downloads/Secpar.
    pub files_dir:String,
    /// While streaming, Win, Alt+Tab, Alt+F4 and the like go to the host (Windows keyboard hook).
    pub system_keys:bool,
    /// On a Mac: Cmd+C goes out as Ctrl+C. Off, Command is the Windows key.
    pub command_as_control:bool,
    /// On a Mac: 60 pictures a second on a 120 Hz display stay up two refreshes each.
    pub even_motion:bool,
    /// Copies a password manager marked as secret go to the other computer too.
    pub copied_passwords:bool,
    /// On a Mac: the video through Metal instead of OpenGL.
    pub metal:bool,
    /// On a Mac: AirDrop's radio stays off during a stream over Wi-Fi.
    pub pause_airdrop:bool,
    /// The person was told that AirDrop interrupts the Wi-Fi.
    pub airdrop_told:bool,
    /// Modifiers of the client's own hotkeys during a stream. The last key picks the action.
    pub escape:keys::EscapeKeys,
    /// What controllers appear as on the host: `x360`, `ds4`, `dualsense` or `ns2pro`.
    pub controller:String,
    /// The computer streamed last, by id: Computers opens on it as Jump back in.
    pub last_computer:String,
    /// Over the picture, a standard host cursor (text, hand, resize arrows) shows as this
    /// computer's own; false shows the host's own picture of it.
    pub device_cursors:bool,
    /// The microphone and camera sent to the host, by name. Empty: the system's default microphone
    /// and the first camera.
    pub mic_source:String,
    pub cam_source:String,
    /// The camera's height, 720 or 1080.
    pub cam_height:u32,
    /// Takes the stream's sound and background noise out of the microphone.
    pub mic_cleaning:crate::mic::Cleaning,
    /// Settings, General: send the logs to the developer by themselves after each session. Opt-in.
    pub send_session_logs:bool,
    /// A self-hosted account server (docs/self-hosting.md). Empty: Secpar's own.
    pub server:String,
    /// Settings, General, Appearance: the look and its accent, as on Android.
    pub theme:design::Theme,
    pub accent:design::Accent,
    /// The colour picked for the Custom accent.
    pub accent_custom:[u8;3],
    /// Stats for nerds stays over the stream, whatever else is clicked.
    pub stats_pinned:bool,
    /// macOS once allowed Secpar under Accessibility: a refusal now means an update lost it.
    pub mac_keys_allowed:bool,
    #[serde(skip)] pub active_decoder:Option<String>,
    #[serde(skip)] note:String,
}
impl Default for Settings {
    fn default()->Self {Self{command_as_control:true,pause_airdrop:false,metal:false,copied_passwords:false,even_motion:false,airdrop_told:false,width:1280,height:720,fps:60,kbps:0,audio:true,clipboard:true,shortcut:CaptureShortcut::default(),decoder:video::Preference::default(),codec:video::CodecChoice::default(),hevc_failed:String::new(),full_colour:false,smooth:false,files_dir:String::new(),system_keys:true,escape:keys::EscapeKeys::default(),controller:"x360".into(),last_computer:String::new(),device_cursors:false,mic_source:String::new(),cam_source:String::new(),cam_height:720,mic_cleaning:crate::mic::Cleaning::default(),send_session_logs:false,server:String::new(),theme:design::Theme::default(),accent:design::Accent::default(),accent_custom:design::CUSTOM_DEFAULT,stats_pinned:false,mac_keys_allowed:false,active_decoder:None,note:String::new()}}
}
/// Controller kinds a host may offer, with their names here. The host falls back to Xbox 360.
pub(crate) const CONTROLLERS:[(&str,&str);3]=[("x360","Xbox 360"),("ds4","DualShock 4"),("dualsense","DualSense")];
fn controller_label(kind:&str)->&'static str {
    CONTROLLERS.iter().find(|(k,_)|*k==kind).map_or("Xbox 360",|(_,l)|l)
}
/// The one quality list. Settings › Client, the computer card and the stream bar all use it.
pub(crate) const SIZES:[(&str,(u32,u32));6]=[("480p",(854,480)),("720p",(1280,720)),("1080p",(1920,1080)),("1440p",(2560,1440)),("4K",(3840,2160)),("Native",(0,0))];
pub(crate) const RATES:[u32;3]=[60,90,120];
/// Bitrate steps in kb/s. 0 is Automatic: a ceiling from the size and frame rate, which the host
/// lowers when the network needs it.
pub(crate) const BITRATES:[u32;7]=[0,5000,10000,20000,30000,50000,80000];
pub(crate) const BITRATE_LABELS:[&str;7]=["Automatic","5 Mb/s","10 Mb/s","20 Mb/s","30 Mb/s","50 Mb/s","80 Mb/s"];
pub(crate) fn resolution_label(w:u32,h:u32)->&'static str {
    SIZES.iter().find(|(_,s)|*s==(w,h)).map_or("Native",|(l,_)|*l)
}
/// "1080p · 60", as the card's chip shows it.
pub(crate) fn quality_label(w:u32,h:u32,fps:u32)->String { format!("{} · {fps}",resolution_label(w,h)) }
/// Automatic bitrate: about 20 Mb/s for 1080p at 60, scaled by pixels and frame rate.
pub(crate) fn auto_kbps(w:u32,h:u32,fps:u32)->u32 {
    let pixels=if w==0 {2560.*1440.} else {w as f64*h as f64};
    let kbps=20000.*pixels/(1920.*1080.)*(fps.max(30) as f64/60.).powf(0.7);
    (kbps.round() as u32).clamp(5000,100000)
}
pub(crate) fn path()->Option<PathBuf> {
    #[cfg(windows)]
    { return std::env::var_os("APPDATA").map(|p|PathBuf::from(p).join("Secpar/client.json")); }
    #[cfg(target_os="linux")]
    { return std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p|p.is_absolute()).or_else(||std::env::var_os("HOME").map(|p|PathBuf::from(p).join(".config"))).map(|p|p.join("secpar/client.json")); }
    #[cfg(target_os="macos")]
    { return std::env::var_os("HOME").map(|p|PathBuf::from(p).join("Library/Application Support/Secpar/client.json")); }
    #[allow(unreachable_code)] None
}
impl Settings {
    pub fn load()->Self {
        // Review fixtures never read personal settings.
        #[cfg(feature="ui-review")]
        if std::env::var_os("SECPAR_REVIEW_SCREENSHOT_TO").is_some() {
            // Layout review: SECPAR_REVIEW_THEME=system|dark|oled|light, SECPAR_REVIEW_ACCENT=mint|blue|…
            let mut value=Self::default();
            let pick=|var:&str|std::env::var(var).unwrap_or_default().to_lowercase();
            if let Some((t,_))=design::Theme::ALL.iter().find(|(_,n)|n.to_lowercase()==pick("SECPAR_REVIEW_THEME")) {value.theme=*t;}
            if let Some((a,_))=design::Accent::ALL.iter().find(|(_,n)|n.to_lowercase()==pick("SECPAR_REVIEW_ACCENT")) {value.accent=*a;}
            // SECPAR_REVIEW_ACCENT=#rrggbb: the custom accent with that colour.
            if let Some(rgb)=parse_hex(&pick("SECPAR_REVIEW_ACCENT")) {value.accent=design::Accent::Custom;value.accent_custom=rgb;}
            // SECPAR_REVIEW_STRESS=long: devices with the longest names.
            if std::env::var("SECPAR_REVIEW_STRESS").is_ok_and(|s|s.contains("long")) {
                value.mic_source="Headset Microphone (Arctis Nova 7 Wireless Gaming Headset)".into();
                value.cam_source="Logi C920 HD Pro Webcam (Studio Controls Virtual Device)".into();
            }
            return value
        }
        let mut value=path().and_then(|p|std::fs::read(p).ok()).filter(|b|b.len()<=8192).and_then(|b|Self::read(&b)).unwrap_or_default();
        if !SIZES.iter().any(|(_,s)|*s==(value.width,value.height)) {(value.width,value.height)=(1280,720);}
        if !RATES.contains(&value.fps) {value.fps=60;}
        if value.kbps!=0 {value.kbps=value.kbps.clamp(1000,150000);}
        if !CONTROLLERS.iter().any(|(k,_)|*k==value.controller) {value.controller="x360".into();}
        if value.cam_height!=1080 {value.cam_height=720;}
        value
    }
    /// The settings in a file. A value this version doesn't know, such as one from a newer version
    /// that was undone, falls back alone; the rest stays as set.
    fn read(bytes:&[u8])->Option<Self> {
        let serde_json::Value::Object(mut all)=serde_json::from_slice(bytes).ok()? else {return None};
        all.retain(|key,value|serde_json::from_value::<Self>(serde_json::json!({key.as_str():value})).is_ok());
        serde_json::from_value(serde_json::Value::Object(all)).ok()
    }
    pub fn save(&mut self) {
        #[cfg(feature="ui-review")]
        if std::env::var_os("SECPAR_REVIEW_SCREENSHOT_TO").is_some() {return}
        let result=(||->Option<()> {let path=path()?;std::fs::create_dir_all(path.parent()?).ok()?;let temp=path.with_extension("tmp");std::fs::write(&temp,serde_json::to_vec_pretty(self).ok()?).ok()?;std::fs::rename(temp,path).ok()?;Some(())})();
        self.note=if result.is_some(){String::new()}else{"Could not save client settings".into()};
    }
    pub fn look(&self)->design::Look { design::Look{theme:self.theme,accent:self.accent,custom:self.accent_custom} }
    pub fn options(&self)->secpar_client::session::Options {
        secpar_client::session::Options{width:self.width,height:self.height,fps:self.fps,max_kbps:self.max_kbps(),audio:self.audio,clipboard:self.clipboard,pad_kind:self.controller.clone(),..Default::default()}
    }
    /// Whether HEVC already failed on this computer with this version of the app.
    pub fn hevc_refused(&self)->bool {self.hevc_failed==env!("CARGO_PKG_VERSION")}
    /// A codec picked by hand. HEVC gets another try, whatever happened before.
    pub fn pick_codec(&mut self,codec:video::CodecChoice) {self.codec=codec;if codec==video::CodecChoice::Hevc {self.hevc_failed.clear();}}
    /// The formats this computer asks for, going by the last check of its HEVC decoder: for the
    /// interface thread.
    pub fn codecs_known(&self)->Vec<String> {self.codec.offer_known(self.decoder,self.hevc_refused())}
    /// The same list after a check, to be worked out on another thread.
    pub fn codec_check(&self)->impl FnOnce()->Vec<String>+Send+'static+use<> {
        let (codec,decoder,refused)=(self.codec,self.decoder,self.hevc_refused());
        move||codec.offer(decoder,refused)
    }
    pub fn max_kbps(&self)->u32 { if self.kbps==0 {auto_kbps(self.width,self.height,self.fps)} else {self.kbps} }
    /// Resolution and frame rate from the one list: pills, or dropdowns where pills don't fit.
    pub(crate) fn quality_rows(&mut self,ui:&mut egui::Ui) {
        let chosen=SIZES.iter().position(|(_,s)|*s==(self.width,self.height)).unwrap_or(1);
        let labels:Vec<&str>=SIZES.iter().map(|(l,_)|*l).collect();
        if let Some(i)=design::tip(ui,"The size of the picture asked for. Native is the host's own screen size.",|ui|design::choice_row(ui,"client-resolution","Resolution",&labels,chosen)) {(self.width,self.height)=SIZES[i].1;}
        let rates=["60","90","120"];
        if let Some(i)=design::tip(ui,"Frames per second asked for. Higher is smoother and uses more bandwidth.",|ui|design::choice_row(ui,"client-fps","Frame rate",&rates,RATES.iter().position(|r|*r==self.fps).unwrap_or(0))) {self.fps=RATES[i];}
    }
    pub fn ui(&mut self,ui:&mut egui::Ui)->bool {
        let old=self.clone();
        ui.spacing_mut().item_spacing.y=8.;
        design::group(ui,"Picture",|ui| {
            let width=design::value_width(ui);
            self.quality_rows(ui);
            let near=if self.kbps==0 {0} else {BITRATES.iter().enumerate().skip(1).min_by_key(|(_,k)|k.abs_diff(self.kbps)).map(|(i,_)|i).unwrap_or(4)};
            if let Some(i)=design::tip(ui,"The most video data per second. Automatic picks it from the size and frame rate and lowers it on a weak network.",|ui|design::steps_row(ui,"Bitrate",&BITRATE_LABELS,near)) {self.kbps=BITRATES[i];}
            design::tip(ui,"Sharper coloured text, at about twice the bandwidth.",|ui|design::switch_row(ui,&mut self.full_colour,"Full colour (4:4:4)"));
            let hardware=video::hardware_available();
            egui::CollapsingHeader::new("Advanced").id_salt("client-advanced").show(ui,|ui| {
                let codecs=video::CodecChoice::usable(self.decoder);
                let labels:Vec<&str>=codecs.iter().map(|c|c.label()).collect();
                let chosen=codecs.iter().position(|c|*c==self.codec).unwrap_or(0);
                if let Some(i)=design::tip(ui,"HEVC looks better at the same bitrate. Automatic uses it when both computers can.",|ui|design::choice_row(ui,"client-codec","Codec",&labels,chosen)) {self.pick_codec(codecs[i]);}
                design::tip(ui,"How this computer turns the stream back into a picture. Automatic tries the GPU first.",|ui|design::row(ui,"Decoder",|ui| {
                    egui::ComboBox::from_id_salt("client-decoder").icon(design::chevron).width(design::fit(ui,width,&(self.decoder.label()).to_string())).selected_text(self.decoder.label()).show_ui(ui,|ui| {
                        ui.selectable_value(&mut self.decoder,video::Preference::Automatic,video::Preference::Automatic.label());
                        if hardware!=Some(false) {ui.selectable_value(&mut self.decoder,video::Preference::HARDWARE,video::Preference::HARDWARE.label());}
                        ui.selectable_value(&mut self.decoder,video::Preference::Software,video::Preference::Software.label());
                    });
                }));
                #[cfg(target_os="macos")]
                if let Some(i)=design::tip(ui,"How the video gets on the screen. Metal is new and hardly tried.",|ui|design::choice_row(ui,"client-drawing","Drawing",&["OpenGL","Metal"],usize::from(self.metal))) {self.metal=i==1;}
                if let Some(active)=&self.active_decoder {ui.label(egui::RichText::new(active).size(12.).color(design::c().muted));}
            });
            #[cfg(target_os="macos")]
            if let Some(i)=design::tip(ui,"For streams with fewer frames than the display. Even is smoother for video, about 8 ms later.",|ui|design::choice_row(ui,"client-motion","Frame timing",&["Fastest","Even"],usize::from(self.even_motion))) {self.even_motion=i==1;}
            #[cfg(target_os="macos")]
            design::tip(ui,"On Wi-Fi, looking for AirDrop devices interrupts the stream about once a second. macOS asks for your password.",|ui|design::switch_row(ui,&mut self.pause_airdrop,"Pause AirDrop"));
        });
        design::group(ui,"Sound and clipboard",|ui| {
            design::tip(ui,"Plays the other computer's sound on this one.",|ui|design::switch_row(ui,&mut self.audio,"Play sound here"));
            design::tip(ui,"Copy on one computer, paste on the other.",|ui|design::switch_row(ui,&mut self.clipboard,"Share clipboard"));
            #[cfg(not(target_os="linux"))]
            if self.clipboard {design::tip(ui,"Password managers mark what they copy. Off, it stays on this computer.",|ui|design::switch_row(ui,&mut self.copied_passwords,"Share copied passwords"));}
        });
        design::group(ui,"Microphone and camera",|ui| {
            // What the stream bar's microphone and camera send. The bar can change them too.
            let width=design::value_width(ui);
            for (id,label,default,chosen,names) in [
                ("client-mic","Microphone",crate::sources::DEFAULT_MIC,&mut self.mic_source,crate::sources::microphones(Some(ui.ctx()))),
                ("client-cam","Camera",crate::sources::FIRST_CAMERA,&mut self.cam_source,crate::sources::cameras(Some(ui.ctx()))),
            ] {
                let shown=crate::sources::label(chosen,default);
                let tip=if id=="client-mic" {"The microphone sent when you turn it on in the stream bar."} else {"The camera sent when you turn it on in the stream bar."};
                design::tip(ui,tip,|ui|design::row_with(ui,label,60.,|ui| {
                    egui::ComboBox::from_id_salt(id).icon(design::chevron).width(design::fit(ui,width,&shown)).selected_text(design::short(ui,width,&shown)).show_ui(ui,|ui| {
                        // Whole device names: the part after "Microphone" is what tells them apart.
                        ui.style_mut().wrap_mode=Some(egui::TextWrapMode::Extend);
                        if ui.selectable_label(chosen.is_empty(),default).clicked(){chosen.clear();}
                        for name in &names {
                            if ui.selectable_label(chosen==name,name).clicked(){*chosen=name.clone();}
                        }
                    });
                    crate::device_test::button(ui,id=="client-cam",chosen,self.mic_cleaning);
                }));
                crate::device_test::result(ui,id=="client-cam");
                if id=="client-mic" {
                    let labels=crate::mic::Cleaning::ALL.map(|(_,l)|l);
                    let at=crate::mic::Cleaning::ALL.iter().position(|(c,_)|*c==self.mic_cleaning).unwrap_or(0);
                    if let Some(i)=design::tip(ui,"Takes the stream's sound and background noise out of your microphone. Automatic leaves virtual microphones alone.",|ui|design::choice_row(ui,"client-mic-clean","Remove echo and noise",&labels,at)) {self.mic_cleaning=crate::mic::Cleaning::ALL[i].0;}
                } else if let Some(i)=design::tip(ui,"The size of the camera's picture on the other computer. 1080p needs about twice the bandwidth.",|ui|design::choice_row(ui,"client-cam-size","Camera size",&["720p","1080p"],usize::from(self.cam_height==1080))) {
                    self.cam_height=[720,1080][i];
                }
            }
        });
        design::group(ui,"Keyboard and mouse",|ui| {
            design::tip(ui,if cfg!(target_os="macos") {"Cmd+Tab, Cmd+Space and the like go to the other computer while you stream."} else {"Win, Alt+Tab, Alt+F4 and the like go to the other computer while you stream."},|ui|design::switch_row(ui,&mut self.system_keys,"Send system shortcuts"));
            #[cfg(target_os="macos")]
            if let Some(i)=design::tip(ui,"Control makes Cmd+C, Cmd+V and Cmd+Z work as on a Mac. The right Command key is always the Windows key.",|ui|design::choice_row(ui,"client-command","Command key",&["Control","Windows key"],usize::from(!self.command_as_control))) {
                self.command_as_control=i==0;
            }
            let width=design::value_width(ui);
            design::tip(ui,"Hold these to get your keyboard and mouse back during a stream.",|ui|design::row(ui,"Release keys",|ui| {
                egui::ComboBox::from_id_salt("client-escape").icon(design::chevron).width(design::fit(ui,width,&(self.escape.label()).to_string())).selected_text(self.escape.label()).show_ui(ui,|ui| {
                    for keys in keys::EscapeKeys::ALL {ui.selectable_value(&mut self.escape,keys,keys.label());}
                });
            }));
            // The release keys combine with a letter for the other stream shortcuts.
            let full=ui.available_width();
            for (action,key) in [("Full screen","W"),("Disconnect","Q"),("Show or hide the Secpar button","S")] {
                let keys=format!("{}+{key}",self.escape.label());
                let value=ui.fonts_mut(|f|f.layout_no_wrap(keys.clone(),egui::FontId::proportional(12.),design::c().muted).size().x)+4.;
                ui.allocate_ui_with_layout(egui::vec2(full,20.),egui::Layout::left_to_right(egui::Align::Center),|ui| {
                    ui.allocate_ui_with_layout(egui::vec2((full-value-8.).max(60.),20.),egui::Layout::left_to_right(egui::Align::Center),|ui| {
                        ui.add(egui::Label::new(egui::RichText::new(action).size(12.).color(design::c().muted)).truncate());
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center),|ui| {
                        ui.label(egui::RichText::new(keys).size(12.).color(design::c().muted));
                    });
                });
            }
            // Text, hand and resize cursors from the host: its picture of them, or this computer's own.
            if let Some(i)=design::tip(ui,"Text, hand and resize pointers as the other computer draws them, or as this one does.",|ui|design::pills_row(ui,"Cursor",&["Host's arrow","My arrow"],self.device_cursors as usize)) {self.device_cursors=i==1;}
        });
        design::group(ui,"Controllers",|ui| {
            let width=design::value_width(ui);
            design::tip(ui,"The controller the other computer sees when you plug one in here.",|ui|design::row(ui,"Appears as",|ui| {
                egui::ComboBox::from_id_salt("client-controller").icon(design::chevron).width(design::fit(ui,width,&(controller_label(&self.controller)).to_string())).selected_text(controller_label(&self.controller)).show_ui(ui,|ui| {
                    for (kind,label) in CONTROLLERS {
                        if ui.selectable_label(self.controller==kind,label).clicked(){self.controller=kind.into();}
                    }
                });
            }));
        });
        if !self.note.is_empty(){ui.label(&self.note);}
        *self!=old
    }
}

/// "#0affb6" or "0AFFB6" as a colour.
pub(crate) fn parse_hex(text:&str)->Option<[u8;3]> {
    let h=text.trim().trim_start_matches('#');
    if h.len()!=6 || !h.bytes().all(|b|b.is_ascii_hexdigit()) {return None}
    let v=|i:usize|u8::from_str_radix(&h[i..i+2],16).ok();
    Some([v(0)?,v(2)?,v(4)?])
}
impl Settings {
    /// Settings, General: the look and its accent. True when any of them changed.
    pub fn appearance_ui(&mut self,ui:&mut egui::Ui)->bool {
        let old=(self.theme,self.accent,self.accent_custom);
        design::group(ui,"Appearance",|ui| {
            let names:Vec<&str>=design::Theme::ALL.iter().map(|(_,n)|*n).collect();
            let chosen=design::Theme::ALL.iter().position(|(t,_)|*t==self.theme).unwrap_or(1);
            design::tip(ui,"OLED is true black. System follows this computer's light or dark mode.",|ui| {
                if let Some(i)=design::choice_row(ui,"appearance-theme","Theme",&names,chosen) {self.theme=design::Theme::ALL[i].0;}
            });
            let p=design::c();
            let custom=self.accent_custom;
            let shade=|a:design::Accent|if p.dark {a.dark(custom).0} else {a.light(custom).0};
            let mut colours:Vec<(egui::Color32,&str)>=design::Accent::ALL.iter().map(|(a,n)|(shade(*a),*n)).collect();
            colours.push((shade(design::Accent::Custom),"Custom"));
            let chosen=design::Accent::ALL.iter().position(|(a,_)|*a==self.accent).unwrap_or(colours.len()-1);
            design::tip(ui,"Buttons, highlights and the stream bar.",|ui| {
                if let Some(i)=design::swatches_row(ui,"Accent",&colours,chosen) {
                    self.accent=design::Accent::ALL.get(i).map_or(design::Accent::Custom,|(a,_)|*a);
                }
            });
            if self.accent==design::Accent::Custom {
                design::tip(ui,"Made lighter or darker where needed to stay readable.",|ui| design::row(ui,"Custom colour",|ui| {
                    let mut rgb=self.accent_custom;
                    if ui.color_edit_button_srgb(&mut rgb).changed() {self.accent_custom=rgb;}
                    let id=egui::Id::new("accent-hex");
                    let mut text=ui.data(|d|d.get_temp::<String>(id)).unwrap_or_else(||format!("#{:02x}{:02x}{:02x}",rgb[0],rgb[1],rgb[2]));
                    let edit=ui.add(egui::TextEdit::singleline(&mut text).desired_width(76.).char_limit(7));
                    if edit.changed() {
                        if let Some(rgb)=parse_hex(&text) {self.accent_custom=rgb;}
                        ui.data_mut(|d|d.insert_temp(id,text));
                    } else if !edit.has_focus() {ui.data_mut(|d|d.remove::<String>(id));}
                }));
            }
        });
        (self.theme,self.accent,self.accent_custom)!=old
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_settings_files_load_with_the_new_keyboard_defaults() {
        let old=br#"{"width":1920,"height":1080,"fps":60,"kbps":30000,"audio":true,"clipboard":true,"shortcut":"CtrlAltZ","decoder":"Automatic","files_dir":""}"#;
        let loaded:Settings=serde_json::from_slice(old).unwrap();
        assert!(loaded.system_keys);
        assert_eq!(loaded.escape,keys::EscapeKeys::CtrlAlt);
        assert_eq!(loaded.width,1920);
        assert!(loaded.shortcut==CaptureShortcut::CtrlAltZ);
        let empty:Settings=serde_json::from_slice(b"{}").unwrap();
        assert!(empty==Settings::default());
    }
    #[test]
    fn one_unknown_value_costs_only_itself() {
        let s=Settings::read(br#"{"fps":120,"theme":"Sepia","accent":"Blue","controller":7}"#).unwrap();
        assert_eq!((s.fps,s.theme,s.accent,s.controller.as_str()),(120,design::Theme::Dark,design::Accent::Blue,"x360"));
        assert!(Settings::read(b"[]").is_none() && Settings::read(b"{").is_none());
    }
    #[test]
    fn a_colour_is_six_hex_digits() {
        assert_eq!(parse_hex(" #0AffB6 "),Some([10,255,182]));
        for bad in ["","#fff","+1+2+3","0affbg","#0affb6ff","\u{e9}\u{e9}\u{e9}"] {assert_eq!(parse_hex(bad),None,"{bad}");}
    }
    #[test]
    fn keyboard_settings_round_trip() {
        let mut s=Settings::default();s.system_keys=false;s.escape=keys::EscapeKeys::CtrlShift;
        let back:Settings=serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert!(!back.system_keys);assert_eq!(back.escape,keys::EscapeKeys::CtrlShift);
    }
    #[test]
    fn one_quality_list_and_automatic_bitrate() {
        assert_eq!(SIZES.last().unwrap().1,(0,0));
        assert!(SIZES[..5].windows(2).all(|p|p[0].1.0<p[1].1.0));
        assert_eq!(resolution_label(0,0),"Native");
        assert_eq!(resolution_label(854,480),"480p");
        assert_eq!(quality_label(1920,1080,60),"1080p · 60");
        assert_eq!(auto_kbps(1920,1080,60),20000);
        assert!(auto_kbps(3840,2160,120)>auto_kbps(1920,1080,60));
        let s=Settings::default();
        assert_eq!(s.kbps,0);
        assert_eq!(s.options().max_kbps,auto_kbps(1280,720,60));
    }
}
