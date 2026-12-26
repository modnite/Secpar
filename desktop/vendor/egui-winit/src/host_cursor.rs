//! Secpar addition: shows an image the application supplies (a remote computer's pointer) as the
//! window's own OS cursor.
//!
//! winit makes custom cursors only from the event loop, which eframe keeps to itself. So the
//! application asks for a cursor here ([`show`] or [`hide`]), its event loop handler turns the
//! request into a winit cursor ([`realize`]), and the root viewport's
//! [`crate::State::handle_platform_output`] puts it on the window in place of egui's icon.
//! Everything runs on the UI thread, so the state is thread local.

use std::cell::RefCell;
use winit::event_loop::ActiveEventLoop;
use winit::window::CustomCursor;

/// Straight (unpremultiplied) RGBA pixels, `width` × `height`, with the hot spot in pixels.
pub struct Image {
    pub rgba: Vec<u8>,
    pub width: u16,
    pub height: u16,
    pub hotspot_x: u16,
    pub hotspot_y: u16,
    /// Pixels per point, for macOS, whose cursors are sized in points. See [`set_density`].
    pub density: f32,
}

thread_local! {
    static DENSITY: std::cell::Cell<Option<fn(f32)>> = const { std::cell::Cell::new(None) };
}

/// `set` is called with an image's density before its cursor is made, and with 1 after.
pub fn set_density(set: fn(f32)) {
    DENSITY.set(Some(set));
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Applied {
    Image(u64),
    Hidden,
}

pub(crate) enum Decision {
    /// egui chooses the cursor, as usual.
    Egui,
    /// The asked-for image is not made yet: keep what the window shows.
    Keep,
    Apply(Applied),
}

#[derive(Default)]
struct Shared {
    wanted: Option<Applied>,
    pending: Option<(u64, Image)>,
    made: Vec<(u64, CustomCursor)>,
}

thread_local!(static SHARED: RefCell<Shared> = RefCell::default());

/// Cursors kept for reuse: a few shapes at a few scales.
const KEEP: usize = 32;

/// Shows the image named `key` as the cursor. `make` runs only when no cursor for `key` is made
/// yet. Returns false while the cursor is still being made: the event loop makes it on its next
/// pass, so the caller asks for another frame.
pub fn show(key: u64, make: impl FnOnce() -> Option<Image>) -> bool {
    SHARED.with_borrow_mut(|s| {
        s.wanted = Some(Applied::Image(key));
        if s.made.iter().any(|(k, _)| *k == key) {
            return true;
        }
        if s.pending.as_ref().is_none_or(|(k, _)| *k != key) {
            s.pending = make().map(|image| (key, image));
            if s.pending.is_none() {
                // Nothing to show: let egui choose rather than wait forever.
                s.wanted = None;
                return true;
            }
        }
        false
    })
}

/// Hides the cursor over the window.
pub fn hide() {
    SHARED.with_borrow_mut(|s| s.wanted = Some(Applied::Hidden));
}

/// Gives the cursor back to egui.
pub fn clear() {
    SHARED.with_borrow_mut(|s| {
        s.wanted = None;
        s.pending = None;
    });
}

/// Makes the cursor asked for, if any. Call it from every event loop callback before eframe's.
/// Returns true when a cursor was made.
pub fn realize(event_loop: &ActiveEventLoop) -> bool {
    let Some((key, image)) = SHARED.with_borrow_mut(|s| s.pending.take()) else {
        return false;
    };
    let density = image.density;
    let source = match CustomCursor::from_rgba(
        image.rgba,
        image.width,
        image.height,
        image.hotspot_x.min(image.width.saturating_sub(1)),
        image.hotspot_y.min(image.height.saturating_sub(1)),
    ) {
        Ok(source) => source,
        Err(err) => {
            log::warn!("host cursor: {err}");
            SHARED.with_borrow_mut(|s| {
                if s.wanted == Some(Applied::Image(key)) {
                    s.wanted = None;
                }
            });
            return false;
        }
    };
    let set = DENSITY.get().filter(|_| density > 1.);
    if let Some(set) = set { set(density); }
    let cursor = event_loop.create_custom_cursor(source);
    if let Some(set) = set { set(1.); }
    SHARED.with_borrow_mut(|s| {
        s.made.retain(|(k, _)| *k != key);
        s.made.push((key, cursor));
        if s.made.len() > KEEP {
            s.made.remove(0);
        }
    });
    true
}

pub(crate) fn decide() -> Decision {
    SHARED.with_borrow(|s| match s.wanted {
        None => Decision::Egui,
        Some(Applied::Image(key)) if !s.made.iter().any(|(k, _)| *k == key) => Decision::Keep,
        Some(applied) => Decision::Apply(applied),
    })
}

pub(crate) fn cursor(key: u64) -> Option<CustomCursor> {
    SHARED.with_borrow_mut(|s| {
        let at = s.made.iter().position(|(k, _)| *k == key)?;
        // Most recently used last, so the oldest is dropped first.
        let entry = s.made.remove(at);
        let cursor = entry.1.clone();
        s.made.push(entry);
        Some(cursor)
    })
}
