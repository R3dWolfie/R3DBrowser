//! Reads the settings from the environment and serves. See docs/SYNC.md, "Operations".
use r3dsync::{Config, State, db, housekeeping, mail, serve};
use std::path::PathBuf;
use std::sync::Arc;

fn setting(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn mailer() -> Arc<dyn mail::Mailer> {
    // Only in a build for testing: emails go to a file instead of anywhere real.
    if cfg!(debug_assertions)
        && let Some(file) = setting("R3DSYNC_MAIL_CAPTURE")
    {
        return Arc::new(mail::Capture { file: Some(file.into()), ..Default::default() });
    }
    let (Some(from), Some(host)) = (setting("R3DSYNC_MAIL_FROM"), setting("R3DSYNC_SMTP_HOST")) else {
        println!("no sender or SMTP server is set: sign-up and password reset are off");
        return Arc::new(mail::NoMail);
    };
    // `Name <address>` or just the address: the mailbox's user is the address unless told otherwise.
    let address = from.rsplit_once('<').map_or(from.as_str(), |(_, rest)| rest.trim_end_matches('>')).to_string();
    let smtp = mail::Smtp {
        host,
        port: setting("R3DSYNC_SMTP_PORT").and_then(|p| p.parse().ok()).unwrap_or(465),
        user: setting("R3DSYNC_SMTP_USER").unwrap_or(address),
        from,
        password_file: setting("R3DSYNC_SMTP_PASSWORD_FILE").unwrap_or_else(|| "/run/secrets/smtp-password".into()).into(),
    };
    if !smtp.sender_is_valid() {
        println!("R3DSYNC_MAIL_FROM is not an address: sign-up and password reset are off");
        return Arc::new(mail::NoMail);
    }
    if !mail::Mailer::ready(&smtp) {
        println!("the SMTP password file is missing or empty: sign-up and password reset are off until it is there");
    }
    Arc::new(smtp)
}

/// "3h" or "2d".
fn ago(ms: i64) -> String {
    let hours = ms / r3dsync::HOUR;
    if hours < 48 { format!("{hours}h") } else { format!("{}d", hours / 24) }
}

#[tokio::main]
async fn main() -> Result<(), String> {
    let data: PathBuf = setting("R3DSYNC_DATA").unwrap_or_else(|| "data".into()).into();
    std::fs::create_dir_all(&data).map_err(|e| format!("{}: {e}", data.display()))?;
    // Where SQLite puts what does not fit in memory while it makes an index or the file anew.
    // The container's own file system is read-only, so the Dockerfile names a folder in the data.
    if let Some(temporary) = setting("SQLITE_TMPDIR") {
        db::private_dir(temporary.as_ref()).map_err(|e| format!("{temporary}: {e}"))?;
    }
    let database = db::open(&data.join("r3dsync.db")).map_err(|e| e.to_string())?;
    if std::env::args().nth(1).as_deref() == Some("crashes") {
        // r3dsync crashes [days]: what crashed lately, the most frequent first.
        let days: i64 = std::env::args().nth(2).and_then(|d| d.parse().ok()).unwrap_or(7);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as i64;
        for cause in db::crashes(&database, now - days * r3dsync::DAY).map_err(|e| e.to_string())? {
            println!("{} x{}, last {} ago, versions {}", cause.signature, cause.count, ago(now - cause.last), cause.versions.join(" "));
            println!("  {}", cause.example);
        }
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("new-epoch") {
        db::new_epochs(&database).map_err(|e| e.to_string())?;
        println!("every device will send its data again at its next sync");
        return Ok(());
    }
    let mut config = Config { client_ip_header: setting("R3DSYNC_CLIENT_IP_HEADER"), ..Default::default() };
    let number = |name: &str| setting(name).and_then(|n| n.parse::<u32>().ok());
    config.mail_per_hour = number("R3DSYNC_MAIL_PER_HOUR").unwrap_or(config.mail_per_hour);
    config.mail_per_day = number("R3DSYNC_MAIL_PER_DAY").unwrap_or(config.mail_per_day);
    config.accounts_per_day = number("R3DSYNC_ACCOUNTS_PER_DAY").unwrap_or(config.accounts_per_day);
    config.max_database = number("R3DSYNC_MAX_DATABASE_MB").map_or(config.max_database, |mb| (mb as i64) << 20);
    if let Some(origin) = setting("R3DSYNC_ORIGIN") {
        config.origin = origin;
    }
    if let Some(rp_id) = setting("R3DSYNC_RP_ID") {
        config.rp_id = rp_id;
    }
    let state = State::new(database, mailer(), config)?;
    tokio::spawn(housekeeping(state.clone(), data.join("backups")));

    let listen = setting("R3DSYNC_LISTEN").unwrap_or_else(|| "127.0.0.1:8787".into());
    let listener = tokio::net::TcpListener::bind(&listen).await.map_err(|e| format!("{listen}: {e}"))?;
    println!("r3dsync {} listening on {}", env!("CARGO_PKG_VERSION"), listener.local_addr().map_err(|e| e.to_string())?);
    #[cfg(not(unix))]
    let stop = async { drop(tokio::signal::ctrl_c().await) };
    #[cfg(unix)]
    let stop = async {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("a signal handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    };
    serve(listener, state, stop).await;
    Ok(())
}
