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
pub fn linux_hardware(factory:&str)->linux::Hardware {linux::Hardware::open_with(factory,true).expect(factory)}
#[cfg(all(test,target_os="macos"))]
pub fn mac_hardware()->mac::Hardware {mac::Hardware::open()}
mod nal;
mod pace;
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
static FACTORY: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
fn detected_factory() -> Option<&'static str> {
    *FACTORY.get_or_init(|| {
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
    FACTORY.get().map(Option::is_some)
}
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
enum DecodeError { Invalid, Dimensions, Device, Backpressure }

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
struct DecodeBudget { limit:Duration, recent:VecDeque<bool>, window:usize, warmup:u32 }
impl DecodeBudget {
    fn new(fps:u32)->Self {
        let fps=fps.clamp(1,240);
        Self {limit:Duration::from_secs_f64(1.5/fps as f64),recent:VecDeque::new(),window:(fps as usize*2).max(10),warmup:fps}
    }
    fn set_rate(&mut self,fps:u32) {
        let fresh=Self::new(fps);
        if self.limit!=fresh.limit {*self=Self {warmup:0,..fresh};}
    }
    fn exceeded(&mut self,elapsed:Duration)->bool {
        if self.warmup>0 {self.warmup-=1;return false;}
        self.recent.push_back(elapsed>self.limit);
        if self.recent.len()>self.window {self.recent.pop_front();}
        self.recent.len()==self.window && self.recent.iter().filter(|s|**s).count()*4>=self.window*3
    }
}
impl Backend {
    fn new(preference:Preference) -> Result<Self,()> {
        #[cfg(target_os="linux")]
        if preference.wants_hardware() {
            if let Some(factory)=detected_factory() {
                if let Ok(hardware)=linux::Hardware::open_for_window(factory) {return Ok(Self::Hardware(hardware));}
            }
        }
        #[cfg(windows)]
        if preference.wants_hardware() && detected_factory().is_some() {
            if let Ok(mut hardware)=dxva::Hardware::open() {
                hardware.gpu_out=true;
                // The stream is H.264 today; a failure here means software from the first frame.
                if hardware.prepare(Codec::H264).is_ok() {return Ok(Self::Hardware(hardware));}
            }
        }
        #[cfg(target_os="macos")]
        if preference.wants_hardware() && detected_factory().is_some() {
            return Ok(Self::Hardware(mac::Hardware::open()));
        }
        let _=preference;
        Decoder::new().map(Self::Software).map_err(|_|())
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
    /// Starts the hardware decoder again with pictures copied to memory, or software when it won't.
    #[cfg(target_os="linux")]
    fn reopen_copying(&mut self)->Result<(),()> {
        if let Self::Hardware(hardware)=self {
            if let Ok(fresh)=hardware.reopen_copying() {*self=Self::Hardware(fresh);return Ok(());}
        }
        *self=Self::new(Preference::Software)?;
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
    /// The label for pictures drawn without a copy.
    fn gpu_label(&self,codec:Codec)->&'static str {
        if cfg!(windows) {return "H.264 · Hardware (D3D11, drawn from the GPU)";}
        #[cfg(target_os="macos")]
        if matches!(self,Self::Hardware(hardware) if hardware.accelerated()) {
            return if codec==Codec::Hevc {"HEVC · Hardware (VideoToolbox, drawn from the GPU)"} else {"H.264 · Hardware (VideoToolbox, drawn from the GPU)"};
        }
        self.label(codec)
    }
    fn decode(&mut self,bytes:&[u8],codec:Codec,capture_us:u64,fps:u32,generation:u64)->Result<Option<Picture>,DecodeError> {
        let _=(capture_us,fps,generation);
        match self {
            Self::Software(_) if codec!=Codec::H264 => Err(DecodeError::Device),
            Self::Software(decoder)=> {
                let Some(yuv)=decoder.decode(bytes).map_err(|_|DecodeError::Invalid)? else {return Ok(None)};
                let (w,h)=yuv.dimensions();
                let (sy,su,sv)=yuv.strides();
                Picture::from_i420([w,h],(yuv.y(),sy),(yuv.u(),su),(yuv.v(),sv)).map(Some).ok_or(DecodeError::Dimensions)
            }
            #[cfg(target_os="linux")]
            Self::Hardware(decoder)=>decoder.decode_timed(bytes,capture_us,fps,generation).map_err(|error|match error {linux::Failure::Backpressure=>DecodeError::Backpressure,linux::Failure::Device=>DecodeError::Device}),
            #[cfg(windows)]
            Self::Hardware(decoder)=>decoder.decode(codec,bytes),
            #[cfg(target_os="macos")]
            Self::Hardware(decoder)=>decoder.decode(codec,bytes).map_err(|error|match error {mac::Failure::Invalid=>DecodeError::Invalid,mac::Failure::Device=>DecodeError::Device}),
        }
    }
}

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
    backend: Option<&'static str>,
    stopped: bool,
    /// The decoder is still being created (a hardware decoder takes tens of milliseconds).
    warming: bool,
    fps:u32,
    decoded: u64,
    /// Pictures dropped by the pacer to win back a frame of latency.
    skipped: u64,
}
/// Frames waiting to be decoded before the queue is given up for a key frame. A repaired frame
/// releases the frames held behind it all at once; at 3 that burst alone wiped the queue and
/// asked for a key frame: a freeze, a big key frame and a softer picture (a visible pulse).
const BACKLOG: usize = 8;
/// Frames kept while the decoder starts: about two seconds, the newest keyframe onward.
const WARMING_LIMIT: usize = 120;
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
        if self.queue.len() >= BACKLOG {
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
    /// The picture captured at `capture_us` is ready.
    fn finish(&mut self, capture_us: u64, image: &mut Picture) {
        let now=Instant::now();
        image.decoded=Some(now);
        if let Some(i)=self.arrived.iter().position(|a|a.0==capture_us) {
            if let Some((_,at))=self.arrived.drain(..=i).next_back() {crate::delay::decoded(now-at);}
        }
    }
}
pub struct Output {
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
/// The pipeline's own thread hands pictures to the window.
#[cfg(target_os="linux")]
fn publish_from_pipeline(decoder:&mut Backend,shared:&Arc<(Mutex<State>,Condvar)>,ctx:&Context) {
    let Backend::Hardware(hardware)=decoder else {return};
    let output=shared.clone();
    let wake=ctx.clone();
    let worker=shared.clone();
    hardware.enable_async_output(move |generation,capture_us,mut image| {
        let mut state=output.0.lock().unwrap();
        if !state.stopped && state.generation==generation {
            state.finish(capture_us,&mut image);
            state.backend=Some(if image.gpu.is_some() {"H.264 · VA-API (drawn from the GPU)"} else {"H.264 · VA-API"});
            state.images.push_back(image);
            if state.images.len()>2 {state.images.pop_front();}
            state.decoded+=1;
            secpar_stream::timing::mark(secpar_stream::timing::Stage::Decoded);
            drop(state);
            crate::present::draw_once(&wake);
        }
    }, move || {
        let _state=worker.0.lock().unwrap();
        worker.1.notify_one();
    });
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
        Self::with_frame_rate(ctx,preference,60)
    }
    pub fn with_frame_rate(ctx:Context,preference:Preference,fps:u32) -> Self {
        Self::spawn_at_rate(ctx,fps,move||Backend::new(preference))
    }
    #[cfg(all(test,any(target_os="linux",windows)))]
    fn spawn(ctx:Context, create:impl FnOnce()->Result<Backend,()>+Send+'static) -> Self {
        Self::spawn_at_rate(ctx,60,create)
    }
    fn spawn_at_rate(ctx:Context,fps:u32,create:impl FnOnce()->Result<Backend,()>+Send+'static)->Self {
        let state = Arc::new((Mutex::new(State { waiting_key: true, warming: true, fps, ..Default::default() }), Condvar::new()));
        let pacer = pace::Pacer::new(&ctx);
        if let Some(pacer) = &pacer {
            secpar_client::connlog::note("video", "pacing", if pacer.paced_by_display() {"one picture per display refresh (display link)"} else {"one picture per refresh (timed)"}, 0);
        }
        // Paced pictures may wait a refresh, so a pair arriving meanwhile must not push one out.
        let keep: usize = if pacer.is_some() { 3 } else { 2 };
        let pacer = pacer.map(Mutex::new);
        let shared = state.clone();
        let thread = std::thread::spawn(move || {
            let (lock, ready) = &*shared;
            let mut decoder = match create() {
                Ok(d) => d,
                Err(_) => {
                    lock.lock().unwrap().error = Some("H.264 decoder could not start".into());
                    ctx.request_repaint();
                    return;
                }
            };
            #[cfg(target_os="linux")]
            publish_from_pipeline(&mut decoder,&shared,&ctx);
            {
                // Start from the newest keyframe that arrived while the decoder was being made.
                let mut state=lock.lock().unwrap();
                state.warming=false;
                if let Some(at)=state.queue.iter().rposition(|f|f.header.keyframe) {state.queue.drain(..at);}
            }
            let mut missing_output = 0;
            let mut budget=DecodeBudget::new(fps);
            let mut slow_fallback=false;
            // Consecutive hardware failures on bad data; a lone glitch only costs a keyframe.
            let mut bad_run=0u32;
            let mut pressure_attempts:VecDeque<Instant>=VecDeque::new();
            // Until the decoder produced a picture it can only start on parameter sets.
            let mut started=false;
            loop {
                let (frame, fault, generation, rate) = {
                    let state = lock.lock().unwrap();
                    let mut state = ready.wait_while(state, |s| {
                        s.queue.is_empty() && !s.stopped && decoder.async_fault().is_none()
                    }).unwrap();
                    if state.stopped { break; }
                    let fault = decoder.async_fault();
                    let frame = if fault.is_none() { state.queue.pop_front() } else { None };
                    (frame, fault, state.generation, state.fps)
                };
                if decoder.take_progress() {bad_run=0;}
                #[cfg(target_os="linux")]
                if fault==Some(AsyncFault::Copies) {
                    if decoder.reopen_copying().is_err() {
                        lock.lock().unwrap().error=Some("H.264 decoder could not start".into());
                        ctx.request_repaint();break;
                    }
                    publish_from_pipeline(&mut decoder,&shared,&ctx);
                    let mut state=lock.lock().unwrap();
                    state.queue.clear();
                    state.waiting_key=true;
                    state.request_key=true;
                    state.generation+=1;
                    drop(state);
                    ctx.request_repaint();
                    continue;
                }
                let codec = frame.as_ref().map_or(Codec::H264, |f| f.header.codec);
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
                        decoder.decode(&frame.data,codec,frame.header.capture_us,rate,generation)
                    };
                    secpar_stream::timing::elapsed(secpar_stream::timing::Stage::Decode,timing);
                    if !cfg!(target_os="linux") && decoder.is_hardware() && budget.exceeded(began.elapsed()) {
                        slow_fallback = true;
                        result = Err(DecodeError::Device);
                    }
                    result
                };
                if matches!(decoded,Ok(Some(_))) {secpar_stream::timing::mark(secpar_stream::timing::Stage::Decoded);}
                if !cfg!(target_os="linux") && decoder.is_hardware() && matches!(decoded,Ok(None)) {
                    missing_output += 1;
                    if missing_output >= 4 { missing_output=0;decoded=Err(DecodeError::Invalid); }
                } else { missing_output=0; }
                if matches!(decoded,Ok(Some(_))) {started=true;bad_run=0;}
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
                        if matches!(error,DecodeError::Invalid|DecodeError::Backpressure) && !warming {bad_run+=1;}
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
                            eprintln!("video_decoder fallback=software reason={error:?}");
                            bad_run=0;
                            match Backend::new(Preference::Software) {
                                Ok(software)=>decoder=software,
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
                let mut state = lock.lock().unwrap();
                if generation == state.generation && !state.stopped {
                    if let Some(mut image) = image.filter(|_| !conceal) { state.finish(capture_us,&mut image); let on_gpu=image.gpu.is_some(); state.images.push_back(image); if state.images.len()>keep {state.images.pop_front(); state.skipped += 1;} state.decoded += 1;
                        state.backend=Some(if slow_fallback {"H.264 · software (hardware too slow)"} else if on_gpu {decoder.gpu_label(codec)} else {decoder.label(codec)}); }
                }
                drop(state);
                crate::present::draw_once(&ctx);
            }
        });
        Self { state, thread: Some(thread), pacer }
    }
    pub fn submit(&self, frame: VideoFrame) {Submitter{state:self.state.clone()}.submit(frame);}
    pub fn set_frame_rate(&self,fps:u32) {self.state.0.lock().unwrap().fps=fps;}
    pub fn output(&self) -> Output {
        let mut state = self.state.0.lock().unwrap();
        let request_key = state.request_key && state.key_requested.is_none_or(|at| at.elapsed() >= Duration::from_millis(250));
        if request_key { state.request_key = false; state.key_requested = Some(Instant::now()); }
        let (image, again) = match &self.pacer {
            None => { let image = state.images.pop_front(); (image, (!state.images.is_empty()).then_some(Duration::ZERO)) }
            Some(pacer) => match pacer.lock().unwrap().release(state.images.len(), state.fps) {
                pace::Release::Now { skip_one, again } => {
                    if skip_one && state.images.len() > 1 { state.images.pop_front(); state.skipped += 1; }
                    (state.images.pop_front(), again)
                }
                pace::Release::Later(wait) => (None, wait),
            },
        };
        Output { image, again, request_key, error: state.error.take(), backend:state.backend.take(), decoded: state.decoded, skipped: state.skipped }
    }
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
        let make_frame=|id|VideoFrame{id,header:FrameHeader{refresh: false, len:bytes.len() as u32,capture_us:0,keyframe:true,codec:Codec::H264},data:bytes.clone(),conceal:false};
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
        for _ in 0..200 {assert!(!budget.exceeded(Duration::from_millis(5)));}
        for _ in 0..100 {budget.exceeded(Duration::from_millis(35));}
        budget.set_rate(30);
        for _ in 0..59 {assert!(!budget.exceeded(Duration::from_millis(35)),"35 ms fits 30 fps");}
        budget.set_rate(60);
        for _ in 0..119 {assert!(!budget.exceeded(Duration::from_millis(35)),"a new rate starts a new window");}
        assert!(budget.exceeded(Duration::from_millis(35)));
    }
    #[test]
    fn hardware_budget_rides_out_a_slow_start_but_rejects_sustained_slow_decode() {
        let mut budget=DecodeBudget::new(60);
        // The first second, and then short slow spells, never switch the decoder.
        for _ in 0..60 {assert!(!budget.exceeded(Duration::from_millis(100)));}
        for i in 0..600 {assert!(!budget.exceeded(Duration::from_millis(if i%4==0 {100} else {5})));}
        let mut slow=DecodeBudget::new(60);
        let switched=(0..400).position(|_|slow.exceeded(Duration::from_millis(40)));
        assert_eq!(switched,Some(60+119),"two seconds of slow decoding after the first");
    }
    fn frame(id:u32,key:bool) -> VideoFrame {
        VideoFrame { id, header:FrameHeader {refresh: false, len:1,capture_us:0,keyframe:key,codec:Codec::H264},data:vec![0],conceal:false }
    }
    #[test]
    fn overflow_discards_dependent_frames_and_waits_for_a_keyframe() {
        let mut state = State::default();
        let n = BACKLOG as u32;
        for id in 0..n { state.submit(frame(id,id==0)); }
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
    #[cfg(target_os="linux")]
    #[test]
    fn slow_native_decoder_recovers_with_software_at_a_fresh_keyframe() {
        use openh264::{encoder::Encoder,formats::{RgbSliceU8,YUVBuffer}};
        let rgb:Vec<u8>=(0..128*128).flat_map(|_|[40,200,20]).collect();
        let yuv=YUVBuffer::from_rgb_source(RgbSliceU8::new(&rgb,(128,128)));
        let packet=Encoder::new().unwrap().encode(&yuv).unwrap().to_vec();
        // Real native decode with a 50ms downstream delay, rather than a GPU claim.
        let worker=Worker::spawn_at_rate(Context::default(),60,||linux::Hardware::open("openh264dec ! identity sleep-time=50000").map(Backend::Hardware));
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
        let worker=Worker::spawn(Context::default(),||linux::Hardware::open("openh264dec ! identity error-after=1").map(Backend::Hardware));
        let make_frame=|id| {let mut f=frame(id,true);f.data=packet.clone();f.header.len=f.data.len() as u32;f};
        worker.submit(make_frame(0));
        let until=Instant::now()+Duration::from_secs(3);
        loop {
            let output=worker.output();assert!(output.error.is_none(),"{:?}",output.error);
            if output.request_key {break}
            assert!(Instant::now()<until,"Failed pipeline did not request recovery");
            std::thread::sleep(Duration::from_millis(5));
        }
        worker.submit(make_frame(1));
        loop {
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
            let worker=Worker::with_frame_rate(Context::default(),Preference::Automatic,60);
            let (label,requests)=feed(&worker,stream(1280,720,6),0);
            assert_eq!(requests,0);
            assert_eq!(label,Some("H.264 · Hardware (D3D11)"));
        }
        #[test]
        fn one_bad_frame_asks_for_a_keyframe_and_stays_on_hardware() {
            if gpu().is_none() {return}
            let worker=Worker::spawn(Context::default(),||{let mut h=dxva::Hardware::open().map_err(|_|())?;h.inject_invalid=1;Ok(Backend::Hardware(h))});
            let (label,requests)=feed(&worker,keyframes(4),0);
            assert_eq!(requests,1);
            assert_eq!(label,Some("H.264 · Hardware (D3D11)"));
        }
        #[test]
        fn repeated_bad_frames_fall_back_to_software_at_the_next_keyframe() {
            if gpu().is_none() {return}
            let worker=Worker::spawn(Context::default(),||{let mut h=dxva::Hardware::open().map_err(|_|())?;h.inject_invalid=3;Ok(Backend::Hardware(h))});
            let (label,requests)=feed(&worker,keyframes(5),0);
            assert_eq!(requests,3,"each failure asks for a keyframe");
            assert_eq!(label,Some("H.264 · software"));
        }
        #[test]
        fn the_software_choice_never_touches_the_gpu() {
            let worker=Worker::spawn(Context::default(),||Backend::new(Preference::Software));
            let (label,requests)=feed(&worker,keyframes(2),0);
            assert_eq!((label,requests),(Some("H.264 · software"),0));
        }
        #[test]
        fn unsupported_formats_are_reported_not_crashed_on() {
            // The software backend only knows H.264.
            let mut soft=Backend::new(Preference::Software).unwrap();
            assert_eq!(soft.decode(&[0,0,0,1,0x40,1],Codec::Hevc,0,60,0).err(),Some(DecodeError::Device));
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
