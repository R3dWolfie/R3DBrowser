//! Tab grants live in the browser, never in the stdio adapter or a page.
//! The tools, their answers and the checks are in core/src/agent, which the Windows version uses too.
use super::*;
use anyhow::{Result, ensure};
use r3dbrowser_core::agent::{self as shared, next_id, protocol, web};

mod page;
mod transport;
pub use page::{Control, attach};
pub use transport::{Server, stdio, sync};

pub fn headless() -> bool {
    static INSTANCE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *INSTANCE.get_or_init(|| std::env::var_os("R3D_MCP_INSTANCE").is_some())
}

pub fn watch_parent(gtk: &adw::Application) {
    let weak = gtk.downgrade();
    glib::spawn_future_local(async move {
        let _ = gio::spawn_blocking(|| std::io::copy(&mut std::io::stdin(), &mut std::io::sink())).await;
        if let Some(app) = weak.upgrade() {
            app.quit()
        }
    });
}

fn connected(app: &App, id: u32) -> bool {
    app.settings.borrow().agent_control
        && app
            .agent
            .borrow()
            .as_ref()
            .is_some_and(|s| s.clients.borrow().contains_key(&id))
}

pub fn blocked(decision: &PolicyDecision, kind: PolicyDecisionType) -> bool {
    if kind == PolicyDecisionType::NavigationAction || kind == PolicyDecisionType::NewWindowAction {
        let uri = decision
            .downcast_ref::<NavigationPolicyDecision>()
            .and_then(|d| d.navigation_action())
            .and_then(|a| a.request())
            .and_then(|r| r.uri());
        // WebKit also reports subframe navigations here. Empty child frames have no privileges.
        return uri.is_none_or(|u| !shared::may_go(&u));
    }
    if let Some(r) = decision.downcast_ref::<ResponsePolicyDecision>() {
        return r.is_main_frame_main_resource() && r.response().and_then(|r| r.uri()).is_none_or(|u| !web(&u));
    }
    false
}

pub fn connect_bar(browser: &Rc<Browser>) {
    browser.ui.agent_bar.connect_button_clicked(clone!(
        #[weak]
        browser,
        move |_| {
            if let Some(tab) = browser.current() {
                revoke(&browser, &tab);
            }
        }
    ));
}

// Never inherit a filled form, an opener, session history, or an old agent's timers.
fn replace_view(browser: &Rc<Browser>, tab: &Rc<Tab>, uri: String) {
    let old = tab.view.take();
    tab.login_form.set(false);
    tab.edited.set(false);
    tab.asleep.replace(Asleep {
        uri: uri.clone(),
        state: None,
    });
    if let Some(view) = old {
        view.stop_loading();
        browser.app.spared(crate::app::SPARE_TAB);
    }
    tab.bin.set_child(gtk::Widget::NONE);
    if uri.is_empty() {
        tab.bin.set_child(Some(&newtab::page(&browser.app, browser.private)));
        tab.page.set_title("New Tab");
    }
    browser.tab_changed(tab);
    if browser.current().is_some_and(|t| Rc::ptr_eq(&t, tab)) {
        browser.selected();
    }
}

fn grant(browser: &Rc<Browser>, tab: &Rc<Tab>, id: u32) -> Result<Rc<Control>> {
    let uri = tab.uri();
    ensure!(
        connected(&browser.app, id)
            && !browser.private
            && tab.control.borrow().is_none()
            && (uri.is_empty() || web(&uri)),
        "{}",
        shared::NO_SHARING
    );
    let context = browser
        .app
        .agent
        .borrow()
        .as_ref()
        .and_then(|s| s.clients.borrow().get(&id).cloned())
        .ok_or_else(|| anyhow::anyhow!("Agent disconnected"))?;
    let control = Rc::new(Control::new(id, next_id(), context));
    tab.control.replace(Some(control.clone()));
    browser.ui.toolbar.set_reveal_top_bars(true);
    replace_view(browser, tab, uri);
    Ok(control)
}

pub fn detach(tab: &Tab) {
    if let Some(c) = tab.control.take() {
        c.cancel()
    }
}

pub(super) fn revoke(browser: &Rc<Browser>, tab: &Rc<Tab>) {
    let Some(control) = tab.control.take() else { return };
    control.cancel();
    let uri = tab.uri();
    replace_view(browser, tab, if web(&uri) { uri } else { String::new() });
}

fn release(app: &App, owner: Option<u32>) {
    let windows = app.windows.borrow().clone();
    for browser in windows {
        let tabs = browser.tabs.borrow().clone();
        for tab in tabs {
            if tab
                .control
                .borrow()
                .as_ref()
                .is_some_and(|c| owner.is_none_or(|id| id == c.owner))
            {
                revoke(&browser, &tab)
            }
        }
    }
}

pub fn preferences(browser: &Rc<Browser>) {
    if browser.private || headless() {
        browser.toast("Open Agent Control in a regular window.");
        return;
    }
    let layout = gtk::Box::new(gtk::Orientation::Vertical, 16);
    let toolbar = adw::ToolbarView::builder().content(&layout).build();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    let dialog = adw::Dialog::builder()
        .title("Agent Control")
        .content_width(460)
        .child(&toolbar)
        .build();
    layout.set_margin_start(20);
    layout.set_margin_end(20);
    layout.set_margin_top(12);
    layout.set_margin_bottom(24);
    let enabled = browser.app.settings.borrow().agent_control;
    let toggle = adw::SwitchRow::builder()
        .title("Allow local agents")
        .active(enabled)
        .subtitle("Agents can use your signed-in sites in tabs they open. Only connect clients you trust.")
        .build();
    let list = gtk::ListBox::builder()
        .css_classes(["boxed-list"])
        .selection_mode(gtk::SelectionMode::None)
        .build();
    list.append(&toggle);
    layout.append(&list);
    toggle.connect_active_notify(clone!(
        #[weak]
        browser,
        #[weak]
        dialog,
        move |row| {
            let enabled = row.is_active();
            browser.app.change(|s| {
                s.agent_control = enabled;
                if !enabled {
                    s.agent_search = false;
                }
            });
            dialog.close();
        }
    ));
    if enabled {
        let search = adw::SwitchRow::builder()
            .title("Allow history and bookmark search")
            .subtitle("All connected agents can search saved web addresses and titles.")
            .active(browser.app.settings.borrow().agent_search)
            .build();
        search.connect_active_notify(clone!(
            #[weak]
            browser,
            move |row| {
                let enabled = row.is_active();
                browser.app.change(|s| s.agent_search = enabled);
            }
        ));
        list.append(&search);
    }
    if enabled
        && let Some(tab) = browser.current()
        && tab.control.borrow().is_none()
    {
        let clients = browser
            .app
            .agent
            .borrow()
            .as_ref()
            .map(|s| s.clients.borrow().clone())
            .unwrap_or_default();
        let message = if clients.is_empty() {
            "To share this tab, ask your agent to list tabs, then reopen Agent Control."
        } else {
            "Sharing or stopping reloads this tab and clears its form data and back history. Don’t enter passwords while sharing."
        };
        layout.append(&gtk::Label::builder().label(message).wrap(true).xalign(0.0).build());
        for id in clients.into_keys() {
            let button = gtk::Button::with_label(&format!("Share this tab with agent {id}"));
            button.connect_clicked(clone!(
                #[weak]
                browser,
                #[weak]
                tab,
                #[weak]
                dialog,
                move |_| {
                    if let Err(e) = grant(&browser, &tab, id) {
                        browser.toast(&e.to_string())
                    }
                    dialog.close();
                }
            ));
            layout.append(&button);
        }
    }
    dialog.present(Some(&browser.window));
}

/// A controlled tab, with its window and its control as they were when it was found.
type Held = (Rc<Browser>, Rc<Tab>, Rc<Control>);

/// The browser as the shared tools see it.
struct Agents(Rc<App>);

impl shared::Host for Agents {
    type Tab = Held;
    type Dialog = page::Asked;
    type Page = page::Driven;

    fn connected(&self, owner: u32) -> bool {
        connected(&self.0, owner)
    }

    fn may_search(&self) -> bool {
        self.0.settings.borrow().agent_search && !headless()
    }

    fn database(&self) -> std::path::PathBuf {
        self.0.data_dir.join("browser.db")
    }

    fn tabs(&self) -> Vec<Held> {
        let mut held = Vec::new();
        let windows = self.0.windows.borrow().clone();
        for browser in windows {
            let tabs = browser.tabs.borrow().clone();
            for tab in tabs {
                let control = tab.control.borrow().clone();
                if let Some(c) = control {
                    held.push((browser.clone(), tab, c));
                }
            }
        }
        held
    }

    fn control(&self, (_, _, c): &Held) -> Rc<shared::Control<page::Asked>> {
        c.shared()
    }

    fn private(&self, (browser, _, _): &Held) -> bool {
        browser.private
    }

    fn uri(&self, (_, tab, _): &Held) -> String {
        tab.uri()
    }

    fn title(&self, (_, tab, _): &Held) -> String {
        tab.page.title().into()
    }

    fn open(&self, owner: u32) -> Result<Held> {
        let browser = self.0.front();
        let tab = browser.add_tab("", "", None);
        let c = grant(&browser, &tab, owner)?;
        Ok((browser, tab, c))
    }

    fn close(&self, (browser, tab, _): &Held) {
        browser.close(tab);
    }

    fn show(&self, (browser, tab, _): &Held) {
        browser.show_tab(tab);
        browser.selected();
        browser.window.present();
    }

    fn in_front(&self, (browser, tab, _): &Held) -> bool {
        browser.current().is_some_and(|t| Rc::ptr_eq(&t, tab))
    }

    fn page(&self, (browser, tab, _): &Held, make: bool) -> Option<page::Driven> {
        let view = tab.view.borrow().clone();
        view.or_else(|| make.then(|| browser.make_view(tab, None))).map(page::Driven)
    }

    fn holds(&self, (_, tab, c): &Held, page: &page::Driven) -> bool {
        let current_view = tab.view.borrow().clone();
        let current_control = tab.control.borrow().clone();
        current_control.as_ref().is_some_and(|current| Rc::ptr_eq(current, c)) && current_view.as_ref() == Some(&page.0)
    }
}
