//! Policy analysis (#12): the CSP policies a project's reports carried, with findings, history,
//! diffs and report-only coverage. Computed from `policies` and `reports` on every read.

use super::query::{Filter, Scope};
use super::{ApiError, ApiResult};
use crate::AppState;
use crate::auth::Auth;
use crate::policy::{self, Finding};
use axum::Json;
use axum::extract::{Path, Query, State};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Stored rows read per request, newest first. Before #62 masked nonces at ingest, a policy
/// with a per-response nonce was one row per page view; those rows group into one entry below
/// until retention deletes them.
const MAX_ROWS: i64 = 5000;
const MAX_COVERAGE: i64 = 200;

type Row = (Vec<u8>, String, DateTime<Utc>, DateTime<Utc>, i64);

#[derive(Serialize, Debug)]
pub struct Entry {
    /// Hash (hex) of the newest stored row; any row of the entry works for a diff.
    id: String,
    policy: String,
    first_seen: DateTime<Utc>,
    last_seen: DateTime<Utc>,
    report_count: i64,
    /// Stored rows in this entry (more than one when only nonces differ).
    variants: usize,
    findings: Vec<Finding>,
}

/// Rows that are the same policy apart from nonces, order and case become one entry; newest
/// first seen first, so the list reads as a history.
fn group(rows: Vec<Row>) -> Vec<Entry> {
    let mut by: BTreeMap<String, Entry> = BTreeMap::new();
    for (hash, text, first, last, count) in rows {
        let parsed = policy::parse(&text);
        by.entry(policy::canonical(&parsed))
            .and_modify(|e| {
                e.first_seen = e.first_seen.min(first);
                e.report_count += count;
                e.variants += 1;
                if last > e.last_seen {
                    (e.id, e.policy, e.last_seen) = (crate::ingest::hex(&hash), text.clone(), last);
                }
            })
            .or_insert_with(|| Entry {
                id: crate::ingest::hex(&hash),
                findings: policy::lint(&parsed),
                policy: text,
                first_seen: first,
                last_seen: last,
                report_count: count,
                variants: 1,
            });
    }
    let mut out: Vec<Entry> = by.into_values().collect();
    out.sort_by(|a, b| {
        b.first_seen
            .cmp(&a.first_seen)
            .then_with(|| a.id.cmp(&b.id))
    });
    out
}

pub async fn list(
    State(s): State<AppState>,
    _auth: Auth,
    Path(project): Path<i64>,
) -> ApiResult<Json<Value>> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT hash, policy, first_seen, last_seen, report_count FROM policies
         WHERE project_id = $1 ORDER BY last_seen DESC LIMIT $2",
    )
    .bind(project)
    .bind(MAX_ROWS)
    .fetch_all(&s.db)
    .await?;
    let truncated = rows.len() as i64 == MAX_ROWS;
    Ok(Json(
        json!({ "items": group(rows), "truncated": truncated }),
    ))
}

#[derive(Deserialize)]
pub struct DiffQuery {
    from: String,
    to: String,
}

async fn text(s: &AppState, project: i64, id: &str) -> ApiResult<String> {
    if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ApiError::bad_request("policy id: 64 hex digits"));
    }
    sqlx::query_scalar(
        "SELECT policy FROM policies WHERE project_id = $1 AND hash = decode($2, 'hex')",
    )
    .bind(project)
    .bind(id)
    .fetch_optional(&s.db)
    .await?
    .ok_or_else(ApiError::not_found)
}

pub async fn diff(
    State(s): State<AppState>,
    _auth: Auth,
    Path(project): Path<i64>,
    Query(q): Query<DiffQuery>,
) -> ApiResult<Json<Value>> {
    let (old, new) = tokio::try_join!(text(&s, project, &q.from), text(&s, project, &q.to))?;
    let changes = policy::diff(&policy::parse(&old), &policy::parse(&new));
    Ok(Json(json!({ "changes": changes })))
}

#[derive(Deserialize)]
pub struct Range {
    from: DateTime<Utc>,
    to: DateTime<Utc>,
}

/// Per document host and path, CSP reports sent in enforce and in report-only mode.
pub async fn coverage(
    State(s): State<AppState>,
    _auth: Auth,
    Path(project): Path<i64>,
    Query(r): Query<Range>,
) -> ApiResult<Json<Value>> {
    let scope = Scope {
        project,
        from: r.from,
        to: r.to,
        filter: Filter::default(),
    };
    scope.check()?;
    let rows: Vec<(String, String, i64, i64)> = sqlx::query_as(
        "SELECT document_host, document_path,
                count(*) FILTER (WHERE disposition = 'enforce'),
                count(*) FILTER (WHERE disposition = 'report')
         FROM reports
         WHERE project_id = $1 AND report_type = 'csp' AND received_at >= $2 AND received_at < $3
         GROUP BY 1, 2 ORDER BY count(*) DESC, 1, 2 LIMIT $4",
    )
    .bind(project)
    .bind(scope.from)
    .bind(scope.to)
    .bind(MAX_COVERAGE)
    .fetch_all(&s.db)
    .await?;
    let truncated = rows.len() as i64 == MAX_COVERAGE;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|(host, path, enforce, report)| {
            json!({ "host": host, "path": path, "enforce": enforce, "report": report })
        })
        .collect();
    Ok(Json(json!({ "items": items, "truncated": truncated })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(h: u32) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(&format!("2026-12-15T{h:02}:00:00Z"))
            .unwrap()
            .to_utc()
    }

    #[test]
    fn groups_nonce_variants_into_one_history_entry() {
        let row = |h: u8, text: &str, first, last, n| {
            (vec![h; 32], text.to_owned(), t(first), t(last), n)
        };
        let out = group(vec![
            row(1, "script-src 'nonce-b' 'self'", 3, 4, 2),
            row(2, "script-src 'self' 'unsafe-inline'", 5, 6, 1),
            row(3, "script-src 'nonce-a' 'self'", 1, 2, 5),
        ]);
        assert_eq!(out.len(), 2);
        assert_eq!(
            out[0].policy, "script-src 'self' 'unsafe-inline'",
            "newest first"
        );
        let nonce = &out[1];
        assert_eq!((nonce.first_seen, nonce.last_seen), (t(1), t(4)));
        assert_eq!((nonce.report_count, nonce.variants), (7, 2));
        assert_eq!(
            nonce.id,
            crate::ingest::hex(&[1; 32]),
            "newest row names the entry"
        );
        assert!(out[0].findings.iter().any(|f| f.rule == "unsafe-inline"));
    }
}
