//! Saved views: filter + time range + page, private or shared with the team, favourites per user.

use super::{ApiError, ApiResult, audit};
use crate::AppState;
use crate::auth::{Auth, Role};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Serialize, sqlx::FromRow)]
pub struct ViewRow {
    id: i64,
    owner_id: i64,
    owner: String,
    project_id: Option<i64>,
    name: String,
    definition: Value,
    shared: bool,
    favorite: bool,
    updated_at: DateTime<Utc>,
}

pub async fn list(State(s): State<AppState>, auth: Auth) -> ApiResult<Json<Vec<ViewRow>>> {
    let rows = sqlx::query_as(
        "SELECT v.id, v.owner_id, u.username AS owner, v.project_id, v.name, v.definition, v.shared,
                (f.view_id IS NOT NULL) AS favorite, v.updated_at
         FROM saved_views v JOIN users u ON u.id = v.owner_id
         LEFT JOIN view_favorites f ON f.view_id = v.id AND f.user_id = $1
         WHERE v.owner_id = $1 OR v.shared
         ORDER BY favorite DESC, v.name",
    )
    .bind(auth.user_id)
    .fetch_all(&s.db)
    .await?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
pub struct ViewBody {
    name: Option<String>,
    project_id: Option<i64>,
    definition: Option<Value>,
    shared: Option<bool>,
}

pub(crate) fn check_name(name: &str) -> ApiResult<String> {
    let n = name.trim();
    if n.is_empty() || n.len() > 120 {
        return Err(ApiError::bad_request("name must be 1 to 120 characters"));
    }
    Ok(n.to_owned())
}

pub async fn create(
    State(s): State<AppState>,
    auth: Auth,
    Json(b): Json<ViewBody>,
) -> ApiResult<Json<Value>> {
    auth.require(Role::Analyst)?;
    let name = check_name(b.name.as_deref().unwrap_or_default())?;
    let definition = b.definition.unwrap_or_else(|| json!({}));
    if definition.to_string().len() > 32 * 1024 {
        return Err(ApiError::bad_request("view definition too large"));
    }
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO saved_views (owner_id, project_id, name, definition, shared) VALUES ($1, $2, $3, $4, $5) RETURNING id",
    )
    .bind(auth.user_id)
    .bind(b.project_id)
    .bind(&name)
    .bind(definition)
    .bind(b.shared.unwrap_or(false))
    .fetch_one(&s.db)
    .await?;
    Ok(Json(json!({ "id": id })))
}

/// Owners change their views; admins may change any.
async fn owned(s: &AppState, auth: &Auth, id: i64) -> ApiResult<()> {
    let owner: i64 = sqlx::query_scalar("SELECT owner_id FROM saved_views WHERE id = $1")
        .bind(id)
        .fetch_optional(&s.db)
        .await?
        .ok_or_else(ApiError::not_found)?;
    if owner != auth.user_id && auth.role != Role::Admin {
        return Err(ApiError::forbidden());
    }
    Ok(())
}

pub async fn update(
    State(s): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
    Json(b): Json<ViewBody>,
) -> ApiResult<StatusCode> {
    owned(&s, &auth, id).await?;
    let name = b.name.as_deref().map(check_name).transpose()?;
    sqlx::query(
        "UPDATE saved_views SET name = COALESCE($2, name), definition = COALESCE($3, definition),
                shared = COALESCE($4, shared), updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .bind(name)
    .bind(b.definition)
    .bind(b.shared)
    .execute(&s.db)
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn remove(
    State(s): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> ApiResult<StatusCode> {
    owned(&s, &auth, id).await?;
    sqlx::query("DELETE FROM saved_views WHERE id = $1")
        .bind(id)
        .execute(&s.db)
        .await?;
    audit(&s, auth.user_id, "view.delete", id, json!({})).await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn favorite(
    State(s): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> ApiResult<StatusCode> {
    sqlx::query(
        "INSERT INTO view_favorites (user_id, view_id)
         SELECT $1, id FROM saved_views WHERE id = $2 AND (owner_id = $1 OR shared)
         ON CONFLICT DO NOTHING",
    )
    .bind(auth.user_id)
    .bind(id)
    .execute(&s.db)
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn unfavorite(
    State(s): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> ApiResult<StatusCode> {
    sqlx::query("DELETE FROM view_favorites WHERE user_id = $1 AND view_id = $2")
        .bind(auth.user_id)
        .bind(id)
        .execute(&s.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
