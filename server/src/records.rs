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
    let waiting = state.wait_for(&auth, &caller, &name)?;
    let until = tokio::time::Instant::now() + state.config.wait;
    let (mut asked, mut ended) = (false, waiting.ended());
    loop {
        // Listening before looking, so that what is stored in between is not missed.
        let mut told = std::pin::pin!(waiting.news.told.notified());
        told.as_mut().enable();
        // The database is asked once, as any request asks it: off the threads that answer, and
        // while this still holds its caller's place. After that, whoever stores something says
        // what it stored, and no waiter asks again.
        let changed = if asked {
            waiting.newer(query.since)
        } else {
            asked = true;
            let (user, name, since, now) = (auth.user.clone(), name.clone(), query.since, state.now());
            state.with_db(move |db| Ok(db::newer(db, &user, &name, since, now)?)).await? || waiting.newer(query.since)
        };
        // From here on it only waits: that takes none of the places for requests being answered.
        places.give_back();
        if changed {
            return Ok(Json(json!({ "changed": true })));
        }
        // Sessions of the account were ended: if this one was among them, it has no business
        // waiting on, or hearing that something came. One row, by its key.
        if waiting.ended() != ended {
            ended = waiting.ended();
            if !db::session_lives(&state.db(), &auth.user, &auth.session)? {
                return Err(refused(StatusCode::UNAUTHORIZED, "signed_out"));
            }
        }
        if tokio::time::timeout_at(until, told).await.is_err() {
            return Ok(Json(json!({ "changed": false })));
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
    let (user, collection_name) = (auth.user.clone(), name.clone());
    let stored = state.with_db(move |db| {
        room.room(db)?;
        Ok(db::store(db, &auth.user, &name, &uploads, now)?)
    });
    match stored.await? {
        Stored::Done { stored, conflicts } => {
            if let Some(newest) = stored.iter().map(|s| s.1).max() {
                state.wake(&user, &collection_name, newest);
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
