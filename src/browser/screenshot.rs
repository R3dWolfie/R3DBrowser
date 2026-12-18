//! A picture of the whole page, top to bottom: saved in Pictures/Screenshots and copied.
use super::{Browser, Tab, WORLD, free_path};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use webkit6::prelude::*;
use webkit6::{SnapshotOptions, SnapshotRegion, WebView};

/// The tallest picture taken, in pixels of the screen. Each row of a page 1300 wide is 5 kB while
/// it is drawn, so this is some 80 MB; a page of 50,000 would be 250 MB, and past 32,767 the
/// drawing library gives up.
pub(super) const MAX_HEIGHT: u32 = 16_000;

/// The page's height in its own units, without changing anything.
const MEASURE: &str = "Math.max(document.documentElement.scrollHeight, document.body ? document.body.scrollHeight : 0)";

/// Makes the document end at LIMIT, so that no more than that is drawn. The body does the
/// cutting: what the root element is told about overflow goes to the window instead. What the
/// page had set is kept in this script world, for `UNCUT`.
const CUT: &str = r#"(function (limit) {
  const root = document.documentElement, body = document.body;
  if (!body || window.r3dCut) return false;
  window.r3dCut = { root: root.style.cssText, body: body.style.cssText, x: scrollX, y: scrollY };
  const set = (element, rules) => Object.entries(rules).forEach(([name, value]) => element.style.setProperty(name, value, "important"));
  set(root, { height: limit + "px", "min-height": "0", "max-height": limit + "px", overflow: "hidden" });
  set(body, { "max-height": limit + "px", "min-height": "0", overflow: "hidden", contain: "paint", "margin-top": "0", "margin-bottom": "0" });
  return true;
})(LIMIT)"#;

const UNCUT: &str = r#"(function () {
  const was = window.r3dCut;
  if (!was) return;
  delete window.r3dCut;
  document.documentElement.style.cssText = was.root;
  if (document.body) document.body.style.cssText = was.body;
  scrollTo(was.x, was.y);
})()"#;

#[derive(Debug)]
pub(super) struct Shot {
    pub path: PathBuf,
    /// The page was taller than the picture.
    pub cut: bool,
}

/// Pictures/Screenshots, where desktops put their own screenshots too.
fn folder() -> PathBuf {
    glib::user_special_dir(glib::UserDirectory::Pictures).unwrap_or_else(|| glib::home_dir().join("Pictures")).join("Screenshots")
}

/// "Title 2026-12-18 14.03.22.png". Titles are the page's to choose: no path, and not too long.
fn file_name(title: &str, time: &str) -> String {
    let title: String = title.chars().map(|c| if matches!(c, '/' | '\\' | ':') || c.is_control() { ' ' } else { c }).collect();
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let title: String = title.trim_start_matches(['.', ' ']).chars().take(80).collect();
    let title = title.trim();
    format!("{} {time}.png", if title.is_empty() { "Screenshot" } else { title })
}

/// How many of the page's units fit into the tallest picture.
fn limit(scale: f64) -> u32 {
    (MAX_HEIGHT as f64 / scale.max(0.1)).floor() as u32
}

/// The top `height` rows of a picture that came out taller than was asked for.
fn top(texture: &gdk::Texture, height: i32) -> gdk::Texture {
    let stride = texture.width() as usize * 4;
    let mut pixels = vec![0u8; stride * texture.height() as usize];
    texture.download(&mut pixels, stride);
    pixels.truncate(stride * height as usize);
    let bytes = glib::Bytes::from_owned(pixels);
    gdk::MemoryTexture::new(texture.width(), height, gdk::MemoryFormat::B8g8r8a8Premultiplied, &bytes, stride).upcast()
}

/// Away from the main thread: a long page takes a second to pack. Returns the file and what is in it.
fn save(texture: gdk::Texture, folder: &Path, name: &str) -> Result<(PathBuf, glib::Bytes), String> {
    let texture = if texture.height() > MAX_HEIGHT as i32 { top(&texture, MAX_HEIGHT as i32) } else { texture };
    let png = texture.save_to_png_bytes();
    drop(texture);
    std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let path = free_path(folder, name);
    std::fs::write(&path, &png).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((path, png))
}

async fn number(view: &WebView, script: &str) -> Option<f64> {
    view.evaluate_javascript_future(script, Some(WORLD), None).await.ok().map(|v| v.to_double())
}

impl Browser {
    /// Takes a picture of the page in front and says where it went.
    pub fn screenshot(self: &Rc<Self>) {
        // One at a time: a second one would find the page already cut by the first.
        thread_local!(static BUSY: Cell<bool> = const { Cell::new(false) });
        let Some(tab) = self.current().filter(|_| !BUSY.replace(true)) else { return };
        let this = self.clone();
        glib::spawn_future_local(async move {
            let shot = this.take_screenshot(&tab, &folder()).await;
            BUSY.set(false);
            let shot = match shot {
                Ok(shot) => shot,
                Err(e) => return this.toast(&format!("Could not take a screenshot: {e}")),
            };
            let title = if shot.cut { "Screenshot saved. The page was too long: only its top is in it" } else { "Screenshot saved" };
            let toast = adw::Toast::builder().title(title).button_label("Open").timeout(6).build();
            toast.connect_button_clicked(clone!(
                #[weak]
                this,
                move |_| {
                    gtk::FileLauncher::new(Some(&gio::File::for_path(&shot.path))).launch(Some(&this.window), gio::Cancellable::NONE, |_| {});
                }
            ));
            this.ui.toasts.add_toast(toast);
        });
    }

    /// Saves a picture of the whole page of `tab` in `folder`, and puts it on the clipboard.
    pub(super) async fn take_screenshot(&self, tab: &Tab, folder: &Path) -> Result<Shot, String> {
        // What is shown: the article, if reader view is open.
        let view = tab.reader().or(tab.view()).filter(|_| tab.failed.borrow().is_none()).ok_or("there is no page")?;
        let name = file_name(&tab.page.title(), &glib::DateTime::now_local().and_then(|t| t.format("%Y-%m-%d %H.%M.%S")).unwrap_or_default());
        // A pixel of the screen is this much of the page's unit.
        let limit = limit(view.zoom_level() * view.scale_factor() as f64);
        let tall = number(&view, MEASURE).await.is_some_and(|height| height > limit as f64);
        let cut = tall && number(&view, &CUT.replace("LIMIT", &limit.to_string())).await.is_some();
        let texture = view.snapshot_future(SnapshotRegion::FullDocument, SnapshotOptions::NONE).await;
        if cut {
            let _ = number(&view, UNCUT).await;
        }
        let texture = texture.map_err(|e| e.message().to_string())?;
        let cut = tall || texture.height() as u32 > MAX_HEIGHT;
        let folder = folder.to_path_buf();
        let (path, png) = gio::spawn_blocking(move || save(texture, &folder, &name)).await.map_err(|_| "it could not be saved".to_string())??;
        // The packed picture, not the drawn one: a few MB on the clipboard instead of 80.
        self.window.clipboard().set_content(Some(&gdk::ContentProvider::for_bytes("image/png", &png))).map_err(|e| e.to_string())?;
        Ok(Shot { path, cut })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{js, page, serve, until};

    #[test]
    fn names_and_limits() {
        assert_eq!(file_name("How Ducks Sleep - The Pond", "2026-12-18 14.03.22"), "How Ducks Sleep - The Pond 2026-12-18 14.03.22.png");
        assert_eq!(file_name("  ../../etc/passwd\n", "T"), "etc passwd T.png");
        assert_eq!(file_name("", "T"), "Screenshot T.png");
        assert_eq!(file_name(&"ä".repeat(300), "T").chars().count(), 80 + " T.png".len());
        assert_eq!(limit(1.0), 16_000);
        // A screen with two pixels to the unit, zoomed to 125%.
        assert_eq!(limit(2.5), 6_400);
    }

    #[gtk::test]
    #[ignore]
    fn a_screenshot_holds_the_whole_page_and_a_long_page_is_cut() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = serve(|path, message| {
            // Red at the top and blue from 1000 down. The long one also has something placed far
            // past the limit, and has scrolled.
            let (height, extra) = match path {
                "/short" => (3_000, ""),
                _ => (50_000, "<div style='position:absolute;top:45000px;height:10px;width:10px'></div><script>scrollTo(0, 2000)</script>"),
            };
            page(message, &format!(
                "<!doctype html><title>Tall: {height}/px</title><style>body{{margin:0}}</style>\
                 <div style='height:1000px;background:#f00'></div><div style='height:{}px;background:#00f'></div>{extra}",
                height - 1000
            ));
        });
        glib::MainContext::default().block_on(async {
            let app = crate::testing::app(data.path()).await;
            let browser = app.front();
            let folder = data.path().join("Pictures").join("Screenshots");
            let pixel = |texture: &gdk::Texture, y: usize| {
                let stride = texture.width() as usize * 4;
                let mut pixels = vec![0u8; stride * texture.height() as usize];
                texture.download(&mut pixels, stride);
                let at = y * stride + stride / 2;
                (pixels[at + 2], pixels[at + 1], pixels[at]) // Kept as blue, green, red.
            };

            browser.open(&format!("{base}/short"), true);
            let tab = browser.current().unwrap();
            let view = tab.view().unwrap();
            until("the page", || !view.is_loading() && view.title().is_some()).await;
            assert_eq!(view.scale_factor(), 1, "the virtual display has one pixel to the unit");
            let shot = browser.take_screenshot(&tab, &folder).await.unwrap();
            let name = shot.path.file_name().unwrap().to_str().unwrap();
            assert!(shot.path.starts_with(&folder) && name.starts_with("Tall 3000 px 20") && name.ends_with(".png"), "{shot:?}");
            let saved = gdk::Texture::from_filename(&shot.path).unwrap();
            // All of the page, not just what the window shows of it.
            assert_eq!((saved.width(), saved.height(), shot.cut), (view.width(), 3_000, false), "{shot:?}");
            assert_eq!((pixel(&saved, 500), pixel(&saved, 2_900)), ((255, 0, 0), (0, 0, 255)));
            assert!(browser.window.clipboard().formats().contain_mime_type("image/png"), "the picture is not on the clipboard");

            browser.open(&format!("{base}/long"), true);
            let tab = browser.current().unwrap();
            let view = tab.view().unwrap();
            until("the long page", || !view.is_loading() && view.title().is_some()).await;
            assert_eq!(js(&view, "scrollY").await, "2000");
            let shot = browser.take_screenshot(&tab, &folder).await.unwrap();
            let saved = gdk::Texture::from_filename(&shot.path).unwrap();
            assert_eq!((saved.height() as u32, shot.cut), (MAX_HEIGHT, true), "{shot:?}");
            assert_eq!((pixel(&saved, 500), pixel(&saved, 15_990)), ((255, 0, 0), (0, 0, 255)));
            // The page is as long as before, where it was, with no styles left on it.
            let after = js(&view, "[document.documentElement.scrollHeight, scrollY, document.documentElement.style.cssText + document.body.style.cssText].join()").await;
            assert_eq!(after, "50000,2000,");
            assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);
        });
    }
}
