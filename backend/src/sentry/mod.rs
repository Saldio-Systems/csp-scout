//! Sentry SDK endpoints (ADR 0011, protocol notes in `docs/sentry/README.md`).
//!
//! Auth, decompression, CORS, rate limits and responses as the SDKs expect them.
//! Error events go through `pipeline` (#18), logs through `logs` (#19), sessions through
//! `sessions` and user feedback through `feedback` (#20), transactions and spans through `spans`
//! (#21), CSP reports sent to `/security/` through the normal CSP pipeline; other envelope items
//! are counted and dropped until their phase stores them (replays: #22, …).

pub mod envelope;
pub mod event;
pub mod feedback;
pub mod grouping;
pub mod logs;
pub mod pipeline;
pub mod releases;
pub mod sessions;
pub mod spans;
pub mod symbolicate;
pub mod upload;

use crate::AppState;
use crate::enrich::truncate;
use crate::ingest::{self, QueueFull, hex};
use axum::body::Bytes;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, RawQuery, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use base64::Engine;
use chrono::Utc;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tower_http::cors::{Any, CorsLayer};
use tower_http::decompression::RequestDecompressionLayer;

/// Applies to the decompressed body, so a zip bomb ends in `413`.
// shortcut: one cap for every envelope; per-item caps and a higher limit come with stored attachments and replays (#22, #24).
pub const BODY_LIMIT: usize = 10 * 1024 * 1024;

const SENTRY_ERROR: HeaderName = HeaderName::from_static("x-sentry-error");
const SENTRY_RATE_LIMITS: HeaderName = HeaderName::from_static("x-sentry-rate-limits");

/// Counters for `/metrics`. Labels come only from fixed lists, never from the client.
#[derive(Default)]
pub struct Stats {
    /// Received envelope items by data category.
    pub items: Mutex<BTreeMap<&'static str, u64>>,
    /// SDK `client_report` outcomes by (reason, category).
    pub discarded: Mutex<BTreeMap<(&'static str, &'static str), u64>>,
}

pub fn routes() -> Router<AppState> {
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods([Method::POST, Method::OPTIONS])
        .allow_headers([
            HeaderName::from_static("x-sentry-auth"),
            header::CONTENT_TYPE,
            header::CONTENT_ENCODING,
            header::AUTHORIZATION,
        ])
        // Without these the browser SDK cannot read the rate limits and keeps sending.
        .expose_headers([SENTRY_ERROR, SENTRY_RATE_LIMITS, header::RETRY_AFTER])
        .max_age(Duration::from_secs(86_400));
    Router::new()
        .route("/api/{project_id}/envelope/", post(envelope))
        .route("/api/{project_id}/store/", post(store))
        .route("/api/{project_id}/security/", post(security))
        .route("/api/{project_id}/csp-report/", post(security))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .layer(RequestDecompressionLayer::new())
        .layer(middleware::map_request(ignore_bogus_encoding))
        .layer(cors)
}

/// Some Ruby and Android SDKs send `Content-Encoding: UTF-8` or an empty value for a plain body.
async fn ignore_bogus_encoding(mut req: Request) -> Request {
    let bogus = req
        .headers()
        .get(header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().is_empty() || v.trim().eq_ignore_ascii_case("utf-8"));
    if bogus {
        req.headers_mut().remove(header::CONTENT_ENCODING);
    }
    req
}

/// `400`/`403` with the reason in `X-Sentry-Error`, which the SDKs log.
fn error(status: StatusCode, why: &'static str) -> Response {
    let mut r = (status, Json(json!({ "detail": why }))).into_response();
    r.headers_mut()
        .insert(SENTRY_ERROR, HeaderValue::from_static(why));
    r
}

/// The public key and, for the envelope `dsn`, the project id it names.
#[derive(Debug, PartialEq)]
struct Credentials {
    key: String,
    dsn_project: Option<String>,
}

/// Exactly one of `X-Sentry-Auth`, `Authorization: Sentry|Basic`, `?sentry_key=`.
/// The envelope header `dsn` (SDK `tunnel` option) counts only when the request carries none.
fn credentials(
    headers: &HeaderMap,
    query: Option<&str>,
    dsn: Option<&str>,
) -> Result<Credentials, &'static str> {
    let mut found = Vec::new();
    if let Some(v) = headers.get("x-sentry-auth") {
        found.push(sentry_auth(v.to_str().unwrap_or_default()));
    }
    if let Some(v) = headers.get(header::AUTHORIZATION) {
        let v = v.to_str().unwrap_or_default().trim();
        match v.split_once(' ') {
            Some((scheme, rest)) if scheme.eq_ignore_ascii_case("sentry") => {
                found.push(sentry_auth(rest));
            }
            Some((scheme, rest)) if scheme.eq_ignore_ascii_case("basic") => found.push(
                base64::engine::general_purpose::STANDARD
                    .decode(rest.trim())
                    .ok()
                    .and_then(|b| String::from_utf8(b).ok())
                    .and_then(|s| s.split(':').next().map(str::to_owned))
                    .filter(|k| !k.is_empty()),
            ),
            // Bearer and others belong to a proxy in front, not to Sentry.
            _ => {}
        }
    }
    if let Some(k) = url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .find(|(k, _)| k == "sentry_key")
    {
        found.push(Some(k.1.into_owned()));
    }
    match found.len() {
        0 => {}
        1 => {
            return found
                .pop()
                .flatten()
                .map(|key| Credentials {
                    key,
                    dsn_project: None,
                })
                .ok_or("invalid authorization");
        }
        _ => return Err("multiple authorization payloads"),
    }
    let dsn = url::Url::parse(dsn.ok_or("missing authorization information")?)
        .map_err(|_| "invalid dsn")?;
    let project = dsn
        .path_segments()
        .and_then(|mut p| p.rfind(|s| !s.is_empty()).map(str::to_owned));
    match (dsn.username(), project) {
        ("", _) | (_, None) => Err("invalid dsn"),
        (key, project) => Ok(Credentials {
            key: key.to_owned(),
            dsn_project: project,
        }),
    }
}

/// `Sentry sentry_version=7, sentry_key=…, sentry_client=…` (the `Sentry ` prefix is optional).
fn sentry_auth(v: &str) -> Option<String> {
    let v = v.trim();
    let v = match v.split_once(' ') {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("sentry") => rest,
        _ => v,
    };
    v.split(',')
        .filter_map(|p| p.split_once('='))
        .find(|(k, _)| k.trim() == "sentry_key")
        .map(|(_, v)| v.trim().to_owned())
        .filter(|k| !k.is_empty())
}

/// What every endpoint does first: credentials → project, and the reporter hash for rate limits.
async fn authorize(
    s: &AppState,
    project_id: &str,
    creds: Result<Credentials, &'static str>,
    headers: &HeaderMap,
    peer: SocketAddr,
) -> Result<(Arc<ingest::Project>, Vec<u8>, String), Response> {
    let ing = &s.ingest;
    let reject = |why| {
        ing.stats.rejected_key.fetch_add(1, Relaxed);
        Err(error(StatusCode::BAD_REQUEST, why))
    };
    let creds = match creds {
        Ok(c) => c,
        Err(why) => return reject(why),
    };
    if !ingest::valid_key(&creds.key) {
        return reject("invalid sentry_key");
    }
    let forbidden = |why| {
        ing.stats.rejected_key.fetch_add(1, Relaxed);
        Err(error(StatusCode::FORBIDDEN, why))
    };
    let project = match ing.project(&s.db, &creds.key).await {
        Ok(Some(p)) => p,
        Ok(None) => return forbidden("unknown or revoked key"),
        Err(e) => {
            ing.warned
                .warn(|| tracing::warn!(error = %e, "ingest key lookup failed"));
            return Err(StatusCode::SERVICE_UNAVAILABLE.into_response());
        }
    };
    let id = project.id.to_string();
    if project_id != id || creds.dsn_project.is_some_and(|p| p != id) {
        return forbidden("project id does not match the key");
    }
    let reporter = ing.reporter(ingest::client_ip(headers, peer), Utc::now());
    Ok((project, reporter, creds.key))
}

/// Seconds until the current one-minute window ends.
fn window_left() -> u64 {
    60 - Utc::now().timestamp().rem_euclid(60) as u64
}

/// Counts the items per category in fixed one-minute windows (as `/r/`) and returns the
/// categories over their limit. The per-IP counter is shared with `/r/`. Fails open.
async fn limited(
    s: &AppState,
    reporter: &[u8],
    key: &str,
    counts: &BTreeMap<&'static str, u64>,
) -> Vec<&'static str> {
    if counts.is_empty() {
        return vec![];
    }
    let minute = Utc::now().timestamp() / 60;
    let ip_key = format!("rl:ip:{}:{minute}", hex(reporter));
    let mut pipe = redis::pipe();
    pipe.incr(&ip_key, 1).expire(&ip_key, 120).ignore();
    for (cat, n) in counts {
        let k = format!("rl:s:{key}:{cat}:{minute}");
        pipe.incr(&k, *n).expire(&k, 120).ignore();
    }
    let mut conn = s.valkey.clone();
    let res = tokio::time::timeout(
        Duration::from_millis(250),
        pipe.query_async::<Vec<u64>>(&mut conn),
    )
    .await;
    let cfg = &s.ingest.cfg;
    match res {
        Ok(Ok(v)) if v.first().is_some_and(|ip| *ip > cfg.ip_limit) => {
            counts.keys().copied().collect()
        }
        Ok(Ok(v)) => counts
            .keys()
            .zip(v.iter().skip(1))
            .filter(|(_, n)| **n > cfg.sentry_limit)
            .map(|(c, _)| *c)
            .collect(),
        Ok(Err(e)) => {
            s.ingest
                .warned
                .warn(|| tracing::warn!(error = %e, "rate limit check failed, accepting"));
            vec![]
        }
        Err(_) => {
            s.ingest
                .warned
                .warn(|| tracing::warn!("rate limit check timed out, accepting"));
            vec![]
        }
    }
}

/// `429` when nothing in the request got through, else `200`; the SDKs honor the header on both.
fn respond(id: Option<&str>, counted: usize, limited: &[&str], retry_after: u64) -> Response {
    let body = id.map_or_else(|| json!({}), |id| json!({ "id": id }));
    if limited.is_empty() {
        return Json(body).into_response();
    }
    let status = if limited.len() == counted {
        StatusCode::TOO_MANY_REQUESTS
    } else {
        StatusCode::OK
    };
    let mut r = (status, Json(body)).into_response();
    let h = r.headers_mut();
    h.insert(header::RETRY_AFTER, HeaderValue::from(retry_after));
    let limits = format!("{retry_after}:{}:key", limited.join(";"));
    h.insert(
        SENTRY_RATE_LIMITS,
        HeaderValue::from_str(&limits).expect("categories are ASCII"),
    );
    r
}

/// An `event_id` as the SDKs send it (32 hex, or a UUID with dashes); anything else is not echoed.
fn event_id(v: Option<&Value>) -> Option<&str> {
    v.and_then(Value::as_str)
        .filter(|id| (32..=36).contains(&id.len()))
        .filter(|id| id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
}

pub async fn envelope(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let env = match envelope::parse(&body) {
        Ok(e) => e,
        Err(why) => {
            s.ingest.stats.rejected_body.fetch_add(1, Relaxed);
            return error(StatusCode::BAD_REQUEST, why);
        }
    };
    let dsn = env.header.get("dsn").and_then(Value::as_str);
    let creds = credentials(&headers, query.as_deref(), dsn);
    let (project, reporter, key) = match authorize(&s, &project_id, creds, &headers, peer).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let mut counts = BTreeMap::new();
    for item in &env.items {
        let cat = envelope::category(&item.ty);
        *s.sentry.items.lock().unwrap().entry(cat).or_default() += 1;
        match cat {
            "internal" => {
                if item.ty == "client_report" {
                    client_report(&s.sentry, item.payload);
                }
            }
            _ => *counts.entry(cat).or_default() += 1,
        }
    }
    let mut limited = limited(&s, &reporter, &key, &counts).await;
    if !limited.is_empty() {
        s.ingest.stats.rejected_rate.fetch_add(1, Relaxed);
    }
    for (ty, cat, queue) in [
        ("event", "error", &s.errors),
        ("log", "log_item", &s.logs),
        ("transaction", "transaction", &s.spans),
        ("span", "span", &s.spans),
        ("session", "session", &s.sessions),
        ("sessions", "session", &s.sessions),
        ("user_report", "feedback", &s.feedback),
    ] {
        if !limited.contains(&cat) {
            let items = env.items.iter().filter(|i| i.ty == ty);
            if !enqueue(queue, &project, items.map(|i| i.payload)) {
                limited.push(cat);
            }
        }
    }
    if !limited.contains(&"feedback")
        && !enqueue_feedback(&s.feedback, &project, &env, limited.contains(&"attachment"))
    {
        limited.push("feedback");
    }
    respond(
        event_id(env.header.get("event_id")),
        counts.len(),
        &limited,
        window_left(),
    )
}

/// Deprecated single-event endpoint: the body is the event JSON.
pub async fn store(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(Value::Object(event)) = serde_json::from_slice::<Value>(&body) else {
        s.ingest.stats.rejected_body.fetch_add(1, Relaxed);
        return error(StatusCode::BAD_REQUEST, "event is not a JSON object");
    };
    let creds = credentials(&headers, query.as_deref(), None);
    let (project, reporter, key) = match authorize(&s, &project_id, creds, &headers, peer).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let cat = match event.get("type").and_then(Value::as_str) {
        Some("transaction") => "transaction",
        _ => "error",
    };
    *s.sentry.items.lock().unwrap().entry(cat).or_default() += 1;
    let mut limited = limited(&s, &reporter, &key, &BTreeMap::from([(cat, 1)])).await;
    if !limited.is_empty() {
        s.ingest.stats.rejected_rate.fetch_add(1, Relaxed);
    } else {
        let queue = if cat == "error" { &s.errors } else { &s.spans };
        if !enqueue(queue, &project, [&body[..]].into_iter()) {
            limited.push(cat);
        }
    }
    respond(event_id(event.get("event_id")), 1, &limited, window_left())
}

/// Hands item payloads to a pipeline (errors, logs, spans). False when its queue is full, which the
/// SDK learns as a rate limit for that category (ADR 0011).
fn enqueue<'a>(
    queue: &pipeline::Queue,
    project: &ingest::Project,
    payloads: impl Iterator<Item = &'a [u8]>,
) -> bool {
    let received_at = Utc::now();
    payloads.into_iter().all(|p| {
        let raw = pipeline::Raw {
            project_id: project.id,
            identified: project.identified,
            received_at,
            payload: p.to_vec(),
            attachment: None,
        };
        queue.push(raw).is_ok()
    })
}

/// The envelope's `feedback` item with the first image attachment as its screenshot, unless
/// attachments are rate limited. False when the queue is full.
fn enqueue_feedback(
    queue: &pipeline::Queue,
    project: &ingest::Project,
    env: &envelope::Envelope,
    no_attachments: bool,
) -> bool {
    let Some(item) = env.items.iter().find(|i| i.ty == "feedback") else {
        return true;
    };
    let shot = env
        .items
        .iter()
        .filter(|i| !no_attachments && i.ty == "attachment")
        .map(|i| i.payload)
        .find(|p| p.len() <= feedback::SCREENSHOT_LIMIT && feedback::image_type(p).is_some());
    let raw = pipeline::Raw {
        project_id: project.id,
        identified: project.identified,
        received_at: Utc::now(),
        payload: item.payload.to_vec(),
        attachment: shot.map(<[u8]>::to_vec),
    };
    queue.push(raw).is_ok()
}

/// CSP reports in Sentry's report-uri format (`/security/?sentry_key=…`), stored like `/r/` reports.
pub async fn security(
    State(s): State<AppState>,
    Path(project_id): Path<String>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let creds = credentials(&headers, query.as_deref(), None);
    let (project, reporter, key) = match authorize(&s, &project_id, creds, &headers, peer).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    // Same per-report cap as `/r/`: CSP reports are small.
    if body.len() > ingest::BODY_LIMIT {
        s.ingest.stats.rejected_body.fetch_add(1, Relaxed);
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }
    let reports = match ingest::parse::parse(&body) {
        Ok(r) => r,
        Err(why) => {
            s.ingest.stats.rejected_body.fetch_add(1, Relaxed);
            return error(StatusCode::BAD_REQUEST, why);
        }
    };
    let n = reports.len() as u64;
    *s.sentry
        .items
        .lock()
        .unwrap()
        .entry("security")
        .or_default() += n;
    let counts = BTreeMap::from([("security", n.max(1))]);
    let limited = limited(&s, &reporter, &key, &counts).await;
    if !limited.is_empty() {
        s.ingest.stats.rejected_rate.fetch_add(1, Relaxed);
        return respond(None, 1, &limited, window_left());
    }
    // The raw query holds `sentry_key`, which must not become a tag: read only what Sentry defines.
    let mut sender = ingest::Sender::from_request(&headers, None);
    for (k, v) in url::form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        match k.as_ref() {
            "sentry_environment" => sender.env = truncate(v.trim(), 64),
            "sentry_release" => sender.release = truncate(v.trim(), 128),
            _ => {}
        }
    }
    match s
        .ingest
        .enqueue(&project, reports, Utc::now(), &reporter, &sender)
    {
        Ok(()) => Json(json!({})).into_response(),
        // ADR 0011: a full queue is a rate limit for that category.
        Err(QueueFull) => respond(None, 1, &["security"], 10),
    }
}

const CATEGORIES: &[&str] = &[
    "default",
    "error",
    "transaction",
    "monitor",
    "span",
    "log_item",
    "log_byte",
    "security",
    "attachment",
    "session",
    "replay",
    "feedback",
    "trace_metric",
    "profile",
    "profile_chunk",
    "internal",
];

const REASONS: &[&str] = &[
    "queue_overflow",
    "cache_overflow",
    "buffer_overflow",
    "ratelimit_backoff",
    "network_error",
    "sample_rate",
    "before_send",
    "event_processor",
    "send_error",
    "internal_sdk_error",
    "insufficient_data",
    "backpressure",
];

fn known(list: &'static [&'static str], v: Option<&str>) -> &'static str {
    v.and_then(|v| list.iter().find(|k| **k == v).copied())
        .unwrap_or("other")
}

/// `{"discarded_events": [{"reason": "before_send", "category": "error", "quantity": 2}]}`
/// (older SDKs also send `rate_limited_events`, `filtered_events`, `filtered_sampling_events`).
fn client_report(stats: &Stats, payload: &[u8]) {
    let Ok(Value::Object(report)) = serde_json::from_slice(payload) else {
        return;
    };
    let mut discarded = stats.discarded.lock().unwrap();
    for (field, reason) in [
        ("discarded_events", None),
        ("rate_limited_events", Some("ratelimit_backoff")),
        ("filtered_events", Some("event_processor")),
        ("filtered_sampling_events", Some("sample_rate")),
    ] {
        for e in report
            .get(field)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let reason =
                reason.unwrap_or_else(|| known(REASONS, e.get("reason").and_then(Value::as_str)));
            let category = known(CATEGORIES, e.get("category").and_then(Value::as_str));
            let quantity = e.get("quantity").and_then(Value::as_u64).unwrap_or(0);
            let n = discarded.entry((reason, category)).or_default();
            *n = n.saturating_add(quantity);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "AbCdEfGhIjKlMnOpQrStUvWxYz012345";

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, HeaderValue::from_str(v).unwrap());
        }
        h
    }

    fn key(c: Result<Credentials, &str>) -> Result<String, &str> {
        c.map(|c| c.key)
    }

    #[test]
    fn credentials_from_each_source() {
        let none = HeaderMap::new();
        // Query, as the browser SDK sends it (captured fixture request).
        let q = format!(
            "sentry_version=7&sentry_key={KEY}&sentry_client=sentry.javascript.browser%2F11.27.0"
        );
        assert_eq!(key(credentials(&none, Some(&q), None)), Ok(KEY.into()));
        let xsa =
            format!("Sentry sentry_version=7, sentry_client=raven-python/1.0, sentry_key={KEY}");
        assert_eq!(
            key(credentials(
                &headers(&[("x-sentry-auth", &xsa)]),
                None,
                None
            )),
            Ok(KEY.into())
        );
        let bare = format!("sentry_key={KEY},sentry_version=7");
        assert_eq!(
            key(credentials(
                &headers(&[("x-sentry-auth", &bare)]),
                None,
                None
            )),
            Ok(KEY.into())
        );
        assert_eq!(
            key(credentials(
                &headers(&[("authorization", &xsa)]),
                None,
                None
            )),
            Ok(KEY.into())
        );
        let basic = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!("{KEY}:"))
        );
        assert_eq!(
            key(credentials(
                &headers(&[("authorization", &basic)]),
                None,
                None
            )),
            Ok(KEY.into())
        );
        // tunnel: only the envelope header names key and project.
        let dsn = format!("https://{KEY}@scout.example.com/42");
        assert_eq!(
            credentials(&none, None, Some(&dsn)),
            Ok(Credentials {
                key: KEY.into(),
                dsn_project: Some("42".into())
            })
        );
    }

    #[test]
    fn credentials_rejected() {
        let none = HeaderMap::new();
        assert_eq!(
            credentials(&none, None, None),
            Err("missing authorization information")
        );
        let q = format!("sentry_key={KEY}");
        let xsa = format!("Sentry sentry_key={KEY}");
        assert_eq!(
            credentials(&headers(&[("x-sentry-auth", &xsa)]), Some(&q), None),
            Err("multiple authorization payloads")
        );
        assert_eq!(
            credentials(
                &headers(&[("x-sentry-auth", &xsa), ("authorization", &xsa)]),
                None,
                None
            ),
            Err("multiple authorization payloads")
        );
        assert_eq!(
            credentials(
                &headers(&[("x-sentry-auth", "Sentry sentry_version=7")]),
                None,
                None
            ),
            Err("invalid authorization")
        );
        assert_eq!(
            credentials(&none, None, Some("https://scout.example.com/42")),
            Err("invalid dsn")
        );
        // A bearer token for a proxy in front is not Sentry auth.
        assert_eq!(
            credentials(&headers(&[("authorization", "Bearer abc")]), None, None),
            Err("missing authorization information")
        );
    }

    #[test]
    fn rate_limit_response() {
        let r = respond(Some("ab"), 2, &["error", "session"], 17);
        assert_eq!(r.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(r.headers()[SENTRY_RATE_LIMITS], "17:error;session:key");
        assert_eq!(r.headers()[header::RETRY_AFTER], "17");
        // Partly limited: the rest got through, the header still tells the SDK to back off.
        let r = respond(None, 2, &["error"], 5);
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()[SENTRY_RATE_LIMITS], "5:error:key");
        assert!(
            respond(None, 1, &[], 5)
                .headers()
                .get(SENTRY_RATE_LIMITS)
                .is_none()
        );
    }

    #[test]
    fn event_ids() {
        let id = json!("1808dddabd284e4caa58090f4b5edcb0");
        assert_eq!(event_id(Some(&id)), id.as_str());
        assert_eq!(event_id(Some(&json!("<script>"))), None);
        assert_eq!(event_id(Some(&json!(7))), None);
    }

    #[test]
    fn client_report_counts_with_fixed_labels() {
        let stats = Stats::default();
        let e = envelope::parse(include_bytes!(
            "../../tests/fixtures/sentry-browser-client-report.envelope"
        ))
        .unwrap();
        client_report(&stats, e.items[0].payload);
        client_report(
            &stats,
            br#"{"discarded_events":[{"reason":"x\"}evil","category":"nope","quantity":3}],"rate_limited_events":[{"category":"error","quantity":1}]}"#,
        );
        client_report(&stats, b"not json");
        let d = stats.discarded.lock().unwrap();
        assert_eq!(d[&("before_send", "error")], 2);
        assert_eq!(d[&("other", "other")], 3);
        assert_eq!(d[&("ratelimit_backoff", "error")], 1);
    }
}
