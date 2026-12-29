//! The sync server as the tests of the browser start it, on this computer and with a throwaway
//! database. Not part of the server: `src/sync/tests.rs` and `windows/src/sync.rs` take it in.
use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// Whose account the tests make.
pub const EMAIL: &str = "wolf@example.com";

/// The sync server, with emails written to a file. Stopped when dropped.
pub struct Server {
    process: Child,
    mail: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

impl Server {
    pub fn start(dir: &Path) -> Self {
        // Beside the Linux version's manifest, and beside the folder of the Windows version's.
        let project = Path::new(env!("CARGO_MANIFEST_DIR"));
        let server = [project.join("server"), project.join("../server")].into_iter().find(|folder| folder.join("Cargo.toml").exists()).unwrap();
        let program = server.join("target/debug").join(format!("r3dsync{}", std::env::consts::EXE_SUFFIX));
        if !program.exists() {
            let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
            let built = Command::new(cargo).arg("build").current_dir(&server).env_remove("CARGO_TARGET_DIR").status().unwrap();
            assert!(built.success(), "could not build the sync server");
        }
        let mail = dir.join("mail.jsonl");
        let mut process = Command::new(program)
            .env("R3DSYNC_LISTEN", "127.0.0.1:0")
            .env("R3DSYNC_DATA", dir.join("server"))
            .env("R3DSYNC_MAIL_CAPTURE", &mail)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        // It says where it listens; the rest of what it prints is drained so it never blocks.
        let mut lines = BufReader::new(process.stdout.take().unwrap()).lines();
        let address = lines.find_map(|line| line.ok()?.split_once("listening on ").map(|(_, address)| address.to_string())).expect("the server started");
        std::thread::spawn(move || lines.for_each(drop));
        // SAFETY: nothing else in the test reads or writes the environment at this point.
        unsafe { std::env::set_var("R3DBROWSER_SYNC_SERVER", format!("http://{address}")) };
        Self { process, mail }
    }

    /// The code in the newest email whose subject has `subject` in it.
    pub fn code(&self, subject: &str) -> String {
        let mails = std::fs::read_to_string(&self.mail).unwrap_or_default();
        let mut mails = mails.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok());
        let mail = mails.rfind(|m| m["to"] == EMAIL && m["subject"].as_str().unwrap().contains(subject)).expect("an email with a code");
        let text = mail["text"].as_str().unwrap();
        text.lines().find(|line| line.starts_with("    ")).unwrap().chars().filter(char::is_ascii_digit).collect()
    }
}
