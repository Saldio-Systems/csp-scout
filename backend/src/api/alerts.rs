//! Integrations (admin) and alert rules (analyst and up), ADR 0010.
//! Secrets are write-only: no answer and no audit entry ever contains one.

use super::service_accounts::{CONFIG_WRITE, Caller};
use super::views::check_name;
use super::{Actor, ApiError, ApiResult, audit};
use crate::AppState;
use crate::alerts::send::Outcome;
use crate::alerts::{self, SEVERITIES, Secrets, TRIGGERS};
use crate::api::query::{self, Filter};
use crate::auth::{Auth, Role};
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, QueryBuilder};

const KINDS: &[&str] = &["ntfy", "webhook", "email"];
/// Fields of an issue: the only ones event rules can filter on.
const ISSUE_FIELDS: &[&str] = &[
    "directive",
    "blocked_kind",
    "blocked_host",
    "document_host",
    "source_file",
    "report_type",
    "level",
];
const MAX_RULES_PER_PROJECT: i64 = 100;
const MAX_TARGETS: usize = 10;

fn bad(message: impl Into<String>) -> ApiError {
    ApiError::bad_request(message)
}

fn push_in(q: &mut QueryBuilder<Postgres>, ids: &[i64]) {
    q.push("(");
    let mut list = q.separated(", ");
    for id in ids {
        list.push_bind(*id);
    }
    list.push_unseparated(")");
}

fn check_url(v: Option<&Value>, what: &str) -> ApiResult<String> {
    let s = v.and_then(Value::as_str).unwrap_or_default().trim();
    let ok = s.len() <= 2048
        && url::Url::parse(s)
            .is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.host().is_some());
    ok.then(|| s.to_owned())
        .ok_or_else(|| bad(format!("{what}: an http(s) URL")))
}

fn check_secret(v: &str) -> ApiResult<()> {
    if v.len() > 1024 || v.chars().any(char::is_control) {
        return Err(bad(
            "secret values: at most 1024 characters, no control characters",
        ));
    }
    Ok(())
}

/// Validates the non-secret config of a kind and returns it normalised, together with the
/// secrets this config uses (others are dropped, e.g. a token after switching auth to none).
fn check_config(kind: &str, c: &Value, s: Secrets) -> ApiResult<(Value, Secrets)> {
    let text = |k: &str| c.get(k).and_then(Value::as_str).unwrap_or_default().trim();
    let mut keep = Secrets::default();
    let config = match kind {
        "ntfy" => {
            let server = check_url(c.get("server"), "ntfy server")?;
            let topic = text("topic");
            if topic.is_empty()
                || topic.len() > 64
                || !topic
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            {
                return Err(bad("ntfy topic: 1 to 64 of A-Z, a-z, 0-9, _ and -"));
            }
            let tags: Vec<String> = c
                .get("tags")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|t| t.as_str().unwrap_or_default().trim().to_owned())
                .filter(|t| !t.is_empty())
                .collect();
            if tags.len() > 10
                || tags
                    .iter()
                    .any(|t| t.len() > 32 || t.contains(',') || t.chars().any(char::is_control))
            {
                return Err(bad(
                    "ntfy tags: at most 10, each up to 32 characters, no commas",
                ));
            }
            let auth = match text("auth") {
                "" => "none",
                a => a,
            };
            let mut out = json!({ "server": server, "topic": topic, "tags": tags, "auth": auth });
            match auth {
                "none" => {}
                "token" => keep.token = Some(s.token.ok_or_else(|| bad("ntfy token missing"))?),
                "basic" => {
                    let user = text("username");
                    if user.is_empty() || user.len() > 128 || user.contains(':') {
                        return Err(bad("ntfy username: 1 to 128 characters, no colon"));
                    }
                    out["username"] = user.into();
                    keep.password = Some(s.password.ok_or_else(|| bad("ntfy password missing"))?);
                }
                _ => return Err(bad("ntfy auth: none, token or basic")),
            }
            out
        }
        "webhook" => {
            let url = check_url(c.get("url"), "webhook url")?;
            keep.signing_secret = Some(
                s.signing_secret
                    .ok_or_else(|| bad("signing secret missing: rotate it"))?,
            );
            let mut out = json!({ "url": url });
            let header = text("auth_header");
            if !header.is_empty() {
                let lower = header.to_ascii_lowercase();
                let reserved = [
                    "host",
                    "connection",
                    "transfer-encoding",
                    "content-length",
                    "content-type",
                ]
                .contains(&lower.as_str())
                    || lower.starts_with("webhook-");
                if header.len() > 64
                    || reserved
                    || !header
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                {
                    return Err(bad("auth header: a header name, not a reserved one"));
                }
                out["auth_header"] = header.into();
                keep.header_value = Some(
                    s.header_value
                        .ok_or_else(|| bad("auth header value missing"))?,
                );
            }
            out
        }
        "email" => {
            let mut to: Vec<String> = alerts::email::recipients(c)
                .map(|a| a.trim().to_owned())
                .collect();
            to.sort();
            to.dedup();
            if to.is_empty() || to.len() > alerts::email::MAX_RECIPIENTS {
                return Err(bad("recipients: 1 to 20 email addresses"));
            }
            if let Some(a) = to
                .iter()
                .find(|a| a.len() > 254 || a.parse::<lettre::Address>().is_err())
            {
                return Err(bad(format!("recipients: {a} is not an email address")));
            }
            let digest = c.get("digest_minutes").map_or(Some(0), Value::as_i64);
            if !digest.is_some_and(|d| d == 0 || (5..=1440).contains(&d)) {
                return Err(bad("digest: 0 (off) or 5 to 1440 minutes"));
            }
            json!({ "to": to, "digest_minutes": digest })
        }
        _ => return Err(bad("kind: ntfy, webhook or email")),
    };
    Ok((config, keep))
}

async fn check_projects(db: &PgPool, mut ids: Vec<i64>) -> ApiResult<Vec<i64>> {
    ids.sort_unstable();
    ids.dedup();
    if ids.len() > 100 {
        return Err(bad("at most 100 projects"));
    }
    if ids.is_empty() {
        return Ok(ids);
    }
    let mut q = QueryBuilder::new("SELECT count(*) FROM projects WHERE id IN ");
    push_in(&mut q, &ids);
    let n: i64 = q.build_query_scalar().fetch_one(db).await?;
    if n != ids.len() as i64 {
        return Err(bad("unknown project"));
    }
    Ok(ids)
}

fn seal(s: &AppState, secrets: &Secrets) -> ApiResult<Option<Vec<u8>>> {
    s.alerts
        .seal(secrets)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, "secrets_key_missing", e))
}

// --- Integrations ------------------------------------------------------------------------

#[derive(Serialize, sqlx::FromRow)]
pub struct IntegrationRow {
    id: i64,
    name: String,
    kind: String,
    /// Admins only; null for other roles.
    config: Value,
    has_secret: bool,
    project_ids: Vec<i64>,
    enabled: bool,
    last_success_at: Option<DateTime<Utc>>,
    last_error_at: Option<DateTime<Utc>>,
    /// Admins with a session only: it can quote the answer of the target, so a token could read
    /// internal services through it.
    last_error: Option<String>,
    updated_at: DateTime<Utc>,
}

#[derive(Deserialize)]
pub struct ProjectQuery {
    project: Option<i64>,
}

/// Every role may list them (rule editors pick targets); configuration only for admins.
pub async fn list_integrations(
    State(s): State<AppState>,
    caller: Caller,
    Query(q): Query<ProjectQuery>,
) -> ApiResult<Json<Vec<IntegrationRow>>> {
    caller.require(Role::Viewer, CONFIG_WRITE)?;
    Ok(Json(integrations(&s.db, &caller, q.project, None).await?))
}

pub async fn get_integration(
    State(s): State<AppState>,
    caller: Caller,
    Path(id): Path<i64>,
) -> ApiResult<Json<IntegrationRow>> {
    caller.require(Role::Viewer, CONFIG_WRITE)?;
    integrations(&s.db, &caller, None, Some(id))
        .await?
        .pop()
        .map(Json)
        .ok_or_else(ApiError::not_found)
}

async fn integrations(
    db: &PgPool,
    caller: &Caller,
    project: Option<i64>,
    id: Option<i64>,
) -> Result<Vec<IntegrationRow>, sqlx::Error> {
    let mut rows: Vec<IntegrationRow> = sqlx::query_as(
        "SELECT id, name, kind, config, (secret IS NOT NULL) AS has_secret, project_ids, enabled,
                last_success_at, last_error_at, last_error, updated_at
         FROM integrations
         WHERE ($1::bigint IS NULL OR project_ids = '{}' OR $1 = ANY(project_ids))
           AND ($2::bigint IS NULL OR id = $2)
         ORDER BY name",
    )
    .bind(project)
    .bind(id)
    .fetch_all(db)
    .await?;
    for r in &mut rows {
        if !caller.sees_config() {
            r.config = Value::Null;
        }
        if !caller.is_admin_user() {
            r.last_error = None;
        }
    }
    Ok(rows)
}

/// Secret fields: absent keeps the stored value, "" removes it, any other value replaces it.
#[derive(Deserialize, Default)]
pub struct SecretsPatch {
    token: Option<String>,
    password: Option<String>,
    header_value: Option<String>,
}

impl SecretsPatch {
    fn apply(self, s: &mut Secrets) -> ApiResult<()> {
        for (patch, slot) in [
            (self.token, &mut s.token),
            (self.password, &mut s.password),
            (self.header_value, &mut s.header_value),
        ] {
            match patch {
                None => {}
                Some(v) if v.is_empty() => *slot = None,
                Some(v) => {
                    check_secret(&v)?;
                    *slot = Some(v);
                }
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
pub struct IntegrationBody {
    name: Option<String>,
    kind: Option<String>,
    config: Option<Value>,
    #[serde(default)]
    secrets: SecretsPatch,
    project_ids: Option<Vec<i64>>,
    enabled: Option<bool>,
    #[serde(default)]
    rotate_signing_secret: bool,
}

pub async fn create_integration(
    State(s): State<AppState>,
    caller: Caller,
    Json(b): Json<IntegrationBody>,
) -> ApiResult<Json<Value>> {
    caller.require(Role::Admin, CONFIG_WRITE)?;
    let name = check_name(b.name.as_deref().unwrap_or_default())?;
    let kind = b.kind.as_deref().unwrap_or_default();
    if !KINDS.contains(&kind) {
        return Err(bad("kind: ntfy, webhook or email"));
    }
    if kind == "email" && s.alerts.smtp.is_none() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "smtp_not_configured",
            "email needs an SMTP server: set SMTP_HOST and SMTP_FROM",
        ));
    }
    let mut secrets = Secrets::default();
    b.secrets.apply(&mut secrets)?;
    // Shown once, like an ingest key.
    let signing_secret = (kind == "webhook").then(alerts::new_signing_secret);
    secrets.signing_secret = signing_secret.clone();
    let (config, secrets) = check_config(kind, &b.config.unwrap_or(json!({})), secrets)?;
    let projects = check_projects(&s.db, b.project_ids.unwrap_or_default()).await?;
    let enabled = b.enabled.unwrap_or(true);
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO integrations (name, kind, config, secret, project_ids, enabled)
         VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
    )
    .bind(&name)
    .bind(kind)
    .bind(&config)
    .bind(seal(&s, &secrets)?)
    .bind(&projects)
    .bind(enabled)
    .fetch_one(&s.db)
    .await?;
    audit(
        &s,
        caller.actor(),
        "integration.create",
        id,
        json!({ "name": name, "kind": kind, "config": config, "project_ids": projects, "enabled": enabled }),
    )
    .await;
    Ok(Json(json!({ "id": id, "signing_secret": signing_secret })))
}

/// name, kind, config, secret, project_ids, enabled
type StoredIntegration = (String, String, Value, Option<Vec<u8>>, Vec<i64>, bool);

pub async fn update_integration(
    State(s): State<AppState>,
    caller: Caller,
    Path(id): Path<i64>,
    Json(b): Json<IntegrationBody>,
) -> ApiResult<Json<Value>> {
    caller.require(Role::Admin, CONFIG_WRITE)?;
    let (name, kind, config, secret, projects, enabled): StoredIntegration = sqlx::query_as(
        "SELECT name, kind, config, secret, project_ids, enabled FROM integrations WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&s.db)
    .await?
    .ok_or_else(ApiError::not_found)?;
    if b.kind.as_deref().is_some_and(|k| k != kind) {
        return Err(bad("the kind of an integration cannot change"));
    }
    // Without the key the stored secrets are lost: the checks below ask for them again.
    let mut secrets = s.alerts.open(secret.as_deref()).unwrap_or_default();
    forget_credentials_on_new_target(&kind, &config, b.config.as_ref(), &mut secrets);
    let touched = b.secrets_touched();
    b.secrets.apply(&mut secrets)?;
    let signing_secret =
        (b.rotate_signing_secret && kind == "webhook").then(alerts::new_signing_secret);
    if signing_secret.is_some() {
        secrets.signing_secret = signing_secret.clone();
    }
    let name = match b.name.as_deref() {
        Some(n) => check_name(n)?,
        None => name,
    };
    let (config, secrets) = check_config(&kind, b.config.as_ref().unwrap_or(&config), secrets)?;
    let projects = match b.project_ids {
        Some(p) => check_projects(&s.db, p).await?,
        None => projects,
    };
    let enabled = b.enabled.unwrap_or(enabled);
    sqlx::query(
        "UPDATE integrations SET name = $2, config = $3, secret = $4, project_ids = $5, enabled = $6,
                updated_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .bind(&name)
    .bind(&config)
    .bind(seal(&s, &secrets)?)
    .bind(&projects)
    .bind(enabled)
    .execute(&s.db)
    .await?;
    audit(
        &s,
        caller.actor(),
        "integration.update",
        id,
        json!({ "name": name, "config": config, "project_ids": projects, "enabled": enabled,
                "secrets_changed": touched || signing_secret.is_some() }),
    )
    .await;
    Ok(Json(json!({ "signing_secret": signing_secret })))
}

/// Stored credentials only go to the host they were entered for: when the
/// target changes, the admin must enter them again (otherwise a write-only
/// token could be read back by pointing the integration at one's own server).
/// The webhook signing secret stays: it is ours and was already shown.
fn forget_credentials_on_new_target(
    kind: &str,
    old: &Value,
    new: Option<&Value>,
    secrets: &mut Secrets,
) {
    let field = if kind == "ntfy" { "server" } else { "url" };
    if new.is_some_and(|n| n.get(field) != old.get(field)) {
        secrets.token = None;
        secrets.password = None;
        secrets.header_value = None;
    }
}

impl IntegrationBody {
    fn secrets_touched(&self) -> bool {
        let p = &self.secrets;
        p.token.is_some() || p.password.is_some() || p.header_value.is_some()
    }
}

pub async fn delete_integration(
    State(s): State<AppState>,
    caller: Caller,
    Path(id): Path<i64>,
) -> ApiResult<StatusCode> {
    caller.require(Role::Admin, CONFIG_WRITE)?;
    let name: String = sqlx::query_scalar("DELETE FROM integrations WHERE id = $1 RETURNING name")
        .bind(id)
        .fetch_optional(&s.db)
        .await?
        .ok_or_else(ApiError::not_found)?;
    audit(
        &s,
        caller.actor(),
        "integration.delete",
        id,
        json!({ "name": name }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// Sends a test message right away and answers with the result.
pub async fn test_integration(
    State(s): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    auth.require(Role::Admin)?;
    let (name, kind, config, secret): (String, String, Value, Option<Vec<u8>>) =
        sqlx::query_as("SELECT name, kind, config, secret FROM integrations WHERE id = $1")
            .bind(id)
            .fetch_optional(&s.db)
            .await?
            .ok_or_else(ApiError::not_found)?;
    let secrets = s
        .alerts
        .open(secret.as_deref())
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, "secrets_key_missing", e))?;
    let msg = alerts::test_message(&name, s.alerts.public_url.as_deref());
    let msg_id = format!("msg_test_{}", crate::ingest::random_token(16));
    let outcome = alerts::send::deliver(&s.alerts, &kind, &config, &secrets, &msg, &msg_id).await;
    alerts::dispatch::record_health(&s.db, id, &outcome).await?;
    let (ok, status, error) = match outcome {
        Outcome::Sent(st) => (true, Some(st), None),
        Outcome::Retry(st, e) | Outcome::Failed(st, e) => (false, st, Some(e)),
    };
    audit(
        &s,
        auth.user_id,
        "integration.test",
        id,
        json!({ "ok": ok, "http_status": status }),
    )
    .await;
    Ok(Json(
        json!({ "ok": ok, "http_status": status, "error": error }),
    ))
}

#[derive(Serialize, sqlx::FromRow)]
pub struct DeliveryRow {
    id: i64,
    rule_id: Option<i64>,
    rule: Option<String>,
    integration_id: i64,
    integration: String,
    kind: String,
    title: Option<String>,
    status: String,
    attempts: i32,
    created_at: DateTime<Utc>,
    sent_at: Option<DateTime<Utc>>,
    next_attempt_at: DateTime<Utc>,
    http_status: Option<i32>,
    error: Option<String>,
}

async fn deliveries(db: &PgPool, column: &str, id: i64) -> ApiResult<Vec<DeliveryRow>> {
    let sql = format!(
        "SELECT d.id, d.rule_id, r.name AS rule, d.integration_id, i.name AS integration, d.kind,
                d.message->>'title' AS title, d.status, d.attempts, d.created_at, d.sent_at,
                d.next_attempt_at, d.http_status, d.error
         FROM alert_deliveries d JOIN integrations i ON i.id = d.integration_id
         LEFT JOIN alert_rules r ON r.id = d.rule_id
         WHERE d.{column} = $1 ORDER BY d.id DESC LIMIT 50"
    );
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_all(db)
        .await?)
}

pub async fn integration_deliveries(
    State(s): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> ApiResult<Json<Vec<DeliveryRow>>> {
    auth.require(Role::Admin)?;
    Ok(Json(deliveries(&s.db, "integration_id", id).await?))
}

// --- Alert rules -------------------------------------------------------------------------

#[derive(Serialize, sqlx::FromRow)]
pub struct RuleRow {
    id: i64,
    project_id: i64,
    name: String,
    enabled: bool,
    trigger: String,
    filter: Value,
    threshold: Option<i64>,
    window_minutes: Option<i32>,
    severity: String,
    notify_resolved: bool,
    state: String,
    state_changed_at: Option<DateTime<Utc>>,
    created_by: Option<String>,
    updated_at: DateTime<Utc>,
    last_delivery_at: Option<DateTime<Utc>>,
    #[sqlx(skip)]
    targets: Vec<i64>,
}

#[derive(Deserialize)]
pub struct RulesQuery {
    project: i64,
}

pub async fn list_rules(
    State(s): State<AppState>,
    caller: Caller,
    Query(q): Query<RulesQuery>,
) -> ApiResult<Json<Vec<RuleRow>>> {
    caller.require(Role::Viewer, CONFIG_WRITE)?;
    Ok(Json(rules(&s.db, "project_id", q.project).await?))
}

pub async fn get_rule(
    State(s): State<AppState>,
    caller: Caller,
    Path(id): Path<i64>,
) -> ApiResult<Json<RuleRow>> {
    caller.require(Role::Viewer, CONFIG_WRITE)?;
    rules(&s.db, "id", id)
        .await?
        .pop()
        .map(Json)
        .ok_or_else(ApiError::not_found)
}

async fn rules(db: &PgPool, column: &str, id: i64) -> Result<Vec<RuleRow>, sqlx::Error> {
    let sql = format!(
        "SELECT r.id, r.project_id, r.name, r.enabled, r.trigger, r.filter, r.threshold, r.window_minutes,
                r.severity, r.notify_resolved, r.state, r.state_changed_at, COALESCE(u.username, sa.name) AS created_by,
                r.updated_at,
                (SELECT max(d.created_at) FROM alert_deliveries d WHERE d.rule_id = r.id) AS last_delivery_at
         FROM alert_rules r LEFT JOIN users u ON u.id = r.created_by
         LEFT JOIN service_accounts sa ON sa.id = r.created_by_service_account
         WHERE r.{column} = $1 ORDER BY r.name, r.id"
    );
    let mut rules: Vec<RuleRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_all(db)
        .await?;
    let sql = format!(
        "SELECT t.rule_id, t.integration_id FROM alert_rule_targets t
         JOIN alert_rules r ON r.id = t.rule_id WHERE r.{column} = $1 ORDER BY t.integration_id"
    );
    let targets: Vec<(i64, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_all(db)
        .await?;
    for r in &mut rules {
        r.targets = targets
            .iter()
            .filter(|(rule, _)| *rule == r.id)
            .map(|(_, i)| *i)
            .collect();
    }
    Ok(rules)
}

#[derive(Deserialize)]
pub struct RuleBody {
    project_id: Option<i64>,
    name: Option<String>,
    enabled: Option<bool>,
    trigger: Option<String>,
    filter: Option<Value>,
    threshold: Option<i64>,
    window_minutes: Option<i32>,
    severity: Option<String>,
    notify_resolved: Option<bool>,
    targets: Option<Vec<i64>>,
}

/// A whole rule, after merging a body into the stored one.
#[derive(Debug, Clone, PartialEq)]
struct Rule {
    name: String,
    enabled: bool,
    trigger: String,
    filter: Value,
    threshold: Option<i64>,
    window_minutes: Option<i32>,
    severity: String,
    notify_resolved: bool,
    targets: Vec<i64>,
}

impl Rule {
    fn merge(self, b: RuleBody) -> Rule {
        Rule {
            name: b.name.unwrap_or(self.name),
            enabled: b.enabled.unwrap_or(self.enabled),
            trigger: b.trigger.unwrap_or(self.trigger),
            filter: b.filter.unwrap_or(self.filter),
            threshold: b.threshold.or(self.threshold),
            window_minutes: b.window_minutes.or(self.window_minutes),
            severity: b.severity.unwrap_or(self.severity),
            notify_resolved: b.notify_resolved.unwrap_or(self.notify_resolved),
            targets: b.targets.unwrap_or(self.targets),
        }
    }

    /// Everything that can be checked without the database.
    fn check(mut self) -> ApiResult<Rule> {
        self.name = check_name(&self.name)?;
        if !TRIGGERS.contains(&self.trigger.as_str()) {
            return Err(bad(format!("trigger: one of {}", TRIGGERS.join(", "))));
        }
        if !SEVERITIES.contains(&self.severity.as_str()) {
            return Err(bad("severity: info, warning or critical"));
        }
        if self.filter.to_string().len() > 32 * 1024 {
            return Err(bad("filter too large"));
        }
        let filter: Filter =
            serde_json::from_value(self.filter.clone()).map_err(|_| bad("invalid filter"))?;
        let on_issues = self.trigger.starts_with("issue.");
        for field in filter.fields()? {
            // Issue-only fields (report_type, level) exist on issues, not on reports.
            let col = if on_issues {
                query::issue_column(field)?
            } else {
                query::column(field)?
            };
            let ok = match self.trigger.as_str() {
                _ if on_issues => ISSUE_FIELDS.contains(&field),
                "host.new" => field == "blocked_host",
                "anomaly" => col.rollup(),
                _ => true,
            };
            if !ok {
                return Err(bad(format!(
                    "field {field} cannot be used with trigger {}",
                    self.trigger
                )));
            }
        }
        // Values and operators are only checked when the filter becomes SQL.
        if on_issues {
            filter.push_issue(&mut QueryBuilder::new(""))?;
        } else {
            filter.push(&mut QueryBuilder::new(""))?;
        }
        if self.trigger == "threshold" {
            if !self
                .threshold
                .is_some_and(|t| (1..=1_000_000_000).contains(&t))
            {
                return Err(bad("threshold: 1 to 1000000000 reports"));
            }
            if !self.window_minutes.is_some_and(|w| (5..=1440).contains(&w)) {
                return Err(bad("window: 5 to 1440 minutes"));
            }
        } else {
            self.threshold = None;
            self.window_minutes = None;
        }
        self.targets.sort_unstable();
        self.targets.dedup();
        if self.targets.is_empty() || self.targets.len() > MAX_TARGETS {
            return Err(bad(format!("targets: 1 to {MAX_TARGETS} integrations")));
        }
        Ok(self)
    }

    /// Changes that make the current firing state meaningless.
    fn same_condition(&self, other: &Rule) -> bool {
        self.trigger == other.trigger
            && self.filter == other.filter
            && self.threshold == other.threshold
            && self.window_minutes == other.window_minutes
    }
}

async fn check_targets(db: &PgPool, project: i64, targets: &[i64]) -> ApiResult<()> {
    let mut q = QueryBuilder::new("SELECT count(*) FROM integrations WHERE id IN ");
    push_in(&mut q, targets);
    q.push(" AND (project_ids = '{}' OR ")
        .push_bind(project)
        .push(" = ANY(project_ids))");
    let n: i64 = q.build_query_scalar().fetch_one(db).await?;
    if n != targets.len() as i64 {
        return Err(bad("unknown integration, or not allowed for this project"));
    }
    Ok(())
}

async fn save_targets(
    conn: &mut sqlx::PgConnection,
    rule: i64,
    targets: &[i64],
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM alert_rule_targets WHERE rule_id = $1")
        .bind(rule)
        .execute(&mut *conn)
        .await?;
    let mut q =
        QueryBuilder::<Postgres>::new("INSERT INTO alert_rule_targets (rule_id, integration_id) ");
    q.push_values(targets, |mut b, t| {
        b.push_bind(rule).push_bind(*t);
    });
    q.build().execute(conn).await?;
    Ok(())
}

fn audit_details(project: i64, r: &Rule) -> Value {
    json!({ "project_id": project, "name": r.name, "trigger": r.trigger, "enabled": r.enabled,
            "severity": r.severity, "targets": r.targets })
}

pub async fn create_rule(
    State(s): State<AppState>,
    caller: Caller,
    Json(b): Json<RuleBody>,
) -> ApiResult<Json<Value>> {
    caller.require(Role::Analyst, CONFIG_WRITE)?;
    let project = b.project_id.ok_or_else(|| bad("project_id missing"))?;
    let rule = Rule {
        name: String::new(),
        enabled: true,
        trigger: String::new(),
        filter: json!({ "and": [] }),
        threshold: None,
        window_minutes: None,
        severity: "warning".into(),
        notify_resolved: true,
        targets: vec![],
    }
    .merge(b)
    .check()?;
    let exists: Option<i64> = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM alert_rules WHERE project_id = $1) FROM projects WHERE id = $1",
    )
    .bind(project)
    .fetch_optional(&s.db)
    .await?;
    match exists {
        None => return Err(bad("unknown project")),
        Some(n) if n >= MAX_RULES_PER_PROJECT => {
            return Err(bad(format!(
                "at most {MAX_RULES_PER_PROJECT} alert rules per project"
            )));
        }
        Some(_) => {}
    }
    check_targets(&s.db, project, &rule.targets).await?;
    let (user, account) = match caller.actor() {
        Actor::User(id) => (Some(id), None),
        Actor::ServiceAccount { id, .. } => (None, Some(id)),
    };
    let mut tx = s.db.begin().await?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO alert_rules (project_id, name, enabled, trigger, filter, threshold, window_minutes,
                                  severity, notify_resolved, created_by, created_by_service_account)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) RETURNING id",
    )
    .bind(project)
    .bind(&rule.name)
    .bind(rule.enabled)
    .bind(&rule.trigger)
    .bind(&rule.filter)
    .bind(rule.threshold)
    .bind(rule.window_minutes)
    .bind(&rule.severity)
    .bind(rule.notify_resolved)
    .bind(user)
    .bind(account)
    .fetch_one(&mut *tx)
    .await?;
    save_targets(&mut tx, id, &rule.targets).await?;
    tx.commit().await?;
    audit(
        &s,
        caller.actor(),
        "alert.create",
        id,
        audit_details(project, &rule),
    )
    .await;
    Ok(Json(json!({ "id": id })))
}

/// project_id, name, enabled, trigger, filter, threshold, window_minutes, severity, notify_resolved
type StoredRule = (
    i64,
    String,
    bool,
    String,
    Value,
    Option<i64>,
    Option<i32>,
    String,
    bool,
);

pub async fn update_rule(
    State(s): State<AppState>,
    caller: Caller,
    Path(id): Path<i64>,
    Json(b): Json<RuleBody>,
) -> ApiResult<StatusCode> {
    caller.require(Role::Analyst, CONFIG_WRITE)?;
    let (
        project,
        name,
        enabled,
        trigger,
        filter,
        threshold,
        window_minutes,
        severity,
        notify_resolved,
    ): StoredRule = sqlx::query_as(
        "SELECT project_id, name, enabled, trigger, filter, threshold, window_minutes, severity,
                    notify_resolved
             FROM alert_rules WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&s.db)
    .await?
    .ok_or_else(ApiError::not_found)?;
    if b.project_id.is_some_and(|p| p != project) {
        return Err(bad("a rule cannot move to another project"));
    }
    let targets: Vec<i64> = sqlx::query_scalar(
        "SELECT integration_id FROM alert_rule_targets WHERE rule_id = $1 ORDER BY integration_id",
    )
    .bind(id)
    .fetch_all(&s.db)
    .await?;
    let old = Rule {
        name,
        enabled,
        trigger,
        filter,
        threshold,
        window_minutes,
        severity,
        notify_resolved,
        targets,
    };
    let rule = old.clone().merge(b).check()?;
    check_targets(&s.db, project, &rule.targets).await?;
    let reset = !rule.same_condition(&old);
    let mut tx = s.db.begin().await?;
    sqlx::query(
        "UPDATE alert_rules SET name = $2, enabled = $3, trigger = $4, filter = $5, threshold = $6,
                window_minutes = $7, severity = $8, notify_resolved = $9, updated_at = now(),
                state = CASE WHEN $10 THEN 'ok' ELSE state END,
                state_changed_at = CASE WHEN $10 THEN NULL ELSE state_changed_at END
         WHERE id = $1",
    )
    .bind(id)
    .bind(&rule.name)
    .bind(rule.enabled)
    .bind(&rule.trigger)
    .bind(&rule.filter)
    .bind(rule.threshold)
    .bind(rule.window_minutes)
    .bind(&rule.severity)
    .bind(rule.notify_resolved)
    .bind(reset)
    .execute(&mut *tx)
    .await?;
    save_targets(&mut tx, id, &rule.targets).await?;
    tx.commit().await?;
    audit(
        &s,
        caller.actor(),
        "alert.update",
        id,
        audit_details(project, &rule),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete_rule(
    State(s): State<AppState>,
    caller: Caller,
    Path(id): Path<i64>,
) -> ApiResult<StatusCode> {
    caller.require(Role::Analyst, CONFIG_WRITE)?;
    let (project, name): (i64, String) =
        sqlx::query_as("DELETE FROM alert_rules WHERE id = $1 RETURNING project_id, name")
            .bind(id)
            .fetch_optional(&s.db)
            .await?
            .ok_or_else(ApiError::not_found)?;
    audit(
        &s,
        caller.actor(),
        "alert.delete",
        id,
        json!({ "project_id": project, "name": name }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// Viewers see the history; error texts (answers of the target) only analysts and admins.
pub async fn rule_deliveries(
    State(s): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> ApiResult<Json<Vec<DeliveryRow>>> {
    let mut rows = deliveries(&s.db, "rule_id", id).await?;
    if auth.role < Role::Analyst {
        for r in &mut rows {
            r.error = None;
        }
    }
    Ok(Json(rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(trigger: &str, filter: Value) -> Rule {
        Rule {
            name: " Skimmer ".into(),
            enabled: true,
            trigger: trigger.into(),
            filter,
            threshold: Some(100),
            window_minutes: Some(15),
            severity: "critical".into(),
            notify_resolved: true,
            targets: vec![3, 1, 3],
        }
    }

    fn cond(field: &str) -> Value {
        json!({ "and": [{ "field": field, "op": "eq", "value": "x" }] })
    }

    #[test]
    fn event_rules_only_filter_on_issue_fields() {
        let ok = rule("issue.new", cond("blocked_host")).check().unwrap();
        assert_eq!(ok.name, "Skimmer");
        assert_eq!(ok.targets, vec![1, 3]);
        assert_eq!(ok.threshold, None, "only threshold rules keep a threshold");
        let err = rule("issue.new", cond("document_path"))
            .check()
            .unwrap_err();
        assert!(err.message.contains("document_path"), "{}", err.message);
        assert!(rule("host.new", cond("directive")).check().is_err());
        assert!(rule("host.new", cond("blocked_host")).check().is_ok());
        // Issue type and level exist on issues only, not on reports.
        assert!(rule("issue.new", cond("level")).check().is_ok());
        assert!(rule("issue.regressed", cond("report_type")).check().is_ok());
        assert!(rule("threshold", cond("level")).check().is_err());
        assert!(rule("anomaly", cond("report_type")).check().is_err());
    }

    #[test]
    fn high_risk_rules_filter_like_other_issue_rules() {
        assert!(rule("issue.high_risk", cond("level")).check().is_ok());
        assert!(rule("issue.high_risk", cond("env")).check().is_err());
    }

    #[test]
    fn anomaly_rules_need_rollup_fields() {
        assert!(rule("anomaly", cond("env")).check().is_ok());
        assert!(rule("anomaly", cond("release")).check().is_err());
        assert!(rule("threshold", cond("release")).check().is_ok());
    }

    #[test]
    fn rule_bounds() {
        let mut r = rule("threshold", json!({ "and": [] }));
        r.window_minutes = Some(4);
        assert!(r.check().is_err());
        let mut r = rule("threshold", json!({ "and": [] }));
        r.threshold = Some(0);
        assert!(r.check().is_err());
        let mut r = rule("issue.new", json!({ "and": [] }));
        r.targets = vec![];
        assert!(r.check().is_err());
        let mut r = rule("issue.new", json!({ "and": [] }));
        r.targets = (1..=11).collect();
        assert!(r.check().is_err());
        assert!(rule("nope", json!({ "and": [] })).check().is_err());
        let mut r = rule("issue.new", json!({ "and": [] }));
        r.severity = "loud".into();
        assert!(r.check().is_err());
        assert!(
            rule(
                "issue.new",
                json!({ "and": [{ "field": "nope", "op": "eq", "value": 1 }] })
            )
            .check()
            .is_err()
        );
        assert!(rule("issue.new", json!("garbage")).check().is_err());
    }

    #[test]
    fn ntfy_config() {
        let s = Secrets {
            token: Some("tk".into()),
            password: Some("pw".into()),
            ..Secrets::default()
        };
        let (c, keep) = check_config(
            "ntfy",
            &json!({ "server": "https://ntfy.sh", "topic": "ops-alerts", "auth": "token", "tags": ["csp", ""] }),
            s.clone(),
        )
        .unwrap();
        assert_eq!(c["tags"], json!(["csp"]));
        assert_eq!(keep.token.as_deref(), Some("tk"));
        assert_eq!(keep.password, None, "unused secrets are dropped");
        assert!(
            check_config(
                "ntfy",
                &json!({ "server": "ftp://x", "topic": "t" }),
                Secrets::default()
            )
            .is_err()
        );
        assert!(
            check_config(
                "ntfy",
                &json!({ "server": "https://x", "topic": "a b" }),
                Secrets::default()
            )
            .is_err()
        );
        assert!(
            check_config(
                "ntfy",
                &json!({ "server": "https://x", "topic": "t", "auth": "token" }),
                Secrets::default()
            )
            .is_err(),
            "token auth needs a token"
        );
        let (c, _) = check_config(
            "ntfy",
            &json!({ "server": "http://ntfy.internal:8080", "topic": "t" }),
            s,
        )
        .unwrap();
        assert_eq!(c["auth"], "none");
    }

    #[test]
    fn webhook_config() {
        let s = Secrets {
            signing_secret: Some("whsec_x".into()),
            header_value: Some("Bearer y".into()),
            ..Secrets::default()
        };
        let (c, keep) = check_config(
            "webhook",
            &json!({ "url": "https://hooks.example/x", "auth_header": "Authorization" }),
            s.clone(),
        )
        .unwrap();
        assert_eq!(c["auth_header"], "Authorization");
        assert_eq!(keep, s);
        for header in ["Host", "webhook-signature", "X Bad", "Content-Type"] {
            assert!(
                check_config(
                    "webhook",
                    &json!({ "url": "https://h.example", "auth_header": header }),
                    s.clone()
                )
                .is_err(),
                "{header}"
            );
        }
        assert!(
            check_config(
                "webhook",
                &json!({ "url": "https://h.example" }),
                Secrets::default()
            )
            .is_err(),
            "a webhook always has a signing secret"
        );
    }

    #[test]
    fn email_config() {
        let token = Secrets {
            token: Some("stray".into()),
            ..Secrets::default()
        };
        let (c, keep) = check_config(
            "email",
            &json!({ "to": ["b@example.org ", "a@example.org", "b@example.org"], "digest_minutes": 15 }),
            token,
        )
        .unwrap();
        assert_eq!(
            c,
            json!({ "to": ["a@example.org", "b@example.org"], "digest_minutes": 15 })
        );
        assert_eq!(keep, Secrets::default(), "email keeps no secrets");
        let (c, _) = check_config(
            "email",
            &json!({ "to": ["a@example.org"] }),
            Secrets::default(),
        )
        .unwrap();
        assert_eq!(c["digest_minutes"], 0);
        let many: Vec<String> = (0..21).map(|i| format!("u{i}@example.org")).collect();
        for bad in [
            json!({ "to": [] }),
            json!({ "to": ["not-an-address"] }),
            json!({ "to": ["a@example.org\r\nBcc: x@evil.example"] }),
            json!({ "to": many }),
            json!({ "to": ["a@example.org"], "digest_minutes": 3 }),
            json!({ "to": ["a@example.org"], "digest_minutes": 1441 }),
            json!({ "to": ["a@example.org"], "digest_minutes": "15" }),
        ] {
            assert!(
                check_config("email", &bad, Secrets::default()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn secrets_patch() {
        let mut s = Secrets {
            token: Some("old".into()),
            password: Some("pw".into()),
            ..Secrets::default()
        };
        SecretsPatch {
            token: Some("new".into()),
            password: Some(String::new()),
            header_value: None,
        }
        .apply(&mut s)
        .unwrap();
        assert_eq!(s.token.as_deref(), Some("new"));
        assert_eq!(s.password, None);
        assert!(
            SecretsPatch {
                token: Some("a\nb".into()),
                ..SecretsPatch::default()
            }
            .apply(&mut s)
            .is_err()
        );
    }

    #[test]
    fn new_target_forgets_credentials() {
        let full = || Secrets {
            token: Some("t".into()),
            password: Some("p".into()),
            header_value: Some("h".into()),
            signing_secret: Some("whsec_x".into()),
        };
        let old = json!({ "server": "https://ntfy.sh", "topic": "a" });
        let mut s = full();
        forget_credentials_on_new_target(
            "ntfy",
            &old,
            Some(&json!({ "server": "https://ntfy.sh", "topic": "b" })),
            &mut s,
        );
        assert_eq!(s.token.as_deref(), Some("t"), "same server keeps the token");
        forget_credentials_on_new_target("ntfy", &old, None, &mut s);
        assert_eq!(
            s.token.as_deref(),
            Some("t"),
            "no config change keeps the token"
        );
        forget_credentials_on_new_target(
            "ntfy",
            &old,
            Some(&json!({ "server": "https://evil.example" })),
            &mut s,
        );
        assert_eq!((s.token, s.password, s.header_value), (None, None, None));
        let mut s = full();
        forget_credentials_on_new_target(
            "webhook",
            &json!({ "url": "https://a.example/h" }),
            Some(&json!({ "url": "https://b.example/h" })),
            &mut s,
        );
        assert_eq!(s.header_value, None);
        assert_eq!(s.signing_secret.as_deref(), Some("whsec_x"));
    }
}
