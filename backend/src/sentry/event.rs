//! Normalises a Sentry error event (`event` item or `/store/` body) into what is stored:
//! hot columns plus a whitelisted copy of the event with the project's privacy level applied
//! (ADR 0015). Fields not copied here are never stored.

use super::grouping;
use crate::enrich::{self, MAX_URL, truncate};
use chrono::{DateTime, TimeDelta, Utc};
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Map, Value, json};
use sha2::Sha256;

pub struct Ctx<'a> {
    /// Privacy level `identified`: user id, e-mail and username stay readable.
    pub identified: bool,
    /// `KEEP_QUERY_STRINGS` unset: query strings are removed from every URL.
    pub strip_query: bool,
    /// Key for the stable `user.id` HMAC (settings `user_secret`).
    pub user_secret: &'a [u8],
    pub received_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct ErrorEvent {
    pub project_id: i64,
    /// `error`, or `feedback` for user feedback (ADR 0024).
    pub report_type: &'static str,
    pub event_id: String,
    pub received_at: DateTime<Utc>,
    pub occurred_at: DateTime<Utc>,
    pub level: &'static str,
    pub platform: String,
    pub release: String,
    pub environment: String,
    pub browser: String,
    pub os: String,
    pub trace_id: Option<String>,
    pub replay_id: Option<String>,
    pub user_hash: Option<Vec<u8>>,
    pub title: String,
    pub culprit: String,
    pub hash: Vec<u8>,
    pub data: Value,
}

const LEVELS: &[&str] = &["fatal", "error", "warning", "info", "debug"];
const MAX_FRAMES: usize = 250;
/// Context fields kept under `strict`: Sentry's documented technical fields, none personal.
const STRICT_CONTEXTS: &[(&str, &[&str])] = &[
    ("browser", &["name", "version"]),
    ("os", &["name", "version", "build", "kernel_version"]),
    ("device", &["family", "model", "brand", "arch", "simulator"]),
    ("runtime", &["name", "version"]),
    ("app", &["app_name", "app_version", "app_build"]),
    ("culture", &["locale", "timezone"]),
    ("trace", &["trace_id", "span_id", "op", "status"]),
    ("replay", &["replay_id"]),
];
const MAX_BREADCRUMBS: usize = 100;
/// Breadcrumb data keys kept under `strict`: what the SDK records for fetch, XHR and navigation.
const STRICT_BREADCRUMB_DATA: &[&str] = &["url", "from", "to", "method", "status_code"];
const MAX_TAGS: usize = 50;

pub fn level(v: &Value) -> &'static str {
    match v.as_str().map(str::to_ascii_lowercase).as_deref() {
        Some("warn") => "warning",
        Some("critical") => "fatal",
        Some("log") => "info",
        Some(l) => LEVELS.iter().find(|x| **x == l).copied().unwrap_or("error"),
        None => "error",
    }
}

/// Priority from the level until someone sets it by hand (ADR 0013).
pub fn priority(level: &str) -> &'static str {
    match level {
        "fatal" | "error" => "high",
        "warning" => "medium",
        _ => "low",
    }
}

pub(super) fn text(v: &Value, max: usize) -> Option<String> {
    match v {
        Value::String(s) => Some(truncate(s, max)),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
    .filter(|s| !s.is_empty())
}

fn put(o: &mut Map<String, Value>, key: &str, v: Option<impl Into<Value>>) {
    if let Some(v) = v {
        o.insert(key.into(), v.into());
    }
}

pub(super) fn hex_id(v: &Value) -> Option<String> {
    let s: String = v.as_str()?.chars().filter(|c| *c != '-').collect();
    (s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())).then(|| s.to_ascii_lowercase())
}

pub(super) fn timestamp(v: &Value) -> Option<DateTime<Utc>> {
    match v {
        Value::Number(n) => DateTime::from_timestamp_micros((n.as_f64()? * 1e6) as i64),
        Value::String(s) => DateTime::parse_from_rfc3339(s)
            .or_else(|_| DateTime::parse_from_rfc3339(&format!("{s}Z")))
            .ok()
            .map(|t| t.to_utc()),
        _ => None,
    }
}

pub fn normalize(project_id: i64, raw: &Value, ctx: &Ctx) -> ErrorEvent {
    let url = |v: &Value| v.as_str().map(|u| enrich::clean_or_cut(u, ctx.strip_query));
    let mut o = Map::new();
    let event_id = hex_id(&raw["event_id"]).unwrap_or_else(random_id);
    // A clock far ahead would keep the issue "last seen" in the future.
    let occurred_at = timestamp(&raw["timestamp"])
        .filter(|t| *t <= ctx.received_at + TimeDelta::minutes(1))
        .unwrap_or(ctx.received_at);
    let level = level(&raw["level"]);
    let platform = text(&raw["platform"], 32).unwrap_or_else(|| "other".into());
    let release = text(&raw["release"], 200).unwrap_or_default();
    let environment = text(&raw["environment"], 64).unwrap_or_default();
    o.insert("event_id".into(), json!(event_id));
    o.insert("timestamp".into(), json!(occurred_at));
    o.insert("level".into(), json!(level));
    o.insert("platform".into(), json!(platform));
    for (key, max) in [("dist", 64), ("transaction", 200), ("logger", 64)] {
        put(&mut o, key, text(&raw[key], max));
    }
    put(
        &mut o,
        "release",
        Some(&release).filter(|r| !r.is_empty()).cloned(),
    );
    put(
        &mut o,
        "environment",
        Some(&environment).filter(|e| !e.is_empty()).cloned(),
    );

    let message = [
        &raw["logentry"]["formatted"],
        &raw["logentry"]["message"],
        &raw["message"]["formatted"],
        &raw["message"]["message"],
        &raw["message"],
    ]
    .into_iter()
    .find_map(|m| text(m, 8192));
    put(&mut o, "message", message);

    let exceptions = match &raw["exception"] {
        Value::Array(v) => Some(v),
        e => e["values"].as_array(),
    };
    let exceptions: Vec<Value> = last(exceptions, 10)
        .iter()
        .map(|e| exception(e, ctx, &url))
        .collect();
    if !exceptions.is_empty() {
        o.insert("exception".into(), json!({ "values": exceptions }));
    }

    let crumbs = match &raw["breadcrumbs"] {
        Value::Array(v) => Some(v),
        b => b["values"].as_array(),
    };
    let crumbs: Vec<Value> = last(crumbs, MAX_BREADCRUMBS)
        .iter()
        .map(|b| breadcrumb(b, ctx, &url))
        .collect();
    if !crumbs.is_empty() {
        o.insert("breadcrumbs".into(), json!({ "values": crumbs }));
    }

    let tags = tags(&raw["tags"]);
    if !tags.is_empty() {
        o.insert("tags".into(), Value::Object(tags));
    }
    if ctx.identified {
        for key in ["contexts", "extra"] {
            if let Value::Object(m) = &raw[key] {
                o.insert(key.into(), Value::Object(m.clone()));
            }
        }
    } else {
        // strict (ADR 0015): contexts and extra are free-form (app state, device names), so only
        // known technical fields survive, as scalars; extra is dropped.
        let mut contexts = Map::new();
        for (name, fields) in STRICT_CONTEXTS {
            let mut m = Map::new();
            for f in *fields {
                put(&mut m, f, text(&raw["contexts"][name][f], 128));
            }
            if !m.is_empty() {
                contexts.insert((*name).into(), Value::Object(m));
            }
        }
        if !contexts.is_empty() {
            o.insert("contexts".into(), Value::Object(contexts));
        }
    }
    let fingerprint: Vec<Value> = raw["fingerprint"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| text(f, 200))
        .take(10)
        .map(Value::String)
        .collect();
    if !fingerprint.is_empty() {
        o.insert("fingerprint".into(), Value::Array(fingerprint));
    }

    // Request: URL and method only. Headers, cookies, body and IP are never stored (ADR 0015);
    // the user agent is reduced to browser and OS first.
    let req = &raw["request"];
    let ua = header(&req["headers"], "user-agent");
    let mut request = Map::new();
    put(&mut request, "url", url(&req["url"]));
    put(&mut request, "method", text(&req["method"], 16));
    if !ctx.strip_query {
        put(
            &mut request,
            "query_string",
            text(&req["query_string"], MAX_URL),
        );
    }
    if !request.is_empty() {
        o.insert("request".into(), Value::Object(request));
    }

    let user_id = text(&raw["user"]["id"], 128);
    let user_hash = user_id
        .as_deref()
        .map(|id| user_hash(ctx.user_secret, project_id, id));
    let mut user = Map::new();
    if ctx.identified {
        put(&mut user, "id", user_id);
        put(&mut user, "email", text(&raw["user"]["email"], 256));
        put(&mut user, "username", text(&raw["user"]["username"], 128));
    } else {
        put(
            &mut user,
            "id_hash",
            user_hash.as_deref().map(crate::ingest::hex),
        );
    }
    if !user.is_empty() {
        o.insert("user".into(), Value::Object(user));
    }

    let mut sdk = Map::new();
    put(&mut sdk, "name", text(&raw["sdk"]["name"], 64));
    put(&mut sdk, "version", text(&raw["sdk"]["version"], 32));
    if !sdk.is_empty() {
        o.insert("sdk".into(), Value::Object(sdk));
    }
    let images: Vec<Value> = raw["debug_meta"]["images"]
        .as_array()
        .into_iter()
        .flatten()
        .take(100)
        .map(|i| {
            let mut m = Map::new();
            put(&mut m, "type", text(&i["type"], 32));
            put(&mut m, "code_file", url(&i["code_file"]));
            put(&mut m, "debug_id", text(&i["debug_id"], 64));
            Value::Object(m)
        })
        .collect();
    if !images.is_empty() {
        o.insert("debug_meta".into(), json!({ "images": images }));
    }

    let contexts = &raw["contexts"];
    let browser = match ua.as_deref() {
        Some(ua) => enrich::browser(ua).to_owned(),
        None => text(&contexts["browser"]["name"], 64).unwrap_or_default(),
    };
    let os = match ua.as_deref() {
        Some(ua) => enrich::os(ua).to_owned(),
        None => text(&contexts["os"]["name"], 64).unwrap_or_default(),
    };
    let data = Value::Object(o);
    ErrorEvent {
        project_id,
        report_type: "error",
        event_id,
        received_at: ctx.received_at,
        occurred_at,
        level,
        platform,
        release,
        environment,
        browser,
        os,
        trace_id: text(&contexts["trace"]["trace_id"], 64),
        replay_id: text(&contexts["replay"]["replay_id"], 64),
        user_hash,
        title: grouping::title(&data),
        culprit: grouping::culprit(&data),
        hash: grouping::hash(&data),
        data,
    }
}

/// Stable `user.id` HMAC per project (ADR 0018): the same user counts once, across days.
pub(super) fn user_hash(secret: &[u8], project_id: i64, id: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("HMAC takes any key");
    mac.update(&project_id.to_le_bytes());
    mac.update(id.as_bytes());
    mac.finalize().into_bytes()[..16].to_vec()
}

/// The last `n` entries: the newest exceptions, breadcrumbs and frames matter most.
fn last(v: Option<&Vec<Value>>, n: usize) -> &[Value] {
    v.map_or(&[], |v| &v[v.len().saturating_sub(n)..])
}

/// Headers come as an object or as a list of pairs.
fn header(headers: &Value, name: &str) -> Option<String> {
    let found = match headers {
        Value::Object(m) => m
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v),
        Value::Array(pairs) => pairs.iter().find_map(|p| {
            p[0].as_str()
                .is_some_and(|k| k.eq_ignore_ascii_case(name))
                .then(|| &p[1])
        }),
        _ => None,
    };
    found.and_then(|v| text(v, 512))
}

fn tags(v: &Value) -> Map<String, Value> {
    let pairs: Vec<(&str, &Value)> = match v {
        Value::Object(m) => m.iter().map(|(k, v)| (k.as_str(), v)).collect(),
        Value::Array(a) => a
            .iter()
            .filter_map(|p| Some((p[0].as_str()?, &p[1])))
            .collect(),
        _ => vec![],
    };
    pairs
        .into_iter()
        .filter(|(k, _)| (1..=64).contains(&k.len()))
        .filter_map(|(k, v)| Some((k.to_owned(), Value::String(text(v, 200)?))))
        .take(MAX_TAGS)
        .collect()
}

fn exception(e: &Value, ctx: &Ctx, url: &impl Fn(&Value) -> Option<String>) -> Value {
    let mut o = Map::new();
    put(&mut o, "type", text(&e["type"], 256));
    put(&mut o, "value", text(&e["value"], 4096));
    put(&mut o, "module", text(&e["module"], 256));
    let m = &e["mechanism"];
    if m.is_object() {
        let mut mech = Map::new();
        put(&mut mech, "type", text(&m["type"], 64));
        for key in ["handled", "synthetic"] {
            put(&mut mech, key, m[key].as_bool());
        }
        for key in ["exception_id", "parent_id"] {
            put(&mut mech, key, m[key].as_u64());
        }
        o.insert("mechanism".into(), Value::Object(mech));
    }
    // Callee last: when there are too many, the oldest callers go.
    let frames: Vec<Value> = last(e["stacktrace"]["frames"].as_array(), MAX_FRAMES)
        .iter()
        .map(|f| frame(f, ctx, url))
        .collect();
    if !frames.is_empty() {
        o.insert("stacktrace".into(), json!({ "frames": frames }));
    }
    Value::Object(o)
}

fn frame(f: &Value, ctx: &Ctx, url: &impl Fn(&Value) -> Option<String>) -> Value {
    let mut o = Map::new();
    // A browser filename is the script URL and can carry tokens in its query.
    let name = &f["filename"];
    let cleaned = name.as_str().filter(|n| n.contains("://")).and(url(name));
    put(&mut o, "filename", cleaned.or_else(|| text(name, 512)));
    for key in [
        "function",
        "module",
        "package",
        "platform",
        "instruction_addr",
    ] {
        put(&mut o, key, text(&f[key], 512));
    }
    put(&mut o, "abs_path", url(&f["abs_path"]));
    for key in ["lineno", "colno"] {
        put(&mut o, key, f[key].as_u64());
    }
    put(&mut o, "context_line", text(&f["context_line"], 512));
    for key in ["pre_context", "post_context"] {
        if let Some(lines) = f[key].as_array() {
            let lines: Vec<Value> = lines
                .iter()
                .take(10)
                .map(|l| json!(text(l, 512).unwrap_or_default()))
                .collect();
            o.insert(key.into(), Value::Array(lines));
        }
    }
    // Local variables hold user data more often than not.
    if ctx.identified && f["vars"].is_object() {
        o.insert("vars".into(), f["vars"].clone());
    }
    let vendored = ["filename", "abs_path"]
        .iter()
        .any(|k| f[k].as_str().is_some_and(|p| p.contains("node_modules/")));
    let in_app = !vendored && f["in_app"].as_bool().unwrap_or(true);
    o.insert("in_app".into(), json!(in_app));
    Value::Object(o)
}

fn breadcrumb(b: &Value, ctx: &Ctx, url: &impl Fn(&Value) -> Option<String>) -> Value {
    let mut o = Map::new();
    if let Some(t) = timestamp(&b["timestamp"]) {
        o.insert("timestamp".into(), json!(t));
    }
    for key in ["type", "category", "level"] {
        put(&mut o, key, text(&b[key], 64));
    }
    put(&mut o, "message", text(&b["message"], 1024));
    if let Value::Object(data) = &b["data"] {
        let mut d = Map::new();
        // strict: data is free-form (form input, payloads), so only the SDK's request fields stay.
        let keep = |k: &str| ctx.identified || STRICT_BREADCRUMB_DATA.contains(&k);
        for (k, v) in data.iter().filter(|(k, _)| keep(k)).take(20) {
            let v = match k.as_str() {
                "url" | "from" | "to" => url(v).map(Value::String),
                _ if v.is_object() || v.is_array() => None,
                _ => text(v, 512).map(Value::String),
            };
            put(&mut d, k, v);
        }
        if !d.is_empty() {
            o.insert("data".into(), Value::Object(d));
        }
    }
    Value::Object(o)
}

fn random_id() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("OS random number generator");
    crate::ingest::hex(&b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(identified: bool) -> Ctx<'static> {
        Ctx {
            identified,
            strip_query: true,
            user_secret: b"user-secret",
            received_at: DateTime::parse_from_rfc3339("2026-12-14T16:02:30Z")
                .unwrap()
                .to_utc(),
        }
    }

    fn raw() -> Value {
        json!({
            "event_id": "1808DDDA-BD28-4E4C-AA58-090F4B5EDCB0",
            "timestamp": 1797264149.15,
            "level": "warn",
            "platform": "javascript",
            "release": "shop@1.2.0",
            "environment": "prod",
            "tags": [["page", "checkout"], ["n", 3]],
            "user": { "id": "u-17", "email": "anna@example.com", "username": "anna",
                      "ip_address": "203.0.113.9" },
            "request": { "url": "https://shop.example.com/cart?token=s3cret#x", "method": "GET",
                         "query_string": "token=s3cret", "cookies": "sid=abc",
                         "headers": { "User-Agent": "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36",
                                      "Cookie": "sid=abc", "Authorization": "Bearer t" },
                         "data": { "password": "hunter2" } },
            "breadcrumbs": { "values": [
                { "timestamp": 1797264140.0, "category": "fetch",
                  "data": { "url": "https://api.example.com/u?email=anna@example.com", "status_code": 500,
                            "nested": { "x": 1 }, "input": "anna" } }
            ] },
            "exception": { "values": [ { "type": "TypeError", "value": "x is undefined",
                "stacktrace": { "frames": [
                    { "filename": "/node_modules/vue/dist/vue.js", "function": "callWithErrorHandling", "lineno": 9, "in_app": true },
                    { "filename": "https://shop.example.com/x.js?sig=s3cret", "function": "f", "lineno": 1 },
                    { "filename": "/src/cart.js", "abs_path": "https://shop.example.com/src/cart.js?v=3",
                      "function": "addItem", "lineno": 12, "colno": 4, "vars": { "card": "4111" } }
                ] } } ] },
            "contexts": { "trace": { "trace_id": "477f09cadbe54c2c8bc63edeaeeda167" },
                "device": { "model": "iPhone15,2", "name": "annas-phone" },
                "state": { "state": { "value": { "email": "anna@example.com" } } } },
            "extra": { "owner": "anna" },
            "server_name": "db-7.internal"
        })
    }

    #[test]
    fn strict_keeps_no_personal_data() {
        let e = normalize(3, &raw(), &ctx(false));
        let stored = e.data.to_string();
        for secret in [
            "anna",
            "203.0.113.9",
            "s3cret",
            "sid=abc",
            "Bearer",
            "hunter2",
            "4111",
            "db-7",
            "u-17",
        ] {
            assert!(!stored.contains(secret), "{secret} in {stored}");
        }
        assert_eq!(e.data["user"]["id_hash"].as_str().map(str::len), Some(32));
        assert_eq!(e.data["contexts"]["device"]["model"], "iPhone15,2");
        assert_eq!(
            e.data["contexts"]["trace"]["trace_id"],
            "477f09cadbe54c2c8bc63edeaeeda167"
        );
        assert_eq!(e.data["request"]["url"], "https://shop.example.com/cart");
        assert_eq!(
            e.data["breadcrumbs"]["values"][0]["data"]["url"],
            "https://api.example.com/u"
        );
        // Stable across days, unlike the CSP reporter hash: the same user counts once per issue.
        let later = Ctx {
            received_at: ctx(false).received_at + TimeDelta::days(3),
            ..ctx(false)
        };
        assert_eq!(normalize(3, &raw(), &later).user_hash, e.user_hash);
        assert_ne!(normalize(4, &raw(), &ctx(false)).user_hash, e.user_hash);
    }

    #[test]
    fn identified_keeps_the_user_but_never_ip_or_cookies() {
        let e = normalize(3, &raw(), &ctx(true));
        assert_eq!(e.data["user"]["email"], "anna@example.com");
        assert_eq!(e.data["user"]["id"], "u-17");
        let stored = e.data.to_string();
        for secret in ["203.0.113.9", "sid=abc", "Bearer", "hunter2"] {
            assert!(!stored.contains(secret), "{secret} in {stored}");
        }
    }

    #[test]
    fn hot_columns_and_frames() {
        let e = normalize(3, &raw(), &ctx(false));
        assert_eq!(e.event_id, "1808dddabd284e4caa58090f4b5edcb0");
        assert_eq!(e.level, "warning");
        assert_eq!((e.browser.as_str(), e.os.as_str()), ("Chrome", "macOS"));
        assert_eq!(e.release, "shop@1.2.0");
        assert_eq!(
            e.trace_id.as_deref(),
            Some("477f09cadbe54c2c8bc63edeaeeda167")
        );
        assert_eq!(e.data["tags"]["n"], "3");
        let frames = &e.data["exception"]["values"][0]["stacktrace"]["frames"];
        assert_eq!(frames[0]["in_app"], false, "vendored code is not in-app");
        assert_eq!(frames[2]["in_app"], true, "missing in_app counts as in-app");
        assert_eq!(frames[1]["filename"], "https://shop.example.com/x.js");
        assert_eq!(
            frames[2]["abs_path"],
            "https://shop.example.com/src/cart.js"
        );
        assert_eq!(e.title, "TypeError: x is undefined");
        assert_eq!(e.culprit, "/src/cart.js in addItem");
        // A clock in the future falls back to the receive time.
        let mut future = raw();
        future["timestamp"] = json!("2030-01-01T00:00:00Z");
        assert_eq!(
            normalize(3, &future, &ctx(false)).occurred_at,
            ctx(false).received_at
        );
    }

    #[test]
    fn captured_browser_event() {
        let raw = std::fs::read("tests/fixtures/sentry-browser-event.envelope").unwrap();
        let env = super::super::envelope::parse(&raw).unwrap();
        let ev: Value = serde_json::from_slice(env.items[0].payload).unwrap();
        let e = normalize(1, &ev, &ctx(false));
        assert_eq!(e.title, "Error: fixture error");
        assert_eq!(e.level, "error");
        assert_eq!(e.environment, "test");
        assert_eq!(e.browser, "Chrome");
        assert!(e.data.get("user").is_none());
    }
}
