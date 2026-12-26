//! macOS hardware decoding through VideoToolbox (Apple Silicon media engine, Intel Quick Sync or
//! the Mac's GPU). The stream's Annex B access units are rewritten to length-prefixed samples, and
//! each frame comes back as limited-range NV12, the same picture the VA-API path hands to the
//! renderer. Until this existed every Mac decoded H.264 in software on the decode thread.
#![allow(non_upper_case_globals, non_snake_case)]
use super::faults::{after_decode, create_may_pass, Reaction};
use crate::picture::Picture;
use secpar_stream::frame::Codec;
use super::overlap::{Flight, Overlap, MOST};
use std::{ffi::c_void, ptr, sync::{Arc, Condvar, Mutex}, time::{Duration, Instant}};

type OSStatus = i32;
type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFAllocatorRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFNumberRef = *const c_void;
type CFBooleanRef = *const c_void;
type CMFormatDescriptionRef = *const c_void;
type CMBlockBufferRef = *mut c_void;
type CMSampleBufferRef = *mut c_void;
type VTDecompressionSessionRef = *mut c_void;
type CVImageBufferRef = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct CMTime { value: i64, timescale: i32, flags: u32, epoch: i64 }

type OutputCallback = extern "C" fn(*mut c_void, *mut c_void, OSStatus, u32, CVImageBufferRef, CMTime, CMTime);
#[repr(C)]
struct OutputCallbackRecord { callback: OutputCallback, refcon: *mut c_void }

#[repr(C)]
struct CFDictionaryKeyCallBacks { _private: [usize; 6] }
#[repr(C)]
struct CFDictionaryValueCallBacks { _private: [usize; 5] }

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFAllocatorDefault: CFAllocatorRef;
    static kCFBooleanTrue: CFBooleanRef;
    static kCFTypeDictionaryKeyCallBacks: CFDictionaryKeyCallBacks;
    static kCFTypeDictionaryValueCallBacks: CFDictionaryValueCallBacks;
    fn CFRelease(cf: CFTypeRef);
    fn CFDictionaryCreate(allocator: CFAllocatorRef, keys: *const CFTypeRef, values: *const CFTypeRef, count: isize,
        key_callbacks: *const CFDictionaryKeyCallBacks, value_callbacks: *const CFDictionaryValueCallBacks) -> CFDictionaryRef;
    fn CFNumberCreate(allocator: CFAllocatorRef, kind: isize, value: *const c_void) -> CFNumberRef;
    fn CFBooleanGetValue(boolean: CFBooleanRef) -> u8;
}
#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    fn CMVideoFormatDescriptionCreateFromH264ParameterSets(allocator: CFAllocatorRef, count: usize, pointers: *const *const u8,
        sizes: *const usize, nal_length_size: i32, out: *mut CMFormatDescriptionRef) -> OSStatus;
    fn CMVideoFormatDescriptionCreateFromHEVCParameterSets(allocator: CFAllocatorRef, count: usize, pointers: *const *const u8,
        sizes: *const usize, nal_length_size: i32, extensions: CFDictionaryRef, out: *mut CMFormatDescriptionRef) -> OSStatus;
    fn CMBlockBufferCreateWithMemoryBlock(structure_allocator: CFAllocatorRef, memory: *mut c_void, length: usize,
        block_allocator: CFAllocatorRef, custom_source: *const c_void, offset: usize, data_length: usize, flags: u32,
        out: *mut CMBlockBufferRef) -> OSStatus;
    fn CMBlockBufferReplaceDataBytes(source: *const c_void, destination: CMBlockBufferRef, offset: usize, length: usize) -> OSStatus;
    fn CMSampleBufferCreateReady(allocator: CFAllocatorRef, data: CMBlockBufferRef, format: CMFormatDescriptionRef, samples: isize,
        timing_entries: isize, timing: *const c_void, size_entries: isize, sizes: *const usize, out: *mut CMSampleBufferRef) -> OSStatus;
}
#[link(name = "VideoToolbox", kind = "framework")]
extern "C" {
    static kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder: CFStringRef;
    static kVTDecompressionPropertyKey_RealTime: CFStringRef;
    static kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder: CFStringRef;
    fn VTDecompressionSessionCreate(allocator: CFAllocatorRef, format: CMFormatDescriptionRef, decoder_specification: CFDictionaryRef,
        image_attributes: CFDictionaryRef, callback: *const OutputCallbackRecord, out: *mut VTDecompressionSessionRef) -> OSStatus;
    fn VTDecompressionSessionDecodeFrame(session: VTDecompressionSessionRef, sample: CMSampleBufferRef, flags: u32,
        frame_refcon: *mut c_void, info_out: *mut u32) -> OSStatus;
    fn VTDecompressionSessionWaitForAsynchronousFrames(session: VTDecompressionSessionRef) -> OSStatus;
    fn VTDecompressionSessionInvalidate(session: VTDecompressionSessionRef);
    fn VTSessionSetProperty(session: *mut c_void, key: CFStringRef, value: CFTypeRef) -> OSStatus;
    fn VTIsHardwareDecodeSupported(codec: u32) -> u8;
    fn VTSessionCopyProperty(session: *mut c_void, key: CFStringRef, allocator: CFAllocatorRef, out: *mut c_void) -> OSStatus;
}
#[link(name = "CoreVideo", kind = "framework")]
extern "C" {
    static kCVPixelBufferPixelFormatTypeKey: CFStringRef;
    static kCVPixelBufferIOSurfacePropertiesKey: CFStringRef;
    static kCVPixelBufferOpenGLCompatibilityKey: CFStringRef;
    fn CVPixelBufferRetain(buffer: CVImageBufferRef) -> CVImageBufferRef;
    fn CVPixelBufferRelease(buffer: CVImageBufferRef);
    fn CVPixelBufferGetIOSurface(buffer: CVImageBufferRef) -> *const c_void;
    fn CVPixelBufferGetWidthOfPlane(buffer: CVImageBufferRef, plane: usize) -> usize;
    fn CVPixelBufferLockBaseAddress(buffer: CVImageBufferRef, flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(buffer: CVImageBufferRef, flags: u64) -> i32;
    fn CVPixelBufferGetPixelFormatType(buffer: CVImageBufferRef) -> u32;
    fn CVPixelBufferGetWidth(buffer: CVImageBufferRef) -> usize;
    fn CVPixelBufferGetHeight(buffer: CVImageBufferRef) -> usize;
    fn CVPixelBufferGetBaseAddressOfPlane(buffer: CVImageBufferRef, plane: usize) -> *const u8;
    fn CVPixelBufferGetBytesPerRowOfPlane(buffer: CVImageBufferRef, plane: usize) -> usize;
    fn CVPixelBufferGetHeightOfPlane(buffer: CVImageBufferRef, plane: usize) -> usize;
}

/// '420v': 8-bit 4:2:0 bi-planar, video (limited) range. The renderer's shader expects exactly this.
const NV12_VIDEO_RANGE: u32 = u32::from_be_bytes(*b"420v");
const CF_NUMBER_SINT32: isize = 3;
const LOCK_READ_ONLY: u64 = 1;
const FRAME_DROPPED: u32 = 1 << 1;
/// kCMVideoCodecType_HEVC
const HEVC: u32 = u32::from_be_bytes(*b"hvc1");

pub enum Failure {
    Invalid,
    Device,
    /// The frame builds on a lost one.
    Missing,
    /// The hardware can't be had right now.
    Busy,
}

/// Whether this Mac's hardware decodes HEVC. Without it VideoToolbox decodes on the processor.
pub fn hevc_in_hardware() -> bool {
    // SAFETY: a plain query, there since macOS 10.13.
    unsafe { VTIsHardwareDecodeSupported(HEVC) != 0 }
}

/// What the output callback hands back for the frame being decoded.
#[derive(Default)]
struct Slot { status: OSStatus, picture: Option<Picture>, dropped: bool }

/// The stream a picture belongs to and when the host captured it.
#[derive(Clone, Copy, Default)]
pub struct Job { pub generation: u64, pub capture_us: u64 }
type Show = Arc<dyn Fn(Job, Picture) + Send + Sync>;
const ASYNCHRONOUS: u32 = 1;

/// What the callback works with: `slot` for a picture decoded by itself, the rest for overlapping ones.
#[derive(Default)]
struct Out { slot: Mutex<Slot>, flight: Mutex<Flight<Job>>, landed: Condvar, show: Mutex<Option<Show>> }

/// SAFETY: `image` is valid for the call.
unsafe fn picture(image: CVImageBufferRef) -> Option<Picture> {
    if crate::gpu::interop_usable() { Surface::take(image) } else { None }
        .map(|surface| Picture::on_gpu(surface.size, Arc::new(surface)))
        .or_else(|| read_nv12(image))
}

extern "C" fn on_output(refcon: *mut c_void, frame: *mut c_void, status: OSStatus, flags: u32, image: CVImageBufferRef, _pts: CMTime, _duration: CMTime) {
    // SAFETY: refcon is the Box<Out> owned by the session's Hardware, alive until invalidate, which
    // comes after the last overlapping picture.
    let out = unsafe { &*(refcon as *const Out) };
    if !frame.is_null() {
        // SAFETY: the image buffer is valid for the duration of the callback.
        let picture = if status == 0 && !image.is_null() { unsafe { picture(image) } } else { None };
        let job = out.flight.lock().unwrap().land(frame as usize, status == 0, picture.is_some());
        out.landed.notify_one();
        let show = out.show.lock().unwrap().clone();
        if let (Some(job), Some(picture), Some(show)) = (job, picture, show) { show(job, picture); }
        return;
    }
    let mut slot = out.slot.lock().unwrap();
    slot.status = status;
    slot.dropped = flags & FRAME_DROPPED != 0;
    if status == 0 && !image.is_null() {
        // SAFETY: the image buffer is valid for the duration of the callback.
        slot.picture = unsafe { picture(image) };
    }
}

/// A decoded picture left in the decoder's own buffer, held until the window is done with it. The
/// window draws from its IOSurface (gpu/surfaces.rs), so the pixels are never copied.
pub struct Surface { image: CVImageBufferRef, pub size: [usize; 2] }
// SAFETY: a CoreVideo buffer may be retained, read and released from any thread.
unsafe impl Send for Surface {}
unsafe impl Sync for Surface {}
impl Surface {
    /// None: not the expected format, or a buffer without an IOSurface. It is copied instead.
    unsafe fn take(image: CVImageBufferRef) -> Option<Self> {
        let size = [CVPixelBufferGetWidth(image), CVPixelBufferGetHeight(image)];
        if CVPixelBufferGetPixelFormatType(image) != NV12_VIDEO_RANGE || CVPixelBufferGetIOSurface(image).is_null()
            || !crate::picture::valid(size[0], size[1]) { return None; }
        Some(Self { image: CVPixelBufferRetain(image), size })
    }
    /// The picture in system memory, for the check at the start and when drawing fails.
    pub fn copy(&self) -> Option<Picture> {
        // SAFETY: `image` is retained by this value.
        unsafe { read_nv12(self.image) }
    }
    pub fn io_surface(&self) -> *const c_void {
        // SAFETY: as above; the IOSurface lives as long as its buffer.
        unsafe { CVPixelBufferGetIOSurface(self.image) }
    }
    pub fn plane_sizes(&self) -> [[u32; 2]; 2] {
        // SAFETY: as above, and both planes exist in this format.
        [0, 1].map(|plane| unsafe { [CVPixelBufferGetWidthOfPlane(self.image, plane) as u32, CVPixelBufferGetHeightOfPlane(self.image, plane) as u32] })
    }
}
impl Drop for Surface {
    // SAFETY: gives back the reference `take` added.
    fn drop(&mut self) { unsafe { CVPixelBufferRelease(self.image) } }
}

/// Copies the decoder's NV12 planes into a Picture while the buffer is locked.
unsafe fn read_nv12(image: CVImageBufferRef) -> Option<Picture> {
    if CVPixelBufferGetPixelFormatType(image) != NV12_VIDEO_RANGE { return None; }
    if CVPixelBufferLockBaseAddress(image, LOCK_READ_ONLY) != 0 { return None; }
    let (w, h) = (CVPixelBufferGetWidth(image), CVPixelBufferGetHeight(image));
    let planes = (0..2).map(|plane| {
        let base = CVPixelBufferGetBaseAddressOfPlane(image, plane);
        let stride = CVPixelBufferGetBytesPerRowOfPlane(image, plane);
        let rows = CVPixelBufferGetHeightOfPlane(image, plane);
        (!base.is_null()).then(|| (std::slice::from_raw_parts(base, stride * rows), stride))
    }).collect::<Option<Vec<_>>>();
    let picture = planes.and_then(|p| Picture::from_nv12([w, h], p[0], p[1]));
    CVPixelBufferUnlockBaseAddress(image, LOCK_READ_ONLY);
    picture
}

/// Annex B start-code-delimited NAL units (start codes removed).
fn units(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 { starts.push(i + 3); i += 3; } else { i += 1; }
    }
    starts.iter().enumerate().map(|(n, &start)| {
        let mut end = starts.get(n + 1).map_or(data.len(), |next| next - 3);
        // A four-byte start code leaves one zero behind; trailing zeros are not payload either.
        while end > start && data[end - 1] == 0 { end -= 1; }
        &data[start..end]
    }).filter(|unit| !unit.is_empty()).collect()
}

fn unit_type(codec: Codec, unit: &[u8]) -> u8 {
    match codec { Codec::Hevc => (unit[0] >> 1) & 0x3F, _ => unit[0] & 0x1F }
}
fn is_parameter_set(codec: Codec, kind: u8) -> bool {
    match codec { Codec::Hevc => (32..=34).contains(&kind), _ => kind == 7 || kind == 8 }
}

pub struct Hardware {
    session: VTDecompressionSessionRef,
    format: CMFormatDescriptionRef,
    parameter_sets: Vec<Vec<u8>>,
    codec: Codec,
    out: Box<Out>,
    overlap: Overlap,
    hardware: bool,
}
impl Hardware {
    pub fn open() -> Self {
        Self { session: ptr::null_mut(), format: ptr::null(), parameter_sets: Vec::new(), codec: Codec::H264,
            out: Box::default(), overlap: Overlap::default(), hardware: false }
    }
    /// True once a session exists and VideoToolbox reports it runs on the media engine or GPU.
    pub fn accelerated(&self) -> bool { self.hardware }
    /// Where overlapping pictures go, from VideoToolbox's own threads.
    pub fn show_with(&mut self, show: impl Fn(Job, Picture) + Send + Sync + 'static) { *self.out.show.lock().unwrap() = Some(Arc::new(show)); }
    /// Pictures come through `show_with` and not from `decode_next`.
    pub fn overlapping(&self) -> bool { self.overlap.on() }
    /// Waits for every overlapping picture. Returns whether one failed.
    fn land(&mut self) -> bool {
        if self.out.flight.lock().unwrap().len() > 0 && !self.session.is_null() {
            // SAFETY: an open session. The callbacks have returned when this does.
            unsafe { VTDecompressionSessionWaitForAsynchronousFrames(self.session); }
        }
        self.out.flight.lock().unwrap().clear()
    }
    /// Like `decode`, with up to three pictures at once where one at a time is nearly too slow.
    /// `alone`: the frame builds on a lost one, so its result matters now.
    pub fn decode_next(&mut self, codec: Codec, bytes: &[u8], job: Job, fps: u32, alone: bool) -> Result<Option<Picture>, Failure> {
        if self.overlap.on() {
            if !alone && !self.out.flight.lock().unwrap().failed() {
                match self.hand_over(codec, bytes, Some(job)) {
                    Ok(_) => return Ok(None),
                    Err(e) => { self.land(); self.overlap.stop(true); return Err(e); }
                }
            }
            let failed = self.land();
            self.overlap.stop(failed);
            if failed {
                secpar_client::connlog::note("video", "decoder", "one picture at a time again", 0);
                self.close();
                self.parameter_sets.clear();
                return Err(Failure::Invalid);
            }
        }
        let began = Instant::now();
        let decoded = self.decode(codec, bytes);
        if self.hardware && !alone && matches!(decoded, Ok(Some(_))) && self.out.show.lock().unwrap().is_some() && self.overlap.took(began.elapsed(), fps) {
            secpar_client::connlog::note("video", "decoder", "up to 3 pictures at once", 0);
        }
        decoded
    }
    fn close(&mut self) {
        self.land();
        unsafe {
            if !self.session.is_null() { VTDecompressionSessionInvalidate(self.session); CFRelease(self.session); }
            if !self.format.is_null() { CFRelease(self.format); }
        }
        self.session = ptr::null_mut();
        self.format = ptr::null();
    }
    fn create(&mut self, codec: Codec, sets: Vec<Vec<u8>>) -> Result<(), Failure> {
        self.close();
        let pointers: Vec<*const u8> = sets.iter().map(|s| s.as_ptr()).collect();
        let sizes: Vec<usize> = sets.iter().map(Vec::len).collect();
        unsafe {
            let mut format = ptr::null();
            let status = match codec {
                Codec::Hevc => CMVideoFormatDescriptionCreateFromHEVCParameterSets(kCFAllocatorDefault, sets.len(), pointers.as_ptr(), sizes.as_ptr(), 4, ptr::null(), &mut format),
                _ => CMVideoFormatDescriptionCreateFromH264ParameterSets(kCFAllocatorDefault, sets.len(), pointers.as_ptr(), sizes.as_ptr(), 4, &mut format),
            };
            if status != 0 || format.is_null() { return Err(Failure::Invalid); }
            self.format = format;
            let spec_keys = [kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder];
            let spec_values = [kCFBooleanTrue];
            let spec = CFDictionaryCreate(kCFAllocatorDefault, spec_keys.as_ptr(), spec_values.as_ptr(), 1, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
            let pixel_format = NV12_VIDEO_RANGE as i32;
            let number = CFNumberCreate(kCFAllocatorDefault, CF_NUMBER_SINT32, &pixel_format as *const i32 as *const c_void);
            // Buffers the window can draw from where they are.
            let shared = CFDictionaryCreate(kCFAllocatorDefault, ptr::null(), ptr::null(), 0, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
            let attr_keys = [kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferIOSurfacePropertiesKey, kCVPixelBufferOpenGLCompatibilityKey];
            let attr_values = [number, shared, kCFBooleanTrue];
            let attributes = CFDictionaryCreate(kCFAllocatorDefault, attr_keys.as_ptr(), attr_values.as_ptr(), 3, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
            let record = OutputCallbackRecord { callback: on_output, refcon: &*self.out as *const Out as *mut c_void };
            let mut session = ptr::null_mut();
            let status = VTDecompressionSessionCreate(kCFAllocatorDefault, format, spec, attributes, &record, &mut session);
            CFRelease(spec);
            CFRelease(attributes);
            CFRelease(shared);
            CFRelease(number);
            if status != 0 || session.is_null() {
                eprintln!("video_decoder videotoolbox codec={codec:?} refused={status}");
                return Err(if create_may_pass(status) { Failure::Busy } else { Failure::Device });
            }
            self.session = session;
            VTSessionSetProperty(session, kVTDecompressionPropertyKey_RealTime, kCFBooleanTrue);
            let mut using: CFBooleanRef = ptr::null();
            let known = VTSessionCopyProperty(session, kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder,
                kCFAllocatorDefault, &mut using as *mut CFBooleanRef as *mut c_void) == 0 && !using.is_null();
            self.hardware = known && { let yes = CFBooleanGetValue(using) != 0; CFRelease(using); yes };
            // Another program has the hardware: H.264 is lighter than HEVC on the processor.
            if codec == Codec::Hevc && known && !self.hardware { self.close(); return Err(Failure::Busy); }
        }
        self.codec = codec;
        self.parameter_sets = sets;
        eprintln!("video_decoder videotoolbox codec={codec:?} hardware={}", self.hardware);
        Ok(())
    }
    /// Decodes one access unit synchronously. Ok(None): no picture for this unit (dropped or
    /// still waiting for parameter sets).
    pub fn decode(&mut self, codec: Codec, bytes: &[u8]) -> Result<Option<Picture>, Failure> { self.hand_over(codec, bytes, None) }
    /// With `job`, returns once the decoder has the frame and no more than three are in it.
    fn hand_over(&mut self, codec: Codec, bytes: &[u8], job: Option<Job>) -> Result<Option<Picture>, Failure> {
        if codec == Codec::Av1 { return Err(Failure::Device); }
        let units = units(bytes);
        let sets: Vec<Vec<u8>> = units.iter().filter(|u| is_parameter_set(codec, unit_type(codec, u))).map(|u| u.to_vec()).collect();
        if !sets.is_empty() && (self.session.is_null() || sets != self.parameter_sets || codec != self.codec) {
            // VPS, SPS, PPS order for HEVC; SPS then PPS for H.264.
            let mut ordered = sets;
            ordered.sort_by_key(|u| unit_type(codec, u));
            self.create(codec, ordered)?;
        }
        if self.session.is_null() { return Err(Failure::Invalid); }
        let mut sample = Vec::with_capacity(bytes.len() + 16);
        for unit in units.iter().filter(|u| !is_parameter_set(codec, unit_type(codec, u))) {
            sample.extend_from_slice(&(unit.len() as u32).to_be_bytes());
            sample.extend_from_slice(unit);
        }
        if sample.is_empty() { return Ok(None); }
        if job.is_some() {
            let flight = self.out.flight.lock().unwrap();
            let (flight, waited) = self.out.landed.wait_timeout_while(flight, Duration::from_secs(1), |f| f.len() >= MOST).unwrap();
            if waited.timed_out() || flight.failed() { return Err(Failure::Invalid); }
        } else { *self.out.slot.lock().unwrap() = Slot::default(); }
        let status = unsafe {
            let mut block = ptr::null_mut();
            let status = CMBlockBufferCreateWithMemoryBlock(kCFAllocatorDefault, ptr::null_mut(), sample.len(), kCFAllocatorDefault,
                ptr::null(), 0, sample.len(), 1, &mut block);
            if status != 0 || block.is_null() { return Err(Failure::Device); }
            if CMBlockBufferReplaceDataBytes(sample.as_ptr() as *const c_void, block, 0, sample.len()) != 0 { CFRelease(block); return Err(Failure::Device); }
            let mut buffer = ptr::null_mut();
            let size = sample.len();
            let status = CMSampleBufferCreateReady(kCFAllocatorDefault, block, self.format, 1, 0, ptr::null(), 1, &size, &mut buffer);
            CFRelease(block);
            if status != 0 || buffer.is_null() { return Err(Failure::Device); }
            let mut info = 0u32;
            let number = job.map_or(0, |job| self.out.flight.lock().unwrap().leave(job));
            // By itself: the output callback has run when this returns.
            let status = VTDecompressionSessionDecodeFrame(self.session, buffer, if job.is_some() { ASYNCHRONOUS } else { 0 }, number as *mut c_void, &mut info);
            // Refused, so no callback comes for it.
            if status != 0 && job.is_some() { let mut flight = self.out.flight.lock().unwrap(); flight.land(number, false, false); }
            CFRelease(buffer);
            status
        };
        if job.is_some() { return if status == 0 { Ok(None) } else { Err(Failure::Invalid) }; }
        let mut slot = self.out.slot.lock().unwrap();
        // The call's own status first, then the frame's.
        let status = if status != 0 { status } else { slot.status };
        match after_decode(status) {
            Reaction::Fine => {}
            Reaction::Missing => return Err(Failure::Missing),
            Reaction::Reopen => {
                drop(slot);
                eprintln!("video_decoder videotoolbox status={status}, starting again at the next key frame");
                self.close();
                self.parameter_sets.clear();
                return Err(Failure::Invalid);
            }
        }
        if slot.dropped { return Ok(None); }
        Ok(slot.picture.take())
    }
}
impl Drop for Hardware {
    fn drop(&mut self) { self.close(); }
}

/// A real decode of a tiny stream. Framework presence alone proves nothing.
pub fn probe(packet: &[u8]) -> bool {
    let mut hardware = Hardware::open();
    matches!(hardware.decode(Codec::H264, packet), Ok(Some(_)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn splits_annex_b_with_both_start_code_lengths() {
        let data = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 4, 0];
        let units = units(&data);
        assert_eq!(units, vec![&[0x67, 1, 2][..], &[0x68, 3][..], &[0x65, 4][..]]);
    }
    #[test]
    fn decodes_real_h264_through_videotoolbox() {
        use openh264::{encoder::Encoder, formats::{RgbSliceU8, YUVBuffer}};
        let rgb: Vec<u8> = (0..320 * 240).flat_map(|i| [(i % 256) as u8, 120, 40]).collect();
        let yuv = YUVBuffer::from_rgb_source(RgbSliceU8::new(&rgb, (320, 240)));
        let mut encoder = Encoder::new().unwrap();
        let mut hardware = Hardware::open();
        let mut pictures = 0;
        for _ in 0..5 {
            let packet = encoder.encode(&yuv).unwrap().to_vec();
            if let Ok(Some(picture)) = hardware.decode(Codec::H264, &packet) {
                assert_eq!(picture.shown_size(), [320, 240]);
                pictures += 1;
            }
        }
        assert!(pictures >= 4, "VideoToolbox decoded {pictures} of 5 frames");
    }
    #[test]
    fn overlapping_pictures_all_come_in_order() {
        use openh264::{encoder::Encoder, formats::{RgbSliceU8, YUVBuffer}};
        let rgb: Vec<u8> = (0..320 * 240).flat_map(|i| [(i % 256) as u8, 120, 40]).collect();
        let yuv = YUVBuffer::from_rgb_source(RgbSliceU8::new(&rgb, (320, 240)));
        let mut encoder = Encoder::new().unwrap();
        let mut hardware = Hardware::open();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let to = seen.clone();
        hardware.show_with(move |job, picture| { assert_eq!(picture.shown_size(), [320, 240]); to.lock().unwrap().push(job.capture_us); });
        let packets: Vec<Vec<u8>> = (0..40).map(|_| encoder.encode(&yuv).unwrap().to_vec()).collect();
        assert!(matches!(hardware.decode(Codec::H264, &packets[0]), Ok(Some(_))));
        // A picture that took a second: no stream has that long.
        for _ in 0..60 { hardware.overlap.took(Duration::from_secs(1), 60); }
        assert!(hardware.overlapping());
        for (n, packet) in packets.iter().enumerate().skip(1) {
            assert!(matches!(hardware.decode_next(Codec::H264, packet, Job { generation: 1, capture_us: n as u64 }, 60, false), Ok(None)), "{n}");
        }
        assert!(!hardware.land());
        assert_eq!(*seen.lock().unwrap(), (1..40).collect::<Vec<u64>>());
        // A damaged frame ends it, and the next key frame starts again.
        let _ = hardware.decode_next(Codec::H264, &[0, 0, 0, 1, 0x65, 0xFF, 0xFF, 0xFF], Job::default(), 60, false);
        drop(hardware);
    }
}
