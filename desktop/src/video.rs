//! Decode away from the interface thread. Bound compressed work and publish only
//! the latest decoded image; dropping dependent frames requires a new keyframe.
use crate::picture::Picture;
use eframe::egui::Context;
use openh264::{decoder::Decoder, formats::YUVSource};
use secpar_client::receiver::VideoFrame;
use std::{collections::VecDeque, sync::{Arc, Condvar, Mutex}, thread::JoinHandle, time::{Duration,Instant}};
#[cfg(target_os="linux")]
mod linux;
#[cfg(windows)]
mod dxva;
#[cfg(windows)]
mod dxva_hevc;
#[cfg(any(windows,test))]
mod hevc;
#[cfg(windows)]
pub use dxva::adapter_ids;
#[cfg(windows)]
pub mod dxgl;
#[cfg(target_os="macos")]
mod mac;
/// A decoded picture left on the graphics card.
#[cfg(windows)]
pub type GpuFrame=dxgl::GpuFrame;
#[cfg(target_os="linux")]
pub type GpuFrame=Arc<linux::surface::Surface>;
#[cfg(target_os="macos")]
pub type GpuFrame=Arc<mac::Surface>;
#[cfg(target_os="linux")]
pub use linux::surface as linux_surface;
#[cfg(target_os="macos")]
pub use mac::Surface as MacSurface;
#[cfg(all(test,target_os="linux"))]
pub fn linux_hardware(factory:&str)->linux::Hardware {linux::Hardware::open_with(Codec::H264,factory,true).expect(factory)}
#[cfg(all(test,target_os="macos"))]
pub fn mac_hardware()->mac::Hardware {mac::Hardware::open()}
mod faults;
mod nal;
#[cfg(any(target_os="macos",test))]
mod overlap;
mod pace;
pub use pace::even_motion;
#[cfg(target_os="macos")]
pub use pace::{smaller,translated};
/// The window's frame was drawn and its swap returned.
pub fn frame_swapped() { pace::swapped(Instant::now()); }
use secpar_stream::frame::Codec;
#[derive(Clone,Copy,Default,PartialEq,serde::Serialize,serde::Deserialize)]
pub enum Preference { #[default] Automatic, Software, Vaapi, D3d11, VideoToolbox }
impl Preference {
    /// The hardware choice this operating system offers.
    pub const HARDWARE:Preference=if cfg!(windows) {Preference::D3d11} else if cfg!(target_os="macos") {Preference::VideoToolbox} else {Preference::Vaapi};
    pub fn label(self)->&'static str {
        match self {Self::Automatic=>"Automatic",Self::Software=>"Software",Self::Vaapi=>"VA-API",Self::D3d11=>"Hardware (D3D11)",Self::VideoToolbox=>"Hardware (VideoToolbox)"}
    }
    /// Whether hardware may be tried. A choice for the other OS counts as automatic.
    fn wants_hardware(self)->bool {self!=Self::Software}
}
/// Settings, Client, Advanced, Codec: the video format asked for.
#[derive(Clone,Copy,Default,Debug,PartialEq,serde::Serialize,serde::Deserialize)]
pub enum CodecChoice { #[default] Automatic, Hevc, H264 }
impl CodecChoice {
    pub const ALL:[CodecChoice;3]=[Self::Automatic,Self::Hevc,Self::H264];
    pub fn label(self)->&'static str {match self {Self::Automatic=>"Automatic",Self::Hevc=>"HEVC",Self::H264=>"H.264"}}
    /// The choices worth showing: no HEVC where it can't be decoded.
    pub fn usable(decoder:Preference)->Vec<CodecChoice> {
        let hevc=decoder.wants_hardware() && hevc_available()!=Some(false);
        Self::ALL.into_iter().filter(|c|hevc || *c!=Self::Hevc).collect()
    }
    /// The formats to ask a host for, best first. H.264 is always in the list: the host picks it when
    /// it encodes HEVC too slowly. `refused`: HEVC failed here before, which only a choice by hand
    /// overrides. The software decoder is H.264 only.
    /// Checks this computer's HEVC decoder the first time, so call it off the interface thread.
    pub fn offer(self,decoder:Preference,refused:bool)->Vec<String> {self.offer_if(decoder,refused,hevc)}
    /// The same without a check: HEVC only where one has passed.
    pub fn offer_known(self,decoder:Preference,refused:bool)->Vec<String> {self.offer_if(decoder,refused,||hevc_available()==Some(true))}
    fn offer_if(self,decoder:Preference,refused:bool,hevc:impl FnOnce()->bool)->Vec<String> {
        let wanted=match self {Self::Automatic=>!refused,Self::Hevc=>true,Self::H264=>false};
        if wanted && decoder.wants_hardware() && hevc() {vec!["hevc".into(),"h264".into()]} else {vec!["h264".into()]}
    }
}
/// The format a stream asked for in `codecs` will most likely come in.
pub fn expected(codecs:&[String])->Codec {if codecs.first().is_some_and(|c|c=="hevc") {Codec::Hevc} else {Codec::H264}}
/// A check of this computer's hardware. One that failed is made again, a minute apart and three times
/// at most: a driver being updated or just back from sleep fails for a moment, and that used to turn
/// the decoder off until the app was started again.
struct Check {running:Mutex<()>,last:Mutex<Option<(Option<&'static str>,Instant,u32)>>}
impl Check {
    const AGAIN:Duration=Duration::from_secs(60);
    const TRIES:u32=3;
    const fn new()->Self {Self {running:Mutex::new(()),last:Mutex::new(None)}}
    /// The last result, without running the check. None: it never ran.
    fn last(&self)->Option<Option<&'static str>> {self.last.lock().unwrap().map(|(found,_,_)|found)}
    fn get(&self,now:Instant,check:impl FnOnce()->Option<&'static str>)->Option<&'static str> {
        let _one=self.running.lock().unwrap();
        let last=*self.last.lock().unwrap();
        let tries=match last {
            Some((found,at,tries)) if found.is_some() || tries>=Self::TRIES || now.saturating_duration_since(at)<Self::AGAIN=>return found,
            Some((_,_,tries))=>tries,
            None=>0,
        };
        let found=check();
        *self.last.lock().unwrap()=Some((found,now,tries+1));
        found
    }
}
static HEVC:Check=Check::new();
/// Whether the GPU decodes HEVC here: a small test picture comes out with the right colours.
fn hevc()->bool {
    HEVC.get(Instant::now(),|| {
        #[cfg(target_os="macos")]
        let in_hardware=mac::hevc_in_hardware();
        #[cfg(not(target_os="macos"))]
        let in_hardware=true;
        let ok=faults::hevc_usable(in_hardware,||Backend::hardware(Codec::Hevc).is_some_and(|b|shows(b,TEST_PICTURE,[320,256],&TEST_COLOURS)));
        secpar_client::connlog::note("video","hevc",if ok {"decodes here"} else {"not available here"},0);
        ok.then_some("hevc")
    }).is_some()
}
/// The last check's result, without running one.
pub fn hevc_available()->Option<bool> {HEVC.last().map(|found|found.is_some())}
/// 320 by 256 in four colours, one key frame (x265, Main profile).
const TEST_PICTURE:&[u8]=include_bytes!("video/test-picture.h265");
const TEST_COLOURS:[(usize,usize,[u8;3]);4]=[(80,64,[38,197,17]),(240,64,[195,38,36]),(80,192,[35,77,216]),(240,192,[227,229,226])];
/// Decodes `data`, a key frame, and looks at its size and a few pixels. A decoder that starts but
/// shows the wrong picture counts as none.
fn shows(mut backend:Backend,data:&[u8],size:[usize;2],pixels:&[(usize,usize,[u8;3])])->bool {
    for n in 0..4 {
        match backend.decode(data,Codec::Hevc,n*16_667,60,0,false) {
            Ok(Some(picture))=>return picture.size==size && picture.in_memory().is_some_and(|picture| pixels.iter().all(|(x,y,want)|
                want.iter().zip(picture.rgb_at(*x,*y,crate::picture::Matrix::Bt709)).all(|(a,b)|(*a as i16-b as i16).abs()<24))),
            Ok(None)=>{}
            Err(_)=>return false,
        }
    }
    false
}
static FACTORY:Check=Check::new();
fn detected_factory() -> Option<&'static str> {
    FACTORY.get(Instant::now(),|| {
        #[cfg(target_os="linux")] { linux::probe() }
        #[cfg(windows)] { probe_windows() }
        #[cfg(target_os="macos")] { mac::probe(&tiny_h264()?).then_some("videotoolbox") }
        #[cfg(not(any(target_os="linux",windows,target_os="macos")))] { None }
    })
}
/// A real GPU decode of a tiny H.264 stream. Registry or driver presence is not enough.
#[cfg(windows)]
fn probe_windows()->Option<&'static str> {
    dxva::probe(Codec::H264,&tiny_h264()?).then_some("d3d11")
}
/// One small H.264 keyframe (with its parameter sets) for the hardware probes.
#[cfg(any(windows,target_os="macos"))]
fn tiny_h264()->Option<Vec<u8>> {
    use openh264::encoder::Encoder;
    let rgb:Vec<u8>=(0..128*128).flat_map(|_|[40,200,20]).collect();
    let yuv=openh264::formats::YUVBuffer::from_rgb_source(openh264::formats::RgbSliceU8::new(&rgb,(128,128)));
    Some(Encoder::new().ok()?.encode(&yuv).ok()?.to_vec())
}
/// Read the last result without opening a decoder. The first stream verifies the hardware.
pub fn hardware_available() -> Option<bool> {
    FACTORY.last().map(|found|found.is_some())
}
#[cfg(target_os="linux")]
fn linux_factory(codec:Codec)->Option<&'static str> {if codec==Codec::Hevc {linux::hevc_factory()} else {detected_factory()}}
enum Backend {
    Software(Decoder),
    #[cfg(target_os="linux")]
    Hardware(linux::Hardware),
    #[cfg(windows)]
    Hardware(dxva::Hardware),
    #[cfg(target_os="macos")]
    Hardware(mac::Hardware),
}
/// `Invalid`: this data could not be decoded, ask for a keyframe. `Device`: the decoder itself
/// is unusable (GPU removed, MFT fell back to system memory), so switch to software.
#[derive(Debug,PartialEq)]
enum DecodeError {
    Invalid, Dimensions, Device, Backpressure,
    /// The frame builds on a lost one; the decoder is fine.
    #[cfg_attr(not(target_os="macos"),allow(dead_code))]
    Missing,
    /// The hardware can't be had right now. Tried again at the next key frame.
    #[cfg_attr(not(target_os="macos"),allow(dead_code))]
    Busy,
}

#[derive(Clone, Copy, PartialEq)]
enum AsyncFault {
    Device,
    Slow,
    /// The window can't draw the decoder's own pictures: copy them from now on.
    #[cfg(target_os="linux")]
    Copies,
}
/// Hardware decoding gives way to software only when it is slow for most of two seconds. Three slow
/// frames in a row used to be enough: a laptop's GPU clocking up under the first large keyframes
/// tripped it, and software then managed a fraction of the frames (6 to 14 of 60 on a Windows laptop).
struct DecodeBudget { limit:Duration, recent:VecDeque<bool>, window:usize, warmup:u32, overrun:faults::Overrun }
impl DecodeBudget {
    fn new(fps:u32)->Self {
        let fps=fps.clamp(1,240);
        let window=(fps as usize*2).max(10);
        Self {limit:Duration::from_secs_f64(1.5/fps as f64),recent:VecDeque::new(),window,warmup:fps,overrun:faults::Overrun::new(fps,window)}
    }
    fn set_rate(&mut self,fps:u32) {
        let fresh=Self::new(fps);
        if self.limit!=fresh.limit {*self=Self {warmup:0,..fresh};}
    }
    /// `wipes`: queues thrown away since the last frame (`State::overflows`).
    fn exceeded(&mut self,elapsed:Duration,wipes:u32)->bool {
        if self.warmup>0 {self.warmup-=1;return false;}
        let overrun=self.overrun.exceeded(elapsed,wipes,Instant::now());
        self.recent.push_back(elapsed>self.limit);
        if self.recent.len()>self.window {self.recent.pop_front();}
        overrun || self.recent.len()==self.window && self.recent.iter().filter(|s|**s).count()*4>=self.window*3
    }
}
impl Backend {
    /// HEVC has no software decoder here: an error when the GPU can't.
    fn new(preference:Preference,codec:Codec) -> Result<Self,()> {
        if preference.wants_hardware() && (codec!=Codec::H264 || detected_factory().is_some()) {
            #[cfg(target_os="linux")]
            if let Some(Ok(hardware))=linux_factory(codec).map(|factory|linux::Hardware::open_for_window(codec,factory)) {return Ok(Self::Hardware(hardware));}
            #[cfg(not(target_os="linux"))]
            #[allow(unused_mut)]
            if let Some(mut backend)=Self::hardware(codec) {
                #[cfg(windows)]
                if let Self::Hardware(hardware)=&mut backend {hardware.gpu_out=true;}
                return Ok(backend);
            }
        }
        if codec!=Codec::H264 {return Err(());}
        Decoder::new().map(Self::Software).map_err(|_|())
    }
    /// The GPU's decoder, set up for `codec`. Pictures come back in memory, except on a Mac.
    fn hardware(codec:Codec)->Option<Self> {
        #[cfg(target_os="linux")]
        { linux::Hardware::open_for(codec,linux_factory(codec)?).ok().map(Self::Hardware) }
        #[cfg(windows)]
        { let mut hardware=dxva::Hardware::open().ok()?;
          // Set up before the first frame: a failure here means software from the start.
          hardware.prepare(codec).ok()?;
          Some(Self::Hardware(hardware)) }
        #[cfg(target_os="macos")]
        { let _=codec;Some(Self::Hardware(mac::Hardware::open())) }
        #[cfg(not(any(target_os="linux",windows,target_os="macos")))]
        { let _=codec;None }
    }
    fn is_hardware(&self)->bool {
        match self {Self::Software(_)=>false,#[cfg(any(target_os="linux",windows,target_os="macos"))] Self::Hardware(_)=>true}
    }
    /// A hardware decoder that has not shown its first picture yet (Linux VA-API start-up).
    fn warming(&self)->bool {
        #[cfg(target_os="linux")]
        if let Self::Hardware(hardware)=self {return hardware.warming();}
        false
    }
    fn take_progress(&self)->bool {
        #[cfg(target_os="linux")]
        if let Self::Hardware(hardware)=self {return hardware.take_progress();}
        false
    }
    fn async_fault(&self) -> Option<AsyncFault> {
        #[cfg(target_os="linux")]
        if let Self::Hardware(hardware) = self {
            return hardware.async_fault();
        }
        None
    }
    fn reset_hardware(&mut self)->Result<(),()> {
        #[cfg(target_os="linux")]
        if let Self::Hardware(hardware)=self {return hardware.reset();}
        Err(())
    }
    /// Closes a hardware decoder that failed and opens a new one. False when none opens; the software
    /// decoder is in its place then, idle. `stopped_after` waits, unless the worker is to stop.
    fn reopen(&mut self,codec:Codec,stopped_after:impl Fn(Duration)->bool)->bool {
        #[cfg(target_os="linux")]
        let setup=match self {Self::Hardware(hardware)=>hardware.setup(),Self::Software(_)=>return false};
        // The old one goes first: it may hold what the new one needs.
        match Decoder::new() {Ok(idle)=>*self=Self::Software(idle),Err(_)=>return false}
        // A driver that restarts, or a computer waking up, has no decoder for a moment.
        for wait in [0,150,300] {
            if stopped_after(Duration::from_millis(wait)) {return false;}
            #[cfg(target_os="linux")]
            let fresh=linux::Hardware::open_with(codec,&setup.0,setup.1).ok().map(Self::Hardware);
            #[cfg(not(target_os="linux"))]
            let fresh=Self::hardware(codec);
            if let Some(fresh)=fresh {
                *self=fresh;
                #[cfg(windows)]
                if let Self::Hardware(hardware)=self {hardware.gpu_out=true;}
                return true;
            }
        }
        false
    }
    /// The graphics card itself went away (a driver update or reset), which says nothing about the stream.
    fn gone(&self)->bool {
        #[cfg(windows)]
        if let Self::Hardware(hardware)=self {return hardware.gone();}
        false
    }
    /// The frames that follow were kept while the decoder opened: how long they take says nothing.
    fn catching_up(&mut self,on:bool) {
        #[cfg(target_os="linux")]
        if let Self::Hardware(hardware)=self {hardware.catching_up=on;}
        let _=on;
    }
    /// The decoder has taken all it can for now.
    fn busy(&self)->bool {
        #[cfg(target_os="linux")]
        if let Self::Hardware(hardware)=self {return hardware.busy();}
        false
    }
    /// Starts the hardware decoder again with pictures copied to memory, or software when it won't.
    #[cfg(target_os="linux")]
    fn reopen_copying(&mut self,codec:Codec)->Result<(),()> {
        if let Self::Hardware(hardware)=self {
            if let Ok(fresh)=hardware.reopen_copying() {*self=Self::Hardware(fresh);return Ok(());}
        }
        *self=Self::new(Preference::Software,codec)?;
        Ok(())
    }
    fn label(&self,codec:Codec)->&'static str {
        #[cfg(target_os="macos")]
        if let Self::Hardware(hardware)=self {
            return match (codec,hardware.accelerated()) {
                (Codec::Hevc,true)=>"HEVC · Hardware (VideoToolbox)",
                (Codec::Hevc,false)=>"HEVC · VideoToolbox (software)",
                (_,true)=>"H.264 · Hardware (VideoToolbox)",
                (_,false)=>"H.264 · VideoToolbox (software)",
            };
        }
        match (codec,self.is_hardware(),cfg!(windows)) {
            (Codec::H264,false,_)=>"H.264 · software",
            (Codec::H264,true,true)=>"H.264 · Hardware (D3D11)",
            (Codec::H264,true,false)=>"H.264 · VA-API",
            (Codec::Hevc,_,true)=>"HEVC · Hardware (D3D11)",
            (Codec::Av1,_,true)=>"AV1 · Hardware (D3D11)",
            (Codec::Hevc,_,false)=>"HEVC · VA-API",
            (Codec::Av1,_,false)=>"AV1 · VA-API",
        }
    }
    /// The system's decoder says it works without the media engine or the GPU.
    fn on_processor(&self)->bool {
        #[cfg(target_os="macos")]
        return matches!(self,Self::Hardware(hardware) if !hardware.accelerated());
        #[cfg(not(target_os="macos"))]
        false
    }
    /// Pictures come by themselves, not from `decode`. Always so on Linux.
    fn overlapping(&self)->bool {
        #[cfg(target_os="macos")]
        return matches!(self,Self::Hardware(hardware) if hardware.overlapping());
        #[cfg(not(target_os="macos"))]
        cfg!(target_os="linux")
    }
    /// The label for pictures drawn without a copy.
    fn gpu_label(&self,codec:Codec)->&'static str {
        if cfg!(windows) {return if codec==Codec::Hevc {"HEVC · Hardware (D3D11, drawn from the GPU)"} else {"H.264 · Hardware (D3D11, drawn from the GPU)"};}
        if cfg!(target_os="linux") {return if codec==Codec::Hevc {"HEVC · VA-API (drawn from the GPU)"} else {"H.264 · VA-API (drawn from the GPU)"};}
        #[cfg(target_os="macos")]
        if matches!(self,Self::Hardware(hardware) if hardware.accelerated()) {
            return if codec==Codec::Hevc {"HEVC · Hardware (VideoToolbox, drawn from the GPU)"} else {"H.264 · Hardware (VideoToolbox, drawn from the GPU)"};
        }
        self.label(codec)
    }
    fn decode(&mut self,bytes:&[u8],codec:Codec,capture_us:u64,fps:u32,generation:u64,conceal:bool)->Result<Option<Picture>,DecodeError> {
        let _=(capture_us,fps,generation,conceal);
        match self {
            Self::Software(_) if codec!=Codec::H264 => Err(DecodeError::Device),
            Self::Software(decoder)=> {
                let Some(yuv)=decoder.decode(bytes).map_err(|_|DecodeError::Invalid)? else {return Ok(None)};
                let (w,h)=yuv.dimensions();
                let (sy,su,sv)=yuv.strides();
                Picture::from_i420([w,h],(yuv.y(),sy),(yuv.u(),su),(yuv.v(),sv)).map(Some).ok_or(DecodeError::Dimensions)
            }
            #[cfg(target_os="linux")]
            Self::Hardware(decoder)=>decoder.decode_timed(bytes,capture_us,fps,generation,conceal).map_err(|error|match error {linux::Failure::Backpressure=>DecodeError::Backpressure,linux::Failure::Device=>DecodeError::Device}),
            #[cfg(windows)]
            Self::Hardware(decoder)=>decoder.decode(codec,bytes),
            #[cfg(target_os="macos")]
            Self::Hardware(decoder)=>decoder.decode_next(codec,bytes,mac::Job{generation,capture_us},fps,conceal).map_err(|error|match error {mac::Failure::Invalid=>DecodeError::Invalid,mac::Failure::Device=>DecodeError::Device,mac::Failure::Missing=>DecodeError::Missing,mac::Failure::Busy=>DecodeError::Busy}),
        }
    }
}
/// Whether a hardware decoder that failed is opened again. Drivers fail for a moment, and giving up at
/// once left the rest of the stream in software, or without HEVC, although both worked. One that
/// keeps failing, or shows nothing twice in a row, is broken.
#[derive(Default)]
struct Reopens {at:VecDeque<Instant>,barren:u32}
impl Reopens {
    const LIMIT:usize=3;
    const WINDOW:Duration=Duration::from_secs(60);
    /// `shown`: pictures since it was opened.
    fn allow(&mut self,now:Instant,shown:u64)->bool {
        while self.at.front().is_some_and(|at|now.saturating_duration_since(*at)>Self::WINDOW) {self.at.pop_front();}
        self.barren=if shown==0 {self.barren+1} else {0};
        if self.barren>=2 || self.at.len()>=Self::LIMIT {return false;}
        self.at.push_back(now);
        true
    }
}
/// Pictures after which a decoder counts as one that can decode the stream (some ten seconds).
const PROVEN:u64=600;
/// How long the host may take to turn full colour off before the format is given up instead.
const COLOUR_WAIT:Duration=Duration::from_secs(3);

#[derive(Default)]
struct State {
    queue: VecDeque<VideoFrame>,
    /// When the frames still being decoded arrived, by capture time.
    arrived: VecDeque<(u64, Instant)>,
    /// Decoded pictures not yet taken, oldest first. Two at most: a picture that arrives just after
    /// another, before the window's next frame, is shown next rather than dropped.
    images: VecDeque<Picture>,
    waiting_key: bool,
    request_key: bool,
    key_requested: Option<Instant>,
    generation: u64,
    error: Option<String>,
    hevc_failed: Option<HevcFault>,
    backend: Option<&'static str>,
    stopped: bool,
    /// Since when `BACKLOG` frames or more have been waiting.
    behind_since: Option<Instant>,
    /// The decoder is still being created (a hardware decoder takes tens of milliseconds).
    warming: bool,
    /// Since when the decoder works through the frames kept while it was created.
    catching_up: Option<Instant>,
    /// The host sends full colour (4:4:4) in frames twice as tall.
    full_colour: bool,
    /// The decoder can't do those: full colour is to be turned off.
    colour_failed: bool,
    /// Pictures taken in a row with another one still waiting.
    behind: u32,
    fps:u32,
    decoded: u64,
    /// Pictures dropped by the pacer to win back a frame of latency.
    skipped: u64,
    /// Queues thrown away since the decoder last looked.
    overflows: u32,
}
impl State {
    /// A key frame is wanted, and it is time to ask (again).
    fn take_key_request(&mut self) -> bool {
        let ask = self.request_key && self.key_requested.is_none_or(|at| at.elapsed() >= Duration::from_millis(250));
        if ask { self.request_key = false; self.key_requested = Some(Instant::now()); }
        ask
    }
}
/// Frames waiting to be decoded that count as falling behind. A repaired frame releases the
/// frames held behind it all at once, and on a long round trip that is dozens of them. Decoding
/// them takes a moment; a key frame instead costs another round trip and a softer picture. So
/// only a queue that stays this long for `BEHIND` is given up.
const BACKLOG: usize = 8;
const BEHIND: Duration = Duration::from_millis(700);
/// The most frames ever kept, about two seconds: while the decoder starts, the newest keyframe onward.
const WARMING_LIMIT: usize = 120;
/// How long the decoder may take to work through them.
const CATCH_UP: Duration = Duration::from_secs(1);
impl State {
    fn submit(&mut self, frame: VideoFrame) {
        if self.stopped {return;}
        if self.arrived.len()>=WARMING_LIMIT {self.arrived.pop_front();}
        self.arrived.push_back((frame.header.capture_us,Instant::now()));
        if self.warming {
            // Everything before the newest keyframe is useless to a decoder that has seen nothing.
            if frame.header.keyframe {
                self.queue.clear();
                self.waiting_key = false;
                self.request_key = false;
            }
            if !self.waiting_key && self.queue.len() < WARMING_LIMIT {
                self.queue.push_back(frame);
                return;
            }
            if self.waiting_key {self.request_key = true; return;}
        }
        if self.queue.len() < BACKLOG {self.catching_up=None;self.behind_since=None;}
        else if self.queue.len() >= WARMING_LIMIT
            || (self.behind_since.get_or_insert_with(Instant::now).elapsed() >= BEHIND && !self.is_catching_up()) {
            // Catching up says nothing about the decoder's speed.
            if !self.warming && !self.is_catching_up() {self.overflows += 1;}
            self.catching_up=None;self.behind_since=None;
            self.queue.clear();
            self.waiting_key = true;
            self.generation += 1;
        }
        if self.waiting_key && !frame.header.keyframe {
            self.request_key = true;
            return;
        }
        self.waiting_key = false;
        if frame.header.keyframe { self.request_key = false; }
        self.queue.push_back(frame);
    }
    /// The decoder is being created: frames are kept from the newest key frame on.
    fn opening(&mut self) {
        self.queue.clear();
        self.waiting_key=true;
        self.request_key=true;
        self.warming=true;
    }
    fn opened(&mut self) {
        self.warming=false;
        if let Some(at)=self.queue.iter().rposition(|f|f.header.keyframe) {self.queue.drain(..at);}
        self.catching_up=(!self.queue.is_empty()).then(Instant::now);
    }
    /// One that hasn't caught up after a while never will: the stream would only stay late.
    fn is_catching_up(&self)->bool {self.catching_up.is_some_and(|at|at.elapsed()<CATCH_UP)}
    /// The next picture where the window waits for vsync. On a display at the stream's own rate one
    /// pair of pictures would otherwise keep the stream a frame late for good.
    fn next_image(&mut self)->Option<Picture> {
        let mut image=self.images.pop_front()?;
        self.behind=if self.images.is_empty() {0} else {self.behind+1};
        if self.behind>=pace::BEHIND_LIMIT {
            self.behind=0;
            if let Some(newer)=self.images.pop_front() {image=newer;self.skipped+=1;}
        }
        Some(image)
    }
    /// The picture captured at `capture_us` is ready.
    fn finish(&mut self, capture_us: u64, image: &mut Picture) {
        let now=Instant::now();
        image.decoded=Some(now);
        if let Some(i)=self.arrived.iter().position(|a|a.0==capture_us) {
            if let Some((_,at))=self.arrived.drain(..=i).next_back() {crate::delay::decoded(now-at);}
        }
    }
}
pub struct Progress {
    pub request_key: bool,
    pub error: Option<String>,
    pub decoded: u64,
    pub hevc_failed: Option<HevcFault>,
    pub colour_failed: bool,
}
/// The HEVC decoder gave up: the stream is to be asked for again in H.264.
#[derive(Clone,Copy,Debug,PartialEq)]
pub enum HevcFault {
    /// It could not decode the stream. Worth remembering for this computer.
    Broken,
    /// Too slow to keep up, which another program can cause.
    Slow,
    /// It worked and then went away: the driver was updated or reset, the computer slept, or
    /// something else took the hardware.
    Lost,
}
pub struct Output {
    pub hevc_failed: Option<HevcFault>,
    /// Full colour (4:4:4) is too much for the decoder: the stream is to be asked for without it.
    pub colour_failed: bool,
    pub image: Option<Picture>,
    /// Another picture is waiting: draw again after this long (zero: at once).
    pub again: Option<Duration>,
    pub request_key: bool,
    pub error: Option<String>,
    pub backend: Option<&'static str>,
    /// Pictures the decoder has finished since it started, drawn or not.
    pub decoded: u64,
    /// Pictures the pacer skipped to stay current.
    pub skipped: u64,
}
#[derive(Clone)]
struct Submitter {state:Arc<(Mutex<State>,Condvar)>}
impl Submitter {
    fn submit(&self,frame:VideoFrame) {
        secpar_stream::timing::mark(secpar_stream::timing::Stage::Submit);
        let (lock,ready)=&*self.state;lock.lock().unwrap().submit(frame);ready.notify_one();
    }
}
#[derive(Clone,Default)]
pub struct Route(Arc<Mutex<Option<Submitter>>>);
impl Route {
    pub fn output(&self,worker:Option<&Worker>) {*self.0.lock().unwrap()=worker.map(|worker|Submitter{state:worker.state.clone()});}
    pub fn sink(&self)->Arc<dyn Fn(VideoFrame)+Send+Sync> {
        let route=self.clone();Arc::new(move|frame| {
            let target=route.0.lock().unwrap().clone();
            if let Some(target)=target {target.submit(frame);}
        })
    }
}
pub struct Worker {
    state: Arc<(Mutex<State>, Condvar)>,
    thread: Option<JoinHandle<()>>,
    /// Where the window presents without waiting for vsync: one new picture per refresh.
    pacer: Option<Mutex<pace::Pacer>>,
}
impl Worker {
    #[cfg(test)]
    pub fn new(ctx: Context, preference:Preference) -> Self {
        Self::with_frame_rate(ctx,preference,60,||Codec::H264)
    }
    /// `expect`: the format the stream will most likely come in, asked on the worker's own thread.
    /// A stream in another one only costs opening that decoder at its first frame.
    pub fn with_frame_rate(ctx:Context,preference:Preference,fps:u32,expect:impl FnOnce()->Codec+Send+'static) -> Self {
        Self::spawn(ctx,fps,preference,move||{
            let codec=expect();
            Backend::new(preference,codec).map(|b|(b,codec)).or_else(|_|Backend::new(preference,Codec::H264).map(|b|(b,Codec::H264)))
        })
    }
    #[cfg(all(test,any(target_os="linux",windows)))]
    fn spawn_h264(ctx:Context, create:impl FnOnce()->Result<Backend,()>+Send+'static) -> Self {
        Self::spawn(ctx,60,Preference::Automatic,||create().map(|b|(b,Codec::H264)))
    }
    fn spawn(ctx:Context,fps:u32,preference:Preference,create:impl FnOnce()->Result<(Backend,Codec),()>+Send+'static)->Self {
        let state = Arc::new((Mutex::new(State { waiting_key: true, warming: true, fps, ..Default::default() }), Condvar::new()));
        let pacer = pace::Pacer::new(&ctx);
        if let Some(pacer) = &pacer {
            secpar_client::connlog::note("video", "pacing", if pacer.paced_by_display() {"one picture per display refresh (display link)"} else {"one picture per refresh (timed)"}, 0);
        }
        // Paced pictures may wait a refresh, so a pair arriving meanwhile must not push one out.
        let keep: usize = if pacer.is_some() { 3 } else { 2 };
        let gate = pacer.as_ref().and_then(pace::Pacer::gate);
        let pacer = pacer.map(Mutex::new);
        let shared = state.clone();
        let thread = std::thread::spawn(move || {
            let (lock, ready) = &*shared;
            // The format the decoder is set up for.
            let (mut decoder, mut current) = match create() {
                Ok(d) => d,
                Err(_) => {
                    lock.lock().unwrap().error = Some("H.264 decoder could not start".into());
                    ctx.request_repaint();
                    return;
                }
            };
            attach(&mut decoder, current, &shared, &ctx, &gate, keep);
            // Start from the newest keyframe that arrived while the decoder was being made.
            lock.lock().unwrap().opened();
            let mut missing_output = 0;
            let mut budget=DecodeBudget::new(fps);
            let mut slow_fallback=false;
            // Consecutive hardware failures on bad data; a lone glitch only costs a keyframe.
            let mut bad_run=0u32;
            let mut pressure_attempts:VecDeque<Instant>=VecDeque::new();
            // Until the decoder produced a picture it can only start on parameter sets.
            let mut started=false;
            let mut given_up=false;
            #[cfg(target_os="macos")]
            let mut raised=false;
            let mut reopens=Reopens::default();
            let mut come_back=faults::ComeBack::default();
            // Pictures decoded when the decoder was opened, and when its format began.
            let (mut decoded_at_open,mut decoded_at_start)=(0u64,0u64);
            // Full colour was given up, and when: frames are thrown away until the host has turned it off.
            let mut colour_off:Option<Instant>=None;
            let mut colour_tried=false;
            let mut colour_slow=false;
            // What came meanwhile, from the newest key frame on: it may be the first in normal colour.
            let mut colour_held:VecDeque<VideoFrame>=VecDeque::new();
            loop {
                // Ahead of ordinary work while the hardware does the decoding. The software decoder
                // would take the processor from the window.
                #[cfg(target_os="macos")]
                if raised!=decoder.is_hardware() {
                    raised=!raised;
                    if raised {secpar_client::priority::raise();} else {secpar_client::priority::lower();}
                }
                let (frame, fault, generation, rate, wipes) = {
                    let state = lock.lock().unwrap();
                    let mut state = ready.wait_while(state, |s| {
                        s.queue.is_empty() && !s.stopped && decoder.async_fault().is_none()
                    }).unwrap();
                    if state.stopped { break; }
                    let fault = decoder.async_fault();
                    // The kept frames come all at once: more than the decoder takes in one go.
                    if fault.is_none() && state.is_catching_up() && decoder.busy() {
                        drop(state);std::thread::sleep(Duration::from_millis(2));continue;
                    }
                    decoder.catching_up(state.is_catching_up());
                    let frame = if fault.is_none() { state.queue.pop_front() } else { None };
                    (frame, fault, state.generation, state.fps, std::mem::take(&mut state.overflows))
                };
                if decoder.take_progress() {bad_run=0;}
                #[cfg(target_os="linux")]
                if fault==Some(AsyncFault::Copies) {
                    let reopened=decoder.reopen_copying(current).is_ok();
                    if reopened {
                        attach(&mut decoder,current,&shared,&ctx,&gate,keep);
                    } else if current==Codec::Hevc {
                        given_up=true;
                        if let Ok(idle)=Backend::new(Preference::Software,Codec::H264) {decoder=idle;}
                    } else {
                        lock.lock().unwrap().error=Some("H.264 decoder could not start".into());
                        ctx.request_repaint();break;
                    }
                    let mut state=lock.lock().unwrap();
                    state.queue.clear();
                    state.waiting_key=true;
                    if reopened {state.request_key=true;} else {state.hevc_failed=Some(HevcFault::Broken);}
                    state.generation+=1;
                    drop(state);
                    ctx.request_repaint();
                    continue;
                }
                let codec = frame.as_ref().map_or(current, |f| f.header.codec);
                // HEVC failed: what still arrives of it is thrown away until H.264 comes.
                if given_up && codec==Codec::Hevc {continue;}
                given_up=false;
                if frame.is_some() {
                    let was_off=colour_off.is_some();
                    let mut state=lock.lock().unwrap();
                    if colour_off.is_some_and(|at|state.full_colour && at.elapsed()<COLOUR_WAIT) {
                        drop(state);
                        hold_from_key(&mut colour_held,frame);continue;
                    }
                    // Turned on again by hand, it gets another try.
                    if !state.full_colour {colour_tried=false;}
                    if colour_off.take().is_some() && !state.full_colour && !colour_held.is_empty() {
                        hold_from_key(&mut colour_held,frame);
                        for f in colour_held.drain(..).rev() {state.queue.push_front(f);}
                        state.catching_up=Some(Instant::now());continue;
                    }
                    colour_held.clear();
                    if was_off && frame.as_ref().is_some_and(|f|!f.header.keyframe) {
                        state.queue.clear();state.waiting_key=true;state.request_key=true;continue;
                    }
                }
                if codec!=current {
                    // Frames arriving meanwhile wait, as at the start.
                    lock.lock().unwrap().warming=true;
                    match Backend::new(preference,codec) {
                        Ok(fresh)=>{decoder=fresh;current=codec;attach(&mut decoder,codec,&shared,&ctx,&gate,keep);},
                        Err(_) if codec==Codec::Hevc=>{
                            given_up=true;
                            let mut state=lock.lock().unwrap();
                            state.warming=false;state.queue.clear();state.waiting_key=true;
                            // With the software decoder picked, H.264 has been asked for already.
                            // A decoder that passed its check is only away for now.
                            state.hevc_failed=preference.wants_hardware().then_some(if hevc_available()==Some(true) {HevcFault::Lost} else {HevcFault::Broken});
                            drop(state);ctx.request_repaint();continue;
                        }
                        Err(_)=>{lock.lock().unwrap().error=Some("This computer can't decode that video format".into());ctx.request_repaint();break;}
                    }
                    {
                        let mut state=lock.lock().unwrap();
                        state.opened();
                        decoded_at_open=state.decoded;decoded_at_start=state.decoded;
                    }
                    started=false;slow_fallback=false;bad_run=0;missing_output=0;
                    budget=DecodeBudget::new(rate);pressure_attempts.clear();reopens=Reopens::default();
                    come_back=faults::ComeBack::default();
                }
                if !decoder.is_hardware() && frame.is_some() {
                    match come_back.step(Instant::now(),frame.as_ref().is_some_and(|f|f.header.keyframe)) {
                        faults::Step::Wait=>{}
                        faults::Step::Probe=>{
                            let (tell,answer)=std::sync::mpsc::channel();
                            std::thread::spawn(move ||{let _=tell.send(Backend::new(preference,Codec::H264).is_ok_and(|b|b.is_hardware()));});
                            come_back.probing(answer);
                        }
                        faults::Step::AskKey=>{lock.lock().unwrap().request_key=true;ctx.request_repaint();}
                        faults::Step::Switch=>match Backend::new(preference,Codec::H264) {
                            Ok(fresh) if fresh.is_hardware()=>{
                                decoder=fresh;attach(&mut decoder,current,&shared,&ctx,&gate,keep);
                                eprintln!("video_decoder back on the graphics card");
                                secpar_client::connlog::note("video","decoder","back on the graphics card",0);
                                decoded_at_open=lock.lock().unwrap().decoded;
                                started=false;slow_fallback=false;bad_run=0;missing_output=0;
                                budget=DecodeBudget::new(rate);pressure_attempts.clear();reopens=Reopens::default();
                            }
                            _=>come_back.fell(Instant::now(),true),
                        }
                    }
                }
                // Decoded to keep the decoder's pictures current, but not shown: still broken
                // from a lost frame (the last good picture stays up until it heals).
                let conceal = frame.as_ref().is_some_and(|f| f.conceal);
                let capture_us = frame.as_ref().map_or(0, |f| f.header.capture_us);
                let mut decoded = if let Some(fault) = fault {
                    slow_fallback = fault == AsyncFault::Slow;
                    Err(DecodeError::Device)
                } else {
                    let Some(frame) = frame else { continue };
                    budget.set_rate(rate);
                    let began = Instant::now();
                    let timing = secpar_stream::timing::begin();
                    let mut result = if !cfg!(target_os="linux") && decoder.is_hardware() && !started && !nal::has_parameter_sets(codec,&frame.data) {
                        Err(DecodeError::Invalid)
                    } else {
                        decoder.decode(&frame.data,codec,frame.header.capture_us,rate,generation,conceal)
                    };
                    secpar_stream::timing::elapsed(secpar_stream::timing::Stage::Decode,timing);
                    if !cfg!(target_os="linux") && decoder.is_hardware() && budget.exceeded(began.elapsed(),wipes) {
                        slow_fallback = true;
                        result = Err(DecodeError::Device);
                    }
                    result
                };
                if matches!(decoded,Ok(Some(_))) {secpar_stream::timing::mark(secpar_stream::timing::Stage::Decoded);}
                // Not shown while a refresh heals the loss, so nothing is wrong. Otherwise a key frame.
                let healing=conceal && matches!(decoded,Err(DecodeError::Missing));
                if healing {decoded=Ok(None);} else if matches!(decoded,Err(DecodeError::Missing)) {decoded=Err(DecodeError::Invalid);}
                let empty=!decoder.overlapping() && decoder.is_hardware() && matches!(decoded,Ok(None));
                if faults::gone_quiet(&mut missing_output,empty,healing) {decoded=Err(DecodeError::Invalid);}
                if matches!(decoded,Ok(Some(_))) {started=true;bad_run=0;}
                if !colour_slow && started && decoder.on_processor() {
                    let mut state=lock.lock().unwrap();
                    // Full colour doubles the height, which an old media engine may refuse. Once a
                    // stream: turned on again, it stays.
                    if state.full_colour {
                        colour_slow=true;state.colour_failed=true;
                        secpar_client::connlog::note("video","decoder","full colour is decoded on the processor, turned off",0);
                    }
                }
                let image = match decoded {
                    Ok(Some(image)) => Some(image),
                    Ok(None) => None,
                    Err(DecodeError::Dimensions) => {
                        lock.lock().unwrap().error=Some("Video dimensions exceed the decoder limit".into());
                        ctx.request_repaint();break;
                    }
                    Err(DecodeError::Device) if !decoder.is_hardware() => {
                        lock.lock().unwrap().error=Some("This computer can't decode that video format".into());
                        ctx.request_repaint();break;
                    }
                    Err(error) => {
                        started=false;
                        // A full queue while the GPU decoder starts up asks for a key frame but
                        // never counts toward giving up on it.
                        let warming=error==DecodeError::Backpressure && decoder.warming();
                        if matches!(error,DecodeError::Invalid|DecodeError::Backpressure|DecodeError::Busy) && !warming {bad_run+=1;}
                        let pressure_failed=if error==DecodeError::Backpressure && !warming {
                            let now=Instant::now();
                            while pressure_attempts.front().is_some_and(|at|now.duration_since(*at)>Duration::from_secs(5)) {pressure_attempts.pop_front();}
                            pressure_attempts.push_back(now);
                            pressure_attempts.len()>=3
                        } else {false};
                        let reset_failed=error==DecodeError::Backpressure && !warming && bad_run<3 && !pressure_failed && decoder.reset_hardware().is_err();
                        // Backpressure can recover on a keyframe. Repeated recovery without
                        // decoded output, a failed reset, or a device fault falls back.
                        if decoder.is_hardware() && (error==DecodeError::Device || bad_run>=3 || pressure_failed || reset_failed || (cfg!(target_os="linux") && error!=DecodeError::Backpressure)) {
                            bad_run=0;pressure_attempts.clear();missing_output=0;
                            let gone=decoder.gone();
                            let (again,colour,worked)={
                                let mut state=lock.lock().unwrap();
                                // One that stalled from its start has been reset three times already.
                                let dead=error==DecodeError::Backpressure && state.decoded==decoded_at_open;
                                let again=!slow_fallback && !dead && reopens.allow(Instant::now(),state.decoded-decoded_at_open);
                                let colour=!again && state.full_colour && !colour_tried;
                                if again || colour {state.opening();}
                                (again,colour,state.decoded-decoded_at_start>=PROVEN)
                            };
                            let mut lost=gone || worked;
                            if again || colour {
                                eprintln!("video_decoder reopen reason={error:?} full_colour_off={colour}");
                                secpar_client::connlog::note("video","decoder",if colour {"failed, asking for the stream without full colour"} else {"failed, opened again"},0);
                                let reopened=decoder.reopen(current,|wait| {
                                    let state=lock.lock().unwrap();
                                    ready.wait_timeout_while(state,wait,|s|!s.stopped).unwrap().0.stopped
                                });
                                if reopened {attach(&mut decoder,current,&shared,&ctx,&gate,keep);}
                                let mut state=lock.lock().unwrap();
                                state.opened();
                                if reopened {
                                    decoded_at_open=state.decoded;
                                    budget=DecodeBudget::new(rate);slow_fallback=false;
                                    if colour {
                                        state.colour_failed=true;colour_tried=true;colour_off=Some(Instant::now());
                                        reopens=Reopens::default();
                                    }
                                    drop(state);ctx.request_repaint();continue;
                                }
                                if state.stopped {break;}
                                lost=true;
                            }
                            eprintln!("video_decoder fallback={} reason={error:?} lost={lost}",if current==Codec::Hevc {"h264"} else {"software"});
                            if current==Codec::Hevc {
                                // No software decoder for it: the stream comes back in H.264. The
                                // failed decoder goes now, or its fault would come up again and again.
                                given_up=true;
                                if let Ok(idle)=Backend::new(Preference::Software,Codec::H264) {decoder=idle;}
                                let mut state=lock.lock().unwrap();
                                state.queue.clear();state.waiting_key=true;
                                state.hevc_failed=Some(faults::hevc_fault(slow_fallback,lost || error==DecodeError::Busy));
                                drop(state);ctx.request_repaint();continue;
                            }
                            match Backend::new(Preference::Software,Codec::H264) {
                                Ok(software)=>{decoder=software;come_back.fell(Instant::now(),lost && !slow_fallback);}
                                Err(_)=> {lock.lock().unwrap().error=Some("H.264 decoder could not start".into());ctx.request_repaint();break;}
                            }
                        }
                        if error==DecodeError::Backpressure && decoder.is_hardware() {eprintln!("video_decoder recovery=keyframe reason={error:?} attempts={bad_run}");}
                        let mut state = lock.lock().unwrap();
                        state.queue.clear();
                        state.waiting_key = true;
                        state.request_key = true;
                        None
                    }
                };
                let mut queued = false;
                let mut state = lock.lock().unwrap();
                if generation == state.generation && !state.stopped {
                    if let Some(mut image) = image.filter(|_| !conceal) { queued = true; state.finish(capture_us,&mut image); let on_gpu=image.gpu.is_some(); state.images.push_back(image); if state.images.len()>keep {state.images.pop_front(); state.skipped += 1;} state.decoded += 1;
                        state.backend=Some(if slow_fallback {"H.264 · software (hardware too slow)"} else if on_gpu {decoder.gpu_label(codec)} else {decoder.label(codec)}); }
                }
                drop(state);
                // A picture that has to wait for the next refresh is drawn by that refresh.
                let wait = queued && gate.as_ref().is_some_and(|gate| !gate.arrived(pace::nanos(Instant::now())));
                if !wait { crate::present::draw_once(&ctx); }
            }
        });
        Self { state, thread: Some(thread), pacer }
    }
    pub fn submit(&self, frame: VideoFrame) {Submitter{state:self.state.clone()}.submit(frame);}
    pub fn set_frame_rate(&self,fps:u32) {self.state.0.lock().unwrap().fps=fps;}
    /// Whether the host sends full colour (4:4:4) now.
    pub fn set_full_colour(&self,on:bool) {self.state.0.lock().unwrap().full_colour=on;}
    /// How a stream nobody sees yet is doing. Its newest pictures stay queued for the window.
    pub fn progress(&self) -> Progress {
        let mut state = self.state.0.lock().unwrap();
        Progress { request_key: state.take_key_request(), error: state.error.take(), decoded: state.decoded, hevc_failed: state.hevc_failed.take(), colour_failed: std::mem::take(&mut state.colour_failed) }
    }
    /// What the pacing did since the last call, for the log (macOS).
    pub fn pacing(&self) -> Option<String> { self.pacer.as_ref()?.lock().unwrap().report() }
    pub fn output(&self) -> Output {
        let mut state = self.state.0.lock().unwrap();
        let request_key = state.take_key_request();
        let (image, again) = match &self.pacer {
            None => { let image = state.next_image(); (image, (!state.images.is_empty()).then_some(Duration::ZERO)) }
            Some(pacer) => match pacer.lock().unwrap().release(state.images.len(), state.fps) {
                pace::Release::Now { skip, again } => {
                    for _ in 0..skip { if state.images.len() > 1 { state.images.pop_front(); state.skipped += 1; } }
                    (state.images.pop_front(), again)
                }
                pace::Release::Later(wait) => (None, wait),
            },
        };
        Output { image, again, request_key, hevc_failed: state.hevc_failed.take(), colour_failed: std::mem::take(&mut state.colour_failed), error: state.error.take(), backend:state.backend.take(), decoded: state.decoded, skipped: state.skipped }
    }
}
/// Adds `frame` to `held`, which starts at the newest key frame. Without one nothing is held.
fn hold_from_key(held:&mut VecDeque<VideoFrame>,frame:Option<VideoFrame>) {
    let Some(frame)=frame else {return};
    if frame.header.keyframe || held.len()>=WARMING_LIMIT {held.clear();}
    if frame.header.keyframe || !held.is_empty() {held.push_back(frame);}
}
/// Linux decodes on its pipeline's own threads: pictures go to the window from there.
/// `keep`: how many wait there at most.
fn attach(decoder:&mut Backend,codec:Codec,shared:&Arc<(Mutex<State>,Condvar)>,ctx:&Context,gate:&Option<Arc<pace::Gate>>,keep:usize) {
    #[cfg(target_os="linux")]
    {
        let (label,gpu_label)=(decoder.label(codec),decoder.gpu_label(codec));
        if let Backend::Hardware(hardware)=decoder {
            let (output,wake,worker)=(shared.clone(),ctx.clone(),shared.clone());
            hardware.enable_async_output(move |generation,capture_us,mut image| {
                let mut state=output.0.lock().unwrap();
                if !state.stopped && state.generation==generation {
                    state.finish(capture_us,&mut image);
                    state.backend=Some(if image.gpu.is_some() {gpu_label} else {label});
                    state.images.push_back(image);
                    if state.images.len()>keep {state.images.pop_front();state.skipped+=1;}
                    state.decoded+=1;
                    secpar_stream::timing::mark(secpar_stream::timing::Stage::Decoded);
                    drop(state);
                    crate::present::draw_once(&wake);
                }
            }, move || {
                let _state = worker.0.lock().unwrap();
                worker.1.notify_one();
            });
        }
    }
    #[cfg(target_os="macos")]
    {
        // The decoder's name is known already: a picture decoded by itself always comes first.
        let _=codec;
        if let Backend::Hardware(hardware)=decoder {
            let (output,wake,gate)=(shared.clone(),ctx.clone(),gate.clone());
            hardware.show_with(move |job,mut image| {
                let mut state=output.0.lock().unwrap();
                if state.stopped || state.generation!=job.generation {return;}
                state.finish(job.capture_us,&mut image);
                state.images.push_back(image);
                if state.images.len()>keep {state.images.pop_front();state.skipped+=1;}
                state.decoded+=1;
                secpar_stream::timing::mark(secpar_stream::timing::Stage::Decoded);
                drop(state);
                if !gate.as_ref().is_some_and(|gate|!gate.arrived(pace::nanos(Instant::now()))) {crate::present::draw_once(&wake);}
            });
        }
    }
    let _=gate;
    #[cfg(not(any(target_os="linux",target_os="macos")))]
    let _=(decoder,codec,shared,ctx,keep);
}
impl Drop for Worker {
    fn drop(&mut self) {
        let (lock, ready) = &*self.state;
        lock.lock().unwrap().stopped = true;
        ready.notify_one();
        if let Some(thread) = self.thread.take() { let _ = thread.join(); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use secpar_stream::frame::{Codec, FrameHeader};
    #[test]
    fn decoder_route_runs_without_ui_polling_and_keeps_sessions_separate() {
        use openh264::{encoder::Encoder,formats::{RgbSliceU8,YUVBuffer}};
        let rgb:Vec<u8>=(0..128*128).flat_map(|_|[40,200,20]).collect();
        let yuv=YUVBuffer::from_rgb_source(RgbSliceU8::new(&rgb,(128,128)));
        let bytes=Encoder::new().unwrap().encode(&yuv).unwrap().to_vec();
        let make_frame=|id|VideoFrame{id,header:FrameHeader{refresh: false, back: 0, len:bytes.len() as u32,capture_us:0,keyframe:true,codec:Codec::H264},data:bytes.clone(),conceal:false};
        let read=|worker:&Worker| {
            let deadline=Instant::now()+Duration::from_secs(2);
            loop {if let Some(image)=worker.output().image {break image;}
                assert!(Instant::now()<deadline,"The sink did not deliver to the real decoder");std::thread::sleep(Duration::from_millis(2));}
        };
        let first=Worker::new(Context::default(),Preference::Software);
        let first_route=Route::default();first_route.output(Some(&first));let old_sink=first_route.sink();
        old_sink(make_frame(1));
        assert_eq!(read(&first).size,[128,128]);
        let second=Worker::new(Context::default(),Preference::Software);
        let second_route=Route::default();second_route.output(Some(&second));
        first_route.output(None);old_sink(make_frame(2));
        std::thread::sleep(Duration::from_millis(20));
        assert!(second.output().image.is_none(),"An old session fed the new connection");
        let sink=second_route.sink();sink(make_frame(3));
        assert_eq!(read(&second).size,[128,128]);
        drop(second);sink(make_frame(4)); // A stale callback must not keep the worker thread alive.
    }
    #[test]
    fn rate_negotiation_changes_the_budget_without_preserving_an_old_slow_run() {
        let mut budget=DecodeBudget::new(60);
        for _ in 0..200 {assert!(!budget.exceeded(Duration::from_millis(5),0));}
        for _ in 0..100 {budget.exceeded(Duration::from_millis(35),0);}
        budget.set_rate(30);
        for _ in 0..59 {assert!(!budget.exceeded(Duration::from_millis(35),0),"35 ms fits 30 fps");}
        budget.set_rate(60);
        for _ in 0..119 {assert!(!budget.exceeded(Duration::from_millis(35),0),"a new rate starts a new window");}
        assert!(budget.exceeded(Duration::from_millis(35),0));
    }
    #[test]
    fn hardware_budget_rides_out_a_slow_start_but_rejects_sustained_slow_decode() {
        let mut budget=DecodeBudget::new(60);
        // The first second, and then short slow spells, never switch the decoder.
        for _ in 0..60 {assert!(!budget.exceeded(Duration::from_millis(100),0));}
        for i in 0..600 {assert!(!budget.exceeded(Duration::from_millis(if i%4==0 {100} else {5}),0));}
        let mut slow=DecodeBudget::new(60);
        let switched=(0..400).position(|_|slow.exceeded(Duration::from_millis(40),0));
        assert_eq!(switched,Some(60+119),"two seconds of slow decoding after the first");
    }
    #[test]
    fn a_decoder_that_keeps_wiping_the_queue_is_too_slow_after_its_first_second() {
        let mut budget=DecodeBudget::new(60);
        // Wipes while it warms up say nothing.
        for _ in 0..60 {assert!(!budget.exceeded(Duration::from_millis(20),1));}
        for _ in 0..400 {assert!(!budget.exceeded(Duration::from_millis(20),0));}
        assert_eq!([1,1,1].map(|n|budget.exceeded(Duration::from_millis(20),n)),[false,false,true]);
        let mut fast=DecodeBudget::new(60);
        for _ in 0..1000 {assert!(!fast.exceeded(Duration::from_millis(5),1),"network bursts");}
    }
    #[test]
    fn only_a_running_decoder_counts_overflows() {
        let mut state=State {warming:true,..Default::default()};
        for id in 0..400 {state.submit(frame(id,id==0));}
        assert_eq!(state.overflows,0);
        let mut state=State::default();
        for id in 0..=BACKLOG as u32 {state.submit(frame(id,id==0));}
        assert_eq!(state.overflows,0,"a burst");
        state.behind_since=Instant::now().checked_sub(BEHIND);
        state.submit(frame(BACKLOG as u32+1,false));
        assert_eq!(state.overflows,1);
    }
    fn frame(id:u32,key:bool) -> VideoFrame {
        VideoFrame { id, header:FrameHeader {refresh: false, back: 0, len:1,capture_us:0,keyframe:key,codec:Codec::H264},data:vec![0],conceal:false }
    }
    #[test]
    fn overflow_discards_dependent_frames_and_waits_for_a_keyframe() {
        let mut state = State::default();
        let n = BACKLOG as u32;
        for id in 0..=n { state.submit(frame(id,id==0)); }
        assert_eq!(state.queue.len(),BACKLOG+1,"only just behind");
        state.behind_since=Instant::now().checked_sub(BEHIND);
        state.submit(frame(n,false));
        assert!(state.queue.is_empty());
        assert!(state.request_key);
        state.submit(frame(4,false));
        assert!(state.queue.is_empty());
        state.submit(frame(5,true));
        state.submit(frame(6,false));
        assert_eq!(state.queue.iter().map(|f|f.id).collect::<Vec<_>>(),[5,6]);
        assert_eq!(state.generation,1);
    }
    #[test]
    fn a_repaired_run_of_frames_is_decoded_instead_of_thrown_away() {
        // 60 fps held for a second behind one lost frame, then released at once.
        let mut state = State::default();
        for id in 0..60 { state.submit(frame(id,id==0)); }
        assert_eq!(state.queue.len(),60);
        assert!(!state.request_key && !state.waiting_key);
        // The decoder catches up: a later run starts a new count.
        state.behind_since=Instant::now().checked_sub(BEHIND);
        state.queue.drain(..58);
        for id in 60..120 { state.submit(frame(id,false)); }
        assert_eq!(state.queue.len(),62);
        assert_eq!(state.generation,0);
        // A decoder that takes nothing is still given up on.
        for id in 120..400 { state.submit(frame(id,false)); }
        assert!(state.queue.is_empty() && state.request_key);
    }
    #[test]
    fn frames_arriving_while_the_decoder_starts_are_kept_from_the_newest_keyframe() {
        let mut state = State { waiting_key: true, warming: true, ..Default::default() };
        state.submit(frame(0,false));
        assert!(state.queue.is_empty() && state.request_key, "a delta frame cannot start decoding");
        for id in 1..30 { state.submit(frame(id,id==1||id==20)); }
        assert_eq!(state.queue.front().map(|f|f.id),Some(20));
        assert_eq!(state.queue.len(),10);
        assert!(!state.request_key);
        // Far more than the warm-up window falls back to the normal overflow rule.
        for id in 30..400 { state.submit(frame(id,false)); }
        assert!(state.queue.len()<=WARMING_LIMIT);
        assert!(state.waiting_key && state.request_key);
    }
    #[test]
    fn frames_kept_while_the_decoder_opened_are_not_thrown_away_when_it_is_ready() {
        let mut state = State { waiting_key: true, warming: true, ..Default::default() };
        for id in 1..30 { state.submit(frame(id,id==1)); }
        state.opened();
        // The next one arrives before the decoder is through them.
        state.submit(frame(30,false));
        assert_eq!(state.queue.len(),30);
        assert!(!state.waiting_key && !state.request_key);
        // Once caught up, a backlog that stays is given up.
        state.queue.clear();
        for id in 31..31+BACKLOG as u32+1 { state.submit(frame(id,false)); }
        state.behind_since=Instant::now().checked_sub(BEHIND);
        state.submit(frame(60,false));
        assert!(state.queue.is_empty() && state.waiting_key && state.request_key);
    }
    #[test]
    fn a_failing_decoder_is_opened_again_but_not_for_ever() {
        let start=Instant::now();let at=|s|start+Duration::from_secs(s);
        let mut reopens=Reopens::default();
        for s in [0,10,20] {assert!(reopens.allow(at(s),100));}
        assert!(!reopens.allow(at(30),100),"four times in a minute");
        assert!(reopens.allow(at(90),100));
        // One that shows nothing is tried once more only.
        let mut reopens=Reopens::default();
        assert!(reopens.allow(at(0),0));
        assert!(!reopens.allow(at(1),0));
    }
    #[test]
    fn a_failed_hardware_check_is_made_again_later() {
        let start=Instant::now();let at=|s|start+Duration::from_secs(s);
        let check=Check::new();
        assert_eq!(check.last(),None);
        assert_eq!(check.get(at(0),||None),None);
        assert_eq!(check.last(),Some(None));
        assert_eq!(check.get(at(30),||unreachable!()),None);
        assert_eq!(check.get(at(61),||Some("gpu")),Some("gpu"));
        assert_eq!(check.get(at(600),||unreachable!()),Some("gpu"));
        let check=Check::new();
        for s in [0,100,200] {check.get(at(s),||None);}
        assert_eq!(check.get(at(300),||unreachable!()),None,"it really isn't there");
    }
    #[test]
    fn a_pair_of_pictures_does_not_leave_the_stream_a_frame_late_where_vsync_paces() {
        let picture=||Picture::from_nv12([2,2],(&[16;4],2),(&[128;2],2)).unwrap();
        let mut state=State::default();
        state.images.push_back(picture());
        // The display takes one a refresh, and one arrives a refresh.
        for _ in 0..pace::BEHIND_LIMIT {state.images.push_back(picture());assert!(state.next_image().is_some());}
        assert_eq!((state.images.len(),state.skipped),(0,1));
        for _ in 0..20 {state.images.push_back(picture());assert!(state.next_image().is_some());assert!(state.images.is_empty());}
        assert_eq!(state.skipped,1);
    }
    #[test]
    fn a_decoder_that_does_not_catch_up_starts_afresh() {
        let mut state = State { waiting_key: true, warming: true, ..Default::default() };
        for id in 1..30 { state.submit(frame(id,id==1)); }
        state.opened();
        state.behind_since=Instant::now().checked_sub(BEHIND);
        state.submit(frame(30,false));
        assert_eq!(state.queue.len(),30,"still within its second");
        state.catching_up=Instant::now().checked_sub(CATCH_UP);
        state.submit(frame(31,false));
        assert!(state.queue.is_empty() && state.waiting_key && state.request_key);
    }
    #[test]
    fn the_first_key_frame_in_normal_colour_is_held() {
        let mut held=VecDeque::new();
        for (id,key) in [(1,false),(2,true),(3,false),(4,true),(5,false)] {hold_from_key(&mut held,Some(frame(id,key)));}
        assert_eq!(held.iter().map(|f|f.id).collect::<Vec<_>>(),[4,5]);
    }
    #[test]
    fn worker_decodes_real_video_and_stops_while_idle() {
        use openh264::{encoder::Encoder, formats::{RgbSliceU8,YUVBuffer}};
        let rgb:Vec<u8> = (0..128*128).flat_map(|_|[40,200,20]).collect();
        let yuv = YUVBuffer::from_rgb_source(RgbSliceU8::new(&rgb,(128,128)));
        let packet = Encoder::new().unwrap().encode(&yuv).unwrap().to_vec();
        let mut input = frame(0,true); input.header.len=packet.len() as u32; input.data=packet;
        let worker = Worker::new(Context::default(),Preference::Software);
        worker.submit(input);
        let until=Instant::now()+Duration::from_secs(3);
        let image=loop {
            let output=worker.output(); assert!(output.error.is_none(),"{:?}",output.error);
            if let Some(image)=output.image { break image; }
            assert!(Instant::now()<until,"Worker did not publish decoded video");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(image.size,[128,128]);
        let pixel=image.rgb_at(0,0,crate::picture::Matrix::Bt601);
        for (expected,actual) in [40i16,200,20].into_iter().zip(pixel) {
            assert!((expected-actual as i16).abs()<16);
        }
        let start=Instant::now(); drop(worker);
        assert!(start.elapsed()<Duration::from_secs(1),"Idle decoder failed to stop");
    }
    #[test]
    fn hevc_is_asked_for_only_where_it_works_and_h264_always() {
        use CodecChoice::*;
        let both=["hevc","h264"].map(String::from).to_vec();let h264=vec!["h264".to_string()];
        let offer=|c:CodecChoice,p,refused,works:bool|c.offer_if(p,refused,||works);
        assert_eq!(offer(Automatic,Preference::Automatic,false,true),both);
        assert_eq!(offer(Automatic,Preference::Automatic,false,false),h264);
        assert_eq!(offer(Automatic,Preference::Automatic,true,true),h264,"it failed here before");
        assert_eq!(offer(Hevc,Preference::Automatic,true,true),both,"picked by hand: another try");
        assert_eq!(offer(Hevc,Preference::Automatic,false,false),h264);
        assert_eq!(offer(Hevc,Preference::Software,false,true),h264,"the software decoder is H.264 only");
        // No decoder is opened to find out what nobody asked for.
        assert_eq!(H264.offer_if(Preference::Automatic,false,||unreachable!()),h264);
        assert_eq!((expected(&both),expected(&h264)),(Codec::Hevc,Codec::H264));
        assert_eq!(CodecChoice::usable(Preference::Software),[Automatic,H264]);
    }
    /// Stands in for the GPU's HEVC decoder on Linux (`linux::hevc_factory`).
    #[cfg(target_os="linux")]
    pub(super) static HEVC_FACTORY:std::sync::OnceLock<&'static str>=std::sync::OnceLock::new();
    #[cfg(target_os="linux")]
    fn software_hevc()->bool {
        gstreamer::init().unwrap();
        let found=["libde265dec","avdec_h265"].into_iter().find(|f|gstreamer::ElementFactory::find(f).is_some());
        if let Some(f)=found {let _=HEVC_FACTORY.set(f);} else {eprintln!("no software HEVC decoder here, skipping");}
        found.is_some()
    }
    #[cfg(target_os="linux")]
    #[test]
    fn the_test_picture_must_come_out_right() {
        if !software_hevc() {return}
        let open=||Backend::hardware(Codec::Hevc).unwrap();
        assert!(shows(open(),TEST_PICTURE,[320,256],&TEST_COLOURS));
        let mut wrong=TEST_COLOURS;wrong[0].2=TEST_COLOURS[1].2;
        assert!(!shows(open(),TEST_PICTURE,[320,256],&wrong),"right size, wrong colours");
        assert!(!shows(open(),&TEST_PICTURE[..120],[320,256],&TEST_COLOURS));
        assert!(hevc() && hevc_available()==Some(true));
    }
    /// Submits key frames of `data` until the worker shows one or gives HEVC up.
    #[cfg(target_os="linux")]
    #[track_caller]
    fn until_shown(worker:&Worker,codec:Codec,data:&[u8],id:&mut u32)->Result<(Picture,&'static str),HevcFault> {
        let until=Instant::now()+Duration::from_secs(8);let mut next=Instant::now();
        loop {
            if Instant::now()>=next {
                let mut f=frame(*id,true);f.header.codec=codec;f.header.capture_us=*id as u64*16_667;f.header.len=data.len() as u32;f.data=data.to_vec();
                worker.submit(f);*id+=1;next=Instant::now()+Duration::from_millis(100);
            }
            let output=worker.output();assert!(output.error.is_none(),"{:?}",output.error);
            if let Some(fault)=output.hevc_failed {return Err(fault);}
            if let (Some(image),Some(label))=(output.image,output.backend) {
                if label.starts_with(if codec==Codec::Hevc {"HEVC"} else {"H.264"}) {return Ok((image,label));}
            }
            assert!(Instant::now()<until,"no {codec:?} picture");std::thread::sleep(Duration::from_millis(5));
        }
    }
    #[cfg(target_os="linux")]
    #[test]
    fn a_stream_changes_format_and_comes_back_in_h264_when_hevc_breaks() {
        use openh264::{encoder::Encoder,formats::{RgbSliceU8,YUVBuffer}};
        if !software_hevc() {return}
        let rgb:Vec<u8>=(0..128*128).flat_map(|_|[40,200,20]).collect();
        let h264=Encoder::new().unwrap().encode(&YUVBuffer::from_rgb_source(RgbSliceU8::new(&rgb,(128,128)))).unwrap().to_vec();
        let mut id=0;
        let worker=Worker::with_frame_rate(Context::default(),Preference::Automatic,60,||Codec::Hevc);
        assert_eq!(until_shown(&worker,Codec::Hevc,TEST_PICTURE,&mut id).unwrap().0.size,[320,256]);
        // The host picked H.264 after all, then HEVC again.
        assert_eq!(until_shown(&worker,Codec::H264,&h264,&mut id).unwrap().0.size,[128,128]);
        assert_eq!(until_shown(&worker,Codec::Hevc,TEST_PICTURE,&mut id).unwrap().0.size,[320,256]);
        // A decoder that breaks says so once and shows the H.264 that follows.
        let worker=Worker::spawn(Context::default(),60,Preference::Automatic,||linux::Hardware::open_for(Codec::Hevc,&format!("{} ! identity error-after=1",HEVC_FACTORY.get().unwrap())).map(|h|(Backend::Hardware(h),Codec::Hevc)));
        assert_eq!(until_shown(&worker,Codec::Hevc,TEST_PICTURE,&mut id).err(),Some(HevcFault::Broken));
        assert_eq!(until_shown(&worker,Codec::H264,&h264,&mut id).unwrap().0.size,[128,128]);
        // One that fails after working is opened again, and HEVC stays.
        let worker=Worker::spawn(Context::default(),60,Preference::Automatic,||linux::Hardware::open_for(Codec::Hevc,&format!("{} ! identity error-after=4",HEVC_FACTORY.get().unwrap())).map(|h|(Backend::Hardware(h),Codec::Hevc)));
        for _ in 0..6 {assert_eq!(until_shown(&worker,Codec::Hevc,TEST_PICTURE,&mut id).unwrap().0.size,[320,256]);}
        // Full colour the decoder can't take: that goes, not the format.
        let worker=Worker::spawn(Context::default(),60,Preference::Automatic,||linux::Hardware::open_for(Codec::Hevc,&format!("{} ! identity error-after=1",HEVC_FACTORY.get().unwrap())).map(|h|(Backend::Hardware(h),Codec::Hevc)));
        worker.set_full_colour(true);
        let until=Instant::now()+Duration::from_secs(8);
        loop {
            let mut f=frame(id,true);f.header.codec=Codec::Hevc;f.header.capture_us=id as u64*16_667;f.data=TEST_PICTURE.to_vec();
            worker.submit(f);id+=1;std::thread::sleep(Duration::from_millis(50));
            let progress=worker.progress();
            assert_eq!(progress.hevc_failed,None);
            if progress.colour_failed {break;}
            assert!(Instant::now()<until,"full colour was not given up");
        }
        // Without it, the same trouble is the format's.
        worker.set_full_colour(false);
        assert_eq!(until_shown(&worker,Codec::Hevc,TEST_PICTURE,&mut id).err(),Some(HevcFault::Broken));
        assert_eq!(until_shown(&worker,Codec::H264,&h264,&mut id).unwrap().0.size,[128,128]);
        // Picked by hand again: it gets its chance.
        assert_eq!(until_shown(&worker,Codec::Hevc,TEST_PICTURE,&mut id).unwrap().0.size,[320,256]);
        // The software decoder has no HEVC, which is no fault of this computer's.
        let worker=Worker::with_frame_rate(Context::default(),Preference::Software,60,||Codec::H264);
        let mut f=frame(id,true);f.header.codec=Codec::Hevc;f.data=TEST_PICTURE.to_vec();worker.submit(f);
        std::thread::sleep(Duration::from_millis(200));
        let output=worker.output();assert!(output.hevc_failed.is_none() && output.error.is_none());
        assert_eq!(until_shown(&worker,Codec::H264,&h264,&mut id).unwrap().1,"H.264 · software");
    }
    #[cfg(target_os="linux")]
    #[test]
    fn a_picture_still_broken_from_a_lost_frame_is_not_shown() {
        let packet=openh264::encoder::Encoder::new().unwrap().encode(&openh264::formats::YUVBuffer::from_rgb_source(openh264::formats::RgbSliceU8::new(&[90;128*128*3],(128,128)))).unwrap().to_vec();
        let worker=Worker::spawn_h264(Context::default(),||linux::Hardware::open("openh264dec").map(Backend::Hardware));
        let send=|id:u32,conceal| {let mut f=frame(id,true);f.header.capture_us=id as u64*16_667;f.data=packet.clone();f.conceal=conceal;worker.submit(f);std::thread::sleep(Duration::from_millis(60));};
        for id in 0..5 {send(id,true);}
        assert_eq!(worker.output().decoded,0);
        for id in 5..10 {send(id,false);}
        assert!(worker.output().decoded>=4);
    }
    /// Frames 8 deep wait for each other: that is not a slow decoder.
    #[cfg(target_os="linux")]
    #[test]
    fn catching_up_does_not_count_as_slow() {
        let packet=openh264::encoder::Encoder::new().unwrap().encode(&openh264::formats::YUVBuffer::from_rgb_source(openh264::formats::RgbSliceU8::new(&[90;128*128*3],(128,128)))).unwrap().to_vec();
        // 10 ms a frame keeps up with 60 fps, but the last of 8 waits 80.
        let run=|catching_up:bool| {
            let mut hardware=linux::Hardware::open("openh264dec ! identity sleep-time=10000").unwrap();
            hardware.enable_async_output(|_,_,_|{},||{});
            hardware.catching_up=catching_up;
            let until=Instant::now()+Duration::from_millis(2600);let mut n=0;
            while Instant::now()<until {
                if hardware.busy() {std::thread::sleep(Duration::from_millis(1));continue;}
                hardware.decode_timed(&packet,n*16_667,60,0,false).unwrap();n+=1;
            }
            assert!(n>50);
            hardware.async_fault()==Some(AsyncFault::Slow)
        };
        assert!(run(false),"the same load does count once the stream runs");
        assert!(!run(true));
    }
    #[cfg(target_os="linux")]
    #[test]
    fn slow_native_decoder_recovers_with_software_at_a_fresh_keyframe() {
        use openh264::{encoder::Encoder,formats::{RgbSliceU8,YUVBuffer}};
        let rgb:Vec<u8>=(0..128*128).flat_map(|_|[40,200,20]).collect();
        let yuv=YUVBuffer::from_rgb_source(RgbSliceU8::new(&rgb,(128,128)));
        let packet=Encoder::new().unwrap().encode(&yuv).unwrap().to_vec();
        // Real native decode with a 50ms downstream delay, rather than a GPU claim.
        let worker=Worker::spawn_h264(Context::default(),||linux::Hardware::open("openh264dec ! identity sleep-time=50000").map(Backend::Hardware));
        // A native pipeline may preroll without returning an image. Keep feeding
        // bounded keyframes as a real stream does, including during startup.
        let until=Instant::now()+Duration::from_secs(8);
        let mut next=Instant::now();
        let mut id=0;
        loop {
            if Instant::now()>=next {
                let mut f=frame(id,true);f.data=packet.clone();f.header.len=f.data.len() as u32;
                worker.submit(f);id+=1;next=Instant::now()+Duration::from_millis(150);
            }
            let output=worker.output();assert!(output.error.is_none());
            if let Some(image)=output.image {
                assert_eq!(image.size,[128,128]);
                if output.backend==Some("H.264 · software (hardware too slow)") {break;}
            }
            assert!(Instant::now()<until,"Slow native decode did not recover");std::thread::sleep(Duration::from_millis(5));
        }
    }
    #[cfg(target_os="linux")]
    #[test]
    fn failed_native_pipeline_recovers_with_software_at_a_fresh_keyframe() {
        use openh264::{encoder::Encoder,formats::{RgbSliceU8,YUVBuffer}};
        let rgb:Vec<u8>=(0..128*128).flat_map(|_|[40,200,20]).collect();
        let yuv=YUVBuffer::from_rgb_source(RgbSliceU8::new(&rgb,(128,128)));
        let packet=Encoder::new().unwrap().encode(&yuv).unwrap().to_vec();
        // A real GStreamer error exercises failover without requiring a GPU or
        // lying to capability detection about an installed hardware decoder.
        let worker=Worker::spawn_h264(Context::default(),||linux::Hardware::open("openh264dec ! identity error-after=1").map(Backend::Hardware));
        let make_frame=|id| {let mut f=frame(id,true);f.data=packet.clone();f.header.len=f.data.len() as u32;f};
        worker.submit(make_frame(0));
        let until=Instant::now()+Duration::from_secs(3);
        loop {
            let output=worker.output();assert!(output.error.is_none(),"{:?}",output.error);
            if output.request_key {break}
            assert!(Instant::now()<until,"Failed pipeline did not request recovery");
            std::thread::sleep(Duration::from_millis(5));
        }
        // Opened again once, it fails again.
        let mut next=1;
        loop {
            worker.submit(make_frame(next));next+=1;
            let output=worker.output();assert!(output.error.is_none(),"{:?}",output.error);
            if let Some(image)=output.image {
                assert_eq!(image.size,[128,128]);assert_eq!(output.backend,Some("H.264 · software"));break;
            }
            assert!(Instant::now()<until,"Software fallback did not resume");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(windows)]
    mod windows_hardware {
        use super::*;
        use openh264::{encoder::{Encoder,EncoderConfig},formats::{RgbSliceU8,YUVBuffer}};
        /// A moving test card, so P frames carry real motion and chroma varies.
        fn card(w:usize,h:usize,t:usize)->Vec<u8> {
            let mut rgb=Vec::with_capacity(w*h*3);
            for y in 0..h {for x in 0..w {
                let bar=((x+t*4)*8/w)%8;
                let c=[[235u8,235,235],[235,235,16],[16,235,235],[16,235,16],[235,16,235],[235,16,16],[16,16,235],[60,60,60]][bar];
                let g=(y*255/h) as u8;
                rgb.extend_from_slice(&[c[0].min(g.saturating_add(40)),c[1],c[2]]);
            }}
            rgb
        }
        /// Real OpenH264 output: key frame first, then `n-1` predicted frames.
        fn stream(w:usize,h:usize,n:usize)->Vec<Vec<u8>> {
            let mut encoder=Encoder::with_api_config(openh264::OpenH264API::from_source(),EncoderConfig::new().skip_frames(false)).unwrap();
            (0..n).map(|t|{
                let rgb=card(w,h,t);
                let yuv=YUVBuffer::from_rgb_source(RgbSliceU8::new(&rgb,(w,h)));
                encoder.encode(&yuv).unwrap().to_vec()
            }).collect()
        }
        fn gpu()->Option<dxva::Hardware> {
            let hardware=dxva::Hardware::open().ok();
            if hardware.is_none() {eprintln!("no GPU decoder here, skipping");}
            hardware
        }
        fn decode_all(hw:&mut dxva::Hardware,frames:&[Vec<u8>])->Vec<Picture> {
            frames.iter().filter_map(|f|hw.decode(Codec::H264,f).expect("hardware decode")).collect()
        }
        /// HEVC through the driver: a box that moves 8 pixels a frame is where it should be in every
        /// picture, also when pictures refer to later ones, and a lost picture breaks nothing for good.
        #[test]
        fn hevc_decodes_without_the_windows_extension() {
            let Some(mut hw)=gpu() else {return};
            let moving=hevc::frames(include_bytes!("video/moving.h265"));
            let red=|p:&Picture,x:usize|{let c=p.rgb_at(x,112,crate::picture::Matrix::Bt709);c[0]>c[2]};
            let mut shown=0;
            for (n,frame) in moving.iter().enumerate() {
                let picture=hw.decode(Codec::Hevc,frame).unwrap().unwrap();
                assert_eq!(picture.size,[426,240]);
                let left=8*n;
                assert!(red(&picture,left+8) && red(&picture,left+56),"frame {n}: the box");
                assert!(!red(&picture,left+72) && (left<8 || !red(&picture,left-8)),"frame {n}: around the box");
                shown+=1;
            }
            assert_eq!(shown,24);
            for frame in hevc::frames(include_bytes!("video/reorder.h265")) {assert!(hw.decode(Codec::Hevc,&frame).unwrap().is_some());}
            for (n,frame) in moving.iter().enumerate() {if n!=6 {assert!(hw.decode(Codec::Hevc,frame).unwrap().is_some());}}
            // The key frame puts everything right again.
            let picture=hw.decode(Codec::Hevc,&moving[0]).unwrap().unwrap();
            assert!(red(&picture,8) && !red(&picture,80));
        }
        fn mean_abs_diff(a:&[u8],b:&[u8])->f64 {
            assert_eq!(a.len(),b.len());
            a.iter().zip(b).map(|(x,y)|(*x as i32-*y as i32).unsigned_abs() as u64).sum::<u64>() as f64/a.len() as f64
        }
        fn from_software(y:&openh264::decoder::DecodedYUV<'_>)->Picture {
            let (w,h)=y.dimensions();let (sy,su,sv)=y.strides();
            Picture::from_i420([w,h],(y.y(),sy),(y.u(),su),(y.v(),sv)).unwrap()
        }
        #[test]
        fn hardware_matches_openh264_at_1080p_without_crop_or_chroma_errors() {
            let Some(mut hw)=gpu() else {return};
            let frames=stream(1920,1080,8);
            let mut soft=Decoder::new().unwrap();
            let mut compared=0;
            for f in &frames {
                let picture=hw.decode(Codec::H264,f).expect("hardware decode");
                let reference=from_software(&soft.decode(f).unwrap().expect("software frame"));
                let Some(picture)=picture else {continue};
                assert_eq!(picture.size,[1920,1080],"visible size, not the 1088 coded size");
                assert_eq!(picture.y.len(),1920*1080);
                assert_eq!(picture.uv.len(),960*540*2);
                assert!(mean_abs_diff(&picture.y,&reference.y)<1.5,"luma differs");
                assert!(mean_abs_diff(&picture.uv,&reference.uv)<1.5,"chroma differs (swapped or shifted planes)");
                // Bottom rows are where a stride or crop error shows first.
                let last=1079*1920;
                assert!(mean_abs_diff(&picture.y[last..],&reference.y[last..])<2.5);
                compared+=1;
            }
            assert!(compared>=6,"decoder produced too few pictures: {compared}");
        }
        #[test]
        fn odd_sizes_keep_exact_dimensions() {
            let Some(mut hw)=gpu() else {return};
            for (w,h) in [(854usize,480usize),(1366,768),(1280,720)] {
                let pictures=decode_all(&mut hw,&stream(w,h,4));
                assert!(!pictures.is_empty(),"{w}x{h} produced nothing");
                assert!(pictures.iter().all(|p|p.size==[w,h]),"{w}x{h}: {:?}",pictures[0].size);
            }
        }
        #[test]
        fn mid_stream_resolution_change_keeps_decoding() {
            let Some(mut hw)=gpu() else {return};
            let mut sizes=Vec::new();
            for (w,h) in [(1280usize,720usize),(1920,1080),(854,480),(1920,1080)] {
                let pictures=decode_all(&mut hw,&stream(w,h,5));
                assert!(!pictures.is_empty(),"no output after switching to {w}x{h}");
                sizes.push(pictures.last().unwrap().size);
            }
            assert_eq!(sizes,[[1280,720],[1920,1080],[854,480],[1920,1080]]);
        }
        #[test]
        fn corrupt_data_is_an_error_or_nothing_and_the_next_keyframe_recovers() {
            let Some(mut hw)=gpu() else {return};
            let good=stream(1280,720,6);
            assert!(!decode_all(&mut hw,&good).is_empty());
            let mut damaged=good[3].clone();
            for (i,b) in damaged.iter_mut().enumerate().skip(40) {if i%7==0 {*b^=0xA5;}}
            // Neither a panic nor a hang: Ok or an Invalid error are both acceptable.
            for bad in [damaged,vec![0xFF;300],vec![0,0,0,1,0x65,1,2,3],Vec::new()] {
                if let Err(e)=hw.decode(Codec::H264,&bad) {assert_eq!(e,DecodeError::Invalid);}
            }
            let fresh=stream(1280,720,4);
            let pictures=decode_all(&mut hw,&fresh);
            assert!(!pictures.is_empty(),"no picture after recovering at a keyframe");
            assert_eq!(pictures[0].size,[1280,720]);
        }
        /// Feeds each frame and waits until it is handled. Returns the label of the last picture
        /// and how many keyframe requests the worker raised.
        fn feed(worker:&Worker,frames:Vec<Vec<u8>>,first_id:u32)->(Option<&'static str>,u32) {
            let (mut label,mut requests)=(None,0);
            for (n,data) in frames.into_iter().enumerate() {
                let mut f=frame(first_id+n as u32,true);f.header.len=data.len() as u32;f.data=data;
                worker.submit(f);
                let until=Instant::now()+Duration::from_secs(10);
                loop {
                    std::thread::sleep(Duration::from_millis(10));
                    let output=worker.output();assert!(output.error.is_none(),"{:?}",output.error);
                    if output.request_key {requests+=1;break;}
                    if output.image.is_some() {label=output.backend.or(label);break;}
                    assert!(Instant::now()<until,"frame {n} produced neither a picture nor a keyframe request");
                }
            }
            (label,requests)
        }
        /// Every OpenH264 IDR carries its own parameter sets, so each can restart decoding.
        fn keyframes(n:usize)->Vec<Vec<u8>> {
            (0..n).map(|_|stream(1280,720,1).remove(0)).collect()
        }
        #[test]
        fn worker_uses_hardware_and_labels_it() {
            if gpu().is_none() {return}
            let worker=Worker::with_frame_rate(Context::default(),Preference::Automatic,60,||Codec::H264);
            let (label,requests)=feed(&worker,stream(1280,720,6),0);
            assert_eq!(requests,0);
            assert_eq!(label,Some("H.264 · Hardware (D3D11)"));
        }
        #[test]
        fn one_bad_frame_asks_for_a_keyframe_and_stays_on_hardware() {
            if gpu().is_none() {return}
            let worker=Worker::spawn_h264(Context::default(),||{let mut h=dxva::Hardware::open().map_err(|_|())?;h.inject_invalid=1;Ok(Backend::Hardware(h))});
            let (label,requests)=feed(&worker,keyframes(4),0);
            assert_eq!(requests,1);
            assert_eq!(label,Some("H.264 · Hardware (D3D11)"));
        }
        #[test]
        fn repeated_bad_frames_open_the_decoder_again_and_stay_on_hardware() {
            if gpu().is_none() {return}
            let worker=Worker::spawn_h264(Context::default(),||{let mut h=dxva::Hardware::open().map_err(|_|())?;h.inject_invalid=3;Ok(Backend::Hardware(h))});
            let (label,requests)=feed(&worker,keyframes(5),0);
            assert_eq!(requests,3,"each failure asks for a keyframe");
            assert_eq!(label,Some("H.264 · Hardware (D3D11)"));
        }
        #[test]
        fn the_software_choice_never_touches_the_gpu() {
            let worker=Worker::spawn_h264(Context::default(),||Backend::new(Preference::Software,Codec::H264));
            let (label,requests)=feed(&worker,keyframes(2),0);
            assert_eq!((label,requests),(Some("H.264 · software"),0));
        }
        #[test]
        fn unsupported_formats_are_reported_not_crashed_on() {
            // The software backend only knows H.264.
            let mut soft=Backend::new(Preference::Software,Codec::H264).unwrap();
            assert_eq!(soft.decode(&[0,0,0,1,0x40,1],Codec::Hevc,0,60,0,false).err(),Some(DecodeError::Device));
        }
        #[test]
        fn a_codec_without_an_installed_decoder_is_a_clean_error() {
            let Some(mut hw)=gpu() else {return};
            // HEVC and AV1 decoders are optional Windows extensions: absent is Device, never a panic.
            for (codec,data) in [(Codec::Hevc,vec![0,0,0,1,0x40,1,0x0c,1,0xff,0xff]),(Codec::Av1,vec![0x12,0,0x0a,0x0b,0,0,0,0])] {
                match hw.decode(codec,&data) {
                    Ok(_)|Err(DecodeError::Device)|Err(DecodeError::Invalid)=>{}
                    Err(other)=>panic!("{codec:?}: {other:?}"),
                }
            }
            // And the H.264 decoder still works afterwards.
            assert!(!decode_all(&mut hw,&stream(640,360,3)).is_empty());
        }
        #[test]
        fn probe_runs_a_real_decode() {
            let Some(hw)=gpu() else {return};
            eprintln!("decoder adapter: {}, all adapters: {:?}",hw.adapter,dxva::adapter_names());
            assert!(detected_factory().is_some(),"GPU opened but the H.264 probe failed");
        }
        /// Recorded host streams: see tests/capture_stream.rs for the file format.
        fn read_capture(name:&str)->Vec<(bool,Vec<u8>)> {
            let path=std::path::Path::new(&std::env::var("SECPAR_CAPTURE_DIR").expect("SECPAR_CAPTURE_DIR")).join(name);
            let bytes=std::fs::read(path).unwrap();
            let (mut at,mut out)=(0,Vec::new());
            while at+5<=bytes.len() {
                let len=u32::from_be_bytes(bytes[at..at+4].try_into().unwrap()) as usize;
                out.push((bytes[at+4]==1,bytes[at+5..at+5+len].to_vec()));at+=5+len;
            }
            out
        }
        fn process_cpu_ms()->f64 {
            use windows_sys::Win32::{Foundation::FILETIME,System::Threading::{GetCurrentProcess,GetProcessTimes}};
            let zero=FILETIME{dwLowDateTime:0,dwHighDateTime:0};
            let (mut c,mut e,mut k,mut u)=(zero,zero,zero,zero);
            // SAFETY: valid out pointers for the current process.
            unsafe {GetProcessTimes(GetCurrentProcess(),&mut c,&mut e,&mut k,&mut u);}
            let t=|f:FILETIME|(((f.dwHighDateTime as u64)<<32)|f.dwLowDateTime as u64) as f64/10_000.0;
            t(k)+t(u)
        }
        fn percentile(sorted:&[f64],p:f64)->f64 {sorted[((sorted.len()-1) as f64*p).round() as usize]}
        /// Paced at the stream rate like a live client, so CPU use is comparable.
        fn bench(label:&str,frames:&[(bool,Vec<u8>)],mut decode:impl FnMut(&[u8])->bool,rounds:usize) {
            let mut times=Vec::new();
            let (cpu0,wall0)=(process_cpu_ms(),Instant::now());
            let mut shown=0;
            let mut next=Instant::now();
            for _ in 0..rounds {
                for (_,data) in frames {
                    let start=Instant::now();
                    if decode(data) {shown+=1;}
                    times.push(start.elapsed().as_secs_f64()*1000.);
                    next+=Duration::from_micros(16_667);
                    if let Some(wait)=next.checked_duration_since(Instant::now()) {std::thread::sleep(wait);}
                }
            }
            let wall=wall0.elapsed().as_secs_f64()*1000.;let cpu=process_cpu_ms()-cpu0;
            times.sort_by(|a,b|a.partial_cmp(b).unwrap());
            eprintln!("BENCH {label}: frames {} pictures {shown} decode ms median {:.2} p95 {:.2} max {:.2}; process CPU {:.1}% of one core over {:.1}s",
                times.len(),percentile(&times,0.5),percentile(&times,0.95),times.last().unwrap(),cpu/wall*100.,wall/1000.);
        }
        #[test]
        #[ignore = "Needs recorded streams: see tests/capture_stream.rs"]
        fn measure_recorded_host_streams() {
            let rounds:usize=std::env::var("SECPAR_BENCH_ROUNDS").ok().and_then(|s|s.parse().ok()).unwrap_or(1);
            let only=std::env::var("SECPAR_BENCH_ONLY").ok();
            for (file,codec) in [("h264_1080.bin",Codec::H264),("h264_720.bin",Codec::H264),("hevc_1080.bin",Codec::Hevc)] {
                if only.as_deref().is_some_and(|o|o!="both"&&!file.contains(o.split(':').next().unwrap())) {continue;}
                let frames=read_capture(file);
                eprintln!("{file}: {} access units",frames.len());
                let mode=only.as_deref().and_then(|o|o.split(':').nth(1)).unwrap_or("both");
                if codec==Codec::H264 && mode!="hw" {
                    let mut soft=Decoder::new().unwrap();
                    bench(&format!("{file} software(openh264)"),&frames,|d|soft.decode(d).ok().flatten().map(|y|from_software(&y)).is_some(),rounds);
                }
                if mode=="sw" {continue;}
                let Some(mut hw)=gpu() else {return};
                let mut first=None;
                let name=hw.adapter.clone();
                bench(&format!("{file} hardware(D3D11 {name})"),&frames,|d|{
                    match hw.decode(codec,d) {Ok(Some(p))=>{first.get_or_insert(p.size);true},Ok(None)=>false,Err(e)=>panic!("{file}: {e:?}")}
                },rounds);
                eprintln!("{file}: hardware picture size {first:?}");
            }
        }
        /// The last decoded picture of a recorded stream as PNG, from each path, for looking at.
        #[test]
        #[ignore = "Needs recorded streams: see tests/capture_stream.rs"]
        fn dump_recorded_pictures_as_png() {
            let out=std::path::PathBuf::from(std::env::var("SECPAR_DUMP_DIR").expect("SECPAR_DUMP_DIR"));
            for file in ["h264_1080.bin","h264_720.bin"] {
                let frames=read_capture(file);
                let mut hw=gpu().expect("GPU");
                let mut soft=Decoder::new().unwrap();
                let (mut last,mut last_soft)=(None,None);
                for (_,d) in frames.iter().take(200) {
                    if let Ok(Some(p))=hw.decode(Codec::H264,d) {last=Some(p);}
                    if let Ok(Some(y))=soft.decode(d) {last_soft=Some(from_software(&y));}
                }
                let (hw_last,sw_last)=(last.unwrap(),last_soft.unwrap());
                assert_eq!(hw_last.size,sw_last.size);
                let (dy,duv)=(mean_abs_diff(&hw_last.y,&sw_last.y),mean_abs_diff(&hw_last.uv,&sw_last.uv));
                eprintln!("DIFF {file}: hardware vs OpenH264 same frame, mean abs luma {dy:.3} chroma {duv:.3}");
                assert!(dy<1.5 && duv<1.5,"hardware and software pictures differ");
                for (tag,picture) in [("hw",hw_last),("sw",sw_last)] {
                    let image=picture.to_color_image(crate::picture::Matrix::Bt709);
                    let rgb:Vec<u8>=image.pixels.iter().flat_map(|c|[c.r(),c.g(),c.b()]).collect();
                    image::save_buffer(out.join(format!("{}_{tag}.png",file.trim_end_matches(".bin"))),&rgb,image.size[0] as u32,image.size[1] as u32,image::ExtendedColorType::Rgb8).unwrap();
                }
            }
        }
    }
}
