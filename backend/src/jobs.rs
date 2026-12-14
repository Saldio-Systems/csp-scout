//! Background work: reload settings every minute, apply retention every hour.
//! Alert dispatch runs on its own schedule (`alerts::dispatch`).
//! Retention runs under an advisory lock, so with several instances only one deletes.

use crate::api::admin::load_settings;
use crate::api::query::MINUTE_RETENTION_DAYS;
use crate::blob::Blobs;
use crate::ingest::Ingest;
use chrono::{DateTime, TimeDelta, Utc};
use futures_util::TryStreamExt;
use object_store::ObjectStoreExt;
use object_store::path::Path as BlobPath;
use sqlx::{PgConnection, PgPool};
use std::sync::Arc;
use std::time::Duration;

const LOCK_ID: i64 = 0x6373_7073_636f_7574; // "cspscout"
const BATCH: i64 = 5000;
const DELIVERY_RETENTION_DAYS: i64 = 30;
/// Sentry error events (#18). Their issues stay, as for CSP.
const EVENT_RETENTION_DAYS: i64 = 90;
/// Source maps no event has used for this long (ADR 0012).
const ARTIFACT_RETENTION_DAYS: i64 = 90;
/// Chunks of an upload that was never assembled, and blobs whose row is gone, after this.
const ORPHAN_HOURS: i64 = 24;

pub fn spawn(db: PgPool, blobs: Blobs, ingest: Arc<Ingest>) {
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
                && let Err(e) = retention(&db, &blobs).await
            {
                tracing::warn!(error = %e, "retention run failed");
            }
            minutes += 1;
        }
    });
}

pub async fn retention(db: &PgPool, blobs: &Blobs) -> Result<(), sqlx::Error> {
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
        let events = delete_batched(
            &mut conn,
            "events",
            "received_at",
            now - TimeDelta::days(EVENT_RETENTION_DAYS),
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
        let artifacts = artifacts(&mut conn, blobs, now).await?;
        if raw + minute + hour + events + sessions + deliveries + artifacts > 0 {
            tracing::info!(
                raw,
                events,
                artifacts,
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

/// Unused source maps (row first, then the blob), then blobs no row points to: chunks of
/// uploads never assembled, and files of a failed assemble. Blob errors are logged and
/// retried next run.
async fn artifacts(
    conn: &mut PgConnection,
    blobs: &Blobs,
    now: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    let gone: Vec<String> =
        sqlx::query_scalar("DELETE FROM artifacts WHERE last_used_at < $1 RETURNING blob_key")
            .bind(now - TimeDelta::days(ARTIFACT_RETENTION_DAYS))
            .fetch_all(&mut *conn)
            .await?;
    for key in &gone {
        if let Err(e) = blobs.delete(&BlobPath::from(key.as_str())).await {
            tracing::warn!(error = %e, "artifact blob not deleted");
        }
    }
    let old = now - TimeDelta::hours(ORPHAN_HOURS);
    let listed = |prefix: &'static str| async move {
        blobs
            .list(Some(&BlobPath::from(prefix)))
            .try_filter(|m| std::future::ready(m.last_modified < old))
            .map_ok(|m| m.location)
            .try_collect::<Vec<_>>()
            .await
    };
    let (chunks, files) = match tokio::try_join!(listed("chunks"), listed("artifacts")) {
        Ok(found) => found,
        Err(e) => {
            tracing::warn!(error = %e, "blob store not listed");
            return Ok(gone.len() as u64);
        }
    };
    let mut orphans = chunks;
    for batch in files.chunks(500) {
        let keys: Vec<String> = batch.iter().map(ToString::to_string).collect();
        let mut q = sqlx::QueryBuilder::<sqlx::Postgres>::new(
            "SELECT blob_key FROM artifacts WHERE blob_key IN (",
        );
        let mut sep = q.separated(", ");
        for k in &keys {
            sep.push_bind(k.clone());
        }
        q.push(")");
        let known: std::collections::HashSet<String> = q
            .build_query_scalar()
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .collect();
        orphans.extend(
            batch
                .iter()
                .filter(|p| !known.contains(p.as_ref()))
                .cloned(),
        );
    }
    for p in &orphans {
        if let Err(e) = blobs.delete(p).await {
            tracing::warn!(error = %e, "orphan blob not deleted");
        }
    }
    Ok((gone.len() + orphans.len()) as u64)
}

/// Small steps with a pause, so ingest and dashboards keep running during the cleanup:
/// reports and events by id in batches, rollups one hour of buckets at a time.
async fn delete_batched(
    conn: &mut PgConnection,
    table: &str,
    time: &str,
    before: chrono::DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    let mut total = 0;
    loop {
        let by_id = matches!(table, "reports" | "events");
        let n = if table == "events" {
            // pgrust refuses `DELETE … WHERE id IN (SELECT … LIMIT)` on this table: two steps.
            let ids: Vec<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT id FROM events WHERE {time} < $1 LIMIT {BATCH}"
            )))
            .bind(before)
            .fetch_all(&mut *conn)
            .await?;
            if ids.is_empty() {
                0
            } else {
                let mut q =
                    sqlx::QueryBuilder::<sqlx::Postgres>::new("DELETE FROM events WHERE id IN (");
                let mut sep = q.separated(", ");
                for id in &ids {
                    sep.push_bind(*id);
                }
                q.push(")");
                q.build().execute(&mut *conn).await?.rows_affected()
            }
        } else if by_id {
            let sql = format!(
                "DELETE FROM {table} WHERE id IN (SELECT id FROM {table} WHERE {time} < $1 LIMIT {BATCH})"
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
        let done = if by_id { n < BATCH as u64 } else { n == 0 };
        if done {
            return Ok(total);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
