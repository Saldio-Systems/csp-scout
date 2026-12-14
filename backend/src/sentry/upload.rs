//! Source-map uploads as sentry-cli and the bundler plugins send them (ADR 0014,
//! `docs/sentry/README.md`): chunk-upload options → chunks → artifact bundle assemble.
//! Only bundles with debug IDs are kept: one blob per file under
//! `artifacts/<project>/<debug_id>/<kind>` (ADR 0012), found again by the event's debug ID.
//! The `{org}` in the path is accepted and ignored: there is one implicit organization.

use crate::AppState;
use crate::api::tokens::{UploadToken, detail};
use axum::Json;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Multipart, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use flate2::read::GzDecoder;
use object_store::path::Path as BlobPath;
use object_store::{ObjectStoreExt, PutPayload};
use serde::Deserialize;
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use std::io::Read;

const CHUNK_SIZE: usize = 8 * 1024 * 1024;
const CHUNKS_PER_REQUEST: usize = 4;
const MAX_REQUEST: usize = CHUNKS_PER_REQUEST * CHUNK_SIZE;
/// A bundle is put together in memory: this bounds it (and each file in it).
const MAX_BUNDLE: usize = 64 * 1024 * 1024;
/// How long a finished assemble answers `ok` without its chunks (the CLI polls once more).
const ASSEMBLED_TTL: u64 = 3600;

pub fn routes() -> axum::Router<AppState> {
    axum::Router::new()
        .route(
            "/api/0/organizations/{org}/chunk-upload/",
            get(options)
                .post(chunks)
                .layer(DefaultBodyLimit::max(MAX_REQUEST + 1024 * 1024)),
        )
        .route(
            "/api/0/organizations/{org}/artifactbundle/assemble/",
            post(assemble),
        )
}

/// Field names and required fields as sentry-cli (v2 and v4) parse them.
async fn options(_token: UploadToken) -> Json<Value> {
    Json(json!({
        "url": "/api/0/organizations/default/chunk-upload/",
        "chunkSize": CHUNK_SIZE,
        "chunksPerRequest": CHUNKS_PER_REQUEST,
        "maxRequestSize": MAX_REQUEST,
        "maxFileSize": MAX_BUNDLE,
        "maxWait": 60,
        "hashAlgorithm": "sha1",
        "concurrency": 2,
        "compression": ["gzip"],
        "accept": ["artifact_bundles"],
    }))
}

fn sha1_hex(data: &[u8]) -> String {
    crate::ingest::hex(&Sha1::digest(data))
}

fn is_sha1(s: &str) -> bool {
    s.len() == 40
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// Chunks are kept per token, so one token cannot assemble another token's uploads.
fn chunk_key(token: i64, sha1: &str) -> BlobPath {
    BlobPath::from(format!("chunks/{token}/{sha1}"))
}

fn artifact_key(project: i64, debug_id: &str, kind: &str) -> String {
    format!("artifacts/{project}/{debug_id}/{kind}")
}

fn blob_failed(e: object_store::Error) -> Response {
    tracing::error!(error = %e, "blob store failed");
    detail(StatusCode::SERVICE_UNAVAILABLE, "blob store unavailable")
}

/// Multipart parts `file` or `file_gzip`, each named by the SHA-1 of its (uncompressed) content.
async fn chunks(
    State(s): State<AppState>,
    token: UploadToken,
    mut form: Multipart,
) -> Result<StatusCode, Response> {
    let bad = |why: &str| detail(StatusCode::BAD_REQUEST, why);
    while let Some(field) = form
        .next_field()
        .await
        .map_err(|_| bad("invalid multipart body"))?
    {
        let gzip = match field.name() {
            Some("file") => false,
            Some("file_gzip") => true,
            _ => continue,
        };
        let sha1 = field.file_name().unwrap_or_default().to_ascii_lowercase();
        if !is_sha1(&sha1) {
            return Err(bad("chunk file name is not a SHA-1"));
        }
        let body = field
            .bytes()
            .await
            .map_err(|_| bad("invalid multipart body"))?;
        let data = if gzip {
            let mut out = Vec::new();
            GzDecoder::new(&body[..])
                .take(CHUNK_SIZE as u64 + 1)
                .read_to_end(&mut out)
                .map_err(|_| bad("invalid gzip chunk"))?;
            Bytes::from(out)
        } else {
            body
        };
        if data.len() > CHUNK_SIZE {
            return Err(bad("chunk too large"));
        }
        if sha1_hex(&data) != sha1 {
            return Err(bad("chunk checksum mismatch"));
        }
        s.blobs
            .put(&chunk_key(token.id, &sha1), PutPayload::from(data))
            .await
            .map_err(blob_failed)?;
    }
    Ok(StatusCode::OK)
}

#[derive(Deserialize)]
struct AssembleReq {
    checksum: String,
    chunks: Vec<String>,
    #[serde(default)]
    projects: Vec<String>,
}

fn state(state: &str, missing: &[String], why: Option<&str>) -> Response {
    Json(json!({ "state": state, "missingChunks": missing, "detail": why })).into_response()
}

async fn assemble(
    State(s): State<AppState>,
    token: UploadToken,
    Json(b): Json<AssembleReq>,
) -> Result<Response, Response> {
    let bad = |why: &str| detail(StatusCode::BAD_REQUEST, why);
    if !is_sha1(&b.checksum) || !b.chunks.iter().all(|c| is_sha1(c)) {
        return Err(bad("checksums must be SHA-1"));
    }
    if b.chunks.is_empty() || b.chunks.len() > MAX_BUNDLE.div_ceil(CHUNK_SIZE) {
        return Err(bad("bundle too large"));
    }
    if b.projects.is_empty() {
        return Err(bad("no project given"));
    }
    let mut projects = Vec::new();
    for name in &b.projects {
        match token.project(name) {
            Some(id) => projects.push(id),
            None => {
                let why = format!("the token may not upload to project {name}");
                return Err(detail(StatusCode::FORBIDDEN, &why));
            }
        }
    }
    let done = format!("assembled:{}:{}", token.id, b.checksum);
    let mut valkey = s.valkey.clone();
    if redis::cmd("EXISTS")
        .arg(&done)
        .query_async::<bool>(&mut valkey)
        .await
        .unwrap_or(false)
    {
        return Ok(state("ok", &[], None));
    }
    let mut missing = Vec::new();
    for c in &b.chunks {
        match s.blobs.head(&chunk_key(token.id, c)).await {
            Ok(_) => {}
            Err(object_store::Error::NotFound { .. }) => missing.push(c.clone()),
            Err(e) => return Err(blob_failed(e)),
        }
    }
    if !missing.is_empty() {
        missing.dedup();
        return Ok(state("not_found", &missing, None));
    }
    let mut bundle = Vec::new();
    for c in &b.chunks {
        let got = s
            .blobs
            .get(&chunk_key(token.id, c))
            .await
            .map_err(blob_failed)?;
        bundle.extend_from_slice(&got.bytes().await.map_err(blob_failed)?);
    }
    if sha1_hex(&bundle) != b.checksum {
        return Ok(state("error", &[], Some("bundle checksum mismatch")));
    }
    let files = match tokio::task::spawn_blocking(move || read_bundle(&bundle)).await {
        Ok(Ok(f)) if !f.is_empty() => f,
        Ok(Ok(_)) => {
            let why =
                "no file in the bundle has a debug ID: run `sentry-cli sourcemaps inject` first";
            return Ok(state("error", &[], Some(why)));
        }
        Ok(Err(why)) => return Ok(state("error", &[], Some(why))),
        Err(_) => return Ok(state("error", &[], Some("bundle could not be read"))),
    };
    // Blobs before rows (ADR 0012): a failure leaves an orphan blob, never a row without one.
    for p in &projects {
        for f in &files {
            let key = BlobPath::from(artifact_key(*p, &f.debug_id, f.kind));
            s.blobs
                .put(&key, PutPayload::from(f.data.clone()))
                .await
                .map_err(blob_failed)?;
        }
    }
    let mut q = sqlx::QueryBuilder::<sqlx::Postgres>::new(
        "INSERT INTO artifacts (project_id, debug_id, kind, blob_key, size) ",
    );
    let rows: Vec<_> = projects
        .iter()
        .flat_map(|p| files.iter().map(move |f| (*p, f)))
        .collect();
    q.push_values(&rows, |mut r, (p, f)| {
        r.push_bind(*p)
            .push_bind(&f.debug_id)
            .push_bind(f.kind)
            .push_bind(artifact_key(*p, &f.debug_id, f.kind))
            .push_bind(f.data.len() as i64);
    });
    q.push(
        " ON CONFLICT (project_id, debug_id, kind) DO UPDATE SET size = EXCLUDED.size,
          created_at = now(), last_used_at = now()",
    );
    q.build().execute(&s.db).await.map_err(|e| {
        tracing::error!(error = %e, "artifact rows not written");
        detail(StatusCode::SERVICE_UNAVAILABLE, "database unavailable")
    })?;
    let _: Result<(), _> = redis::cmd("SET")
        .arg(&done)
        .arg(1)
        .arg("EX")
        .arg(ASSEMBLED_TTL)
        .query_async(&mut valkey)
        .await;
    for c in &b.chunks {
        let _ = s.blobs.delete(&chunk_key(token.id, c)).await;
    }
    tracing::info!(
        token = token.id,
        files = files.len(),
        projects = projects.len(),
        "artifact bundle stored"
    );
    Ok(state("ok", &[], None))
}

pub struct BundleFile {
    pub debug_id: String,
    pub kind: &'static str,
    pub data: Bytes,
}

/// A debug ID as sentry-cli writes it: a UUID, stored lowercase.
pub fn debug_id(v: &str) -> Option<String> {
    let v = v.trim().to_ascii_lowercase();
    let ok = v.len() == 36
        && v.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        });
    ok.then_some(v)
}

/// The files of a bundle that carry a debug ID: `manifest.json` lists each with its `type`
/// (`minified_source`, `source_map`) and `headers.debug-id`.
pub fn read_bundle(zip: &[u8]) -> Result<Vec<BundleFile>, &'static str> {
    let mut archive =
        zip::ZipArchive::new(std::io::Cursor::new(zip)).map_err(|_| "bundle is not a zip file")?;
    let read = |archive: &mut zip::ZipArchive<_>, name: &str| -> Result<Vec<u8>, &'static str> {
        let f = archive
            .by_name(name)
            .map_err(|_| "file missing from the bundle")?;
        let mut out = Vec::new();
        f.take(MAX_BUNDLE as u64 + 1)
            .read_to_end(&mut out)
            .map_err(|_| "bundle file could not be read")?;
        if out.len() > MAX_BUNDLE {
            return Err("bundle file too large");
        }
        Ok(out)
    };
    let manifest: Value = serde_json::from_slice(&read(&mut archive, "manifest.json")?)
        .map_err(|_| "manifest.json is not JSON")?;
    let mut files = Vec::new();
    let mut total = 0;
    for (path, f) in manifest["files"].as_object().into_iter().flatten() {
        let kind = match f["type"].as_str() {
            Some("minified_source") => "minified_source",
            Some("source_map") => "source_map",
            _ => continue,
        };
        let id = f["headers"]
            .as_object()
            .into_iter()
            .flatten()
            .find(|(k, _)| k.eq_ignore_ascii_case("debug-id") || k.eq_ignore_ascii_case("debug_id"))
            .and_then(|(_, v)| debug_id(v.as_str()?));
        let Some(debug_id) = id else { continue };
        let data = read(&mut archive, path)?;
        total += data.len();
        if total > MAX_BUNDLE {
            return Err("bundle too large");
        }
        files.push(BundleFile {
            debug_id,
            kind,
            data: Bytes::from(data),
        });
    }
    Ok(files)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::Write;

    /// A bundle as sentry-cli builds it, from (path, manifest entry, content).
    pub fn bundle(files: &[(&str, Value, &[u8])]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        let mut manifest = serde_json::Map::new();
        for (path, entry, data) in files {
            w.start_file(*path, opts).unwrap();
            w.write_all(data).unwrap();
            manifest.insert((*path).into(), entry.clone());
        }
        w.start_file("manifest.json", opts).unwrap();
        w.write_all(json!({ "files": manifest }).to_string().as_bytes())
            .unwrap();
        w.finish().unwrap().into_inner()
    }

    #[test]
    fn bundle_files_with_debug_ids() {
        let id = "0BC0C1C4-1D04-4A63-9BC0-4A1FD3E9B8C2";
        let zip = bundle(&[
            (
                "_/_/main.js",
                json!({ "url": "~/main.js", "type": "minified_source", "headers": { "debug-id": id } }),
                b"x()",
            ),
            (
                "_/_/main.js.map",
                json!({ "url": "~/main.js.map", "type": "source_map", "headers": { "debug-id": id } }),
                b"{}",
            ),
            (
                "_/_/legacy.js",
                json!({ "url": "~/legacy.js", "type": "minified_source", "headers": {} }),
                b"y()",
            ),
        ]);
        let files = read_bundle(&zip).unwrap();
        let got: Vec<_> = files
            .iter()
            .map(|f| (f.debug_id.as_str(), f.kind))
            .collect();
        assert_eq!(
            got,
            [
                (id.to_ascii_lowercase().as_str(), "minified_source"),
                (id.to_ascii_lowercase().as_str(), "source_map")
            ]
        );
        assert_eq!(
            read_bundle(b"not a zip").err(),
            Some("bundle is not a zip file")
        );
    }

    #[test]
    fn debug_ids_and_checksums() {
        assert_eq!(
            debug_id(" 0BC0C1C4-1D04-4A63-9BC0-4A1FD3E9B8C2 ").as_deref(),
            Some("0bc0c1c4-1d04-4a63-9bc0-4a1fd3e9b8c2")
        );
        assert_eq!(debug_id("../../etc/passwd"), None);
        assert_eq!(debug_id("0bc0c1c4x1d04-4a63-9bc0-4a1fd3e9b8c2"), None);
        assert!(is_sha1(&sha1_hex(b"abc")));
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert!(!is_sha1("../x"));
    }
}
