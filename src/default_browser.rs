//! Making R3DBrowser the program that opens links: a desktop entry, an icon, and `xdg-settings`.
use std::path::{Path, PathBuf};
use std::process::Command;

pub const DESKTOP_FILE: &str = "com.r3dwolfie.r3dbrowser.desktop";
const ICON: &str = "com.r3dwolfie.r3dbrowser";

/// A program path as the `Exec` key wants it: quoted, with the shell's special characters escaped,
/// then every backslash doubled because desktop files escape their strings too, and `%` doubled
/// because it starts a field code.
///
/// A plain path stays as it is. Outside Plasma, `xdg-settings` takes the quotes for a part of the
/// name, does not find the program, and refuses to make it the default browser.
pub(crate) fn quote_exec(path: &str) -> String {
    if path.chars().all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c)) {
        return path.into();
    }
    let mut quoted = String::from('"');
    for c in path.chars() {
        if ['"', '`', '$', '\\'].contains(&c) {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    quoted.replace('\\', "\\\\").replace('%', "%%")
}

/// `None` if the path cannot be written into a desktop entry at all.
pub fn desktop_entry(exec: &Path) -> Option<String> {
    let exec = exec.to_str().filter(|p| !p.contains(['\n', '\r']))?;
    Some(format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=R3DBrowser\n\
         GenericName=Web Browser\n\
         Comment=A fast, light web browser\n\
         Exec={} %U\n\
         Icon={ICON}\n\
         Terminal=false\n\
         Categories=Network;WebBrowser;\n\
         MimeType=text/html;application/xhtml+xml;x-scheme-handler/http;x-scheme-handler/https;\n\
         StartupNotify=true\n\
         StartupWMClass={}\n",
        quote_exec(exec),
        crate::APP_ID,
    ))
}

/// The program a desktop entry should start: the installed one if there is one, so that the entry
/// outlives the folder this copy was built or unpacked in.
pub fn program() -> PathBuf {
    let installed = ["R3DBrowser", "r3dbrowser"].iter().find_map(gtk::glib::find_program_in_path);
    installed.or_else(|| std::env::current_exe().ok()).unwrap_or_else(|| "R3DBrowser".into())
}

/// Writes the desktop entry and the icon into the user's data folder, unless the system has them.
pub fn install(data_home: &Path, system_data: &[PathBuf], exec: &Path, logo: &[u8]) -> Result<(), String> {
    if system_data.iter().any(|dir| dir.join("applications").join(DESKTOP_FILE).exists()) {
        return Ok(());
    }
    let entry = desktop_entry(exec).ok_or("the path of the program has characters a desktop entry cannot hold")?;
    let write = |folder: PathBuf, name: &str, content: &[u8]| {
        std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(folder.join(name), content))
    };
    write(data_home.join("applications"), DESKTOP_FILE, entry.as_bytes())
        .and_then(|()| write(data_home.join("icons/hicolor/256x256/apps"), &format!("{ICON}.png"), logo))
        .map_err(|e| format!("could not write the desktop entry: {e}"))?;
    // Not every desktop has this; those that do pick up the new entry sooner.
    let _ = Command::new("update-desktop-database").arg(data_home.join("applications")).output();
    Ok(())
}

/// Asks the desktop. Blocks; call it off the main thread.
pub fn is_default() -> bool {
    // Not `xdg-settings check`: on Plasma it says "no" right after a successful `set`.
    let current = Command::new("xdg-settings").args(["get", "default-web-browser"]).output();
    current.is_ok_and(|out| String::from_utf8_lossy(&out.stdout).trim() == DESKTOP_FILE)
}

/// Installs the desktop entry and makes it the default browser. Blocks; call it off the main
/// thread. Succeeds only if the desktop then says R3DBrowser is the default.
pub fn make_default(data_home: &Path, system_data: &[PathBuf], logo: &[u8]) -> Result<(), String> {
    install(data_home, system_data, &program(), logo)?;
    let set = Command::new("xdg-settings")
        .args(["set", "default-web-browser", DESKTOP_FILE])
        .output()
        .map_err(|e| format!("xdg-settings could not be started: {e}"))?;
    if is_default() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&set.stderr).trim().to_string();
    Err(if said.is_empty() { "the desktop did not accept the change".into() } else { said })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_is_quoted_for_the_shell_and_the_desktop_file() {
        assert_eq!(quote_exec("/usr/bin/R3D-Browser_1.0"), "/usr/bin/R3D-Browser_1.0");
        assert_eq!(quote_exec("/home/a b/R3D Browser"), r#""/home/a b/R3D Browser""#);
        assert_eq!(quote_exec(r#"/o"dd/$HOME/`x`/100%/back\slash"#), r#""/o\\"dd/\\$HOME/\\`x\\`/100%%/back\\\\slash""#);
    }

    #[test]
    fn desktop_entry_opens_links_and_pages() {
        let entry = desktop_entry(Path::new("/opt/My Apps/R3DBrowser")).unwrap();
        let line = |key: &str| entry.lines().find_map(|l| l.strip_prefix(key)).unwrap_or_else(|| panic!("no {key}"));
        assert_eq!(entry.lines().next(), Some("[Desktop Entry]"));
        assert_eq!(line("Exec="), r#""/opt/My Apps/R3DBrowser" %U"#);
        assert_eq!(line("StartupWMClass="), "com.r3dwolfie.r3dbrowser");
        assert_eq!(line("Icon="), "com.r3dwolfie.r3dbrowser");
        for kind in ["x-scheme-handler/http;", "x-scheme-handler/https;", "text/html;"] {
            assert!(line("MimeType=").contains(kind), "{kind}");
        }
        assert!(entry.lines().all(|l| !l.starts_with(' ')), "no line may be indented:\n{entry}");
        assert_eq!(desktop_entry(Path::new("/tmp/two\nlines")), None);
    }

    #[test]
    fn install_writes_into_the_given_folder_only_when_needed() {
        let dir = tempfile::tempdir().unwrap();
        let (home, system) = (dir.path().join("home"), dir.path().join("system"));
        install(&home, &[system.clone()], Path::new("/usr/bin/R3DBrowser"), b"png").unwrap();
        let entry = std::fs::read_to_string(home.join("applications").join(DESKTOP_FILE)).unwrap();
        assert!(entry.contains("Exec=/usr/bin/R3DBrowser %U\n"));
        assert_eq!(std::fs::read(home.join("icons/hicolor/256x256/apps/com.r3dwolfie.r3dbrowser.png")).unwrap(), b"png");

        // A package has installed its own entry: the user's folder stays as it is.
        std::fs::create_dir_all(system.join("applications")).unwrap();
        std::fs::write(system.join("applications").join(DESKTOP_FILE), "").unwrap();
        let other = dir.path().join("other");
        install(&other, &[system], Path::new("/usr/bin/R3DBrowser"), b"png").unwrap();
        assert!(!other.exists());
    }
}
