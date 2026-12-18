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
}

fn server() -> Server {
    let dir = tempfile::tempdir().unwrap();
    let mail = Arc::new(Capture::default());
    let db = r3dsync::db::open(&dir.path().join("r3dsync.db")).unwrap();
    let state = State::new(db, mail.clone(), Config::default()).unwrap();
    Server { state, mail, dir }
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
    // After five wrong ones the right one no longer works either.
    s.fails("POST", "/v1/signup/finish", None, finish("guess@example.com", &code), 400, "wrong_code").await;

    // A new code replaces the old one.
    s.ok("POST", "/v1/signup/start", None, json!({ "email": "twice@example.com" })).await;
    let first = s.code("twice@example.com", "R3D code").await;
    s.ok("POST", "/v1/signup/start", None, json!({ "email": "twice@example.com" })).await;
    let second = s.code("twice@example.com", "R3D code").await;
    if first != second {
        s.fails("POST", "/v1/signup/finish", None, finish("twice@example.com", &first), 400, "wrong_code").await;
    }
    s.ok("POST", "/v1/signup/finish", None, finish("twice@example.com", &second)).await;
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
    // And guesses at a code: ten in ten minutes, whoever the address belongs to.
    s.pass(60 * MINUTE);
    for _ in 0..10 {
        s.fails("POST", "/v1/reset/check", None, json!({ "email": "x@example.com", "code": "12345678" }), 400, "wrong_code").await;
    }
    s.fails("POST", "/v1/reset/check", None, json!({ "email": "x@example.com", "code": "12345678" }), 429, "too_many").await;
}

#[tokio::test]
async fn limits_are_per_caller_behind_a_proxy() {
    let dir = tempfile::tempdir().unwrap();
    let db = r3dsync::db::open(&dir.path().join("r3dsync.db")).unwrap();
    let config = Config { client_ip_header: Some("cf-connecting-ip".into()), ..Default::default() };
    let state = State::new(db, Arc::new(Capture::default()), config).unwrap();
    let ask = |ip: &'static str, n: usize| {
        let state = state.clone();
        async move {
            let request = Request::builder().method("POST").uri("/v1/prelogin").header("content-type", "application/json");
            let body = Body::from(json!({ "email": format!("someone{n}@example.com") }).to_string());
            app(state).oneshot(request.header("cf-connecting-ip", ip).body(body).unwrap()).await.unwrap().status().as_u16()
        }
    };
    for n in 0..60 {
        assert_eq!(ask("203.0.113.1", n).await, 200);
    }
    assert_eq!(ask("203.0.113.1", 60).await, 429);
    assert_eq!(ask("203.0.113.2", 61).await, 200);
}

#[tokio::test]
async fn records_are_ordered_and_guarded() {
    let s = server();
    let token = s.account("me@example.com", &Secrets::new()).await;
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
    s.ok("DELETE", "/v1/sync", Some(&token), Value::Null).await;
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
    r3dsync::db::sweep(&s.state.db(), s.state.now()).unwrap();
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
    let stored: Vec<u8> = s.state.db().query_row("SELECT hash FROM codes", [], |r| r.get(0)).unwrap();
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
    let s = Server { state: State::new(db, Arc::new(NoMail), Config::default()).unwrap(), mail: Arc::default(), dir };
    assert_eq!(s.ok("GET", "/health", None, Value::Null).await, json!({ "ok": true, "email": false }));
    s.fails("POST", "/v1/signup/start", None, json!({ "email": "me@example.com" }), 503, "email_not_set_up").await;
    s.fails("POST", "/v1/reset/start", None, json!({ "email": "me@example.com" }), 503, "email_not_set_up").await;
    s.fails("GET", "/nowhere", None, Value::Null, 404, "not_found").await;
    assert_eq!(server().ok("GET", "/health", None, Value::Null).await["email"], true);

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
        let start = s.ok("POST", "/v1/passkeys/register/start", Some(&token), Value::Null).await;
        assert_eq!(start["options"]["publicKey"]["user"]["name"], "me@example.com");
        let finish = json!({ "id": start["id"], "credential": key.register(&start["options"]), "name": "Desktop" });
        s.ok("POST", "/v1/passkeys/register/finish", Some(&token), finish.clone()).await;
        // A challenge is answered once.
        s.fails("POST", "/v1/passkeys/register/finish", Some(&token), finish, 400, "passkey_expired").await;
        let listed = s.ok("GET", "/v1/passkeys", Some(&token), Value::Null).await;
        assert_eq!(listed["passkeys"].as_array().unwrap().len(), 1);
        assert_eq!((&listed["passkeys"][0]["name"], &listed["passkeys"][0]["id"]), (&json!("Desktop"), &json!(b64(&key.id))));
        // The next registration tells the browser not to make a second one of the same.
        let again = s.ok("POST", "/v1/passkeys/register/start", Some(&token), Value::Null).await;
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
        let start = s.ok("POST", "/v1/passkeys/register/start", Some(&token), Value::Null).await;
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
