//! Files for pages where WebKitGTK gives them none: a whole folder that a page asks for, and what is dropped on it or
//! pasted. A page's process sees no files, and WebKit does not say when a folder is meant: `files.js` has the rest of why.
use super::{Browser, Tab, WORLD};
use gtk::glib::clone;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use webkit6::prelude::*;
use webkit6::{FileChooserRequest, ScriptMessageReply, UserContentInjectedFrames, UserContentManager, UserScript, UserScriptInjectionTime, WebView, javascriptcore as jsc};

const HANDLER: &str = "r3dfiles";
/// More than this no page can do anything with, and the browser would be busy for minutes.
const MOST: usize = 100_000;

/// What the pages of a tab wait for.
#[derive(Default)]
pub(super) struct State {
    /// A field for a folder was used, and WebKit has not asked for the files yet.
    folder: RefCell<Option<Asked>>,
    /// Files are dragged over this frame.
    dragged: RefCell<Option<Asked>>,
    /// What a field of ours in the page is about to ask for: files that were dropped or pasted.
    given: RefCell<Option<Vec<PathBuf>>>,
    /// The first file of the last drop, which is opened if the page does not want it.
    left: RefCell<Option<PathBuf>>,
}

/// A question of one document, which is told where each of the files has its place.
struct Asked(ScriptMessageReply, jsc::Context);

impl Asked {
    fn answer(&self, places: &str) {
        self.0.return_value(&jsc::Value::new_string(&self.1, Some(places)));
    }
}

/// Gives the pages of `tab` the scripts.
pub(super) fn connect(tab: &Rc<Tab>, content: &UserContentManager) {
    let (frames, time) = (UserContentInjectedFrames::AllFrames, UserScriptInjectionTime::Start);
    content.add_script(&UserScript::new(include_str!("../files.js"), frames, time, &[], &[]));
    content.add_script(&UserScript::for_world(include_str!("../files-bridge.js"), frames, time, WORLD, &[], &[]));
    content.register_script_message_handler_with_reply(HANDLER, Some(WORLD));
    content.connect_script_message_with_reply_received(
        Some(HANDLER),
        clone!(
            #[weak]
            tab,
            #[upgrade_or]
            false,
            move |_, message, reply| {
                let (Some(context), Some(view)) = (message.context(), tab.view()) else { return false };
                let asked = Asked(reply.clone(), context);
                let waits = match message.to_str().as_str() {
                    "folder" => &tab.files.folder,
                    "drop" => &tab.files.dragged,
                    "paste" => {
                        glib::spawn_future_local(async move {
                            match files_of(view.clipboard().read_value_future(gdk::FileList::static_type(), glib::Priority::DEFAULT).await) {
                                paths if paths.is_empty() => asked.answer(""),
                                paths => give(&tab, &view, paths, asked).await,
                            }
                        });
                        return true;
                    }
                    "open" => {
                        if let Some(file) = tab.files.left.take() {
                            view.load_uri(&gio::File::for_path(file).uri());
                        }
                        return false;
                    }
                    _ => return false,
                };
                if let Some(before) = waits.replace(Some(asked)) {
                    before.answer("");
                }
                true
            }
        ),
    );
}

/// The files that another program says it drags or has copied.
fn files_of(list: Result<glib::Value, glib::Error>) -> Vec<PathBuf> {
    let list = list.ok().and_then(|list| list.get::<gdk::FileList>().ok());
    list.map(|list| list.files().iter().filter_map(|file| file.path()).collect()).unwrap_or_default()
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

/// WebKit lets no page have files that are dropped on it. So those are taken here, before WebKit has them. Everything
/// else that is dropped is left to it, and so is telling the page what is dragged over it.
pub(super) fn take_drops(tab: &Rc<Tab>, view: &WebView) {
    let drops = gtk::DropTargetAsync::new(None, gdk::DragAction::COPY | gdk::DragAction::MOVE | gdk::DragAction::LINK);
    drops.set_propagation_phase(gtk::PropagationPhase::Capture);
    // Looked up while it is dragged: when it is dropped there is no time to ask.
    let held: Rc<RefCell<Option<(gdk::Drop, Vec<PathBuf>)>>> = Rc::default();
    drops.connect_accept(clone!(
        #[strong]
        held,
        move |_, drop| {
            held.take();
            // A page can say of what is dragged out of it that it is a file of this computer.
            if drop.drag().is_none() && drop.formats().contains_type(gdk::FileList::static_type()) {
                glib::spawn_future_local(clone!(
                    #[strong]
                    held,
                    #[strong]
                    drop,
                    async move {
                        let paths = files_of(drop.read_value_future(gdk::FileList::static_type(), glib::Priority::DEFAULT).await);
                        if !paths.is_empty() {
                            drop.status(gdk::DragAction::COPY, gdk::DragAction::COPY);
                            held.replace(Some((drop, paths)));
                        }
                    }
                ));
            }
            true
        }
    ));
    // Files are taken everywhere, as WebKit does not tell the page that they are any.
    let action = clone!(
        #[strong]
        held,
        move || if held.borrow().is_some() { gdk::DragAction::COPY } else { gdk::DragAction::empty() }
    );
    drops.connect_drag_enter(clone!(
        #[strong]
        action,
        move |_, _, _, _| action()
    ));
    drops.connect_drag_motion(move |_, _, _, _| action());
    drops.connect_drop(clone!(
        #[weak]
        tab,
        #[upgrade_or]
        false,
        move |drops, drop, _, _| {
            let Some((_, paths)) = held.take().filter(|(of, _)| of == drop) else { return false };
            let Some(view) = drops.widget().and_downcast::<WebView>() else { return false };
            drop.finish(gdk::DragAction::COPY);
            tab.files.left.replace(paths.iter().find(|path| path.is_file()).cloned());
            glib::spawn_future_local(async move {
                match tab.files.dragged.take() {
                    Some(asked) => give(&tab, &view, paths, asked).await,
                    // Something without scripts, such as a page of the browser's own.
                    None => {
                        if let Some(file) = tab.files.left.take() {
                            view.load_uri(&gio::File::for_path(file).uri());
                        }
                    }
                }
            });
            true
        }
    ));
    view.add_controller(drops);
}

/// Hands files and folders of the user's to the document that asked.
async fn give(tab: &Tab, view: &WebView, paths: Vec<PathBuf>, asked: Asked) {
    let list = move || {
        let (mut files, mut tops) = (Vec::new(), Vec::new());
        for path in paths {
            let Some(name) = path.file_name().map(|name| name.to_string_lossy().into_owned()) else { continue };
            let is_folder = path.is_dir();
            if is_folder {
                files.extend(files_in(&path));
            } else if path.is_file() && path.to_str().is_some() {
                files.push((path, name.clone()));
            } else {
                continue;
            }
            tops.push((name, is_folder));
        }
        (files, tops)
    };
    let Ok((files, tops)) = gio::spawn_blocking(list).await else { return };
    let (paths, places): (Vec<PathBuf>, Vec<String>) = files.into_iter().unzip();
    let key = glib::uuid_string_random();
    if !paths.is_empty() {
        tab.files.given.replace(Some(paths));
        // The files come out of WebKit's question for them, which this makes it ask.
        view.evaluate_javascript(&format!("r3dFiles('{key}')"), Some(WORLD), None, gio::Cancellable::NONE, |_| {});
    }
    asked.answer(&serde_json::json!({ "key": key.as_str(), "places": places, "tops": tops }).to_string());
}

impl Browser {
    /// WebKit asks for files. Returns whether it is answered here: they are there already, or are to be a folder.
    pub(super) fn gives_files(self: &Rc<Self>, tab: &Tab, request: &FileChooserRequest) -> bool {
        if let Some(paths) = tab.files.given.take() {
            request.select_files(&paths.iter().filter_map(|path| path.to_str()).collect::<Vec<_>>());
            return true;
        }
        let Some(asked) = tab.files.folder.take() else { return false };
        let dialog = gtk::FileDialog::builder().title(if request.selects_multiple() { "Choose Folders" } else { "Choose a Folder" }).build();
        let (window, several, request) = (self.window.clone(), request.selects_multiple(), request.clone());
        glib::spawn_future_local(async move {
            #[cfg(test)]
            if let Some(folders) = tests::CHOSEN.take() {
                return hand_over(folders, &asked, &request).await;
            }
            let folders: Vec<gio::File> = if several {
                dialog.select_multiple_folders_future(Some(&window)).await.map(|list| list.iter::<gio::File>().flatten().collect()).unwrap_or_default()
            } else {
                dialog.select_folder_future(Some(&window)).await.into_iter().collect()
            };
            hand_over(folders.iter().filter_map(|folder| folder.path()).collect(), &asked, &request).await;
        });
        true
    }
}

/// Hands the files of the folders over, after where each of them is.
async fn hand_over(folders: Vec<PathBuf>, asked: &Asked, request: &FileChooserRequest) {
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

    /// The files that the program below lets one drag, in lines.
    const DRAGGED: &str = "R3D_TEST_DRAGGED";

    /// No test: `files_are_dropped_and_pasted` starts it, for a small window in the corner of the screen.
    #[gtk::test]
    #[ignore]
    fn another_program_to_drag_from() {
        let Ok(paths) = std::env::var(DRAGGED) else { return };
        let window = gtk::Window::builder().decorated(false).default_width(40).default_height(40).child(&gtk::Label::new(Some("x"))).build();
        let source = gtk::DragSource::builder().actions(gdk::DragAction::COPY).build();
        source.connect_prepare(move |_, _, _| {
            let files: Vec<gio::File> = paths.lines().map(gio::File::for_path).collect();
            Some(gdk::ContentProvider::for_value(&gdk::FileList::from_array(&files).to_value()))
        });
        window.add_controller(source);
        window.present();
        glib::MainLoop::new(None, false).run();
    }

    /// A page gets files and folders that are dropped on it and pasted, and a field those that are dropped on it. In a frame as
    /// well. A file that nothing takes is opened.
    #[gtk::test]
    #[ignore]
    fn files_are_dropped_and_pasted() {
        const PAGE: &str = r#"<!doctype html><title>TITLE</title><style>* { position: absolute; left: 0; width: 300px; height: 100px } body { margin: 0 }</style>
            <div id=zone></div><input id=field type=file webkitdirectory style="top: 150px"><input id=plain type=file style="top: 300px"><textarea id=text style="left: 350px"></textarea>
            <script>
            var got = '', over = '', seen = 0;
            onmessage = () => seen++;
            const sorted = (list) => JSON.stringify(list.sort((a, b) => a[0] < b[0] ? -1 : 1));
            field.onchange = plain.onchange = async (event) => got = 'field ' + sorted(await Promise.all([...event.target.files].map(async (file) => [file.webkitRelativePath || file.name, await file.text()])));
            zone.ondragenter = zone.ondragover = (event) => {
                const { types, items } = event.dataTransfer;
                over = [types, items[0].kind, items.length].join();
                if (types.includes('Files')) event.preventDefault();
            };
            const walk = async (entry) => {
                if (entry.isFile) return [[entry.fullPath, await (await new Promise((done, failed) => entry.file(done, failed))).text()]];
                const reader = entry.createReader(), all = [];
                for (let some; (some = await new Promise((done, failed) => reader.readEntries(done, failed))).length;) all.push(...some);
                return (await Promise.all(all.map(walk))).flat();
            };
            const take = (event, { items, files, types }) => {
                event.preventDefault();
                const kinds = [...items].map((item) => item.kind + ':' + item.webkitGetAsEntry().constructor.name).join();
                Promise.all([...items].map((item) => walk(item.webkitGetAsEntry()))).then((all) => got = `${kinds} ${types} ${[...files].map((file) => file.name)} ${sorted(all.flat())}`, (why) => got = 'failed: ' + why);
            };
            zone.ondrop = (event) => (seen += event.clientX !== 50 || event.clientY !== 40, take(event, event.dataTransfer));
            onpaste = (event) => take(event, event.clipboardData);
            </script>"#;
        let data = tempfile::tempdir().unwrap();
        let (album, beside) = (data.path().join("album"), data.path().join("beside.txt"));
        std::fs::create_dir_all(album.join("inner/deep")).unwrap();
        for (path, text) in [("album/one.txt", "1"), ("album/inner/two.txt", "2"), ("album/inner/deep/three.txt", "3"), ("beside.txt", "4")] {
            std::fs::write(data.path().join(path), text).unwrap();
        }
        let (_server, base, _) = serve(|path, message| {
            let framed = format!("<!doctype html><title>{path}</title><style>* {{ margin: 0 }} iframe {{ border: 0; width: 700px; height: 420px }}</style><iframe src='/inner'></iframe><script>var seen = 0; onmessage = () => seen++</script>");
            page(message, &if path == "/framed" { framed } else { PAGE.replace("TITLE", path) });
        });
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            let input = Input::new();
            let drag = async |view: &WebView, paths: &[&Path], x: f32, y: f32| {
                // WebKit shows a page no files that are dragged out of its own program, so another one is started.
                let paths: Vec<&str> = paths.iter().filter_map(|path| path.to_str()).collect();
                let mut other = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--ignored", "--exact", "browser::files::tests::another_program_to_drag_from"])
                    .env(DRAGGED, paths.join("\n"))
                    .stdout(std::process::Stdio::null())
                    .spawn()
                    .unwrap();
                pause(1500).await;
                let root = view.root().unwrap();
                let (dx, dy) = root.native().unwrap().surface_transform();
                let at = view.compute_point(&root, &gtk::graphene::Point::new(x, y)).unwrap();
                let (from, to) = ((20.0, 20.0), (at.x() + dx as f32, at.y() + dy as f32));
                input.move_to(from.0, from.1);
                pause(100).await;
                input.send_button(1, true);
                for step in 0..=10 {
                    input.move_to(from.0 + (to.0 - from.0) * step as f32 / 10.0, from.1 + (to.1 - from.1) * step as f32 / 10.0);
                    pause(60).await;
                }
                pause(300).await;
                input.send_button(1, false);
                pause(300).await;
                let _ = other.kill().and_then(|()| other.wait());
            };
            let whole = |before: &str, beside: &str| format!(r#"[["{before}album/inner/deep/three.txt","3"],["{before}album/inner/two.txt","2"],["{before}album/one.txt","1"]{beside}]"#);
            for (path, within) in [("/page", "window"), ("/framed", "frames[0]")] {
                browser.navigate(&format!("{base}{path}"));
                let view = browser.current_view().unwrap();
                until("the page", || !view.is_loading() && view.title().is_some_and(|title| title == path)).await;
                pause(500).await;
                let got = async |what: &str| {
                    let mut got = String::new();
                    for _ in 0..80 {
                        got = js(&view, &format!("{within}.got")).await;
                        if !got.is_empty() {
                            break;
                        }
                        pause(50).await;
                    }
                    js(&view, &format!("{within}.got = ''")).await;
                    println!("{path}, {what}: {got}");
                    got
                };
                drag(&view, &[&beside], 50.0, 40.0).await;
                let file = r#"file:FileSystemFileEntry Files beside.txt [["/beside.txt","4"]]"#;
                assert_eq!(got("a file").await, file);
                assert_eq!(js(&view, &format!("{within}.over")).await, "Files,file,1");
                drag(&view, &[&beside], 50.0, 350.0).await;
                assert_eq!(got("a file on a field").await, r#"field [["beside.txt","4"]]"#);
                drag(&view, &[&album, &beside], 50.0, 40.0).await;
                assert_eq!(got("a folder and a file").await, format!("file:FileSystemDirectoryEntry,file:FileSystemFileEntry Files album,beside.txt {}", whole("/", r#",["/beside.txt","4"]"#)));
                drag(&view, &[&album], 50.0, 200.0).await;
                assert_eq!(got("a folder on a field").await, format!("field {}", whole("", "")));
                view.clipboard().set(&gdk::FileList::from_array(&[gio::File::for_path(&beside)]));
                js(&view, &format!("{within}.text.focus()")).await;
                view.grab_focus();
                pause(300).await;
                input.key("v", &["Control_L"]);
                assert_eq!(got("pasted").await, file);
                assert_eq!(js(&view, &format!("{within}.text.value")).await, "");
                assert_eq!(js(&view, "seen + (frames[0]?.seen ?? 0)").await, "0", "the page sees nothing of ours, and the drops where they were");
            }
            let view = browser.current_view().unwrap();
            drag(&view, &[&beside], 600.0, 300.0).await;
            until("the file is opened", || view.uri().is_some_and(|uri| uri.starts_with("file://") && uri.ends_with("/beside.txt"))).await;
        });
    }
}
