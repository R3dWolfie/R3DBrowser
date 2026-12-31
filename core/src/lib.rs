//! What every version of R3DBrowser shares below its interface. Nothing here knows GTK or WebKit,
//! and nothing decides where the profile is: each shell hands its data directory in.
pub mod address;
pub mod agent;
pub mod apps;
pub mod autoplay;
pub mod calls;
pub mod commands;
pub mod consent;
pub mod containers;
pub mod crash;
pub mod dark;
pub mod elsewhere;
pub mod extensions;
pub mod failures;
#[cfg(feature = "filters")]
pub mod filters;
pub mod firefox;
pub mod gestures;
pub mod groups;
pub mod history;
pub mod import;
pub mod links;
pub mod logins;
pub mod page_menu;
pub mod paper;
pub mod passkeys;
pub mod permissions;
pub mod pip;
pub mod reader;
pub mod screenshot;
pub mod settings;
pub mod shortcuts;
pub mod split;
pub mod store;
pub mod summarize;
pub mod sync;
pub mod theme;
pub mod tidy;
pub mod translate;
pub mod update;
pub mod wallet;
pub mod workspaces;

/// A folder for one test. Written here, not taken from a crate: a shell that is a project of its
/// own (windows/) runs these tests too, and cargo gives it only the crates the code itself needs.
#[cfg(test)]
mod testing {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    pub struct TempDir(PathBuf);

    impl TempDir {
        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub fn tempdir() -> std::io::Result<TempDir> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let name = format!("r3dbrowser-core-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(name);
        // Left behind by a test that crashed in a process with the same number.
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir(&path)?;
        Ok(TempDir(path))
    }
}
