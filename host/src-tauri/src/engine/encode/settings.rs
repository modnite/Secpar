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
}
impl Default for Settings {fn default()->Self {Self{backend:"auto".into(),preset:"fast".into(),no_refresh:false}}}
impl Settings {
    pub fn validate(&self)->Result<(),String> {
        if !["auto","nvenc","ffmpeg-nvenc","ffmpeg-amf","ffmpeg-qsv","media-foundation"].contains(&self.backend.as_str()) {
            return Err("Unknown video encoder".into())
        }
        if !["fast","balanced","quality","p1","p2","p3","p4","p5","p6","p7"].contains(&self.preset.as_str()) {return Err("Unknown encoder preset".into())}
        Ok(())
    }
    /// Three levels for the FFmpeg encoders; NVENC's own presets fold into them.
    pub fn quality(&self)->u32 {match self.preset.as_str(){"balanced"|"p3"|"p4"|"p5"=>1,"quality"|"p6"|"p7"=>2,_=>0}}
    /// NVENC preset P1 (fastest) to P7 (best quality). The three named levels are P1, P4 and P7.
    pub fn nvenc_preset(&self)->u32 {
        match self.preset.as_str() {
            "balanced"=>4, "quality"=>7,
            p=>p.strip_prefix('p').and_then(|n|n.parse().ok()).filter(|n|(1..=7).contains(n)).unwrap_or(1),
        }
    }
}
pub fn automatic(dev:&ID3D11Device)->&'static str {
    // SAFETY: the live D3D device retains its DXGI adapter; no raw pointer ownership changes.
    let vendor=unsafe {dev.cast::<IDXGIDevice>().and_then(|d|d.GetAdapter()).and_then(|a|a.GetDesc()).map(|d|d.VendorId)}.unwrap_or(0);
    backend_for_vendor(vendor)
}
fn backend_for_vendor(vendor: u32) -> &'static str {
    match vendor {0x10de=>"nvenc",0x1002=>"ffmpeg-amf",0x8086=>"ffmpeg-qsv",_=>"unsupported"}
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
        ("ffmpeg-nvenc","NVIDIA NVENC (FFmpeg)",native=="nvenc"&&cfg!(feature="ffmpeg")),
        ("ffmpeg-amf","AMD AMF",native=="ffmpeg-amf"&&cfg!(feature="ffmpeg")),
        ("ffmpeg-qsv","Intel Quick Sync",native=="ffmpeg-qsv"&&cfg!(feature="ffmpeg")),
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
        assert_eq!(available(0x1002, "ffmpeg-amf"), cfg!(feature = "ffmpeg"));
        assert_eq!(available(0x8086, "ffmpeg-qsv"), cfg!(feature = "ffmpeg"));
        assert!(!available(0, "ffmpeg-nvenc"));
    }
    #[test]fn legacy_configs_get_safe_defaults_and_round_trip_explicit_choices() {
        assert_eq!(serde_json::from_str::<Settings>("{}").unwrap(),Settings::default());
        let s=Settings{backend:"ffmpeg-nvenc".into(),preset:"balanced".into(),..Default::default()};
        assert_eq!(serde_json::from_str::<Settings>(&serde_json::to_string(&s).unwrap()).unwrap(),s);
        assert!(s.validate().is_ok());
        assert!(Settings{backend:"mystery".into(),..Default::default()}.validate().is_err());
        assert!(Settings{preset:"mystery".into(),..Default::default()}.validate().is_err());
    }
}
