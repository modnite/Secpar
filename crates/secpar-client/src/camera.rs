//! What the camera's pictures should be now ([secpar_stream::camera::Rate]): the running stream sets
//! it, the capture reads it for each picture.
use secpar_stream::camera::{Step, STEPS};
use std::sync::atomic::{AtomicU32, Ordering};

static NOW: AtomicU32 = AtomicU32::new(pack(STEPS[0]));

const fn pack(step: Step) -> u32 {
    step.fps << 8 | step.quality as u32
}

pub fn set(step: Step) {
    NOW.store(pack(step), Ordering::Relaxed);
}

pub fn step() -> Step {
    let v = NOW.load(Ordering::Relaxed);
    Step { quality: v as u8, fps: v >> 8 }
}
