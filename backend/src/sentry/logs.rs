//! Sentry logs (#19, ADR 0017): handler → bounded queue → parse and normalise on the blocking
//! pool → one transaction per batch (logs, minute rollup) → a note on Valkey for the live tail.
//!
//! A `log` item holds `{"version": 2, "items": [...]}`; each log has `timestamp`, `trace_id`,
//! `span_id?`, `level`, `body`, `severity_number?` and typed `attributes`
//! (`{"value": …, "type": "string|boolean|integer|double|array"}`).

use super::event::{Ctx, hex_id, text, timestamp, user_hash};
use super::pipeline::{Config, Queue, Raw, Stats};
use crate::api::query::floor;
use crate::enrich::{clean_or_cut, truncate};
use crate::ingest::writer::{self, Summary};
use chrono::{DateTime, TimeDelta, Utc};
use redis::aio::ConnectionManager;
use serde_json::{Map, Value};
use sqlx::{PgPool, Postgres, QueryBuilder};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use tokio::sync::mpsc;

/// Log items per batch; each holds up to `MAX_PER_ITEM` logs (the SDKs send up to 100).
const BATCH: usize = 50;
/// Rows per statement: 12 columns x 1000 stays far below the 65535-parameter limit.
const CHUNK: usize = 1000;
/// A 1 MiB item of tiny logs would hold tens of thousands; the SDKs send at most 100.
const MAX_PER_ITEM: usize = 1000;
const MAX_BODY: usize = 8192;
const MAX_ATTRIBUTES: usize = 100;
const MAX_VALUE: usize = 1024;
pub const LEVELS: &[&str] = &["trace", "debug", "info", "warn", "error", "fatal"];
/// Attribute keys containing these are never stored, at either privacy level (ADR 0015).
const SECRETS: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "token",
    "cookie",
    "authorization",
    "api_key",
    "apikey",
    "credential",
];
/// These become columns.
const RELEASE: &str = "sentry.release";
const ENVIRONMENT: &str = "sentry.environment";
const TEMPLATE: &str = "sentry.message.template";

#[derive(Debug, Clone, PartialEq)]
pub struct Log {
    pub project_id: i64,
    pub received_at: DateTime<Utc>,
    pub occurred_at: DateTime<Utc>,
    pub trace_id: Option<String>,
    pub span_id: Option<String>,
    pub level: &'static str,
    pub severity_number: Option<i16>,
    pub body: String,
    pub template: Option<String>,
    pub release: String,
    pub environment: String,
    pub attributes: Value,
}

/// The logs of one `log` item; None when the payload is not a log container.
pub fn parse(project_id: i64, payload: &[u8], ctx: &Ctx) -> Option<Vec<Log>> {
    let v: Value = serde_json::from_slice(payload).ok()?;
    let items = v.get("items")?.as_array()?;
    Some(
        items
            .iter()
            .take(MAX_PER_ITEM)
            .filter_map(|l| normalize(project_id, l, ctx))
            .collect(),
    )
}

/// One log with the project's privacy level applied; None without a body.
pub fn normalize(project_id: i64, raw: &Value, ctx: &Ctx) -> Option<Log> {
    let body = text(&raw["body"], MAX_BODY)?;
    // A clock far ahead would put the log above every newer one.
    let occurred_at = timestamp(&raw["timestamp"])
        .filter(|t| *t <= ctx.received_at + TimeDelta::minutes(1))
        .unwrap_or(ctx.received_at);
    let severity_number = raw["severity_number"]
        .as_i64()
        .filter(|n| (1..=24).contains(n))
        .map(|n| n as i16);
    let mut attributes = attributes(project_id, &raw["attributes"], ctx);
    let mut take = |key: &str| match attributes.remove(key) {
        Some(Value::String(s)) => Some(s),
        _ => None,
    };
    let release = take(RELEASE).map(|r| truncate(&r, 200)).unwrap_or_default();
    let environment = take(ENVIRONMENT)
        .map(|e| truncate(&e, 64))
        .unwrap_or_default();
    let template = take(TEMPLATE);
    Some(Log {
        project_id,
        received_at: ctx.received_at,
        occurred_at,
        trace_id: hex_id(&raw["trace_id"]),
        span_id: raw["span_id"]
            .as_str()
            .filter(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(str::to_ascii_lowercase),
        level: level(&raw["level"], severity_number),
        severity_number,
        body,
        template,
        release,
        environment,
        attributes: Value::Object(attributes),
    })
}

/// Sentry's levels; anything else from the OpenTelemetry severity number, or `info`.
fn level(v: &Value, severity: Option<i16>) -> &'static str {
    let named = match v.as_str().map(str::to_ascii_lowercase).as_deref() {
        Some("warning") => Some("warn"),
        Some("critical") => Some("fatal"),
        Some(l) => LEVELS.iter().find(|x| **x == l).copied(),
        None => None,
    };
    named.unwrap_or(match severity {
        Some(1..=4) => "trace",
        Some(5..=8) => "debug",
        Some(13..=16) => "warn",
        Some(17..=20) => "error",
        Some(21..=24) => "fatal",
        _ => "info",
    })
}

/// Never stored, at either privacy level: network addresses (ADR 0006), HTTP headers and
/// anything named like a secret (ADR 0015). `server.address` is the host the app talks to.
fn never(key: &str) -> bool {
    (key.ends_with(".address") && key != "server.address")
        || key.ends_with(".ip")
        || key.contains("ip_address")
        || key.starts_with("http.request.header.")
        || key.starts_with("http.response.header.")
        || SECRETS.iter().any(|s| key.contains(s))
}

/// Attribute values as text (logs and spans). `strict` drops `user.*` and keeps only a hash of `user.id`, as for
/// error events; URLs lose their query string unless `KEEP_QUERY_STRINGS` is set.
pub(super) fn attributes(project_id: i64, raw: &Value, ctx: &Ctx) -> Map<String, Value> {
    let clean = |s: String| {
        // Bytes, not `str` slices: a slice ending inside a multibyte char would hide the URL.
        let t = s.trim_start().as_bytes();
        let url = [&b"http://"[..], b"https://"]
            .iter()
            .any(|p| t.get(..p.len()).is_some_and(|h| h.eq_ignore_ascii_case(p)));
        if url {
            clean_or_cut(s.trim(), ctx.strip_query)
        } else {
            s
        }
    };
    let mut out = Map::new();
    for (key, a) in raw.as_object().into_iter().flatten().take(MAX_ATTRIBUTES) {
        // Checks on the lowercased key, so `User.Email` cannot slip past them.
        let lower = key.to_ascii_lowercase();
        if !(1..=128).contains(&key.len()) || never(&lower) {
            continue;
        }
        // A URL's query and fragment also come on their own, and relative URLs in `http.target`.
        let query = matches!(
            lower.as_str(),
            "url.query" | "http.query" | "url.fragment" | "http.fragment"
        );
        if query && ctx.strip_query {
            continue;
        }
        let relative = ctx.strip_query && matches!(lower.as_str(), "http.target" | "url");
        let v = match a {
            Value::Object(typed) if typed.contains_key("value") => &typed["value"],
            v => v,
        };
        // Only scalars and arrays of scalars: nested keys would bypass the checks above.
        let value = match v {
            Value::Array(items) => {
                let items: Vec<Value> = items
                    .iter()
                    .filter_map(|i| match i {
                        Value::String(s) => Some(Value::String(clean(s.clone()))),
                        Value::Array(_) | Value::Object(_) => None,
                        i => Some(i.clone()),
                    })
                    .collect();
                Some(truncate(&Value::Array(items).to_string(), MAX_VALUE))
            }
            Value::Object(_) => None,
            v => text(v, MAX_VALUE).map(|s| match s.find(['?', '#']) {
                Some(i) if relative && s.starts_with('/') => s[..i].to_owned(),
                _ => clean(s),
            }),
        };
        let Some(value) = value else { continue };
        if lower.starts_with("user.") && !ctx.identified {
            if lower == "user.id" {
                let hash = user_hash(ctx.user_secret, project_id, &value);
                out.insert("user.id_hash".into(), crate::ingest::hex(&hash).into());
            }
            continue;
        }
        out.insert(key.clone(), Value::String(value));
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
            let (logs, invalid) = tokio::task::spawn_blocking(move || process(&raws, &cfg))
                .await
                .unwrap_or((vec![], items));
            stats.dropped.fetch_add(invalid, Relaxed);
            if !logs.is_empty() {
                match writer::retry_flush("log", logs.len(), &stats.write_errors, || {
                    flush(&db, &logs)
                })
                .await
                {
                    Some(summary) => {
                        stats.written.fetch_add(logs.len() as u64, Relaxed);
                        writer::publish(&valkey, &summary).await;
                    }
                    None => {
                        stats.dropped.fetch_add(items - invalid, Relaxed);
                    }
                }
            }
        }
        if !open {
            return;
        }
    }
}

/// The logs of every item, and the number of items that were no log container.
fn process(raws: &[Raw], cfg: &Config) -> (Vec<Log>, u64) {
    let mut logs = vec![];
    let mut invalid = 0;
    for r in raws {
        let ctx = Ctx {
            identified: r.identified,
            strip_query: cfg.strip_query,
            user_secret: &cfg.user_secret,
            received_at: r.received_at,
        };
        match parse(r.project_id, &r.payload, &ctx) {
            Some(l) => logs.extend(l),
            None => invalid += 1,
        }
    }
    (logs, invalid)
}

pub async fn flush(db: &PgPool, logs: &[Log]) -> Result<Summary, sqlx::Error> {
    let mut tx = db.begin().await?;
    for chunk in logs.chunks(CHUNK) {
        let mut q = QueryBuilder::<Postgres>::new(
            "INSERT INTO logs (project_id, received_at, occurred_at, trace_id, span_id, level,
             severity_number, body, template, release, environment, attributes) ",
        );
        q.push_values(chunk, |mut b, l| {
            b.push_bind(l.project_id)
                .push_bind(l.received_at)
                .push_bind(l.occurred_at)
                .push_bind(&l.trace_id)
                .push_bind(&l.span_id)
                .push_bind(l.level)
                .push_bind(l.severity_number)
                .push_bind(&l.body)
                .push_bind(&l.template)
                .push_bind(&l.release)
                .push_bind(&l.environment)
                .push_bind(&l.attributes);
        });
        q.build().execute(&mut *tx).await?;
    }
    // Sorted keys: the same row lock order in every instance.
    let mut minutes: BTreeMap<(i64, DateTime<Utc>, &str), i64> = BTreeMap::new();
    let mut summary = Summary::default();
    for l in logs {
        *minutes
            .entry((l.project_id, floor(l.occurred_at, 60), l.level))
            .or_default() += 1;
        *summary.logs.entry(l.project_id).or_default() += 1;
    }
    let rows: Vec<_> = minutes.into_iter().collect();
    for chunk in rows.chunks(CHUNK) {
        let mut q = QueryBuilder::<Postgres>::new(
            "INSERT INTO log_rollup_minute (project_id, bucket, level, log_count) ",
        );
        q.push_values(chunk, |mut b, ((project, bucket, level), n)| {
            b.push_bind(*project)
                .push_bind(*bucket)
                .push_bind(*level)
                .push_bind(*n);
        });
        q.push(
            " ON CONFLICT (project_id, bucket, level) DO UPDATE SET
                log_count = log_rollup_minute.log_count + EXCLUDED.log_count",
        );
        q.build().execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ctx(identified: bool) -> Ctx<'static> {
        Ctx {
            identified,
            strip_query: true,
            user_secret: b"user-secret",
            received_at: DateTime::parse_from_rfc3339("2026-12-15T11:50:30Z")
                .unwrap()
                .to_utc(),
        }
    }

    fn fixture(name: &str) -> Vec<Log> {
        let raw = std::fs::read(format!("tests/fixtures/{name}")).unwrap();
        let env = super::super::envelope::parse(&raw).unwrap();
        assert_eq!(env.items[0].ty, "log");
        parse(1, env.items[0].payload, &ctx(false)).unwrap()
    }

    #[test]
    fn sentry_logger_fixture() {
        let logs = fixture("sentry-browser-logs.envelope");
        let levels: Vec<&str> = logs.iter().map(|l| l.level).collect();
        assert_eq!(levels, ["info", "warn", "error", "trace", "debug", "fatal"]);
        let l = &logs[0];
        assert_eq!(l.body, "Cart loaded with 3 items for anna@example.com");
        assert_eq!(
            l.template.as_deref(),
            Some("Cart loaded with %s items for %s")
        );
        assert_eq!(l.release, "demo@1.0.0");
        assert_eq!(l.environment, "test");
        assert_eq!(l.severity_number, Some(9));
        assert_eq!(
            l.trace_id.as_deref(),
            Some("05d6d40f87874fa9b0e8abe483e5d3b7")
        );
        assert_eq!(l.attributes["cart.id"], "c-9");
        assert_eq!(l.attributes["sentry.message.parameter.0"], "3");
        // Columns are not repeated in the attributes.
        for key in [RELEASE, ENVIRONMENT, TEMPLATE] {
            assert!(l.attributes.get(key).is_none(), "{key}");
        }
        let w = &logs[1].attributes;
        assert_eq!(
            (&w["http.status_code"], &w["ok"]),
            (&json!("503"), &json!("false"))
        );
        assert_eq!(w["ratio"], "0.5");
    }

    #[test]
    fn console_logging_fixture() {
        let logs = fixture("sentry-browser-console-logs.envelope");
        assert_eq!(logs.len(), 3);
        assert_eq!(logs[0].attributes["sentry.origin"], "auto.log.console");
        assert_eq!(logs[1].template.as_deref(), Some("Console warning {}"));
        assert_eq!(logs[2].level, "error");
        assert!(logs[2].body.contains("Console error"));
    }

    #[test]
    fn strict_keeps_no_user_data() {
        let logs = fixture("sentry-browser-logs.envelope");
        // Body and message parameters are free text and stay as logged; `user.*` does not.
        let a = logs[0].attributes.as_object().unwrap();
        let user: Vec<&String> = a.keys().filter(|k| k.starts_with("user.")).collect();
        assert_eq!(user, ["user.id_hash"]);
        let stored = logs[0].attributes.to_string();
        for secret in ["u-17", "s3cret"] {
            assert!(!stored.contains(secret), "{secret} in {stored}");
        }
        assert_eq!(
            logs[0].attributes["page.url"],
            "https://shop.example.com/cart"
        );
        // The same hash as on error events, so a user can be followed from one to the other.
        let hash = crate::ingest::hex(&user_hash(b"user-secret", 1, "u-17"));
        assert_eq!(logs[0].attributes["user.id_hash"], json!(hash));
    }

    #[test]
    fn identified_keeps_the_user_but_never_an_ip() {
        let raw = json!({"body": "x", "attributes": {
            "user.id": {"value": "u-17", "type": "string"},
            "user.email": {"value": "anna@example.com", "type": "string"},
            "user.ip_address": {"value": "203.0.113.9", "type": "string"},
            "client.address": "203.0.113.9"
        }});
        let l = normalize(1, &raw, &ctx(true)).unwrap();
        assert_eq!(l.attributes["user.email"], "anna@example.com");
        assert_eq!(l.attributes["user.id"], "u-17");
        assert!(!l.attributes.to_string().contains("203.0.113.9"));
        let l = normalize(1, &raw, &ctx(false)).unwrap();
        assert_eq!(
            l.attributes.as_object().unwrap().keys().collect::<Vec<_>>(),
            ["user.id_hash"]
        );
    }

    #[test]
    fn levels_times_and_bad_input() {
        let log = |v: Value| normalize(1, &v, &ctx(false));
        assert_eq!(
            log(json!({"body": "x", "level": "WARNING"})).unwrap().level,
            "warn"
        );
        assert_eq!(
            log(json!({"body": "x", "severity_number": 18}))
                .unwrap()
                .level,
            "error"
        );
        assert_eq!(
            log(json!({"body": "x", "level": "loud"})).unwrap().level,
            "info"
        );
        assert_eq!(
            log(json!({"body": "x", "severity_number": 99}))
                .unwrap()
                .severity_number,
            None
        );
        assert!(log(json!({"level": "info"})).is_none(), "no body");
        assert!(log(json!({"body": {"x": 1}})).is_none(), "body not text");
        // A clock in the future falls back to the receive time; an RFC 3339 time is read.
        let future = log(json!({"body": "x", "timestamp": "2030-01-01T00:00:00Z"})).unwrap();
        assert_eq!(future.occurred_at, ctx(false).received_at);
        let past = log(json!({"body": "x", "timestamp": "2026-12-15T11:00:00Z"})).unwrap();
        assert_eq!(past.occurred_at.to_rfc3339(), "2026-12-15T11:00:00+00:00");
        let ids =
            log(json!({"body": "x", "trace_id": "nope", "span_id": "ABCDEF0123456789"})).unwrap();
        assert_eq!(
            (ids.trace_id, ids.span_id.as_deref()),
            (None, Some("abcdef0123456789"))
        );
        assert!(parse(1, b"not json", &ctx(false)).is_none());
        assert!(parse(1, b"{\"items\": 3}", &ctx(false)).is_none());
        assert_eq!(parse(1, b"{\"items\": []}", &ctx(false)), Some(vec![]));
    }

    #[test]
    fn attribute_limits() {
        let mut attrs = Map::new();
        for i in 0..150 {
            attrs.insert(format!("k{i:03}"), json!({"value": i, "type": "integer"}));
        }
        let l = normalize(1, &json!({"body": "x", "attributes": attrs}), &ctx(false)).unwrap();
        assert_eq!(l.attributes.as_object().unwrap().len(), MAX_ATTRIBUTES);
        let attrs = json!({
            "a".repeat(129): "key too long",
            "list": {"value": [1, 2], "type": "array"},
            "long": "x".repeat(5000),
            "empty": "",
            "none": null
        });
        let l = normalize(1, &json!({"body": "x", "attributes": attrs}), &ctx(false)).unwrap();
        let a = l.attributes.as_object().unwrap();
        assert_eq!(a.keys().collect::<Vec<_>>(), ["list", "long"]);
        assert_eq!(a["list"], "[1,2]");
        assert_eq!(a["long"].as_str().map(str::len), Some(MAX_VALUE));
        let many: Vec<Value> = (0..MAX_PER_ITEM + 5)
            .map(|_| json!({"body": "x"}))
            .collect();
        let payload = serde_json::to_vec(&json!({"version": 2, "items": many})).unwrap();
        assert_eq!(parse(1, &payload, &ctx(false)).unwrap().len(), MAX_PER_ITEM);
    }

    #[test]
    fn secrets_headers_and_addresses_are_never_stored() {
        let raw = json!({"body": "x", "attributes": {
            "User.Email": "anna@example.com",
            "USER.ID": "u-17",
            "http.request.header.cookie": "sid=abc",
            "HTTP.Request.Header.X-Custom": "y",
            "api_token": "t0k3n",
            "db.password": "hunter2",
            "network.peer.address": "203.0.113.9",
            "client.ip": "203.0.113.9",
            "server.address": "api.example.com",
            "next": "HTTPS://shop.example.com/a?token=s3cret",
            "links": {"value": ["https://shop.example.com/b?token=s3cret", 3], "type": "array"}
        }});
        let l = normalize(1, &raw, &ctx(false)).unwrap();
        let stored = l.attributes.to_string();
        for secret in [
            "anna",
            "u-17",
            "sid=abc",
            "t0k3n",
            "hunter2",
            "203.0.113.9",
            "s3cret",
            "X-Custom",
        ] {
            assert!(!stored.contains(secret), "{secret} in {stored}");
        }
        assert_eq!(l.attributes["server.address"], "api.example.com");
        assert_eq!(l.attributes["next"], "https://shop.example.com/a");
        assert_eq!(l.attributes["links"], "[\"https://shop.example.com/b\",3]");
        assert!(
            l.attributes.get("user.id_hash").is_some(),
            "USER.ID is hashed"
        );
        // identified keeps the user, never the rest.
        let l = normalize(1, &raw, &ctx(true)).unwrap();
        assert_eq!(l.attributes["User.Email"], "anna@example.com");
        assert!(!l.attributes.to_string().contains("hunter2"));
    }

    #[test]
    fn nested_objects_and_multibyte_urls_cannot_slip_past() {
        let raw = json!({"body": "x", "attributes": {
            // Byte 8 falls inside `é`: the prefix check must still see a URL.
            "next": "http://é.example.com/?token=s3cret",
            "short": "http://",
            "nested": {"password": "hunter2", "client.ip": "203.0.113.9"},
            "list": {"value": [{"token": "t0k3n"}, ["s3cret"], "ok", 1], "type": "array"}
        }});
        let l = normalize(1, &raw, &ctx(true)).unwrap();
        let stored = l.attributes.to_string();
        for secret in ["s3cret", "hunter2", "203.0.113.9", "t0k3n"] {
            assert!(!stored.contains(secret), "{secret} in {stored}");
        }
        assert_eq!(l.attributes["next"], "http://xn--9ca.example.com/");
        assert!(l.attributes.get("nested").is_none(), "objects are dropped");
        assert_eq!(l.attributes["list"], "[\"ok\",1]");
    }
}
