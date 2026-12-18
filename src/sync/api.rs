//! Talking to the sync server: JSON over HTTPS, with the HTTP client the rest of the browser uses.
use gtk::glib;
use serde_json::Value;
use soup::prelude::*;

const SERVER: &str = "https://sync.r3dwolfie.com";
/// The largest answer is a page of 1000 records, each at most 256 KiB sealed, but nearly all
/// are a few hundred bytes. More than this is not an answer.
const MAX_ANSWER: usize = 64 << 20;

/// Where the server is. Tests point it at one of their own; a released build never listens to that.
pub fn server() -> String {
    if cfg!(debug_assertions)
        && let Ok(server) = std::env::var("R3DBROWSER_SYNC_SERVER")
    {
        return server;
    }
    SERVER.into()
}

#[derive(Debug, Clone, PartialEq)]
pub enum Failure {
    /// The server said no: its error code, and how many seconds to wait if it said.
    Refused { status: u32, code: String, retry: Option<u64> },
    /// The server could not be reached, or did not answer as one.
    Network(String),
}

impl Failure {
    pub fn is(&self, wanted: &str) -> bool {
        matches!(self, Failure::Refused { code, .. } if code == wanted)
    }
}

impl std::error::Error for Failure {}

/// What to tell the user.
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let (code, retry) = match self {
            Failure::Network(_) => return f.write_str("Could not reach the sync server. Check your connection and try again."),
            Failure::Refused { code, retry, .. } => (code.as_str(), retry),
        };
        let text = match code {
            "wrong_login" => "Wrong email or password.",
            "wrong_password" => "Wrong password.",
            "wrong_code" => "That code is not right, or it has expired. Check it, or ask for a new one.",
            "wrong_recovery_key" => "That recovery key does not belong to this account.",
            "reset_expired" => "That took too long. Start again.",
            "bad_email" => "That does not look like an email address.",
            "email_not_set_up" => "The sync server cannot send email yet. Try again later.",
            "signed_out" => "This computer was signed out. Sign in again.",
            "account_full" => "Your sync storage is full.",
            "server_full" => "The sync server is full. Try again later.",
            "busy" | "email_busy" => "The sync server is busy. Try again in a while.",
            "passkey_refused" | "passkey_expired" => "The passkey was not accepted.",
            "passkey_known" => "That passkey is already added.",
            "too_many_passkeys" => "This account has as many passkeys as it can hold.",
            "too_many" => {
                return match retry {
                    Some(seconds) if *seconds > 90 => write!(f, "Too many tries. Wait {} minutes and try again.", seconds.div_ceil(60)),
                    _ => f.write_str("Too many tries. Wait a minute and try again."),
                };
            }
            _ => "The sync server had a problem. Try again later.",
        };
        f.write_str(text)
    }
}

pub struct Api {
    base: String,
    http: soup::Session,
}

impl Api {
    pub fn new() -> Self {
        let http = soup::Session::builder().user_agent(concat!("R3DBrowser/", env!("CARGO_PKG_VERSION"))).timeout(60).build();
        Self { base: server(), http }
    }

    pub async fn get(&self, path: &str, token: Option<&str>) -> Result<Value, Failure> {
        self.call("GET", path, token, None).await
    }

    pub async fn post(&self, path: &str, token: Option<&str>, body: Value) -> Result<Value, Failure> {
        self.call("POST", path, token, Some(body)).await
    }

    pub async fn call(&self, method: &str, path: &str, token: Option<&str>, body: Option<Value>) -> Result<Value, Failure> {
        let network = |e: &dyn std::fmt::Display| Failure::Network(e.to_string());
        let message = soup::Message::new(method, &format!("{}{path}", self.base)).map_err(|e| network(&e))?;
        if let Some(headers) = message.request_headers() {
            if let Some(token) = token {
                headers.append("Authorization", &format!("Bearer {token}"));
            }
            headers.append("Accept", "application/json");
        }
        if let Some(body) = body {
            message.set_request_body_from_bytes(Some("application/json"), Some(&glib::Bytes::from_owned(body.to_string().into_bytes())));
        }
        let stream = self.http.send_future(&message, glib::Priority::LOW).await.map_err(|e| network(&e))?;
        let mut answer = Vec::new();
        loop {
            let chunk = stream.read_bytes_future(1 << 16, glib::Priority::LOW).await.map_err(|e| network(&e))?;
            if chunk.is_empty() {
                break;
            }
            if answer.len() + chunk.len() > MAX_ANSWER {
                return Err(network(&"the answer is larger than any should be"));
            }
            answer.extend_from_slice(&chunk);
        }
        let status = message.status_code();
        let json: Option<Value> = serde_json::from_slice(&answer).ok();
        if status == 200 {
            return json.ok_or_else(|| network(&"the answer is not JSON"));
        }
        let retry = message.response_headers().and_then(|h| h.one("Retry-After")).and_then(|v| v.parse().ok());
        // Something between here and the server (a proxy, a sign-in page of a Wi-Fi) answers
        // without a code: that is the network's doing.
        match json.as_ref().and_then(|j| j["error"].as_str()) {
            Some(code) => Err(Failure::Refused { status, code: code.into(), retry }),
            None => Err(network(&format!("HTTP {status}"))),
        }
    }
}
