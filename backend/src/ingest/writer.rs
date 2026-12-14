//! Collects violations and writes them in one transaction per batch:
//! issues (grouping), reports (raw), minute/hour rollups, dim_values (pick lists), policies.
//! Then announces the batch on Valkey for the live view.

use super::Violation;
use chrono::{DateTime, Utc};
use redis::aio::ConnectionManager;
use serde::Serialize;
use sqlx::{PgPool, Postgres, QueryBuilder, Transaction};
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;
use tokio::sync::mpsc;

pub const BATCH: usize = 1000;
pub const FLUSH_EVERY: Duration = Duration::from_millis(250);
/// Valkey pub/sub channel with one `Summary` per written batch.
pub const CHANNEL: &str = "cspscout:ingest";
/// Rows per statement; 31 columns x 1000 stays far below the 65535-parameter limit.
const CHUNK: usize = 1000;

#[derive(Serialize, Default, Debug)]
pub struct Summary {
    /// Reports written per project id.
    pub reports: BTreeMap<i64, u64>,
    pub new_issues: Vec<NewIssue>,
    /// Resolved issues that fired again in this batch.
    pub regressed_issues: Vec<NewIssue>,
    /// (project, fingerprint) -> issue id, for the visitor estimates.
    #[serde(skip)]
    pub issue_ids: HashMap<(i64, Vec<u8>), i64>,
}

#[derive(Serialize, Debug)]
pub struct NewIssue {
    pub id: i64,
    pub project_id: i64,
    pub directive: String,
    pub blocked_kind: &'static str,
    pub blocked_host: String,
    pub document_host: String,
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
        // Wait for the first report, then collect for at most FLUSH_EVERY.
        if rx.recv_many(&mut buf, BATCH).await == 0 {
            return;
        }
        let deadline = tokio::time::Instant::now() + FLUSH_EVERY;
        let mut open = true;
        while buf.len() < BATCH {
            let room = BATCH - buf.len();
            let more = rx.recv_many(&mut buf, room);
            match tokio::time::timeout_at(deadline, more).await {
                Ok(0) => {
                    open = false;
                    break;
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        write(&db, &valkey, &buf, &stats.stats).await;
        buf.clear();
        if !open {
            return;
        }
    }
}

/// Retries until the batch is stored. Only data the database refuses outright
/// (SQLSTATE class 22/23) is dropped, because retrying it can never succeed.
async fn write(db: &PgPool, valkey: &ConnectionManager, batch: &[Violation], stats: &super::Stats) {
    use std::sync::atomic::Ordering::Relaxed;
    let mut delay = Duration::from_millis(500);
    loop {
        let started = std::time::Instant::now();
        match flush(db, batch).await {
            Ok(summary) => {
                stats.written.fetch_add(batch.len() as u64, Relaxed);
                stats.flushes.fetch_add(1, Relaxed);
                stats
                    .flush_micros
                    .fetch_add(started.elapsed().as_micros() as u64, Relaxed);
                tracing::debug!(reports = batch.len(), took = ?started.elapsed(), "batch written");
                publish(valkey, &summary).await;
                crate::spread::record(valkey, batch, &summary.issue_ids).await;
                return;
            }
            Err(sqlx::Error::Database(e))
                if e.code()
                    .is_some_and(|c| c.starts_with("22") || c.starts_with("23")) =>
            {
                stats.write_errors.fetch_add(1, Relaxed);
                stats.dropped.fetch_add(batch.len() as u64, Relaxed);
                tracing::error!(error = %e, reports = batch.len(), "batch rejected by the database, dropped");
                return;
            }
            Err(e) => {
                stats.write_errors.fetch_add(1, Relaxed);
                tracing::warn!(error = %e, reports = batch.len(), retry_in = ?delay, "batch write failed, retrying");
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_secs(10));
            }
        }
    }
}

pub async fn flush(db: &PgPool, batch: &[Violation]) -> Result<Summary, sqlx::Error> {
    let mut tx = db.begin().await?;
    let mut summary = Summary::default();
    let issue_ids = upsert_issues(&mut tx, batch, &mut summary).await?;
    insert_reports(&mut tx, batch, &issue_ids).await?;
    upsert_rollup(&mut tx, "rollup_minute", 60, batch).await?;
    upsert_rollup(&mut tx, "rollup_hour", 3600, batch).await?;
    let new_hosts = upsert_dim_values(&mut tx, batch).await?;
    upsert_policies(&mut tx, batch).await?;
    insert_alert_events(&mut tx, &summary, &new_hosts).await?;
    tx.commit().await?;
    for v in batch {
        *summary.reports.entry(v.project_id).or_default() += 1;
    }
    summary.issue_ids = issue_ids;
    Ok(summary)
}

/// id, project_id, fingerprint, report_count, regressed_at
type UpsertedIssue = (i64, i64, Vec<u8>, i64, Option<DateTime<Utc>>);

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

async fn upsert_issues(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[Violation],
    summary: &mut Summary,
) -> Result<HashMap<(i64, Vec<u8>), i64>, sqlx::Error> {
    let rows = aggregate(batch, |v| [(v.project_id, v.fingerprint.as_slice())]);
    let mut ids = HashMap::with_capacity(rows.len());
    for chunk in rows.chunks(CHUNK) {
        let mut q = QueryBuilder::<Postgres>::new(
            "INSERT INTO issues (project_id, fingerprint, directive, blocked_kind, blocked_host,
             document_host, source_file, first_seen, last_seen, report_count) ",
        );
        q.push_values(chunk, |mut b, (_, v, a)| {
            b.push_bind(v.project_id)
                .push_bind(&v.fingerprint)
                .push_bind(&v.directive)
                .push_bind(v.blocked_kind)
                .push_bind(&v.blocked_host)
                .push_bind(&v.document_host)
                .push_bind(&v.source_file)
                .push_bind(a.first)
                .push_bind(a.last)
                .push_bind(a.count);
        });
        // A resolved issue that fires again is a regression.
        q.push(
            " ON CONFLICT (project_id, fingerprint) DO UPDATE SET
                first_seen = LEAST(issues.first_seen, EXCLUDED.first_seen),
                last_seen = GREATEST(issues.last_seen, EXCLUDED.last_seen),
                report_count = issues.report_count + EXCLUDED.report_count,
                status = CASE WHEN issues.status = 'resolved' THEN 'regressed' ELSE issues.status END,
                regressed_at = CASE WHEN issues.status = 'resolved' THEN EXCLUDED.last_seen
                                    ELSE issues.regressed_at END
              RETURNING id, project_id, fingerprint, report_count, regressed_at",
        );
        let returned: Vec<UpsertedIssue> = q.build_query_as().fetch_all(&mut **tx).await?;
        for (id, project_id, fp, total, regressed_at) in returned {
            let Ok(i) = chunk.binary_search_by(|(k, _, _)| k.cmp(&(project_id, fp.as_slice())))
            else {
                continue;
            };
            let (_, v, a) = &chunk[i];
            let issue = || NewIssue {
                id,
                project_id,
                directive: v.directive.clone(),
                blocked_kind: v.blocked_kind,
                blocked_host: v.blocked_host.clone(),
                document_host: v.document_host.clone(),
            };
            // The row holds exactly this batch's count only if the batch created it.
            if total == a.count {
                summary.new_issues.push(issue());
            } else if regressed_at == Some(a.last) {
                summary.regressed_issues.push(issue());
            }
            ids.insert((project_id, fp), id);
        }
    }
    Ok(ids)
}

async fn insert_reports(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[Violation],
    issue_ids: &HashMap<(i64, Vec<u8>), i64>,
) -> Result<(), sqlx::Error> {
    for chunk in batch.chunks(CHUNK) {
        let mut q = QueryBuilder::<Postgres>::new(
            "INSERT INTO reports (project_id, issue_id, received_at, format, disposition, directive,
             blocked_kind, blocked_host, blocked_uri, document_host, document_path, referrer,
             source_file, line_no, column_no, sample, status_code, policy_hash, user_agent, browser,
             browser_version, os, device, language, age_ms, reporter, env, release, tags, is_noise,
             raw) ",
        );
        q.push_values(chunk, |mut b, v| {
            let issue = issue_ids
                .get(&(v.project_id, v.fingerprint.clone()))
                .copied();
            b.push_bind(v.project_id)
                .push_bind(issue)
                .push_bind(v.received_at)
                .push_bind(v.format)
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

/// Returns the blocked hosts this batch saw first, per project: (project, host).
async fn upsert_dim_values(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[Violation],
) -> Result<Vec<(i64, String)>, sqlx::Error> {
    let rows = aggregate(batch, |v| {
        [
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
        ]
        .into_iter()
        .chain([("browser_version", v.browser_version.as_str())])
        .filter(|(_, value)| !value.is_empty())
        .map(move |(field, value)| (v.project_id, field, value))
    });
    let mut new_hosts = vec![];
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
              RETURNING project_id, field, value, report_count",
        );
        let returned: Vec<(i64, String, String, i64)> =
            q.build_query_as().fetch_all(&mut **tx).await?;
        // As for issues: the row holds exactly this batch's count only if the batch created it.
        for (project_id, field, value, total) in returned {
            if field != "blocked_host" {
                continue;
            }
            let key = (project_id, "blocked_host", value.as_str());
            if let Ok(i) = chunk.binary_search_by(|(k, _, _)| k.cmp(&key))
                && chunk[i].2.count == total
            {
                new_hosts.push((project_id, value));
            }
        }
    }
    Ok(new_hosts)
}

/// Outbox for alerting (ADR 0010): written in the batch transaction, so an event is stored
/// exactly when its reports are.
async fn insert_alert_events(
    tx: &mut Transaction<'_, Postgres>,
    summary: &Summary,
    new_hosts: &[(i64, String)],
) -> Result<(), sqlx::Error> {
    let issues = summary.new_issues.iter().map(|i| ("issue.new", i)).chain(
        summary
            .regressed_issues
            .iter()
            .map(|i| ("issue.regressed", i)),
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
async fn publish(valkey: &ConnectionManager, summary: &Summary) {
    let msg = serde_json::to_string(summary).expect("summary serialises");
    let mut conn = valkey.clone();
    let cmd = redis::cmd("PUBLISH").arg(CHANNEL).arg(msg).to_owned();
    let res = tokio::time::timeout(Duration::from_secs(1), cmd.query_async::<i64>(&mut conn)).await;
    if !matches!(res, Ok(Ok(_))) {
        tracing::warn!("live update publish to valkey failed");
    }
}
