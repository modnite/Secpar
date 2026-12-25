//! Leaving a locked mouse into the black bars around the picture.
//!
//! While the host hides its pointer (a game) the mouse is locked and sends movements. When the
//! window is wider or taller than the host's screen (an ultrawide host, a maximized or fullscreen
//! window), the stream bar can sit in a black bar the locked mouse could never reach. Once the
//! host's pointer stops at the edge of its screen that faces a bar and the mouse keeps pushing
//! that way, the lock lets go and the pointer lands in the bar. A game that keeps its pointer
//! centred (most 3D games) never reaches an edge, so it never lets go.

use eframe::egui::{pos2, Pos2, Rect, Vec2};

/// How far (raw mouse counts) the mouse has to keep pushing past the edge.
pub const PUSH: f32 = 160.;
/// A bar thinner than this (points) is not worth leaving into.
pub const MIN_BAR: f32 = 4.;

/// The black around `picture` in `window`. The bars reach a little under the picture, which is drawn
/// after them, so no seam shows where its edge falls between two pixels.
pub fn bars(window: Rect, picture: Rect) -> impl Iterator<Item = Rect> {
    const UNDER: f32 = 2.;
    let inner = picture.shrink(UNDER).intersect(window);
    [
        Rect::from_min_max(window.min, pos2(window.max.x, inner.min.y)),
        Rect::from_min_max(pos2(window.min.x, inner.max.y), window.max),
        Rect::from_min_max(pos2(window.min.x, inner.min.y), pos2(inner.min.x, inner.max.y)),
        Rect::from_min_max(pos2(inner.max.x, inner.min.y), pos2(window.max.x, inner.max.y)),
    ].into_iter().filter(|bar| bar.is_positive())
}

#[derive(Default)]
pub struct Escape {
    push: Vec2,
}

impl Escape {
    pub fn reset(&mut self) {
        self.push = Vec2::ZERO;
    }

    /// One locked mouse movement. `host` is the host's pointer in stream pixels, `size` the stream,
    /// `picture` where it is drawn and `window` the whole window. Returns where to put the pointer
    /// once it leaves the picture.
    pub fn moved(&mut self, delta: Vec2, host: (i32, i32), size: [usize; 2], picture: Rect, window: Rect) -> Option<Pos2> {
        let (w, h) = (size[0] as i32, size[1] as i32);
        if w <= 0 || h <= 0 || !picture.is_positive() {
            self.reset();
            return None;
        }
        let at = pos2(
            picture.min.x + host.0.clamp(0, w - 1) as f32 / w as f32 * picture.width(),
            picture.min.y + host.1.clamp(0, h - 1) as f32 / h as f32 * picture.height(),
        );
        // Each axis on its own: the side the mouse pushes toward, if the host's pointer is at that
        // edge and there is a bar beyond it.
        let side = |d: f32, pos: i32, len: i32, before: f32, after: f32| -> f32 {
            if d < 0. && pos <= 1 && before >= MIN_BAR { -1. }
            else if d > 0. && pos >= len - 2 && after >= MIN_BAR { 1. }
            else { 0. }
        };
        let sx = side(delta.x, host.0, w, picture.min.x - window.min.x, window.max.x - picture.max.x);
        let sy = side(delta.y, host.1, h, picture.min.y - window.min.y, window.max.y - picture.max.y);
        self.push.x = if sx == 0. || self.push.x * sx < 0. { 0. } else { self.push.x + delta.x };
        self.push.y = if sy == 0. || self.push.y * sy < 0. { 0. } else { self.push.y + delta.y };
        // A short way into the bar, so the pointer is clearly off the picture.
        let into = |edge: f32, s: f32, room: f32| edge + s * (room / 2.).min(12.);
        if self.push.x.abs() >= PUSH {
            let room = if sx < 0. { picture.min.x - window.min.x } else { window.max.x - picture.max.x };
            let edge = if sx < 0. { picture.min.x } else { picture.max.x };
            self.reset();
            return Some(pos2(into(edge, sx, room), at.y));
        }
        if self.push.y.abs() >= PUSH {
            let room = if sy < 0. { picture.min.y - window.min.y } else { window.max.y - picture.max.y };
            let edge = if sy < 0. { picture.min.y } else { picture.max.y };
            self.reset();
            return Some(pos2(at.x, into(edge, sy, room)));
        }
        None
    }
}

/// The host's pointer is at an edge of the picture with a black bar beyond it, where a push lets go.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn beside_a_bar(host: (i32, i32), size: [usize; 2], picture: Rect, window: Rect) -> bool {
    let (w, h) = (size[0] as i32, size[1] as i32);
    (host.0 <= 1 && picture.min.x - window.min.x >= MIN_BAR) || (host.0 >= w - 2 && window.max.x - picture.max.x >= MIN_BAR)
        || (host.1 <= 1 && picture.min.y - window.min.y >= MIN_BAR) || (host.1 >= h - 2 && window.max.y - picture.max.y >= MIN_BAR)
}

/// The host's pointer is off the streamed screen (on another of its monitors): not a game hiding it.
pub fn off_screen(host: (i32, i32), size: [usize; 2]) -> bool {
    size[0] > 0 && size[1] > 0 && (host.0 < 0 || host.1 < 0 || host.0 >= size[0] as i32 || host.1 >= size[1] as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bars_and_the_picture_cover_the_window() {
        let window = Rect::from_min_size(pos2(0., 30.), Vec2::new(900., 670.));
        for size in [Vec2::new(900., 506.25), Vec2::new(300.3, 670.), Vec2::new(900., 670.)] {
            let picture = Rect::from_center_size(window.center(), size);
            let bars: Vec<_> = bars(window, picture).collect();
            for x in 0..90 {
                for y in 0..67 {
                    let p = window.min + Vec2::new(x as f32 * 10. + 5., y as f32 * 10. + 5.);
                    assert!(picture.contains(p) || bars.iter().any(|b| b.contains(p)), "{p:?} of {size:?}");
                }
            }
            assert!(bars.iter().all(|b| window.contains_rect(*b) && !b.contains(picture.center())));
        }
    }
    use eframe::egui::vec2;

    fn window(size: Vec2) -> Rect { Rect::from_min_size(Pos2::ZERO, size) }

    // A 3440×1440 host on a 1920×1080 window: bars above and below the picture.
    fn ultrawide() -> ([usize; 2], Rect, Rect) {
        let window = window(vec2(1920., 1080.));
        let h = 1920. * 1440. / 3440.;
        let picture = Rect::from_center_size(window.center(), vec2(1920., h));
        ([3440, 1440], picture, window)
    }

    #[test]
    fn pushing_past_the_top_edge_lands_in_the_bar() {
        let (size, picture, window) = ultrawide();
        let mut e = Escape::default();
        let mut out = None;
        for _ in 0..20 {
            out = out.or(e.moved(vec2(0., -10.), (1720, 0), size, picture, window));
        }
        let at = out.expect("lets go");
        assert!(at.y < picture.min.y && at.y > window.min.y, "{at:?}");
        assert!((at.x - 960.).abs() < 1.);
    }

    #[test]
    fn bottom_edge_too() {
        let (size, picture, window) = ultrawide();
        let mut e = Escape::default();
        assert!(e.moved(vec2(0., 100.), (10, 1439), size, picture, window).is_none());
        let at = e.moved(vec2(0., 100.), (10, 1439), size, picture, window).expect("lets go");
        assert!(at.y > picture.max.y && at.y < window.max.y);
    }

    #[test]
    fn a_centred_pointer_never_lets_go() {
        let (size, picture, window) = ultrawide();
        let mut e = Escape::default();
        for _ in 0..500 {
            assert!(e.moved(vec2(-30., -30.), (1720, 720), size, picture, window).is_none());
        }
    }

    #[test]
    fn no_bar_on_that_side_keeps_the_lock() {
        let (size, picture, window) = ultrawide();
        let mut e = Escape::default();
        // The picture fills the window's width: pushing left at the left edge stays in the game.
        for _ in 0..100 {
            assert!(e.moved(vec2(-50., 0.), (0, 700), size, picture, window).is_none());
        }
    }

    #[test]
    fn moving_back_or_leaving_the_edge_starts_over() {
        let (size, picture, window) = ultrawide();
        let mut e = Escape::default();
        assert!(e.moved(vec2(0., -150.), (100, 0), size, picture, window).is_none());
        assert!(e.moved(vec2(0., 5.), (100, 0), size, picture, window).is_none());
        assert!(e.moved(vec2(0., -150.), (100, 0), size, picture, window).is_none());
        assert!(e.moved(vec2(0., -150.), (100, 40), size, picture, window).is_none());
        assert!(e.moved(vec2(0., -150.), (100, 0), size, picture, window).is_none());
        assert!(e.moved(vec2(0., -20.), (100, 0), size, picture, window).is_some());
    }

    #[test]
    fn side_bars_for_a_narrow_host() {
        // 1920×1080 host on a 3440×1440 window: bars left and right.
        let window = window(vec2(3440., 1440.));
        let picture = Rect::from_center_size(window.center(), vec2(1440. * 16. / 9., 1440.));
        let mut e = Escape::default();
        let at = e.moved(vec2(200., 0.), (1919, 500), [1920, 1080], picture, window).expect("lets go");
        assert!(at.x > picture.max.x && at.x < window.max.x);
        let at = e.moved(vec2(-200., 0.), (0, 500), [1920, 1080], picture, window).expect("lets go");
        assert!(at.x < picture.min.x);
    }

    #[test]
    fn off_screen_pointer() {
        assert!(off_screen((-5, 10), [1920, 1080]));
        assert!(off_screen((1920, 10), [1920, 1080]));
        assert!(!off_screen((1919, 1079), [1920, 1080]));
        assert!(!off_screen((5, 5), [0, 0]));
    }
}
