//! Passkeys for pages. `passkeys.js` gives a page `navigator.credentials`; what the page asks
//! comes here through `passkeys-bridge.js`, and `crate::passkeys` asks the user and answers.
//!
//! The page's script is the page's own: all it says is checked here. Who is asking is read off
//! the tab, never off the message, and the two must agree before anything is shown.
use super::{Browser, Tab};
use crate::passkeys::{self, Assertion, Creation, Entry, Error, Prompt};
use adw::prelude::*;
use gtk::glib;
use gtk::glib::clone;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use webkit6::{ScriptMessageReply, javascriptcore};

/// The name of the bridge's way to the browser. Only our own script world has it.
pub(super) const HANDLER: &str = "r3dpasskeys";

/// The way back to the document that asked, and to no other: it ends in a promise that only
/// that document's bridge holds. Nothing is run in the page to answer it.
pub(super) struct Reply(pub ScriptMessageReply, pub javascriptcore::Context);

impl Reply {
    fn send(&self, id: u64, result: Result<Value, Error>) {
        let reply = match result {
            Ok(answer) => json!({ "id": id, "ok": answer }),
            Err(e) => json!({ "id": id, "error": { "name": e.name, "message": e.message } }),
        };
        self.0.return_value(&javascriptcore::Value::new_string(&self.1, Some(&reply.to_string())));
    }

    /// For what needs no answer.
    fn done(&self) {
        self.0.return_value(&javascriptcore::Value::new_string(&self.1, Some("")));
    }
}

/// What a tab remembers about its page's passkey requests.
#[derive(Default)]
pub(super) struct State {
    /// The dialog that is open for the page, if one is.
    prompt: Prompt,
    /// The request that the dialog answers, as the page numbers it.
    asked: Cell<Option<u64>>,
    /// The user said no to the page's last request. The next one needs a click or a key press in
    /// the page first, or a page could put up one dialog after another.
    declined: Cell<bool>,
    /// The page offers passkeys in its login form: answered when the user picks one there.
    waiting: RefCell<Option<Waiting>>,
}

struct Waiting {
    reply: Reply,
    id: u64,
    origin: String,
    request: Assertion,
}

impl Tab {
    /// Another document arrives, or the tab sleeps: what the old one asked is void.
    pub(super) fn forget_passkeys(&self) {
        self.passkeys.waiting.take();
        self.passkeys.declined.set(false);
        self.close_prompt();
    }

    fn close_prompt(&self) {
        let dialog = self.passkeys.prompt.borrow().clone(); // Closing runs handlers.
        if let Some(dialog) = dialog {
            dialog.force_close();
        }
    }

    /// The passkeys to list under a login field of a page at `origin`, if the page offers that.
    pub(super) async fn passkeys_offered(&self, origin: &str) -> Vec<Entry> {
        let request = {
            let waiting = self.passkeys.waiting.borrow();
            let Some(waiting) = waiting.as_ref().filter(|w| w.origin == origin) else { return vec![] };
            // Read here so that no borrow is held while the keyring is asked.
            Assertion { rp_id: waiting.request.rp_id.clone(), allow: waiting.request.allow.clone(), origin: String::new(), challenge: vec![], prf: None, prf_by_credential: vec![] }
        };
        passkeys::matching(&request).await.unwrap_or_default()
    }
}

/// Waits for the answer to a request that asks the user. Its dialog goes when the page is no longer
/// shown: another tab comes to the front, or this one sleeps, closes or moves to another window.
async fn prompted(tab: &Rc<Tab>, id: u64, asking: impl Future<Output = Result<Value, Error>>) -> Result<Value, Error> {
    tab.passkeys.asked.set(Some(id));
    let gone = tab.bin.connect_unmap(clone!(
        #[weak]
        tab,
        move |_| tab.close_prompt()
    ));
    let result = asking.await;
    tab.bin.disconnect(gone);
    tab.passkeys.asked.set(None);
    tab.passkeys.declined.set(result.is_err());
    result
}

impl Browser {
    /// What the bridge says a page asked. `message` is ours; its `text` is the page's.
    pub(super) fn passkey_message(self: &Rc<Self>, tab: &Rc<Tab>, message: &Value, reply: Reply) {
        let asked = serde_json::from_str::<Value>(message["text"].as_str().unwrap_or_default()).unwrap_or_default();
        // The page that the tab shows, by the tab's own account and by the document's. A tab an
        // agent drives, a failed load and a page still on its way have none.
        let origin = tab.fillable_origin().filter(|origin| Some(origin.as_str()) == message["origin"].as_str());
        // After a no, only a page the user has just touched may put up another dialog.
        let nags = tab.passkeys.declined.get() && message["active"] != true && asked["conditional"] != true;
        match (asked["type"].as_str(), asked["id"].as_u64()) {
            (Some("abort"), Some(id)) => {
                // The page has told itself already; a request that waits just ends.
                if let Some(waiting) = tab.passkeys.waiting.borrow_mut().take_if(|w| w.id == id) {
                    waiting.reply.done();
                }
                let dialog = tab.passkeys.prompt.borrow().clone().filter(|_| tab.passkeys.asked.get() == Some(id));
                if let Some(dialog) = dialog {
                    dialog.force_close();
                }
                reply.done();
            }
            (Some(kind @ ("create" | "get")), Some(id)) => {
                let (this, tab, create) = (self.clone(), tab.clone(), kind == "create");
                glib::spawn_future_local(async move {
                    match origin.filter(|_| !nags) {
                        Some(origin) if create => reply.send(id, this.passkey_create(&tab, &origin, id, &asked["options"]).await),
                        Some(origin) => this.passkey_get(&tab, &origin, id, &asked, reply).await,
                        None => reply.send(id, Err(Error::not_allowed())),
                    }
                });
            }
            _ => reply.done(),
        }
    }

    /// Whether a dialog may be shown for the tab now: it is the one in front, and shows none yet.
    fn may_prompt(&self, tab: &Rc<Tab>) -> bool {
        self.current().is_some_and(|front| Rc::ptr_eq(&front, tab)) && tab.passkeys.asked.get().is_none()
    }

    async fn passkey_create(&self, tab: &Rc<Tab>, origin: &str, id: u64, options: &Value) -> Result<Value, Error> {
        let request = Creation::from_options(origin, options)?;
        // Nothing done in a private window is kept, and a passkey that is not kept is no passkey.
        if self.private || !self.may_prompt(tab) {
            return Err(Error::not_allowed());
        }
        prompted(tab, id, passkeys::create(self.window.upcast_ref(), &request, Some(&tab.passkeys.prompt))).await
    }

    async fn passkey_get(&self, tab: &Rc<Tab>, origin: &str, id: u64, asked: &Value, reply: Reply) {
        let request = match Assertion::from_options(origin, &asked["options"]) {
            Ok(request) => request,
            Err(e) => return reply.send(id, Err(e)),
        };
        if asked["conditional"] == true {
            // Answered when the user picks a passkey in the page's form. A page waits with one
            // request at a time; an older one is told that it is over.
            let waiting = Waiting { reply, id, origin: origin.into(), request };
            if let Some(old) = tab.passkeys.waiting.replace(Some(waiting)) {
                old.reply.send(old.id, Err(Error::new("AbortError", "Another request took this one's place.")));
            }
            return;
        }
        if !self.may_prompt(tab) {
            return reply.send(id, Err(Error::not_allowed()));
        }
        reply.send(id, prompted(tab, id, passkeys::get(self.window.upcast_ref(), &request, Some(&tab.passkeys.prompt))).await);
    }

    /// The user picked a passkey in the list under a login field of a page at `origin`.
    pub(super) async fn passkey_picked(&self, tab: &Rc<Tab>, origin: &str, id: &str) {
        let Some(waiting) = tab.passkeys.waiting.borrow_mut().take_if(|w| w.origin == origin) else { return };
        let result = passkeys::sign_with(&waiting.request, id).await;
        if let Err(e) = &result {
            self.toast(&format!("Cannot sign in with the passkey: {}", e.message));
        }
        // To the document that asked: if the page has gone elsewhere meanwhile, to nobody.
        waiting.reply.send(waiting.id, result);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::passkeys::server::{registered, signed_in};
    use crate::passkeys::unb64;
    use crate::testing::{self, button, js, pause, until};
    use webkit6::WebView;
    use webkit6::prelude::*;

    /// A page that asks for passkeys the way sites do, and says what came of it.
    const PAGE: &str = r#"<!doctype html><title>passkeys</title><body style="font:16px sans-serif;margin:60px">
<h1>Passkeys</h1><iframe id=other width=300 height=40></iframe>
<script>
const text = (s) => new TextEncoder().encode(s);
const b64 = (b) => btoa(String.fromCharCode(...new Uint8Array(b))).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
const told = async (asked) => {
  try {
    window.last = await asked;
    return JSON.stringify(window.last.toJSON());
  } catch (e) {
    return `${e.name}`;
  }
};
const register = (more = {}, rp = {}, user = "user-1", name = "wolfie") => told(navigator.credentials.create({ publicKey: {
  rp: { name: "Test Site", ...rp }, user: { id: text(user), name, displayName: "R3d Wolfie" }, challenge: text("register me"),
  pubKeyCredParams: [{ type: "public-key", alg: -257 }, { type: "public-key", alg: -7 }], ...more } }));
const signIn = (more = {}, outside = {}) => told(navigator.credentials.get({ publicKey: { challenge: text("sign me in"), ...more }, ...outside }));
addEventListener("message", (e) => window.framed = e.data);
document.addEventListener("r3d-passkeys-reply", () => window.answered = true);
</script>"#;
    /// What a frame from another origin can see of passkeys: asked for by the page above.
    const FRAME: &str = "<script>parent.postMessage([typeof PublicKeyCredential, typeof navigator.credentials, typeof webkit].join(), '*')</script>";

    /// A page that asks without being touched, and again at once when the user says no.
    const NAGS: &str = "<script>signIn().then((first) => signIn().then((second) => document.title = `${first} then ${second}`))</script>";

    fn secure_server() -> (soup::Server, u32) {
        let server = soup::Server::builder().build();
        server.set_tls_certificate(&gtk::gio::TlsCertificate::from_pem(include_str!("test-certificate.pem")).unwrap());
        server.add_handler(None, |_, message, path, _| {
            message.set_status(200, None);
            if path == "/sandbox" {
                // As a site serves what its users uploaded: scripts run, but as nobody.
                message.response_headers().unwrap().append("Content-Security-Policy", "sandbox allow-scripts");
            }
            match path {
                "/frame" => testing::page(message, FRAME),
                "/nags" => testing::page(message, &format!("{PAGE}{NAGS}")),
                _ => testing::page(message, PAGE),
            }
        });
        server.listen_local(0, soup::ServerListenOptions::IPV4_ONLY | soup::ServerListenOptions::HTTPS).unwrap();
        let port = server.uris()[0].port() as u32;
        (server, port)
    }

    /// Runs the body of an async function in the page and returns what it returns.
    async fn run(view: &WebView, body: &str) -> String {
        view.call_async_javascript_function_future(body, None, None, None).await.map(|v| v.to_str().to_string()).unwrap_or_else(|e| format!("failed: {e}"))
    }

    async fn dialog(browser: &Rc<Browser>, heading: &str) -> adw::AlertDialog {
        until(heading, || browser.window.visible_dialog().is_some()).await;
        let dialog = browser.window.visible_dialog().and_downcast::<adw::AlertDialog>().unwrap();
        assert_eq!(dialog.heading().unwrap(), heading);
        dialog
    }

    fn answer(dialog: &adw::AlertDialog, response: &str) {
        dialog.set_close_response(response);
        dialog.close();
    }

    /// Runs `body` in the page, answers the dialog it brings up, and returns what the page got.
    async fn ask(browser: &Rc<Browser>, view: &WebView, body: &str, heading: &str, response: &str) -> String {
        let answered = async {
            let dialog = dialog(browser, heading).await;
            pause(100).await;
            answer(&dialog, response);
        };
        futures_util::join!(run(view, body), answered).0
    }

    /// Saved as a picture when SHOTS names a folder, to look at: once light, once dark.
    async fn shoot(name: &str) {
        let Ok(folder) = std::env::var("SHOTS") else { return };
        let display = std::env::var("DISPLAY").unwrap();
        let style = adw::StyleManager::default();
        for (scheme, look) in [(adw::ColorScheme::ForceLight, "light"), (adw::ColorScheme::ForceDark, "dark")] {
            style.set_color_scheme(scheme);
            pause(500).await;
            let to = format!("{folder}/{name}-{look}.png");
            std::process::Command::new("ffmpeg").args(["-loglevel", "error", "-y", "-f", "x11grab", "-video_size", "1280x900", "-i", &display, "-frames:v", "1", &to]).status().unwrap();
        }
        style.set_color_scheme(adw::ColorScheme::ForceLight);
    }

    fn json(text: &str) -> Value {
        serde_json::from_str(text).unwrap_or_else(|_| panic!("the page got {text}"))
    }

    /// A page registers a passkey and signs in with it, and a server's checks pass on both.
    /// Runs with libsecret's file backend, as scripts/headless.sh sets it up.
    #[gtk::test]
    #[ignore]
    fn pages_register_and_sign_in_with_passkeys() {
        assert_eq!(std::env::var("SECRET_BACKEND").as_deref(), Ok("file"), "refusing to touch a real keyring");
        let data = tempfile::tempdir().unwrap();
        let (_server, port) = secure_server();
        let (_other, other_port) = secure_server();
        let origin = format!("https://localhost:{port}");
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            browser.navigate(&origin);
            let tab = browser.current().unwrap();
            until("the certificate error", || tab.failed.borrow().is_some()).await;
            button(&tab.cover, "Continue to localhost").unwrap().emit_clicked();
            let view = tab.view().unwrap();
            until("the page", || view.title().is_some_and(|t| t == "passkeys") && !view.is_loading()).await;

            // What sites look for before they offer passkeys. None of it asks the browser.
            let there = "[typeof PublicKeyCredential, await PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable(), await PublicKeyCredential.isConditionalMediationAvailable(),
                (await PublicKeyCredential.getClientCapabilities()).passkeyPlatformAuthenticator, typeof navigator.credentials.create, typeof AuthenticatorAttestationResponse].join()";
            assert_eq!(run(&view, &format!("return {there}")).await, "function,true,true,true,function,undefined");
            // The way to the browser is not the page's to use, and neither is the bridge.
            assert_eq!(js(&view, "[typeof webkit, typeof r3dforms].join()").await, "undefined,undefined");

            // Registering: the dialog names the site and the account, and waits a moment
            // before it takes Save.
            let registering = async {
                let dialog = dialog(&browser, "Save a passkey for localhost?").await;
                assert!(!dialog.is_response_enabled("yes"), "Save can be clicked at once");
                let mut names = vec![];
                let mut stack: Vec<gtk::Widget> = dialog.extra_child().into_iter().collect();
                while let Some(widget) = stack.pop() {
                    names.extend(widget.downcast_ref::<adw::ActionRow>().map(|row| (row.title().to_string(), row.subtitle().unwrap_or_default().to_string())));
                    stack.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling()));
                }
                assert_eq!(names, [("wolfie".to_string(), "R3d Wolfie".to_string())]);
                until("Save to be allowed", || dialog.is_response_enabled("yes")).await;
                shoot("passkey-save").await;
                answer(&dialog, "yes");
            };
            let extensions = "{ extensions: { credProps: true, prf: { eval: { first: text('salt') } } } }";
            let script = format!("return register({extensions})");
            let made = json(&futures_util::join!(run(&view, &script), registering).0);
            let (id, key) = registered(&made, b"register me", &origin, "localhost").unwrap();
            assert!(registered(&made, b"register me", "https://localhost", "localhost").is_err(), "the port is part of the origin");
            let saved = passkeys::list().await.unwrap();
            assert_eq!((saved.len(), saved[0].rp_id.as_str(), saved[0].user_name.as_str(), unb64(&saved[0].id)), (1, "localhost", "wolfie", Some(id.clone())));
            let first_secret = made["clientExtensionResults"]["prf"]["results"]["first"].as_str().unwrap().to_string();
            assert_eq!(made["clientExtensionResults"]["credProps"]["rk"], true);

            // The page holds the objects the specification describes.
            let shape = "const c = window.last, r = c.response; return [c instanceof PublicKeyCredential, c.rawId instanceof ArrayBuffer, c.id === b64(c.rawId), c.type, c.authenticatorAttachment,
                r instanceof AuthenticatorAttestationResponse, r instanceof AuthenticatorResponse, r.getPublicKeyAlgorithm(), r.getTransports(), r.getPublicKey().byteLength, r.getAuthenticatorData().byteLength,
                b64(r.clientDataJSON) === c.toJSON().response.clientDataJSON, r.attestationObject instanceof ArrayBuffer, c.getClientExtensionResults().prf.results.first instanceof ArrayBuffer,
                c.getClientExtensionResults().prf.enabled, new TextDecoder().decode(r.clientDataJSON).includes(location.origin)].join()";
            assert_eq!(run(&view, shape).await, "true,true,true,public-key,platform,true,true,-7,internal,91,148,true,true,true,true,true");

            // Signing in, with a server's eye on the answer: challenge, origin, relying party,
            // flags and signature.
            let salted = "{ extensions: { prf: { eval: { first: text('salt') } } } }";
            let heading = "Sign in to localhost with your passkey?";
            let signing = async {
                dialog(&browser, heading).await;
                pause(600).await;
                shoot("passkey-sign-in").await;
                answer(&browser.window.visible_dialog().and_downcast().unwrap(), "yes");
            };
            let script = format!("return signIn({salted})");
            let signed = json(&futures_util::join!(run(&view, &script), signing).0);
            signed_in(&signed, &key, b"sign me in", &origin, "localhost").unwrap();
            assert_eq!(signed["response"]["userHandle"], crate::passkeys::b64(b"user-1"));
            assert_eq!(signed["clientExtensionResults"]["prf"]["results"]["first"], first_secret, "the same salt gives the same secret");
            let shape = "const c = window.last, r = c.response; return [r instanceof AuthenticatorAssertionResponse, new TextDecoder().decode(r.userHandle), r.signature.byteLength > 60, r.authenticatorData.byteLength].join()";
            assert_eq!(run(&view, shape).await, "true,user-1,true,37");
            // A server on another origin, or one that sent another challenge, takes none of it.
            assert!(signed_in(&signed, &key, b"sign me in", "https://evil.test", "localhost").is_err());
            assert!(signed_in(&signed, &key, b"sign me in", &format!("https://localhost:{other_port}"), "localhost").is_err());
            assert!(signed_in(&signed, &key, b"sign me too", &origin, "localhost").is_err());

            // Named in allowCredentials it is found; another ID finds nothing, and says so to
            // the user only.
            let named = format!("return signIn({{ allowCredentials: [{{ type: 'public-key', id: Uint8Array.from({id:?}) }}] }})");
            signed_in(&json(&ask(&browser, &view, &named, heading, "yes").await), &key, b"sign me in", &origin, "localhost").unwrap();
            let unknown = "return signIn({ allowCredentials: [{ type: 'public-key', id: new Uint8Array(16) }] })";
            assert_eq!(ask(&browser, &view, unknown, "No passkey for localhost", "cancel").await, "NotAllowedError");
            // Saying no, and a signal that calls the request off: the dialog goes with it.
            assert_eq!(ask(&browser, &view, "return signIn()", heading, "cancel").await, "NotAllowedError");
            let called_off = "const stop = new AbortController(); setTimeout(() => stop.abort(), 700); return signIn({}, { signal: stop.signal })";
            assert_eq!(run(&view, called_off).await, "AbortError");
            until("the dialog to go", || browser.window.visible_dialog().is_none()).await;
            assert_eq!(run(&view, "return signIn({}, { signal: AbortSignal.abort() })").await, "AbortError");

            // A second passkey for the same account is refused once the site excludes the first…
            let excluding = format!("return register({{ excludeCredentials: [{{ type: 'public-key', id: Uint8Array.from({id:?}) }}] }})");
            assert_eq!(ask(&browser, &view, &excluding, "You already have a passkey for localhost", "cancel").await, "InvalidStateError");
            // …and takes the place of the first where it does not. Another account gets its own.
            let again = json(&ask(&browser, &view, "return register()", "Save a passkey for localhost?", "yes").await);
            let (again_id, again_key) = registered(&again, b"register me", &origin, "localhost").unwrap();
            assert_ne!(again_id, id);
            assert_eq!(passkeys::list().await.unwrap().len(), 1);
            json(&ask(&browser, &view, "return register({}, {}, 'user-2', 'amy')", "Save a passkey for localhost?", "yes").await);
            assert_eq!(passkeys::list().await.unwrap().iter().map(|e| e.user_name.as_str()).collect::<Vec<_>>(), ["amy", "wolfie"]);
            // With two, the user chooses; the second one here.
            let choosing = async {
                let dialog = dialog(&browser, heading).await;
                pause(300).await;
                let mut choices = vec![];
                let mut stack: Vec<gtk::Widget> = dialog.extra_child().into_iter().collect();
                while let Some(widget) = stack.pop() {
                    choices.extend(widget.downcast_ref::<gtk::CheckButton>().cloned());
                    stack.extend(std::iter::successors(widget.last_child(), |c| c.prev_sibling()));
                }
                assert_eq!(choices.len(), 2);
                choices[1].set_active(true);
                shoot("passkey-choose").await;
                answer(&dialog, "yes");
            };
            let chosen = json(&futures_util::join!(run(&view, "return signIn()"), choosing).0);
            signed_in(&chosen, &again_key, b"sign me in", &origin, "localhost").unwrap();
            assert_eq!(chosen["response"]["userHandle"], crate::passkeys::b64(b"user-1"));

            // ---- What must fail ----

            // A relying party that is not the page's: refused before anything is shown.
            for rp in ["example.com", "com", "evil.localhost", ""] {
                assert_eq!(run(&view, &format!("return register({{}}, {{ id: '{rp}' }})")).await, "SecurityError", "{rp}");
                assert_eq!(run(&view, &format!("return signIn({{ rpId: '{rp}' }})")).await, "SecurityError", "{rp}");
            }
            assert!(browser.window.visible_dialog().is_none());
            // Options that make no sense, and a site that takes none of our keys.
            assert_eq!(run(&view, "return register({ challenge: 'text' })").await, "TypeError");
            assert_eq!(run(&view, "return register({ pubKeyCredParams: [{ type: 'public-key', alg: -257 }] })").await, "NotSupportedError");
            assert_eq!(run(&view, "return told(navigator.credentials.get({ password: true }))").await, "NotSupportedError");
            // A page that writes to the bridge itself gets no further than one that asks
            // properly: what it says about itself is not read.
            let forged = r#"document.dispatchEvent(new CustomEvent("r3d-passkeys", { detail: JSON.stringify({ type: "get", id: 99, origin: "https://example.com", active: true,
                options: { challenge: "YQ", rpId: "example.com" } }) })); return new Promise((done) => document.addEventListener("r3d-passkeys-reply", (e) => done(JSON.parse(e.detail).error.name)))"#;
            assert_eq!(run(&view, forged).await, "SecurityError");

            // A frame of another origin has no passkeys and no way to the browser.
            js(&view, &format!("document.getElementById('other').src = 'https://localhost:{other_port}/frame'")).await;
            while js(&view, "window.framed ?? ''").await.is_empty() {
                pause(50).await;
            }
            assert_eq!(js(&view, "window.framed").await, "undefined,undefined,undefined");

            // A document that a site serves as nobody (uploads, say) is not the site.
            let secret = passkeys::list().await.unwrap();
            browser.navigate(&format!("{origin}/sandbox"));
            until("the sandboxed page", || !view.is_loading() && view.uri().is_some_and(|u| u.ends_with("/sandbox"))).await;
            assert_eq!(js(&view, "self.origin").await, "null");
            if js(&view, "typeof PublicKeyCredential").await == "function" {
                assert_eq!(run(&view, "return signIn()").await, "NotAllowedError");
                assert_eq!(run(&view, "return register()").await, "NotAllowedError");
            }
            // The same pages on the same computer under a number, not a name: no passkeys.
            browser.navigate(&format!("https://127.0.0.1:{port}"));
            until("the certificate error", || tab.failed.borrow().is_some()).await;
            button(&tab.cover, "Continue to 127.0.0.1").unwrap().emit_clicked();
            until("the page", || view.title().is_some_and(|t| t == "passkeys") && !view.is_loading() && tab.failed.borrow().is_none()).await;
            assert_eq!(run(&view, "return signIn()").await, "SecurityError");
            assert_eq!(run(&view, "return signIn({ rpId: 'localhost' })").await, "SecurityError");
            assert_eq!(run(&view, "return register()").await, "SecurityError");
            assert!(browser.window.visible_dialog().is_none());

            // Going elsewhere closes the dialog, and the page that comes gets no answer.
            browser.navigate(&origin);
            until("the page", || view.title().is_some_and(|t| t == "passkeys") && !view.is_loading() && view.uri().is_some_and(|u| u.contains("localhost"))).await;
            js(&view, "signIn().then((said) => document.title = said); 0").await;
            dialog(&browser, heading).await;
            browser.navigate(&format!("{origin}/next"));
            until("the dialog to go", || browser.window.visible_dialog().is_none()).await;
            until("the next page", || !view.is_loading() && view.uri().is_some_and(|u| u.ends_with("/next"))).await;
            pause(300).await;
            assert_eq!(js(&view, "[document.title, window.answered]").await, "passkeys,");

            // A page may ask without a click, as some do when they open. After a no it may not:
            // the second dialog never comes.
            browser.navigate(&format!("{origin}/nags"));
            answer(&dialog(&browser, heading).await, "cancel");
            until("the page to give up", || view.title().is_some_and(|t| t == "NotAllowedError then NotAllowedError")).await;
            assert!(browser.window.visible_dialog().is_none());
            // Once the user has clicked or typed there, it may again. A script run by the
            // browser counts as that here.
            assert_eq!(ask(&browser, &view, "return signIn()", heading, "cancel").await, "NotAllowedError");

            // The dialog belongs to the page: it goes when another tab comes to the front.
            js(&view, "signIn(); 0").await;
            dialog(&browser, heading).await;
            browser.open("", true);
            until("the dialog to go with its tab", || browser.window.visible_dialog().is_none()).await;
            let blank = browser.current().unwrap();
            browser.tab_view().set_selected_page(tab.page());
            browser.close_page(blank.page());
            until("the first tab in front again", || browser.current().is_some_and(|front| Rc::ptr_eq(&front, &tab))).await;

            // A tab in the background asks in vain; so does one that an agent drives.
            browser.open(&origin, false);
            let background = browser.tabs.borrow().last().unwrap().clone();
            let behind = background.view().unwrap();
            until("the page behind", || behind.title().is_some_and(|t| t == "passkeys") && !behind.is_loading()).await;
            assert_eq!(run(&behind, "return signIn()").await, "NotAllowedError");
            tab.mark_controlled();
            assert_eq!(run(&view, "return signIn()").await, "NotAllowedError");
            assert_eq!(run(&view, "return register()").await, "NotAllowedError");
            assert!(browser.window.visible_dialog().is_none());

            // A private window uses the passkeys there are and makes none.
            let private = app.open_window(true);
            private.window.present();
            private.open(&origin, true);
            let tab = private.current().unwrap();
            let view = tab.view().unwrap();
            // The certificate was accepted for the site; whether a private window knows is not
            // this test's business.
            until("the private page or its error", || tab.failed.borrow().is_some() || view.title().is_some_and(|t| t == "passkeys")).await;
            if let Some(go_on) = button(&tab.cover, "Continue to localhost") {
                go_on.emit_clicked();
            }
            until("the private page", || view.title().is_some_and(|t| t == "passkeys") && !view.is_loading()).await;
            assert_eq!(run(&view, "return register({}, {}, 'user-3', 'zed')").await, "NotAllowedError");
            assert!(private.window.visible_dialog().is_none());
            let named = format!("return signIn({{ allowCredentials: [{{ type: 'public-key', id: Uint8Array.from({again_id:?}) }}] }})");
            signed_in(&json(&ask(&private, &view, &named, heading, "yes").await), &again_key, b"sign me in", &origin, "localhost").unwrap();
            assert_eq!(passkeys::list().await.unwrap(), secret, "nothing was saved or lost on the way");
        });
    }

    /// Registers and signs in at webauthn.io, a public site for trying passkeys out, whose server
    /// checks every answer. Only with R3D_ONLINE set: it needs the internet and makes an account
    /// there under a random name, which the site forgets by itself.
    #[gtk::test]
    #[ignore]
    fn a_real_site_takes_our_passkeys() {
        if std::env::var("R3D_ONLINE").is_err() {
            return;
        }
        assert_eq!(std::env::var("SECRET_BACKEND").as_deref(), Ok("file"), "refusing to touch a real keyring");
        let data = tempfile::tempdir().unwrap();
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            browser.navigate("https://webauthn.io/");
            let view = browser.current_view().unwrap();
            let shows = async |what: &str, script: &str| {
                for _ in 0..600 {
                    if js(&view, script).await == "true" {
                        return;
                    }
                    pause(50).await;
                }
                panic!("timed out waiting for {what}; the page says: {}", js(&view, "document.body.innerText.slice(0, 600)").await);
            };
            // The site hides its form from a browser without passkeys.
            shows("the form", "Boolean(document.getElementById('register-button'))").await;
            let name = format!("r3dbrowser-test-{}", crate::passkeys::b64(&glib::random_int().to_be_bytes()));
            js(&view, &format!("const i = document.getElementById('input-email'); i.value = '{name}'; i.dispatchEvent(new Event('input', {{ bubbles: true }})); 0")).await;
            pause(500).await;

            js(&view, "document.getElementById('register-button').click(); 0").await;
            let asked = dialog(&browser, "Save a passkey for webauthn.io?").await;
            pause(700).await;
            shoot("passkey-webauthn-io").await;
            answer(&asked, "yes");
            shows("the site to accept the passkey", "document.querySelector('.alert')?.textContent.includes('Success') ?? false").await;
            let saved = passkeys::list().await.unwrap();
            assert_eq!((saved.len(), saved[0].rp_id.as_str(), saved[0].user_name.as_str()), (1, "webauthn.io", name.as_str()));

            // The site waits with a request for its login field; Authenticate calls that off and
            // asks outright.
            js(&view, "document.getElementById('login-button').click(); 0").await;
            let asked = dialog(&browser, "Sign in to webauthn.io with your passkey?").await;
            pause(700).await;
            answer(&asked, "yes");
            shows("the site to sign us in", "location.pathname.startsWith('/profile')").await;
            until("the profile", || !view.is_loading()).await;
            shoot("passkey-webauthn-io-signed-in").await;
        });
    }
}
