//! Notices that sites show, as notices of Windows. A click brings the tab to the front that it came
//! from, as on Linux, and the page hears of that and of a notice that is closed.
use crate::desktop;
use crate::shared::Shared;
use crate::webkit::asks::{self, Notice, Wanted};
use gtk::glib;
use std::cell::RefCell;
use std::rc::Rc;

thread_local! {
    /// Those that are on the screen or in Windows' list of notices.
    static OUT: RefCell<Vec<Rc<Notice>>> = const { RefCell::new(Vec::new()) };
}

pub fn attach(app: &Rc<Shared>) {
    let app = Rc::downgrade(app);
    asks::on_notice(move |wanted| {
        let app = app.clone();
        // Later, in the order they came: Windows does other things while it is asked, and WebKit is still calling.
        glib::idle_add_local_once(move || match wanted {
            Wanted::Show(notice) => {
                if let Some(app) = app.upgrade() {
                    show(&app, notice);
                }
            }
            Wanted::Withdraw(id) => drop(take(id)),
        });
    });
}

fn key(id: u64) -> String {
    format!("page {id}")
}

/// Takes one off the screen and the list. Nothing if it is gone already.
fn take(id: u64) -> Option<Rc<Notice>> {
    desktop::withdraw(&key(id));
    OUT.with_borrow_mut(|out| out.iter().position(|notice| notice.id == id).map(|at| out.remove(at)))
}

fn close(id: u64) {
    if let Some(notice) = take(id) {
        notice.closed();
    }
}

fn show(app: &Rc<Shared>, notice: Notice) {
    let same = |other: &&Rc<Notice>| !notice.tag.is_empty() && (&other.tag, &other.site) == (&notice.tag, &notice.site);
    if let Some(before) = OUT.with_borrow(|out| out.iter().find(same).map(|other| other.id)) {
        close(before);
    }
    let (id, page, weak) = (notice.id, notice.page, Rc::downgrade(app));
    let clicked = move || {
        let tab = weak.upgrade().and_then(|app| app.tab_showing(page?));
        if let Some((window, tab)) = tab {
            window.show_tab(&tab);
            window.present();
        }
        if let Some(notice) = take(id) {
            notice.clicked();
        }
    };
    if desktop::notify_until(&app.data, &key(id), &notice.title, &notice.text, clicked, move || close(id)) {
        notice.shown();
        OUT.with_borrow_mut(|out| out.push(Rc::new(notice)));
    }
}

/// The titles of those that are out.
#[cfg(test)]
pub fn out() -> Vec<String> {
    OUT.with_borrow(|out| out.iter().map(|notice| notice.title.clone()).collect())
}

/// Does as Windows when the user clicks on one, or closes it.
#[cfg(test)]
pub fn pretend(title: &str, clicked: bool) {
    let id = OUT.with_borrow(|out| out.iter().find(|notice| notice.title == title).map(|notice| notice.id));
    desktop::pretend(&key(id.expect("a notice with this title is out")), clicked);
}
