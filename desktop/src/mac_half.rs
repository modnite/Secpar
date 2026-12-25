//! Draws a Retina window with one pixel per point and lets macOS enlarge it, for old Intel graphics
//! that can't fill the whole size in time. Only during a stream that has no more detail than that, and
//! only once drawing was measured slow (video/pace/trial.rs).

/// Whether the smaller size shows all of the stream. `window`: its size in points.
fn enough(scale: f64, window: [f64; 2], stream: [usize; 2]) -> bool {
    scale >= 2. && stream[0] > 0 && stream[0] as f64 <= window[0] * 1.05 && stream[1] as f64 <= window[1] * 1.05
}

#[cfg(target_os = "macos")]
pub use window::Half;
#[cfg(target_os = "macos")]
mod window {
    use objc2::{class, ffi, msg_send, runtime::{AnyClass, AnyObject, Imp, Sel}, sel, Encode, Encoding};
    use std::sync::{atomic::{AtomicBool, Ordering::Relaxed}, OnceLock};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Pair { x: f64, y: f64 }
    // SAFETY: a CGPoint is two doubles in a row.
    unsafe impl Encode for Pair { const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]); }
    // SAFETY: a CGSize is two doubles in a row.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Size { x: f64, y: f64 }
    unsafe impl Encode for Size { const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]); }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Rect { at: Pair, size: Size }
    // SAFETY: a CGRect is a CGPoint and a CGSize.
    unsafe impl Encode for Rect { const ENCODING: Encoding = Encoding::Struct("CGRect", &[Pair::ENCODING, Size::ENCODING]); }

    static ON: AtomicBool = AtomicBool::new(false);
    type Scale = extern "C" fn(*mut AnyObject, Sel) -> f64;
    static REAL: OnceLock<Scale> = OnceLock::new();

    /// What the window library reads for everything it counts in pixels.
    extern "C" fn scale(this: *mut AnyObject, sel: Sel) -> f64 {
        if ON.load(Relaxed) { 1. } else { REAL.get().map_or(1., |real| real(this, sel)) }
    }

    #[derive(Default)]
    pub struct Half { usable: Option<bool>, on: bool }
    impl Half {
        /// Each frame, on the main thread. `streaming`: the size of the stream on screen.
        pub fn update(&mut self, streaming: Option<[usize; 2]>) {
            let usable = *self.usable.get_or_insert_with(|| cfg!(target_arch = "x86_64") && !crate::video::translated() && std::env::var_os("SECPAR_FULL_SIZE").is_none());
            if !usable || streaming.is_none() && !self.on { return; }
            // SAFETY: main-thread AppKit reads; both objects are checked.
            unsafe {
                let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
                let window: *mut AnyObject = msg_send![app, mainWindow];
                if window.is_null() { return; }
                let view: *mut AnyObject = msg_send![window, contentView];
                if view.is_null() { return; }
                let screen: *mut AnyObject = msg_send![window, screen];
                let real: f64 = if screen.is_null() { 1. } else { msg_send![screen, backingScaleFactor] };
                let frame: Rect = msg_send![view, frame];
                let possible = streaming.is_some_and(|stream| super::enough(real, [frame.size.x, frame.size.y], stream));
                let want = crate::video::smaller(possible);
                if want != self.on && self.set(want, window, view) {
                    secpar_client::connlog::note("video", "window", if want { "drawn at half size" } else { "drawn at full size" }, 0);
                }
            }
        }
        /// SAFETY: the window library's own window and view, on the main thread.
        unsafe fn set(&mut self, on: bool, window: *mut AnyObject, view: *mut AnyObject) -> bool {
            if REAL.get().is_none() {
                let class: &AnyClass = (*window).class();
                // Only the window library's window: its class, never AppKit's.
                if class == class!(NSWindow) || class == class!(NSPanel) { self.usable = Some(false); return false; }
                let Some(method) = class.instance_method(sel!(backingScaleFactor)) else { self.usable = Some(false); return false };
                let _ = REAL.set(std::mem::transmute::<Imp, Scale>(method.implementation()));
                let new = std::mem::transmute::<Scale, Imp>(scale as Scale);
                if !ffi::class_addMethod((class as *const AnyClass).cast_mut(), sel!(backingScaleFactor), new, c"d@:".as_ptr()).as_bool() {
                    self.usable = Some(false);
                    return false;
                }
            }
            self.on = on;
            ON.store(on, Relaxed);
            let _: () = msg_send![view, setWantsBestResolutionOpenGLSurface: !on];
            // The window library asks for the scale again and sizes the surface by it.
            let delegate: *mut AnyObject = msg_send![window, delegate];
            let none: *mut AnyObject = std::ptr::null_mut();
            if !delegate.is_null() { let _: () = msg_send![delegate, windowDidChangeBackingProperties: none]; }
            true
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_stream_that_fits() {
        assert!(super::enough(2., [1920., 1080.], [1920, 1080]));
        assert!(super::enough(2., [2560., 1440.], [1920, 1080]));
        assert!(!super::enough(2., [1920., 1080.], [2560, 1440]));
        assert!(!super::enough(1., [1920., 1080.], [1280, 720]), "nothing to halve");
        assert!(!super::enough(2., [1920., 1080.], [0, 0]));
    }
}
