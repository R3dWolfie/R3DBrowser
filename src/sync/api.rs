//! Requests to the sync server, with the HTTP client the rest of the browser uses.
use gtk::glib;
use r3dbrowser_core::sync::api::{Answer, Client, MAX_ANSWER, Request};
use soup::prelude::*;

#[cfg(test)]
pub type Api = r3dbrowser_core::sync::api::Api<Http>;

pub struct Http(soup::Session);

impl Client for Http {
    fn new() -> Self {
        Self(soup::Session::builder().user_agent(concat!("R3DBrowser/", env!("CARGO_PKG_VERSION"))).timeout(60).build())
    }

    async fn send(&self, request: Request) -> Result<Answer, String> {
        let network = |e: &dyn std::fmt::Display| e.to_string();
        let message = soup::Message::new(request.method, &request.url).map_err(|e| network(&e))?;
        if let Some(headers) = message.request_headers() {
            if let Some(token) = request.token {
                headers.append("Authorization", &format!("Bearer {token}"));
            }
            headers.append("Accept", "application/json");
        }
        if let Some(body) = request.body {
            message.set_request_body_from_bytes(Some("application/json"), Some(&glib::Bytes::from_owned(body)));
        }
        let stream = self.0.send_future(&message, glib::Priority::LOW).await.map_err(|e| network(&e))?;
        let mut body = Vec::new();
        loop {
            let chunk = stream.read_bytes_future(1 << 16, glib::Priority::LOW).await.map_err(|e| network(&e))?;
            if chunk.is_empty() {
                break;
            }
            if body.len() + chunk.len() > MAX_ANSWER {
                return Err("the answer is larger than any should be".into());
            }
            body.extend_from_slice(&chunk);
        }
        let retry = message.response_headers().and_then(|h| h.one("Retry-After")).and_then(|v| v.parse().ok());
        Ok(Answer { status: message.status_code(), retry, body })
    }
}
