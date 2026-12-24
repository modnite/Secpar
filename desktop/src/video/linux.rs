use crate::picture::Picture;
pub mod surface;
use super::AsyncFault;
use secpar_stream::frame::Codec;
use gstreamer::{self as gst, prelude::*};
use gstreamer_app::{AppSink, AppSinkCallbacks, AppSrc};
use gstreamer_video::{VideoFrameRef, VideoInfo};
use gstreamer_video::prelude::*;
use std::{collections::VecDeque, sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}}, time::{Duration, Instant}};

#[derive(Debug)]
pub enum Failure { Backpressure, Device }

struct Pending { pts: u64, capture_us: u64, generation: u64, conceal: bool, timed: bool, submitted: Instant, limit: Duration }

#[derive(Default)]
struct DecodeTimes(VecDeque<(Instant, bool)>);

impl DecodeTimes {
    fn record(&mut self, now: Instant, slow: bool) -> bool {
        if self.0.back().is_some_and(|(at, _)| now.duration_since(*at) > Duration::from_secs(1)) {
            self.0.clear();
        }
        while self.0.front().is_some_and(|(at, _)| now.duration_since(*at) > Duration::from_millis(2500)) {
            self.0.pop_front();
        }
        self.0.push_back((now, slow));
        self.0.len() >= 8
            && self.0.front().is_some_and(|(at, _)| now.duration_since(*at) >= Duration::from_secs(2))
            && self.0.iter().filter(|(_, slow)| *slow).count() * 4 >= self.0.len() * 3
    }
}

pub struct Hardware {
    codec: Codec,
    factory: String,
    /// Pictures stay on the graphics card for the window to draw (`surface`).
    keep: bool,
    /// The window can't draw them: this pipeline should be opened again with copies.
    copies: Arc<AtomicBool>,
    pipeline: gst::Pipeline,
    /// Frames kept while the decoder opened are being fed, many at once: not timed.
    pub catching_up: bool,
    input: AppSrc,
    output: AppSink,
    sequence: u64,
    epoch: Option<u64>,
    last_pts: Option<u64>,
    asynchronous: bool,
    pending: Arc<Mutex<VecDeque<Pending>>>,
    failed: Arc<AtomicBool>,
    progressed: Arc<AtomicBool>,
    /// A picture has come out since the pipeline started or was reset. VA-API on older Intel GPUs
    /// takes well over 250 ms for its first picture, which read as a stall and sent every stream
    /// to software decoding within a second of starting.
    warmed: Arc<AtomicBool>,
    /// When the pipeline started or was last reset.
    since: Instant,
    slow: Arc<AtomicBool>,
    times: Arc<Mutex<DecodeTimes>>,
}
impl Hardware {
    /// Leaves pictures on the graphics card when the window can draw them from there.
    pub fn open_for_window(codec: Codec, factory: &str) -> Result<Self, ()> {
        if matches!(factory,"vah264dec"|"vah265dec") && crate::gpu::interop_usable() && surface::available() {
            if let Ok(hardware)=Self::open_with(codec,factory,true) {return Ok(hardware);}
        }
        Self::open_for(codec,factory)
    }
    #[cfg(test)]
    pub fn open(factory: &str) -> Result<Self, ()> {Self::open_for(Codec::H264,factory)}
    /// Pictures come back in memory.
    pub fn open_for(codec: Codec, factory: &str) -> Result<Self, ()> {Self::open_with(codec,factory,false)}
    pub fn reopen_copying(&self) -> Result<Self, ()> {Self::open_for(self.codec,&self.factory)}
    /// What it was opened with, to open it again (see `open_with`).
    pub fn setup(&self) -> (String, bool) {(self.factory.clone(), self.keep && crate::gpu::interop_usable())}
    pub(crate) fn open_with(codec: Codec, factory: &str, keep: bool) -> Result<Self, ()> {
        gst::init().map_err(|_| ())?;
        let format=if codec==Codec::Hevc {"h265"} else {"h264"};
        let output=if keep {"video/x-raw(memory:VAMemory),format=NV12"} else {"videoconvert ! video/x-raw,format=NV12"};
        let description = format!("appsrc name=input is-live=true format=time block=false max-buffers=8 caps=video/x-{format},stream-format=byte-stream,alignment=au ! {format}parse ! {factory} ! {output} ! appsink name=output sync=false max-buffers=1 drop=true enable-last-sample=false");
        let pipeline = gst::parse::launch(&description).map_err(|_| ())?.downcast::<gst::Pipeline>().map_err(|_| ())?;
        let input = pipeline.by_name("input").ok_or(())?.downcast::<AppSrc>().map_err(|_| ())?;
        let output = pipeline.by_name("output").ok_or(())?.downcast::<AppSink>().map_err(|_| ())?;
        let hardware = Self { codec, factory:factory.to_string(), keep, copies:Arc::default(), catching_up:false, pipeline, input, output, sequence:0, epoch:None, last_pts:None,
            asynchronous:false, pending:Arc::new(Mutex::new(VecDeque::new())), failed:Arc::new(AtomicBool::new(false)), progressed:Arc::new(AtomicBool::new(false)), warmed:Arc::new(AtomicBool::new(false)), since:Instant::now(),
            slow:Arc::new(AtomicBool::new(false)), times:Arc::default() };
        hardware.pipeline.set_state(gst::State::Playing).map_err(|_| ())?;
        Ok(hardware)
    }
    /// Deliver pictures from the pipeline's output thread. Input never waits for a
    /// particular frame, and a final picture is delivered even if input goes idle.
    pub fn enable_async_output(
        &mut self,
        deliver: impl Fn(u64, u64, Picture) + Send + Sync + 'static,
        wake_worker: impl Fn() + Send + Sync + 'static,
    ) {
        let wake_worker = Arc::new(wake_worker);
        let wake_bus = wake_worker.clone();
        let bus_failed = self.failed.clone();
        if let Some(bus) = self.pipeline.bus() {
            bus.set_sync_handler(move |_, message| {
                if message.type_() == gst::MessageType::Error {
                    bus_failed.store(true, Ordering::Release);
                    wake_bus();
                    return gst::BusSyncReply::Drop;
                }
                gst::BusSyncReply::Pass
            });
            if bus.pop_filtered(&[gst::MessageType::Error]).is_some() {
                self.failed.store(true, Ordering::Release);
            }
        }
        let pending=self.pending.clone();
        let failed=self.failed.clone();
        let progressed=self.progressed.clone();
        let warmed=self.warmed.clone();
        let slow=self.slow.clone();
        let times=self.times.clone();
        let keep=self.keep;
        let copies=self.copies.clone();
        self.output.set_callbacks(AppSinkCallbacks::builder().new_sample(move |sink| {
            let result=(|| {
                let sample=sink.pull_sample().map_err(|_| gst::FlowError::Error)?;
                let pts=sample.buffer().and_then(|b|b.pts()).ok_or(gst::FlowError::Error)?.nseconds();
                let mut kept=None;
                if keep {
                    if crate::gpu::interop_usable() {
                        kept=surface::Surface::take(&sample).map_err(|reason|crate::gpu::copy_from_now_on(&reason)).ok();
                    }
                    if kept.is_none() && !copies.swap(true,Ordering::AcqRel) {wake_worker();}
                }
                let image=match kept {
                    Some(surface)=>Picture::on_gpu(surface.size,Arc::new(surface)),
                    None=>picture(&sample).map_err(|_| gst::FlowError::Error)?,
                };
                let frame={
                    let mut queued=pending.lock().unwrap();
                    let at=queued.iter().position(|p|p.pts==pts).ok_or(gst::FlowError::Error)?;
                    queued.drain(..=at).last().unwrap()
                };
                progressed.store(true,Ordering::Relaxed);
                warmed.store(true,Ordering::Relaxed);
                let now = Instant::now();
                let exceeded = frame.timed && times.lock().unwrap().record(now, now.duration_since(frame.submitted) > frame.limit);
                if exceeded && !slow.swap(true, Ordering::AcqRel) {
                    wake_worker();
                }
                // Still broken from a lost frame: decoded, but not to be seen.
                if !frame.conceal {deliver(frame.generation,frame.capture_us,image);}
                Ok(gst::FlowSuccess::Ok)
            })();
            if result.is_err() { failed.store(true, Ordering::Release); wake_worker(); }
            result
        }).build());
        self.asynchronous=true;
    }
    /// Full, but still working through what it has.
    pub fn busy(&self)->bool {
        if !self.asynchronous || self.failed.load(Ordering::Relaxed) {return false;}
        let queued=self.pending.lock().unwrap();
        queued.len()>=8 && queued.front().is_some_and(|p|p.submitted.elapsed()<=self.patience())
    }
    /// How long the oldest frame may take before the decoder counts as stuck.
    fn patience(&self)->Duration {Duration::from_millis(if self.warmed.load(Ordering::Relaxed) {250} else {2000})}
    pub fn take_progress(&self)->bool {self.progressed.swap(false,Ordering::Relaxed)}
    /// No picture yet, in the first 3 s: a full queue then is the GPU starting up, not a stall.
    pub fn warming(&self)->bool {!self.warmed.load(Ordering::Relaxed) && self.since.elapsed()<Duration::from_secs(3)}
    pub(super) fn async_fault(&self) -> Option<AsyncFault> {
        if self.failed.load(Ordering::Acquire) {
            Some(AsyncFault::Device)
        } else if self.copies.load(Ordering::Acquire) {
            Some(AsyncFault::Copies)
        } else {
            self.slow.load(Ordering::Acquire).then_some(AsyncFault::Slow)
        }
    }
    pub fn reset(&mut self)->Result<(),()> {
        // READY stops streaming callbacks and flushes appsrc/appsink and the DPB.
        // Clear metadata only after those callbacks have stopped.
        if self.pipeline.set_state(gst::State::Ready).map_err(|_| ())? == gst::StateChangeSuccess::Async {return Err(());}
        self.pending.lock().unwrap().clear();
        self.failed.store(false,Ordering::Relaxed);
        self.progressed.store(false,Ordering::Relaxed);
        self.warmed.store(false,Ordering::Relaxed);
        self.since=Instant::now();
        self.slow.store(false,Ordering::Relaxed);
        self.times.lock().unwrap().0.clear();
        self.epoch=None;self.last_pts=None;
        self.pipeline.set_state(gst::State::Playing).map_err(|_| ())?;
        Ok(())
    }
    // The small capability probe uses the same pipeline with a bounded wait.
    pub fn decode(&mut self, bytes:&[u8]) -> Result<Option<Picture>, ()> {
        let capture=self.sequence*16_667;
        self.sequence+=1;
        self.decode_timed(bytes,capture,60,0,false).map_err(|_| ())
    }
    pub fn decode_timed(&mut self, bytes:&[u8], capture_us:u64, fps:u32, generation:u64, conceal:bool) -> Result<Option<Picture>, Failure> {
        if self.failed.load(Ordering::Relaxed) {return Err(Failure::Device);}
        if let Some(bus)=self.pipeline.bus() {
            if bus.pop_filtered(&[gst::MessageType::Error]).is_some() {return Err(Failure::Device);}
        }
        // Bound both encoded input and frames waiting for the GPU/readback. A repaired run of
        // frames arrives faster than the GPU takes them, so a full pipeline is waited for. One
        // that gives nothing back still triggers software fallback instead of growing RAM.
        let deadline=Instant::now()+Duration::from_millis(250);
        loop {
            let mut full=self.input.property::<u64>("current-level-buffers")>=8;
            if self.asynchronous {
                let queued=self.pending.lock().unwrap();
                if queued.front().is_some_and(|p|p.submitted.elapsed()>self.patience()) {return Err(Failure::Backpressure);}
                full|=queued.len()>=8;
            }
            if !full {break;}
            if self.failed.load(Ordering::Acquire) {return Err(Failure::Device);}
            if Instant::now()>=deadline {return Err(Failure::Backpressure);}
            std::thread::sleep(Duration::from_millis(1));
        }
        let epoch=*self.epoch.get_or_insert(capture_us);
        let pts=capture_us.saturating_sub(epoch).saturating_mul(1000)
            .max(self.last_pts.map_or(0,|p|p.saturating_add(1)));
        self.last_pts=Some(pts);
        let mut buffer=gst::Buffer::from_mut_slice(bytes.to_vec());
        let data=buffer.get_mut().ok_or(Failure::Device)?;
        data.set_pts(gst::ClockTime::from_nseconds(pts));
        data.set_duration(gst::ClockTime::from_nseconds(1_000_000_000/fps.clamp(1,240) as u64));
        if self.asynchronous {
            // Publish metadata before push_buffer: output may run immediately.
            self.pending.lock().unwrap().push_back(Pending{pts,capture_us,generation,conceal,timed:!self.catching_up,submitted:Instant::now(),limit:Duration::from_secs_f64(1.5 / fps.clamp(1,240) as f64)});
        }
        self.input.push_buffer(buffer).map_err(|_| Failure::Device)?;
        if self.asynchronous {return Ok(None);}
        self.output.try_pull_sample(gst::ClockTime::from_mseconds(100))
            .map(|sample|picture(&sample)).transpose().map_err(|_| Failure::Device)
    }
}
fn picture(sample:&gst::Sample)->Result<Picture,()> {
    let info=VideoInfo::from_caps(sample.caps().ok_or(())?).map_err(|_| ())?;
    let (w,h)=(info.width() as usize,info.height() as usize);
    if !crate::picture::valid(w,h) {return Err(());}
    let frame=VideoFrameRef::from_buffer_ref_readable(sample.buffer().ok_or(())?,&info).map_err(|_| ())?;
    let strides=frame.plane_stride();
    if strides[0]<0 || strides[1]<0 {return Err(());}
    let luma=frame.plane_data(0).map_err(|_| ())?;
    let chroma=frame.plane_data(1).map_err(|_| ())?;
    Picture::from_nv12([w,h],(luma,strides[0] as usize),(chroma,strides[1] as usize)).ok_or(())
}
impl Drop for Hardware {
    fn drop(&mut self) {let _=self.pipeline.set_state(gst::State::Null);}
}

/// A real decoded frame is required. Registry/plugin presence is insufficient.
pub fn probe() -> Option<&'static str> {
    gst::init().ok()?;
    let fixture = fixture();
    ["vah264dec","vaapih264dec"].into_iter().find(|factory| {
        gst::ElementFactory::find(factory).is_some() && verify(factory,&fixture)
    })
}
/// The installed VA-API decoder for HEVC. Some distributions leave it out of their drivers, and
/// the element can be there without the GPU having it: video::hevc() decodes a picture with it.
pub fn hevc_factory() -> Option<&'static str> {
    gst::init().ok()?;
    // Tests decode with a software element.
    #[cfg(test)]
    if let Some(factory)=super::tests::HEVC_FACTORY.get() {return Some(factory);}
    ["vah265dec","vaapih265dec"].into_iter().find(|factory|gst::ElementFactory::find(factory).is_some())
}
fn fixture() -> Vec<u8> {
    use openh264::{encoder::Encoder, formats::{RgbSliceU8,YUVBuffer}};
    let rgb:Vec<u8>=(0..128*128).flat_map(|_|[40,200,20]).collect();
    let yuv=YUVBuffer::from_rgb_source(RgbSliceU8::new(&rgb,(128,128)));
    Encoder::new().and_then(|mut e|e.encode(&yuv).map(|p|p.to_vec())).unwrap_or_default()
}
fn verify(factory:&str,fixture:&[u8]) -> bool {
    if fixture.is_empty() { return false; }
    let Ok(mut decoder)=Hardware::open_for(Codec::H264,factory) else { return false; };
    for _ in 0..4 {
        match decoder.decode(fixture) {
            Ok(Some(image)) => {
                let pixel=image.rgb_at(0,0,crate::picture::Matrix::Bt601);
                return image.size==[128,128] && [40i16,200,20].into_iter().zip(pixel).all(|(a,b)|(a-b as i16).abs()<20);
            }
            Ok(None) => {}, Err(_) => return false,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_driver_or_factory_is_not_reported_as_acceleration() {
        assert!(!verify("secpar_nonexistent_decoder",&fixture()));
    }
    #[test]
    fn a_run_of_frames_waits_for_the_decoder_instead_of_failing() {
        use std::sync::atomic::AtomicUsize;
        let mut decoder=Hardware::open("openh264dec").unwrap();
        let shown=Arc::new(AtomicUsize::new(0));let count=shown.clone();
        // Slower than the frames come in, as a graphics card is for a repaired run.
        decoder.enable_async_output(move|_,_,_|{std::thread::sleep(Duration::from_millis(5));count.fetch_add(1,Ordering::Relaxed);},||{});
        let picture=fixture();
        for i in 0..60u64 {assert!(decoder.decode_timed(&picture,i*16_667,60,0,false).is_ok(),"frame {i} was refused");}
        assert!(shown.load(Ordering::Relaxed)>=40);
    }
    #[test]
    fn gstreamer_path_decodes_real_fixture_without_a_gpu() {
        gst::init().unwrap();
        assert!(gst::ElementFactory::find("openh264dec").is_some(),"Test requires bundled OpenH264 plugin");
        assert!(verify("openh264dec",&fixture()));
    }
}
