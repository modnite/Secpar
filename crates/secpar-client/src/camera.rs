//! What the camera's pictures should be now ([secpar_stream::camera::Rate]): the running stream sets
//! it, the capture reads it for each picture.
use secpar_stream::camera::{Step, STEPS};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

static NOW: AtomicUsize = AtomicUsize::new(0);
static VIDEO: AtomicBool = AtomicBool::new(false);
static FULL: AtomicBool = AtomicBool::new(false);

/// `video`: H.264 instead of JPEG.
pub fn set(step: Step, video: bool) {
    NOW.store(STEPS.iter().position(|s| *s == step).unwrap_or(0), Ordering::Relaxed);
    VIDEO.store(video, Ordering::Relaxed);
}

pub fn step() -> (Step, bool) {
    (STEPS[NOW.load(Ordering::Relaxed)], VIDEO.load(Ordering::Relaxed))
}

/// The host missed a picture that the next ones need.
pub fn ask_full() {
    FULL.store(true, Ordering::Relaxed);
}

/// Whether a full picture was asked for since the last call.
pub fn full_asked() -> bool {
    FULL.swap(false, Ordering::Relaxed)
}
