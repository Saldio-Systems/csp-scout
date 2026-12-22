//! Tracing (#21): one trace as a waterfall, the span explorer (count, avg, p75, p95 by op or
//! description), the slowest spans of a group, and Web Vitals per page and release. Percentiles
//! come from the spans of the range (ADR 0017).

use super::query::{Scope, like_pattern};
use super::{ApiError, ApiResult};
use crate::AppState;
use crate::auth::Auth;
use axum::Json;
use axum::extract::{Path, Query, State};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Postgres, QueryBuilder};

/// A trace with more spans is cut: the waterfall would not be readable anyway.
const TRACE_LIMIT: i64 = 5000;
const SUMMARY_LIMIT: i64 = 200;

fn check_trace_id(id: &str) -> ApiResult<()> {
    let ok = id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if ok {
        Ok(())
    } else {
        Err(ApiError::bad_request("trace_id must be 32 lowercase hex"))
    }
}

// --- One trace ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct TraceReq {
    project: i64,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct SpanRow {
    span_id: String,
    parent_span_id: Option<String>,
    segment_id: Option<String>,
    is_segment: bool,
    op: String,
    name: String,
    description: String,
    status: String,
    start_at: DateTime<Utc>,
    duration_ms: f64,
    release: String,
    environment: String,
    measurements: Option<Value>,
    attributes: Value,
}

#[derive(Serialize, sqlx::FromRow)]
struct TraceError {
    event_id: i64,
    issue_id: i64,
    title: String,
    culprit: String,
    level: String,
    occurred_at: DateTime<Utc>,
}

/// The spans of a trace in start order, its errors and how many logs it has.
pub async fn trace(
    State(s): State<AppState>,
    _auth: Auth,
    Path(trace_id): Path<String>,
    Query(r): Query<TraceReq>,
) -> ApiResult<Json<Value>> {
    check_trace_id(&trace_id)?;
    let spans: Vec<SpanRow> = sqlx::query_as(
        "SELECT span_id, parent_span_id, segment_id, is_segment, op, name, description, status,
                start_at, duration_ms, release, environment, measurements, attributes
         FROM spans WHERE trace_id = $1 AND project_id = $2
         ORDER BY start_at, id LIMIT $3",
    )
    .bind(&trace_id)
    .bind(r.project)
    .bind(TRACE_LIMIT)
    .fetch_all(&s.db)
    .await?;
    let errors: Vec<TraceError> = sqlx::query_as(
        "SELECT e.id AS event_id, e.issue_id, i.title, i.culprit, e.level, e.occurred_at
         FROM events e JOIN issues i ON i.id = e.issue_id
         WHERE e.trace_id = $1 AND e.project_id = $2
         ORDER BY e.occurred_at LIMIT 100",
    )
    .bind(&trace_id)
    .bind(r.project)
    .fetch_all(&s.db)
    .await?;
    let logs: i64 =
        sqlx::query_scalar("SELECT count(*) FROM logs WHERE trace_id = $1 AND project_id = $2")
            .bind(&trace_id)
            .bind(r.project)
            .fetch_one(&s.db)
            .await?;
    let truncated = spans.len() as i64 == TRACE_LIMIT;
    Ok(Json(
        json!({ "spans": spans, "errors": errors, "logs": logs, "truncated": truncated }),
    ))
}

// --- Span explorer ------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct SpanScope {
    #[serde(flatten)]
    scope: Scope,
    /// Only spans of this op.
    #[serde(default)]
    op: Option<String>,
    /// Only spans of this description (a group of the explorer).
    #[serde(default)]
    description: Option<String>,
    /// Text in the description.
    #[serde(default)]
    search: Option<String>,
}

/// `SELECT <select> FROM spans WHERE project AND range AND op AND description AND search`.
fn base(
    s: &SpanScope,
    select: impl FnOnce(&mut QueryBuilder<Postgres>),
) -> ApiResult<QueryBuilder<Postgres>> {
    s.scope.check()?;
    let mut q = QueryBuilder::new("SELECT ");
    select(&mut q);
    q.push(" FROM spans WHERE project_id = ");
    q.push_bind(s.scope.project);
    q.push(" AND start_at >= ").push_bind(s.scope.from);
    q.push(" AND start_at < ").push_bind(s.scope.to);
    if let Some(op) = s.op.as_deref().filter(|o| !o.is_empty()) {
        q.push(" AND op = ").push_bind(op.to_owned());
    }
    if let Some(d) = &s.description {
        q.push(" AND description = ").push_bind(d.clone());
    }
    if let Some(text) = s.search.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        q.push(" AND description ILIKE ")
            .push_bind(like_pattern(&Value::String(text.into()), false)?);
    }
    Ok(q)
}

#[derive(Deserialize)]
pub struct SummaryReq {
    #[serde(flatten)]
    scope: SpanScope,
    /// `op` or `description`.
    #[serde(default = "default_group")]
    group_by: String,
}

fn default_group() -> String {
    "op".into()
}

#[derive(Serialize, sqlx::FromRow)]
struct SummaryRow {
    op: String,
    description: Option<String>,
    count: i64,
    avg_ms: f64,
    p75_ms: f64,
    p95_ms: f64,
    total_ms: f64,
}

/// Count, average, p75 and p95 of the duration per op or per (op, description), most total
/// time first.
pub async fn summary(
    State(s): State<AppState>,
    _auth: Auth,
    Json(r): Json<SummaryReq>,
) -> ApiResult<Json<Value>> {
    let key = match r.group_by.as_str() {
        "op" => "op, NULL::text AS description",
        "description" => "op, description",
        _ => return Err(ApiError::bad_request("group_by must be op or description")),
    };
    let mut q = base(&r.scope, |q| {
        q.push(format!(
            "{key}, count(*)::bigint AS count, avg(duration_ms) AS avg_ms,
             percentile_cont(0.75) WITHIN GROUP (ORDER BY duration_ms) AS p75_ms,
             percentile_cont(0.95) WITHIN GROUP (ORDER BY duration_ms) AS p95_ms,
             sum(duration_ms) AS total_ms"
        ));
    })?;
    q.push(" GROUP BY 1, 2 ORDER BY 7 DESC, 1, 2 LIMIT ")
        .push_bind(SUMMARY_LIMIT);
    let items: Vec<SummaryRow> = q.build_query_as().fetch_all(&s.db).await?;
    Ok(Json(json!({ "items": items })))
}

#[derive(Deserialize)]
pub struct SamplesReq {
    #[serde(flatten)]
    scope: SpanScope,
    #[serde(default = "default_samples")]
    limit: i64,
}

fn default_samples() -> i64 {
    20
}

#[derive(Serialize, sqlx::FromRow)]
struct Sample {
    trace_id: String,
    span_id: String,
    op: String,
    name: String,
    status: String,
    start_at: DateTime<Utc>,
    duration_ms: f64,
    release: String,
}

/// The slowest spans of a group, to open their traces.
pub async fn samples(
    State(s): State<AppState>,
    _auth: Auth,
    Json(r): Json<SamplesReq>,
) -> ApiResult<Json<Value>> {
    let mut q = base(&r.scope, |q| {
        q.push("trace_id, span_id, op, name, status, start_at, duration_ms, release");
    })?;
    q.push(" ORDER BY duration_ms DESC LIMIT ")
        .push_bind(r.limit.clamp(1, 100));
    let items: Vec<Sample> = q.build_query_as().fetch_all(&s.db).await?;
    Ok(Json(json!({ "items": items })))
}

// --- Web Vitals ----------------------------------------------------------------------------

/// Page and release (both None for the totals), vital, count, p75.
type VitalRow = (Option<String>, Option<String>, String, i64, f64);

#[derive(Deserialize)]
pub struct VitalsReq {
    #[serde(flatten)]
    scope: Scope,
}

/// p75 and count of each Web Vital per page and release, and over all of them (`page` null).
/// The page is the pageload or navigation a vital belongs to; INP sent on its own names it in
/// `sentry.transaction`.
pub async fn vitals(
    State(s): State<AppState>,
    _auth: Auth,
    Json(r): Json<VitalsReq>,
) -> ApiResult<Json<Value>> {
    r.scope.check()?;
    let rows: Vec<VitalRow> = sqlx::query_as(
        "WITH v AS (
           SELECT CASE WHEN seg.op IN ('pageload', 'navigation') THEN seg.name
                       ELSE COALESCE(s.attributes->>'sentry.transaction', seg.name, s.name) END AS page,
                  s.release, m.key AS vital, m.value::float8 AS x
           FROM spans s
           LEFT JOIN LATERAL (
             SELECT op, name FROM spans seg
             WHERE seg.trace_id = s.trace_id AND seg.span_id = s.segment_id
               AND seg.project_id = s.project_id AND seg.is_segment
             LIMIT 1
           ) seg ON true
           CROSS JOIN LATERAL jsonb_each(s.measurements) m
           WHERE s.project_id = $1 AND s.start_at >= $2 AND s.start_at < $3
             AND s.measurements IS NOT NULL
         )
         SELECT page, release, vital, count(*)::bigint,
                percentile_cont(0.75) WITHIN GROUP (ORDER BY x)
         FROM v GROUP BY GROUPING SETS ((page, release, vital), (vital))",
    )
    .bind(r.scope.project)
    .bind(r.scope.from)
    .bind(r.scope.to)
    .fetch_all(&s.db)
    .await?;
    let mut totals = serde_json::Map::new();
    let mut pages: std::collections::BTreeMap<(String, String), serde_json::Map<String, Value>> =
        Default::default();
    for (page, release, vital, n, p75) in rows {
        let v = json!({ "p75": p75, "count": n });
        match (page, release) {
            (Some(page), Some(release)) => {
                pages.entry((page, release)).or_default().insert(vital, v);
            }
            _ => {
                totals.insert(vital, v);
            }
        }
    }
    let items: Vec<Value> = pages
        .into_iter()
        .map(|((page, release), vitals)| json!({ "page": page, "release": release, "vitals": vitals }))
        .collect();
    Ok(Json(json!({ "items": items, "totals": totals })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explorer_query_binds_filters() {
        let r: SpanScope = serde_json::from_value(json!({
            "project": 1, "from": "2026-12-22T09:00:00Z", "to": "2026-12-22T10:00:00Z",
            "op": "db.query", "search": "50%_off"
        }))
        .unwrap();
        let sql = base(&r, |q| {
            q.push("op");
        })
        .unwrap()
        .into_sql();
        assert_eq!(
            sql.as_str(),
            "SELECT op FROM spans WHERE project_id = $1 AND start_at >= $2 AND start_at < $3 \
             AND op = $4 AND description ILIKE $5"
        );
        let mut bad = r;
        bad.scope.to = bad.scope.from;
        assert!(base(&bad, |_| {}).is_err(), "empty range");
    }

    #[test]
    fn trace_ids_are_checked() {
        assert!(check_trace_id("8ac47660b75f4b5fa88aff29b1faa95f").is_ok());
        for bad in ["8AC47660B75F4B5FA88AFF29B1FAA95F", "nope", "' OR 1=1 --"] {
            assert!(check_trace_id(bad).is_err(), "{bad}");
        }
    }
}
