//! Distinct visitors and issues as HyperLogLog sketches in Valkey (PFADD/PFCOUNT, ~0.8 % error).
//! Exact `count(DISTINCT …)` over raw reports read millions of rows per dashboard call and
//! starved the ingest writer under load. Valkey merges what every instance adds.

use crate::ingest::Violation;
use chrono::{DateTime, Utc};
use redis::aio::ConnectionManager;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// (bucket seconds, how long the key lives). Reads take the finest level that still exists
/// and needs at most MAX_KEYS keys.
const LEVELS: [(i64, i64); 3] = [
    (60, 2 * 86_400),
    (3_600, 31 * 86_400),
    (86_400, 401 * 86_400),
];
const MAX_KEYS: i64 = 400;
const ISSUE_TTL: i64 = 401 * 86_400;
const TIMEOUT: Duration = Duration::from_secs(1);

fn key(project: i64, what: &str, step: i64, bucket: i64) -> String {
    format!("hll:{project}:{what}:{step}:{bucket}")
}

fn issue_key(issue: i64) -> String {
    format!("hll:issue:{issue}:r")
}

/// Keys covering [from, to) at the finest level that is still kept and needs at most MAX_KEYS keys.
fn range_keys(project: i64, what: &str, from: i64, to: i64, now: i64) -> Vec<String> {
    let (step, _) = LEVELS
        .into_iter()
        .find(|(step, ttl)| {
            let start = from - from.rem_euclid(*step);
            (to - start) / step < MAX_KEYS && start >= now - ttl
        })
        .unwrap_or(LEVELS[2]);
    let mut b = from - from.rem_euclid(step);
    let mut out = vec![];
    while b < to {
        out.push(key(project, what, step, b));
        b += step;
    }
    out
}

/// After a stored batch: visitors and issues per project bucket, visitors per issue.
/// Best effort like the live publish: the rows are stored, only the estimates miss this batch.
pub async fn record(
    valkey: &ConnectionManager,
    batch: &[Violation],
    issue_ids: &HashMap<(i64, Vec<u8>), i64>,
) {
    let mut sets: HashMap<(String, i64), HashSet<Vec<u8>>> = HashMap::new();
    for v in batch {
        let t = v.received_at.timestamp();
        let issue = issue_ids.get(&(v.project_id, v.fingerprint.clone()));
        for (step, ttl) in LEVELS {
            let b = t - t.rem_euclid(step);
            sets.entry((key(v.project_id, "r", step, b), ttl))
                .or_default()
                .insert(v.reporter.clone());
            if let Some(id) = issue {
                sets.entry((key(v.project_id, "i", step, b), ttl))
                    .or_default()
                    .insert(id.to_string().into_bytes());
            }
        }
        if let Some(id) = issue {
            sets.entry((issue_key(*id), ISSUE_TTL))
                .or_default()
                .insert(v.reporter.clone());
        }
    }
    let mut pipe = redis::pipe();
    for ((k, ttl), members) in sets {
        let members: Vec<Vec<u8>> = members.into_iter().collect();
        pipe.cmd("PFADD").arg(&k).arg(members).ignore();
        pipe.expire(&k, ttl).ignore();
    }
    let mut conn = valkey.clone();
    let res = tokio::time::timeout(TIMEOUT, pipe.query_async::<()>(&mut conn)).await;
    if !matches!(res, Ok(Ok(()))) {
        tracing::warn!("visitor/issue estimate update to valkey failed");
    }
}

/// Distinct (visitors, issues) of a project in [from, to). None when Valkey does not answer:
/// the caller then counts on the raw reports.
pub async fn count(
    valkey: &ConnectionManager,
    project: i64,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Option<(i64, i64)> {
    let (f, t, now) = (from.timestamp(), to.timestamp(), Utc::now().timestamp());
    let mut pipe = redis::pipe();
    pipe.cmd("PFCOUNT").arg(range_keys(project, "r", f, t, now));
    pipe.cmd("PFCOUNT").arg(range_keys(project, "i", f, t, now));
    let mut conn = valkey.clone();
    match tokio::time::timeout(TIMEOUT, pipe.query_async::<(i64, i64)>(&mut conn)).await {
        Ok(Ok(v)) => Some(v),
        _ => {
            tracing::warn!("visitor/issue estimate read from valkey failed, counting raw reports");
            None
        }
    }
}

/// Distinct visitors per issue, all time. None when Valkey does not answer.
pub async fn issue_reporters(valkey: &ConnectionManager, ids: &[i64]) -> Option<HashMap<i64, i64>> {
    let mut pipe = redis::pipe();
    for id in ids {
        pipe.cmd("PFCOUNT").arg(issue_key(*id));
    }
    let mut conn = valkey.clone();
    match tokio::time::timeout(TIMEOUT, pipe.query_async::<Vec<i64>>(&mut conn)).await {
        Ok(Ok(n)) => Some(ids.iter().copied().zip(n).collect()),
        _ => {
            tracing::warn!("issue visitor estimate read from valkey failed, counting raw reports");
            None
        }
    }
}

/// Adds members to the sketch `what` of a project at time `t`, at every level. Best effort, as
/// `record`: the rows are stored, only the estimates miss this batch.
pub async fn add(
    valkey: &ConnectionManager,
    items: impl IntoIterator<Item = (i64, String, i64, Vec<u8>)>,
) {
    let mut sets: HashMap<(String, i64), HashSet<Vec<u8>>> = HashMap::new();
    for (project, what, t, member) in items {
        for (step, ttl) in LEVELS {
            let k = key(project, &what, step, t - t.rem_euclid(step));
            sets.entry((k, ttl)).or_default().insert(member.clone());
        }
    }
    if sets.is_empty() {
        return;
    }
    let mut pipe = redis::pipe();
    for ((k, ttl), members) in sets {
        let members: Vec<Vec<u8>> = members.into_iter().collect();
        pipe.cmd("PFADD").arg(&k).arg(members).ignore();
        pipe.expire(&k, ttl).ignore();
    }
    let mut conn = valkey.clone();
    let res = tokio::time::timeout(TIMEOUT, pipe.query_async::<()>(&mut conn)).await;
    if !matches!(res, Ok(Ok(()))) {
        tracing::warn!("estimate update to valkey failed");
    }
}

/// For each group of sketch names: the distinct members of their union in [from, to).
/// None when Valkey does not answer.
pub async fn count_groups(
    valkey: &ConnectionManager,
    project: i64,
    groups: &[Vec<String>],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Option<Vec<i64>> {
    let (f, t, now) = (from.timestamp(), to.timestamp(), Utc::now().timestamp());
    let mut pipe = redis::pipe();
    for whats in groups {
        let keys: Vec<String> = whats
            .iter()
            .flat_map(|w| range_keys(project, w, f, t, now))
            .collect();
        // PFCOUNT needs a key; a missing one counts as empty.
        let keys = if keys.is_empty() {
            vec![key(project, "none", 0, 0)]
        } else {
            keys
        };
        pipe.cmd("PFCOUNT").arg(keys);
    }
    let mut conn = valkey.clone();
    match tokio::time::timeout(TIMEOUT, pipe.query_async::<Vec<i64>>(&mut conn)).await {
        Ok(Ok(v)) => Some(v),
        _ => {
            tracing::warn!("estimate read from valkey failed");
            None
        }
    }
}

/// After a merge: the target's visitor sketch takes in the merged issues' sketches. Best effort.
pub async fn merge_issues(valkey: &ConnectionManager, target: i64, sources: &[i64]) {
    let to = issue_key(target);
    let mut pipe = redis::pipe();
    pipe.cmd("PFMERGE")
        .arg(&to)
        .arg(sources.iter().map(|s| issue_key(*s)).collect::<Vec<_>>());
    pipe.expire(&to, ISSUE_TTL).ignore();
    for s in sources {
        pipe.del(issue_key(*s)).ignore();
    }
    let mut conn = valkey.clone();
    if !matches!(
        tokio::time::timeout(TIMEOUT, pipe.query_async::<()>(&mut conn)).await,
        Ok(Ok(()))
    ) {
        tracing::warn!("merging issue visitor estimates in valkey failed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finest_level_that_exists_and_fits() {
        let now = 1_000_000_040; // 20 s into a minute
        assert_eq!(now % 60, 20);
        // Last hour: minute keys, the open minute included.
        let k = range_keys(7, "r", now - 3_600, now, now);
        assert_eq!(k.len(), 61);
        assert!(k[0].starts_with("hll:7:r:60:"));
        // Two days: too many minute keys, hours instead.
        let k = range_keys(7, "r", now - 2 * 86_400, now, now);
        assert!(k[0].starts_with("hll:7:r:3600:") && k.len() <= 49);
        // A short range a week ago: minute keys are gone, hour keys are not.
        let k = range_keys(7, "i", now - 7 * 86_400, now - 7 * 86_400 + 600, now);
        assert!(k[0].starts_with("hll:7:i:3600:"));
        // 400 days: day keys.
        let k = range_keys(7, "r", now - 400 * 86_400, now, now);
        assert!(k[0].starts_with("hll:7:r:86400:") && k.len() <= 402);
    }
}
