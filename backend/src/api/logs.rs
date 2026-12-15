//! Sentry logs (#19): list with message search and filters, histogram by level, pick lists,
//! CSV/JSONL export, and the logs of one trace around an error.

use super::query::{
    Cursor, LOG_FIELDS, Scope, auto_step, csv_cell, floor, like_pattern, log_column,
};
use super::{ApiError, ApiResult};
use crate::AppState;
use crate::auth::{Auth, Role};
use crate::sentry::logs::LEVELS;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Postgres, QueryBuilder, Row};
use std::collections::HashMap;

/// Pick lists count the values of the newest logs only, so they stay fast on long ranges.
const FACET_SAMPLE: i64 = 10_000;
const EXPORT_LIMIT: i64 = 50_000;
/// Logs before and after the error in "logs around this error".
const AROUND: i64 = 50;

pub async fn fields(_auth: Auth) -> Json<Value> {
    let list: Vec<Value> = LOG_FIELDS
        .iter()
        .map(|f| json!({ "name": f.name, "label": f.label, "rollup": f.rollup, "kind": f.kind, "pick": f.pick, "issue_only": false }))
        .collect();
    Json(json!(list))
}

/// Project, range, filter (log fields and `attr.<key>`) and text in the message.
#[derive(Deserialize)]
pub struct LogScope {
    #[serde(flatten)]
    scope: Scope,
    #[serde(default)]
    search: Option<String>,
}

impl LogScope {
    fn search(&self) -> Option<&str> {
        self.search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

/// `SELECT <select> FROM logs WHERE project AND range AND search AND filter`.
// shortcut: the message search is ILIKE over the range, without a trigram index; add pg_trgm when
// searches over days get slow (statement_timeout answers "narrow the time range" until then).
fn base(
    s: &LogScope,
    select: impl FnOnce(&mut QueryBuilder<Postgres>),
) -> ApiResult<QueryBuilder<Postgres>> {
    s.scope.check()?;
    let mut q = QueryBuilder::new("SELECT ");
    select(&mut q);
    q.push(" FROM logs WHERE project_id = ");
    q.push_bind(s.scope.project);
    q.push(" AND occurred_at >= ").push_bind(s.scope.from);
    q.push(" AND occurred_at < ").push_bind(s.scope.to);
    if let Some(text) = s.search() {
        q.push(" AND body ILIKE ")
            .push_bind(like_pattern(&Value::String(text.into()), false)?);
    }
    q.push(" AND ");
    s.scope.filter.push_log(&mut q)?;
    Ok(q)
}

// --- List and export ------------------------------------------------------------------

#[derive(Deserialize)]
pub struct ListReq {
    #[serde(flatten)]
    scope: LogScope,
    #[serde(default)]
    cursor: Option<Cursor>,
    #[serde(default = "default_page")]
    limit: i64,
}

fn default_page() -> i64 {
    100
}

const COLUMNS: &str = "id, occurred_at, level, severity_number, body, template, trace_id, span_id,
    release, environment, attributes";

#[derive(Serialize, sqlx::FromRow)]
pub struct LogRow {
    id: i64,
    occurred_at: DateTime<Utc>,
    level: String,
    severity_number: Option<i16>,
    body: String,
    template: Option<String>,
    trace_id: Option<String>,
    span_id: Option<String>,
    release: String,
    environment: String,
    attributes: Value,
}

/// Newest first, keyset pagination on (occurred_at, id): stable while new logs arrive.
fn list_query(r: &ListReq, limit: i64) -> ApiResult<QueryBuilder<Postgres>> {
    let mut q = base(&r.scope, |q| {
        q.push(COLUMNS);
    })?;
    if let Some(c) = &r.cursor {
        q.push(" AND (occurred_at < ").push_bind(c.t);
        q.push(" OR (occurred_at = ")
            .push_bind(c.t)
            .push(" AND id < ")
            .push_bind(c.id)
            .push("))");
    }
    q.push(" ORDER BY occurred_at DESC, id DESC LIMIT ")
        .push_bind(limit);
    Ok(q)
}

pub async fn list(
    State(s): State<AppState>,
    _auth: Auth,
    Json(r): Json<ListReq>,
) -> ApiResult<Json<Value>> {
    let limit = r.limit.clamp(1, 500);
    let rows: Vec<LogRow> = list_query(&r, limit)?
        .build_query_as()
        .fetch_all(&s.db)
        .await?;
    let next = (rows.len() as i64 == limit)
        .then(|| {
            rows.last()
                .map(|l| json!({ "t": l.occurred_at, "id": l.id }))
        })
        .flatten();
    Ok(Json(json!({ "items": rows, "next": next })))
}

#[derive(Deserialize)]
pub struct ExportReq {
    #[serde(flatten)]
    list: ListReq,
    #[serde(default)]
    format: String,
}

/// CSV or JSON Lines of the current selection, newest first, at most `EXPORT_LIMIT` logs.
// shortcut: built in memory like the report export; stream it when exports need more rows.
pub async fn export(
    State(s): State<AppState>,
    auth: Auth,
    Json(r): Json<ExportReq>,
) -> ApiResult<Response> {
    auth.require(Role::Viewer)?;
    let rows: Vec<LogRow> = list_query(&r.list, EXPORT_LIMIT)?
        .build_query_as()
        .fetch_all(&s.db)
        .await?;
    if r.format == "jsonl" {
        let mut out = String::new();
        for row in &rows {
            out += &serde_json::to_string(row).expect("serialisable");
            out.push('\n');
        }
        return Ok(attachment("application/x-ndjson", "jsonl", out));
    }
    let mut out = String::from(
        "id,occurred_at,level,severity_number,body,template,trace_id,span_id,release,environment,attributes\n",
    );
    for r in rows {
        let cells = [
            r.id.to_string(),
            r.occurred_at.to_rfc3339(),
            r.level,
            r.severity_number.map(|n| n.to_string()).unwrap_or_default(),
            r.body,
            r.template.unwrap_or_default(),
            r.trace_id.unwrap_or_default(),
            r.span_id.unwrap_or_default(),
            r.release,
            r.environment,
            r.attributes.to_string(),
        ];
        let line: Vec<String> = cells.iter().map(|c| csv_cell(c)).collect();
        out.push_str(&line.join(","));
        out.push('\n');
    }
    Ok(attachment("text/csv; charset=utf-8", "csv", out))
}

fn attachment(content_type: &'static str, ext: &str, body: String) -> Response {
    let disposition = format!("attachment; filename=\"cspscout-logs.{ext}\"");
    (
        [
            (header::CONTENT_TYPE, content_type.to_owned()),
            (header::CONTENT_DISPOSITION, disposition),
        ],
        body,
    )
        .into_response()
}

// --- Histogram ------------------------------------------------------------------------

#[derive(Serialize)]
struct Series {
    name: &'static str,
    data: Vec<i64>,
}

/// Logs per bucket and level: from the minute rollup when only `level` is filtered and nothing
/// is searched, from the logs otherwise.
pub async fn histogram(
    State(s): State<AppState>,
    _auth: Auth,
    Json(r): Json<LogScope>,
) -> ApiResult<Json<Value>> {
    let scope = &r.scope;
    scope.check()?;
    let mut rollup = r.search().is_none();
    for name in scope.filter.fields()? {
        rollup &= log_column(name)?.rollup();
    }
    let range = (scope.to - scope.from).num_seconds();
    let step = auto_step(range, 60);
    // date_bin on the UTC epoch; `step` is one of STEPS, so the literal is safe.
    let bin = |time: &str| {
        format!("date_bin(interval '{step} seconds', {time}, timestamptz '1970-01-01'), level")
    };
    let mut q = if rollup {
        let mut q = QueryBuilder::new(format!(
            "SELECT {}, sum(log_count)::bigint FROM log_rollup_minute WHERE project_id = ",
            bin("bucket")
        ));
        q.push_bind(scope.project);
        q.push(" AND bucket >= ").push_bind(floor(scope.from, 60));
        q.push(" AND bucket < ").push_bind(scope.to);
        q.push(" AND ");
        scope.filter.push_log(&mut q)?;
        q
    } else {
        base(&r, |q| {
            q.push(format!("{}, count(*)::bigint", bin("occurred_at")));
        })?
    };
    q.push(" GROUP BY 1, 2");
    let rows = q.build().fetch_all(&s.db).await?;

    let start = floor(scope.from, step);
    let n = ((scope.to - start).num_seconds() + step - 1) / step;
    let buckets: Vec<DateTime<Utc>> = (0..n)
        .map(|i| start + TimeDelta::seconds(i * step))
        .collect();
    let mut per_level: HashMap<String, Vec<i64>> = HashMap::new();
    for row in rows {
        let t: DateTime<Utc> = row.get(0);
        let i = ((t - start).num_seconds() / step) as usize;
        if i < buckets.len() {
            per_level
                .entry(row.get(1))
                .or_insert_with(|| vec![0; buckets.len()])[i] += row.get::<i64, _>(2);
        }
    }
    let series: Vec<Series> = LEVELS
        .iter()
        .filter_map(|l| per_level.remove(*l).map(|data| Series { name: l, data }))
        .collect();
    let total: Vec<i64> = (0..buckets.len())
        .map(|i| series.iter().map(|s| s.data[i]).sum())
        .collect();
    let source = if rollup { "rollups" } else { "logs" };
    Ok(Json(
        json!({ "step": step, "buckets": buckets, "series": series, "total": total, "source": source }),
    ))
}

// --- Pick lists -------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct FacetReq {
    #[serde(flatten)]
    scope: LogScope,
    #[serde(default = "default_facets")]
    limit: i64,
    /// Only values containing this text.
    #[serde(default)]
    q: Option<String>,
}

fn default_facets() -> i64 {
    50
}

/// Values of a field or attribute in the newest logs under the current filter (without the
/// field's own condition), with counts.
pub async fn facets(
    State(s): State<AppState>,
    _auth: Auth,
    Path(field): Path<String>,
    Json(mut r): Json<FacetReq>,
) -> ApiResult<Json<Value>> {
    let col = log_column(&field)?;
    r.scope.scope.filter = r.scope.scope.filter.without(&field);
    let mut q = base(&r.scope, |q| {
        q.push("v, count(*)::bigint FROM (SELECT ");
        col.push_text(q);
        q.push(" AS v");
    })?;
    if let Some(text) = r.q.as_deref().filter(|t| !t.is_empty()) {
        q.push(" AND ");
        col.push_text(&mut q);
        q.push(" ILIKE ")
            .push_bind(like_pattern(&Value::String(text.into()), false)?);
    }
    q.push(" ORDER BY occurred_at DESC LIMIT ")
        .push_bind(FACET_SAMPLE);
    q.push(") s WHERE v IS NOT NULL GROUP BY v ORDER BY 2 DESC, 1 LIMIT ")
        .push_bind(r.limit.clamp(1, 100));
    let rows = q.build().fetch_all(&s.db).await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|row| json!({ "value": row.get::<String, _>(0), "count": row.get::<i64, _>(1) }))
        .collect();
    Ok(Json(json!(items)))
}

// --- Logs around an error ----------------------------------------------------------------

#[derive(Deserialize)]
pub struct AroundReq {
    project: i64,
    trace_id: String,
    at: DateTime<Utc>,
}

/// The logs of one trace just before and after `at` (an error event's time), oldest first.
pub async fn around(
    State(s): State<AppState>,
    _auth: Auth,
    Json(r): Json<AroundReq>,
) -> ApiResult<Json<Value>> {
    let valid = r.trace_id.len() == 32
        && r.trace_id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !valid {
        return Err(ApiError::bad_request("trace_id must be 32 lowercase hex"));
    }
    let sql = format!(
        "(SELECT {COLUMNS} FROM logs WHERE project_id = $1 AND trace_id = $2 AND occurred_at <= $3
          ORDER BY occurred_at DESC, id DESC LIMIT $4)
         UNION ALL
         (SELECT {COLUMNS} FROM logs WHERE project_id = $1 AND trace_id = $2 AND occurred_at > $3
          ORDER BY occurred_at, id LIMIT $4)
         ORDER BY occurred_at, id"
    );
    let rows: Vec<LogRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(r.project)
        .bind(&r.trace_id)
        .bind(r.at)
        .bind(AROUND)
        .fetch_all(&s.db)
        .await?;
    Ok(Json(json!({ "items": rows })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(v: Value) -> LogScope {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn base_query_binds_search_and_attributes() {
        let s = scope(json!({
            "project": 1, "from": "2026-12-15T10:00:00Z", "to": "2026-12-15T11:00:00Z",
            "search": " 50% off ",
            "filter": {"and": [
                {"field": "level", "op": "in", "value": ["error", "fatal"]},
                {"field": "attr.http.status_code", "op": "eq", "value": "503"},
                {"field": "attr.cart.id", "op": "contains", "value": "c-"}
            ]}
        }));
        let sql = base(&s, |q| {
            q.push("id");
        })
        .unwrap()
        .into_sql();
        assert_eq!(
            sql.as_str(),
            "SELECT id FROM logs WHERE project_id = $1 AND occurred_at >= $2 AND occurred_at < $3 \
             AND body ILIKE $4 AND ((level IN ($5, $6)) AND attributes @> jsonb_build_object($7::text, $8::text) \
             AND (attributes->>$9) ILIKE $10)"
        );
    }

    #[test]
    fn unknown_fields_and_bad_ranges_are_rejected() {
        let mut s = scope(json!({
            "project": 1, "from": "2026-12-15T10:00:00Z", "to": "2026-12-15T11:00:00Z",
            "filter": {"field": "directive", "op": "eq", "value": "x"}
        }));
        assert!(
            base(&s, |q| {
                q.push("id");
            })
            .is_err(),
            "a CSP field is not a log field"
        );
        s.scope.filter =
            serde_json::from_value(json!({"field": "attr.", "op": "eq", "value": "x"})).unwrap();
        assert!(
            base(&s, |q| {
                q.push("id");
            })
            .is_err(),
            "empty attribute name"
        );
        s.scope.filter = Default::default();
        s.scope.to = s.scope.from;
        assert!(
            base(&s, |q| {
                q.push("id");
            })
            .is_err(),
            "empty range"
        );
        // Whitespace only is no search.
        let s = scope(
            json!({"project": 1, "from": "2026-12-15T10:00:00Z", "to": "2026-12-15T11:00:00Z", "search": "  "}),
        );
        assert!(
            !base(&s, |q| {
                q.push("id");
            })
            .unwrap()
            .into_sql()
            .as_str()
            .contains("ILIKE")
        );
    }
}
