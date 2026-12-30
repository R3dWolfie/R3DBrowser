//! Asks how a page is to be saved as a PDF: on which paper, which way round it lies, which pages,
//! and into which file. Making the file is up to each version.
use adw::prelude::*;
use gtk::glib;
use gtk::glib::clone;
use r3dbrowser_core::paper;
use std::cell::RefCell;
use std::path::PathBuf;

/// The papers to choose from, as people and as GTK call them.
const PAPERS: [(&str, &str); 5] = [("A4", "iso_a4"), ("A3", "iso_a3"), ("A5", "iso_a5"), ("Letter", "na_letter"), ("Legal", "na_legal")];

/// What was chosen. No `ranges` are all pages, and each is the first page and the last, from 0.
pub struct Wanted {
    pub setup: gtk::PageSetup,
    pub ranges: Vec<(u32, u32)>,
    pub file: PathBuf,
}

struct Form {
    paper: adw::ComboRow,
    landscape: adw::SwitchRow,
    pages: adw::EntryRow,
    save: gtk::Button,
}

impl Form {
    fn new() -> Self {
        // What is usual where the user lives.
        let usual = gtk::PaperSize::default();
        let usual = PAPERS.iter().position(|(_, name)| *name == usual).unwrap_or(0);
        let paper = adw::ComboRow::builder().title("Paper").model(&gtk::StringList::new(&PAPERS.map(|(label, _)| label))).selected(usual as u32).build();
        let landscape = adw::SwitchRow::builder().title("Landscape").build();
        let pages = adw::EntryRow::builder().title("Pages, such as 1-3, 5. Empty for all").activates_default(true).build();
        let save = gtk::Button::builder().label("Save…").css_classes(["suggested-action"]).build();
        pages.connect_changed(clone!(
            #[weak]
            save,
            move |pages| {
                let right = paper::ranges(&pages.text()).is_some();
                save.set_sensitive(right);
                if right { pages.remove_css_class("error") } else { pages.add_css_class("error") }
            }
        ));
        Self { paper, landscape, pages, save }
    }

    /// The sheet with GTK's margins for it, which are those of a printed page, and the pages.
    fn chosen(&self) -> Option<(gtk::PageSetup, Vec<(u32, u32)>)> {
        let ranges = paper::ranges(&self.pages.text())?;
        let setup = gtk::PageSetup::new();
        setup.set_paper_size_and_default_margins(&gtk::PaperSize::new(Some(PAPERS[self.paper.selected() as usize].1)));
        setup.set_orientation(if self.landscape.is_active() { gtk::PageOrientation::Landscape } else { gtk::PageOrientation::Portrait });
        Some((setup, ranges))
    }
}

/// Asks, with `name` as the file's name to begin with. `save` is called unless the user thinks
/// better of it.
pub fn ask(window: &gtk::Window, name: &str, save: impl FnOnce(Wanted) + 'static) {
    let form = Form::new();
    let group = adw::PreferencesGroup::new();
    let rows: [&gtk::Widget; 3] = [form.paper.upcast_ref(), form.landscape.upcast_ref(), form.pages.upcast_ref()];
    rows.iter().for_each(|row| group.add(*row));
    let page = adw::PreferencesPage::new();
    page.add(&group);
    let header = adw::HeaderBar::new();
    header.pack_end(&form.save);
    let toolbar = adw::ToolbarView::builder().content(&page).build();
    toolbar.add_top_bar(&header);
    let dialog = adw::Dialog::builder().title("Save as PDF").content_width(420).default_widget(&form.save).child(&toolbar).build();
    let (button, name, save) = (form.save.clone(), name.to_string(), RefCell::new(Some(save)));
    button.connect_clicked(clone!(
        #[weak]
        dialog,
        #[weak]
        window,
        move |_| {
            let Some((setup, ranges)) = form.chosen() else { return };
            let Some(save) = save.take() else { return };
            dialog.close();
            let picker = gtk::FileDialog::builder().title("Save as PDF").initial_name(&name).build();
            glib::spawn_future_local(async move {
                let Ok(file) = picker.save_future(Some(&window)).await else { return };
                if let Some(file) = file.path() {
                    save(Wanted { setup, ranges, file });
                }
            });
        }
    ));
    dialog.present(crate::over(window));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs a display. usage: scripts/headless.sh 60 <test program> --include-ignored --exact pdf::tests::a_sheet_is_as_it_was_chosen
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
        assert!(form.chosen().is_none() && !form.save.is_sensitive() && form.pages.has_css_class("error"));
        form.pages.set_text("");
        assert!(form.chosen().is_some() && form.save.is_sensitive() && !form.pages.has_css_class("error"));
        println!("a_sheet_is_as_it_was_chosen passed");
    }
}
