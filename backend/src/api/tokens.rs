//! Upload tokens for sentry-cli and the bundler plugins (ADR 0014): bound to projects, with the
//! scopes `uploads:write` (source maps) and `releases:write` (commits of a release, ADR 0033).
//! Managed with a session (analysts and admins); used as a Bearer token on the endpoints of
//! their scopes alone (`UploadToken`, `ReleaseToken`), never accepted by session-authenticated
//! APIs.

use super::{ApiError, ApiResult, audit};
use crate::AppState;
use crate::auth::{Auth, Role};
use crate::enrich::sha256;
use axum::Json;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const UPLOADS: &str = "uploads:write";
const RELEASES: &str = "releases:write";
/// sentry-cli recognises `sntryu_` + 64 hex as a user token and sends it unchanged.
const PREFIX: &str = "sntryu_";

/// 256 random bits as hex after `prefix`.
pub(super) fn random_token(prefix: &str) -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("OS random number generator");
    format!("{prefix}{}", crate::ingest::hex(&bytes))
}

pub(super) fn has_format(prefix: &str, token: &str) -> bool {
    token
        .strip_prefix(prefix)
        .is_some_and(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn new_token() -> String {
    random_token(PREFIX)
}

fn well_formed(token: &str) -> bool {
    has_format(PREFIX, token)
}

#[derive(Serialize, sqlx::FromRow)]
pub struct TokenRow {
    id: i64,
    name: String,
    created_by: Option<String>,
    created_at: DateTime<Utc>,
    last_used_at: Option<DateTime<Utc>>,
    revoked_at: Option<DateTime<Utc>>,
    #[sqlx(skip)]
    projects: Vec<i64>,
    scopes: Vec<String>,
}

pub async fn list(State(s): State<AppState>, auth: Auth) -> ApiResult<Json<Vec<TokenRow>>> {
    auth.require(Role::Analyst)?;
    let mut tokens: Vec<TokenRow> = sqlx::query_as(
        "SELECT t.id, t.name, u.username AS created_by, t.created_at, t.last_used_at, t.revoked_at, t.scopes
         FROM api_tokens t LEFT JOIN users u ON u.id = t.created_by
         ORDER BY t.revoked_at NULLS FIRST, t.created_at DESC",
    )
    .fetch_all(&s.db)
    .await?;
    let links: Vec<(i64, i64)> =
        sqlx::query_as("SELECT token_id, project_id FROM api_token_projects ORDER BY project_id")
            .fetch_all(&s.db)
            .await?;
    let mut by_token: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    for (t, p) in links {
        by_token.entry(t).or_default().push(p);
    }
    for t in &mut tokens {
        t.projects = by_token.remove(&t.id).unwrap_or_default();
    }
    Ok(Json(tokens))
}

#[derive(Deserialize)]
pub struct NewToken {
    name: String,
    projects: Vec<i64>,
    #[serde(default = "uploads_only")]
    scopes: Vec<String>,
}

fn uploads_only() -> Vec<String> {
    vec![UPLOADS.into()]
}

/// The token is in this response only; the database keeps its SHA-256.
pub async fn create(
    State(s): State<AppState>,
    auth: Auth,
    Json(b): Json<NewToken>,
) -> ApiResult<Json<Value>> {
    auth.require(Role::Analyst)?;
    let name = b.name.trim();
    let mut projects = b.projects;
    projects.sort_unstable();
    projects.dedup();
    if name.is_empty() || name.chars().count() > 120 || projects.is_empty() || projects.len() > 100
    {
        return Err(ApiError::bad_request(
            "name: 1 to 120 characters; projects: 1 to 100",
        ));
    }
    let mut scopes = b.scopes;
    scopes.sort_unstable();
    scopes.dedup();
    if scopes.is_empty() || !scopes.iter().all(|s| [UPLOADS, RELEASES].contains(&&**s)) {
        return Err(ApiError::bad_request(
            "scopes: uploads:write, releases:write or both",
        ));
    }
    let mut q = sqlx::QueryBuilder::<sqlx::Postgres>::new(
        "SELECT count(*) FROM projects WHERE archived_at IS NULL AND id IN (",
    );
    let mut ids = q.separated(", ");
    for p in &projects {
        ids.push_bind(*p);
    }
    q.push(")");
    let found: i64 = q.build_query_scalar().fetch_one(&s.db).await?;
    if found != projects.len() as i64 {
        return Err(ApiError::bad_request("unknown or archived project"));
    }
    let token = new_token();
    let mut tx = s.db.begin().await?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO api_tokens (name, token_hash, created_by, scopes) VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(name)
    .bind(sha256(token.as_bytes()))
    .bind(auth.user_id)
    .bind(&scopes)
    .fetch_one(&mut *tx)
    .await?;
    let mut q = sqlx::QueryBuilder::<sqlx::Postgres>::new(
        "INSERT INTO api_token_projects (token_id, project_id) ",
    );
    q.push_values(&projects, |mut b, p| {
        b.push_bind(id).push_bind(*p);
    });
    q.build().execute(&mut *tx).await?;
    tx.commit().await?;
    audit(
        &s,
        auth.user_id,
        "token.create",
        id,
        json!({ "name": name, "projects": projects, "scopes": scopes }),
    )
    .await;
    Ok(Json(json!({ "id": id, "token": token })))
}

pub async fn revoke(
    State(s): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> ApiResult<StatusCode> {
    auth.require(Role::Analyst)?;
    let name: String = sqlx::query_scalar(
        "UPDATE api_tokens SET revoked_at = COALESCE(revoked_at, now()) WHERE id = $1 RETURNING name",
    )
    .bind(id)
    .fetch_optional(&s.db)
    .await?
    .ok_or_else(ApiError::not_found)?;
    audit(
        &s,
        auth.user_id,
        "token.revoke",
        id,
        json!({ "name": name }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// A valid, unrevoked token with the scope `uploads:write` and the projects it may
/// write to (id, slug). Rejections answer as Sentry does: status and `{"detail": …}`.
pub struct UploadToken {
    pub id: i64,
    pub projects: Vec<(i64, String)>,
}

impl UploadToken {
    /// A project as sentry-cli names it (`--project`: slug or id), if the token covers it.
    pub fn project(&self, name: &str) -> Option<i64> {
        self.projects
            .iter()
            .find(|(id, slug)| slug == name || id.to_string() == name)
            .map(|(id, _)| *id)
    }
}

/// The same for the scope `releases:write`. A type of its own: a handler cannot forget the check.
pub struct ReleaseToken(pub UploadToken);

pub fn detail(status: StatusCode, why: &str) -> Response {
    (status, Json(json!({ "detail": why }))).into_response()
}

impl FromRequestParts<AppState> for UploadToken {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, s: &AppState) -> Result<Self, Self::Rejection> {
        authenticate(parts, s, UPLOADS).await
    }
}

impl FromRequestParts<AppState> for ReleaseToken {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, s: &AppState) -> Result<Self, Self::Rejection> {
        authenticate(parts, s, RELEASES).await.map(ReleaseToken)
    }
}

/// The token from `Authorization: Bearer …`; 401 when it is not valid, 403 without `scope`.
async fn authenticate(parts: &Parts, s: &AppState, scope: &str) -> Result<UploadToken, Response> {
    let unauthorized = || detail(StatusCode::UNAUTHORIZED, "invalid or revoked token");
    let token = parts
        .headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, t)| t.trim())
        .filter(|t| well_formed(t))
        .ok_or_else(unauthorized)?;
    let now = Utc::now();
    let failed = |e: sqlx::Error| {
        tracing::error!(error = %e, "upload token lookup failed");
        StatusCode::SERVICE_UNAVAILABLE.into_response()
    };
    let row: Option<(i64, Option<DateTime<Utc>>, Vec<String>)> = sqlx::query_as(
            "SELECT id, last_used_at, scopes FROM api_tokens WHERE token_hash = $1 AND revoked_at IS NULL",
        )
        .bind(sha256(token.as_bytes()))
        .fetch_optional(&s.db)
        .await
        .map_err(failed)?;
    let (id, last_used, scopes) = row.ok_or_else(unauthorized)?;
    if !scopes.iter().any(|s| s == scope) {
        let why = format!("the token lacks the scope {scope}");
        return Err(detail(StatusCode::FORBIDDEN, &why));
    }
    let projects: Vec<(i64, String)> = sqlx::query_as(
        "SELECT p.id, p.slug FROM api_token_projects tp JOIN projects p ON p.id = tp.project_id
             WHERE tp.token_id = $1 AND p.archived_at IS NULL",
    )
    .bind(id)
    .fetch_all(&s.db)
    .await
    .map_err(failed)?;
    // One write per minute at most, as for sessions.
    if last_used.is_none_or(|t| now - t > TimeDelta::minutes(1)) {
        sqlx::query("UPDATE api_tokens SET last_used_at = $2 WHERE id = $1")
            .bind(id)
            .bind(now)
            .execute(&s.db)
            .await
            .map_err(failed)?;
    }
    Ok(UploadToken { id, projects })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_have_the_sentry_cli_user_token_format() {
        let t = new_token();
        assert!(well_formed(&t), "{t}");
        assert_ne!(t, new_token());
        assert!(!well_formed("sntryu_abc"));
        assert!(!well_formed(&t.replace(PREFIX, "sntrys_")));
        assert!(!well_formed(&format!("{t}0")));
    }
}
