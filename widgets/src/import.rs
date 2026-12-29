//! The dialog that takes bookmarks, history, passwords and more over from another browser.
use adw::prelude::*;
use gtk::glib;
use gtk::glib::clone;
pub use r3dbrowser_core::import::Wanted;
use std::rc::Rc;

/// A profile of another browser.
pub struct Source {
    pub name: String,
    /// It can have a password of its own over the others, which the user is asked for.
    pub firefox: bool,
    /// Whether its cookies can be read.
    pub cookies: bool,
}

/// What was picked. `primary` is Firefox's password over the others, if one was typed.
pub struct Picked {
    pub source: usize,
    pub wanted: Wanted,
    pub primary: String,
}

/// What came of it, and what is to follow once the user has read that.
pub type Report = (String, Option<Box<dyn FnOnce()>>);

/// Lets the user pick a profile and what comes along. `kept` says where passwords go, and where
/// cards and addresses do. `run` does it; the dialog closes then.
pub fn ask<F: Future<Output = Report> + 'static>(window: &gtk::Window, sources: Vec<Source>, kept: (&str, &str), run: impl Fn(Picked) -> F + 'static) {
    if sources.is_empty() {
        return tell(window, "Nothing to Import", "No other browser with a profile was found on this computer.");
    }
    let names: Vec<_> = sources.iter().map(|source| source.name.as_str()).collect();
    let source = adw::ComboRow::builder().title("From").model(&gtk::StringList::new(&names)).build();
    let switch = |title: &str, subtitle: &str| {
        adw::SwitchRow::builder().title(title).subtitle(subtitle).active(true).build()
    };
    let marks = switch("Bookmarks", "");
    let history = switch("History", "");
    let passwords = switch("Passwords", kept.0);
    let wallet = switch("Cards and Addresses", kept.1);
    let cookies = switch("Cookies", "Keeps you signed in to most sites");
    let primary = adw::PasswordEntryRow::builder().title("Firefox primary password, if you set one").build();

    let group = adw::PreferencesGroup::new();
    let rows: [&gtk::Widget; 7] = [
        source.upcast_ref(), marks.upcast_ref(), history.upcast_ref(), passwords.upcast_ref(), wallet.upcast_ref(),
        cookies.upcast_ref(), primary.upcast_ref(),
    ];
    rows.iter().for_each(|row| group.add(*row));
    let start = gtk::Button::builder().label("Import").css_classes(["suggested-action"]).build();
    let page = adw::PreferencesPage::new();
    page.add(&group);
    let header = adw::HeaderBar::new();
    header.pack_end(&start);
    let toolbar = adw::ToolbarView::builder().content(&page).build();
    toolbar.add_top_bar(&header);
    let dialog = adw::Dialog::builder().title("Import").content_width(480).child(&toolbar).build();

    let fits = clone!(
        #[weak]
        primary,
        #[weak]
        cookies,
        move |row: &adw::ComboRow| {
            let source = &sources[row.selected() as usize];
            primary.set_visible(source.firefox);
            cookies.set_visible(source.cookies);
        }
    );
    fits(&source);
    source.connect_selected_notify(fits);
    let run = Rc::new(run);
    start.connect_clicked(clone!(
        #[weak]
        dialog,
        #[weak]
        window,
        move |start| {
            let picked = Picked {
                source: source.selected() as usize,
                wanted: Wanted {
                    bookmarks: marks.is_active(),
                    history: history.is_active(),
                    passwords: passwords.is_active(),
                    wallet: wallet.is_active(),
                    cookies: cookies.is_active() && cookies.is_visible(),
                },
                primary: primary.text().into(),
            };
            start.set_sensitive(false);
            start.set_label("Importing…");
            let run = run.clone();
            glib::spawn_future_local(async move {
                let (report, then) = run(picked).await;
                dialog.close();
                // The window may have been closed while the import went on.
                if window.is_visible() {
                    message("Import Finished", &report).choose_future(crate::over(&window)).await;
                    if let Some(then) = then {
                        then();
                    }
                }
            });
        }
    ));
    dialog.present(crate::over(window));
}

fn message(heading: &str, text: &str) -> adw::AlertDialog {
    let dialog = adw::AlertDialog::new(Some(heading), Some(text));
    dialog.add_response("ok", "OK");
    dialog
}

pub fn tell(window: &gtk::Window, heading: &str, text: &str) {
    message(heading, text).present(crate::over(window));
}
