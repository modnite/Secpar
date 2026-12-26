//! Hardware video encoding via Media Foundation, with opt-in direct NVENC, fed
//! NV12 D3D11 textures: low-latency, CBR, no B-frames, keyframes only on request.

use crate::prs::frame::Codec;
use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use windows::core::{Interface, GUID};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Variant::VARIANT;

mod nvenc;
pub mod software;
mod settings;
pub use settings::{Settings,Choice,choices,gpu};
#[cfg(feature="ffmpeg")]
mod ffmpeg;
#[cfg(feature="ffmpeg")]
mod qsv;
#[cfg(feature="ffmpeg")]
mod amf;

enum Backend { Software(software::Encoder), #[cfg(not(feature="ffmpeg"))] MediaFoundation(MfEncoder), Nvenc(nvenc::Encoder), #[cfg(feature="ffmpeg")] Ffmpeg(ffmpeg::Encoder), #[cfg(feature="ffmpeg")] Qsv(qsv::Encoder), #[cfg(feature="ffmpeg")] Amf(amf::Encoder) }

/// Hardware encoder selected by the saved host settings. FFmpeg builds exclude the legacy MFT path.
pub struct Encoder { backend: Backend, codec: Codec, pub size: (u32, u32),
    /// Output of a backend that encodes in one go, from `submit` until `collect`.
    done: Vec<Encoded> }
impl Encoder {
    pub fn new(dev: &ID3D11Device, luid: i64, codec: Codec, size: (u32,u32), fps: u32, kbps: u32) -> windows::core::Result<Self> {
        Self::selected(dev,luid,codec,size,fps,kbps,&Settings::default())
    }
    pub fn selected(dev:&ID3D11Device,luid:i64,codec:Codec,size:(u32,u32),fps:u32,kbps:u32,settings:&Settings)->windows::core::Result<Self> {
        if settings.software {
            if codec!=Codec::H264 {return Err(windows::core::Error::new(windows::Win32::Foundation::E_FAIL,"the processor encodes H.264 only"));}
            let e=software::Encoder::new(dev,size,fps,kbps)?;
            crate::log::line(&format!("stream: H.264 on the processor, {}x{} at {fps} fps",size.0,size.1));
            return Ok(Self{backend:Backend::Software(e),codec,size,done:Vec::new()});
        }
        settings.validate().map_err(|message|windows::core::Error::new(windows::core::HRESULT(0x80070057u32 as i32),message))?;
        let configured=if settings.backend=="auto" {
            if cfg!(feature="ffmpeg") {settings::automatic(dev)} else {"media-foundation"}
        } else {
            let saved=settings::native(&settings.backend);
            let fits=if cfg!(feature="ffmpeg") {settings::fitting(saved,settings::automatic(dev))} else {saved};
            if fits!=saved {crate::log::line(&format!("stream: this display's GPU has no {saved}; using {fits}"));}
            fits
        };
        let choice=std::env::var("SECPAR_WINDOWS_ENCODER").unwrap_or_else(|_|configured.into());
        let quality=settings.quality();
        let backend=match choice.as_str() {
            "nvenc"=>Backend::Nvenc(nvenc::Encoder::with_quality(dev,codec,size,fps,kbps,settings.nvenc_preset(),!settings.no_refresh)?),
            #[cfg(not(feature="ffmpeg"))]
            "media-foundation"=>Backend::MediaFoundation(MfEncoder::new(dev,luid,codec,size,fps,kbps)?),
            #[cfg(feature="ffmpeg")]
            "qsv"|"amf" if settings.through_ffmpeg=>Backend::Ffmpeg(ffmpeg::Encoder::new(dev,codec,size,fps,kbps,&choice,quality,false)?),
            #[cfg(feature="ffmpeg")]
            "qsv"=>match qsv::Encoder::new(dev,codec,size,fps,kbps,settings.nvenc_preset(),!settings.no_refresh) {
                Ok(e)=>Backend::Qsv(e),
                Err(error)=>{
                    crate::log::line(&format!("stream: native Quick Sync did not open {codec:?} ({}); trying FFmpeg's",error.message()));
                    Backend::Ffmpeg(ffmpeg::Encoder::new(dev,codec,size,fps,kbps,"qsv",quality,false)?)
                }
            },
            #[cfg(feature="ffmpeg")]
            "amf"=>match amf::Encoder::new(dev,codec,size,fps,kbps,settings.amf_quality()) {
                Ok(e)=>Backend::Amf(e),
                Err(error)=>{
                    crate::log::line(&format!("stream: native AMF did not open {codec:?} ({}); trying FFmpeg's",error.message()));
                    Backend::Ffmpeg(ffmpeg::Encoder::new(dev,codec,size,fps,kbps,"amf",quality,false)?)
                }
            },
            #[cfg(feature="ffmpeg")]
            "ffmpeg-amf"|"ffmpeg-qsv"=>Backend::Ffmpeg(ffmpeg::Encoder::new(dev,codec,size,fps,kbps,&choice[7..],quality,false)?),
            _=>return Err(windows::core::Error::new(windows::core::HRESULT(0x80004005u32 as i32),format!("Encoder '{choice}' is unavailable in this build or on this GPU"))),
        };
        let slow={#[cfg(feature="ffmpeg")] {matches!(&backend,Backend::Ffmpeg(e) if !e.fast()) || matches!(&backend,Backend::Qsv(e) if !e.fast())} #[cfg(not(feature="ffmpeg"))] {false}};
        // Two frames in flight: each with its own input surface, or sharing one (a frame could
        // then show parts of two pictures).
        let slots={#[cfg(feature="ffmpeg")] {match &backend {Backend::Ffmpeg(e)=>e.slots(),Backend::Qsv(e)=>e.slots(),_=>1}} #[cfg(not(feature="ffmpeg"))] {1}};
        let note=match (slow,slots) {
            (false,_)=>"",
            (true,2)=>" (no low-power mode on this GPU; two frames in flight, two input surfaces)",
            (true,_)=>" (no low-power mode on this GPU; two frames in flight share one input surface)",
        };
        crate::log::line(&format!("stream: encoder {choice} {}x{} {codec:?}{note}",size.0,size.1));
        if secpar_stream::timing::enabled() {eprintln!("frame_timing stage=host.encoder backend={choice} preset={}",settings.preset);}
        Ok(Self{backend,codec,size,done:Vec::new()})
    }
    /// Native NVENC waits for completion. FFmpeg copies to its own input on the same
    /// immediate context, which orders the copy before the next converter draw.
    pub fn retains_conversion_input(&self) -> bool {
        #[cfg(not(feature = "ffmpeg"))]
        { matches!(&self.backend, Backend::MediaFoundation(_)) }
        #[cfg(feature = "ffmpeg")]
        { false }
    }
    pub fn codec(&self)->Codec {self.codec}
    /// Native NVENC: the last encode's stages in µs (map, submit, GPU wait, lock, copy, unmap).
    pub fn stages(&self)->Option<[u64;6]> {
        match &self.backend {
            Backend::Nvenc(e)=>Some(e.stages()),
            #[cfg(feature="ffmpeg")] Backend::Qsv(e)=>Some(e.stages()),
            #[cfg(feature="ffmpeg")] Backend::Amf(e)=>Some(e.stages()),
            #[allow(unreachable_patterns)] _=>None,
        }
    }
    /// Heals a client's loss without a key frame (a refresh sweep), when the encoder can.
    pub fn recover(&mut self)->bool {
        match &mut self.backend {
            Backend::Nvenc(e)=>e.recover(),
            #[cfg(feature="ffmpeg")] Backend::Qsv(e)=>e.recover(),
            #[allow(unreachable_patterns)] _=>false,
        }
    }
    /// Keeps pictures to go back to after a loss, from the next [`Encoder::renew`] on, or stops. False
    /// when it can't (only Quick Sync's HEVC on older chips does; the others have their sweeps).
    pub fn keep(&self,on:bool)->bool {
        match &self.backend {
            #[cfg(feature="ffmpeg")] Backend::Qsv(e)=>e.keep(on),
            #[allow(unreachable_patterns)] _=>!on,
        }
    }
    /// Whether every viewer is close by, with room on the link for a big picture now and then. True when
    /// an [`Encoder::renew`] would give a better picture for it (Quick Sync's H.264).
    pub fn roomy(&self,on:bool)->bool {
        match &self.backend {
            #[cfg(feature="ffmpeg")] Backend::Qsv(e)=>e.roomy(on),
            #[allow(unreachable_patterns)] _=>{let _=on;false}
        }
    }
    /// The number of the picture [`Encoder::go_back`] would go back to; 0 without one.
    pub fn kept(&self)->u32 {
        match &self.backend {
            #[cfg(feature="ffmpeg")] Backend::Qsv(e)=>e.kept(),
            #[allow(unreachable_patterns)] _=>0,
        }
    }
    /// The next frame is predicted from the kept picture alone.
    pub fn go_back(&mut self) {
        match &mut self.backend {
            #[cfg(feature="ffmpeg")] Backend::Qsv(e)=>e.go_back(),
            #[allow(unreachable_patterns)] _=>{},
        }
    }
    /// The encoder is refreshing gradually (lost frames heal without key frames).
    pub fn refreshing(&self)->bool {
        match &self.backend {
            Backend::Nvenc(e)=>e.refreshing(),
            #[cfg(feature="ffmpeg")] Backend::Ffmpeg(e)=>e.refreshing(),
            #[cfg(feature="ffmpeg")] Backend::Qsv(e)=>e.refreshing(),
            #[allow(unreachable_patterns)] _=>false,
        }
    }
    /// The GPU encodes this in its fast fixed-function mode (false: Quick Sync without low power,
    /// and the processor, which leaves pictures out: a still screen needs one more).
    pub fn fast(&self)->bool {
        if matches!(&self.backend,Backend::Software(_)) {return false}
        #[cfg(feature="ffmpeg")]
        if let Backend::Ffmpeg(e)=&self.backend {return e.fast()}
        #[cfg(feature="ffmpeg")]
        if let Backend::Qsv(e)=&self.backend {return e.fast()}
        true
    }
    pub fn set_bitrate(&self,kbps:u32)->windows::core::Result<()> {match &self.backend {Backend::Software(e) if e.bitrate()==kbps=>Ok(()),Backend::Software(_)=>Err(windows::core::Error::new(windows::Win32::Foundation::E_NOTIMPL,"it has to open again")),Backend::Nvenc(e)=>e.set_bitrate(kbps),#[cfg(not(feature="ffmpeg"))] Backend::MediaFoundation(e)=>e.set_bitrate(kbps),#[cfg(feature="ffmpeg")] Backend::Ffmpeg(e)=>e.set_bitrate(kbps),#[cfg(feature="ffmpeg")] Backend::Qsv(e)=>e.set_bitrate(kbps),#[cfg(feature="ffmpeg")] Backend::Amf(e)=>e.set_bitrate(kbps)}}
    /// A new bitrate with a key frame, much quicker than another encoder. False when this one can't.
    pub fn renew(&self,kbps:u32)->bool {
        #[cfg(feature="ffmpeg")] if let Backend::Qsv(e)=&self.backend {return e.renew(kbps);}
        let _=kbps;
        false
    }
    pub fn bitrate(&self)->Option<u32> {match &self.backend {Backend::Software(e)=>Some(e.bitrate()),Backend::Nvenc(e)=>Some(e.bitrate()),#[cfg(not(feature="ffmpeg"))] Backend::MediaFoundation(e)=>e.bitrate(),#[cfg(feature="ffmpeg")] Backend::Ffmpeg(e)=>Some(e.bitrate()),#[cfg(feature="ffmpeg")] Backend::Qsv(e)=>Some(e.bitrate()),#[cfg(feature="ffmpeg")] Backend::Amf(e)=>Some(e.bitrate())}}
    /// A new frame rate for the running encoder, without a key frame. False when this encoder has to
    /// open again for one.
    pub fn set_fps(&self,fps:u32)->bool {
        match &self.backend {
            Backend::Nvenc(e)=>e.set_fps(fps).is_ok(),
            #[allow(unreachable_patterns)] _=>false,
        }
    }
    /// One frame in, what came out.
    pub fn encode(&mut self,tex:&ID3D11Texture2D,capture_us:u64,force_idr:bool)->windows::core::Result<Vec<Encoded>> {
        self.submit(tex,capture_us,force_idr)?;
        self.collect()
    }
    /// Hands a frame to the GPU without waiting for it, so other viewers' encoders can work on
    /// theirs meanwhile. The texture must stay as it is until [`Encoder::collect`]. Encoders without
    /// that split do the whole frame here.
    pub fn submit(&mut self,tex:&ID3D11Texture2D,capture_us:u64,force_idr:bool)->windows::core::Result<()> {
        match &mut self.backend {
            Backend::Software(e)=>{self.done=e.encode(tex,capture_us,force_idr)?;Ok(())}
            Backend::Nvenc(e)=>e.submit(tex,capture_us,force_idr),
            #[cfg(not(feature="ffmpeg"))] Backend::MediaFoundation(e)=>{self.done=e.encode(tex,capture_us,force_idr)?;Ok(())}
            #[cfg(feature="ffmpeg")] Backend::Ffmpeg(e)=>{self.done=e.encode(tex,capture_us,force_idr)?;Ok(())}
            #[cfg(feature="ffmpeg")] Backend::Qsv(e)=>e.submit(tex,capture_us,force_idr),
            #[cfg(feature="ffmpeg")] Backend::Amf(e)=>e.submit(tex,capture_us,force_idr),
        }
    }
    /// What came out for the frame given to [`Encoder::submit`].
    pub fn collect(&mut self)->windows::core::Result<Vec<Encoded>> {
        match &mut self.backend {
            Backend::Nvenc(e)=>e.collect(),
            #[cfg(feature="ffmpeg")] Backend::Qsv(e)=>e.collect(),
            #[cfg(feature="ffmpeg")] Backend::Amf(e)=>e.collect(),
            #[allow(unreachable_patterns)] _=>Ok(std::mem::take(&mut self.done)),
        }
    }
}

pub struct Encoded {
    pub data: Vec<u8>,
    pub key: bool,
    pub capture_us: u64,
    /// The encoder is refreshing the picture gradually (see [`recovery_point`]).
    pub refresh: bool,
    /// See [`secpar_stream::frame::FrameHeader::back`]. Filled in by the lane, which knows the frames' ids.
    pub back: u16,
    /// Above bit 0 the number of a picture kept to go back to; bit 0: predicted from the kept one alone.
    pub mark: u32,
}

/// A recovery point SEI in this access unit: the encoder marks the start of each gradual refresh
/// cycle with one. Hosts only tell clients to rely on gradual refresh once they see the marks, so
/// an encoder that accepted the setting but ignores it never leaves a picture broken.
pub fn recovery_point(codec: Codec, data: &[u8]) -> bool {
    let starts: Vec<usize> = data.windows(3).enumerate().filter(|(_, w)| w == &[0, 0, 1]).map(|(i, _)| i + 3).collect();
    for (n, &start) in starts.iter().enumerate() {
        let end = starts.get(n + 1).map_or(data.len(), |&next| next - 3);
        let Some(nal) = data.get(start..end) else { continue };
        let payload = match codec {
            Codec::H264 if nal.first().is_some_and(|b| b & 0x1f == 6) => &nal[1..],
            Codec::Hevc if nal.first().is_some_and(|b| (b >> 1) & 0x3f == 39) && nal.len() > 2 => &nal[2..],
            _ => continue,
        };
        let mut p = payload;
        // SEI messages: type and size, each 255s then a last byte; recovery point is type 6.
        loop {
            let mut read = || -> Option<usize> {
                let mut v = 0;
                loop {
                    let (&b, rest) = p.split_first()?;
                    p = rest;
                    v += b as usize;
                    if b != 0xff {
                        return Some(v);
                    }
                }
            };
            let (Some(kind), Some(size)) = (read(), read()) else { break };
            if kind == 6 {
                return true;
            }
            if size >= p.len() || p[size..].first() == Some(&0x80) {
                break;
            }
            p = &p[size..];
        }
    }
    false
}

pub fn codec_name(c: Codec) -> &'static str {
    match c {
        Codec::H264 => "h264",
        Codec::Hevc => "hevc",
        Codec::Av1 => "av1",
    }
}

pub fn parse_codec(s: &str) -> Option<Codec> {
    Some(match s {
        "h264" => Codec::H264,
        "hevc" => Codec::Hevc,
        "av1" => Codec::Av1,
        _ => return None,
    })
}

fn subtype(c: Codec) -> GUID {
    match c {
        Codec::H264 => MFVideoFormat_H264,
        Codec::Hevc => MFVideoFormat_HEVC,
        Codec::Av1 => MFVideoFormat_AV1,
    }
}

/// Media Foundation, started for as long as this lives.
struct Mf;

impl Mf {
    fn start() -> windows::core::Result<Mf> {
        // SAFETY: balanced by MFShutdown in Drop.
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE)? };
        Ok(Mf)
    }
}

impl Drop for Mf {
    fn drop(&mut self) {
        // SAFETY: paired with MFStartup.
        unsafe {
            let _ = MFShutdown();
        }
    }
}

/// The first hardware encoder for `codec` on the adapter `luid`.
fn find(codec: Codec, luid: i64) -> Option<IMFTransform> {
    // SAFETY: MFTEnum2 returns a CoTaskMem array of `n` activates, each released by taking it.
    unsafe {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1).ok()?;
        let attrs = attrs?;
        attrs.SetBlob(&MFT_ENUM_ADAPTER_LUID, &luid.to_le_bytes()).ok()?;
        let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
        let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: subtype(codec) };
        let (mut pp, mut n) = (std::ptr::null_mut(), 0u32);
        MFTEnum2(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG(MFT_ENUM_FLAG_HARDWARE.0 | MFT_ENUM_FLAG_SORTANDFILTER.0),
            Some(&input),
            Some(&output),
            &attrs,
            &mut pp,
            &mut n,
        )
        .ok()?;
        if pp.is_null() {
            return None;
        }
        let list = std::slice::from_raw_parts_mut(pp, n as usize);
        let first = list.iter_mut().find_map(|a| a.take().and_then(|a| a.ActivateObject::<IMFTransform>().ok()));
        list.iter_mut().for_each(|a| drop(a.take()));
        CoTaskMemFree(Some(pp as _));
        first
    }
}

/// Codecs this adapter can encode in hardware, best first.
pub fn codecs_available(luid: i64) -> Vec<Codec> {
    let Ok(_mf) = Mf::start() else { return Vec::new() };
    [Codec::Av1, Codec::Hevc, Codec::H264].into_iter().filter(|&c| find(c, luid).is_some()).collect()
}

struct SendGen(IMFMediaEventGenerator);
// SAFETY: MF event generators are free-threaded (GetEvent may be called from any thread).
unsafe impl Send for SendGen {}

struct MfEncoder {
    mft: IMFTransform,
    api: ICodecAPI,
    _mgr: IMFDXGIDeviceManager,
    events: mpsc::Receiver<i32>,
    pump: Option<std::thread::JoinHandle<()>>,
    codec: Codec,
    fps: u32,
    frame: i64,
    need_input: u32,
    /// (sample time, captureUs) of inputs still inside the encoder.
    inflight: VecDeque<(i64, u64)>,
    seq_header: Option<Vec<u8>>,
    pub size: (u32, u32),
    _mf: Mf,
}

/// Rate-control buffer in bits: one frame at the target rate (floor 20 kbit for tiny rates).
fn vbv_bits(kbps: u32, fps: u32) -> u32 {
    (kbps * 1000 / fps.max(1)).max(20_000)
}

fn set(api: &ICodecAPI, key: &GUID, v: VARIANT) -> windows::core::Result<()> {
    // SAFETY: valid GUID and VARIANT pointers for the call.
    unsafe { api.SetValue(key, &v) }
}

impl MfEncoder {
    pub fn new(dev: &ID3D11Device, luid: i64, codec: Codec, (w, h): (u32, u32), fps: u32, kbps: u32) -> windows::core::Result<MfEncoder> {
        let mf = Mf::start()?;
        let mft = find(codec, luid).ok_or_else(|| windows::core::Error::from(MF_E_TOPO_CODEC_NOT_FOUND))?;
        // SAFETY: MF/COM calls on live objects; the device manager outlives the MFT's use of it.
        unsafe {
            let attrs = mft.GetAttributes()?;
            attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            let mut token = 0;
            let mut mgr = None;
            MFCreateDXGIDeviceManager(&mut token, &mut mgr)?;
            let mgr = mgr.expect("device manager");
            mgr.ResetDevice(dev, token)?;
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr.as_raw() as usize)?;

            let api: ICodecAPI = mft.cast()?;
            let _ = set(&api, &CODECAPI_AVEncCommonRateControlMode, VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32));
            set(&api, &CODECAPI_AVEncCommonMeanBitRate, VARIANT::from(kbps * 1000))?;
            // VBV of about one frame of bits, so a busy frame can't burst past the link.
            let _ = set(&api, &CODECAPI_AVEncCommonBufferSize, VARIANT::from(vbv_bits(kbps, fps)));
            let _ = set(&api, &CODECAPI_AVEncCommonQualityVsSpeed, VARIANT::from(0u32));
            let _ = set(&api, &CODECAPI_AVLowLatencyMode, VARIANT::from(true));
            let _ = set(&api, &CODECAPI_AVEncMPVDefaultBPictureCount, VARIANT::from(0u32));
            // No periodic keyframes: the phone asks for one after a loss.
            let _ = set(&api, &CODECAPI_AVEncMPVGOPSize, VARIANT::from(u32::MAX >> 1));

            let size = ((w as u64) << 32) | h as u64;
            let rate = ((fps as u64) << 32) | 1;
            let out = MFCreateMediaType()?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out.SetGUID(&MF_MT_SUBTYPE, &subtype(codec))?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, kbps * 1000)?;
            out.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
            out.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
            out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1 << 32) | 1)?;
            out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            out.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
            out.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
            if codec == Codec::H264 {
                out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            }
            mft.SetOutputType(0, &out, 0)?;
            let inp = MFCreateMediaType()?;
            inp.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            inp.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            inp.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
            inp.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
            inp.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            mft.SetInputType(0, &inp, 0)?;

            let gen = SendGen(mft.cast()?);
            let (tx, events) = mpsc::channel();
            let pump = std::thread::spawn(move || {
                let gen = gen;
                // GetEvent blocks until an event or shutdown.
                while let Ok(ev) = gen.0.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0)) {
                    let t = ev.GetType().unwrap_or(0) as i32;
                    if tx.send(t).is_err() {
                        break;
                    }
                }
            });
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(MfEncoder {
                mft,
                api,
                _mgr: mgr,
                events,
                pump: Some(pump),
                codec,
                fps: fps.max(1),
                frame: 0,
                need_input: 0,
                inflight: VecDeque::new(),
                seq_header: None,
                size: (w, h),
                _mf: mf,
            })
        }
    }

    pub fn codec(&self) -> Codec {
        self.codec
    }

    /// Takes effect on the next frame, without restarting the encoder.
    pub fn set_bitrate(&self, kbps: u32) -> windows::core::Result<()> {
        let _ = set(&self.api, &CODECAPI_AVEncCommonBufferSize, VARIANT::from(vbv_bits(kbps, self.fps)));
        set(&self.api, &CODECAPI_AVEncCommonMeanBitRate, VARIANT::from(kbps * 1000))
    }

    pub fn bitrate(&self) -> Option<u32> {
        // SAFETY: valid GUID pointer.
        let v = unsafe { self.api.GetValue(&CODECAPI_AVEncCommonMeanBitRate) }.ok()?;
        u32::try_from(&v).ok().map(|b| b / 1000)
    }

    fn handle(&mut self, ev: i32, out: &mut Vec<Encoded>) -> windows::core::Result<()> {
        if ev == METransformNeedInput.0 {
            self.need_input += 1;
        } else if ev == METransformHaveOutput.0 {
            if let Some(e) = self.output()? {
                out.push(e);
            }
        }
        Ok(())
    }

    /// Encodes one NV12 frame. Returns what the encoder finished (normally exactly this frame).
    pub fn encode(&mut self, tex: &ID3D11Texture2D, capture_us: u64, force_idr: bool) -> windows::core::Result<Vec<Encoded>> {
        let mut out = Vec::new();
        while let Ok(ev) = self.events.try_recv() {
            self.handle(ev, &mut out)?;
        }
        let deadline = Instant::now() + Duration::from_secs(1);
        while self.need_input == 0 {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(left) {
                Ok(ev) => self.handle(ev, &mut out)?,
                Err(_) => return Err(MF_E_TRANSFORM_NEED_MORE_INPUT.into()), // encoder stalled
            }
        }
        // SAFETY: MF sample wraps the D3D texture (kept alive by the buffer) for ProcessInput.
        unsafe {
            if force_idr {
                let _ = set(&self.api, &CODECAPI_AVEncVideoForceKeyFrame, VARIANT::from(1u32));
            }
            let buf = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, tex, 0, false)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buf)?;
            let dur = 10_000_000 / self.fps as i64;
            let t = self.frame * dur;
            self.frame += 1;
            sample.SetSampleTime(t)?;
            sample.SetSampleDuration(dur)?;
            self.mft.ProcessInput(0, &sample, 0)?;
            self.need_input -= 1;
            self.inflight.push_back((t, capture_us));
        }
        // Low latency: wait (briefly) for this frame's output instead of picking it up next time.
        let deadline = Instant::now() + Duration::from_millis(40);
        while !self.inflight.is_empty() {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(left) {
                Ok(ev) => self.handle(ev, &mut out)?,
                Err(_) => break,
            }
        }
        Ok(out)
    }

    fn output(&mut self) -> windows::core::Result<Option<Encoded>> {
        // SAFETY: the output data buffer's sample/events are taken back out of ManuallyDrop
        // and released exactly once.
        unsafe {
            let info = self.mft.GetOutputStreamInfo(0)?;
            let provides = info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32 != 0;
            let own = if provides {
                None
            } else {
                let s = MFCreateSample()?;
                s.AddBuffer(&MFCreateMemoryBuffer(info.cbSize.max(4 << 20))?)?;
                Some(s)
            };
            let mut db = [MFT_OUTPUT_DATA_BUFFER { dwStreamID: 0, pSample: ManuallyDrop::new(own), dwStatus: 0, pEvents: ManuallyDrop::new(None) }];
            let mut status = 0;
            let r = self.mft.ProcessOutput(0, &mut db, &mut status);
            let sample = ManuallyDrop::take(&mut db[0].pSample);
            drop(ManuallyDrop::take(&mut db[0].pEvents));
            if let Err(e) = r {
                if e.code() == MF_E_TRANSFORM_STREAM_CHANGE {
                    let t = self.mft.GetOutputAvailableType(0, 0)?;
                    self.mft.SetOutputType(0, &t, 0)?;
                    return Ok(None);
                }
                return Err(e);
            }
            let Some(sample) = sample else { return Ok(None) };
            let time = sample.GetSampleTime().unwrap_or(-1);
            let key = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) == 1;
            let buf = sample.ConvertToContiguousBuffer()?;
            let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
            buf.Lock(&mut p, None, Some(&mut len))?;
            let mut data = std::slice::from_raw_parts(p, len as usize).to_vec();
            buf.Unlock()?;
            let mut capture_us = 0;
            while let Some((t, c)) = self.inflight.pop_front() {
                capture_us = c;
                if t >= time {
                    break;
                }
            }
            if key && !has_param_sets(self.codec, &data) {
                if self.seq_header.is_none() {
                    self.seq_header = self.mft.GetOutputCurrentType(0).ok().and_then(|t| blob(&t, &MF_MT_MPEG_SEQUENCE_HEADER));
                }
                if let Some(h) = &self.seq_header {
                    data.splice(0..0, h.iter().copied());
                }
            }
            Ok(Some(Encoded { data, key, capture_us, refresh: false, back: 0, mark: 0 }))
        }
    }
}

fn blob(a: &IMFMediaType, key: &GUID) -> Option<Vec<u8>> {
    // SAFETY: the buffer is sized from GetBlobSize.
    unsafe {
        let n = a.GetBlobSize(key).ok()?;
        let mut v = vec![0u8; n as usize];
        a.GetBlob(key, &mut v, None).ok()?;
        Some(v)
    }
}

/// True if an Annex B keyframe already carries its parameter sets (SPS for H.264, VPS for HEVC).
pub fn has_param_sets(codec: Codec, d: &[u8]) -> bool {
    let want = |nal: u8| match codec {
        Codec::H264 => nal & 0x1F == 7,
        Codec::Hevc => (nal >> 1) & 0x3F == 32,
        Codec::Av1 => true,
    };
    codec == Codec::Av1 || d.windows(4).any(|w| w[..3] == [0, 0, 1] && want(w[3]))
}

impl Drop for MfEncoder {
    fn drop(&mut self) {
        // SAFETY: shutting the MFT down ends its event queue, which ends the pump thread.
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let shut = self.mft.cast::<IMFShutdown>().and_then(|s| s.Shutdown()).is_ok();
            if let Some(p) = self.pump.take().filter(|_| shut) {
                let _ = p.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{capture, convert::Convert};
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::*;

    /// Native Quick Sync (Intel) and AMF (AMD) on whichever such GPU this PC has, display or not:
    /// key frame first with parameter sets, key frames on request only, live bitrate changes and
    /// every preset. Skips a vendor this PC lacks.
    #[cfg(feature="ffmpeg")]
    #[test]
    fn native_intel_and_amd_encoders() {
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
        let _com = crate::engine::Com::init();
        // SAFETY: plain DXGI enumeration.
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.unwrap();
        for (vendor, id, presets) in [(0x8086u32, "qsv", &["p1","p2","p3","p4","p5","p6","p7"][..]), (0x1002, "amf", &["fast","balanced","quality","high"][..])] {
            let adapter = (0..).map_while(|i| unsafe { factory.EnumAdapters1(i) }.ok())
                .find(|a| unsafe { a.GetDesc1() }.is_ok_and(|d| d.VendorId == vendor));
            let Some(adapter) = adapter else { eprintln!("{id}: no such GPU here"); continue };
            let (dev, ctx) = capture::device_on(&adapter).expect("device on the GPU");
            let src = bgra(&dev, 1280, 720);
            let mut conv = Convert::new(&dev, &ctx, (1280, 720), (1280, 720)).unwrap();
            for codec in [Codec::H264, Codec::Hevc, Codec::Av1] {
                for preset in presets {
                    let settings = Settings { backend: id.into(), preset: (*preset).into(), ..Default::default() };
                    let mut enc = match Encoder::selected(&dev, 0, codec, (1280, 720), 60, 8000, &settings) {
                        Ok(enc) => enc,
                        Err(e) if codec != Codec::H264 => { eprintln!("{id} {codec:?}: {}", e.message()); break }
                        Err(e) => panic!("{id} {codec:?} {preset}: {}", e.message()),
                    };
                    assert!(matches!(enc.backend, Backend::Qsv(_) | Backend::Amf(_)), "{id} {codec:?}: the native encoder opened, not FFmpeg's");
                    let mut got = Vec::new();
                    for i in 0..12u64 {
                        let nv12 = conv.convert(&src).unwrap();
                        if i == 6 { enc.set_bitrate(4000).unwrap(); }
                        got.extend(enc.encode(&nv12, 1000 + i, i == 9).unwrap());
                    }
                    assert!(got.len() >= 10, "{id} {codec:?} {preset}: one output per input, got {}", got.len());
                    assert!(got[0].key && got[0].capture_us == 1000, "{id} {codec:?} {preset}: key frame first");
                    if codec != Codec::Av1 { assert!(start_code(&got[0].data) && has_param_sets(codec, &got[0].data), "{id} {codec:?}: Annex B with parameter sets"); }
                    assert_eq!(enc.bitrate(), Some(4000));
                    let keys: Vec<u64> = got.iter().filter(|e| e.key).map(|e| e.capture_us).collect();
                    assert_eq!(keys, [1000, 1009], "{id} {codec:?} {preset}: key frames only when asked");
                    eprintln!("{id} {codec:?} {preset}: {} frames, fast {}, refresh {}", got.len(), enc.fast(), enc.refreshing());
                    if enc.refreshing() {
                        assert!(enc.recover());
                        let mut swept = Vec::new();
                        for i in 0..12u64 {
                            let nv12 = conv.convert(&src).unwrap();
                            swept.extend(enc.encode(&nv12, 2000 + i, false).unwrap());
                        }
                        assert!(swept.iter().all(|e| !e.key), "{id} {codec:?}: a sweep heals without key frames");
                        assert!(swept.iter().any(|e| recovery_point(codec, &e.data)), "{id} {codec:?}: the sweep is marked");
                    }
                }
            }
        }
    }

    #[test]
    fn param_set_detection() {
        assert!(has_param_sets(Codec::H264, &[0, 0, 0, 1, 0x67, 1, 2]));
        assert!(!has_param_sets(Codec::H264, &[0, 0, 0, 1, 0x65, 1, 2]));
        assert!(has_param_sets(Codec::Hevc, &[0, 0, 1, 0x40, 1]));
        assert!(!has_param_sets(Codec::Hevc, &[0, 0, 1, 0x26, 1]));
    }

    fn bgra(dev: &ID3D11Device, w: u32, h: u32) -> ID3D11Texture2D {
        let px: Vec<u8> = (0..w * h).flat_map(|i| [(i % 251) as u8, (i % 127) as u8, (i / w % 256) as u8, 255]).collect();
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32 | D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let init = D3D11_SUBRESOURCE_DATA { pSysMem: px.as_ptr().cast(), SysMemPitch: w * 4, SysMemSlicePitch: 0 };
        let mut t = None;
        // SAFETY: `px` outlives the call.
        unsafe { dev.CreateTexture2D(&desc, Some(&init), Some(&mut t)).unwrap() };
        t.unwrap()
    }

    /// (device, luid, a converter + NV12 source) or None when this PC has no hardware encoder.
    fn rig(codec: Codec) -> Option<(ID3D11Device, i64, Convert, ID3D11Texture2D)> {
        let device=capture::device("");
        if std::env::var_os("SECPAR_WINDOWS_ENCODER").is_some() {assert!(device.is_some(),"explicit encoder test needs a real GPU device");}
        let (dev, ctx, _, luid) = device?;
        if !std::env::var("SECPAR_WINDOWS_ENCODER").is_ok_and(|s|s=="nvenc"||s=="qsv"||s=="amf"||s.starts_with("ffmpeg-")) && !codecs_available(luid).contains(&codec) {
            eprintln!("no hardware {codec:?} encoder on this PC");
            return None;
        }
        let src = bgra(&dev, 1280, 720);
        let conv = Convert::new(&dev, &ctx, (1280, 720), (1280, 720)).ok()?;
        Some((dev, luid, conv, src))
    }

    fn start_code(d: &[u8]) -> bool {
        d.starts_with(&[0, 0, 0, 1]) || d.starts_with(&[0, 0, 1])
    }

    #[test]
    fn encoder_produces_annexb_keyframe_first() {
        for codec in [Codec::H264, Codec::Hevc] {
            let _com = crate::engine::Com::init();
            let Some((dev, luid, mut conv, src)) = rig(codec) else { continue };
            let mut enc = Encoder::new(&dev, luid, codec, (1280, 720), 60, 8000).unwrap();
            let mut got = Vec::new();
            for i in 0..10 {
                let nv12 = conv.convert(&src).unwrap();
                got.extend(enc.encode(&nv12, 1000 + i, false).unwrap());
            }
            assert!(got.len() >= 8, "{codec:?}: one output per input, got {}", got.len());
            assert!(got[0].key, "{codec:?}: first frame is a keyframe");
            assert!(start_code(&got[0].data) && has_param_sets(codec, &got[0].data), "{codec:?}: Annex B with parameter sets");
            assert_eq!(got[0].capture_us, 1000);
            assert!(got[1..].iter().all(|e| !e.key), "{codec:?}: no periodic keyframes");
            // keyframe on demand
            let nv12 = conv.convert(&src).unwrap();
            let idr = enc.encode(&nv12, 2000, true).unwrap();
            assert!(idr.iter().any(|e| e.key && has_param_sets(codec, &e.data)), "{codec:?}: forced keyframe");
        }
    }

    #[test]
    fn selected_presets_produce_real_keyframes() {
        let _com=crate::engine::Com::init();
        let Some((dev,luid,mut conv,src))=rig(Codec::H264) else {return};
        for preset in ["fast","balanced","quality"] {
            let settings=Settings{backend:"auto".into(),preset:preset.into(),..Default::default()};
            let mut enc=Encoder::selected(&dev,luid,Codec::H264,(1280,720),60,8000,&settings).unwrap();
            let frames=enc.encode(&conv.convert(&src).unwrap(),123456,true).unwrap();
            assert_eq!(frames.len(),1,"{preset} must not queue an extra frame");
            assert!(frames[0].key && has_param_sets(Codec::H264,&frames[0].data));
            assert_eq!(frames[0].capture_us,123456);
        }
    }

    #[test]
    fn set_bitrate_applies_without_restart() {
        let _com = crate::engine::Com::init();
        let Some((dev, luid, mut conv, src)) = rig(Codec::H264) else { return };
        let mut enc = Encoder::new(&dev, luid, Codec::H264, (1280, 720), 60, 8000).unwrap();
        for i in 0..3 {
            enc.encode(&conv.convert(&src).unwrap(), i, false).unwrap();
        }
        enc.set_bitrate(3000).unwrap();
        assert_eq!(enc.bitrate(), Some(3000));
        let after: usize = (0..5).map(|i| enc.encode(&conv.convert(&src).unwrap(), 10 + i, false).unwrap().len()).sum();
        assert!(after >= 4, "keeps encoding after the change");
    }

    /// The GPU's encoder refreshes gradually: after the first key frame no more come. With
    /// SECPAR_REFRESH_DUMP set, the stream and a copy that starts 40 frames in without a key frame
    /// are written there, to check with a decoder that the late start heals.
    #[test]
    fn the_encoder_refreshes_gradually_after_one_key_frame() {
        let _com=crate::engine::Com::init();
        for codec in [Codec::H264,Codec::Hevc] {
        let Some((dev,luid,mut conv,src))=rig(codec) else {continue};
        let settings=Settings{backend:"auto".into(),preset:"fast".into(),..Default::default()};
        let mut enc=Encoder::selected(&dev,luid,codec,(1280,720),60,8000,&settings).unwrap();
        let mut frames=Vec::new();
        for i in 0..90u64 {
            // A client that started decoding at frame 40 asks for a sweep, which heals its picture.
            if i==41 {assert!(enc.recover()||codec==Codec::Hevc);}
            frames.extend(enc.encode(&conv.convert(&src).unwrap(),1000+i,i==0).unwrap());
        }
        if codec==Codec::Hevc && !enc.refreshing() {eprintln!("no HEVC refresh on this GPU");continue}
        assert!(frames[0].key);
        assert!(frames[1..].iter().all(|f| !f.key),"no key frames after the first");
        // The heal sweep is short (a tenth of a second) and says so, for the client to wait it out.
        assert_eq!(secpar_stream::frame::recovery_frames(codec,&frames[41].data),Some(6),"the sweep asked for at frame 41");
        if let Ok(dir)=std::env::var("SECPAR_REFRESH_DUMP") {
            let all:Vec<u8>=frames.iter().flat_map(|f| f.data.clone()).collect();
            let head=&frames[0].data[..frames[0].data.windows(4).position(|w| w[..3]==[0,0,1]&&if codec==Codec::H264 {w[3]==0x65} else {(16..=21).contains(&(w[3]>>1&0x3f))}).unwrap()];
            let late:Vec<u8>=head.iter().copied().chain(frames[40..].iter().flat_map(|f| f.data.clone())).collect();
            let name=codec_name(codec);
            std::fs::write(format!("{dir}/all.{name}"),all).unwrap();
            std::fs::write(format!("{dir}/late.{name}"),late).unwrap();
        }
        assert!(frames.last().unwrap().refresh,"the stream says it refreshes gradually");
        // Told not to (too slow with it on this GPU): an encoder that recovers with key frames.
        let plain=Encoder::selected(&dev,luid,codec,(1280,720),60,8000,&Settings{no_refresh:true,..settings}).unwrap();
        assert!(!plain.refreshing());
        }
    }

    #[test]
    fn recovery_point_marks_are_found_in_h264_and_hevc() {
        // H.264: an SPS, then an SEI holding user data (5) and a recovery point (6).
        let h264 = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x06, 5, 2, 9, 9, 6, 1, 0x84, 0x80, 0, 0, 1, 0x65, 0x88];
        assert!(recovery_point(Codec::H264, &h264));
        assert!(!recovery_point(Codec::H264, &[0, 0, 1, 0x06, 5, 1, 7, 0x80, 0, 0, 1, 0x41, 1]));
        // HEVC: a prefix SEI (type 39) with a recovery point.
        assert!(recovery_point(Codec::Hevc, &[0, 0, 1, 0x4e, 0x01, 6, 1, 0x84, 0x80, 0, 0, 1, 0x02, 1, 9]));
        assert!(!recovery_point(Codec::Hevc, &[0, 0, 1, 0x02, 1, 6, 1, 0x84]));
    }
}
