//! What stands in for the icon of a site that has none: its first letter on a colour of its own.
//! And the shapes that containers and workspaces have for pictures.
use gtk::prelude::*;
use gtk::{gdk, graphene, gsk};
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

/// A shape given as an SVG path in a square of 16, filled.
pub fn shape(shape: &str, color: &gdk::RGBA) -> gdk::Paintable {
    let snapshot = gtk::Snapshot::new();
    if let Ok(path) = gsk::Path::parse(shape) {
        snapshot.append_fill(&path, gsk::FillRule::EvenOdd, color);
    }
    snapshot.to_paintable(Some(&graphene::Size::new(16.0, 16.0))).unwrap_or_else(|| gdk::Paintable::new_empty(16, 16))
}
