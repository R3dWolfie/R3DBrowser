//! The whole server through its HTTP interface, with emails caught instead of sent.
use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine;
use http_body_util::BodyExt;
use r3dsync::mail::{Capture, Mailer, NoMail};
use r3dsync::{Config, State, app, b64, random};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use tower::ServiceExt;

const MINUTE: i64 = 60_000;

struct Server {
    state: Arc<State>,
    mail: Arc<Capture>,
    dir: tempfile::TempDir,
    /// Where the next requests seem to come from, as the proxy in front would say it.
    from: std::cell::Cell<Option<&'static str>>,
}

fn server() -> Server {
    server_with(Config::default())
}

fn server_with(config: Config) -> Server {
    let dir = tempfile::tempdir().unwrap();
    let mail = Arc::new(Capture::default());
    let db = r3dsync::db::open(&dir.path().join("r3dsync.db")).unwrap();
    let config = Config { client_ip_header: Some("cf-connecting-ip".into()), ..config };
    let state = State::new(db, mail.clone(), config).unwrap();
    Server { state, mail, dir, from: Default::default() }
}

impl Server {
    async fn call(&self, method: &str, path: &str, token: Option<&str>, body: Value) -> (StatusCode, Value) {
        self.call_from(method, path, token, body, None).await
    }

    async fn call_from(&self, method: &str, path: &str, token: Option<&str>, body: Value, retry: Option<&mut i64>) -> (StatusCode, Value) {
        let mut request = Request::builder().method(method).uri(path).header("content-type", "application/json");
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        if let Some(from) = self.from.get() {
            request = request.header("cf-connecting-ip", from);
        }
        let body = if body.is_null() { Body::empty() } else { Body::from(body.to_string()) };
        let response = app(self.state.clone()).oneshot(request.body(body).unwrap()).await.unwrap();
        if let Some(retry) = retry {
            *retry = response.headers().get("retry-after").map_or(0, |v| v.to_str().unwrap().parse().unwrap());
        }
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn ok(&self, method: &str, path: &str, token: Option<&str>, body: Value) -> Value {
        let (status, answer) = self.call(method, path, token, body).await;
        assert_eq!(status, StatusCode::OK, "{method} {path}: {answer}");
        answer
    }

    async fn fails(&self, method: &str, path: &str, token: Option<&str>, body: Value, status: u16, code: &str) {
        let (got, answer) = self.call(method, path, token, body).await;
        assert_eq!((got.as_u16(), answer["error"].as_str()), (status, Some(code)), "{method} {path}: {answer}");
    }

    /// Waits for the next email to `to` whose subject contains `subject`, and takes it.
    async fn mail(&self, to: &str, subject: &str) -> String {
        for _ in 0..500 {
            let found = {
                let mut sent = self.mail.sent.lock().unwrap();
                let at = sent.iter().position(|m| m.to == to && m.subject.contains(subject));
                at.map(|at| sent.remove(at).text)
            };
            if let Some(text) = found {
                return text;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        panic!("no email about {subject:?}");
    }

    async fn code(&self, to: &str, subject: &str) -> String {
        let text = self.mail(to, subject).await;
        let line = text.lines().find(|l| l.starts_with("    ")).expect("a line with the code");
        line.chars().filter(char::is_ascii_digit).collect()
    }

    fn pass(&self, ms: i64) {
        self.state.skew.fetch_add(ms, Ordering::Relaxed);
    }

    /// Makes an account and returns its session token.
    async fn account(&self, email: &str, secrets: &Secrets) -> String {
        self.ok("POST", "/v1/signup/start", None, json!({ "email": email })).await;
        let code = self.code(email, "R3D code").await;
        let mut body = secrets.signup();
        body["email"] = email.into();
        body["code"] = code.into();
        body["device"] = "Desktop".into();
        self.ok("POST", "/v1/signup/finish", None, body).await["token"].as_str().unwrap().to_string()
    }
}

/// What a browser would derive. The server cannot tell these from real ones.
struct Secrets {
    salt: String,
    auth_key: String,
    wrapped_key: String,
    recovery_wrapped_key: String,
    recovery_auth: Vec<u8>,
    recovery_escrow: String,
}

impl Secrets {
    fn new() -> Self {
        Self {
            salt: b64(&random::<16>()),
            auth_key: b64(&random::<32>()),
            wrapped_key: b64(&random::<72>()),
            recovery_wrapped_key: b64(&random::<72>()),
            recovery_auth: random::<32>().to_vec(),
            recovery_escrow: b64(&random::<72>()),
        }
    }

    fn signup(&self) -> Value {
        json!({
            "salt": self.salt, "auth_key": self.auth_key, "wrapped_key": self.wrapped_key,
            "recovery_wrapped_key": self.recovery_wrapped_key,
            "recovery_verifier": b64(&r3dsync::sha256(&self.recovery_auth)),
            "recovery_escrow": self.recovery_escrow,
        })
    }
}

fn sweep(s: &Server) {
    let now = s.state.now();
    while r3dsync::db::sweep(&mut s.state.db(), now, r3dsync::SESSION_IDLE, r3dsync::SESSION_LIFE, "2000-01-01").unwrap() {}
}

fn record(id: &str, base: i64, payload: &[u8]) -> Value {
    json!({ "id": id, "base": base, "payload": b64(payload) })
}

#[tokio::test]
async fn sign_up_needs_the_emailed_code() {
    let s = server();
    let me = Secrets::new();
    s.ok("POST", "/v1/signup/start", None, json!({ "email": " Wolf@Example.com " })).await;
    let code = s.code("wolf@example.com", "R3D code").await;
    assert_eq!(code.len(), 8);
    let finish = |code: &str| {
        let mut body = me.signup();
        body["email"] = "wolf@example.com".into();
        body["code"] = code.into();
        body
    };
    let wrong = if code == "00000000" { "00000001" } else { "00000000" };
    s.fails("POST", "/v1/signup/finish", None, finish(wrong), 400, "wrong_code").await;
    // The code may be typed with the space it is shown with.
    let answer = s.ok("POST", "/v1/signup/finish", None, finish(&format!("{} {}", &code[..4], &code[4..]))).await;
    assert_eq!(answer["email"], "wolf@example.com");
    assert_eq!(answer["wrapped_key"], me.wrapped_key);
    let token = answer["token"].as_str().unwrap();
    let account = s.ok("GET", "/v1/account", Some(token), Value::Null).await;
    assert_eq!((account["email"].as_str(), account["records"].as_i64()), (Some("wolf@example.com"), Some(0)));
    // A code works once.
    s.fails("POST", "/v1/signup/finish", None, finish(&code), 400, "wrong_code").await;
    s.fails("POST", "/v1/signup/start", None, json!({ "email": "not an address" }), 400, "bad_email").await;
    let mut short = finish(&code);
    short["auth_key"] = b64(&[1; 8]).into();
    s.fails("POST", "/v1/signup/finish", None, short, 400, "bad_key").await;
}

#[tokio::test]
async fn codes_expire_and_allow_five_tries() {
    let s = server();
    let me = Secrets::new();
    let finish = |email: &str, code: &str| {
        let mut body = me.signup();
        body["email"] = email.into();
        body["code"] = code.into();
        body
    };
    s.ok("POST", "/v1/signup/start", None, json!({ "email": "late@example.com" })).await;
    let code = s.code("late@example.com", "R3D code").await;
    s.pass(15 * MINUTE + 1);
    s.fails("POST", "/v1/signup/finish", None, finish("late@example.com", &code), 400, "wrong_code").await;

    s.ok("POST", "/v1/signup/start", None, json!({ "email": "guess@example.com" })).await;
    let code = s.code("guess@example.com", "R3D code").await;
    let wrong = if code == "11111111" { "22222222" } else { "11111111" };
    for _ in 0..5 {
        s.fails("POST", "/v1/signup/finish", None, finish("guess@example.com", wrong), 400, "wrong_code").await;
    }
    // After five wrong ones this caller gets no more tries, right or wrong.
    s.fails("POST", "/v1/signup/finish", None, finish("guess@example.com", &code), 429, "too_many").await;
    // The address's owner, coming from elsewhere, is not held back by that.
    s.from.set(Some("198.51.100.7"));
    s.ok("POST", "/v1/signup/finish", None, finish("guess@example.com", &code)).await;
    s.from.set(None);

    // Asking again does not take the first code away: nobody can spoil someone else's sign-up
    // by asking for a code in their name.
    s.ok("POST", "/v1/signup/start", None, json!({ "email": "twice@example.com" })).await;
    let first = s.code("twice@example.com", "R3D code").await;
    s.from.set(Some("198.51.100.9"));
    s.ok("POST", "/v1/signup/start", None, json!({ "email": "twice@example.com" })).await;
    let second = s.code("twice@example.com", "R3D code").await;
    s.from.set(None);
    s.ok("POST", "/v1/signup/finish", None, finish("twice@example.com", &first)).await;
    // Once used, none of them works again.
    s.fails("POST", "/v1/signup/finish", None, finish("twice@example.com", &second), 400, "wrong_code").await;
}

#[tokio::test]
async fn nothing_tells_whether_an_address_has_an_account() {
    let s = server();
    let me = Secrets::new();
    s.account("known@example.com", &me).await;

    // Signing up again: the same answer, and an email that says so instead of a code.
    assert_eq!(s.ok("POST", "/v1/signup/start", None, json!({ "email": "known@example.com" })).await, json!({}));
    let text = s.mail("known@example.com", "already").await;
    assert!(!text.lines().any(|l| l.starts_with("    ")), "no code in: {text}");
    let mut body = me.signup();
    body["email"] = "known@example.com".into();
    body["code"] = "12345678".into();
    s.fails("POST", "/v1/signup/finish", None, body, 400, "wrong_code").await;

    // Before sign-in: a salt either way, the same one each time, another for another address.
    let s2 = &s;
    let salt = |email: &'static str| async move { s2.ok("POST", "/v1/prelogin", None, json!({ "email": email })).await };
    let known = salt("known@example.com").await;
    assert_eq!(known["salt"], me.salt);
    let unknown = salt("nobody@example.com").await;
    assert_eq!(unknown, salt("nobody@example.com").await);
    assert_ne!(unknown["salt"], salt("other@example.com").await["salt"]);
    assert_eq!(unknown["salt"].as_str().unwrap().len(), known["salt"].as_str().unwrap().len());
    assert_eq!((&unknown["m"], &unknown["t"], &unknown["p"]), (&known["m"], &known["t"], &known["p"]));

    // Signing in: one error for a wrong password and for no account.
    let wrong = json!({ "email": "known@example.com", "auth_key": b64(&random::<32>()) });
    let nobody = json!({ "email": "nobody@example.com", "auth_key": b64(&random::<32>()) });
    assert_eq!(s.call("POST", "/v1/login", None, wrong).await, s.call("POST", "/v1/login", None, nobody).await);

    // Resetting: the same answer, no email, and the same error for any code.
    assert_eq!(s.ok("POST", "/v1/reset/start", None, json!({ "email": "nobody@example.com" })).await, json!({}));
    assert_eq!(s.ok("POST", "/v1/reset/start", None, json!({ "email": "known@example.com" })).await, json!({}));
    let code = s.code("known@example.com", "reset code").await;
    assert!(s.mail.sent.lock().unwrap().is_empty(), "nothing is sent to an address without an account");
    let wrong = if code == "00000000" { "00000001" } else { "00000000" };
    let check = |email: &'static str| s.call("POST", "/v1/reset/check", None, json!({ "email": email, "code": wrong }));
    assert_eq!(check("known@example.com").await, check("nobody@example.com").await);
}

#[tokio::test]
async fn sessions_and_devices() {
    let s = server();
    let me = Secrets::new();
    let first = s.account("me@example.com", &me).await;
    let login = json!({ "email": "me@example.com", "auth_key": me.auth_key, "device": "Laptop\n" });
    let second = s.ok("POST", "/v1/login", None, login.clone()).await;
    assert_eq!(second["wrapped_key"], me.wrapped_key);
    assert_eq!(second["recovery_escrow"], me.recovery_escrow);
    let third = s.ok("POST", "/v1/login", None, login).await["token"].as_str().unwrap().to_string();
    let second = second["token"].as_str().unwrap();

    let devices = s.ok("GET", "/v1/devices", Some(second), Value::Null).await;
    let devices = devices["devices"].as_array().unwrap();
    let mut names: Vec<_> = devices.iter().map(|d| (d["name"].as_str().unwrap(), d["current"].as_bool().unwrap())).collect();
    names.sort();
    assert_eq!(names, [("Desktop", false), ("Laptop", false), ("Laptop", true)]);

    // One device signs another out; it cannot reach into another account.
    let desktop = devices.iter().find(|d| d["name"] == "Desktop").unwrap()["id"].as_str().unwrap();
    let other = s.account("other@example.com", &Secrets::new()).await;
    s.fails("DELETE", &format!("/v1/devices/{desktop}"), Some(&other), Value::Null, 404, "not_found").await;
    s.ok("DELETE", &format!("/v1/devices/{desktop}"), Some(second), Value::Null).await;
    s.fails("GET", "/v1/account", Some(&first), Value::Null, 401, "signed_out").await;

    s.ok("POST", "/v1/devices/signout-others", Some(second), Value::Null).await;
    s.fails("GET", "/v1/account", Some(&third), Value::Null, 401, "signed_out").await;
    s.ok("GET", "/v1/account", Some(second), Value::Null).await;

    s.ok("POST", "/v1/logout", Some(second), Value::Null).await;
    s.fails("GET", "/v1/account", Some(second), Value::Null, 401, "signed_out").await;
    s.fails("GET", "/v1/account", None, Value::Null, 401, "signed_out").await;
    s.fails("GET", "/v1/account", Some("made-up"), Value::Null, 401, "signed_out").await;
    s.ok("GET", "/v1/account", Some(&other), Value::Null).await;
}

#[tokio::test]
async fn changing_the_password_signs_other_devices_out() {
    let s = server();
    let (old, new) = (Secrets::new(), Secrets::new());
    let here = s.account("me@example.com", &old).await;
    let login = |secrets: &Secrets| json!({ "email": "me@example.com", "auth_key": secrets.auth_key });
    let there = s.ok("POST", "/v1/login", None, login(&old)).await["token"].as_str().unwrap().to_string();

    let change = |auth_key: &str| json!({ "auth_key": auth_key, "salt": new.salt, "new_auth_key": new.auth_key, "wrapped_key": new.wrapped_key });
    s.fails("POST", "/v1/account/password", Some(&here), change(&new.auth_key), 403, "wrong_password").await;
    s.fails("POST", "/v1/account/verify", Some(&here), json!({ "auth_key": new.auth_key }), 403, "wrong_password").await;
    s.ok("POST", "/v1/account/verify", Some(&here), json!({ "auth_key": old.auth_key })).await;
    s.ok("POST", "/v1/account/password", Some(&here), change(&old.auth_key)).await;
    s.mail("me@example.com", "password was changed").await;

    s.ok("GET", "/v1/account", Some(&here), Value::Null).await;
    s.fails("GET", "/v1/account", Some(&there), Value::Null, 401, "signed_out").await;
    s.fails("POST", "/v1/login", None, login(&old), 401, "wrong_login").await;
    let keys = s.ok("POST", "/v1/login", None, login(&new)).await;
    // The recovery key still opens the same sync key.
    assert_eq!((&keys["salt"], &keys["wrapped_key"], &keys["recovery_wrapped_key"]), (&json!(new.salt), &json!(new.wrapped_key), &json!(old.recovery_wrapped_key)));
    assert_eq!(s.ok("GET", "/v1/account/keys", Some(&here), Value::Null).await["wrapped_key"], new.wrapped_key);
}

#[tokio::test]
async fn deleting_the_account_removes_everything() {
    let s = server();
    let me = Secrets::new();
    let token = s.account("me@example.com", &me).await;
    s.ok("POST", "/v1/sync/bookmarks", Some(&token), json!({ "records": [record("a", 0, b"sealed")] })).await;
    s.fails("POST", "/v1/account/delete", Some(&token), json!({ "auth_key": b64(&random::<32>()) }), 403, "wrong_password").await;
    s.ok("POST", "/v1/account/delete", Some(&token), json!({ "auth_key": me.auth_key })).await;
    s.mail("me@example.com", "was deleted").await;
    s.fails("GET", "/v1/account", Some(&token), Value::Null, 401, "signed_out").await;
    s.fails("POST", "/v1/login", None, json!({ "email": "me@example.com", "auth_key": me.auth_key }), 401, "wrong_login").await;
    for table in ["users", "sessions", "records", "passkeys"] {
        let rows: i64 = s.state.db().query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0, "{table}");
    }
    // The address is free again.
    s.account("me@example.com", &Secrets::new()).await;
}

#[tokio::test]
async fn reset_with_the_recovery_key_keeps_the_data() {
    let s = server();
    let (old, new) = (Secrets::new(), Secrets::new());
    let token = s.account("me@example.com", &old).await;
    s.ok("POST", "/v1/sync/bookmarks", Some(&token), json!({ "records": [record("a", 0, b"sealed")] })).await;
    let epoch = s.ok("GET", "/v1/sync/bookmarks", Some(&token), Value::Null).await["epoch"].clone();

    s.ok("POST", "/v1/reset/start", None, json!({ "email": "me@example.com" })).await;
    let code = s.code("me@example.com", "reset code").await;
    let checked = s.ok("POST", "/v1/reset/check", None, json!({ "email": "me@example.com", "code": code })).await;
    assert_eq!(checked["recovery_wrapped_key"], old.recovery_wrapped_key);
    // The code is used up by the check.
    s.fails("POST", "/v1/reset/check", None, json!({ "email": "me@example.com", "code": code }), 400, "wrong_code").await;
    let finish = |proof: &[u8]| {
        json!({
            "reset_token": checked["reset_token"], "salt": new.salt, "auth_key": new.auth_key,
            "wrapped_key": new.wrapped_key, "recovery_auth": b64(proof), "device": "Laptop",
        })
    };
    let session = s.ok("POST", "/v1/reset/finish", None, finish(&old.recovery_auth)).await;
    assert!(s.mail("me@example.com", "was reset").await.contains("data was kept"));
    // The token works once.
    s.fails("POST", "/v1/reset/finish", None, finish(&old.recovery_auth), 400, "reset_expired").await;

    s.fails("GET", "/v1/account", Some(&token), Value::Null, 401, "signed_out").await;
    let token = session["token"].as_str().unwrap();
    let records = s.ok("GET", "/v1/sync/bookmarks", Some(token), Value::Null).await;
    assert_eq!(records["records"].as_array().unwrap().len(), 1);
    assert_eq!(records["epoch"], epoch);
    assert_eq!((&session["wrapped_key"], &session["recovery_wrapped_key"]), (&json!(new.wrapped_key), &json!(old.recovery_wrapped_key)));
    s.fails("POST", "/v1/login", None, json!({ "email": "me@example.com", "auth_key": old.auth_key }), 401, "wrong_login").await;
    s.ok("POST", "/v1/login", None, json!({ "email": "me@example.com", "auth_key": new.auth_key })).await;
}

#[tokio::test]
async fn reset_without_the_recovery_key_erases_the_data() {
    let s = server();
    let (old, new) = (Secrets::new(), Secrets::new());
    let token = s.account("me@example.com", &old).await;
    s.ok("POST", "/v1/sync/logins", Some(&token), json!({ "records": [record("a", 0, b"sealed")] })).await;
    let epoch = s.ok("GET", "/v1/sync/logins", Some(&token), Value::Null).await["epoch"].clone();
    let reset_token = || async {
        s.ok("POST", "/v1/reset/start", None, json!({ "email": "me@example.com" })).await;
        let code = s.code("me@example.com", "reset code").await;
        s.ok("POST", "/v1/reset/check", None, json!({ "email": "me@example.com", "code": code })).await["reset_token"].clone()
    };

    // A made-up proof of the recovery key gets nowhere, and uses the token up.
    let guess = json!({
        "reset_token": reset_token().await, "salt": new.salt, "auth_key": new.auth_key, "wrapped_key": new.wrapped_key,
        "recovery_auth": b64(&random::<32>()),
    });
    s.fails("POST", "/v1/reset/finish", None, guess.clone(), 403, "wrong_recovery_key").await;
    s.fails("POST", "/v1/reset/finish", None, guess, 400, "reset_expired").await;
    s.ok("GET", "/v1/account", Some(&token), Value::Null).await;

    // A token that waited too long.
    let mut fresh = new.signup();
    fresh["reset_token"] = reset_token().await;
    s.pass(15 * MINUTE + 1);
    s.fails("POST", "/v1/reset/finish", None, fresh.clone(), 400, "reset_expired").await;
    // Both proofs at once, or neither, is not a request.
    fresh["reset_token"] = reset_token().await;
    let mut both = fresh.clone();
    both["recovery_auth"] = b64(&old.recovery_auth).into();
    s.fails("POST", "/v1/reset/finish", None, both, 400, "bad_key").await;

    let session = s.ok("POST", "/v1/reset/finish", None, fresh).await;
    assert!(s.mail("me@example.com", "was reset").await.contains("erased"));
    s.fails("GET", "/v1/account", Some(&token), Value::Null, 401, "signed_out").await;
    let token = session["token"].as_str().unwrap();
    let records = s.ok("GET", "/v1/sync/logins", Some(token), Value::Null).await;
    assert_eq!(records["records"].as_array().unwrap().len(), 0);
    assert_ne!(records["epoch"], epoch, "devices must learn that the records are gone");
    // The old recovery key opens nothing any more.
    assert_eq!(session["recovery_wrapped_key"], new.recovery_wrapped_key);
    assert_eq!(session["recovery_escrow"], new.recovery_escrow);
    let rows: i64 = s.state.db().query_row("SELECT count(*) FROM records", [], |r| r.get(0)).unwrap();
    assert_eq!(rows, 0);
}

#[tokio::test]
async fn attempts_are_limited() {
    let s = server();
    let me = Secrets::new();
    s.account("me@example.com", &me).await;
    let wrong = || json!({ "email": "me@example.com", "auth_key": b64(&random::<32>()) });
    for _ in 0..10 {
        s.fails("POST", "/v1/login", None, wrong(), 401, "wrong_login").await;
    }
    let mut retry = 0;
    let right = json!({ "email": "me@example.com", "auth_key": me.auth_key });
    let (status, answer) = s.call_from("POST", "/v1/login", None, right.clone(), Some(&mut retry)).await;
    assert_eq!((status.as_u16(), answer["error"].as_str()), (429, Some("too_many")));
    assert!((1..=600).contains(&retry), "Retry-After: {retry}");
    s.pass(10 * MINUTE);
    s.ok("POST", "/v1/login", None, right).await;

    // Codes: five emails an hour to one address.
    for _ in 0..4 {
        s.ok("POST", "/v1/reset/start", None, json!({ "email": "me@example.com" })).await;
    }
    s.fails("POST", "/v1/reset/start", None, json!({ "email": "me@example.com" }), 429, "too_many").await;
    // And guesses at a code: five while a code would last, whoever the address belongs to.
    s.pass(60 * MINUTE);
    for _ in 0..5 {
        s.fails("POST", "/v1/reset/check", None, json!({ "email": "x@example.com", "code": "12345678" }), 400, "wrong_code").await;
    }
    s.fails("POST", "/v1/reset/check", None, json!({ "email": "x@example.com", "code": "12345678" }), 429, "too_many").await;
}

#[tokio::test]
async fn limits_are_per_caller_behind_a_proxy() {
    let s = server();
    let ask = |ip: &'static str, n: usize| {
        s.from.set(Some(ip));
        let s = &s;
        async move { s.call("POST", "/v1/prelogin", None, json!({ "email": format!("someone{n}@example.com") })).await.0.as_u16() }
    };
    for n in 0..60 {
        assert_eq!(ask("203.0.113.1", n).await, 200);
    }
    assert_eq!(ask("203.0.113.1", 60).await, 429);
    assert_eq!(ask("203.0.113.2", 61).await, 200);
    // Whoever has one IPv6 address has its whole network: all of it is one caller.
    for n in 0..60 {
        assert_eq!(ask(if n % 2 == 0 { "2001:db8:1:2::1" } else { "2001:db8:1:2:ffff:ffff:ffff:ffff" }, n).await, 200);
    }
    assert_eq!(ask("2001:db8:1:2:abcd::7", 60).await, 429);
    assert_eq!(ask("2001:db8:1:3::1", 61).await, 200);
    // The same address written another way, or as IPv4 inside IPv6, is the same caller.
    assert_eq!(ask("2001:0DB8:0001:0002:0:0:0:9", 62).await, 429);
    assert_eq!(ask("::ffff:203.0.113.1", 63).await, 429);
    // Something that is no address gets no limits of its own: all of it counts as one.
    for n in 0..60 {
        assert_eq!(ask(["made-up-1", "made-up-2", "", "1.2.3.4, 5.6.7.8"][n % 4], n).await, 200);
    }
    assert_eq!(ask("made-up-3", 60).await, 429);
}

/// The first finding of the security review: a hundred wrong sign-ins at once all got through
/// the limit, each hashing at the same time, which took the server's memory.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn sign_ins_at_once_are_counted_first_and_hashed_a_few_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let db = r3dsync::db::open(&dir.path().join("r3dsync.db")).unwrap();
    let state = State::new(db, Arc::new(Capture::default()), Config::default()).unwrap();
    let ask = |state: Arc<State>, email: String| async move {
        let body = Body::from(json!({ "email": email, "auth_key": b64(&random::<32>()) }).to_string());
        let request = Request::builder().method("POST").uri("/v1/login").header("content-type", "application/json").body(body).unwrap();
        app(state).oneshot(request).await.unwrap().status().as_u16()
    };
    let count = |answers: &[u16], status: u16| answers.iter().filter(|a| **a == status).count();
    // One address, a hundred tries together: ten are looked at, the rest are refused unhashed.
    let tries: Vec<_> = (0..100).map(|_| tokio::spawn(ask(state.clone(), "me@example.com".into()))).collect();
    let mut answers = Vec::new();
    for answer in tries {
        answers.push(answer.await.unwrap());
    }
    // The server answers a few requests at once and tells the others it is busy.
    assert_eq!(count(&answers, 401) + count(&answers, 429) + count(&answers, 503), 100, "{answers:?}");
    assert!(count(&answers, 401) <= 10, "{} tries were looked at", count(&answers, 401));
    assert!(state.hashes_peak.load(Ordering::SeqCst) <= r3dsync::HASHES_AT_ONCE);
    assert!(state.hashes_peak.load(Ordering::SeqCst) >= 1);
    // And again, slowly: the caller is out of tries for any address.
    let mut later = Vec::new();
    for n in 0..40 {
        later.push(ask(state.clone(), format!("other{n}@example.com")).await);
    }
    assert!(count(&answers, 401) + count(&later, 401) <= 20, "{later:?}");
    assert_eq!(later.last(), Some(&429));
    assert!(state.hashes_peak.load(Ordering::SeqCst) <= r3dsync::HASHES_AT_ONCE);
}

#[tokio::test]
async fn nobody_can_lock_someone_else_out() {
    let s = server();
    let me = Secrets::new();
    s.account("me@example.com", &me).await;
    // Someone else guesses at the password until they are stopped.
    s.from.set(Some("198.51.100.1"));
    for _ in 0..10 {
        s.fails("POST", "/v1/login", None, json!({ "email": "me@example.com", "auth_key": b64(&random::<32>()) }), 401, "wrong_login").await;
    }
    let right = json!({ "email": "me@example.com", "auth_key": me.auth_key });
    s.fails("POST", "/v1/login", None, right.clone(), 429, "too_many").await;
    // The owner still gets in from where they are, and a right password does not use up tries.
    s.from.set(Some("203.0.113.50"));
    for _ in 0..30 {
        s.ok("POST", "/v1/login", None, right.clone()).await;
    }

    // The same with codes: someone else's wrong guesses and requests leave the owner's code good.
    s.ok("POST", "/v1/reset/start", None, json!({ "email": "me@example.com" })).await;
    let code = s.code("me@example.com", "reset code").await;
    let wrong = if code == "00000000" { "00000001" } else { "00000000" };
    s.from.set(Some("198.51.100.1"));
    for _ in 0..5 {
        s.fails("POST", "/v1/reset/check", None, json!({ "email": "me@example.com", "code": wrong }), 400, "wrong_code").await;
    }
    s.fails("POST", "/v1/reset/check", None, json!({ "email": "me@example.com", "code": wrong }), 429, "too_many").await;
    for _ in 0..3 {
        s.ok("POST", "/v1/reset/start", None, json!({ "email": "me@example.com" })).await;
    }
    s.from.set(Some("203.0.113.50"));
    s.ok("POST", "/v1/reset/check", None, json!({ "email": "me@example.com", "code": code })).await;
}

#[tokio::test]
async fn the_server_as_a_whole_has_limits() {
    // Emails: so many a day in all, whoever asks and whatever for.
    let s = server_with(Config { mail_per_day: 3, ..Config::default() });
    for (n, ip) in ["203.0.113.1", "203.0.113.2", "203.0.113.3"].into_iter().enumerate() {
        s.from.set(Some(ip));
        s.ok("POST", "/v1/signup/start", None, json!({ "email": format!("new{n}@example.com") })).await;
    }
    s.from.set(Some("203.0.113.4"));
    s.fails("POST", "/v1/signup/start", None, json!({ "email": "new4@example.com" }), 503, "email_busy").await;
    s.fails("POST", "/v1/reset/start", None, json!({ "email": "new0@example.com" }), 503, "email_busy").await;
    // The count is in the database: a restart does not hand out another day's worth.
    let counted: i64 = s.state.db().query_row("SELECT value FROM meta WHERE key LIKE 'mail %'", [], |r| r.get(0)).unwrap();
    assert!(counted >= 4);
    let s = server_with(Config { mail_per_hour: 2, ..Config::default() });
    for n in 0..2 {
        s.ok("POST", "/v1/signup/start", None, json!({ "email": format!("new{n}@example.com") })).await;
    }
    s.fails("POST", "/v1/signup/start", None, json!({ "email": "new2@example.com" }), 429, "too_many").await;

    // New accounts: so many a day.
    let s = server_with(Config { accounts_per_day: 1, ..Config::default() });
    let token = s.account("first@example.com", &Secrets::new()).await;
    s.ok("POST", "/v1/signup/start", None, json!({ "email": "second@example.com" })).await;
    let mut body = Secrets::new().signup();
    body["email"] = "second@example.com".into();
    body["code"] = s.code("second@example.com", "R3D code").await.into();
    s.fails("POST", "/v1/signup/finish", None, body.clone(), 429, "too_many").await;
    s.pass(24 * 60 * MINUTE);
    s.ok("POST", "/v1/signup/start", None, json!({ "email": "second@example.com" })).await;
    body["code"] = s.code("second@example.com", "R3D code").await.into();
    s.ok("POST", "/v1/signup/finish", None, body).await;
    s.ok("POST", "/v1/sync/bookmarks", Some(&token), json!({ "records": [record("a", 0, b"sealed")] })).await;

    // The database: once it is as large as it may get, nothing more is stored or signed up.
    let s = server_with(Config { max_database: 1, ..Config::default() });
    s.ok("POST", "/v1/signup/start", None, json!({ "email": "full@example.com" })).await;
    let mut body = Secrets::new().signup();
    body["email"] = "full@example.com".into();
    body["code"] = s.code("full@example.com", "R3D code").await.into();
    s.fails("POST", "/v1/signup/finish", None, body, 507, "server_full").await;
}

#[tokio::test]
async fn a_stolen_session_does_not_last() {
    let s = server();
    let (me, new) = (Secrets::new(), Secrets::new());
    let token = s.account("me@example.com", &me).await;
    let login = json!({ "email": "me@example.com", "auth_key": me.auth_key });

    // A session not used for 90 days is over, and so is any session after a year.
    let idle = s.ok("POST", "/v1/login", None, login.clone()).await["token"].as_str().unwrap().to_string();
    s.pass(89 * 24 * 60 * MINUTE);
    s.ok("GET", "/v1/account", Some(&token), Value::Null).await;
    s.pass(2 * 24 * 60 * MINUTE);
    s.ok("GET", "/v1/account", Some(&token), Value::Null).await;
    s.fails("GET", "/v1/account", Some(&idle), Value::Null, 401, "signed_out").await;
    for _ in 0..4 {
        s.pass(80 * 24 * 60 * MINUTE);
        let _ = s.call("GET", "/v1/account", Some(&token), Value::Null).await;
    }
    s.fails("GET", "/v1/account", Some(&token), Value::Null, 401, "signed_out").await;
    // Those that nobody came back for are swept away.
    let left = s.ok("POST", "/v1/login", None, login.clone()).await["token"].as_str().unwrap().to_string();
    let fresh = |s: &Server| s.state.db().query_row("SELECT count(*) FROM sessions", [], |r| r.get::<_, i64>(0)).unwrap();
    s.pass(91 * 24 * 60 * MINUTE);
    assert_eq!(fresh(&s), 1);
    sweep(&s);
    assert_eq!(fresh(&s), 0);
    s.fails("GET", "/v1/account", Some(&left), Value::Null, 401, "signed_out").await;

    // A reset that was under way ends when the password is changed from a signed-in device.
    let token = s.ok("POST", "/v1/login", None, login).await["token"].as_str().unwrap().to_string();
    s.ok("POST", "/v1/reset/start", None, json!({ "email": "me@example.com" })).await;
    let code = s.code("me@example.com", "reset code").await;
    let reset = s.ok("POST", "/v1/reset/check", None, json!({ "email": "me@example.com", "code": code })).await;
    let change = json!({ "auth_key": me.auth_key, "salt": new.salt, "new_auth_key": new.auth_key, "wrapped_key": new.wrapped_key });
    s.ok("POST", "/v1/account/password", Some(&token), change).await;
    let finish = json!({
        "reset_token": reset["reset_token"], "salt": me.salt, "auth_key": me.auth_key, "wrapped_key": me.wrapped_key,
        "recovery_auth": b64(&me.recovery_auth),
    });
    s.fails("POST", "/v1/reset/finish", None, finish, 400, "reset_expired").await;
    s.ok("POST", "/v1/login", None, json!({ "email": "me@example.com", "auth_key": new.auth_key })).await;
}

#[tokio::test]
async fn answers_and_uploads_stay_small() {
    let s = server();
    let token = s.account("me@example.com", &Secrets::new()).await;
    // 30 records of 200 KiB are 6 MiB: more than one answer holds.
    let chunk = vec![7u8; 200 << 10];
    for batch in 0..5 {
        let records: Vec<Value> = (0..6).map(|n| record(&format!("r{}", batch * 6 + n), 0, &chunk)).collect();
        s.ok("POST", "/v1/sync/tabs", Some(&token), json!({ "records": records })).await;
    }
    let (mut since, mut got, mut pages) = (0, 0, 0);
    loop {
        let page = s.ok("GET", &format!("/v1/sync/tabs?since={since}"), Some(&token), Value::Null).await;
        let records = page["records"].as_array().unwrap();
        assert!(!records.is_empty() && records.len() * chunk.len() <= (4 << 20) + chunk.len(), "{} records in one answer", records.len());
        got += records.len();
        pages += 1;
        since = records.last().unwrap()["modified"].as_i64().unwrap();
        if page["more"] == false {
            break;
        }
    }
    assert_eq!((got, pages), (30, 2));
    assert_eq!(s.ok("GET", "/v1/account", Some(&token), Value::Null).await["records"], 30);

    // An upload holds 500 records at most.
    let many: Vec<Value> = (0..501).map(|n| record(&format!("m{n}"), 0, b"x")).collect();
    s.fails("POST", "/v1/sync/bookmarks", Some(&token), json!({ "records": many[..501] }), 400, "too_many_records").await;
    s.ok("POST", "/v1/sync/bookmarks", Some(&token), json!({ "records": many[..500] })).await;
    let usage = s.ok("GET", "/v1/account", Some(&token), Value::Null).await;
    assert_eq!(usage["records"], 530);
    // What the account holds is counted as it is written, and the count is right.
    let (bytes, records): (i64, i64) =
        s.state.db().query_row("SELECT sum(length(payload) + length(id)), count(*) FROM records", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!((usage["usage"].as_i64(), usage["records"].as_i64()), (Some(bytes), Some(records)));

    // A lifetime so long that adding it to the clock would overflow is cut down, not refused.
    let forever = json!([{ "id": "forever", "payload": b64(b"x"), "ttl": i64::MAX }, { "id": "soon", "payload": b64(b"x"), "ttl": 60 }]);
    s.ok("POST", "/v1/sync/history", Some(&token), json!({ "records": forever })).await;
    s.pass(5 * 365 * 24 * 60 * MINUTE);
    sweep(&s);
    let left: Vec<String> = s.state.db().prepare("SELECT id FROM records WHERE collection='history'").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    assert_eq!(left, ["forever"]);
    let counted: i64 = s.state.db().query_row("SELECT records FROM users", [], |r| r.get(0)).unwrap();
    assert_eq!(counted, 531, "what was swept away is no longer counted");
}

#[tokio::test]
async fn records_are_ordered_and_guarded() {
    let s = server();
    let me = Secrets::new();
    let token = s.account("me@example.com", &me).await;
    let other = s.account("other@example.com", &Secrets::new()).await;
    let post = |token: &str, records: Value| {
        let token = token.to_string();
        let s = &s;
        async move { s.ok("POST", "/v1/sync/bookmarks", Some(&token), json!({ "records": records })).await }
    };
    let get = |since: i64, limit: i64| {
        let token = token.clone();
        let s = &s;
        async move { s.ok("GET", &format!("/v1/sync/bookmarks?since={since}&limit={limit}"), Some(&token), Value::Null).await }
    };

    let first = post(&token, json!([record("a", 0, b"one"), record("b", 0, b"two"), record("c", 0, b"three")])).await;
    assert_eq!(first["conflicts"], json!([]));
    let all = get(0, 1000).await;
    let records = all["records"].as_array().unwrap();
    let modified: Vec<i64> = records.iter().map(|r| r["modified"].as_i64().unwrap()).collect();
    assert!(modified.windows(2).all(|w| w[0] < w[1]), "each record has a time of its own: {modified:?}");
    assert_eq!(json!({ "a": modified[0], "b": modified[1], "c": modified[2] }), first["stored"]);
    assert_eq!(records[1]["payload"], b64(b"two"));

    // Pages do not skip or repeat.
    let page = get(0, 2).await;
    assert_eq!((page["records"].as_array().unwrap().len(), page["more"].as_bool()), (2, Some(true)));
    let rest = get(modified[1], 2).await;
    assert_eq!((rest["records"][0]["id"].as_str(), rest["more"].as_bool()), (Some("c"), Some(false)));
    assert_eq!(get(modified[2], 1000).await["records"], json!([]));

    // Writing over a version one has not seen is refused, record by record.
    let second = post(&token, json!([record("a", 0, b"stale"), record("b", modified[1], b"two again"), record("d", 5, b"new?")])).await;
    assert_eq!(second["conflicts"], json!(["a", "d"]));
    assert_eq!(second["stored"].as_object().unwrap().keys().collect::<Vec<_>>(), ["b"]);
    let changed = get(modified[2], 1000).await;
    assert_eq!(changed["records"].as_array().unwrap().len(), 1);
    assert_eq!((changed["records"][0]["id"].as_str(), &changed["records"][0]["payload"]), (Some("b"), &json!(b64(b"two again"))));

    // A deletion stays as a tombstone.
    let newest = changed["records"][0]["modified"].as_i64().unwrap();
    post(&token, json!([{ "id": "b", "base": newest, "deleted": true, "payload": b64(b"gone") }])).await;
    let after = get(newest, 1000).await;
    assert_eq!((after["records"][0]["id"].as_str(), after["records"][0]["deleted"].as_bool()), (Some("b"), Some(true)));

    // Accounts and collections are apart.
    assert_eq!(s.ok("GET", "/v1/sync/bookmarks", Some(&other), Value::Null).await["records"], json!([]));
    assert_eq!(s.ok("GET", "/v1/sync/history", Some(&token), Value::Null).await["records"], json!([]));
    s.ok("POST", "/v1/sync/bookmarks", Some(&other), json!({ "records": [record("a", 0, b"theirs")] })).await;
    assert_eq!(get(0, 1000).await["records"][0]["payload"], b64(b"one"));

    // Wiping tells the devices by a new epoch.
    let epoch = all["epoch"].clone();
    // Only with the password: a session that leaked is not enough to erase everything.
    s.fails("DELETE", "/v1/sync", Some(&token), json!({ "auth_key": b64(&random::<32>()) }), 403, "wrong_password").await;
    assert_eq!(get(0, 1000).await["epoch"], epoch);
    s.ok("DELETE", "/v1/sync", Some(&token), json!({ "auth_key": me.auth_key })).await;
    assert_eq!(s.ok("GET", "/v1/account", Some(&token), Value::Null).await["records"], 0);
    let wiped = get(0, 1000).await;
    assert_eq!(wiped["records"], json!([]));
    assert_ne!(wiped["epoch"], epoch);
    assert_eq!(s.ok("GET", "/v1/sync/bookmarks", Some(&other), Value::Null).await["records"].as_array().unwrap().len(), 1);

    s.fails("GET", "/v1/sync/Bookmarks", Some(&token), Value::Null, 400, "bad_collection").await;
    s.fails("POST", "/v1/sync/bookmarks", Some(&token), json!({ "records": [record("a/b", 0, b"x")] }), 400, "bad_record").await;
    s.fails("GET", "/v1/sync/bookmarks", None, Value::Null, 401, "signed_out").await;
}

#[tokio::test]
async fn records_expire() {
    let s = server();
    let token = s.account("me@example.com", &Secrets::new()).await;
    let records = json!([{ "id": "old", "payload": b64(b"x"), "ttl": 60 }, { "id": "kept", "payload": b64(b"y") }]);
    s.ok("POST", "/v1/sync/history", Some(&token), json!({ "records": records })).await;
    assert_eq!(s.ok("GET", "/v1/sync/history", Some(&token), Value::Null).await["records"].as_array().unwrap().len(), 2);
    s.pass(MINUTE + 1);
    let left = s.ok("GET", "/v1/sync/history", Some(&token), Value::Null).await;
    assert_eq!(left["records"].as_array().unwrap().len(), 1);
    assert_eq!(left["records"][0]["id"], "kept");
    // It can be written again as new, before it is swept away and after.
    s.ok("POST", "/v1/sync/history", Some(&token), json!({ "records": [record("old", 0, b"again")] })).await;
    assert_eq!(s.ok("GET", "/v1/account", Some(&token), Value::Null).await["records"], 2, "written over, not added");
    sweep(&s);
    assert_eq!(s.ok("GET", "/v1/account", Some(&token), Value::Null).await["records"], 2);
}

#[tokio::test]
async fn sizes_are_limited() {
    let s = server();
    let token = s.account("me@example.com", &Secrets::new()).await;
    let large = vec![7u8; (256 << 10) + 1];
    s.fails("POST", "/v1/sync/tabs", Some(&token), json!({ "records": [record("a", 0, &large)] }), 413, "record_too_large").await;
    // A request larger than 2 MiB is not read at all.
    let chunk = vec![7u8; 200 << 10];
    let many: Vec<Value> = (0..9).map(|n| record(&format!("r{n}"), 0, &chunk)).collect();
    let (status, _) = s.call("POST", "/v1/sync/tabs", Some(&token), json!({ "records": many })).await;
    assert_eq!(status.as_u16(), 413);

    // An account holds 50 MB. The request that would cross it is refused whole.
    let mut stored = 0;
    let mut n = 0;
    loop {
        let batch: Vec<Value> = (0..6).map(|i| record(&format!("r{}", n * 6 + i), 0, &chunk)).collect();
        let (status, answer) = s.call("POST", "/v1/sync/tabs", Some(&token), json!({ "records": batch })).await;
        if status.as_u16() == 507 {
            assert_eq!(answer["error"], "account_full");
            break;
        }
        assert_eq!(status.as_u16(), 200, "{answer}");
        stored += 6 * chunk.len();
        n += 1;
        assert!(stored <= 50 << 20, "the limit was passed");
    }
    assert!(stored > (50 << 20) - 6 * chunk.len() - 1024);
    let usage = s.ok("GET", "/v1/account", Some(&token), Value::Null).await;
    assert_eq!(usage["records"], n * 6);
    // Replacing a record with a smaller one still works when full.
    let base = s.ok("GET", "/v1/sync/tabs?limit=1", Some(&token), Value::Null).await["records"][0]["modified"].as_i64().unwrap();
    s.ok("POST", "/v1/sync/tabs", Some(&token), json!({ "records": [record("r0", base, b"small")] })).await;
}

#[tokio::test]
async fn secrets_are_not_stored_as_they_are() {
    let s = server();
    let me = Secrets::new();
    s.ok("POST", "/v1/signup/start", None, json!({ "email": "me@example.com" })).await;
    let code = s.code("me@example.com", "R3D code").await;
    let stored: Vec<u8> = s.state.db().query_row("SELECT hash FROM pending_codes", [], |r| r.get(0)).unwrap();
    assert_ne!(stored, code.as_bytes());
    let mut body = me.signup();
    body["email"] = "me@example.com".into();
    body["code"] = code.into();
    let token = s.ok("POST", "/v1/signup/finish", None, body).await["token"].as_str().unwrap().to_string();
    s.ok("POST", "/v1/reset/start", None, json!({ "email": "me@example.com" })).await;
    let code = s.code("me@example.com", "reset code").await;
    let reset = s.ok("POST", "/v1/reset/check", None, json!({ "email": "me@example.com", "code": code })).await;
    let reset = reset["reset_token"].as_str().unwrap();

    // Neither the token, the reset token nor authKey is anywhere in the database's files.
    s.state.db().execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
    let mut files = Vec::new();
    for entry in std::fs::read_dir(s.dir.path()).unwrap() {
        files.extend(std::fs::read(entry.unwrap().path()).unwrap());
    }
    let holds = |needle: &[u8]| files.windows(needle.len()).any(|w| w == needle);
    assert!(holds(b"me@example.com"), "the test reads the right files");
    let raw = |text: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(text).unwrap();
    assert!(!holds(token.as_bytes()) && !holds(&raw(&token)));
    assert!(!holds(reset.as_bytes()) && !holds(&raw(reset)));
    assert!(!holds(me.auth_key.as_bytes()) && !holds(&raw(&me.auth_key)));
    // What the server is meant to keep is there: the wrapped key.
    assert!(holds(&raw(&me.wrapped_key)));
}

#[tokio::test]
async fn without_email_set_up_it_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let db = r3dsync::db::open(&dir.path().join("r3dsync.db")).unwrap();
    let s = Server { state: State::new(db, Arc::new(NoMail), Config::default()).unwrap(), mail: Arc::default(), dir, from: Default::default() };
    assert_eq!(s.ok("GET", "/health", None, Value::Null).await, json!({ "ok": true, "email": false }));
    s.fails("POST", "/v1/signup/start", None, json!({ "email": "me@example.com" }), 503, "email_not_set_up").await;
    s.fails("POST", "/v1/reset/start", None, json!({ "email": "me@example.com" }), 503, "email_not_set_up").await;
    s.fails("GET", "/nowhere", None, Value::Null, 404, "not_found").await;
    let with_mail = server();
    assert_eq!(with_mail.ok("GET", "/health", None, Value::Null).await["email"], true);
    // Asked through the proxy, it says only that it runs.
    with_mail.from.set(Some("203.0.113.5"));
    assert_eq!(with_mail.ok("GET", "/health", None, Value::Null).await, json!({ "ok": true }));

    // The SMTP password is looked for each time, so it can be put there later.
    let file = s.dir.path().join("smtp-password");
    let smtp = r3dsync::mail::Smtp {
        host: "smtp.example.com".into(),
        port: 465,
        user: "sender@example.com".into(),
        from: "R3D <sender@example.com>".into(),
        password_file: file.clone(),
    };
    assert!(smtp.sender_is_valid());
    assert!(!r3dsync::mail::Smtp { from: "R3D <nowhere>".into(), host: String::new(), port: 0, user: String::new(), password_file: file.clone() }.sender_is_valid());
    assert!(!smtp.ready());
    std::fs::write(&file, "\n").unwrap();
    assert!(!smtp.ready());
    std::fs::write(&file, "secret\n").unwrap();
    assert!(smtp.ready());
}

/// Talks to a real mail server, with a login that cannot be right: it must get as far as being
/// refused. `R3DSYNC_TEST_SMTP_HOST=smtp.example.com cargo test -- --ignored smtp`
#[tokio::test]
#[ignore]
async fn smtp_reaches_the_mail_server() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("smtp-password");
    std::fs::write(&file, "not-a-password").unwrap();
    let smtp = r3dsync::mail::Smtp {
        host: std::env::var("R3DSYNC_TEST_SMTP_HOST").expect("R3DSYNC_TEST_SMTP_HOST names the server"),
        port: 465,
        user: "nobody@example.com".into(),
        from: "R3D <nobody@example.com>".into(),
        password_file: file,
    };
    let refused = smtp.send("someone@example.com", "Test", "Test").await.unwrap_err();
    assert!(!refused.contains("someone@example.com"), "the recipient is in the error: {refused}");
    let refused = refused.to_lowercase();
    assert!(refused.contains("auth") || refused.contains("535") || refused.contains("credentials"), "not refused at the login: {refused}");
}

#[tokio::test]
async fn backups_can_be_opened_and_a_new_epoch_resends() {
    let s = server();
    let token = s.account("me@example.com", &Secrets::new()).await;
    s.ok("POST", "/v1/sync/bookmarks", Some(&token), json!({ "records": [record("a", 0, b"sealed")] })).await;
    let copy = s.dir.path().join("copy.db");
    r3dsync::db::backup(&s.state.db(), &copy).unwrap();
    r3dsync::db::backup(&s.state.db(), &copy).unwrap();
    use std::os::unix::fs::PermissionsExt;
    for file in [&copy, &s.dir.path().join("r3dsync.db")] {
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600, "{}", file.display());
    }
    let restored = r3dsync::db::open(&copy).unwrap();
    let rows: i64 = restored.query_row("SELECT count(*) FROM records", [], |r| r.get(0)).unwrap();
    assert_eq!(rows, 1);
    let epoch = s.ok("GET", "/v1/sync/bookmarks", Some(&token), Value::Null).await["epoch"].clone();
    r3dsync::db::new_epochs(&s.state.db()).unwrap();
    assert_ne!(s.ok("GET", "/v1/sync/bookmarks", Some(&token), Value::Null).await["epoch"], epoch);
}

// ---- Passkeys, with an authenticator made of a P-256 key ----

mod passkey {
    use super::*;
    use p256::ecdsa::{Signature, SigningKey, signature::Signer};
    use sha2::{Digest, Sha256};

    pub struct Authenticator {
        key: SigningKey,
        pub id: Vec<u8>,
        user: Vec<u8>,
    }

    fn un64(value: &Value) -> Vec<u8> {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(value.as_str().unwrap()).unwrap()
    }

    fn cbor_bytes(bytes: &[u8]) -> Vec<u8> {
        let mut out = match bytes.len() {
            n @ 0..24 => vec![0x40 | n as u8],
            n @ 24..256 => vec![0x58, n as u8],
            n => vec![0x59, (n >> 8) as u8, n as u8],
        };
        out.extend(bytes);
        out
    }

    fn cbor_text(text: &str) -> Vec<u8> {
        let mut out = vec![0x60 | text.len() as u8];
        out.extend(text.as_bytes());
        out
    }

    const ORIGIN: &str = "https://sync.r3dwolfie.com";

    fn client_data(kind: &str, challenge: &Value, origin: &str) -> Vec<u8> {
        json!({ "type": kind, "challenge": challenge, "origin": origin, "crossOrigin": false }).to_string().into_bytes()
    }

    impl Authenticator {
        pub fn new() -> Self {
            Self { key: SigningKey::from_slice(&random::<32>()).unwrap(), id: random::<16>().to_vec(), user: Vec::new() }
        }

        fn auth_data(&self, attested: bool) -> Vec<u8> {
            let mut data = Sha256::digest(b"sync.r3dwolfie.com").to_vec();
            // User present and verified, plus "attested credential data follows" when registering.
            data.push(if attested { 0x45 } else { 0x05 });
            data.extend([0, 0, 0, 0]);
            if attested {
                data.extend([0; 16]);
                data.extend((self.id.len() as u16).to_be_bytes());
                data.extend(&self.id);
                let point = self.key.verifying_key().to_sec1_point(false);
                // The public key as COSE: EC2, ES256, P-256, x, y.
                data.extend([0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21]);
                data.extend(cbor_bytes(point.x().unwrap()));
                data.push(0x22);
                data.extend(cbor_bytes(point.y().unwrap()));
            }
            data
        }

        /// What `navigator.credentials.create()` would answer, as JSON.
        pub fn register(&mut self, options: &Value) -> Value {
            let options = &options["publicKey"];
            assert_eq!(options["rp"]["id"], "sync.r3dwolfie.com");
            assert!(options["pubKeyCredParams"].as_array().unwrap().iter().any(|p| p["alg"] == -7), "ES256 is accepted");
            self.user = un64(&options["user"]["id"]);
            let mut attestation = vec![0xa3];
            attestation.extend(cbor_text("fmt"));
            attestation.extend(cbor_text("none"));
            attestation.extend(cbor_text("attStmt"));
            attestation.push(0xa0);
            attestation.extend(cbor_text("authData"));
            attestation.extend(cbor_bytes(&self.auth_data(true)));
            json!({
                "id": b64(&self.id), "rawId": b64(&self.id), "type": "public-key",
                "response": {
                    "clientDataJSON": b64(&client_data("webauthn.create", &options["challenge"], ORIGIN)),
                    "attestationObject": b64(&attestation),
                },
                "clientExtensionResults": {},
            })
        }

        /// What `navigator.credentials.get()` would answer.
        pub fn sign_in(&self, options: &Value, origin: &str) -> Value {
            let options = &options["publicKey"];
            assert_eq!(options["allowCredentials"], json!([]), "the passkey is found by the browser, not named by the server");
            assert!(options.get("mediation").is_none());
            let (auth_data, client_data) = (self.auth_data(false), client_data("webauthn.get", &options["challenge"], origin));
            let signed = [&auth_data[..], &Sha256::digest(&client_data)].concat();
            let signature: Signature = self.key.sign(&signed);
            json!({
                "id": b64(&self.id), "rawId": b64(&self.id), "type": "public-key",
                "response": {
                    "clientDataJSON": b64(&client_data),
                    "authenticatorData": b64(&auth_data),
                    "signature": b64(signature.to_der().as_bytes()),
                    "userHandle": b64(&self.user),
                },
                "clientExtensionResults": {},
            })
        }
    }

    #[tokio::test]
    async fn a_passkey_signs_in_to_the_account() {
        let s = server();
        let me = Secrets::new();
        let token = s.account("me@example.com", &me).await;
        s.fails("POST", "/v1/passkeys/register/start", None, Value::Null, 401, "signed_out").await;

        let mut key = Authenticator::new();
        // Adding one takes the password again, not just a session.
        let password = json!({ "auth_key": me.auth_key });
        s.fails("POST", "/v1/passkeys/register/start", Some(&token), json!({ "auth_key": b64(&random::<32>()) }), 403, "wrong_password").await;
        // A session has one registration under way: a second start gives the first up.
        let given_up = s.ok("POST", "/v1/passkeys/register/start", Some(&token), password.clone()).await;
        let start = s.ok("POST", "/v1/passkeys/register/start", Some(&token), password.clone()).await;
        let stale = json!({ "id": given_up["id"], "credential": Authenticator::new().register(&given_up["options"]) });
        s.fails("POST", "/v1/passkeys/register/finish", Some(&token), stale, 400, "passkey_expired").await;
        assert_eq!(start["options"]["publicKey"]["user"]["name"], "me@example.com");
        let finish = json!({ "id": start["id"], "credential": key.register(&start["options"]), "name": "Desktop" });
        s.ok("POST", "/v1/passkeys/register/finish", Some(&token), finish.clone()).await;
        // A challenge is answered once.
        s.fails("POST", "/v1/passkeys/register/finish", Some(&token), finish, 400, "passkey_expired").await;
        // The account hears of it.
        assert!(s.mail("me@example.com", "passkey was added").await.contains("remove it"));
        let listed = s.ok("GET", "/v1/passkeys", Some(&token), Value::Null).await;
        assert_eq!(listed["passkeys"].as_array().unwrap().len(), 1);
        assert_eq!((&listed["passkeys"][0]["name"], &listed["passkeys"][0]["id"]), (&json!("Desktop"), &json!(b64(&key.id))));
        // The next registration tells the browser not to make a second one of the same.
        let again = s.ok("POST", "/v1/passkeys/register/start", Some(&token), password).await;
        assert_eq!(again["options"]["publicKey"]["excludeCredentials"][0]["id"], b64(&key.id));

        // Signing in needs no address: the passkey says whose it is.
        let start = s.ok("POST", "/v1/passkeys/login/start", None, Value::Null).await;
        let finish = json!({ "id": start["id"], "credential": key.sign_in(&start["options"], ORIGIN), "device": "Laptop" });
        let session = s.ok("POST", "/v1/passkeys/login/finish", None, finish.clone()).await;
        assert_eq!(session["email"], "me@example.com");
        // The keys come along, still wrapped: the passkey cannot open them.
        assert_eq!((&session["wrapped_key"], &session["salt"]), (&json!(me.wrapped_key), &json!(me.salt)));
        let token2 = session["token"].as_str().unwrap();
        assert_eq!(s.ok("GET", "/v1/devices", Some(token2), Value::Null).await["devices"].as_array().unwrap().len(), 2);
        // The same answer again is refused.
        s.fails("POST", "/v1/passkeys/login/finish", None, finish, 400, "passkey_expired").await;

        // An answer made for another site, by another key, or to an old challenge is refused.
        let start = s.ok("POST", "/v1/passkeys/login/start", None, Value::Null).await;
        let phished = json!({ "id": start["id"], "credential": key.sign_in(&start["options"], "https://sync.r3dwolfie.com.evil.test") });
        s.fails("POST", "/v1/passkeys/login/finish", None, phished, 401, "passkey_refused").await;
        let start = s.ok("POST", "/v1/passkeys/login/start", None, Value::Null).await;
        let mut forged = Authenticator::new();
        (forged.id, forged.user) = (key.id.clone(), key.user.clone());
        let forged = json!({ "id": start["id"], "credential": forged.sign_in(&start["options"], ORIGIN) });
        s.fails("POST", "/v1/passkeys/login/finish", None, forged, 401, "passkey_refused").await;
        let start = s.ok("POST", "/v1/passkeys/login/start", None, Value::Null).await;
        let late = json!({ "id": start["id"], "credential": key.sign_in(&start["options"], ORIGIN) });
        s.pass(5 * MINUTE + 1);
        s.fails("POST", "/v1/passkeys/login/finish", None, late, 400, "passkey_expired").await;

        // Another account cannot remove it; its owner can, and then it opens nothing.
        let other = s.account("other@example.com", &Secrets::new()).await;
        let path = format!("/v1/passkeys/{}", b64(&key.id));
        s.fails("DELETE", &path, Some(&other), Value::Null, 404, "not_found").await;
        s.ok("DELETE", &path, Some(&token), Value::Null).await;
        let start = s.ok("POST", "/v1/passkeys/login/start", None, Value::Null).await;
        let gone = json!({ "id": start["id"], "credential": key.sign_in(&start["options"], ORIGIN) });
        s.fails("POST", "/v1/passkeys/login/finish", None, gone, 401, "passkey_refused").await;
    }

    #[tokio::test]
    async fn a_reset_removes_passkeys() {
        let s = server();
        let (old, new) = (Secrets::new(), Secrets::new());
        let token = s.account("me@example.com", &old).await;
        let mut key = Authenticator::new();
        let start = s.ok("POST", "/v1/passkeys/register/start", Some(&token), json!({ "auth_key": old.auth_key })).await;
        let finish = json!({ "id": start["id"], "credential": key.register(&start["options"]) });
        s.ok("POST", "/v1/passkeys/register/finish", Some(&token), finish).await;

        s.ok("POST", "/v1/reset/start", None, json!({ "email": "me@example.com" })).await;
        let code = s.code("me@example.com", "reset code").await;
        let checked = s.ok("POST", "/v1/reset/check", None, json!({ "email": "me@example.com", "code": code })).await;
        let finish = json!({
            "reset_token": checked["reset_token"], "salt": new.salt, "auth_key": new.auth_key,
            "wrapped_key": new.wrapped_key, "recovery_auth": b64(&old.recovery_auth),
        });
        let token = s.ok("POST", "/v1/reset/finish", None, finish).await["token"].as_str().unwrap().to_string();
        assert_eq!(s.ok("GET", "/v1/passkeys", Some(&token), Value::Null).await["passkeys"], json!([]));
        let start = s.ok("POST", "/v1/passkeys/login/start", None, Value::Null).await;
        let gone = json!({ "id": start["id"], "credential": key.sign_in(&start["options"], ORIGIN) });
        s.fails("POST", "/v1/passkeys/login/finish", None, gone, 401, "passkey_refused").await;
    }
}

/// Over a real connection, as the program serves: the caller's address comes from the
/// connection, and a connection that sends half a request does not hold the server up.
#[tokio::test]
async fn it_serves_connections() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let s = server();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(r3dsync::serve(listener, s.state.clone(), async { drop(stopped.await) }));
    // One that never finishes its request, left open the whole time.
    let mut stalled = tokio::net::TcpStream::connect(address).await.unwrap();
    stalled.write_all(b"POST /v1/login HTTP/1.1\r\nHost: x\r\n").await.unwrap();
    let ask = |request: String| async move {
        let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        answer
    };
    let health = ask("GET /health HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n".into()).await;
    assert!(health.starts_with("HTTP/1.1 200") && health.ends_with(r#"{"email":true,"ok":true}"#), "{health}");
    // 60 from this address, and then no more.
    let body = r#"{"email":"someone@example.com"}"#;
    let prelogin = format!("POST /v1/prelogin HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len());
    for _ in 0..60 {
        assert!(ask(prelogin.clone()).await.starts_with("HTTP/1.1 200"));
    }
    assert!(ask(prelogin).await.starts_with("HTTP/1.1 429"));
    stop.send(()).unwrap();
    serving.await.unwrap();
}
