//! The window library makes a pointer image with one point for each pixel, so on a Retina display it
//! comes out enlarged and soft. While it makes one, this gives the image its size in points.
use objc2::{class, ffi::NSUInteger, msg_send, runtime::{AnyObject, Imp, Sel}, sel, Encode, Encoding};
use std::{cell::Cell, sync::OnceLock};

#[repr(C)]
#[derive(Clone, Copy)]
struct Pair { x: f64, y: f64 }
// SAFETY: a CGSize is two doubles in a row.
unsafe impl Encode for Pair { const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]); }
type Init = extern "C" fn(*mut AnyObject, Sel, *mut AnyObject, Pair) -> *mut AnyObject;

thread_local! {
    /// Pixels per point of the image being made; 1 leaves it alone.
    static DENSITY: Cell<f64> = const { Cell::new(1.) };
}
static ORIGINAL: OnceLock<Init> = OnceLock::new();

extern "C" fn init(this: *mut AnyObject, sel: Sel, image: *mut AnyObject, hotspot: Pair) -> *mut AnyObject {
    let Some(original) = ORIGINAL.get() else { return this };
    let density = DENSITY.get();
    if density <= 1. || image.is_null() { return original(this, sel, image, hotspot); }
    // SAFETY: an NSImage and its representations, whose size may be set to any value.
    unsafe {
        let size: Pair = msg_send![image, size];
        let size = Pair { x: size.x / density, y: size.y / density };
        let representations: *mut AnyObject = msg_send![image, representations];
        let count: NSUInteger = msg_send![representations, count];
        for i in 0..count {
            let one: *mut AnyObject = msg_send![representations, objectAtIndex: i];
            let _: () = msg_send![one, setSize: size];
        }
        let _: () = msg_send![image, setSize: size];
    }
    original(this, sel, image, Pair { x: hotspot.x / density, y: hotspot.y / density })
}

/// Called on the main thread before a pointer image is made, and with 1 after it.
pub fn density(density: f32) {
    if density > 1. && ORIGINAL.get().is_none() {
        // SAFETY: NSCursor has this method with this signature, and the original is known before
        // the new one is in place.
        unsafe {
            let Some(method) = class!(NSCursor).instance_method(sel!(initWithImage:hotSpot:)) else { return };
            let new: Init = init;
            let _ = ORIGINAL.set(std::mem::transmute::<Imp, Init>(method.implementation()));
            method.set_implementation(std::mem::transmute::<Init, Imp>(new));
        }
    }
    DENSITY.set(density as f64);
}
