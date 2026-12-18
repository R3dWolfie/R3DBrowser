//! How the libraries under the browser are told to stay small. They read it from the environment
//! when they load, in this process and in those it starts, one per page among them. Measure any
//! change with `scripts/bench-memory.sh`, several times: pages differ by 5% from run to run.
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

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
    let _ = gtk::gio::spawn_blocking(trim_heap).await;
}

/// The same, if the process has grown noticeably since the last time, or freed as much since then:
/// after a start, a visit to the settings or a search through a long history, half of what it
/// holds can be freed memory, and the ad filters free 50 MB once their compiling is over.
pub async fn give_back_if_grown() {
    let _ = gtk::gio::spawn_blocking(trim_if_needed).await;
}

fn trim_if_needed() -> bool {
    const GROWN: u64 = 12 << 20;
    let needed = own_memory() > KEPT.load(Ordering::Relaxed) + GROWN || free_in_heap() > FREE.load(Ordering::Relaxed) + GROWN;
    if needed {
        trim_heap();
    }
    needed
}

/// What was left after the last time, in bytes.
static KEPT: AtomicU64 = AtomicU64::new(0);
/// What glibc counted as free after the last time, in bytes. Most of it was given back already.
static FREE: AtomicU64 = AtomicU64::new(0);

/// Takes a few milliseconds, which is most of a frame, so it has a thread of its own.
fn trim_heap() {
    unsafe extern "C" {
        fn malloc_trim(pad: usize) -> std::ffi::c_int;
    }
    // SAFETY: malloc_trim has no preconditions and may run beside other threads.
    unsafe { malloc_trim(0) };
    KEPT.store(own_memory(), Ordering::Relaxed);
    FREE.store(free_in_heap(), Ordering::Relaxed);
}

/// The freed memory glibc keeps, in bytes, whether it is still in memory or was given back. Up to
/// 3 ms, during which other threads wait to allocate.
fn free_in_heap() -> u64 {
    #[repr(C)]
    struct Mallinfo2 {
        arena: usize,
        ordblks: usize,
        smblks: usize,
        hblks: usize,
        hblkhd: usize,
        usmblks: usize,
        fsmblks: usize,
        uordblks: usize,
        fordblks: usize,
        keepcost: usize,
    }
    unsafe extern "C" {
        fn mallinfo2() -> Mallinfo2;
    }
    // SAFETY: mallinfo2 (glibc 2.33) has no preconditions and may run beside other threads.
    unsafe { mallinfo2() }.fordblks as u64
}

/// What this process has in memory that belongs to it alone, in bytes. Quick enough for any thread.
fn own_memory() -> u64 {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
    let pages: Vec<u64> = statm.split(' ').filter_map(|n| n.parse().ok()).collect();
    pages.get(1).zip(pages.get(2)).map_or(0, |(resident, shared)| (resident - shared) * 4096)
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

    /// It weighs the whole process, so it runs alone, as scripts/test.sh runs the ignored tests:
    /// beside other tests (such as sync's, which stretch passwords in 64 MiB) the figures mean nothing.
    #[test]
    #[ignore]
    fn freed_memory_goes_back() {
        // Small pieces with one kept now and then, which is what keeps glibc from returning the rest.
        let pieces = || (0..400_000).map(|_| vec![1u8; 300]).collect::<Vec<_>>();
        let thin = |pieces: &mut Vec<Vec<u8>>| {
            let mut i = 0;
            pieces.retain(|_| {
                i += 1;
                i % 500 == 0
            })
        };
        let mut early = pieces();
        let full = own_memory();
        thin(&mut early);
        trim_heap();
        assert!(full - own_memory() > 80 << 20, "{} of {} MB left", own_memory() >> 20, full >> 20);

        // Freed only after the last time, as the ad filters do: the process has not grown since.
        let mut late = pieces();
        trim_heap();
        let full = own_memory();
        thin(&mut late);
        assert!(trim_if_needed(), "memory freed since the last time went unnoticed");
        assert!(full - own_memory() > 80 << 20, "{} of {} MB left", own_memory() >> 20, full >> 20);
        assert!(!trim_if_needed(), "nothing new to give back");
        assert_eq!(early.len() + late.len(), 1600);
    }
}
