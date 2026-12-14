//! Background work: reload settings every minute, apply retention every hour.
//! Alert dispatch runs on its own schedule (`alerts::dispatch`).
//! Retention runs under an advisory lock, so with several instances only one deletes.

use crate::api::admin::load_settings;
use crate::api::query::MINUTE_RETENTION_DAYS;
use crate::ingest::Ingest;
use chrono::{TimeDelta, Utc};
use sqlx::{PgConnection, PgPool};
use std::sync::Arc;
use std::time::Duration;

const LOCK_ID: i64 = 0x6373_7073_636f_7574; // "cspscout"
const BATCH: i64 = 5000;
const DELIVERY_RETENTION_DAYS: i64 = 30;

pub fn spawn(db: PgPool, ingest: Arc<Ingest>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        let mut minutes = 0u64;
        loop {
            tick.tick().await;
            match load_settings(&db).await {
                Ok(settings) => *ingest.noise_hosts.write().unwrap() = settings.noise_hosts,
                Err(e) => tracing::warn!(error = %e, "settings reload failed"),
            }
            if minutes % 60 == 5
                && let Err(e) = retention(&db).await
            {
                tracing::warn!(error = %e, "retention run failed");
            }
            minutes += 1;
        }
    });
}

pub async fn retention(db: &PgPool) -> Result<(), sqlx::Error> {
    let settings = load_settings(db).await?;
    let mut conn = db.acquire().await?;
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
        .bind(LOCK_ID)
        .fetch_one(&mut *conn)
        .await?;
    if !locked {
        return Ok(());
    }
    let now = Utc::now();
    let result = async {
        let raw = delete_batched(
            &mut conn,
            "reports",
            "received_at",
            now - TimeDelta::days(settings.retention_raw_days),
        )
        .await?;
        let minute = delete_batched(
            &mut conn,
            "rollup_minute",
            "bucket",
            now - TimeDelta::days(MINUTE_RETENTION_DAYS),
        )
        .await?;
        let hour = delete_batched(
            &mut conn,
            "rollup_hour",
            "bucket",
            now - TimeDelta::days(settings.retention_hourly_days),
        )
        .await?;
        let sessions = sqlx::query("DELETE FROM sessions WHERE expires_at < $1")
            .bind(now)
            .execute(&mut *conn)
            .await?
            .rows_affected();
        // Small table (capped per integration and hour): one statement is enough.
        let deliveries = sqlx::query("DELETE FROM alert_deliveries WHERE created_at < $1")
            .bind(now - TimeDelta::days(DELIVERY_RETENTION_DAYS))
            .execute(&mut *conn)
            .await?
            .rows_affected();
        if raw + minute + hour + sessions + deliveries > 0 {
            tracing::info!(
                raw,
                minute,
                hour,
                sessions,
                deliveries,
                "retention: old data deleted"
            );
        }
        Ok::<_, sqlx::Error>(())
    }
    .await;
    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(LOCK_ID)
        .execute(&mut *conn)
        .await?;
    result
}

/// Small steps with a pause, so ingest and dashboards keep running during the cleanup:
/// reports by id in batches, rollups one hour of buckets at a time.
async fn delete_batched(
    conn: &mut PgConnection,
    table: &str,
    time: &str,
    before: chrono::DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    let mut total = 0;
    loop {
        let n = if table == "reports" {
            let sql = format!(
                "DELETE FROM reports WHERE id IN (SELECT id FROM reports WHERE {time} < $1 LIMIT {BATCH})"
            );
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(before)
                .execute(&mut *conn)
                .await?
                .rows_affected()
        } else {
            let oldest: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(sqlx::AssertSqlSafe(
                format!("SELECT min({time}) FROM {table}"),
            ))
            .fetch_one(&mut *conn)
            .await?;
            match oldest.filter(|o| *o < before) {
                None => 0,
                // Deletes at least the oldest row, so the loop always ends.
                Some(o) => sqlx::query(sqlx::AssertSqlSafe(format!(
                    "DELETE FROM {table} WHERE {time} < $1"
                )))
                .bind((o + TimeDelta::hours(1)).min(before))
                .execute(&mut *conn)
                .await?
                .rows_affected(),
            }
        };
        total += n;
        let done = if table == "reports" {
            n < BATCH as u64
        } else {
            n == 0
        };
        if done {
            return Ok(total);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
