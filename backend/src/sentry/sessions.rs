//! Release health (#20, ADR 0024): `session` and `sessions` items → bounded queue → parse on the
//! blocking pool → crash dedupe in Valkey → hourly rollup per (release, environment, status) →
//! user sketches in Valkey (`spread`).
//!
//! A `session` is one update of one session (application mode: browser, mobile, CLI); a `sessions`
//! item holds per-minute counts from server SDKs (request mode). Sessions are never stored one by
//! one, and neither `sid` nor `did` is kept: the user is counted as the ADR 0018 HMAC.

use super::event::{Ctx, hex_id, text, timestamp, user_hash};
use super::pipeline::{Config, Queue, Raw, Stats};
use crate::api::query::floor;
use crate::ingest::hex;
use crate::ingest::writer;
use chrono::{DateTime, TimeDelta, Utc};
use redis::aio::ConnectionManager;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, QueryBuilder};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;
use tokio::sync::mpsc;

/// Session items per batch; each is small (one update or a few aggregate buckets).
const BATCH: usize = 500;
const CHUNK: usize = 1000;
/// Relay accepts at most 100 sessions per envelope; an aggregate item with more buckets is cut.
const MAX_AGGREGATES: usize = 100;
/// One aggregate bucket cannot hold more sessions than this; a bigger number is a broken client.
const MAX_COUNT: i64 = 1_000_000;
/// How long a session's crash is remembered, so a resent update does not count again.
/// Relay drops session updates older than 5 days.
const DEDUPE_SECS: u64 = 5 * 86_400;
const TIMEOUT: Duration = Duration::from_secs(1);
/// Statuses that end a session badly. A crash is `crashed` or `unhandled` (SDK 11+ in browsers).
pub const CRASHES: &[&str] = &["crashed", "unhandled"];
/// Every counted end; `exited` and `errored` are not stored (ADR 0024).
const ENDS: [&str; 3] = ["crashed", "unhandled", "abnormal"];

/// One session update, or one bucket of an aggregate, reduced to what is counted.
#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub project_id: i64,
    /// Hour of the session's start: its crash lands in the same bucket as its start.
    pub bucket: DateTime<Utc>,
    pub release: String,
    pub environment: String,
    /// Sessions begun: 1 for an update with `init`, the total of an aggregate bucket.
    pub started: i64,
    /// (crashed | unhandled | abnormal, count).
    pub ended: Vec<(&'static str, i64)>,
    /// A single session's id, to count its crash once; None for aggregates (already counted).
    pub sid: Option<String>,
    /// HMAC of `did`.
    pub user: Option<Vec<u8>>,
}

impl Session {
    fn crashed(&self) -> bool {
        self.ended
            .iter()
            .any(|(s, n)| CRASHES.contains(s) && *n > 0)
    }
}

/// The sessions of one `session` or `sessions` payload; empty when it is neither.
pub fn parse(project_id: i64, payload: &[u8], ctx: &Ctx) -> Vec<Session> {
    let Ok(v) = serde_json::from_slice::<Value>(payload) else {
        return vec![];
    };
    // A session without a release has no release to report on; Relay drops it too.
    let Some(release) = text(&v["attrs"]["release"], 200) else {
        return vec![];
    };
    let environment = text(&v["attrs"]["environment"], 64).unwrap_or_default();
    let base = |started: &Value, did: &Value| Session {
        project_id,
        // A clock far ahead would put the session above every newer one.
        bucket: floor(
            timestamp(started)
                .filter(|t| *t <= ctx.received_at + TimeDelta::minutes(1))
                .unwrap_or(ctx.received_at),
            3600,
        ),
        release: release.clone(),
        environment: environment.clone(),
        started: 0,
        ended: vec![],
        sid: None,
        user: text(did, 128).map(|d| user_hash(ctx.user_secret, project_id, &d)),
    };
    if let Some(aggregates) = v["aggregates"].as_array() {
        return aggregates
            .iter()
            .take(MAX_AGGREGATES)
            .filter_map(|a| {
                let n = |k: &str| a[k].as_i64().unwrap_or(0).clamp(0, MAX_COUNT);
                let ended: Vec<(&'static str, i64)> = ENDS
                    .into_iter()
                    .map(|s| (s, n(s)))
                    .filter(|(_, n)| *n > 0)
                    .collect();
                let started = n("exited") + n("errored") + ended.iter().map(|e| e.1).sum::<i64>();
                (started > 0).then(|| Session {
                    started,
                    ended,
                    ..base(&a["started"], &a["did"])
                })
            })
            .collect();
    }
    let Some(sid) = hex_id(&v["sid"]) else {
        return vec![];
    };
    let ended = ENDS
        .into_iter()
        .filter(|e| v["status"].as_str() == Some(*e))
        .map(|e| (e, 1))
        .collect();
    vec![Session {
        started: i64::from(v["init"].as_bool() == Some(true)),
        ended,
        sid: Some(sid),
        ..base(&v["started"], &v["did"])
    }]
}

/// Keeps a session's end only the first time it is seen: the browser SDK sends a session that is
/// no longer `ok` again when the next one starts or the user changes. `fresh` says whether a
/// session id was not seen before (Valkey); within the batch a set decides.
pub fn dedupe(sessions: &mut [Session], fresh: &dyn Fn(&str) -> bool) {
    let mut seen = HashSet::new();
    for s in sessions.iter_mut().filter(|s| !s.ended.is_empty()) {
        if let Some(sid) = &s.sid
            && !(seen.insert((s.project_id, sid.clone())) && fresh(sid))
        {
            s.ended.clear();
        }
    }
}

/// Rollup rows: (project, bucket, release, environment, status) → sessions.
type Key = (i64, DateTime<Utc>, String, String, &'static str);

pub fn rollup(sessions: &[Session]) -> BTreeMap<Key, i64> {
    let mut rows = BTreeMap::new();
    for s in sessions {
        let key = |status| {
            (
                s.project_id,
                s.bucket,
                s.release.clone(),
                s.environment.clone(),
                status,
            )
        };
        if s.started > 0 {
            *rows.entry(key("started")).or_default() += s.started;
        }
        for (status, n) in &s.ended {
            *rows.entry(key(status)).or_default() += n;
        }
    }
    rows
}

/// The sketch names of a (release, environment): users, and users with a crash.
pub fn sketches(release: &str, environment: &str) -> (String, String) {
    let mut h = Sha256::new();
    h.update(release.as_bytes());
    h.update([0]);
    h.update(environment.as_bytes());
    let tag = hex(&h.finalize()[..8]);
    (format!("su:{tag}"), format!("sc:{tag}"))
}

/// (project, sketch, time, user) for `spread::add`.
pub fn users(sessions: &[Session]) -> Vec<(i64, String, i64, Vec<u8>)> {
    let mut out = vec![];
    for s in sessions {
        let Some(user) = &s.user else { continue };
        let (all, crashed) = sketches(&s.release, &s.environment);
        let t = s.bucket.timestamp();
        out.push((s.project_id, all, t, user.clone()));
        if s.crashed() {
            out.push((s.project_id, crashed, t, user.clone()));
        }
    }
    out
}

/// Starts the processing task. It ends once every `Queue` clone is gone, after writing the rest.
pub fn spawn(
    db: PgPool,
    valkey: ConnectionManager,
    cfg: Config,
) -> (Queue, tokio::task::JoinHandle<()>) {
    let (queue, rx) = Queue::channel();
    let task = tokio::spawn(run(rx, db, valkey, Arc::new(cfg), queue.stats.clone()));
    (queue, task)
}

async fn run(
    mut rx: mpsc::Receiver<Raw>,
    db: PgPool,
    valkey: ConnectionManager,
    cfg: Arc<Config>,
    stats: Arc<Stats>,
) {
    let mut buf = Vec::with_capacity(BATCH);
    loop {
        let open = writer::collect(&mut rx, &mut buf, BATCH).await;
        if !buf.is_empty() {
            let raws = std::mem::take(&mut buf);
            let items = raws.len() as u64;
            let cfg = cfg.clone();
            let (mut sessions, invalid) = tokio::task::spawn_blocking(move || process(&raws, &cfg))
                .await
                .unwrap_or((vec![], items));
            stats.dropped.fetch_add(invalid, Relaxed);
            let fresh = first_seen(&valkey, &sessions).await;
            dedupe(&mut sessions, &|sid| {
                fresh.as_ref().is_none_or(|f| f.contains(sid))
            });
            let rows: Vec<_> = rollup(&sessions).into_iter().collect();
            if !rows.is_empty() {
                let written =
                    writer::retry_flush("session", rows.len(), &stats.write_errors, || {
                        flush(&db, &rows)
                    })
                    .await;
                if written.is_none() {
                    stats.dropped.fetch_add(items - invalid, Relaxed);
                    continue;
                }
            }
            stats.written.fetch_add(items - invalid, Relaxed);
            crate::spread::add(&valkey, users(&sessions)).await;
        }
        if !open {
            return;
        }
    }
}

/// The items that hold no session count as invalid.
fn process(raws: &[Raw], cfg: &Config) -> (Vec<Session>, u64) {
    let mut sessions = vec![];
    let mut invalid = 0;
    for r in raws {
        let ctx = Ctx {
            identified: r.identified,
            strip_query: cfg.strip_query,
            user_secret: &cfg.user_secret,
            received_at: r.received_at,
        };
        let s = parse(r.project_id, &r.payload, &ctx);
        if s.is_empty() {
            invalid += 1;
        }
        sessions.extend(s);
    }
    (sessions, invalid)
}

/// The session ids whose end Valkey had not seen yet (`SET NX`). None when Valkey does not
/// answer: then every end counts (fails open, ADR 0024).
async fn first_seen(valkey: &ConnectionManager, sessions: &[Session]) -> Option<HashSet<String>> {
    let sids: Vec<(i64, &str)> = sessions
        .iter()
        .filter(|s| !s.ended.is_empty())
        .filter_map(|s| Some((s.project_id, s.sid.as_deref()?)))
        .collect();
    if sids.is_empty() {
        return Some(HashSet::new());
    }
    let mut pipe = redis::pipe();
    for (project, sid) in &sids {
        pipe.cmd("SET")
            .arg(format!("sd:{project}:{sid}"))
            .arg(1)
            .arg("NX")
            .arg("EX")
            .arg(DEDUPE_SECS);
    }
    let mut conn = valkey.clone();
    match tokio::time::timeout(TIMEOUT, pipe.query_async::<Vec<Option<String>>>(&mut conn)).await {
        Ok(Ok(set)) => Some(
            sids.iter()
                .zip(set)
                .filter(|(_, ok)| ok.is_some())
                .map(|((_, sid), _)| (*sid).to_owned())
                .collect(),
        ),
        _ => {
            tracing::warn!("session dedupe in valkey failed, counting every crash");
            None
        }
    }
}

pub async fn flush(db: &PgPool, rows: &[(Key, i64)]) -> Result<writer::Summary, sqlx::Error> {
    let mut tx = db.begin().await?;
    // Sorted keys (BTreeMap): the same row lock order in every instance.
    for chunk in rows.chunks(CHUNK) {
        let mut q = QueryBuilder::<Postgres>::new(
            "INSERT INTO session_rollup_hour (project_id, bucket, release, environment, status, sessions) ",
        );
        q.push_values(
            chunk,
            |mut b, ((project, bucket, release, env, status), n)| {
                b.push_bind(*project)
                    .push_bind(*bucket)
                    .push_bind(release)
                    .push_bind(env)
                    .push_bind(*status)
                    .push_bind(*n);
            },
        );
        q.push(
            " ON CONFLICT (project_id, bucket, release, environment, status) DO UPDATE SET
                sessions = session_rollup_hour.sessions + EXCLUDED.sessions",
        );
        q.build().execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(writer::Summary::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ctx() -> Ctx<'static> {
        Ctx {
            identified: false,
            strip_query: true,
            user_secret: b"user-secret",
            received_at: DateTime::parse_from_rfc3339("2026-12-15T13:00:00Z")
                .unwrap()
                .to_utc(),
        }
    }

    fn fixture(path: &str) -> Vec<Session> {
        let raw = std::fs::read(format!("tests/fixtures/{path}")).unwrap();
        let env = super::super::envelope::parse(&raw).unwrap();
        env.items
            .iter()
            .flat_map(|i| parse(1, i.payload, &ctx()))
            .collect()
    }

    fn browser() -> Vec<Session> {
        let mut files: Vec<_> = std::fs::read_dir("tests/fixtures/sentry-browser-sessions")
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        files.sort();
        files
            .iter()
            .flat_map(|f| fixture(&format!("sentry-browser-sessions/{f}")))
            .collect()
    }

    fn count(rows: &BTreeMap<Key, i64>, status: &str) -> i64 {
        rows.iter()
            .filter(|(k, _)| k.4 == status)
            .map(|(_, n)| n)
            .sum()
    }

    /// Hand-computed in `scripts/sentry-demo/capture-health.mjs`: 5 sessions, 2 crashed;
    /// users u-1, u-2, u-3, of which u-2 crashed.
    #[test]
    fn browser_sessions_match_the_hand_computed_rates() {
        let mut s = browser();
        assert_eq!(s.len(), 12, "one update per envelope");
        // Two crashes, each sent twice by the SDK.
        assert_eq!(s.iter().filter(|s| s.crashed()).count(), 4);
        dedupe(&mut s, &|_| true);
        let rows = rollup(&s);
        let (started, crashes) = (count(&rows, "started"), count(&rows, "unhandled"));
        assert_eq!((started, crashes, count(&rows, "crashed")), (5, 2, 0));
        assert!((1.0 - crashes as f64 / started as f64 - 0.6).abs() < 1e-9);

        let marks = users(&s);
        let distinct = |prefix: &str| {
            marks
                .iter()
                .filter(|m| m.1.starts_with(prefix))
                .map(|m| &m.3)
                .collect::<HashSet<_>>()
        };
        let (all, crashed) = (distinct("su:"), distinct("sc:"));
        assert_eq!((all.len(), crashed.len()), (3, 1));
        let u2 = user_hash(b"user-secret", 1, "u-2");
        assert!(crashed.contains(&u2), "u-2 crashed; S4 had no user then");
        // Every row is release demo@1.0.0, environment test, hour of the start.
        let (_, bucket, release, env, _) = rows.keys().next().unwrap();
        assert_eq!((release.as_str(), env.as_str()), ("demo@1.0.0", "test"));
        assert_eq!(bucket.to_rfc3339(), "2026-12-15T12:00:00+00:00");
    }

    #[test]
    fn resent_crash_is_counted_once_across_batches() {
        let mut s = browser();
        // Valkey already saw every session id: no crash counts again.
        dedupe(&mut s, &|_| false);
        let rows = rollup(&s);
        assert_eq!((count(&rows, "started"), count(&rows, "unhandled")), (5, 0));
        assert!(users(&s).iter().all(|m| m.1.starts_with("su:")));
    }

    #[test]
    fn server_aggregates_match_the_hand_computed_rate() {
        let s = fixture("sentry-server-sessions.envelope");
        let rows = rollup(&s);
        assert_eq!((count(&rows, "started"), count(&rows, "crashed")), (15, 1));
        assert!(s.iter().all(|s| s.sid.is_none() && s.user.is_none()));
        assert_eq!(s[0].release, "api@2.0.0");
        assert_eq!(s[0].bucket.to_rfc3339(), "2026-12-14T16:00:00+00:00");
        // Both minutes fall into the same hour row.
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn bad_input() {
        let p = |v: Value| parse(1, v.to_string().as_bytes(), &ctx());
        let sid = "0e03f036cdc4466cb702feac1e365be3";
        assert!(
            p(json!({"sid": sid, "init": true})).is_empty(),
            "no release"
        );
        assert!(p(json!({"sid": "x", "init": true, "attrs": {"release": "r"}})).is_empty());
        assert!(parse(1, b"not json", &ctx()).is_empty());
        let s = p(
            json!({"sid": sid, "init": true, "status": "exited", "attrs": {"release": "r"},
                         "started": "2030-01-01T00:00:00Z", "did": "anna@example.com"}),
        );
        assert_eq!(
            s[0].bucket.to_rfc3339(),
            "2026-12-15T13:00:00+00:00",
            "future start"
        );
        assert!(s[0].ended.is_empty(), "exited is not counted");
        assert_eq!(
            s[0].user.as_ref().map(Vec::len),
            Some(16),
            "did only as HMAC"
        );
        let agg = p(json!({"attrs": {"release": "r"}, "aggregates": [
            {"started": "2026-12-15T10:00:00Z", "exited": -5, "crashed": 9_999_999_999i64},
            {"started": "2026-12-15T10:00:00Z", "exited": 0}
        ]}));
        assert_eq!(agg.len(), 1, "an empty bucket is skipped");
        assert_eq!(
            (agg[0].started, agg[0].ended.clone()),
            (MAX_COUNT, vec![("crashed", MAX_COUNT)])
        );
    }
}
