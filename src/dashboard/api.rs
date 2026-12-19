use super::DashboardState;
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{Html, IntoResponse},
    Json,
};
use serde::Deserialize;
use std::sync::Arc;

const INDEX_HTML: &str = include_str!("index.html");

#[derive(Deserialize)]
pub struct RangeQuery {
    #[serde(default = "default_range")]
    pub range: String,
}

#[derive(Deserialize)]
pub struct BreakdownQuery {
    #[serde(default = "default_by")]
    pub by: String,
    #[serde(default = "default_range")]
    pub range: String,
}

#[derive(Deserialize)]
pub struct RecentQuery {
    #[serde(default = "default_limit")]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

fn default_range() -> String {
    "7d".to_string()
}

fn default_by() -> String {
    "user".to_string()
}

fn default_limit() -> i64 {
    50
}

pub async fn index_html() -> Html<&'static str> {
    Html(INDEX_HTML)
}

pub async fn healthz(State(state): State<Arc<DashboardState>>) -> impl IntoResponse {
    let uptime_secs = state.started_at.elapsed().as_secs();
    match state.db.health_check().await {
        Ok(()) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "status": "ok",
                "db": "ok",
                "uptime_secs": uptime_secs
            })),
        ),
        Err(err) => {
            tracing::error!(error = %err, "Health check failed");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(serde_json::json!({
                    "status": "degraded",
                    "db": "error",
                    "uptime_secs": uptime_secs
                })),
            )
        }
    }
}

pub async fn stats_overview(
    State(state): State<Arc<DashboardState>>,
    Query(q): Query<RangeQuery>,
) -> impl IntoResponse {
    match state.db.dashboard_overview(&q.range).await {
        Ok(overview) => (StatusCode::OK, Json(serde_json::to_value(overview).unwrap())),
        Err(err) => {
            tracing::error!(error = %err, "stats_overview failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "database_error" })),
            )
        }
    }
}

pub async fn stats_timeseries(
    State(state): State<Arc<DashboardState>>,
    Query(q): Query<RangeQuery>,
) -> impl IntoResponse {
    match state.db.dashboard_timeseries(&q.range).await {
        Ok(points) => (StatusCode::OK, Json(serde_json::to_value(points).unwrap())),
        Err(err) => {
            tracing::error!(error = %err, "stats_timeseries failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "database_error" })),
            )
        }
    }
}

pub async fn stats_breakdown(
    State(state): State<Arc<DashboardState>>,
    Query(q): Query<BreakdownQuery>,
) -> impl IntoResponse {
    match state.db.dashboard_breakdown(&q.by, &q.range).await {
        Ok(rows) => (StatusCode::OK, Json(serde_json::to_value(rows).unwrap())),
        Err(err) => {
            tracing::error!(error = %err, "stats_breakdown failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "database_error" })),
            )
        }
    }
}

pub async fn stats_recent(
    State(state): State<Arc<DashboardState>>,
    Query(q): Query<RecentQuery>,
) -> impl IntoResponse {
    match state.db.dashboard_recent(q.limit, q.offset).await {
        Ok(rows) => (StatusCode::OK, Json(serde_json::to_value(rows).unwrap())),
        Err(err) => {
            tracing::error!(error = %err, "stats_recent failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "database_error" })),
            )
        }
    }
}

pub async fn stats_user_detail(
    State(state): State<Arc<DashboardState>>,
    Path(user_id): Path<i64>,
) -> impl IntoResponse {
    match state.db.get_user_usage_report(user_id, None).await {
        Ok(Some(report)) => (StatusCode::OK, Json(serde_json::to_value(report).unwrap())),
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "user_not_found" })),
        ),
        Err(err) => {
            tracing::error!(error = %err, "stats_user_detail failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "database_error" })),
            )
        }
    }
}

pub async fn admin_errors(
    State(state): State<Arc<DashboardState>>,
    Query(q): Query<RecentQuery>,
) -> impl IntoResponse {
    match state.db.list_error_logs(q.limit, q.offset).await {
        Ok(rows) => (StatusCode::OK, Json(serde_json::to_value(rows).unwrap())),
        Err(err) => {
            tracing::error!(error = %err, "admin_errors failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "database_error" })),
            )
        }
    }
}

pub async fn admin_clear_errors(State(state): State<Arc<DashboardState>>) -> impl IntoResponse {
    match state.db.clear_error_logs().await {
        Ok(deleted) => (
            StatusCode::OK,
            Json(serde_json::json!({ "deleted": deleted })),
        ),
        Err(err) => {
            tracing::error!(error = %err, "admin_clear_errors failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "database_error" })),
            )
        }
    }
}
