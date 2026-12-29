//! A page's address as a QR code, for a phone to scan. Made here: nothing is asked of anyone.
use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use r3dbrowser_core::history;

/// How wide the picture of a code is, in GTK's pixels, and how many squares are left empty around it.
const QR_SIZE: usize = 232;
const QUIET: usize = 4;

/// The squares of the QR code for `text`, dark ones true, and how many there are in a row.
/// None when the text is too long for one.
pub fn squares(text: &str) -> Option<(Vec<bool>, usize)> {
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    Some((code.to_colors().into_iter().map(|c| c == qrcode::Color::Dark).collect(), code.width()))
}

/// The code as a picture, black on white whatever the theme: that is what cameras read. Each
/// square is a whole number of pixels, so that none is blurred.
fn qr_picture(squares: &[bool], width: usize, scale: usize) -> (gdk::Texture, i32) {
    let across = width + 2 * QUIET;
    let square = (QR_SIZE / across).max(2);
    let (logical, side) = (across * square, across * square * scale);
    let mut pixels = vec![255u8; side * side * 4];
    for (at, _) in squares.iter().enumerate().filter(|(_, dark)| **dark) {
        let (x, y) = ((at % width + QUIET) * square * scale, (at / width + QUIET) * square * scale);
        for row in y..y + square * scale {
            let start = (row * side + x) * 4;
            for pixel in pixels[start..start + square * scale * 4].as_chunks_mut::<4>().0 {
                pixel[..3].fill(0);
            }
        }
    }
    let bytes = glib::Bytes::from_owned(pixels);
    (gdk::MemoryTexture::new(side as i32, side as i32, gdk::MemoryFormat::R8g8b8a8, &bytes, side * 4).upcast(), logical as i32)
}

/// What is shown of an address: a heading, its code, and the address as people read it. `scale`
/// is how many real pixels one of GTK's is. None when the address is too long for a code.
pub fn content(address: &str, scale: usize) -> Option<gtk::Box> {
    let (squares, width) = squares(address)?;
    let (texture, size) = qr_picture(&squares, width, scale);
    let picture = gtk::Picture::builder().paintable(&texture).can_shrink(true).width_request(size).height_request(size).halign(gtk::Align::Center).build();
    let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).build();
    content.append(&gtk::Label::builder().label("Scan to Open on a Phone").css_classes(["heading"]).build());
    content.append(&picture);
    let shown = history::shown(address).0;
    content.append(&gtk::Label::builder().label(shown).ellipsize(pango::EllipsizeMode::Middle).max_width_chars(30).css_classes(["qr-address"]).build());
    Some(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_becomes_a_qr_code() {
        let (code, width) = squares("https://example.org/").unwrap();
        // Version 2 at the usual error correction: 25 squares, with the three corner marks.
        assert_eq!((width, code.len()), (25, 625));
        let dark = |x: usize, y: usize| code[y * width + x];
        for (x, y) in [(0, 0), (width - 7, 0), (0, width - 7)] {
            assert!(dark(x, y) && dark(x + 6, y + 6) && !dark(x + 1, y + 1) && dark(x + 3, y + 3), "no corner mark at {x},{y}");
        }
        // The same address gives the same code, another address another.
        assert_eq!(squares("https://example.org/").unwrap().0, code);
        assert_ne!(squares("https://example.org/a").unwrap().0, code);
        // Longer addresses need more squares, and one past what a code holds gets none.
        assert!(squares(&format!("https://example.org/{}", "a".repeat(300))).unwrap().1 > width);
        assert!(squares(&"a".repeat(8000)).is_none());
    }
}
