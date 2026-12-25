//! Whether to release pictures just after the compositor has taken one, instead of when the display's
//! clock calls. A held picture then has nearly a whole refresh to reach the screen, at the price of 5
//! to 9 ms. That pays only where pictures are lost for lack of time and drawing is quick, so it is
//! tried there and kept only if it helps.
const WINDOW: u32 = 600;
/// In a thousand pictures: this many lost are worth a try.
const LOST: u32 = 20;
/// Drawing slower than this makes it worse, in microseconds.
const QUICK: u32 = 3_500;

#[derive(Clone, Copy, Default, Debug, PartialEq)]
enum Stage {
    #[default]
    Off,
    /// `before`: lost in a thousand without it.
    On { before: u32 },
    Refused,
}
#[derive(Default)]
pub struct Trial { stage: Stage, pictures: u32, lost: u32, drawing: Vec<u32> }
impl Trial {
    /// A picture reached the window. `drawing`: how long that took, when a refresh had asked for it.
    /// Returns whether to release at the latch from now on.
    pub fn picture(&mut self, lost: bool, drawing: Option<u32>) -> bool {
        self.pictures += 1;
        self.lost += u32::from(lost);
        self.drawing.extend(drawing);
        if self.pictures >= WINDOW { self.decide(); }
        matches!(self.stage, Stage::On { .. })
    }
    fn decide(&mut self) {
        let lost = self.lost * 1000 / self.pictures;
        self.drawing.sort_unstable();
        let quick = self.drawing.len() >= 20 && self.drawing[self.drawing.len() * 9 / 10] <= QUICK;
        self.stage = match self.stage {
            Stage::Off if lost >= LOST && quick => Stage::On { before: lost },
            Stage::On { before } if lost * 2 > before || !quick && lost >= LOST => Stage::Refused,
            stage => stage,
        };
        (self.pictures, self.lost) = (0, 0);
        self.drawing.clear();
    }
    /// The window is on another display.
    pub fn restart(&mut self) { *self = Self::default(); }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn after(trial: &mut Trial, lost_in_ten: u32, drawing: u32) -> bool {
        (0..WINDOW).map(|i| trial.picture(i % 10 < lost_in_ten, Some(drawing))).last().unwrap()
    }
    #[test]
    fn it_is_kept_only_where_it_helps() {
        let mut trial = Trial::default();
        assert!(!after(&mut trial, 0, 1500), "nothing to win");
        assert!(!after(&mut trial, 1, 5000), "too slow to draw");
        assert!(after(&mut trial, 1, 1500));
        assert!(after(&mut trial, 0, 1500));
        assert!(!after(&mut trial, 1, 1500), "it doesn't help any more");
        assert!(!after(&mut trial, 1, 1500), "and is not tried again on this display");
        trial.restart();
        assert!(after(&mut trial, 1, 1500));
    }
}
