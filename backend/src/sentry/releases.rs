//! Commits of a release and the suspect commits of an error (#31, ADR 0033).
//!
//! `sentry-cli releases set-commits` sends the commits with an upload token that has the scope
//! `releases:write`. Which requests sentry-cli 2 and 4 send: `docs/sentry/README.md`.

use super::event::{text, timestamp};
use crate::AppState;
use crate::api::tokens::{ReleaseToken, detail};
use crate::enrich::truncate;
use axum::Json;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post, put};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, QueryBuilder};

/// The newest commits of one request; the CLI sends 20 unless told otherwise.
const MAX_COMMITS: usize = 100;
/// Changed files per commit. A commit that touches more says little about one error.
const MAX_FILES: usize = 500;
const MAX_PATH: usize = 512;
/// Suspect commits shown for one issue, and matching files shown for one commit.
const MAX_SHOWN: usize = 3;

pub fn routes() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/api/0/organizations/{org}/repos/", get(repos))
        .route("/api/0/organizations/{org}/releases/", post(create))
        .route(
            "/api/0/organizations/{org}/releases/{version}/",
            get(show).put(update),
        )
        .route(
            "/api/0/organizations/{org}/releases/{version}/previous-with-commits/",
            get(previous),
        )
        // sentry-cli 2 names the project in the path when it creates or finalizes a release.
        .route("/api/0/projects/{org}/{project}/releases/", post(create))
        .route(
            "/api/0/projects/{org}/{project}/releases/{version}/",
            put(update_in_project),
        )
        .layer(DefaultBodyLimit::max(super::BODY_LIMIT))
}

/// No repository is connected, so the CLI reads the commits from the local Git history.
async fn repos(_token: ReleaseToken) -> Json<Value> {
    Json(json!([]))
}

/// The fields sentry-cli 2 requires in a release.
fn info(token: &ReleaseToken, version: &str) -> Value {
    let projects: Vec<Value> = token
        .0
        .projects
        .iter()
        .map(|(_, slug)| json!({ "slug": slug, "name": slug }))
        .collect();
    json!({
        "version": version, "dateCreated": Utc::now(), "dateReleased": null, "url": null,
        "newGroups": 0, "lastEvent": null, "projects": projects,
    })
}

#[derive(Deserialize)]
struct NewRelease {
    version: String,
    #[serde(default)]
    projects: Vec<String>,
}

/// Releases are known from their events and commits: there is nothing to store.
async fn create(
    token: ReleaseToken,
    Json(b): Json<NewRelease>,
) -> Result<(StatusCode, Json<Value>), Response> {
    allowed(&token, &b.projects)?;
    Ok((StatusCode::CREATED, Json(info(&token, &b.version))))
}

/// sentry-cli 4 asks for the release when there are no new commits, and fails without an answer.
async fn show(token: ReleaseToken, Path((_, version)): Path<(String, String)>) -> Json<Value> {
    Json(info(&token, &version))
}

/// The named projects, or every project of the token: `set-commits` names none.
fn allowed(token: &ReleaseToken, names: &[String]) -> Result<Vec<i64>, Response> {
    if names.is_empty() {
        return Ok(token.0.projects.iter().map(|p| p.0).collect());
    }
    names
        .iter()
        .map(|name| {
            token.0.project(name).ok_or_else(|| {
                let why = format!("the token may not write releases of project {name}");
                detail(StatusCode::FORBIDDEN, &why)
            })
        })
        .collect()
}

/// As the CLI sends it. `author_email` is not read, so it cannot be stored by mistake.
#[derive(Deserialize)]
struct RawCommit {
    id: String,
    #[serde(default)]
    message: Value,
    #[serde(default)]
    author_name: Value,
    #[serde(default)]
    timestamp: Value,
    #[serde(default)]
    patch_set: Option<Vec<RawFile>>,
}

#[derive(Deserialize)]
struct RawFile {
    path: String,
}

/// Other fields (`dateReleased`, `refs`, …) are accepted and ignored.
#[derive(Deserialize)]
struct Update {
    #[serde(default)]
    commits: Option<Vec<RawCommit>>,
    #[serde(default)]
    projects: Vec<String>,
}

#[derive(Debug, PartialEq)]
struct Commit {
    sha: String,
    author: String,
    message: String,
    committed_at: DateTime<Utc>,
    files: Vec<String>,
}

impl RawCommit {
    /// None: the id is not a commit hash, or a text holds a NUL, which PostgreSQL cannot store.
    fn read(self, now: DateTime<Utc>) -> Option<Commit> {
        let hash =
            (7..=64).contains(&self.id.len()) && self.id.bytes().all(|b| b.is_ascii_hexdigit());
        let message = self.message.as_str().unwrap_or_default();
        let c = Commit {
            sha: self.id.to_ascii_lowercase(),
            // Some people have their address as their name in Git.
            author: text(&self.author_name, 200)
                .filter(|n| !n.contains('@'))
                .unwrap_or_default(),
            message: truncate(message.trim_start().lines().next().unwrap_or_default(), 200),
            committed_at: timestamp(&self.timestamp).unwrap_or(now),
            files: self
                .patch_set
                .unwrap_or_default()
                .into_iter()
                .map(|f| f.path)
                .filter(|p| !p.is_empty() && p.len() <= MAX_PATH)
                .take(MAX_FILES)
                .collect(),
        };
        let clean = |s: &String| !s.contains('\0');
        (hash && clean(&c.author) && clean(&c.message) && c.files.iter().all(clean)).then_some(c)
    }
}

fn failed(e: sqlx::Error) -> Response {
    tracing::error!(error = %e, "release commits failed");
    detail(StatusCode::SERVICE_UNAVAILABLE, "database unavailable")
}

/// The release as events name it (`event::normalize`).
fn release_name(version: &str) -> Result<String, Response> {
    let name = truncate(version, 200);
    if name.is_empty() || name.contains('\0') {
        return Err(detail(StatusCode::BAD_REQUEST, "invalid release version"));
    }
    Ok(name)
}

async fn update(
    State(s): State<AppState>,
    token: ReleaseToken,
    Path((_, version)): Path<(String, String)>,
    Json(b): Json<Update>,
) -> Result<Json<Value>, Response> {
    write(&s, &token, &version, b).await
}

async fn update_in_project(
    State(s): State<AppState>,
    token: ReleaseToken,
    Path((_, project, version)): Path<(String, String, String)>,
    Json(mut b): Json<Update>,
) -> Result<Json<Value>, Response> {
    b.projects = vec![project];
    write(&s, &token, &version, b).await
}

async fn write(
    s: &AppState,
    token: &ReleaseToken,
    version: &str,
    b: Update,
) -> Result<Json<Value>, Response> {
    let release = release_name(version)?;
    let projects = allowed(token, &b.projects)?;
    let now = Utc::now();
    let commits: Vec<Commit> = b
        .commits
        .unwrap_or_default()
        .into_iter()
        .take(MAX_COMMITS)
        .map(|c| c.read(now))
        .collect::<Option<_>>()
        .ok_or_else(|| detail(StatusCode::BAD_REQUEST, "invalid commit"))?;
    let mut out = info(token, version);
    out["commitCount"] = json!(commits.len());
    if commits.is_empty() || projects.is_empty() {
        return Ok(Json(out));
    }
    let mut tx = s.db.begin().await.map_err(failed)?;
    for p in &projects {
        let mut q = QueryBuilder::<Postgres>::new(
            "INSERT INTO release_commits
             (project_id, release, sha, position, author, message, committed_at, files) ",
        );
        q.push_values(commits.iter().enumerate(), |mut r, (i, c)| {
            r.push_bind(*p)
                .push_bind(&release)
                .push_bind(&c.sha)
                .push_bind(i as i32)
                .push_bind(&c.author)
                .push_bind(&c.message)
                .push_bind(c.committed_at)
                .push_bind(&c.files);
        });
        // A repeated build keeps the time its release was first seen with the commit.
        q.push(" ON CONFLICT DO NOTHING");
        q.build().execute(&mut *tx).await.map_err(failed)?;
    }
    tx.commit().await.map_err(failed)?;
    tracing::info!(
        token = token.0.id,
        commits = commits.len(),
        projects = projects.len(),
        "release commits stored"
    );
    Ok(Json(out))
}

/// The newest commit of the release before this one: where the CLI starts to collect commits.
/// The only thing a token can read back.
async fn previous(
    State(s): State<AppState>,
    token: ReleaseToken,
    Path((_, version)): Path<(String, String)>,
) -> Result<Json<Value>, Response> {
    let release = release_name(&version)?;
    let projects = allowed(&token, &[])?;
    let row: Option<(String, String)> = sqlx::query_as(
        "SELECT release, sha FROM release_commits
         WHERE project_id = ANY($1) AND release <> $2 AND created_at < COALESCE(
             (SELECT min(created_at) FROM release_commits WHERE project_id = ANY($1) AND release = $2),
             'infinity')
         ORDER BY created_at DESC, position LIMIT 1",
    )
    .bind(&projects)
    .bind(&release)
    .fetch_optional(&s.db)
    .await
    .map_err(failed)?;
    Ok(Json(match row {
        Some((release, sha)) => {
            let mut out = info(&token, &release);
            out["lastCommit"] = json!({ "id": sha });
            out
        }
        None => json!({}),
    }))
}

#[derive(Serialize, Debug, PartialEq, sqlx::FromRow)]
pub struct Suspect {
    sha: String,
    author: String,
    message: String,
    committed_at: DateTime<Utc>,
    /// Only the changed files that occur in the stack trace.
    files: Vec<String>,
}

/// Commits of the release an error first appeared in that changed a file of its stack trace,
/// newest first. Commits an earlier release already had are not suspect: sentry-cli 4 always
/// sends the last 20.
pub async fn suspects(
    db: &PgPool,
    project: i64,
    first_release: &str,
    event: &Value,
) -> Result<Vec<Suspect>, sqlx::Error> {
    let frames = frame_paths(event);
    if first_release.is_empty() || frames.is_empty() {
        return Ok(vec![]);
    }
    let commits: Vec<Suspect> = sqlx::query_as(
        "SELECT sha, author, message, committed_at, files FROM release_commits c
         WHERE project_id = $1 AND release = $2 AND NOT EXISTS (
             SELECT 1 FROM release_commits e WHERE e.project_id = c.project_id AND e.sha = c.sha
             AND e.release <> c.release AND e.created_at < c.created_at)
         ORDER BY committed_at DESC, position LIMIT $3",
    )
    .bind(project)
    .bind(first_release)
    .bind(MAX_COMMITS as i64)
    .fetch_all(db)
    .await?;
    Ok(matching(commits, &frames))
}

fn matching(commits: Vec<Suspect>, frames: &[Vec<String>]) -> Vec<Suspect> {
    commits
        .into_iter()
        .filter_map(|mut c| {
            c.files.retain(|f| {
                let changed = segments(f);
                frames.iter().any(|frame| same_file(frame, &changed))
            });
            c.files.truncate(MAX_SHOWN);
            (!c.files.is_empty()).then_some(c)
        })
        .take(MAX_SHOWN)
        .collect()
}

/// The files of the application's own frames, without duplicates.
fn frame_paths(event: &Value) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = event["exception"]["values"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| e["stacktrace"]["frames"].as_array())
        .flatten()
        .filter(|f| f["in_app"] == Value::Bool(true))
        .flat_map(|f| [f["filename"].as_str(), f["abs_path"].as_str()])
        .flatten()
        .map(segments)
        .filter(|s| !s.is_empty())
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

fn segments(path: &str) -> Vec<String> {
    let path = path.split_once("://").map_or(path, |(_, rest)| rest);
    path.split(['/', '\\'])
        .filter(|s| !matches!(*s, "" | "." | ".."))
        .map(str::to_owned)
        .collect()
}

/// Neither side knows where the other's folder starts, so one path must be the end of the other.
/// A bare file name is too little for that: `index.js` exists in many folders.
fn same_file(a: &[String], b: &[String]) -> bool {
    let n = a.len().min(b.len());
    (n >= 2 || a.len() == b.len()) && a[a.len() - n..] == b[b.len() - n..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_match_from_their_end() {
        for (frame, changed, want) in [
            ("src/cart.js", "src/cart.js", true),
            ("src/cart.js", "packages/shop/src/cart.js", true),
            ("/app/src/cart.py", "src/cart.py", true),
            ("webpack:///./src/cart.js", "src/cart.js", true),
            ("https://shop.example.com/src/cart.js", "src/cart.js", true),
            ("C:\\app\\src\\cart.cs", "src/cart.cs", true),
            ("main.py", "main.py", true),
            ("src/cart.js", "lib/cart.js", false),
            ("src/mycart.js", "src/cart.js", false),
            ("src/index.js", "index.js", false),
            ("index.js", "docs/index.js", false),
            (
                "https://shop.example.com/assets/index-B3x.js",
                "src/index.js",
                false,
            ),
        ] {
            assert_eq!(
                same_file(&segments(frame), &segments(changed)),
                want,
                "{frame} {changed}"
            );
        }
    }

    #[test]
    fn suspects_changed_a_file_of_our_own_code() {
        let frame = |file: &str, in_app: bool| json!({ "filename": file, "in_app": in_app });
        let event = json!({ "exception": { "values": [
            { "stacktrace": { "frames": [frame("lib/dep.js", false), frame("src/cart.js", true)] } },
            { "type": "Error" },
            { "stacktrace": { "frames": [frame("src/pay.js", true)] } },
        ] } });
        let commit = |sha: &str, files: &[&str]| Suspect {
            sha: sha.into(),
            author: String::new(),
            message: String::new(),
            committed_at: Utc::now(),
            files: files.iter().map(|f| f.to_string()).collect(),
        };
        let found = matching(
            vec![
                commit("a", &["README.md", "src/cart.js"]),
                commit("b", &["lib/dep.js"]),
                commit("c", &["src/pay.js", "src/cart.js"]),
                commit("d", &["src/pay.js"]),
                commit("e", &["src/pay.js"]),
            ],
            &frame_paths(&event),
        );
        let found: Vec<(&str, usize)> = found.iter().map(|c| (&*c.sha, c.files.len())).collect();
        assert_eq!(found, [("a", 1), ("c", 2), ("d", 1)], "three at most");
        assert!(frame_paths(&json!({})).is_empty());
    }

    #[test]
    fn commits_keep_no_address_and_one_line() {
        let read = |v: Value| {
            serde_json::from_value::<RawCommit>(v)
                .unwrap()
                .read(Utc::now())
        };
        let c = read(json!({
            "id": "ABCDEF0123", "message": "Fix cart\n\nCo-authored-by: B <b@example.com>",
            "author_name": "Anna", "author_email": "anna@example.com",
            "timestamp": "2026-12-22T14:54:28+01:00", "patch_set": [{ "path": "src/a.ts", "type": "M" }]
        }))
        .unwrap();
        assert_eq!(c.sha, "abcdef0123");
        assert_eq!((&*c.author, &*c.message), ("Anna", "Fix cart"));
        assert_eq!(c.committed_at.to_rfc3339(), "2026-12-22T13:54:28+00:00");
        assert_eq!(c.files, ["src/a.ts"]);
        let c =
            read(json!({ "id": "abcdef0", "author_name": "anna@example.com", "patch_set": null }));
        assert_eq!(c.unwrap().author, "", "an address used as name");
        assert_eq!(read(json!({ "id": "../../etc" })), None);
        assert_eq!(read(json!({ "id": "abcdef0", "message": "a\u{0}b" })), None);
    }
}
