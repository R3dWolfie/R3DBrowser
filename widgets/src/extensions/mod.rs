//! Extensions as the user sees them: their page in the settings, the questions before one is added
//! or may do more, and the buttons in a window's bar. What they do is in `core/src/extensions/`.
pub mod dialogs;
mod page;
pub mod toolbar;

pub use page::page;
use r3dbrowser_core::extensions;
use std::rc::Rc;

/// What a dialog is laid over. Without one it is a window of its own.
pub type Place = Option<gtk::Widget>;

/// What this asks of a version of the browser beyond what extensions themselves need.
pub trait Host: extensions::Host<Place = Place> {
    /// How the menu calls the page of the settings, and the action that opens it.
    const MANAGE: (&'static str, &'static str);
    /// Where a window has the buttons of extensions.
    fn bar(window: &Self::Window) -> gtk::Box;
    /// A few words to the user, wherever they are looking.
    fn toast(&self, text: &str);
    /// A menu under one of the buttons is about to open or has closed.
    fn menu_changed(_window: &Rc<Self::Window>) {}
}

/// Red, green, blue and alpha of a colour as style sheets write it.
pub fn color(css: &str) -> Option<[u8; 4]> {
    let c = gtk::gdk::RGBA::parse(css).ok()?;
    Some([c.red(), c.green(), c.blue(), c.alpha()].map(|v| (v * 255.).round() as u8))
}
