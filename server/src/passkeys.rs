//! Passkeys that sign in to the account. They stand in for the password at the server only: the
//! sync key cannot be unwrapped with one.
use crate::{Answer, Auth, Caller, Config, Error, MINUTE, State, accounts, b64, bad, db, random, refused};
use axum::Json;
use axum::extract::{Path, State as S};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use webauthn_rs::prelude::*;

/// How long a browser has to answer a challenge.
const PATIENCE: i64 = 5 * MINUTE;
const MAX_PER_ACCOUNT: usize = 20;

/// Challenges waiting in all. Signing in with a passkey can be started by anyone, so this is
/// what keeps the waiting from growing without end.
const MOST_WAITING: usize = 2000;

enum Ceremony {
    /// The account, the session that asked, and what the library keeps.
    Register(String, String, PasskeyRegistration),
    SignIn(DiscoverableAuthentication),
}

pub struct Passkeys {
    webauthn: Webauthn,
    /// Challenges waiting for their answer, by a random id, with when they run out. Kept in
    /// memory: a restart only means asking again.
    waiting: Mutex<HashMap<String, (i64, Ceremony)>>,
}

impl Passkeys {
    pub fn new(config: &Config) -> Result<Self, String> {
        let origin = Url::parse(&config.origin).map_err(|e| format!("the origin is not an address: {e}"))?;
        let builder = WebauthnBuilder::new(&config.rp_id, &origin).map_err(|e| e.to_string())?;
        let webauthn = builder.rp_name("R3D Sync").build().map_err(|e| e.to_string())?;
        Ok(Self { webauthn, waiting: Mutex::default() })
    }

    fn wait(&self, ceremony: Ceremony, now: i64) -> Result<String, Error> {
        let id = b64(&random::<16>());
        let mut waiting = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
        // A session has one registration under way: starting another gives the first up.
        let session = match &ceremony {
            Ceremony::Register(_, session, _) => Some(session.clone()),
            Ceremony::SignIn(_) => None,
        };
        waiting.retain(|_, (until, other)| *until > now && !matches!(other, Ceremony::Register(_, s, _) if Some(&*s) == session.as_ref()));
        if waiting.len() >= MOST_WAITING {
            return Err(Error { status: StatusCode::SERVICE_UNAVAILABLE, code: "busy", retry: Some(60) });
        }
        waiting.insert(id.clone(), (now + PATIENCE, ceremony));
        Ok(id)
    }

    pub fn forget_old(&self, now: i64) {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner()).retain(|_, (until, _)| *until > now);
    }

    fn take(&self, id: &str, now: i64) -> Result<Ceremony, Error> {
        let waited = self.waiting.lock().unwrap().remove(id);
        waited.filter(|(until, _)| *until > now).map(|(_, ceremony)| ceremony).ok_or(bad("passkey_expired"))
    }
}

fn refuse(e: WebauthnError) -> Error {
    println!("passkey refused: {e:?}");
    refused(StatusCode::FORBIDDEN, "passkey_refused")
}

fn user_uuid(id: &str) -> Result<Uuid, Error> {
    Uuid::parse_str(id).map_err(|_| refused(StatusCode::INTERNAL_SERVER_ERROR, "server_error"))
}

/// Asks for the password again: a passkey outlives a session, so a stolen session alone must
/// not be able to add one.
pub async fn register_start(S(state): S<Arc<State>>, auth: Auth, Json(body): Json<accounts::AuthKey>) -> Answer {
    let user = accounts::with_password(&state, &auth, &body.auth_key).await?;
    let known = db::passkeys(&state.db(), &auth.user)?;
    if known.len() >= MAX_PER_ACCOUNT {
        return Err(bad("too_many_passkeys"));
    }
    let exclude: Vec<CredentialID> =
        known.iter().filter_map(|(.., json)| serde_json::from_str::<Passkey>(json).ok()).map(|p| p.cred_id().clone()).collect();
    let started = state.passkeys.webauthn.start_passkey_registration(user_uuid(&user.id)?, &user.email, &user.email, Some(exclude));
    let (options, registration) = started.map_err(refuse)?;
    let id = state.passkeys.wait(Ceremony::Register(user.id, auth.session, registration), state.now())?;
    Ok(Json(json!({ "id": id, "options": options })))
}

#[derive(Deserialize)]
pub struct RegisterFinish {
    id: String,
    credential: RegisterPublicKeyCredential,
    #[serde(default)]
    name: String,
}

pub async fn register_finish(S(state): S<Arc<State>>, auth: Auth, Json(body): Json<RegisterFinish>) -> Answer {
    let Ceremony::Register(user, session, registration) = state.passkeys.take(&body.id, state.now())? else {
        return Err(bad("passkey_expired"));
    };
    if user != auth.user || session != auth.session {
        return Err(bad("passkey_expired"));
    }
    let passkey = state.passkeys.webauthn.finish_passkey_registration(&body.credential, &registration).map_err(refuse)?;
    let name: String = body.name.trim().chars().filter(|c| !c.is_control()).take(64).collect();
    let name = if name.is_empty() { "Passkey".into() } else { name };
    let json = serde_json::to_string(&passkey).map_err(|_| refused(StatusCode::INTERNAL_SERVER_ERROR, "server_error"))?;
    // A credential belongs to one account only: its id is the table's key.
    if !db::add_passkey(&state.db(), &b64(passkey.cred_id()), &auth.user, &name, state.now(), &json)? {
        return Err(bad("passkey_known"));
    }
    // The lock on the database is let go before the notice, which counts itself there.
    let user = db::user_by_id(&state.db(), &auth.user)?;
    if let Some(user) = user {
        state.notify(&user.email, crate::mail::passkey_added());
    }
    Ok(Json(json!({})))
}

pub async fn list(S(state): S<Arc<State>>, auth: Auth) -> Answer {
    let passkeys: Vec<Value> = db::passkeys(&state.db(), &auth.user)?
        .iter()
        .map(|(id, name, created, _)| json!({ "id": id, "name": name, "created": created }))
        .collect();
    Ok(Json(json!({ "passkeys": passkeys })))
}

pub async fn remove(S(state): S<Arc<State>>, auth: Auth, Path(id): Path<String>) -> Answer {
    if !db::delete_passkey(&state.db(), &auth.user, &id)? {
        return Err(refused(StatusCode::NOT_FOUND, "not_found"));
    }
    Ok(Json(json!({})))
}

pub async fn login_start(S(state): S<Arc<State>>, caller: Caller) -> Answer {
    state.limit_caller("passkey-ip", "", &caller, 30, 10 * MINUTE)?;
    let (mut options, authentication) = state.passkeys.webauthn.start_discoverable_authentication().map_err(refuse)?;
    // The library marks it for a web page's autofill. Here the browser itself asks, at once.
    options.mediation = None;
    let id = state.passkeys.wait(Ceremony::SignIn(authentication), state.now())?;
    Ok(Json(json!({ "id": id, "options": options })))
}

#[derive(Deserialize)]
pub struct LoginFinish {
    id: String,
    credential: PublicKeyCredential,
    #[serde(default)]
    device: String,
}

pub async fn login_finish(S(state): S<Arc<State>>, caller: Caller, Json(body): Json<LoginFinish>) -> Answer {
    let wrong = || refused(StatusCode::UNAUTHORIZED, "passkey_refused");
    let Ceremony::SignIn(authentication) = state.passkeys.take(&body.id, state.now())? else {
        return Err(bad("passkey_expired"));
    };
    let webauthn = &state.passkeys.webauthn;
    let (user, credential) = webauthn.identify_discoverable_authentication(&body.credential).map_err(|_| wrong())?;
    let (user, credential) = (user.to_string(), b64(credential));
    let known = db::passkeys(&state.db(), &user)?;
    let (id, mut passkey) = known
        .iter()
        .filter(|(id, ..)| *id == credential)
        .find_map(|(id, .., json)| Some((id, serde_json::from_str::<Passkey>(json).ok()?)))
        .ok_or_else(wrong)?;
    let result = webauthn.finish_discoverable_authentication_v2(&body.credential, authentication, &passkey).map_err(|e| {
        println!("passkey refused: {e:?}");
        wrong()
    })?;
    let db_user = {
        let db = state.db();
        // The counter, for authenticators that count: a lower one later means a copy.
        if passkey.update_credential(&result) == Some(true)
            && let Ok(json) = serde_json::to_string(&passkey)
        {
            db::update_passkey(&db, id, &json)?;
        }
        db::know_caller(&db, &user, &state.net_tag(&caller), state.now())?;
        db::user_by_id(&db, &user)?.ok_or_else(wrong)?
    };
    accounts::signed_in(&state, &db_user, &body.device)
}
