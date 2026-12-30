//! Save as PDF. It is what the print dialog does with "Print to File", in one step less.
use super::Browser;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gio, glib};
use r3dbrowser_widgets::pdf::{Wanted, ask};
use std::cell::Cell;
use std::rc::Rc;
use webkit6::WebView;

impl Browser {
    pub fn save_pdf(self: &Rc<Self>) {
        let (Some(view), Some(tab)) = (self.current_view(), self.current()) else { return };
        let name = format!("{}.pdf", tab.page.title().replace('/', "-"));
        let this = self.clone();
        ask(self.window.upcast_ref(), &name, move |wanted| this.write_pdf(&view, wanted));
    }

    /// Saves the page as it was asked for, and says so.
    fn write_pdf(self: &Rc<Self>, view: &WebView, wanted: Wanted) {
        let file = gio::File::for_path(&wanted.file);
        let settings = gtk::PrintSettings::new();
        // WebKit finds a printer by its name, and GTK calls this one what the user's language does.
        settings.set_printer(&glib::dgettext(Some("gtk40"), "Print to File"));
        settings.set(gtk::PRINT_SETTINGS_OUTPUT_FILE_FORMAT, Some("pdf"));
        settings.set(gtk::PRINT_SETTINGS_OUTPUT_URI, Some(&file.uri()));
        if !wanted.ranges.is_empty() {
            let end = |page: u32| page.min(i32::MAX as u32) as i32;
            let ranges: Vec<_> = wanted.ranges.iter().map(|(first, last)| gtk::PageRange::new(end(*first), end(*last))).collect();
            settings.set_print_pages(gtk::PrintPages::Ranges);
            settings.set_page_ranges(&ranges);
        }
        let job = webkit6::PrintOperation::new(view);
        job.set_print_settings(&settings);
        job.set_page_setup(&wanted.setup);
        let failed = Rc::new(Cell::new(false));
        job.connect_failed(clone!(
            #[weak(rename_to = this)]
            self,
            #[strong]
            failed,
            move |_, why| {
                failed.set(true);
                this.toast(&format!("Could not save the PDF: {}", why.message()));
            }
        ));
        // Also after it failed.
        job.connect_finished(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if failed.get() {
                    return;
                }
                let toast = adw::Toast::builder().title("PDF saved").button_label("Open").timeout(6).build();
                let file = file.clone();
                toast.connect_button_clicked(clone!(
                    #[weak]
                    this,
                    move |_| gtk::FileLauncher::new(Some(&file)).launch(Some(&this.window), gio::Cancellable::NONE, |_| {})
                ));
                this.add_toast(toast);
            }
        ));
        job.print();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, page, serve, until};

    /// The sheets of a PDF by their size, as Skia writes them.
    fn sheets(pdf: &[u8]) -> Vec<String> {
        let text = String::from_utf8_lossy(pdf);
        text.split("/MediaBox [").skip(1).map(|rest| rest.split(']').next().unwrap_or_default().to_string()).collect()
    }

    #[test]
    #[ignore = "opens windows: scripts/headless.sh 60 cargo test a_page_is_saved_as_a_pdf_with_its_text -- --ignored --nocapture"]
    fn a_page_is_saved_as_a_pdf_with_its_text() {
        let dir = tempfile::tempdir().unwrap();
        glib::MainContext::default().block_on(async {
            let app = testing::app(dir.path()).await;
            let part = |name: &str| format!("<section style='height:260mm;break-after:page'><h1>{name} part</h1><a href='https://example.org/{name}'>A link</a></section>");
            let html = format!("<!doctype html><title>Parts</title><body style='background:#fe8'>{}{}{}", part("First"), part("Second"), part("Third"));
            let (_server, base, _) = serve(move |_, message| page(message, &html));
            let browser = app.front();
            browser.navigate(&base);
            until("the page", || browser.current().is_some_and(|tab| tab.page.title() == "Parts")).await;
            let view = browser.current_view().unwrap();
            let save = async |name: &str, landscape: bool, ranges: Vec<(u32, u32)>| {
                let setup = gtk::PageSetup::new();
                setup.set_paper_size_and_default_margins(&gtk::PaperSize::new(Some("iso_a4")));
                setup.set_orientation(if landscape { gtk::PageOrientation::Landscape } else { gtk::PageOrientation::Portrait });
                let file = dir.path().join(name);
                browser.write_pdf(&view, Wanted { setup, ranges, file: file.clone() });
                until(name, || std::fs::read(&file).is_ok_and(|pdf| pdf.ends_with(b"%%EOF\n") || pdf.ends_with(b"%%EOF"))).await;
                println!("{name}: {} bytes, sheets {:?}", std::fs::metadata(&file).unwrap().len(), sheets(&std::fs::read(&file).unwrap()));
                file
            };
            let all = save("all.pdf", false, vec![]).await;
            let pdf = std::fs::read(&all).unwrap();
            assert!(sheets(&pdf).len() >= 3 && String::from_utf8_lossy(&pdf).contains("/ToUnicode"), "its text is text");
            let second = save("second.pdf", true, vec![(1, 1)]).await;
            assert_eq!(sheets(&std::fs::read(&second).unwrap()).len(), 1);
            // Read as another program would, where there is one.
            if let Ok(read) = std::process::Command::new("pdftotext").arg(&all).arg("-").output() {
                let text = String::from_utf8_lossy(&read.stdout).into_owned();
                assert!(["First part", "Second part", "Third part"].iter().all(|part| text.contains(part)), "{text}");
            }
            browser.save_pdf();
            testing::shot("save-pdf").await;
        });
        println!("a_page_is_saved_as_a_pdf_with_its_text passed");
    }
}
