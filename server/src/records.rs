//! The encrypted records. The server orders them and guards against overwriting; it cannot read them.
use crate::db::{self, Stored, Upload};
use crate::{Answer, Auth, Bytes, Caller, Error, Places, State, bad, refused};
use axum::{Extension, Json};
use axum::extract::{Path, Query, State as S};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

const MAX_RECORD: usize = 256 << 10;
const MAX_PAGE: i64 = 1000;
/// Records in one upload. The browser sends 200.
const MAX_UPLOAD: usize = 500;
/// No record needs to be kept longer than this by its own wish: ten years, in seconds.
const MAX_TTL: i64 = 10 * 365 * 24 * 3600;

fn collection(name: &str) -> Result<(), Error> {
    let fine = (1..=32).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_lowercase());
    if fine { Ok(()) } else { Err(bad("bad_collection")) }
}

#[derive(Deserialize)]
pub struct Since {
    #[serde(default)]
    since: i64,
    limit: Option<i64>,
}

pub async fn changes(S(state): S<Arc<State>>, auth: Auth, Path(name): Path<String>, Query(query): Query<Since>) -> Answer {
    collection(&name)?;
    let limit = query.limit.unwrap_or(MAX_PAGE).clamp(1, MAX_PAGE);
    let now = state.now();
    let (records, more, epoch) = state.with_db(move |db| Ok(db::changes(db, &auth.user, &name, query.since, limit, now)?)).await?;
    let records: Vec<_> = records
        .into_iter()
        .map(|r| json!({ "id": r.id, "modified": r.modified, "deleted": r.deleted, "payload": Bytes(r.payload) }))
        .collect();
    Ok(Json(json!({ "records": records, "more": more, "epoch": epoch })))
}

/// Answers once the collection holds something newer than `since`, or after a while that
/// nothing came: `changed` says which. It tells a device at once that there is something to
/// fetch, a tab sent to it say, without the device asking over and over.
pub async fn wait(
    S(state): S<Arc<State>>, auth: Auth, caller: Caller, Extension(places): Extension<Places>, Path(name): Path<String>, Query(query): Query<Since>,
) -> Answer {
    collection(&name)?;
    let waiting = state.wait_for(&auth, &caller)?;
    let until = tokio::time::Instant::now() + state.config.wait;
    loop {
        // Listening before looking, so that what is stored in between is not missed.
        let news = std::pin::pin!(waiting.news.notified());
        let mut news = news;
        news.as_mut().enable();
        let changed = db::newer(&state.db(), &auth.user, &name, query.since, state.now())?;
        // From here on it only waits: that takes none of the places for requests being answered.
        places.give_back();
        if changed || tokio::time::timeout_at(until, news).await.is_err() {
            return Ok(Json(json!({ "changed": changed })));
        }
    }
}

#[derive(Deserialize)]
pub struct Record {
    id: String,
    #[serde(default)]
    base: i64,
    #[serde(default)]
    deleted: bool,
    payload: Bytes,
    /// Seconds.
    ttl: Option<i64>,
}

#[derive(Deserialize)]
pub struct Records {
    records: Vec<Record>,
}

pub async fn store(S(state): S<Arc<State>>, auth: Auth, Path(name): Path<String>, Json(body): Json<Records>) -> Answer {
    collection(&name)?;
    if body.records.len() > MAX_UPLOAD {
        return Err(bad("too_many_records"));
    }
    let mut uploads = Vec::new();
    for record in body.records {
        let id_fine = (1..=64).contains(&record.id.len()) && record.id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !id_fine || record.ttl.is_some_and(|ttl| ttl <= 0) {
            return Err(bad("bad_record"));
        }
        if record.payload.0.len() > MAX_RECORD {
            return Err(refused(StatusCode::PAYLOAD_TOO_LARGE, "record_too_large"));
        }
        uploads.push(Upload {
            id: record.id,
            base: record.base,
            deleted: record.deleted,
            payload: record.payload.0,
            ttl: record.ttl.map(|seconds| seconds.min(MAX_TTL) * 1000),
        });
    }
    let now = state.now();
    let room = state.clone();
    let user = auth.user.clone();
    let stored = state.with_db(move |db| {
        room.room(db)?;
        Ok(db::store(db, &auth.user, &name, &uploads, now)?)
    });
    match stored.await? {
        Stored::Done { stored, conflicts } => {
            if !stored.is_empty() {
                state.wake(&user);
            }
            let stored: serde_json::Map<String, serde_json::Value> = stored.into_iter().map(|(id, modified)| (id, modified.into())).collect();
            Ok(Json(json!({ "stored": stored, "conflicts": conflicts })))
        }
        Stored::Full => Err(refused(StatusCode::INSUFFICIENT_STORAGE, "account_full")),
    }
}

/// Erases everything synced. Asks for the password again: a stolen session alone must not do it.
pub async fn wipe(S(state): S<Arc<State>>, auth: Auth, Json(body): Json<crate::accounts::AuthKey>) -> Answer {
    let user = crate::accounts::with_password(&state, &auth, &body.auth_key).await?;
    state.with_db(move |db| Ok(db::delete_records(db, &user.id)?)).await?;
    Ok(Json(json!({})))
}
