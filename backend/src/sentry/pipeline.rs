//! Error events (ADR 0011): handler → bounded queue → processing (parse, symbolicate,
//! normalise, group) on the blocking pool → one transaction per batch (issues, releases,
//! events, alert outbox). User feedback (`feedback`) is written by the same `flush`.

use super::event::{self, ErrorEvent};
use super::grouping;
use super::symbolicate::{self, Symbolicator};
use crate::blob::Blobs;
use crate::ingest::QueueFull;
use crate::ingest::writer::{
    self, NewIssue, RETURNING, Summary, Upserted, aliases, mark_regressed, regresses,
    upsert_releases,
};
use chrono::{DateTime, Utc};
use redis::aio::ConnectionManager;
use serde_json::Value;
use sqlx::{PgPool, Postgres, QueryBuilder, Transaction};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use tokio::sync::mpsc;

/// Events waiting for processing. Each holds up to EVENT_LIMIT bytes, so the queue stays small.
// shortcut: one processing task; a pool of them when symbolication makes CPU the limit.
pub const QUEUE: usize = 256;
/// Relay's limit for one event item; the logs docs give the same for a log item.
pub const EVENT_LIMIT: usize = 1024 * 1024;
const BATCH: usize = 200;
const CHUNK: usize = 500;

/// One event item as received, parsed later off the request path.
pub struct Raw {
    pub project_id: i64,
    pub identified: bool,
    pub received_at: DateTime<Utc>,
    pub payload: Vec<u8>,
    /// A feedback's screenshot from the same envelope (ADR 0024); None for every other item.
    pub attachment: Option<Vec<u8>>,
}

#[derive(Default)]
pub struct Stats {
    pub accepted: AtomicU64,
    pub written: AtomicU64,
    /// Queue full, too large, not a JSON object, or refused by the database.
    pub dropped: AtomicU64,
    pub write_errors: AtomicU64,
}

#[derive(Clone)]
pub struct Queue {
    tx: mpsc::Sender<Raw>,
    pub stats: Arc<Stats>,
}

impl Queue {
    /// An empty queue of `QUEUE` items and its receiving end.
    pub fn channel() -> (Queue, mpsc::Receiver<Raw>) {
        Self::bounded(QUEUE)
    }

    /// An empty queue of `cap` items, for families whose items are larger (feedback screenshots).
    pub fn bounded(cap: usize) -> (Queue, mpsc::Receiver<Raw>) {
        let (tx, rx) = mpsc::channel(cap);
        let stats = Arc::new(Stats::default());
        (Queue { tx, stats }, rx)
    }

    pub fn push(&self, mut raw: Raw) -> Result<(), QueueFull> {
        if raw.payload.len() > EVENT_LIMIT {
            self.stats.dropped.fetch_add(1, Relaxed);
            return Ok(());
        }
        raw.payload = without_nul(raw.payload);
        match self.tx.try_send(raw) {
            Ok(()) => {
                self.stats.accepted.fetch_add(1, Relaxed);
                Ok(())
            }
            Err(_) => {
                self.stats.dropped.fetch_add(1, Relaxed);
                Err(QueueFull)
            }
        }
    }

    pub fn depth(&self) -> usize {
        self.tx.max_capacity() - self.tx.capacity()
    }
}

/// PostgreSQL refuses NUL in `text` and `jsonb`: one would fail the whole batch, with the items
/// of other projects. `\u0000` becomes `\uFFFD`; the JSON stays valid even after an escaped `\\`.
fn without_nul(payload: Vec<u8>) -> Vec<u8> {
    const NUL: &[u8] = b"\\u0000";
    if !payload.windows(NUL.len()).any(|w| w == NUL) {
        return payload;
    }
    let mut out = Vec::with_capacity(payload.len());
    let mut i = 0;
    while i < payload.len() {
        if payload[i..].starts_with(NUL) {
            out.extend_from_slice(b"\\uFFFD");
            i += NUL.len();
        } else {
            out.push(payload[i]);
            i += 1;
        }
    }
    out
}

#[derive(Clone)]
pub struct Config {
    pub strip_query: bool,
    pub user_secret: Vec<u8>,
}

/// Starts the processing task. It ends once every `Queue` clone is gone, after writing the rest.
pub fn spawn(
    db: PgPool,
    valkey: ConnectionManager,
    blobs: Blobs,
    cfg: Config,
) -> (Queue, tokio::task::JoinHandle<()>) {
    let (queue, rx) = Queue::channel();
    let sym = Symbolicator::new(db.clone(), blobs);
    let task = tokio::spawn(run(rx, db, valkey, sym, Arc::new(cfg), queue.stats.clone()));
    (queue, task)
}

async fn run(
    mut rx: mpsc::Receiver<Raw>,
    db: PgPool,
    valkey: ConnectionManager,
    sym: Symbolicator,
    cfg: Arc<Config>,
    stats: Arc<Stats>,
) {
    let mut buf = Vec::with_capacity(BATCH);
    loop {
        let open = writer::collect(&mut rx, &mut buf, BATCH).await;
        if !buf.is_empty() {
            let raws = std::mem::take(&mut buf);
            let n = raws.len();
            let (parsed, wanted) = tokio::task::spawn_blocking(move || parse(raws))
                .await
                .unwrap_or_default();
            let maps = sym.load(wanted).await;
            let cfg = cfg.clone();
            let events = tokio::task::spawn_blocking(move || process(parsed, &maps, &cfg))
                .await
                .unwrap_or_default();
            stats.dropped.fetch_add((n - events.len()) as u64, Relaxed);
            write(&db, &valkey, &events, &stats).await;
        }
        if !open {
            return;
        }
    }
}

/// JSON objects only; the rest is dropped. Also returns the source maps the frames need.
fn parse(raws: Vec<Raw>) -> (Vec<(Raw, Value)>, HashSet<symbolicate::Key>) {
    let mut wanted = HashSet::new();
    let parsed = raws
        .into_iter()
        .filter_map(|mut r| {
            let Ok(v @ Value::Object(_)) = serde_json::from_slice::<Value>(&r.payload) else {
                return None;
            };
            r.payload = vec![];
            symbolicate::wanted(r.project_id, &v, &mut wanted);
            Some((r, v))
        })
        .collect();
    (parsed, wanted)
}

fn process(
    parsed: Vec<(Raw, Value)>,
    maps: &HashMap<symbolicate::Key, Arc<symbolicate::Map>>,
    cfg: &Config,
) -> Vec<ErrorEvent> {
    parsed
        .into_iter()
        .map(|(r, mut v)| {
            symbolicate::apply(r.project_id, &mut v, maps);
            let ctx = event::Ctx {
                identified: r.identified,
                strip_query: cfg.strip_query,
                user_secret: &cfg.user_secret,
                received_at: r.received_at,
            };
            event::normalize(r.project_id, &v, &ctx)
        })
        .collect()
}

pub(super) async fn write(
    db: &PgPool,
    valkey: &ConnectionManager,
    events: &[ErrorEvent],
    stats: &Stats,
) {
    if events.is_empty() {
        return;
    }
    match writer::retry_flush("event", events.len(), &stats.write_errors, || {
        flush(db, events)
    })
    .await
    {
        Some(summary) => {
            stats.written.fetch_add(events.len() as u64, Relaxed);
            writer::publish(valkey, &summary).await;
        }
        None => {
            stats.dropped.fetch_add(events.len() as u64, Relaxed);
        }
    }
}

struct Agg<'a> {
    first: &'a ErrorEvent,
    count: i64,
    first_seen: DateTime<Utc>,
    last_seen: DateTime<Utc>,
    /// Release of the latest event that names one.
    last_release: (DateTime<Utc>, &'a str),
    newest_release: Option<DateTime<Utc>>,
}

pub async fn flush(db: &PgPool, events: &[ErrorEvent]) -> Result<Summary, sqlx::Error> {
    let releases = events
        .iter()
        .map(|e| (e.project_id, e.release.as_str(), e.received_at));
    let releases = upsert_releases(db, releases).await?;
    let mut tx = db.begin().await?;
    let mut summary = Summary::default();
    let alias = aliases(
        &mut tx,
        events.iter().map(|e| (e.project_id, e.hash.as_slice())),
    )
    .await?;
    let target = |e: &ErrorEvent| -> Vec<u8> {
        alias
            .get(&(e.project_id, e.hash.clone()))
            .cloned()
            .unwrap_or_else(|| e.hash.clone())
    };
    // Sorted keys: the same row lock order in every instance.
    let mut groups: BTreeMap<(i64, Vec<u8>), Agg> = BTreeMap::new();
    for e in events {
        let seen = releases.get(&(e.project_id, e.release.clone())).copied();
        let g = groups.entry((e.project_id, target(e))).or_insert(Agg {
            first: e,
            count: 0,
            first_seen: e.received_at,
            last_seen: e.received_at,
            last_release: (e.received_at, ""),
            newest_release: None,
        });
        g.count += 1;
        g.first_seen = g.first_seen.min(e.received_at);
        g.last_seen = g.last_seen.max(e.received_at);
        if !e.release.is_empty() && e.received_at >= g.last_release.0 {
            g.last_release = (e.received_at, &e.release);
        }
        g.newest_release = g.newest_release.max(seen);
    }
    let rows: Vec<_> = groups.into_iter().collect();
    let mut ids: HashMap<(i64, Vec<u8>), i64> = HashMap::new();
    let mut regressed = vec![];
    let mut latest = None;
    for chunk in rows.chunks(CHUNK) {
        let mut q = QueryBuilder::<Postgres>::new(
            "INSERT INTO issues (project_id, fingerprint, report_type, title, culprit, level,
             platform, priority, grouping_version, first_seen, last_seen, report_count,
             first_release, last_release) ",
        );
        q.push_values(chunk, |mut b, ((project, fp), g)| {
            let e = g.first;
            b.push_bind(*project)
                .push_bind(fp)
                .push_bind(e.report_type)
                .push_bind(&e.title)
                .push_bind(&e.culprit)
                .push_bind(e.level)
                .push_bind(&e.platform)
                .push_bind(event::priority(e.level))
                .push_bind((e.report_type == "error").then_some(grouping::VERSION))
                .push_bind(g.first_seen)
                .push_bind(g.last_seen)
                .push_bind(g.count)
                .push_bind(&e.release)
                .push_bind(g.last_release.1);
        });
        q.push(
            " ON CONFLICT (project_id, fingerprint) DO UPDATE SET
                first_seen = LEAST(issues.first_seen, EXCLUDED.first_seen),
                last_seen = GREATEST(issues.last_seen, EXCLUDED.last_seen),
                report_count = issues.report_count + EXCLUDED.report_count,
                first_release = CASE WHEN issues.first_release = '' THEN EXCLUDED.first_release
                                     ELSE issues.first_release END,
                last_release = CASE WHEN EXCLUDED.last_release = '' THEN issues.last_release
                                    ELSE EXCLUDED.last_release END",
        );
        q.push(RETURNING);
        let returned: Vec<Upserted> = q.build_query_as().fetch_all(&mut *tx).await?;
        for u in returned {
            let key = (u.project_id, u.fingerprint);
            let Ok(i) = chunk.binary_search_by(|(k, _)| k.cmp(&key)) else {
                continue;
            };
            let g = &chunk[i].1;
            let issue = NewIssue {
                id: u.id,
                project_id: u.project_id,
                report_type: g.first.report_type,
                title: g.first.title.clone(),
                culprit: g.first.culprit.clone(),
                level: g.first.level.into(),
            };
            if u.report_count == g.count {
                summary.new_issues.push(issue);
            } else if regresses(&u.state, u.report_count, g.last_seen, g.newest_release) {
                regressed.push(u.id);
                latest = latest.max(Some(g.last_seen));
                summary.regressed_issues.push(issue);
            }
            ids.insert(key, u.id);
        }
    }
    if let Some(at) = latest {
        mark_regressed(&mut tx, &regressed, at).await?;
    }
    insert_events(&mut tx, events, |e| {
        ids.get(&(e.project_id, target(e))).copied()
    })
    .await?;
    writer::insert_alert_events(&mut tx, &summary, &[]).await?;
    tx.commit().await?;
    Ok(summary)
}

async fn insert_events(
    tx: &mut Transaction<'_, Postgres>,
    events: &[ErrorEvent],
    issue: impl Fn(&ErrorEvent) -> Option<i64>,
) -> Result<(), sqlx::Error> {
    let rows: Vec<(&ErrorEvent, i64)> =
        events.iter().filter_map(|e| Some((e, issue(e)?))).collect();
    for chunk in rows.chunks(CHUNK) {
        let mut q = QueryBuilder::<Postgres>::new(
            "INSERT INTO events (project_id, issue_id, event_id, received_at, occurred_at, level,
             release, environment, platform, browser, os, trace_id, replay_id, user_hash, data) ",
        );
        q.push_values(chunk, |mut b, (e, issue)| {
            b.push_bind(e.project_id)
                .push_bind(*issue)
                .push_bind(&e.event_id)
                .push_bind(e.received_at)
                .push_bind(e.occurred_at)
                .push_bind(e.level)
                .push_bind(&e.release)
                .push_bind(&e.environment)
                .push_bind(&e.platform)
                .push_bind(&e.browser)
                .push_bind(&e.os)
                .push_bind(&e.trace_id)
                .push_bind(&e.replay_id)
                .push_bind(&e.user_hash)
                .push_bind(&e.data);
        });
        q.build().execute(&mut **tx).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nul_never_reaches_the_database() {
        let raw = br#"{"a":"x\u0000y","b":"\\u0000"}"#.to_vec();
        let clean = without_nul(raw);
        let v: serde_json::Value = serde_json::from_slice(&clean).unwrap();
        assert_eq!(v["a"], "x\u{fffd}y");
        assert!(!v.to_string().contains('\0'));
        let plain = br#"{"a":"x"}"#.to_vec();
        assert_eq!(without_nul(plain.clone()), plain);
    }
}
