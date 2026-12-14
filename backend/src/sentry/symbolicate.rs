//! Source-map symbolication of JavaScript frames by debug ID (`docs/sentry/README.md`):
//! frame `abs_path` → `debug_meta.images[].code_file` → debug ID → uploaded source map
//! (`upload`) → original file, line, column, context lines and function name.
//! Runs on the raw event before `event::normalize`, so grouping sees the original frames.

use crate::blob::Blobs;
use chrono::{TimeDelta, Utc};
use object_store::ObjectStoreExt;
use object_store::path::Path as BlobPath;
use serde_json::{Value, json};
use sourcemap::{SourceMap, SourceView};
use sqlx::{PgPool, Postgres, QueryBuilder};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

/// (project, debug ID)
pub type Key = (i64, String);

/// Parsed maps are several times their file size: this bounds the files kept in memory, and
/// the files loaded per batch (a larger map is never loaded and its frames stay minified).
// shortcut: the whole cache is dropped when it is full; an LRU when hit rates say so.
const CACHE_BYTES: usize = 48 * 1024 * 1024;
/// Debug IDs looked up in the database per batch; the rest stay minified this time.
const MAX_LOADS: usize = 50;
const CONTEXT: u32 = 5;
/// `artifacts.last_used_at` is written at most once a day per file (retention: 90 days).
const TOUCH_SECS: i64 = 86_400;

pub struct Map {
    map: SourceMap,
    /// The minified file, for the original function names.
    minified: Option<SourceView>,
    size: usize,
    touched: AtomicI64,
}

#[derive(Default)]
struct Cache {
    maps: HashMap<Key, Arc<Map>>,
    bytes: usize,
}

pub struct Symbolicator {
    db: PgPool,
    blobs: Blobs,
    cache: Mutex<Cache>,
}

impl Symbolicator {
    pub fn new(db: PgPool, blobs: Blobs) -> Self {
        Symbolicator {
            db,
            blobs,
            cache: Mutex::default(),
        }
    }

    /// The maps for these keys that exist. Without an upload (or when loading fails) the
    /// frames simply stay minified.
    // shortcut: unknown debug IDs are not cached, so each batch asks the database again (one query).
    pub async fn load(&self, wanted: HashSet<Key>) -> HashMap<Key, Arc<Map>> {
        let now = Utc::now().timestamp();
        let mut found = HashMap::new();
        let mut missing = vec![];
        let mut touch = vec![];
        {
            let cache = self.cache.lock().unwrap();
            for k in wanted {
                match cache.maps.get(&k) {
                    Some(m) => {
                        if now - m.touched.load(Relaxed) > TOUCH_SECS {
                            m.touched.store(now, Relaxed);
                            touch.push(k.clone());
                        }
                        found.insert(k, m.clone());
                    }
                    None => missing.push(k),
                }
            }
        }
        missing.truncate(MAX_LOADS);
        if !missing.is_empty() {
            match self.fetch(&missing).await {
                Ok(loaded) => {
                    let mut cache = self.cache.lock().unwrap();
                    for (k, m) in loaded {
                        if cache.bytes + m.size > CACHE_BYTES {
                            *cache = Cache::default();
                        }
                        cache.bytes += m.size;
                        cache.maps.insert(k.clone(), m.clone());
                        touch.push(k.clone());
                        found.insert(k, m);
                    }
                }
                Err(e) => tracing::warn!(error = %e, "source maps not loaded"),
            }
        }
        if let Err(e) = self.touch(&touch).await {
            tracing::warn!(error = %e, "artifact last use not recorded");
        }
        found
    }

    async fn fetch(
        &self,
        keys: &[Key],
    ) -> Result<Vec<(Key, Arc<Map>)>, Box<dyn std::error::Error>> {
        let mut q = QueryBuilder::<Postgres>::new(
            "SELECT project_id, debug_id, kind, blob_key, size FROM artifacts WHERE ",
        );
        where_keys(&mut q, keys);
        let rows: Vec<(i64, String, String, String, i64)> =
            q.build_query_as().fetch_all(&self.db).await?;
        let mut files: HashMap<Key, (Option<String>, Option<String>, usize)> = HashMap::new();
        for (project, id, kind, blob, size) in rows {
            let e = files.entry((project, id)).or_default();
            e.2 += usize::try_from(size).unwrap_or(usize::MAX);
            match kind.as_str() {
                "source_map" => e.0 = Some(blob),
                _ => e.1 = Some(blob),
            }
        }
        // Sizes come from the rows, so nothing over the budget is downloaded at all.
        let sizes = files.iter().map(|(k, f)| (k.clone(), f.2)).collect();
        let mut out = vec![];
        for key in within_budget(sizes, CACHE_BYTES) {
            let Some((Some(map), minified, _)) = files.remove(&key) else {
                continue;
            };
            let map = self.blobs.get(&BlobPath::from(map)).await?.bytes().await?;
            let minified = match minified {
                Some(m) => Some(self.blobs.get(&BlobPath::from(m)).await?.bytes().await?),
                None => None,
            };
            let parsed =
                tokio::task::spawn_blocking(move || parse(&map, minified.as_deref())).await?;
            match parsed {
                Some(m) => out.push((key, Arc::new(m))),
                None => tracing::warn!(debug_id = %key.1, "uploaded source map does not parse"),
            }
        }
        Ok(out)
    }

    async fn touch(&self, keys: &[Key]) -> Result<(), sqlx::Error> {
        if keys.is_empty() {
            return Ok(());
        }
        let now = Utc::now();
        let mut q = QueryBuilder::<Postgres>::new("UPDATE artifacts SET last_used_at = ");
        q.push_bind(now);
        q.push(" WHERE last_used_at < ");
        q.push_bind(now - TimeDelta::seconds(TOUCH_SECS));
        q.push(" AND (");
        where_keys(&mut q, keys);
        q.push(")");
        q.build().execute(&self.db).await?;
        Ok(())
    }
}

/// Keys to load, in order, as long as their files fit into `budget` bytes together.
fn within_budget(sizes: Vec<(Key, usize)>, budget: usize) -> Vec<Key> {
    let mut used = 0usize;
    let mut keep = vec![];
    for (k, size) in sizes {
        match used.checked_add(size).filter(|u| *u <= budget) {
            Some(u) => {
                used = u;
                keep.push(k);
            }
            None => tracing::debug!(debug_id = %k.1, size, "source map over the load budget"),
        }
    }
    keep
}

fn where_keys(q: &mut QueryBuilder<Postgres>, keys: &[Key]) {
    for (i, (project, id)) in keys.iter().enumerate() {
        q.push(if i == 0 {
            "(project_id = "
        } else {
            " OR (project_id = "
        });
        q.push_bind(*project);
        q.push(" AND debug_id = ");
        q.push_bind(id.clone());
        q.push(")");
    }
}

// shortcut: regular source maps only; index maps (sections) are rare in bundler output.
pub fn parse(map: &[u8], minified: Option<&[u8]>) -> Option<Map> {
    let parsed = SourceMap::from_slice(map).ok()?;
    let minified = minified
        .and_then(|m| String::from_utf8(m.to_vec()).ok())
        .map(SourceView::from_string);
    Some(Map {
        map: parsed,
        size: map.len() + minified.as_ref().map_or(0, |v| v.source().len()),
        minified,
        touched: AtomicI64::new(Utc::now().timestamp()),
    })
}

fn exceptions(event: &Value) -> &[Value] {
    match &event["exception"] {
        Value::Array(v) => v,
        e => e["values"].as_array().map_or(&[], |v| v),
    }
}

fn exceptions_mut(event: &mut Value) -> Option<&mut Vec<Value>> {
    let e = event.get_mut("exception")?;
    if e.is_array() {
        return e.as_array_mut();
    }
    e.get_mut("values")?.as_array_mut()
}

/// `code_file` → debug ID for the bundles that registered one.
fn images(event: &Value) -> HashMap<&str, String> {
    event["debug_meta"]["images"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|i| i["type"] == "sourcemap")
        .filter_map(|i| {
            let id = super::upload::debug_id(i["debug_id"].as_str()?)?;
            Some((i["code_file"].as_str()?, id))
        })
        .collect()
}

/// The script a frame ran in; browser SDKs send only `filename`, the URL `code_file` names.
fn script(f: &Value) -> Option<&str> {
    f["abs_path"].as_str().or_else(|| f["filename"].as_str())
}

/// The (project, debug ID) pairs this event's frames need.
pub fn wanted(project: i64, event: &Value, into: &mut HashSet<Key>) {
    let images = images(event);
    if images.is_empty() {
        return;
    }
    for e in exceptions(event) {
        for f in e["stacktrace"]["frames"].as_array().into_iter().flatten() {
            if let Some(id) = script(f).and_then(|p| images.get(p)) {
                into.insert((project, id.clone()));
            }
        }
    }
}

/// Rewrites every frame whose bundle has a map to its original location.
pub fn apply(project: i64, event: &mut Value, maps: &HashMap<Key, Arc<Map>>) {
    let images: HashMap<String, String> = images(event)
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
    if images.is_empty() || maps.is_empty() {
        return;
    }
    let Some(exceptions) = exceptions_mut(event) else {
        return;
    };
    for e in exceptions {
        let frames = e
            .get_mut("stacktrace")
            .and_then(|s| s.get_mut("frames"))
            .and_then(Value::as_array_mut);
        for f in frames.into_iter().flatten() {
            let map = script(f)
                .and_then(|p| images.get(p))
                .and_then(|id| maps.get(&(project, id.clone())));
            if let Some(map) = map {
                frame(f, map);
            }
        }
    }
}

fn frame(f: &mut Value, m: &Map) {
    let (Some(line), Some(col)) = (f["lineno"].as_u64(), f["colno"].as_u64()) else {
        return;
    };
    let (Ok(line), Ok(col)) = (u32::try_from(line), u32::try_from(col)) else {
        return;
    };
    if line == 0 || col == 0 {
        return;
    }
    let (line, col) = (line - 1, col - 1);
    let Some(token) = m.map.lookup_token(line, col) else {
        return;
    };
    let Some(source) = token.get_source() else {
        return;
    };
    // `a.b` → `b`: the resolver wants a plain identifier.
    let function = f["function"]
        .as_str()
        .and_then(|n| n.rsplit('.').next())
        .zip(m.minified.as_ref())
        .and_then(|(n, sv)| m.map.get_original_function_name(line, col, n, sv))
        .map(str::to_owned);
    let mut file = source;
    while let Some(rest) = file.strip_prefix("../").or_else(|| file.strip_prefix("./")) {
        file = rest;
    }
    let src_line = token.get_src_line();
    let context = m.map.get_source_view(token.get_src_id()).map(|sv| {
        let lines = |from: u32, to: u32| -> Vec<Value> {
            (from..to)
                .filter_map(|i| sv.get_line(i))
                .map(|l| json!(l))
                .collect()
        };
        (
            sv.get_line(src_line).map(str::to_owned),
            lines(src_line.saturating_sub(CONTEXT), src_line),
            lines(src_line + 1, src_line + 1 + CONTEXT),
        )
    });
    let o = f.as_object_mut().expect("frames are objects");
    o.insert("abs_path".into(), json!(source));
    o.insert("filename".into(), json!(file));
    o.insert("lineno".into(), json!(src_line + 1));
    o.insert("colno".into(), json!(token.get_src_col() + 1));
    if let Some(function) = function {
        o.insert("function".into(), json!(function));
    }
    if let Some((Some(line), pre, post)) = context {
        o.insert("context_line".into(), json!(line));
        o.insert("pre_context".into(), json!(pre));
        o.insert("post_context".into(), json!(post));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "69559198-bd64-4803-82fb-c3e3a3767e03";

    /// The event of `scripts/sentry-demo` as the browser sent it, and the app bundle's files.
    pub fn demo_event() -> Value {
        let env = crate::sentry::envelope::parse(include_bytes!(
            "../../tests/fixtures/sentry-demo/event.envelope"
        ))
        .unwrap();
        serde_json::from_slice(env.items[0].payload).unwrap()
    }

    fn demo_map() -> Map {
        parse(
            include_bytes!("../../tests/fixtures/sentry-demo/index-762NNmpL.js.map"),
            Some(include_bytes!(
                "../../tests/fixtures/sentry-demo/index-762NNmpL.js"
            )),
        )
        .unwrap()
    }

    #[test]
    fn browser_frames_get_their_original_location() {
        let mut event = demo_event();
        let mut needed = HashSet::new();
        wanted(1, &event, &mut needed);
        // Both bundles registered a debug ID; only the app's map is uploaded here.
        assert!(needed.contains(&(1, ID.to_owned())));
        assert_eq!(needed.len(), 2);
        let maps = HashMap::from([((1, ID.to_owned()), Arc::new(demo_map()))]);
        apply(1, &mut event, &maps);
        let frames = &event["exception"]["values"][0]["stacktrace"]["frames"];
        let callee = &frames[3];
        assert_eq!(callee["filename"], "src/cart.js");
        assert_eq!(callee["function"], "totalPrice");
        assert_eq!(callee["lineno"], 7);
        assert!(
            callee["context_line"]
                .as_str()
                .unwrap()
                .contains("throw new TypeError")
        );
        assert_eq!(callee["pre_context"].as_array().unwrap().len(), 5);
        assert_eq!(frames[2]["function"], "checkout");
        assert_eq!(frames[2]["lineno"], 2);
        // No map for the SDK bundle: that frame stays as sent.
        assert_eq!(frames[0]["function"], "HTMLButtonElement.r");
        assert!(frames[0]["filename"].as_str().unwrap().contains("vendor-"));
    }

    #[test]
    fn loads_stop_at_the_byte_budget() {
        let k = |id: &str| (1, id.to_owned());
        let sizes = vec![(k("a"), 30), (k("huge"), 101), (k("b"), 75), (k("c"), 10)];
        // `huge` alone is over the budget, `b` no longer fits after `a`; `c` still does.
        assert_eq!(within_budget(sizes, 100), [k("a"), k("c")]);
    }

    #[test]
    fn other_projects_maps_are_not_used() {
        let mut event = demo_event();
        let before = event.clone();
        let maps = HashMap::from([((2, ID.to_owned()), Arc::new(demo_map()))]);
        apply(1, &mut event, &maps);
        assert_eq!(event, before);
    }
}
