//! Escalating issues (ADR 0031): an issue escalates when its last 60 minutes hold more events than
//! expected from its previous week. Checked per project every `escalation_interval_minutes`,
//! under an advisory lock, so with several instances only one checks.

use chrono::{DateTime, TimeDelta, Utc};
use sqlx::PgPool;
use std::time::Duration;

const LOCK_ID: i64 = 0x6373_7065_7363_616c; // "cspescal"
/// What an admin can choose per project; the database checks the same list.
pub const INTERVALS: &[i32] = &[1, 3, 5, 10, 15, 30, 60];
/// An hour with at most this many events is never an escalation.
const MIN_LIMIT: i64 = 10;
const FACTOR: i64 = 2;

pub fn spawn(db: PgPool) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            if let Err(e) = run_once(&db, Utc::now()).await {
                tracing::warn!(error = %e, "escalation check failed");
            }
        }
    });
}

/// Checks every project that is due. Does nothing while another instance holds the lock.
async fn run_once(db: &PgPool, now: DateTime<Utc>) -> Result<(), sqlx::Error> {
    let mut conn = db.acquire().await?;
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
        .bind(LOCK_ID)
        .fetch_one(&mut *conn)
        .await?;
    if !locked {
        return Ok(());
    }
    let result = async {
        // Half a tick of slack: a tick that comes some ms early must not skip a whole round.
        let due: Vec<i64> = sqlx::query_scalar(
            "SELECT id FROM projects WHERE archived_at IS NULL AND (escalation_checked_at IS NULL
             OR escalation_checked_at <= $1 - make_interval(mins => escalation_interval_minutes))
             ORDER BY id",
        )
        .bind(now + TimeDelta::seconds(30))
        .fetch_all(db)
        .await?;
        for project in due {
            // One slow project must not keep the others from being checked.
            if let Err(e) = check(db, project, now).await {
                tracing::warn!(project, error = %e, "escalation check failed");
            }
        }
        Ok(())
    }
    .await;
    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(LOCK_ID)
        .execute(&mut *conn)
        .await?;
    result
}

/// Highest number of events per hour that still counts as normal.
fn limit(peak: i64) -> i64 {
    (peak * FACTOR).max(MIN_LIMIT)
}

/// Issues that may escalate: archived until they do, or open and at least a day old. At most once
/// per 24 h. Every feedback is its own issue, so feedback never escalates. `$1` is now.
const CANDIDATE: &str = "i.report_type <> 'feedback'
    AND (i.escalated_at IS NULL OR i.escalated_at <= $1 - interval '24 hours')
    AND ((i.status = 'archived' AND i.archived_until_escalating)
         OR (i.status IN ('new', 'investigating', 'regressed', 'escalating')
             AND i.first_seen <= $1 - interval '24 hours'))";

/// Escalates the issues of one project and queues their alerts, in one transaction.
pub async fn check(db: &PgPool, project: i64, now: DateTime<Utc>) -> Result<(), sqlx::Error> {
    let mut tx = db.begin().await?;
    for table in ["reports", "events"] {
        // The week before is cut into hours that end where the current hour starts.
        let rows: Vec<(i64, i64, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT i.id, r.n, COALESCE((SELECT max(h.n) FROM (
                 SELECT count(*)::bigint AS n FROM {table} e
                 WHERE e.issue_id = i.id AND e.received_at >= $1 - interval '169 hours'
                   AND e.received_at < $1 - interval '1 hour'
                 GROUP BY date_bin(interval '3600 seconds', e.received_at, $1)) h), 0)
             FROM (SELECT issue_id, count(*)::bigint AS n FROM {table}
                   WHERE project_id = $2 AND received_at >= $1 - interval '1 hour'
                   GROUP BY issue_id HAVING count(*) > $3) r
             JOIN issues i ON i.id = r.issue_id
             WHERE {CANDIDATE} ORDER BY i.id"
        )))
        .bind(now)
        .bind(project)
        .bind(MIN_LIMIT)
        .fetch_all(&mut *tx)
        .await?;
        for (id, count, peak) in rows {
            let limit = limit(peak);
            if count <= limit {
                continue;
            }
            // Checked again: someone may have resolved or archived the issue meanwhile.
            let changed = sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE issues i SET escalated_at = $1, escalated_count = $3, escalated_limit = $4,
                   status = CASE WHEN status = 'archived' THEN 'escalating' ELSE status END,
                   archived_at = NULL, archived_until = NULL, archived_until_count = NULL,
                   archived_until_escalating = false,
                   priority = CASE WHEN priority_manual THEN priority ELSE 'high' END
                 WHERE i.id = $2 AND {CANDIDATE}"
            )))
            .bind(now)
            .bind(id)
            .bind(count)
            .bind(limit)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if changed == 1 {
                sqlx::query(
                    "INSERT INTO alert_events (project_id, kind, issue_id)
                     VALUES ($1, 'issue.escalating', $2)",
                )
                .bind(project)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            }
        }
    }
    sqlx::query("UPDATE projects SET escalation_checked_at = $2 WHERE id = $1")
        .bind(project)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limit_is_twice_the_peak_with_a_floor() {
        assert_eq!(limit(0), 10);
        assert_eq!(limit(5), 10);
        assert_eq!(limit(6), 12);
        assert_eq!(limit(20), 40);
    }
}
