use sqlx::migrate::Migrator;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection, PgConnection, PgPool};
use std::time::Duration;

pub static MIGRATOR: Migrator = sqlx::migrate!();

/// Connects with the standard `PG*` variables (PGHOST, PGUSER, PGPASSWORD, ...),
/// waits until the database is reachable and applies pending migrations.
pub async fn connect() -> PgPool {
    let opts = PgConnectOptions::new();
    // A single probe connection logs the real cause (refused, auth, TLS) instead of a pool timeout.
    crate::retry("database", || {
        let opts = &opts;
        async move { PgConnection::connect_with(opts).await?.close().await }
    })
    .await;
    // API pool: a runaway dashboard query is cancelled instead of eating the database's CPU.
    let pool = PgPoolOptions::new()
        .acquire_timeout(Duration::from_secs(5))
        .after_connect(|conn, _| {
            Box::pin(async move {
                if let Err(e) = sqlx::query("SET statement_timeout = '30s'")
                    .execute(conn)
                    .await
                {
                    tracing::warn!(error = %e, "statement_timeout not supported, queries run unbounded");
                }
                Ok(())
            })
        })
        .connect_lazy_with(opts);
    // Advisory lock inside sqlx: several instances starting at once migrate only once.
    MIGRATOR
        .run(&pool)
        .await
        .expect("database migration failed");
    tracing::info!("database ready, migrations applied");
    pool
}

/// Own pool for the ingest writers (one connection each): dashboard queries holding every API connection
/// must never stall the write path (that filled the queue under load).
pub fn writer_pool(writers: u32) -> PgPool {
    PgPoolOptions::new()
        .max_connections(writers)
        .acquire_timeout(Duration::from_secs(5))
        .connect_lazy_with(PgConnectOptions::new())
}

/// HMAC key in `settings`, created once and shared by all instances: `reporter_secret` for
/// CSP visitors, `user_secret` for Sentry `user.id` (ADR 0015).
pub async fn secret(pool: &PgPool, name: &str) -> Result<Vec<u8>, sqlx::Error> {
    let fresh = serde_json::Value::String(crate::ingest::random_token(64));
    sqlx::query("INSERT INTO settings (key, value) VALUES ($1, $2) ON CONFLICT (key) DO NOTHING")
        .bind(name)
        .bind(fresh)
        .execute(pool)
        .await?;
    let v: serde_json::Value = sqlx::query_scalar("SELECT value FROM settings WHERE key = $1")
        .bind(name)
        .fetch_one(pool)
        .await?;
    Ok(v.as_str().unwrap_or_default().as_bytes().to_vec())
}

/// On an empty database: project `default` with one ingest key, logged once, so reports
/// can be sent before projects are managed in the UI.
pub async fn ensure_default_project(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let created: Option<i64> = sqlx::query_scalar(
        "INSERT INTO projects (slug, name) SELECT 'default', 'Default'
         WHERE NOT EXISTS (SELECT 1 FROM projects)
         ON CONFLICT (slug) DO NOTHING RETURNING id",
    )
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(id) = created {
        let key = crate::ingest::random_token(32);
        sqlx::query("INSERT INTO ingest_keys (project_id, key, label) VALUES ($1, $2, 'initial')")
            .bind(id)
            .bind(&key)
            .execute(&mut *tx)
            .await?;
        tracing::info!(
            report_uri = format!("/r/{key}"),
            "created project 'default': send CSP reports to this path"
        );
    }
    tx.commit().await
}

/// Fixed key the UI's own CSP reports to (`report-uri` in the nginx header, set at build time).
pub const UI_REPORT_KEY: &str = "cspscout-ui-reports";

/// CSPScout monitors its own UI in a separate project. Revoking the key turns that off.
pub async fn ensure_ui_project(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        "WITH p AS (
           INSERT INTO projects (slug, name) VALUES ('cspscout-ui', 'CSPScout UI')
           ON CONFLICT (slug) DO NOTHING RETURNING id
         )
         INSERT INTO ingest_keys (project_id, key, label) SELECT id, $1, 'CSP of the CSPScout UI' FROM p",
    )
    .bind(UI_REPORT_KEY)
    .execute(pool)
    .await?;
    Ok(())
}
