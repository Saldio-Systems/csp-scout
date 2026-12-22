//! Projects, ingest keys, settings and the audit log.

use super::{ApiError, ApiResult, audit};
use crate::AppState;
use crate::auth::{Auth, Role};
use crate::ingest;
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;

#[derive(Serialize, sqlx::FromRow)]
pub struct ProjectRow {
    id: i64,
    slug: String,
    name: String,
    allowed_hosts: Vec<String>,
    sensitive_paths: Vec<String>,
    privacy_level: String,
    created_at: DateTime<Utc>,
    archived_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct KeyRow {
    id: i64,
    project_id: i64,
    key: String,
    label: Option<String>,
    created_at: DateTime<Utc>,
    revoked_at: Option<DateTime<Utc>>,
}

/// Every role sees the projects (project switcher); only admins see the ingest keys.
pub async fn list_projects(State(s): State<AppState>, auth: Auth) -> ApiResult<Json<Value>> {
    let projects: Vec<ProjectRow> = sqlx::query_as(
        "SELECT id, slug, name, allowed_hosts, sensitive_paths, privacy_level, created_at, archived_at FROM projects ORDER BY archived_at NULLS FIRST, name",
    )
    .fetch_all(&s.db)
    .await?;
    let keys: Vec<KeyRow> = if auth.role == Role::Admin {
        sqlx::query_as("SELECT id, project_id, key, label, created_at, revoked_at FROM ingest_keys ORDER BY created_at")
            .fetch_all(&s.db)
            .await?
    } else {
        vec![]
    };
    Ok(Json(json!({ "projects": projects, "keys": keys })))
}

fn check_hosts(hosts: &[String]) -> ApiResult<Vec<String>> {
    if hosts.len() > 100 {
        return Err(ApiError::bad_request("at most 100 hosts"));
    }
    hosts
        .iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .filter(|h| !h.is_empty())
        .map(|h| {
            let bare = h.strip_prefix("*.").unwrap_or(&h);
            let ok = !bare.is_empty()
                && bare.len() <= 253
                && bare
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-.:".contains(&b));
            ok.then_some(h.clone())
                .ok_or_else(|| ApiError::bad_request(format!("invalid host {h}")))
        })
        .collect()
}

#[derive(Deserialize)]
pub struct NewProject {
    slug: String,
    name: String,
    #[serde(default)]
    allowed_hosts: Vec<String>,
}

async fn new_key(db: &PgPool, project: i64, label: Option<&str>) -> Result<String, sqlx::Error> {
    let key = ingest::random_token(32);
    sqlx::query("INSERT INTO ingest_keys (project_id, key, label) VALUES ($1, $2, $3)")
        .bind(project)
        .bind(&key)
        .bind(label)
        .execute(db)
        .await?;
    Ok(key)
}

pub async fn create_project(
    State(s): State<AppState>,
    auth: Auth,
    Json(b): Json<NewProject>,
) -> ApiResult<Json<Value>> {
    auth.require(Role::Admin)?;
    let slug = b.slug.trim().to_ascii_lowercase();
    let slug_ok = (1..=63).contains(&slug.len())
        && slug
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        && !slug.starts_with('-');
    let name = b.name.trim();
    if !slug_ok || name.is_empty() || name.len() > 120 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_project",
            "slug: a-z, 0-9, hyphen (max. 63); name: 1 to 120 characters",
        ));
    }
    let hosts = check_hosts(&b.allowed_hosts)?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO projects (slug, name, allowed_hosts) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(&slug)
    .bind(name)
    .bind(&hosts)
    .fetch_one(&s.db)
    .await?;
    let key = new_key(&s.db, id, Some("initial")).await?;
    audit(
        &s,
        auth.user_id,
        "project.create",
        &slug,
        json!({ "allowed_hosts": hosts }),
    )
    .await;
    Ok(Json(json!({ "id": id, "key": key })))
}

/// Words in page paths (ADR 0029). Paths are split at everything but letters and digits.
fn check_paths(words: &[String]) -> ApiResult<Vec<String>> {
    if words.len() > 50 {
        return Err(ApiError::bad_request("at most 50 sensitive path words"));
    }
    words
        .iter()
        .map(|w| w.trim().to_ascii_lowercase())
        .filter(|w| !w.is_empty())
        .map(|w| {
            let ok = w.len() <= 40 && w.bytes().all(|b| b.is_ascii_alphanumeric());
            ok.then_some(w.clone()).ok_or_else(|| {
                ApiError::bad_request(format!("invalid path word {w}: a-z and 0-9, max. 40"))
            })
        })
        .collect()
}

#[derive(Deserialize)]
pub struct ProjectUpdate {
    name: Option<String>,
    allowed_hosts: Option<Vec<String>>,
    sensitive_paths: Option<Vec<String>>,
    archived: Option<bool>,
    privacy_level: Option<String>,
}

pub async fn update_project(
    State(s): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
    Json(b): Json<ProjectUpdate>,
) -> ApiResult<StatusCode> {
    auth.require(Role::Admin)?;
    let hosts = b.allowed_hosts.as_deref().map(check_hosts).transpose()?;
    let paths = b.sensitive_paths.as_deref().map(check_paths).transpose()?;
    let name = b
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty() && n.len() <= 120);
    if b.privacy_level
        .as_deref()
        .is_some_and(|l| !matches!(l, "strict" | "identified"))
    {
        return Err(ApiError::bad_request("privacy_level: strict or identified"));
    }
    let n = sqlx::query(
        "UPDATE projects SET name = COALESCE($2, name), allowed_hosts = COALESCE($3, allowed_hosts),
           archived_at = CASE WHEN $4 IS NULL THEN archived_at WHEN $4 THEN COALESCE(archived_at, now()) ELSE NULL END,
           privacy_level = COALESCE($5, privacy_level),
           sensitive_paths = COALESCE($6, sensitive_paths)
         WHERE id = $1",
    )
    .bind(id)
    .bind(name)
    .bind(&hosts)
    .bind(b.archived)
    .bind(&b.privacy_level)
    .bind(&paths)
    .execute(&s.db)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(ApiError::not_found());
    }
    s.ingest.forget_all_keys();
    audit(
        &s,
        auth.user_id,
        "project.update",
        id,
        json!({ "name": name, "allowed_hosts": hosts, "sensitive_paths": paths, "archived": b.archived, "privacy_level": b.privacy_level }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct NewKey {
    label: Option<String>,
}

pub async fn create_key(
    State(s): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
    Json(b): Json<NewKey>,
) -> ApiResult<Json<Value>> {
    auth.require(Role::Admin)?;
    let label = b
        .label
        .as_deref()
        .map(|l| crate::enrich::truncate(l.trim(), 120));
    let key = new_key(&s.db, id, label.as_deref())
        .await
        .map_err(|e| match &e {
            sqlx::Error::Database(d) if d.code().as_deref() == Some("23503") => {
                ApiError::not_found()
            }
            _ => e.into(),
        })?;
    audit(
        &s,
        auth.user_id,
        "key.create",
        id,
        json!({ "label": label }),
    )
    .await;
    Ok(Json(json!({ "key": key })))
}

pub async fn revoke_key(
    State(s): State<AppState>,
    auth: Auth,
    Path((project, key_id)): Path<(i64, i64)>,
) -> ApiResult<StatusCode> {
    auth.require(Role::Admin)?;
    let key: String = sqlx::query_scalar(
        "UPDATE ingest_keys SET revoked_at = COALESCE(revoked_at, now()) WHERE id = $1 AND project_id = $2 RETURNING key",
    )
    .bind(key_id)
    .bind(project)
    .fetch_optional(&s.db)
    .await?
    .ok_or_else(ApiError::not_found)?;
    s.ingest.forget_all_keys();
    audit(
        &s,
        auth.user_id,
        "key.revoke",
        key_id,
        json!({ "project": project, "key_prefix": &key[..6] }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

// --- Settings ----------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Settings {
    /// Raw reports are deleted after this many days.
    pub retention_raw_days: i64,
    /// Hourly rollups (long-term charts) are deleted after this many days.
    pub retention_hourly_days: i64,
    /// Sentry logs and their minute rollup are deleted after this many days (ADR 0017).
    #[serde(default = "default_log_days")]
    pub retention_logs_days: i64,
    /// Sentry spans are deleted after this many days (ADR 0017).
    #[serde(default = "default_log_days")]
    pub retention_spans_days: i64,
    /// Blocked hosts that count as noise (`host` or `*.domain`), e.g. injected ad or extension hosts.
    pub noise_hosts: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            retention_raw_days: 30,
            retention_hourly_days: 395,
            retention_logs_days: default_log_days(),
            retention_spans_days: default_log_days(),
            noise_hosts: vec![],
        }
    }
}

/// Settings saved before logs or spans existed have no value yet: 14 days.
fn default_log_days() -> i64 {
    14
}

pub async fn load_settings(db: &PgPool) -> Result<Settings, sqlx::Error> {
    let v: Option<Value> = sqlx::query_scalar("SELECT value FROM settings WHERE key = 'app'")
        .fetch_optional(db)
        .await?;
    Ok(v.and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default())
}

pub async fn get_settings(State(s): State<AppState>, auth: Auth) -> ApiResult<Json<Value>> {
    auth.require(Role::Admin)?;
    let settings = load_settings(&s.db).await?;
    let cfg = &s.ingest.cfg;
    Ok(Json(json!({
        "settings": settings,
        // From the environment, shown for information.
        "environment": { "keep_query_strings": !cfg.strip_query, "rate_limit_ip": cfg.ip_limit, "rate_limit_key": cfg.key_limit },
    })))
}

pub async fn put_settings(
    State(s): State<AppState>,
    auth: Auth,
    Json(b): Json<Settings>,
) -> ApiResult<Json<Settings>> {
    auth.require(Role::Admin)?;
    if !(1..=3650).contains(&b.retention_raw_days) || !(7..=3650).contains(&b.retention_hourly_days)
    {
        return Err(ApiError::bad_request(
            "Aufbewahrung: Rohdaten 1–3650 Tage, Stunden-Rollups 7–3650 Tage",
        ));
    }
    if !(1..=365).contains(&b.retention_logs_days) {
        return Err(ApiError::bad_request("log retention must be 1–365 days"));
    }
    if !(1..=365).contains(&b.retention_spans_days) {
        return Err(ApiError::bad_request("span retention must be 1–365 days"));
    }
    let settings = Settings {
        noise_hosts: check_hosts(&b.noise_hosts)?,
        ..b
    };
    sqlx::query(
        "INSERT INTO settings (key, value, updated_at) VALUES ('app', $1, now())
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = now()",
    )
    .bind(serde_json::to_value(&settings).expect("serialisable"))
    .execute(&s.db)
    .await?;
    *s.ingest.noise_hosts.write().unwrap() = settings.noise_hosts.clone();
    audit(
        &s,
        auth.user_id,
        "settings.update",
        "app",
        serde_json::to_value(&settings).unwrap_or_default(),
    )
    .await;
    Ok(Json(settings))
}

// --- Audit log ------------------------------------------------------------------------

/// id, at, actor, action, target, details
type AuditRow = (
    i64,
    DateTime<Utc>,
    Option<String>,
    String,
    Option<String>,
    Value,
);

#[derive(Deserialize)]
pub struct AuditQuery {
    before: Option<i64>,
    limit: Option<i64>,
}

pub async fn list_audit(
    State(s): State<AppState>,
    auth: Auth,
    Query(q): Query<AuditQuery>,
) -> ApiResult<Json<Value>> {
    auth.require(Role::Admin)?;
    let rows: Vec<AuditRow> = sqlx::query_as(
        "SELECT a.id, a.at, u.username, a.action, a.target, a.details FROM audit_log a
         LEFT JOIN users u ON u.id = a.actor_id
         WHERE a.id < $1 ORDER BY a.id DESC LIMIT $2",
    )
    .bind(q.before.unwrap_or(i64::MAX))
    .bind(q.limit.unwrap_or(100).clamp(1, 500))
    .fetch_all(&s.db)
    .await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|(id, at, actor, action, target, details)| {
            json!({ "id": id, "at": at, "actor": actor, "action": action, "target": target, "details": details })
        })
        .collect();
    Ok(Json(json!(items)))
}
