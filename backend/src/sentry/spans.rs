//! Sentry tracing (#21, ADR 0017): `transaction` and `span` items → bounded queue → parse and
//! normalise on the blocking pool → one insert per batch into `spans`.
//!
//! Three shapes arrive and become the same rows:
//! - a transaction: `contexts.trace` is the segment span, `spans` its children, `measurements`
//!   its Web Vitals;
//! - a span v2 container (`traceLifecycle: 'stream'`, the default of the JS SDK 11):
//!   `{"version": 2, "items": [...]}` with typed attributes, `sentry.op`, `sentry.segment.id` and
//!   Web Vitals as `browser.web_vital.<name>.value`;
//! - a standalone v1 span (INP of SDK 8–10): one span object with `measurements`.
//!
//! The formats name some spans differently; `display_name` gives both the transaction's names, so
//! one trace looks the same in either format.

use super::event::{Ctx, hex_id, text, timestamp};
use super::logs::attributes;
use super::pipeline::{Config, Queue, Raw, Stats};
use crate::enrich::{MAX_URL, clean_url, truncate};
use crate::ingest::writer::{self, Summary};
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::{Map, Value};
use sqlx::{PgPool, Postgres, QueryBuilder};
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use tokio::sync::mpsc;

/// Items per batch; a transaction holds up to 1 000 spans, a span item as many.
const BATCH: usize = 50;
/// Rows per statement: 18 columns x 1000 stays below the 65535-parameter limit.
const CHUNK: usize = 1000;
const MAX_PER_ITEM: usize = 1000;
const MAX_NAME: usize = 2048;
/// Web Vitals kept as measurements; anything else in `measurements` is dropped.
pub const VITALS: &[&str] = &["lcp", "fcp", "ttfb", "inp", "cls"];
/// These become columns (or the name); the rest stays in the attributes.
const COLUMNS: &[&str] = &[
    "sentry.op",
    "sentry.release",
    "sentry.environment",
    "sentry.segment.id",
    "sentry.segment.name",
    "sentry.status.message",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    pub project_id: i64,
    pub received_at: DateTime<Utc>,
    pub trace_id: String,
    pub span_id: String,
    pub parent_span_id: Option<String>,
    pub segment_id: Option<String>,
    pub is_segment: bool,
    pub op: String,
    pub name: String,
    /// The name without values, for grouping: SQL literals and ids in URLs become placeholders.
    pub description: String,
    pub status: String,
    pub start_at: DateTime<Utc>,
    pub duration_ms: f64,
    pub release: String,
    pub environment: String,
    pub measurements: Option<Value>,
    pub attributes: Value,
}

/// What every format gives before the privacy level and the naming rules apply.
struct Parts<'a> {
    trace_id: Option<String>,
    span_id: &'a Value,
    parent_span_id: &'a Value,
    segment_id: Option<String>,
    is_segment: bool,
    op: Option<String>,
    name: Option<String>,
    status: String,
    start: &'a Value,
    end: &'a Value,
    release: Option<String>,
    environment: Option<String>,
    measurements: Map<String, Value>,
    /// Plain or typed (`{"value": …, "type": …}`) values.
    attributes: Value,
}

/// The spans of one `transaction` or `span` item; None when the payload is neither.
pub fn parse(project_id: i64, payload: &[u8], ctx: &Ctx) -> Option<Vec<Span>> {
    let v: Value = serde_json::from_slice(payload).ok()?;
    if let Some(items) = v.get("items").and_then(Value::as_array) {
        return Some(
            items
                .iter()
                .take(MAX_PER_ITEM)
                .filter_map(|s| finish(project_id, v2(s), ctx))
                .collect(),
        );
    }
    if v.get("contexts").is_some() || v["type"] == "transaction" {
        return transaction(project_id, &v, ctx);
    }
    v.get("span_id")?;
    Some(finish(project_id, v1(&v, None), ctx).into_iter().collect())
}

/// The segment span from `contexts.trace`, then its children.
fn transaction(project_id: i64, v: &Value, ctx: &Ctx) -> Option<Vec<Span>> {
    let trace = &v["contexts"]["trace"];
    let mut attrs = trace["data"].as_object().cloned().unwrap_or_default();
    // The user is a field of its own here, an attribute in span v2.
    for (field, key) in [
        ("id", "user.id"),
        ("email", "user.email"),
        ("username", "user.username"),
    ] {
        if let Some(u) = v["user"].get(field).filter(|u| !u.is_null()) {
            attrs.insert(key.into(), u.clone());
        }
    }
    let segment = Parts {
        trace_id: hex_id(&trace["trace_id"]),
        span_id: &trace["span_id"],
        parent_span_id: &trace["parent_span_id"],
        segment_id: span_id(&trace["span_id"]),
        is_segment: true,
        op: text(&trace["op"], 64),
        name: text(&v["transaction"], MAX_NAME),
        status: text(&trace["status"], 32).unwrap_or_else(|| "ok".into()),
        start: &v["start_timestamp"],
        end: &v["timestamp"],
        release: text(&v["release"], 200),
        environment: text(&v["environment"], 64),
        measurements: measurements(&v["measurements"]),
        attributes: Value::Object(attrs),
    };
    let trace_id = segment.trace_id.clone();
    let segment_id = segment.segment_id.clone();
    let release = segment.release.clone();
    let environment = segment.environment.clone();
    let root = finish(project_id, segment, ctx)?;
    let children = v["spans"].as_array().into_iter().flatten();
    let mut out = vec![root];
    for s in children.take(MAX_PER_ITEM) {
        let mut p = v1(s, segment_id.clone());
        p.trace_id = p.trace_id.or_else(|| trace_id.clone());
        p.release = release.clone();
        p.environment = environment.clone();
        out.extend(finish(project_id, p, ctx));
    }
    Some(out)
}

/// A child span of a transaction, or a standalone v1 span (then `segment` is None).
fn v1(s: &Value, segment: Option<String>) -> Parts<'_> {
    Parts {
        trace_id: hex_id(&s["trace_id"]),
        span_id: &s["span_id"],
        parent_span_id: &s["parent_span_id"],
        segment_id: segment.or_else(|| span_id(&s["segment_id"])),
        is_segment: s["is_segment"] == true,
        op: text(&s["op"], 64),
        name: text(&s["description"], MAX_NAME),
        status: text(&s["status"], 32).unwrap_or_else(|| "ok".into()),
        start: &s["start_timestamp"],
        end: &s["timestamp"],
        release: None,
        environment: None,
        measurements: measurements(&s["measurements"]),
        attributes: s["data"].clone(),
    }
}

fn v2(s: &Value) -> Parts<'_> {
    let a = &s["attributes"];
    let attr = |key: &str, max: usize| {
        let v = &a[key];
        text(v.get("value").unwrap_or(v), max)
    };
    let mut m = Map::new();
    for name in VITALS {
        let v = &a[format!("browser.web_vital.{name}.value")];
        if let Some(x) = vital(v.get("value").unwrap_or(v)) {
            m.insert((*name).into(), x);
        }
    }
    // v2 knows `ok` and `error`; the transaction's finer status comes as the message.
    let status = match s["status"].as_str() {
        Some("error") => attr("sentry.status.message", 32)
            .filter(|m| m.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
            .unwrap_or_else(|| "error".into()),
        _ => "ok".into(),
    };
    Parts {
        trace_id: hex_id(&s["trace_id"]),
        span_id: &s["span_id"],
        parent_span_id: &s["parent_span_id"],
        segment_id: span_id(
            a["sentry.segment.id"]
                .get("value")
                .unwrap_or(&a["sentry.segment.id"]),
        ),
        is_segment: s["is_segment"] == true,
        op: attr("sentry.op", 64),
        name: text(&s["name"], MAX_NAME),
        status,
        start: &s["start_timestamp"],
        end: &s["end_timestamp"],
        release: attr("sentry.release", 200),
        environment: attr("sentry.environment", 64),
        measurements: m,
        attributes: a.clone(),
    }
}

/// `{"lcp": {"value": 48, "unit": "millisecond"}}` → `{"lcp": 48}`, Web Vitals only.
fn measurements(v: &Value) -> Map<String, Value> {
    VITALS
        .iter()
        .filter_map(|k| Some(((*k).to_owned(), vital(&v[*k]["value"])?)))
        .collect()
}

fn vital(v: &Value) -> Option<Value> {
    v.as_f64()
        .filter(|x| x.is_finite() && *x >= 0.0)
        .map(Value::from)
}

fn span_id(v: &Value) -> Option<String> {
    v.as_str()
        .filter(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_ascii_lowercase)
}

/// The privacy level, the naming rules and the description; None without ids or a start time.
fn finish(project_id: i64, p: Parts, ctx: &Ctx) -> Option<Span> {
    let trace_id = p.trace_id?;
    let id = span_id(p.span_id)?;
    // A start far off is a broken clock, and may lie outside PostgreSQL's range.
    let start_at = timestamp(p.start).filter(|t| {
        *t > ctx.received_at - TimeDelta::days(30) && *t < ctx.received_at + TimeDelta::days(1)
    })?;
    let duration_ms = timestamp(p.end)
        .map(|end| (end - start_at).num_microseconds().unwrap_or(0) as f64 / 1000.0)
        .unwrap_or(0.0)
        .max(0.0);
    let mut attrs = attributes(project_id, &p.attributes, ctx);
    let op =
        p.op.or_else(|| {
            attrs
                .get("sentry.op")
                .and_then(Value::as_str)
                .map(Into::into)
        })
        .unwrap_or_default();
    for key in COLUMNS {
        attrs.remove(*key);
    }
    let system = ["db.system.name", "db.system"]
        .iter()
        .find_map(|k| attrs.get(*k).and_then(Value::as_str))
        .unwrap_or_default();
    let dialect = Dialect::of(system);
    // The statement and its parameters also come as attributes, whatever the op.
    if !ctx.identified {
        attrs.retain(|k, _| !k.to_ascii_lowercase().starts_with("db.query.parameter"));
        for (k, v) in attrs.iter_mut() {
            let k = k.to_ascii_lowercase();
            if (k == "db.statement" || k == "db.query.text")
                && let Some(sql) = v.as_str()
            {
                *v = Value::String(scrub_sql(sql, dialect));
            }
        }
    }
    let name = display_name(&op, p.is_segment, p.name.unwrap_or_default(), &attrs);
    // URLs in names as in attributes: no credentials or fragment, no query unless kept. SQL keeps
    // its `?` placeholders.
    let name = if op.starts_with("db") {
        name
    } else {
        clean_urls(&name, ctx.strip_query)
    };
    let description = describe(&op, &name, dialect);
    // SQL literals may be personal data: `strict` keeps only the statement without them.
    let name = if op.starts_with("db") && !ctx.identified {
        description.clone()
    } else {
        name
    };
    Some(Span {
        project_id,
        received_at: ctx.received_at,
        trace_id,
        parent_span_id: span_id(p.parent_span_id),
        segment_id: p.segment_id.or_else(|| p.is_segment.then(|| id.clone())),
        span_id: id,
        is_segment: p.is_segment,
        op,
        name,
        description,
        status: p.status.to_ascii_lowercase(),
        start_at,
        duration_ms,
        release: p.release.map(|r| truncate(&r, 200)).unwrap_or_default(),
        environment: p.environment.map(|e| truncate(&e, 64)).unwrap_or_default(),
        measurements: (!p.measurements.is_empty()).then_some(Value::Object(p.measurements)),
        attributes: Value::Object(attrs),
    })
}

/// URLs in a name lose credentials and fragment, and their query unless kept. Any other word loses
/// its query too; `#` is cut only from paths, so CSS selectors (`button#slow`) keep it.
fn clean_urls(name: &str, strip_query: bool) -> String {
    let plain = |tok: &str| {
        let mut end = tok.len();
        if strip_query && let Some(q) = tok.find('?') {
            end = q;
        }
        if tok.starts_with('/')
            && let Some(h) = tok.find('#')
        {
            end = end.min(h);
        }
        end
    };
    name.split_whitespace()
        .map(|tok| {
            let Some(sep) = tok.find("://") else {
                return tok[..plain(tok)].to_owned();
            };
            // The URL starts at its scheme, wherever that is in the word (`jdbc:postgresql://`,
            // `url=https://`, `(https://`).
            let start = tok[..sep]
                .char_indices()
                .rev()
                .find(|(_, c)| !(c.is_ascii_alphanumeric() || "+-.".contains(*c)))
                .map_or(0, |(i, c)| i + c.len_utf8());
            let (prefix, url) = tok.split_at(start);
            // A query or fragment before the URL (`/cb?token=…&next=https://…`) takes the rest along.
            if let Some(cut) = prefix.find(|c| c == '#' || (strip_query && c == '?')) {
                return prefix[..cut].to_owned();
            }
            // An `@` left after parsing, or a URL that does not parse, is ambiguous: a password may
            // hold `/`, `?` or `#`, a query may hold `a@b&token=…`. Then only the scheme and the
            // host after the last `@` stay.
            let clean = clean_url(url, strip_query)
                .map(|u| u.full)
                .filter(|u| !u.contains('@'))
                .unwrap_or_else(|| {
                    let (scheme, rest) = url.split_at(sep - start + 3);
                    let host = &rest[rest.rfind('@').map_or(0, |a| a + 1)..];
                    let end = host
                        .find(|c: char| !(c.is_ascii_alphanumeric() || ".-_:[]".contains(c)))
                        .unwrap_or(host.len());
                    format!("{scheme}{}", &host[..end])
                });
            truncate(&format!("{prefix}{clean}"), MAX_URL)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The name a transaction would give: span v2 names a segment from a URL only by its method
/// (`GET`) or kind (`Pageload`) and an HTTP client span only by its host.
fn display_name(op: &str, is_segment: bool, name: String, attrs: &Map<String, Value>) -> String {
    let a = |k: &str| attrs.get(k).and_then(Value::as_str);
    if is_segment
        && a("sentry.segment.name.source") == Some("url")
        && let Some(path) = a("url.path")
    {
        return match a("http.request.method") {
            Some(method) if op == "http.server" => format!("{method} {path}"),
            _ => path.to_owned(),
        };
    }
    if op == "http.client"
        && let (Some(method), Some(url)) = (a("http.request.method"), a("url.full"))
    {
        return format!("{method} {url}");
    }
    name
}

/// The name without values: SQL literals become `%s` (lists collapse to one), ids in URL
/// paths become `*`. Other names group as they are.
pub fn describe(op: &str, name: &str, dialect: Dialect) -> String {
    if op.starts_with("db") {
        scrub_sql(name, dialect)
    } else if op.starts_with("http.") || op.starts_with("resource.") {
        name.split('/')
            .map(|seg| if id_like(seg) { "*" } else { seg })
            .collect::<Vec<_>>()
            .join("/")
    } else {
        name.to_owned()
    }
}

/// Digits, or a UUID or hash: 8 or more hex digits and dashes with at least one digit.
fn id_like(seg: &str) -> bool {
    !seg.is_empty()
        && (seg.bytes().all(|b| b.is_ascii_digit())
            || (seg.len() >= 8
                && seg.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
                && seg.bytes().any(|b| b.is_ascii_digit())))
}

/// How a database quotes, so the scrubber ends a literal where the database ends it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Dialect {
    /// Standard SQL: `"…"` is an identifier and `\` an ordinary character (except in PostgreSQL's
    /// `E'…'`).
    Standard,
    /// SQL Server and SQLite: standard, and `[…]` is an identifier rather than an array.
    Brackets,
    /// MySQL, MariaDB or not known: `"…"` is a string and `\` may escape. `'C:\'` ends at its
    /// quote in standard SQL but not in MySQL, so a `\` before a quote hides the rest.
    Backslash,
}

impl Dialect {
    pub fn of(system: &str) -> Self {
        match system {
            "postgresql" | "oracle" => Self::Standard,
            "sqlite" | "mssql" | "microsoft.sql_server" => Self::Brackets,
            _ => Self::Backslash,
        }
    }
}

/// Literals become `%s`: quoted strings, dollar-quoted strings and numbers. Comments are dropped
/// and quoted identifiers kept whole, so a quote inside either cannot pair with a literal's quote.
/// An unterminated or ambiguous part runs to the end: when unsure, more is hidden, not less.
fn scrub_sql(sql: &str, dialect: Dialect) -> String {
    let b = sql.as_bytes();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0;
    let mut prev = b' ';
    while i < b.len() {
        let c = b[i];
        let comment = match &b[i..] {
            [b'-', b'-', next, ..]
                if dialect == Dialect::Backslash && !next.is_ascii_whitespace() =>
            {
                Some(b.len())
            }
            // A comment in MySQL, an operator or a temporary table elsewhere: not known which.
            [b'#', ..] if dialect == Dialect::Backslash => Some(b.len()),
            [b'-', b'-', ..] => Some(
                b[i..]
                    .iter()
                    .position(|c| matches!(c, b'\n' | b'\r'))
                    .map_or(b.len(), |n| i + n),
            ),
            [b'/', b'*', ..] => Some(block_comment(sql, i)),
            _ => None,
        };
        if let Some(end) = comment {
            if !out.ends_with(' ') {
                out.push(' ');
            }
            (i, prev) = (end, b' ');
            continue;
        }
        let close = match c {
            b'"' if dialect != Dialect::Backslash => Some(b'"'),
            b'`' => Some(b'`'),
            b'[' if dialect == Dialect::Brackets => Some(b']'),
            _ => None,
        };
        if let Some(close) = close {
            match identifier(b, i, close) {
                Some(end) => {
                    out.push_str(&sql[i..end]);
                    (i, prev) = (end, close);
                }
                None => {
                    out.push_str("%s");
                    i = b.len();
                }
            }
            continue;
        }
        let ident = prev.is_ascii_alphanumeric() || prev == b'_';
        // PostgreSQL's `E'…'` escapes with backslashes.
        let e_string = dialect != Dialect::Backslash
            && matches!(prev, b'E' | b'e')
            && !out[..out.len() - 1]
                .bytes()
                .next_back()
                .is_some_and(|p| p.is_ascii_alphanumeric() || p == b'_');
        let escapes = if e_string {
            Dialect::Backslash
        } else {
            dialect
        };
        let literal = match c {
            b'\'' => Some(quoted(b, i, escapes)),
            b'"' if dialect == Dialect::Backslash => Some(quoted(b, i, escapes)),
            b'$' if !ident => dollar(sql, i),
            _ => None,
        };
        if let Some(end) = literal {
            out.push_str("%s");
            (i, prev) = (end, b's');
        } else if c.is_ascii_digit() && !(ident || prev == b'$') {
            i += 1;
            // The whole token: `1.5e-3`, and `0x616e…`, which spells text in hex.
            while i < b.len()
                && (b[i].is_ascii_alphanumeric()
                    || matches!(b[i], b'.' | b'_')
                    || (matches!(b[i], b'+' | b'-') && matches!(b[i - 1], b'e' | b'E')))
            {
                i += 1;
            }
            out.push_str("%s");
            prev = b's';
        } else if c.is_ascii_whitespace() {
            if !out.ends_with(' ') {
                out.push(' ');
            }
            (i, prev) = (i + 1, b' ');
        } else {
            let ch = sql[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            // A letter outside ASCII is part of an identifier, as `a` is.
            prev = if ch.is_ascii() { c } else { b'a' };
            i += ch.len_utf8();
        }
    }
    let mut out = out.trim().to_owned();
    // `IN (1, 2, 3)` and `IN (4)` are the same query.
    while out.contains("%s, %s") || out.contains("%s,%s") {
        out = out.replace("%s, %s", "%s").replace("%s,%s", "%s");
    }
    out
}

/// The end of the `/* … */` comment at `i`. One with a `/*` inside runs to the end: only some
/// databases nest them.
fn block_comment(sql: &str, i: usize) -> usize {
    let body = &sql[i + 2..];
    match body.find("*/") {
        Some(n) if !body[..n].contains("/*") => i + n + 4,
        _ => sql.len(),
    }
}

/// The end of the identifier quoted by `b[i]` and `close` (doubled inside); None when unterminated.
fn identifier(b: &[u8], i: usize, close: u8) -> Option<usize> {
    let mut j = i + 1;
    while j < b.len() {
        match (b[j] == close, b.get(j + 1) == Some(&close)) {
            (true, true) => j += 2,
            (true, false) => return Some(j + 1),
            _ => j += 1,
        }
    }
    None
}

/// The end of the literal quoted by `b[i]`.
fn quoted(b: &[u8], i: usize, dialect: Dialect) -> usize {
    let q = b[i];
    let mut j = i + 1;
    while j < b.len() {
        match b[j] {
            b'\\' if dialect == Dialect::Backslash && b.get(j + 1) == Some(&q) => return b.len(),
            b'\\' if dialect == Dialect::Backslash => j += 2,
            x if x == q && b.get(j + 1) == Some(&q) => j += 2,
            x if x == q => return j + 1,
            _ => j += 1,
        }
    }
    b.len()
}

/// The end of a dollar-quoted literal (`$$…$$`, `$tag$…$tag$`) at `i`; None for `$1`.
fn dollar(sql: &str, i: usize) -> Option<usize> {
    let rest = &sql[i + 1..];
    let tag = &rest[..rest.find('$')?];
    let valid = tag.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        && !tag.starts_with(|c: char| c.is_ascii_digit());
    if !valid {
        return None;
    }
    let delim = &sql[i..i + tag.len() + 2];
    let body = i + delim.len();
    Some(
        sql[body..]
            .find(delim)
            .map_or(sql.len(), |e| body + e + delim.len()),
    )
}

/// Starts the processing task. It ends once every `Queue` clone is gone, after writing the rest.
pub fn spawn(db: PgPool, cfg: Config) -> (Queue, tokio::task::JoinHandle<()>) {
    let (queue, rx) = Queue::channel();
    let task = tokio::spawn(run(rx, db, Arc::new(cfg), queue.stats.clone()));
    (queue, task)
}

async fn run(mut rx: mpsc::Receiver<Raw>, db: PgPool, cfg: Arc<Config>, stats: Arc<Stats>) {
    let mut buf = Vec::with_capacity(BATCH);
    loop {
        let open = writer::collect(&mut rx, &mut buf, BATCH).await;
        if !buf.is_empty() {
            let raws = std::mem::take(&mut buf);
            let items = raws.len() as u64;
            let cfg = cfg.clone();
            let (spans, invalid) = tokio::task::spawn_blocking(move || process(&raws, &cfg))
                .await
                .unwrap_or((vec![], items));
            stats.dropped.fetch_add(invalid, Relaxed);
            if !spans.is_empty() {
                let written = writer::retry_flush("span", spans.len(), &stats.write_errors, || {
                    flush(&db, &spans)
                })
                .await;
                match written {
                    // Items, as for the other families in `/metrics`.
                    Some(_) => {
                        stats.written.fetch_add(items - invalid, Relaxed);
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

/// The spans of every item, and the number of items that were neither format.
fn process(raws: &[Raw], cfg: &Config) -> (Vec<Span>, u64) {
    let mut spans = vec![];
    let mut invalid = 0;
    for r in raws {
        let ctx = Ctx {
            identified: r.identified,
            strip_query: cfg.strip_query,
            user_secret: &cfg.user_secret,
            received_at: r.received_at,
        };
        // A panic drops this item, not the batch with other projects' spans.
        let parsed = std::panic::catch_unwind(|| parse(r.project_id, &r.payload, &ctx));
        match parsed {
            Ok(Some(s)) => spans.extend(s),
            _ => invalid += 1,
        }
    }
    (spans, invalid)
}

/// Spans have no live view yet, so the summary stays empty.
pub async fn flush(db: &PgPool, spans: &[Span]) -> Result<Summary, sqlx::Error> {
    let mut tx = db.begin().await?;
    for chunk in spans.chunks(CHUNK) {
        let mut q = QueryBuilder::<Postgres>::new(
            "INSERT INTO spans (project_id, received_at, trace_id, span_id, parent_span_id,
             segment_id, is_segment, op, name, description, status, start_at, duration_ms,
             release, environment, measurements, attributes) ",
        );
        q.push_values(chunk, |mut b, s| {
            b.push_bind(s.project_id)
                .push_bind(s.received_at)
                .push_bind(&s.trace_id)
                .push_bind(&s.span_id)
                .push_bind(&s.parent_span_id)
                .push_bind(&s.segment_id)
                .push_bind(s.is_segment)
                .push_bind(&s.op)
                .push_bind(&s.name)
                .push_bind(&s.description)
                .push_bind(&s.status)
                .push_bind(s.start_at)
                .push_bind(s.duration_ms)
                .push_bind(&s.release)
                .push_bind(&s.environment)
                .push_bind(&s.measurements)
                .push_bind(&s.attributes);
        });
        q.build().execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(Summary::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;

    fn ctx(identified: bool) -> Ctx<'static> {
        Ctx {
            identified,
            strip_query: true,
            user_secret: b"user-secret",
            received_at: DateTime::parse_from_rfc3339("2026-12-22T09:40:00Z")
                .unwrap()
                .to_utc(),
        }
    }

    /// Every span of every envelope in a fixture directory, in file order.
    fn fixture(dir: &str, identified: bool) -> Vec<Span> {
        let mut files: Vec<_> = std::fs::read_dir(format!("tests/fixtures/{dir}"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        files.sort();
        let mut out = vec![];
        for f in files {
            let raw = std::fs::read(f).unwrap();
            let env = super::super::envelope::parse(&raw).unwrap();
            for item in env.items {
                if item.ty == "transaction" || item.ty == "span" {
                    out.extend(parse(1, item.payload, &ctx(identified)).unwrap());
                }
            }
        }
        out
    }

    /// (depth, op, name, status) in start order: what the waterfall shows, without times and ids.
    fn waterfall<'a>(spans: &'a [Span]) -> Vec<(usize, String, String, String)> {
        let parent: HashMap<&'a str, Option<&'a str>> = spans
            .iter()
            .map(|s| (s.span_id.as_str(), s.parent_span_id.as_deref()))
            .collect();
        let depth = |mut id: &'a str| {
            let mut d = 0;
            while let Some(Some(p)) = parent.get(id) {
                d += 1;
                id = p;
            }
            d
        };
        let mut sorted: Vec<&Span> = spans.iter().collect();
        sorted.sort_by_key(|s| s.start_at);
        sorted
            .iter()
            .map(|s| {
                (
                    depth(&s.span_id),
                    s.op.clone(),
                    s.name.clone(),
                    s.status.clone(),
                )
            })
            .collect()
    }

    #[test]
    fn transaction_and_span_v2_give_the_same_waterfall() {
        let tx = fixture("sentry-node-transaction", false);
        let v2 = fixture("sentry-node-span-v2", false);
        assert_eq!(tx.len(), 6);
        assert_eq!(waterfall(&tx), waterfall(&v2));
        let w = waterfall(&tx);
        assert_eq!(
            w[0],
            (0, "http.server".into(), "GET /cart/42".into(), "ok".into())
        );
        assert!(w.contains(&(
            1,
            "http.client".into(),
            "GET http://127.0.0.1:41802/charge/9f3b2c1d-7e4a-4b8c-9d0e-1f2a3b4c5d6e".into(),
            "ok".into()
        )));
        assert!(w.contains(&(
            2,
            "cache.get".into(),
            "prices:eur".into(),
            "internal_error".into()
        )));
        for spans in [&tx, &v2] {
            let root = spans.iter().find(|s| s.is_segment).unwrap();
            assert_eq!(
                (root.release.as_str(), root.environment.as_str()),
                ("shop-api@2.1.0", "test")
            );
            assert!(
                spans
                    .iter()
                    .all(|s| s.segment_id.as_ref() == Some(&root.span_id))
            );
            assert!(spans.iter().all(|s| s.trace_id == root.trace_id));
            assert!(root.duration_ms > 20.0, "{}", root.duration_ms);
        }
    }

    #[test]
    fn descriptions_group_without_values() {
        let tx = fixture("sentry-node-transaction", false);
        let by_op = |op: &str| -> Vec<&str> {
            tx.iter()
                .filter(|s| s.op == op)
                .map(|s| s.description.as_str())
                .collect()
        };
        assert_eq!(
            by_op("db.query"),
            [
                "SELECT * FROM carts WHERE id = %s AND owner = %s",
                "SELECT price FROM items WHERE id IN (%s)"
            ]
        );
        assert_eq!(
            by_op("http.client"),
            ["GET http://127.0.0.1:41802/charge/*"]
        );
        assert_eq!(by_op("http.server"), ["GET /cart/*"]);
        // `strict`: no SQL literals; `identified` keeps the statement as sent.
        assert!(tx.iter().all(|s| !s.name.contains("anna")));
        let raw = fixture("sentry-node-transaction", true);
        assert!(raw.iter().any(|s| s.name.contains("'anna@example.com'")));
    }

    #[test]
    fn sql_and_url_scrubbing() {
        assert_eq!(
            scrub_sql(
                "select a1, \"t2\".x from t2 where s = 'it''s'  and n >= -3.5 limit $1 offset ?",
                Dialect::Standard
            ),
            "select a1, \"t2\".x from t2 where s = %s and n >= -%s limit $1 offset ?"
        );
        assert_eq!(
            scrub_sql("INSERT INTO t VALUES (1,2,'x')", Dialect::Standard),
            "INSERT INTO t VALUES (%s)"
        );
        // Each literal ends where the database ends it; a dollar quote cannot hide its body.
        let tricky = r"WHERE p = 'C:\' AND mail = 'anna@x.com'";
        for (sql, dialect, want) in [
            (
                r"WHERE s = 'it\'s anna@x.com' AND t = 1",
                Dialect::Backslash,
                "WHERE s = %s",
            ),
            (
                r"WHERE s = E'it\'s anna@x.com' AND t = 1",
                Dialect::Standard,
                "WHERE s = E%s",
            ),
            (tricky, Dialect::Standard, "WHERE p = %s AND mail = %s"),
            (
                r"WHERE p = 'C:\\' AND t = 1",
                Dialect::Backslash,
                "WHERE p = %s AND t = %s",
            ),
            (tricky, Dialect::Backslash, "WHERE p = %s"),
            (
                "SELECT $$anna@x.com$$, $t$it's$t$ FROM u",
                Dialect::Standard,
                "SELECT %s FROM u",
            ),
            (
                "SELECT a$1 FROM u WHERE id = $1",
                Dialect::Standard,
                "SELECT a$1 FROM u WHERE id = $1",
            ),
            (
                "WHERE note = 'never closed anna@x.com",
                Dialect::Standard,
                "WHERE note = %s",
            ),
            ("WHERE é1 = 2", Dialect::Standard, "WHERE é1 = %s"),
        ] {
            assert_eq!(scrub_sql(sql, dialect), want, "{sql} {dialect:?}");
        }
        // `"…"` is a string where the database is MySQL or unknown.
        assert_eq!(
            scrub_sql(
                r#"SELECT * FROM u WHERE mail = "anna@x.com""#,
                Dialect::Backslash
            ),
            "SELECT * FROM u WHERE mail = %s"
        );
        assert_eq!(
            describe(
                "resource.script",
                "/assets/index-762NNmpL.js",
                Dialect::Backslash
            ),
            "/assets/index-762NNmpL.js"
        );
        assert_eq!(
            describe(
                "http.client",
                "GET https://api.example.com/v2/users/42/orders/deadbeef01",
                Dialect::Backslash
            ),
            "GET https://api.example.com/v2/users/*/orders/*"
        );
        assert_eq!(
            describe("ui.load", "Load 42", Dialect::Backslash),
            "Load 42"
        );
    }

    #[test]
    fn comments_and_identifiers_do_not_expose_literals() {
        use Dialect::{Backslash, Standard};
        let mail = "FROM u WHERE mail = 'anna@x.com'";
        for (head, dialect) in [
            ("SELECT 1 -- don't\n", Standard),
            ("SELECT 1 /* don't */ ", Standard),
            ("SELECT 1 /* a /* b */ don't */ ", Standard),
            ("SELECT \"it's\" ", Standard),
            ("SELECT `it's` ", Backslash),
            ("SELECT [it's] ", Dialect::of("mssql")),
            ("SELECT 1 # don't\n", Backslash),
            // Not a comment in MySQL, so the string that opens here must not be skipped.
            ("SELECT 1 --'a\n' ", Backslash),
        ] {
            let sql = format!("{head}{mail}");
            let out = scrub_sql(&sql, dialect);
            assert!(!out.contains("anna"), "{sql} {dialect:?} → {out}");
        }
        for (sql, want) in [
            (
                "SELECT a /* app:web */ FROM t -- by id\nWHERE id = 1",
                "SELECT a FROM t WHERE id = %s",
            ),
            (
                "SELECT ARRAY['anna'], \"it's\" FROM t",
                "SELECT ARRAY[%s], \"it's\" FROM t",
            ),
            (
                "WHERE m = 0x616e6e61 AND n = 1.5e-3",
                "WHERE m = %s AND n = %s",
            ),
        ] {
            assert_eq!(scrub_sql(sql, Standard), want, "{sql}");
        }
    }

    #[test]
    fn statements_urls_and_times_follow_the_privacy_rules() {
        let span = |attrs: Value, op: &str, name: &str, start: f64| {
            json!({ "version": 2, "items": [{
                "span_id": "aaaabbbbccccdddd", "trace_id": "0123456789abcdef0123456789abcdef",
                "name": name, "start_timestamp": start, "end_timestamp": start + 0.01,
                "attributes": attrs.as_object().unwrap().clone().into_iter()
                    .chain([("sentry.op".to_owned(), json!(op))]).collect::<Map<_, _>>()
            }]})
            .to_string()
        };
        let now = ctx(false).received_at.timestamp() as f64;
        let attrs = json!({
            "db.system.name": "mysql",
            "db.statement": "SELECT * FROM u WHERE mail = 'anna@example.com'",
            "DB.Query.Text": "SELECT * FROM u WHERE mail = \"anna@example.com\"",
            "db.query.parameter.0": "anna@example.com",
            "url.query": "token=s3cret",
            "url.fragment": "access_token=s3cret",
            "http.target": "/cart?token=s3cret",
            "url": "/cart#token=s3cret"
        });
        let s = &parse(
            1,
            span(attrs.clone(), "function", "load", now).as_bytes(),
            &ctx(false),
        )
        .unwrap()[0];
        let stored = s.attributes.to_string();
        for secret in ["anna", "s3cret"] {
            assert!(!stored.contains(secret), "{secret} in {stored}");
        }
        assert_eq!(
            s.attributes["db.statement"],
            "SELECT * FROM u WHERE mail = %s"
        );
        assert_eq!(s.attributes["http.target"], "/cart");
        // identified keeps the statement; query strings follow KEEP_QUERY_STRINGS, not the level.
        let s = &parse(
            1,
            span(attrs, "function", "load", now).as_bytes(),
            &ctx(true),
        )
        .unwrap()[0];
        assert!(
            s.attributes["db.statement"]
                .as_str()
                .unwrap()
                .contains("anna")
        );
        assert!(s.attributes.get("url.query").is_none());
        // Names: no credentials, query or fragment in URLs; CSS selectors keep their `#`.
        let name = |op: &str, n: &str| {
            parse(1, span(json!({}), op, n, now).as_bytes(), &ctx(false)).unwrap()[0]
                .name
                .clone()
        };
        assert_eq!(
            name(
                "http.client",
                "GET https://bob:pw@api.example.com/a?token=s3cret#x"
            ),
            "GET https://api.example.com/a"
        );
        assert_eq!(name("resource.script", "/app.js?v=3#x"), "/app.js");
        // Any word loses its query; any scheme is a URL, parsed or not.
        assert_eq!(name("function", "checkout?card=4111"), "checkout");
        assert_eq!(
            name(
                "http.client",
                "GET ftp://bob:pw@files.example.com/a?k=s3cret"
            ),
            "GET ftp://files.example.com/a"
        );
        for (raw, want) in [
            ("GET https://bob:pw@[bad/a?k=s3cret#x", "GET https://[bad"),
            // A password with `/`, `?` or `#` makes the URL unparseable: only scheme and host stay.
            (
                "GET https://bob:s3/cret@h.example/a",
                "GET https://h.example",
            ),
            (
                "GET https://bob:s3?cret@h.example/a",
                "GET https://h.example",
            ),
            (
                "GET https://bob:s3#cret@h.example/a",
                "GET https://h.example",
            ),
            // A URL inside a word, or after a tab or newline.
            (
                "connect jdbc:postgresql://bob:s3cret@db.example/app",
                "connect jdbc:postgresql://db.example/app",
            ),
            (
                "fetch url=https://bob:s3cret@h.example/a#t",
                "fetch url=https://h.example/a",
            ),
            (
                "fetch (https://bob:s3cret@h.example/)",
                "fetch (https://h.example/)",
            ),
            (
                "GET\thttps://bob:s3cret@h.example/a\nnext",
                "GET https://h.example/a next",
            ),
            // A scheme after a character of several bytes.
            (
                "GET \u{201c}https://bob:s3cret@h.example/a",
                "GET \u{201c}https://h.example/a",
            ),
            // A query or fragment before the URL.
            ("GET /cb?token=s3cret&next=https://h.example/", "GET /cb"),
            (
                "GET /cb#access_token=s3cret&u=https://h.example/",
                "GET /cb",
            ),
            (
                "GET h.example/cb#access_token=s3cret&u=https://h/",
                "GET h.example/cb",
            ),
            ("GET (/cb#access_token=s3cret&u=https://h/", "GET (/cb"),
            // A URL inside the query, and an `@` in what parses as a path.
            (
                "GET https://h.example/?next=https://bob:s3cret@x.example/#t",
                "GET https://h.example/",
            ),
            (
                "GET https://bob/s3cret@h.example/a",
                "GET https://h.example",
            ),
            // An `@` in a query or fragment.
            (
                "GET https://h.example/cb?email=a@b.example&token=s3cret",
                "GET https://h.example/cb",
            ),
            (
                "GET https://h.example/#email=a@b.example&access_token=s3cret",
                "GET https://h.example/",
            ),
        ] {
            assert_eq!(name("http.client", raw), want, "{raw}");
        }
        // With query strings kept, an `@` in the query still leaves only the host.
        for (raw, want) in [
            (
                "https://h.example/cb?email=a@b.example&token=s3cret",
                "https://b.example",
            ),
            (
                "https://h.example/#email=a@b.example&access_token=s3cret",
                "https://h.example/",
            ),
            (
                "https://h.example/cb?page=2#x",
                "https://h.example/cb?page=2",
            ),
        ] {
            assert_eq!(clean_urls(raw, false), want, "{raw}");
        }
        assert_eq!(
            name("ui.interaction.click", "body > button#slow"),
            "body > button#slow"
        );
        // A start far from the receive time is dropped.
        for off in [-31.0 * 86_400.0, 2.0 * 86_400.0, -1e13] {
            let items = parse(
                1,
                span(json!({}), "x", "x", now + off).as_bytes(),
                &ctx(false),
            );
            assert_eq!(items, Some(vec![]), "{off}");
        }
    }

    #[test]
    fn privacy_level_applies_to_span_attributes() {
        for dir in [
            "sentry-node-transaction",
            "sentry-node-span-v2",
            "sentry-browser-tracing-stream",
        ] {
            let spans = fixture(dir, false);
            let stored: String = spans
                .iter()
                .map(|s| format!("{} {}", s.name, s.attributes))
                .collect();
            for secret in [
                "u-17",
                "anna@example.com",
                "203.0.113.9",
                "s3cret",
                "keep-alive",
            ] {
                assert!(!stored.contains(secret), "{secret} in {dir}");
            }
            for s in &spans {
                let keys = s.attributes.as_object().unwrap();
                assert!(
                    keys.keys().all(|k| !k.starts_with("http.request.header.")),
                    "{dir}"
                );
                for col in COLUMNS {
                    assert!(!keys.contains_key(*col), "{col} in {dir}");
                }
            }
            let root = spans.iter().find(|s| s.is_segment).unwrap();
            assert!(root.attributes.get("user.id_hash").is_some(), "{dir}");
        }
        let spans = fixture("sentry-node-transaction", true);
        let root = spans.iter().find(|s| s.is_segment).unwrap();
        assert_eq!(root.attributes["user.email"], "anna@example.com");
        assert_eq!(
            root.attributes["url.full"],
            "http://127.0.0.1:41801/cart/42"
        );
    }

    #[test]
    fn browser_transactions_carry_web_vitals() {
        let spans = fixture("sentry-browser-tracing-static", false);
        let pageload = spans.iter().find(|s| s.op == "pageload").unwrap();
        assert_eq!(pageload.name, "/tracing.html");
        let m = pageload.measurements.as_ref().unwrap();
        let mut keys: Vec<&String> = m.as_object().unwrap().keys().collect();
        keys.sort();
        assert_eq!(keys, ["cls", "fcp", "lcp", "ttfb"]);
        assert!(m["cls"].as_f64().unwrap() < 1.0);
        let nav = spans.iter().find(|s| s.op == "navigation").unwrap();
        assert_eq!((nav.name.as_str(), nav.is_segment), ("/cart", true));
        // INP comes as a standalone segment of its own; the page is its `sentry.transaction`.
        let inp = spans
            .iter()
            .find(|s| s.op == "ui.interaction.click")
            .unwrap();
        assert!(inp.is_segment);
        assert_eq!(inp.measurements, Some(json!({ "inp": 320.0 })));
        assert_eq!(inp.attributes["sentry.transaction"], "/cart");
        assert!(
            spans.iter().all(|s| !s.name.contains('?')),
            "query strings are cut"
        );
    }

    #[test]
    fn streamed_browser_spans_carry_web_vitals_as_children() {
        let spans = fixture("sentry-browser-tracing-stream", false);
        let pageload = spans.iter().find(|s| s.op == "pageload").unwrap();
        assert_eq!(pageload.name, "/tracing.html");
        let m = pageload.measurements.as_ref().unwrap();
        assert!(m.get("fcp").is_some() && m.get("ttfb").is_some(), "{m}");
        let segment = Some(pageload.span_id.clone());
        let child = |op: &'static str| {
            spans
                .iter()
                .find(|s| s.op == op && s.segment_id == segment)
                .unwrap()
        };
        assert!(
            child("ui.webvital.lcp").measurements.as_ref().unwrap()["lcp"]
                .as_f64()
                .is_some()
        );
        assert!(
            child("ui.webvital.cls").measurements.as_ref().unwrap()["cls"]
                .as_f64()
                .is_some()
        );
        assert_eq!(
            child("ui.interaction.click").measurements,
            Some(json!({ "inp": 320.0 }))
        );
        assert_eq!(
            child("http.client").name,
            "POST http://localhost:5181/api/cart"
        );
        let nav = spans.iter().find(|s| s.op == "navigation").unwrap();
        assert_eq!(nav.name, "/cart");
    }

    #[test]
    fn standalone_v1_span_and_bad_input() {
        let inp = json!({
            "span_id": "AAAABBBBCCCCDDDD", "trace_id": "0123456789abcdef0123456789abcdef",
            "segment_id": "aaaabbbbccccdddd", "is_segment": true, "op": "ui.interaction.click",
            "description": "body > button", "start_timestamp": 1797932196.5, "timestamp": 1797932196.82,
            "measurements": { "inp": { "value": 320, "unit": "millisecond" }, "other": { "value": 1 } },
            "data": { "sentry.transaction": "/cart" }
        });
        let s = parse(1, inp.to_string().as_bytes(), &ctx(false)).unwrap();
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].span_id, "aaaabbbbccccdddd");
        assert!(
            (s[0].duration_ms - 320.0).abs() < 0.01,
            "{}",
            s[0].duration_ms
        );
        assert_eq!(s[0].measurements, Some(json!({ "inp": 320.0 })));
        // Without ids or a start time a span is dropped, the rest of the item stays.
        let items = json!({ "version": 2, "items": [
            { "span_id": "short", "trace_id": "0123456789abcdef0123456789abcdef", "start_timestamp": 1797932196.0 },
            { "span_id": "aaaabbbbccccdddd", "trace_id": "nope", "start_timestamp": 1797932196.0 },
            { "span_id": "aaaabbbbccccdddd", "trace_id": "0123456789abcdef0123456789abcdef" },
            { "span_id": "aaaabbbbccccdddd", "trace_id": "0123456789abcdef0123456789abcdef",
              "start_timestamp": 1797932197.0, "end_timestamp": 1797932196.0, "status": "error",
              "attributes": { "sentry.status.message": { "value": "Card declined!", "type": "string" } } }
        ]});
        let s = parse(1, items.to_string().as_bytes(), &ctx(false)).unwrap();
        assert_eq!(s.len(), 1);
        assert_eq!((s[0].duration_ms, s[0].status.as_str()), (0.0, "error"));
        assert!(parse(1, b"not json", &ctx(false)).is_none());
        assert!(parse(1, b"{\"x\": 1}", &ctx(false)).is_none());
        let no_trace = json!({ "type": "transaction", "contexts": {} });
        assert!(parse(1, no_trace.to_string().as_bytes(), &ctx(false)).is_none());
    }
}
