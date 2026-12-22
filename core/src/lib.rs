//! What every version of R3DBrowser shares below its interface. Nothing here knows GTK or WebKit,
//! and nothing decides where the profile is: each shell hands its data directory in.
pub mod address;
#[cfg(feature = "filters")]
pub mod filters;
pub mod history;
pub mod settings;
pub mod store;
