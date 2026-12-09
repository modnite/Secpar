//! Screen capture + VideoToolbox H.264 encoding + system audio.
//! macOS only. WRITTEN WITHOUT A MAC TO COMPILE ON: treat as unverified until the
//! Mac runner builds it and a person has watched a stream.
//!
//! The app runs from macOS 10.15. ScreenCaptureKit (macOS 12.3+) captures where it exists; it is
//! weakly linked and only touched behind a version check. Older Macs capture with CGDisplayStream
//! (10.8+). System sound needs ScreenCaptureKit's audio (macOS 13+), so it is absent below that.
use crate::{
    annexb::avcc_to_annexb,
    convert::{fit_size, interleave_stereo},
    media::{now_us, AudioChunk, AudioSource, Frame, VideoSource},
};
use core_foundation::{
    base::{CFRelease, CFTypeRef, TCFType},
    boolean::CFBoolean,
    dictionary::{CFDictionary, CFDictionaryRef},
    number::CFNumber,
    string::{CFString, CFStringRef},
};
use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::{
    available, define_class, msg_send,
    rc::Retained,
    runtime::{NSObject, NSObjectProtocol, ProtocolObject},
    AllocAnyThread, DefinedClass,
};
use objc2_core_media::{CMSampleBuffer, CMTime, CMTimeFlags};
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCFrameStatus, SCShareableContent, SCStream, SCStreamConfiguration,
    SCStreamFrameInfoStatus, SCStreamOutput, SCStreamOutputType,
};
use std::{
    ffi::c_void,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};

#[repr(C)]
#[derive(Clone, Copy)]
struct Cmt {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}
type Callback = extern "C" fn(*mut c_void, *mut c_void, i32, u32, *mut c_void);
#[link(name = "VideoToolbox", kind = "framework")]
extern "C" {
    static kVTCompressionPropertyKey_RealTime: CFStringRef;
    static kVTCompressionPropertyKey_ProfileLevel: CFStringRef;
    static kVTCompressionPropertyKey_AllowFrameReordering: CFStringRef;
    static kVTCompressionPropertyKey_AverageBitRate: CFStringRef;
    static kVTCompressionPropertyKey_ExpectedFrameRate: CFStringRef;
    static kVTCompressionPropertyKey_MaxKeyFrameInterval: CFStringRef;
    static kVTProfileLevel_H264_High_AutoLevel: CFStringRef;
    static kVTEncodeFrameOptionKey_ForceKeyFrame: CFStringRef;
    static kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder: CFStringRef;
    fn VTCompressionSessionCreate(
        allocator: *const c_void,
        width: i32,
        height: i32,
        codec: u32,
        encoder_spec: CFDictionaryRef,
        source_attrs: CFDictionaryRef,
        compressed_allocator: *const c_void,
        callback: Callback,
        refcon: *mut c_void,
        out: *mut *mut c_void,
    ) -> i32;
    fn VTSessionSetProperty(session: *mut c_void, key: CFStringRef, value: CFTypeRef) -> i32;
    fn VTCompressionSessionPrepareToEncodeFrames(session: *mut c_void) -> i32;
    fn VTCompressionSessionEncodeFrame(
        session: *mut c_void,
        image: *mut c_void,
        pts: Cmt,
        duration: Cmt,
        props: CFDictionaryRef,
        frame_refcon: *mut c_void,
        flags_out: *mut u32,
    ) -> i32;
    fn VTCompressionSessionCompleteFrames(session: *mut c_void, until: Cmt) -> i32;
    fn VTCompressionSessionInvalidate(session: *mut c_void);
}
#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    static kCMSampleAttachmentKey_NotSync: CFStringRef;
    fn CMSampleBufferGetDataBuffer(sbuf: *mut c_void) -> *mut c_void;
    fn CMSampleBufferGetFormatDescription(sbuf: *mut c_void) -> *mut c_void;
    fn CMSampleBufferGetSampleAttachmentsArray(sbuf: *mut c_void, create: bool) -> *const c_void;
    fn CMBlockBufferGetDataPointer(
        buffer: *mut c_void,
        offset: usize,
        length_at_offset: *mut usize,
        total_length: *mut usize,
        data: *mut *mut u8,
    ) -> i32;
    fn CMSampleBufferGetImageBuffer(sbuf: *mut c_void) -> *mut c_void;
    fn CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
        sbuf: *mut c_void,
        size_needed: *mut usize,
        list: *mut c_void,
        list_size: usize,
        structure_allocator: *const c_void,
        block_allocator: *const c_void,
        flags: u32,
        block_out: *mut *mut c_void,
    ) -> i32;
    fn CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
        desc: *mut c_void,
        index: usize,
        set: *mut *const u8,
        size: *mut usize,
        count: *mut usize,
        nal_header_len: *mut i32,
    ) -> i32;
}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFArrayGetCount(array: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(array: *const c_void, index: isize) -> *const c_void;
    fn CFDictionaryContainsKey(dict: *const c_void, key: *const c_void) -> bool;
    fn CFDictionaryGetValue(dict: *const c_void, key: *const c_void) -> *const c_void;
    fn CFNumberGetValue(number: *const c_void, kind: isize, value: *mut c_void) -> bool;
}
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    static kCGDisplayStreamShowCursor: CFStringRef;
    static kCGDisplayStreamMinimumFrameTime: CFStringRef;
    static kCGDisplayStreamQueueDepth: CFStringRef;
    fn CGDisplayCopyDisplayMode(display: u32) -> *mut c_void;
    fn CGDisplayModeGetPixelWidth(mode: *mut c_void) -> usize;
    fn CGDisplayModeGetPixelHeight(mode: *mut c_void) -> usize;
    fn CGDisplayModeRelease(mode: *mut c_void);
    fn CGDisplayStreamCreateWithDispatchQueue(
        display: u32,
        width: usize,
        height: usize,
        pixel_format: i32,
        properties: CFDictionaryRef,
        queue: *mut c_void,
        handler: &block2::DynBlock<dyn Fn(i32, u64, *mut c_void, *mut c_void)>,
    ) -> *mut c_void;
    fn CGDisplayStreamStart(stream: *mut c_void) -> i32;
    fn CGDisplayStreamStop(stream: *mut c_void) -> i32;
}
#[link(name = "CoreVideo", kind = "framework")]
extern "C" {
    fn CVPixelBufferCreateWithIOSurface(
        allocator: *const c_void,
        surface: *mut c_void,
        attributes: CFDictionaryRef,
        out: *mut *mut c_void,
    ) -> i32;
}
const AVC1: u32 = 0x6176_6331;
/// kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange ('420v').
const NV12_VIDEO: u32 = 0x3432_3076;
/// kCGDisplayStreamFrameStatusFrameComplete.
const STREAM_FRAME_COMPLETE: i32 = 0;

/// Output callback: runs on a VideoToolbox thread. Never panics across the FFI boundary.
extern "C" fn on_encoded(refcon: *mut c_void, capture_us: *mut c_void, status: i32, _flags: u32, sbuf: *mut c_void) {
    if status != 0 || sbuf.is_null() || refcon.is_null() {
        return;
    }
    let tx = unsafe { &*(refcon as *const mpsc::SyncSender<Frame>) };
    let frame = std::panic::catch_unwind(|| unsafe { frame_from(sbuf, capture_us as usize as u64) });
    if let Ok(Some(frame)) = frame {
        let _ = tx.send(frame); // blocks when the network side is slow; SCK then drops raw frames
    }
}
unsafe fn frame_from(sbuf: *mut c_void, capture_us: u64) -> Option<Frame> {
    let block = CMSampleBufferGetDataBuffer(sbuf);
    let (mut at_offset, mut total, mut ptr) = (0usize, 0usize, std::ptr::null_mut::<u8>());
    if block.is_null() || CMBlockBufferGetDataPointer(block, 0, &mut at_offset, &mut total, &mut ptr) != 0 || ptr.is_null() || at_offset != total {
        return None; // non-contiguous buffers are not produced by VideoToolbox H.264
    }
    let attachments = CMSampleBufferGetSampleAttachmentsArray(sbuf, false);
    let key = attachments.is_null()
        || CFArrayGetCount(attachments) == 0
        || !CFDictionaryContainsKey(CFArrayGetValueAtIndex(attachments, 0), kCMSampleAttachmentKey_NotSync as *const c_void);
    let desc = CMSampleBufferGetFormatDescription(sbuf);
    let (mut sets, mut count, mut nal_len) = (Vec::new(), 0usize, 4i32);
    if key && !desc.is_null() {
        let (mut p, mut n) = (std::ptr::null(), 0usize);
        CMVideoFormatDescriptionGetH264ParameterSetAtIndex(desc, 0, &mut p, &mut n, &mut count, &mut nal_len);
        for i in 0..count {
            if CMVideoFormatDescriptionGetH264ParameterSetAtIndex(desc, i, &mut p, &mut n, &mut count, &mut nal_len) == 0 && !p.is_null() {
                sets.push(std::slice::from_raw_parts(p, n).to_vec());
            }
        }
    }
    let data = std::slice::from_raw_parts(ptr, total);
    Some(Frame { data: avcc_to_annexb(data, nal_len as usize, &sets, key)?, key, capture_us })
}

struct Encoder {
    session: *mut c_void,
    refcon: *mut mpsc::SyncSender<Frame>,
    force_key: AtomicBool,
    fps: i32,
}
// SAFETY: VTCompressionSession calls are documented as thread-safe; the raw pointers are
// owned exclusively by this struct and freed once in Drop.
unsafe impl Send for Encoder {}
unsafe impl Sync for Encoder {}
impl Encoder {
    fn new(w: u32, h: u32, fps: u32, kbps: u32, tx: mpsc::SyncSender<Frame>) -> Result<Self, String> {
        let refcon = Box::into_raw(Box::new(tx));
        let mut session = std::ptr::null_mut();
        let spec = unsafe {
            CFDictionary::from_CFType_pairs(&[(
                CFString::wrap_under_get_rule(kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder),
                CFBoolean::true_value(),
            )])
        };
        let status = unsafe {
            VTCompressionSessionCreate(std::ptr::null(), w as i32, h as i32, AVC1, spec.as_concrete_TypeRef(), std::ptr::null(), std::ptr::null(), on_encoded, refcon.cast(), &mut session)
        };
        if status != 0 || session.is_null() {
            drop(unsafe { Box::from_raw(refcon) });
            return Err("This Mac could not start the H.264 video encoder".into());
        }
        let this = Self { session, refcon, force_key: AtomicBool::new(true), fps: fps as i32 };
        unsafe {
            let set = |key: CFStringRef, value: CFTypeRef| VTSessionSetProperty(session, key, value);
            set(kVTCompressionPropertyKey_RealTime, CFBoolean::true_value().as_CFTypeRef());
            set(kVTCompressionPropertyKey_AllowFrameReordering, CFBoolean::false_value().as_CFTypeRef());
            set(kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_High_AutoLevel as CFTypeRef);
            set(kVTCompressionPropertyKey_AverageBitRate, CFNumber::from((kbps.clamp(500, 100_000) * 1000) as i32).as_CFTypeRef());
            set(kVTCompressionPropertyKey_ExpectedFrameRate, CFNumber::from(fps as i32).as_CFTypeRef());
            set(kVTCompressionPropertyKey_MaxKeyFrameInterval, CFNumber::from((fps * 2) as i32).as_CFTypeRef());
            if VTCompressionSessionPrepareToEncodeFrames(session) != 0 {
                return Err("This Mac could not prepare the H.264 video encoder".into());
            }
        }
        Ok(this)
    }
    fn encode(&self, pixel_buffer: *mut c_void, pts_us: u64) {
        let props = self.force_key.swap(false, Ordering::Relaxed).then(|| unsafe {
            CFDictionary::from_CFType_pairs(&[(CFString::wrap_under_get_rule(kVTEncodeFrameOptionKey_ForceKeyFrame), CFBoolean::true_value())])
        });
        let at = Cmt { value: pts_us as i64, timescale: 1_000_000, flags: 1, epoch: 0 };
        let dur = Cmt { value: 1, timescale: self.fps.max(1), flags: 1, epoch: 0 };
        let mut flags = 0u32;
        unsafe {
            VTCompressionSessionEncodeFrame(
                self.session,
                pixel_buffer,
                at,
                dur,
                props.as_ref().map_or(std::ptr::null(), |p| p.as_concrete_TypeRef()),
                pts_us as usize as *mut c_void,
                &mut flags,
            );
        }
    }
}
impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe {
            VTCompressionSessionCompleteFrames(self.session, Cmt { value: 0, timescale: 0, flags: 0, epoch: 0 });
            VTCompressionSessionInvalidate(self.session);
            CFRelease(self.session as CFTypeRef);
            drop(Box::from_raw(self.refcon));
        }
    }
}

// --- ScreenCaptureKit (macOS 12.3+) -------------------------------------------------------------

struct OutputIvars {
    encoder: Arc<Encoder>,
    audio: Option<mpsc::SyncSender<AudioChunk>>,
}
define_class!(
    // SAFETY: NSObject has no subclassing requirements and `Output` does not implement Drop.
    #[unsafe(super(NSObject))]
    #[name = "SecparStreamOutput"]
    #[ivars = OutputIvars]
    struct Output;

    unsafe impl NSObjectProtocol for Output {}

    unsafe impl SCStreamOutput for Output {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn did_output(&self, _stream: &SCStream, sample: &CMSampleBuffer, kind: SCStreamOutputType) {
            let sbuf = sample as *const CMSampleBuffer as *mut c_void;
            // Runs on the capture queue: never unwind into ScreenCaptureKit.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                if kind == SCStreamOutputType::Screen {
                    if frame_complete(sbuf) {
                        let pixels = CMSampleBufferGetImageBuffer(sbuf);
                        if !pixels.is_null() {
                            self.ivars().encoder.encode(pixels, now_us());
                        }
                    }
                } else if kind == SCStreamOutputType::Audio {
                    if let (Some(tx), Some(pcm)) = (&self.ivars().audio, audio_pcm(sbuf)) {
                        let _ = tx.try_send(AudioChunk { pcm, capture_us: now_us() }); // live audio: drop when behind
                    }
                }
            }));
        }
    }
);
impl Output {
    fn new(ivars: OutputIvars) -> Retained<Self> {
        let this = Self::alloc().set_ivars(ivars);
        unsafe { msg_send![super(this), init] }
    }
}

/// ScreenCaptureKit marks idle and blank frames; only complete ones are encoded.
unsafe fn frame_complete(sbuf: *mut c_void) -> bool {
    let attachments = CMSampleBufferGetSampleAttachmentsArray(sbuf, false);
    if attachments.is_null() || CFArrayGetCount(attachments) == 0 {
        return false;
    }
    let info = CFArrayGetValueAtIndex(attachments, 0);
    let status = CFDictionaryGetValue(info, SCStreamFrameInfoStatus as *const _ as *const c_void);
    let mut value: isize = -1;
    // kCFNumberNSIntegerType = 15.
    !status.is_null() && CFNumberGetValue(status, 15, (&mut value as *mut isize).cast()) && value == SCFrameStatus::Complete.0
}

#[repr(C)]
struct AudioBuffer {
    channels: u32,
    size: u32,
    data: *mut c_void,
}
/// Float PCM from an audio sample buffer, interleaved stereo.
unsafe fn audio_pcm(sbuf: *mut c_void) -> Option<Vec<f32>> {
    let mut needed = 0usize;
    CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(sbuf, &mut needed, std::ptr::null_mut(), 0, std::ptr::null(), std::ptr::null(), 0, std::ptr::null_mut());
    if needed < 4 {
        return None;
    }
    let mut storage = vec![0u64; needed.div_ceil(8)];
    let mut block = std::ptr::null_mut();
    // kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment = 1.
    let status = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(sbuf, std::ptr::null_mut(), storage.as_mut_ptr().cast(), needed, std::ptr::null(), std::ptr::null(), 1, &mut block);
    if status != 0 {
        return None;
    }
    // AudioBufferList: a u32 count, then the buffers (8-byte aligned after the count).
    let base = storage.as_ptr() as *const u8;
    let count = *(base as *const u32) as usize;
    let first = base.add(8) as *const AudioBuffer;
    let mut slices = Vec::with_capacity(count);
    for i in 0..count {
        let buffer = &*first.add(i);
        if !buffer.data.is_null() && (8 + (i + 1) * std::mem::size_of::<AudioBuffer>()) <= needed {
            slices.push(std::slice::from_raw_parts(buffer.data as *const u8, buffer.size as usize));
        }
    }
    let pcm = interleave_stereo(&slices);
    if !block.is_null() {
        CFRelease(block as CFTypeRef);
    }
    pcm
}

/// Sends a value from an Objective-C completion block to the waiting thread.
struct Sendable<T>(T);
// SAFETY: used only to hand a retained object or error out of a completion block to the one
// thread waiting for it.
unsafe impl<T> Send for Sendable<T> {}

fn shareable_content() -> Result<Retained<SCShareableContent>, String> {
    let (tx, rx) = mpsc::sync_channel(1);
    let block = RcBlock::new(move |content: *mut SCShareableContent, _error: *mut NSError| {
        let _ = tx.try_send(Sendable(unsafe { Retained::retain(content) }));
    });
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&block) };
    match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Sendable(Some(content))) => Ok(content),
        _ => Err("Screen Recording is not allowed for Secpar".into()),
    }
}

fn wait_for(start: impl FnOnce(&block2::DynBlock<dyn Fn(*mut NSError)>)) -> bool {
    let (tx, rx) = mpsc::sync_channel(1);
    let block = RcBlock::new(move |error: *mut NSError| {
        let _ = tx.try_send(error.is_null());
    });
    start(&block);
    rx.recv_timeout(Duration::from_secs(10)).unwrap_or(false)
}

struct Sck {
    stream: Retained<SCStream>,
    _output: Retained<Output>,
    _queue: DispatchRetained<DispatchQueue>,
}
impl Sck {
    fn start(display_id: u32, size: (u32, u32), fps: u32, encoder: &Arc<Encoder>, audio: Option<mpsc::SyncSender<AudioChunk>>) -> Result<Self, String> {
        let content = shareable_content()?;
        let display = unsafe { content.displays() }
            .iter()
            .find(|d| unsafe { d.displayID() } == display_id)
            .ok_or("The selected display is no longer available")?;
        let with_audio = audio.is_some();
        unsafe {
            let filter = SCContentFilter::initWithDisplay_excludingWindows(SCContentFilter::alloc(), &display, &NSArray::from_slice(&[]));
            let config = SCStreamConfiguration::new();
            config.setWidth(size.0 as usize);
            config.setHeight(size.1 as usize);
            config.setScalesToFit(true);
            config.setShowsCursor(true);
            config.setPixelFormat(NV12_VIDEO);
            config.setQueueDepth(4);
            config.setMinimumFrameInterval(CMTime { value: 1, timescale: fps.max(1) as i32, flags: CMTimeFlags(1), epoch: 0 });
            if with_audio {
                config.setCapturesAudio(true);
                config.setSampleRate(48000);
                config.setChannelCount(2);
                config.setExcludesCurrentProcessAudio(true);
            }
            let stream = SCStream::initWithFilter_configuration_delegate(SCStream::alloc(), &filter, &config, None);
            let output = Output::new(OutputIvars { encoder: encoder.clone(), audio });
            let queue = DispatchQueue::new("win.secpar.capture", None);
            let handler = ProtocolObject::from_ref(&*output);
            stream.addStreamOutput_type_sampleHandlerQueue_error(handler, SCStreamOutputType::Screen, Some(&queue)).map_err(|_| "Could not attach video capture")?;
            if with_audio {
                stream.addStreamOutput_type_sampleHandlerQueue_error(handler, SCStreamOutputType::Audio, Some(&queue)).map_err(|_| "Could not attach audio capture")?;
            }
            if !wait_for(|done| stream.startCaptureWithCompletionHandler(Some(done))) {
                return Err("Could not start screen capture. Check Screen Recording permission.".into());
            }
            Ok(Self { stream, _output: output, _queue: queue })
        }
    }
}
impl Drop for Sck {
    fn drop(&mut self) {
        let _ = wait_for(|done| unsafe { self.stream.stopCaptureWithCompletionHandler(Some(done)) });
    }
}

// --- CGDisplayStream (macOS 10.15 to 12.2) -------------------------------------------------------

struct Legacy {
    stream: *mut c_void,
    _handler: RcBlock<dyn Fn(i32, u64, *mut c_void, *mut c_void)>,
    _queue: DispatchRetained<DispatchQueue>,
}
impl Legacy {
    fn start(display_id: u32, size: (u32, u32), fps: u32, encoder: &Arc<Encoder>) -> Result<Self, String> {
        let encoder = encoder.clone();
        let handler: RcBlock<dyn Fn(i32, u64, *mut c_void, *mut c_void)> = RcBlock::new(move |status: i32, _time: u64, surface: *mut c_void, _update: *mut c_void| {
            if status != STREAM_FRAME_COMPLETE || surface.is_null() {
                return;
            }
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                let mut pixels = std::ptr::null_mut();
                if CVPixelBufferCreateWithIOSurface(std::ptr::null(), surface, std::ptr::null(), &mut pixels) == 0 && !pixels.is_null() {
                    encoder.encode(pixels, now_us());
                    CFRelease(pixels as CFTypeRef);
                }
            }));
        });
        let queue = DispatchQueue::new("win.secpar.capture", None);
        let properties = unsafe {
            CFDictionary::from_CFType_pairs(&[
                (CFString::wrap_under_get_rule(kCGDisplayStreamShowCursor), CFBoolean::true_value().as_CFType()),
                (CFString::wrap_under_get_rule(kCGDisplayStreamMinimumFrameTime), CFNumber::from(1.0 / fps.max(1) as f64).as_CFType()),
                (CFString::wrap_under_get_rule(kCGDisplayStreamQueueDepth), CFNumber::from(4i32).as_CFType()),
            ])
        };
        let stream = unsafe {
            CGDisplayStreamCreateWithDispatchQueue(
                display_id,
                size.0 as usize,
                size.1 as usize,
                NV12_VIDEO as i32,
                properties.as_concrete_TypeRef(),
                &*queue as *const DispatchQueue as *mut c_void,
                &handler,
            )
        };
        if stream.is_null() {
            return Err("Could not create the capture stream. Check Screen Recording permission.".into());
        }
        let this = Self { stream, _handler: handler, _queue: queue };
        if unsafe { CGDisplayStreamStart(stream) } != 0 {
            return Err("Could not start screen capture. Check Screen Recording permission.".into());
        }
        Ok(this)
    }
}
impl Drop for Legacy {
    fn drop(&mut self) {
        unsafe {
            CGDisplayStreamStop(self.stream);
            CFRelease(self.stream as CFTypeRef);
        }
    }
}

enum Source {
    Sck(Sck),
    Legacy(Legacy),
}

pub struct Capture {
    // Field order: the source stops before the encoder it feeds is dropped.
    _source: Source,
    encoder: Arc<Encoder>,
    frames: mpsc::Receiver<Frame>,
    size: (u32, u32),
    fps: u32,
}
// SAFETY: the Objective-C objects and the display stream are only started here and stopped in
// Drop; their callbacks run on their own dispatch queue.
unsafe impl Send for Capture {}
impl Capture {
    /// Blocking: shows no UI itself, but fails if Screen Recording is not allowed. System sound
    /// needs macOS 13; below that `audio` is ignored and no audio source is returned.
    pub fn start(display_id: u32, want: (u32, u32), fps: u32, kbps: u32, audio: bool) -> Result<(Self, Option<Audio>), String> {
        // Both capture paths scale to this size, so the encoder and the frames always match.
        let size = fit_size_for(display_id, want)?;
        let (tx, frames) = mpsc::sync_channel(8);
        let encoder = Arc::new(Encoder::new(size.0, size.1, fps, kbps, tx)?);
        let sound = audio && available!(macos = 13.0);
        let (audio_tx, audio_rx) = mpsc::sync_channel(64);
        let source = if available!(macos = 12.3) {
            Source::Sck(Sck::start(display_id, size, fps, &encoder, sound.then_some(audio_tx))?)
        } else {
            Source::Legacy(Legacy::start(display_id, size, fps, &encoder)?)
        };
        Ok((Self { _source: source, encoder, frames, size, fps }, sound.then_some(Audio(audio_rx))))
    }
}
/// The stream size for a display: its pixel size fitted into the requested size.
fn fit_size_for(display_id: u32, want: (u32, u32)) -> Result<(u32, u32), String> {
    unsafe {
        let mode = CGDisplayCopyDisplayMode(display_id);
        if mode.is_null() {
            return Err("The selected display is no longer available".into());
        }
        let (w, h) = (CGDisplayModeGetPixelWidth(mode) as u32, CGDisplayModeGetPixelHeight(mode) as u32);
        CGDisplayModeRelease(mode);
        Ok(fit_size(w.max(1), h.max(1), want.0, want.1))
    }
}
impl VideoSource for Capture {
    fn size(&self) -> (u32, u32) {
        self.size
    }
    fn fps(&self) -> u32 {
        self.fps
    }
    fn codec(&self) -> &'static str {
        "h264"
    }
    fn request_keyframe(&mut self) {
        self.encoder.force_key.store(true, Ordering::Relaxed);
    }
    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Frame>, String> {
        match self.frames.recv_timeout(timeout) {
            Ok(f) => Ok(Some(f)),
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            Err(_) => Err("Video capture ended".into()),
        }
    }
}
pub struct Audio(mpsc::Receiver<AudioChunk>);
impl AudioSource for Audio {
    fn next(&mut self, timeout: Duration) -> Result<Option<AudioChunk>, String> {
        match self.0.recv_timeout(timeout) {
            Ok(c) => Ok(Some(c)),
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            Err(_) => Err("System audio capture ended".into()),
        }
    }
}
