//! Issues: grouped violations with a triage status (new, investigating, resolved, ignored, regressed).

use super::{ApiError, ApiResult, audit};
use crate::AppState;
use crate::auth::{Auth, Role};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Postgres, QueryBuilder, Row};
use std::collections::HashMap;

const STATUSES: &[&str] = &["new", "investigating", "resolved", "ignored", "regressed"];

#[derive(Deserialize)]
pub struct ListReq {
    project: i64,
    #[serde(default)]
    status: Vec<String>,
    /// last_seen (default), first_seen, count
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
    regressed_at: Option<DateTime<Utc>>,
    #[sqlx(skip)]
    reporters: i64,
}

const COLUMNS: &str =
    "id, project_id, directive, blocked_kind, blocked_host, document_host, source_file, status,
    first_seen, last_seen, report_count, resolved_at, regressed_at";

async fn reporter_counts(s: &AppState, ids: &[i64]) -> ApiResult<HashMap<i64, i64>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    if let Some(counts) = crate::spread::issue_reporters(&s.valkey, ids).await {
        return Ok(counts);
    }
    let mut q = QueryBuilder::<Postgres>::new(
        "SELECT issue_id, count(DISTINCT reporter)::bigint FROM reports WHERE issue_id IN (",
    );
    let mut sep = q.separated(", ");
    for id in ids {
        sep.push_bind(*id);
    }
    q.push(") GROUP BY 1");
    Ok(q.build()
        .fetch_all(&s.db)
        .await?
        .into_iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect())
}

pub async fn list(
    State(s): State<AppState>,
    _auth: Auth,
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
    if r.hide_noise {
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
        q.push(" AND (blocked_host ILIKE ").push_bind(pat.clone());
        q.push(" OR directive ILIKE ").push_bind(pat.clone());
        q.push(" OR document_host ILIKE ").push_bind(pat.clone());
        q.push(" OR source_file ILIKE ").push_bind(pat).push(")");
    }
    q.push(match r.sort.as_str() {
        "first_seen" => " ORDER BY first_seen DESC, id DESC",
        "count" => " ORDER BY report_count DESC, id DESC",
        _ => " ORDER BY last_seen DESC, id DESC",
    });
    q.push(" LIMIT ").push_bind(r.limit.clamp(1, 200));
    q.push(" OFFSET ").push_bind(r.offset.max(0));
    let mut rows: Vec<IssueRow> = q.build_query_as().fetch_all(&s.db).await?;
    let ids: Vec<i64> = rows.iter().map(|i| i.id).collect();
    let counts = reporter_counts(&s, &ids).await?;
    for row in &mut rows {
        row.reporters = counts.get(&row.id).copied().unwrap_or(0);
    }
    let by_status: Vec<(String, i64)> =
        sqlx::query_as("SELECT status, count(*) FROM issues WHERE project_id = $1 GROUP BY 1")
            .bind(r.project)
            .fetch_all(&s.db)
            .await?;
    Ok(Json(
        json!({ "items": rows, "by_status": by_status.into_iter().collect::<HashMap<_, _>>() }),
    ))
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
    issue.reporters = reporter_counts(&s, &[id])
        .await?
        .get(&id)
        .copied()
        .unwrap_or(0);

    // Hourly history of the last 14 days (or since first seen).
    let since = issue.first_seen.max(Utc::now() - TimeDelta::days(14));
    let history: Vec<(DateTime<Utc>, i64)> = sqlx::query_as(
        "SELECT date_bin(interval '3600 seconds', received_at, timestamptz '1970-01-01'), count(*)::bigint
         FROM reports WHERE issue_id = $1 AND received_at >= $2 GROUP BY 1 ORDER BY 1",
    )
    .bind(id)
    .bind(since)
    .fetch_all(&s.db)
    .await?;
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
    let (pages, browsers, envs, releases) = tokio::try_join!(
        top("document_path"),
        top("browser_version"),
        top("env"),
        top("release")
    )?;
    let samples: Vec<Value> = sqlx::query(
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
    .collect();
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
        "samples": samples, "comments": comments,
    })))
}

#[derive(Deserialize)]
pub struct StatusUpdate {
    status: String,
}

async fn set_status(s: &AppState, auth: &Auth, ids: &[i64], status: &str) -> ApiResult<u64> {
    auth.require(Role::Analyst)?;
    if !STATUSES.contains(&status) || status == "regressed" {
        return Err(ApiError::bad_request(
            "status must be new, investigating, resolved or ignored",
        ));
    }
    if ids.is_empty() || ids.len() > 1000 {
        return Err(ApiError::bad_request("1 to 1000 issues"));
    }
    let mut q = QueryBuilder::<Postgres>::new("UPDATE issues SET status = ");
    q.push_bind(status.to_owned());
    q.push(", resolved_at = CASE WHEN ")
        .push_bind(status == "resolved")
        .push(" THEN now() ELSE NULL END");
    q.push(" WHERE id IN (");
    let mut sep = q.separated(", ");
    for id in ids {
        sep.push_bind(*id);
    }
    q.push(")");
    let n = q.build().execute(&s.db).await?.rows_affected();
    audit(
        s,
        auth.user_id,
        "issue.status",
        format!("{ids:?}"),
        json!({ "status": status, "count": n }),
    )
    .await;
    Ok(n)
}

pub async fn update(
    State(s): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
    Json(b): Json<StatusUpdate>,
) -> ApiResult<StatusCode> {
    match set_status(&s, &auth, &[id], &b.status).await? {
        0 => Err(ApiError::not_found()),
        _ => Ok(StatusCode::NO_CONTENT),
    }
}

#[derive(Deserialize)]
pub struct Bulk {
    ids: Vec<i64>,
    status: String,
}

pub async fn bulk_status(
    State(s): State<AppState>,
    auth: Auth,
    Json(b): Json<Bulk>,
) -> ApiResult<Json<Value>> {
    let n = set_status(&s, &auth, &b.ids, &b.status).await?;
    Ok(Json(json!({ "updated": n })))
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
