//! The emails the server sends, and how. Only ever a code or a notice; never anything synced.
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Mutex;

pub type Sending<'a> = Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;

pub trait Mailer: Send + Sync {
    /// False while sending cannot work, so that the caller can be told at once.
    fn ready(&self) -> bool;
    fn send<'a>(&'a self, to: &'a str, subject: &'a str, text: &'a str) -> Sending<'a>;
}

/// No sender or SMTP server was configured.
pub struct NoMail;

impl Mailer for NoMail {
    fn ready(&self) -> bool {
        false
    }
    fn send<'a>(&'a self, _: &'a str, _: &'a str, _: &'a str) -> Sending<'a> {
        Box::pin(async { Err("email is not set up".into()) })
    }
}

/// Through a mailbox's own SMTP server, with TLS from the first byte (port 465).
pub struct Smtp {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// `Name <address>` or an address.
    pub from: String,
    /// Read for every email, so the password can be added or changed while the server runs.
    pub password_file: PathBuf,
}

impl Smtp {
    /// Whether the sender is an address at all. Checked at the start, not at the first email.
    pub fn sender_is_valid(&self) -> bool {
        self.from.parse::<lettre::message::Mailbox>().is_ok()
    }

    fn password(&self) -> Option<String> {
        let password = std::fs::read_to_string(&self.password_file).ok()?;
        Some(password.trim().to_string()).filter(|p| !p.is_empty())
    }
}

impl Mailer for Smtp {
    fn ready(&self) -> bool {
        self.password().is_some()
    }

    fn send<'a>(&'a self, to: &'a str, subject: &'a str, text: &'a str) -> Sending<'a> {
        use lettre::message::header::ContentType;
        use lettre::transport::smtp::authentication::Credentials;
        use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
        Box::pin(async move {
            let password = self.password().ok_or("the SMTP password file is missing or empty")?;
            let message = Message::builder()
                .from(self.from.parse().map_err(|_| "the sender address is not valid")?)
                .to(to.parse().map_err(|_| "the recipient address is not valid")?)
                .subject(subject)
                .header(ContentType::TEXT_PLAIN)
                .body(text.to_string())
                .map_err(|e| e.to_string())?;
            let transport = AsyncSmtpTransport::<Tokio1Executor>::relay(&self.host)
                .map_err(|e| e.to_string())?
                .port(self.port)
                .credentials(Credentials::new(self.user.clone(), password))
                .timeout(Some(std::time::Duration::from_secs(30)))
                .build();
            // What the mail server answers may repeat the addresses, which must not reach the log.
            transport.send(message).await.map(drop).map_err(|e| e.to_string().replace(to, "<recipient>"))
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mail {
    pub to: String,
    pub subject: String,
    pub text: String,
}

/// Keeps the emails instead of sending them, for tests. With a file, each is also added to it as
/// a line of JSON, for tests that run the server as a program.
#[derive(Default)]
pub struct Capture {
    pub sent: Mutex<Vec<Mail>>,
    pub file: Option<PathBuf>,
}

impl Mailer for Capture {
    fn ready(&self) -> bool {
        true
    }
    fn send<'a>(&'a self, to: &'a str, subject: &'a str, text: &'a str) -> Sending<'a> {
        Box::pin(async move {
            if let Some(file) = &self.file {
                use std::io::Write;
                let line = serde_json::json!({ "to": to, "subject": subject, "text": text });
                let mut file = std::fs::OpenOptions::new().create(true).append(true).open(file).map_err(|e| e.to_string())?;
                writeln!(file, "{line}").map_err(|e| e.to_string())?;
            }
            self.sent.lock().unwrap().push(Mail { to: to.into(), subject: subject.into(), text: text.into() });
            Ok(())
        })
    }
}

const SIGNATURE: &str = "R3DBrowser sync";

fn spaced(code: &str) -> String {
    format!("{} {}", &code[..4], &code[4..])
}

pub fn signup_code(code: &str) -> (String, String) {
    (
        format!("{} is your R3D code", spaced(code)),
        format!(
            "Your code for a new R3D account:\n\n    {}\n\nType it into R3DBrowser. It works for 15 minutes.\n\n\
             If you didn't ask for an account, ignore this email: nothing happens without the code.\n\n{SIGNATURE}\n",
            spaced(code)
        ),
    )
}

pub fn already_registered() -> (String, String) {
    (
        "You already have an R3D account".into(),
        format!(
            "Someone, probably you, tried to make an R3D account with this address. There already is one.\n\n\
             To use it, choose Sign In in R3DBrowser. If you forgot the password, choose Forgot Password there.\n\n\
             If this wasn't you, ignore this email: nothing has changed.\n\n{SIGNATURE}\n"
        ),
    )
}

pub fn reset_code(code: &str) -> (String, String) {
    (
        format!("{} is your R3D password reset code", spaced(code)),
        format!(
            "Your code to reset the password of your R3D account:\n\n    {}\n\nType it into R3DBrowser. It works for 15 minutes.\n\n\
             If you didn't ask for this, ignore this email: your password stays as it is.\n\n{SIGNATURE}\n",
            spaced(code)
        ),
    )
}

pub fn password_reset(kept: bool) -> (String, String) {
    let data = if kept {
        "Your synced data was kept, because the recovery key was used."
    } else {
        "The recovery key was not used, so the synced data on the server was erased. Nothing on your \
         computers was touched: the next one that signs in sends its data again."
    };
    (
        "Your R3D password was reset".into(),
        format!(
            "The password of your R3D account was just reset with a code sent to this address.\n\n{data}\n\n\
             Every device was signed out and the account's passkeys were removed.\n\n\
             If this wasn't you, someone can read your email. Change your email password first, then reset \
             your R3D password again.\n\n{SIGNATURE}\n"
        ),
    )
}

pub fn password_changed() -> (String, String) {
    (
        "Your R3D password was changed".into(),
        format!(
            "The password of your R3D account was just changed from a signed-in device. Your other devices \
             were signed out.\n\nIf this wasn't you, reset your password in R3DBrowser: Sign In, then Forgot \
             Password.\n\n{SIGNATURE}\n"
        ),
    )
}

pub fn passkey_added() -> (String, String) {
    (
        "A passkey was added to your R3D account".into(),
        format!(
            "A passkey was just added to your R3D account from a signed-in device. It can sign in without your password.\n\n             If this wasn't you, remove it in R3DBrowser under Settings > Sync, then change your password there.\n\n{SIGNATURE}\n"
        ),
    )
}

pub fn account_deleted() -> (String, String) {
    (
        "Your R3D account was deleted".into(),
        format!("Your R3D account and everything synced to it were deleted from the server. Nothing on your computers was touched.\n\n{SIGNATURE}\n"),
    )
}
