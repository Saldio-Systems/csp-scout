//! The dispatcher (ADR 0010): every 10 s, on one instance only (advisory lock), turns outbox
//! events and periodic rule checks into deliveries, then sends what is due.

use super::send::{self, Outcome};
use super::{Config, Ctx, Item, Message, ProjectRef, RuleRef};
use crate::api::ApiResult;
use crate::api::query::{self, Filter, Scope};
use chrono::{DateTime, TimeDelta, Timelike, Utc};
use futures_util::StreamExt;
use serde_json::Value;
use sqlx::{PgConnection, PgPool, Postgres, QueryBuilder};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

const LOCK_ID: i64 = 0x6373_7061_6c65_7274; // "cspalert"
const EVERY: Duration = Duration::from_secs(10);
const EVENTS_PER_TICK: i64 = 1000;
const SENDS_PER_TICK: i64 = 100;
const PARALLEL: usize = 8;
/// Wait after the 1st, 2nd, … failed attempt; after the last one the delivery fails.
const BACKOFF_SECS: [i64; 5] = [30, 120, 600, 1800, 3600];

pub fn spawn(db: PgPool, cfg: Arc<Config>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            if let Err(e) = run_once(&db, &cfg, Utc::now()).await {
                tracing::warn!(error = %e, "alert dispatch failed");
            }
        }
    });
}

/// One tick. Does nothing while another instance holds the lock.
pub async fn run_once(db: &PgPool, cfg: &Config, now: DateTime<Utc>) -> Result<(), sqlx::Error> {
    let mut conn = db.acquire().await?;
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
        .bind(LOCK_ID)
        .fetch_one(&mut *conn)
        .await?;
    if !locked {
        return Ok(());
    }
    let result = async {
        events(db, cfg).await?;
        periodic(db, cfg, now).await?;
        deliver_due(db, cfg).await
    }
    .await;
    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(LOCK_ID)
        .execute(&mut *conn)
        .await?;
    result
}

#[derive(sqlx::FromRow)]
struct Rule {
    id: i64,
    project_id: i64,
    name: String,
    trigger: String,
    filter: Value,
    threshold: Option<i64>,
    window_minutes: Option<i32>,
    severity: String,
    notify_resolved: bool,
    state: String,
    last_evaluated_at: Option<DateTime<Utc>>,
    slug: String,
    project_name: String,
}

const RULES: &str =
    "SELECT r.id, r.project_id, r.name, r.trigger, r.filter, r.threshold, r.window_minutes,
        r.severity, r.notify_resolved, r.state, r.last_evaluated_at, p.slug, p.name AS project_name
     FROM alert_rules r JOIN projects p ON p.id = r.project_id
     WHERE r.enabled AND p.archived_at IS NULL";

impl Rule {
    /// Rules are validated on save; a filter that still does not parse is skipped, not fatal.
    fn filter(&self) -> Option<Filter> {
        let f = serde_json::from_value(self.filter.clone()).ok();
        if f.is_none() {
            tracing::warn!(rule = self.id, "alert rule filter invalid, rule skipped");
        }
        f
    }
    fn ctx<'a>(&'a self, cfg: &'a Config) -> Ctx<'a> {
        Ctx {
            project: ProjectRef {
                id: self.project_id,
                slug: self.slug.clone(),
                name: self.project_name.clone(),
            },
            rule: RuleRef {
                id: self.id,
                name: self.name.clone(),
            },
            severity: &self.severity,
            public_url: cfg.public_url.as_deref(),
        }
    }
}

fn push_in<T>(q: &mut QueryBuilder<Postgres>, values: impl IntoIterator<Item = T>)
where
    T: for<'q> sqlx::Encode<'q, Postgres> + sqlx::Type<Postgres> + Send + 'static,
{
    q.push("(");
    let mut list = q.separated(", ");
    for v in values {
        list.push_bind(v);
    }
    list.push_unseparated(")");
}

/// Minutes an email integration collects alerts before it sends them as one digest; 0 = off.
const DIGEST: &str = "COALESCE((i.config->>'digest_minutes')::int, 0)";

/// A pending delivery to every enabled target of the rule that is allowed for its project.
/// Targets with a digest get the message added to their open digest instead.
async fn enqueue(
    conn: &mut PgConnection,
    rule_id: i64,
    project_id: i64,
    kind: &str,
    msg: &Message,
) -> Result<(), sqlx::Error> {
    const TARGETS: &str = "FROM alert_rule_targets t JOIN integrations i ON i.id = t.integration_id
         WHERE t.rule_id = $1 AND i.enabled AND (i.project_ids = '{}' OR $2 = ANY(i.project_ids))";
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO alert_deliveries (rule_id, integration_id, kind, message)
         SELECT t.rule_id, i.id, $3, $4 {TARGETS} AND {DIGEST} = 0"
    )))
    .bind(rule_id)
    .bind(project_id)
    .bind(kind)
    .bind(serde_json::to_value(msg).expect("message serialises"))
    .execute(&mut *conn)
    .await?;
    let digests: Vec<(i64, i32)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT i.id, {DIGEST} {TARGETS} AND {DIGEST} > 0"
    )))
    .bind(rule_id)
    .bind(project_id)
    .fetch_all(&mut *conn)
    .await?;
    for (integration, minutes) in digests {
        add_to_digest(conn, integration, minutes, msg).await?;
    }
    Ok(())
}

/// The open digest is the one not yet attempted; only this dispatcher writes it (advisory lock).
/// The first alert opens it and sets when it is sent.
async fn add_to_digest(
    conn: &mut PgConnection,
    integration: i64,
    minutes: i32,
    msg: &Message,
) -> Result<(), sqlx::Error> {
    let open: Option<(i64, Value)> = sqlx::query_as(
        "SELECT id, message FROM alert_deliveries
         WHERE integration_id = $1 AND kind = 'digest' AND status = 'pending' AND attempts = 0
         ORDER BY id DESC LIMIT 1",
    )
    .bind(integration)
    .fetch_optional(&mut *conn)
    .await?;
    let (id, mut digest) = match open {
        Some((id, m)) => (Some(id), serde_json::from_value(m).unwrap_or_default()),
        None => (None, Message::default()),
    };
    super::add_to_digest(&mut digest, msg.clone());
    let digest = serde_json::to_value(&digest).expect("message serialises");
    match id {
        Some(id) => sqlx::query("UPDATE alert_deliveries SET message = $2 WHERE id = $1")
            .bind(id)
            .bind(digest),
        None => sqlx::query(
            "INSERT INTO alert_deliveries (integration_id, kind, message, next_attempt_at)
             VALUES ($1, 'digest', $2, now() + make_interval(mins => $3))",
        )
        .bind(integration)
        .bind(digest)
        .bind(minutes),
    }
    .execute(conn)
    .await?;
    Ok(())
}

// --- Outbox events ------------------------------------------------------------------------

/// id, project_id, kind, issue_id, value
type Event = (i64, i64, String, Option<i64>, Option<String>);

/// Matches events against the rules of their project and deletes them, in one transaction.
async fn events(db: &PgPool, cfg: &Config) -> Result<(), sqlx::Error> {
    let mut tx = db.begin().await?;
    let rows: Vec<Event> = sqlx::query_as(
        "SELECT id, project_id, kind, issue_id, value FROM alert_events ORDER BY id LIMIT $1",
    )
    .bind(EVENTS_PER_TICK)
    .fetch_all(&mut *tx)
    .await?;
    if rows.is_empty() {
        return Ok(());
    }
    // Ownership rules (ADR 0032) act on the same events. Their failure must not hold back alerts.
    let assignable: Vec<(i64, i64)> = rows
        .iter()
        .filter(|r| {
            matches!(
                r.2.as_str(),
                "issue.new" | "issue.regressed" | "issue.escalating"
            )
        })
        .filter_map(|r| Some((r.1, r.3?)))
        .collect();
    if let Err(e) = crate::ownership::assign(db, &assignable).await {
        tracing::warn!(error = %e, "ownership rules failed, issues stay unassigned");
    }
    let mut groups: BTreeMap<(i64, String), (BTreeSet<i64>, BTreeSet<String>)> = BTreeMap::new();
    for (_, project, kind, issue, value) in &rows {
        let g = groups.entry((*project, kind.clone())).or_default();
        g.0.extend(*issue);
        g.1.extend(value.clone());
    }
    for ((project, kind), (issues, hosts)) in groups {
        let rules: Vec<Rule> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{RULES} AND r.project_id = $1 AND r.trigger = $2 ORDER BY r.id"
        )))
        .bind(project)
        .bind(&kind)
        .fetch_all(&mut *tx)
        .await?;
        for rule in rules {
            let Some(filter) = rule.filter() else {
                continue;
            };
            let items = if kind == "host.new" {
                let Some(mut q) = log_skip(rule.id, host_query(project, &hosts, &filter)) else {
                    continue;
                };
                q.build_query_scalar::<String>()
                    .fetch_all(&mut *tx)
                    .await?
                    .into_iter()
                    .map(|blocked_host| Item {
                        blocked_host,
                        ..Item::default()
                    })
                    .collect()
            } else {
                let Some(mut q) = log_skip(rule.id, issue_query(project, &issues, &filter)) else {
                    continue;
                };
                q.build_query_as::<Item>().fetch_all(&mut *tx).await?
            };
            if items.is_empty() {
                continue;
            }
            let msg = super::event_message(&rule.ctx(cfg), &kind, items);
            enqueue(&mut tx, rule.id, project, "event", &msg).await?;
        }
    }
    let mut del = QueryBuilder::<Postgres>::new("DELETE FROM alert_events WHERE id IN ");
    push_in(&mut del, rows.iter().map(|r| r.0));
    del.build().execute(&mut *tx).await?;
    tx.commit().await
}

fn log_skip<T>(rule: i64, r: ApiResult<T>) -> Option<T> {
    r.map_err(|e| {
        tracing::warn!(
            rule,
            error = e.message,
            "alert rule filter rejected, rule skipped"
        )
    })
    .ok()
}

/// Rule filters on issue events use the issue columns, which share the report column names,
/// plus the issue-only fields (`report_type`, `level`).
fn issue_query(
    project: i64,
    ids: &BTreeSet<i64>,
    filter: &Filter,
) -> ApiResult<QueryBuilder<Postgres>> {
    let mut q = QueryBuilder::new(
        "SELECT id AS issue_id, directive, blocked_kind, blocked_host, document_host, report_type,
         title, culprit, level FROM issues WHERE project_id = ",
    );
    q.push_bind(project).push(" AND id IN ");
    push_in(&mut q, ids.iter().copied());
    q.push(" AND ");
    filter.push_issue(&mut q)?;
    q.push(" ORDER BY id");
    Ok(q)
}

fn host_query(
    project: i64,
    hosts: &BTreeSet<String>,
    filter: &Filter,
) -> ApiResult<QueryBuilder<Postgres>> {
    let mut q = QueryBuilder::new(
        "SELECT blocked_host FROM (SELECT value AS blocked_host FROM dim_values
         WHERE field = 'blocked_host' AND project_id = ",
    );
    q.push_bind(project).push(" AND value IN ");
    push_in(&mut q, hosts.iter().cloned());
    q.push(") t WHERE ");
    filter.push(&mut q)?;
    q.push(" ORDER BY blocked_host");
    Ok(q)
}

// --- Threshold and anomaly rules ---------------------------------------------------------

/// New state and whether to send, or None when nothing changes.
fn decide(state: &str, firing: bool, notify_resolved: bool) -> Option<(&'static str, bool)> {
    match (state == "firing", firing) {
        (false, true) => Some(("firing", true)),
        (true, false) => Some(("ok", notify_resolved)),
        _ => None,
    }
}

/// Anomalies are judged per closed hour: once per hour, two minutes after it closed.
fn anomaly_due(last: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    now.minute() >= 2 && last.is_none_or(|l| l < query::floor(now, 3600))
}

async fn periodic(db: &PgPool, cfg: &Config, now: DateTime<Utc>) -> Result<(), sqlx::Error> {
    let rules: Vec<Rule> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{RULES} AND r.trigger IN ('threshold', 'anomaly') ORDER BY r.id"
    )))
    .fetch_all(db)
    .await?;
    for rule in rules {
        let anomaly = rule.trigger == "anomaly";
        if anomaly && !anomaly_due(rule.last_evaluated_at, now) {
            continue;
        }
        let Some(filter) = rule.filter() else {
            continue;
        };
        let checked = if anomaly {
            check_anomaly(db, &rule, filter, now).await
        } else {
            check_threshold(db, &rule, filter, now).await
        };
        let (firing, detail) = match checked {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(rule = rule.id, error = e.message, "alert rule check failed");
                continue;
            }
        };
        let mut tx = db.begin().await?;
        match decide(&rule.state, firing, rule.notify_resolved) {
            Some((state, notify)) => {
                let changed = sqlx::query(
                    "UPDATE alert_rules SET state = $2, state_changed_at = $3, last_evaluated_at = $3
                     WHERE id = $1 AND state = $4",
                )
                .bind(rule.id)
                .bind(state)
                .bind(now)
                .bind(&rule.state)
                .execute(&mut *tx)
                .await?
                .rows_affected();
                if changed == 1 && notify {
                    let msg = super::state_message(
                        &rule.ctx(cfg),
                        &rule.trigger,
                        firing,
                        detail,
                        &rule.filter,
                    );
                    let kind = if firing { "firing" } else { "resolved" };
                    enqueue(&mut tx, rule.id, rule.project_id, kind, &msg).await?;
                }
            }
            // Threshold rules run every tick; only anomaly rules need the time for their schedule.
            None if anomaly => {
                sqlx::query("UPDATE alert_rules SET last_evaluated_at = $2 WHERE id = $1")
                    .bind(rule.id)
                    .bind(now)
                    .execute(&mut *tx)
                    .await?;
            }
            None => {}
        }
        tx.commit().await?;
    }
    Ok(())
}

async fn check_threshold(
    db: &PgPool,
    rule: &Rule,
    filter: Filter,
    now: DateTime<Utc>,
) -> ApiResult<(bool, String)> {
    let window = i64::from(rule.window_minutes.unwrap_or(15));
    let limit = rule.threshold.unwrap_or(i64::MAX);
    let scope = Scope {
        project: rule.project_id,
        from: now - TimeDelta::minutes(window),
        to: now,
        filter,
    };
    let src = query::plan(&scope, &[], now)?;
    let n: i64 = query::base(
        &format!("COALESCE({}, 0)::bigint", src.count()),
        src,
        &scope,
    )?
    .build_query_scalar()
    .fetch_one(db)
    .await?;
    Ok((
        n > limit,
        format!("{n} reports in the last {window} min (threshold: more than {limit})."),
    ))
}

async fn check_anomaly(
    db: &PgPool,
    rule: &Rule,
    filter: Filter,
    now: DateTime<Utc>,
) -> ApiResult<(bool, String)> {
    let hour = query::floor(now, 3600) - TimeDelta::hours(1);
    let scope = Scope {
        project: rule.project_id,
        from: hour,
        to: hour + TimeDelta::hours(1),
        filter,
    };
    Ok(match query::anomalies(db, &scope).await?.first() {
        Some(a) => (
            true,
            format!(
                "{} reports in the hour from {} UTC, usually about {:.0}.",
                a.value,
                a.t.format("%Y-%m-%d %H:%M"),
                a.baseline
            ),
        ),
        None => (false, "The report volume is back to normal.".into()),
    })
}

// --- Sending -----------------------------------------------------------------------------

#[derive(sqlx::FromRow)]
struct Due {
    id: i64,
    integration_id: i64,
    kind: String,
    message: Value,
    attempts: i32,
    integration_kind: String,
    config: Value,
    secret: Option<Vec<u8>>,
    enabled: bool,
}

struct Job {
    id: i64,
    integration_id: i64,
    attempts: i32,
    kind: String,
    config: Value,
    secrets: super::Secrets,
    msg: Message,
}

/// Status after an attempt, and the wait before the next one.
fn next_step(attempts_before: i32, outcome: &Outcome) -> (&'static str, Option<i64>) {
    match outcome {
        Outcome::Sent(_) => ("sent", None),
        Outcome::Failed(..) => ("failed", None),
        Outcome::Retry(..) => match BACKOFF_SECS.get(attempts_before as usize) {
            Some(wait) => ("pending", Some(*wait)),
            None => ("failed", None),
        },
    }
}

async fn deliver_due(db: &PgPool, cfg: &Config) -> Result<(), sqlx::Error> {
    // Due by the database clock: it set next_attempt_at on insert, the app clock may lag it.
    let due: Vec<Due> = sqlx::query_as(
        "SELECT d.id, d.integration_id, d.kind, d.message, d.attempts, i.kind AS integration_kind,
                i.config, i.secret, i.enabled
         FROM alert_deliveries d JOIN integrations i ON i.id = d.integration_id
         WHERE d.status = 'pending' AND d.next_attempt_at <= now() ORDER BY d.id LIMIT $1",
    )
    .bind(SENDS_PER_TICK)
    .fetch_all(db)
    .await?;
    if due.is_empty() {
        return Ok(());
    }
    let hour_ago = Utc::now() - TimeDelta::hours(1);
    let mut sent: HashMap<i64, i64> = sqlx::query_as::<_, (i64, i64)>(
        "SELECT integration_id, count(*) FROM alert_deliveries
         WHERE status = 'sent' AND sent_at > $1 GROUP BY integration_id",
    )
    .bind(hour_ago)
    .fetch_all(db)
    .await?
    .into_iter()
    .collect();
    let mut jobs = vec![];
    let mut capped = BTreeSet::new();
    for d in due {
        if !d.enabled {
            skip(db, d.id, "integration disabled").await?;
            continue;
        }
        // The notice about throttling itself is never throttled.
        if d.kind != "throttled" {
            let n = sent.entry(d.integration_id).or_default();
            if *n >= cfg.max_per_hour {
                skip(db, d.id, "throttled").await?;
                capped.insert(d.integration_id);
                continue;
            }
            *n += 1;
        }
        let secrets = match cfg.open(d.secret.as_deref()) {
            Ok(s) => s,
            Err(e) => {
                finish(
                    db,
                    d.id,
                    d.integration_id,
                    d.attempts,
                    Outcome::Failed(None, e.into()),
                )
                .await?;
                continue;
            }
        };
        let Ok(msg) = serde_json::from_value(d.message) else {
            skip(db, d.id, "message unreadable").await?;
            continue;
        };
        jobs.push(Job {
            id: d.id,
            integration_id: d.integration_id,
            attempts: d.attempts,
            kind: d.integration_kind,
            config: d.config,
            secrets,
            msg,
        });
    }
    for integration in capped {
        sqlx::query(
            "INSERT INTO alert_deliveries (integration_id, kind, message)
             SELECT $1, 'throttled', $2
             WHERE NOT EXISTS (SELECT 1 FROM alert_deliveries
                               WHERE integration_id = $1 AND kind = 'throttled' AND created_at > $3)",
        )
        .bind(integration)
        .bind(
            serde_json::to_value(super::throttled_message(
                cfg.max_per_hour,
                cfg.public_url.as_deref(),
            ))
            .expect("message serialises"),
        )
        .bind(hour_ago)
        .execute(db)
        .await?;
    }
    let results: Vec<(Job, Outcome)> = futures_util::stream::iter(jobs)
        .map(|j| async move {
            let id = format!("msg_{}", j.id);
            let outcome = send::deliver(cfg, &j.kind, &j.config, &j.secrets, &j.msg, &id).await;
            (j, outcome)
        })
        .buffer_unordered(PARALLEL)
        .collect()
        .await;
    for (j, outcome) in results {
        finish(db, j.id, j.integration_id, j.attempts, outcome).await?;
    }
    Ok(())
}

/// Not attempted (disabled, throttled): failed without touching the integration's health.
async fn skip(db: &PgPool, id: i64, reason: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE alert_deliveries SET status = 'failed', error = $2 WHERE id = $1")
        .bind(id)
        .bind(reason)
        .execute(db)
        .await?;
    Ok(())
}

async fn finish(
    db: &PgPool,
    id: i64,
    integration: i64,
    attempts: i32,
    outcome: Outcome,
) -> Result<(), sqlx::Error> {
    let (status, wait) = next_step(attempts, &outcome);
    let now = Utc::now();
    let (http_status, error) = match &outcome {
        Outcome::Sent(s) => (Some(*s), None),
        Outcome::Retry(s, e) | Outcome::Failed(s, e) => (*s, Some(crate::enrich::truncate(e, 500))),
    };
    if status != "pending" || error.is_some() {
        tracing::debug!(
            delivery = id,
            status,
            error = error.as_deref(),
            "alert delivery attempt"
        );
    }
    sqlx::query(
        "UPDATE alert_deliveries SET status = $2, attempts = attempts + 1, http_status = $3, error = $4,
                sent_at = $5, next_attempt_at = COALESCE($6, next_attempt_at)
         WHERE id = $1",
    )
    .bind(id)
    .bind(status)
    .bind(http_status.map(i32::from))
    .bind(&error)
    .bind((status == "sent").then_some(now))
    .bind(wait.map(|w| now + TimeDelta::seconds(w)))
    .execute(db)
    .await?;
    record_health(db, integration, &outcome).await
}

/// Last success or last error of an integration, shown as its health badge.
pub async fn record_health(
    db: &PgPool,
    integration: i64,
    outcome: &Outcome,
) -> Result<(), sqlx::Error> {
    match outcome {
        Outcome::Sent(_) => {
            sqlx::query("UPDATE integrations SET last_success_at = now() WHERE id = $1")
                .bind(integration)
                .execute(db)
                .await?;
        }
        Outcome::Retry(_, e) | Outcome::Failed(_, e) => {
            sqlx::query(
                "UPDATE integrations SET last_error_at = now(), last_error = $2 WHERE id = $1",
            )
            .bind(integration)
            .bind(crate::enrich::truncate(e, 500))
            .execute(db)
            .await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_machine() {
        assert_eq!(decide("ok", true, true), Some(("firing", true)));
        assert_eq!(decide("firing", true, true), None, "still firing: silent");
        assert_eq!(decide("firing", false, true), Some(("ok", true)));
        assert_eq!(decide("firing", false, false), Some(("ok", false)));
        assert_eq!(decide("ok", false, true), None);
    }

    #[test]
    fn backoff_then_failed() {
        let retry = Outcome::Retry(Some(503), "x".into());
        let waits: Vec<_> = (0..6).map(|a| next_step(a, &retry)).collect();
        assert_eq!(waits[0], ("pending", Some(30)));
        assert_eq!(waits[4], ("pending", Some(3600)));
        assert_eq!(waits[5], ("failed", None));
        assert_eq!(next_step(0, &Outcome::Sent(200)), ("sent", None));
        assert_eq!(
            next_step(0, &Outcome::Failed(Some(400), "x".into())),
            ("failed", None)
        );
    }

    #[test]
    fn anomaly_schedule() {
        let t = |s: &str| s.parse::<DateTime<Utc>>().unwrap();
        assert!(
            !anomaly_due(None, t("2026-12-14T10:01:00Z")),
            "too early in the hour"
        );
        assert!(anomaly_due(None, t("2026-12-14T10:02:00Z")));
        assert!(!anomaly_due(
            Some(t("2026-12-14T10:02:10Z")),
            t("2026-12-14T10:30:00Z")
        ));
        assert!(anomaly_due(
            Some(t("2026-12-14T09:02:10Z")),
            t("2026-12-14T10:02:00Z")
        ));
    }

    #[test]
    fn rule_filters_compile_against_issues_and_hosts() {
        let f: Filter =
            serde_json::from_value(serde_json::json!({ "and": [{ "field": "blocked_host", "op": "contains", "value": "evil" }] }))
                .unwrap();
        let sql = issue_query(1, &BTreeSet::from([5, 6]), &f)
            .unwrap()
            .into_sql()
            .as_str()
            .to_owned();
        assert!(sql.contains("id IN ($2, $3)"), "{sql}");
        assert!(sql.contains("blocked_host ILIKE"), "{sql}");
        let sql = host_query(1, &BTreeSet::from(["a".to_owned()]), &f)
            .unwrap()
            .into_sql()
            .as_str()
            .to_owned();
        assert!(sql.contains("value IN ($2)"), "{sql}");
    }
}
