//! Puts the icon and the version into the program, where Windows looks for them.
fn main() {
    println!("cargo::rerun-if-changed=../data/logo.png");
    let png = std::fs::read("../data/logo.png").expect("data/logo.png");
    // An .ico with one picture: a header, one entry (0 stands for 256 pixels), and the PNG as it is.
    let mut icon = vec![0, 0, 1, 0, 1, 0, 0, 0, 0, 0, 1, 0, 32, 0];
    icon.extend((png.len() as u32).to_le_bytes());
    icon.extend(22u32.to_le_bytes());
    icon.extend(png);
    let path = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("icon.ico");
    std::fs::write(&path, icon).unwrap();
    winresource::WindowsResource::new()
        .set_icon(path.to_str().unwrap())
        .set("ProductName", "R3DBrowser")
        .set("FileDescription", "R3DBrowser")
        .compile()
        .expect("rc.exe from the Windows SDK");
}
