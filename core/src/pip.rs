//! Picture-in-picture: what the Linux and the Windows version work out the same way.
use serde::Deserialize;

/// The name of the small window. The desktop finds it by this.
pub const TITLE: &str = "Picture-in-picture";
/// How wide the small window can be, in pixels.
pub const WIDTHS: (i32, i32) = (200, 1600);
/// How far the small window stays from the edges of the screen.
pub const MARGIN: i32 = 24;

/// The video `pip.js` chose.
#[derive(Deserialize)]
pub struct Video {
    pub width: f64,
    pub height: f64,
    pub state: String,
}

/// The size of the window for a video of this shape, as wide as the one before was.
pub fn size(remembered: i32, width: f64, height: f64) -> (i32, i32) {
    let wide = remembered.clamp(WIDTHS.0, WIDTHS.1);
    // A video that does not say its shape gets the usual one.
    let shape = if width >= 1.0 && height >= 1.0 { (height / width).clamp(0.25, 2.5) } else { 9.0 / 16.0 };
    (wide, (wide as f64 * shape).round() as i32)
}

/// A part of the screen or a window on it: left, top, width and height.
pub type Rectangle = (i32, i32, i32, i32);

/// Where a window of this size goes in a corner of `area`. Corners count from the top left, clockwise.
pub fn place(corner: u8, area: Rectangle, (width, height): (i32, i32)) -> (i32, i32) {
    let (right, bottom) = (corner == 1 || corner == 2, corner == 2 || corner == 3);
    let x = if right { area.0 + area.2 - width - MARGIN } else { area.0 + MARGIN };
    let y = if bottom { area.1 + area.3 - height - MARGIN } else { area.1 + MARGIN };
    (x, y)
}

/// The corner of `area` that a window is nearest to.
pub fn nearest(area: Rectangle, window: Rectangle) -> u8 {
    let right = window.0 + window.2 / 2 > area.0 + area.2 / 2;
    let bottom = window.1 + window.3 / 2 > area.1 + area.3 / 2;
    match (bottom, right) {
        (false, false) => 0,
        (false, true) => 1,
        (true, true) => 2,
        (true, false) => 3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_has_the_shape_of_its_video() {
        assert_eq!(size(400, 1920.0, 1080.0), (400, 225));
        assert_eq!(size(640, 640.0, 480.0), (640, 480));
        assert_eq!(size(400, 1080.0, 1920.0), (400, 711), "upright, as on a phone");
        // No shape yet, a sliver, and a width nobody chose.
        assert_eq!(size(400, 0.0, 0.0), (400, 225));
        assert_eq!(size(400, 4000.0, 10.0), (400, 100));
        assert_eq!(size(5, 16.0, 9.0).0, WIDTHS.0);
        assert_eq!(size(90000, 16.0, 9.0).0, WIDTHS.1);
    }

    #[test]
    fn the_window_goes_into_its_corner_and_knows_the_nearest_one() {
        let screen = (100, 50, 1920, 1040);
        let places = [(124, 74), (1596, 74), (1596, 841), (124, 841)];
        for (corner, at) in places.into_iter().enumerate() {
            assert_eq!(place(corner as u8, screen, (400, 225)), at);
            assert_eq!(nearest(screen, (at.0, at.1, 400, 225)), corner as u8);
        }
        assert_eq!(nearest(screen, (900, 400, 400, 225)), 1, "just right of the middle, in the upper half");
    }
}
