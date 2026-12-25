//! A stylus on the device. Hosts pass it on as a pen, with pressure and tilt, where they can, and as
//! the mouse everywhere else.
use crate::proto::ClientMsg;
use serde::Deserialize;

/// How hard a pen can press.
pub const FULL: u16 = 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Pen {
    /// Fractions of the picture.
    pub x: f64,
    pub y: f64,
    /// 0 to [`FULL`].
    pub p: u16,
    /// How it leans, in degrees: right and towards the user are positive.
    pub tx: i32,
    pub ty: i32,
    /// Near enough to be seen. False once: it left.
    pub on: bool,
    pub down: bool,
    /// Its button.
    pub b: bool,
    /// The eraser end.
    pub e: bool,
}

impl Pen {
    pub fn sanitize(self) -> Self {
        let unit = |v: f64| if v.is_finite() { v.clamp(0., 1.) } else { 0. };
        Pen {
            x: unit(self.x),
            y: unit(self.y),
            p: self.p.min(FULL),
            tx: self.tx.clamp(-90, 90),
            ty: self.ty.clamp(-90, 90),
            down: self.down && self.on,
            ..self
        }
    }
}

/// The pen as a mouse: the tip is the left button, with the pen's button held the right one.
#[derive(Default)]
pub struct AsMouse {
    held: Option<&'static str>,
}

impl AsMouse {
    pub fn events(&mut self, pen: &Pen) -> Vec<ClientMsg> {
        let mut out = Vec::new();
        if pen.on {
            out.push(ClientMsg::MousePos { x: pen.x, y: pen.y });
        }
        if pen.down && self.held.is_none() {
            let b = if pen.b { "right" } else { "left" };
            self.held = Some(b);
            out.push(ClientMsg::MouseButton { b: b.into(), down: true });
        } else if !pen.down {
            out.extend(self.release());
        }
        out
    }

    pub fn release(&mut self) -> Option<ClientMsg> {
        self.held.take().map(|b| ClientMsg::MouseButton { b: b.into(), down: false })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pen_message_reads_with_what_it_leaves_out() {
        let m: ClientMsg = serde_json::from_str(r#"{"t":"pen","i":7,"x":0.5,"y":2,"p":9999,"on":true,"down":true}"#).unwrap();
        assert_eq!(m.sanitize(), ClientMsg::Pen(Pen { x: 0.5, y: 1., p: FULL, on: true, down: true, ..Default::default() }));
        let gone: ClientMsg = serde_json::from_str(r#"{"t":"pen","down":true}"#).unwrap();
        assert_eq!(gone.sanitize(), ClientMsg::Pen(Pen::default()), "a pen that left presses nothing");
    }

    #[test]
    fn the_mouse_stands_in() {
        let (mut mouse, at) = (AsMouse::default(), ClientMsg::MousePos { x: 0.5, y: 0.5 });
        let pen = Pen { x: 0.5, y: 0.5, on: true, ..Default::default() };
        let button = |b: &str, down| ClientMsg::MouseButton { b: b.into(), down };
        assert_eq!(mouse.events(&pen), [at.clone()]);
        assert_eq!(mouse.events(&Pen { down: true, b: true, ..pen }), [at.clone(), button("right", true)]);
        assert_eq!(mouse.events(&Pen { down: true, ..pen }), [at.clone()], "the button let go mid-stroke");
        assert_eq!(mouse.events(&pen), [at.clone(), button("right", false)]);
        assert_eq!(mouse.events(&Pen { down: true, ..pen }), [at, button("left", true)]);
        assert_eq!(mouse.events(&Pen::default()), [button("left", false)]);
        assert_eq!(mouse.release(), None);
    }
}
