//! Projects, ingest keys, settings and the audit log.

use super::service_accounts::{CONFIG_WRITE, Caller, PROJECTS_CREATE};
use super::views::check_name;
use super::{ApiError, ApiResult, audit};
use crate::AppState;
use crate::auth::{Auth, Role};
use crate::escalation::INTERVALS;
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
    /// How often issues are checked for an escalation (ADR 0031).
    escalation_interval_minutes: i32,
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
pub async fn list_projects(State(s): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    caller.require(Role::Viewer, CONFIG_WRITE)?;
    let projects = projects(&s.db, None).await?;
    let keys = keys(&s.db, &caller, None).await?;
    Ok(Json(json!({ "projects": projects, "keys": keys })))
}

/// One project (archived ones too) with its ingest keys; roles as for the list.
pub async fn get_project(
    State(s): State<AppState>,
    caller: Caller,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    caller.require(Role::Viewer, CONFIG_WRITE)?;
    let project = projects(&s.db, Some(id))
        .await?
        .pop()
        .ok_or_else(ApiError::not_found)?;
    let mut out = json!(project);
    out["keys"] = json!(keys(&s.db, &caller, Some(id)).await?);
    Ok(Json(out))
}

async fn projects(db: &PgPool, id: Option<i64>) -> Result<Vec<ProjectRow>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id, slug, name, allowed_hosts, sensitive_paths, privacy_level, escalation_interval_minutes,
           created_at, archived_at FROM projects
         WHERE $1::bigint IS NULL OR id = $1 ORDER BY archived_at NULLS FIRST, name",
    )
    .bind(id)
    .fetch_all(db)
    .await
}

async fn keys(
    db: &PgPool,
    caller: &Caller,
    project: Option<i64>,
) -> Result<Vec<KeyRow>, sqlx::Error> {
    if !caller.sees_config() {
        return Ok(vec![]);
    }
    sqlx::query_as(
        "SELECT id, project_id, key, label, created_at, revoked_at FROM ingest_keys
         WHERE $1::bigint IS NULL OR project_id = $1 ORDER BY created_at",
    )
    .bind(project)
    .fetch_all(db)
    .await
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
    /// Absent: the default words of the database.
    sensitive_paths: Option<Vec<String>>,
    privacy_level: Option<String>,
    escalation_interval_minutes: Option<i32>,
}

/// id and key
async fn new_key(
    db: impl sqlx::PgExecutor<'_>,
    project: i64,
    label: Option<&str>,
) -> Result<(i64, String), sqlx::Error> {
    let key = ingest::random_token(32);
    let id = sqlx::query_scalar(
        "INSERT INTO ingest_keys (project_id, key, label) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(project)
    .bind(&key)
    .bind(label)
    .fetch_one(db)
    .await?;
    Ok((id, key))
}

fn check_privacy(level: Option<&str>) -> ApiResult<()> {
    match level {
        None | Some("strict" | "identified") => Ok(()),
        Some(_) => Err(ApiError::bad_request("privacy_level: strict or identified")),
    }
}

fn check_interval(minutes: Option<i32>) -> ApiResult<()> {
    match minutes {
        Some(m) if !INTERVALS.contains(&m) => Err(ApiError::bad_request(
            "escalation_interval_minutes: 1, 3, 5, 10, 15, 30 or 60",
        )),
        _ => Ok(()),
    }
}

pub async fn create_project(
    State(s): State<AppState>,
    caller: Caller,
    Json(b): Json<NewProject>,
) -> ApiResult<Json<Value>> {
    caller.require(Role::Admin, PROJECTS_CREATE)?;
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
    let paths = b.sensitive_paths.as_deref().map(check_paths).transpose()?;
    check_privacy(b.privacy_level.as_deref())?;
    check_interval(b.escalation_interval_minutes)?;
    // One transaction: no project without a key.
    let mut tx = s.db.begin().await?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO projects (slug, name, allowed_hosts) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(&slug)
    .bind(name)
    .bind(&hosts)
    .fetch_one(&mut *tx)
    .await?;
    let project: ProjectRow = sqlx::query_as(
        "UPDATE projects SET sensitive_paths = COALESCE($2, sensitive_paths), privacy_level = COALESCE($3, privacy_level),
           escalation_interval_minutes = COALESCE($4, escalation_interval_minutes)
         WHERE id = $1
         RETURNING id, slug, name, allowed_hosts, sensitive_paths, privacy_level, escalation_interval_minutes,
           created_at, archived_at",
    )
    .bind(id)
    .bind(&paths)
    .bind(&b.privacy_level)
    .bind(b.escalation_interval_minutes)
    .fetch_one(&mut *tx)
    .await?;
    let (key_id, key) = new_key(&mut *tx, id, Some("initial")).await?;
    tx.commit().await?;
    audit(
        &s,
        caller.actor(),
        "project.create",
        &slug,
        json!({ "allowed_hosts": hosts, "sensitive_paths": project.sensitive_paths, "privacy_level": project.privacy_level,
                "escalation_interval_minutes": project.escalation_interval_minutes }),
    )
    .await;
    let mut out = json!(project);
    out["key"] = json!(key);
    out["key_id"] = json!(key_id);
    Ok(Json(out))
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
    escalation_interval_minutes: Option<i32>,
}

pub async fn update_project(
    State(s): State<AppState>,
    caller: Caller,
    Path(id): Path<i64>,
    Json(b): Json<ProjectUpdate>,
) -> ApiResult<StatusCode> {
    caller.require(Role::Admin, CONFIG_WRITE)?;
    let hosts = b.allowed_hosts.as_deref().map(check_hosts).transpose()?;
    let paths = b.sensitive_paths.as_deref().map(check_paths).transpose()?;
    let name = b.name.as_deref().map(check_name).transpose()?;
    check_privacy(b.privacy_level.as_deref())?;
    check_interval(b.escalation_interval_minutes)?;
    let n = sqlx::query(
        "UPDATE projects SET name = COALESCE($2, name), allowed_hosts = COALESCE($3, allowed_hosts),
           archived_at = CASE WHEN $4 IS NULL THEN archived_at WHEN $4 THEN COALESCE(archived_at, now()) ELSE NULL END,
           privacy_level = COALESCE($5, privacy_level),
           sensitive_paths = COALESCE($6, sensitive_paths),
           escalation_interval_minutes = COALESCE($7, escalation_interval_minutes)
         WHERE id = $1",
    )
    .bind(id)
    .bind(&name)
    .bind(&hosts)
    .bind(b.archived)
    .bind(&b.privacy_level)
    .bind(&paths)
    .bind(b.escalation_interval_minutes)
    .execute(&s.db)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(ApiError::not_found());
    }
    s.ingest.forget_all_keys();
    audit(
        &s,
        caller.actor(),
        "project.update",
        id,
        json!({ "name": name, "allowed_hosts": hosts, "sensitive_paths": paths, "archived": b.archived, "privacy_level": b.privacy_level,
                "escalation_interval_minutes": b.escalation_interval_minutes }),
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
    caller: Caller,
    Path(id): Path<i64>,
    Json(b): Json<NewKey>,
) -> ApiResult<Json<Value>> {
    caller.require(Role::Admin, CONFIG_WRITE)?;
    let label = b
        .label
        .as_deref()
        .map(|l| crate::enrich::truncate(l.trim(), 120));
    let (key_id, key) = new_key(&s.db, id, label.as_deref())
        .await
        .map_err(|e| match &e {
            sqlx::Error::Database(d) if d.code().as_deref() == Some("23503") => {
                ApiError::not_found()
            }
            _ => e.into(),
        })?;
    audit(
        &s,
        caller.actor(),
        "key.create",
        id,
        json!({ "label": label }),
    )
    .await;
    Ok(Json(json!({ "id": key_id, "key": key, "label": label })))
}

pub async fn revoke_key(
    State(s): State<AppState>,
    caller: Caller,
    Path((project, key_id)): Path<(i64, i64)>,
) -> ApiResult<StatusCode> {
    caller.require(Role::Admin, CONFIG_WRITE)?;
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
        caller.actor(),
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

pub async fn get_settings(State(s): State<AppState>, caller: Caller) -> ApiResult<Json<Value>> {
    caller.require(Role::Admin, CONFIG_WRITE)?;
    let settings = load_settings(&s.db).await?;
    let cfg = &s.ingest.cfg;
    Ok(Json(json!({
        "settings": settings,
        // From the environment, shown for information.
        "environment": { "keep_query_strings": !cfg.strip_query, "rate_limit_ip": cfg.ip_limit, "rate_limit_key": cfg.key_limit },
    })))
}

/// A whole `Settings`. Clients older than the log and span retention do not send those two: then the
/// stored value stays, because falling back to the default could delete data.
#[derive(Deserialize)]
pub struct SettingsBody {
    retention_raw_days: i64,
    retention_hourly_days: i64,
    retention_logs_days: Option<i64>,
    retention_spans_days: Option<i64>,
    noise_hosts: Vec<String>,
}

impl SettingsBody {
    /// Validated, with the gaps filled from what is stored.
    fn over(self, stored: Settings) -> ApiResult<Settings> {
        if !(1..=3650).contains(&self.retention_raw_days)
            || !(7..=3650).contains(&self.retention_hourly_days)
        {
            return Err(ApiError::bad_request(
                "raw report retention must be 1–3650 days, hourly rollups 7–3650 days",
            ));
        }
        let settings = Settings {
            retention_raw_days: self.retention_raw_days,
            retention_hourly_days: self.retention_hourly_days,
            retention_logs_days: self
                .retention_logs_days
                .unwrap_or(stored.retention_logs_days),
            retention_spans_days: self
                .retention_spans_days
                .unwrap_or(stored.retention_spans_days),
            noise_hosts: check_hosts(&self.noise_hosts)?,
        };
        if !(1..=365).contains(&settings.retention_logs_days) {
            return Err(ApiError::bad_request("log retention must be 1–365 days"));
        }
        if !(1..=365).contains(&settings.retention_spans_days) {
            return Err(ApiError::bad_request("span retention must be 1–365 days"));
        }
        Ok(settings)
    }
}

pub async fn put_settings(
    State(s): State<AppState>,
    caller: Caller,
    Json(b): Json<SettingsBody>,
) -> ApiResult<Json<Settings>> {
    caller.require(Role::Admin, CONFIG_WRITE)?;
    let settings = b.over(load_settings(&s.db).await?)?;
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
        caller.actor(),
        "settings.update",
        "app",
        serde_json::to_value(&settings).unwrap_or_default(),
    )
    .await;
    Ok(Json(settings))
}

// --- Audit log ------------------------------------------------------------------------

#[derive(Serialize, sqlx::FromRow)]
pub struct AuditRow {
    id: i64,
    at: DateTime<Utc>,
    /// Name of the user or the service account.
    actor: Option<String>,
    service_account_id: Option<i64>,
    /// Set together with `service_account_id`: the token the change was made with.
    token_id: Option<i64>,
    token: Option<String>,
    action: String,
    target: Option<String>,
    details: Value,
}

#[derive(Deserialize)]
pub struct AuditQuery {
    before: Option<i64>,
    limit: Option<i64>,
}

pub async fn list_audit(
    State(s): State<AppState>,
    auth: Auth,
    Query(q): Query<AuditQuery>,
) -> ApiResult<Json<Vec<AuditRow>>> {
    auth.require(Role::Admin)?;
    let rows = sqlx::query_as(
        "SELECT a.id, a.at, COALESCE(u.username, sa.name) AS actor, a.service_account_id,
                a.service_account_token_id AS token_id, t.name AS token, a.action, a.target, a.details
         FROM audit_log a
         LEFT JOIN users u ON u.id = a.actor_id
         LEFT JOIN service_accounts sa ON sa.id = a.service_account_id
         LEFT JOIN service_account_tokens t ON t.id = a.service_account_token_id
         WHERE a.id < $1 ORDER BY a.id DESC LIMIT $2",
    )
    .bind(q.before.unwrap_or(i64::MAX))
    .bind(q.limit.unwrap_or(100).clamp(1, 500))
    .fetch_all(&s.db)
    .await?;
    Ok(Json(rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_keep_the_stored_retention_when_it_is_not_sent() {
        let stored = Settings {
            retention_logs_days: 90,
            retention_spans_days: 60,
            ..Settings::default()
        };
        let put = |v: Value| {
            serde_json::from_value::<SettingsBody>(v)
                .unwrap()
                .over(stored.clone())
        };
        let mut body = json!({ "retention_raw_days": 10, "retention_hourly_days": 20, "noise_hosts": [" Ads.Example "] });
        let got = put(body.clone()).unwrap();
        assert_eq!(
            (got.retention_raw_days, got.retention_hourly_days),
            (10, 20)
        );
        assert_eq!(
            (got.retention_logs_days, got.retention_spans_days),
            (90, 60)
        );
        assert_eq!(got.noise_hosts, ["ads.example"]);
        body["retention_logs_days"] = json!(7);
        assert_eq!(put(body.clone()).unwrap().retention_logs_days, 7);
        for (field, value) in [
            ("retention_logs_days", 0),
            ("retention_spans_days", 366),
            ("retention_raw_days", 0),
        ] {
            let mut bad = body.clone();
            bad[field] = json!(value);
            assert_eq!(put(bad).unwrap_err().status, StatusCode::BAD_REQUEST);
        }
    }
}
