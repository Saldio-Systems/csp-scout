//! Live view: one Valkey subscription per backend process, fanned out to every browser via SSE.
//! Works across several backend instances because every writer publishes to Valkey.

use crate::AppState;
use crate::api::ApiResult;
use crate::auth::Auth;
use crate::ingest::writer::CHANNEL;
use axum::extract::{Query, State};
use axum::response::sse::{Event, KeepAlive, Sse};
use futures_util::{Stream, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast;

pub type Live = broadcast::Sender<Arc<str>>;

/// Subscribes to Valkey and keeps re-subscribing after connection loss.
pub fn spawn_fanout(valkey_url: String) -> Live {
    let (tx, _) = broadcast::channel(512);
    let out = tx.clone();
    tokio::spawn(async move {
        let client = match redis::Client::open(valkey_url) {
            Ok(c) => c,
            Err(e) => return tracing::error!(error = %e, "live feed disabled: invalid VALKEY_URL"),
        };
        loop {
            match client.get_async_pubsub().await {
                Ok(mut pubsub) => {
                    if let Err(e) = pubsub.subscribe(CHANNEL).await {
                        tracing::warn!(error = %e, "live feed subscribe failed");
                    } else {
                        let mut messages = pubsub.on_message();
                        while let Some(m) = messages.next().await {
                            if let Ok(payload) = m.get_payload::<String>() {
                                let _ = out.send(payload.into());
                            }
                        }
                        tracing::warn!("live feed connection lost, reconnecting");
                    }
                }
                Err(e) => tracing::warn!(error = %e, "live feed connect failed, retrying"),
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    tx
}

#[derive(Deserialize)]
pub struct StreamQuery {
    project: i64,
}

/// Turns one writer summary into the events for one project.
fn events_for(project: i64, payload: &str) -> Vec<Event> {
    let Ok(v) = serde_json::from_str::<Value>(payload) else {
        return vec![];
    };
    let mut out = vec![];
    if let Some(n) = v["reports"][project.to_string()].as_u64() {
        out.push(
            Event::default()
                .event("batch")
                .data(json!({ "reports": n, "at": chrono::Utc::now() }).to_string()),
        );
    }
    // Only the count: the page fetches the new logs itself, under its own filter.
    if let Some(n) = v["logs"][project.to_string()].as_u64() {
        out.push(
            Event::default()
                .event("logs")
                .data(json!({ "logs": n }).to_string()),
        );
    }
    for (key, name) in [
        ("new_issues", "issue.new"),
        ("regressed_issues", "issue.regressed"),
    ] {
        for issue in v[key].as_array().into_iter().flatten() {
            if issue["project_id"].as_i64() == Some(project) {
                out.push(Event::default().event(name).data(issue.to_string()));
            }
        }
    }
    out
}

/// `GET /api/stream?project=<id>`: events `batch`, `logs`, `issue.new`, `issue.regressed`, keep-alive every 15 s.
pub async fn stream(
    State(s): State<AppState>,
    _auth: Auth,
    Query(q): Query<StreamQuery>,
) -> ApiResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    let rx = s.live.subscribe();
    let state = (rx, VecDeque::<Event>::new());
    let events = futures_util::stream::unfold(state, move |(mut rx, mut pending)| async move {
        loop {
            if let Some(e) = pending.pop_front() {
                return Some((Ok(e), (rx, pending)));
            }
            match rx.recv().await {
                Ok(payload) => pending.extend(events_for(q.project, &payload)),
                // A slow client skips what it missed; the next batch event resyncs it.
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    Ok(Sse::new(events).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_filtered_by_project() {
        let payload = r#"{"reports":{"1":5,"2":3},"new_issues":[{"id":9,"project_id":2}],"regressed_issues":[{"id":4,"project_id":1}]}"#;
        assert_eq!(events_for(1, payload).len(), 2); // batch + regressed
        assert_eq!(events_for(2, payload).len(), 2); // batch + new
        assert!(events_for(3, payload).is_empty());
        assert!(events_for(1, "garbage").is_empty());
    }

    #[test]
    fn log_counts_become_their_own_event() {
        let payload = r#"{"reports":{},"new_issues":[],"regressed_issues":[],"logs":{"1":7}}"#;
        assert_eq!(events_for(1, payload).len(), 1);
        assert!(events_for(2, payload).is_empty());
    }
}
