//! Login, sessions, roles and user management.
//!
//! Passwords: Argon2id (m = 64 MiB, t = 3, p = 1), PHC string. Sessions: 256-bit random token in an
//! HttpOnly cookie, only its SHA-256 in the database. Idle timeout 8 h, absolute 7 d.

use crate::api::{ApiError, ApiResult, audit};
use crate::{AppState, enrich, ingest};
use argon2::password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash};
use argon2::{Algorithm, Argon2, Params, Version};
use axum::Json;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgPool;
use std::sync::OnceLock;

const IDLE: TimeDelta = TimeDelta::hours(8);
const ABSOLUTE: TimeDelta = TimeDelta::days(7);
const MIN_PASSWORD: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Viewer,
    Analyst,
    Admin,
}

impl Role {
    fn parse(s: &str) -> Role {
        match s {
            "admin" => Role::Admin,
            "analyst" => Role::Analyst,
            _ => Role::Viewer,
        }
    }
    fn as_str(self) -> &'static str {
        match self {
            Role::Admin => "admin",
            Role::Analyst => "analyst",
            Role::Viewer => "viewer",
        }
    }
}

fn hasher() -> Argon2<'static> {
    let params = Params::new(64 * 1024, 3, 1, None).expect("valid argon2 params");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

pub async fn hash_password(password: String) -> String {
    tokio::task::spawn_blocking(move || {
        hasher()
            .hash_password(password.as_bytes())
            .expect("argon2 hashing")
            .to_string()
    })
    .await
    .expect("hash task")
}

/// Verifies against `hash`, or against a dummy hash when the user does not exist,
/// so an unknown user costs the same time as a wrong password.
async fn verify_password(password: String, hash: Option<String>) -> bool {
    static DUMMY: OnceLock<String> = OnceLock::new();
    tokio::task::spawn_blocking(move || {
        let known = hash.is_some();
        let hash = hash.unwrap_or_else(|| {
            DUMMY
                .get_or_init(|| {
                    hasher()
                        .hash_password(b"dummy-password-for-timing")
                        .unwrap()
                        .to_string()
                })
                .clone()
        });
        let ok = PasswordHash::new(&hash)
            .map(|h| hasher().verify_password(password.as_bytes(), &h).is_ok())
            .unwrap_or(false);
        known && ok
    })
    .await
    .unwrap_or(false)
}

/// At least 12 characters and a zxcvbn score of 3 (≥ 10^10 guesses).
pub fn check_password_policy(password: &str, username: &str) -> ApiResult<()> {
    if password.chars().count() < MIN_PASSWORD {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "password_too_short",
            format!("password needs at least {MIN_PASSWORD} characters"),
        ));
    }
    if password.len() > 256 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "password_too_long",
            "password is too long (max. 256 bytes)",
        ));
    }
    if (zxcvbn::zxcvbn(password, &[username, "cspscout"]).score() as u8) < 3 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "password_too_weak",
            "password is too easy to guess, choose a longer or less predictable one",
        ));
    }
    Ok(())
}

fn valid_username(u: &str) -> bool {
    (1..=64).contains(&u.len())
        && u.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
}

/// Local development only: a debug build (`cargo run`) with `DEV_ROOT_LOGIN=true` that listens on a
/// loopback address and uses a database on this machine (`PGHOST`), as `just dev-backend` does.
/// Release builds (binaries, images) ignore the variable, and so does a backend reachable from the
/// network or pointed at a remote database: root / root must never be either.
pub fn dev_root_login(bind_addr: &str) -> bool {
    if !(cfg!(debug_assertions) && std::env::var("DEV_ROOT_LOGIN").is_ok_and(|v| v == "true")) {
        return false;
    }
    let pghost = std::env::var("PGHOST").unwrap_or_default();
    let local = loopback(bind_addr) && local_db(&pghost);
    if !local {
        tracing::warn!(
            bind_addr,
            pghost,
            "DEV_ROOT_LOGIN ignored: BIND_ADDR or PGHOST is not local"
        );
    }
    local
}

/// Never reset `root` in a database on another machine. Unset PGHOST counts as not local.
fn local_db(pghost: &str) -> bool {
    matches!(pghost, "127.0.0.1" | "localhost" | "::1")
}

/// An IP literal only: a host name could resolve to anything.
fn loopback(addr: &str) -> bool {
    addr.parse::<std::net::SocketAddr>()
        .is_ok_and(|a| a.ip().is_loopback())
}

/// Creates `root` on an empty database. Password from ROOT_PASSWORD, else generated and logged once.
/// With `dev_root` (see `dev_root_login`): `root` / `root` on every start, enabled, admin, no forced change.
pub async fn bootstrap_root(db: &PgPool, dev_root: bool) -> Result<(), sqlx::Error> {
    if dev_root {
        let hash = hash_password("root".into()).await;
        sqlx::query(
            "INSERT INTO users (username, password_hash, role, must_change_password)
             VALUES ('root', $1, 'admin', false)
             ON CONFLICT (username) DO UPDATE SET password_hash = EXCLUDED.password_hash,
                 role = 'admin', must_change_password = false, disabled_at = NULL",
        )
        .bind(hash)
        .execute(db)
        .await?;
        tracing::warn!("DEV_ROOT_LOGIN: user 'root' has the password 'root' (debug build only)");
        return Ok(());
    }
    let exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM users)")
        .fetch_one(db)
        .await?;
    if exists {
        return Ok(());
    }
    let from_env = std::env::var("ROOT_PASSWORD")
        .ok()
        .filter(|p| !p.is_empty());
    let password = from_env.clone().unwrap_or_else(|| ingest::random_token(24));
    let hash = hash_password(password.clone()).await;
    let created = sqlx::query(
        "INSERT INTO users (username, password_hash, role, must_change_password)
         SELECT 'root', $1, 'admin', true WHERE NOT EXISTS (SELECT 1 FROM users)
         ON CONFLICT (username) DO NOTHING",
    )
    .bind(hash)
    .execute(db)
    .await?
    .rows_affected();
    if created == 1 {
        if from_env.is_some() {
            tracing::warn!(
                "created user 'root' with ROOT_PASSWORD; it must be changed at first login"
            );
        } else {
            tracing::warn!(
                username = "root",
                password = %password,
                "created initial admin, password shown only this once; it must be changed at first login"
            );
        }
    }
    Ok(())
}

pub struct Auth {
    pub user_id: i64,
    pub username: String,
    pub role: Role,
    pub must_change_password: bool,
    token_hash: Vec<u8>,
}

impl Auth {
    pub fn require(&self, role: Role) -> ApiResult<()> {
        if self.role >= role {
            Ok(())
        } else {
            Err(ApiError::forbidden())
        }
    }
}

fn cookie_name(secure: bool) -> &'static str {
    // `__Host-Http-`: the browser enforces Secure, HttpOnly, Path=/ and no Domain. It needs Secure,
    // which browsers only allow on https or localhost, so plain-http setups get an unprefixed name.
    if secure {
        "__Host-Http-session"
    } else {
        "cspscout_session"
    }
}

fn token_from(headers: &HeaderMap, secure: bool) -> Option<String> {
    let name = cookie_name(secure);
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|c| c.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_owned())
        .filter(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Writes are only accepted from our own origin (SameSite=Strict is the first line, this the second).
fn same_origin(parts: &Parts) -> bool {
    if matches!(parts.method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return true;
    }
    let h = |n: &str| parts.headers.get(n).and_then(|v| v.to_str().ok());
    if let Some(site) = h("sec-fetch-site")
        && !matches!(site, "same-origin" | "none")
    {
        return false;
    }
    match (h("origin"), h("host")) {
        (Some(origin), Some(host)) => origin.split_once("://").map(|(_, rest)| rest) == Some(host),
        (Some(_), None) => false,
        // No Origin: not a cross-site browser request (curl, scripts with the cookie).
        (None, _) => true,
    }
}

impl FromRequestParts<AppState> for Auth {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, s: &AppState) -> Result<Self, Self::Rejection> {
        if !same_origin(parts) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "csrf",
                "cross-origin request refused",
            ));
        }
        let unauthenticated =
            || ApiError::new(StatusCode::UNAUTHORIZED, "unauthenticated", "please log in");
        let token = token_from(&parts.headers, s.cookie_secure).ok_or_else(unauthenticated)?;
        let token_hash = enrich::sha256(token.as_bytes());
        let now = Utc::now();
        let row: Option<(i64, String, String, bool, DateTime<Utc>)> = sqlx::query_as(
            "SELECT u.id, u.username, u.role, u.must_change_password, s.last_seen_at
             FROM sessions s JOIN users u ON u.id = s.user_id
             WHERE s.token_hash = $1 AND s.expires_at > $2 AND s.last_seen_at > $3
               AND u.disabled_at IS NULL",
        )
        .bind(&token_hash)
        .bind(now)
        .bind(now - IDLE)
        .fetch_optional(&s.db)
        .await?;
        let (user_id, username, role, must_change_password, last_seen) =
            row.ok_or_else(unauthenticated)?;
        // One write per minute at most, not one per request.
        if now - last_seen > TimeDelta::minutes(1) {
            sqlx::query("UPDATE sessions SET last_seen_at = $2 WHERE token_hash = $1")
                .bind(&token_hash)
                .bind(now)
                .execute(&s.db)
                .await?;
        }
        if must_change_password && !parts.uri.path().starts_with("/api/auth/") {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "password_change_required",
                "change your password first",
            ));
        }
        Ok(Auth {
            user_id,
            username,
            role: Role::parse(&role),
            must_change_password,
            token_hash,
        })
    }
}

#[derive(Deserialize)]
pub struct Login {
    username: String,
    password: String,
}

fn me_json(id: i64, username: &str, role: Role, must_change: bool) -> serde_json::Value {
    json!({ "id": id, "username": username, "role": role, "must_change_password": must_change })
}

/// Failed logins per user (from the 5th) and per IP (from the 20th, so one office behind NAT
/// does not lock itself out): a lock of 2, 4, 8 ... s, at most 15 min.
async fn login_locked(s: &AppState, keys: &[String]) -> bool {
    let mut conn = s.valkey.clone();
    for k in keys {
        let locked: Result<bool, _> = redis::cmd("EXISTS")
            .arg(format!("login:lock:{k}"))
            .query_async(&mut conn)
            .await;
        if locked.unwrap_or(false) {
            return true;
        }
    }
    false
}

async fn login_failed(s: &AppState, keys: &[String]) {
    let mut conn = s.valkey.clone();
    for k in keys {
        let fails: i64 = redis::pipe()
            .incr(format!("login:fail:{k}"), 1)
            .expire(format!("login:fail:{k}"), 3600)
            .ignore()
            .query_async::<(i64,)>(&mut conn)
            .await
            .map(|(n,)| n)
            .unwrap_or(0);
        let threshold = if k.starts_with("ip:") { 20 } else { 5 };
        if fails >= threshold {
            let secs = 1i64 << (fails - threshold + 1).min(10);
            let _: Result<(), _> = redis::cmd("SET")
                .arg(format!("login:lock:{k}"))
                .arg(1)
                .arg("EX")
                .arg(secs.min(900))
                .query_async(&mut conn)
                .await;
        }
    }
}

/// No Max-Age: the server enforces idle and absolute expiry. An empty token deletes the cookie.
fn session_cookie(secure: bool, token: &str) -> HeaderValue {
    let sec = if secure { "; Secure" } else { "" };
    let del = if token.is_empty() { "; Max-Age=0" } else { "" };
    let v = format!(
        "{}={token}; Path=/; HttpOnly; SameSite=Strict{del}{sec}",
        cookie_name(secure)
    );
    HeaderValue::from_str(&v).expect("cookie is ascii")
}

pub async fn login(
    State(s): State<AppState>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<Login>,
) -> ApiResult<Response> {
    let username = body.username.trim().to_lowercase();
    let ip = ingest::client_ip(&headers, peer);
    let keys = [format!("u:{username}"), format!("ip:{ip}")];
    let invalid = || {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            "invalid_credentials",
            "wrong username or password",
        )
    };
    if login_locked(&s, &keys).await {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too_many_attempts",
            "too many failed attempts, please wait",
        ));
    }
    let user: Option<(i64, String, String, bool)> = sqlx::query_as(
        "SELECT id, password_hash, role, must_change_password FROM users WHERE username = $1 AND disabled_at IS NULL",
    )
    .bind(&username)
    .fetch_optional(&s.db)
    .await?;
    let ok = verify_password(body.password, user.as_ref().map(|u| u.1.clone())).await;
    let Some((id, _, role, must_change)) = user.filter(|_| ok) else {
        login_failed(&s, &keys).await;
        return Err(invalid());
    };
    let mut conn = s.valkey.clone();
    let _: Result<(), _> = redis::cmd("DEL")
        .arg(format!("login:fail:{}", keys[0]))
        .arg(format!("login:lock:{}", keys[0]))
        .query_async(&mut conn)
        .await;

    // Fresh token on every login; a session cookie sent along is revoked.
    if let Some(old) = token_from(&headers, s.cookie_secure) {
        sqlx::query("DELETE FROM sessions WHERE token_hash = $1")
            .bind(enrich::sha256(old.as_bytes()))
            .execute(&s.db)
            .await?;
    }
    let mut raw = [0u8; 32];
    getrandom::fill(&mut raw).expect("OS random number generator");
    let token = ingest::hex(&raw);
    let now = Utc::now();
    let ua = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    sqlx::query(
        "INSERT INTO sessions (token_hash, user_id, created_at, last_seen_at, expires_at, user_agent)
         VALUES ($1, $2, $3, $3, $4, $5)",
    )
    .bind(enrich::sha256(token.as_bytes()))
    .bind(id)
    .bind(now)
    .bind(now + ABSOLUTE)
    .bind(enrich::truncate(ua, 512))
    .execute(&s.db)
    .await?;
    sqlx::query("UPDATE users SET last_login_at = $2 WHERE id = $1")
        .bind(id)
        .bind(now)
        .execute(&s.db)
        .await?;
    audit(&s, id, "auth.login", &username, json!({})).await;

    let mut r = Json(me_json(id, &username, Role::parse(&role), must_change)).into_response();
    r.headers_mut()
        .insert(header::SET_COOKIE, session_cookie(s.cookie_secure, &token));
    Ok(r)
}

pub async fn logout(State(s): State<AppState>, auth: Auth) -> ApiResult<Response> {
    sqlx::query("DELETE FROM sessions WHERE token_hash = $1")
        .bind(&auth.token_hash)
        .execute(&s.db)
        .await?;
    let mut r = StatusCode::NO_CONTENT.into_response();
    r.headers_mut()
        .insert(header::SET_COOKIE, session_cookie(s.cookie_secure, ""));
    Ok(r)
}

pub async fn me(auth: Auth) -> Json<serde_json::Value> {
    Json(me_json(
        auth.user_id,
        &auth.username,
        auth.role,
        auth.must_change_password,
    ))
}

#[derive(Deserialize)]
pub struct ChangePassword {
    current: String,
    new: String,
}

pub async fn change_password(
    State(s): State<AppState>,
    auth: Auth,
    Json(body): Json<ChangePassword>,
) -> ApiResult<Json<serde_json::Value>> {
    let hash: String = sqlx::query_scalar("SELECT password_hash FROM users WHERE id = $1")
        .bind(auth.user_id)
        .fetch_one(&s.db)
        .await?;
    if !verify_password(body.current, Some(hash)).await {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "wrong_password",
            "current password is wrong",
        ));
    }
    check_password_policy(&body.new, &auth.username)?;
    let new_hash = hash_password(body.new).await;
    sqlx::query("UPDATE users SET password_hash = $2, must_change_password = false WHERE id = $1")
        .bind(auth.user_id)
        .bind(new_hash)
        .execute(&s.db)
        .await?;
    // Other sessions (maybe someone else's) end; this one stays.
    sqlx::query("DELETE FROM sessions WHERE user_id = $1 AND token_hash <> $2")
        .bind(auth.user_id)
        .bind(&auth.token_hash)
        .execute(&s.db)
        .await?;
    audit(
        &s,
        auth.user_id,
        "user.password_change",
        &auth.username,
        json!({}),
    )
    .await;
    Ok(Json(me_json(
        auth.user_id,
        &auth.username,
        auth.role,
        false,
    )))
}

// --- User management (admin) ----------------------------------------------------

#[derive(Serialize, sqlx::FromRow)]
pub struct UserRow {
    id: i64,
    username: String,
    role: String,
    must_change_password: bool,
    disabled_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    last_login_at: Option<DateTime<Utc>>,
}

pub async fn list_users(State(s): State<AppState>, auth: Auth) -> ApiResult<Json<Vec<UserRow>>> {
    auth.require(Role::Admin)?;
    let rows = sqlx::query_as(
        "SELECT id, username, role, must_change_password, disabled_at, created_at, last_login_at
         FROM users ORDER BY username",
    )
    .fetch_all(&s.db)
    .await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
pub struct NewUser {
    username: String,
    role: Role,
}

/// The new user gets a one-time password (shown once to the admin) and must change it.
pub async fn create_user(
    State(s): State<AppState>,
    auth: Auth,
    Json(body): Json<NewUser>,
) -> ApiResult<Json<serde_json::Value>> {
    auth.require(Role::Admin)?;
    let username = body.username.trim().to_lowercase();
    if !valid_username(&username) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_username",
            "username: 1 to 64 characters of a-z, 0-9, dot, underscore, hyphen",
        ));
    }
    let temp = ingest::random_token(16);
    let hash = hash_password(temp.clone()).await;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO users (username, password_hash, role, must_change_password) VALUES ($1, $2, $3, true) RETURNING id",
    )
    .bind(&username)
    .bind(hash)
    .bind(body.role.as_str())
    .fetch_one(&s.db)
    .await?;
    audit(
        &s,
        auth.user_id,
        "user.create",
        &username,
        json!({ "role": body.role }),
    )
    .await;
    Ok(Json(
        json!({ "id": id, "username": username, "temporary_password": temp }),
    ))
}

#[derive(Deserialize)]
pub struct UserUpdate {
    role: Option<Role>,
    disabled: Option<bool>,
}

pub async fn update_user(
    State(s): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
    Json(body): Json<UserUpdate>,
) -> ApiResult<StatusCode> {
    auth.require(Role::Admin)?;
    if id == auth.user_id
        && (body.disabled == Some(true) || body.role.is_some_and(|r| r != Role::Admin))
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "own_account",
            "you cannot disable or demote your own account",
        ));
    }
    let mut tx = s.db.begin().await?;
    let username: String = sqlx::query_scalar("SELECT username FROM users WHERE id = $1")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(ApiError::not_found)?;
    if let Some(role) = body.role {
        sqlx::query("UPDATE users SET role = $2 WHERE id = $1")
            .bind(id)
            .bind(role.as_str())
            .execute(&mut *tx)
            .await?;
    }
    if let Some(disabled) = body.disabled {
        sqlx::query(
            "UPDATE users SET disabled_at = CASE WHEN $2 THEN now() ELSE NULL END WHERE id = $1",
        )
        .bind(id)
        .bind(disabled)
        .execute(&mut *tx)
        .await?;
        if disabled {
            sqlx::query("DELETE FROM sessions WHERE user_id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
    }
    let admins: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM users WHERE role = 'admin' AND disabled_at IS NULL",
    )
    .fetch_one(&mut *tx)
    .await?;
    if admins == 0 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "last_admin",
            "at least one active admin must remain",
        ));
    }
    tx.commit().await?;
    audit(
        &s,
        auth.user_id,
        "user.update",
        &username,
        json!({ "role": body.role, "disabled": body.disabled }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn reset_password(
    State(s): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> ApiResult<Json<serde_json::Value>> {
    auth.require(Role::Admin)?;
    let temp = ingest::random_token(16);
    let hash = hash_password(temp.clone()).await;
    let username: String = sqlx::query_scalar(
        "UPDATE users SET password_hash = $2, must_change_password = true WHERE id = $1 RETURNING username",
    )
    .bind(id)
    .bind(hash)
    .fetch_optional(&s.db)
    .await?
    .ok_or_else(ApiError::not_found)?;
    sqlx::query("DELETE FROM sessions WHERE user_id = $1")
        .bind(id)
        .execute(&s.db)
        .await?;
    audit(
        &s,
        auth.user_id,
        "user.reset_password",
        &username,
        json!({}),
    )
    .await;
    Ok(Json(json!({ "temporary_password": temp })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn hashes_verify_and_use_argon2id_parameters() {
        let h = hash_password("correct horse battery staple".into()).await;
        assert!(h.starts_with("$argon2id$v=19$m=65536,t=3,p=1$"), "{h}");
        assert!(verify_password("correct horse battery staple".into(), Some(h.clone())).await);
        assert!(!verify_password("wrong".into(), Some(h)).await);
        assert!(!verify_password("anything".into(), None).await);
    }

    #[test]
    fn dev_root_login_needs_a_loopback_address() {
        assert!(loopback("127.0.0.1:8080") && loopback("[::1]:8080"));
        for addr in [
            "0.0.0.0:8080",
            "[::]:8080",
            "192.168.1.5:8080",
            "localhost:8080",
            "",
        ] {
            assert!(!loopback(addr), "{addr}");
        }
        assert!(local_db("127.0.0.1") && local_db("localhost") && local_db("::1"));
        for host in ["", "db.example.org", "10.0.0.4", "/var/run/postgresql"] {
            assert!(!local_db(host), "{host}");
        }
    }

    #[test]
    fn password_policy() {
        assert!(check_password_policy("short", "alice").is_err());
        assert!(check_password_policy("aaaaaaaaaaaaaaaa", "alice").is_err());
        assert!(check_password_policy("alice-alice-alice", "alice").is_err());
        assert!(check_password_policy("Velvet-Orbit-Canyon-42", "alice").is_ok());
    }

    #[test]
    fn roles_are_ordered() {
        assert!(Role::Admin > Role::Analyst && Role::Analyst > Role::Viewer);
    }

    #[test]
    fn csrf_origin_check() {
        let parts = |method: Method, origin: Option<&str>, site: Option<&str>| {
            let mut b = axum::http::Request::builder()
                .method(method)
                .uri("/api/x")
                .header("host", "scout.example");
            if let Some(o) = origin {
                b = b.header("origin", o);
            }
            if let Some(si) = site {
                b = b.header("sec-fetch-site", si);
            }
            b.body(()).unwrap().into_parts().0
        };
        assert!(same_origin(&parts(
            Method::GET,
            Some("https://evil.example"),
            None
        )));
        assert!(same_origin(&parts(
            Method::POST,
            Some("https://scout.example"),
            Some("same-origin")
        )));
        assert!(!same_origin(&parts(
            Method::POST,
            Some("https://evil.example"),
            None
        )));
        assert!(!same_origin(&parts(Method::POST, None, Some("cross-site"))));
        assert!(same_origin(&parts(Method::POST, None, None)));
    }

    #[test]
    fn cookie_parsing() {
        let mut h = HeaderMap::new();
        let t = "a".repeat(64);
        h.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("x=1; __Host-Http-session={t}")).unwrap(),
        );
        assert_eq!(token_from(&h, true).as_deref(), Some(t.as_str()));
        assert_eq!(token_from(&h, false), None);
        h.insert(
            header::COOKIE,
            HeaderValue::from_static("__Host-Http-session=../../etc"),
        );
        assert_eq!(token_from(&h, true), None);
    }
}
