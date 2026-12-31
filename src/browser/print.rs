//! Printing, and Save as PDF. The window that asks is the one of the Windows version; WebKit and GTK do the rest.
use super::Browser;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::glib::ffi::{GDestroyNotify, gboolean, gpointer};
use gtk::{gio, glib};
use r3dbrowser_widgets::print::{Found, To, Wanted, ask};
use std::cell::Cell;
use std::ffi::{CStr, c_char};
use std::path::Path;
use std::rc::Rc;
use webkit6::PrintOperation;

// GTK has these on Linux only, and the crate for GTK leaves them out.
unsafe extern "C" {
    fn gtk_enumerate_printers(each: unsafe extern "C" fn(gpointer, gpointer) -> gboolean, data: gpointer, done: GDestroyNotify, wait: gboolean);
    fn gtk_printer_get_name(printer: gpointer) -> *const c_char;
    fn gtk_printer_is_virtual(printer: gpointer) -> gboolean;
    fn gtk_printer_is_default(printer: gpointer) -> gboolean;
}

/// Looks for printers, which CUPS may take a moment for: `found` hears of each as it answers.
fn find_printers(found: Found) {
    unsafe extern "C" fn each(printer: gpointer, found: gpointer) -> gboolean {
        // SAFETY: a printer, and the closure that `done` frees after the last call of this.
        unsafe {
            let (name, found) = (gtk_printer_get_name(printer), &*found.cast::<Found>());
            // The one that is no machine makes files, and so do we.
            if !name.is_null() && gtk_printer_is_virtual(printer) == 0 {
                found(&CStr::from_ptr(name).to_string_lossy(), gtk_printer_is_default(printer) != 0);
            }
        }
        glib::ffi::GFALSE // Go on.
    }
    unsafe extern "C" fn done(found: gpointer) {
        // SAFETY: made below, and not used after this.
        drop(unsafe { Box::from_raw(found.cast::<Found>()) });
    }
    // SAFETY: both functions are as GTK wants them, and it calls `done` once.
    unsafe { gtk_enumerate_printers(each, Box::into_raw(Box::new(found)).cast(), Some(done), glib::ffi::GFALSE) };
}

impl Browser {
    pub fn print(self: &Rc<Self>) {
        self.ask_to_print(self.current_view().map(|view| PrintOperation::new(&view)), true);
    }

    pub fn save_pdf(self: &Rc<Self>) {
        self.ask_to_print(self.current_view().map(|view| PrintOperation::new(&view)), false);
    }

    /// Asks where a page goes that is to be printed: by the user, or by the page itself.
    pub fn ask_to_print(self: &Rc<Self>, job: Option<PrintOperation>, print: bool) {
        let (Some(job), Some(tab)) = (job, self.current()) else { return };
        let name = format!("{}.pdf", tab.page.title().replace('/', "-"));
        let this = self.clone();
        ask(self.window.upcast_ref(), &name, print, find_printers, move |wanted| match &wanted.to {
            To::File(file) => this.write_pdf(&job, file, &wanted),
            To::Printer { name, copies } => this.send_to_printer(&job, name, *copies, &wanted),
            To::System => drop(job.run_dialog(Some(&this.window))),
        });
    }

    fn settings_for(wanted: &Wanted, printer: &str) -> gtk::PrintSettings {
        let settings = gtk::PrintSettings::new();
        settings.set_printer(printer);
        if !wanted.ranges.is_empty() {
            let end = |page: u32| page.min(i32::MAX as u32) as i32;
            let ranges: Vec<_> = wanted.ranges.iter().map(|(first, last)| gtk::PageRange::new(end(*first), end(*last))).collect();
            settings.set_print_pages(gtk::PrintPages::Ranges);
            settings.set_page_ranges(&ranges);
        }
        settings
    }

    fn send_to_printer(self: &Rc<Self>, job: &PrintOperation, name: &str, copies: u32, wanted: &Wanted) {
        let settings = Self::settings_for(wanted, name);
        settings.set_n_copies(copies as i32);
        settings.set_paper_size(&wanted.setup.paper_size());
        settings.set_orientation(wanted.setup.orientation());
        job.set_print_settings(&settings);
        job.set_page_setup(&wanted.setup);
        job.connect_failed(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, why| this.toast(&format!("Could not print: {}", why.message()))
        ));
        job.print();
    }

    /// Saves the page as it was asked for, and says so.
    fn write_pdf(self: &Rc<Self>, job: &PrintOperation, file: &Path, wanted: &Wanted) {
        let file = gio::File::for_path(file);
        // WebKit finds a printer by its name, and GTK calls this one what the user's language does.
        let settings = Self::settings_for(wanted, &glib::dgettext(Some("gtk40"), "Print to File"));
        settings.set(gtk::PRINT_SETTINGS_OUTPUT_FILE_FORMAT, Some("pdf"));
        settings.set(gtk::PRINT_SETTINGS_OUTPUT_URI, Some(&file.uri()));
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
                browser.write_pdf(&PrintOperation::new(&view), &file, &Wanted { setup, ranges, to: To::System });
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
            // The page asks for it, and gets our window: a second one is not opened over it.
            let asked = || gtk::Window::list_toplevels().into_iter().filter_map(|w| w.downcast::<adw::ApplicationWindow>().ok()).find_map(|w| w.visible_dialog()).map(|dialog| dialog.title().to_string());
            assert_eq!(asked().as_deref(), Some("Save as PDF"));
            browser.window.visible_dialog().unwrap().force_close();
            until("the window has closed", || asked().is_none()).await;
            crate::testing::js(&view, "print()").await;
            until("the page has asked to be printed", || asked().as_deref() == Some("Print")).await;
            testing::shot("print").await;
        });
        println!("a_page_is_saved_as_a_pdf_with_its_text passed");
    }
}
