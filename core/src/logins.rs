//! Logins: which site they belong to, making and judging passwords, and the files other programs
//! export them to. Where they are kept differs: the system keyring on Linux (src/passwords.rs), a
//! file locked by Windows there (windows/src/passwords.rs).
use std::collections::HashMap;
use anyhow::{Result, bail};
use sha2::{Digest, Sha256};

pub struct Login {
    pub origin: String,
    pub username: String,
    pub password: String,
}

/// A login without its password, for lists.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Entry {
    pub origin: String,
    pub username: String,
}

/// `https://user@Example.com:443/path` -> `https://example.com`. Logins only match an exact origin.
pub fn origin(url: &str) -> Option<String> {
    let uri = glib::Uri::parse(url, glib::UriFlags::NONE).ok()?;
    let scheme = uri.scheme().to_lowercase();
    let default_port = match scheme.as_str() {
        "https" => 443,
        "http" => 80,
        _ => return None,
    };
    let host = uri.host().filter(|h| !h.is_empty())?.to_lowercase();
    let host = if host.contains(':') { format!("[{host}]") } else { host };
    Some(match uri.port() {
        -1 => format!("{scheme}://{host}"),
        p if p == default_port => format!("{scheme}://{host}"),
        p => format!("{scheme}://{host}:{p}"),
    })
}

/// `https://www.example.com:8443` -> `example.com:8443`, for showing and sorting.
pub fn site(origin: &str) -> String {
    let rest = origin.split_once("://").map_or(origin, |(_, rest)| rest);
    rest.strip_prefix("www.").unwrap_or(rest).to_string()
}

/// Whether a login may be filled in here without being asked for: over an encrypted connection,
/// or on this computer or the local network, where routers and the like have no certificates.
pub fn fills_unasked(origin: &str) -> bool {
    let Ok(uri) = glib::Uri::parse(origin, glib::UriFlags::NONE) else { return false };
    let host = uri.host().unwrap_or_default().to_lowercase();
    let local = || match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Ok(std::net::IpAddr::V6(ip)) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
        Err(_) => host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local"),
    };
    uri.scheme() == "https" || (uri.scheme() == "http" && local())
}

// ---- Generating and judging passwords ----

const LOWER: &str = "abcdefghijkmnopqrstuvwxyz";
const UPPER: &str = "ABCDEFGHJKLMNPQRSTUVWXYZ";
const DIGITS: &str = "23456789";
const SYMBOLS: &str = "!#$%&*+-=?@^_";

/// A random password with every kind of character, without the look-alikes (l, I, O, 0, 1).
pub fn generate(length: usize) -> String {
    let all: Vec<u8> = [LOWER, UPPER, DIGITS, SYMBOLS].concat().into_bytes();
    // Bytes at or above `limit` are thrown away, or the first few characters would be likelier.
    let limit = 256 - 256 % all.len();
    loop {
        let mut password = String::new();
        while password.len() < length.max(4) {
            let mut random = [0u8; 64];
            getrandom::fill(&mut random).expect("the system has no random numbers");
            let picked = random.iter().filter(|b| (**b as usize) < limit).map(|b| all[*b as usize % all.len()] as char);
            password.extend(picked.take(length.max(4) - password.len()));
        }
        if [LOWER, UPPER, DIGITS, SYMBOLS].iter().all(|kind| password.contains(|c| kind.contains(c))) {
            return password;
        }
    }
}

const COMMON: &[&str] = &[
    "password", "123456", "12345678", "123456789", "1234567890", "qwerty", "qwertyuiop", "111111", "abc123",
    "password1", "iloveyou", "admin", "letmein", "welcome", "monkey", "dragon", "football", "baseball", "sunshine",
    "princess", "trustno1", "passw0rd", "master", "superman", "000000", "qwerty123", "1q2w3e4r", "zaq12wsx",
];

/// Why a password is easy to guess, if it is.
pub fn weakness(password: &str, username: &str) -> Option<&'static str> {
    let lower = password.to_lowercase();
    let name = username.split('@').next().unwrap_or_default().to_lowercase();
    let kinds = [char::is_lowercase, char::is_uppercase, |c: char| c.is_ascii_digit(), |c: char| !c.is_alphanumeric()];
    let kinds = kinds.iter().filter(|kind| password.chars().any(**kind)).count();
    if COMMON.contains(&lower.as_str()) {
        Some("One of the most common passwords")
    } else if password.chars().count() < 8 {
        Some("Shorter than 8 characters")
    } else if name.len() >= 4 && lower.contains(&name) {
        Some("Contains the username")
    } else if kinds == 1 && password.chars().count() < 14 {
        Some("Only one kind of character")
    } else {
        None
    }
}

/// Stands in for a password when looking for reuse, so the passwords themselves need not be kept.
pub fn fingerprint(salt: &[u8], password: &str) -> [u8; 32] {
    Sha256::new().chain_update(salt).chain_update(password.as_bytes()).finalize().into()
}

/// Looks for passwords that are easy to guess, or used more than once.
pub struct Check {
    salt: [u8; 16],
    seen: HashMap<[u8; 32], Vec<Entry>>,
    problems: HashMap<Entry, String>,
}

impl Check {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        let mut salt = [0u8; 16];
        getrandom::fill(&mut salt).expect("the system has no random numbers");
        Self { salt, seen: HashMap::new(), problems: HashMap::new() }
    }

    pub fn add(&mut self, entry: Entry, password: &str) {
        if let Some(why) = weakness(password, &entry.username) {
            self.problems.insert(entry.clone(), why.to_string());
        }
        self.seen.entry(fingerprint(&self.salt, password)).or_default().push(entry);
    }

    /// What is wrong with which login, and what to tell the user.
    pub fn found(self) -> (HashMap<Entry, String>, String) {
        let Self { seen, mut problems, .. } = self;
        let (weak, mut reused) = (problems.len(), 0);
        for same in seen.values().filter(|same| same.len() > 1) {
            reused += same.len();
            for entry in same {
                let others: Vec<String> = same.iter().filter(|e| *e != entry).map(|e| site(&e.origin)).collect();
                let also = format!("Also the password for {}", others.join(", "));
                problems.entry(entry.clone()).and_modify(|why| *why = format!("{why}. {also}")).or_insert(also);
            }
        }
        let says = match (weak, reused) {
            (0, 0) => "No weak or reused passwords found".to_string(),
            _ => format!("{weak} easy to guess, {reused} used more than once. They are marked in the list"),
        };
        (problems, says)
    }
}

// ---- CSV, as other browsers and password managers export it ----

fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut field) = (Vec::new(), Vec::new(), String::new());
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    let mut quoted = false;
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if field.is_empty() => quoted = true,
            ',' if !quoted => row.push(std::mem::take(&mut field)),
            '\r' if !quoted => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            c => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows.retain(|r| r.iter().any(|f| !f.is_empty()));
    rows
}

/// Reads the exports of Chrome, Brave, Firefox, Bitwarden and others: any table with address,
/// username and password columns. Also returns how many rows could not be used.
pub fn from_csv(text: &str) -> Result<(Vec<Login>, usize)> {
    let mut rows = parse_csv(text).into_iter();
    let header: Vec<String> = rows.next().unwrap_or_default().iter().map(|h| h.trim().to_lowercase()).collect();
    let column = |names: &[&str]| header.iter().position(|h| names.contains(&h.as_str()));
    let columns = (
        column(&["url", "login_uri", "uri", "website", "web site", "origin"]),
        column(&["username", "login_username", "user name", "login name", "user", "login", "email"]),
        column(&["password", "login_password"]),
    );
    let (Some(url), Some(username), Some(password)) = columns else {
        bail!("the file has no address, username and password columns");
    };
    let (mut logins, mut skipped) = (Vec::new(), 0);
    for row in rows {
        let field = |i: usize| row.get(i).cloned().unwrap_or_default();
        match origin(field(url).trim()) {
            Some(origin) if !field(password).is_empty() => {
                logins.push(Login { origin, username: field(username), password: field(password) })
            }
            _ => skipped += 1,
        }
    }
    Ok((logins, skipped))
}

/// The table Chrome and Firefox import.
pub fn to_csv(logins: &[Login]) -> String {
    let quote = |field: &str| format!("\"{}\"", field.replace('"', "\"\""));
    let mut out = String::from("name,url,username,password\n");
    for login in logins {
        let fields = [&site(&login.origin), &login.origin, &login.username, &login.password];
        out += &fields.map(|f| quote(f)).join(",");
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_are_exact() {
        assert_eq!(origin("https://u@Example.com:443/login?x=1").as_deref(), Some("https://example.com"));
        assert_eq!(origin("http://example.com:8080/").as_deref(), Some("http://example.com:8080"));
        assert_eq!(origin("http://[::1]:3000/").as_deref(), Some("http://[::1]:3000"));
        assert_ne!(origin("https://example.com.evil.test/"), origin("https://example.com/"));
        assert_eq!(origin("android://hash@com.app/"), None);
        assert_eq!(origin("file:///etc/passwd"), None);
    }

    #[test]
    fn logins_are_filled_unasked_only_where_it_is_safe() {
        for yes in ["https://a.test", "http://localhost:3000", "http://router.local", "http://192.168.1.1", "http://10.0.0.1", "http://127.0.0.1:81", "http://[::1]:80", "http://[fd00::1]"] {
            assert!(fills_unasked(yes), "{yes}");
        }
        for no in ["http://a.test", "http://8.8.8.8", "http://local", "http://localhost.evil.test", "http://10.0.0.1.evil.test", "file:///etc/passwd", "about:blank", ""] {
            assert!(!fills_unasked(no), "{no}");
        }
    }

    #[test]
    fn generated_passwords_are_long_varied_and_different() {
        let made: Vec<String> = (0..200).map(|_| generate(20)).collect();
        for password in &made {
            assert_eq!(password.len(), 20);
            assert_eq!(weakness(password, "someone"), None, "{password}");
            for kind in [LOWER, UPPER, DIGITS, SYMBOLS] {
                assert!(password.contains(|c| kind.contains(c)), "{password} has nothing from {kind}");
            }
        }
        assert_eq!(made.iter().collect::<std::collections::HashSet<_>>().len(), 200);
        // Every character is used: none is lost to the rounding of random bytes.
        let used: std::collections::HashSet<char> = made.concat().chars().collect();
        assert_eq!(used.len(), LOWER.len() + UPPER.len() + DIGITS.len() + SYMBOLS.len());
        assert_eq!(generate(0).len(), 4);
    }

    #[test]
    fn weak_passwords_are_named() {
        assert!(weakness("Passw0rd", "").is_some());
        assert!(weakness("aB3$x", "").is_some());
        assert!(weakness("wolfie-2024!", "Wolfie@example.com").is_some());
        assert!(weakness("abcdefghijkl", "").is_some());
        assert_eq!(weakness("correct horse battery staple", ""), None);
        assert_eq!(weakness("kV7#mQ2$xL9@", "me"), None);
        assert_ne!(fingerprint(b"a", "pw"), fingerprint(b"b", "pw"));
        assert_eq!(fingerprint(b"a", "pw"), fingerprint(b"a", "pw"));
    }

    #[test]
    fn csv_round_trip_keeps_awkward_passwords() {
        let login = |origin: &str, username: &str, password: &str| Login {
            origin: origin.into(),
            username: username.into(),
            password: password.into(),
        };
        let logins = [
            login("https://www.example.com", "me@example.com", "a,b\"c\nd"),
            login("http://localhost:3000", "", " =spaces, kept "),
        ];
        let csv = to_csv(&logins);
        assert!(csv.starts_with("name,url,username,password\n\"example.com\",\"https://www.example.com\","));
        let (back, skipped) = from_csv(&csv).unwrap();
        assert_eq!(skipped, 0);
        let fields = |l: &[Login]| l.iter().map(|l| (l.origin.clone(), l.username.clone(), l.password.clone())).collect::<Vec<_>>();
        assert_eq!(fields(&back), fields(&logins));
    }

    #[test]
    fn csv_from_other_programs() {
        // Firefox: other columns, quoted, Windows line ends, a byte order mark.
        let firefox = "\u{feff}\"url\",\"username\",\"password\",\"httpRealm\"\r\n\"https://a.test/login\",\"me\",\"pw\",\"\"\r\n";
        let (logins, skipped) = from_csv(firefox).unwrap();
        assert_eq!((logins[0].origin.as_str(), logins[0].username.as_str(), logins[0].password.as_str(), skipped), ("https://a.test", "me", "pw", 0));
        // Bitwarden's names; rows without a usable address or password are counted, not imported.
        let bitwarden = "folder,name,login_uri,login_username,login_password\n,A,https://a.test,me,pw\n,Note,,,\n,App,android://x,me,pw\n,B,https://b.test,me,\n";
        let (logins, skipped) = from_csv(bitwarden).unwrap();
        assert_eq!((logins.len(), skipped), (1, 3));
        assert!(from_csv("a,b\n1,2\n").is_err());
        assert!(from_csv("").is_err());
    }
}
