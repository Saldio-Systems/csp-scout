//! Collects violations and writes them in one transaction per batch:
//! issues (grouping), reports (raw), minute/hour rollups, dim_values (pick lists), policies.
//! Then announces the batch on Valkey for the live view.

use super::Violation;
use crate::risk;
use chrono::{DateTime, TimeDelta, Utc};
use redis::aio::ConnectionManager;
use serde::Serialize;
use sqlx::{PgPool, Postgres, QueryBuilder, Transaction};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;
use tokio::sync::mpsc;

pub const BATCH: usize = 1000;
pub const FLUSH_EVERY: Duration = Duration::from_millis(250);
/// Valkey pub/sub channel with one `Summary` per written batch.
pub const CHANNEL: &str = "cspscout:ingest";
/// Rows per statement; 35 columns x 1000 stays below the 65535-parameter limit.
const CHUNK: usize = 1000;
/// How long a blocked host counts as new in the risk of its issues.
const NEW_HOST_AGE: TimeDelta = TimeDelta::hours(24);
/// Policies read per issue and batch to score its risk.
const MAX_POLICIES: usize = 10;

#[derive(Serialize, Default, Debug)]
pub struct Summary {
    /// Reports written per project id.
    pub reports: BTreeMap<i64, u64>,
    pub new_issues: Vec<NewIssue>,
    /// Resolved issues that fired again in this batch.
    pub regressed_issues: Vec<NewIssue>,
    /// Issues whose risk reached `high` in this batch (ADR 0029), for the outbox.
    #[serde(skip)]
    pub high_risk_issues: Vec<NewIssue>,
    /// Sentry logs written per project id, for the live tail.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub logs: BTreeMap<i64, u64>,
    /// (project, fingerprint) -> issue id, for the visitor estimates.
    #[serde(skip)]
    pub issue_ids: HashMap<(i64, Vec<u8>), i64>,
}

/// An issue that is new or regressed in this batch, for the outbox, the stream and the toasts.
#[derive(Serialize, Debug, Clone)]
pub struct NewIssue {
    pub id: i64,
    pub project_id: i64,
    pub report_type: &'static str,
    pub title: String,
    pub culprit: String,
    pub level: String,
}

/// Runs until every sender is gone (server shut down), then writes what is left.
pub async fn run(
    mut rx: mpsc::Receiver<Violation>,
    db: PgPool,
    valkey: ConnectionManager,
    stats: std::sync::Arc<super::Ingest>,
) {
    let mut buf = Vec::with_capacity(BATCH);
    loop {
        let open = collect(&mut rx, &mut buf, BATCH).await;
        if !buf.is_empty() {
            write(&db, &valkey, &buf, &stats.stats).await;
            buf.clear();
        }
        if !open {
            return;
        }
    }
}

/// Waits for the first item, then collects for at most FLUSH_EVERY or up to `max` items.
/// Returns false once every sender is gone.
pub async fn collect<T>(rx: &mut mpsc::Receiver<T>, buf: &mut Vec<T>, max: usize) -> bool {
    if rx.recv_many(buf, max).await == 0 {
        return false;
    }
    let deadline = tokio::time::Instant::now() + FLUSH_EVERY;
    while buf.len() < max {
        let room = max - buf.len();
        match tokio::time::timeout_at(deadline, rx.recv_many(buf, room)).await {
            Ok(0) => return false,
            Ok(_) => {}
            Err(_) => break,
        }
    }
    true
}

/// Retries `flush` until the batch is stored. Only data the database refuses outright
/// (SQLSTATE class 22/23) is dropped (None), because retrying it can never succeed.
pub async fn retry_flush<F, Fut>(
    what: &str,
    n: usize,
    errors: &AtomicU64,
    mut flush: F,
) -> Option<Summary>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<Summary, sqlx::Error>>,
{
    let mut delay = Duration::from_millis(500);
    loop {
        match flush().await {
            Ok(summary) => return Some(summary),
            Err(sqlx::Error::Database(e))
                if e.code()
                    .is_some_and(|c| c.starts_with("22") || c.starts_with("23")) =>
            {
                errors.fetch_add(1, Relaxed);
                tracing::error!(error = %e, rows = n, "{what} batch rejected by the database, dropped");
                return None;
            }
            Err(e) => {
                errors.fetch_add(1, Relaxed);
                tracing::warn!(error = %e, rows = n, retry_in = ?delay, "{what} batch write failed, retrying");
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_secs(10));
            }
        }
    }
}

async fn write(db: &PgPool, valkey: &ConnectionManager, batch: &[Violation], stats: &super::Stats) {
    let started = std::time::Instant::now();
    let Some(summary) = retry_flush("report", batch.len(), &stats.write_errors, || {
        flush(db, batch)
    })
    .await
    else {
        stats.dropped.fetch_add(batch.len() as u64, Relaxed);
        return;
    };
    stats.written.fetch_add(batch.len() as u64, Relaxed);
    stats.flushes.fetch_add(1, Relaxed);
    stats
        .flush_micros
        .fetch_add(started.elapsed().as_micros() as u64, Relaxed);
    tracing::debug!(reports = batch.len(), took = ?started.elapsed(), "batch written");
    publish(valkey, &summary).await;
    crate::spread::record(valkey, batch, &summary.issue_ids).await;
}

pub async fn flush(db: &PgPool, batch: &[Violation]) -> Result<Summary, sqlx::Error> {
    let releases = batch
        .iter()
        .map(|v| (v.project_id, v.release.as_str(), v.received_at));
    let releases = upsert_releases(db, releases).await?;
    let mut tx = db.begin().await?;
    let mut summary = Summary::default();
    let keys = batch
        .iter()
        .map(|v| (v.project_id, v.fingerprint.as_slice()));
    let alias = aliases(&mut tx, keys).await?;
    let mut scored = HashMap::new();
    let issue_ids =
        upsert_issues(&mut tx, batch, &alias, &releases, &mut summary, &mut scored).await?;
    insert_reports(&mut tx, batch, &issue_ids).await?;
    upsert_rollup(&mut tx, "rollup_minute", 60, batch).await?;
    upsert_rollup(&mut tx, "rollup_hour", 3600, batch).await?;
    let hosts = upsert_dim_values(&mut tx, batch).await?;
    score_issues(
        &mut tx,
        batch,
        &issue_ids,
        scored,
        &hosts.recent,
        &mut summary,
    )
    .await?;
    upsert_policies(&mut tx, batch).await?;
    insert_alert_events(&mut tx, &summary, &hosts.new).await?;
    tx.commit().await?;
    for v in batch {
        *summary.reports.entry(v.project_id).or_default() += 1;
    }
    summary.issue_ids = issue_ids;
    Ok(summary)
}

/// What an upsert returns: the issue and its lifecycle before this batch.
#[derive(sqlx::FromRow)]
pub struct Upserted {
    pub id: i64,
    pub project_id: i64,
    pub fingerprint: Vec<u8>,
    pub report_count: i64,
    #[sqlx(flatten)]
    pub state: IssueState,
    pub risk_level: Option<String>,
    pub risk_reasons: Vec<String>,
}

pub const RETURNING: &str =
    " RETURNING id, project_id, fingerprint, report_count, status, resolved_at,
    resolved_next_release, archived_until, archived_until_count, risk_level, risk_reasons";

#[derive(sqlx::FromRow, Debug, Clone, Default)]
pub struct IssueState {
    pub status: String,
    pub resolved_at: Option<DateTime<Utc>>,
    pub resolved_next_release: bool,
    pub archived_until: Option<DateTime<Utc>>,
    pub archived_until_count: Option<i64>,
}

/// Whether a batch reopens the issue (ADR 0013): a resolved issue on any event, or in
/// "next release" mode only for a release first seen after the resolve; an archived issue once
/// its time or event count is reached. `total` is the report count including this batch.
pub fn regresses(
    st: &IssueState,
    total: i64,
    last: DateTime<Utc>,
    newest_release: Option<DateTime<Utc>>,
) -> bool {
    match st.status.as_str() {
        "resolved" if st.resolved_next_release => newest_release
            .zip(st.resolved_at)
            .is_some_and(|(seen, resolved)| seen > resolved),
        "resolved" => true,
        "archived" => {
            st.archived_until.is_some_and(|u| last >= u)
                || st.archived_until_count.is_some_and(|c| total >= c)
        }
        _ => false,
    }
}

pub async fn mark_regressed(
    tx: &mut Transaction<'_, Postgres>,
    ids: &[i64],
    at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    for chunk in ids.chunks(CHUNK) {
        let mut q = QueryBuilder::<Postgres>::new(
            "UPDATE issues SET status = 'regressed', regressed_at = ",
        );
        q.push_bind(at).push(
            ", archived_at = NULL, archived_until = NULL, archived_until_count = NULL,
             archived_until_escalating = false
             WHERE id IN (",
        );
        let mut sep = q.separated(", ");
        for id in chunk {
            sep.push_bind(*id);
        }
        q.push(")");
        q.build().execute(&mut **tx).await?;
    }
    Ok(())
}

/// Hashes merged into another issue → that issue's own fingerprint (`issue_hashes`, ADR 0013).
/// Empty unless someone merged issues of these projects.
pub async fn aliases<'a>(
    tx: &mut Transaction<'_, Postgres>,
    keys: impl Iterator<Item = (i64, &'a [u8])>,
) -> Result<HashMap<(i64, Vec<u8>), Vec<u8>>, sqlx::Error> {
    let keys: BTreeSet<(i64, &[u8])> = keys.collect();
    let projects: BTreeSet<i64> = keys.iter().map(|k| k.0).collect();
    let mut out = HashMap::new();
    let all: Vec<&(i64, &[u8])> = keys.iter().collect();
    for chunk in all.chunks(CHUNK) {
        let mut q = QueryBuilder::<Postgres>::new(
            "SELECT h.project_id, h.hash, i.fingerprint FROM issue_hashes h
             JOIN issues i ON i.id = h.issue_id WHERE h.project_id IN (",
        );
        let mut sep = q.separated(", ");
        for p in &projects {
            sep.push_bind(*p);
        }
        q.push(") AND h.hash IN (");
        let mut sep = q.separated(", ");
        for (_, hash) in chunk {
            sep.push_bind(*hash);
        }
        q.push(")");
        let rows: Vec<(i64, Vec<u8>, Vec<u8>)> = q.build_query_as().fetch_all(&mut **tx).await?;
        for (project, hash, target) in rows {
            if keys.contains(&(project, hash.as_slice())) {
                out.insert((project, hash), target);
            }
        }
    }
    Ok(out)
}

/// Upserts (project, release, seen at) and returns when each release was first seen.
/// Own short transaction: every flush touches the same few release rows, and holding their
/// locks until the batch commits serialized all writers (CSP flush time +45 % in loadgen).
pub async fn upsert_releases<'a>(
    db: &PgPool,
    seen: impl Iterator<Item = (i64, &'a str, DateTime<Utc>)>,
) -> Result<HashMap<(i64, String), DateTime<Utc>>, sqlx::Error> {
    // (project, release) → (first, last) seen in this batch.
    type Span = (DateTime<Utc>, DateTime<Utc>);
    let mut agg: BTreeMap<(i64, &str), Span> = BTreeMap::new();
    for (p, r, at) in seen.filter(|(_, r, _)| !r.is_empty()) {
        let e = agg.entry((p, r)).or_insert((at, at));
        e.0 = e.0.min(at);
        e.1 = e.1.max(at);
    }
    let rows: Vec<_> = agg.into_iter().collect();
    let mut out = HashMap::new();
    if rows.is_empty() {
        return Ok(out);
    }
    let mut tx = db.begin().await?;
    for chunk in rows.chunks(CHUNK) {
        let mut q = QueryBuilder::<Postgres>::new(
            "INSERT INTO releases (project_id, version, first_seen, last_seen) ",
        );
        q.push_values(chunk, |mut b, ((p, r), (first, last))| {
            b.push_bind(*p)
                .push_bind(*r)
                .push_bind(*first)
                .push_bind(*last);
        });
        q.push(
            " ON CONFLICT (project_id, version) DO UPDATE SET
                first_seen = LEAST(releases.first_seen, EXCLUDED.first_seen),
                last_seen = GREATEST(releases.last_seen, EXCLUDED.last_seen)
              RETURNING project_id, version, first_seen",
        );
        let returned: Vec<(i64, String, DateTime<Utc>)> =
            q.build_query_as().fetch_all(&mut *tx).await?;
        out.extend(returned.into_iter().map(|(p, r, f)| ((p, r), f)));
    }
    tx.commit().await?;
    Ok(out)
}

struct Agg {
    count: i64,
    first: DateTime<Utc>,
    last: DateTime<Utc>,
}

/// Sums the batch per key. Sorted keys give every instance the same row lock order (no deadlocks),
/// and one row per key avoids "ON CONFLICT cannot affect row a second time".
fn aggregate<'a, K: Ord, I: IntoIterator<Item = K>>(
    batch: &'a [Violation],
    keys: impl Fn(&'a Violation) -> I,
) -> Vec<(K, &'a Violation, Agg)> {
    let mut m: BTreeMap<K, (&Violation, Agg)> = BTreeMap::new();
    for v in batch {
        let at = v.received_at;
        for k in keys(v) {
            m.entry(k)
                .and_modify(|(_, a)| {
                    a.count += 1;
                    a.first = a.first.min(at);
                    a.last = a.last.max(at);
                })
                .or_insert((
                    v,
                    Agg {
                        count: 1,
                        first: at,
                        last: at,
                    },
                ));
        }
    }
    m.into_iter().map(|(k, (v, a))| (k, v, a)).collect()
}

/// CSP: `{directive} blocked {host or kind}`, as the alerts always described a CSP issue.
/// The other report types say what was violated in their own words (ADR 0025).
fn title(v: &Violation) -> String {
    let what = if v.blocked_host.is_empty() {
        v.blocked_kind
    } else {
        v.blocked_host.as_str()
    };
    match v.report_type {
        "csp" => format!("{} blocked {what}", v.directive),
        "integrity" => format!("{} without integrity: {what}", v.directive),
        "permissions-policy" => format!("{} not allowed", v.directive),
        t => format!("{} {}: {what}", t.to_ascii_uppercase(), v.directive),
    }
}

async fn upsert_issues(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[Violation],
    alias: &HashMap<(i64, Vec<u8>), Vec<u8>>,
    releases: &HashMap<(i64, String), DateTime<Utc>>,
    summary: &mut Summary,
    scored: &mut HashMap<i64, Scored>,
) -> Result<HashMap<(i64, Vec<u8>), i64>, sqlx::Error> {
    // A merged fingerprint counts for the issue it was merged into.
    let target = |v: &Violation| -> Vec<u8> {
        alias
            .get(&(v.project_id, v.fingerprint.clone()))
            .cloned()
            .unwrap_or_else(|| v.fingerprint.clone())
    };
    let mut newest: HashMap<(i64, Vec<u8>), DateTime<Utc>> = HashMap::new();
    for v in batch {
        if let Some(seen) = releases.get(&(v.project_id, v.release.clone())) {
            let e = newest.entry((v.project_id, target(v))).or_insert(*seen);
            *e = (*e).max(*seen);
        }
    }
    let rows = aggregate(batch, |v| [(v.project_id, target(v))]);
    let mut ids = HashMap::with_capacity(rows.len());
    let mut regressed = vec![];
    let mut latest = None;
    for chunk in rows.chunks(CHUNK) {
        let mut q = QueryBuilder::<Postgres>::new(
            "INSERT INTO issues (project_id, fingerprint, report_type, directive, blocked_kind,
             blocked_host, document_host, source_file, title, culprit, first_seen, last_seen,
             report_count, first_release, last_release) ",
        );
        q.push_values(chunk, |mut b, ((_, fp), v, a)| {
            b.push_bind(v.project_id)
                .push_bind(fp)
                .push_bind(v.report_type)
                .push_bind(&v.directive)
                .push_bind(v.blocked_kind)
                .push_bind(&v.blocked_host)
                .push_bind(&v.document_host)
                .push_bind(&v.source_file)
                .push_bind(title(v))
                .push_bind(&v.document_host)
                .push_bind(a.first)
                .push_bind(a.last)
                .push_bind(a.count)
                .push_bind(&v.release)
                .push_bind(&v.release);
        });
        q.push(
            " ON CONFLICT (project_id, fingerprint) DO UPDATE SET
                first_seen = LEAST(issues.first_seen, EXCLUDED.first_seen),
                last_seen = GREATEST(issues.last_seen, EXCLUDED.last_seen),
                report_count = issues.report_count + EXCLUDED.report_count,
                first_release = CASE WHEN issues.first_release = '' THEN EXCLUDED.first_release
                                     ELSE issues.first_release END,
                last_release = CASE WHEN EXCLUDED.last_release = '' THEN issues.last_release
                                    ELSE EXCLUDED.last_release END",
        );
        q.push(RETURNING);
        let returned: Vec<Upserted> = q.build_query_as().fetch_all(&mut **tx).await?;
        for u in returned {
            let key = (u.project_id, u.fingerprint);
            let Ok(i) = chunk.binary_search_by(|(k, _, _)| k.cmp(&key)) else {
                continue;
            };
            let (_, v, a) = &chunk[i];
            let issue = NewIssue {
                id: u.id,
                project_id: u.project_id,
                report_type: v.report_type,
                title: title(v),
                culprit: v.document_host.clone(),
                level: "warning".into(),
            };
            let regresses = regresses(&u.state, u.report_count, a.last, newest.get(&key).copied());
            scored.insert(
                u.id,
                Scored {
                    issue: issue.clone(),
                    level: u.risk_level,
                    reasons: u.risk_reasons,
                    archived: u.state.status == "archived" && !regresses,
                },
            );
            // The row holds exactly this batch's count only if the batch created it.
            if u.report_count == a.count {
                summary.new_issues.push(issue);
            } else if regresses {
                regressed.push(u.id);
                latest = latest.max(Some(a.last));
                summary.regressed_issues.push(issue);
            }
            ids.insert(key, u.id);
        }
    }
    if let Some(at) = latest {
        mark_regressed(tx, &regressed, at).await?;
    }
    // Reports and visitor estimates look issues up by their own fingerprint.
    for ((project, fp), to) in alias {
        if let Some(id) = ids.get(&(*project, to.clone())).copied() {
            ids.insert((*project, fp.clone()), id);
        }
    }
    Ok(ids)
}

/// The risk of an issue as stored before this batch.
struct Scored {
    issue: NewIssue,
    level: Option<String>,
    reasons: Vec<String>,
    archived: bool,
}

/// Adds the signals of this batch to its issues (ADR 0029). The level never goes down.
async fn score_issues(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[Violation],
    issue_ids: &HashMap<(i64, Vec<u8>), i64>,
    mut scored: HashMap<i64, Scored>,
    recent_hosts: &HashSet<(i64, String)>,
    summary: &mut Summary,
) -> Result<(), sqlx::Error> {
    // Grouped by fingerprint, not issue: merged issues can have different hosts.
    let mut groups: BTreeMap<(i64, &[u8]), Vec<&Violation>> = BTreeMap::new();
    for v in batch.iter().filter(|v| risk::applies(v)) {
        groups
            .entry((v.project_id, &v.fingerprint))
            .or_default()
            .push(v);
    }
    if groups.is_empty() {
        return Ok(());
    }
    let ids: Vec<i64> = groups
        .keys()
        .map(|k| k.0)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let projects: HashMap<i64, (Vec<String>, Vec<String>)> = sqlx::query_as(
        "SELECT id, allowed_hosts, sensitive_paths FROM projects WHERE id = ANY($1)",
    )
    .bind(ids)
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .map(|(id, hosts, paths)| (id, (hosts, paths)))
    .collect();
    let mut found: BTreeMap<i64, Vec<String>> = BTreeMap::new();
    // Issues with a report that does not confirm that its policy allows the host.
    let mut not_allowed = HashSet::new();
    for ((project, fp), reports) in groups {
        let Some(id) = issue_ids.get(&(project, fp.to_vec())) else {
            continue;
        };
        let Some((allowed_hosts, sensitive_paths)) = projects.get(&project) else {
            continue;
        };
        let out = found.entry(*id).or_default();
        let first = reports[0];
        // One report per policy, because the policy can be forged.
        let mut policies = BTreeSet::new();
        let per_policy = reports
            .iter()
            .filter(|v| policies.insert(v.policy.as_ref().map(|p| &p.0)))
            .take(MAX_POLICIES + 1);
        for (n, v) in per_policy.enumerate() {
            // Policies past the limit are not read, so none of them may confirm the host.
            if n == MAX_POLICIES {
                not_allowed.insert(*id);
                break;
            }
            let host = risk::host_signals(v, allowed_hosts);
            let has = |signal: &str| host.iter().any(|s| s == signal);
            if !has(risk::ALLOWED_HOST) && !has(risk::OWN_HOST) {
                not_allowed.insert(*id);
            }
            if !has(risk::OWN_HOST) && recent_hosts.contains(&(project, first.blocked_host.clone()))
            {
                out.push(risk::NEW_HOST.into());
            }
            out.extend(host);
        }
        out.extend(
            reports
                .iter()
                .flat_map(|v| risk::report_signals(v, sensitive_paths)),
        );
    }
    let mut changed: Vec<(i64, String, Vec<String>)> = vec![];
    for (id, signals) in found {
        let Some(s) = scored.remove(&id) else {
            continue;
        };
        let mut reasons = s.reasons.clone();
        for signal in signals {
            risk::add(&mut reasons, signal, s.level.is_some());
        }
        // One real report is enough to undo a policy that was forged before it.
        if not_allowed.contains(&id) {
            reasons.retain(|r| r != risk::ALLOWED_HOST);
        }
        let level = risk::higher(s.level.as_deref(), risk::level(&reasons)).to_owned();
        if s.level.as_ref() == Some(&level) && s.reasons == reasons {
            continue;
        }
        if level == "high" && s.level.as_deref() != Some("high") && !s.archived {
            summary.high_risk_issues.push(s.issue);
        }
        changed.push((id, level, reasons));
    }
    for chunk in changed.chunks(CHUNK) {
        let mut q = QueryBuilder::<Postgres>::new(
            "UPDATE issues SET risk_level = r.level, risk_reasons = r.reasons FROM (",
        );
        q.push_values(chunk, |mut b, (id, level, reasons)| {
            b.push_bind(*id).push_bind(level).push_bind(reasons);
        });
        q.push(") AS r (id, level, reasons) WHERE issues.id = r.id");
        q.build().execute(&mut **tx).await?;
    }
    Ok(())
}

async fn insert_reports(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[Violation],
    issue_ids: &HashMap<(i64, Vec<u8>), i64>,
) -> Result<(), sqlx::Error> {
    for chunk in batch.chunks(CHUNK) {
        let mut q = QueryBuilder::<Postgres>::new(
            "INSERT INTO reports (project_id, issue_id, received_at, format, report_type, disposition, directive,
             blocked_kind, blocked_host, blocked_uri, document_host, document_path, referrer,
             source_file, line_no, column_no, sample, status_code, policy_hash, user_agent, browser,
             browser_version, os, device, language, age_ms, reporter, env, release, tags, utm_source,
             utm_medium, utm_campaign, is_noise, raw) ",
        );
        q.push_values(chunk, |mut b, v| {
            let issue = issue_ids
                .get(&(v.project_id, v.fingerprint.clone()))
                .copied();
            b.push_bind(v.project_id)
                .push_bind(issue)
                .push_bind(v.received_at)
                .push_bind(v.format)
                .push_bind(v.report_type)
                .push_bind(v.disposition)
                .push_bind(&v.directive)
                .push_bind(v.blocked_kind)
                .push_bind(&v.blocked_host)
                .push_bind(&v.blocked_uri)
                .push_bind(&v.document_host)
                .push_bind(&v.document_path)
                .push_bind(&v.referrer)
                .push_bind(&v.source_file)
                .push_bind(v.line_no)
                .push_bind(v.column_no)
                .push_bind(&v.sample)
                .push_bind(v.status_code)
                .push_bind(v.policy.as_ref().map(|p| &p.0))
                .push_bind(&v.user_agent)
                .push_bind(v.browser)
                .push_bind(&v.browser_version)
                .push_bind(v.os)
                .push_bind(v.device)
                .push_bind(&v.language)
                .push_bind(v.age_ms)
                .push_bind(&v.reporter)
                .push_bind(&v.env)
                .push_bind(&v.release)
                .push_bind(&v.tags)
                .push_bind(&v.utm_source)
                .push_bind(&v.utm_medium)
                .push_bind(&v.utm_campaign)
                .push_bind(v.is_noise)
                .push_bind(&v.raw);
        });
        q.build().execute(&mut **tx).await?;
    }
    Ok(())
}

async fn upsert_rollup(
    tx: &mut Transaction<'_, Postgres>,
    table: &str,
    bucket_secs: i64,
    batch: &[Violation],
) -> Result<(), sqlx::Error> {
    let bucket = |t: DateTime<Utc>| {
        let s = t.timestamp();
        DateTime::from_timestamp(s - s.rem_euclid(bucket_secs), 0).expect("valid timestamp")
    };
    let rows = aggregate(batch, |v| {
        [(
            v.project_id,
            bucket(v.received_at),
            v.directive.as_str(),
            v.blocked_kind,
            v.blocked_host.as_str(),
            v.document_host.as_str(),
            v.disposition,
            v.browser,
            v.os,
            v.device,
            v.env.as_str(),
            v.is_noise,
        )]
    });
    for chunk in rows.chunks(CHUNK) {
        let mut q = QueryBuilder::<Postgres>::new(format!(
            "INSERT INTO {table} (project_id, bucket, directive, blocked_kind, blocked_host,
             document_host, disposition, browser, os, device, env, is_noise, report_count) "
        ));
        q.push_values(chunk, |mut b, (k, _, a)| {
            b.push_bind(k.0)
                .push_bind(k.1)
                .push_bind(k.2)
                .push_bind(k.3)
                .push_bind(k.4)
                .push_bind(k.5)
                .push_bind(k.6)
                .push_bind(k.7)
                .push_bind(k.8)
                .push_bind(k.9)
                .push_bind(k.10)
                .push_bind(k.11)
                .push_bind(a.count);
        });
        q.push(format!(
            " ON CONFLICT ON CONSTRAINT {table}_pkey
              DO UPDATE SET report_count = {table}.report_count + EXCLUDED.report_count"
        ));
        q.build().execute(&mut **tx).await?;
    }
    Ok(())
}

/// Blocked hosts of a batch as (project, host).
#[derive(Default)]
struct Hosts {
    /// This batch saw them first.
    new: Vec<(i64, String)>,
    /// First seen less than `NEW_HOST_AGE` ago.
    recent: HashSet<(i64, String)>,
}

async fn upsert_dim_values(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[Violation],
) -> Result<Hosts, sqlx::Error> {
    let rows = aggregate(batch, |v| {
        [
            ("report_type", v.report_type),
            ("directive", v.directive.as_str()),
            ("blocked_kind", v.blocked_kind),
            ("blocked_host", v.blocked_host.as_str()),
            ("document_host", v.document_host.as_str()),
            ("document_path", v.document_path.as_str()),
            ("source_file", v.source_file.as_str()),
            ("browser", v.browser),
            ("os", v.os),
            ("device", v.device),
            ("disposition", v.disposition),
            ("env", v.env.as_str()),
            ("release", v.release.as_str()),
            ("language", v.language.as_str()),
            ("utm_source", v.utm_source.as_str()),
            ("utm_medium", v.utm_medium.as_str()),
            ("utm_campaign", v.utm_campaign.as_str()),
        ]
        .into_iter()
        .chain([("browser_version", v.browser_version.as_str())])
        .filter(|(_, value)| !value.is_empty())
        .map(move |(field, value)| (v.project_id, field, value))
    });
    let mut hosts = Hosts::default();
    for chunk in rows.chunks(CHUNK) {
        let mut q = QueryBuilder::<Postgres>::new(
            "INSERT INTO dim_values (project_id, field, value, first_seen, last_seen, report_count) ",
        );
        q.push_values(chunk, |mut b, ((project_id, field, value), _, a)| {
            b.push_bind(*project_id)
                .push_bind(*field)
                .push_bind(*value)
                .push_bind(a.first)
                .push_bind(a.last)
                .push_bind(a.count);
        });
        q.push(
            " ON CONFLICT (project_id, field, value) DO UPDATE SET
                first_seen = LEAST(dim_values.first_seen, EXCLUDED.first_seen),
                last_seen = GREATEST(dim_values.last_seen, EXCLUDED.last_seen),
                report_count = dim_values.report_count + EXCLUDED.report_count
              RETURNING project_id, field, value, report_count, first_seen",
        );
        let returned: Vec<(i64, String, String, i64, DateTime<Utc>)> =
            q.build_query_as().fetch_all(&mut **tx).await?;
        // As for issues: the row holds exactly this batch's count only if the batch created it.
        for (project_id, field, value, total, first_seen) in returned {
            if field != "blocked_host" {
                continue;
            }
            let key = (project_id, "blocked_host", value.as_str());
            let Ok(i) = chunk.binary_search_by(|(k, _, _)| k.cmp(&key)) else {
                continue;
            };
            let a = &chunk[i].2;
            if a.last - first_seen < NEW_HOST_AGE {
                hosts.recent.insert((project_id, value.clone()));
            }
            if a.count == total {
                hosts.new.push((project_id, value));
            }
        }
    }
    Ok(hosts)
}

/// Outbox for alerting (ADR 0010): written in the batch transaction, so an event is stored
/// exactly when its reports are.
pub async fn insert_alert_events(
    tx: &mut Transaction<'_, Postgres>,
    summary: &Summary,
    new_hosts: &[(i64, String)],
) -> Result<(), sqlx::Error> {
    let issues = summary.new_issues.iter().map(|i| ("issue.new", i)).chain(
        summary
            .regressed_issues
            .iter()
            .map(|i| ("issue.regressed", i))
            .chain(
                summary
                    .high_risk_issues
                    .iter()
                    .map(|i| ("issue.high_risk", i)),
            ),
    );
    let rows: Vec<(i64, &str, Option<i64>, Option<&str>)> = issues
        .map(|(kind, i)| (i.project_id, kind, Some(i.id), None))
        .chain(
            new_hosts
                .iter()
                .map(|(p, h)| (*p, "host.new", None, Some(h.as_str()))),
        )
        .collect();
    for chunk in rows.chunks(CHUNK) {
        let mut q = QueryBuilder::<Postgres>::new(
            "INSERT INTO alert_events (project_id, kind, issue_id, value) ",
        );
        q.push_values(chunk, |mut b, (project, kind, issue, value)| {
            b.push_bind(*project)
                .push_bind(*kind)
                .push_bind(*issue)
                .push_bind(*value);
        });
        q.build().execute(&mut **tx).await?;
    }
    Ok(())
}

async fn upsert_policies(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[Violation],
) -> Result<(), sqlx::Error> {
    let rows = aggregate(batch, |v| {
        v.policy
            .as_ref()
            .map(|(hash, _)| (v.project_id, hash.as_slice()))
    });
    for chunk in rows.chunks(CHUNK) {
        let mut q = QueryBuilder::<Postgres>::new(
            "INSERT INTO policies (project_id, hash, policy, first_seen, last_seen, report_count) ",
        );
        q.push_values(chunk, |mut b, ((project_id, hash), v, a)| {
            let text = v.policy.as_ref().map(|p| p.1.as_str()).unwrap_or_default();
            b.push_bind(*project_id)
                .push_bind(*hash)
                .push_bind(text)
                .push_bind(a.first)
                .push_bind(a.last)
                .push_bind(a.count);
        });
        q.push(
            " ON CONFLICT (project_id, hash) DO UPDATE SET
                last_seen = GREATEST(policies.last_seen, EXCLUDED.last_seen),
                report_count = policies.report_count + EXCLUDED.report_count",
        );
        q.build().execute(&mut **tx).await?;
    }
    Ok(())
}

/// Best effort: the data is already stored, the live view only misses one update.
pub async fn publish(valkey: &ConnectionManager, summary: &Summary) {
    let msg = serde_json::to_string(summary).expect("summary serialises");
    let mut conn = valkey.clone();
    let cmd = redis::cmd("PUBLISH").arg(CHANNEL).arg(msg).to_owned();
    let res = tokio::time::timeout(Duration::from_secs(1), cmd.query_async::<i64>(&mut conn)).await;
    if !matches!(res, Ok(Ok(_))) {
        tracing::warn!("live update publish to valkey failed");
    }
}
