//! Site icons for lists of pages. WebKit's icon database has them for pages that were opened here;
//! anything else, imported history above all, gets a letter on the site's own colour.
use crate::history::site;
use gtk::prelude::*;
use gtk::{gdk, glib};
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
        return Some(icon);
    }
    let front = format!("{}/", &url[..url.find(site)? + site.len()]);
    if front == url { None } else { database.favicon_future(&front).await.ok() }
}

fn show(stack: &gtk::Stack, icon: &gdk::Texture) {
    let size = stack.width_request();
    let image = gtk::Image::builder().paintable(icon).pixel_size(size).build();
    stack.add_child(&image);
    stack.set_visible_child(&image);
}

/// The site's first letter on a colour that is always the same for that site.
fn letter(site: &str, size: i32) -> gtk::Label {
    let first = site.chars().find(|c| c.is_alphanumeric()).unwrap_or('?');
    let hue = site.bytes().fold(0u32, |sum, b| sum.wrapping_mul(31).wrapping_add(b as u32)) % 8;
    gtk::Label::builder()
        .label(first.to_uppercase().to_string())
        .width_request(size)
        .height_request(size)
        .css_classes(["letter", &format!("hue-{hue}"), if size > 20 { "large" } else { "small" }])
        .build()
}
