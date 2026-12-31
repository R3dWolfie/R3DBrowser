//! Whole folders for pages that ask for one. WebKit asks for files and does not say when a folder is meant,
//! and a page's process sees no files: `folders.js` says why this is done here.
use super::{Browser, Tab, WORLD};
use gtk::glib::clone;
use gtk::prelude::*;
use gtk::{gio, glib};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use webkit6::prelude::*;
use webkit6::{FileChooserRequest, ScriptMessageReply, UserContentInjectedFrames, UserContentManager, UserScript, UserScriptInjectionTime, javascriptcore as jsc};

const HANDLER: &str = "r3dfolder";
/// More than this no page can do anything with, and the browser would be busy for minutes.
const MOST: usize = 100_000;

/// A field for a folder was used: the files that WebKit is about to ask for are to be one, and this says to
/// that very document where in it they are.
pub(crate) struct Asked(ScriptMessageReply, jsc::Context);

impl Asked {
    fn answer(&self, places: &str) {
        self.0.return_value(&jsc::Value::new_string(&self.1, Some(places)));
    }
}

/// Gives the pages of `tab` the scripts.
pub(super) fn connect(tab: &Rc<Tab>, content: &UserContentManager) {
    let (frames, time) = (UserContentInjectedFrames::AllFrames, UserScriptInjectionTime::Start);
    content.add_script(&UserScript::new(include_str!("../folders.js"), frames, time, &[], &[]));
    content.add_script(&UserScript::for_world(include_str!("../folders-bridge.js"), frames, time, WORLD, &[], &[]));
    content.register_script_message_handler_with_reply(HANDLER, Some(WORLD));
    content.connect_script_message_with_reply_received(
        Some(HANDLER),
        clone!(
            #[weak]
            tab,
            #[upgrade_or]
            false,
            move |_, message, reply| {
                let Some(context) = message.context() else { return false };
                if let Some(before) = tab.folder.replace(Some(Asked(reply.clone(), context))) {
                    before.answer("");
                }
                true
            }
        ),
    );
}

/// What is in the folder and those in it, with its place there, as a page is to see it: "album/inner/two.txt".
/// Without what is hidden, and without links, which could lead anywhere, or round in a circle.
fn files_in(folder: &Path) -> Vec<(PathBuf, String)> {
    let (mut files, mut open) = (Vec::new(), vec![(folder.to_path_buf(), folder.file_name().unwrap_or_default().to_string_lossy().into_owned())]);
    while let Some((folder, place)) = open.pop() {
        let mut inside: Vec<_> = std::fs::read_dir(&folder).into_iter().flatten().flatten().collect();
        inside.sort_by_key(|entry| entry.file_name());
        for entry in inside {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(kind) = entry.file_type() else { continue };
            if name.starts_with('.') || files.len() >= MOST {
                continue;
            }
            let place = format!("{place}/{name}");
            if kind.is_dir() {
                open.push((entry.path(), place));
            } else if kind.is_file() && entry.path().to_str().is_some() {
                files.push((entry.path(), place));
            }
        }
    }
    files
}

impl Browser {
    /// WebKit asks for files. Returns whether it is answered here, as they are to be a folder.
    pub(super) fn wants_folder(self: &Rc<Self>, tab: &Tab, request: &FileChooserRequest) -> bool {
        let Some(asked) = tab.folder.take() else { return false };
        let dialog = gtk::FileDialog::builder().title(if request.selects_multiple() { "Choose Folders" } else { "Choose a Folder" }).build();
        let (window, several, request) = (self.window.clone(), request.selects_multiple(), request.clone());
        glib::spawn_future_local(async move {
            #[cfg(test)]
            if let Some(folders) = tests::CHOSEN.take() {
                return give(folders, &asked, &request).await;
            }
            let folders: Vec<gio::File> = if several {
                dialog.select_multiple_folders_future(Some(&window)).await.map(|list| list.iter::<gio::File>().flatten().collect()).unwrap_or_default()
            } else {
                dialog.select_folder_future(Some(&window)).await.into_iter().collect()
            };
            give(folders.iter().filter_map(|folder| folder.path()).collect(), &asked, &request).await;
        });
        true
    }
}

/// Hands the files of the folders over, after where each of them is.
async fn give(folders: Vec<PathBuf>, asked: &Asked, request: &FileChooserRequest) {
    let files = gio::spawn_blocking(move || folders.iter().flat_map(|folder| files_in(folder)).collect::<Vec<_>>()).await.unwrap_or_default();
    if files.is_empty() {
        asked.answer("");
        return request.cancel();
    }
    let places: Vec<&str> = files.iter().map(|(_, place)| place.as_str()).collect();
    asked.answer(&serde_json::to_string(&places).unwrap_or_default());
    let paths: Vec<&str> = files.iter().filter_map(|(path, _)| path.to_str()).collect();
    request.select_files(&paths);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, Input, js, page, pause, serve, until};
    use std::cell::RefCell;

    thread_local! {
        /// What the user chooses, in place of a window that asks.
        pub static CHOSEN: RefCell<Option<Vec<PathBuf>>> = const { RefCell::new(None) };
    }

    #[test]
    fn a_folder_is_listed_without_what_is_hidden_or_leads_away() {
        let dir = tempfile::tempdir().unwrap();
        let album = dir.path().join("album");
        std::fs::create_dir_all(album.join("inner/deep")).unwrap();
        std::fs::create_dir_all(album.join(".git")).unwrap();
        for (name, text) in [("one.txt", "1"), ("inner/two.txt", "2"), ("inner/deep/three.txt", "3"), (".hidden", ""), (".git/config", "")] {
            std::fs::write(album.join(name), text).unwrap();
        }
        std::os::unix::fs::symlink("/etc/passwd", album.join("away")).unwrap();
        std::os::unix::fs::symlink(&album, album.join("round")).unwrap();
        let places: Vec<String> = files_in(&album).into_iter().map(|(path, place)| {
            assert_eq!(path, dir.path().join(&place));
            place
        }).collect();
        assert_eq!(places, ["album/one.txt", "album/inner/two.txt", "album/inner/deep/three.txt"]);
        assert!(files_in(&dir.path().join("gone")).is_empty());
    }

    #[gtk::test]
    #[ignore]
    fn a_whole_folder_goes_to_a_page() {
        const PAGE: &str = "<!doctype html><title>TITLE</title><style>* { position: fixed; inset: 0; width: 100%; height: 100%; opacity: 0.5 }</style>BODY<script>
            var got = '';
            const show = async (files) => got = JSON.stringify(await Promise.all([...files].map(async (file) => [file.webkitRelativePath, file.name, await file.text()])));
            </script>";
        let data = tempfile::tempdir().unwrap();
        let album = data.path().join("album");
        std::fs::create_dir_all(album.join("inner")).unwrap();
        std::fs::write(album.join("one.txt"), "1").unwrap();
        std::fs::write(album.join("inner/two.txt"), "2").unwrap();
        let (_server, base, _) = serve(|path, message| {
            let body = match path {
                "/field" => "<input type=file webkitdirectory onchange='show(this.files)'>",
                // As many pages do it: a field that is in no document.
                "/made" => "<button onclick=\"const one = Object.assign(document.createElement('input'), { type: 'file', webkitdirectory: true, onchange() { show(this.files) } }); one.click()\">Choose</button>",
                "/framed" => "<iframe src='/field'></iframe>",
                _ => "",
            };
            page(message, &PAGE.replace("TITLE", path).replace("BODY", body));
        });
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            let input = Input::new();
            for (path, within) in [("/field", "window"), ("/made", "window"), ("/framed", "frames[0]")] {
                browser.navigate(&format!("{base}{path}"));
                let view = browser.current_view().unwrap();
                until("the page", || !view.is_loading() && view.title().is_some_and(|title| title == path)).await;
                pause(300).await;
                CHOSEN.set(Some(vec![album.clone()]));
                input.click(view.upcast_ref(), 1, &[]);
                for _ in 0..60 {
                    if !js(&view, &format!("{within}.got")).await.is_empty() {
                        break;
                    }
                    pause(50).await;
                }
                assert_eq!(js(&view, &format!("{within}.got")).await, r#"[["album/one.txt","one.txt","1"],["album/inner/two.txt","two.txt","2"]]"#, "{path}");
                assert!(CHOSEN.with_borrow(Option::is_none), "{path}");
                // Nothing chosen: the page hears of nothing, and can ask again.
                js(&view, &format!("{within}.got = ''")).await;
                CHOSEN.set(Some(vec![]));
                input.click(view.upcast_ref(), 1, &[]);
                until("the question", || CHOSEN.with_borrow(Option::is_none)).await;
                pause(300).await;
                assert_eq!(js(&view, &format!("{within}.got")).await, "", "{path}");
            }
        });
    }
}
