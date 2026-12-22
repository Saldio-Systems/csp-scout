//! Service accounts and their tokens (ADR 0030). Managed by admins with a session; the tokens work
//! on the configuration endpoints alone: those whose handler takes `Caller` instead of `Auth`.

use super::tokens::{has_format, random_token};
use super::views::check_name;
use super::{Actor, ApiError, ApiResult, audit};
use crate::AppState;
use crate::auth::{Auth, Role};
use crate::enrich::sha256;
use axum::Json;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, header};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Create projects, including their initial configuration.
pub const PROJECTS_CREATE: &str = "projects:create";
/// Read and change existing projects, ingest keys, integrations, alert rules and the settings.
pub const CONFIG_WRITE: &str = "config:write";
const SCOPES: &[&str] = &[PROJECTS_CREATE, CONFIG_WRITE];

/// Own prefix, so people and secret scanners can tell it from an upload token.
const PREFIX: &str = "cspsa_";

// --- Authentication ------------------------------------------------------------------------

/// Who calls a configuration endpoint: a user with a session or a service account with a token.
pub enum Caller {
    User(Auth),
    ServiceAccount {
        id: i64,
        token_id: i64,
        scopes: Vec<String>,
    },
}

impl Caller {
    /// Users need the role, tokens the scope.
    pub fn require(&self, role: Role, scope: &str) -> ApiResult<()> {
        match self {
            Caller::User(auth) => auth.require(role),
            Caller::ServiceAccount { scopes, .. } if scopes.iter().any(|s| s == scope) => Ok(()),
            Caller::ServiceAccount { .. } => Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "insufficient_scope",
                format!("the token needs the scope {scope}"),
            )),
        }
    }

    /// Sees ingest keys and integration configs, which other roles do not.
    pub fn sees_config(&self) -> bool {
        self.require(Role::Admin, CONFIG_WRITE).is_ok()
    }

    pub fn is_admin_user(&self) -> bool {
        matches!(self, Caller::User(auth) if auth.role == Role::Admin)
    }

    pub fn actor(&self) -> Actor {
        match self {
            Caller::User(auth) => Actor::User(auth.user_id),
            Caller::ServiceAccount { id, token_id, .. } => Actor::ServiceAccount {
                id: *id,
                token_id: *token_id,
            },
        }
    }
}

/// The credentials of the first `Authorization: Bearer` header, empty if it has none. Other schemes
/// do not count: a proxy with Basic auth in front adds its header to every request of the UI.
fn bearer(headers: &HeaderMap) -> Option<&[u8]> {
    headers.get_all(header::AUTHORIZATION).iter().find_map(|v| {
        let v = v.as_bytes().trim_ascii();
        let end = v.iter().position(|b| *b == b' ').unwrap_or(v.len());
        let (scheme, token) = v.split_at(end);
        scheme
            .eq_ignore_ascii_case(b"bearer")
            .then(|| token.trim_ascii())
    })
}

/// account id, token id, scopes, last_used_at
type TokenLookup = (i64, i64, Vec<String>, Option<DateTime<Utc>>);

impl FromRequestParts<AppState> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, s: &AppState) -> Result<Self, Self::Rejection> {
        // A Bearer header decides alone: an invalid token never falls back to the session cookie.
        let Some(token) = bearer(&parts.headers) else {
            return Auth::from_request_parts(parts, s).await.map(Caller::User);
        };
        let invalid = || {
            ApiError::new(
                StatusCode::UNAUTHORIZED,
                "invalid_token",
                "invalid, expired or revoked token",
            )
        };
        let token = std::str::from_utf8(token)
            .ok()
            .filter(|t| has_format(PREFIX, t))
            .ok_or_else(invalid)?;
        let now = Utc::now();
        let row: Option<TokenLookup> = sqlx::query_as(
            "SELECT a.id, t.id, t.scopes, t.last_used_at
             FROM service_account_tokens t JOIN service_accounts a ON a.id = t.service_account_id
             WHERE t.token_hash = $1 AND t.revoked_at IS NULL AND a.disabled_at IS NULL
               AND (t.expires_at IS NULL OR t.expires_at > $2)",
        )
        .bind(sha256(token.as_bytes()))
        .bind(now)
        .fetch_optional(&s.db)
        .await?;
        let (id, token_id, scopes, last_used) = row.ok_or_else(invalid)?;
        // One write per minute at most, as for sessions.
        if last_used.is_none_or(|t| now - t > TimeDelta::minutes(1)) {
            sqlx::query("UPDATE service_account_tokens SET last_used_at = $2 WHERE id = $1")
                .bind(token_id)
                .bind(now)
                .execute(&s.db)
                .await?;
        }
        Ok(Caller::ServiceAccount {
            id,
            token_id,
            scopes,
        })
    }
}

// --- Management (admin session) ------------------------------------------------------------

#[derive(Serialize, sqlx::FromRow)]
pub struct AccountRow {
    id: i64,
    name: String,
    description: String,
    created_by: Option<String>,
    created_at: DateTime<Utc>,
    disabled_at: Option<DateTime<Utc>>,
    #[sqlx(skip)]
    tokens: Vec<AccountTokenRow>,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct AccountTokenRow {
    id: i64,
    #[serde(skip)]
    service_account_id: i64,
    name: String,
    scopes: Vec<String>,
    created_by: Option<String>,
    created_at: DateTime<Utc>,
    expires_at: Option<DateTime<Utc>>,
    last_used_at: Option<DateTime<Utc>>,
    revoked_at: Option<DateTime<Utc>>,
}

pub async fn list(State(s): State<AppState>, auth: Auth) -> ApiResult<Json<Vec<AccountRow>>> {
    auth.require(Role::Admin)?;
    let mut accounts: Vec<AccountRow> = sqlx::query_as(
        "SELECT a.id, a.name, a.description, u.username AS created_by, a.created_at, a.disabled_at
         FROM service_accounts a LEFT JOIN users u ON u.id = a.created_by
         ORDER BY a.disabled_at NULLS FIRST, a.name",
    )
    .fetch_all(&s.db)
    .await?;
    let tokens: Vec<AccountTokenRow> = sqlx::query_as(
        "SELECT t.id, t.service_account_id, t.name, t.scopes, u.username AS created_by, t.created_at,
                t.expires_at, t.last_used_at, t.revoked_at
         FROM service_account_tokens t LEFT JOIN users u ON u.id = t.created_by
         ORDER BY t.revoked_at NULLS FIRST, t.created_at DESC",
    )
    .fetch_all(&s.db)
    .await?;
    for t in tokens {
        if let Some(a) = accounts.iter_mut().find(|a| a.id == t.service_account_id) {
            a.tokens.push(t);
        }
    }
    Ok(Json(accounts))
}

fn check_description(d: &str) -> ApiResult<String> {
    let d = d.trim();
    if d.chars().count() > 500 {
        return Err(ApiError::bad_request("description: at most 500 characters"));
    }
    Ok(d.to_owned())
}

#[derive(Deserialize)]
pub struct NewAccount {
    name: String,
    #[serde(default)]
    description: String,
}

pub async fn create(
    State(s): State<AppState>,
    auth: Auth,
    Json(b): Json<NewAccount>,
) -> ApiResult<Json<Value>> {
    auth.require(Role::Admin)?;
    let name = check_name(&b.name)?;
    let description = check_description(&b.description)?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO service_accounts (name, description, created_by) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(&name)
    .bind(&description)
    .bind(auth.user_id)
    .fetch_one(&s.db)
    .await?;
    audit(
        &s,
        auth.user_id,
        "service_account.create",
        id,
        json!({ "name": name, "description": description }),
    )
    .await;
    Ok(Json(json!({ "id": id })))
}

#[derive(Deserialize)]
pub struct AccountUpdate {
    name: Option<String>,
    description: Option<String>,
    disabled: Option<bool>,
}

pub async fn update(
    State(s): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
    Json(b): Json<AccountUpdate>,
) -> ApiResult<StatusCode> {
    auth.require(Role::Admin)?;
    let name = b.name.as_deref().map(check_name).transpose()?;
    let description = b
        .description
        .as_deref()
        .map(check_description)
        .transpose()?;
    let name: String = sqlx::query_scalar(
        "UPDATE service_accounts SET name = COALESCE($2, name), description = COALESCE($3, description),
           disabled_at = CASE WHEN $4 IS NULL THEN disabled_at WHEN $4 THEN COALESCE(disabled_at, now()) ELSE NULL END
         WHERE id = $1 RETURNING name",
    )
    .bind(id)
    .bind(name)
    .bind(&description)
    .bind(b.disabled)
    .fetch_optional(&s.db)
    .await?
    .ok_or_else(ApiError::not_found)?;
    audit(
        &s,
        auth.user_id,
        "service_account.update",
        id,
        json!({ "name": name, "description": description, "disabled": b.disabled }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct NewAccountToken {
    name: String,
    scopes: Vec<String>,
    expires_at: Option<DateTime<Utc>>,
}

/// The token is in this response only; the database keeps its SHA-256.
pub async fn create_token(
    State(s): State<AppState>,
    auth: Auth,
    Path(account): Path<i64>,
    Json(b): Json<NewAccountToken>,
) -> ApiResult<Json<Value>> {
    auth.require(Role::Admin)?;
    let name = check_name(&b.name)?;
    let mut scopes = b.scopes;
    scopes.sort_unstable();
    scopes.dedup();
    if scopes.is_empty() || scopes.iter().any(|s| !SCOPES.contains(&s.as_str())) {
        return Err(ApiError::bad_request(format!(
            "scopes: at least one of {}",
            SCOPES.join(", ")
        )));
    }
    if b.expires_at.is_some_and(|t| t <= Utc::now()) {
        return Err(ApiError::bad_request("expires_at must be in the future"));
    }
    let disabled: bool =
        sqlx::query_scalar("SELECT disabled_at IS NOT NULL FROM service_accounts WHERE id = $1")
            .bind(account)
            .fetch_optional(&s.db)
            .await?
            .ok_or_else(ApiError::not_found)?;
    if disabled {
        return Err(ApiError::bad_request("the service account is disabled"));
    }
    let token = random_token(PREFIX);
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO service_account_tokens (service_account_id, name, token_hash, scopes, created_by, expires_at)
         VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
    )
    .bind(account)
    .bind(&name)
    .bind(sha256(token.as_bytes()))
    .bind(&scopes)
    .bind(auth.user_id)
    .bind(b.expires_at)
    .fetch_one(&s.db)
    .await?;
    audit(
        &s,
        auth.user_id,
        "service_account_token.create",
        id,
        json!({ "service_account_id": account, "name": name, "scopes": scopes, "expires_at": b.expires_at }),
    )
    .await;
    Ok(Json(json!({ "id": id, "token": token })))
}

pub async fn revoke_token(
    State(s): State<AppState>,
    auth: Auth,
    Path((account, id)): Path<(i64, i64)>,
) -> ApiResult<StatusCode> {
    auth.require(Role::Admin)?;
    let name: String = sqlx::query_scalar(
        "UPDATE service_account_tokens SET revoked_at = COALESCE(revoked_at, now())
         WHERE id = $1 AND service_account_id = $2 RETURNING name",
    )
    .bind(id)
    .bind(account)
    .fetch_optional(&s.db)
    .await?
    .ok_or_else(ApiError::not_found)?;
    audit(
        &s,
        auth.user_id,
        "service_account_token.revoke",
        id,
        json!({ "service_account_id": account, "name": name }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_bearer_scheme_counts() {
        let of = |values: &[&'static str]| {
            let mut h = HeaderMap::new();
            for v in values {
                h.append(header::AUTHORIZATION, v.parse().unwrap());
            }
            bearer(&h).map(|t| String::from_utf8(t.to_vec()).unwrap())
        };
        assert_eq!(of(&[]), None);
        assert_eq!(of(&["Basic dXNlcjpwdw=="]), None);
        assert_eq!(of(&["Bearer abc"]).as_deref(), Some("abc"));
        assert_eq!(of(&["bearer  abc "]).as_deref(), Some("abc"));
        // Present but empty or second: still decides, so it cannot fall back to the cookie.
        assert_eq!(of(&["Bearer"]).as_deref(), Some(""));
        assert_eq!(of(&["Basic x", "Bearer abc"]).as_deref(), Some("abc"));
    }
}
