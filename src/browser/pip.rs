//! Picture-in-picture: a video in a small window of its own, which goes on playing while other
//! tabs and other programs are used.
//!
//! WebKitGTK has no picture-in-picture, so the tab's own view is moved into the small window: the
//! page goes on playing in its process and nothing is loaded twice. While it is there, `pip.css`
//! shows the video alone, filling the view. The tab shows a note in its place, and gets the view
//! back when the small window closes.
use super::{Browser, Tab, WORLD};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib};
use r3dbrowser_core::pip::{TITLE, Video, WIDTHS, size};
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};
use webkit6::prelude::*;
use webkit6::{LoadEvent, UserContentInjectedFrames, UserStyleLevel, UserStyleSheet, WebView};

/// How often a video in its window is asked whether it still plays, and is still there.
const ASKED_EVERY: Duration = Duration::from_secs(2);

/// What a tab holds while its video is in the small window.
pub(super) struct Pip {
    window: adw::Window,
    /// The view is in here.
    holder: adw::Bin,
    sheet: UserStyleSheet,
    /// Ends it when the page leaves.
    left: glib::SignalHandlerId,
    asking: glib::SourceId,
    /// It began because the tab was left, so it ends when the tab is back in front.
    auto: bool,
}

impl Tab {
    /// Whether the tab's video is in a small window of its own.
    pub(crate) fn in_pip(&self) -> bool {
        self.pip.borrow().is_some()
    }
}

thread_local!(static OPEN: Cell<u32> = const { Cell::new(0) });

impl Browser {
    /// Shows the video of the tab in front in a small window, or puts it back.
    pub fn toggle_pip(self: &Rc<Self>) {
        if let Some(tab) = self.current() {
            self.toggle_pip_of(&tab, None);
        }
    }

    /// The same for any tab. `media` is the address of the video that was right-clicked.
    pub(super) fn toggle_pip_of(self: &Rc<Self>, tab: &Rc<Tab>, media: Option<String>) {
        if !self.end_pip(tab) {
            self.pip_of(tab, media, false);
        }
    }

    /// The tab in front is now `tab`, and was `left`. A video that plays with sound in the tab
    /// that was left goes on in the small window; one that went there so comes back to its tab.
    pub(super) fn tab_left(self: &Rc<Self>, left: Option<&Rc<Tab>>, tab: &Rc<Tab>) {
        if tab.pip.borrow().as_ref().is_some_and(|pip| pip.auto) {
            self.end_pip(tab);
        }
        let Some(left) = left.filter(|left| !Rc::ptr_eq(left, tab)) else { return };
        let playing = left.view().is_some_and(|view| view.is_playing_audio());
        // Both sides of a split view are on screen.
        let beside = self.split_partner(tab).is_some_and(|partner| Rc::ptr_eq(&partner, left));
        if playing && !beside && !left.in_pip() && left.owner().is_some() && self.app.settings.borrow().pip_auto {
            self.pip_of(left, None, true);
        }
    }

    /// Finds the video of `tab` and shows it in the small window. `auto` when the tab was left
    /// while it played: then only a video that plays goes, and nothing is said if there is none.
    fn pip_of(self: &Rc<Self>, tab: &Rc<Tab>, media: Option<String>, auto: bool) {
        let none = move |this: &Self| {
            if !auto {
                this.toast("No video on this page");
            }
        };
        let page = tab.failed.borrow().is_none() && !tab.controlled() && tab.extension.borrow().is_none();
        let Some(view) = tab.view().filter(|_| page) else { return none(self) };
        let (this, tab) = (self.clone(), tab.clone());
        glib::spawn_future_local(async move {
            let script = format!("{}({})", include_str!("../pip.js"), serde_json::json!(media));
            let found = view.evaluate_javascript_future(&script, Some(WORLD), None).await;
            let Some(video) = found.ok().and_then(|v| serde_json::from_str::<Video>(&v.to_str()).ok()) else {
                return none(&this);
            };
            // The page may have gone while it was asked, or the command may have been given twice;
            // a tab that was left may be back in front.
            let gone = tab.view().as_ref() != Some(&view) || tab.in_pip() || tab.owner().is_none();
            if gone || (auto && (video.state != "playing" || this.in_front(&tab))) {
                return unmark(&view);
            }
            this.start_pip(&tab, &view, &video, auto);
        });
    }

    fn start_pip(self: &Rc<Self>, tab: &Rc<Tab>, view: &WebView, video: &Video, auto: bool) {
        let Some(content) = view.user_content_manager() else { return unmark(view) };
        let sheet = UserStyleSheet::new(include_str!("../pip.css"), UserContentInjectedFrames::TopFrame, UserStyleLevel::User, &[], &[]);
        content.add_style_sheet(&sheet);
        self.close_reader(tab);

        // The note where the page was. Putting it there takes the view out.
        let back = gtk::Button::builder().label("Back to Tab").halign(gtk::Align::Center).css_classes(["pill"]).build();
        let note = adw::StatusPage::builder().title("Playing in picture-in-picture").child(&back).build();
        tab.bin.set_child(Some(&note));

        // Clicks are for the window: it is dragged by any part of it.
        view.set_can_target(false);
        let holder = adw::Bin::builder().child(view).build();
        let frame = video.state == "frame";
        let play = gtk::Button::builder().css_classes(["osd", "circular"]).visible(!frame).build();
        show_state(&play, &video.state);
        let restore = gtk::Button::builder().icon_name("view-restore-symbolic").tooltip_text("Back to tab").css_classes(["osd", "circular"]).build();
        let controls = gtk::Box::builder().spacing(12).halign(gtk::Align::Center).valign(gtk::Align::Center).css_classes(["pip-controls"]).build();
        controls.append(&play);
        controls.append(&restore);
        let shown = gtk::Revealer::builder().child(&controls).transition_type(gtk::RevealerTransitionType::Crossfade).build();
        let over = gtk::Overlay::builder().child(&holder).build();
        over.add_overlay(&shown);

        let (width, height) = size(self.app.settings.borrow().pip_width, video.width, video.height);
        let window = adw::Window::builder().title(TITLE).default_width(width).default_height(height).content(&over).css_classes(["pip"]).build();

        let end = clone!(
            #[weak]
            tab,
            move || {
                if let Some(this) = tab.owner() {
                    this.end_pip(&tab);
                }
            }
        );
        back.connect_clicked({
            let end = end.clone();
            move |_| end()
        });
        restore.connect_clicked({
            let end = end.clone();
            move |_| end()
        });
        window.connect_close_request({
            let end = end.clone();
            move |_| {
                end();
                glib::Propagation::Stop
            }
        });
        // The command's own keys work in the small window too.
        let keys = gtk::ShortcutController::new();
        for key in self.app.keys("picture-in-picture") {
            let end = end.clone();
            let action = gtk::CallbackAction::new(move |_, _| {
                end();
                glib::Propagation::Stop
            });
            keys.add_shortcut(gtk::Shortcut::new(gtk::ShortcutTrigger::parse_string(&key), Some(action)));
        }
        window.add_controller(keys);

        play.connect_clicked(clone!(
            #[weak]
            view,
            move |play| ask(&view, "r3dPip.toggle(), r3dPip.state()", play)
        ));
        // The buttons show while the mouse is over the window.
        let hover = gtk::EventControllerMotion::new();
        hover.connect_enter(clone!(
            #[weak]
            shown,
            move |_, _, _| shown.set_reveal_child(true)
        ));
        hover.connect_leave(clone!(
            #[weak]
            shown,
            move |_| shown.set_reveal_child(false)
        ));
        over.add_controller(hover);
        // Dragged from anywhere. A click that does not move is left to the buttons.
        let drag = gtk::GestureDrag::new();
        drag.connect_drag_update(clone!(
            #[weak]
            window,
            move |drag, x, y| {
                let (Some((from_x, from_y)), Some(device)) = (drag.start_point(), drag.device()) else { return };
                let surface = window.surface().and_downcast::<gdk::Toplevel>();
                if let Some(surface) = surface.filter(|_| x.abs() > 4.0 || y.abs() > 4.0) {
                    drag.set_state(gtk::EventSequenceState::Claimed);
                    surface.begin_move(&device, drag.current_button() as i32, from_x + x, from_y + y, drag.current_event_time());
                    drag.reset();
                }
            }
        ));
        over.add_controller(drag);

        // A page that goes elsewhere takes its video along.
        let left = view.connect_load_changed({
            let end = end.clone();
            move |_, event| {
                if event == LoadEvent::Committed {
                    end();
                }
            }
        });
        // So does a page that takes the video out of itself. The button follows the video, which
        // the page can stop too.
        let asking = glib::timeout_add_local(
            ASKED_EVERY,
            clone!(
                #[weak]
                view,
                #[weak]
                play,
                #[upgrade_or]
                glib::ControlFlow::Break,
                move || {
                    let end = end.clone();
                    glib::spawn_future_local(async move {
                        let state = view.evaluate_javascript_future("globalThis.r3dPip ? r3dPip.state() : 'gone'", Some(WORLD), None).await;
                        match state.map(|s| s.to_str().to_string()) {
                            Ok(state) if state == "gone" => end(),
                            Ok(state) => show_state(&play, &state),
                            Err(_) => {}
                        }
                    });
                    glib::ControlFlow::Continue
                }
            ),
        );

        tab.pip.replace(Some(Pip { window: window.clone(), holder, sheet, left, asking, auto }));
        if OPEN.replace(OPEN.get() + 1) == 0 {
            float::start(&self.app);
        }
        if auto {
            // Leaving a tab is no reason to leave the browser: the keys stay with it.
            let shown = Instant::now();
            window.connect_is_active_notify(clone!(
                #[weak(rename_to = main)]
                self.window,
                move |window| {
                    if window.is_active() && shown.elapsed() < Duration::from_secs(2) {
                        main.present();
                    }
                }
            ));
        }
        window.present();
    }

    /// Puts the video of `tab` back into its page and the page back into the tab. Returns whether
    /// it was in a small window.
    pub(crate) fn end_pip(&self, tab: &Tab) -> bool {
        let Some(pip) = tab.pip.take() else { return false };
        pip.asking.remove();
        let wide = pip.window.width();
        if wide > 0 && !self.private {
            self.app.change(|s| s.pip_width = wide.clamp(WIDTHS.0, WIDTHS.1));
        }
        pip.holder.set_child(gtk::Widget::NONE);
        // Not there if the tab is about to sleep or to get another view.
        if let Some(view) = tab.view() {
            view.disconnect(pip.left);
            if let Some(content) = view.user_content_manager() {
                content.remove_style_sheet(&pip.sheet);
            }
            unmark(&view);
            view.set_can_target(true);
            tab.bin.set_child(Some(&view));
            if self.in_front(tab) {
                view.grab_focus();
            }
        }
        pip.window.destroy();
        if OPEN.replace(OPEN.get().saturating_sub(1)) == 1 {
            float::stop();
        }
        true
    }

    /// The window is closing: its videos come back first.
    pub(super) fn end_all_pip(&self) {
        let tabs = self.tabs.borrow().clone();
        for tab in tabs {
            self.end_pip(&tab);
        }
    }
}

/// Takes the marks off the video, so that `pip.css` no longer finds it.
fn unmark(view: &WebView) {
    view.evaluate_javascript("globalThis.r3dPip?.end()", Some(WORLD), None, gio::Cancellable::NONE, |_| {});
}

/// Makes the play button say what a press will do.
fn show_state(play: &gtk::Button, state: &str) {
    let paused = state == "paused";
    play.set_icon_name(if paused { "media-playback-start-symbolic" } else { "media-playback-pause-symbolic" });
    play.set_tooltip_text(Some(if paused { "Play" } else { "Pause" }));
}

/// Runs a script that ends in the video's state, and shows that on the button.
fn ask(view: &WebView, script: &str, play: &gtk::Button) {
    let (view, script, play) = (view.clone(), script.to_string(), play.downgrade());
    glib::spawn_future_local(async move {
        let state = view.evaluate_javascript_future(&script, Some(WORLD), None).await;
        if let (Ok(state), Some(play)) = (state, play.upgrade()) {
            show_state(&play, &state.to_str());
        }
    });
}

/// Staying on top. GTK 4 lets no program put its own window above the others or say where it
/// goes, and Wayland has no way to ask. KDE's window manager runs scripts that are handed to it
/// over D-Bus, without asking anyone: one such script, loaded while a small window is open,
/// keeps those of this process above the others, on every desktop, out of the task bar, and puts
/// each in the corner it was last left in. On other desktops the window is an ordinary one.
mod float {
    use crate::app::App;
    use gtk::prelude::*;
    use gtk::{gio, glib};
    use std::rc::Rc;

    thread_local!(static LOADS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) });

    /// The script's name to KWin: of this browser, and of this time it is loaded. KWin lets go
    /// of a script a moment after it is told to, and until then takes no other of its name.
    fn name() -> String {
        format!("r3dbrowser-pip-{}-{}", std::process::id(), LOADS.get())
    }

    /// The script. A window is known by this process and its title. `corner` counts from the top
    /// left, clockwise; when the user lets go of the window, the corner nearest to it is told to
    /// the browser's action `pip-corner`.
    pub(super) fn script(pid: u32, corner: u8, bus: &str, path: &str) -> String {
        format!(
            r#"const margin = 24;
function ours(w) {{ return w && w.pid === {pid} && w.caption.indexOf("{title}") === 0; }}
function place(w, corner) {{
    const area = workspace.clientArea(KWin.PlacementArea, w), size = w.frameGeometry;
    const right = corner === 1 || corner === 2, bottom = corner === 2 || corner === 3;
    w.frameGeometry = {{
        x: right ? area.x + area.width - size.width - margin : area.x + margin,
        y: bottom ? area.y + area.height - size.height - margin : area.y + margin,
        width: size.width, height: size.height,
    }};
}}
function nearest(w) {{
    const area = workspace.clientArea(KWin.PlacementArea, w), size = w.frameGeometry;
    const right = size.x + size.width / 2 > area.x + area.width / 2, bottom = size.y + size.height / 2 > area.y + area.height / 2;
    return bottom ? (right ? 2 : 3) : (right ? 1 : 0);
}}
function float(w) {{
    if (!ours(w)) return;
    w.keepAbove = true;
    w.onAllDesktops = true;
    w.skipTaskbar = true;
    w.skipPager = true;
    w.skipSwitcher = true;
    place(w, {corner});
    w.interactiveMoveResizeFinished.connect(function () {{
        callDBus("{bus}", "{path}", "org.freedesktop.Application", "ActivateAction", "pip-corner", [String(nearest(w))], {{}});
    }});
}}
workspace.windowAdded.connect(float);
workspace.windowList().forEach(float);
"#,
            title = super::TITLE
        )
    }

    async fn call(bus: &gio::DBusConnection, path: &str, interface: &str, method: &str, arguments: Option<glib::Variant>) -> Option<glib::Variant> {
        // Never started for this: without KWin there is nothing to do.
        let flags = gio::DBusCallFlags::NO_AUTO_START;
        bus.call_future(Some("org.kde.KWin"), path, interface, method, arguments.as_ref(), None, flags, 2000).await.ok()
    }

    /// Hands the script to KWin, if this is its desktop.
    pub(super) fn start(app: &Rc<App>) {
        let kde = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| desktop.contains("KDE"));
        let Some(bus) = app.gtk.dbus_connection().filter(|_| kde) else { return };
        let (Some(own), Some(path)) = (bus.unique_name(), app.gtk.dbus_object_path()) else { return };
        // The corner comes back through an action of the application.
        if app.gtk.lookup_action("pip-corner").is_none() {
            let corner = gio::SimpleAction::new("pip-corner", Some(glib::VariantTy::STRING));
            let weak = Rc::downgrade(app);
            corner.connect_activate(move |_, corner| {
                let corner = corner.and_then(|c| c.str()?.parse::<u8>().ok()).filter(|c| *c < 4);
                if let (Some(app), Some(corner)) = (weak.upgrade(), corner) {
                    app.change(|s| s.pip_corner = corner);
                }
            });
            app.gtk.add_action(&corner);
        }
        let script = script(std::process::id(), app.settings.borrow().pip_corner, &own, &path);
        LOADS.set(LOADS.get() + 1);
        glib::spawn_future_local(async move { load(&bus, &name(), &script).await });
    }

    /// Has KWin run a script under a name.
    pub(super) async fn load(bus: &gio::DBusConnection, name: &str, script: &str) {
        let file = glib::user_runtime_dir().join(format!("{name}.js"));
        if std::fs::write(&file, script).is_err() {
            return;
        }
        let loaded = call(bus, "/Scripting", "org.kde.kwin.Scripting", "loadScript", Some((file.to_string_lossy().to_string(), name).to_variant())).await;
        // Every script that waits is started. KWin also gives each a number to start it by, but
        // hands a number out again once a script with a lower one has gone.
        if loaded.is_some() {
            call(bus, "/Scripting", "org.kde.kwin.Scripting", "start", None).await;
        }
        let _ = std::fs::remove_file(&file);
    }

    /// The last small window has closed: KWin lets go of the script.
    pub(super) fn stop() {
        let kde = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| desktop.contains("KDE"));
        let Some(bus) = gio::Application::default().and_then(|app| app.dbus_connection()).filter(|_| kde) else { return };
        let name = name();
        glib::spawn_future_local(async move {
            call(&bus, "/Scripting", "org.kde.kwin.Scripting", "unloadScript", Some((name,).to_variant())).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_script_for_kwin_names_this_process_and_the_corner() {
        let script = float::script(4242, 2, ":1.77", "/com/r3dwolfie/r3dbrowser");
        assert!(script.contains("w.pid === 4242") && script.contains(r#"w.caption.indexOf("Picture-in-picture") === 0"#), "{script}");
        assert!(script.contains("place(w, 2);") && script.contains(r#"callDBus(":1.77", "/com/r3dwolfie/r3dbrowser""#), "{script}");
        assert!(script.contains("w.keepAbove = true;") && script.contains("w.onAllDesktops = true;"));
    }
}

#[cfg(test)]
mod pages {
    use super::*;
    use crate::settings::{Autoplay, Scheme};
    use crate::testing::{self, js, page, pause, serve, until};

    const PLAYER: &str = "<!doctype html><title>player</title><body style='margin:40px'><h1>A film</h1>
        <div style='transform:scale(0.9);overflow:hidden;width:320px'><video id=film src=/film.webm muted autoplay loop width=320 height=180></video></div>
        <p>And a page around it.</p>";

    /// Twenty seconds of a moving test picture, made by ffmpeg.
    fn film() -> Vec<u8> {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("film.webm");
        let made = std::process::Command::new("ffmpeg")
            .args(["-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=320x180:rate=10:duration=20", "-c:v", "libvpx", "-b:v", "60k", "-an"])
            .arg(&file)
            .status();
        assert!(made.is_ok_and(|m| m.success()), "ffmpeg is needed to make the video");
        std::fs::read(file).unwrap()
    }

    fn window_of(tab: &Tab) -> Option<adw::Window> {
        tab.pip.borrow().as_ref().map(|pip| pip.window.clone())
    }

    /// Whether the film plays: its time moves on.
    async fn plays(view: &WebView) -> bool {
        let time = async || js(view, "film.currentTime").await.parse::<f64>().unwrap();
        let before = time().await;
        pause(1200).await;
        time().await > before + 0.4
    }

    #[gtk::test]
    #[ignore]
    fn a_video_plays_on_in_a_window_of_its_own() {
        let data = tempfile::tempdir().unwrap();
        let film = film();
        let (_server, base, _) = serve(move |path, message| match path {
            "/film.webm" => message.set_response(Some("video/webm"), soup::MemoryUse::Copy, &film),
            "/plain" => page(message, "<!doctype html><title>plain</title><p>No video here."),
            _ => page(message, PLAYER),
        });
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            let load = async |path: &str, title: &str| {
                browser.navigate(&format!("{base}{path}"));
                let view = browser.current_view().unwrap();
                until("the page", || !view.is_loading() && view.title().is_some_and(|t| t == title)).await;
                view
            };
            // WebKit has none of its own: it lists AllowsPictureInPictureMediaPlayback and
            // VideoPresentationManager among its features, but switching them on adds nothing
            // here. If this fails, it has, and may do this better.
            let plain = load("/plain", "plain").await;
            assert_eq!(js(&plain, "typeof HTMLVideoElement.prototype.requestPictureInPicture + typeof HTMLVideoElement.prototype.webkitSetPresentationMode").await, "undefinedundefined");
            let tab = browser.current().unwrap();
            browser.toggle_pip();
            pause(500).await;
            assert!(!tab.in_pip(), "a page without a video has nothing to show");
            drop(plain);

            let view = load("/", "player").await;
            until("the film to load", || view.is_playing_audio() || !view.is_loading()).await;
            assert!(plays(&view).await);
            // In a page that was made dark the film is turned back: in the small window nothing is turned at all.
            app.change(|s| s.scheme = Scheme::Dark);
            let turned = "[document.documentElement, film].map(it => getComputedStyle(it).filter).join()";
            let started = std::time::Instant::now();
            while js(&view, turned).await.split(',').any(|filter| filter == "none") {
                assert!(started.elapsed().as_secs() < 20, "the page was not made dark: {}", js(&view, turned).await);
                pause(200).await;
            }
            browser.toggle_pip();
            until("the small window", || tab.in_pip()).await;
            assert_eq!(js(&view, turned).await, "none,none", "the film's colours are the wrong way round");
            let window = window_of(&tab).unwrap();
            until("the small window to show", || window.is_mapped() && window.width() > 0).await;
            // The same view, in the other window, with the video alone and filling it.
            assert_eq!(view.root().and_downcast::<adw::Window>().as_ref(), Some(&window));
            assert_eq!(tab.view().as_ref(), Some(&view));
            assert_eq!((window.default_width(), window.default_height()), (400, 225), "the shape of the video");
            assert!(testing::button(&tab.bin, "Back to Tab").is_some());
            assert!(plays(&view).await, "the video stopped when it moved");
            let fills = "(() => { const b = film.getBoundingClientRect(); return [b.left, b.top, b.width === innerWidth, b.height === innerHeight, getComputedStyle(document.querySelector('h1')).visibility].join() })()";
            assert_eq!(js(&view, fills).await, "0,0,true,true,hidden");
            for (scheme, name) in [(Scheme::Dark, "dark"), (Scheme::Light, "light")] {
                app.change(|s| s.scheme = scheme);
                // The buttons show while the mouse is over the window, which is at the top left.
                let mouse = testing::Input::new();
                mouse.move_to(600.0, 600.0);
                pause(200).await;
                mouse.move_to(150.0, 80.0);
                testing::shot(&format!("pip-{name}")).await;
            }

            // A player that starts anew with another film element, as YouTube's may in a small window.
            js(&view, "film.replaceWith(film.cloneNode())").await;
            pause(4500).await;
            assert!(tab.in_pip(), "the small window closed when the page made its film anew");
            assert_eq!(js(&view, fills).await, "0,0,true,true,hidden", "the new film is not shown alone");

            // It does not sleep in the background, however long it is left.
            browser.open("", true);
            assert!(!browser.sleepy_tabs().iter().any(|t| Rc::ptr_eq(t, &tab)));
            browser.sleep_idle_tabs(Duration::ZERO, Duration::ZERO);
            assert!(tab.view().is_some() && tab.in_pip());
            assert!(plays(&view).await, "the video stopped behind another tab");
            browser.close_tab();
            // Nor behind another workspace, from where it comes back as from anywhere.
            let work = app.workspaces.add("Work").unwrap().id;
            browser.show_workspace(work);
            browser.sleep_idle_tabs(Duration::ZERO, Duration::ZERO);
            assert!(tab.view().is_some() && tab.in_pip());
            assert!(plays(&view).await, "the video stopped behind another workspace");
            testing::button(&tab.bin, "Back to Tab").unwrap().emit_clicked();
            assert!(!tab.in_pip() && view.parent().as_ref() == Some(tab.bin.upcast_ref()));
            browser.show_workspace(tab.workspace.get());
            until("the page to show again", || view.is_mapped()).await;
            assert!(plays(&view).await);
            browser.toggle_pip();
            until("the small window", || tab.in_pip()).await;
            // A window that is kept keeps what was in it.
            drop(window);
            let window = window_of(&tab).unwrap();

            // Pause and play.
            let play = testing::button(&window, "Pause").expect("a button that pauses");
            play.emit_clicked();
            until("the video to pause", || play.tooltip_text().is_some_and(|t| t == "Play")).await;
            assert_eq!(js(&view, "film.paused").await, "true");
            play.emit_clicked();
            until("the video to play", || play.tooltip_text().is_some_and(|t| t == "Pause")).await;
            assert!(plays(&view).await);

            // Back to the tab: the page as it was, still playing.
            testing::button(&tab.bin, "Back to Tab").unwrap().emit_clicked();
            assert!(!tab.in_pip() && !window.is_visible());
            drop((window, play));
            assert_eq!(view.root().and_downcast::<adw::ApplicationWindow>().as_ref(), Some(&browser.window));
            until("the page to be whole again", || view.is_mapped()).await;
            let whole = "[film.getBoundingClientRect().width, getComputedStyle(document.querySelector('h1')).visibility, document.querySelectorAll('[r3d-pip], [r3d-pip-path]').length].join()";
            for _ in 0..40 {
                pause(50).await;
                if js(&view, whole).await == "288,visible,0" {
                    break;
                }
            }
            assert_eq!(js(&view, whole).await, "288,visible,0");
            assert!(plays(&view).await, "the video stopped when it came back");

            // The command again brings it back too, as does closing the small window.
            browser.toggle_pip();
            until("the small window", || tab.in_pip()).await;
            browser.toggle_pip();
            assert!(!tab.in_pip());
            browser.toggle_pip();
            until("the small window", || tab.in_pip()).await;
            window_of(&tab).unwrap().close();
            assert!(!tab.in_pip() && view.parent().is_some());

            // A page that goes elsewhere takes its view back.
            browser.toggle_pip();
            until("the small window", || tab.in_pip()).await;
            view.load_uri(&format!("{base}/plain"));
            until("the next page", || !view.is_loading() && view.title().is_some_and(|t| t == "plain")).await;
            assert!(!tab.in_pip());
            assert_eq!(view.root().and_downcast::<adw::ApplicationWindow>().as_ref(), Some(&browser.window));

            // Closing the tab closes the window, and frees the page.
            load("/", "player").await;
            assert!(plays(&view).await);
            browser.toggle_pip();
            until("the small window", || tab.in_pip()).await;
            let window = window_of(&tab).unwrap().downgrade();
            let weak = view.downgrade();
            drop(view);
            // From another workspace than the tab's.
            browser.show_workspace(work);
            browser.close(&tab);
            drop(tab);
            until("the window to go", || window.upgrade().is_none_or(|w| !w.is_visible())).await;
            until("the page to go", || weak.upgrade().is_none()).await;
        });
    }

    /// The test picture with a tone, which a tab plays with sound.
    fn film_with_sound() -> Vec<u8> {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("film.webm");
        let made = std::process::Command::new("ffmpeg")
            .args(["-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=320x180:rate=10:duration=20", "-f", "lavfi", "-i", "sine=frequency=440:duration=20"])
            .args(["-c:v", "libvpx", "-b:v", "60k", "-c:a", "libvorbis", "-shortest"])
            .arg(&file)
            .status();
        assert!(made.is_ok_and(|m| m.success()), "ffmpeg is needed to make the video");
        std::fs::read(file).unwrap()
    }

    #[gtk::test]
    #[ignore]
    fn a_video_with_sound_pops_out_when_its_tab_is_left() {
        let data = tempfile::tempdir().unwrap();
        let film = film_with_sound();
        let (_server, base, _) = serve(move |path, message| match path {
            "/film.webm" => message.set_response(Some("video/webm"), soup::MemoryUse::Copy, &film),
            _ => page(message, "<!doctype html><title>sound</title><h1>A film</h1><video id=film src=/film.webm autoplay loop width=320 height=180></video>"),
        });
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            app.change(|s| s.autoplay = Autoplay::Allow);
            let browser = app.front();
            browser.navigate(&base);
            let tab = browser.current().unwrap();
            let view = tab.view().unwrap();
            until("the film to play with sound", || view.is_playing_audio()).await;

            // Another tab: the video goes on in the small window.
            browser.open("", true);
            let other = browser.current().unwrap();
            until("the small window", || tab.in_pip()).await;
            let window = window_of(&tab).unwrap();
            until("the small window to show", || window.is_mapped()).await;
            assert_eq!(view.root().and_downcast::<adw::Window>().as_ref(), Some(&window));
            assert!(plays(&view).await, "the video stopped when it moved");
            // The keys stay with the browser. Only a window manager gives them, so this is seen under
            // scripts/kwin.sh, which without the browser taking them back gave them to the small window.
            if std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| desktop.contains("KDE")) {
                assert!(browser.window.is_active() && !window.is_active(), "the small window took the keys");
            }
            // Back to the tab: the video comes back to its page, and plays on there.
            browser.select(&tab);
            until("the video to come back", || !tab.in_pip()).await;
            assert_eq!(view.parent().as_ref(), Some(tab.bin.upcast_ref()));
            until("the page to show again", || view.is_mapped()).await;
            assert!(plays(&view).await, "the video stopped when it came back");

            // One the user put there stays when the tab comes back.
            browser.toggle_pip();
            until("the small window", || tab.in_pip()).await;
            browser.select(&other);
            browser.select(&tab);
            pause(500).await;
            assert!(tab.in_pip(), "the tab took back a video the user had put in the small window");
            browser.toggle_pip();
            assert!(!tab.in_pip());

            // Switched off, nothing moves.
            app.change(|s| s.pip_auto = false);
            browser.select(&other);
            pause(1500).await;
            assert!(!tab.in_pip(), "popped out although switched off");
        });
    }

    /// Short films, which is what most moving pictures are, go round: see src/loop.js. If this still
    /// passes without that script, WebKit has mended it and the script can go.
    #[gtk::test]
    #[ignore]
    fn short_films_go_round() {
        let data = tempfile::tempdir().unwrap();
        let file = data.path().join("short.mp4");
        let made = std::process::Command::new("ffmpeg")
            .args(["-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=160x90:rate=20:duration=1", "-pix_fmt", "yuv420p", "-movflags", "+faststart"])
            .arg(&file)
            .status();
        assert!(made.is_ok_and(|m| m.success()), "ffmpeg is needed to make the video");
        let film = std::fs::read(&file).unwrap();
        // One server sends parts of a file, as they do. The other one does not know how.
        let (_server, base, asked) = serve(move |path, message| match path {
            "/short.mp4" => message.set_response(Some("video/mp4"), soup::MemoryUse::Copy, &film),
            "/whole.mp4" => {
                message.request_headers().unwrap().remove("Range");
                message.set_response(Some("video/mp4"), soup::MemoryUse::Copy, &film);
            }
            _ => page(message, "<!doctype html><title>round</title><script>
                const seen = {}, rounds = {};
                for (const name of ['short', 'whole']) {
                    const film = Object.assign(document.createElement('video'), { src: name + '.mp4', muted: true, autoplay: true, loop: true });
                    let last = 0; rounds[name] = 0; seen[name] = 0;
                    film.ontimeupdate = () => { if (film.currentTime < last - 0.3) rounds[name]++; last = film.currentTime; seen[name] = Math.max(seen[name], last); };
                    document.documentElement.append(film);
                }
            </script>"),
        });
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            browser.navigate(&base);
            let view = browser.current_view().unwrap();
            until("the page", || !view.is_loading() && view.title().is_some_and(|t| t == "round")).await;
            pause(6000).await;
            let rounds: u32 = js(&view, "rounds.short").await.parse().unwrap();
            assert!((3..=7).contains(&rounds), "a film of one second went round {rounds} times in six");
            let times = asked.borrow().iter().filter(|path| *path == "/short.mp4").count();
            assert!(times < 30, "and was asked for {times} times");
            let seen: f64 = js(&view, "seen.whole").await.parse().unwrap();
            assert!(seen > 0.7, "one that cannot be sent in parts plays to its end, not to {seen}");
        });
    }

    /// KDE keeps the small window above the others and in its corner. Only KWin can tell, so this
    /// runs under one of its own: `scripts/headless.sh 120 scripts/kwin.sh cargo test -- --ignored
    /// --exact browser::pip::pages::kwin_keeps_the_window_on_top_and_in_its_corner`.
    #[gtk::test]
    #[ignore]
    fn kwin_keeps_the_window_on_top_and_in_its_corner() {
        // The display of scripts/headless.sh alone has no window manager at all.
        if std::env::var_os("WAYLAND_DISPLAY").is_none() || !std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| desktop.contains("KDE")) {
            return eprintln!("skipped: only KWin can be asked where a window is");
        }
        let data = tempfile::tempdir().unwrap();
        let film = film();
        let (_server, base, _) = serve(move |path, message| match path {
            "/film.webm" => message.set_response(Some("video/webm"), soup::MemoryUse::Copy, &film),
            _ => page(message, PLAYER),
        });
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            browser.navigate(&base);
            let (tab, view) = (browser.current().unwrap(), browser.current_view().unwrap());
            until("the page", || !view.is_loading() && view.title().is_some_and(|t| t == "player")).await;
            // KWin is asked with a script like the one that floats the window, which answers here.
            let seen: Rc<std::cell::RefCell<String>> = Rc::default();
            let answer = gio::SimpleAction::new("pip-seen", Some(glib::VariantTy::STRING));
            answer.connect_activate({
                let seen = seen.clone();
                move |_, text| drop(seen.replace(text.and_then(|t| t.str()).unwrap_or_default().into()))
            });
            app.gtk.add_action(&answer);
            let bus = app.gtk.dbus_connection().unwrap();
            let (own, path) = (bus.unique_name().unwrap(), app.gtk.dbus_object_path().unwrap());
            let ask = format!(
                r#"workspace.windowList().forEach(function (w) {{
                    if (w.pid !== {} || w.caption.indexOf("{TITLE}") !== 0) return;
                    const area = workspace.clientArea(KWin.PlacementArea, w), at = w.frameGeometry;
                    const gaps = [at.x - area.x, at.y - area.y, area.x + area.width - at.x - at.width, area.y + area.height - at.y - at.height];
                    callDBus("{own}", "{path}", "org.freedesktop.Application", "ActivateAction", "pip-seen", [[w.keepAbove, w.onAllDesktops, w.skipTaskbar].concat(gaps).join()], {{}});
                }});"#,
                std::process::id()
            );
            let asked = Cell::new(0);
            let where_it_is = async || {
                seen.take();
                pause(1000).await;
                asked.set(asked.get() + 1);
                float::load(&bus, &format!("r3dbrowser-pip-test-{}", asked.get()), &ask).await;
                until("KWin's answer", || !seen.borrow().is_empty()).await;
                let answer = seen.borrow().clone();
                let (flags, gaps) = answer.split_at(answer.match_indices(',').nth(2).unwrap().0);
                let gaps: Vec<f64> = gaps.split(',').filter_map(|gap| gap.parse().ok()).collect();
                (flags.to_string(), gaps)
            };

            browser.toggle_pip();
            until("the small window", || tab.in_pip()).await;
            let (flags, gaps) = where_it_is().await;
            assert_eq!(flags, "true,true,true", "above the others, on every desktop, out of the task bar");
            assert_eq!(gaps[2..], [24.0, 24.0], "in the bottom right corner: {gaps:?}");
            // The corner the user leaves it in comes back through this action, and is where the
            // next one opens.
            gio::prelude::ActionGroupExt::activate_action(&app.gtk, "pip-corner", Some(&"0".to_variant()));
            assert_eq!(app.settings.borrow().pip_corner, 0);
            browser.toggle_pip();
            browser.toggle_pip();
            until("the small window", || tab.in_pip()).await;
            let (flags, gaps) = where_it_is().await;
            assert_eq!(flags, "true,true,true");
            assert_eq!(gaps[..2], [24.0, 24.0], "in the top left corner: {gaps:?}");
        });
    }

    /// A real player, with its own boxes around the video. YouTube plays nothing on GitHub's machines.
    #[gtk::test]
    #[ignore]
    fn a_video_of_youtube_plays_alone_in_the_window() {
        if std::env::var_os("CI").is_some() {
            return eprintln!("skipped on CI: YouTube plays no video there");
        }
        let data = tempfile::tempdir().unwrap();
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            app.change(|s| s.autoplay = Autoplay::Allow);
            browser.navigate("https://www.youtube.com/watch?v=aqz-KE-bpKQ");
            let (tab, view) = (browser.current().unwrap(), browser.current_view().unwrap());
            view.set_is_muted(true);
            // Whether it plays, whether all of it shows and fills the view, and whether it is marked.
            let state = "(() => { const all = [...document.querySelectorAll('video')];
                const v = all.find((v) => v.hasAttribute('r3d-pip')) || all.find((v) => !v.paused); if (!v) return ''; const b = v.getBoundingClientRect();
                const at = (y) => document.elementFromPoint(innerWidth / 2, y) === v;
                const fills = b.left === 0 && b.top === 0 && Math.round(b.width) === innerWidth && Math.round(b.height) === innerHeight && at(3) && at(innerHeight - 3);
                return [!v.paused && v.currentTime > 0.5, fills, v.hasAttribute('r3d-pip')].join() })()";
            let wait = async |what: &str, wanted: &str| {
                for _ in 0..600 {
                    pause(100).await;
                    if js(&view, state).await == wanted {
                        return;
                    }
                }
                panic!("timed out waiting for {what}: {}", js(&view, state).await);
            };
            wait("the video to play in its page", "true,false,false").await;
            // To someone new, YouTube loads its page a second time.
            pause(4000).await;
            wait("the video to play in its page", "true,false,false").await;
            browser.toggle_pip();
            until("the small window", || tab.in_pip()).await;
            wait("the video to fill the small window", "true,true,true").await;
            let time = async || js(&view, "document.querySelector('video[r3d-pip]').currentTime").await.parse::<f64>().unwrap();
            let before = time().await;
            for _ in 0..100 {
                pause(100).await;
                if time().await > before + 1.0 {
                    break;
                }
            }
            assert!(time().await > before + 1.0, "the video stopped in the small window");
            testing::shot("pip-youtube").await;
            browser.toggle_pip();
            wait("the page to be whole again", "true,false,false").await;
        });
    }
}
