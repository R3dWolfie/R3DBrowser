//! A picture of the whole page, top to bottom, saved in Pictures\Screenshots and copied; and the
//! page itself saved as a file.
//!
//! WebKit's C interface gives a picture of what the window shows and no more, so the page is
//! scrolled through and taken piece by piece. What a page keeps in place while it scrolls, such as
//! a bar at its top, would be in every piece: it is in the first one only.
use crate::browser::Browser;
use crate::covers::{asked, picture};
use crate::tab::{Tab, windows_name};
use crate::webkit::View;
use crate::address;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use r3dbrowser_core::screenshot::{self, Whole};
use serde::Deserialize;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// How tall the page and the window are and how wide the window is, in the page's units.
const MEASURE: &str = "const root = document.documentElement, body = document.body;
    return JSON.stringify({ page: Math.max(root.scrollHeight, body ? body.scrollHeight : 0), window: innerHeight, width: innerWidth })";

/// Scrolls to `at` at once, however softly the page likes to scroll, and hides what stays in place
/// when it is not the top of the page that is shown. What the page had set is kept in this script
/// world, for `RESTORE`. Returns how far the page really went.
const SCROLL: &str = "const root = document.documentElement;
    const shot = globalThis.r3dShot ??= { hidden: [], x: scrollX, y: scrollY, how: [root.style.getPropertyValue('scroll-behavior'), root.style.getPropertyPriority('scroll-behavior')] };
    for (const [element, value, priority] of shot.hidden.splice(0)) element.style.setProperty('visibility', value, priority);
    root.style.setProperty('scroll-behavior', 'auto', 'important');
    scrollTo(shot.x, Number(at));
    const frame = () => new Promise((done) => requestAnimationFrame(done));
    await frame();
    if (scrollY > 0 && document.body) {
        for (const element of document.body.querySelectorAll('*')) {
            const style = getComputedStyle(element);
            const stays = style.position === 'fixed' || (style.position === 'sticky' && Math.abs(element.getBoundingClientRect().top - (parseFloat(style.top) || 0)) < 1);
            if (stays && style.visibility !== 'hidden') {
                shot.hidden.push([element, element.style.getPropertyValue('visibility'), element.style.getPropertyPriority('visibility')]);
                element.style.setProperty('visibility', 'hidden', 'important');
            }
        }
    }
    await frame();
    await frame();
    return String(scrollY)";

const RESTORE: &str = "const shot = globalThis.r3dShot;
    if (!shot) return '';
    delete globalThis.r3dShot;
    for (const [element, value, priority] of shot.hidden) element.style.setProperty('visibility', value, priority);
    document.documentElement.style.setProperty('scroll-behavior', shot.how[0], shot.how[1]);
    scrollTo(shot.x, shot.y);
    return ''";

/// The page as it is now, as markup that finds its pictures and style sheets where the page did.
const MARKUP: &str = "const type = document.doctype ? new XMLSerializer().serializeToString(document.doctype) + '\\n' : '';
    const copy = document.documentElement.cloneNode(true);
    if (!copy.querySelector('base')) {
        const base = document.createElement('base');
        base.href = document.baseURI;
        (copy.querySelector('head') || copy).prepend(base);
    }
    return type + copy.outerHTML";

#[derive(Deserialize)]
struct Measured {
    page: f64,
    window: f64,
    width: f64,
}

#[derive(Debug)]
pub struct Shot {
    pub path: PathBuf,
    /// The page was taller than the picture.
    pub cut: bool,
}

/// Away from the main thread: a long page takes a second to pack. Returns the file and what is in it.
fn save(whole: Whole, folder: &Path, name: &str) -> Result<(PathBuf, glib::Bytes), String> {
    let stride = whole.width as usize * 4;
    let bytes = glib::Bytes::from_owned(whole.pixels);
    let texture = gdk::MemoryTexture::new(whole.width as i32, whole.height as i32, gdk::MemoryFormat::B8g8r8a8Premultiplied, &bytes, stride);
    let png = texture.save_to_png_bytes();
    drop(texture);
    std::fs::create_dir_all(folder).map_err(|why| format!("{}: {why}", folder.display()))?;
    let path = address::free_path(folder, name);
    std::fs::write(&path, &png).map_err(|why| format!("{}: {why}", path.display()))?;
    Ok((path, png))
}

/// Scrolls through the page and puts what it shows together. Returns the picture, and whether the
/// page was taller than it.
async fn take(view: &View) -> Result<(Whole, bool), String> {
    let measured = asked(view, MEASURE, &[]).await.and_then(|found| serde_json::from_str::<Measured>(&found).ok()).ok_or("the page does not answer")?;
    if measured.window < 1.0 || measured.width < 1.0 {
        return Err("the page has no size".into());
    }
    let scroll = async |at: u32| asked(view, SCROLL, &[("at", &at.to_string())]).await.and_then(|went| went.parse::<f64>().ok());
    let mut went = scroll(0).await.ok_or("the page does not answer")?;
    let mut piece = picture(view).await.ok_or("the page could not be drawn")?;
    // A pixel of the screen is this much of the page's unit.
    let scale = f64::from(piece.height) / measured.window;
    let limit = screenshot::limit(scale);
    let cut = measured.page > f64::from(limit);
    let tall = measured.page.min(f64::from(limit)).max(1.0);
    let mut whole = Whole::new(piece.width, ((tall * scale).round() as u32).max(1));
    let mut filled = 0;
    for (number, at) in screenshot::pieces(tall as u32, measured.window as u32).into_iter().enumerate() {
        if number > 0 {
            went = scroll(at).await.ok_or("the page does not answer")?;
            piece = picture(view).await.ok_or("the page could not be drawn")?;
        }
        if piece.width != whole.width {
            return Err("the window changed its size".into());
        }
        let row = (went * scale).round() as u32;
        // What the piece before has is not taken again: the last piece overlaps it.
        let from = filled.max(row) - row;
        whole.put(&piece.pixels, piece.row, from, row + from);
        filled = (row + piece.height).max(filled);
    }
    Ok((whole, cut))
}

/// A PNG of the whole page for an agent, as a screenshot has it, but kept nowhere.
pub async fn whole_page(view: &View) -> Result<glib::Bytes, String> {
    let taken = take(view).await;
    asked(view, RESTORE, &[]).await;
    let (whole, _) = taken?;
    let packed = gio::spawn_blocking(move || {
        let stride = whole.width as usize * 4;
        let pixels = glib::Bytes::from_owned(whole.pixels);
        gdk::MemoryTexture::new(whole.width as i32, whole.height as i32, gdk::MemoryFormat::B8g8r8a8Premultiplied, &pixels, stride).save_to_png_bytes()
    });
    packed.await.map_err(|_| "it could not be packed".to_string())
}

/// How long WebKit is given to pack a page into one file. One built without that never answers.
const PACKED_WITHIN: std::time::Duration = std::time::Duration::from_secs(5);

/// The page with all it shows, as one MHTML file, if this build of WebKit makes such files.
pub async fn archive(view: &View) -> Option<Vec<u8>> {
    // Not asked again once it gave no answer: every save would wait for nothing.
    thread_local!(static SILENT: Cell<bool> = const { Cell::new(false) });
    if SILENT.get() {
        return None;
    }
    let (said, heard) = futures_channel::oneshot::channel();
    let said = Rc::new(Cell::new(Some(said)));
    let late = said.clone();
    view.archive(move |bytes| {
        if let Some(said) = said.take() {
            let _ = said.send(Some(bytes));
        }
    });
    glib::timeout_add_local_once(PACKED_WITHIN, move || {
        if let Some(said) = late.take() {
            let _ = said.send(None);
        }
    });
    let answer = heard.await.ok().flatten();
    SILENT.set(answer.is_none());
    answer.filter(|bytes| !bytes.is_empty())
}

impl Browser {
    /// Takes a picture of the page in front and says where it went.
    pub fn screenshot(self: &Rc<Self>) {
        // One at a time: a second one would scroll the page under the first.
        thread_local!(static BUSY: Cell<bool> = const { Cell::new(false) });
        let Some(tab) = self.current().filter(|_| !BUSY.replace(true)) else { return };
        let this = self.clone();
        glib::spawn_future_local(async move {
            let shot = this.take_screenshot(&tab, &screenshot::folder()).await;
            BUSY.set(false);
            match shot {
                Ok(shot) if shot.cut => this.note_to_open("Screenshot saved. The page was too long: only its top is in it", &shot.path),
                Ok(shot) => this.note_to_open("Screenshot saved", &shot.path),
                Err(why) => this.notify(&format!("Could not take a screenshot: {why}"), None),
            }
        });
    }

    /// Saves a picture of the whole page of `tab` in `folder`, and puts it on the clipboard.
    pub async fn take_screenshot(&self, tab: &Tab, folder: &Path) -> Result<Shot, String> {
        // What is shown: the article, if reader view is open.
        let view = tab.front_view().filter(|_| !tab.failed() && !tab.in_pip()).ok_or("there is no page")?;
        let time = glib::DateTime::now_local().and_then(|time| time.format("%Y-%m-%d %H.%M.%S")).unwrap_or_default();
        let name = windows_name(&screenshot::file_name(&tab.page().title(), &time));
        let taken = take(&view).await;
        asked(&view, RESTORE, &[]).await;
        let (whole, cut) = taken?;
        let folder = folder.to_path_buf();
        let (path, png) = gio::spawn_blocking(move || save(whole, &folder, &name)).await.map_err(|_| "it could not be saved".to_string())??;
        // The packed picture, not the drawn one: a few MB on the clipboard instead of 80.
        self.window().clipboard().set_content(Some(&gdk::ContentProvider::for_bytes("image/png", &png))).map_err(|why| why.to_string())?;
        Ok(Shot { path, cut })
    }

    /// Saves the page in front as a file, after asking where: whole, as on Linux, where WebKit can
    /// do that, and as its markup alone where it cannot.
    pub fn save_page(self: &Rc<Self>) {
        let Some(tab) = self.current() else { return };
        let Some(view) = tab.view().filter(|_| !tab.failed()) else { return };
        let title = tab.page().title().replace(['/', '\\'], "-");
        let this = self.clone();
        glib::spawn_future_local(async move {
            // Before asking: what the file is called depends on what there is to put into it.
            let whole = archive(&view).await;
            let kind = if whole.is_some() { "mhtml" } else { "html" };
            let dialog = gtk::FileDialog::builder().title("Save Page").initial_name(windows_name(&format!("{title}.{kind}"))).build();
            let Ok(file) = dialog.save_future(Some(this.window())).await else { return };
            let Some(path) = file.path() else { return };
            let saved = match whole {
                Some(whole) => std::fs::write(&path, whole).map_err(|why| why.to_string()),
                None => this.write_page(&view, &path).await,
            };
            match saved {
                Ok(()) => this.notify("Page saved", None),
                Err(why) => this.notify(&format!("Could not save the page: {why}"), None),
            }
        });
    }

    /// Writes the markup of a page as it is now. What it shows besides is asked of its site again
    /// when the file is opened.
    pub async fn write_page(&self, view: &View, path: &Path) -> Result<(), String> {
        let markup = asked(view, MARKUP, &[]).await.ok_or("the page does not answer")?;
        // The mark at the start says that this is UTF-8, whatever the page says of itself.
        std::fs::write(path, format!("\u{feff}{markup}")).map_err(|why| why.to_string())
    }
}
