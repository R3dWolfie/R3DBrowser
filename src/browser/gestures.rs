//! Mouse gestures over a page: following the right button, the trail, and the right-click menu,
//! which waits for the button to come up.
//!
//! The page gets every event as it always did, so a game or a map that uses the right button
//! keeps it. A page that leaves the right click to the browser makes WebKit ask for the menu,
//! while the button is still down; only then is a gesture possible. That request is turned down,
//! and when the button comes up without a gesture the click is handed to the page once more, which
//! opens the menu.
use super::{Browser, Tab};
use crate::gestures::{self, Gesture};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib, pango};
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};
use webkit6::WebView;

/// A page that is busy answers late. Its request for the menu belongs to the click before it
/// for this long; after that it is a request of its own, as from the Menu key.
const LATE: Duration = Duration::from_secs(2);
/// The trail shows once the pointer has left the place of the click by this much.
const TRAIL_FROM: f64 = 8.0;
/// The pointer is noted each time it has gone this far, and no more often than a shape needs.
const STEP: f64 = 3.0;
/// More points than any gesture has. A button held for minutes, as in a game, stops being noted.
const MOST_POINTS: usize = 2000;

/// What a window knows about gestures. Empty while the setting is off.
#[derive(Default)]
pub(super) struct State {
    watcher: RefCell<Option<gtk::EventControllerLegacy>>,
    /// The press of the right button being followed.
    press: RefCell<Option<Press>>,
    /// The click handed to the page again so that it opens its menu, and when.
    replayed: RefCell<Option<(Vec<gdk::Event>, Instant)>>,
    trail: RefCell<Option<Trail>>,
}

struct Press {
    tab: Weak<Tab>,
    event: gdk::Event,
    /// Where the pointer went, in the window. Shared with the trail, which draws it.
    points: Rc<RefCell<Vec<(f64, f64)>>>,
    /// Set once the page has left the click to the browser: the link under it, if any.
    menu: Option<Option<String>>,
    /// The release, if the button came up before the page answered.
    released: Option<Instant>,
}

struct Trail {
    line: gtk::DrawingArea,
    name: gtk::Label,
}

impl Browser {
    /// Starts or stops watching the mouse, as the setting says.
    pub(super) fn apply_gestures(self: &Rc<Self>) {
        let on = self.app.settings.borrow().mouse_gestures;
        let state = &self.gestures;
        if on && state.watcher.borrow().is_none() {
            // Every event of the window, before the page gets it. Not a gesture of GTK's: those
            // are cancelled when WebKit claims the click, and this one must take nothing away.
            let watcher = gtk::EventControllerLegacy::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
            watcher.connect_event(clone!(
                #[weak(rename_to = this)]
                self,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |_, event| {
                    this.gesture_event(event);
                    glib::Propagation::Proceed
                }
            ));
            self.window.add_controller(watcher.clone());
            state.watcher.replace(Some(watcher));
        } else if !on && let Some(watcher) = state.watcher.take() {
            self.window.remove_controller(&watcher);
            state.press.take();
            state.replayed.take();
            self.end_trail();
        }
    }

    fn gesture_event(self: &Rc<Self>, event: &gdk::Event) {
        let state = &self.gestures;
        let right = || event.downcast_ref::<gdk::ButtonEvent>().is_some_and(|e| e.button() == gdk::BUTTON_SECONDARY);
        match event.event_type() {
            gdk::EventType::ButtonPress if right() => {
                if self.is_replay(event) {
                    return;
                }
                self.end_trail();
                state.press.replace(self.page_under(event).map(|(tab, at)| Press {
                    tab: Rc::downgrade(&tab),
                    event: event.clone(),
                    points: Rc::new(RefCell::new(vec![at])),
                    menu: None,
                    released: None,
                }));
            }
            gdk::EventType::MotionNotify => {
                let Some(at) = self.in_window(event) else { return };
                // What to draw, once the page has left the click to the browser. The trail is
                // shown after this borrow has ended.
                let trail = {
                    let press = state.press.borrow();
                    let Some(press) = press.as_ref().filter(|p| p.released.is_none()) else { return };
                    let mut points = press.points.borrow_mut();
                    let last = points[points.len() - 1];
                    if (at.0 - last.0).hypot(at.1 - last.1) < STEP || points.len() >= MOST_POINTS {
                        return;
                    }
                    points.push(at);
                    press.menu.as_ref().map(|link| (press.points.clone(), link.is_some()))
                };
                if let Some((points, on_link)) = trail {
                    self.show_trail(&points, on_link);
                }
            }
            gdk::EventType::ButtonRelease if right() => {
                if self.is_replay(event) {
                    state.replayed.take(); // That was the second and last of them.
                    return;
                }
                let asked = state.press.borrow().as_ref().is_some_and(|p| p.menu.is_some());
                if asked {
                    let Some(press) = state.press.take() else { return };
                    self.end_trail();
                    let strokes = gestures::strokes(&press.points.borrow());
                    if strokes.is_empty() {
                        self.replay(&press.event, event);
                    } else if let Some(tab) = press.tab.upgrade() {
                        self.run_gesture(&tab, &strokes, press.menu.flatten().as_deref());
                    }
                } else if let Some(press) = state.press.borrow_mut().as_mut() {
                    press.released = Some(Instant::now());
                }
            }
            _ => {}
        }
    }

    /// WebKit is about to show the right-click menu of this tab. Returns whether it must not.
    pub(super) fn gesture_menu(self: &Rc<Self>, tab: &Rc<Tab>, link: Option<String>) -> bool {
        let state = &self.gestures;
        if state.watcher.borrow().is_none() {
            return false;
        }
        // The click handed back: this is its menu.
        if state.replayed.borrow().as_ref().is_some_and(|(_, at)| at.elapsed() < LATE) {
            return false;
        }
        let ours = |press: &Press| std::ptr::eq(press.tab.as_ptr(), Rc::as_ptr(tab));
        let released = match state.press.borrow_mut().as_mut().filter(|press| ours(press)) {
            None => return false, // From the keyboard, or of another tab.
            Some(press) => match press.released {
                None => {
                    // The button is still down: what is drawn from here on may be a gesture.
                    press.menu = Some(link);
                    return true;
                }
                Some(at) => at,
            },
        };
        // The button is up already. A gesture drawn that fast still counts; a click gets its menu now.
        let Some(press) = state.press.take() else { return false };
        let strokes = gestures::strokes(&press.points.borrow());
        if strokes.is_empty() || released.elapsed() >= LATE {
            return false;
        }
        self.run_gesture(tab, &strokes, link.as_deref());
        true
    }

    /// The tab whose page is under the pointer, and where the pointer is in the window.
    fn page_under(&self, event: &gdk::Event) -> Option<(Rc<Tab>, (f64, f64))> {
        let (x, y) = self.in_window(event)?;
        let mut widget = self.window.pick(x, y, gtk::PickFlags::DEFAULT);
        let view = loop {
            match widget?.downcast::<WebView>() {
                Ok(view) => break view,
                Err(other) => widget = other.parent(),
            }
        };
        let tab = self.tabs.borrow().iter().find(|t| t.view.borrow().as_ref() == Some(&view)).cloned()?;
        Some((tab, (x, y)))
    }

    /// Where an event of the window itself happened, in the window. Events of its menus and
    /// other pop-ups are theirs.
    fn in_window(&self, event: &gdk::Event) -> Option<(f64, f64)> {
        if event.surface() != self.window.surface() {
            return None;
        }
        let (x, y) = event.position()?;
        let (dx, dy) = self.window.surface_transform();
        Some((x - dx, y - dy))
    }

    fn is_replay(&self, event: &gdk::Event) -> bool {
        self.gestures.replayed.borrow().as_ref().is_some_and(|(events, _)| events.iter().any(|e| e.as_ptr() == event.as_ptr()))
    }

    /// Hands a click to the page once more. Its first time ended with the menu turned down.
    fn replay(&self, press: &gdk::Event, release: &gdk::Event) {
        self.gestures.replayed.replace(Some((vec![press.clone(), release.clone()], Instant::now())));
        let display = WidgetExt::display(&self.window);
        // GTK has no other way to give a widget an event, and this one, though out of favour,
        // stays for as long as GTK 4 does. The events are the real ones, so on Wayland the menu
        // still opens with the serial of a real click.
        #[allow(deprecated)]
        {
            display.put_event(press);
            display.put_event(release);
        }
    }

    /// What a shape would do here: nothing for a shape that means nothing, for opening a link
    /// where there is none, or for a command this window does not have.
    fn gesture_here(&self, strokes: &[gestures::Direction], on_link: bool) -> Option<Gesture> {
        let gesture = gestures::gesture(strokes)?;
        match gesture.action() {
            Some(action) => self.window.lookup_action(action).map(|_| gesture),
            None => on_link.then_some(gesture),
        }
    }

    fn run_gesture(self: &Rc<Self>, tab: &Rc<Tab>, strokes: &[gestures::Direction], link: Option<&str>) {
        let Some(gesture) = self.gesture_here(strokes, link.is_some()) else { return };
        match (gesture.action(), link) {
            (Some(action), _) => {
                // Commands act on the tab in front. In a split view the click made it that.
                self.select(tab);
                gio::prelude::ActionGroupExt::activate_action(&self.window, action, None);
            }
            (None, Some(link)) => self.open_link_behind(tab, link),
            (None, None) => {}
        }
    }

    // ---- The trail ----

    fn show_trail(&self, points: &Rc<RefCell<Vec<(f64, f64)>>>, on_link: bool) {
        let state = &self.gestures;
        let far = {
            let points = points.borrow();
            let (first, last) = (points[0], points[points.len() - 1]);
            (last.0 - first.0).hypot(last.1 - first.1) >= TRAIL_FROM
        };
        if state.trail.borrow().is_none() {
            let Some(layer) = self.ui.overview.child().and_downcast::<gtk::Overlay>().filter(|_| far) else { return };
            let line = gtk::DrawingArea::builder().can_target(false).css_classes(["gesture-trail"]).build();
            line.set_draw_func(clone!(
                #[strong]
                points,
                move |line, context, _, _| {
                    let points = points.borrow();
                    let color = line.color();
                    context.set_source_rgba(color.red() as f64, color.green() as f64, color.blue() as f64, color.alpha() as f64);
                    context.set_line_width(5.0);
                    context.set_line_cap(gtk::cairo::LineCap::Round);
                    context.set_line_join(gtk::cairo::LineJoin::Round);
                    for (x, y) in points.iter() {
                        context.line_to(*x, *y);
                    }
                    let _ = context.stroke();
                }
            ));
            let name = gtk::Label::builder()
                .halign(gtk::Align::Center)
                .valign(gtk::Align::End)
                .margin_bottom(48)
                .ellipsize(pango::EllipsizeMode::End)
                .can_target(false)
                .visible(false)
                .css_classes(["gesture-name"])
                .build();
            layer.add_overlay(&line);
            layer.add_overlay(&name);
            state.trail.replace(Some(Trail { line, name }));
        }
        let trail = state.trail.borrow();
        let Some(trail) = trail.as_ref() else { return };
        trail.line.queue_draw();
        let strokes = gestures::strokes(&points.borrow());
        let text = match self.gesture_here(&strokes, on_link) {
            Some(gesture) => format!("{}  {}", gestures::arrows(&strokes), gesture.label()),
            None => gestures::arrows(&strokes),
        };
        trail.name.set_visible(!text.is_empty());
        if trail.name.text() != text {
            trail.name.set_text(&text);
        }
    }

    fn end_trail(&self) {
        let Some(trail) = self.gestures.trail.take() else { return };
        if let Some(layer) = trail.line.parent().and_downcast::<gtk::Overlay>() {
            layer.remove_overlay(&trail.line);
            layer.remove_overlay(&trail.name);
        }
    }

    #[cfg(test)]
    pub(crate) fn gesture_name(&self) -> Option<String> {
        self.gestures.trail.borrow().as_ref().filter(|t| t.name.is_visible()).map(|t| t.name.text().into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Input, js, page, pause, serve, shot, until};
    use webkit6::prelude::*;

    /// A link in the top left corner; the rest is plain page. `/game` keeps the right button.
    fn respond(path: &str, message: &soup::ServerMessage) {
        let game = if path == "/game" { "addEventListener('contextmenu', e => e.preventDefault());" } else { "" };
        let html = format!(
            "<!doctype html><title>{path}</title><body style='margin:0;height:100vh'>
            <a href=/link style='position:fixed;left:0;top:0;width:300px;height:200px;display:block'>link</a>
            <script>down = []; addEventListener('mousedown', e => down.push(e.button)); {game}</script>"
        );
        page(message, &html);
    }

    fn menu_open(view: &WebView) -> bool {
        std::iter::successors(view.first_child(), |c| c.next_sibling()).any(|c| c.is::<gtk::Popover>() && c.is_mapped())
    }

    fn close_menu(view: &WebView) {
        for menu in std::iter::successors(view.first_child(), |c| c.next_sibling()).filter_map(|c| c.downcast::<gtk::Popover>().ok()) {
            menu.popdown();
        }
    }

    /// The right button goes down at a place in the page, moves along the strokes and stays down.
    async fn draw(mouse: &Input, browser: &Browser, view: &WebView, from: (f32, f32), strokes: &[(f32, f32)]) {
        let (dx, dy) = browser.window.surface_transform();
        let at = view.compute_point(&browser.window, &gtk::graphene::Point::new(from.0, from.1)).unwrap();
        let (mut x, mut y) = (at.x() + dx as f32, at.y() + dy as f32);
        mouse.move_to(x, y);
        pause(200).await;
        mouse.send_button(3, true);
        pause(400).await; // The page has answered by now, as it has when a hand starts moving.
        for (by_x, by_y) in strokes {
            for _ in 0..12 {
                x += by_x / 12.0;
                y += by_y / 12.0;
                mouse.move_to(x, y);
                pause(15).await;
            }
        }
        pause(150).await;
    }

    #[gtk::test]
    #[ignore]
    fn gestures_run_commands_and_a_plain_right_click_still_opens_the_menu() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, requests) = serve(respond);
        let asked = move |path: &str| requests.borrow().iter().filter(|p| *p == path).count();
        glib::MainContext::default().block_on(async {
            let app = crate::testing::app(data.path()).await;
            let browser = app.front();
            assert!(browser.gestures.watcher.borrow().is_some(), "gestures are on unless switched off");
            browser.navigate(&format!("{base}/one"));
            let first = browser.current().unwrap();
            let view = first.view().unwrap();
            let at = async |view: &WebView, path: &str| {
                until(path, || !view.is_loading() && view.title().is_some_and(|t| t == path)).await;
                pause(300).await;
            };
            at(&view, "/one").await;
            view.load_uri(&format!("{base}/two"));
            at(&view, "/two").await;
            let mouse = Input::new();
            let (page, link) = ((640.0, 420.0), (150.0, 100.0));

            // A click: the page sees the button at once, the menu comes when the button does.
            draw(&mouse, &browser, &view, page, &[]).await;
            assert_eq!(js(&view, "down.join()").await, "2", "the page gets the right button as it goes down");
            assert!(!menu_open(&view), "the menu must wait for the button to come up");
            mouse.send_button(3, false);
            until("the menu of a plain right click", || menu_open(&view)).await;
            close_menu(&view);
            pause(300).await;
            // And with a hand that is not quite still.
            draw(&mouse, &browser, &view, page, &[(12.0, 9.0)]).await;
            mouse.send_button(3, false);
            until("the menu of a shaky right click", || menu_open(&view)).await;
            close_menu(&view);
            pause(300).await;
            assert_eq!(view.uri().unwrap(), format!("{base}/two"));

            // Left is back, with the trail and its name while it is drawn.
            draw(&mouse, &browser, &view, page, &[(-160.0, 0.0)]).await;
            assert_eq!(browser.gesture_name().as_deref(), Some("←  Back"));
            shot("gesture-dark").await;
            mouse.send_button(3, false);
            at(&view, "/one").await;
            assert!(!menu_open(&view), "a gesture must not open the menu");
            assert!(browser.gestures.trail.borrow().is_none(), "the trail goes with the gesture");
            // Right is forward.
            draw(&mouse, &browser, &view, page, &[(160.0, 0.0)]).await;
            mouse.send_button(3, false);
            at(&view, "/two").await;
            // In a tab of another workspace too.
            let home = browser.workspace();
            let work = app.workspaces.add("Work").unwrap();
            browser.show_workspace(work.id);
            browser.open(&format!("{base}/one"), true);
            let there = browser.current_view().unwrap();
            at(&there, "/one").await;
            there.load_uri(&format!("{base}/two"));
            at(&there, "/two").await;
            draw(&mouse, &browser, &there, page, &[(-160.0, 0.0)]).await;
            mouse.send_button(3, false);
            at(&there, "/one").await;
            drop(there);
            browser.show_workspace(home);
            pause(300).await;
            // Up and down again reloads.
            let loads = asked("/two");
            app.change(|s| s.scheme = crate::settings::Scheme::Light);
            draw(&mouse, &browser, &view, page, &[(0.0, -150.0), (0.0, 150.0)]).await;
            assert_eq!(browser.gesture_name().as_deref(), Some("↑↓  Reload"));
            shot("gesture-light").await;
            mouse.send_button(3, false);
            until("the reload", || asked("/two") == loads + 1).await;
            at(&view, "/two").await;
            app.change(|s| s.scheme = crate::settings::Scheme::Dark);

            // Down opens a link behind the page, and does nothing anywhere else.
            draw(&mouse, &browser, &view, page, &[(0.0, 150.0)]).await;
            assert_eq!(browser.gesture_name().as_deref(), Some("↓"), "there is no link to open here");
            mouse.send_button(3, false);
            pause(500).await;
            assert!(browser.pages().len() == 1 && !menu_open(&view));
            draw(&mouse, &browser, &view, link, &[(0.0, 150.0)]).await;
            assert_eq!(browser.gesture_name().as_deref(), Some("↓  Open Link in New Tab"));
            mouse.send_button(3, false);
            until("a tab for the link", || browser.pages().len() == 2).await;
            assert!(first.page.is_selected());
            assert_eq!(browser.pages()[1].uri(), format!("{base}/link"));
            assert_eq!(view.uri().unwrap(), format!("{base}/two"), "a gesture on a link must not follow it");

            // Down and right closes the tab; down and left brings it back.
            draw(&mouse, &browser, &view, page, &[(0.0, 150.0), (160.0, 0.0)]).await;
            mouse.send_button(3, false);
            until("the tab to close", || browser.pages().len() == 1).await;
            drop(view);
            let view = browser.current_view().unwrap();
            at(&view, "/link").await;
            draw(&mouse, &browser, &view, page, &[(0.0, 150.0), (-160.0, 0.0)]).await;
            mouse.send_button(3, false);
            until("the closed tab to come back", || browser.pages().len() == 2).await;
            let view = browser.current_view().unwrap();
            at(&view, "/two").await;
            // Up is a new tab.
            draw(&mouse, &browser, &view, page, &[(0.0, -150.0)]).await;
            mouse.send_button(3, false);
            until("a new tab", || browser.pages().len() == 3).await;
            assert!(browser.current().unwrap().uri().is_empty());
            browser.close_tab();
            until("the new tab to close", || browser.pages().len() == 2).await;
            let view = browser.current_view().unwrap();

            // A page that keeps the right button for itself keeps all of it.
            view.load_uri(&format!("{base}/game"));
            at(&view, "/game").await;
            draw(&mouse, &browser, &view, page, &[(-160.0, 0.0)]).await;
            assert_eq!(browser.gesture_name(), None);
            mouse.send_button(3, false);
            pause(700).await;
            assert_eq!(view.uri().unwrap(), format!("{base}/game"));
            assert_eq!(js(&view, "down.join()").await, "2");
            assert!(!menu_open(&view));

            // Switched off, nothing watches the mouse and the menu opens as the button goes down.
            view.go_back();
            at(&view, "/two").await;
            app.change(|s| s.mouse_gestures = false);
            assert!(browser.gestures.watcher.borrow().is_none());
            draw(&mouse, &browser, &view, page, &[]).await;
            until("the menu at once", || menu_open(&view)).await;
            mouse.send_button(3, false);
            close_menu(&view);
            pause(300).await;
            draw(&mouse, &browser, &view, page, &[(-160.0, 0.0)]).await;
            mouse.send_button(3, false);
            pause(700).await;
            assert_eq!(view.uri().unwrap(), format!("{base}/two"), "a gesture ran while they are off");

            // The settings list the gestures, and their switch turns them back on.
            let prefs = crate::preferences::open(&browser, "general");
            prefs.find("mouse gestures");
            let mut found = None;
            let mut stack = vec![prefs.window.clone().upcast::<gtk::Widget>()];
            while let Some(widget) = stack.pop() {
                stack.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling()));
                found = found.or(widget.downcast::<adw::ExpanderRow>().ok().filter(|row| row.title() == "Mouse gestures"));
            }
            let row = found.expect("the setting");
            assert!(!row.enables_expansion());
            row.set_enable_expansion(true);
            assert!(app.settings.borrow().mouse_gestures && browser.gestures.watcher.borrow().is_some());
            shot("gesture-settings-dark").await;
            app.change(|s| s.scheme = crate::settings::Scheme::Light);
            shot("gesture-settings-light").await;
        });
    }
}
