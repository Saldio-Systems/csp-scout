//! Ownership rules of a project (ADR 0032). With a session only: not part of the configuration
//! API (ADR 0030).

use super::{ApiError, ApiResult, audit};
use crate::AppState;
use crate::auth::{Auth, Role};
use crate::ownership::{names, parse_codeowners, parse_rules};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const MAX_TEXT: usize = 200_000;

pub async fn get(
    State(s): State<AppState>,
    _auth: Auth,
    Path(project): Path<i64>,
) -> ApiResult<Json<Value>> {
    let row: Option<(String, String, Value)> = sqlx::query_as(
        "SELECT COALESCE(o.rules, ''), COALESCE(o.codeowners, ''), COALESCE(o.owners, '{}')
         FROM projects p LEFT JOIN ownership o ON o.project_id = p.id WHERE p.id = $1",
    )
    .bind(project)
    .fetch_optional(&s.db)
    .await?;
    let (rules, codeowners, owners) = row.ok_or_else(ApiError::not_found)?;
    let (parsed, ignored) = parse_codeowners(&codeowners);
    Ok(Json(json!({
        "rules": rules, "codeowners": codeowners, "owners": owners,
        "names": names(&parsed), "ignored_lines": ignored,
    })))
}

#[derive(Deserialize)]
pub struct Ownership {
    rules: String,
    codeowners: String,
    /// Name in the CODEOWNERS file -> user id; names left out assign nobody.
    owners: BTreeMap<String, i64>,
}

pub async fn put(
    State(s): State<AppState>,
    auth: Auth,
    Path(project): Path<i64>,
    Json(mut b): Json<Ownership>,
) -> ApiResult<StatusCode> {
    auth.require(Role::Analyst)?;
    if b.rules.len() > MAX_TEXT || b.codeowners.len() > MAX_TEXT {
        return Err(ApiError::bad_request("at most 200000 bytes per text"));
    }
    if b.rules.contains('\0') || b.codeowners.contains('\0') {
        return Err(ApiError::bad_request("invalid character"));
    }
    let rules = parse_rules(&b.rules).map_err(ApiError::bad_request)?;
    let (codeowners, _) = parse_codeowners(&b.codeowners);
    let known = names(&codeowners);
    b.owners.retain(|name, _| known.contains(name.as_str()));
    // Disabled users may stay in the rules; they are skipped when an issue is assigned.
    let users: Vec<(i64, String)> = sqlx::query_as("SELECT id, username FROM users")
        .fetch_all(&s.db)
        .await?;
    if let Some(name) = names(&rules)
        .into_iter()
        .find(|n| !users.iter().any(|u| u.1 == *n))
    {
        return Err(ApiError::bad_request(format!("unknown user {name}")));
    }
    if b.owners
        .values()
        .any(|id| !users.iter().any(|u| u.0 == *id))
    {
        return Err(ApiError::bad_request("owners: unknown user"));
    }
    sqlx::query(
        "INSERT INTO ownership (project_id, rules, codeowners, owners) VALUES ($1, $2, $3, $4)
         ON CONFLICT (project_id) DO UPDATE SET rules = EXCLUDED.rules,
           codeowners = EXCLUDED.codeowners, owners = EXCLUDED.owners, updated_at = now()",
    )
    .bind(project)
    .bind(&b.rules)
    .bind(&b.codeowners)
    .bind(json!(b.owners))
    .execute(&s.db)
    .await
    .map_err(|e| match &e {
        sqlx::Error::Database(d) if d.code().as_deref() == Some("23503") => ApiError::not_found(),
        _ => e.into(),
    })?;
    audit(
        &s,
        auth.user_id,
        "ownership.update",
        project,
        json!({ "rules": rules.len(), "codeowners_rules": codeowners.len(), "owners": b.owners }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}
