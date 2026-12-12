//! This device's camera, sent to the host while the stream runs (docs/stream-protocol.md, Camera):
//! the first camera SDL finds (Media Foundation on Windows, AVFoundation on macOS, V4L2 or
//! PipeWire on Linux), cropped to 16:9, scaled to 1280x720 and sent as JPEG, up to 30 a second.
//! The host's virtual camera takes MJPEG as it is, so it never re-encodes.
use sdl3_sys::{camera::*, init::*, pixels::*, rect::SDL_Rect, surface::*};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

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
    pub fn start(feed: mpsc::Sender<(u32, Vec<u8>)>) -> Capture {
        let stop = Arc::new(AtomicBool::new(false));
        let problem = Arc::new(Mutex::new(None));
        let thread = {
            let (stop, problem) = (stop.clone(), problem.clone());
            std::thread::Builder::new()
                .name("secpar-cam".into())
                .spawn(move || {
                    if let Err(error) = run(&feed, &stop) {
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

struct Sdl;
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
impl Drop for Sdl {
    fn drop(&mut self) {
        unsafe { SDL_QuitSubSystem(SDL_INIT_CAMERA) };
    }
}

struct Camera(*mut SDL_Camera);
impl Drop for Camera {
    fn drop(&mut self) {
        unsafe { SDL_CloseCamera(self.0) };
    }
}

struct Surface(*mut SDL_Surface);
impl Drop for Surface {
    fn drop(&mut self) {
        unsafe { SDL_DestroySurface(self.0) };
    }
}

fn run(feed: &mpsc::Sender<(u32, Vec<u8>)>, stop: &AtomicBool) -> Result<(), String> {
    let _sdl = Sdl::init()?;
    // SAFETY: every pointer SDL hands out is checked and released by its guard.
    let camera = unsafe {
        let mut count = 0;
        let ids = SDL_GetCameras(&mut count);
        if ids.is_null() || count < 1 {
            if !ids.is_null() {
                sdl3_sys::stdinc::SDL_free(ids.cast());
            }
            return Err("No camera found on this device".into());
        }
        let first = *ids;
        sdl3_sys::stdinc::SDL_free(ids.cast());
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
    // The picture sent: always 1280x720 RGB, whatever the camera gives.
    let out = Surface(unsafe { SDL_CreateSurface(WIDTH as i32, HEIGHT as i32, SDL_PIXELFORMAT_RGB24) });
    if out.0.is_null() {
        return Err("Out of memory for the camera picture".into());
    }
    let started = Instant::now();
    let (mut number, mut last) = (0u32, None::<Instant>);
    let mut rgb = vec![0u8; (WIDTH * HEIGHT * 3) as usize];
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
        if due {
            // SAFETY: the frame stays valid until it is released below.
            let (x, y, w, h) = unsafe { crop((*frame).w, (*frame).h) };
            let src = SDL_Rect { x, y, w, h };
            let blitted = unsafe { SDL_BlitSurfaceScaled(frame, &src, out.0, std::ptr::null(), SDL_SCALEMODE_LINEAR) };
            if blitted {
                // SAFETY: `out` is ours; rows are `pitch` apart, 3 bytes a pixel.
                unsafe {
                    let pitch = (*out.0).pitch as usize;
                    let pixels = (*out.0).pixels as *const u8;
                    for row in 0..HEIGHT as usize {
                        let line = std::slice::from_raw_parts(pixels.add(row * pitch), WIDTH as usize * 3);
                        rgb[row * WIDTH as usize * 3..(row + 1) * WIDTH as usize * 3].copy_from_slice(line);
                    }
                }
            }
        }
        unsafe { SDL_ReleaseCameraFrame(camera.0, frame) };
        if !due {
            continue;
        }
        last = Some(Instant::now());
        let capture_us = started.elapsed().as_micros() as u64;
        let mut packet = capture_us.to_be_bytes().to_vec();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut packet, QUALITY)
            .encode(&rgb, WIDTH, HEIGHT, image::ExtendedColorType::Rgb8)
            .map_err(|_| "The camera picture could not be encoded".to_string())?;
        match feed.try_send((number, packet)) {
            Ok(()) => number = number.wrapping_add(1),
            // The network is behind: this frame is skipped, the next one goes.
            Err(mpsc::error::TrySendError::Full(_)) => {}
            Err(mpsc::error::TrySendError::Closed(_)) => return Ok(()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::crop;

    #[test]
    fn crops_to_the_middle_sixteen_by_nine() {
        assert_eq!(crop(1280, 720), (0, 0, 1280, 720));
        assert_eq!(crop(640, 480), (0, 60, 640, 360));
        assert_eq!(crop(1920, 800), (249, 0, 1422, 800));
    }
}
