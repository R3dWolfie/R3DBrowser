//! Site icons. WebKit's interface for Windows has none, so each page says where its icons are
//! (icon.js) and the browser fetches one. It is kept for restored tabs and the address bar's list.
use crate::history::site;
use crate::net;
use gtk::gdk_pixbuf::{Colorspace, InterpType, Pixbuf, PixbufLoader};
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use r3dbrowser_widgets::icons::visible;
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

/// Pixels on a side; tabs show 16, on a sharp screen 32.
const SIZE: i32 = 32;
const LARGEST: usize = 1 << 20;
const RENEW: Duration = Duration::from_secs(7 * 24 * 3600);

pub struct Icons {
    folder: PathBuf,
    /// By site. `None` for one that has none here.
    known: RefCell<HashMap<String, Option<gdk::Texture>>>,
}

impl Icons {
    pub fn new(folder: PathBuf) -> Self {
        Self { folder, known: RefCell::default() }
    }

    fn file(&self, site: &str) -> PathBuf {
        let mut hash = DefaultHasher::new();
        site.hash(&mut hash);
        self.folder.join(format!("{:016x}.png", hash.finish()))
    }

    /// The icon of an address's site, if one was kept.
    pub fn of(&self, uri: &str) -> Option<gdk::Texture> {
        let site = site(uri);
        if site.is_empty() {
            return None;
        }
        if let Some(known) = self.known.borrow().get(site) {
            return known.clone();
        }
        let kept = std::fs::read(self.file(site)).ok().and_then(|png| gdk::Texture::from_bytes(&glib::Bytes::from_owned(png)).ok()).map(|icon| visible(&icon));
        self.known.borrow_mut().insert(site.into(), kept.clone());
        kept
    }

    fn is_fresh(&self, site: &str) -> bool {
        let written = std::fs::metadata(self.file(site)).and_then(|file| file.modified());
        written.is_ok_and(|at| at.elapsed().is_ok_and(|age| age < RENEW))
    }

    /// Fetches the first of these icons that can be read, for the page's site. Nothing is kept of
    /// what a private window asks for.
    pub async fn fetch(self: Rc<Self>, uri: String, addresses: Vec<String>, private: bool) -> Option<gdk::Texture> {
        let site = site(&uri).to_string();
        if site.is_empty() || (self.is_fresh(&site) && self.of(&uri).is_some()) {
            return self.of(&uri);
        }
        let png = gio::spawn_blocking(move || addresses.iter().find_map(|address| small(&load(address)?))).await.ok()??;
        let icon = visible(&gdk::Texture::from_bytes(&glib::Bytes::from(&png)).ok()?);
        if !private {
            let written = std::fs::create_dir_all(&self.folder).and_then(|()| std::fs::write(self.file(&site), &png));
            if let Err(why) = written {
                eprintln!("could not keep an icon: {why}");
            }
            self.known.borrow_mut().insert(site, Some(icon.clone()));
        }
        Some(icon)
    }
}

fn load(address: &str) -> Option<Vec<u8>> {
    if let Some(data) = address.strip_prefix("data:") {
        let (kind, data) = data.split_once(',')?;
        return kind.ends_with(";base64").then(|| glib::base64_decode(data));
    }
    address.starts_with("http").then(|| net::get(address, LARGEST).ok()).flatten()
}

/// Any picture Windows' GTK can read, as a small PNG.
fn small(picture: &[u8]) -> Option<Vec<u8>> {
    let loader = PixbufLoader::new();
    let written = loader.write(picture);
    let closed = loader.close();
    written.and(closed).ok()?;
    let picture = loader.pixbuf()?;
    let (width, height) = (picture.width(), picture.height());
    if width <= SIZE && height <= SIZE {
        return picture.save_to_bufferv("png", &[]).ok();
    }
    let by = f64::from(SIZE) / f64::from(width.max(height));
    let (small_width, small_height) = ((f64::from(width) * by).round().max(1.0) as i32, (f64::from(height) * by).round().max(1.0) as i32);
    let shrunk = picture.scale_simple(small_width, small_height, InterpType::Bilinear)?;
    if small_width == small_height {
        return shrunk.save_to_bufferv("png", &[]).ok();
    }
    // Not stretched, but in the middle of a square.
    let square = Pixbuf::new(Colorspace::Rgb, true, 8, SIZE, SIZE)?;
    square.fill(0);
    shrunk.copy_area(0, 0, small_width, small_height, &square, (SIZE - small_width) / 2, (SIZE - small_height) / 2);
    square.save_to_bufferv("png", &[]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_become_small_squares() {
        let logo = include_bytes!("../../data/logo.png");
        let icon = Pixbuf::from_read(std::io::Cursor::new(small(logo).unwrap())).unwrap();
        assert_eq!((icon.width(), icon.height()), (SIZE, SIZE));
        assert!(small(b"<html>not found</html>").is_none() && small(b"").is_none());
        assert_eq!(load("data:image/png;base64,aGk=").as_deref(), Some(&b"hi"[..]));
        assert!(load("data:text/plain,hi").is_none() && load("file:///C:/secret").is_none());
    }
}
