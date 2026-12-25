use serde::{Deserialize,Serialize};
use windows::{core::Interface,Win32::Graphics::{Direct3D11::ID3D11Device,Dxgi::IDXGIDevice}};

#[derive(Debug,Clone,PartialEq,Serialize,Deserialize)]
#[serde(default)]
pub struct Settings {
    pub backend:String,
    pub preset:String,
    /// This stream's encoder turned out too slow with gradual refresh: open without it.
    #[serde(skip)]
    pub no_refresh:bool,
    /// The native Quick Sync or AMF encoder kept failing in this stream: use FFmpeg's.
    #[serde(skip)]
    pub through_ffmpeg:bool,
    /// No graphics chip here encodes: the processor does.
    #[serde(skip)]
    pub software:bool,
}
impl Default for Settings {fn default()->Self {Self{backend:"auto".into(),preset:"fast".into(),no_refresh:false,through_ffmpeg:false,software:false}}}
impl Settings {
    pub fn validate(&self)->Result<(),String> {
        if !["auto","nvenc","amf","qsv","ffmpeg-nvenc","ffmpeg-amf","ffmpeg-qsv","media-foundation"].contains(&self.backend.as_str()) {
            return Err("Unknown video encoder".into())
        }
        if !["fast","balanced","quality","high","p1","p2","p3","p4","p5","p6","p7"].contains(&self.preset.as_str()) {return Err("Unknown encoder preset".into())}
        Ok(())
    }
    /// Three levels for the FFmpeg encoders; the seven-step presets fold into them.
    pub fn quality(&self)->u32 {match self.preset.as_str(){"balanced"|"p3"|"p4"|"p5"=>1,"quality"|"high"|"p6"|"p7"=>2,_=>0}}
    /// AMF's own presets: 0 speed, 1 balanced, 2 quality, 3 high quality.
    pub fn amf_quality(&self)->u32 {match self.preset.as_str(){"balanced"|"p3"|"p4"|"p5"=>1,"quality"|"p6"=>2,"high"|"p7"=>3,_=>0}}
    /// NVENC and Quick Sync preset P1 (fastest) to P7 (best quality). The named levels are P1,
    /// P4 and P7.
    pub fn nvenc_preset(&self)->u32 {
        match self.preset.as_str() {
            "balanced"=>4, "quality"|"high"=>7,
            p=>p.strip_prefix('p').and_then(|n|n.parse().ok()).filter(|n|(1..=7).contains(n)).unwrap_or(1),
        }
    }
}
/// Saved choices from before the native AMF and Quick Sync encoders name the same GPUs.
pub fn native(backend:&str)->&str {
    match backend {"ffmpeg-nvenc"=>"nvenc","ffmpeg-amf"=>"amf","ffmpeg-qsv"=>"qsv",other=>other}
}
/// The encoder to open: the saved one, or the GPU's own when that is another vendor's. A laptop with
/// two GPUs shows some displays on one and some on the other, so one saved choice can't fit both.
pub fn fitting<'a>(saved:&'a str,gpus:&'static str)->&'a str {
    let one_vendors=|id:&str|["nvenc","amf","qsv"].contains(&id);
    if one_vendors(saved)&&one_vendors(gpus) {gpus} else {saved}
}
pub fn automatic(dev:&ID3D11Device)->&'static str {
    // SAFETY: the live D3D device retains its DXGI adapter; no raw pointer ownership changes.
    let vendor=unsafe {dev.cast::<IDXGIDevice>().and_then(|d|d.GetAdapter()).and_then(|a|a.GetDesc()).map(|d|d.VendorId)}.unwrap_or(0);
    backend_for_vendor(vendor)
}
/// The graphics chip and its driver, as [`secpar_host_core::known`] keeps them apart.
pub fn gpu(dev:&ID3D11Device)->String {
    // SAFETY: as in `automatic`; the driver's version is a plain number.
    unsafe {
        let Ok(adapter)=dev.cast::<IDXGIDevice>().and_then(|d|d.GetAdapter()) else {return String::new()};
        let Ok(d)=adapter.GetDesc() else {return String::new()};
        let driver=adapter.CheckInterfaceSupport(&IDXGIDevice::IID).unwrap_or(0);
        format!("{:04x}:{:04x} {driver:x}",d.VendorId,d.DeviceId)
    }
}
fn backend_for_vendor(vendor: u32) -> &'static str {
    match vendor {0x10de=>"nvenc",0x1002=>"amf",0x8086=>"qsv",_=>"unsupported"}
}
#[derive(Clone,Serialize)]
pub struct Choice {pub id:&'static str,pub name:&'static str,pub available:bool,pub reason:String}
/// List selection candidates using adapter metadata. A stream opens and validates the encoder.
pub fn choices(display: &str) -> Vec<Choice> {
    let Some((adapter, _, _)) = super::super::capture::adapter_for_display(display) else { return vec![] };
    let Ok(adapter) = (unsafe { adapter.GetDesc1() }) else { return vec![] };
    choices_for_vendor(adapter.VendorId)
}
fn choices_for_vendor(vendor: u32) -> Vec<Choice> {
    let native = backend_for_vendor(vendor);
    let mut options=vec![];
    for (id,name,matching) in [
        ("nvenc","NVIDIA NVENC",native=="nvenc"),
        ("amf","AMD AMF",native=="amf"&&cfg!(feature="ffmpeg")),
        ("qsv","Intel Quick Sync",native=="qsv"&&cfg!(feature="ffmpeg")),
    ] {
        let reason = if matching { "Checked when a stream starts" } else { "Unavailable on this GPU or build" };
        options.push(Choice { id, name, available: matching, reason: reason.into() });
    }
    #[cfg(not(feature="ffmpeg"))]
    options.insert(0,Choice{id:"media-foundation",name:"Media Foundation (legacy)",available:true,reason:String::new()});
    options
}

#[cfg(test)]mod tests {
    use super::*;
    #[test]
    fn encoder_candidates_follow_adapter_metadata() {
        let available = |vendor, id| choices_for_vendor(vendor).iter()
            .any(|choice| choice.id == id && choice.available);
        assert!(available(0x10de, "nvenc"));
        assert!(!available(0x8086, "nvenc"));
        assert_eq!(available(0x1002, "amf"), cfg!(feature = "ffmpeg"));
        assert_eq!(available(0x8086, "qsv"), cfg!(feature = "ffmpeg"));
        assert!(!available(0x1002, "qsv"));
    }
    #[test]fn legacy_configs_get_safe_defaults_and_round_trip_explicit_choices() {
        assert_eq!(serde_json::from_str::<Settings>("{}").unwrap(),Settings::default());
        let s=Settings{backend:"ffmpeg-qsv".into(),preset:"balanced".into(),..Default::default()};
        assert_eq!(serde_json::from_str::<Settings>(&serde_json::to_string(&s).unwrap()).unwrap(),s);
        assert!(s.validate().is_ok());
        assert!(Settings{backend:"mystery".into(),..Default::default()}.validate().is_err());
        assert!(Settings{preset:"mystery".into(),..Default::default()}.validate().is_err());
        assert_eq!(native("ffmpeg-qsv"),"qsv");
        assert_eq!(native("ffmpeg-amf"),"amf");
        assert_eq!(native("auto"),"auto");
    }
    #[test]fn a_saved_encoder_of_another_vendor_gives_way_to_the_gpus_own() {
        assert_eq!(fitting("nvenc","qsv"),"qsv");
        assert_eq!(fitting("qsv","nvenc"),"nvenc");
        assert_eq!(fitting("qsv","qsv"),"qsv");
        assert_eq!(fitting("nvenc","unsupported"),"nvenc");
        assert_eq!(fitting("media-foundation","qsv"),"media-foundation");
    }
    #[test]fn presets_reach_every_level() {
        let at=|p:&str|Settings{preset:p.into(),..Default::default()};
        let steps:Vec<u32>=["p1","p2","p3","p4","p5","p6","p7"].iter().map(|p|at(p).nvenc_preset()).collect();
        assert_eq!(steps,[1,2,3,4,5,6,7]);
        let amf:Vec<u32>=["fast","balanced","quality","high"].iter().map(|p|at(p).amf_quality()).collect();
        assert_eq!(amf,[0,1,2,3]);
        assert_eq!(at("quality").nvenc_preset(),7);
    }
}
