//! How long the things a user does all day take, from the call to the frame that shows the
//! result. Prints the numbers and fails when one is far beyond what feels instant.
use super::Browser;
use crate::store::Visit;
use crate::testing::{self, page, pause, serve, until};
use adw::prelude::*;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};
use webkit6::prelude::*;

/// Waits until the window has drawn a frame that started after this call.
async fn painted(widget: &impl IsA<gtk::Widget>) {
    let Some(clock) = widget.frame_clock() else { return };
    let (sender, receiver) = futures_channel::oneshot::channel();
    let sender = RefCell::new(Some(sender));
    let handler = clock.connect_after_paint(move |_| {
        if let Some(sender) = sender.take() {
            let _ = sender.send(());
        }
    });
    widget.queue_draw();
    let _ = receiver.await;
    clock.disconnect(handler);
}

/// Milliseconds until the result of `act` is on screen; the best of three, as a user's is
/// who does not hit a busy moment.
async fn timed(browser: &Rc<Browser>, mut act: impl FnMut()) -> f64 {
    let mut best = f64::MAX;
    for _ in 0..3 {
        pause(150).await;
        let start = Instant::now();
        act();
        painted(&browser.window).await;
        best = best.min(start.elapsed().as_secs_f64() * 1000.0);
    }
    best
}

#[gtk::test]
#[ignore]
fn everyday_actions_are_fast() {
    let data = tempfile::tempdir().unwrap();
    let (_server, base, _) = serve(|path, message| {
        let lines: String = (0..2000).map(|i| format!("<p>Line {i} of {path}</p>")).collect();
        page(message, &format!("<!doctype html><title>Page {}</title>{lines}", &path[1..]));
    });
    glib::MainContext::default().block_on(async {
        let app = testing::app(data.path()).await;
        let browser = app.front();
        // A history of a few years.
        let visits: Vec<Visit> = (0..30_000)
            .map(|i| Visit { url: format!("https://site{}.example/page/{i}", i % 900), title: format!("Page {i} about rust and things"), visits: i % 7 + 1, last: 1_700_000_000 + i })
            .collect();
        crate::store::Store::open(&data.path().join("browser.db")).unwrap().import_history(&visits).unwrap();
        app.places.reload();
        for name in ["a", "b", "c"] {
            browser.open(&format!("{base}/{name}"), true);
            let view = browser.current_view().unwrap();
            until("a page", || !view.is_loading() && view.title().is_some()).await;
        }
        let mut results = Vec::new();
        for tabs in [3, 20, 200] {
            while browser.pages().len() < tabs {
                let n = browser.pages().len();
                browser.add_tab(&format!("{base}/sleeper{n}"), &format!("Sleeper {n}"), None);
            }
            pause(500).await;
            let pages = browser.pages();
            let (a, b) = (pages[1].page.clone(), pages[2].page.clone());
            let view = browser.tab_view().clone();
            let mut flip = false;
            let switch = timed(&browser, || {
                flip = !flip;
                view.set_selected_page(if flip { &a } else { &b });
            })
            .await;
            let new_tab = timed(&browser, || browser.new_tab()).await;
            for _ in 0..3 {
                browser.close_tab();
            }
            let bar = browser.urlbar().clone();
            browser.focus_address();
            let mut typed = String::new();
            let mut letters = "rust page site42".chars().cycle();
            let typing = timed(&browser, || {
                typed.push(letters.next().unwrap());
                bar.entry.set_text(&typed);
                bar.entry.set_position(-1);
            })
            .await;
            bar.reset();
            let menu = timed(&browser, || {
                browser.ui.menu.popdown();
                browser.ui.menu.popup();
            })
            .await;
            browser.ui.menu.popdown();
            // Built anew each time, with every tab in it.
            let close = || crate::palette::current().inspect(|_| crate::palette::open(&browser)).is_some();
            let palette = timed(&browser, || {
                close();
                crate::palette::open(&browser);
            })
            .await;
            close();
            results.push((tabs, switch, new_tab, typing, menu, palette));
        }
        // Two of the loaded tabs side by side: going there from another tab and back, and from one
        // side to the other.
        let pages = browser.pages();
        let (a, b, c) = (pages[1].clone(), pages[2].clone(), pages[3].clone());
        let view = browser.tab_view().clone();
        view.set_selected_page(&a.page);
        browser.split(&a, &b);
        pause(500).await;
        let mut flip = false;
        let to_split = timed(&browser, || {
            flip = !flip;
            view.set_selected_page(if flip { &c.page } else { &a.page });
        })
        .await;
        let sides = timed(&browser, || {
            flip = !flip;
            view.set_selected_page(if flip { &b.page } else { &a.page });
        })
        .await;
        browser.toggle_split();

        let start = Instant::now();
        let prefs = crate::preferences::open(&browser, "general");
        until("the settings window", || prefs.window.is_mapped()).await;
        painted(&prefs.window).await;
        let settings = start.elapsed().as_secs_f64() * 1000.0;
        prefs.window.close();

        for (tabs, switch, new_tab, typing, menu, palette) in &results {
            println!("BENCH {tabs:>3} tabs: switch {switch:.0} ms, new tab {new_tab:.0} ms, keystroke {typing:.0} ms, menu {menu:.0} ms, palette {palette:.0} ms");
        }
        println!("BENCH split view: to it or from it {to_split:.0} ms, other side {sides:.0} ms");
        println!("BENCH settings window {settings:.0} ms");
        // Far looser than the goal of 100 ms: this runs unoptimised, drawing without a graphics card.
        for (tabs, switch, new_tab, typing, menu, palette) in results {
            for (what, took) in [("switching tabs", switch), ("a new tab", new_tab), ("a keystroke", typing), ("the menu", menu), ("the command palette", palette)] {
                assert!(took < 400.0, "{what} took {took:.0} ms with {tabs} tabs");
            }
        }
        for (what, took) in [("going to or from a split view", to_split), ("changing sides", sides)] {
            assert!(took < 400.0, "{what} took {took:.0} ms");
        }
        assert!(settings < 1500.0, "the settings window took {settings:.0} ms");
    });
}

/// How long real pages take to load, and the longest the browser's own main loop was held up
/// meanwhile, which is as long as its window did not answer. For `scripts/bench-speed.sh`: it
/// names the pages in BENCH_PAGES, gives a profile that has the ad filters in BENCH_DATA, and
/// reads the numbers. Does nothing when run with the other tests.
#[gtk::test]
#[ignore]
fn real_pages_load() {
    let Ok(pages) = std::env::var("BENCH_PAGES") else { return };
    let loads = std::env::var("BENCH_LOADS").ok().and_then(|n| n.parse().ok()).filter(|n| *n > 1).unwrap_or(5);
    let fresh = tempfile::tempdir().unwrap();
    let data = std::env::var("BENCH_DATA").map_or(fresh.path().to_path_buf(), Into::into);
    glib::MainContext::default().block_on(async {
        let app = testing::app(&data).await;
        let browser = app.front();
        browser.open("about:blank", true);
        let view = browser.current_view().unwrap();
        // A timer that should run every other millisecond: how late it is, is how long something
        // else kept the main loop.
        let (last, stall) = (Rc::new(Cell::new(Instant::now())), Rc::new(Cell::new(0.0f64)));
        let probe = glib::timeout_add_local(Duration::from_millis(2), {
            let (last, stall) = (last.clone(), stall.clone());
            move || {
                let late = last.replace(Instant::now()).elapsed().as_secs_f64() * 1000.0 - 2.0;
                stall.set(stall.get().max(late));
                glib::ControlFlow::Continue
            }
        });
        for (n, address) in pages.split_whitespace().enumerate() {
            // When a visit's first words or pictures were on the screen, and when all of it was there.
            let (mut times, mut seen) = (Vec::new(), Vec::new());
            for _ in 0..loads {
                view.load_uri(address);
                // The end of the load event, as the page counts it: what the other browsers are asked too.
                let mut took = 0.0;
                for _ in 0..1200 {
                    pause(50).await;
                    if !view.is_loading() && view.uri().as_deref() != Some("about:blank") {
                        took = testing::js(&view, "performance.getEntriesByType('navigation')[0].loadEventEnd").await.parse().unwrap_or(0.0);
                        if took > 0.0 {
                            break;
                        }
                    }
                }
                assert!(took > 0.0, "{address} did not load");
                times.push(took);
                let first = "performance.getEntriesByName('first-contentful-paint')[0]?.startTime ?? 0";
                seen.push(testing::js(&view, first).await.parse::<f64>().unwrap_or(0.0));
                view.load_uri("about:blank");
                until("the page to be left", || !view.is_loading() && view.uri().as_deref() == Some("about:blank")).await;
            }
            let mut again = times.split_off(1);
            again.sort_by(f64::total_cmp);
            println!("RESULT page{n}-first-ms {:.0}", times[0]);
            println!("RESULT page{n}-first-seen-ms {:.0}", seen[0]);
            let mut seen_again = seen.split_off(1);
            seen_again.sort_by(f64::total_cmp);
            println!("RESULT page{n}-again-seen-ms {:.0}", seen_again[seen_again.len() / 2]);
            println!("RESULT page{n}-again-ms {:.0}", again[again.len() / 2]);
        }
        probe.remove();
        println!("RESULT longest-stall-ms {:.0}", stall.get());
    });
}
