//! Mouse movement on a Mac goes to the host as macOS reports it, not with the next frame. Through the
//! window every report costs a redraw and waits its turn, up to 4 ms. Only plain movement over the
//! picture takes this way. Buttons, the wheel and everything near the stream's own controls go
//! through the window as before, and movement waits behind them so that nothing overtakes a click.
use eframe::egui::{Pos2, Rect, Vec2};
use serde_json::Value;

/// What the window allows until its next frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Way {
    #[default]
    Window,
    /// The mouse is locked: movement goes out as it is.
    Locked,
    /// The pointer is over the picture. `not`: controls drawn on it.
    Over { picture: Rect, not: Vec<Rect> },
}
#[derive(Default)]
pub struct Direct {
    way: Way,
    /// A button or the wheel went to the window, which hasn't handled it yet.
    behind: bool,
    rest: Vec2,
}
impl Direct {
    pub fn set(&mut self, way: Way) {
        if way != Way::Locked { self.rest = Vec2::ZERO; }
        self.way = way;
        self.behind = false;
    }
    pub fn click(&mut self) { self.behind = true; }
    /// What to send for one movement. None: the window has to see it.
    /// `clear`: nothing of the window's own lies over the picture there.
    pub fn moved(&mut self, delta: Vec2, at: Option<Pos2>, clear: impl FnOnce(Pos2) -> bool) -> Option<Vec<Value>> {
        if self.behind { return None; }
        match &self.way {
            Way::Window => None,
            Way::Locked => {
                self.rest += delta;
                let whole = Vec2::new(self.rest.x.trunc(), self.rest.y.trunc());
                self.rest -= whole;
                let (dx, dy) = ((whole.x as i32).clamp(-2000, 2000), (whole.y as i32).clamp(-2000, 2000));
                Some(if dx == 0 && dy == 0 { vec![] } else { vec![serde_json::json!({"t":"mouse.move","dx":dx,"dy":dy})] })
            }
            Way::Over { picture, not } => {
                let at = at.filter(|at| !not.iter().any(|r| r.contains(*at)))?;
                let message = crate::input::Input::absolute(at, *picture)?;
                clear(at).then(|| vec![message])
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub use system::{install, set};
#[cfg(target_os = "macos")]
mod system {
    use super::{Direct, Way};
    use eframe::egui::{Context, LayerId, Pos2, Vec2};
    use objc2::{class, msg_send, runtime::{AnyObject, Imp, Sel}, sel, Encode, Encoding};
    use secpar_client::session::Command;
    use std::cell::{Cell, RefCell};
    use tokio::sync::mpsc::Sender;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Point { x: f64, y: f64 }
    // SAFETY: the same layout as CGPoint.
    unsafe impl Encode for Point { const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]); }

    type SendEvent = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject);
    struct Hook { direct: Direct, ctx: Context, send: Option<Sender<Command>>, layer: Option<LayerId> }
    thread_local! {
        // Everything here happens on the window's thread.
        static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
        static WINDOW: Cell<Option<SendEvent>> = const { Cell::new(None) };
    }

    /// Sees each event before the window library does.
    unsafe extern "C-unwind" fn send_event(app: *mut AnyObject, sel: Sel, event: *mut AnyObject) {
        // SAFETY: a live NSEvent for the length of this call.
        if unsafe { taken(event) } { return; }
        if let Some(original) = WINDOW.get() { unsafe { original(app, sel, event) } }
    }
    unsafe fn taken(event: *mut AnyObject) -> bool {
        unsafe {
            let kind: usize = msg_send![event, r#type];
            HOOK.with(|hook| {
                // Busy only if AppKit sends an event from inside a frame: then the window takes it.
                let Ok(mut hook) = hook.try_borrow_mut() else { return false };
                let Some(hook) = hook.as_mut() else { return false };
                match kind {
                    // Buttons of all kinds and the wheel.
                    1..=4 | 22 | 25 | 26 => { hook.direct.click(); false }
                    // Moved, or dragged with any button.
                    5..=7 | 27 => {
                        let (dx, dy): (f64, f64) = (msg_send![event, deltaX], msg_send![event, deltaY]);
                        let at = position(event).map(|p| p / hook.ctx.zoom_factor());
                        let (ctx, layer) = (&hook.ctx, hook.layer);
                        let Some(send) = &hook.send else { return false };
                        let Some(messages) = hook.direct.moved(Vec2::new(dx as f32, dy as f32), at, |at| ctx.layer_id_at(at) == layer) else { return false };
                        messages.into_iter().all(|m| send.try_send(Command::Input(m)).is_ok())
                    }
                    _ => false,
                }
            })
        }
    }
    /// The pointer in points from the top left of the window it belongs to.
    unsafe fn position(event: *mut AnyObject) -> Option<Pos2> {
        unsafe {
            let window: *mut AnyObject = msg_send![event, window];
            if window.is_null() { return None; }
            let view: *mut AnyObject = msg_send![window, contentView];
            if view.is_null() { return None; }
            let at: Point = msg_send![event, locationInWindow];
            let none: *mut AnyObject = std::ptr::null_mut();
            let at: Point = msg_send![view, convertPoint: at, fromView: none];
            Some(Pos2::new(at.x as f32, at.y as f32))
        }
    }
    /// Once, after the window library has put its own handler in place.
    pub fn install(ctx: &Context) {
        if WINDOW.get().is_some() { return; }
        // SAFETY: NSApplication has sendEvent:, and the new handler has its signature.
        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let Some(method) = (*app).class().instance_method(sel!(sendEvent:)) else { return };
            let new: SendEvent = send_event;
            WINDOW.set(Some(std::mem::transmute::<Imp, SendEvent>(method.implementation())));
            method.set_implementation(std::mem::transmute::<SendEvent, Imp>(new));
        }
        HOOK.with(|hook| *hook.borrow_mut() = Some(Hook { direct: Direct::default(), ctx: ctx.clone(), send: None, layer: None }));
    }
    pub fn set(way: Way, send: Option<&Sender<Command>>, layer: Option<LayerId>) {
        HOOK.with(|hook| {
            let Ok(mut hook) = hook.try_borrow_mut() else { return };
            let Some(hook) = hook.as_mut() else { return };
            hook.direct.set(way);
            (hook.send, hook.layer) = (send.cloned(), layer);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{pos2, vec2};
    use serde_json::json;

    #[test]
    fn locked_movement_keeps_its_fractions() {
        let mut direct = Direct::default();
        direct.set(Way::Locked);
        assert_eq!(direct.moved(vec2(0.6, -3.), None, |_| true), Some(vec![json!({"t":"mouse.move","dx":0,"dy":-3})]));
        // The next frame sets the same way again.
        direct.set(Way::Locked);
        assert_eq!(direct.moved(vec2(0.6, 0.), None, |_| true), Some(vec![json!({"t":"mouse.move","dx":1,"dy":0})]));
        assert_eq!(direct.moved(vec2(0.2, 0.), None, |_| true), Some(vec![]));
    }
    #[test]
    fn nothing_overtakes_a_click() {
        let mut direct = Direct::default();
        direct.set(Way::Locked);
        direct.click();
        assert_eq!(direct.moved(vec2(5., 5.), None, |_| true), None);
        direct.set(Way::Locked);
        assert!(direct.moved(vec2(5., 5.), None, |_| true).is_some());
    }
    #[test]
    fn only_the_clear_picture_goes_past_the_window() {
        let mut direct = Direct::default();
        assert_eq!(direct.moved(vec2(1., 0.), Some(pos2(50., 50.)), |_| true), None);
        let picture = Rect::from_min_size(pos2(0., 20.), vec2(100., 100.));
        direct.set(Way::Over { picture, not: vec![Rect::from_min_size(pos2(0., 20.), vec2(10., 10.))] });
        assert_eq!(direct.moved(vec2(1., 0.), Some(pos2(50., 70.)), |_| true), Some(vec![json!({"t":"mouse.pos","x":0.5,"y":0.5})]));
        for (at, clear) in [(pos2(50., 70.), false), (pos2(5., 25.), true), (pos2(50., 10.), true)] {
            assert_eq!(direct.moved(vec2(1., 0.), Some(at), |_| clear), None, "{at:?}");
        }
        assert_eq!(direct.moved(vec2(1., 0.), None, |_| true), None);
    }
}
