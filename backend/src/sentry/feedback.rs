//! User feedback (#20, ADR 0024): `feedback` items (and the deprecated `user_report`) → a small
//! bounded queue → one issue per feedback, written by the error pipeline's `flush`. The widget's
//! screenshot goes to the blob store first, at `attachments/<project>/<event_id>/screenshot`.

use super::event::{self, Ctx, ErrorEvent, hex_id, text};
use super::pipeline::{self, Config, Queue, Raw, Stats};
use crate::blob::Blobs;
use crate::enrich::{clean_or_cut, sha256, truncate};
use crate::ingest::writer;
use object_store::path::Path as BlobPath;
use object_store::{ObjectStoreExt, PutMode, PutPayload};
use redis::aio::ConnectionManager;
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use tokio::sync::mpsc;

/// People type feedback; a few waiting items are plenty, and each may carry a screenshot.
pub const QUEUE: usize = 16;
/// Largest screenshot kept; a bigger one is dropped and the feedback stored without it.
pub const SCREENSHOT_LIMIT: usize = 5 * 1024 * 1024;
const BATCH: usize = 16;
const MAX_MESSAGE: usize = 4096;
const MAX_TITLE: usize = 120;

/// The image type by its magic bytes. The widget sends `application/png`, so the header is not used.
pub fn image_type(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if b.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if b.len() >= 12 && b.starts_with(b"RIFF") && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// Blob key of a feedback's screenshot. Project and event id let the orphan sweep find its row.
pub fn screenshot_key(project_id: i64, event_id: &str) -> String {
    format!("attachments/{project_id}/{event_id}/screenshot")
}

/// A deprecated `user_report` (`event_id`, `name`, `email`, `comments`) in the shape of a
/// feedback event; its `event_id` is the error it belongs to, not its own.
fn from_user_report(r: &Value) -> Value {
    json!({ "type": "feedback", "level": "info", "contexts": { "feedback": {
        "message": r["comments"], "name": r["name"], "contact_email": r["email"],
        "associated_event_id": r["event_id"],
    } } })
}

/// A feedback event with the privacy level applied; None without a message.
pub fn normalize(project_id: i64, raw: &Value, ctx: &Ctx) -> Option<ErrorEvent> {
    let report;
    let raw = if raw["contexts"]["feedback"].is_object() {
        raw
    } else {
        report = from_user_report(raw);
        &report
    };
    let fb = &raw["contexts"]["feedback"];
    let message = text(&fb["message"], MAX_MESSAGE).filter(|m| !m.trim().is_empty())?;
    let url = fb["url"].as_str().map(|u| clean_or_cut(u, ctx.strip_query));
    let replay_id =
        hex_id(&fb["replay_id"]).or_else(|| hex_id(&raw["contexts"]["replay"]["replay_id"]));
    let mut f = Map::new();
    f.insert("message".into(), json!(message));
    for (key, v) in [
        ("url", url.clone()),
        ("source", text(&fb["source"], 32)),
        ("associated_event_id", hex_id(&fb["associated_event_id"])),
        ("replay_id", replay_id.clone()),
    ] {
        if let Some(v) = v {
            f.insert(key.into(), json!(v));
        }
    }
    // strict (ADR 0015): name and e-mail are personal data; the message is free text, as a log body.
    if ctx.identified {
        for (key, max) in [("name", 128), ("contact_email", 256)] {
            if let Some(v) = text(&fb[key], max) {
                f.insert(key.into(), json!(v));
            }
        }
    }
    let mut e = event::normalize(project_id, raw, ctx);
    // `identified` copies the contexts whole; the cleaned copy above replaces this one.
    if let Some(Value::Object(c)) = e.data.get_mut("contexts") {
        c.remove("feedback");
    }
    e.data["feedback"] = Value::Object(f);
    e.report_type = "feedback";
    e.level = "info";
    e.data["level"] = json!("info");
    let first = message
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or_default();
    e.title = truncate(first.trim(), MAX_TITLE);
    e.culprit = url.unwrap_or_default();
    // One issue per feedback (ADR 0024).
    e.hash = sha256(format!("feedback\0{}", e.event_id).as_bytes());
    e.replay_id = replay_id;
    Some(e)
}

/// Starts the processing task. It ends once every `Queue` clone is gone, after writing the rest.
pub fn spawn(
    db: PgPool,
    valkey: ConnectionManager,
    blobs: Blobs,
    cfg: Config,
) -> (Queue, tokio::task::JoinHandle<()>) {
    let (queue, rx) = Queue::bounded(QUEUE);
    let task = tokio::spawn(run(
        rx,
        db,
        valkey,
        blobs,
        Arc::new(cfg),
        queue.stats.clone(),
    ));
    (queue, task)
}

async fn run(
    mut rx: mpsc::Receiver<Raw>,
    db: PgPool,
    valkey: ConnectionManager,
    blobs: Blobs,
    cfg: Arc<Config>,
    stats: Arc<Stats>,
) {
    let mut buf = Vec::with_capacity(BATCH);
    loop {
        let open = writer::collect(&mut rx, &mut buf, BATCH).await;
        if !buf.is_empty() {
            let raws = std::mem::take(&mut buf);
            let n = raws.len();
            let cfg = cfg.clone();
            let parsed = tokio::task::spawn_blocking(move || process(raws, &cfg))
                .await
                .unwrap_or_default();
            stats.dropped.fetch_add((n - parsed.len()) as u64, Relaxed);
            let mut events = Vec::with_capacity(parsed.len());
            for (mut e, shot) in parsed {
                // ADR 0012: the blob first, then the row that points to it.
                if let Some((bytes, content_type)) = shot {
                    let size = bytes.len();
                    let key = BlobPath::from(screenshot_key(e.project_id, &e.event_id));
                    // The event_id comes from the client and the DSN key is public: the first
                    // screenshot of an event stays, a resend cannot replace it.
                    let put = blobs.put_opts(&key, PutPayload::from(bytes), PutMode::Create.into());
                    match put.await {
                        Ok(_) => {
                            e.data["feedback"]["screenshot"] =
                                json!({ "content_type": content_type, "size": size });
                        }
                        Err(object_store::Error::AlreadyExists { .. }) => {
                            tracing::warn!(event_id = %e.event_id, "feedback screenshot exists, kept");
                        }
                        Err(err) => tracing::warn!(error = %err, "feedback screenshot not stored"),
                    }
                }
                events.push(e);
            }
            pipeline::write(&db, &valkey, &events, &stats).await;
        }
        if !open {
            return;
        }
    }
}

type Parsed = (ErrorEvent, Option<(Vec<u8>, &'static str)>);

/// Feedback events with their screenshot; items without a message are dropped.
fn process(raws: Vec<Raw>, cfg: &Config) -> Vec<Parsed> {
    raws.into_iter()
        .filter_map(|r| {
            let v: Value = serde_json::from_slice(&r.payload).ok()?;
            let ctx = Ctx {
                identified: r.identified,
                strip_query: cfg.strip_query,
                user_secret: &cfg.user_secret,
                received_at: r.received_at,
            };
            let e = normalize(r.project_id, &v, &ctx)?;
            let shot = r
                .attachment
                .filter(|b| b.len() <= SCREENSHOT_LIMIT)
                .and_then(|b| image_type(&b).map(|t| (b, t)));
            Some((e, shot))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::DateTime;

    fn ctx(identified: bool) -> Ctx<'static> {
        Ctx {
            identified,
            strip_query: true,
            user_secret: b"user-secret",
            received_at: DateTime::parse_from_rfc3339("2026-12-15T13:00:00Z")
                .unwrap()
                .to_utc(),
        }
    }

    fn widget() -> (Value, Vec<u8>) {
        let raw = std::fs::read("tests/fixtures/sentry-browser-feedback.envelope").unwrap();
        let env = super::super::envelope::parse(&raw).unwrap();
        let types: Vec<&str> = env.items.iter().map(|i| i.ty.as_str()).collect();
        assert_eq!(types, ["feedback", "attachment"]);
        (
            serde_json::from_slice(env.items[0].payload).unwrap(),
            env.items[1].payload.to_vec(),
        )
    }

    #[test]
    fn widget_feedback_strict() {
        let (v, png) = widget();
        let e = normalize(3, &v, &ctx(false)).unwrap();
        assert_eq!((e.report_type, e.level), ("feedback", "info"));
        assert_eq!(e.title, "The pay button does nothing.");
        assert_eq!(e.culprit, "https://shop.example.com/checkout");
        assert_eq!(e.event_id, "455d5f9bfee54d09b7530259910c7f5e");
        let f = &e.data["feedback"];
        assert_eq!(f["message"], "The pay button does nothing.\nI tried twice.");
        assert_eq!(f["associated_event_id"], "233654131f9c4b04a71da67920d3b2db");
        assert_eq!(f["source"], "widget");
        let stored = e.data.to_string();
        for secret in ["Anna", "anna@example.com", "s3cret", "u-3"] {
            assert!(!stored.contains(secret), "{secret} in {stored}");
        }
        assert_eq!(image_type(&png), Some("image/png"));
        // One issue per feedback, never grouped with another.
        let mut other = v.clone();
        other["event_id"] = json!("00000000000000000000000000000001");
        assert_ne!(normalize(3, &other, &ctx(false)).unwrap().hash, e.hash);
    }

    #[test]
    fn widget_feedback_identified_keeps_name_and_email_but_not_the_query() {
        let (v, _) = widget();
        let e = normalize(3, &v, &ctx(true)).unwrap();
        let f = &e.data["feedback"];
        assert_eq!(
            (&f["name"], &f["contact_email"]),
            (&json!("Anna"), &json!("anna@example.com"))
        );
        assert!(!e.data.to_string().contains("s3cret"));
        assert!(
            e.data["contexts"].get("feedback").is_none(),
            "only the cleaned copy"
        );
    }

    #[test]
    fn user_report_and_bad_input() {
        let r = json!({"event_id": "233654131f9c4b04a71da67920d3b2db", "name": "Anna",
                       "email": "anna@example.com", "comments": "It broke"});
        let e = normalize(3, &r, &ctx(false)).unwrap();
        assert_eq!(e.title, "It broke");
        assert_eq!(
            e.data["feedback"]["associated_event_id"],
            "233654131f9c4b04a71da67920d3b2db"
        );
        assert_ne!(
            e.event_id, "233654131f9c4b04a71da67920d3b2db",
            "its own id, not the error's"
        );
        assert!(!e.data.to_string().contains("Anna"));
        assert!(normalize(3, &json!({"comments": "  "}), &ctx(false)).is_none());
        assert!(normalize(3, &json!({"contexts": {"feedback": {}}}), &ctx(false)).is_none());
        assert_eq!(image_type(b"\xff\xd8\xff\xe0"), Some("image/jpeg"));
        assert_eq!(image_type(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(image_type(b"<svg onload=alert(1)>"), None);
        assert_eq!(image_type(b"GIF89a"), None);
    }
}
