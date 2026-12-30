//! The list of all bookmarks, in a dialog.
use crate::history_view::Window;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{glib, pango};
use r3dbrowser_core::store::Bookmark;
use std::rc::Rc;

/// A two-line row for a link. Its widget name carries the address.
fn link_row(item: &Bookmark) -> gtk::ListBoxRow {
    let line = |text: &str, class: &str| {
        gtk::Label::builder()
            .label(text)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .css_classes([class])
            .build()
    };
    let lines = gtk::Box::new(gtk::Orientation::Vertical, 2);
    lines.append(&line(if item.title.is_empty() { &item.url } else { &item.title }, "body"));
    lines.append(&line(&item.url, "dim-label"));
    gtk::ListBoxRow::builder().child(&lines).name(&item.url).build()
}

/// Shows them all, to search and to open.
pub fn show<W: Window>(browser: &Rc<W>) {
    let search = gtk::SearchEntry::builder().placeholder_text("Search bookmarks").build();
    let list = gtk::ListBox::builder().css_classes(["navigation-sidebar"]).build();
    list.set_placeholder(Some(&gtk::Label::new(Some("No bookmarks"))));
    let scroll = gtk::ScrolledWindow::builder().child(&list).vexpand(true).build();
    let toolbar = adw::ToolbarView::builder().content(&scroll).build();
    toolbar.add_top_bar(&adw::HeaderBar::builder().title_widget(&search).build());
    let dialog = adw::Dialog::builder()
        .title("Bookmarks")
        .content_width(560)
        .content_height(600)
        .child(&toolbar)
        .build();

    let fill_list = clone!(
        #[weak]
        browser,
        #[weak]
        list,
        move |text: &str| {
            crate::clear(&list);
            for item in browser.store().bookmarks(text).unwrap_or_default() {
                list.append(&link_row(&item));
            }
        }
    );
    fill_list("");
    search.connect_search_changed(move |s| fill_list(&s.text()));
    list.connect_row_activated(clone!(
        #[weak]
        browser,
        #[weak]
        dialog,
        move |_, row| {
            browser.open_tab(&row.widget_name());
            dialog.close();
        }
    ));
    dialog.present(browser.below().as_ref());
}
