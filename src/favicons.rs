//! Site icons for lists of pages. WebKit's icon database has them for pages that were opened here;
//! anything else, imported history above all, gets a letter on the site's own colour.
use crate::history::site;
use gtk::prelude::*;
use gtk::{cairo, gdk, glib, pango};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use webkit6::{FaviconDatabase, NetworkSession};

/// Icons kept in memory, by site.
const KEPT: usize = 1000;

pub struct Icons {
    database: Option<FaviconDatabase>,
    known: RefCell<HashMap<String, Known>>,
}

enum Known {
    Icon(gdk::Texture),
    /// Looked up and not found: asking again on every keystroke would be wasted work.
    Missing,
    /// Being looked up, for these widgets.
    Wanted(Vec<glib::WeakRef<gtk::Stack>>),
}

impl Icons {
    pub fn new(session: &NetworkSession) -> Rc<Self> {
        let database = session.website_data_manager().and_then(|m| m.favicon_database());
        Rc::new(Self { database, known: RefCell::default() })
    }

    /// Notes the icon a page just showed, so lists have it without asking.
    pub fn remember(&self, url: &str, icon: &gdk::Texture) {
        if site(url).is_empty() {
            return;
        }
        let icon = &visible(icon);
        let old = self.known.borrow_mut().insert(site(url).into(), Known::Icon(icon.clone()));
        if let Some(Known::Wanted(widgets)) = old {
            widgets.iter().filter_map(|w| w.upgrade()).for_each(|w| show(&w, icon));
        }
    }

    /// The icon of a page's site, if there is one.
    pub async fn find(&self, url: &str) -> Option<gdk::Texture> {
        let name = site(url);
        if let Some(Known::Icon(icon)) = self.known.borrow().get(name) {
            return Some(icon.clone());
        }
        look_up(self.database.as_ref().filter(|_| !name.is_empty())?, url, name).await
    }

    /// A square of `size` pixels with the icon of the page's site. Never waits: the letter shows
    /// first and the real icon replaces it if there is one.
    pub fn widget(self: &Rc<Self>, url: &str, size: i32) -> gtk::Widget {
        let stack = gtk::Stack::builder()
            .width_request(size)
            .height_request(size)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .css_classes(["site-icon"])
            .build();
        let name = site(url).to_string();
        if name.is_empty() {
            stack.add_child(&gtk::Image::builder().icon_name("web-browser-symbolic").pixel_size(size).build());
            return stack.upcast();
        }
        stack.add_child(&letter(&name, size));
        let mut known = self.known.borrow_mut();
        match known.get_mut(&name) {
            Some(Known::Icon(icon)) => show(&stack, icon),
            Some(Known::Missing) => {}
            Some(Known::Wanted(widgets)) => widgets.push(stack.downgrade()),
            None => {
                if known.len() >= KEPT {
                    known.retain(|_, k| matches!(k, Known::Wanted(_)));
                }
                if let Some(database) = self.database.clone() {
                    known.insert(name.clone(), Known::Wanted(vec![stack.downgrade()]));
                    let (this, url) = (self.clone(), url.to_string());
                    glib::spawn_future_local(async move {
                        match look_up(&database, &url, &name).await {
                            Some(icon) => this.remember(&url, &icon),
                            // Unless the page itself loaded meanwhile and showed one.
                            None => {
                                let mut known = this.known.borrow_mut();
                                if matches!(known.get(&name), Some(Known::Wanted(_))) {
                                    known.insert(name, Known::Missing);
                                }
                            }
                        }
                    });
                }
            }
        }
        stack.upcast()
    }
}

/// Asks WebKit for the icon of a page, or else of its site's front page.
async fn look_up(database: &FaviconDatabase, url: &str, site: &str) -> Option<gdk::Texture> {
    if let Ok(icon) = database.favicon_future(url).await {
        return Some(visible(&icon));
    }
    let front = format!("{}/", &url[..url.find(site)? + site.len()]);
    if front == url { None } else { database.favicon_future(&front).await.ok().map(|icon| visible(&icon)) }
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

fn show(stack: &gtk::Stack, icon: &gdk::Texture) {
    let size = stack.width_request();
    let image = gtk::Image::builder().paintable(icon).pixel_size(size).build();
    stack.add_child(&image);
    stack.set_visible_child(&image);
}

fn letter_of(site: &str) -> (String, usize) {
    let first = site.chars().find(|c| c.is_alphanumeric()).unwrap_or('?');
    let hue = site.bytes().fold(0u32, |sum, b| sum.wrapping_mul(31).wrapping_add(b as u32)) % 8;
    (first.to_uppercase().to_string(), hue as usize)
}

/// The same letter as a picture, for tabs, which take nothing else.
pub fn letter_icon(url: &str) -> Option<gdk::Texture> {
    letter_icon_of(url, 32)
}

/// The same at any size, for the launcher of a site that has no icon of its own.
pub fn letter_icon_of(url: &str, size: i32) -> Option<gdk::Texture> {
    /// The colours of `label.letter` in style.css.
    const COLORS: [u32; 8] = [0xbc4945, 0xa46400, 0x478638, 0x008883, 0x007cb8, 0x6e64c8, 0x9f51a4, 0x596475];
    const SIZE: i32 = 32;
    let scale = size as f64 / SIZE as f64;
    let name = site(url);
    if name.is_empty() {
        return None;
    }
    let (first, hue) = letter_of(name);
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, size, size).ok()?;
    {
        let (context, size) = (cairo::Context::new(&surface).ok()?, SIZE as f64);
        context.scale(scale, scale);
        let part = |shift: u32| (COLORS[hue] >> shift & 0xff) as f64 / 255.0;
        context.set_source_rgb(part(16), part(8), part(0));
        let (radius, turn) = (size / 4.0, std::f64::consts::FRAC_PI_2);
        for (i, (x, y)) in [(size, 0.0), (size, size), (0.0, size), (0.0, 0.0)].into_iter().enumerate() {
            let inward = |edge: f64| if edge == 0.0 { radius } else { edge - radius };
            let start = turn * (i as f64 - 1.0);
            context.arc(inward(x), inward(y), radius, start, start + turn);
        }
        context.fill().ok()?;
        context.set_source_rgb(1.0, 1.0, 1.0);
        let layout = pangocairo::functions::create_layout(&context);
        layout.set_text(&first);
        layout.set_font_description(Some(&pango::FontDescription::from_string("Sora, sans-serif Bold 15")));
        let ink = layout.pixel_extents().0;
        context.move_to(
            (size - ink.width() as f64) / 2.0 - ink.x() as f64,
            (size - ink.height() as f64) / 2.0 - ink.y() as f64,
        );
        pangocairo::functions::show_layout(&context, &layout);
    }
    let stride = surface.stride() as usize;
    let pixels = glib::Bytes::from(&*surface.data().ok()?);
    Some(gdk::MemoryTexture::new(size, size, gdk::MemoryFormat::B8g8r8a8Premultiplied, &pixels, stride).upcast())
}

/// The site's first letter on a colour that is always the same for that site.
fn letter(site: &str, size: i32) -> gtk::Label {
    let (first, hue) = letter_of(site);
    gtk::Label::builder()
        .label(first)
        .width_request(size)
        .height_request(size)
        .css_classes(["letter", &format!("hue-{hue}"), if size > 20 { "large" } else { "small" }])
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_letter_stands_in_for_a_missing_icon() {
        let icon = letter_icon("https://archlinux.org/news/").unwrap();
        let mut pixels = vec![0u8; 32 * 32 * 4];
        icon.download(&mut pixels, 32 * 4);
        let at = |x: usize, y: usize| &pixels[(y * 32 + x) * 4..][..4];
        assert_eq!(at(0, 0)[3], 0, "the corners are round");
        assert_eq!(at(16, 1)[3], 255);
        assert!(pixels.chunks(4).any(|p| p == [255; 4]), "no letter was drawn");
        assert!(letter_icon("about:blank").is_none());
    }

    /// A 16 pixel icon: a centred square of `side` pixels in one colour on nothing.
    fn icon(side: usize, [r, g, b]: [u8; 3]) -> gdk::Texture {
        let mut pixels = vec![0u8; 16 * 16 * 4];
        let edge = (16 - side) / 2;
        for (i, pixel) in pixels.chunks_exact_mut(4).enumerate() {
            if (edge..edge + side).contains(&(i % 16)) && (edge..edge + side).contains(&(i / 16)) {
                pixel.copy_from_slice(&[b, g, r, 255]);
            }
        }
        let bytes = glib::Bytes::from_owned(pixels);
        gdk::MemoryTexture::new(16, 16, gdk::MemoryFormat::B8g8r8a8Premultiplied, &bytes, 64).upcast()
    }

    #[test]
    fn dark_icons_get_a_light_plate() {
        let dark = icon(10, [36, 41, 47]);
        let plated = visible(&dark);
        assert_eq!((plated.width(), plated.height()), (21, 21));
        let mut pixels = vec![0u8; 21 * 21 * 4];
        plated.download(&mut pixels, 21 * 4);
        let at = |x: usize, y: usize| pixels[(y * 21 + x) * 4..][..4].to_vec();
        assert_eq!(at(10, 10), [47, 41, 36, 255], "the icon itself is unchanged");
        assert!(at(4, 10)[0] > 220 && at(4, 10)[3] > 220, "the plate shows beside the icon");
        assert_eq!(at(0, 0)[3], 0, "the plate's corners are round");

        // Bright icons, and dark ones that fill their square, are left alone.
        for other in [icon(10, [240, 80, 60]), icon(16, [10, 10, 10]), icon(0, [0, 0, 0])] {
            assert_eq!(visible(&other), other);
        }
    }
}
