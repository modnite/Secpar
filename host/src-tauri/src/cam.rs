//! A client's camera on this PC (docs/stream-protocol.md, Camera): a USB webcam made with VIIPER
//! (pad::VirtualCam) that Windows' own video driver lists as "Secpar Camera", fed with the JPEG
//! frames the client's CAM packets carry. Windows takes MJPEG as it is, so nothing is re-encoded.
use crate::pad::VirtualCam;
use secpar_host_core::cam::Assembler;
use std::sync::{Arc, Mutex};

/// One session's camera, shared with its stream's receive loop (CAM packets go here).
pub type Slot = Arc<Mutex<Option<Cam>>>;

/// Whether this PC can show a client's camera, and if not, why (Hosting settings).
pub fn status() -> (bool, &'static str) {
    if crate::pad::cam_available() {
        (true, "Apps see it as Secpar Camera")
    } else {
        (false, "Cameras from devices need the virtual device driver. Update or reinstall Secpar.")
    }
}

/// One client's camera. Dropping it removes the device from Windows.
pub struct Cam {
    usb: VirtualCam,
    frames: Assembler,
    shown: u64,
}

impl std::fmt::Debug for Cam {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Cam")
    }
}

impl Cam {
    /// Adds the device (about two seconds). `device` is the client's name, shown after "Secpar Camera".
    pub fn start(device: &str) -> Result<Cam, String> {
        let name: String = device.chars().filter(|c| c.is_alphanumeric() || " -_.'".contains(*c)).take(40).collect();
        let usb = VirtualCam::create(name.trim())?;
        crate::log::line(&format!("cam: Secpar Camera added for {}", if name.trim().is_empty() { "a device" } else { name.trim() }));
        Ok(Cam { usb, frames: Assembler::default(), shown: 0 })
    }

    /// One CAM packet: the header's frame number, piece and piece count, and its plaintext.
    pub fn push(&mut self, frame: u32, frag: u16, count: u16, payload: &[u8]) {
        if let Some(jpeg) = self.frames.push(frame, frag, count, payload) {
            self.usb.frame(&jpeg);
            self.shown += 1;
        }
    }
}

impl Drop for Cam {
    fn drop(&mut self) {
        crate::log::line(&format!("cam: Secpar Camera removed ({} frames shown, {} dropped)", self.shown, self.frames.dropped));
    }
}
