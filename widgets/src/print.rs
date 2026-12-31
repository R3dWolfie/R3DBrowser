//! Asks how a page is to be printed or saved as a PDF: where to, on which paper, which way round it lies,
//! which pages, and how many copies. The same window in every version; doing it is up to each.
use adw::prelude::*;
use gtk::glib;
use gtk::glib::clone;
use r3dbrowser_core::paper;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

/// The papers to choose from, as people and as GTK call them.
const PAPERS: [(&str, &str); 5] = [("A4", "iso_a4"), ("A3", "iso_a3"), ("A5", "iso_a5"), ("Letter", "na_letter"), ("Legal", "na_legal")];
const PDF: &str = "Save as PDF";

/// Where the page goes.
#[derive(PartialEq, Debug)]
pub enum To {
    /// Into a PDF, made by us and not by a printer that only takes pictures.
    File(PathBuf),
    Printer { name: String, copies: u32 },
    /// Wherever the system's own window says, which knows more about each printer.
    System,
}

/// What was chosen. No `ranges` are all pages, and each is the first page and the last, from 0.
pub struct Wanted {
    pub setup: gtk::PageSetup,
    pub ranges: Vec<(u32, u32)>,
    pub to: To,
}

/// Takes the name of a printer that was found, and whether it is the usual one.
pub type Found = Box<dyn Fn(&str, bool)>;

thread_local! {
    /// The printer used last, for as long as the browser runs. Nothing for a PDF.
    static LAST: RefCell<Option<Option<String>>> = const { RefCell::new(None) };
}

struct Form {
    to: adw::ComboRow,
    places: gtk::StringList,
    paper: adw::ComboRow,
    landscape: adw::SwitchRow,
    pages: adw::EntryRow,
    copies: adw::SpinRow,
    go: gtk::Button,
}

impl Form {
    fn new() -> Rc<Self> {
        let places = gtk::StringList::new(&[PDF]);
        let to = adw::ComboRow::builder().title("Print to").model(&places).build();
        // What is usual where the user lives.
        let usual = gtk::PaperSize::default();
        let usual = PAPERS.iter().position(|(_, name)| *name == usual).unwrap_or(0);
        let paper = adw::ComboRow::builder().title("Paper").model(&gtk::StringList::new(&PAPERS.map(|(label, _)| label))).selected(usual as u32).build();
        let landscape = adw::SwitchRow::builder().title("Landscape").build();
        let pages = adw::EntryRow::builder().title("Pages, such as 1-3, 5. Empty for all").activates_default(true).build();
        let copies = adw::SpinRow::with_range(1.0, 99.0, 1.0);
        copies.set_title("Copies");
        let go = gtk::Button::builder().css_classes(["suggested-action"]).build();
        pages.connect_changed(clone!(
            #[weak]
            go,
            move |pages| {
                let right = paper::ranges(&pages.text()).is_some();
                go.set_sensitive(right);
                if right { pages.remove_css_class("error") } else { pages.add_css_class("error") }
            }
        ));
        let form = Rc::new(Self { to, places, paper, landscape, pages, copies, go });
        let show = clone!(
            #[weak]
            form,
            move || {
                let printer = form.printer().is_some();
                form.copies.set_visible(printer);
                form.go.set_label(if printer { "Print" } else { "Save…" });
            }
        );
        show();
        form.to.connect_selected_notify(move |_| show());
        form
    }

    /// The printer that is chosen, if it is one.
    fn printer(&self) -> Option<String> {
        self.places.string(self.to.selected()).filter(|_| self.to.selected() > 0).map(Into::into)
    }

    /// The sheet with GTK's margins for it, which are those of a printed page, and the pages.
    fn chosen(&self) -> Option<(gtk::PageSetup, Vec<(u32, u32)>)> {
        let ranges = paper::ranges(&self.pages.text())?;
        let setup = gtk::PageSetup::new();
        setup.set_paper_size_and_default_margins(&gtk::PaperSize::new(Some(PAPERS[self.paper.selected() as usize].1)));
        setup.set_orientation(if self.landscape.is_active() { gtk::PageOrientation::Landscape } else { gtk::PageOrientation::Portrait });
        Some((setup, ranges))
    }

    /// Printers come one by one. The one used last is chosen, or else the usual one, unless the user was faster.
    fn found(self: &Rc<Self>, choose: bool) -> Found {
        let (form, touched, last) = (Rc::downgrade(self), Rc::new(Cell::new(false)), LAST.with_borrow(Clone::clone));
        let own = Rc::new(Cell::new(false));
        self.to.connect_selected_notify(clone!(
            #[strong]
            touched,
            #[strong]
            own,
            move |_| touched.set(touched.get() || !own.get())
        ));
        Box::new(move |name, usual| {
            let Some(form) = form.upgrade() else { return };
            form.places.append(name);
            let wanted = last.as_ref().map_or(usual, |last| last.as_deref() == Some(name));
            if choose && wanted && !touched.get() {
                own.set(true);
                form.to.set_selected(form.places.n_items() - 1);
                own.set(false);
            }
        })
    }
}

/// Asks, with `name` as the file's name to begin with. With `print` a printer is chosen if there is
/// one, else a PDF. `find` looks for printers and says each. `act` is called unless the user thinks better of it.
pub fn ask(window: &gtk::Window, name: &str, print: bool, find: impl FnOnce(Found), act: impl FnOnce(Wanted) + 'static) {
    let form = Form::new();
    let group = adw::PreferencesGroup::new();
    let rows: [&gtk::Widget; 5] = [form.to.upcast_ref(), form.paper.upcast_ref(), form.landscape.upcast_ref(), form.pages.upcast_ref(), form.copies.upcast_ref()];
    rows.iter().for_each(|row| group.add(*row));
    let more = adw::PreferencesGroup::new();
    let system = adw::ButtonRow::builder().title("More Settings of the Printer…").build();
    more.add(&system);
    let page = adw::PreferencesPage::new();
    page.add(&group);
    page.add(&more);
    let header = adw::HeaderBar::new();
    header.pack_end(&form.go);
    let toolbar = adw::ToolbarView::builder().content(&page).build();
    toolbar.add_top_bar(&header);
    let dialog = adw::Dialog::builder().title(if print { "Print" } else { PDF }).content_width(420).default_widget(&form.go).child(&toolbar).build();
    let act = Rc::new(RefCell::new(Some(act)));
    find(form.found(print));
    // The window has the form until it is closed, and whoever asked hears that nobody will answer any more.
    let kept = RefCell::new(Some(form.clone()));
    dialog.connect_closed(clone!(
        #[strong]
        act,
        move |_| drop((kept.take(), act.take()))
    ));
    system.connect_activated(clone!(
        #[weak]
        dialog,
        #[weak]
        form,
        #[strong]
        act,
        move |_| {
            let (setup, ranges) = form.chosen().unwrap_or_default();
            let Some(act) = act.take() else { return };
            dialog.close();
            act(Wanted { setup, ranges, to: To::System });
        }
    ));
    let (go, name) = (form.go.clone(), name.to_string());
    go.connect_clicked(clone!(
        #[weak]
        dialog,
        #[weak]
        window,
        #[weak]
        form,
        move |_| {
            let Some((setup, ranges)) = form.chosen() else { return };
            let Some(act) = act.take() else { return };
            dialog.close();
            let printer = form.printer();
            if print {
                LAST.set(Some(printer.clone()));
            }
            if let Some(name) = printer {
                return act(Wanted { setup, ranges, to: To::Printer { name, copies: form.copies.value() as u32 } });
            }
            let picker = gtk::FileDialog::builder().title(PDF).initial_name(&name).build();
            glib::spawn_future_local(async move {
                let Ok(file) = picker.save_future(Some(&window)).await else { return };
                if let Some(file) = file.path() {
                    act(Wanted { setup, ranges, to: To::File(file) });
                }
            });
        }
    ));
    dialog.present(crate::over(window));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs a display. usage: scripts/headless.sh 60 <test program> --include-ignored --exact print::tests::a_sheet_is_as_it_was_chosen
    #[test]
    #[ignore]
    fn a_sheet_is_as_it_was_chosen() {
        adw::init().unwrap();
        let form = Form::new();
        let size = |setup: &gtk::PageSetup| (setup.paper_width(gtk::Unit::Points).round(), setup.paper_height(gtk::Unit::Points).round());
        form.paper.set_selected(0);
        let (setup, ranges) = form.chosen().unwrap();
        assert_eq!((size(&setup), ranges.len()), ((595.0, 842.0), 0));
        assert!(setup.left_margin(gtk::Unit::Points) > 10.0 && setup.page_width(gtk::Unit::Points) < 580.0);
        form.landscape.set_active(true);
        form.paper.set_selected(3);
        form.pages.set_text("2-3");
        let (setup, ranges) = form.chosen().unwrap();
        assert_eq!((size(&setup), ranges), ((792.0, 612.0), vec![(1, 2)]));
        form.pages.set_text("3-2");
        assert!(form.chosen().is_none() && !form.go.is_sensitive() && form.pages.has_css_class("error"));
        form.pages.set_text("");
        assert!(form.chosen().is_some() && form.go.is_sensitive() && !form.pages.has_css_class("error"));
        println!("a_sheet_is_as_it_was_chosen passed");

        // Printers come later, and the usual one is chosen until the user has chosen.
        let label = |form: &Form| form.go.label().unwrap_or_default().to_string();
        assert_eq!((form.printer(), label(&form).as_str(), form.copies.is_visible()), (None, "Save…", false));
        let found = form.found(true);
        found("Upstairs", false);
        assert_eq!(form.printer(), None);
        found("Hall", true);
        assert_eq!((form.printer().as_deref(), label(&form).as_str(), form.copies.is_visible()), (Some("Hall"), "Print", true));
        form.to.set_selected(1);
        found("Another usual one", true);
        assert_eq!(form.printer().as_deref(), Some("Upstairs"));
        let form = Form::new();
        form.found(false)("Hall", true);
        assert_eq!(form.printer(), None, "Save as PDF stays that");
    }
}
