//! Issues of every report type (ADR 0013) with one lifecycle: new, investigating, resolved
//! (optionally "in the next release"), archived (forever, until a time, N more events or
//! an escalation), regressed, escalating (ADR 0031); plus priority, assignee and manual merge.

use super::{ApiError, ApiResult, audit};
use crate::AppState;
use crate::auth::{Auth, Role};
use crate::risk;
use crate::sentry::feedback::screenshot_key;
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, TimeDelta, Utc};
use object_store::ObjectStoreExt;
use object_store::path::Path as BlobPath;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use sqlx::{Postgres, QueryBuilder, Row};
use std::collections::{BTreeMap, HashMap};

const STATUSES: &[&str] = &[
    "new",
    "investigating",
    "resolved",
    "archived",
    "regressed",
    "escalating",
];
const REPORT_TYPES: &[&str] = &[
    "csp",
    "integrity",
    "coep",
    "coop",
    "permissions-policy",
    "error",
    "feedback",
];

/// Error and feedback issues have Sentry events; every other type has reports (ADR 0025).
fn is_sentry(report_type: &str) -> bool {
    matches!(report_type, "error" | "feedback")
}
const LEVELS: &[&str] = &["fatal", "error", "warning", "info", "debug"];
const PRIORITIES: &[&str] = &["high", "medium", "low"];

#[derive(Deserialize)]
pub struct ListReq {
    project: i64,
    #[serde(default)]
    status: Vec<String>,
    /// One of `REPORT_TYPES`; all types when missing.
    #[serde(default)]
    report_type: Option<String>,
    #[serde(default)]
    level: Vec<String>,
    /// Of `risk::LEVELS` (ADR 0029); all issues when empty.
    #[serde(default)]
    risk: Vec<String>,
    #[serde(default)]
    assigned_to_me: bool,
    /// last_seen (default), first_seen, count, risk
    #[serde(default)]
    sort: String,
    #[serde(default)]
    q: Option<String>,
    /// Hide extension issues (noise).
    #[serde(default = "yes")]
    hide_noise: bool,
    /// Only issues active since.
    #[serde(default)]
    since: Option<DateTime<Utc>>,
    #[serde(default)]
    offset: i64,
    #[serde(default = "default_limit")]
    limit: i64,
}

fn yes() -> bool {
    true
}
fn default_limit() -> i64 {
    50
}

#[derive(Serialize, sqlx::FromRow)]
pub struct IssueRow {
    id: i64,
    project_id: i64,
    report_type: String,
    title: String,
    culprit: String,
    level: String,
    platform: String,
    priority: String,
    assignee_id: Option<i64>,
    directive: String,
    blocked_kind: String,
    blocked_host: String,
    document_host: String,
    source_file: String,
    status: String,
    first_seen: DateTime<Utc>,
    last_seen: DateTime<Utc>,
    report_count: i64,
    resolved_at: Option<DateTime<Utc>>,
    resolved_next_release: bool,
    resolved_in_release: Option<String>,
    regressed_at: Option<DateTime<Utc>>,
    archived_at: Option<DateTime<Utc>>,
    archived_until: Option<DateTime<Utc>>,
    archived_until_count: Option<i64>,
    archived_until_escalating: bool,
    /// Last escalation; events in that hour and the expected maximum until someone sets a status.
    escalated_at: Option<DateTime<Utc>>,
    escalated_count: Option<i64>,
    escalated_limit: Option<i64>,
    first_release: String,
    last_release: String,
    /// None: not scored (ADR 0029).
    risk_level: Option<String>,
    risk_reasons: Vec<String>,
    #[sqlx(skip)]
    reporters: i64,
}

const COLUMNS: &str = "id, project_id, report_type, title, culprit, level, platform, priority,
    assignee_id, directive, blocked_kind, blocked_host, document_host, source_file, status,
    first_seen, last_seen, report_count, resolved_at, resolved_next_release, resolved_in_release,
    regressed_at, archived_at, archived_until, archived_until_count, archived_until_escalating,
    escalated_at, escalated_count, escalated_limit, first_release, last_release, risk_level, risk_reasons";

/// Distinct visitors (CSP, HyperLogLog in Valkey) or distinct users (Sentry events, `user.id` HMAC).
async fn reporter_counts(s: &AppState, rows: &[(i64, bool)]) -> ApiResult<HashMap<i64, i64>> {
    let csp: Vec<i64> = rows.iter().filter(|r| !r.1).map(|r| r.0).collect();
    let errors: Vec<i64> = rows.iter().filter(|r| r.1).map(|r| r.0).collect();
    let mut out = HashMap::new();
    let count = |table: &str, col: &str, ids: &[i64]| {
        let mut q = QueryBuilder::<Postgres>::new(format!(
            "SELECT issue_id, count(DISTINCT {col})::bigint FROM {table} WHERE issue_id IN ("
        ));
        let mut sep = q.separated(", ");
        for id in ids {
            sep.push_bind(*id);
        }
        q.push(") GROUP BY 1");
        q
    };
    if !errors.is_empty() {
        let rows = count("events", "user_hash", &errors)
            .build()
            .fetch_all(&s.db)
            .await?;
        out.extend(
            rows.into_iter()
                .map(|r| (r.get::<i64, _>(0), r.get::<i64, _>(1))),
        );
    }
    if csp.is_empty() {
        return Ok(out);
    }
    if let Some(counts) = crate::spread::issue_reporters(&s.valkey, &csp).await {
        out.extend(counts);
        return Ok(out);
    }
    let rows = count("reports", "reporter", &csp)
        .build()
        .fetch_all(&s.db)
        .await?;
    out.extend(
        rows.into_iter()
            .map(|r| (r.get::<i64, _>(0), r.get::<i64, _>(1))),
    );
    Ok(out)
}

async fn with_reporters(s: &AppState, rows: &mut [IssueRow]) -> ApiResult<()> {
    let keys: Vec<(i64, bool)> = rows
        .iter()
        .map(|i| (i.id, is_sentry(&i.report_type)))
        .collect();
    let counts = reporter_counts(s, &keys).await?;
    for row in rows {
        row.reporters = counts.get(&row.id).copied().unwrap_or(0);
    }
    Ok(())
}

pub async fn list(
    State(s): State<AppState>,
    auth: Auth,
    Json(r): Json<ListReq>,
) -> ApiResult<Json<Value>> {
    let mut q =
        QueryBuilder::<Postgres>::new(format!("SELECT {COLUMNS} FROM issues WHERE project_id = "));
    q.push_bind(r.project);
    let statuses: Vec<&String> = r
        .status
        .iter()
        .filter(|st| STATUSES.contains(&st.as_str()))
        .collect();
    if !statuses.is_empty() {
        q.push(" AND status IN (");
        let mut sep = q.separated(", ");
        for st in statuses {
            sep.push_bind(st.clone());
        }
        q.push(")");
    }
    let report_type = r.report_type.filter(|t| REPORT_TYPES.contains(&t.as_str()));
    if let Some(t) = &report_type {
        q.push(" AND report_type = ").push_bind(t.clone());
    }
    let levels: Vec<&String> = r
        .level
        .iter()
        .filter(|l| LEVELS.contains(&l.as_str()))
        .collect();
    if !levels.is_empty() {
        q.push(" AND level IN (");
        let mut sep = q.separated(", ");
        for l in levels {
            sep.push_bind(l.clone());
        }
        q.push(")");
    }
    let risk: Vec<String> = r
        .risk
        .into_iter()
        .filter(|l| risk::LEVELS.contains(&l.as_str()))
        .collect();
    if !risk.is_empty() {
        q.push(" AND risk_level = ANY(").push_bind(risk).push(")");
    }
    if r.assigned_to_me {
        q.push(" AND assignee_id = ").push_bind(auth.user_id);
    }
    if r.hide_noise {
        // Sentry issues have no blocked_kind.
        q.push(" AND blocked_kind <> 'extension'");
    }
    if let Some(since) = r.since {
        q.push(" AND last_seen >= ").push_bind(since);
    }
    if let Some(text) = r.q.as_deref().filter(|t| !t.is_empty()) {
        let pat = format!(
            "%{}%",
            text.replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        );
        q.push(" AND (title ILIKE ").push_bind(pat.clone());
        q.push(" OR culprit ILIKE ").push_bind(pat.clone());
        q.push(" OR blocked_host ILIKE ").push_bind(pat.clone());
        q.push(" OR directive ILIKE ").push_bind(pat.clone());
        q.push(" OR document_host ILIKE ").push_bind(pat.clone());
        q.push(" OR source_file ILIKE ").push_bind(pat).push(")");
    }
    q.push(match r.sort.as_str() {
        "first_seen" => " ORDER BY first_seen DESC, id DESC",
        "count" => " ORDER BY report_count DESC, id DESC",
        // No risk sorts last: ascending order puts NULL at the end.
        "risk" => {
            " ORDER BY array_position(ARRAY['high', 'medium', 'low'], risk_level), last_seen DESC, id DESC"
        }
        _ => " ORDER BY last_seen DESC, id DESC",
    });
    q.push(" LIMIT ").push_bind(r.limit.clamp(1, 200));
    q.push(" OFFSET ").push_bind(r.offset.max(0));
    let mut rows: Vec<IssueRow> = q.build_query_as().fetch_all(&s.db).await?;
    with_reporters(&s, &mut rows).await?;
    let mut by =
        QueryBuilder::<Postgres>::new("SELECT status, count(*) FROM issues WHERE project_id = ");
    by.push_bind(r.project);
    if let Some(t) = report_type {
        by.push(" AND report_type = ").push_bind(t);
    }
    by.push(" GROUP BY 1");
    let by_status: Vec<(String, i64)> = by.build_query_as().fetch_all(&s.db).await?;
    Ok(Json(
        json!({ "items": rows, "by_status": by_status.into_iter().collect::<HashMap<_, _>>() }),
    ))
}

/// People an issue can be assigned to: active users, names only (any role may read them).
pub async fn assignees(State(s): State<AppState>, _auth: Auth) -> ApiResult<Json<Value>> {
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT id, username FROM users WHERE disabled_at IS NULL ORDER BY username",
    )
    .fetch_all(&s.db)
    .await?;
    Ok(Json(json!(
        rows.into_iter()
            .map(|(id, username)| json!({ "id": id, "username": username }))
            .collect::<Vec<_>>()
    )))
}

pub async fn detail(
    State(s): State<AppState>,
    _auth: Auth,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let mut issue: IssueRow = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM issues WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(&s.db)
    .await?
    .ok_or_else(ApiError::not_found)?;
    with_reporters(&s, std::slice::from_mut(&mut issue)).await?;
    let sentry = is_sentry(&issue.report_type);
    let table = if sentry { "events" } else { "reports" };

    // Hourly history of the last 14 days (or since first seen).
    let since = issue.first_seen.max(Utc::now() - TimeDelta::days(14));
    let history: Vec<(DateTime<Utc>, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT date_bin(interval '3600 seconds', received_at, timestamptz '1970-01-01'), count(*)::bigint
         FROM {table} WHERE issue_id = $1 AND received_at >= $2 GROUP BY 1 ORDER BY 1"
    )))
    .bind(id)
    .bind(since)
    .fetch_all(&s.db)
    .await?;
    // Error issues: the latest event as stored (privacy level applied at ingest).
    let latest_event: Option<Value> = sqlx::query_scalar(
        "SELECT data FROM events WHERE issue_id = $1 ORDER BY received_at DESC, id DESC LIMIT 1",
    )
    .bind(id)
    .fetch_optional(&s.db)
    .await?;
    let suspects = match &latest_event {
        Some(e) if issue.report_type == "error" => {
            crate::sentry::releases::suspects(&s.db, issue.project_id, &issue.first_release, e)
                .await?
        }
        _ => vec![],
    };
    // Feedback: the issue of the error it was sent about, when that event is still kept.
    let associated: Option<i64> = match latest_event
        .as_ref()
        .and_then(|e| e["feedback"]["associated_event_id"].as_str())
    {
        Some(event_id) => {
            sqlx::query_scalar(
                "SELECT issue_id FROM events WHERE project_id = $1 AND event_id = $2 LIMIT 1",
            )
            .bind(issue.project_id)
            .bind(event_id)
            .fetch_optional(&s.db)
            .await?
        }
        None => None,
    };
    let top = |col: &'static str| {
        let db = s.db.clone();
        async move {
            sqlx::query_as::<_, (String, i64)>(sqlx::AssertSqlSafe(format!(
                "SELECT {col}, count(*)::bigint FROM reports WHERE issue_id = $1 AND {col} <> ''
                 GROUP BY 1 ORDER BY 2 DESC LIMIT 10"
            )))
            .bind(id)
            .fetch_all(&db)
            .await
        }
    };
    let (pages, browsers, envs, releases) = if sentry {
        Default::default()
    } else {
        tokio::try_join!(
            top("document_path"),
            top("browser_version"),
            top("env"),
            top("release")
        )?
    };
    let tags = if sentry {
        tag_distribution(&s, id).await?
    } else {
        vec![]
    };
    let samples: Vec<Value> = if sentry {
        vec![]
    } else {
        sqlx::query(
        "SELECT id, received_at, document_path, blocked_uri, sample, browser_version, os, env, release, line_no, column_no
         FROM reports WHERE issue_id = $1 ORDER BY received_at DESC, id DESC LIMIT 10",
    )
    .bind(id)
    .fetch_all(&s.db)
    .await?
    .into_iter()
    .map(|r| {
        json!({
            "id": r.get::<i64, _>(0), "received_at": r.get::<DateTime<Utc>, _>(1), "document_path": r.get::<String, _>(2),
            "blocked_uri": r.get::<String, _>(3), "sample": r.get::<Option<String>, _>(4),
            "browser_version": r.get::<String, _>(5), "os": r.get::<String, _>(6), "env": r.get::<String, _>(7),
            "release": r.get::<String, _>(8), "line_no": r.get::<Option<i32>, _>(9), "column_no": r.get::<Option<i32>, _>(10),
        })
    })
    .collect()
    };
    let comments: Vec<Value> = sqlx::query(
        "SELECT c.id, c.body, c.created_at, u.username FROM issue_comments c LEFT JOIN users u ON u.id = c.user_id
         WHERE c.issue_id = $1 ORDER BY c.created_at",
    )
    .bind(id)
    .fetch_all(&s.db)
    .await?
    .into_iter()
    .map(|r| {
        json!({ "id": r.get::<i64, _>(0), "body": r.get::<String, _>(1), "created_at": r.get::<DateTime<Utc>, _>(2),
                "author": r.get::<Option<String>, _>(3) })
    })
    .collect();
    let pairs = |v: Vec<(String, i64)>| -> Vec<Value> {
        v.into_iter()
            .map(|(value, count)| json!({ "value": value, "count": count }))
            .collect()
    };
    Ok(Json(json!({
        "issue": issue,
        "history": history.into_iter().map(|(t, n)| json!({ "t": t, "count": n })).collect::<Vec<_>>(),
        "pages": pairs(pages), "browsers": pairs(browsers), "envs": pairs(envs), "releases": pairs(releases),
        "samples": samples, "comments": comments, "latest_event": latest_event, "tags": tags,
        "associated_issue_id": associated, "suspect_commits": suspects,
    })))
}

/// A feedback's screenshot (ADR 0024) with the type sniffed at ingest. Never rendered as anything
/// but an image: `nosniff`, and a sandbox CSP should a browser open it as a document.
pub async fn screenshot(
    State(s): State<AppState>,
    _auth: Auth,
    Path(id): Path<i64>,
) -> ApiResult<Response> {
    let row: Option<(i64, String, Option<String>)> = sqlx::query_as(
        "SELECT project_id, event_id, data->'feedback'->'screenshot'->>'content_type' FROM events
         WHERE issue_id = $1 AND data->'feedback' ? 'screenshot'
         ORDER BY received_at DESC, id DESC LIMIT 1",
    )
    .bind(id)
    .fetch_optional(&s.db)
    .await?;
    let (project, event_id, content_type) = row.ok_or_else(ApiError::not_found)?;
    let content_type = ["image/png", "image/jpeg", "image/webp"]
        .into_iter()
        .find(|t| content_type.as_deref() == Some(*t))
        .ok_or_else(ApiError::not_found)?;
    let key = BlobPath::from(screenshot_key(project, &event_id));
    let bytes = match s.blobs.get(&key).await {
        Ok(b) => b.bytes().await,
        Err(e) => Err(e),
    }
    .map_err(|e| {
        tracing::warn!(error = %e, "feedback screenshot not readable");
        ApiError::not_found()
    })?;
    Ok((
        [
            (header::CONTENT_TYPE, content_type),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; sandbox",
            ),
            (
                header::CONTENT_DISPOSITION,
                "inline; filename=\"screenshot\"",
            ),
        ],
        bytes,
    )
        .into_response())
}

/// The newest events this distribution counts; older ones only add weight, not new values.
const TAG_SAMPLE: i64 = 1000;

/// Top values per tag of an error issue: browser, OS, release and environment from the hot
/// columns, then the event's own tags.
async fn tag_distribution(s: &AppState, id: i64) -> ApiResult<Vec<Value>> {
    // shortcut: counts the newest TAG_SAMPLE events in Rust; a tags table once issues outgrow it.
    let rows: Vec<(String, String, String, String, Option<Value>)> = sqlx::query_as(
        "SELECT browser, os, release, environment, data->'tags' FROM events WHERE issue_id = $1
         ORDER BY received_at DESC, id DESC LIMIT $2",
    )
    .bind(id)
    .bind(TAG_SAMPLE)
    .fetch_all(&s.db)
    .await?;
    Ok(distribution(rows.into_iter().map(|(b, o, r, e, tags)| {
        let mut pairs = vec![
            ("browser".to_owned(), b),
            ("os".into(), o),
            ("release".into(), r),
            ("environment".into(), e),
        ];
        if let Some(Value::Object(t)) = tags {
            pairs.extend(
                t.into_iter()
                    .filter_map(|(k, v)| Some((k, v.as_str()?.to_owned()))),
            );
        }
        pairs
    })))
}

/// `[{key, total, values: [{value, count}]}]`, keys sorted, the 10 most frequent values each.
fn distribution(events: impl Iterator<Item = Vec<(String, String)>>) -> Vec<Value> {
    let mut counts: BTreeMap<String, HashMap<String, i64>> = BTreeMap::new();
    for pairs in events {
        for (k, v) in pairs.into_iter().filter(|(_, v)| !v.is_empty()) {
            *counts.entry(k).or_default().entry(v).or_default() += 1;
        }
    }
    counts
        .into_iter()
        .map(|(key, values)| {
            let total: i64 = values.values().sum();
            let mut values: Vec<(String, i64)> = values.into_iter().collect();
            values.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            values.truncate(10);
            let values: Vec<Value> = values
                .into_iter()
                .map(|(value, count)| json!({ "value": value, "count": count }))
                .collect();
            json!({ "key": key, "total": total, "values": values })
        })
        .collect()
}

const EVENTS_PAGE: i64 = 25;

#[derive(Deserialize)]
pub struct Page {
    #[serde(default)]
    offset: i64,
}

/// An error issue's events, newest first, `EVENTS_PAGE` at a time.
pub async fn events(
    State(s): State<AppState>,
    _auth: Auth,
    Path(id): Path<i64>,
    Query(p): Query<Page>,
) -> ApiResult<Json<Value>> {
    let rows = sqlx::query(
        "SELECT id, event_id, received_at, level, release, environment, browser, os,
                data->'exception'->'values'->-1->>'value', data->>'message'
         FROM events WHERE issue_id = $1 ORDER BY received_at DESC, id DESC LIMIT $2 OFFSET $3",
    )
    .bind(id)
    .bind(EVENTS_PAGE)
    .bind(p.offset.max(0))
    .fetch_all(&s.db)
    .await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            let message = r.get::<Option<String>, _>(8).or(r.get(9));
            json!({
                "id": r.get::<i64, _>(0), "event_id": r.get::<String, _>(1),
                "received_at": r.get::<DateTime<Utc>, _>(2), "level": r.get::<String, _>(3),
                "release": r.get::<String, _>(4), "environment": r.get::<String, _>(5),
                "browser": r.get::<String, _>(6), "os": r.get::<String, _>(7),
                "message": message,
            })
        })
        .collect();
    Ok(Json(json!({ "items": items, "page_size": EVENTS_PAGE })))
}

/// One stored event (privacy level applied at ingest).
pub async fn event(
    State(s): State<AppState>,
    _auth: Auth,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let (issue_id, received_at, data): (i64, DateTime<Utc>, Value) =
        sqlx::query_as("SELECT issue_id, received_at, data FROM events WHERE id = $1")
            .bind(id)
            .fetch_optional(&s.db)
            .await?
            .ok_or_else(ApiError::not_found)?;
    Ok(Json(
        json!({ "id": id, "issue_id": issue_id, "received_at": received_at, "data": data }),
    ))
}

/// A present `null` (unassign) differs from a missing field (leave as is).
fn some<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

/// What a PATCH or bulk update changes; every field is optional.
#[derive(Deserialize, Default)]
pub struct Update {
    status: Option<String>,
    /// With `resolved`: regress only on a release first seen after now.
    #[serde(default)]
    next_release: bool,
    /// With `archived`: back as regressed at this time ...
    archive_until: Option<DateTime<Utc>>,
    /// ... or after this many more events ...
    archive_count: Option<i64>,
    /// ... or as escalating (ADR 0031). None of them: archived for good.
    #[serde(default)]
    archive_until_escalating: bool,
    priority: Option<String>,
    #[serde(default, deserialize_with = "some")]
    assignee_id: Option<Option<i64>>,
}

fn push_ids(q: &mut QueryBuilder<Postgres>, ids: &[i64]) {
    q.push(" WHERE id IN (");
    let mut sep = q.separated(", ");
    for id in ids {
        sep.push_bind(*id);
    }
    q.push(")");
}

async fn apply(s: &AppState, auth: &Auth, ids: &[i64], u: &Update) -> ApiResult<u64> {
    auth.require(Role::Analyst)?;
    if ids.is_empty() || ids.len() > 1000 {
        return Err(ApiError::bad_request("1 to 1000 issues"));
    }
    if u.status.is_none() && u.priority.is_none() && u.assignee_id.is_none() {
        return Err(ApiError::bad_request("nothing to change"));
    }
    let target = format!("{ids:?}");
    let mut n = 0;
    if let Some(status) = u.status.as_deref() {
        if !STATUSES.contains(&status) || matches!(status, "regressed" | "escalating") {
            return Err(ApiError::bad_request(
                "status must be new, investigating, resolved or archived",
            ));
        }
        let archived = status == "archived";
        if archived && u.archive_until.is_some_and(|t| t <= Utc::now()) {
            return Err(ApiError::bad_request("archive_until must be in the future"));
        }
        if archived
            && u.archive_count
                .is_some_and(|c| !(1..=1_000_000_000).contains(&c))
        {
            return Err(ApiError::bad_request(
                "archive_count: 1 to 1000000000 events",
            ));
        }
        let resolved = status == "resolved";
        let next = resolved && u.next_release;
        let until = u.archive_until.filter(|_| archived);
        let count = u.archive_count.filter(|_| archived);
        let escalating = archived && u.archive_until_escalating;
        let mut q = QueryBuilder::<Postgres>::new("UPDATE issues SET status = ");
        q.push_bind(status.to_owned());
        q.push(", resolved_at = CASE WHEN ")
            .push_bind(resolved)
            .push(" THEN now() ELSE NULL END, resolved_next_release = ")
            .push_bind(next)
            .push(", resolved_in_release = CASE WHEN ")
            .push_bind(next)
            .push(" THEN NULLIF(last_release, '') ELSE NULL END, archived_at = CASE WHEN ")
            .push_bind(archived)
            .push(" THEN now() ELSE NULL END, archived_until = ")
            .push_bind(until)
            .push(", archived_until_count = report_count + ")
            .push_bind(count)
            .push(", escalated_count = NULL, escalated_limit = NULL, archived_until_escalating = ")
            .push_bind(escalating);
        push_ids(&mut q, ids);
        n = q.build().execute(&s.db).await?.rows_affected();
        audit(
            s,
            auth.user_id,
            "issue.status",
            &target,
            json!({ "status": status, "next_release": next, "archive_until": until,
                    "archive_count": count, "archive_until_escalating": escalating, "count": n }),
        )
        .await;
    }
    if let Some(p) = u.priority.as_deref() {
        if !PRIORITIES.contains(&p) {
            return Err(ApiError::bad_request(
                "priority must be high, medium or low",
            ));
        }
        let mut q =
            QueryBuilder::<Postgres>::new("UPDATE issues SET priority_manual = true, priority = ");
        q.push_bind(p.to_owned());
        push_ids(&mut q, ids);
        n = q.build().execute(&s.db).await?.rows_affected();
        audit(
            s,
            auth.user_id,
            "issue.priority",
            &target,
            json!({ "priority": p, "count": n }),
        )
        .await;
    }
    if let Some(assignee) = u.assignee_id {
        if let Some(user) = assignee {
            let active: bool = sqlx::query_scalar(
                "SELECT count(*) > 0 FROM users WHERE id = $1 AND disabled_at IS NULL",
            )
            .bind(user)
            .fetch_one(&s.db)
            .await?;
            if !active {
                return Err(ApiError::bad_request("assignee must be an active user"));
            }
        }
        let mut q = QueryBuilder::<Postgres>::new("UPDATE issues SET assignee_id = ");
        q.push_bind(assignee);
        push_ids(&mut q, ids);
        n = q.build().execute(&s.db).await?.rows_affected();
        audit(
            s,
            auth.user_id,
            "issue.assign",
            &target,
            json!({ "assignee_id": assignee, "count": n }),
        )
        .await;
    }
    Ok(n)
}

pub async fn update(
    State(s): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
    Json(b): Json<Update>,
) -> ApiResult<StatusCode> {
    match apply(&s, &auth, &[id], &b).await? {
        0 => Err(ApiError::not_found()),
        _ => Ok(StatusCode::NO_CONTENT),
    }
}

#[derive(Deserialize)]
pub struct Bulk {
    ids: Vec<i64>,
    #[serde(flatten)]
    update: Update,
}

pub async fn bulk_status(
    State(s): State<AppState>,
    auth: Auth,
    Json(b): Json<Bulk>,
) -> ApiResult<Json<Value>> {
    let n = apply(&s, &auth, &b.ids, &b.update).await?;
    Ok(Json(json!({ "updated": n })))
}

#[derive(Deserialize)]
pub struct Merge {
    ids: Vec<i64>,
}

/// Merges issues into `{id}` (ADR 0013): same project and type only. Their hashes point to the
/// target from now on, their reports, events and comments move, the counts add up, and they
/// are deleted. There is no unmerge.
pub async fn merge(
    State(s): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
    Json(b): Json<Merge>,
) -> ApiResult<Json<Value>> {
    auth.require(Role::Analyst)?;
    let mut sources = b.ids;
    sources.sort_unstable();
    sources.dedup();
    sources.retain(|i| *i != id);
    if sources.is_empty() || sources.len() > 100 {
        return Err(ApiError::bad_request("1 to 100 other issues"));
    }
    let mut tx = s.db.begin().await?;
    let mut q = QueryBuilder::<Postgres>::new(
        "SELECT id, project_id, report_type, first_seen, last_seen, report_count, risk_level,
         risk_reasons FROM issues",
    );
    let all: Vec<i64> = sources.iter().copied().chain([id]).collect();
    push_ids(&mut q, &all);
    q.push(" ORDER BY id FOR UPDATE");
    type Row = (
        i64,
        i64,
        String,
        DateTime<Utc>,
        DateTime<Utc>,
        i64,
        Option<String>,
        Vec<String>,
    );
    let rows: Vec<Row> = q.build_query_as().fetch_all(&mut *tx).await?;
    let target = rows
        .iter()
        .find(|r| r.0 == id)
        .ok_or_else(ApiError::not_found)?;
    if rows.len() != all.len() {
        return Err(ApiError::bad_request("unknown issue"));
    }
    if rows.iter().any(|r| r.1 != target.1 || r.2 != target.2) {
        return Err(ApiError::bad_request(
            "only issues of the same project and type can be merged",
        ));
    }
    let first = rows.iter().map(|r| r.3).min().unwrap_or(target.3);
    let last = rows.iter().map(|r| r.4).max().unwrap_or(target.4);
    let count: i64 = rows.iter().map(|r| r.5).sum();
    // Highest risk and the reasons of all (ADR 0029); the target's own come first.
    let risk_level = rows.iter().fold(None, |max, r| match r.6.as_deref() {
        Some(l) => Some(risk::higher(max, l)),
        None => max,
    });
    let scored: Vec<&[String]> = [target]
        .into_iter()
        .chain(rows.iter().filter(|r| r.0 != id))
        .filter(|r| r.6.is_some())
        .map(|r| r.7.as_slice())
        .collect();
    let risk_reasons = risk::merge(&scored);
    let run = |sql: &'static str| {
        let mut q = QueryBuilder::<Postgres>::new(sql);
        q.push_bind(id);
        q.push(" WHERE issue_id IN (");
        let mut sep = q.separated(", ");
        for src in &sources {
            sep.push_bind(*src);
        }
        q.push(")");
        q
    };
    // The sources' own hashes become aliases; hashes already merged into them follow.
    let mut q = QueryBuilder::<Postgres>::new(
        "INSERT INTO issue_hashes (project_id, hash, issue_id) SELECT project_id, fingerprint, ",
    );
    q.push_bind(id).push(" FROM issues");
    push_ids(&mut q, &sources);
    q.push(" ON CONFLICT (project_id, hash) DO UPDATE SET issue_id = EXCLUDED.issue_id");
    q.build().execute(&mut *tx).await?;
    for sql in [
        "UPDATE issue_hashes SET issue_id = ",
        "UPDATE reports SET issue_id = ",
        "UPDATE events SET issue_id = ",
        "UPDATE issue_comments SET issue_id = ",
    ] {
        run(sql).build().execute(&mut *tx).await?;
    }
    sqlx::query(
        "UPDATE issues SET first_seen = $2, last_seen = $3, report_count = $4, risk_level = $5,
         risk_reasons = $6 WHERE id = $1",
    )
    .bind(id)
    .bind(first)
    .bind(last)
    .bind(count)
    .bind(risk_level)
    .bind(&risk_reasons)
    .execute(&mut *tx)
    .await?;
    let mut q = QueryBuilder::<Postgres>::new("DELETE FROM issues");
    push_ids(&mut q, &sources);
    q.build().execute(&mut *tx).await?;
    tx.commit().await?;
    crate::spread::merge_issues(&s.valkey, id, &sources).await;
    audit(
        &s,
        auth.user_id,
        "issue.merge",
        id,
        json!({ "merged": sources, "report_count": count }),
    )
    .await;
    Ok(Json(json!({ "id": id, "merged": sources.len() })))
}

#[derive(Deserialize)]
pub struct Comment {
    body: String,
}

pub async fn comment(
    State(s): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
    Json(c): Json<Comment>,
) -> ApiResult<StatusCode> {
    auth.require(Role::Analyst)?;
    let body = c.body.trim();
    if body.is_empty() || body.len() > 4000 {
        return Err(ApiError::bad_request(
            "comment must be 1 to 4000 characters",
        ));
    }
    sqlx::query("INSERT INTO issue_comments (issue_id, user_id, body) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(auth.user_id)
        .bind(body)
        .execute(&s.db)
        .await
        .map_err(|e| match &e {
            sqlx::Error::Database(d) if d.code().as_deref() == Some("23503") => {
                ApiError::not_found()
            }
            _ => e.into(),
        })?;
    Ok(StatusCode::CREATED)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_distribution_counts_and_ranks_values() {
        let ev = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect::<Vec<_>>()
        };
        let mut events = vec![
            ev(&[("browser", "Chrome"), ("release", ""), ("page", "cart")]),
            ev(&[("browser", "Firefox"), ("release", "")]),
            ev(&[("browser", "Chrome"), ("release", "")]),
        ];
        events.extend((0..12).map(|n| ev(&[("n", &n.to_string())])));
        let d = distribution(events.into_iter());
        let keys: Vec<&str> = d.iter().map(|t| t["key"].as_str().unwrap()).collect();
        // Empty values (no release) are not a tag; keys come sorted.
        assert_eq!(keys, ["browser", "n", "page"]);
        assert_eq!(d[0]["total"], 3);
        assert_eq!(d[0]["values"][0], json!({ "value": "Chrome", "count": 2 }));
        assert_eq!(d[0]["values"][1], json!({ "value": "Firefox", "count": 1 }));
        // Top 10 values, the total still counts every event.
        assert_eq!(d[1]["values"].as_array().unwrap().len(), 10);
        assert_eq!(d[1]["total"], 12);
    }
}
