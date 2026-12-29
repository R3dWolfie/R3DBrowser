//! What a tab, a window and the whole browser remember for containers, sites as apps, passkeys and
//! agents: one field in each of them, so that the features themselves stay in files of their own.
use crate::containers;
use r3dbrowser_core::containers::List;
use std::cell::{Cell, OnceCell};

#[derive(Default)]
pub struct OfTab {
    /// The container its pages keep their cookies and site data in, by its number.
    pub container: Cell<Option<u32>>,
}

#[derive(Default)]
pub struct OfWindow {
    pub containers: containers::Marks,
}

#[derive(Default)]
pub struct OfBrowser {
    /// Read when a container is first asked for.
    pub containers: OnceCell<List>,
}
