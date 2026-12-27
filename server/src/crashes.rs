//! Crash reports from browsers: what crashed, in which version, on what. Nothing in a report says
//! who sent it. It needs no account, the address it came from is not kept (the limiter remembers
//! networks in memory for an hour, as for every other request), and the browser puts in no page,
//! path or anything typed. It asks before it sends one.
use crate::{Answer, Caller, HOUR, State, db, refused};
use axum::Json;
use axum::extract::State as S;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;

/// Reports kept. Past this many the oldest go.
pub const KEPT: i64 = 20_000;
/// From one caller in an hour, and from everybody together.
const PER_CALLER: u32 = 10;
const PER_HOUR: u32 = 600;
/// The longest a text in a report may be, in characters, and a panic's message.
const TEXT: usize = 200;
const PANIC: usize = 1000;
/// Graphics cards in one computer.
const GRAPHICS: usize = 4;

/// What a browser sends. The same fields as `r3dbrowser_core::crash::Report`.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub version: String,
    pub platform: String,
    pub os: String,
    #[serde(default)]
    pub engine: String,
    #[serde(default)]
    pub graphics: Vec<String>,
    pub process: String,
    pub kind: String,
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub module: String,
    #[serde(default)]
    pub module_version: String,
    #[serde(default)]
    pub offset: String,
    #[serde(default)]
    pub panic: String,
    pub date: String,
}

impl Report {
    fn valid(&self) -> bool {
        let short = [&self.version, &self.os, &self.engine, &self.process, &self.code, &self.module, &self.module_version, &self.offset, &self.date];
        short.iter().all(|text| text.chars().count() <= TEXT)
            && self.panic.chars().count() <= PANIC
            && self.graphics.len() <= GRAPHICS
            && self.graphics.iter().all(|card| card.chars().count() <= TEXT)
            && ["windows", "linux"].contains(&self.platform.as_str())
            && ["crash", "panic"].contains(&self.kind.as_str())
            && !self.version.is_empty()
            && !self.process.is_empty()
    }

    /// What crashes of the same cause have in common: the process, and where it crashed, or for a
    /// panic the place in the source, which comes before its message.
    pub fn signature(&self) -> String {
        if self.kind == "panic" {
            let place = self.panic.split(": ").next().unwrap_or_default();
            format!("{} panic {place}", self.process)
        } else {
            format!("{} {} {}+{}", self.process, self.code, self.module, self.offset)
        }
    }
}

pub async fn report(S(state): S<Arc<State>>, caller: Caller, Json(report): Json<Report>) -> Answer {
    if !report.valid() {
        return Err(refused(StatusCode::BAD_REQUEST, "bad_report"));
    }
    state.limit_caller("crash-ip", "", &caller, PER_CALLER, HOUR)?;
    state.limit("crash", "all", PER_HOUR, HOUR)?;
    let now = state.now();
    let db = state.db();
    state.room(&db)?;
    db::add_crash(&db, now, &report.signature(), &report.version, &serde_json::to_string(&report).unwrap_or_default(), KEPT)?;
    Ok(Json(json!({})))
}
