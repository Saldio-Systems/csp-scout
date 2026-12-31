//! Analytics: filter AST -> parametrised SQL, rollup-or-raw planning, KPIs, time series,
//! top-N, facets (pick lists), "new since", report list/detail/export.

use super::{ApiError, ApiResult};
use crate::AppState;
use crate::auth::{Auth, Role};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, TimeDelta, Utc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Postgres, QueryBuilder, Row};
use std::collections::HashMap;
use std::future::Future;
use std::time::Duration;

// --- Fields --------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Text,
    Bool,
    Int,
}

pub struct FieldDef {
    pub name: &'static str,
    pub label: &'static str,
    pub column: &'static str,
    /// Present in rollup_minute / rollup_hour (fast path).
    pub rollup: bool,
    pub kind: Kind,
    /// Values come from a pick list (facets). Otherwise free text makes more sense.
    pub pick: bool,
}

const fn f(
    name: &'static str,
    label: &'static str,
    rollup: bool,
    kind: Kind,
    pick: bool,
) -> FieldDef {
    FieldDef {
        name,
        label,
        column: name,
        rollup,
        kind,
        pick,
    }
}

pub const FIELDS: &[FieldDef] = &[
    f("directive", "Directive", true, Kind::Text, true),
    f("blocked_kind", "Blocked (kind)", true, Kind::Text, true),
    f("blocked_host", "Blocked host", true, Kind::Text, true),
    f("document_host", "Page (host)", true, Kind::Text, true),
    f("disposition", "Mode", true, Kind::Text, true),
    f("browser", "Browser", true, Kind::Text, true),
    f("os", "Operating system", true, Kind::Text, true),
    f("device", "Device", true, Kind::Text, true),
    f("env", "Environment", true, Kind::Text, true),
    f("is_noise", "Noise", true, Kind::Bool, true),
    f("document_path", "Page (path)", false, Kind::Text, true),
    f("source_file", "Source file", false, Kind::Text, true),
    f("blocked_uri", "Blocked URL", false, Kind::Text, false),
    f(
        "browser_version",
        "Browser version",
        false,
        Kind::Text,
        true,
    ),
    f("release", "Release", false, Kind::Text, true),
    f("language", "Language", false, Kind::Text, true),
    f("referrer", "Referrer", false, Kind::Text, false),
    f("sample", "Script sample", false, Kind::Text, false),
    f("user_agent", "User agent", false, Kind::Text, false),
    f("format", "Report format", false, Kind::Text, true),
    // Not a rollup dimension: a type filter reads raw reports (ADR 0025).
    f("report_type", "Report type", false, Kind::Text, true),
    f("status_code", "HTTP status", false, Kind::Int, true),
    // From the page URL (ADR 0028); utm_term and utm_content are tags.
    f("utm_source", "Campaign source", false, Kind::Text, true),
    f("utm_medium", "Campaign medium", false, Kind::Text, true),
    f("utm_campaign", "Campaign", false, Kind::Text, true),
    f("issue_id", "Issue", false, Kind::Int, false),
];

/// Issue columns without a report column: only alert rules on issue events use them.
pub const ISSUE_ONLY_FIELDS: &[FieldDef] = &[f("level", "Level", false, Kind::Text, false)];

/// Sentry logs (#19): hot columns of `logs`; attributes are addressed as `attr.<key>`.
/// `rollup`: present in `log_rollup_minute`.
pub const LOG_FIELDS: &[FieldDef] = &[
    f("level", "Level", true, Kind::Text, true),
    f("environment", "Environment", false, Kind::Text, true),
    f("release", "Release", false, Kind::Text, true),
    f("template", "Message template", false, Kind::Text, true),
    f("body", "Message", false, Kind::Text, false),
    f("trace_id", "Trace ID", false, Kind::Text, false),
    f("span_id", "Span ID", false, Kind::Text, false),
];

/// A log field or `attr.<key>`. Any key the ingest stores can be filtered: it is bound, never spliced.
pub(crate) fn log_column(name: &str) -> ApiResult<Column> {
    if let Some(key) = name.strip_prefix("attr.") {
        let ok = (1..=128).contains(&key.len()) && !key.chars().any(char::is_control);
        return ok
            .then(|| Column::Attr(key.to_owned()))
            .ok_or_else(|| ApiError::bad_request("invalid attribute name"));
    }
    LOG_FIELDS
        .iter()
        .find(|f| f.name == name)
        .map(Column::Field)
        .ok_or_else(|| ApiError::bad_request(format!("unknown field {name}")))
}

/// `column`, plus the issue-only fields.
pub(crate) fn issue_column(name: &str) -> ApiResult<Column> {
    match ISSUE_ONLY_FIELDS.iter().find(|f| f.name == name) {
        Some(f) => Ok(Column::Field(f)),
        None => column(name),
    }
}

/// Sender tags from the report-uri query are addressed as `tag.<key>`, log attributes as `attr.<key>`.
pub(crate) enum Column {
    Field(&'static FieldDef),
    Tag(String),
    Attr(String),
}

pub(crate) fn column(name: &str) -> ApiResult<Column> {
    if let Some(key) = name.strip_prefix("tag.") {
        let ok = (1..=32).contains(&key.len())
            && key
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b));
        return ok
            .then(|| Column::Tag(key.to_owned()))
            .ok_or_else(|| ApiError::bad_request("invalid tag name"));
    }
    FIELDS
        .iter()
        .find(|f| f.name == name)
        .map(Column::Field)
        .ok_or_else(|| ApiError::bad_request(format!("unknown field {name}")))
}

impl Column {
    pub(crate) fn rollup(&self) -> bool {
        matches!(self, Column::Field(f) if f.rollup)
    }
    fn kind(&self) -> Kind {
        match self {
            Column::Field(f) => f.kind,
            Column::Tag(_) | Column::Attr(_) => Kind::Text,
        }
    }
    /// The column as SQL. Tag and attribute keys are bound, never spliced.
    pub(crate) fn push(&self, q: &mut QueryBuilder<Postgres>) {
        match self {
            Column::Field(f) => {
                q.push(f.column);
            }
            Column::Tag(k) => {
                q.push("(tags->>").push_bind(k.clone()).push(")");
            }
            Column::Attr(k) => {
                q.push("(attributes->>").push_bind(k.clone()).push(")");
            }
        }
    }
    /// As text, for grouping into pick lists.
    pub(crate) fn push_text(&self, q: &mut QueryBuilder<Postgres>) {
        if self.kind() == Kind::Text {
            self.push(q);
        } else {
            q.push("CAST(");
            self.push(q);
            q.push(" AS text)");
        }
    }
}

pub async fn fields(_auth: Auth) -> Json<Value> {
    let issue_only = ISSUE_ONLY_FIELDS.iter().map(|f| (f, true));
    let list: Vec<Value> = FIELDS
        .iter()
        .map(|f| (f, false))
        .chain(issue_only)
        .map(|(f, issue_only)| json!({ "name": f.name, "label": f.label, "rollup": f.rollup, "kind": f.kind, "pick": f.pick, "issue_only": issue_only }))
        .collect();
    Json(json!(list))
}

// --- Filter AST ------------------------------------------------------------------

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Eq,
    Neq,
    In,
    NotIn,
    Contains,
    StartsWith,
    Exists,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(untagged)]
pub enum Filter {
    And {
        and: Vec<Filter>,
    },
    Or {
        or: Vec<Filter>,
    },
    Not {
        not: Box<Filter>,
    },
    Cond {
        field: String,
        op: Op,
        #[serde(default)]
        value: Value,
    },
}

impl Default for Filter {
    fn default() -> Self {
        Filter::And { and: vec![] }
    }
}

impl Filter {
    fn visit<'a>(&'a self, out: &mut Vec<&'a str>, depth: usize) -> ApiResult<()> {
        if depth > 6 || out.len() > 60 {
            return Err(ApiError::bad_request("filter too large"));
        }
        match self {
            Filter::And { and: v } | Filter::Or { or: v } => {
                v.iter().try_for_each(|f| f.visit(out, depth + 1))
            }
            Filter::Not { not } => not.visit(out, depth + 1),
            Filter::Cond { field, .. } => {
                out.push(field);
                Ok(())
            }
        }
    }

    pub(crate) fn fields(&self) -> ApiResult<Vec<&str>> {
        let mut out = vec![];
        self.visit(&mut out, 0)?;
        Ok(out)
    }

    /// The same filter without conditions on `field`, so a pick list still offers the other values.
    pub(crate) fn without(&self, field: &str) -> Filter {
        match self {
            Filter::And { and } => Filter::And {
                and: and.iter().map(|f| f.without(field)).collect(),
            },
            Filter::Or { or } => Filter::Or {
                or: or.iter().map(|f| f.without(field)).collect(),
            },
            Filter::Not { not } => Filter::Not {
                not: Box::new(not.without(field)),
            },
            Filter::Cond { field: f, .. } if f == field => Filter::default(),
            c => c.clone(),
        }
    }

    /// Appends the filter as SQL; every value is a bind parameter.
    pub(crate) fn push(&self, q: &mut QueryBuilder<Postgres>) -> ApiResult<()> {
        self.push_with(q, &column)
    }

    /// The same against `logs`, with log fields and `attr.<key>`.
    pub(crate) fn push_log(&self, q: &mut QueryBuilder<Postgres>) -> ApiResult<()> {
        self.push_with(q, &log_column)
    }

    /// The same against `issues`, where the issue-only fields exist too.
    pub(crate) fn push_issue(&self, q: &mut QueryBuilder<Postgres>) -> ApiResult<()> {
        self.push_with(q, &issue_column)
    }

    fn push_with(
        &self,
        q: &mut QueryBuilder<Postgres>,
        column: &dyn Fn(&str) -> ApiResult<Column>,
    ) -> ApiResult<()> {
        match self {
            Filter::And { and: v } | Filter::Or { or: v } if v.is_empty() => {
                q.push("TRUE");
            }
            Filter::And { and: v } | Filter::Or { or: v } => {
                let sep = if matches!(self, Filter::And { .. }) {
                    " AND "
                } else {
                    " OR "
                };
                q.push("(");
                for (i, f) in v.iter().enumerate() {
                    if i > 0 {
                        q.push(sep);
                    }
                    f.push_with(q, column)?;
                }
                q.push(")");
            }
            Filter::Not { not } => {
                q.push("NOT (");
                not.push_with(q, column)?;
                q.push(")");
            }
            Filter::Cond { field, op, value } => push_cond(q, &column(field)?, *op, value)?,
        }
        Ok(())
    }
}

fn bind_value(q: &mut QueryBuilder<Postgres>, kind: Kind, v: &Value) -> ApiResult<()> {
    let bad = || ApiError::bad_request(format!("invalid value {v}"));
    match kind {
        Kind::Text => {
            let s = match v {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => return Err(bad()),
            };
            q.push_bind(s);
        }
        Kind::Bool => {
            let b = match v {
                Value::Bool(b) => *b,
                Value::String(s) if s == "true" || s == "false" => s == "true",
                _ => return Err(bad()),
            };
            q.push_bind(b);
        }
        Kind::Int => {
            let n = match v {
                Value::Number(n) => n.as_i64(),
                Value::String(s) => s.parse().ok(),
                _ => None,
            }
            .ok_or_else(bad)?;
            q.push_bind(n);
        }
    }
    Ok(())
}

pub(crate) fn like_pattern(v: &Value, prefix_only: bool) -> ApiResult<String> {
    let s = v
        .as_str()
        .ok_or_else(|| ApiError::bad_request("text value expected"))?;
    let escaped = s
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    Ok(if prefix_only {
        format!("{escaped}%")
    } else {
        format!("%{escaped}%")
    })
}

fn push_cond(q: &mut QueryBuilder<Postgres>, col: &Column, op: Op, value: &Value) -> ApiResult<()> {
    let kind = col.kind();
    match op {
        // Containment uses the GIN index on `attributes`; values are stored as text.
        Op::Eq if let Column::Attr(k) = col => {
            q.push("attributes @> jsonb_build_object(")
                .push_bind(k.clone())
                .push("::text, ");
            bind_value(q, kind, value)?;
            q.push("::text)");
        }
        Op::Eq | Op::Neq => {
            col.push(q);
            q.push(if op == Op::Eq { " = " } else { " <> " });
            bind_value(q, kind, value)?;
        }
        Op::In | Op::NotIn => {
            let items = value
                .as_array()
                .ok_or_else(|| ApiError::bad_request("list expected"))?;
            if items.len() > 200 {
                return Err(ApiError::bad_request("at most 200 values"));
            }
            if items.is_empty() {
                q.push(if op == Op::In { "FALSE" } else { "TRUE" });
                return Ok(());
            }
            q.push(if op == Op::In { "(" } else { "NOT (" });
            col.push(q);
            q.push(" IN (");
            for (i, v) in items.iter().enumerate() {
                if i > 0 {
                    q.push(", ");
                }
                bind_value(q, kind, v)?;
            }
            q.push("))");
        }
        Op::Contains | Op::StartsWith => {
            col.push_text(q);
            q.push(" ILIKE ");
            q.push_bind(like_pattern(value, op == Op::StartsWith)?);
        }
        Op::Exists => {
            if kind == Kind::Text {
                q.push("COALESCE(");
                col.push(q);
                q.push(", '') <> ''");
            } else {
                col.push(q);
                q.push(" IS NOT NULL");
            }
        }
    }
    Ok(())
}

// --- Scope and planner ----------------------------------------------------------

#[derive(Deserialize, Clone)]
pub struct Scope {
    pub project: i64,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    #[serde(default)]
    pub filter: Filter,
}

impl Scope {
    pub(crate) fn check(&self) -> ApiResult<()> {
        if self.to <= self.from || self.to - self.from > TimeDelta::days(400) {
            return Err(ApiError::bad_request(
                "time range must be positive and at most 400 days",
            ));
        }
        Ok(())
    }
    fn previous(&self) -> Scope {
        let len = self.to - self.from;
        Scope {
            from: self.from - len,
            to: self.from,
            ..self.clone()
        }
    }
}

/// Where a query reads from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    Minute,
    Hour,
    Reports,
}

impl Source {
    fn table(self) -> &'static str {
        match self {
            Source::Minute => "rollup_minute",
            Source::Hour => "rollup_hour",
            Source::Reports => "reports",
        }
    }
    fn time(self) -> &'static str {
        if self == Source::Reports {
            "received_at"
        } else {
            "bucket"
        }
    }
    pub(crate) fn count(self) -> &'static str {
        if self == Source::Reports {
            "count(*)"
        } else {
            "sum(report_count)"
        }
    }
    fn min_step(self) -> i64 {
        if self == Source::Hour { 3600 } else { 60 }
    }
}

/// Minute rollups are kept for 8 days; reading them only makes sense for short ranges.
pub const MINUTE_RETENTION_DAYS: i64 = 8;

/// Rollups when every filter field and every extra field is a rollup dimension, raw reports otherwise.
pub(crate) fn plan(scope: &Scope, extra: &[&str], now: DateTime<Utc>) -> ApiResult<Source> {
    let mut all_rollup = true;
    for name in scope
        .filter
        .fields()?
        .into_iter()
        .chain(extra.iter().copied())
    {
        all_rollup &= column(name)?.rollup();
    }
    Ok(if !all_rollup {
        Source::Reports
    } else if scope.to - scope.from <= TimeDelta::hours(48)
        && scope.from >= now - TimeDelta::days(MINUTE_RETENTION_DAYS - 1)
    {
        Source::Minute
    } else {
        Source::Hour
    })
}

/// `FROM <table> WHERE project AND time range AND filter`.
pub(crate) fn base(select: &str, src: Source, scope: &Scope) -> ApiResult<QueryBuilder<Postgres>> {
    let mut q = QueryBuilder::new(format!(
        "SELECT {select} FROM {} WHERE project_id = ",
        src.table()
    ));
    q.push_bind(scope.project);
    let from = if src == Source::Hour {
        floor(scope.from, 3600)
    } else {
        scope.from
    };
    q.push(format!(" AND {} >= ", src.time())).push_bind(from);
    q.push(format!(" AND {} < ", src.time()))
        .push_bind(scope.to);
    q.push(" AND ");
    scope.filter.push(&mut q)?;
    Ok(q)
}

pub(crate) fn floor(t: DateTime<Utc>, step: i64) -> DateTime<Utc> {
    let s = t.timestamp();
    DateTime::from_timestamp(s - s.rem_euclid(step), 0).expect("valid timestamp")
}

// --- Response cache ---------------------------------------------------------------

/// Same query within 10 s: answered from Valkey. Live mode and errors are never cached.
async fn cached<T, R, F, Fut>(
    s: &AppState,
    name: &str,
    body: Value,
    run: F,
) -> ApiResult<Json<Value>>
where
    T: DeserializeOwned,
    R: Serialize,
    F: FnOnce(T) -> Fut,
    Fut: Future<Output = ApiResult<R>>,
{
    let live = body.get("live").and_then(Value::as_bool).unwrap_or(false);
    let key = format!(
        "qc:{name}:{}",
        crate::ingest::hex(&crate::enrich::sha256(body.to_string().as_bytes()))
    );
    let mut conn = s.valkey.clone();
    if !live {
        let hit = tokio::time::timeout(
            Duration::from_millis(100),
            redis::cmd("GET")
                .arg(&key)
                .query_async::<Option<String>>(&mut conn),
        )
        .await;
        if let Ok(Ok(Some(v))) = hit
            && let Ok(v) = serde_json::from_str(&v)
        {
            return Ok(Json(v));
        }
    }
    let parsed: T =
        serde_json::from_value(body).map_err(|e| ApiError::bad_request(e.to_string()))?;
    let out = serde_json::to_value(run(parsed).await?).expect("serialisable");
    let _ = tokio::time::timeout(
        Duration::from_millis(100),
        redis::cmd("SET")
            .arg(&key)
            .arg(out.to_string())
            .arg("EX")
            .arg(10)
            .query_async::<()>(&mut conn),
    )
    .await;
    Ok(Json(out))
}

// --- KPIs -----------------------------------------------------------------------------

#[derive(Serialize, Default)]
pub struct Kpi {
    reports: i64,
    enforce: i64,
    blocked_hosts: i64,
    document_hosts: i64,
    reporters: i64,
    issues: i64,
    new_hosts: i64,
    noise: i64,
    total_with_noise: i64,
}

fn sum_if(src: Source, cond: &str) -> String {
    let n = if src == Source::Reports {
        "1"
    } else {
        "report_count"
    };
    format!("sum(CASE WHEN {cond} THEN {n} ELSE 0 END)")
}

async fn kpi(s: &AppState, scope: &Scope) -> ApiResult<Kpi> {
    let now = Utc::now();
    let src = plan(scope, &[], now)?;
    let select = format!(
        "COALESCE({}, 0)::bigint, COALESCE({}, 0)::bigint, count(DISTINCT NULLIF(blocked_host, ''))::bigint,
         count(DISTINCT NULLIF(document_host, ''))::bigint",
        src.count(),
        sum_if(src, "disposition = 'enforce'")
    );
    let row = base(&select, src, scope)?.build().fetch_one(&s.db).await?;
    let mut k = Kpi {
        reports: row.get(0),
        enforce: row.get(1),
        blocked_hosts: row.get(2),
        document_hosts: row.get(3),
        ..Kpi::default()
    };
    // Spread: estimates from Valkey; a filtered selection needs the raw reports.
    let estimate = if scope.filter.fields()?.is_empty() {
        crate::spread::count(&s.valkey, scope.project, scope.from, scope.to).await
    } else {
        None
    };
    (k.reporters, k.issues) = match estimate {
        Some(v) => v,
        None => {
            let row = base(
                "count(DISTINCT reporter)::bigint, count(DISTINCT issue_id)::bigint",
                Source::Reports,
                scope,
            )?
            .build()
            .fetch_one(&s.db)
            .await?;
            (row.get(0), row.get(1))
        }
    };
    // Noise share ignores the filter on purpose: it describes the data, not the selection.
    let unfiltered = Scope {
        filter: Filter::default(),
        ..scope.clone()
    };
    let src = plan(&unfiltered, &[], now)?;
    let row = base(
        &format!(
            "COALESCE({}, 0)::bigint, COALESCE({}, 0)::bigint",
            src.count(),
            sum_if(src, "is_noise")
        ),
        src,
        &unfiltered,
    )?
    .build()
    .fetch_one(&s.db)
    .await?;
    (k.total_with_noise, k.noise) = (row.get(0), row.get(1));
    k.new_hosts = sqlx::query_scalar(
        "SELECT count(*) FROM dim_values WHERE project_id = $1 AND field = 'blocked_host'
         AND first_seen >= $2 AND first_seen < $3",
    )
    .bind(scope.project)
    .bind(scope.from)
    .bind(scope.to)
    .fetch_one(&s.db)
    .await?;
    Ok(k)
}

pub async fn kpis(
    State(s): State<AppState>,
    _auth: Auth,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let st = &s;
    cached(st, "kpis", body, |scope: Scope| async move {
        scope.check()?;
        let prev = scope.previous();
        let (current, previous) = tokio::try_join!(kpi(st, &scope), kpi(st, &prev))?;
        Ok(json!({ "current": current, "previous": previous }))
    })
    .await
}

// --- Event counts ---------------------------------------------------------------------

/// What the dashboard counts next to the reports (`Kpi`). The report filter does not apply.
#[derive(Serialize, sqlx::FromRow)]
pub struct EventCounts {
    errors: i64,
    feedback: i64,
    logs: i64,
    spans: i64,
    sessions: i64,
}

/// Logs and sessions come from rollups, so the bucket the range starts in counts, as on the
/// releases page. A range that is followed by another (`closed`) leaves its last bucket to it.
// shortcut: spans are counted row by row, add a rollup when this is slow for large projects.
async fn event_counts(s: &AppState, scope: &Scope, closed: bool) -> ApiResult<EventCounts> {
    let until = |step| {
        if closed {
            floor(scope.to, step)
        } else {
            scope.to
        }
    };
    Ok(sqlx::query_as(
        "SELECT count(*) FILTER (WHERE i.report_type = 'error') AS errors,
           count(*) FILTER (WHERE i.report_type = 'feedback') AS feedback,
           (SELECT COALESCE(sum(log_count), 0)::bigint FROM log_rollup_minute
            WHERE project_id = $1 AND bucket >= $4 AND bucket < $5) AS logs,
           (SELECT count(*) FROM spans
            WHERE project_id = $1 AND start_at >= $2 AND start_at < $3) AS spans,
           (SELECT COALESCE(sum(sessions), 0)::bigint FROM session_rollup_hour
            WHERE project_id = $1 AND status = 'started' AND bucket >= $6 AND bucket < $7) AS sessions
         FROM events e JOIN issues i ON i.id = e.issue_id
         WHERE e.project_id = $1 AND e.received_at >= $2 AND e.received_at < $3",
    )
    .bind(scope.project)
    .bind(scope.from)
    .bind(scope.to)
    .bind(floor(scope.from, 60))
    .bind(until(60))
    .bind(floor(scope.from, 3600))
    .bind(until(3600))
    .fetch_one(&s.db)
    .await?)
}

pub async fn events(
    State(s): State<AppState>,
    _auth: Auth,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let st = &s;
    cached(st, "events", body, |scope: Scope| async move {
        scope.check()?;
        let prev = scope.previous();
        let (current, previous) = tokio::try_join!(
            event_counts(st, &scope, false),
            event_counts(st, &prev, true)
        )?;
        Ok(json!({ "current": current, "previous": previous }))
    })
    .await
}

// --- Time series --------------------------------------------------------------------

#[derive(Deserialize)]
pub struct SeriesReq {
    #[serde(flatten)]
    scope: Scope,
    /// Rollup dimension to stack by (default: directive). `null`: one total series.
    #[serde(default = "default_group")]
    group_by: Option<String>,
    #[serde(default)]
    step: Option<i64>,
    #[serde(default = "default_top")]
    top: usize,
}

fn default_group() -> Option<String> {
    Some("directive".into())
}
fn default_top() -> usize {
    6
}

const STEPS: &[i64] = &[
    60,
    300,
    900,
    1800,
    3600,
    3 * 3600,
    6 * 3600,
    12 * 3600,
    86400,
];

pub(crate) fn auto_step(range_secs: i64, min: i64) -> i64 {
    STEPS
        .iter()
        .copied()
        .find(|s| *s >= min && range_secs / s <= 150)
        .unwrap_or(86400)
}

#[derive(Serialize)]
struct Series {
    name: String,
    data: Vec<i64>,
}

#[derive(Serialize)]
pub(crate) struct Anomaly {
    pub t: DateTime<Utc>,
    pub value: i64,
    pub baseline: f64,
}

pub async fn timeseries(
    State(s): State<AppState>,
    _auth: Auth,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let st = &s;
    cached(st, "timeseries", body, |r: SeriesReq| async move {
        let scope = &r.scope;
        scope.check()?;
        let extra: Vec<&str> = r.group_by.iter().map(String::as_str).collect();
        let src = plan(scope, &extra, Utc::now())?;
        let range = (scope.to - scope.from).num_seconds();
        let step = r
            .step
            .filter(|s| STEPS.contains(s) && *s >= src.min_step() && range / s <= 2000)
            .unwrap_or_else(|| auto_step(range, src.min_step()));
        let group = r.group_by.as_deref().map(column).transpose()?;

        // date_bin on the UTC epoch; `step` is one of STEPS, so the literal is safe.
        let mut q = QueryBuilder::new(format!(
            "SELECT date_bin(interval '{step} seconds', {}, timestamptz '1970-01-01') AS t, ",
            src.time()
        ));
        match &group {
            Some(g) => g.push_text(&mut q),
            None => {
                q.push("''");
            }
        }
        q.push(format!(" AS g, {}::bigint AS n FROM {} WHERE project_id = ", src.count(), src.table()));
        q.push_bind(scope.project);
        q.push(format!(" AND {} >= ", src.time())).push_bind(floor(scope.from, src.min_step()));
        q.push(format!(" AND {} < ", src.time())).push_bind(scope.to);
        q.push(" AND ");
        scope.filter.push(&mut q)?;
        q.push(" GROUP BY 1, 2");
        let rows = q.build().fetch_all(&st.db).await?;

        let start = floor(scope.from, step);
        let n = ((scope.to - start).num_seconds() + step - 1) / step;
        let buckets: Vec<DateTime<Utc>> = (0..n).map(|i| start + TimeDelta::seconds(i * step)).collect();
        let mut per_group: HashMap<String, Vec<i64>> = HashMap::new();
        for row in rows {
            let t: DateTime<Utc> = row.get(0);
            let g: Option<String> = row.get(1);
            let v: i64 = row.get(2);
            let i = ((t - start).num_seconds() / step) as usize;
            if i < buckets.len() {
                per_group.entry(g.unwrap_or_default()).or_insert_with(|| vec![0; buckets.len()])[i] += v;
            }
        }
        let mut groups: Vec<(String, Vec<i64>)> = per_group.into_iter().collect();
        groups.sort_by_key(|(name, d)| (std::cmp::Reverse(d.iter().sum::<i64>()), name.clone()));
        let total: Vec<i64> = (0..buckets.len()).map(|i| groups.iter().map(|(_, d)| d[i]).sum()).collect();
        let top = r.top.clamp(1, 12);
        let mut series: Vec<Series> = vec![];
        for (i, (name, data)) in groups.into_iter().enumerate() {
            if i < top {
                series.push(Series { name, data });
            } else if i == top {
                series.push(Series { name: "other".into(), data });
            } else {
                let other = series.last_mut().expect("other series");
                other.data.iter_mut().zip(data).for_each(|(a, b)| *a += b);
            }
        }
        let anomalies = if src == Source::Reports { vec![] } else { anomalies(&st.db, scope).await? };
        Ok(json!({ "step": step, "buckets": buckets, "series": series, "total": total, "anomalies": anomalies, "source": format!("{src:?}").to_lowercase() }))
    })
    .await
}

/// Hours whose volume is far above the same hour on the previous 7 days:
/// robust z-score (value - median) / (1.4826 * MAD + 1) > 3 and at least 10 reports.
pub(crate) async fn anomalies(db: &sqlx::PgPool, scope: &Scope) -> ApiResult<Vec<Anomaly>> {
    let wide = Scope {
        from: floor(scope.from, 3600) - TimeDelta::days(7),
        ..scope.clone()
    };
    let mut q = base("bucket, sum(report_count)::bigint", Source::Hour, &wide)?;
    q.push(" GROUP BY 1");
    let hourly: HashMap<DateTime<Utc>, i64> = q
        .build()
        .fetch_all(db)
        .await?
        .into_iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    Ok(detect(&hourly, floor(scope.from, 3600), scope.to))
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

fn detect(
    hourly: &HashMap<DateTime<Utc>, i64>,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Vec<Anomaly> {
    let mut out = vec![];
    let mut h = from;
    while h < to {
        let value = hourly.get(&h).copied().unwrap_or(0);
        if value >= 10 {
            let mut base: Vec<f64> = (1..=7)
                .map(|d| hourly.get(&(h - TimeDelta::days(d))).copied().unwrap_or(0) as f64)
                .collect();
            let m = median(&mut base);
            let mut dev: Vec<f64> = base.iter().map(|x| (x - m).abs()).collect();
            let mad = median(&mut dev);
            if (value as f64 - m) / (1.4826 * mad + 1.0) > 3.0 {
                out.push(Anomaly {
                    t: h,
                    value,
                    baseline: m,
                });
            }
        }
        h += TimeDelta::hours(1);
    }
    out
}

// --- Top N and facets ----------------------------------------------------------------

#[derive(Deserialize)]
pub struct TopReq {
    #[serde(flatten)]
    scope: Scope,
    field: String,
    #[serde(default = "default_limit")]
    limit: i64,
    /// Pick lists: only values containing this text.
    #[serde(default)]
    q: Option<String>,
}

fn default_limit() -> i64 {
    10
}

#[derive(Serialize)]
struct TopRow {
    value: String,
    count: i64,
    /// Distinct visitors; only when read from raw reports.
    #[serde(skip_serializing_if = "Option::is_none")]
    reporters: Option<i64>,
}

async fn top(s: &AppState, r: &TopReq, reporters: bool) -> ApiResult<Vec<TopRow>> {
    r.scope.check()?;
    let col = column(&r.field)?;
    let src = if reporters {
        Source::Reports
    } else {
        plan(&r.scope, &[&r.field], Utc::now())?
    };
    let mut sql = QueryBuilder::<Postgres>::new("SELECT ");
    col.push_text(&mut sql);
    sql.push(format!(" AS v, {}::bigint AS n", src.count()));
    if src == Source::Reports {
        sql.push(", count(DISTINCT reporter)::bigint AS r");
    }
    sql.push(format!(" FROM {} WHERE project_id = ", src.table()));
    sql.push_bind(r.scope.project);
    let from = if src == Source::Hour {
        floor(r.scope.from, 3600)
    } else {
        r.scope.from
    };
    sql.push(format!(" AND {} >= ", src.time())).push_bind(from);
    sql.push(format!(" AND {} < ", src.time()))
        .push_bind(r.scope.to);
    sql.push(" AND ");
    r.scope.filter.push(&mut sql)?;
    if let Some(text) = r.q.as_deref().filter(|t| !t.is_empty()) {
        sql.push(" AND ");
        col.push_text(&mut sql);
        sql.push(" ILIKE ")
            .push_bind(like_pattern(&Value::String(text.into()), false)?);
    }
    // In WHERE, not HAVING: a tag key is a fresh bind each time, so Postgres would not see it as grouped.
    sql.push(" AND ");
    col.push_text(&mut sql);
    sql.push(" IS NOT NULL GROUP BY 1 ORDER BY 2 DESC, 1 LIMIT ")
        .push_bind(r.limit.clamp(1, 100));
    let rows = sql.build().fetch_all(&s.db).await?;
    Ok(rows
        .into_iter()
        .map(|row| TopRow {
            value: row.get(0),
            count: row.get(1),
            reporters: (src == Source::Reports).then(|| row.get(2)),
        })
        .collect())
}

pub async fn topn(
    State(s): State<AppState>,
    _auth: Auth,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let st = &s;
    cached(st, "topn", body, |r: TopReq| async move {
        let reporters = column(&r.field).map(|c| !c.rollup()).unwrap_or(false);
        top(st, &r, reporters).await
    })
    .await
}

/// Pick list for the filter builder: values present in the range under the current filter
/// (without the field's own condition), with counts.
pub async fn facets(
    State(s): State<AppState>,
    _auth: Auth,
    Path(field): Path<String>,
    Json(mut body): Json<Value>,
) -> ApiResult<Json<Value>> {
    if let Some(obj) = body.as_object_mut() {
        obj.insert("field".into(), Value::String(field.clone()));
        if !obj.contains_key("limit") {
            obj.insert("limit".into(), json!(50));
        }
    }
    let st = &s;
    cached(st, "facets", body, |mut r: TopReq| async move {
        r.scope.filter = r.scope.filter.without(&r.field);
        top(st, &r, false).await
    })
    .await
}

#[derive(Deserialize)]
pub struct NewReq {
    project: i64,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
}

/// First seen in the range: the strongest signal for injected scripts and new exfiltration targets.
pub async fn new_values(
    State(s): State<AppState>,
    _auth: Auth,
    Json(r): Json<NewReq>,
) -> ApiResult<Json<Value>> {
    let rows = sqlx::query(
        "SELECT field, value, first_seen, last_seen, report_count FROM dim_values
         WHERE project_id = $1 AND field IN ('blocked_host', 'directive', 'source_file', 'document_host')
           AND first_seen >= $2 AND first_seen < $3
         ORDER BY first_seen DESC LIMIT 50",
    )
    .bind(r.project)
    .bind(r.from)
    .bind(r.to)
    .fetch_all(&s.db)
    .await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            json!({
                "field": row.get::<String, _>(0), "value": row.get::<String, _>(1),
                "first_seen": row.get::<DateTime<Utc>, _>(2), "last_seen": row.get::<DateTime<Utc>, _>(3),
                "count": row.get::<i64, _>(4),
            })
        })
        .collect();
    Ok(Json(json!(items)))
}

// --- Campaigns (ADR 0028) ------------------------------------------------------------------

/// A report that came through a marketing link: any UTM column is set.
const HAS_UTM: &str = "(utm_source <> '' OR utm_medium <> '' OR utm_campaign <> '')";

#[derive(Serialize, sqlx::FromRow)]
pub struct CampaignKpi {
    /// All reports in the selection, for the campaign share.
    reports: i64,
    campaign_reports: i64,
    enforce: i64,
    campaigns: i64,
    sources: i64,
    blocked_hosts: i64,
    pages: i64,
    issues: i64,
    reporters: i64,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct CampaignRow {
    campaign: String,
    source: String,
    medium: String,
    reports: i64,
    enforce: i64,
    blocked_hosts: i64,
    pages: i64,
    issues: i64,
    reporters: i64,
    first_seen: DateTime<Utc>,
    last_seen: DateTime<Utc>,
}

async fn campaign_kpi(s: &AppState, scope: &Scope) -> ApiResult<CampaignKpi> {
    let select = format!(
        "count(*)::bigint AS reports,
         count(*) FILTER (WHERE {HAS_UTM})::bigint AS campaign_reports,
         count(*) FILTER (WHERE {HAS_UTM} AND disposition = 'enforce')::bigint AS enforce,
         count(DISTINCT NULLIF(utm_campaign, ''))::bigint AS campaigns,
         count(DISTINCT NULLIF(utm_source, ''))::bigint AS sources,
         count(DISTINCT NULLIF(blocked_host, '')) FILTER (WHERE {HAS_UTM})::bigint AS blocked_hosts,
         count(DISTINCT document_host || document_path) FILTER (WHERE {HAS_UTM})::bigint AS pages,
         count(DISTINCT issue_id) FILTER (WHERE {HAS_UTM})::bigint AS issues,
         count(DISTINCT reporter) FILTER (WHERE {HAS_UTM})::bigint AS reporters"
    );
    Ok(base(&select, Source::Reports, scope)?
        .build_query_as()
        .fetch_one(&s.db)
        .await?)
}

/// KPIs of the campaign traffic (current and previous range) and one row per
/// campaign, source and medium. Raw reports: UTM values are not rollup dimensions.
pub async fn campaigns(
    State(s): State<AppState>,
    _auth: Auth,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let st = &s;
    cached(st, "campaigns", body, |scope: Scope| async move {
        scope.check()?;
        let mut q = base(
            "utm_campaign AS campaign, utm_source AS source, utm_medium AS medium,
             count(*)::bigint AS reports,
             count(*) FILTER (WHERE disposition = 'enforce')::bigint AS enforce,
             count(DISTINCT NULLIF(blocked_host, ''))::bigint AS blocked_hosts,
             count(DISTINCT document_host || document_path)::bigint AS pages,
             count(DISTINCT issue_id)::bigint AS issues,
             count(DISTINCT reporter)::bigint AS reporters,
             min(received_at) AS first_seen, max(received_at) AS last_seen",
            Source::Reports,
            &scope,
        )?;
        q.push(format!(
            " AND {HAS_UTM} GROUP BY 1, 2, 3 ORDER BY 4 DESC, 1, 2, 3 LIMIT 100"
        ));
        let prev = scope.previous();
        let (current, previous, rows) =
            tokio::try_join!(campaign_kpi(st, &scope), campaign_kpi(st, &prev), async {
                q.build_query_as::<CampaignRow>()
                    .fetch_all(&st.db)
                    .await
                    .map_err(ApiError::from)
            },)?;
        Ok(json!({ "current": current, "previous": previous, "rows": rows }))
    })
    .await
}

// --- Reports ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct Cursor {
    pub(crate) t: DateTime<Utc>,
    pub(crate) id: i64,
}

#[derive(Deserialize)]
pub struct ListReq {
    #[serde(flatten)]
    scope: Scope,
    #[serde(default)]
    cursor: Option<Cursor>,
    #[serde(default = "default_page")]
    limit: i64,
}

fn default_page() -> i64 {
    100
}

const LIST_COLUMNS: &str = "id, received_at, report_type, directive, blocked_kind, blocked_host, blocked_uri, document_host,
    document_path, source_file, disposition, browser, browser_version, os, device, env, release, is_noise,
    issue_id, sample";

#[derive(Serialize, sqlx::FromRow)]
pub struct ReportRow {
    id: i64,
    received_at: DateTime<Utc>,
    report_type: String,
    directive: String,
    blocked_kind: String,
    blocked_host: String,
    blocked_uri: String,
    document_host: String,
    document_path: String,
    source_file: String,
    disposition: String,
    browser: String,
    browser_version: String,
    os: String,
    device: String,
    env: String,
    release: String,
    is_noise: bool,
    issue_id: Option<i64>,
    sample: Option<String>,
}

fn list_query(r: &ListReq, limit: i64) -> ApiResult<QueryBuilder<Postgres>> {
    r.scope.check()?;
    let mut q = base(LIST_COLUMNS, Source::Reports, &r.scope)?;
    if let Some(c) = &r.cursor {
        q.push(" AND (received_at < ").push_bind(c.t);
        q.push(" OR (received_at = ")
            .push_bind(c.t)
            .push(" AND id < ")
            .push_bind(c.id)
            .push("))");
    }
    q.push(" ORDER BY received_at DESC, id DESC LIMIT ")
        .push_bind(limit);
    Ok(q)
}

/// Keyset pagination on (received_at, id): stable while new reports arrive.
pub async fn list_reports(
    State(s): State<AppState>,
    _auth: Auth,
    Json(r): Json<ListReq>,
) -> ApiResult<Json<Value>> {
    let limit = r.limit.clamp(1, 500);
    let rows: Vec<ReportRow> = list_query(&r, limit)?
        .build_query_as()
        .fetch_all(&s.db)
        .await?;
    let next = (rows.len() as i64 == limit)
        .then(|| {
            rows.last()
                .map(|l| json!({ "t": l.received_at, "id": l.id }))
        })
        .flatten();
    Ok(Json(json!({ "items": rows, "next": next })))
}

pub async fn report_detail(
    State(s): State<AppState>,
    _auth: Auth,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let row = sqlx::query(
        "SELECT r.id, r.project_id, r.issue_id, r.received_at, r.format, r.disposition, r.directive, r.blocked_kind,
                r.blocked_host, r.blocked_uri, r.document_host, r.document_path, r.referrer, r.source_file, r.line_no,
                r.column_no, r.sample, r.status_code, r.user_agent, r.browser, r.browser_version, r.os, r.device,
                r.language, r.age_ms, r.env, r.release, r.tags, r.is_noise, r.raw, p.policy, i.status, r.reporter,
                r.report_type, r.utm_source, r.utm_medium, r.utm_campaign
         FROM reports r
         LEFT JOIN policies p ON p.project_id = r.project_id AND p.hash = r.policy_hash
         LEFT JOIN issues i ON i.id = r.issue_id
         WHERE r.id = $1",
    )
    .bind(id)
    .fetch_optional(&s.db)
    .await?
    .ok_or_else(ApiError::not_found)?;
    let reporter: Option<Vec<u8>> = row.get(32);
    Ok(Json(json!({
        "id": row.get::<i64, _>(0), "project_id": row.get::<i64, _>(1), "issue_id": row.get::<Option<i64>, _>(2),
        "received_at": row.get::<DateTime<Utc>, _>(3), "format": row.get::<String, _>(4),
        "disposition": row.get::<String, _>(5), "directive": row.get::<String, _>(6),
        "blocked_kind": row.get::<String, _>(7), "blocked_host": row.get::<String, _>(8),
        "blocked_uri": row.get::<String, _>(9), "document_host": row.get::<String, _>(10),
        "document_path": row.get::<String, _>(11), "referrer": row.get::<Option<String>, _>(12),
        "source_file": row.get::<String, _>(13), "line_no": row.get::<Option<i32>, _>(14),
        "column_no": row.get::<Option<i32>, _>(15), "sample": row.get::<Option<String>, _>(16),
        "status_code": row.get::<Option<i32>, _>(17), "user_agent": row.get::<String, _>(18),
        "browser": row.get::<String, _>(19), "browser_version": row.get::<String, _>(20),
        "os": row.get::<String, _>(21), "device": row.get::<String, _>(22), "language": row.get::<String, _>(23),
        "age_ms": row.get::<Option<i64>, _>(24), "env": row.get::<String, _>(25), "release": row.get::<String, _>(26),
        "tags": row.get::<Value, _>(27), "is_noise": row.get::<bool, _>(28), "raw": row.get::<Value, _>(29),
        "policy": row.get::<Option<String>, _>(30), "issue_status": row.get::<Option<String>, _>(31),
        // Short, day-scoped visitor id: enough to see "same visitor", useless for tracking.
        "reporter": reporter.map(|r| crate::ingest::hex(&r[..4])),
        "report_type": row.get::<String, _>(33),
        "utm_source": row.get::<String, _>(34), "utm_medium": row.get::<String, _>(35),
        "utm_campaign": row.get::<String, _>(36),
    })))
}

#[derive(Deserialize)]
pub struct ExportReq {
    #[serde(flatten)]
    list: ListReq,
    #[serde(default)]
    format: String,
}

/// CSV or JSON of the current selection, at most 50 000 rows.
pub async fn export_reports(
    State(s): State<AppState>,
    auth: Auth,
    Json(r): Json<ExportReq>,
) -> ApiResult<Response> {
    auth.require(Role::Viewer)?;
    let rows: Vec<ReportRow> = list_query(&r.list, 50_000)?
        .build_query_as()
        .fetch_all(&s.db)
        .await?;
    if r.format == "json" {
        let body = serde_json::to_string(&rows).expect("serialisable");
        return Ok((
            [
                (header::CONTENT_TYPE, "application/json"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"cspscout-reports.json\"",
                ),
            ],
            body,
        )
            .into_response());
    }
    let mut out = String::from(
        "id,received_at,report_type,directive,blocked_kind,blocked_host,blocked_uri,document_host,document_path,source_file,disposition,browser,browser_version,os,device,env,release,is_noise,issue_id,sample\n",
    );
    for r in rows {
        let cells = [
            r.id.to_string(),
            r.received_at.to_rfc3339(),
            r.report_type,
            r.directive,
            r.blocked_kind,
            r.blocked_host,
            r.blocked_uri,
            r.document_host,
            r.document_path,
            r.source_file,
            r.disposition,
            r.browser,
            r.browser_version,
            r.os,
            r.device,
            r.env,
            r.release,
            r.is_noise.to_string(),
            r.issue_id.map(|i| i.to_string()).unwrap_or_default(),
            r.sample.unwrap_or_default(),
        ];
        let line: Vec<String> = cells.iter().map(|c| csv_cell(c)).collect();
        out.push_str(&line.join(","));
        out.push('\n');
    }
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"cspscout-reports.csv\"",
            ),
        ],
        out,
    )
        .into_response())
}

/// Quotes when needed; a leading = + - @ is neutralised so spreadsheets do not run it as a formula.
pub(crate) fn csv_cell(c: &str) -> String {
    let c = if c.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{c}")
    } else {
        c.to_owned()
    };
    if c.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", c.replace('"', "\"\""))
    } else {
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sql(f: &Filter) -> ApiResult<String> {
        let mut q = QueryBuilder::<Postgres>::new("");
        f.push(&mut q)?;
        Ok(q.into_sql().as_str().to_owned())
    }

    fn parse(v: Value) -> Filter {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn filters_become_parametrised_sql() {
        let f = parse(json!({"and": [
            {"field": "directive", "op": "in", "value": ["script-src-elem", "connect-src"]},
            {"or": [{"field": "blocked_host", "op": "contains", "value": "evil%"}, {"not": {"field": "is_noise", "op": "eq", "value": true}}]},
            {"field": "tag.team", "op": "eq", "value": "shop"},
            {"field": "sample", "op": "exists"}
        ]}));
        assert_eq!(
            sql(&f).unwrap(),
            "((directive IN ($1, $2)) AND (blocked_host ILIKE $3 OR NOT (is_noise = $4)) AND (tags->>$5) = $6 AND COALESCE(sample, '') <> '')"
        );
    }

    #[test]
    fn unknown_fields_and_bad_values_are_rejected() {
        assert!(
            sql(&parse(
                json!({"field": "password_hash", "op": "eq", "value": "x"})
            ))
            .is_err()
        );
        assert!(
            sql(&parse(
                json!({"field": "directive; DROP TABLE users", "op": "eq", "value": "x"})
            ))
            .is_err()
        );
        assert!(
            sql(&parse(
                json!({"field": "tag.X Y", "op": "eq", "value": "x"})
            ))
            .is_err()
        );
        assert!(
            sql(&parse(
                json!({"field": "is_noise", "op": "eq", "value": "maybe"})
            ))
            .is_err()
        );
        assert!(
            sql(&parse(
                json!({"field": "status_code", "op": "eq", "value": "abc"})
            ))
            .is_err()
        );
        assert!(
            serde_json::from_value::<Filter>(json!({"field": "x", "op": "regex", "value": "x"}))
                .is_err()
        );
        assert_eq!(
            sql(&parse(
                json!({"field": "directive", "op": "in", "value": []})
            ))
            .unwrap(),
            "FALSE"
        );
    }

    #[test]
    fn planner_prefers_rollups() {
        let now = Utc::now();
        let scope = |hours: i64, filter: Value| Scope {
            project: 1,
            from: now - TimeDelta::hours(hours),
            to: now,
            filter: parse(filter),
        };
        assert_eq!(
            plan(&scope(24, json!({"and": []})), &[], now).unwrap(),
            Source::Minute
        );
        assert_eq!(
            plan(&scope(24 * 7, json!({"and": []})), &[], now).unwrap(),
            Source::Hour
        );
        let raw = json!({"field": "document_path", "op": "eq", "value": "/"});
        assert_eq!(plan(&scope(24, raw), &[], now).unwrap(), Source::Reports);
        assert_eq!(
            plan(&scope(24, json!({"and": []})), &["release"], now).unwrap(),
            Source::Reports
        );
    }

    #[test]
    fn facets_drop_their_own_condition() {
        let f = parse(
            json!({"and": [{"field": "browser", "op": "in", "value": ["Chrome"]}, {"field": "os", "op": "eq", "value": "iOS"}]}),
        );
        assert_eq!(sql(&f.without("browser")).unwrap(), "(TRUE AND os = $1)");
    }

    #[test]
    fn anomaly_detection() {
        let start = floor(Utc::now(), 3600) - TimeDelta::days(8);
        let mut hourly = HashMap::new();
        for d in 0..8 {
            hourly.insert(start + TimeDelta::days(d), 20 + d);
        }
        let spike = start + TimeDelta::days(8);
        hourly.insert(spike, 400);
        let found = detect(
            &hourly,
            spike - TimeDelta::hours(1),
            spike + TimeDelta::hours(1),
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].t, spike);
        // Normal volume at the same hour is not an anomaly.
        assert!(
            detect(
                &hourly,
                start + TimeDelta::days(7),
                start + TimeDelta::days(7) + TimeDelta::hours(1)
            )
            .is_empty()
        );
    }

    #[test]
    fn steps_and_csv() {
        assert_eq!(auto_step(3600, 60), 60);
        assert_eq!(auto_step(86400, 60), 900);
        assert_eq!(auto_step(30 * 86400, 3600), 6 * 3600);
        assert_eq!(csv_cell("a,b"), "\"a,b\"");
        assert_eq!(csv_cell("=HYPERLINK(\"x\")"), "\"'=HYPERLINK(\"\"x\"\")\"");
    }
}
