//! Native hosting engine embedded in the one Secpar Linux desktop app.
/// Every line of this crate also goes to the hosting log (`hostlog`).
#[cfg(target_os = "linux")]
macro_rules! eprintln {
    ($($line:tt)*) => { $crate::hostlog::line(format_args!($($line)*)) };
}
#[cfg(target_os = "linux")]
pub mod hostlog;
#[cfg(target_os = "linux")]
mod power;
#[cfg(target_os = "linux")]
pub mod account;
#[cfg(target_os = "linux")]
pub mod backend;
#[cfg(target_os = "linux")]
pub mod capture;
#[cfg(target_os = "linux")]
mod convert;
#[cfg(target_os = "linux")]
mod clipboard;
#[cfg(all(test, target_os = "linux"))]
mod fake_va;
#[cfg(target_os = "linux")]
mod gpus;
#[cfg(target_os = "linux")]
pub mod files;
pub mod identity;
#[cfg(target_os = "linux")]
pub mod input;
#[cfg(target_os = "linux")]
pub mod lock;
#[cfg(target_os = "linux")]
pub mod media;
#[cfg(target_os = "linux")]
pub mod mic;
pub mod cam;
#[cfg(target_os = "linux")]
pub mod portal;
pub mod pointer;
#[cfg(target_os = "linux")]
pub mod pwscreen;
#[cfg(target_os = "linux")]
pub mod xcursor;
#[cfg(target_os = "linux")]
mod push;
pub mod rendezvous;
pub mod store;
#[cfg(target_os = "linux")]
pub mod stream;
#[cfg(target_os = "linux")]
pub mod thumb;
#[cfg(target_os = "linux")]
mod va_own;
#[cfg(target_os = "linux")]
pub mod uinput;
#[cfg(target_os = "linux")]
pub mod uhid;

#[cfg(target_os = "linux")]
pub fn now_us() -> u64 {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // CLOCK_MONOTONIC is also the clock used by portal/GStreamer timestamps.
    unsafe {
        libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t);
    }
    t.tv_sec as u64 * 1_000_000 + t.tv_nsec as u64 / 1000
}
