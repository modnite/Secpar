//! macOS hands out silence and black pictures instead of an error when the person has not allowed
//! the microphone or the camera, so they are asked for before one is opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device {
    Microphone,
    Camera,
}

/// `Some(Ok)`: go on. `None`: not decided yet. `status` is an AVAuthorizationStatus.
fn answer(device: Device, status: isize) -> Option<Result<(), String>> {
    match status {
        0 => None,
        // Restricted by an administrator, or denied.
        1 | 2 => Some(Err(format!("{device:?} blocked in System Settings"))),
        _ => Some(Ok(())),
    }
}

/// Waits for the answer. False: `stop` came first.
fn wait(device: Device, status: impl Fn() -> isize, ask: impl FnOnce(), stop: impl Fn() -> bool) -> Result<bool, String> {
    let mut ask = Some(ask);
    loop {
        if stop() {
            return Ok(false);
        }
        if let Some(answer) = answer(device, status()) {
            return answer.map(|()| true);
        }
        if let Some(ask) = ask.take() {
            ask();
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Asks the person the first time, and waits for the answer. Not for the window's thread.
#[cfg(target_os = "macos")]
pub fn ask(device: Device, stop: impl Fn() -> bool) -> Result<bool, String> {
    wait(device, || system::status(device), || system::request(device), stop)
}

#[cfg(target_os = "macos")]
mod system {
    use super::Device;
    use objc2::{class, msg_send, rc::autoreleasepool, runtime::{AnyObject, Bool}};

    // SAFETY: constant NSStrings of the framework, there since macOS 10.7.
    #[link(name = "AVFoundation", kind = "framework")]
    unsafe extern "C" {
        static AVMediaTypeAudio: *const AnyObject;
        static AVMediaTypeVideo: *const AnyObject;
    }

    fn media(device: Device) -> *const AnyObject {
        // SAFETY: set by the framework before main and never changed.
        unsafe {
            match device {
                Device::Microphone => AVMediaTypeAudio,
                Device::Camera => AVMediaTypeVideo,
            }
        }
    }

    pub fn status(device: Device) -> isize {
        // SAFETY: a class method (macOS 10.14) that takes an NSString and returns an NSInteger.
        autoreleasepool(|_| unsafe { msg_send![class!(AVCaptureDevice), authorizationStatusForMediaType: media(device)] })
    }

    pub fn request(device: Device) {
        // The answer is read from [status], so the block does nothing on the system's thread. The
        // system keeps its own reference to it until then.
        let done = block2::RcBlock::new(|_: Bool| {});
        // SAFETY: a class method (macOS 10.14) that takes an NSString and a block with one BOOL.
        autoreleasepool(|_| unsafe {
            let _: () = msg_send![class!(AVCaptureDevice), requestAccessForMediaType: media(device), completionHandler: &*done];
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// The system's status, one after another.
    fn run(statuses: &[isize], stop_after: usize) -> (Result<bool, String>, u32) {
        let (at, asked) = (Cell::new(0), Cell::new(0));
        let status = || {
            at.set(at.get() + 1);
            statuses[(at.get() - 1).min(statuses.len() - 1)]
        };
        (wait(Device::Microphone, status, || asked.set(asked.get() + 1), || at.get() >= stop_after), asked.get())
    }

    #[test]
    fn asks_once_and_waits_for_the_answer() {
        assert_eq!(run(&[3], 9), (Ok(true), 0));
        assert_eq!(run(&[0, 0, 3], 9), (Ok(true), 1));
        let blocked = Err("Microphone blocked in System Settings".to_string());
        assert_eq!(run(&[2], 9), (blocked.clone(), 0));
        assert_eq!(run(&[1], 9), (blocked.clone(), 0));
        assert_eq!(run(&[0, 2], 9), (blocked, 1));
        assert_eq!(run(&[0], 3), (Ok(false), 1), "turned off before the answer");
        assert_eq!(answer(Device::Camera, 2), Some(Err("Camera blocked in System Settings".into())));
        assert_eq!(answer(Device::Camera, 7), Some(Ok(())), "a status not known yet does not block");
    }
}
