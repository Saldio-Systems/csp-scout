//! JSON API under `/api`. Every handler takes `Auth` (session) and checks the role it needs.

pub mod admin;
pub mod alerts;
pub mod issues;
pub mod logs;
pub mod policies;
pub mod query;
pub mod releases;
pub mod spans;
pub mod tokens;
pub mod views;

use crate::AppState;
use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use serde_json::{Value, json};

pub type ApiResult<T> = Result<T, ApiError>;

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        ApiError {
            status,
            code,
            message: message.into(),
        }
    }
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_request", message)
    }
    pub fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", "not found")
    }
    pub fn forbidden() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "your role does not allow this",
        )
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({ "error": self.code, "message": self.message })),
        )
            .into_response()
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        if let sqlx::Error::Database(d) = &e
            && d.code().as_deref() == Some("23505")
        {
            return Self::new(StatusCode::CONFLICT, "conflict", "already exists");
        }
        // statement_timeout (see db::connect)
        if let sqlx::Error::Database(d) = &e
            && d.code().as_deref() == Some("57014")
        {
            tracing::warn!(error = %e, "query cancelled by statement_timeout");
            return Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "timeout",
                "query took too long: narrow the time range or the filter",
            );
        }
        tracing::error!(error = %e, "database error");
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "internal error",
        )
    }
}

/// Writes one audit entry. Failures are logged, never shown to the user.
pub async fn audit(s: &AppState, actor: i64, action: &str, target: impl ToString, details: Value) {
    let res = sqlx::query(
        "INSERT INTO audit_log (actor_id, action, target, details) VALUES ($1, $2, $3, $4)",
    )
    .bind(actor)
    .bind(action)
    .bind(target.to_string())
    .bind(details)
    .execute(&s.db)
    .await;
    if let Err(e) = res {
        tracing::error!(error = %e, action, "audit log write failed");
    }
}

pub fn routes() -> axum::Router<AppState> {
    use crate::auth;
    axum::Router::new()
        .route("/api/auth/login", post(auth::login))
        .route("/api/auth/logout", post(auth::logout))
        .route("/api/auth/me", get(auth::me))
        .route("/api/auth/password", post(auth::change_password))
        .route("/api/users", get(auth::list_users).post(auth::create_user))
        .route("/api/users/{id}", patch(auth::update_user))
        .route("/api/users/{id}/reset-password", post(auth::reset_password))
        .route(
            "/api/projects",
            get(admin::list_projects).post(admin::create_project),
        )
        .route("/api/projects/{id}", patch(admin::update_project))
        .route("/api/projects/{id}/keys", post(admin::create_key))
        .route(
            "/api/projects/{id}/keys/{key_id}",
            axum::routing::delete(admin::revoke_key),
        )
        .route(
            "/api/settings",
            get(admin::get_settings).put(admin::put_settings),
        )
        .route("/api/projects/{id}/policies", get(policies::list))
        .route("/api/projects/{id}/policies/diff", get(policies::diff))
        .route(
            "/api/projects/{id}/policies/coverage",
            get(policies::coverage),
        )
        .route("/api/audit", get(admin::list_audit))
        .route("/api/tokens", get(tokens::list).post(tokens::create))
        .route("/api/tokens/{id}", axum::routing::delete(tokens::revoke))
        .route("/api/query/kpis", post(query::kpis))
        .route("/api/query/timeseries", post(query::timeseries))
        .route("/api/query/topn", post(query::topn))
        .route("/api/query/new", post(query::new_values))
        .route("/api/query/campaigns", post(query::campaigns))
        .route("/api/facets/{field}", post(query::facets))
        .route("/api/fields", get(query::fields))
        .route("/api/reports", post(query::list_reports))
        .route("/api/reports/export", post(query::export_reports))
        .route("/api/reports/{id}", get(query::report_detail))
        .route("/api/issues", post(issues::list))
        .route("/api/issues/bulk", post(issues::bulk_status))
        .route("/api/issues/assignees", get(issues::assignees))
        .route(
            "/api/issues/{id}",
            get(issues::detail).patch(issues::update),
        )
        .route("/api/issues/{id}/comments", post(issues::comment))
        .route("/api/issues/{id}/merge", post(issues::merge))
        .route("/api/issues/{id}/events", get(issues::events))
        .route("/api/issues/{id}/screenshot", get(issues::screenshot))
        .route("/api/releases", post(releases::list))
        .route("/api/events/{id}", get(issues::event))
        .route("/api/logs", post(logs::list))
        .route("/api/logs/fields", get(logs::fields))
        .route("/api/logs/histogram", post(logs::histogram))
        .route("/api/logs/facets/{field}", post(logs::facets))
        .route("/api/logs/export", post(logs::export))
        .route("/api/logs/around", post(logs::around))
        .route("/api/traces/{trace_id}", get(spans::trace))
        .route("/api/spans/summary", post(spans::summary))
        .route("/api/spans/samples", post(spans::samples))
        .route("/api/vitals", post(spans::vitals))
        .route("/api/views", get(views::list).post(views::create))
        .route(
            "/api/views/{id}",
            patch(views::update).delete(views::remove),
        )
        .route(
            "/api/views/{id}/favorite",
            post(views::favorite).delete(views::unfavorite),
        )
        .route(
            "/api/integrations",
            get(alerts::list_integrations).post(alerts::create_integration),
        )
        .route(
            "/api/integrations/{id}",
            patch(alerts::update_integration).delete(alerts::delete_integration),
        )
        .route(
            "/api/integrations/{id}/test",
            post(alerts::test_integration),
        )
        .route(
            "/api/integrations/{id}/deliveries",
            get(alerts::integration_deliveries),
        )
        .route(
            "/api/alerts",
            get(alerts::list_rules).post(alerts::create_rule),
        )
        .route(
            "/api/alerts/{id}",
            patch(alerts::update_rule).delete(alerts::delete_rule),
        )
        .route("/api/alerts/{id}/deliveries", get(alerts::rule_deliveries))
        .route("/api/stream", get(crate::stream::stream))
}
