//! Release health (#20, ADR 0024): per release in a range, sessions and crash-free rates from
//! the hourly session rollup, users from the Valkey sketches, error events from `events`.

use super::ApiResult;
use super::query::{Scope, floor};
use crate::AppState;
use crate::auth::Auth;
use crate::sentry::sessions::{CRASHES, sketches};
use axum::Json;
use axum::extract::State;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Postgres, QueryBuilder};
use std::collections::{BTreeMap, BTreeSet};

/// The page shows the newest releases; older ones are found by narrowing the range.
const MAX_RELEASES: usize = 100;

/// (release, environment, status, sessions, first bucket, last bucket) from the rollup.
type Row = (String, String, String, i64, DateTime<Utc>, DateTime<Utc>);

#[derive(Deserialize)]
pub struct ReleasesReq {
    #[serde(flatten)]
    scope: Scope,
    /// Only this environment; every environment when missing.
    #[serde(default)]
    environment: Option<String>,
}

#[derive(Serialize, Default, Debug, PartialEq)]
pub struct Release {
    release: String,
    first_seen: Option<DateTime<Utc>>,
    last_seen: Option<DateTime<Utc>>,
    sessions: i64,
    /// Sessions that ended `crashed` or `unhandled`.
    crashes: i64,
    abnormal: i64,
    crash_free_sessions: Option<f64>,
    /// None when Valkey does not answer.
    users: Option<i64>,
    crashed_users: Option<i64>,
    crash_free_users: Option<f64>,
    /// Share of all started sessions in the range and environment.
    adoption: Option<f64>,
    /// Error events (not feedback) with this release.
    errors: i64,
    #[serde(skip)]
    environments: BTreeSet<String>,
}

/// 1 − part / whole, None without a whole.
fn free(part: i64, whole: i64) -> Option<f64> {
    (whole > 0).then_some(1.0 - part as f64 / whole as f64)
}

pub async fn list(
    State(s): State<AppState>,
    _auth: Auth,
    Json(r): Json<ReleasesReq>,
) -> ApiResult<Json<Value>> {
    r.scope.check()?;
    let (project, from, to) = (r.scope.project, r.scope.from, r.scope.to);
    let env = r.environment.as_deref().filter(|e| !e.is_empty());

    let mut q = QueryBuilder::<Postgres>::new(
        "SELECT release, environment, status, sum(sessions)::bigint, min(bucket), max(bucket)
         FROM session_rollup_hour WHERE project_id = ",
    );
    q.push_bind(project);
    // Rollup buckets are hours: the one the range starts in counts.
    q.push(" AND bucket >= ").push_bind(floor(from, 3600));
    q.push(" AND bucket < ").push_bind(to);
    if let Some(e) = env {
        q.push(" AND environment = ").push_bind(e);
    }
    q.push(" GROUP BY 1, 2, 3");
    let rows: Vec<Row> = q.build_query_as().fetch_all(&s.db).await?;

    let mut q = QueryBuilder::<Postgres>::new(
        "SELECT e.release, count(*)::bigint, min(e.received_at), max(e.received_at)
         FROM events e JOIN issues i ON i.id = e.issue_id
         WHERE i.report_type = 'error' AND e.release <> '' AND e.project_id = ",
    );
    q.push_bind(project);
    q.push(" AND e.received_at >= ").push_bind(from);
    q.push(" AND e.received_at < ").push_bind(to);
    if let Some(e) = env {
        q.push(" AND e.environment = ").push_bind(e);
    }
    q.push(" GROUP BY 1");
    let errors: Vec<(String, i64, DateTime<Utc>, DateTime<Utc>)> =
        q.build_query_as().fetch_all(&s.db).await?;

    let environments: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT environment FROM session_rollup_hour
         WHERE project_id = $1 AND bucket >= $2 AND bucket < $3 ORDER BY 1",
    )
    .bind(project)
    .bind(floor(from, 3600))
    .bind(to)
    .fetch_all(&s.db)
    .await?;

    let mut releases = merge(rows, errors);
    let started: i64 = releases.iter().map(|r| r.sessions).sum();
    let crashes: i64 = releases.iter().map(|r| r.crashes).sum();
    for r in &mut releases {
        r.adoption = (started > 0).then_some(r.sessions as f64 / started as f64);
    }

    // Users per release and in total: one PFCOUNT per group of sketches, in one round trip.
    let names = |r: &Release, crashed: bool| -> Vec<String> {
        r.environments
            .iter()
            .map(|e| {
                let (all, c) = sketches(&r.release, e);
                if crashed { c } else { all }
            })
            .collect()
    };
    let mut groups: Vec<Vec<String>> = releases
        .iter()
        .flat_map(|r| [names(r, false), names(r, true)])
        .collect();
    groups.push(releases.iter().flat_map(|r| names(r, false)).collect());
    groups.push(releases.iter().flat_map(|r| names(r, true)).collect());
    let counts = crate::spread::count_groups(&s.valkey, project, &groups, from, to).await;
    let total = counts
        .as_ref()
        .and_then(|c| Some((*c.get(c.len() - 2)?, *c.last()?)));
    if let Some(c) = &counts {
        for (r, pair) in releases.iter_mut().zip(c.chunks(2)) {
            r.users = Some(pair[0]);
            r.crashed_users = Some(pair[1]);
            r.crash_free_users = free(pair[1], pair[0]);
        }
    }
    Ok(Json(json!({
        "items": releases,
        "environments": environments,
        "totals": {
            "sessions": started,
            "crashes": crashes,
            "crash_free_sessions": free(crashes, started),
            "users": total.map(|t| t.0),
            "crash_free_users": total.and_then(|(u, c)| free(c, u)),
        },
    })))
}

/// One entry per release with sessions or errors, newest first, at most MAX_RELEASES.
fn merge(rows: Vec<Row>, errors: Vec<(String, i64, DateTime<Utc>, DateTime<Utc>)>) -> Vec<Release> {
    let mut by: BTreeMap<String, Release> = BTreeMap::new();
    fn get<'a>(by: &'a mut BTreeMap<String, Release>, name: &str) -> &'a mut Release {
        by.entry(name.to_owned()).or_insert_with(|| Release {
            release: name.to_owned(),
            ..Release::default()
        })
    }
    let seen = |r: &mut Release, first: DateTime<Utc>, last: DateTime<Utc>| {
        r.first_seen = Some(r.first_seen.map_or(first, |f| f.min(first)));
        r.last_seen = Some(r.last_seen.map_or(last, |l| l.max(last)));
    };
    for (release, env, status, n, first, last) in rows {
        let r = get(&mut by, &release);
        match status.as_str() {
            "started" => r.sessions += n,
            "abnormal" => r.abnormal += n,
            s if CRASHES.contains(&s) => r.crashes += n,
            _ => {}
        }
        r.environments.insert(env);
        seen(r, first, last);
    }
    for (release, n, first, last) in errors {
        let r = get(&mut by, &release);
        r.errors = n;
        seen(r, first, last);
    }
    let mut out: Vec<Release> = by.into_values().collect();
    for r in &mut out {
        r.crash_free_sessions = free(r.crashes, r.sessions);
    }
    out.sort_by(|a, b| {
        b.last_seen
            .cmp(&a.last_seen)
            .then_with(|| a.release.cmp(&b.release))
    });
    out.truncate(MAX_RELEASES);
    out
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
    fn merges_sessions_and_errors_per_release() {
        let row = |r: &str, e: &str, s: &str, n, h| {
            (r.to_owned(), e.to_owned(), s.to_owned(), n, t(h), t(h))
        };
        let out = merge(
            vec![
                row("a@1", "prod", "started", 8, 1),
                row("a@1", "test", "started", 2, 2),
                row("a@1", "prod", "unhandled", 1, 1),
                row("a@1", "prod", "crashed", 1, 2),
                row("a@1", "prod", "abnormal", 3, 2),
                row("a@2", "prod", "started", 5, 5),
            ],
            vec![("a@1".into(), 4, t(0), t(3)), ("old".into(), 1, t(0), t(0))],
        );
        let names: Vec<&str> = out.iter().map(|r| r.release.as_str()).collect();
        assert_eq!(names, ["a@2", "a@1", "old"], "newest first");
        let a1 = &out[1];
        assert_eq!(
            (a1.sessions, a1.crashes, a1.abnormal, a1.errors),
            (10, 2, 3, 4)
        );
        assert_eq!(a1.crash_free_sessions, Some(0.8));
        assert_eq!((a1.first_seen, a1.last_seen), (Some(t(0)), Some(t(3))));
        assert_eq!(a1.environments.len(), 2);
        assert_eq!(out[2].crash_free_sessions, None, "errors only: no sessions");
        assert_eq!(free(1, 3).map(|f| (f * 1e4).round()), Some(6667.0));
    }
}
