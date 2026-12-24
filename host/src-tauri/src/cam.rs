//! A client's camera on this PC (docs/stream-protocol.md, Camera): a USB webcam made with VIIPER
//! (pad::VirtualCam) that Windows' own video driver lists as "Secpar Camera", fed with what the
//! client's CAM packets carry. Windows takes MJPEG, so JPEG frames go through as they are and H.264
//! ones are encoded again.
use crate::pad::VirtualCam;
use secpar_host_core::cam::{size, Input, Picture};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// One session's camera, shared with its stream's receive loop (CAM packets go here).
pub type Slot = Arc<Mutex<Option<Cam>>>;

/// Whether this PC can show a client's camera, and if not, why (Hosting settings).
pub fn status() -> (bool, &'static str) {
    if crate::pad::cam_available() {
        (true, "Apps see it as Secpar Camera")
    } else {
        (false, "Cameras need the virtual device driver. Update or reinstall Secpar.")
    }
}

/// The quality H.264 pictures are encoded again with: high, as they only cross this PC.
const QUALITY: u8 = 85;

/// One client's camera. Dropping it removes the device from Windows.
pub struct Cam {
    input: Input,
    shown: Arc<AtomicU64>,
    ask: Box<dyn Fn() + Send>,
    /// 1080, or None for 720.
    pub height: Option<u32>,
}

impl std::fmt::Debug for Cam {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Cam")
    }
}

impl Cam {
    /// Adds the device (about two seconds). `device` is the client's name, shown after "Secpar Camera".
    /// `ask` asks the client for a full picture.
    pub fn start(device: &str, height: Option<u32>, ask: impl Fn() + Send + 'static) -> Result<Cam, String> {
        let name: String = device.chars().filter(|c| c.is_alphanumeric() || " -_.'".contains(*c)).take(40).collect();
        let usb = VirtualCam::create(name.trim(), height.is_some())?;
        let (w, h) = size(height);
        crate::log::line(&format!("cam: Secpar Camera {w}x{h} added for {}", if name.trim().is_empty() { "a device" } else { name.trim() }));
        let shown = Arc::new(AtomicU64::new(0));
        let count = shown.clone();
        let mut video = false;
        let input = Input::start(move |picture| {
            let jpeg = match picture {
                Picture::Jpeg(jpeg) => jpeg,
                Picture::Planes(p) if (p.w, p.h) == (w as usize, h as usize) => {
                    if !std::mem::replace(&mut video, true) {
                        crate::log::line("cam: arrives as H.264");
                    }
                    let Some(jpeg) = p.jpeg(QUALITY) else { return };
                    jpeg
                }
                Picture::Planes(_) => return,
            };
            usb.frame(&jpeg);
            count.fetch_add(1, Ordering::Relaxed);
        })?;
        Ok(Cam { input, shown, ask: Box::new(ask), height })
    }

    /// One CAM packet: the header's frame number, piece and piece count, and its plaintext.
    pub fn push(&mut self, frame: u32, frag: u16, count: u16, payload: &[u8]) {
        if self.input.push(frame, frag, count, payload) {
            (self.ask)();
        }
    }
}

impl Drop for Cam {
    fn drop(&mut self) {
        let frames = &self.input.frames;
        crate::log::line(&format!("cam: Secpar Camera removed ({} frames shown, {} dropped, {} saved by spare packets)", self.shown.load(Ordering::Relaxed), frames.dropped, frames.saved));
    }
}
