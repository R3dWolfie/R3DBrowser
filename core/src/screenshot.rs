//! A picture of the whole page: what the Linux and the Windows version share of it. Where it is
//! saved and under which name, how tall it may get, and, for a version that has to take the page
//! piece by piece, how the pieces become one picture.
use std::path::PathBuf;

/// The tallest picture taken, in pixels of the screen. Each row of a page 1300 wide is 5 kB while
/// it is drawn, so this is some 80 MB; a page of 50,000 would be 250 MB, and past 32,767 the
/// drawing library gives up.
pub const MAX_HEIGHT: u32 = 16_000;

/// Pictures/Screenshots, where desktops put their own screenshots too.
pub fn folder() -> PathBuf {
    glib::user_special_dir(glib::UserDirectory::Pictures).unwrap_or_else(|| glib::home_dir().join("Pictures")).join("Screenshots")
}

/// "Title 2026-12-18 14.03.22.png". Titles are the page's to choose: no path, and not too long.
pub fn file_name(title: &str, time: &str) -> String {
    let title: String = title.chars().map(|c| if matches!(c, '/' | '\\' | ':') || c.is_control() { ' ' } else { c }).collect();
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let title: String = title.trim_start_matches(['.', ' ']).chars().take(80).collect();
    let title = title.trim();
    format!("{} {time}.png", if title.is_empty() { "Screenshot" } else { title })
}

/// How many of the page's units fit into the tallest picture.
pub fn limit(scale: f64) -> u32 {
    (MAX_HEIGHT as f64 / scale.max(0.1)).floor() as u32
}

/// A picture that is put together from pieces taken one under the other. Four bytes for each pixel.
pub struct Whole {
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

impl Whole {
    pub fn new(width: u32, height: u32) -> Self {
        Self { pixels: vec![0; width as usize * height as usize * 4], width, height }
    }

    /// Copies the rows of a piece from its row `from` on to the row `at` of the picture and those
    /// under it, as far as both go. The rows of a piece can be longer than what is in them.
    pub fn put(&mut self, piece: &[u8], row_length: usize, from: u32, at: u32) {
        let wide = self.width as usize * 4;
        if row_length < wide {
            return;
        }
        let rows = piece.chunks_exact(row_length).skip(from as usize);
        let places = self.pixels.chunks_exact_mut(wide).skip(at as usize);
        for (place, row) in places.zip(rows) {
            place.copy_from_slice(&row[..wide]);
        }
    }
}

/// Where the pieces of a page of this height are taken, each as tall as the window: how far the
/// page is scrolled for each. The last one is not scrolled past the end of the page.
pub fn pieces(page: u32, window: u32) -> Vec<u32> {
    if window == 0 {
        return vec![];
    }
    let last = page.saturating_sub(window);
    let mut places: Vec<u32> = (0..page.max(1)).step_by(window as usize).map(|at| at.min(last)).collect();
    places.dedup();
    places
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_cover_the_page_and_become_one_picture() {
        assert_eq!(pieces(2500, 1000), [0, 1000, 1500]);
        assert_eq!(pieces(2000, 1000), [0, 1000]);
        assert_eq!(pieces(600, 1000), [0]);
        assert_eq!(pieces(0, 1000), [0]);
        assert!(pieces(100, 0).is_empty());
        // Two pixels wide and five rows tall, from pieces of two rows whose rows are a pixel longer.
        let piece = |first: u8| -> Vec<u8> { (0..2u8).flat_map(|row| vec![first + row; 12]).collect() };
        let mut whole = Whole::new(2, 5);
        for (number, at) in pieces(5, 2).into_iter().enumerate() {
            // What the piece before has is not taken again: the last piece overlaps it by a row.
            let from = (number as u32 * 2).saturating_sub(at);
            whole.put(&piece(10 * (number as u8 + 1)), 12, from, at + from);
        }
        let rows: Vec<u8> = whole.pixels.chunks(8).map(|row| row[0]).collect();
        assert_eq!(rows, [10, 11, 20, 21, 31]);
        assert!(whole.pixels.chunks(8).all(|row| row.iter().all(|byte| *byte == row[0])));
        // A piece that is too narrow, or goes past the end, changes nothing it should not.
        whole.put(&[9; 4], 4, 0, 0);
        whole.put(&piece(50), 12, 0, 4);
        assert_eq!(whole.pixels.chunks(8).map(|row| row[0]).collect::<Vec<u8>>(), [10, 11, 20, 21, 50]);
    }
}
