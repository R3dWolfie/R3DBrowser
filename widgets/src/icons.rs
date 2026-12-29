//! What stands in for the icon of a site that has none: its first letter on a colour of its own.
//! And the shapes that containers and workspaces have for pictures.
use gtk::prelude::*;
use gtk::{gdk, glib, graphene, gsk};
use r3dbrowser_core::history::site;

/// The letter of a site, and which of the eight colours of `label.letter` in style.css it gets.
pub fn letter_of(site: &str) -> (String, usize) {
    let first = site.chars().find(|c| c.is_alphanumeric()).unwrap_or('?');
    let hue = site.bytes().fold(0u32, |sum, b| sum.wrapping_mul(31).wrapping_add(b as u32)) % 8;
    (first.to_uppercase().to_string(), hue as usize)
}

/// The site's first letter on a colour that is always the same for that site.
pub fn letter(site: &str, size: i32) -> gtk::Label {
    let (first, hue) = letter_of(site);
    gtk::Label::builder()
        .label(first)
        .width_request(size)
        .height_request(size)
        .css_classes(["letter", &format!("hue-{hue}"), if size > 20 { "large" } else { "small" }])
        .build()
}

/// A square of `size` pixels for a page: the letter of its site, or a globe where it has no site.
pub fn placeholder(url: &str, size: i32) -> gtk::Widget {
    match site(url) {
        "" => gtk::Image::builder().icon_name("web-browser-symbolic").pixel_size(size).build().upcast(),
        name => {
            let letter = letter(name, size);
            letter.set_halign(gtk::Align::Center);
            letter.set_valign(gtk::Align::Center);
            letter.upcast()
        }
    }
}

/// An icon that can be seen on a dark background. One drawn in black or nearly so on nothing,
/// as GitHub's is, comes back on a light plate; any other comes back as it is.
pub fn visible(icon: &gdk::Texture) -> gdk::Texture {
    let (width, height) = (icon.width() as usize, icon.height() as usize);
    if width == 0 || height == 0 || width > 256 || height > 256 {
        return icon.clone();
    }
    // Blue, green, red, alpha, with the colours already multiplied by the alpha.
    let mut pixels = vec![0u8; width * height * 4];
    icon.download(&mut pixels, width * 4);
    let (mut covered, mut light) = (0.0, 0.0);
    for pixel in pixels.chunks_exact(4) {
        let alpha = pixel[3] as f64 / 255.0;
        covered += alpha;
        light += (0.114 * pixel[0] as f64 + 0.587 * pixel[1] as f64 + 0.299 * pixel[2] as f64) / 255.0;
    }
    let area = (width * height) as f64;
    // Mostly see-through or filling its square: a filled square shows whatever its colour.
    if covered < area * 0.03 || covered > area * 0.85 || light / covered > 0.22 {
        return icon.clone();
    }
    // The plate is a third larger than the icon, which keeps its own pixels in the middle.
    let size = width.max(height) * 4 / 3;
    let (left, top) = ((size - width) / 2, (size - height) / 2);
    let radius = size as f64 * 0.22;
    let mut plated = vec![0u8; size * size * 4];
    for (i, out) in plated.chunks_exact_mut(4).enumerate() {
        let (x, y) = (i % size, i / size);
        // How far into a rounded corner the pixel is.
        let inset = |v: usize| (radius - v.min(size - 1 - v) as f64 - 0.5).max(0.0);
        let plate = (radius - (inset(x).powi(2) + inset(y).powi(2)).sqrt() + 0.5).clamp(0.0, 1.0) * 0.92;
        let inside = (left..left + width).contains(&x) && (top..top + height).contains(&y);
        let over: [u8; 4] = if inside {
            let at = ((y - top) * width + (x - left)) * 4;
            [pixels[at], pixels[at + 1], pixels[at + 2], pixels[at + 3]]
        } else {
            [0; 4]
        };
        let under = plate * (1.0 - over[3] as f64 / 255.0) * 255.0;
        for channel in 0..4 {
            out[channel] = (over[channel] as f64 + under).min(255.0) as u8;
        }
    }
    let bytes = glib::Bytes::from_owned(plated);
    gdk::MemoryTexture::new(size as i32, size as i32, gdk::MemoryFormat::B8g8r8a8Premultiplied, &bytes, size * 4).upcast()
}

/// A shape given as an SVG path in a square of 16, filled.
pub fn shape(shape: &str, color: &gdk::RGBA) -> gdk::Paintable {
    let snapshot = gtk::Snapshot::new();
    if let Ok(path) = gsk::Path::parse(shape) {
        snapshot.append_fill(&path, gsk::FillRule::EvenOdd, color);
    }
    snapshot.to_paintable(Some(&graphene::Size::new(16.0, 16.0))).unwrap_or_else(|| gdk::Paintable::new_empty(16, 16))
}

/// An open book, drawn in the colour of the text around it: the icon theme has none.
fn book() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder().content_width(16).content_height(16).build();
    area.set_draw_func(|area, cr, width, height| {
        let color = area.color();
        cr.set_source_rgba(color.red().into(), color.green().into(), color.blue().into(), color.alpha().into());
        cr.translate((width as f64 - 16.0) / 2.0, (height as f64 - 16.0) / 2.0);
        cr.set_line_width(1.5);
        cr.set_line_join(gtk::cairo::LineJoin::Round);
        // The two pages, from the spine outwards, then the spine.
        for side in [-1.0, 1.0] {
            cr.move_to(8.0, 4.0);
            cr.curve_to(8.0 + side * 2.0, 2.6, 8.0 + side * 4.5, 2.4, 8.0 + side * 6.75, 3.0);
            cr.line_to(8.0 + side * 6.75, 12.4);
            cr.curve_to(8.0 + side * 4.5, 11.8, 8.0 + side * 2.0, 12.0, 8.0, 13.4);
        }
        cr.line_to(8.0, 4.0);
        let _ = cr.stroke();
    });
    area
}

/// The button in the toolbar, shown while the page in front looks like an article.
pub fn reader_button() -> gtk::Button {
    gtk::Button::builder().child(&book()).tooltip_text("Reader view").css_classes(["flat"]).visible(false).action_name("win.reader-view").build()
}
