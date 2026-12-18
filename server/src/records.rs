//! The encrypted records. The server orders them and guards against overwriting; it cannot read them.
use crate::db::{self, Stored, Upload};
use crate::{Answer, Auth, Bytes, Error, State, bad, refused};
use axum::Json;
use axum::extract::{Path, Query, State as S};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

const MAX_RECORD: usize = 256 << 10;
const MAX_PAGE: i64 = 1000;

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
    let (records, more, epoch) = db::changes(&state.db(), &auth.user, &name, query.since, limit, state.now())?;
    let records: Vec<_> = records
        .into_iter()
        .map(|r| json!({ "id": r.id, "modified": r.modified, "deleted": r.deleted, "payload": Bytes(r.payload) }))
        .collect();
    Ok(Json(json!({ "records": records, "more": more, "epoch": epoch })))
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
            ttl: record.ttl.map(|seconds| seconds.saturating_mul(1000)),
        });
    }
    let now = state.now();
    match db::store(&mut state.db(), &auth.user, &name, &uploads, now)? {
        Stored::Done { stored, conflicts } => {
            let stored: serde_json::Map<String, serde_json::Value> = stored.into_iter().map(|(id, modified)| (id, modified.into())).collect();
            Ok(Json(json!({ "stored": stored, "conflicts": conflicts })))
        }
        Stored::Full => Err(refused(StatusCode::INSUFFICIENT_STORAGE, "account_full")),
    }
}

pub async fn wipe(S(state): S<Arc<State>>, auth: Auth) -> Answer {
    db::delete_records(&state.db(), &auth.user)?;
    Ok(Json(json!({})))
}
