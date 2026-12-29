//! What a tab, a window and the whole browser remember for containers, sites as apps, passkeys and
//! agents: one field in each of them, so that the features themselves stay in files of their own.
use crate::containers;
use r3dbrowser_core::containers::List;
use r3dbrowser_core::apps::Installed;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Default)]
pub struct OfTab {
    /// The container its pages keep their cookies and site data in, by its number.
    pub container: Cell<Option<u32>>,
    /// What its page asked about passkeys.
    pub passkeys: crate::passkeys::State,
    /// The hold an agent has on it.
    pub agent: crate::agent::OfTab,
}

#[derive(Default)]
pub struct OfWindow {
    pub containers: containers::Marks,
    /// The app this window is of, and where its header names the page. See apps.rs.
    pub app: RefCell<Option<Installed>>,
    pub app_title: RefCell<Option<adw::WindowTitle>>,
    /// An app's window is minimised: its page may sleep like a tab in the background.
    pub app_hidden: Cell<bool>,
    /// The bar that says that an agent controls the tab in front.
    pub agent: crate::agent::OfWindow,
}

#[derive(Default)]
pub struct OfBrowser {
    /// The script that keeps sites from recognising this computer in private windows: made when
    /// the first of them opens, with a key of its own.
    pub private_seeds: RefCell<Option<String>>,
    /// The same for each container used in this run, by its number.
    pub container_seeds: Rc<RefCell<HashMap<u32, String>>>,
    /// Read when a container is first asked for.
    pub containers: OnceCell<List>,
    /// The pipe for agents, and who is connected to it.
    pub agent: crate::agent::OfBrowser,
}
