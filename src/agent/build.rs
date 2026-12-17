// WebKitGTK only exposes console-message-sent inside its web process.
use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=src/agent/console.c");
    println!("cargo:rerun-if-env-changed=CC");
    let flags = Command::new("pkg-config")
        .args(["--cflags", "--libs", "webkitgtk-web-process-extension-6.0"])
        .output()
        .expect("pkg-config");
    assert!(
        flags.status.success(),
        "Install WebKitGTK 6 web process extension headers"
    );
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("console.so");
    let status = Command::new(env::var_os("CC").unwrap_or_else(|| "cc".into()))
        .args(["-shared", "-fPIC", "-Os", "src/agent/console.c", "-o"])
        .arg(output)
        .args(std::str::from_utf8(&flags.stdout).unwrap().split_whitespace())
        .status()
        .expect("C compiler");
    assert!(status.success(), "Cannot build the WebKit console extension");
}
