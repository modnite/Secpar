//! This device's camera, sent to the host while the stream runs (docs/stream-protocol.md, Camera):
//! the camera chosen in Settings or the stream bar, else the first found (through SDL: Media Foundation on Windows, AVFoundation on macOS; through
//! GStreamer's V4L2 source on Linux; DirectShow for Windows' virtual cameras, which Media Foundation never lists), cropped to 16:9, scaled to 1280x720 and sent as JPEG, up to
//! 30 a second. The host's virtual camera takes MJPEG as it is, so it never re-encodes.
#[cfg(not(target_os = "linux"))]
use sdl3_sys::{camera::*, init::*, pixels::*, surface::*};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

#[cfg(windows)]
mod dshow;

pub const WIDTH: u32 = 1280;
pub const HEIGHT: u32 = 720;
/// JPEG quality: about 60-120 KB a frame, light on Wi-Fi and plenty for a webcam picture.
const QUALITY: u8 = 70;
const MIN_GAP: Duration = Duration::from_millis(33);

/// The running camera. Dropping it stops capture and ends the frame feed.
pub struct Capture {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    problem: Arc<Mutex<Option<String>>>,
}

impl Capture {
    /// Starts capturing into `feed`: (frame number, `captureUs` u64 then JPEG). Problems (no
    /// camera, permission denied) show up in [Capture::problem] and capture stops.
    pub fn start(feed: mpsc::Sender<(u32, Vec<u8>)>, source: String) -> Capture {
        let stop = Arc::new(AtomicBool::new(false));
        let problem = Arc::new(Mutex::new(None));
        let thread = {
            let (stop, problem) = (stop.clone(), problem.clone());
            std::thread::Builder::new()
                .name("secpar-cam".into())
                .spawn(move || {
                    if let Err(error) = run(&feed, &source, &stop) {
                        secpar_client::connlog::note("cam", "client", &error, 0);
                        *problem.lock().unwrap() = Some(error);
                    }
                })
                .ok()
        };
        Capture { stop, thread, problem }
    }

    /// Why the camera stopped, once it has.
    pub fn problem(&self) -> Option<String> {
        self.problem.lock().unwrap().clone()
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The part of a `w` x `h` picture that is 16:9, centred.
pub(crate) fn crop(w: i32, h: i32) -> (i32, i32, i32, i32) {
    if w * 9 > h * 16 {
        let cw = h * 16 / 9;
        ((w - cw) / 2, 0, cw, h)
    } else {
        let ch = w * 9 / 16;
        (0, (h - ch) / 2, w, ch)
    }
}

#[cfg(not(target_os = "linux"))]
struct Sdl;
#[cfg(not(target_os = "linux"))]
impl Sdl {
    fn init() -> Result<Sdl, String> {
        // SAFETY: SDL counts subsystem users, so the gamepad thread's own use is unaffected.
        if unsafe { SDL_InitSubSystem(SDL_INIT_CAMERA) } {
            Ok(Sdl)
        } else {
            Err("The camera system could not start".into())
        }
    }
}
#[cfg(not(target_os = "linux"))]
impl Drop for Sdl {
    fn drop(&mut self) {
        unsafe { SDL_QuitSubSystem(SDL_INIT_CAMERA) };
    }
}

#[cfg(not(target_os = "linux"))]
struct Camera(*mut SDL_Camera);
#[cfg(not(target_os = "linux"))]
impl Drop for Camera {
    fn drop(&mut self) {
        unsafe { SDL_CloseCamera(self.0) };
    }
}

#[cfg(not(target_os = "linux"))]
struct Surface(*mut SDL_Surface);
#[cfg(not(target_os = "linux"))]
impl Drop for Surface {
    fn drop(&mut self) {
        unsafe { SDL_DestroySurface(self.0) };
    }
}

/// The cameras SDL sees, by id and name. Secpar's own virtual camera (on a computer that also
/// hosts) is left out: sending it back would loop.
#[cfg(not(target_os = "linux"))]
fn listed() -> Vec<(SDL_CameraID, String)> {
    let mut out = Vec::new();
    // SAFETY: the id list is SDL's allocation, freed once read; names are SDL's own strings.
    unsafe {
        let mut count = 0;
        let ids = SDL_GetCameras(&mut count);
        if ids.is_null() {
            return out;
        }
        for &id in std::slice::from_raw_parts(ids, count.max(0) as usize) {
            let name = SDL_GetCameraName(id);
            let name = if name.is_null() { String::new() } else { std::ffi::CStr::from_ptr(name).to_string_lossy().into_owned() };
            if !name.contains("Secpar Camera") {
                out.push((id, if name.is_empty() { "Camera".into() } else { name }));
            }
        }
        sdl3_sys::stdinc::SDL_free(ids.cast());
    }
    out
}

/// The cameras here, by name. On Windows, cameras only DirectShow has (OBS Virtual Camera, NVIDIA
/// Broadcast) follow the ones Media Foundation lists.
#[cfg(not(target_os = "linux"))]
pub fn cameras() -> Vec<String> {
    #[allow(unused_mut)]
    let mut names: Vec<String> = match Sdl::init() {
        Ok(_sdl) => listed().into_iter().map(|(_, name)| name).collect(),
        Err(_) => Vec::new(),
    };
    #[cfg(windows)]
    for name in dshow::cameras() {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

#[cfg(not(target_os = "linux"))]
fn run(feed: &mpsc::Sender<(u32, Vec<u8>)>, source: &str, stop: &AtomicBool) -> Result<(), String> {
    let _sdl = Sdl::init()?;
    let found = listed();
    #[cfg(windows)]
    if !found.iter().any(|(_, name)| !source.is_empty() && name == source) {
        // A virtual camera only DirectShow has; or, with none chosen and none in Media Foundation,
        // the first DirectShow one.
        let virtual_ones = dshow::cameras();
        let pick = if source.is_empty() { found.is_empty().then(|| virtual_ones.first().cloned()).flatten() } else { virtual_ones.iter().find(|n| *n == source).cloned() };
        if let Some(name) = pick {
            drop(_sdl);
            return dshow::run(&name, feed, stop);
        }
    }
    let first = match found.iter().find(|(_, name)| !source.is_empty() && name == source) {
        Some((id, _)) => *id,
        None => {
            if !source.is_empty() {
                secpar_client::connlog::note("cam", "client", &format!("{source} is not here; using the first camera"), 0);
            }
            found.first().map(|(id, _)| *id).ok_or("No camera found on this device")?
        }
    };
    // SAFETY: every pointer SDL hands out is checked and released by its guard.
    let camera = unsafe {
        // Ask for 720p at 30; SDL picks the nearest the camera has.
        let spec = SDL_CameraSpec {
            format: SDL_PIXELFORMAT_UNKNOWN,
            colorspace: Default::default(),
            width: WIDTH as i32,
            height: HEIGHT as i32,
            framerate_numerator: 30,
            framerate_denominator: 1,
        };
        let opened = SDL_OpenCamera(first, &spec);
        if opened.is_null() {
            let opened = SDL_OpenCamera(first, std::ptr::null());
            if opened.is_null() {
                return Err("The camera could not be opened".into());
            }
            Camera(opened)
        } else {
            Camera(opened)
        }
    };
    {
        // What the camera gives, so a log shows how far the camera got.
        let mut spec: SDL_CameraSpec = unsafe { std::mem::zeroed() };
        let name = unsafe { SDL_GetCameraName(SDL_GetCameraID(camera.0)) };
        let name = if name.is_null() { "camera".into() } else { unsafe { std::ffi::CStr::from_ptr(name) }.to_string_lossy().into_owned() };
        let text = if unsafe { SDL_GetCameraFormat(camera.0, &mut spec) } {
            format!("opened {name}: {}x{} format 0x{:08x} at {}/{} fps", spec.width, spec.height, spec.format.0 as u32, spec.framerate_numerator, spec.framerate_denominator.max(1))
        } else {
            format!("opened {name}")
        };
        secpar_client::connlog::note("cam", "client", &text, 0);
    }
    let started = Instant::now();
    let (mut number, mut last) = (0u32, None::<Instant>);
    while !stop.load(Ordering::Relaxed) {
        match unsafe { SDL_GetCameraPermissionState(camera.0) } {
            SDL_CAMERA_PERMISSION_STATE_DENIED => {
                return Err("This app may not use the camera. Allow it in the system's privacy settings.".into())
            }
            SDL_CAMERA_PERMISSION_STATE_APPROVED => {}
            _ => {
                // Waiting for the person to answer the system's question.
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
        }
        let mut stamp = 0u64;
        let frame = unsafe { SDL_AcquireCameraFrame(camera.0, &mut stamp) };
        if frame.is_null() {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        }
        let due = last.is_none_or(|t| t.elapsed() >= MIN_GAP);
        // SAFETY: the frame stays valid until it is released just after.
        let rgb = if due { unsafe { picture(frame) } } else { None };
        unsafe { SDL_ReleaseCameraFrame(camera.0, frame) };
        let Some(rgb) = rgb else { continue };
        if last.is_none() {
            secpar_client::connlog::note("cam", "client", "first picture", 0);
        }
        last = Some(Instant::now());
        let packet = encode(started.elapsed().as_micros() as u64, rgb.as_raw())?;
        match feed.try_send((number, packet)) {
            Ok(()) => number = number.wrapping_add(1),
            // The network is behind: this frame is skipped, the next one goes.
            Err(mpsc::error::TrySendError::Full(_)) => {}
            Err(mpsc::error::TrySendError::Closed(_)) => return Ok(()),
        }
    }
    Ok(())
}

/// One camera frame as the 1280x720 RGB picture that is sent, whatever the camera gives: NV12,
/// YUY2 or MJPG are first turned into plain RGB by SDL, then cropped and scaled here. SDL's own
/// blitters must never see a camera frame: they take YUV only partly, and an NV12 frame that is
/// already 1280x720 divides by zero inside SDL (the client closed the moment the camera came on).
#[cfg(not(target_os = "linux"))]
unsafe fn picture(frame: *mut SDL_Surface) -> Option<image::RgbImage> {
    let rgb = Surface(SDL_ConvertSurface(frame, SDL_PIXELFORMAT_RGB24));
    if rgb.0.is_null() {
        return None;
    }
    let (w, h, pitch) = ((*rgb.0).w, (*rgb.0).h, (*rgb.0).pitch as usize);
    if w < 1 || h < 1 || (*rgb.0).pixels.is_null() {
        return None;
    }
    let data = std::slice::from_raw_parts((*rgb.0).pixels as *const u8, pitch * h as usize);
    fit(w, h, pitch, data)
}

/// The middle 16:9 of a `w` x `h` RGB picture whose rows are `stride` bytes apart, as 1280x720.
fn fit(w: i32, h: i32, stride: usize, data: &[u8]) -> Option<image::RgbImage> {
    let (x, y, cw, ch) = crop(w, h);
    if cw < 1 || ch < 1 {
        return None;
    }
    let mut picture = image::RgbImage::new(cw as u32, ch as u32);
    for row in 0..ch as usize {
        let start = (y as usize + row) * stride + x as usize * 3;
        let line = data.get(start..start + cw as usize * 3)?;
        picture.as_mut()[row * cw as usize * 3..(row + 1) * cw as usize * 3].copy_from_slice(line);
    }
    Some(if (cw as u32, ch as u32) == (WIDTH, HEIGHT) {
        picture
    } else {
        image::imageops::resize(&picture, WIDTH, HEIGHT, image::imageops::FilterType::Triangle)
    })
}

/// JPEG of one 1280x720 RGB picture, after the 8-byte `captureUs`.
fn encode(capture_us: u64, rgb: &[u8]) -> Result<Vec<u8>, String> {
    let mut packet = capture_us.to_be_bytes().to_vec();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut packet, QUALITY)
        .encode(rgb, WIDTH, HEIGHT, image::ExtendedColorType::Rgb8)
        .map_err(|_| "The camera picture could not be encoded".to_string())?;
    Ok(packet)
}

/// Linux: the first V4L2 camera through GStreamer (already the Linux client's media stack), decoded
/// to RGB at up to 1280x720, then cropped to 16:9 and scaled here.
/// The V4L2 cameras here: (device node, name). A webcam's extra nodes (metadata) and Secpar's own
/// loopback camera on a computer that also hosts are left out. Names that repeat get their node.
#[cfg(target_os = "linux")]
fn listed() -> Vec<(String, String)> {
    let Ok(dir) = std::fs::read_dir("/sys/class/video4linux") else { return Vec::new() };
    let mut found: Vec<(u32, String, String)> = dir
        .flatten()
        .filter_map(|e| {
            let node = e.file_name().to_string_lossy().into_owned();
            let number: u32 = node.strip_prefix("video")?.parse().ok()?;
            let read = |f: &str| std::fs::read_to_string(e.path().join(f)).map(|s| s.trim().to_string()).unwrap_or_default();
            if read("index").parse::<u32>().unwrap_or(0) != 0 {
                return None;
            }
            let name = read("name");
            if name.contains("Secpar Camera") {
                return None;
            }
            Some((number, format!("/dev/{node}"), if name.is_empty() { "Camera".into() } else { name }))
        })
        .collect();
    found.sort();
    let names: Vec<String> = found.iter().map(|f| f.2.clone()).collect();
    found
        .into_iter()
        .map(|(_, path, name)| {
            let label = if names.iter().filter(|n| **n == name).count() > 1 { format!("{name} ({})", path.trim_start_matches("/dev/")) } else { name };
            (path, label)
        })
        .collect()
}

/// The cameras here, by name.
#[cfg(target_os = "linux")]
pub fn cameras() -> Vec<String> {
    listed().into_iter().map(|(_, name)| name).collect()
}

#[cfg(target_os = "linux")]
fn run(feed: &mpsc::Sender<(u32, Vec<u8>)>, source: &str, stop: &AtomicBool) -> Result<(), String> {
    gstreamer::init().map_err(|_| "The camera system could not start".to_string())?;
    let found = listed();
    let path = match found.iter().find(|(_, name)| !source.is_empty() && name == source) {
        Some((path, _)) => path.clone(),
        None => {
            if !source.is_empty() {
                secpar_client::connlog::note("cam", "client", &format!("{source} is not here; using the first camera"), 0);
            }
            found.first().map(|(path, _)| path.clone()).ok_or("No camera found on this device")?
        }
    };
    secpar_client::connlog::note("cam", "client", &format!("opening {path}"), 0);
    run_from(&format!("v4l2src device={path}"), feed, stop)
}

/// [run] from any GStreamer source description (tests use a test picture).
#[cfg(target_os = "linux")]
fn run_from(source: &str, feed: &mpsc::Sender<(u32, Vec<u8>)>, stop: &AtomicBool) -> Result<(), String> {
    use gstreamer::prelude::*;
    let pipeline = gstreamer::parse::launch(&format!(
        "{source} ! decodebin ! videoconvert ! videoscale ! videorate drop-only=true \
         ! video/x-raw,format=RGB,width=[1,1280],height=[1,720],pixel-aspect-ratio=1/1,framerate=[1/1,30/1] \
         ! appsink name=sink max-buffers=1 drop=true sync=false"
    ))
    .map_err(|_| "The camera system could not start (GStreamer's V4L2 or video plugins are missing)".to_string())?
    .downcast::<gstreamer::Pipeline>()
    .map_err(|_| "The camera system could not start".to_string())?;
    let sink = pipeline
        .by_name("sink")
        .and_then(|e| e.downcast::<gstreamer_app::AppSink>().ok())
        .ok_or("The camera system could not start")?;
    struct Running(gstreamer::Pipeline);
    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.0.set_state(gstreamer::State::Null);
        }
    }
    let running = Running(pipeline);
    running.0.set_state(gstreamer::State::Playing).map_err(|_| "The camera could not be opened".to_string())?;
    let started = Instant::now();
    let (mut number, mut last) = (0u32, None::<Instant>);
    while !stop.load(Ordering::Relaxed) {
        if let Some(message) = running.0.bus().and_then(|b| b.pop_filtered(&[gstreamer::MessageType::Error])) {
            if let gstreamer::MessageView::Error(e) = message.view() {
                let text = e.error().to_string();
                return Err(if text.to_lowercase().contains("permission") {
                    "This app may not use the camera. Check the camera's permissions.".into()
                } else {
                    format!("The camera stopped ({text})")
                });
            }
        }
        let Some(sample) = sink.try_pull_sample(gstreamer::ClockTime::from_mseconds(100)) else {
            if sink.is_eos() {
                return Err("The camera stopped".into());
            }
            continue;
        };
        if last.is_some_and(|t| t.elapsed() < MIN_GAP) {
            continue;
        }
        let (Some(buffer), Some(caps)) = (sample.buffer(), sample.caps()) else { continue };
        let Ok(info) = gstreamer_video::VideoInfo::from_caps(caps) else { continue };
        let Ok(map) = buffer.map_readable() else { continue };
        let (w, h, stride) = (info.width() as i32, info.height() as i32, info.stride()[0] as usize);
        let picture = fit(w, h, stride, &map);
        drop(map);
        let Some(picture) = picture else { continue };
        last = Some(Instant::now());
        let packet = encode(started.elapsed().as_micros() as u64, picture.as_raw())?;
        match feed.try_send((number, packet)) {
            Ok(()) => number = number.wrapping_add(1),
            Err(mpsc::error::TrySendError::Full(_)) => {}
            Err(mpsc::error::TrySendError::Closed(_)) => return Ok(()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::crop;

    /// SDL leaves its camera out of the build when video is off; then nothing can be sent.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn the_camera_system_is_built_in_and_starts() {
        let sdl = super::Sdl::init();
        assert!(sdl.is_ok(), "SDL was built without its camera: keep SDL's video subsystem on in Cargo.toml");
        let driver = unsafe { sdl3_sys::camera::SDL_GetCurrentCameraDriver() };
        assert!(!driver.is_null());
        let name = unsafe { std::ffi::CStr::from_ptr(driver) }.to_string_lossy().into_owned();
        assert_ne!(name, "dummy", "only SDL's dummy camera driver was built");
    }

    /// Every frame shape a camera gives turns into a 1280x720 picture without touching SDL's
    /// blitters: an NV12 frame of exactly 1280x720 once divided by zero inside SDL and closed the app.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn camera_frames_of_any_format_become_1280x720() {
        use sdl3_sys::{pixels::*, surface::*};
        let jpeg = {
            let mut out = Vec::new();
            let grey = vec![128u8; 1280 * 720 * 3];
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 70)
                .encode(&grey, 1280, 720, image::ExtendedColorType::Rgb8)
                .unwrap();
            out
        };
        for format in [SDL_PIXELFORMAT_NV12, SDL_PIXELFORMAT_YUY2, SDL_PIXELFORMAT_MJPG] {
            for (w, h) in [(1280, 720), (640, 480), (1920, 1080)] {
                let mut jpeg = jpeg.clone();
                let frame = unsafe {
                    if format == SDL_PIXELFORMAT_MJPG {
                        if (w, h) != (1280, 720) {
                            continue;
                        }
                        SDL_CreateSurfaceFrom(w, h, format, jpeg.as_mut_ptr().cast(), jpeg.len() as i32)
                    } else {
                        SDL_CreateSurface(w, h, format)
                    }
                };
                assert!(!frame.is_null(), "{} {w}x{h}", format.0);
                let picture = unsafe { super::picture(frame) };
                unsafe { SDL_DestroySurface(frame) };
                let picture = picture.unwrap_or_else(|| panic!("{} {w}x{h} gave no picture", format.0));
                assert_eq!(picture.dimensions(), (super::WIDTH, super::HEIGHT));
            }
        }
    }

    /// A 4:3 picture goes out as 16:9 JPEGs of 1280x720, numbered from 0.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_four_by_three_camera_is_sent_as_1280x720_jpeg() {
        gstreamer::init().unwrap();
        if gstreamer::ElementFactory::find("videotestsrc").is_none() {
            eprintln!("GStreamer's base plugins are not installed: skipped");
            return;
        }
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            let worker = s.spawn(|| super::run_from("videotestsrc is-live=true num-buffers=60 ! video/x-raw,width=640,height=480,framerate=30/1", &tx, &stop));
            let first = rx.blocking_recv().expect("a frame");
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            worker.join().unwrap().unwrap();
            assert_eq!(first.0, 0);
            let jpeg = &first.1[8..];
            assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
            let picture = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg).unwrap();
            assert_eq!((picture.width(), picture.height()), (super::WIDTH, super::HEIGHT));
        });
    }

    #[test]
    fn crops_to_the_middle_sixteen_by_nine() {
        assert_eq!(crop(1280, 720), (0, 0, 1280, 720));
        assert_eq!(crop(640, 480), (0, 60, 640, 360));
        assert_eq!(crop(1920, 800), (249, 0, 1422, 800));
    }
}
