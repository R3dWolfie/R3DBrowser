//! How the libraries under the browser are told to stay small. They read it from the environment
//! when they load, in this process and in those it starts, one per page among them. Measure any
//! change with `scripts/bench-memory.sh`, several times: pages differ by 5% from run to run.
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Where the EGL loader finds its drivers, in the order it looks.
const VENDORS: [&str; 2] = ["/etc/glvnd/egl_vendor.d", "/usr/share/glvnd/egl_vendor.d"];
const ONLY: &str = "__EGL_VENDOR_LIBRARY_FILENAMES";

/// For WebKit's JavaScript engine. Measured with Speedometer 3.1 on 17 December 2026: 35% less memory
/// for 2% less speed.
const ENGINE: [(&str, &str); 2] = [
    // How much a page's heap may grow before it is cleaned up depends on the computer's memory: on
    // a large one, garbage piles up in every page. This is 512 MB; it is no limit to a page.
    ("JSC_forceRAMSize", "536870912"),
    // Code is compiled once it has run this often (500 by default), which takes many times its size.
    // Most of a page's code runs a few times, at the start.
    ("JSC_thresholdForJITAfterWarmUp", "2000"),
];

/// The drivers to offer, if there are some to leave out: NVIDIA's goes first, and loads whole,
/// wherever its package is installed, also on a computer without such a card.
fn without_nvidia(mut drivers: Vec<PathBuf>) -> Option<OsString> {
    let all = drivers.len();
    drivers.retain(|d| !d.to_string_lossy().contains("nvidia"));
    if drivers.is_empty() || drivers.len() == all { None } else { std::env::join_paths(drivers).ok() }
}

fn drivers() -> Vec<PathBuf> {
    let mut found = Vec::new();
    for dir in VENDORS {
        let files = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
        let mut files: Vec<_> = files.filter(|f| f.extension().is_some_and(|e| e == "json")).collect();
        files.sort_by_key(|f| f.file_name().map(OsString::from));
        found.extend(files);
    }
    found
}

/// Call it first thing: other threads must not be reading the environment yet.
pub fn trim() {
    let unset = |name: &str| std::env::var_os(name).is_none();
    // SAFETY: the program has one thread so far.
    unsafe {
        // GTK would draw the window with Vulkan while WebKit needs OpenGL: two of everything.
        if unset("GDK_DISABLE") && unset("GSK_RENDERER") {
            std::env::set_var("GDK_DISABLE", "vulkan");
        }
        for (name, value) in ENGINE.iter().filter(|(name, _)| unset(name)) {
            std::env::set_var(name, value);
        }
        if unset(ONLY) && !Path::new("/proc/driver/nvidia").exists() && let Some(rest) = without_nvidia(drivers()) {
            std::env::set_var(ONLY, rest);
        }
    }
}

/// Hands memory this process has freed back to the system. glibc would keep most of it for later.
pub async fn give_back() {
    unsafe extern "C" {
        fn malloc_trim(pad: usize) -> std::ffi::c_int;
    }
    // It takes a few milliseconds, which is a frame, so not here.
    // SAFETY: malloc_trim has no preconditions and may run beside other threads.
    let _ = gtk::gio::spawn_blocking(|| unsafe { malloc_trim(0) }).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_unused_driver_is_left_out() {
        let files = |names: &[&str]| names.iter().map(PathBuf::from).collect::<Vec<_>>();
        assert_eq!(without_nvidia(files(&["/a/10_nvidia.json", "/a/50_mesa.json"])), Some("/a/50_mesa.json".into()));
        assert_eq!(without_nvidia(files(&["/a/50_mesa.json"])), None, "nothing to leave out");
        assert_eq!(without_nvidia(files(&["/a/10_nvidia.json"])), None, "better than no driver at all");
        assert_eq!(without_nvidia(Vec::new()), None);
    }
}
