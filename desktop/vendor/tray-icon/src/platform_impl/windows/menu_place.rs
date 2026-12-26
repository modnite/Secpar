//! Secpar: where the menu opens, so it never lies over the taskbar. Windows 11 can keep the
//! taskbar in front of the menu, which hides the bottom items and takes their clicks.

/// Left, top, right, bottom in screen pixels.
pub type Edges = (i32, i32, i32, i32);

#[derive(Debug, PartialEq, Clone, Copy)]
pub struct Place {
    pub x: i32,
    pub y: i32,
    /// The menu hangs down from the point instead of standing on it.
    pub below: bool,
    /// The menu ends at the point instead of starting at it.
    pub left_of: bool,
    /// The taskbar stands on the left or right side of the screen.
    pub upright: bool,
}

/// Moves the clicked point to the taskbar's inner edge when it is on the taskbar.
pub fn place(x: i32, y: i32, bar: Option<Edges>, monitor: Edges) -> Place {
    let mut at = Place { x, y, below: false, left_of: false, upright: false };
    let Some((left, top, right, bottom)) = bar else { return at };
    if right - left >= bottom - top {
        if top + bottom > monitor.1 + monitor.3 {
            at.y = y.min(top);
        } else {
            at.y = y.max(bottom);
            at.below = true;
        }
    } else {
        at.upright = true;
        if left + right > monitor.0 + monitor.2 {
            at.x = x.min(left);
            at.left_of = true;
        } else {
            at.x = x.max(right);
        }
    }
    at
}

#[cfg(test)]
mod tests {
    use super::*;
    const SCREEN: Edges = (0, 0, 1920, 1080);

    #[test]
    fn bottom_bar_menu_stands_on_the_bar() {
        let at = place(1700, 1060, Some((0, 1032, 1920, 1080)), SCREEN);
        assert_eq!((at.x, at.y, at.below, at.left_of), (1700, 1032, false, false));
    }
    #[test]
    fn hidden_icons_panel_keeps_the_clicked_point() {
        let at = place(1650, 950, Some((0, 1032, 1920, 1080)), SCREEN);
        assert_eq!((at.x, at.y), (1650, 950));
    }
    #[test]
    fn other_sides() {
        let top = place(1700, 10, Some((0, 0, 1920, 40)), SCREEN);
        assert_eq!((top.y, top.below), (40, true));
        let left = place(20, 1000, Some((0, 0, 60, 1080)), SCREEN);
        assert_eq!((left.x, left.left_of, left.upright), (60, false, true));
        let right = place(1900, 1000, Some((1860, 0, 1920, 1080)), SCREEN);
        assert_eq!((right.x, right.left_of, right.upright), (1860, true, true));
    }
    #[test]
    fn screen_left_of_and_above_the_main_one() {
        let at = place(-300, -20, Some((-2560, -60, 0, 0)), (-2560, -1440, 0, 0));
        assert_eq!((at.x, at.y, at.below), (-300, -60, false));
    }
    #[test]
    fn no_taskbar() {
        let at = place(5, 6, None, SCREEN);
        assert_eq!((at.x, at.y, at.below), (5, 6, false));
    }
}
