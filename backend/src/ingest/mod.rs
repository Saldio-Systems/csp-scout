//! `POST /r/{key}`: receives CSP reports, normalises them and hands them to the batch writer.

pub mod parse;
pub mod writer;

use crate::AppState;
use crate::enrich::{self, MAX_URL, truncate};
use axum::body::Bytes;
use axum::extract::{ConnectInfo, Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use hmac::{Hmac, KeyInit, Mac};
use parse::RawReport;
use redis::aio::ConnectionManager;
use serde_json::Value;
use sha2::Sha256;
use sqlx::PgPool;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// Reports waiting for the writers (all shards together). When full, new reports are refused (503) and counted.
pub const QUEUE: usize = 20_000;
pub const BODY_LIMIT: usize = 256 * 1024;
const KEY_TTL: Duration = Duration::from_secs(60);

pub struct Config {
    pub strip_query: bool,
    /// Requests per minute per reporter (hashed IP) and per ingest key.
    pub ip_limit: u64,
    pub key_limit: u64,
    /// Sentry envelope items per minute, per ingest key and data category.
    pub sentry_limit: u64,
    /// Parallel database writers. Each owns the issues whose fingerprint maps to it,
    /// so writers never wait on each other's issue rows.
    pub writers: usize,
}

impl Config {
    pub fn from_env() -> Self {
        let num = |k: &str, d: u64| {
            std::env::var(k)
                .ok()
                .filter(|v| !v.is_empty())
                .map(|v| v.parse().unwrap_or_else(|_| panic!("{k} must be a number")))
                .unwrap_or(d)
        };
        Config {
            strip_query: !std::env::var("KEEP_QUERY_STRINGS").is_ok_and(|v| v == "true"),
            ip_limit: num("RATE_LIMIT_IP", 600),
            key_limit: num("RATE_LIMIT_KEY", 300_000),
            sentry_limit: num("RATE_LIMIT_SENTRY", 60_000),
            writers: num("INGEST_WRITERS", 4).clamp(1, 64) as usize,
        }
    }
}

pub struct Project {
    pub id: i64,
    pub allowed_hosts: Vec<String>,
    /// Privacy level `identified` (ADR 0015); otherwise `strict`.
    pub identified: bool,
}

/// Lookup result (None = unknown key) and when it was fetched.
type CachedKey = (Option<Arc<Project>>, Instant);

pub struct Ingest {
    tx: Vec<mpsc::Sender<Violation>>,
    secret: Vec<u8>,
    pub cfg: Config,
    keys: Mutex<HashMap<String, CachedKey>>,
    /// Blocked hosts an admin marked as noise (settings `noise_hosts`), reloaded by the jobs task.
    pub noise_hosts: RwLock<Vec<String>>,
    pub stats: Stats,
    pub warned: Throttle,
}

impl Ingest {
    /// One queue per writer (`cfg.writers`).
    pub fn new(secret: Vec<u8>, cfg: Config) -> (Arc<Self>, Vec<mpsc::Receiver<Violation>>) {
        let (tx, rx) = (0..cfg.writers)
            .map(|_| mpsc::channel(QUEUE / cfg.writers))
            .unzip();
        let ingest = Ingest {
            tx,
            secret,
            cfg,
            keys: Mutex::default(),
            noise_hosts: RwLock::default(),
            stats: Stats::default(),
            warned: Throttle::default(),
        };
        (Arc::new(ingest), rx)
    }

    /// HMAC(secret, day, IP): the same visitor is countable within one UTC day, never across days,
    /// and the raw IP is never stored.
    pub fn reporter(&self, ip: IpAddr, now: DateTime<Utc>) -> Vec<u8> {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.secret).expect("HMAC takes any key");
        mac.update(&now.timestamp().div_euclid(86_400).to_le_bytes());
        mac.update(ip.to_string().as_bytes());
        mac.finalize().into_bytes()[..16].to_vec()
    }

    pub async fn project(
        &self,
        db: &PgPool,
        key: &str,
    ) -> Result<Option<Arc<Project>>, sqlx::Error> {
        if let Some((p, at)) = self.keys.lock().unwrap().get(key)
            && at.elapsed() < KEY_TTL
        {
            return Ok(p.clone());
        }
        let row: Option<(i64, Vec<String>, bool)> = sqlx::query_as(
            "SELECT p.id, p.allowed_hosts, p.privacy_level = 'identified' FROM ingest_keys k JOIN projects p ON p.id = k.project_id
             WHERE k.key = $1 AND k.revoked_at IS NULL AND p.archived_at IS NULL",
        )
        .bind(key)
        .fetch_optional(db)
        .await?;
        let project = row.map(|(id, allowed_hosts, identified)| {
            Arc::new(Project {
                id,
                allowed_hosts,
                identified,
            })
        });
        let mut keys = self.keys.lock().unwrap();
        // shortcut: the whole cache is dropped past 10k keys (random-key floods); use an LRU if that shows up in profiles.
        if keys.len() > 10_000 {
            keys.clear();
        }
        keys.insert(key.to_owned(), (project.clone(), Instant::now()));
        Ok(project)
    }

    /// Fixed one-minute windows in Valkey. If Valkey fails, reports are accepted (fail open).
    async fn rate_limited(&self, valkey: &ConnectionManager, reporter: &[u8], key: &str) -> bool {
        let minute = Utc::now().timestamp() / 60;
        let ip_key = format!("rl:ip:{}:{minute}", hex(reporter));
        let key_key = format!("rl:key:{key}:{minute}");
        let mut pipe = redis::pipe();
        pipe.incr(&ip_key, 1)
            .expire(&ip_key, 120)
            .ignore()
            .incr(&key_key, 1)
            .expire(&key_key, 120)
            .ignore();
        let mut conn = valkey.clone();
        let res = tokio::time::timeout(
            Duration::from_millis(250),
            pipe.query_async::<(u64, u64)>(&mut conn),
        )
        .await;
        match res {
            Ok(Ok((ip, k))) => ip > self.cfg.ip_limit || k > self.cfg.key_limit,
            Ok(Err(e)) => self
                .warned
                .warn(|| tracing::warn!(error = %e, "rate limit check failed, accepting")),
            Err(_) => self
                .warned
                .warn(|| tracing::warn!("rate limit check timed out, accepting")),
        }
    }
}

/// One normalised violation, ready for the database.
#[derive(Debug, Clone)]
pub struct Violation {
    pub project_id: i64,
    pub received_at: DateTime<Utc>,
    pub format: &'static str,
    /// `csp`, `integrity`, `coep`, `coop` or `permissions-policy` (ADR 0025).
    pub report_type: &'static str,
    pub disposition: &'static str,
    pub directive: String,
    pub blocked_kind: &'static str,
    pub blocked_host: String,
    pub blocked_uri: String,
    pub document_host: String,
    pub document_path: String,
    pub referrer: Option<String>,
    pub source_file: String,
    pub line_no: Option<i32>,
    pub column_no: Option<i32>,
    pub sample: Option<String>,
    pub status_code: Option<i32>,
    /// SHA-256 of `original-policy` and the policy itself (stored once per project).
    pub policy: Option<(Vec<u8>, String)>,
    pub user_agent: String,
    pub browser: &'static str,
    pub browser_version: String,
    pub os: &'static str,
    pub device: &'static str,
    pub language: String,
    pub age_ms: Option<i64>,
    pub reporter: Vec<u8>,
    pub env: String,
    pub release: String,
    /// Sender tags, plus `utm_term` and `utm_content` of the page URL.
    pub tags: Value,
    /// From the page URL's query before it is stripped (ADR 0028); never part of the fingerprint.
    pub utm_source: String,
    pub utm_medium: String,
    pub utm_campaign: String,
    pub is_noise: bool,
    pub fingerprint: Vec<u8>,
    pub raw: Value,
}

/// What the request itself says about the sender, beyond the report body.
#[derive(Debug, Default, Clone)]
pub struct Sender {
    pub user_agent: String,
    pub language: String,
    pub env: String,
    pub release: String,
    pub tags: serde_json::Map<String, Value>,
}

impl Sender {
    /// Tags come from the report-uri query, set by the site: `/r/<key>?env=prod&release=1.4.2&team=shop`.
    /// At most 10 extra tags, keys `[a-z0-9_.-]{1,32}`, values up to 128 bytes.
    pub fn from_request(headers: &HeaderMap, query: Option<&str>) -> Self {
        let h = |name: header::HeaderName| {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
        };
        let mut s = Sender {
            user_agent: truncate(h(header::USER_AGENT), 512),
            language: enrich::language(h(header::ACCEPT_LANGUAGE)),
            ..Default::default()
        };
        for (k, v) in url::form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
            let v = truncate(v.trim(), 128);
            match k.as_ref() {
                _ if v.is_empty() => {}
                "env" => s.env = truncate(&v, 64),
                "release" => s.release = v,
                k if s.tags.len() < 10
                    && (1..=32).contains(&k.len())
                    && k.bytes().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b)
                    }) =>
                {
                    s.tags.insert(k.to_owned(), Value::String(v));
                }
                _ => {}
            }
        }
        s
    }
}

pub fn normalize(
    r: RawReport,
    project_id: i64,
    received_at: DateTime<Utc>,
    reporter: Vec<u8>,
    sender: &Sender,
    strip_query: bool,
    noise_hosts: &[String],
) -> Violation {
    let doc = enrich::clean_url(&r.document_uri, strip_query);
    let doc_scheme = doc.as_ref().map_or("", |d| d.scheme.as_str());
    let blocked = enrich::classify_blocked(&r.blocked_uri, doc_scheme, strip_query);
    let directive = r.directive.split_whitespace().next().map_or_else(
        || "unknown".to_owned(),
        |d| truncate(&d.to_ascii_lowercase(), 64),
    );
    let source_file = if r.source_file.trim().is_empty() {
        String::new()
    } else {
        enrich::clean_or_cut(&r.source_file, strip_query)
    };
    let ua = truncate(r.user_agent.as_deref().unwrap_or(&sender.user_agent), 512);
    let is_noise = enrich::is_noise(blocked.kind, &source_file, doc_scheme)
        || enrich::host_matches(noise_hosts, &blocked.host);
    let (document_host, document_path) = doc.map_or_else(Default::default, |d| (d.host, d.path));
    // Query strings never split issues, even when they are kept for display.
    let source_key = enrich::clean_or_cut(&source_file, true);
    let mut parts = vec![
        directive.as_str(),
        blocked.kind,
        &blocked.host,
        &document_host,
        &source_key,
    ];
    // Other types group apart from CSP; CSP issues stored before #13 keep their fingerprint.
    if r.report_type != "csp" {
        parts.push(r.report_type);
    }
    let fingerprint = enrich::fingerprint(project_id, &parts);
    let policy = (!r.policy.is_empty()).then(|| {
        let text = truncate(&crate::policy::mask_nonces(&r.policy), 16 * 1024);
        (enrich::sha256(text.as_bytes()), text)
    });
    let non_empty = |s: &str, max: usize| (!s.trim().is_empty()).then(|| truncate(s, max));
    let utm = enrich::utm(&r.document_uri);
    let mut tags = sender.tags.clone();
    for (k, v) in [("utm_term", utm.term), ("utm_content", utm.content)] {
        if !v.is_empty() {
            tags.insert(k.into(), Value::String(v));
        }
    }

    Violation {
        project_id,
        received_at,
        format: r.format.as_str(),
        report_type: r.report_type,
        // COEP and COOP say "reporting" where CSP says "report".
        disposition: match r.disposition.to_ascii_lowercase().as_str() {
            "report" | "reporting" => "report",
            _ => "enforce",
        },
        directive,
        blocked_kind: blocked.kind,
        blocked_host: blocked.host,
        blocked_uri: blocked.uri,
        document_host,
        document_path,
        referrer: non_empty(&enrich::clean_or_cut(&r.referrer, strip_query), MAX_URL),
        source_file,
        line_no: r.line,
        column_no: r.column,
        sample: non_empty(&r.sample, 256),
        status_code: r.status_code,
        policy,
        browser: enrich::browser(&ua),
        // "Chrome 131": the version alone means nothing across browsers.
        browser_version: match enrich::browser_version(&ua) {
            v if v.is_empty() => String::new(),
            v => format!("{} {v}", enrich::browser(&ua)),
        },
        os: enrich::os(&ua),
        device: enrich::device(&ua),
        user_agent: ua,
        language: sender.language.clone(),
        age_ms: r.age_ms,
        reporter,
        env: sender.env.clone(),
        release: sender.release.clone(),
        tags: Value::Object(tags),
        utm_source: utm.source,
        utm_medium: utm.medium,
        utm_campaign: utm.campaign,
        is_noise,
        fingerprint,
        raw: raw_json(r.body, strip_query),
    }
}

/// The report as received, minus what must not or need not be stored:
/// queries (if configured), credentials, fragments, the policy (kept once in `policies`), nested values.
fn raw_json(mut body: serde_json::Map<String, Value>, strip_query: bool) -> Value {
    body.retain(|k, v| {
        !matches!(k.as_str(), "original-policy" | "originalPolicy")
            && !v.is_object()
            && !v.is_array()
    });
    for v in body.values_mut() {
        if let Value::String(s) = v {
            *s = enrich::clean_or_cut(s, strip_query);
        }
    }
    Value::Object(body)
}

/// Keys are generated by us (`random_token`): reject anything else before touching Valkey or the DB.
pub fn valid_key(key: &str) -> bool {
    (16..=64).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Behind Envoy (`use_remote_address`) the last X-Forwarded-For entry is the client it saw.
/// The backend is only reachable through Envoy, so the header cannot be forged past it.
pub fn client_ip(headers: &HeaderMap, peer: SocketAddr) -> IpAddr {
    headers
        .get_all("x-forwarded-for")
        .iter()
        .next_back()
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit(',').next())
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(peer.ip())
}

pub async fn receive(
    State(s): State<AppState>,
    Path(key): Path<String>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let ing = &s.ingest;
    let reject = |c: &AtomicU64, status| {
        c.fetch_add(1, Ordering::Relaxed);
        cors(status)
    };
    if !valid_key(&key) {
        return reject(&ing.stats.rejected_key, StatusCode::NOT_FOUND);
    }
    let now = Utc::now();
    let reporter = ing.reporter(client_ip(&headers, peer), now);
    if ing.rate_limited(&s.valkey, &reporter, &key).await {
        return reject(&ing.stats.rejected_rate, StatusCode::TOO_MANY_REQUESTS);
    }
    let project = match ing.project(&s.db, &key).await {
        Ok(Some(p)) => p,
        Ok(None) => return reject(&ing.stats.rejected_key, StatusCode::NOT_FOUND),
        Err(e) => {
            ing.warned
                .warn(|| tracing::warn!(error = %e, "ingest key lookup failed"));
            return cors(StatusCode::SERVICE_UNAVAILABLE);
        }
    };
    let reports = match parse::parse(&body) {
        Ok(r) => r,
        Err(why) => {
            ing.stats.rejected_body.fetch_add(1, Ordering::Relaxed);
            let mut r = cors(StatusCode::BAD_REQUEST);
            *r.body_mut() = why.into();
            return r;
        }
    };
    let sender = Sender::from_request(&headers, query.as_deref());
    match ing.enqueue(&project, reports, now, &reporter, &sender) {
        Ok(()) => cors(StatusCode::NO_CONTENT),
        Err(QueueFull) => cors(StatusCode::SERVICE_UNAVAILABLE),
    }
}

/// The writer queue is full: the request is refused, the SDK or browser may send again later.
pub struct QueueFull;

impl Ingest {
    /// Normalises the reports and queues those whose document host the project allows.
    pub fn enqueue(
        &self,
        project: &Project,
        reports: Vec<RawReport>,
        now: DateTime<Utc>,
        reporter: &[u8],
        sender: &Sender,
    ) -> Result<(), QueueFull> {
        let noise_hosts = self.noise_hosts.read().unwrap().clone();
        for r in reports {
            let v = normalize(
                r,
                project.id,
                now,
                reporter.to_vec(),
                sender,
                self.cfg.strip_query,
                &noise_hosts,
            );
            if !enrich::host_allowed(&project.allowed_hosts, &v.document_host) {
                self.stats.rejected_host.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            let shard = v.fingerprint.first().map_or(0, |b| *b as usize) % self.tx.len();
            if self.tx[shard].try_send(v).is_ok() {
                self.stats.accepted.fetch_add(1, Ordering::Relaxed);
            } else {
                let n = self.stats.dropped.fetch_add(1, Ordering::Relaxed) + 1;
                self.warned.warn(|| {
                    tracing::warn!(dropped_total = n, "ingest queue full, refusing reports")
                });
                return Err(QueueFull);
            }
        }
        Ok(())
    }
}

/// Reporting API delivery is cross-origin and sends a CORS preflight.
pub async fn preflight() -> Response {
    let mut r = cors(StatusCode::NO_CONTENT);
    let h = r.headers_mut();
    h.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("POST, OPTIONS"),
    );
    h.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("content-type"),
    );
    h.insert(
        header::ACCESS_CONTROL_MAX_AGE,
        HeaderValue::from_static("86400"),
    );
    r
}

fn cors(status: StatusCode) -> Response {
    let mut r = status.into_response();
    r.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    r
}

/// Counters for `/metrics`.
#[derive(Default)]
pub struct Stats {
    pub accepted: AtomicU64,
    pub dropped: AtomicU64,
    pub rejected_key: AtomicU64,
    pub rejected_rate: AtomicU64,
    pub rejected_body: AtomicU64,
    pub rejected_host: AtomicU64,
    pub written: AtomicU64,
    pub write_errors: AtomicU64,
    pub flush_micros: AtomicU64,
    pub flushes: AtomicU64,
}

impl Ingest {
    /// After a key or project change; other instances follow within the cache TTL (60 s).
    pub fn forget_all_keys(&self) {
        self.keys.lock().unwrap().clear();
    }

    pub fn queue_depth(&self) -> usize {
        self.tx
            .iter()
            .map(|t| t.max_capacity() - t.capacity())
            .sum()
    }
}

/// Logs at most once per second per call site, so a flood does not flood the log.
#[derive(Default)]
pub struct Throttle(AtomicI64);

impl Throttle {
    pub fn warn(&self, log: impl FnOnce()) -> bool {
        let now = Utc::now().timestamp();
        if self.0.swap(now, Ordering::Relaxed) != now {
            log();
        }
        false
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Uniformly random `[A-Za-z0-9]` string from the OS RNG (rejection sampling, no modulo bias).
pub fn random_token(len: usize) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut out = String::with_capacity(len);
    let mut buf = [0u8; 64];
    while out.len() < len {
        getrandom::fill(&mut buf).expect("OS random number generator");
        for b in buf.iter().filter(|&&b| b < 248).take(len - out.len()) {
            out.push(ALPHABET[usize::from(*b) % 62] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sender() -> Sender {
        let mut h = HeaderMap::new();
        h.insert(
            header::USER_AGENT,
            HeaderValue::from_static(
                "Mozilla/5.0 (X11; Linux x86_64; rv:133.0) Gecko/20100101 Firefox/133.0",
            ),
        );
        h.insert(
            header::ACCEPT_LANGUAGE,
            HeaderValue::from_static("de-CH,de;q=0.9"),
        );
        Sender::from_request(&h, Some("env=prod&release=1.4.2&team=shop"))
    }

    #[test]
    fn sender_metadata_from_headers_and_report_uri_query() {
        let s = sender();
        assert_eq!(
            (s.env.as_str(), s.release.as_str(), s.language.as_str()),
            ("prod", "1.4.2", "de-CH")
        );
        assert_eq!(s.tags["team"], "shop");
        let many: String = (0..20).map(|i| format!("t{i}=x&")).collect();
        let odd = Sender::from_request(
            &HeaderMap::new(),
            Some(&format!("{many}Bad%20Key=1&empty=&env=")),
        );
        assert_eq!(odd.tags.len(), 10);
        assert!(!odd.tags.contains_key("Bad Key") && !odd.tags.contains_key("empty"));
        assert_eq!(odd.env, "");
    }

    #[test]
    fn violation_carries_sender_metadata() {
        let v = &run(include_bytes!(
            "../../tests/fixtures/chrome-legacy-host.json"
        ))[0];
        assert_eq!((v.env.as_str(), v.release.as_str()), ("prod", "1.4.2"));
        assert_eq!(v.tags["team"], "shop");
        assert_eq!(
            (v.browser_version.as_str(), v.device, v.language.as_str()),
            ("Firefox 133", "desktop", "de-CH")
        );
        assert!(v.user_agent.contains("Firefox/133"));
        let api = run(include_bytes!(
            "../../tests/fixtures/chrome-reports-api.json"
        ));
        assert_eq!(api[0].age_ms, Some(120));
        assert_eq!(api[0].browser_version, "Chrome 131");
    }

    #[test]
    fn admin_noise_hosts_mark_reports_as_noise() {
        let body = br#"{"csp-report":{"document-uri":"https://a.example/","effective-directive":"img-src","blocked-uri":"https://tracker.example/p.gif"}}"#;
        assert!(run(body)[0].is_noise);
    }

    fn run(fixture: &[u8]) -> Vec<Violation> {
        let now = DateTime::from_timestamp(1_765_000_000, 0).unwrap();
        parse::parse(fixture)
            .unwrap()
            .into_iter()
            .map(|r| {
                normalize(
                    r,
                    7,
                    now,
                    vec![1; 16],
                    &sender(),
                    true,
                    &["tracker.example".to_owned()],
                )
            })
            .collect()
    }

    #[test]
    fn nonce_variants_share_one_policy() {
        let policy = |nonce: &str| {
            let body = format!(
                r#"{{"csp-report":{{"document-uri":"https://a.example/","effective-directive":"script-src","blocked-uri":"inline","original-policy":"script-src 'nonce-{nonce}' 'self'"}}}}"#
            );
            run(body.as_bytes())[0].policy.clone().unwrap()
        };
        let a = policy("r4nd0m");
        assert_eq!(a, policy("0th3r"));
        assert_eq!(a.1, "script-src 'nonce-…' 'self'");
        assert_eq!(a.0, enrich::sha256(a.1.as_bytes()));
    }

    #[test]
    fn skimmer_on_checkout() {
        let v = &run(include_bytes!(
            "../../tests/fixtures/chrome-legacy-host.json"
        ))[0];
        assert_eq!(v.directive, "script-src-elem");
        assert_eq!(
            (v.blocked_kind, v.blocked_host.as_str()),
            ("host", "evil.example.net")
        );
        assert_eq!(v.blocked_uri, "https://evil.example.net/skimmer.js");
        assert_eq!(
            (v.document_host.as_str(), v.document_path.as_str()),
            ("shop.example.com", "/checkout")
        );
        assert_eq!(v.referrer.as_deref(), Some("https://shop.example.com/cart"));
        assert_eq!(v.disposition, "enforce");
        assert_eq!((v.browser, v.os), ("Firefox", "Linux")); // legacy: from the request header
        assert!(!v.is_noise);
        assert!(v.policy.is_some());
        // No query string, token or policy survives in the stored raw JSON.
        let raw = v.raw.to_string();
        assert!(
            !raw.contains("s3cret") && !raw.contains("coupon") && !raw.contains("original-policy"),
            "{raw}"
        );
    }

    #[test]
    fn inline_report_only_with_sample() {
        let v = &run(include_bytes!(
            "../../tests/fixtures/chrome-legacy-inline.json"
        ))[0];
        assert_eq!((v.blocked_kind, v.disposition), ("inline", "report"));
        assert_eq!(v.sample.as_deref(), Some("alert(document.cookie)"));
        assert_eq!((v.line_no, v.column_no), (Some(12), Some(8)));
        assert_eq!(v.referrer, None);
    }

    #[test]
    fn firefox_and_safari() {
        let f = &run(include_bytes!("../../tests/fixtures/firefox-legacy.json"))[0];
        assert_eq!(
            (f.directive.as_str(), f.blocked_host.as_str()),
            ("connect-src", "www.google-analytics.com")
        );
        assert_eq!(f.source_file, "https://shop.example.com/static/app.js");
        let s = &run(include_bytes!("../../tests/fixtures/safari-legacy.json"))[0];
        assert_eq!(
            (s.directive.as_str(), s.blocked_kind),
            ("script-src", "eval")
        );
    }

    #[test]
    fn extension_is_noise() {
        let v = &run(include_bytes!(
            "../../tests/fixtures/firefox-extension.json"
        ))[0];
        assert!(v.is_noise);
        assert_eq!(v.blocked_kind, "extension");
    }

    #[test]
    fn reporting_api_uses_its_own_user_agent_and_detects_mixed_content() {
        let vs = run(include_bytes!(
            "../../tests/fixtures/chrome-reports-api.json"
        ));
        assert_eq!((vs[0].browser, vs[0].os), ("Chrome", "Windows"));
        assert_eq!(vs[0].document_path, "/account");
        assert_eq!(vs[0].source_file, "https://shop.example.com/account");
        assert_eq!(
            (vs[1].browser, vs[1].blocked_kind),
            ("Safari", "mixed-content")
        );
        assert!(vs[1].user_agent.contains("Safari"));
    }

    #[test]
    fn utm_values_are_kept_while_the_query_goes() {
        let body = String::from_utf8(
            include_bytes!("../../tests/fixtures/chrome-legacy-host.json").to_vec(),
        )
        .unwrap();
        let plain = &run(body.as_bytes())[0];
        let with_utm = body.replace(
            "?step=2&",
            "?utm_source=news&utm_medium=email&utm_campaign=Winter%20Sale&utm_term=csp&utm_content=top&step=2&",
        );
        let v = &run(with_utm.as_bytes())[0];
        assert_eq!(
            (
                v.utm_source.as_str(),
                v.utm_medium.as_str(),
                v.utm_campaign.as_str()
            ),
            ("news", "email", "Winter Sale")
        );
        assert_eq!(
            (v.tags["utm_term"].as_str(), v.tags["utm_content"].as_str()),
            (Some("csp"), Some("top"))
        );
        assert_eq!(v.tags["team"], "shop");
        assert_eq!(v.document_path, "/checkout");
        assert!(!v.raw.to_string().contains("utm_"), "{}", v.raw);
        assert_eq!(v.fingerprint, plain.fingerprint);
        assert_eq!(plain.utm_campaign, "");
        assert!(plain.tags.get("utm_term").is_none());
    }

    #[test]
    fn same_violation_same_issue_regardless_of_query() {
        let a = &run(include_bytes!("../../tests/fixtures/firefox-legacy.json"))[0];
        let body =
            String::from_utf8(include_bytes!("../../tests/fixtures/firefox-legacy.json").to_vec())
                .unwrap()
                .replace("app.js?v=9", "app.js?v=10");
        let b = &run(body.as_bytes())[0];
        assert_eq!(a.fingerprint, b.fingerprint);
        let c = &run(include_bytes!(
            "../../tests/fixtures/chrome-legacy-host.json"
        ))[0];
        assert_ne!(a.fingerprint, c.fingerprint);
    }

    #[test]
    fn report_type_splits_issues_but_keeps_csp_fingerprints() {
        let vs = run(include_bytes!(
            "../../tests/fixtures/reporting-api-mixed.json"
        ));
        let (csp, integrity) = (&vs[0], &vs[1]);
        assert_eq!(
            (csp.report_type, integrity.report_type),
            ("csp", "integrity")
        );
        // Same blocked host on the same page, still two issues.
        assert_eq!(csp.blocked_host, integrity.blocked_host);
        assert_ne!(csp.fingerprint, integrity.fingerprint);
        // CSP issues stored before #13 keep their fingerprint.
        let before = enrich::fingerprint(
            7,
            &[
                "script-src-elem",
                "host",
                "evil.example.net",
                "shop.example.com",
                "",
            ],
        );
        assert_eq!(csp.fingerprint, before);
    }

    #[test]
    fn other_report_types_are_normalised_and_cleaned() {
        let i = &run(include_bytes!(
            "../../tests/fixtures/integrity-violation.json"
        ))[0];
        assert_eq!(
            (
                i.directive.as_str(),
                i.blocked_kind,
                i.blocked_host.as_str()
            ),
            ("script", "host", "cdn.example.net")
        );
        assert_eq!(i.blocked_uri, "https://cdn.example.net/lib/jquery.min.js");
        assert_eq!(i.document_path, "/checkout");
        assert_eq!(i.disposition, "enforce");
        assert!(!i.raw.to_string().contains("s3cret"), "{}", i.raw);
        assert_eq!(i.raw["reportOnly"], false);

        let coep = run(include_bytes!("../../tests/fixtures/coep.json"));
        // COEP and COOP say "reporting" for report-only.
        assert_eq!(
            (coep[0].disposition, coep[1].disposition),
            ("report", "enforce")
        );
        assert_eq!(coep[1].directive, "worker-initialization");

        let coop = &run(include_bytes!("../../tests/fixtures/coop.json"))[0];
        assert_eq!(coop.blocked_host, "pay.provider.example");
        assert_eq!(coop.blocked_uri, "https://pay.provider.example/authorize");
        assert_eq!(coop.source_file, "https://shop.example.com/static/pay.js");
        assert!(!coop.raw.to_string().contains("token=abc"), "{}", coop.raw);

        let pp = &run(include_bytes!(
            "../../tests/fixtures/permissions-policy.json"
        ))[0];
        assert_eq!(
            (pp.report_type, pp.directive.as_str()),
            ("permissions-policy", "camera")
        );
        assert_eq!((pp.blocked_kind, pp.blocked_host.as_str()), ("unknown", ""));
        assert_eq!(pp.document_host, "shop.example.com");
    }

    #[test]
    fn reporter_hash_changes_daily_and_hides_the_ip() {
        let (ing, _rx) = Ingest::new(
            b"secret".to_vec(),
            Config {
                strip_query: true,
                ip_limit: 1,
                key_limit: 1,
                sentry_limit: 1,
                writers: 1,
            },
        );
        let ip: IpAddr = "203.0.113.9".parse().unwrap();
        let day1 = DateTime::from_timestamp(1_765_000_000, 0).unwrap();
        let later = DateTime::from_timestamp(1_765_000_000 + 3600, 0).unwrap();
        let day2 = DateTime::from_timestamp(1_765_000_000 + 86_400, 0).unwrap();
        assert_eq!(ing.reporter(ip, day1), ing.reporter(ip, later));
        assert_ne!(ing.reporter(ip, day1), ing.reporter(ip, day2));
        assert_eq!(ing.reporter(ip, day1).len(), 16);
    }

    #[test]
    fn client_ip_prefers_last_forwarded_entry() {
        let peer: SocketAddr = "10.0.0.5:1234".parse().unwrap();
        let mut h = HeaderMap::new();
        assert_eq!(client_ip(&h, peer).to_string(), "10.0.0.5");
        h.insert(
            "x-forwarded-for",
            HeaderValue::from_static("1.1.1.1, 198.51.100.7"),
        );
        assert_eq!(client_ip(&h, peer).to_string(), "198.51.100.7");
    }

    #[test]
    fn keys() {
        let k = random_token(32);
        assert_eq!(k.len(), 32);
        assert!(valid_key(&k));
        assert_ne!(k, random_token(32));
        assert!(!valid_key("short"));
        assert!(!valid_key("../../etc/passwd/aaaaaaaaaaaa"));
    }
}
